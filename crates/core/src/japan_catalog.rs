//! Built-in "Japan" catalogs, without any API key:
//!
//! * Dramas — TVmaze (free, CC BY-SA data): Japanese-language live-action
//!   series from its full index, ranked by TVmaze's popularity weight.
//! * Reality & Variety — Wikidata (reality / variety / talk / game shows made
//!   in Japan) plus TVmaze's Japanese reality/variety/talk/documentary shows.
//! * Films — Wikidata: films made (or co-made) in Japan whose only original
//!   language is Japanese (not anime), ranked by Wikipedia coverage.
//!
//! The rule everywhere is "the audio is Japanese": a French film with a few
//! Japanese scenes is out, a Japan–France co-production in Japanese is in.
//! TVmaze tags shows with a single language, so its shows are cross-checked
//! against Wikidata's original languages and dropped when Wikidata lists any
//! other language.
//!
//! Everything is cached in one JSON file and refreshed weekly in the
//! background; the TVmaze crawl (~300 requests, rate-limited) saves progress
//! as it goes so the Dramas catalog fills in while it runs.
//!
//! IDs are IMDb (`tt…`) whenever known, so Cinemeta, stream add-ons and
//! subtitle matching work unchanged; otherwise `tvmaze:<id>` (episode lists
//! come from TVmaze) or `wikidata:<Q-id>`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Mutex, RwLock};

use crate::addons::{
    AddonManifest, CatalogDef, ExtraDef, InstalledAddon, MetaDetail, MetaPreview, ResourceKind, VideoEntry,
};

/// Pseudo base URL that marks the built-in add-on in the add-on store.
pub const BASE_URL: &str = "kotoba://japan";
const REFRESH_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);
const PAGE: usize = 100;
/// The built-in catalogs' era filter.
pub const FILTERS: &[&str] = &["2020s", "2010s", "2000s", "1990s", "Older"];
/// The built-in catalogs' orders (first = default).
pub const SORTS: &[&str] = &["Popular", "Newest", "Oldest", "A–Z"];
/// Bump when cached items need re-fetching (e.g. new poster sources).
const DATA_VERSION: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    /// "series" or "movie".
    pub ty: String,
    pub name: String,
    /// Japanese title when different from `name`.
    #[serde(default)]
    pub alt: Option<String>,
    #[serde(default)]
    pub poster: Option<String>,
    #[serde(default)]
    pub year: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Popularity for ordering (TVmaze weight, or Wikipedia coverage).
    pub weight: f64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Data {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    dramas: Vec<Item>,
    #[serde(default)]
    reality: Vec<Item>,
    #[serde(default)]
    films: Vec<Item>,
    /// The two sources of `reality`, kept apart so each can refresh alone.
    #[serde(default)]
    reality_wikidata: Vec<Item>,
    #[serde(default)]
    reality_tvmaze: Vec<Item>,
    #[serde(default)]
    wikidata_at: u64,
    #[serde(default)]
    tvmaze_at: u64,
    /// Next TVmaze index page to fetch while a crawl is in progress.
    #[serde(default)]
    tvmaze_next_page: u32,
    #[serde(default)]
    tvmaze_dramas_partial: Vec<Item>,
    #[serde(default)]
    tvmaze_reality_partial: Vec<Item>,
    /// TVmaze shows Wikidata lists with a non-Japanese original language.
    #[serde(default)]
    foreign: Vec<String>,
    #[serde(default)]
    foreign_at: u64,
}

pub struct JapanCatalog {
    path: PathBuf,
    data: RwLock<Data>,
    refreshing: Mutex<()>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent("Kotoba/0.1 (Japanese video player; catalog)")
        .timeout(Duration::from_secs(60))
        .build()?)
}

fn strip_html(text: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.trim().to_string()
}

