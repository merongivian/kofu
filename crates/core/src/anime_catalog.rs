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
//!   thumbnails where AniList has them).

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
/// Items per page handed to the UI (and per AniList request).
const PAGE: usize = 50;
/// Fetched lists are reused this long (rankings move slowly).
const FEED_TTL: u64 = 3600;

/// Orders (first = default) → AniList sort keys.
pub const SORTS: &[(&str, &str)] = &[
    ("Trending", "TRENDING_DESC"),
    ("Popular", "POPULARITY_DESC"),
    ("Top rated", "SCORE_DESC"),
    ("Newest", "START_DATE_DESC"),
    ("A–Z", "TITLE_ROMAJI"),
];

/// The "Show" menu: status/format shortcuts, then AniList genres.
pub const FILTERS: &[&str] = &[
    "Airing now",
    "TV",
    "Movies",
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
                    extra("genre", FILTERS.iter().map(|f| f.to_string()).collect()),
                    extra("sort", SORTS.iter().map(|(label, _)| label.to_string()).collect()),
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

    /// One page of the catalog. `filter` is one of [`FILTERS`], `sort` a
    /// label from [`SORTS`] (default: trending; best match when searching).
    pub async fn catalog(
        &self,
        search: Option<&str>,
        filter: Option<&str>,
        sort: Option<&str>,
        skip: usize,
    ) -> Result<Vec<MetaPreview>> {
        self.ensure_mapping().await?;
        let search = search.map(str::trim).filter(|s| !s.is_empty());
        let sort_key = match sort.and_then(|label| SORTS.iter().find(|(l, _)| *l == label)) {
            Some((_, key)) => *key,
            None if search.is_some() => "SEARCH_MATCH",
            None => SORTS[0].1,
        };
        let feed_key = format!("{sort_key}|{}|{}", filter.unwrap_or(""), search.unwrap_or(""));

        let mut feeds = self.feeds.lock().await;
        feeds.retain(|_, feed| now().saturating_sub(feed.at) < FEED_TTL);
        let feed = feeds
            .entry(feed_key)
            .or_insert_with(|| Feed { items: Vec::new(), next_page: 1, done: false, at: now() });

        // Titles without a Kitsu id are dropped, so a page of AniList results
        // can map to fewer items: keep fetching (a few pages at most).
        let mut requests = 0;
        while feed.items.len() < skip + PAGE && !feed.done && requests < 4 {
            requests += 1;
            let (media, has_next) = self.fetch_page(sort_key, filter, search, feed.next_page).await?;
            feed.next_page += 1;
            feed.done = !has_next;
            let ids = self.ids.read().await;
            for m in media {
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
        filter: Option<&str>,
        search: Option<&str>,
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
        match filter {
            Some("Airing now") => variables["status"] = json!("RELEASING"),
            Some("TV") => variables["formats"] = json!(["TV", "TV_SHORT"]),
            Some("Movies") => variables["formats"] = json!(["MOVIE"]),
            Some(genre) => variables["genre"] = json!(genre),
            None => {}
        }
        let query = r#"
            query ($page: Int, $perPage: Int, $sort: [MediaSort], $search: String, $status: MediaStatus,
                   $formats: [MediaFormat], $genre: String, $startedBefore: FuzzyDateInt) {
              Page(page: $page, perPage: $perPage) {
                pageInfo { hasNextPage }
                # Announced, cancelled or undated shows have nothing to watch;
                # music videos aren't shows.
                media(type: ANIME, isAdult: false, countryOfOrigin: "JP", sort: $sort, search: $search,
                      status: $status, format_in: $formats, format_not_in: [MUSIC], genre: $genre,
                      status_not_in: [NOT_YET_RELEASED, CANCELLED],
                      startDate_greater: 10000000, startDate_lesser: $startedBefore) {
                  id
                  title { romaji english native }
                  description(asHtml: false)
                  coverImage { large }
                  seasonYear
                  startDate { year }
                  format
                }
              }
            }"#;
        let body = anilist(query, variables).await?;
        let page = &body["data"]["Page"];
        let media = page["media"].as_array().cloned().unwrap_or_default();
        let has_next = page["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false);
        Ok((media, has_next))
    }

    /// Show details and episode list for a `kitsu:<id>` title.
    pub async fn meta(&self, id: &str) -> Result<MetaDetail> {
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
                title { romaji english }
                description(asHtml: false)
                format
                episodes
                nextAiringEpisode { episode }
                streamingEpisodes { title thumbnail }
              }
            }"#;
        let body = anilist(query, json!({ "id": anilist_id })).await?;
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
            episodes(media, kitsu)
        };
        Ok(MetaDetail { id: format!("kitsu:{kitsu}"), ty: "anime".into(), name, description, videos })
    }
}

/// Tomorrow as AniList's fuzzy date (YYYYMMDD): only shows that have started.
fn started_before() -> u64 {
    let days = now() / 86_400 + 1;
    // Civil-from-days (Howard Hinnant), enough for a date filter.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year * 10_000 + month * 100 + day) as u64
}

async fn anilist(query: &str, variables: Value) -> Result<Value> {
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
/// episode list ("Episode 3 - Title") when it has them.
fn episodes(media: &Value, kitsu: u32) -> Vec<VideoEntry> {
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
            VideoEntry {
                id: format!("kitsu:{kitsu}:{number}"),
                title,
                name: None,
                season: Some(1),
                episode: Some(number),
                released: None,
                thumbnail,
                overview: None,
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
    use super::*;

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
