//! Stremio add-on protocol client.
//!
//! Kotoba deliberately does not invent a plugin format: the Stremio add-on
//! protocol is a manifest at `/manifest.json` plus a handful of JSON endpoints
//! (`/catalog/...`, `/meta/...`, `/stream/...`). Speaking it means any
//! add-on the user chooses to install works, while Kotoba itself ships no
//! sources and scrapes nothing.
//!
//! Add-ons only ever hand back an `infoHash` + `fileIdx` (or a plain `url`); the
//! torrenting and HTTP streaming stay on our side in [`crate::engine`].

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const USER_AGENT: &str = "Kotoba/0.1 (+Japanese video player)";

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(25))
            .build()
            .expect("building the add-on http client")
    })
}

/// Stremio manifests are written in JS, so fields that should be arrays are
/// occasionally `null`. Treat that as empty instead of failing the install.
fn null_to_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StreamKind {
    /// `infoHash` (+ optional `fileIdx`): we torrent and stream it ourselves.
    Torrent,
    /// A direct HTTP(S) URL, played as is.
    Url,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogDef {
    #[serde(rename = "type")]
    pub ty: String,
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "null_to_default")]
    pub extra: Vec<ExtraDef>,
}

impl CatalogDef {
    pub fn supports_search(&self) -> bool {
        self.extra.iter().any(|extra| extra.name == "search")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtraDef {
    pub name: String,
    #[serde(rename = "isRequired", default)]
    pub is_required: bool,
    #[serde(default, deserialize_with = "null_to_default")]
    pub options: Vec<String>,
}

/// `resources` is either `["catalog", "stream"]` or an array of objects that
/// narrow each resource by type and id prefix. Normalise both shapes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ResourceKind {
    Catalog,
    Meta,
    Stream,
    Subtitles,
}

impl ResourceKind {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "catalog" => Some(Self::Catalog),
            "meta" => Some(Self::Meta),
            "stream" => Some(Self::Stream),
            "subtitles" => Some(Self::Subtitles),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddonManifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub version: String,
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub types: Vec<String>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub catalogs: Vec<CatalogDef>,
    /// Normalised from the manifest's `resources` field, which is a mix of
    /// strings and objects and so is decoded by hand. This has to survive a
    /// trip through `addons.json`, otherwise a restart forgets which add-ons
    /// can provide streams.
    #[serde(default, deserialize_with = "deserialize_resources")]
    pub resources: Vec<ResourceKind>,
    #[serde(rename = "idPrefixes", default)]
    pub id_prefixes: Vec<String>,
}

impl AddonManifest {
    pub fn provides(&self, kind: ResourceKind) -> bool {
        self.resources.contains(&kind)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledAddon {
    /// Add-on root, with any `/manifest.json` suffix stripped.
    pub base_url: String,
    pub manifest: AddonManifest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaPreview {
    pub id: String,
    #[serde(rename = "type", default)]
    pub ty: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub poster: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "releaseInfo", default)]
    pub release_info: Option<String>,
}

/// One episode (or extra) from a `meta` response. Torrent add-ons only answer
/// episode ids — asking for a bare series id yields nothing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoEntry {
    pub id: String,
    /// Kitsu says `title`; Cinemeta says `name` (see [`MetaDetail::normalized`]).
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, skip_serializing)]
    pub name: Option<String>,
    #[serde(default)]
    pub season: Option<u32>,
    #[serde(default)]
    pub episode: Option<u32>,
    #[serde(default)]
    pub released: Option<String>,
    /// Episode still from Cinemeta/Anime Kitsu, shown in the episode list.
    #[serde(default)]
    pub thumbnail: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
}

