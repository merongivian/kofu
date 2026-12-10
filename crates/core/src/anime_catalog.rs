//! Built-in "Anime" catalog, without any API key.
//!
//! * Lists come from AniList's public GraphQL API (Japanese productions only):
//!   real trending/popular/top-rated/newest orders, genre/format filters and
//!   search that understands romaji, English and Japanese titles.
//! * Torrent add-ons look anime up by Kitsu id (`kitsu:<id>` / `kitsu:<id>:<ep>`),
//!   so AniList ids are mapped through Fribb's community anime-lists file
//!   (downloaded once, refreshed weekly). Titles without a Kitsu id are left
//!   out: nothing could play them.
//! * Episode lists come from AniList too (episode count, plus titles and
//!   thumbnails where AniList has them). AniList rarely has stills for
//!   airing seasons, so ani.zip (TheTVDB screenshots, titles, summaries)
//!   and then TVMaze fill the gaps. TVMaze has no AniList ids, so its show
//!   is found by TheTVDB/IMDb id or title and only trusted when an episode
//!   aired within days of AniList's start date.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{Mutex, RwLock};

use crate::addons::{
    AddonManifest, CatalogDef, ExtraDef, InstalledAddon, MetaDetail, MetaPreview, ResourceKind, VideoEntry,
};

/// Pseudo base URL that marks the built-in add-on in the add-on store.
pub const BASE_URL: &str = "kotoba://anime";
const CATALOG_ID: &str = "anime.all";
const ANILIST: &str = "https://graphql.anilist.co";
const MAPPING_URL: &str = "https://raw.githubusercontent.com/Fribb/anime-lists/master/anime-list-full.json";
const MAPPING_REFRESH: u64 = 7 * 24 * 3600;
const ANIZIP: &str = "https://api.ani.zip/mappings";
const TVMAZE: &str = "https://api.tvmaze.com";
/// Items per page handed to the UI (and per AniList request).
/// Titles per page: each one's seeders get checked as it's shown, so
/// small pages keep that quick.
const PAGE: usize = 20;
/// Fetched lists are reused this long (rankings move slowly).
const FEED_TTL: u64 = 3600;
/// Opened shows are reused this long, so reopening one is instant while
/// a newly aired episode still shows up soon.
const META_TTL: u64 = 1800;

/// Orders (first = default) → AniList sort keys.
pub const SORTS: &[(&str, &str)] = &[
    ("Trending", "TRENDING_DESC"),
    ("Popular", "POPULARITY_DESC"),
    ("Top rated", "SCORE_DESC"),
    ("Newest", "START_DATE_DESC"),
    ("A–Z", "TITLE_ROMAJI"),
];

/// AniList genres (the Genre menu).
pub const GENRES: &[&str] = &[
    "Action",
    "Adventure",
    "Comedy",
    "Drama",
    "Fantasy",
    "Horror",
    "Mecha",
    "Music",
    "Mystery",
    "Psychological",
    "Romance",
    "Sci-Fi",
    "Slice of Life",
    "Sports",
    "Supernatural",
    "Thriller",
];

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent("Kotoba/0.1 (Japanese video player; catalog)")
        .timeout(Duration::from_secs(60))
        .build()?)
}

/// AniList descriptions are light HTML (`<br>`, `<i>`) with a few entities.
fn clean_description(text: &str) -> String {
    let with_breaks = text.replace("<br>", "\n").replace("<br />", "\n").replace("<br/>", "\n");
    let mut out = String::new();
    let mut in_tag = false;
    for c in with_breaks.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&mdash;", "—");
    // Collapse the blank lines AniList leaves between paragraphs.
    out.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

/// The add-on as it appears in the Sources list.
pub fn addon() -> InstalledAddon {
    let extra = |name: &str, options: Vec<String>| ExtraDef { name: name.into(), is_required: false, options };
    InstalledAddon {
        base_url: BASE_URL.into(),
        manifest: AddonManifest {
            id: "kotoba.anime".into(),
            name: "Anime (built-in)".into(),
            description: Some("Japanese anime. Data: AniList, Fribb/anime-lists.".into()),
            version: "1.0.0".into(),
            logo: None,
            types: vec!["anime".into()],
            catalogs: vec![CatalogDef {
                ty: "anime".into(),
                id: CATALOG_ID.into(),
                name: "Anime".into(),
                extra: vec![
                    extra("search", Vec::new()),
                    extra("genre", GENRES.iter().map(|f| f.to_string()).collect()),
                    extra("status", vec![AIRING.to_string()]),
                    extra("format", FORMATS.iter().take(2).map(|(label, _)| label.to_string()).collect()),
                    extra("sort", SORTS.iter().map(|(label, _)| label.to_string()).collect()),
                    extra("season", season_options()),
                    extra("day", DAYS.iter().map(|d| d.to_string()).collect()),
                    extra("skip", Vec::new()),
                ],
            }],
            resources: vec![ResourceKind::Catalog, ResourceKind::Meta],
            id_prefixes: vec!["kitsu:".into()],
        },
    }
}

pub fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("anime-ids.json")
}