fn search_key(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// The add-on as it appears in the Sources list.
pub fn addon() -> InstalledAddon {
    let extra = |name: &str, options: &[&str]| ExtraDef {
        name: name.into(),
        is_required: false,
        options: options.iter().map(|o| o.to_string()).collect(),
    };
    let catalog = |ty: &str, id: &str, name: &str| CatalogDef {
        ty: ty.into(),
        id: id.into(),
        name: name.into(),
        extra: vec![extra("search", &[]), extra("genre", FILTERS), extra("sort", SORTS), extra("skip", &[])],
    };
    InstalledAddon {
        base_url: BASE_URL.into(),
        manifest: AddonManifest {
            id: "kotoba.japan".into(),
            name: "Japan (built-in)".into(),
            description: Some("Japanese dramas, reality & variety, and films. Data: TVmaze, Wikidata.".into()),
            version: "1.0.0".into(),
            logo: None,
            types: vec!["series".into(), "movie".into()],
            catalogs: vec![
                catalog("series", "jp.dramas", "Japanese Dramas"),
                catalog("series", "jp.reality", "Japanese Reality & Variety"),
                catalog("movie", "jp.films", "Japanese Films"),
            ],
            resources: vec![ResourceKind::Catalog, ResourceKind::Meta],
            id_prefixes: vec!["tvmaze:".into(), "wikidata:".into()],
        },
    }
}

impl JapanCatalog {
    pub fn open(path: PathBuf) -> Arc<Self> {
        let mut data: Data = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if data.version < DATA_VERSION {
            // Older caches lack the newer poster sources: refetch Wikidata
            // (seconds) and patch TVmaze items in place (no re-crawl).
            data.wikidata_at = 0;
            for item in data.dramas.iter_mut().chain(data.reality_tvmaze.iter_mut()) {
                if item.poster.is_none() && item.id.starts_with("tt") {
                    item.poster = Some(format!("https://images.metahub.space/poster/medium/{}/img", item.id));
                }
            }
            data.foreign_at = 0; // v3: language cross-check
            data.version = DATA_VERSION;
        }
        Arc::new(Self { path, data: RwLock::new(data), refreshing: Mutex::new(()) })
    }

    async fn save(&self) {
        let data = self.data.read().await;
        if let Ok(bytes) = serde_json::to_vec(&*data) {
            let tmp = self.path.with_extension("json.tmp");
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
    }

    /// Refresh stale parts in the background; safe to call often.
    pub fn refresh_in_background(self: &Arc<Self>) {
        let this = self.clone();
        tokio::spawn(async move {
            let Ok(_guard) = this.refreshing.try_lock() else { return };
            if let Err(err) = this.refresh().await {
                eprintln!("japan catalog refresh: {err:#}");
            }
        });
    }

    async fn refresh(&self) -> Result<()> {
        let (wikidata_at, tvmaze_at, crawling) = {
            let data = self.data.read().await;
            (data.wikidata_at, data.tvmaze_at, data.tvmaze_next_page > 0)
        };
        if now().saturating_sub(wikidata_at) > REFRESH_AFTER.as_secs() {
            // One at a time (Wikidata asks clients not to run parallel queries),
            // with a retry: the public endpoint times out now and then.
            let reality = match retry(wikidata_reality).await {
                Ok(mut items) => {
                    add_wikipedia_images(&mut items).await;
                    Ok(items)
                }
                Err(err) => Err(err),
            };
            let films = retry(wikidata_films).await;
            let mut data = self.data.write().await;
            let complete = reality.is_ok() && films.is_ok();
            match reality {
                Ok(items) => {
                    data.reality_wikidata = items;
                    rebuild_reality(&mut data);
                }
                Err(err) => eprintln!("wikidata reality: {err:#}"),
            }
            match films {
                Ok(items) => data.films = items,
                Err(err) => eprintln!("wikidata films: {err:#}"),
            }
            // Only a full success postpones the next attempt by a week.
            if complete {
                data.wikidata_at = now();
            }
            drop(data);
            self.save().await;
        }
        if crawling || now().saturating_sub(tvmaze_at) > REFRESH_AFTER.as_secs() {
            self.crawl_tvmaze().await?;
        }
        let (tvmaze_at, foreign_at) = {
            let data = self.data.read().await;
            (data.tvmaze_at, data.foreign_at)
        };
        if tvmaze_at > 0 && (tvmaze_at > foreign_at || now().saturating_sub(foreign_at) > REFRESH_AFTER.as_secs()) {
            self.check_languages().await;
        }
        Ok(())
    }

    /// Ask Wikidata which TVmaze shows have a non-Japanese original language.
    async fn check_languages(&self) {
        let ids: Vec<String> = {
            let data = self.data.read().await;
            let mut seen = std::collections::HashSet::new();
            data.dramas
                .iter()
                .chain(&data.reality_tvmaze)
                .filter(|item| item.id.starts_with("tt") && seen.insert(item.id.clone()))
                .map(|item| item.id.clone())
                .collect()
        };
        let mut foreign = Vec::new();
        for chunk in ids.chunks(100) {
            match foreign_language(chunk).await {
                Ok(found) => foreign.extend(found),
                Err(err) => {
                    eprintln!("wikidata languages: {err:#}");
                    return; // try again next refresh
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await; // one query at a time
        }
        let mut data = self.data.write().await;
        data.foreign = foreign;
        data.foreign_at = now();
        drop(data);
        self.save().await;
    }

    /// Walk TVmaze's whole show index, keeping Japanese live-action shows.
    async fn crawl_tvmaze(&self) -> Result<()> {
        let client = client()?;
        let mut page = self.data.read().await.tvmaze_next_page;
        loop {
            let url = format!("https://api.tvmaze.com/shows?page={page}");
            let response = client.get(&url).send().await.context("contacting TVmaze")?;
            match response.status().as_u16() {
                404 => break, // past the last page
                429 => {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    continue;
                }
                200 => {}
                code => bail!("TVmaze answered {code}"),
            }
            let shows: Vec<Value> = response.json().await?;
            let mut dramas = Vec::new();
            let mut reality = Vec::new();
            for show in &shows {
                if show["language"].as_str() != Some("Japanese") {
                    continue;
                }
                let kind = show["type"].as_str().unwrap_or("");
                let Some(item) = tvmaze_item(show) else { continue };
                match kind {
                    "Scripted" => dramas.push(item),
                    "Reality" | "Variety" | "Talk Show" | "Game Show" | "Documentary" => reality.push(item),
                    _ => {} // Animation (Kitsu covers anime), Sports, News…
                }
            }
            {
                let mut data = self.data.write().await;
                data.tvmaze_dramas_partial.extend(dramas);
                data.tvmaze_reality_partial.extend(reality);
                data.tvmaze_next_page = page + 1;
                // Let the catalog show what we have so far.
                let mut sorted = data.tvmaze_dramas_partial.clone();
                sorted.sort_by(|a, b| b.weight.total_cmp(&a.weight));
                if sorted.len() > data.dramas.len() || data.tvmaze_at == 0 {
                    data.dramas = sorted;
                }
            }
            if page % 20 == 0 {
                self.save().await;
            }
            page += 1;
            tokio::time::sleep(Duration::from_millis(600)).await; // TVmaze: 20 req / 10 s
        }

        let mut data = self.data.write().await;
        let mut dramas = std::mem::take(&mut data.tvmaze_dramas_partial);
        dramas.sort_by(|a, b| b.weight.total_cmp(&a.weight));
        dramas.dedup_by(|a, b| a.id == b.id);
        data.dramas = dramas;
        data.reality_tvmaze = std::mem::take(&mut data.tvmaze_reality_partial);
        rebuild_reality(&mut data);
        data.tvmaze_next_page = 0;
        data.tvmaze_at = now();
        drop(data);
        self.save().await;
        Ok(())
    }

    /// Whether a catalog is still being built (for an empty-state message).
    pub async fn is_building(&self) -> bool {
        let data = self.data.read().await;
        data.tvmaze_at == 0 || data.wikidata_at == 0
    }

    /// One page of a catalog. `filter` is one of [`FILTERS`], `sort` one of
    /// [`SORTS`] (default: popularity).
    pub async fn catalog(
        &self,
        id: &str,
        search: Option<&str>,
        filter: Option<&str>,
        sort: Option<&str>,
        skip: usize,
    ) -> Vec<MetaPreview> {
        let data = self.data.read().await;
        let foreign: std::collections::HashSet<&str> = data.foreign.iter().map(String::as_str).collect();
        let items: &[Item] = match id {
            "jp.dramas" => &data.dramas,
            "jp.reality" => &data.reality,
            "jp.films" => &data.films,
            _ => return Vec::new(),
        };
        let needle = search.map(search_key).filter(|s| !s.is_empty());
        let year = |item: &Item| item.year.as_deref().and_then(|y| y.parse::<u32>().ok());
        let era = |item: &Item| -> bool {
            let Some(y) = year(item) else { return false };
            match filter {
                Some("2020s") => y >= 2020,
                Some("2010s") => (2010..2020).contains(&y),
                Some("2000s") => (2000..2010).contains(&y),
                Some("1990s") => (1990..2000).contains(&y),
                Some("Older") => y < 1990,
                _ => true,
            }
        };
        let mut matching: Vec<&Item> = items
            .iter()
            .filter(|item| match &needle {
                None => true,
                Some(needle) => {
                    search_key(&item.name).contains(needle.as_str())
                        || item.alt.as_deref().is_some_and(|alt| search_key(alt).contains(needle.as_str()))
                }
            })
            .filter(|item| filter.is_none() || era(item))
            .filter(|item| !foreign.contains(item.id.as_str()))
            // Stream add-ons look titles up by IMDb id; without one, nothing can play.
            .filter(|item| item.id.starts_with("tt"))
            .collect();
        // Stable sorts: ties keep popularity order. Unknown years go last.
        match sort {
            Some("Newest") => matching.sort_by(|a, b| year(b).cmp(&year(a))),
            Some("Oldest") => matching.sort_by_key(|item| year(item).unwrap_or(u32::MAX)),
            Some("A–Z") => matching.sort_by_key(|item| item.name.to_lowercase()),
            _ => {}
        }
        matching
            .into_iter()
            .skip(skip)
            .take(PAGE)
            .map(|item| MetaPreview {
                id: item.id.clone(),
                ty: item.ty.clone(),
                name: match &item.alt {
                    Some(alt) if alt != &item.name => format!("{} · {alt}", item.name),
                    _ => item.name.clone(),
                },
                poster: item.poster.clone(),
                description: item.description.clone(),
                release_info: item.year.clone(),
            })
            .collect()
    }

    /// Episode lists for everything in the built-in catalogs, without
    /// depending on other add-ons being installed:
    /// * IMDb ids → Cinemeta's public endpoint, else TVmaze (episode ids in
    ///   `tt…:season:episode` form, which stream add-ons understand);
    /// * `tvmaze:` → TVmaze; `wikidata:` → a bare entry.
    pub async fn meta(&self, ty: &str, id: &str) -> Result<MetaDetail> {
        if id.starts_with("tt") {
            return imdb_meta(ty, id).await;
        }
        if let Some(show) = id.strip_prefix("tvmaze:") {
            let show: u64 = show.split(':').next().unwrap_or("").parse().context("bad tvmaze id")?;
            let body: Value = client()?
                .get(format!("https://api.tvmaze.com/shows/{show}?embed=episodes"))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let videos = body["_embedded"]["episodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|ep| {
                    let season = ep["season"].as_u64()? as u32;
                    let number = ep["number"].as_u64()? as u32;
                    Some(VideoEntry {
                        id: format!("tvmaze:{show}:{season}:{number}"),
                        name: None,
                        title: ep["name"].as_str().map(str::to_string),
                        season: Some(season),
                        episode: Some(number),
                        released: ep["airdate"].as_str().map(str::to_string),
                        thumbnail: ep["image"]["medium"].as_str().map(str::to_string),
                        overview: ep["summary"].as_str().map(strip_html).filter(|s| !s.is_empty()),
                    })
                })
                .collect();
            return Ok(MetaDetail {
                id: id.to_string(),
                ty: ty.to_string(),
                name: body["name"].as_str().unwrap_or("").to_string(),
                description: body["summary"].as_str().map(strip_html).filter(|s| !s.is_empty()),
                videos,
            });
        }
        if id.starts_with("wikidata:") {
            let data = self.data.read().await;
            let item = [&data.dramas, &data.reality, &data.films]
                .iter()
                .flat_map(|list| list.iter())
                .find(|item| item.id == id);
            return Ok(MetaDetail {
                id: id.to_string(),
                ty: ty.to_string(),
                name: item.map(|i| i.name.clone()).unwrap_or_default(),
                description: item.and_then(|i| i.description.clone()),
                videos: Vec::new(),
            });
        }
        Ok(MetaDetail::default())
    }
}

/// Episodes for an IMDb title: Cinemeta first, TVmaze as fallback.
async fn imdb_meta(ty: &str, imdb: &str) -> Result<MetaDetail> {
    let client = client()?;
    let cinemeta_type = if ty == "movie" { "movie" } else { "series" };
    let cinemeta = async {
        let body: Value = client
            .get(format!("https://v3-cinemeta.strem.io/meta/{cinemeta_type}/{imdb}.json"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let meta: MetaDetail = serde_json::from_value::<MetaDetail>(body["meta"].clone())?.normalized();
        anyhow::Ok(meta)
    };
    let cinemeta = cinemeta.await.ok();
    if let Some(meta) = &cinemeta {
        if !meta.videos.is_empty() || ty == "movie" {
            return Ok(meta.clone());
        }
    }
    let cinemeta_description = cinemeta.and_then(|meta| meta.description);
    if ty == "movie" {
        return Ok(MetaDetail { id: imdb.to_string(), ty: ty.to_string(), description: cinemeta_description, ..Default::default() });
    }

    // TVmaze knows many Japanese dramas Cinemeta lacks episodes for.
    let show: Value = client
        .get(format!("https://api.tvmaze.com/lookup/shows?imdb={imdb}"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let tvmaze = show["id"].as_u64().context("not on TVmaze")?;
    let episodes: Value = client
        .get(format!("https://api.tvmaze.com/shows/{tvmaze}/episodes"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let videos = episodes
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|ep| {
            let season = ep["season"].as_u64()? as u32;
            let number = ep["number"].as_u64()? as u32;
            Some(VideoEntry {
                id: format!("{imdb}:{season}:{number}"),
                name: None,
                title: ep["name"].as_str().map(str::to_string),
                season: Some(season),
                episode: Some(number),
                released: ep["airdate"].as_str().map(str::to_string),
                thumbnail: ep["image"]["medium"].as_str().map(str::to_string),
                overview: ep["summary"].as_str().map(strip_html).filter(|s| !s.is_empty()),
            })
        })
        .collect();
    Ok(MetaDetail {
        id: imdb.to_string(),
        ty: ty.to_string(),
        name: show["name"].as_str().unwrap_or_default().to_string(),
        description: cinemeta_description
            .or_else(|| show["summary"].as_str().map(strip_html).filter(|s| !s.is_empty())),
        videos,
    })
}

fn tvmaze_item(show: &Value) -> Option<Item> {
    let tvmaze = show["id"].as_u64()?;
    let id = show["externals"]["imdb"]
        .as_str()
        .filter(|s| s.starts_with("tt"))
        .map(str::to_string)
        .unwrap_or_else(|| format!("tvmaze:{tvmaze}"));
    let poster = show["image"]["medium"]
        .as_str()
        .map(str::to_string)
        .or_else(|| id.starts_with("tt").then(|| format!("https://images.metahub.space/poster/medium/{id}/img")));
    Some(Item {
        id,
        ty: "series".into(),
        name: show["name"].as_str()?.to_string(),
        alt: None,
        poster,
        year: show["premiered"].as_str().map(|d| d.chars().take(4).collect()),
        description: show["summary"].as_str().map(strip_html).filter(|s| !s.is_empty()),
        weight: show["weight"].as_f64().unwrap_or(0.0),
    })
}

/// Reality & Variety = Wikidata's list + TVmaze's, deduplicated, by weight.
fn rebuild_reality(data: &mut Data) {
    let mut merged: Vec<Item> = data.reality_wikidata.iter().chain(&data.reality_tvmaze).cloned().collect();
    merged.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    let mut seen = std::collections::HashSet::new();
    merged.retain(|item| seen.insert(item.id.clone()));
    data.reality = merged;
}

/// For `wikidata:` items without a picture, use the lead image of their
/// Japanese (else English) Wikipedia article. Batched: 50 entities per call.
async fn add_wikipedia_images(items: &mut [Item]) {
    let Ok(client) = client() else { return };
    let missing: Vec<String> = items
        .iter()
        .filter(|i| i.poster.is_none())
        .filter_map(|i| i.id.strip_prefix("wikidata:").map(str::to_string))
        .collect();
    let mut images: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for chunk in missing.chunks(50) {
        let url = format!(
            "https://www.wikidata.org/w/api.php?action=wbgetentities&ids={}&props=sitelinks&sitefilter=jawiki|enwiki&format=json",
            chunk.join("|")
        );
        let Ok(response) = client.get(&url).send().await else { continue };
        let Ok(body) = response.json::<Value>().await else { continue };
        let Some(entities) = body["entities"].as_object() else { continue };
        for (site, lang) in [("jawiki", "ja"), ("enwiki", "en")] {
            let titles: Vec<(String, String)> = entities
                .iter()
                .filter(|(q, _)| !images.contains_key(*q))
                .filter_map(|(q, e)| Some((q.clone(), e["sitelinks"][site]["title"].as_str()?.to_string())))
                .collect();
            if titles.is_empty() {
                continue;
            }
            let joined = titles.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("|");
            let Ok(response) = client
                .get(format!("https://{lang}.wikipedia.org/w/api.php"))
                .query(&[
                    ("action", "query"),
                    ("prop", "pageimages"),
                    ("piprop", "thumbnail"),
                    ("pithumbsize", "300"),
                    ("pilicense", "any"),
                    ("redirects", "1"),
                    ("format", "json"),
                    ("titles", joined.as_str()),
                ])
                .send()
                .await
            else {
                continue;
            };
            let Ok(body) = response.json::<Value>().await else { continue };
            // Titles get normalised/redirected; map them back.
            let mut renamed: std::collections::HashMap<String, String> = std::collections::HashMap::new();
            for key in ["normalized", "redirects"] {
                for pair in body["query"][key].as_array().into_iter().flatten() {
                    if let (Some(from), Some(to)) = (pair["from"].as_str(), pair["to"].as_str()) {
                        renamed.insert(from.to_string(), to.to_string());
                    }
                }
            }
            let mut thumbs: std::collections::HashMap<String, String> = std::collections::HashMap::new();
            for page in body["query"]["pages"].as_object().into_iter().flatten().map(|(_, p)| p) {
                if let (Some(title), Some(src)) = (page["title"].as_str(), page["thumbnail"]["source"].as_str()) {
                    thumbs.insert(title.to_string(), src.to_string());
                }
            }
            for (q, title) in titles {
                let mut key = title.clone();
                for _ in 0..2 {
                    if let Some(next) = renamed.get(&key) {
                        key = next.clone();
                    }
                }
                if let Some(src) = thumbs.get(&key) {
                    images.insert(q, src.clone());
                }
            }
        }
    }
    for item in items.iter_mut().filter(|i| i.poster.is_none()) {
        if let Some(src) = item.id.strip_prefix("wikidata:").and_then(|q| images.get(q)) {
            item.poster = Some(src.clone());
        }
    }
}

async fn retry<F, Fut>(query: F) -> Result<Vec<Item>>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<Vec<Item>>>,
{
    match query().await {
        Ok(items) if !items.is_empty() => Ok(items),
        _ => {
            tokio::time::sleep(Duration::from_secs(5)).await;
            query().await
        }
    }
}

/// Of `ids` (IMDb), those whose Wikidata entry lists an original language
/// other than Japanese.
async fn foreign_language(ids: &[String]) -> Result<Vec<String>> {
    let values: Vec<String> = ids.iter().map(|id| format!("\"{id}\"")).collect();
    let rows = sparql(&format!(
        r#"SELECT DISTINCT ?imdb WHERE {{
          VALUES ?imdb {{ {} }}
          ?item wdt:P345 ?imdb; wdt:P364|wdt:P407 ?language.
          FILTER(?language != wd:Q5287)
        }}"#,
        values.join(" ")
    ))
    .await?;
    Ok(rows.iter().filter_map(|row| binding(row, "imdb")).collect())
}

async fn sparql(query: &str) -> Result<Vec<Value>> {
    let response = client()?
        .get("https://query.wikidata.org/sparql")
        .query(&[("format", "json"), ("query", query)])
        .send()
        .await
        .context("contacting Wikidata")?;
    if !response.status().is_success() {
        bail!("Wikidata answered {}", response.status());
    }
    let body: Value = response.json().await?;
    Ok(body["results"]["bindings"].as_array().cloned().unwrap_or_default())
}

fn binding(row: &Value, key: &str) -> Option<String> {
    row[key]["value"].as_str().map(str::to_string)
}

/// Rows → items, one per Wikidata entity (queries can repeat rows).
fn wikidata_items(rows: Vec<Value>, ty: &str, require_imdb: bool) -> Vec<Item> {
    let mut seen = std::collections::HashSet::new();
    rows.into_iter()
        .filter_map(|row| {
            let entity = binding(&row, "item")?.rsplit('/').next()?.to_string();
            if !seen.insert(entity.clone()) {
                return None;
            }
            let imdb = binding(&row, "imdb").filter(|s| s.starts_with("tt"));
            if require_imdb && imdb.is_none() {
                return None;
            }
            let label = binding(&row, "itemLabel")?;
            // Unlabelled entities come back as their Q-id.
            if label.starts_with('Q') && label[1..].chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let ja = binding(&row, "ja");
            let poster = match &imdb {
                Some(tt) => Some(format!("https://images.metahub.space/poster/medium/{tt}/img")),
                None => binding(&row, "image").map(|url| format!("{url}?width=300")),
            };
            let links: f64 = binding(&row, "links").and_then(|l| l.parse().ok()).unwrap_or(0.0);
            Some(Item {
                id: imdb.unwrap_or_else(|| format!("wikidata:{entity}")),
                ty: ty.to_string(),
                alt: ja.filter(|ja| ja != &label),
                name: label,
                poster,
                year: binding(&row, "date").map(|d| d.chars().take(4).collect()),
                description: binding(&row, "description"),
                // Wikipedia language editions → roughly TVmaze's 0–100 weight.
                weight: (links * 2.0).min(99.0),
            })
        })
        .collect()
}

async fn wikidata_reality() -> Result<Vec<Item>> {
    let rows = sparql(
        r#"SELECT ?item ?itemLabel ?ja ?imdb ?image ?date ?links ?description WHERE {
          VALUES ?genre { wd:Q182415 wd:Q1257444 wd:Q622812 wd:Q217101 }
          ?item wdt:P136 ?genre; wdt:P495 wd:Q17; wikibase:sitelinks ?links.
          # Japanese audio: no other original language listed.
          FILTER NOT EXISTS { ?item wdt:P364|wdt:P407 ?other FILTER(?other != wd:Q5287) }
          OPTIONAL { ?item wdt:P345 ?imdb }
          OPTIONAL { ?item wdt:P18 ?image }
          OPTIONAL { ?item wdt:P580 ?date }
          OPTIONAL { ?item rdfs:label ?ja FILTER(LANG(?ja) = "ja") }
          OPTIONAL { ?item schema:description ?description FILTER(LANG(?description) = "en") }
          SERVICE wikibase:label { bd:serviceParam wikibase:language "en,ja". }
        } ORDER BY DESC(?links) LIMIT 400"#,
    )
    .await?;
    Ok(wikidata_items(rows, "series", false))
}

async fn wikidata_films() -> Result<Vec<Item>> {
    let rows = sparql(
        r#"SELECT ?item ?itemLabel ?ja ?imdb ?links (MIN(?released) AS ?date) WHERE {
          ?item wdt:P31 wd:Q11424; wdt:P495 wd:Q17; wdt:P364 wd:Q5287; wikibase:sitelinks ?links.
          FILTER(?links > 6)
          ?item wdt:P345 ?imdb.
          FILTER NOT EXISTS { ?item wdt:P136 wd:Q1107 }
          # Japanese audio: Japanese is the only original language.
          FILTER NOT EXISTS { ?item wdt:P364 ?other FILTER(?other != wd:Q5287) }
          OPTIONAL { ?item wdt:P577 ?released }
          OPTIONAL { ?item rdfs:label ?ja FILTER(LANG(?ja) = "ja") }
          SERVICE wikibase:label { bd:serviceParam wikibase:language "en,ja". }
        } GROUP BY ?item ?itemLabel ?ja ?imdb ?links ORDER BY DESC(?links) LIMIT 600"#,
    )
    .await?;
    Ok(wikidata_items(rows, "movie", true))
}

/// For tests and diagnostics: where the cache lives.
pub fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("japan-catalog.json")
}