/// The `meta` resource, trimmed to what playback needs: the episode list.
impl MetaDetail {
    /// Fill `title` from Cinemeta's `name` so every add-on looks the same.
    pub fn normalized(mut self) -> Self {
        for video in &mut self.videos {
            if video.title.is_none() {
                video.title = video.name.take();
            }
        }
        // Some add-ons repeat each episode many times over (one per
        // source: 18,000 entries for 660 episodes).
        // Also one entry per season/episode number, whatever its id.
        let mut seen = std::collections::HashSet::new();
        let mut numbers = std::collections::HashSet::new();
        self.videos.retain(|video| {
            let numbered = match (video.season, video.episode) {
                (Some(season), Some(episode)) => numbers.insert((season, episode)),
                _ => true,
            };
            numbered && seen.insert(video.id.clone())
        });
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MetaDetail {
    #[serde(default)]
    pub id: String,
    #[serde(rename = "type", default)]
    pub ty: String,
    #[serde(default)]
    pub name: String,
    /// What the show is about.
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub videos: Vec<VideoEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogEntry {
    pub addon_id: String,
    pub addon_name: String,
    pub base_url: String,
    pub ty: String,
    pub id: String,
    pub name: String,
    pub searchable: bool,
    /// Needs a search term (e.g. Kitsu's search catalog): search-only.
    pub search_required: bool,
    /// Values for the `genre` filter (genres, years, sort orders…).
    pub genres: Vec<String>,
    /// The catalog only works with a `genre` value (e.g. Cinemeta "New" by year).
    pub genre_required: bool,
    /// Supports `skip` paging.
    pub pageable: bool,
    /// Orders offered through a `sort` extra (first = default).
    pub sorts: Vec<String>,
    /// Other menus the catalog offers (season, air day, year…), each an
    /// extra with a fixed list of values.
    pub filters: Vec<FilterDef>,
}

/// One extra filter menu of a catalog.
#[derive(Debug, Clone, Serialize)]
pub struct FilterDef {
    pub name: String,
    pub options: Vec<String>,
    pub required: bool,
}

/// Extras with their own handling; anything else with options is a menu.
const KNOWN_EXTRAS: &[&str] = &["search", "genre", "sort", "skip"];

#[derive(Debug, Clone, Serialize)]
pub struct StreamResult {
    pub addon_id: String,
    pub addon_name: String,
    pub kind: StreamKind,
    /// `name` and `title`/`description` joined with newlines, as Add-ons write them.
    pub title: String,
    pub name: Option<String>,
    pub info_hash: Option<String>,
    pub file_idx: Option<usize>,
    pub url: Option<String>,
    /// Ready-to-add magnet built from `infoHash` + `sources` trackers.
    pub magnet: Option<String>,
    pub filename: Option<String>,
    pub video_size: Option<u64>,
    /// Japanese audio or not, from the release name.
    pub audio: crate::release::Audio,
    /// Audio and subtitle languages named in the release.
    pub languages: crate::release::Languages,
    /// Seeders, when the add-on shows them ("👤 128").
    pub seeders: Option<u32>,
}

/// The seeder count an add-on writes into a stream's text ("👤 128").
pub fn seeders_in(text: &str) -> Option<u32> {
    let after = &text[text.find('👤')? + '👤'.len_utf8()..];
    let digits: String = after.trim_start().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

// ---------------------------------------------------------------- manifest ---

/// Turn whatever the user pasted into an add-on root.
pub fn normalize_base_url(input: &str) -> Result<String> {
    let raw = input.trim();
    if raw.is_empty() {
        bail!("paste an add-on manifest URL first");
    }
    let with_scheme = if raw.contains("://") {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };

    let mut parsed = reqwest::Url::parse(&with_scheme)
        .with_context(|| format!("{raw} is not a valid URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("add-on URLs must be http or https");
    }

    let path = parsed.path().trim_end_matches('/').to_string();
    let path = path.strip_suffix("/manifest.json").unwrap_or(&path).to_string();
    parsed.set_path(path.trim_end_matches('/'));
    parsed.set_query(None);
    parsed.set_fragment(None);

    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

pub async fn fetch_manifest(base_url: &str) -> Result<AddonManifest> {
    let url = format!("{}/manifest.json", base_url.trim_end_matches('/'));
    let response = addon_get(&url).await.with_context(|| format!("contacting {url}"))?;

    let status = response.status();
    if !status.is_success() {
        bail!("{url} answered {status}");
    }

    let body = response
        .text()
        .await
        .with_context(|| format!("reading {url}"))?;

    let raw: Value = serde_json::from_str(&body)
        .with_context(|| format!("{url} did not return a JSON manifest"))?;

    if raw.get("id").is_none() || raw.get("name").is_none() {
        bail!("{url} is not a Stremio add-on manifest (missing id/name)");
    }

    // An add-on's bare address can be a setup stub: it answers every request
    // with an error until you configure it and use the address it gives you.
    if raw.pointer("/behaviorHints/configurationRequired") == Some(&Value::Bool(true)) {
        let name = raw.get("name").and_then(Value::as_str).unwrap_or("This add-on");
        bail!(
            "{name} needs setting up first: open {}/configure, choose your options, \
             then paste the add-on link it gives you (it ends in manifest.json)",
            base_url.trim_end_matches('/')
        );
    }

    let manifest: AddonManifest = serde_json::from_value(raw)
        .with_context(|| format!("{url} has an unexpected manifest shape"))?;

    if manifest.resources.is_empty() {
        bail!("{url} advertises no catalog, meta or stream resources");
    }

    Ok(manifest)
}

fn deserialize_resources<'de, D>(deserializer: D) -> Result<Vec<ResourceKind>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.as_ref().map(parse_resource_kinds).unwrap_or_default())
}

fn parse_resource_kinds(raw: &Value) -> Vec<ResourceKind> {
    let entries = raw.as_array().cloned().unwrap_or_default();

    let mut kinds = Vec::new();
    for entry in entries {
        let name = match &entry {
            Value::String(name) => Some(name.as_str()),
            Value::Object(obj) => obj.get("name").and_then(|v| v.as_str()),
            _ => None,
        };
        if let Some(kind) = name.and_then(ResourceKind::parse) {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
    }
    kinds
}

pub async fn install(input: &str) -> Result<InstalledAddon> {
    let base_url = normalize_base_url(input)?;
    let manifest = fetch_manifest(&base_url).await?;
    if !manifest.provides(ResourceKind::Stream) && !manifest.provides(ResourceKind::Catalog) {
        bail!("{} provides neither streams nor catalogs", manifest.name);
    }
    Ok(InstalledAddon { base_url, manifest })
}

// ---------------------------------------------------------------- catalogs ---

#[derive(Deserialize)]
struct CatalogResponse {
    #[serde(default, deserialize_with = "null_to_default")]
    metas: Vec<MetaPreview>,
}

/// Series playback needs the episode list: a `series` stream request must carry
/// a video id (`tt0944947:1:1`, `kitsu:7442:1`), not the show id.
pub async fn fetch_meta(
    addon: &InstalledAddon,
    ty: &str,
    id: &str,
) -> Result<MetaDetail> {
    if !addon.manifest.provides(ResourceKind::Meta) {
        return Ok(MetaDetail::default());
    }

    let url = format!(
        "{}/meta/{}/{}.json",
        addon.base_url.trim_end_matches('/'),
        urlencoding::encode(ty),
        urlencoding::encode(id)
    );

    let response = addon_get(&url).await.with_context(|| format!("{} meta request failed", addon.manifest.name))?;
    if !response.status().is_success() {
        bail!("{} answered {} for meta", addon.manifest.name, response.status());
    }

    let parsed: MetaResponse = response
        .json()
        .await
        .with_context(|| format!("{} returned unreadable meta", addon.manifest.name))?;

    Ok(parsed.meta.unwrap_or_default().normalized())
}

#[derive(Deserialize)]
struct MetaResponse {
    #[serde(default)]
    meta: Option<MetaDetail>,
}

/// Optional catalog extras (Stremio's `search`, `genre`, `skip`).
#[derive(Debug, Clone, Default)]
pub struct CatalogQuery {
    pub search: Option<String>,
    pub genre: Option<String>,
    /// Order, for add-ons that declare a `sort` extra.
    pub sort: Option<String>,
    /// Items to skip, for paging (add-ons answer one page per request).
    pub skip: usize,
    /// Values for the catalog's other menus ([`CatalogEntry::filters`]).
    pub extra: Vec<(String, String)>,
}

impl CatalogQuery {
    /// `search=…&genre=…&skip=…`, or empty when there are no extras.
    fn path_segment(&self) -> String {
        let mut parts = Vec::new();
        if let Some(search) = self.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("search={}", urlencoding::encode(search)));
        }
        if let Some(genre) = self.genre.as_deref().filter(|g| !g.is_empty()) {
            parts.push(format!("genre={}", urlencoding::encode(genre)));
        }
        if let Some(sort) = self.sort.as_deref().filter(|s| !s.is_empty()) {
            parts.push(format!("sort={}", urlencoding::encode(sort)));
        }
        for (name, value) in self.extra.iter().filter(|(_, v)| !v.is_empty()) {
            parts.push(format!("{}={}", urlencoding::encode(name), urlencoding::encode(value)));
        }
        if self.skip > 0 {
            parts.push(format!("skip={}", self.skip));
        }
        parts.join("&")
    }
}

pub async fn fetch_catalog(base_url: &str, ty: &str, id: &str, query: &CatalogQuery) -> Result<Vec<MetaPreview>> {
    let root = base_url.trim_end_matches('/');
    let extra = query.path_segment();
    let url = if extra.is_empty() {
        format!("{root}/catalog/{}/{}.json", urlencoding::encode(ty), urlencoding::encode(id))
    } else {
        format!("{root}/catalog/{}/{}/{extra}.json", urlencoding::encode(ty), urlencoding::encode(id))
    };

    let response = addon_get(&url)
        .await
        .with_context(|| format!("catalog request failed ({url}) — the add-on may be offline"))?;
    if !response.status().is_success() {
        bail!("catalog {url} answered {}", response.status());
    }

    let parsed: CatalogResponse = response
        .json()
        .await
        .with_context(|| format!("{url} did not return a catalog"))?;

    let mut seen = SeenTitles::default();
    Ok(parsed.metas.into_iter().filter(|m| !m.id.is_empty() && seen.first(m)).collect())
}

/// Recognises a title already listed: the same id, or the same type, title
/// and year under another id (one source's `tt…` is another's `tmdb:…`).
#[derive(Default)]
pub struct SeenTitles {
    ids: std::collections::HashSet<String>,
    keys: std::collections::HashSet<String>,
}

impl SeenTitles {
    /// True the first time a title is seen.
    pub fn first(&mut self, meta: &MetaPreview) -> bool {
        let key = title_key(meta);
        let new_id = self.ids.insert(meta.id.clone());
        let new_key = key.as_ref().is_none_or(|key| !self.keys.contains(key));
        if let Some(key) = key {
            self.keys.insert(key);
        }
        new_id && new_key
    }
}

/// "series|midnightdiner|2009": type, the title before any " · " alternate
/// title (letters and digits only), and the year. None without a year: too
/// risky to merge on title alone (remakes, specials).
fn title_key(meta: &MetaPreview) -> Option<String> {
    let year: String = meta.release_info.as_deref()?.chars().filter(char::is_ascii_digit).take(4).collect();
    if year.len() != 4 {
        return None;
    }
    let title: String = meta
        .name
        .split(" · ")
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    (!title.is_empty()).then(|| format!("{}|{title}|{year}", meta.ty))
}

/// One entry per torrent file or link: stream add-ons often find the same
/// release (several add-ons often index the same releases). Of a pair,
/// the one naming the exact file in the torrent is kept.
pub fn dedupe_streams(streams: Vec<StreamResult>) -> Vec<StreamResult> {
    let mut out: Vec<StreamResult> = Vec::with_capacity(streams.len());
    for stream in streams {
        let duplicate = out.iter().position(|kept| match (&kept.info_hash, &stream.info_hash) {
            (Some(a), Some(b)) => {
                a.eq_ignore_ascii_case(b)
                    && (kept.file_idx == stream.file_idx || kept.file_idx.is_none() || stream.file_idx.is_none())
            }
            (None, None) => kept.url.is_some() && kept.url == stream.url,
            _ => false,
        });
        match duplicate {
            Some(index) if out[index].file_idx.is_none() && stream.file_idx.is_some() => out[index] = stream,
            Some(_) => {}
            None => out.push(stream),
        }
    }
    out
}

// ----------------------------------------------------------------- streams ---

#[derive(Deserialize, Default, Clone)]
struct RawBehaviorHints {
    #[serde(default)]
    filename: Option<String>,
    #[serde(rename = "videoSize", default)]
    video_size: Option<u64>,
}

#[derive(Deserialize, Default)]
struct RawStream {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(rename = "infoHash", default)]
    info_hash: Option<String>,
    #[serde(rename = "fileIdx", default)]
    file_idx: Option<usize>,
    #[serde(default, deserialize_with = "null_to_default")]
    sources: Vec<Value>,
    #[serde(rename = "behaviorHints", default)]
    behavior_hints: Option<RawBehaviorHints>,
}

#[derive(Deserialize)]
struct StreamResponse {
    #[serde(default)]
    streams: Option<Vec<RawStream>>,
}

/// Add-ons answer "nothing found" or an error with a fake stream: a short
/// clip saying so ("No streams found" in its title, or an error video on
/// the add-on's own server).
fn is_placeholder(title: &str, url: Option<&str>, addon_base: &str) -> bool {
    let text = title.to_lowercase();
    let says_none = ["no streams found", "no playable streams", "no stream found", "no results found"]
        .iter()
        .any(|phrase| text.contains(phrase));
    // A clip on the add-on's own server (real streams point elsewhere or
    // through a resolve path).
    let host = |url: &str| reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_lowercase));
    let error_clip = url.is_some_and(|url| {
        let Ok(parsed) = reqwest::Url::parse(url) else { return false };
        let path = parsed.path().to_lowercase();
        host(url).is_some()
            && host(url) == host(addon_base)
            && path.ends_with(".mp4")
            && ["error", "no-stream", "/videos/"].iter().any(|part| path.contains(part))
    });
    says_none || error_clip
}

// --------------------------------------------------------- direct links ---

/// Does a direct link still play? Add-ons pass on links from other sites,
/// some already dead or locked to their own site (403). Asks for the first
/// byte only. `Some(false)`: refused or gone; `None`: no clear answer in
/// time (kept: slow isn't dead).
pub async fn link_works(url: &str) -> Option<bool> {
    let request = client().get(url).header(reqwest::header::RANGE, "bytes=0-0").timeout(Duration::from_secs(6));
    let status = request.send().await.ok()?.status();
    match status.as_u16() {
        200..=399 => Some(true),
        401 | 403 | 404 | 410 | 451 => Some(false),
        _ => None,
    }
}

/// Drop direct links that are refused or gone, checking them all at once.
pub async fn drop_dead_links(streams: Vec<StreamResult>) -> Vec<StreamResult> {
    let checks = streams.iter().map(|stream| async move {
        match (&stream.kind, &stream.url) {
            (StreamKind::Url, Some(url)) => link_works(url).await != Some(false),
            _ => true,
        }
    });
    let keep = futures_util::future::join_all(checks).await;
    streams.into_iter().zip(keep).filter_map(|(stream, keep)| keep.then_some(stream)).collect()
}

// ------------------------------------------------------ add-on requests ---

/// Requests to one add-on at once: a burst (several episodes, a Seeds check)
/// is what gets a connection rate-limited.
const PER_ADDON: usize = 3;
/// Tries again after a "too many requests" (2 s, then 4 s) before pausing
/// the add-on: most limits are on short bursts.
const BURST_RETRIES: u32 = 2;

/// An add-on, as far as limits go: its server, host and port (configured
/// variants of one add-on share a server, and its limits).
fn host_of(url: &str) -> String {
    let Ok(parsed) = reqwest::Url::parse(url) else { return url.to_string() };
    match (parsed.host_str(), parsed.port()) {
        (Some(host), Some(port)) => format!("{}:{port}", host.to_lowercase()),
        (Some(host), None) => host.to_lowercase(),
        _ => url.to_string(),
    }
}

/// Add-ons that answered "too many requests" (or "busy, retry later"), and
/// until when Kotoba leaves them alone: asking again while limited can
/// extend the block.
fn paused() -> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static PAUSED: OnceLock<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>> = OnceLock::new();
    PAUSED.get_or_init(Default::default)
}

