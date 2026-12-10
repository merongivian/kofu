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

use crate::tmdb;
use crate::addons::{SeenTitles, 
    AddonManifest, CatalogDef, ExtraDef, InstalledAddon, MetaDetail, MetaPreview, ResourceKind, VideoEntry,
};

/// Pseudo base URL that marks the built-in add-on in the add-on store.
pub const BASE_URL: &str = "kotoba://japan";
const REFRESH_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);
/// Titles per page: each one's seeders get checked as it's shown, so
/// small pages keep that quick.
const PAGE: usize = 20;
/// The Seeds sort's titles: released in the last this many years.
const SEEDS_YEARS: u32 = 4;
/// The built-in catalogs' era filter.
pub const FILTERS: &[&str] = &["2020s", "2010s", "2000s", "1990s", "Older"];
/// The built-in catalogs' orders (first = default).
/// "Seeds" is done by the app (it needs the stream add-ons): see `seeds`.
/// Here it picks what gets checked: the most popular of the last
/// [`SEEDS_YEARS`] (recent releases are the well-seeded ones; older and
/// newest-but-little-known titles mostly aren't).
pub const SORTS: &[&str] = &["Popular", "Newest", "Oldest", "A–Z", "Seeds"];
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
    /// TVmaze's id, for items from TVmaze (to apply its updates).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tvmaze: Option<u64>,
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
    /// TMDB's most popular Japanese titles, mixed into the lists above.
    #[serde(default)]
    tmdb_dramas: Vec<Item>,
    #[serde(default)]
    tmdb_reality: Vec<Item>,
    #[serde(default)]
    tmdb_films: Vec<Item>,
    #[serde(default)]
    tmdb_at: u64,
    #[serde(default)]
    tmdb_version: u32,
    /// Last TVmaze check for changes (full crawl or update).
    #[serde(default)]
    tvmaze_checked_at: u64,
    /// Last page of TVmaze's show index seen: new shows appear from there.
    #[serde(default)]
    tvmaze_last_page: u32,
}

pub struct JapanCatalog {
    path: PathBuf,
    data: RwLock<Data>,
    refreshing: Mutex<()>,
    /// The key saved in Settings; else the built-in one (`tmdb::builtin_key`).
    tmdb_key: std::sync::RwLock<Option<String>>,
    /// Recent TMDB searches: the three catalogs search at once, one request.
    tmdb_searches: Mutex<std::collections::HashMap<String, (std::time::Instant, Arc<Vec<tmdb::Found>>)>>,
    /// TVmaze's changes were checked since the app opened.
    tvmaze_checked: std::sync::atomic::AtomicBool,
    /// Netflix ids found on Wikidata, by catalog id (None: it has none).
    netflix_ids: Mutex<std::collections::HashMap<String, Option<String>>>,
}

/// TMDB's lists are refreshed on launch unless this recent.
const TMDB_REFRESH_AFTER: Duration = Duration::from_secs(3600);

/// Bump to refetch the TMDB lists (e.g. a new ordering).
const TMDB_LIST_VERSION: u32 = 2;

/// TMDB pages per list in the weekly refresh (20 titles each).
const TMDB_PAGES: u32 = 50;