/// AniList ↔ Kitsu ids, saved compactly.
#[derive(Default, Serialize, Deserialize)]
struct Mapping {
    at: u64,
    /// (anilist, kitsu) pairs.
    pairs: Vec<(u32, u32)>,
}

#[derive(Default)]
struct Ids {
    to_kitsu: HashMap<u32, u32>,
    to_anilist: HashMap<u32, u32>,
    at: u64,
}

impl Ids {
    fn from_mapping(mapping: &Mapping) -> Self {
        Self {
            to_kitsu: mapping.pairs.iter().copied().collect(),
            to_anilist: mapping.pairs.iter().map(|&(a, k)| (k, a)).collect(),
            at: mapping.at,
        }
    }
}

/// One list (sort + filter + search) fetched so far, page by page.
struct Feed {
    items: Vec<MetaPreview>,
    next_page: u32,
    done: bool,
    at: u64,
}

pub struct AnimeCatalog {
    path: PathBuf,
    ids: RwLock<Ids>,
    /// Serializes mapping downloads.
    mapping_lock: Mutex<()>,
    feeds: Mutex<HashMap<String, Feed>>,
    /// Opened shows' details, reused for `META_TTL`.
    metas: Mutex<HashMap<String, Opened>>,
    /// AniList id → matching TVMaze show, kept on disk: finding it is the
    /// slow part of a TVMaze fill and it never changes.
    tvmaze_ids: Mutex<Option<HashMap<u32, u64>>>,
}

struct Opened {
    at: u64,
    meta: MetaDetail,
    /// What a TVMaze fill needs, while some episodes still lack stills.
    pending: Option<Pending>,
}

#[derive(Clone)]
struct Pending {
    anilist_id: u32,
    media: Value,
    mappings: Value,
}

#[derive(Deserialize)]
struct FribbEntry {
    #[serde(default)]
    anilist_id: Option<u32>,
    #[serde(default)]
    kitsu_id: Option<u32>,
}

impl AnimeCatalog {
    pub fn open(path: PathBuf) -> Arc<Self> {
        let mapping: Mapping = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Arc::new(Self {
            path,
            ids: RwLock::new(Ids::from_mapping(&mapping)),
            mapping_lock: Mutex::new(()),
            feeds: Mutex::new(HashMap::new()),
            metas: Mutex::new(HashMap::new()),
            tvmaze_ids: Mutex::new(None),
        })
    }