fn limits() -> &'static std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Semaphore>>> {
    static LIMITS: OnceLock<std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Semaphore>>>> =
        OnceLock::new();
    LIMITS.get_or_init(Default::default)
}

/// How long to leave a rate-limited add-on alone: what it asks
/// (`Retry-After` in seconds), else a minute, doubling for each refusal in
/// a row (`strikes`, 1 for the first) up to 15 minutes. Short at first: one
/// refusal shouldn't lock an add-on out long after its limit has lifted.
fn pause_for(retry_after: Option<&reqwest::header::HeaderValue>, strikes: u32) -> Duration {
    let asked = retry_after.and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
    let backoff = 60u64 << strikes.saturating_sub(1).min(4);
    Duration::from_secs(asked.unwrap_or(backoff).clamp(15, 900))
}

/// Is this error an add-on limiting requests (Kotoba waiting it out)?
pub fn is_limited(err: &anyhow::Error) -> bool {
    err.to_string().starts_with("is limiting requests")
}

/// Refusals in a row per add-on (reset by a normal answer): each pause is
/// longer than the last, and no quick retries while there are any.
fn strikes() -> &'static std::sync::Mutex<std::collections::HashMap<String, u32>> {
    static STRIKES: OnceLock<std::sync::Mutex<std::collections::HashMap<String, u32>>> = OnceLock::new();
    STRIKES.get_or_init(Default::default)
}