/// How long a TMDB search is reused.
const TMDB_SEARCH_TTL: Duration = Duration::from_secs(600);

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
            description: Some("Japanese dramas, reality & variety, and films. Data: TVmaze, Wikidata, TMDB.".into()),
            version: "1.0.0".into(),
            logo: None,
            types: vec!["series".into(), "movie".into()],
            catalogs: vec![
                catalog("series", "jp.dramas", "Japanese Dramas"),
                catalog("series", "jp.reality", "Japanese Reality & Variety"),
                catalog("movie", "jp.films", "Japanese Films"),
            ],
            resources: vec![ResourceKind::Catalog, ResourceKind::Meta],
            id_prefixes: vec!["tvmaze:".into(), "wikidata:".into(), "tmdb:".into()],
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
        if data.tmdb_version < TMDB_LIST_VERSION {
            data.tmdb_at = 0;
            data.tmdb_version = TMDB_LIST_VERSION;
        }
        Arc::new(Self {
            path,
            data: RwLock::new(data),
            refreshing: Mutex::new(()),
            tmdb_key: std::sync::RwLock::new(None),
            tmdb_searches: Mutex::new(Default::default()),
            tvmaze_checked: std::sync::atomic::AtomicBool::new(false),
            netflix_ids: Mutex::new(Default::default()),
        })
    }

    /// The TMDB key from Settings (None = use the built-in one).
    pub fn set_tmdb_key(&self, key: Option<String>) {
        let key = key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
        if let Ok(mut current) = self.tmdb_key.write() {
            *current = key;
        }
    }

    fn tmdb(&self) -> Option<tmdb::Tmdb> {
        let user = self.tmdb_key.read().ok().and_then(|key| key.clone());
        let key = user.or_else(|| tmdb::builtin_key().map(str::to_string))?;
        tmdb::Tmdb::new(&key).ok()
    }

    /// TMDB titles for a search, shared by the three catalogs for a while.
    async fn tmdb_search(&self, query: &str) -> Arc<Vec<tmdb::Found>> {
        let Some(tmdb) = self.tmdb() else { return Arc::default() };
        let key = search_key(query);
        // Held across the request so the other catalogs wait and reuse it.
        let mut cache = self.tmdb_searches.lock().await;
        cache.retain(|_, (at, _)| at.elapsed() < TMDB_SEARCH_TTL);
        if let Some((_, found)) = cache.get(&key) {
            return found.clone();
        }
        let found = Arc::new(tmdb.search(query).await.unwrap_or_default());
        cache.insert(key, (std::time::Instant::now(), found.clone()));
        found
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
        // Before TVmaze: a minute, while a full crawl can take minutes.
        let tmdb_at = self.data.read().await.tmdb_at;
        if now().saturating_sub(tmdb_at) > TMDB_REFRESH_AFTER.as_secs() {
            if let Some(tmdb) = self.tmdb() {
                if let Err(err) = self.fetch_tmdb(&tmdb).await {
                    eprintln!("tmdb catalog: {err:#}");
                }
            }
        }
        // TVmaze: its changes on every launch; the whole index only when the
        // update feed can't cover the gap (a month), or never crawled. (Old
        // caches have no check date, so they crawl once: that's what records
        // each item's TVmaze id, which updates are matched by.)
        let checked_at = self.data.read().await.tvmaze_checked_at;
        if crawling || tvmaze_at == 0 || now().saturating_sub(checked_at) > 30 * 86_400 {
            self.crawl_tvmaze().await?;
            self.tvmaze_checked.store(true, std::sync::atomic::Ordering::Relaxed);
        } else if !self.tvmaze_checked.swap(true, std::sync::atomic::Ordering::Relaxed) {
            if let Err(err) = self.update_tvmaze().await {
                eprintln!("tvmaze updates: {err:#}");
                self.tvmaze_checked.store(false, std::sync::atomic::Ordering::Relaxed); // retry later
            }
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

    /// TMDB's most popular Japanese live-action series and films. Only ones
    /// with an IMDb id are kept: that's what stream add-ons search by.
    async fn fetch_tmdb(&self, tmdb: &tmdb::Tmdb) -> Result<()> {
        let tv = tmdb.discover(tmdb::Kind::Tv, TMDB_PAGES).await?;
        let films = tmdb.discover(tmdb::Kind::Movie, TMDB_PAGES).await?;
        let mut data = self.data.write().await;
        data.tmdb_dramas = tmdb_items(&tv, Some(false));
        data.tmdb_reality = tmdb_items(&tv, Some(true));
        data.tmdb_films = tmdb_items(&films, None);
        data.tmdb_at = now();
        drop(data);
        self.save().await;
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
                match tvmaze_listing(show) {
                    Some((false, item)) => dramas.push(item),
                    Some((true, item)) => reality.push(item),
                    None => {}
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
        // Where new shows will appear (TVmaze adds them at the end).
        data.tvmaze_last_page = page.saturating_sub(1);
        data.tvmaze_next_page = 0;
        data.tvmaze_at = now();
        data.tvmaze_checked_at = now();
        drop(data);
        self.save().await;
        Ok(())
    }

    /// Since the last check: refetch the Japanese shows TVmaze changed, and
    /// read the end of its index for new ones. A few requests, not a crawl.
    async fn update_tvmaze(&self) -> Result<()> {
        let client = client()?;
        let (checked, mut page, known) = {
            let data = self.data.read().await;
            let known: std::collections::HashSet<u64> =
                data.dramas.iter().chain(&data.reality_tvmaze).filter_map(|item| item.tvmaze).collect();
            (data.tvmaze_checked_at, data.tvmaze_last_page, known)
        };
        let started = now();
        let since = match started.saturating_sub(checked) {
            age if age <= 86_400 => "day",
            age if age <= 7 * 86_400 => "week",
            _ => "month",
        };
        let updates: std::collections::HashMap<String, u64> = client
            .get(format!("https://api.tvmaze.com/updates/shows?since={since}"))
            .send()
            .await
            .context("contacting TVmaze")?
            .error_for_status()?
            .json()
            .await?;
        let changed: Vec<u64> = updates
            .iter()
            .filter(|(_, at)| **at > checked)
            .filter_map(|(id, _)| id.parse().ok())
            .filter(|id| known.contains(id))
            .collect();

        // Fetched first, applied in one go.
        let mut fetched: Vec<(u64, Option<(bool, Item)>)> = Vec::new();
        for id in changed {
            let response = client.get(format!("https://api.tvmaze.com/shows/{id}")).send().await?;
            if response.status().is_success() {
                let show: Value = response.json().await?;
                fetched.push((id, tvmaze_listing(&show)));
            }
            tokio::time::sleep(Duration::from_millis(600)).await; // TVmaze: 20 req / 10 s
        }
        let mut added = Vec::new();
        loop {
            let response = client.get(format!("https://api.tvmaze.com/shows?page={page}")).send().await?;
            match response.status().as_u16() {
                404 => break,
                429 => {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    continue;
                }
                200 => {}
                code => bail!("TVmaze answered {code}"),
            }
            let shows: Vec<Value> = response.json().await?;
            added.extend(shows.iter().filter_map(tvmaze_listing));
            page += 1;
            tokio::time::sleep(Duration::from_millis(600)).await;
        }

        let mut data = self.data.write().await;
        let updated = fetched.len();
        for (id, listing) in fetched {
            data.dramas.retain(|item| item.tvmaze != Some(id));
            data.reality_tvmaze.retain(|item| item.tvmaze != Some(id));
            match listing {
                Some((false, item)) => data.dramas.push(item),
                Some((true, item)) => data.reality_tvmaze.push(item),
                None => {} // no longer one we list
            }
        }
        let mut new = 0;
        for (reality, item) in added {
            let list = if reality { &mut data.reality_tvmaze } else { &mut data.dramas };
            if !list.iter().any(|existing| existing.tvmaze == item.tvmaze) {
                list.push(item);
                new += 1;
            }
        }
        data.dramas.sort_by(|a, b| b.weight.total_cmp(&a.weight));
        rebuild_reality(&mut data);
        data.tvmaze_last_page = page.saturating_sub(1);
        data.tvmaze_checked_at = started;
        drop(data);
        self.save().await;
        eprintln!("japan catalog: TVmaze {updated} updated, {new} new");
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
        let mut items = self.local_catalog(id, search, filter, sort, skip).await;
        // Searching: add what TMDB knows that the cached lists don't (the
        // lesser-known shows), filed under the catalog they belong to.
        if let (Some(query), 0) = (search.filter(|q| !q.trim().is_empty()), skip) {
            let found = self.tmdb_search(query).await;
            let wanted = |f: &tmdb::Found| match id {
                "jp.dramas" => f.kind == tmdb::Kind::Tv && !f.unscripted,
                "jp.reality" => f.kind == tmdb::Kind::Tv && f.unscripted,
                "jp.films" => f.kind == tmdb::Kind::Movie,
                _ => false,
            };
            let era_ok = |f: &tmdb::Found| filter.is_none_or(|era| in_era(f.year.as_deref(), era));
            let mut seen = SeenTitles::default();
            for item in &items {
                seen.first(item);
            }
            // A title already listed under another id (e.g. a tvmaze: entry).
            let names: std::collections::HashSet<String> =
                items.iter().flat_map(|m| m.name.split(" · ")).map(search_key).collect();
            for f in found.iter().filter(|f| wanted(f) && era_ok(f)) {
                if names.contains(&search_key(&f.name)) {
                    continue;
                }
                let meta = MetaPreview {
                    id: f.id(),
                    ty: if f.kind == tmdb::Kind::Movie { "movie" } else { "series" }.to_string(),
                    name: match &f.original {
                        Some(original) => format!("{} · {original}", f.name),
                        None => f.name.clone(),
                    },
                    poster: f.poster.clone(),
                    description: f.overview.clone(),
                    release_info: f.year.clone(),
                };
                if seen.first(&meta) {
                    items.push(meta);
                }
            }
        }
        items
    }

    async fn local_catalog(
        &self,
        id: &str,
        search: Option<&str>,
        filter: Option<&str>,
        sort: Option<&str>,
        skip: usize,
    ) -> Vec<MetaPreview> {
        let data = self.data.read().await;
        let foreign: std::collections::HashSet<&str> = data.foreign.iter().map(String::as_str).collect();
        let (base, extra): (&[Item], &[Item]) = match id {
            "jp.dramas" => (&data.dramas, &data.tmdb_dramas),
            "jp.reality" => (&data.reality, &data.tmdb_reality),
            "jp.films" => (&data.films, &data.tmdb_films),
            _ => return Vec::new(),
        };
        let items = merge_lists(base, extra);
        let needle = search.map(search_key).filter(|s| !s.is_empty());
        let year = |item: &Item| item.year.as_deref().and_then(|y| y.parse::<u32>().ok());
        let era = |item: &Item| filter.is_none_or(|era| in_era(item.year.as_deref(), era));
        let mut matching: Vec<&Item> = items
            .into_iter()
            .filter(|item| match &needle {
                None => true,
                Some(needle) => {
                    search_key(&item.name).contains(needle.as_str())
                        || item.alt.as_deref().is_some_and(|alt| search_key(alt).contains(needle.as_str()))
                }
            })
            .filter(|item| filter.is_none() || era(item))
            .filter(|item| !foreign.contains(item.id.as_str()))
            // Stream add-ons look titles up by IMDb id; without one, only a
            // build's extra sources can find any (by name).
            .filter(|item| item.id.starts_with("tt") || crate::extra::available())
            .collect();
        // Seeds: the most popular recent titles (unless an era is picked
        // or it's a search: then the user's choice stands).
        if sort == Some("Seeds") && filter.is_none() && needle.is_none() {
            let since = this_year().saturating_sub(SEEDS_YEARS);
            matching.retain(|item| year(item).is_some_and(|y| y >= since));
        }
        // Stable sorts: ties keep popularity order. Unknown years go last.
        match sort {
            Some("Newest") => matching.sort_by(|a, b| year(b).cmp(&year(a))),
            Some("Oldest") => matching.sort_by_key(|item| year(item).unwrap_or(u32::MAX)),
            Some("A–Z") => matching.sort_by_key(|item| item.name.to_lowercase()),
            _ => {}
        }
        // Deduplicated over the whole list, so no title repeats across pages.
        let mut seen = SeenTitles::default();
        matching
            .into_iter()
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
            .filter(|meta| seen.first(meta))
            .skip(skip)
            .take(PAGE)
            .collect()
    }

    /// Episode lists for everything in the built-in catalogs, without
    /// depending on other add-ons being installed:
    /// * IMDb ids → Cinemeta's public endpoint, else TVmaze (episode ids in
    ///   `tt…:season:episode` form, which stream add-ons understand);
    /// * `tvmaze:` → TVmaze; `wikidata:` → a bare entry.
    pub async fn meta(&self, ty: &str, id: &str) -> Result<MetaDetail> {
        if id.starts_with("tt") {
            return match imdb_meta(ty, id).await {
                Ok(meta) if !meta.videos.is_empty() || ty == "movie" => Ok(meta),
                // Cinemeta and TVmaze have no episodes: TMDB often does.
                found => match self.tmdb_imdb_meta(ty, id).await {
                    Some(meta) if !meta.videos.is_empty() => Ok(meta),
                    _ => found,
                },
            };
        }
        if let Some(tmdb_id) = id.strip_prefix("tmdb:") {
            let tmdb_id: u64 = tmdb_id.split(':').next().unwrap_or("").parse().context("bad tmdb id")?;
            let tmdb = self.tmdb().context("no TMDB key")?;
            return if ty == "movie" { tmdb.movie(tmdb_id, id).await } else { tmdb.series(tmdb_id, id).await };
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

impl JapanCatalog {
    /// The names a title goes by (Japanese, romaji, English), for searching
    /// torrents by name. From TMDB; empty without a key or a match.
    /// Every name the title goes by, in any language (see [`tmdb::Tmdb::names`]):
    /// for telling its releases from other shows'.
    pub async fn names(&self, ty: &str, id: &str) -> Vec<String> {
        let Some(tmdb) = self.tmdb() else { return Vec::new() };
        match tmdb_entry(&tmdb, ty, id).await {
            Some((kind, tmdb_id)) => tmdb.names(kind, tmdb_id).await.unwrap_or_default(),
            None => Vec::new(),
        }
    }

    /// A title's names (as [`Self::names`]) and, for a series, the episode
    /// a seeders check looks at (see [`crate::seeds::sample_episode`]).
    pub async fn names_and_sample(&self, ty: &str, id: &str) -> (Vec<String>, Option<(u32, u32)>) {
        let Some(tmdb) = self.tmdb() else { return Default::default() };
        let Some((kind, tmdb_id)) = tmdb_entry(&tmdb, ty, id).await else { return Default::default() };
        let found = tmdb.names_and_seasons(kind, tmdb_id).await.unwrap_or_default();
        let sample = match kind {
            tmdb::Kind::Tv => crate::seeds::sample_episode(&found.seasons, found.last_aired),
            tmdb::Kind::Movie => None,
        };
        (found.names, sample)
    }

    /// When an episode first aired (`YYYY-MM-DD`), from its show's episode
    /// list: `id` an episode id (`tt…:1:3`, `tvmaze:7:2026:19`), `show` its
    /// show's. None for films or when unknown.
    pub async fn air_date(&self, id: &str, show: &str) -> Option<String> {
        if id == show {
            return None;
        }
        let meta = self.meta("series", show).await.ok()?;
        let video = meta.videos.iter().find(|v| v.id == id)?;
        let date: String = video.released.as_deref()?.chars().take(10).collect();
        (date.len() == 10).then_some(date)
    }

    /// The names to search a title by (see [`crate::extra`]), Japanese
    /// first. Any catalog id: IMDb/TMDB ones through TMDB; others (TVmaze,
    /// Wikidata) by the catalog's own names, plus TMDB's for its best match.
    pub async fn search_names(&self, ty: &str, id: &str) -> Vec<String> {
        let mut names = if id.starts_with("tt") || id.starts_with("tmdb:") {
            self.names(ty, id).await
        } else {
            let item = {
                let data = self.data.read().await;
                [&data.dramas, &data.reality, &data.films, &data.reality_wikidata, &data.reality_tvmaze]
                    .iter()
                    .flat_map(|list| list.iter())
                    .find(|item| item.id == id)
                    .cloned()
            };
            let mut names: Vec<String> = Vec::new();
            if let Some(item) = item {
                names.extend(item.alt.clone());
                names.push(item.name.clone());
                if let Some(tmdb) = self.tmdb() {
                    if let Some(found) = tmdb.search(&item.name).await.ok().and_then(|f| f.into_iter().next()) {
                        names.extend(tmdb.names(found.kind, found.tmdb).await.unwrap_or_default());
                    }
                }
            }
            names
        };
        let japanese = |n: &String| n.chars().any(|c| matches!(c as u32, 0x3040..=0x30ff | 0x4e00..=0x9fff));
        names.sort_by_key(|n| !japanese(n));
        names
    }

    pub async fn titles(&self, ty: &str, id: &str) -> Vec<String> {
        let Some(tmdb) = self.tmdb() else { return Vec::new() };
        match tmdb_entry(&tmdb, ty, id).await {
            Some((kind, tmdb_id)) => tmdb.titles(kind, tmdb_id).await.unwrap_or_default(),
            None => Vec::new(),
        }
    }

    /// A title's Netflix id (as in netflix.com/title/<id>), from Wikidata's
    /// open data (property P1874), found by IMDb id. None when Wikidata
    /// doesn't have one.
    pub async fn netflix_id(&self, ty: &str, id: &str) -> Option<String> {
        let key = id.split(':').take(2).collect::<Vec<_>>().join(":");
        if let Some(known) = self.netflix_ids.lock().await.get(&key) {
            return known.clone();
        }
        let imdb = if id.starts_with("tt") {
            Some(id.split(':').next().unwrap_or(id).to_string())
        } else {
            match (self.tmdb(), id.strip_prefix("tmdb:").and_then(|rest| rest.split(':').next()?.parse().ok())) {
                (Some(tmdb), Some(tmdb_id)) => {
                    let kind = if ty == "movie" { tmdb::Kind::Movie } else { tmdb::Kind::Tv };
                    tmdb.imdb_id(kind, tmdb_id).await
                }
                _ => None,
            }
        };
        let found = match imdb.filter(|imdb| imdb[2..].chars().all(|c| c.is_ascii_digit())) {
            Some(imdb) => {
                let query = format!("SELECT ?netflix WHERE {{ ?item wdt:P345 \"{imdb}\"; wdt:P1874 ?netflix. }} LIMIT 1");
                match sparql(&query).await {
                    Ok(rows) => rows.first().and_then(|row| binding(row, "netflix")),
                    Err(_) => return None, // don't remember a failed lookup
                }
            }
            None => None,
        };
        self.netflix_ids.lock().await.insert(key, found.clone());
        found
    }

    /// Streaming services (TMDB provider ids) carrying a title in `country`.
    pub async fn providers(&self, ty: &str, id: &str, country: &str) -> Vec<u64> {
        let Some(tmdb) = self.tmdb() else { return Vec::new() };
        match tmdb_entry(&tmdb, ty, id).await {
            Some((kind, tmdb_id)) => tmdb.providers(kind, tmdb_id, country).await.unwrap_or_default(),
            None => Vec::new(),
        }
    }

    /// An IMDb title's episodes from TMDB.
    async fn tmdb_imdb_meta(&self, ty: &str, imdb: &str) -> Option<MetaDetail> {
        let tmdb = self.tmdb()?;
        match tmdb.find_imdb(imdb).await.ok()?? {
            (tmdb::Kind::Tv, tmdb_id) if ty != "movie" => tmdb.series(tmdb_id, imdb).await.ok(),
            _ => None,
        }
    }
}

/// Catalog items from TMDB's popularity list: those with an IMDb id, and
/// (for series) only unscripted ones or only dramas.
fn tmdb_items(found: &[tmdb::Found], unscripted: Option<bool>) -> Vec<Item> {
    let total = found.len().max(1) as f64;
    // Two TMDB entries can share an IMDb id (a split-off special), and a
    // title can shift pages while they're fetched: keep its best rank.
    let mut seen = std::collections::HashSet::new();
    found
        .iter()
        .enumerate()
        .filter(|(_, f)| f.imdb.is_some() && unscripted.is_none_or(|u| f.unscripted == u))
        .filter(|(_, f)| seen.insert(f.id()))
        .map(|(rank, f)| Item {
            id: f.id(),
            ty: if f.kind == tmdb::Kind::Movie { "movie" } else { "series" }.to_string(),
            name: f.name.clone(),
            alt: f.original.clone(),
            poster: f.poster.clone(),
            year: f.year.clone(),
            description: f.overview.clone(),
            // Popularity as a 1 → 0 scale.
            weight: 1.0 - rank as f64 / total,
            tvmaze: None,
        })
        .collect()
}

/// A catalog list with TMDB's titles mixed in by rank: an item 10% down
/// TMDB's popularity list lands about 10% down the other list. Titles
/// already there aren't added twice.
fn merge_lists<'a>(base: &'a [Item], extra: &'a [Item]) -> Vec<&'a Item> {
    let mut known: std::collections::HashSet<&str> = base.iter().map(|item| item.id.as_str()).collect();
    let position = |index: usize, len: usize| index as f64 / len.max(1) as f64;
    let mut ranked: Vec<(f64, &Item)> = base.iter().enumerate().map(|(i, item)| (position(i, base.len()), item)).collect();
    ranked.extend(
        extra
            .iter()
            .enumerate()
            .filter(|(_, item)| known.insert(item.id.as_str()))
            .map(|(i, item)| (position(i, extra.len()), item)),
    );
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0)); // stable: ties keep base first
    ranked.into_iter().map(|(_, item)| item).collect()
}

/// TMDB's entry for a catalog id: `tmdb:<id>` directly, an IMDb id
/// (`tt…`, episode suffix ignored) through TMDB's lookup.
async fn tmdb_entry(tmdb: &tmdb::Tmdb, ty: &str, id: &str) -> Option<(tmdb::Kind, u64)> {
    if let Some(rest) = id.strip_prefix("tmdb:") {
        let kind = if ty == "movie" { tmdb::Kind::Movie } else { tmdb::Kind::Tv };
        rest.split(':').next().and_then(|n| n.parse().ok()).map(|n| (kind, n))
    } else if id.starts_with("tt") {
        tmdb.find_imdb(id.split(':').next().unwrap_or(id)).await.ok().flatten()
    } else {
        None
    }
}

/// The current year (UTC, close enough for picking recent titles).
fn this_year() -> u32 {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    1970 + (secs / 31_556_952) as u32
}

/// Does a release year fall in one of [`FILTERS`]' eras? Unknown years don't.
fn in_era(year: Option<&str>, era: &str) -> bool {
    let Some(y) = year.and_then(|y| y.parse::<u32>().ok()) else { return false };
    match era {
        "2020s" => y >= 2020,
        "2010s" => (2010..2020).contains(&y),
        "2000s" => (2000..2010).contains(&y),
        "1990s" => (1990..2000).contains(&y),
        "Older" => y < 1990,
        _ => true,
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
        tvmaze: Some(tvmaze),
    })
}

/// A TVmaze show we list: Japanese live action, as (is reality/variety, item).
fn tvmaze_listing(show: &Value) -> Option<(bool, Item)> {
    if show["language"].as_str() != Some("Japanese") {
        return None;
    }
    let reality = match show["type"].as_str().unwrap_or("") {
        "Scripted" => false,
        "Reality" | "Variety" | "Talk Show" | "Game Show" | "Documentary" => true,
        _ => return None, // Animation (the anime catalog covers it), Sports, News…
    };
    Some((reality, tvmaze_item(show)?))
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
                tvmaze: None,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> Item {
        Item { id: id.into(), ty: "series".into(), name: id.into(), alt: None, poster: None, year: None, description: None, weight: 0.0, tvmaze: None }
    }

    #[test]
    fn tmdb_titles_mix_in_by_rank_without_duplicates() {
        let base = [item("tt1"), item("tt2"), item("tt3"), item("tt4")];
        let extra = [item("tt2"), item("tt9"), item("tt9")];
        let merged: Vec<&str> = merge_lists(&base, &extra).iter().map(|i| i.id.as_str()).collect();
        // tt9 is a third down TMDB's list: lands a third down; nothing twice.
        assert_eq!(merged, ["tt1", "tt2", "tt9", "tt3", "tt4"]);
    }
}