    /// Download the id mapping when missing or a week old. Callers that need
    /// ids wait for the first download; later refreshes keep the old copy
    /// usable until the new one lands.
    async fn ensure_mapping(&self) -> Result<()> {
        if now().saturating_sub(self.ids.read().await.at) < MAPPING_REFRESH {
            return Ok(());
        }
        let _guard = self.mapping_lock.lock().await;
        if now().saturating_sub(self.ids.read().await.at) < MAPPING_REFRESH {
            return Ok(()); // someone else just refreshed it
        }
        let entries: Vec<FribbEntry> = client()?
            .get(MAPPING_URL)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
            .context("reading the anime id list")?;
        let mapping = Mapping {
            at: now(),
            pairs: entries.into_iter().filter_map(|e| Some((e.anilist_id?, e.kitsu_id?))).collect(),
        };
        if mapping.pairs.is_empty() {
            bail!("the anime id list came back empty");
        }
        if let Ok(bytes) = serde_json::to_vec(&mapping) {
            let tmp = self.path.with_extension("json.tmp");
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
        *self.ids.write().await = Ids::from_mapping(&mapping);
        Ok(())
    }

    /// Fetch the mapping early (app start), so the first visit is quick.
    pub fn refresh_in_background(self: &Arc<Self>) {
        let this = self.clone();
        tokio::spawn(async move {
            let _ = this.ensure_mapping().await;
        });
    }

    /// One page of the catalog. `sort` is a label from [`SORTS`] (default:
    /// trending; best match when searching); see [`Filters`] for the rest.
    pub async fn catalog(
        &self,
        search: Option<&str>,
        sort: Option<&str>,
        skip: usize,
        filters: Filters<'_>,
    ) -> Result<Vec<MetaPreview>> {
        // Older "Show" menu values arrive as a genre.
        let (genre, mut airing, mut format) = match filters.genre {
            Some(AIRING) => (None, true, None),
            Some(label) if FORMATS.iter().any(|(l, _)| *l == label) => (None, false, Some(label)),
            genre => (genre.filter(|g| GENRES.contains(g)), false, None),
        };
        airing |= filters.status == Some(AIRING);
        format = format.or(filters.format);
        let formats = format.and_then(|label| FORMATS.iter().find(|(l, _)| *l == label)).map(|(_, f)| *f);
        let filter = genre;
        let season = filters.season.and_then(parse_season);
        let day = filters.day.filter(|d| DAYS.contains(d));
        self.ensure_mapping().await?;
        let search = search.map(str::trim).filter(|s| !s.is_empty());
        let sort_key = match sort.and_then(|label| SORTS.iter().find(|(l, _)| *l == label)) {
            Some((_, key)) => *key,
            None if search.is_some() => "SEARCH_MATCH",
            None => SORTS[0].1,
        };
        let feed_key = format!(
            "{sort_key}|{}|{}|{season:?}|{}|{airing}|{formats:?}",
            filter.unwrap_or(""),
            search.unwrap_or(""),
            day.unwrap_or("")
        );

        let mut feeds = self.feeds.lock().await;
        feeds.retain(|_, feed| now().saturating_sub(feed.at) < FEED_TTL);
        let feed = feeds
            .entry(feed_key)
            .or_insert_with(|| Feed { items: Vec::new(), next_page: 1, done: false, at: now() });

        // Titles without a Kitsu id are dropped, so a page of AniList results
        // can map to fewer items: keep fetching (a few pages at most; more
        // for one weekday, which keeps about one show in seven).
        let max_requests = if day.is_some() { 10 } else { 4 };
        let mut requests = 0;
        while feed.items.len() < skip + PAGE && !feed.done && requests < max_requests {
            requests += 1;
            // An air day only means something for shows still airing.
            let airing = airing || day.is_some();
            let (media, has_next) = self.fetch_page(sort_key, filter, formats, search, season, airing, feed.next_page).await?;
            feed.next_page += 1;
            feed.done = !has_next;
            let ids = self.ids.read().await;
            for m in media {
                if let Some(day) = day {
                    let airs = m["nextAiringEpisode"]["airingAt"].as_i64().map(japan_weekday);
                    if airs != Some(day) {
                        continue;
                    }
                }
                if let Some(item) = preview(&m, &ids.to_kitsu) {
                    if !feed.items.iter().any(|existing| existing.id == item.id) {
                        feed.items.push(item);
                    }
                }
            }
        }
        Ok(feed.items.iter().skip(skip).take(PAGE).cloned().collect())
    }

    async fn fetch_page(
        &self,
        sort: &str,
        genre: Option<&str>,
        formats: Option<&[&str]>,
        search: Option<&str>,
        season: Option<(&'static str, i64)>,
        airing: bool,
        page: u32,
    ) -> Result<(Vec<Value>, bool)> {
        let mut variables = json!({
            "page": page,
            "perPage": PAGE,
            "sort": [sort],
            "startedBefore": started_before(),
        });
        if let Some(search) = search {
            variables["search"] = json!(search);
        }
        if let Some(genre) = genre {
            variables["genre"] = json!(genre);
        }
        if let Some(formats) = formats {
            variables["formats"] = json!(formats);
        }
        if let Some((name, year)) = season {
            variables["season"] = json!(name);
            variables["seasonYear"] = json!(year);
        }
        if airing {
            variables["status"] = json!("RELEASING");
        }
        let query = r#"
            query ($page: Int, $perPage: Int, $sort: [MediaSort], $search: String, $status: MediaStatus,
                   $formats: [MediaFormat], $genre: String, $startedBefore: FuzzyDateInt,
                   $season: MediaSeason, $seasonYear: Int) {
              Page(page: $page, perPage: $perPage) {
                pageInfo { hasNextPage }
                # Announced, cancelled or undated shows have nothing to watch;
                # music videos aren't shows.
                media(type: ANIME, isAdult: false, countryOfOrigin: "JP", sort: $sort, search: $search,
                      status: $status, format_in: $formats, format_not_in: [MUSIC], genre: $genre,
                      season: $season, seasonYear: $seasonYear,
                      status_not_in: [NOT_YET_RELEASED, CANCELLED],
                      startDate_greater: 10000000, startDate_lesser: $startedBefore) {
                  id
                  title { romaji english native }
                  description(asHtml: false)
                  coverImage { large }
                  seasonYear
                  startDate { year }
                  format
                  nextAiringEpisode { airingAt }
                }
              }
            }"#;
        let body = anilist(query, variables).await?;
        let page = &body["data"]["Page"];
        let media = page["media"].as_array().cloned().unwrap_or_default();
        let has_next = page["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false);
        Ok((media, has_next))
    }

    /// Show details and episode list for a `kitsu:<id>` title, from AniList
    /// and ani.zip. Stills they lack come later from `episode_art`, so the
    /// list shows without waiting on TVMaze.
    pub async fn meta(&self, id: &str) -> Result<MetaDetail> {
        {
            let mut metas = self.metas.lock().await;
            metas.retain(|_, opened| now().saturating_sub(opened.at) < META_TTL);
            if let Some(opened) = metas.get(id) {
                return Ok(opened.meta.clone());
            }
        }
        let (meta, pending) = self.fetch_meta(id).await?;
        self.metas.lock().await.insert(id.to_string(), Opened { at: now(), meta: meta.clone(), pending });
        Ok(meta)
    }

    /// The episode list with missing stills filled from TVMaze, when it has
    /// them. Cheap when nothing is missing or it was already filled.
    pub async fn episode_art(&self, id: &str) -> Result<Vec<VideoEntry>> {
        let cached = self.metas.lock().await.get(id).map(|o| (o.meta.videos.clone(), o.pending.clone()));
        let (mut videos, pending) = match cached {
            Some(found) => found,
            None => {
                self.meta(id).await?;
                let metas = self.metas.lock().await;
                let opened = metas.get(id).context("show details expired")?;
                (opened.meta.videos.clone(), opened.pending.clone())
            }
        };
        let Some(pending) = pending else { return Ok(videos) };

        let known = self.tvmaze_ids().await.get(&pending.anilist_id).copied();
        let matched = fill_from_tvmaze(&mut videos, &pending.media, &pending.mappings, known).await;
        if let Some(show) = matched.filter(|show| known != Some(*show)) {
            let mut ids = self.tvmaze_ids.lock().await;
            let ids = ids.get_or_insert_with(HashMap::new);
            ids.insert(pending.anilist_id, show);
            if let Ok(bytes) = serde_json::to_vec(&*ids) {
                let _ = std::fs::write(self.tvmaze_path(), bytes);
            }
        }
        if let Some(opened) = self.metas.lock().await.get_mut(id) {
            opened.meta.videos = videos.clone();
            opened.pending = None;
        }
        Ok(videos)
    }

    fn tvmaze_path(&self) -> PathBuf {
        self.path.with_file_name("anime-tvmaze.json")
    }

    async fn tvmaze_ids(&self) -> HashMap<u32, u64> {
        let mut ids = self.tvmaze_ids.lock().await;
        ids.get_or_insert_with(|| {
            std::fs::read(self.tvmaze_path())
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        })
        .clone()
    }

    /// The names an anime goes by (native, romaji, English, short
    /// synonyms), for searching torrents by name.
    pub async fn titles(&self, id: &str) -> Result<Vec<String>> {
        let kitsu: u32 = id
            .strip_prefix("kitsu:")
            .and_then(|rest| rest.split(':').next())
            .and_then(|n| n.parse().ok())
            .context("not a Kitsu id")?;
        self.ensure_mapping().await?;
        let anilist_id = *self.ids.read().await.to_anilist.get(&kitsu).context("no AniList entry for this title")?;
        let query = r#"
            query ($id: Int) {
              Media(id: $id, type: ANIME) { title { native romaji english } synonyms }
            }"#;
        let body = anilist(query, json!({ "id": anilist_id })).await?;
        let media = &body["data"]["Media"];
        let mut titles: Vec<String> = Vec::new();
        let names = ["native", "romaji", "english"].iter().filter_map(|k| media["title"][k].as_str().map(str::to_string));
        let synonyms = media["synonyms"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string));
        for title in names.chain(synonyms) {
            if title.chars().count() <= 40 && !titles.iter().any(|t: &String| t.eq_ignore_ascii_case(&title)) {
                titles.push(title);
            }
        }
        Ok(titles)
    }

    async fn fetch_meta(&self, id: &str) -> Result<(MetaDetail, Option<Pending>)> {
        let kitsu: u32 = id
            .strip_prefix("kitsu:")
            .and_then(|rest| rest.split(':').next())
            .and_then(|n| n.parse().ok())
            .context("not a Kitsu id")?;
        self.ensure_mapping().await?;
        let anilist_id = *self.ids.read().await.to_anilist.get(&kitsu).context("no AniList entry for this title")?;
        let query = r#"
            query ($id: Int) {
              Media(id: $id, type: ANIME) {
                title { romaji english native }
                description(asHtml: false)
                startDate { year month day }
                format
                episodes
                nextAiringEpisode { episode }
                streamingEpisodes { title thumbnail }
              }
            }"#;
        let (body, anizip) = tokio::join!(anilist(query, json!({ "id": anilist_id })), anizip(anilist_id));
        let body = body?;
        let media = &body["data"]["Media"];
        let name = media["title"]["romaji"]
            .as_str()
            .or(media["title"]["english"].as_str())
            .unwrap_or_default()
            .to_string();
        let description = media["description"].as_str().map(clean_description).filter(|s| !s.is_empty());

        // Movies are one video: streams are asked for the bare id.
        let videos = if media["format"].as_str() == Some("MOVIE") {
            Vec::new()
        } else {
            episodes(media, kitsu, &anizip_episodes(&anizip))
        };
        let pending = videos.iter().any(|v| v.thumbnail.is_none()).then(|| Pending {
            anilist_id,
            media: media.clone(),
            mappings: anizip["mappings"].clone(),
        });
        Ok((MetaDetail { id: format!("kitsu:{kitsu}"), ty: "anime".into(), name, description, videos }, pending))
    }
}

async fn get_json(url: &str) -> Result<Value> {
    Ok(client()?.get(url).send().await?.error_for_status()?.json().await?)
}

/// ani.zip's record (episodes + other sites' ids); `Null` when it has none
/// or is unreachable (it only adds pictures and text, so failures are quiet).
async fn anizip(anilist_id: u32) -> Value {
    get_json(&format!("{ANIZIP}?anilist_id={anilist_id}")).await.unwrap_or(Value::Null)
}

/// ani.zip's episode details by episode number.
fn anizip_episodes(body: &Value) -> HashMap<u32, Value> {
    body["episodes"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, ep)| Some((key.parse().ok()?, ep.clone())))
        .collect()
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "2026-10-01" → days since the epoch.
fn parse_day(text: &str) -> Option<i64> {
    let mut parts = text.split('-').map(|p| p.parse::<i64>().ok());
    Some(days_from_civil(parts.next()??, parts.next()??, parts.next()??))
}

/// "Koori no Jouheki 2nd Season" → "Koori no Jouheki": TVMaze keeps
/// seasons inside one show.
fn base_title(title: &str) -> String {
    let mut words: Vec<&str> = title.split_whitespace().collect();
    let is_season_word = |w: &str| {
        let lower = w.to_lowercase();
        let lower = lower.trim_matches(|c: char| !c.is_alphanumeric());
        matches!(lower, "season" | "part" | "cour" | "ii" | "iii" | "iv")
            || lower.chars().all(|c| c.is_ascii_digit()) && !lower.is_empty()
            || ["st", "nd", "rd", "th"].iter().any(|s| {
                lower.strip_suffix(s).is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
            })
    };
    while words.len() > 1 && words.last().is_some_and(|w| is_season_word(w)) {
        words.pop();
    }
    let joined = words.join(" ");
    // Native titles: "氷の城壁 第2期".
    match joined.find(" 第") {
        Some(pos) if joined.ends_with('期') => joined[..pos].to_string(),
        _ => joined,
    }
}

/// TVMaze shows that may be this anime: by TheTVDB/IMDb id first, then by
/// title (animation only).
async fn tvmaze_candidates(media: &Value, mappings: &Value) -> Vec<u64> {
    // All lookups at once; results keep this order (ids first, then titles).
    let mut urls = Vec::new();
    for (key, param) in [("thetvdb_id", "thetvdb"), ("imdb_id", "imdb")] {
        match &mappings[key] {
            Value::Number(n) => urls.push(format!("{TVMAZE}/lookup/shows?{param}={n}")),
            Value::String(s) if !s.is_empty() => urls.push(format!("{TVMAZE}/lookup/shows?{param}={s}")),
            _ => {}
        }
    }
    let mut titles: Vec<String> = Vec::new();
    for title in ["english", "romaji", "native"].iter().filter_map(|k| media["title"][k].as_str().map(base_title)) {
        if !title.is_empty() && !titles.contains(&title) {
            titles.push(title);
        }
    }
    urls.extend(titles.iter().map(|t| format!("{TVMAZE}/search/shows?q={}", urlencoding::encode(t))));
    let answers = futures_util::future::join_all(urls.iter().map(|url| get_json(url))).await;
    let mut ids = Vec::new();
    for answer in answers.into_iter().flatten() {
        match answer.as_array() {
            // A search: the top few animated shows.
            Some(results) => ids.extend(
                results
                    .iter()
                    .take(3)
                    .filter(|r| r["show"]["type"] == "Animation")
                    .filter_map(|r| r["show"]["id"].as_u64()),
            ),
            // A lookup: one show.
            None => ids.extend(answer["id"].as_u64()),
        }
    }
    let mut unique = Vec::new();
    for id in ids {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    unique.truncate(4);
    unique
}

/// Fill missing stills (and text) from TVMaze. AniList splits seasons into
/// separate entries while TVMaze keeps one show, so episode 1 is the TVMaze
/// episode that aired within 3 days of AniList's start date. `known` is a
/// show matched before (tried first, skipping the search). Returns the
/// show that matched.
async fn fill_from_tvmaze(videos: &mut [VideoEntry], media: &Value, mappings: &Value, known: Option<u64>) -> Option<u64> {
    let start = &media["startDate"];
    let start = days_from_civil(start["year"].as_i64()?, start["month"].as_i64()?, start["day"].as_i64()?);
    if let Some(show) = known {
        if fill_from_show(videos, show, start).await {
            return Some(show);
        }
    }
    for show in tvmaze_candidates(media, mappings).await {
        if Some(show) != known && fill_from_show(videos, show, start).await {
            return Some(show);
        }
    }
    None
}

/// Fill from one TVMaze show if one of its episodes aired near `start`.
async fn fill_from_show(videos: &mut [VideoEntry], show: u64, start: i64) -> bool {
    let Ok(list) = get_json(&format!("{TVMAZE}/shows/{show}/episodes")).await else { return false };
    let mut aired: Vec<(i64, &Value)> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|ep| ep["number"].is_u64())
        .filter_map(|ep| Some((parse_day(ep["airdate"].as_str()?)?, ep)))
        .collect();
    aired.sort_by_key(|(day, _)| *day);
    let Some(first) = aired.iter().position(|(day, _)| (day - start).abs() <= 3) else { return false };
    let text = |v: &Value| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    for video in videos.iter_mut() {
        let Some(number) = video.episode else { continue };
        let Some((_, ep)) = aired.get(first + number as usize - 1) else { break };
        if video.thumbnail.is_none() {
            // "medium" (~8 KB) fits the tile; "original" is ~130 KB.
            video.thumbnail = text(&ep["image"]["medium"]).or_else(|| text(&ep["image"]["original"]));
        }
        if video.title.is_none() {
            video.title = text(&ep["name"]);
        }
        if video.overview.is_none() {
            video.overview = ep["summary"].as_str().map(clean_description).filter(|s| !s.is_empty());
        }
        if video.released.is_none() {
            video.released = text(&ep["airdate"]);
        }
    }
    true
}

/// Tomorrow as AniList's fuzzy date (YYYYMMDD): only shows that have started.
fn started_before() -> u64 {
    let (year, month, day) = civil(now() / 86_400 + 1);
    (year * 10_000 + month * 100 + day) as u64
}

/// The `status` value for shows still airing.
pub const AIRING: &str = "Airing now";
/// The `format` menu → AniList formats. Series: TV, short TV and web
/// series (ONA); "TV" is the older label for it.
pub const FORMATS: &[(&str, &[&str])] = &[
    ("Series", &["TV", "TV_SHORT", "ONA"]),
    ("Movies", &["MOVIE"]),
    ("TV", &["TV", "TV_SHORT", "ONA"]),
];

/// Narrowing a catalog page: each optional, all combinable.
#[derive(Debug, Default, Clone, Copy)]
pub struct Filters<'a> {
    /// One of [`GENRES`].
    pub genre: Option<&'a str>,
    /// [`AIRING`]: only shows still airing.
    pub status: Option<&'a str>,
    /// A label from [`FORMATS`].
    pub format: Option<&'a str>,
    /// A label from [`season_options`] ("Fall 2026").
    pub season: Option<&'a str>,
    /// One of [`DAYS`]: next episode airs that weekday in Japan.
    pub day: Option<&'a str>,
}

/// The "Airs on" menu, in Japan time.
pub const DAYS: &[&str] = &["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
/// AniList's seasons by quarter.
const SEASONS: [(&str, &str); 4] = [("WINTER", "Winter"), ("SPRING", "Spring"), ("SUMMER", "Summer"), ("FALL", "Fall")];
/// How many seasons the Season menu lists (this one and the ones before).
const SEASONS_LISTED: i64 = 12;

/// "Fall 2026", "Summer 2026", … newest first, starting with this season.
pub fn season_options() -> Vec<String> {
    let (year, month, _) = civil(now() / 86_400);
    let current = year * 4 + (month - 1) / 3;
    (0..SEASONS_LISTED)
        .map(|back| {
            let index = current - back;
            format!("{} {}", SEASONS[index.rem_euclid(4) as usize].1, index.div_euclid(4))
        })
        .collect()
}

/// "Fall 2026" → ("FALL", 2026).
fn parse_season(label: &str) -> Option<(&'static str, i64)> {
    let (name, year) = label.split_once(' ')?;
    let (key, _) = SEASONS.iter().find(|(_, label)| *label == name)?;
    Some((key, year.parse().ok()?))
}

/// Weekday of a Unix time in Japan (UTC+9, no daylight saving).
fn japan_weekday(unix: i64) -> &'static str {
    let days = (unix + 9 * 3600).div_euclid(86_400);
    // 1970-01-01 was a Thursday (index 3 in DAYS).
    DAYS[(days + 3).rem_euclid(7) as usize]
}

/// (year, month, day) for days since 1970-01-01.
fn civil(days: u64) -> (i64, i64, i64) {
    // Civil-from-days (Howard Hinnant).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

pub(crate) async fn anilist(query: &str, variables: Value) -> Result<Value> {
    let response = client()?
        .post(ANILIST)
        .json(&json!({ "query": query, "variables": variables }))
        .send()
        .await
        .context("AniList request failed")?;
    if response.status().as_u16() == 429 {
        bail!("AniList is busy (rate limit) — try again in a minute");
    }
    let body: Value = response.error_for_status()?.json().await?;
    if let Some(error) = body["errors"].as_array().and_then(|e| e.first()) {
        bail!("AniList: {}", error["message"].as_str().unwrap_or("error"));
    }
    Ok(body)
}

fn preview(media: &Value, to_kitsu: &HashMap<u32, u32>) -> Option<MetaPreview> {
    let anilist_id = media["id"].as_u64()? as u32;
    let kitsu = to_kitsu.get(&anilist_id)?;
    let title = &media["title"];
    let name = title["romaji"].as_str().or(title["english"].as_str())?.to_string();
    let year = media["seasonYear"].as_u64().or(media["startDate"]["year"].as_u64());
    Some(MetaPreview {
        id: format!("kitsu:{kitsu}"),
        ty: "anime".into(),
        name,
        poster: media["coverImage"]["large"].as_str().map(str::to_string),
        description: media["description"].as_str().map(clean_description).filter(|s| !s.is_empty()),
        release_info: year.map(|y| y.to_string()),
    })
}

/// Episodes 1..N. N is the final count, or the last aired episode while a
/// show is still airing. Titles/thumbnails come from AniList's streaming
/// episode list ("Episode 3 - Title") when it has them, else from ani.zip.
fn episodes(media: &Value, kitsu: u32, extra: &HashMap<u32, Value>) -> Vec<VideoEntry> {
    let streaming = media["streamingEpisodes"].as_array().cloned().unwrap_or_default();
    let mut details: HashMap<u32, (Option<String>, Option<String>)> = HashMap::new();
    for ep in &streaming {
        let Some(title) = ep["title"].as_str() else { continue };
        let Some((number, rest)) = parse_episode_title(title) else { continue };
        details.insert(number, (rest, ep["thumbnail"].as_str().map(str::to_string)));
    }
    let aired = media["nextAiringEpisode"]["episode"].as_u64().map(|next| next.saturating_sub(1) as u32);
    let count = aired
        .or(media["episodes"].as_u64().map(|n| n as u32))
        .unwrap_or_else(|| details.keys().copied().max().unwrap_or(0));
    (1..=count)
        .map(|number| {
            let (title, thumbnail) = details.remove(&number).unwrap_or_default();
            let more = extra.get(&number);
            let text = |v: &Value| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            VideoEntry {
                id: format!("kitsu:{kitsu}:{number}"),
                title: title.or_else(|| more.and_then(|m| text(&m["title"]["en"]))),
                name: None,
                season: Some(1),
                episode: Some(number),
                released: more.and_then(|m| text(&m["airDate"])),
                thumbnail: thumbnail.or_else(|| more.and_then(|m| text(&m["image"]))),
                overview: more.and_then(|m| text(&m["overview"])),
            }
        })
        .collect()
}

/// "Episode 12 - The Title" → (12, Some("The Title")).
fn parse_episode_title(text: &str) -> Option<(u32, Option<String>)> {
    let rest = text.strip_prefix("Episode ")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let number = digits.parse().ok()?;
    let title = rest[digits.len()..].trim_start_matches([' ', '-', ':']).trim();
    Some((number, (!title.is_empty()).then(|| title.to_string())))
}

#[cfg(test)]
mod tests {

    #[test]
    fn seasons_and_air_days() {
        assert_eq!(parse_season("Fall 2026"), Some(("FALL", 2026)));
        assert_eq!(parse_season("Winter 2025"), Some(("WINTER", 2025)));
        assert_eq!(parse_season("Autumn 2026"), None);
        let options = season_options();
        assert_eq!(options.len(), SEASONS_LISTED as usize);
        assert!(options.iter().all(|o| parse_season(o).is_some()));
        // Consecutive, newest first: Winter follows Fall of the year before.
        let order: Vec<_> = options.iter().map(|o| parse_season(o).unwrap()).collect();
        for pair in order.windows(2) {
            let index = |(name, year): (&str, i64)| year * 4 + SEASONS.iter().position(|(k, _)| *k == name).unwrap() as i64;
            assert_eq!(index(pair[0]) - 1, index(pair[1]));
        }
        // Saturday 15:30 UTC (2026-12-05) is already Sunday 00:30 in Japan.
        assert_eq!(japan_weekday(1_796_484_600), "Sunday");
        assert_eq!(japan_weekday(1_796_484_600 - 3600), "Saturday");
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_792), (2026, 12, 5));
    }
    use super::*;

    #[test]
    fn season_suffixes_dropped() {
        assert_eq!(base_title("Koori no Jouheki 2nd Season"), "Koori no Jouheki");
        assert_eq!(base_title("The Ramparts of Ice Season 2"), "The Ramparts of Ice");
        assert_eq!(base_title("氷の城壁 第2期"), "氷の城壁");
        assert_eq!(base_title("Hyouken no Majutsushi ga Sekai wo Suberu II"), "Hyouken no Majutsushi ga Sekai wo Suberu");
        assert_eq!(base_title("86"), "86");
        assert_eq!(parse_day("1970-01-02"), Some(1));
    }

    #[test]
    fn episode_titles() {
        assert_eq!(parse_episode_title("Episode 3 - To You"), Some((3, Some("To You".into()))));
        assert_eq!(parse_episode_title("Episode 12"), Some((12, None)));
        assert_eq!(parse_episode_title("Special"), None);
    }

    #[test]
    fn descriptions() {
        assert_eq!(clean_description("A &amp; B<br><br>\n<i>C</i>"), "A & B\nC");
    }
}