fn minutes(left: Duration) -> u64 {
    left.as_secs().div_ceil(60).max(1)
}

/// GET an add-on URL, every add-on request goes through here: a few at a
/// time per add-on, and none while it has asked Kotoba to slow down.
async fn addon_get(url: &str) -> Result<reqwest::Response> {
    let host = host_of(url);
    if let Some(until) = paused().lock().ok().and_then(|p| p.get(&host).copied()) {
        if let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
            bail!("is limiting requests right now, paused for {} more min", minutes(left));
        }
    }
    let limit = limits()
        .lock()
        .map(|mut l| l.entry(host.clone()).or_insert_with(|| std::sync::Arc::new(tokio::sync::Semaphore::new(PER_ADDON))).clone())
        .map_err(|_| anyhow!("add-on limits unavailable"))?;
    let _permit = limit.acquire_owned().await?;
    // Retrying only helps with a passing burst: not for an add-on that has
    // been refusing lately (it's blocking us; pause again straight away).
    let refusing = strikes().lock().map(|s| s.get(&host).copied().unwrap_or(0) > 0).unwrap_or(false);
    let mut attempt = if refusing { BURST_RETRIES } else { 0 };
    let response = loop {
        let response = client().get(url).send().await?;
        let status = response.status();
        let retry_after = response.headers().get(reqwest::header::RETRY_AFTER).cloned();
        let busy = status == reqwest::StatusCode::SERVICE_UNAVAILABLE && retry_after.is_some();
        let limited = status == reqwest::StatusCode::TOO_MANY_REQUESTS || busy;
        // Burst limits are short: wait a moment (what it asks, if that's
        // brief) and try again, holding this add-on's slot so the others
        // queued for it slow down too. Only a lasting refusal pauses it.
        if limited && attempt < BURST_RETRIES {
            let asked = retry_after.as_ref().and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
            let wait = asked.filter(|s| *s <= 10).map(Duration::from_secs).unwrap_or(Duration::from_secs(2 << attempt));
            attempt += 1;
            tokio::time::sleep(wait).await;
            continue;
        }
        break response;
    };
    let status = response.status();
    let retry_after = response.headers().get(reqwest::header::RETRY_AFTER);
    let busy = status == reqwest::StatusCode::SERVICE_UNAVAILABLE && retry_after.is_some();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS || busy {
        let strike = strikes().lock().map(|mut s| {
            let n = s.entry(host.clone()).or_default();
            *n += 1;
            *n
        });
        let pause = pause_for(retry_after, strike.unwrap_or(1));
        if let Ok(mut paused) = paused().lock() {
            paused.insert(host, std::time::Instant::now() + pause);
        }
        bail!("is limiting requests right now, paused for {} min", minutes(pause));
    }
    if let Ok(mut strikes) = strikes().lock() {
        strikes.remove(&host);
    }
    Ok(response)
}

pub async fn fetch_streams(
    addon: &InstalledAddon,
    ty: &str,
    id: &str,
) -> Result<Vec<StreamResult>> {
    if !addon.manifest.provides(ResourceKind::Stream) {
        return Ok(Vec::new());
    }

    let url = format!(
        "{}/stream/{}/{}.json",
        addon.base_url.trim_end_matches('/'),
        urlencoding::encode(ty),
        urlencoding::encode(id)
    );

    let response = match addon_get(&url).await {
        Ok(response) => response,
        // Already says what's going on ("is limiting requests…").
        Err(err) if is_limited(&err) => return Err(err),
        Err(err) => return Err(err.context(format!("{} stream request failed", addon.manifest.name))),
    };
    if !response.status().is_success() {
        bail!("{} answered {} for streams", addon.manifest.name, response.status());
    }

    let parsed: StreamResponse = response
        .json()
        .await
        .with_context(|| format!("{} returned an unreadable stream list", addon.manifest.name))?;

    let hints = |raw: &RawStream| raw.behavior_hints.clone().unwrap_or_default();
    let mut out = Vec::new();

    for raw in parsed.streams.unwrap_or_default() {
        let hints = hints(&raw);
        let name = raw.name.filter(|s| !s.trim().is_empty());
        let body = raw
            .title
            .or(raw.description)
            .filter(|s| !s.trim().is_empty());

        let title = match (&name, &body) {
            (Some(name), Some(body)) => format!("{name}\n{body}"),
            (Some(name), None) => name.clone(),
            (None, Some(body)) => body.clone(),
            (None, None) => "Untitled source".to_string(),
        };

        // Placeholder rows ("No streams found", error clips): nothing to play.
        if raw.info_hash.is_none() && is_placeholder(&title, raw.url.as_deref(), &addon.base_url) {
            continue;
        }

        // `ytId`/`externalUrl` streams need yt-dlp or a browser; skip them.
        let kind = if raw.info_hash.is_some() {
            StreamKind::Torrent
        } else if raw.url.is_some() {
            StreamKind::Url
        } else {
            continue;
        };

        let magnet = raw
            .info_hash
            .as_deref()
            .map(|hash| build_magnet(hash, hints.filename.as_deref().or(body.as_deref()), &raw.sources));

        let languages = crate::release::languages(&format!("{title}\n{}", hints.filename.as_deref().unwrap_or("")));
        let audio = languages.verdict();
        let seeders = seeders_in(&title);
        out.push(StreamResult {
            addon_id: addon.manifest.id.clone(),
            addon_name: addon.manifest.name.clone(),
            kind,
            title,
            name,
            info_hash: raw.info_hash,
            file_idx: raw.file_idx,
            url: raw.url,
            magnet,
            filename: hints.filename,
            video_size: hints.video_size,
            audio,
            languages,
            seeders,
        });
    }

    Ok(out)
}

/// `sources` entries look like `tracker:udp://tracker.opentrackr.org:1337/announce`
/// or `dht:abcd...`. Only trackers are useful in a magnet; DHT is on by default.
pub fn build_magnet(info_hash: &str, display_name: Option<&str>, sources: &[Value]) -> String {
    let mut magnet = format!("magnet:?xt=urn:btih:{info_hash}");

    if let Some(name) = display_name.filter(|n| !n.trim().is_empty()) {
        magnet.push_str("&dn=");
        magnet.push_str(&urlencoding::encode(name.trim()));
    }

    for source in sources {
        let value = source
            .as_str()
            .or_else(|| source.get("url").and_then(|v| v.as_str()))
            .or_else(|| source.get("name").and_then(|v| v.as_str()));
        let Some(value) = value else { continue };
        if let Some(tracker) = value.strip_prefix("tracker:") {
            magnet.push_str("&tr=");
            magnet.push_str(&urlencoding::encode(tracker));
        }
    }

    magnet
}

// ------------------------------------------------------------------- store ---

/// Installed add-ons live in a small JSON file next to the download dir so the
/// list survives restarts without a database.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AddonStore {
    #[serde(default, deserialize_with = "null_to_default")]
    pub addons: Vec<InstalledAddon>,
}

impl AddonStore {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json).with_context(|| format!("writing {}", path.display()))
    }

    pub fn insert(&mut self, addon: InstalledAddon) {
        match self
            .addons
            .iter_mut()
            .find(|existing| existing.base_url == addon.base_url)
        {
            Some(existing) => *existing = addon,
            None => self.addons.push(addon),
        }
    }

    pub fn remove(&mut self, base_url: &str) -> bool {
        let before = self.addons.len();
        self.addons.retain(|addon| addon.base_url != base_url);
        self.addons.len() != before
    }

    pub fn get(&self, base_url: &str) -> Result<&InstalledAddon> {
        self.addons
            .iter()
            .find(|addon| addon.base_url == base_url)
            .ok_or_else(|| anyhow!("{base_url} is not installed"))
    }

    /// Flat list for the Discover tab: every catalog from every add-on.
    pub fn catalogs(&self) -> Vec<CatalogEntry> {
        self.addons
            .iter()
            .flat_map(|addon| {
                addon
                    .manifest
                    .catalogs
                    .iter()
                    .filter(|catalog| !catalog.ty.is_empty() && !catalog.id.is_empty())
                    // Catalogs needing other required free-form extras (e.g.
                    // Cinemeta's "last videos" by id list) can't be browsed.
                    .filter(|catalog| {
                        catalog.extra.iter().all(|e| {
                            // A required menu starts on its first value.
                            !e.is_required || matches!(e.name.as_str(), "genre" | "search") || !e.options.is_empty()
                        })
                    })
                    .map(|catalog| {
                        let extra = |name: &str| catalog.extra.iter().find(|e| e.name == name);
                        (
                            catalog,
                            extra("genre").cloned(),
                            extra("search").map(|e| e.is_required),
                            extra("skip").is_some(),
                            extra("sort").map(|e| e.options.clone()).unwrap_or_default(),
                        )
                    })
                    .map(|(catalog, genre, search_required, pageable, sorts)| CatalogEntry {
                        filters: catalog
                            .extra
                            .iter()
                            .filter(|e| !KNOWN_EXTRAS.contains(&e.name.as_str()) && !e.options.is_empty())
                            .map(|e| FilterDef { name: e.name.clone(), options: e.options.clone(), required: e.is_required })
                            .collect(),
                        addon_id: addon.manifest.id.clone(),
                        addon_name: addon.manifest.name.clone(),
                        base_url: addon.base_url.clone(),
                        ty: catalog.ty.clone(),
                        id: catalog.id.clone(),
                        name: if catalog.name.is_empty() {
                            format!("{} · {}", addon.manifest.name, catalog.id)
                        } else {
                            catalog.name.clone()
                        },
                        searchable: catalog.supports_search(),
                        search_required: search_required.unwrap_or(false),
                        genres: genre.as_ref().map(|g| g.options.clone()).unwrap_or_default(),
                        genre_required: genre.is_some_and(|g| g.is_required),
                        pageable,
                        sorts,
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::is_placeholder;

    const ADDON: &str = "https://addon.example.com/p.abc";

    #[test]
    fn skips_placeholder_streams() {
        assert!(is_placeholder(
            "[INFO] No streams found\nNo playable streams found",
            Some("https://addon.example.com/assets/stream-errors/no-stream-found.mp4"),
            ADDON,
        ));
        // Error clip without telling text.
        assert!(is_placeholder(
            "Other add-on\n⚠️ Access denied",
            Some("https://other-addon.example.org/videos/failed_access_v2.mp4"),
            "https://other-addon.example.org/realdebrid=x",
        ));
    }

    #[test]
    fn repeated_episodes_count_once() {
        let video = |id: &str, episode: u32| super::VideoEntry {
            id: id.into(),
            title: None,
            name: Some(format!("Episode {id}")),
            season: Some(1),
            episode: Some(episode),
            released: None,
            thumbnail: None,
            overview: None,
        };
        let videos = vec![
            video("tt1:1:1", 1),
            video("tt1:1:1", 1),   // same id
            video("tmdb:9:1:1", 1), // same episode, another id
            video("tt1:1:2", 2),
        ];
        let meta = super::MetaDetail { videos, ..Default::default() }.normalized();
        assert_eq!(meta.videos.len(), 2);
        assert_eq!(meta.videos[0].title.as_deref(), Some("Episode tt1:1:1"));
    }

    fn meta(id: &str, name: &str, year: Option<&str>) -> super::MetaPreview {
        super::MetaPreview {
            id: id.into(),
            ty: "series".into(),
            name: name.into(),
            poster: None,
            description: None,
            release_info: year.map(str::to_string),
        }
    }

    #[test]
    fn same_title_under_another_id_is_a_duplicate() {
        let mut seen = super::SeenTitles::default();
        assert!(seen.first(&meta("tt1", "Midnight Diner · 深夜食堂", Some("2009"))));
        assert!(!seen.first(&meta("tt1", "Midnight Diner", Some("2009")))); // same id
        assert!(!seen.first(&meta("tmdb:5", "Midnight Diner", Some("2009–2019")))); // same title + year
        assert!(seen.first(&meta("tmdb:6", "Midnight Diner", Some("2016")))); // a later version
        assert!(seen.first(&meta("tmdb:7", "Midnight Diner", None))); // no year: not merged
    }

    fn stream(hash: Option<&str>, file: Option<usize>, url: Option<&str>) -> super::StreamResult {
        super::StreamResult {
            addon_id: String::new(),
            addon_name: String::new(),
            kind: if hash.is_some() { super::StreamKind::Torrent } else { super::StreamKind::Url },
            title: String::new(),
            name: None,
            info_hash: hash.map(str::to_string),
            file_idx: file,
            url: url.map(str::to_string),
            magnet: None,
            filename: None,
            video_size: None,
            audio: crate::release::Audio::Japanese,
            languages: Default::default(),
            seeders: None,
        }
    }

    /// An add-on that keeps saying "too many requests" (after the short
    /// retries) is left alone for a while, whatever is asked next.
    #[tokio::test]
    async fn backs_off_from_a_rate_limited_addon() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let app = axum::Router::new().fallback(move || {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                (axum::http::StatusCode::TOO_MANY_REQUESTS, [("retry-after", "1")], "slow down")
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let first = super::addon_get(&format!("{base}/stream/series/tt1:1:1.json")).await.unwrap_err();
        assert!(format!("{first:#}").contains("paused for 1 min"), "{first:#}");
        assert_eq!(hits.load(Ordering::SeqCst), 1 + super::BURST_RETRIES as usize, "short retries first");
        let next = super::addon_get(&format!("{base}/catalog/series/top.json")).await.unwrap_err();
        assert!(next.to_string().contains("paused"), "{next}");
        assert_eq!(hits.load(Ordering::SeqCst), 1 + super::BURST_RETRIES as usize, "asked again while paused");
    }

    #[test]
    fn rate_limit_pause() {
        use reqwest::header::HeaderValue;
        assert_eq!(super::pause_for(None, 1).as_secs(), 60);
        assert_eq!(super::pause_for(None, 2).as_secs(), 120);
        assert_eq!(super::pause_for(None, 9).as_secs(), 900);
        assert_eq!(super::pause_for(Some(&HeaderValue::from_static("120")), 1).as_secs(), 120);
        assert_eq!(super::pause_for(Some(&HeaderValue::from_static("5")), 1).as_secs(), 15);
        assert_eq!(super::pause_for(Some(&HeaderValue::from_static("soon")), 1).as_secs(), 60);
        assert_eq!(super::minutes(std::time::Duration::from_secs(61)), 2);
    }

    #[test]
    fn reads_seeders() {
        assert_eq!(super::seeders_in("Show - 01 (1080p).mkv\n👤 128 💾 1.2 GB ⚙️ Some source"), Some(128));
        assert_eq!(super::seeders_in("Show\n👤 0"), Some(0));
        assert_eq!(super::seeders_in("Show - 01 (1080p).mkv"), None);
    }

    #[test]
    fn same_release_from_two_addons_listed_once() {
        let streams = vec![
            stream(Some("abc"), None, None),
            stream(Some("ABC"), Some(3), None), // same torrent, names the file: replaces it
            stream(Some("abc"), Some(4), None), // another file of it: kept
            stream(None, None, Some("https://x/1.mkv")),
            stream(None, None, Some("https://x/1.mkv")),
        ];
        let kept = super::dedupe_streams(streams);
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[0].file_idx, Some(3));
        assert_eq!(kept[1].file_idx, Some(4));
    }

    #[test]
    fn keeps_real_streams() {
        assert!(!is_placeholder(
            "[RD+] Other add-on\n[Group] Show - 01 (1080p).mkv",
            Some("https://other-addon.example.org/resolve/realdebrid/x/abc/null/0/Show.mkv"),
            "https://other-addon.example.org/realdebrid=x",
        ));
        // A /videos/ path on another server is a real file.
        assert!(!is_placeholder("Episode 1", Some("https://cdn.example.com/videos/ep1.mp4"), ADDON));
    }
}
