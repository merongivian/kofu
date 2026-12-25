use std::path::PathBuf;
use std::sync::Arc;

use jp_tv_core::addons::{
    self, AddonStore, CatalogEntry, InstalledAddon, MetaDetail, MetaPreview, StreamResult, VideoEntry,
};
use base64::engine::general_purpose::STANDARD as b64_engine;
use base64::Engine as B64Engine;
use jp_tv_core::dictionary::{self, CatalogEntry as DictionaryCatalogEntry};
use jp_tv_core::identity::{self as media_identity, MediaIdentity};
use jp_tv_core::anime_catalog::{self, AnimeCatalog};
use jp_tv_core::japan_catalog::{self, JapanCatalog};
use jp_tv_core::subtitle_sources::{self, SubtitleCandidate};
use jp_tv_core::{
    episodes, mining, subtitles, Cue, DictionaryInfo, DictionaryStore, Engine, LookupResult, FileView, HlsServer, LineSelection, MineOutcome,
    MinedCard, MiningStore, SessionView, TorrentView,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

mod manga_jobs;
mod sync;
mod manga_reading;
mod web_window;
#[cfg(target_os = "macos")]
mod web_audio;
mod vn;
mod vn_tyrano;
use tokio::sync::{Mutex, OnceCell, RwLock};

struct AppState {
    engine: OnceCell<Arc<Engine>>,
    data_dir: PathBuf,
    addons: RwLock<AddonStore>,
    mining: Mutex<MiningStore>,
    /// In-app playback (HLS transcode server), started on first use.
    hls: OnceCell<Arc<HlsServer>>,
    dictionaries: Arc<DictionaryStore>,
    /// Manga volumes (see `jp_tv_core::manga`).
    manga: Arc<jp_tv_core::manga::MangaLibrary>,
    /// Manga source lists and installed sources (see `jp_tv_core::manga_sources`).
    manga_sources: Arc<jp_tv_core::manga_sources::MangaSources>,
    /// Artists, albums and tracks (metadata; see `jp_tv_core::music_catalog`).
    music_catalog: Arc<jp_tv_core::music_catalog::MusicCatalog>,
    /// YouTube Music search and streams (see `jp_tv_core::youtube_music`).
    /// Plays songs' audio through a local address (see `jp_tv_core::audio_relay`).
    audio_relay: OnceCell<Arc<jp_tv_core::audio_relay::AudioRelay>>,
    youtube_music: Arc<jp_tv_core::youtube_music::YouTubeMusic>,
    /// The manga text reader (OCR), loaded while it's working.
    manga_ocr: Arc<std::sync::Mutex<Option<manga_ocr::MangaOcr>>>,
    /// Chapter downloads and text generation, queued on disk (see `manga_jobs`).
    manga_jobs: manga_jobs::MangaJobs,
    /// What's been read, chapter by chapter (see `manga_reading`).
    manga_reading: Arc<manga_reading::MangaReading>,
    /// The OCR models being downloaded (one download at a time).
    ocr_installing: Arc<std::sync::atomic::AtomicBool>,
    /// Manga sources loaded so far (their programs, running), by id.
    manga_engines: std::sync::Mutex<std::collections::HashMap<String, Arc<std::sync::Mutex<manga_runtime::Source>>>>,
    /// Built-in Japanese dramas / reality / films catalogs (no API key).
    japan: Arc<JapanCatalog>,
    anime: Arc<AnimeCatalog>,
    /// Seeders per title, for the Seeds sort.
    seeds: Arc<jp_tv_core::seeds::Seeds>,
    settings: RwLock<AppSettings>,
    /// What each player session is playing, for subtitle search.
    sessions_identity: Mutex<std::collections::HashMap<String, PlayingIdentity>>,
    /// Identities of library files ("<info_hash>:<file_id>"), so a file first
    /// played from the catalog keeps its exact IDs when replayed.
    library_identities: Mutex<std::collections::HashMap<String, MediaIdentity>>,
    /// Torrent behind the open player; deleted (files too) when it closes.
    playing_torrent: Mutex<Option<usize>>,
    /// Bumped by every `open_player` and by cancelling one: an open whose
    /// number is no longer current stops and cleans up after itself.
    open_generation: std::sync::atomic::AtomicU64,
    /// Machine translation for second subtitles (with its on-disk cache).
    translator: jp_tv_core::translate::Translator,
    /// Where each player session's second subtitles come from, decided once
    /// per session and language.
    secondary: Mutex<std::collections::HashMap<(String, String), SecondarySource>>,
    /// Word splitter for furigana, loaded the first time it's needed.
    furigana: OnceCell<Arc<jp_tv_core::furigana::Furigana>>,
}

#[derive(Clone)]
struct PlayingIdentity {
    identity: MediaIdentity,
    library_key: Option<String>,
}

/// Catalog context sent by the frontend when playing from Discover.
#[derive(serde::Deserialize)]
struct IdentityHint {
    meta_type: String,
    meta_id: String,
    video_id: Option<String>,
    title: String,
}

/// User settings persisted to `<app_data>/settings.json`.
#[derive(Clone, Serialize, serde::Deserialize)]
struct AppSettings {
    /// Personal key from jimaku.cc/account, for downloading Japanese subtitles.
    #[serde(default)]
    jimaku_api_key: Option<String>,
    /// Language of the second subtitles shown beside the Japanese
    /// (`secondary::LANGUAGES` code); None = off.
    #[serde(default)]
    secondary_language: Option<String>,
    /// Machine-translate the Japanese subtitles when no real second
    /// subtitles exist (Google Translate's free web service, then DeepL).
    /// On unless turned off in Settings.
    #[serde(default = "enabled")]
    machine_translation: bool,
    /// The user's DeepL API key, used when Google Translate fails.
    #[serde(default)]
    deepl_api_key: Option<String>,
    /// The user's own TMDB key; None = the one built into the app.
    #[serde(default)]
    tmdb_api_key: Option<String>,
    /// The user's AI services for explanations, in the order to try them
    /// (the next when one fails).
    #[serde(default)]
    ai_providers: Vec<jp_tv_core::ai::AiProvider>,
    /// The Cinemeta add-on (international films and series, once installed
    /// by default) was removed: Kotoba is for Japanese media.
    #[serde(default)]
    cinemeta_removed: bool,
    #[serde(default)]
    japan_catalog_installed: bool,
    #[serde(default)]
    anime_catalog_installed: bool,
    /// The Kitsu add-on (replaced by the built-in anime catalog) was removed.
    #[serde(default)]
    kitsu_removed: bool,
}

fn enabled() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            jimaku_api_key: None,
            secondary_language: None,
            machine_translation: true,
            deepl_api_key: None,
            tmdb_api_key: None,
            ai_providers: Vec::new(),
            cinemeta_removed: false,
            japan_catalog_installed: false,
            anime_catalog_installed: false,
            kitsu_removed: false,
        }
    }
}

/// The Cinemeta add-on, installed by default in earlier versions. The
/// Japanese catalog asks Cinemeta's API for episode lists itself.
const CINEMETA_ADDON: &str = "https://v3-cinemeta.strem.io";

/// The Kitsu add-on, superseded by the built-in anime catalog.
const KITSU_ADDON: &str = "https://anime-kitsu.strem.fun";

fn save_settings_file(state: &AppState, settings: &AppSettings) {
    if let Ok(bytes) = serde_json::to_vec_pretty(settings) {
        let _ = std::fs::write(state.settings_path(), bytes);
    }
}

async fn install_default_catalogs(app: AppHandle) {
    let state = app.state::<AppState>();
    state.japan.refresh_in_background();
    if !state.settings.read().await.japan_catalog_installed {
        {
            let mut store = state.addons.write().await;
            if !store.addons.iter().any(|a| a.base_url == japan_catalog::BASE_URL) {
                // First, so its catalogs lead in Discover.
                store.addons.insert(0, japan_catalog::addon());
                let _ = store.save(&state.addons_path());
            }
        }
        let mut settings = state.settings.write().await;
        settings.japan_catalog_installed = true;
        if let Ok(bytes) = serde_json::to_vec_pretty(&*settings) {
            let _ = std::fs::write(state.settings_path(), bytes);
        }
        drop(settings);
        let _ = app.emit("addons-changed", ());
    }

    // Built-in anime catalog (once), replacing the Kitsu add-on (once).
    state.anime.refresh_in_background();
    let (install_anime, drop_kitsu) = {
        let settings = state.settings.read().await;
        (!settings.anime_catalog_installed, !settings.kitsu_removed)
    };
    if install_anime || drop_kitsu {
        {
            let mut store = state.addons.write().await;
            if drop_kitsu {
                store.addons.retain(|a| !a.base_url.starts_with(KITSU_ADDON));
            }
            if install_anime && !store.addons.iter().any(|a| a.base_url == anime_catalog::BASE_URL) {
                // Right after the Japan catalogs in Discover.
                let at = store.addons.iter().position(|a| a.base_url == japan_catalog::BASE_URL).map_or(0, |i| i + 1);
                store.addons.insert(at, anime_catalog::addon());
            }
            let _ = store.save(&state.addons_path());
        }
        let mut settings = state.settings.write().await;
        settings.anime_catalog_installed = true;
        settings.kitsu_removed = true;
        save_settings_file(&state, &settings);
        drop(settings);
        let _ = app.emit("addons-changed", ());
    }

    // Cinemeta's international catalogs (once installed by default): once.
    if !state.settings.read().await.cinemeta_removed {
        {
            let mut store = state.addons.write().await;
            store.addons.retain(|a| !a.base_url.starts_with(CINEMETA_ADDON));
            let _ = store.save(&state.addons_path());
        }
        let mut settings = state.settings.write().await;
        settings.cinemeta_removed = true;
        save_settings_file(&state, &settings);
        drop(settings);
        let _ = app.emit("addons-changed", ());
    }
}

impl AppSettings {
    fn load(path: &std::path::Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
}

impl AppState {
    fn addons_path(&self) -> PathBuf {
        self.data_dir.join("addons.json")
    }

    fn settings_path(&self) -> PathBuf {
        self.data_dir.join("settings.json")
    }

    async fn jimaku_key(&self) -> Option<String> {
        self.settings
            .read()
            .await
            .jimaku_api_key
            .clone()
            .filter(|key| !key.trim().is_empty())
    }

    fn identities_path(&self) -> PathBuf {
        self.data_dir.join("identities.json")
    }

    async fn remember_identity(&self, key: &str, identity: &MediaIdentity) {
        let mut store = self.library_identities.lock().await;
        store.insert(key.to_string(), identity.clone());
        if let Ok(bytes) = serde_json::to_vec_pretty(&*store) {
            let _ = std::fs::write(self.identities_path(), bytes);
        }
    }

    fn mining_dir(&self) -> PathBuf {
        self.data_dir.join("mining")
    }

    fn cards_path(&self) -> PathBuf {
        self.mining_dir().join("cards.json")
    }

    fn media_dir(&self) -> PathBuf {
        self.mining_dir().join("media")
    }
}

/// The local video server, started again if it stopped answering (iOS
/// closes it while the iPad sleeps).
async fn hls(state: &AppState) -> Result<Arc<HlsServer>, String> {
    let server = state
        .hls
        .get_or_try_init(|| async { HlsServer::start(state.data_dir.join("hls")).await })
        .await
        .map(|server| server.clone())
        .map_err(|err| format!("{err:#}"))?;
    server.ensure_listening().await.map_err(|err| format!("{err:#}"))?;
    Ok(server)
}

/// The torrent engine, its stream server started again if it stopped
/// answering (iOS closes it while the iPad sleeps).
async fn engine(state: &AppState) -> Result<Arc<Engine>, String> {
    let engine = state
        .engine
        .get_or_try_init(|| async { Engine::start(state.data_dir.join("downloads")).await })
        .await
        .map(|engine| engine.clone())
        .map_err(|err| format!("{err:#}"))?;
    engine.ensure_listening().await.map_err(|err| format!("{err:#}"))?;
    Ok(engine)
}

#[derive(Serialize)]
struct EngineInfo {
    port: u16,
    download_dir: String,
}

#[tauri::command]
async fn engine_info(state: tauri::State<'_, AppState>) -> Result<EngineInfo, String> {
    let engine = engine(&state).await?;
    Ok(EngineInfo {
        port: engine.port(),
        download_dir: state.data_dir.join("downloads").display().to_string(),
    })
}

#[tauri::command]
async fn add_torrent(state: tauri::State<'_, AppState>, uri: String) -> Result<TorrentView, String> {
    let engine = engine(&state).await?;
    engine.add(&uri).await.map_err(|err| format!("{err:#}"))
}

// ---------------------------------------------------------------- add-ons ---

#[tauri::command]
async fn list_addons(state: tauri::State<'_, AppState>) -> Result<Vec<InstalledAddon>, String> {
    Ok(state.addons.read().await.addons.clone())
}

#[tauri::command]
async fn install_addon(
    state: tauri::State<'_, AppState>,
    url: String,
) -> Result<InstalledAddon, String> {
    let addon = if url.trim() == japan_catalog::BASE_URL {
        state.japan.refresh_in_background();
        japan_catalog::addon()
    } else if url.trim() == anime_catalog::BASE_URL {
        anime_catalog::addon()
    } else {
        addons::install(&url).await.map_err(|err| format!("{err:#}"))?
    };

    let mut store = state.addons.write().await;
    store.insert(addon.clone());
    store
        .save(&state.addons_path())
        .map_err(|err| format!("{err:#}"))?;
    drop(store);

    Ok(addon)
}

#[tauri::command]
async fn remove_addon(state: tauri::State<'_, AppState>, base_url: String) -> Result<(), String> {
    let mut store = state.addons.write().await;
    store.remove(&base_url);
    store
        .save(&state.addons_path())
        .map_err(|err| format!("{err:#}"))?;
    Ok(())
}

#[tauri::command]
async fn addon_catalogs(state: tauri::State<'_, AppState>) -> Result<Vec<CatalogEntry>, String> {
    Ok(state.addons.read().await.catalogs())
}

/// A torrent being opened gives up after this long with no data arriving.
const STALLED_AFTER: std::time::Duration = std::time::Duration::from_secs(75);

/// `addon_catalog`'s answer while the Japanese catalogs are first built.
const CATALOG_BUILDING: &str = "catalog-building";

/// How many of a catalog's most popular titles the Seeds sort covers:
/// checking more takes too long.
const SEEDS_TITLES: usize = 20;

/// A Japanese catalog sorted by seeders: its most popular recent titles
/// only ([`SEEDS_TITLES`]), checked against the stream add-ons in the background
/// and ordered by what's known so far. `run` is the page's Seeds sort: a new
/// one checks afresh, the same one (the page refreshing while checks go on)
/// just reads what's found. No further pages.
async fn japan_by_seeds(
    state: &AppState,
    id: &str,
    search: Option<&str>,
    genre: Option<&str>,
    skip: usize,
    run: u64,
) -> Result<Vec<MetaPreview>, String> {
    if skip > 0 {
        return Ok(Vec::new());
    }
    // "Seeds": the most popular recent titles, sorted below.
    let page = state.japan.catalog(id, search, genre, Some("Seeds"), skip).await;
    if page.is_empty() && skip == 0 && search.is_none() && state.japan.is_building().await {
        return Err(CATALOG_BUILDING.to_string());
    }
    Ok(sort_page_by_seeds(state, page, run).await)
}

/// The first [`SEEDS_TITLES`] of a list, checked against the stream add-ons
/// (`run`: the page's Seeds sort, see [`japan_by_seeds`]) and sorted by what
/// they have: direct links, then seeds.
async fn sort_page_by_seeds(state: &AppState, mut page: Vec<MetaPreview>, run: u64) -> Vec<MetaPreview> {
    page.truncate(SEEDS_TITLES);
    let installed = state.addons.read().await.addons.clone();
    // IMDb ids (Japanese catalogs) and Kitsu ids (anime): what add-ons know.
    let titles = page
        .iter()
        .filter(|m| seedable(&m.id))
        .map(|m| (m.ty.clone(), m.id.clone()))
        .collect();
    let titles = seed_titles(state, run, titles).await;
    // A new pick: answer once the checks are done (they take a second or two),
    // so the first list shown is already sorted; the page re-sorts after.
    if state.seeds.check(run, titles, installed).await {
        state.seeds.wait(run, std::time::Duration::from_secs(4)).await;
    }
    let ranks = state.seeds.ranks(run).await;
    jp_tv_core::seeds::sort_by_seeds(&mut page, &ranks, |m| m.id.as_str());
    page
}

/// Titles whose seeders can be checked: those the stream add-ons know (IMDb
/// and Kitsu ids), and with a build's extra sources any (found by name).
fn seedable(id: &str) -> bool {
    id.starts_with("tt") || id.starts_with("kitsu:") || jp_tv_core::extra::available()
}

/// Titles for a seeders check, with their names and, for a series, the
/// episode to check (looked up only for those `run` hasn't asked about
/// yet: the page asks again every few seconds).
async fn seed_titles(state: &AppState, run: u64, titles: Vec<(String, String)>) -> Vec<jp_tv_core::seeds::Title> {
    let ids: Vec<String> = titles.iter().map(|(_, id)| id.clone()).collect();
    let new = state.seeds.not_asked(run, &ids).await;
    let lookups = titles.into_iter().filter(|(_, id)| new.contains(id)).map(|(ty, id)| async move {
        // Names to tell its releases from other shows' an add-on filed
        // under it (IMDb ids), or to search it by (no id add-ons know: see
        // `seedable`). Anime (Kitsu) isn't filtered (its id matching is
        // reliable, its releases go by many nicknames) and goes by its
        // first episode.
        let (names, episode) = if id.starts_with("tt") {
            state.japan.names_and_sample(&ty, &id).await
        } else if id.starts_with("kitsu:") {
            Default::default()
        } else {
            (state.japan.search_names(&ty, &id).await, None)
        };
        jp_tv_core::seeds::Title { ty, id, names, episode }
    });
    futures_util::future::join_all(lookups).await
}

/// The seeders found so far for titles a list shows (the dot on each
/// poster), and whether checks are still going. `run` is the list (as with
/// the Seeds sort): its titles are checked once; a new list asks afresh.
#[derive(Serialize)]
struct SeedRanks {
    ranks: std::collections::HashMap<String, jp_tv_core::seeds::Rank>,
    busy: bool,
}

#[tauri::command]
async fn seed_ranks(
    state: tauri::State<'_, AppState>,
    run: u64,
    titles: Vec<(String, String)>,
) -> Result<SeedRanks, String> {
    // IMDb ids (Japanese catalogs) and Kitsu ids (anime): what add-ons know.
    let titles: Vec<(String, String)> =
        titles.into_iter().filter(|(_, id)| seedable(id)).collect();
    let wanted: Vec<String> = titles.iter().map(|(_, id)| id.clone()).collect();
    let installed = state.addons.read().await.addons.clone();
    let titles = seed_titles(&state, run, titles).await;
    state.seeds.check(run, titles, installed).await;
    let mut ranks = state.seeds.ranks(run).await;
    ranks.retain(|id, _| wanted.contains(id));
    Ok(SeedRanks { ranks, busy: state.seeds.progress().await.running })
}

/// Why a catalog is still changing, for a note above it: the Japanese
/// catalogs' first build, or seeders being checked. `busy`: the page keeps
/// refreshing the list until it's done.
#[derive(Serialize)]
struct CatalogStatus {
    note: String,
    busy: bool,
}

#[tauri::command]
async fn catalog_status(
    state: tauri::State<'_, AppState>,
    base_url: String,
    sort: Option<String>,
) -> Result<Option<CatalogStatus>, String> {
    if base_url != japan_catalog::BASE_URL && base_url != anime_catalog::BASE_URL {
        return Ok(None);
    }
    if base_url == japan_catalog::BASE_URL && state.japan.is_building().await {
        let note = "Still adding shows (first run, a few minutes)…".to_string();
        return Ok(Some(CatalogStatus { note, busy: true }));
    }
    if sort.as_deref() != Some("Seeds") {
        return Ok(None);
    }
    let installed = state.addons.read().await.addons.clone();
    if !installed.iter().any(|a| a.manifest.provides(jp_tv_core::ResourceKind::Stream)) {
        let note = "Seeds come from stream add-ons: add one in Sources to sort by seeds.".to_string();
        return Ok(Some(CatalogStatus { note, busy: false }));
    }
    let progress = state.seeds.progress().await;
    Ok(progress.running.then(|| CatalogStatus {
        note: format!("Checking seeds: {} of {} titles…", progress.done, progress.total),
        busy: true,
    }))
}

#[tauri::command]
async fn addon_catalog(
    state: tauri::State<'_, AppState>,
    base_url: String,
    ty: String,
    id: String,
    search: Option<String>,
    genre: Option<String>,
    sort: Option<String>,
    skip: Option<usize>,
    filters: Option<std::collections::HashMap<String, String>>,
    // The page's Seeds sort (see `japan_by_seeds`).
    seeds_run: Option<u64>,
) -> Result<Vec<MetaPreview>, String> {
    let filters = filters.unwrap_or_default();
    let filter = |name: &str| filters.get(name).map(String::as_str).filter(|v| !v.is_empty());
    let addon = {
        let store = state.addons.read().await;
        store.get(&base_url).cloned()
    }
    .map_err(|err| format!("{err:#}"))?;

    if addon.base_url == japan_catalog::BASE_URL && sort.as_deref() == Some("Seeds") {
        state.japan.refresh_in_background();
        let run = seeds_run.unwrap_or_default();
        return japan_by_seeds(&state, &id, search.as_deref(), genre.as_deref(), skip.unwrap_or(0), run).await;
    }
    if addon.base_url == japan_catalog::BASE_URL {
        state.japan.refresh_in_background();
        let items = state
            .japan
            .catalog(&id, search.as_deref(), genre.as_deref(), sort.as_deref(), skip.unwrap_or(0))
            .await;
        if items.is_empty() && search.is_none() && skip.unwrap_or(0) == 0 && state.japan.is_building().await {
            // The page shows its own note and asks again until items arrive.
            return Err(CATALOG_BUILDING.to_string());
        }
        return Ok(items);
    }
    if addon.base_url == anime_catalog::BASE_URL {
        let seeds = sort.as_deref() == Some("Seeds");
        if seeds && skip.unwrap_or(0) > 0 {
            return Ok(Vec::new()); // Seeds: one list, no further pages
        }
        let page = state
            .anime
            .catalog(
                search.as_deref(),
                // Seeds: the trending titles, sorted below.
                if seeds { None } else { sort.as_deref() },
                skip.unwrap_or(0),
                anime_catalog::Filters {
                    genre: genre.as_deref(),
                    status: filter("status"),
                    format: filter("format"),
                    season: filter("season"),
                    day: filter("day"),
                },
            )
            .await
            .map_err(|err| format!("{err:#}"))?;
        if !seeds {
            return Ok(page);
        }
        return Ok(sort_page_by_seeds(&state, page, seeds_run.unwrap_or_default()).await);
    }

    let mut extra: Vec<(String, String)> = filters.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    extra.sort(); // stable URLs, so add-on caches hit
    let query = addons::CatalogQuery { search, genre, sort, skip: skip.unwrap_or(0), extra };
    addons::fetch_catalog(&addon.base_url, &ty, &id, &query)
        .await
        .map_err(|err| format!("{err:#}"))
}

#[derive(Serialize)]
struct SearchGroup {
    catalog: CatalogEntry,
    metas: Vec<MetaPreview>,
}

/// Search every searchable catalog at once (Stremio-style global search).
/// Slow or failing add-ons are skipped after a timeout.
#[tauri::command]
async fn search_all(state: tauri::State<'_, AppState>, query: String) -> Result<Vec<SearchGroup>, String> {
    let query = query.trim().to_string();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let catalogs: Vec<CatalogEntry> = state
        .addons
        .read()
        .await
        .catalogs()
        .into_iter()
        .filter(|c| c.searchable && !c.genre_required)
        .collect();

    let mut tasks = tokio::task::JoinSet::new();
    for (index, catalog) in catalogs.into_iter().enumerate() {
        let query = query.clone();
        let japan = state.japan.clone();
        let anime = state.anime.clone();
        tasks.spawn(async move {
            let metas = if catalog.base_url == japan_catalog::BASE_URL {
                Ok(japan.catalog(&catalog.id, Some(&query), None, None, 0).await)
            } else if catalog.base_url == anime_catalog::BASE_URL {
                anime.catalog(Some(&query), None, 0, Default::default()).await
            } else {
                let request = addons::CatalogQuery { search: Some(query), ..Default::default() };
                match tokio::time::timeout(
                    std::time::Duration::from_secs(12),
                    addons::fetch_catalog(&catalog.base_url, &catalog.ty, &catalog.id, &request),
                )
                .await
                {
                    Ok(result) => result,
                    Err(_) => Err(anyhow::anyhow!("timed out")),
                }
            };
            (index, catalog, metas)
        });
    }
    let mut groups = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        let Ok((index, catalog, Ok(metas))) = joined else { continue };
        if !metas.is_empty() {
            groups.push((index, SearchGroup { catalog, metas: metas.into_iter().take(24).collect() }));
        }
    }
    groups.sort_by_key(|(index, _)| *index); // add-on order, as in Discover
    // A title found by several catalogs shows once, in the first group.
    let mut seen = addons::SeenTitles::default();
    Ok(groups
        .into_iter()
        .map(|(_, mut group)| {
            group.metas.retain(|meta| seen.first(meta));
            group
        })
        .filter(|group| !group.metas.is_empty())
        .collect())
}

/// Built-in anime catalog: the episode list again with stills `addon_meta`
/// didn't have yet (filled from TVMaze, which is slower, so it comes after).
#[tauri::command]
async fn anime_episode_art(state: tauri::State<'_, AppState>, id: String) -> Result<Vec<VideoEntry>, String> {
    state.anime.episode_art(&id).await.map_err(|e| e.to_string())
}

/// Episode list for a series. Torrent add-ons answer per-episode ids only, so
/// the sheet needs this before it can ask for streams.
#[tauri::command]
async fn addon_meta(
    state: tauri::State<'_, AppState>,
    ty: String,
    id: String,
) -> Result<MetaDetail, String> {
    let installed = state.addons.read().await.addons.clone();
    let mut tasks = tokio::task::JoinSet::new();

    for addon in installed {
        let ty = ty.clone();
        let id = id.clone();
        if addon.base_url == japan_catalog::BASE_URL {
            let japan = state.japan.clone();
            tasks.spawn(async move { japan.meta(&ty, &id).await });
            continue;
        }
        if addon.base_url == anime_catalog::BASE_URL {
            if id.starts_with("kitsu:") {
                let anime = state.anime.clone();
                tasks.spawn(async move { anime.meta(&id).await });
            }
            continue;
        }
        tasks.spawn(async move { addons::fetch_meta(&addon, &ty, &id).await });
    }

    // Add-ons disagree about episode numbering, so take the richest answer
    // instead of trusting install order.
    let mut best = MetaDetail::default();
    let mut description = None;
    while let Some(joined) = tasks.join_next().await {
        let Ok(Ok(meta)) = joined else { continue };
        // Count each episode once, whichever add-on it came from.
        let meta = meta.normalized();
        // Movies have no episodes: keep any answer's synopsis regardless.
        if description.is_none() {
            description = meta.description.clone();
        }
        if meta.videos.len() > best.videos.len() || (best.name.is_empty() && !meta.name.is_empty()) {
            best = meta;
        }
    }
    if best.description.is_none() {
        best.description = description;
    }

    Ok(best)
}

/// What a stream request's id asks for: a film, or a season and episode
/// (`tt…:1:3`, `tmdb:5:1:3`, `kitsu:12:3`). None for a bare series id.
/// A stream id's show (its poster's id): `tt…:1:2` → `tt…`, `kitsu:5:3` →
/// `kitsu:5`, `tvmaze:7:1:2` → `tvmaze:7`.
fn show_id(id: &str) -> String {
    let parts = if id.starts_with("kitsu:") || id.starts_with("tvmaze:") || id.starts_with("tmdb:") { 2 } else { 1 };
    id.split(':').take(parts).collect::<Vec<_>>().join(":")
}

fn wanted_from_id(ty: &str, id: &str) -> Option<episodes::Wanted> {
    let parts: Vec<&str> = id.split(':').collect();
    let number = |i: usize| parts.get(i).and_then(|p| p.parse::<u32>().ok());
    let (season, episode) = match parts.first().copied() {
        Some("kitsu") => (Some(1), number(2)),
        Some("tmdb" | "tvmaze") => (number(2), number(3)),
        _ => (number(1), number(2)),
    };
    match (season, episode) {
        (Some(season), Some(episode)) => Some(episodes::Wanted::Episode { season, episode }),
        _ if ty == "movie" => Some(episodes::Wanted::Movie),
        _ => None,
    }
}

#[derive(Serialize, Clone)]
struct StreamResults {
    streams: Vec<StreamResult>,
    /// Per-add-on failures, so one dead add-on does not blank the whole list.
    errors: Vec<String>,
}

/// Sorted for the list: direct links first (they play at once, with no
/// torrent to download), then torrents; the same release found by several
/// add-ons listed once.
fn order_streams(mut streams: Vec<StreamResult>) -> Vec<StreamResult> {
    streams.sort_by_key(|stream| stream.kind != jp_tv_core::StreamKind::Url);
    addons::dedupe_streams(streams)
}

/// Every installed add-on's sources for a title or episode. Each add-on's
/// answer is sent to the page as it arrives (`streams-partial`, tagged with
/// `request`), so a slow add-on doesn't hold up the others; the full list is
/// the return value. Always asked fresh: add-ons change, and so do sources.
#[tauri::command]
async fn addon_streams(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    ty: String,
    id: String,
    request: Option<u64>,
) -> Result<StreamResults, String> {
    let installed = state.addons.read().await.addons.clone();
    let mut tasks = tokio::task::JoinSet::new();
    // The show's names, looked up alongside the add-ons: releases of other
    // shows an add-on filed under this one are dropped.
    let names = std::sync::Arc::new(tokio::sync::OnceCell::<Vec<String>>::new());
    let names_for = |state: &AppState| {
        let names = names.clone();
        let (japan, ty, id) = (state.japan.clone(), ty.clone(), id.clone());
        async move {
            names
                .get_or_init(|| async move {
                    if !id.starts_with("tt") {
                        return Vec::new();
                    }
                    let show = id.split(':').next().unwrap_or(&id).to_string();
                    let ty = if id.contains(':') { "series".to_string() } else { ty };
                    japan.names(&ty, &show).await
                })
                .await
                .clone()
        }
    };

    for addon in installed {
        let ty = ty.clone();
        let id = id.clone();
        let names = names_for(&state);
        tasks.spawn(async move {
            let result = addons::fetch_streams(&addon, &ty, &id).await;
            let result = match result {
                Ok(found) => {
                    let names = names.await;
                    Ok(found.into_iter().filter(|s| jp_tv_core::seeds::release_names_show(s, &names)).collect())
                }
                Err(err) => Err(err),
            };
            // Direct links some site already refuses: not worth listing.
            let result = match result {
                Ok(found) => Ok(addons::drop_dead_links(found).await),
                Err(err) => Err(err),
            };
            (addon.manifest.name, result)
        });
    }
    // This build's extra sources (none in the public one), by the show's
    // names. Not for anime: its add-ons know it by Kitsu id.
    if !id.starts_with("kitsu:") {
        // Looked up once for all of them: the names, and the episode's air date.
        let lookup = std::sync::Arc::new(tokio::sync::OnceCell::<(Vec<String>, Option<String>)>::new());
        for source in jp_tv_core::extra::sources() {
            let (source, lookup) = (source.clone(), lookup.clone());
            let (japan, ty, id) = (state.japan.clone(), ty.clone(), id.clone());
            tasks.spawn(async move {
                let (names, aired) = lookup
                    .get_or_init(|| async {
                        let show = show_id(&id);
                        tokio::join!(japan.search_names(&ty, &show), japan.air_date(&id, &show))
                    })
                    .await
                    .clone();
                let query = jp_tv_core::extra::Query { names, wanted: wanted_from_id(&ty, &id), aired, quick: false };
                (source.id().to_string(), source.streams(query).await)
            });
        }
    }
    let mut streams = Vec::new();
    let mut errors = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        let Ok((name, result)) = joined else { continue };
        match result {
            Ok(mut found) if !found.is_empty() => {
                streams.append(&mut found);
                if !tasks.is_empty() {
                    let partial = StreamResults { streams: order_streams(streams.clone()), errors: errors.clone() };
                    let _ = app.emit("streams-partial", serde_json::json!({ "request": request, "results": partial }));
                }
            }
            Ok(_) => {}
            // "Torrentio is limiting requests right now, …"
            Err(err) if addons::is_limited(&err) => errors.push(format!("{name} {err:#}")),
            Err(err) => errors.push(format!("{name}: {err:#}")),
        }
    }

    // Every add-on answered (none failed): its poster's dot, if the list
    // shown hasn't asked about it yet. The poster's id: a show's, not its
    // episode's (`tt…`, `kitsu:…`).
    if errors.is_empty() {
        state.seeds.offer(&show_id(&id), &streams).await;
    }
    Ok(StreamResults { streams: order_streams(streams), errors })
}

#[derive(Serialize)]
struct PlayResult {
    torrent_id: Option<usize>,
    file_id: Option<usize>,
    title: String,
}

/// A playable source: a direct URL as-is, or a torrent added to the engine
/// and exposed through its local HTTP stream.
async fn resolve_source(
    state: &AppState,
    magnet: Option<String>,
    file_idx: Option<usize>,
    episode: Option<(u32, u32)>,
    url: Option<String>,
    progress: &(dyn Fn(&str) + Send + Sync),
) -> Result<(String, PlayResult), String> {
    if let Some(uri) = url.filter(|u| !u.trim().is_empty()) {
        return Ok((
            uri.trim().to_string(),
            PlayResult { torrent_id: None, file_id: None, title: String::new() },
        ));
    }

    let Some(magnet) = magnet.filter(|m| !m.trim().is_empty()) else {
        return Err("this source has neither a torrent nor a playable URL".to_string());
    };

    let engine = engine(state).await?;
    progress("connecting");
    let torrent = engine
        .add(&magnet)
        .await
        .map_err(|err| format!("{err:#}"))?;

    let file = pick_file(&torrent, file_idx, episode)?;

    let stream_url = engine
        .stream_url(torrent.id, file.id)
        .await
        .map_err(|err| format!("{err:#}"))?;

    Ok((
        stream_url,
        PlayResult { torrent_id: Some(torrent.id), file_id: Some(file.id), title: String::new() },
    ))
}

// ----------------------------------------------------------- in-app player ---

const CANCELLED: &str = "cancelled";

/// The loading screen was closed: stop the `open_player` in progress.
#[tauri::command]
fn cancel_player_open(state: tauri::State<'_, AppState>) {
    state.open_generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// Start in-app playback of an add-on stream or a library file. Only one
/// session runs at a time, so this stops any previous one.
#[tauri::command]
async fn open_player(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    request: Option<u64>,
    magnet: Option<String>,
    file_idx: Option<usize>,
    url: Option<String>,
    torrent_id: Option<usize>,
    file_id: Option<usize>,
    title: String,
    hint: Option<IdentityHint>,
) -> Result<OpenedPlayer, String> {
    use std::sync::atomic::Ordering;
    // The UI shows the player right away; these events fill its loading screen.
    let generation = state.open_generation.fetch_add(1, Ordering::SeqCst) + 1;
    let progress = |stage: &str| {
        let _ = app.emit("player-progress", serde_json::json!({ "request": request, "stage": stage }));
    };
    let (source, torrent) = match (torrent_id, file_id) {
        (Some(torrent_id), Some(file_id)) => (
            engine(&state)
                .await?
                .stream_url(torrent_id, file_id)
                .await
                .map_err(|err| format!("{err:#}"))?,
            Some((torrent_id, file_id)),
        ),
        _ => {
            // The episode clicked, to pick it out of a season pack.
            let episode = hint.as_ref().and_then(|h| h.video_id.as_deref()).and_then(|video| {
                match wanted_from_id(&hint_type(&hint), video)? {
                    episodes::Wanted::Episode { season, episode } => Some((season, episode)),
                    episodes::Wanted::Movie => None,
                }
            });
            let (source, played) = resolve_source(&state, magnet, file_idx, episode, url, &progress).await?;
            (source, played.torrent_id.zip(played.file_id))
        }
    };
    let stale = || state.open_generation.load(Ordering::SeqCst) != generation;
    // Cancelled while connecting: this torrent was never shown, drop it.
    if stale() {
        if let Some((torrent_id, _)) = torrent {
            if *state.playing_torrent.lock().await != Some(torrent_id) {
                let _ = engine(&state).await?.delete(torrent_id).await;
            }
        }
        return Err(CANCELLED.into());
    }

    // Library key: the torrent's info hash + file, stable across restarts.
    let library_key = match torrent {
        Some((torrent_id, file_id)) => engine(&state)
            .await?
            .list()
            .await
            .into_iter()
            .find(|t| t.id == torrent_id)
            .map(|t| format!("{}:{file_id}", t.info_hash)),
        None => None,
    };

    // Catalog IDs when played from Discover; else what we learned about this
    // file before; else its release name.
    let identity = match hint {
        Some(hint) => MediaIdentity::from_stremio(&hint.meta_type, &hint.meta_id, hint.video_id.as_deref(), &hint.title),
        None => match &library_key {
            Some(key) => state.library_identities.lock().await.get(key).cloned(),
            None => None,
        }
        .unwrap_or_else(|| MediaIdentity::from_filename(&title)),
    };
    if let (Some(key), "catalog") = (&library_key, identity.source.as_str()) {
        state.remember_identity(key, &identity).await;
    }

    let server = hls(&state).await?;
    server.close_all().await;
    // Watched torrents aren't kept: drop the previous one unless this is
    // another file from the same torrent (next episode of a pack).
    let now_playing = torrent.map(|(torrent_id, _)| torrent_id);
    let previous = std::mem::replace(&mut *state.playing_torrent.lock().await, now_playing);
    if let Some(previous) = previous.filter(|p| Some(*p) != now_playing) {
        let _ = engine(&state).await?.delete(previous).await;
    }
    // Reading the start of the video is the slow part on a torrent: report
    // its speed and peers meanwhile, and give up as soon as it's cancelled.
    progress(if torrent.is_some() { "buffering" } else { "preparing" });
    // Look for subtitles while the video buffers; only used if the video has
    // no Japanese track of its own.
    let subtitle_search = {
        let app = app.clone();
        let mut playing = PlayingIdentity { identity: identity.clone(), library_key: library_key.clone() };
        tokio::spawn(async move {
            let state = app.state::<AppState>();
            let result = search_subtitles(&state, &mut playing).await;
            (playing, result)
        })
    };
    let ticker = torrent.map(|(torrent_id, _)| {
        let app = app.clone();
        let engine = state.engine.get().cloned();
        tokio::spawn(async move {
            let Some(engine) = engine else { return };
            loop {
                if let Some(view) = engine.get(torrent_id).await {
                    let _ = app.emit(
                        "player-progress",
                        serde_json::json!({
                            "request": request,
                            "stage": "buffering",
                            "speed": view.download_speed,
                            "peers": view.peers,
                            "downloaded": view.downloaded_bytes,
                        }),
                    );
                }
                tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            }
        })
    });
    let cancelled = async {
        while !stale() {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
    };
    // A torrent: wait as long as data keeps coming (a slow one can take
    // minutes); give up once nothing has arrived for a while, saying why.
    let stalled = async {
        let (Some((torrent_id, _)), Some(engine)) = (torrent, state.engine.get().cloned()) else {
            return std::future::pending::<String>().await;
        };
        let mut last = 0u64;
        let mut since = std::time::Instant::now();
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            let Some(view) = engine.get(torrent_id).await else { continue };
            if view.downloaded_bytes > last {
                last = view.downloaded_bytes;
                since = std::time::Instant::now();
            } else if since.elapsed() >= STALLED_AFTER {
                let waited = STALLED_AFTER.as_secs();
                return if view.peers == 0 {
                    format!("Nobody is sharing this torrent right now (no peers in {waited} s). Try a source with more seeders.")
                } else {
                    format!(
                        "Connected to {} peer{}, but no data arrived in {waited} s. Try a source with more seeders.",
                        view.peers,
                        if view.peers == 1 { "" } else { "s" }
                    )
                };
            }
        }
    };
    let probe_limit = std::time::Duration::from_secs(if torrent.is_some() { 600 } else { 60 });
    let opening_title = title.clone();
    let opened = tokio::select! {
        opened = server.open(source, title, probe_limit) => Some(opened),
        why = stalled => Some(Err(anyhow::anyhow!(why))),
        _ = cancelled => None,
    };
    // Why a video didn't open, for diagnosing later (with how the torrent did).
    if let Some(Err(err)) = &opened {
        let stats = match (torrent, state.engine.get()) {
            (Some((torrent_id, _)), Some(engine)) => engine
                .get(torrent_id)
                .await
                .map(|v| format!(" (peers {}, downloaded {:.1} MB)", v.peers, v.downloaded_bytes as f64 / 1e6))
                .unwrap_or_default(),
            _ => String::new(),
        };
        server.log(&format!("open failed \"{opening_title}\": {err:#}{stats}"));
    }
    if let Some(ticker) = ticker {
        ticker.abort();
    }
    let session = match opened {
        Some(Ok(session)) if !stale() => session,
        other => {
            subtitle_search.abort();
            // Failed or cancelled: stop our session (only ours: a newer open
            // may be running; a half-started one goes with the next open's
            // close_all) and drop the torrent.
            if let Some(Ok(session)) = &other {
                server.close(&session.id).await;
            }
            let now_playing = torrent.map(|(torrent_id, _)| torrent_id);
            let mut playing = state.playing_torrent.lock().await;
            if now_playing.is_some() && *playing == now_playing {
                *playing = None;
                drop(playing);
                let _ = engine(&state).await?.delete(now_playing.unwrap()).await;
            }
            return Err(match other {
                Some(Err(err)) => format!("{err:#}"),
                _ => CANCELLED.into(),
            });
        }
    };
    state
        .sessions_identity
        .lock()
        .await
        .insert(session.id.clone(), PlayingIdentity { identity, library_key });

    let view = session.view().await;
    if view.subtitle.is_some() {
        subtitle_search.abort();
        return Ok(OpenedPlayer { session: view, subtitles: None });
    }
    progress("subtitles");
    let subtitles = prepare_subtitles(&state, &session, subtitle_search).await;
    if stale() {
        server.close(&session.id).await;
        let now_playing = torrent.map(|(torrent_id, _)| torrent_id);
        let mut playing = state.playing_torrent.lock().await;
        if now_playing.is_some() && *playing == now_playing {
            *playing = None;
            drop(playing);
            let _ = engine(&state).await?.delete(now_playing.unwrap()).await;
        }
        return Err(CANCELLED.into());
    }
    Ok(OpenedPlayer { session: session.view().await, subtitles: Some(subtitles) })
}

/// Finish the search started during buffering and load its best match into
/// the session. Bounded, so slow sources can't hold the video back for long.
async fn prepare_subtitles(
    state: &AppState,
    session: &jp_tv_core::HlsSession,
    search: tokio::task::JoinHandle<(PlayingIdentity, Result<SubtitleSearchResult, String>)>,
) -> PreparedSubtitles {
    let failed = |error: String| PreparedSubtitles { search: None, loaded: None, error: Some(error) };
    let (playing, result) = match tokio::time::timeout(std::time::Duration::from_secs(20), search).await {
        Ok(Ok(found)) => found,
        Ok(Err(_)) => return failed("subtitle search stopped".into()),
        Err(_) => return failed("subtitle search took too long — try 字幕".into()),
    };
    // Keep the resolved identity: later searches from the panel start there.
    state.sessions_identity.lock().await.insert(session.id.clone(), playing.clone());
    let search = match result {
        Ok(search) => search,
        Err(error) => return failed(error),
    };
    let Some(best) = search.candidates.first().cloned() else {
        return PreparedSubtitles { search: Some(search), loaded: None, error: None };
    };
    let key = state.jimaku_key().await;
    let load = subtitle_sources::load_candidate(key.as_deref(), &best.url, &best.file_name, playing.identity.episode);
    match tokio::time::timeout(std::time::Duration::from_secs(20), load).await {
        Ok(Ok((file_name, cues))) => {
            let lines = cues.len();
            session.set_external_subtitles(cues).await;
            PreparedSubtitles {
                search: Some(search),
                loaded: Some((best.url, LoadedSubtitles { file_name, lines })),
                error: None,
            }
        }
        Ok(Err(err)) => PreparedSubtitles { search: Some(search), loaded: None, error: Some(format!("{err:#}")) },
        Err(_) => PreparedSubtitles { search: Some(search), loaded: None, error: Some("subtitle download took too long".into()) },
    }
}

// -------------------------------------------------------------- subtitles ---

/// Whether this copy of the app has a TMDB key built in.
#[tauri::command]
fn tmdb_builtin() -> bool {
    jp_tv_core::tmdb::builtin_key().is_some()
}

/// After the app was asleep (iPad locked): the local stream and video
/// servers listening again before the player reloads its video from them.
#[tauri::command]
async fn wake_servers(state: tauri::State<'_, AppState>) -> Result<(), String> {
    wake(&state).await
}

/// The local servers answering again after the app was suspended: the
/// torrent stream server (videos being converted follow it if it had to
/// move port) and the video server.
async fn wake(state: &AppState) -> Result<(), String> {
    let (hls, engine) = (state.hls.get().cloned(), state.engine.get().cloned());
    if let Some(engine) = engine {
        let before = engine.port();
        engine.ensure_listening().await.map_err(|err| format!("{err:#}"))?;
        if let (Some(hls), true) = (&hls, engine.port() != before) {
            hls.retarget_sources(before, engine.port()).await;
        }
    }
    if let Some(server) = hls {
        server.ensure_listening().await.map_err(|err| format!("{err:#}"))?;
        // Encoders left waiting on a connection that died while asleep:
        // stopped, to start again from where they got to when needed.
        server.wake_encoders().await;
    }
    Ok(())
}

/// A player session as it is now (its playlist address follows the video
/// server if that had to move port).
#[tauri::command]
async fn player_view(state: tauri::State<'_, AppState>, id: String) -> Result<SessionView, String> {
    Ok(session(&state, &id).await?.view().await)
}

// ------------------------------------------------------------------ manga --

#[tauri::command]
async fn manga_list(state: tauri::State<'_, AppState>) -> Result<Vec<jp_tv_core::manga::VolumeSummary>, String> {
    let manga = state.manga.clone();
    tokio::task::spawn_blocking(move || manga.list()).await.map_err(|err| err.to_string())
}

/// Import picked files (see `MangaLibrary::import`). Paths may come as
/// `file://` URLs (iPad's file picker).
#[tauri::command]
async fn manga_import(
    state: tauri::State<'_, AppState>,
    paths: Vec<String>,
) -> Result<Vec<jp_tv_core::manga::VolumeSummary>, String> {
    let paths: Vec<PathBuf> = paths
        .iter()
        .map(|p| match p.strip_prefix("file://") {
            Some(rest) => PathBuf::from(urlencoding::decode(rest).map(|s| s.into_owned()).unwrap_or_else(|_| rest.to_string())),
            None => PathBuf::from(p),
        })
        .collect();
    let manga = state.manga.clone();
    tokio::task::spawn_blocking(move || manga.import(&paths))
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn manga_open(state: tauri::State<'_, AppState>, id: String) -> Result<jp_tv_core::manga::OpenVolume, String> {
    state.manga.open(&id).map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn manga_set_page(state: tauri::State<'_, AppState>, id: String, page: usize) -> Result<(), String> {
    state.manga.set_page(&id, page).map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn manga_delete(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    state.manga_jobs.forget_text(&id);
    state.manga.delete(&id).map_err(|err| format!("{err:#}"))
}

// ------------------------------------------------------------------ music --

/// The page's own lines for `music.log` (the audio player's errors).
#[tauri::command]
fn music_note(state: tauri::State<'_, AppState>, line: String) {
    music_log(&state, &line);
}

/// A line in `music.log` (in the app's data folder), to see why a song
/// didn't play.
fn music_log(state: &AppState, line: &str) {
    append_music_log(&state.data_dir.join("music.log"), line);
}

fn append_music_log(path: &std::path::Path, line: &str) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(file, "{now} {line}");
    }
}

use jp_tv_core::music_catalog::{AlbumPage, ArtistPage, HomeAlbums, PlaylistPage, Playlists, SearchResults as MusicFound};

/// YouTube Music's Japan playlists and today's mood playlists (`today`:
/// "YYYY-MM-DD", which picks the day's set).
#[tauri::command]
async fn music_playlists(state: tauri::State<'_, AppState>, today: String) -> Result<Playlists, String> {
    state.music_catalog.playlists(&today).await.map_err(|err| format!("{err:#}"))
}

/// A playlist's songs (a playlist id, "radio:<artist id>" or "mix:<artist id>").
#[tauri::command]
async fn music_playlist(state: tauri::State<'_, AppState>, id: String, today: String) -> Result<PlaylistPage, String> {
    state.music_catalog.playlist(&id, &today).await.map_err(|err| format!("{err:#}"))
}

/// Today's mood playlists (loaded apart: a dozen searches take a while).
#[tauri::command]
async fn music_moods(state: tauri::State<'_, AppState>, today: String) -> Result<Vec<jp_tv_core::music_catalog::Playlist>, String> {
    state.music_catalog.moods(&today).await.map_err(|err| format!("{err:#}"))
}

/// Which of these artists are foreign (MusicBrainz): asked in the background
/// by the page, which takes them out of what it shows.
#[tauri::command]
async fn music_foreign_artists(state: tauri::State<'_, AppState>, names: Vec<String>) -> Result<Vec<String>, String> {
    state.music_catalog.foreign_artists(names).await.map_err(|err| format!("{err:#}"))
}

/// YouTube Music search (songs and videos), for playback fallbacks or a
/// direct YouTube pick.
#[tauri::command]
async fn music_youtube_search(state: tauri::State<'_, AppState>, query: String) -> Result<Vec<jp_tv_core::youtube_music::YtTrack>, String> {
    state.youtube_music.search(&query).await.map_err(|err| {
        let message = format!("{err:#}");
        music_log(&state, &format!("youtube search \"{query}\": {message}"));
        message
    })
}

/// A YouTube video's direct audio stream URL.
#[tauri::command]
async fn music_youtube_stream(state: tauri::State<'_, AppState>, video_id: String) -> Result<jp_tv_core::youtube_music::YtStream, String> {
    let stream = state.youtube_music.stream(&video_id).await.map_err(|err| {
        let message = format!("{err:#}");
        music_log(&state, &format!("youtube stream {video_id}: {message}"));
        message
    })?;
    music_log(&state, &format!("youtube stream {video_id}: {} gave {} ({:?})", stream.client, stream.mime, stream.bitrate));
    relayed(&state, stream).await
}

/// Mine a song's lyric line (with the word looked up, if any): the line's
/// audio cut from the song (through the relay: YouTube refuses ffmpeg's
/// open-ended requests too), its cover as the picture. Cards group by the
/// artist, then the song. Untimed lyrics (no times): no audio.
#[tauri::command]
async fn music_mine(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    video_id: String,
    title: String,
    artist: String,
    artist_id: Option<String>,
    cover: Option<String>,
    line: LineSelection,
) -> Result<MineOutcome, String> {
    let label = format!("{artist} - {title}");
    let result = music_mine_card(&app, &state, video_id, title, artist, artist_id, cover, line).await;
    match &result {
        Ok(outcome) if !outcome.warnings.is_empty() => music_log(&state, &format!("mining {label}: {}", outcome.warnings.join("; "))),
        Err(err) => music_log(&state, &format!("mining {label} failed: {err}")),
        _ => {}
    }
    result
}

/// A picture from `url` saved in the media directory as `name`.jpg (kept
/// when already there); its file name.
async fn save_picture(state: &AppState, url: &str, name: &str) -> Option<String> {
    let file = format!("{name}.jpg");
    let path = state.media_dir().join(&file);
    if path.exists() {
        return Some(file);
    }
    let bytes = reqwest::get(url).await.ok()?.error_for_status().ok()?.bytes().await.ok()?;
    std::fs::write(&path, &bytes).ok()?;
    Some(file)
}

/// An id usable in a file name.
fn safe_name(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect()
}

/// How long a song line's clip can be: a line runs until the next starts,
/// which can be after a long instrumental part.
const SONG_CLIP_MAX_SECS: f64 = 12.0;

async fn music_mine_card(
    app: &AppHandle,
    state: &AppState,
    video_id: String,
    title: String,
    artist: String,
    artist_id: Option<String>,
    cover: Option<String>,
    mut line: LineSelection,
) -> Result<MineOutcome, String> {
    with_word_details(state, &mut line).await?;
    line.end = line.end.min(line.start + SONG_CLIP_MAX_SECS);
    // The artist photo and the cover for the deck list (one file each,
    // shared by the artist's or song's cards); the card itself has none.
    let (picture, episode_picture) = tokio::join!(
        async {
            let artist_id = match artist_id {
                Some(id) => id,
                None => state.youtube_music.find_artist(&artist).await.ok()??.id,
            };
            let page = state.youtube_music.artist_page(&artist_id).await.ok()?;
            save_picture(state, page.artist.picture.as_deref()?, &format!("artist-{}", safe_name(&artist_id))).await
        },
        async { save_picture(state, cover.as_deref()?, &format!("song-cover-{}", safe_name(&video_id))).await },
    );
    line.show = Some(jp_tv_core::mining::ShowRef {
        title: artist.clone(),
        season: None,
        episode: None,
        episode_title: Some(title.clone()),
        movie: false,
        song: true,
        picture,
        episode_picture,
        ..Default::default()
    });
    let timed = line.end > line.start;
    let audio = async {
            if !timed {
                return Ok(None);
            }
            let path = state.media_dir().join(format!("song-clip-{video_id}-{}.{}", line.start as u64, mining::AUDIO_EXTENSION));
            // YouTube sometimes refuses an address: once more with a fresh one.
            let mut last = String::new();
            for _ in 0..2 {
                let stream = match state.youtube_music.stream(&video_id).await {
                    Ok(stream) => stream,
                    Err(err) => {
                        last = format!("{err:#}");
                        continue;
                    }
                };
                let stream = relayed(state, stream).await?;
                match jp_tv_core::mining::extract_audio(&stream.url, None, line.start, line.end, &path).await {
                    Ok(()) => {
                        last.clear();
                        break;
                    }
                    Err(err) => last = format!("{err:#}"),
                }
            }
            if !last.is_empty() {
                return Err(last);
            }
            let bytes = std::fs::read(&path).map_err(|err| format!("{err:#}"));
            let _ = std::fs::remove_file(&path);
            Ok::<_, String>(Some(mining::Captured { bytes: bytes?, extension: mining::AUDIO_EXTENSION.into() }))
        }
        .await;
    let (audio, audio_warning) = match audio {
        Ok(audio) => (audio, None),
        Err(err) => (None, Some(format!("audio: {err}"))),
    };
    let mut outcome = mining::mine_captured(line, None, audio, &state.media_dir(), Some(format!("{artist} · {title}")))
        .await
        .map_err(|err| format!("{err:#}"))?;
    outcome.warnings.extend(audio_warning);
    with_word_audio(state, &mut outcome.card).await;
    let mut store = state.mining.lock().await;
    store.cards.push(outcome.card.clone());
    store.save(&state.cards_path()).map_err(|err| format!("saving card: {err:#}"))?;
    let _ = app.emit("mined-card", &outcome);
    Ok(outcome)
}

/// A stream played through the audio relay (YouTube refuses the player's
/// open-ended requests; the relay asks for bounded ones). HLS plays as is.
async fn relayed(state: &AppState, mut stream: jp_tv_core::youtube_music::YtStream) -> Result<jp_tv_core::youtube_music::YtStream, String> {
    if stream.mime.contains("mpegurl") {
        return Ok(stream);
    }
    let log_path = state.data_dir.join("music.log");
    let relay = state
        .audio_relay
        .get_or_try_init(|| async {
            jp_tv_core::audio_relay::AudioRelay::start_logging(move |line| append_music_log(&log_path, &line)).await
        })
        .await
        .map_err(|err| format!("{err:#}"))?
        .clone();
    relay.ensure_listening().await.map_err(|err| format!("{err:#}"))?;
    let user_agent = if stream.user_agent.is_empty() {
        jp_tv_core::youtube_music::VISIONOS_UA.to_string()
    } else {
        stream.user_agent.clone()
    };
    stream.url = relay.register(jp_tv_core::audio_relay::AudioSource {
        url: stream.url.clone(),
        headers: vec![("User-Agent".into(), user_agent)],
    });
    Ok(stream)
}

/// A song from YouTube Music: searches "artist title", picks the best match
/// and returns its audio stream URL.
#[tauri::command]
async fn music_youtube_play(
    state: tauri::State<'_, AppState>,
    artist: String,
    title: String,
    duration: Option<u32>,
) -> Result<jp_tv_core::youtube_music::YtStream, String> {
    let result = state.youtube_music.play(&artist, &title, duration).await;
    match &result {
        Ok(stream) => {
            music_log(&state, &format!("youtube \"{artist} - {title}\" -> {} ({:?})", stream.video_id, stream.title));
            relayed(&state, stream.clone()).await
        }
        Err(err) => {
            let message = format!("{err:#}");
            music_log(&state, &format!("youtube \"{artist} - {title}\": {message}"));
            Err(message)
        }
    }
}

/// Japan's most popular artists (the home's first row, quick): the top
/// ones, and others from the chart picked for `today` ("YYYY-MM-DD").
#[tauri::command]
async fn music_home_artists(state: tauri::State<'_, AppState>, today: String) -> Result<Vec<jp_tv_core::music_catalog::Artist>, String> {
    state.music_catalog.home_artists(&today).await.map_err(|err| format!("{err:#}"))
}

/// Japan's popular albums and new releases (`today`: "YYYY-MM-DD").
#[tauri::command]
async fn music_home_albums(state: tauri::State<'_, AppState>, today: String) -> Result<HomeAlbums, String> {
    state.music_catalog.home_albums(&today).await.map_err(|err| format!("{err:#}"))
}

/// A song's lyrics: timed (LRCLIB) when found, else untimed (YouTube Music).
#[tauri::command]
async fn music_lyrics(
    state: tauri::State<'_, AppState>,
    artist: String,
    title: String,
    duration: Option<u32>,
    video_id: String,
) -> Result<Option<jp_tv_core::lyrics::Lyrics>, String> {
    state.music_catalog.lyrics(&artist, &title, duration, &video_id).await.map_err(|err| format!("{err:#}"))
}

/// An artist's page id by name (a song's artist, opened from a list or the
/// player when the list didn't name their page).
#[tauri::command]
async fn music_find_artist(state: tauri::State<'_, AppState>, name: String) -> Result<String, String> {
    state.music_catalog.find_artist(&name).await.map_err(|err| format!("{err:#}"))
}

/// A chart album's id in the catalog (to open its page).
#[tauri::command]
async fn music_find_album(state: tauri::State<'_, AppState>, artist: String, title: String) -> Result<String, String> {
    state.music_catalog.find_album(&artist, &title).await.map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn music_catalog_search(state: tauri::State<'_, AppState>, query: String) -> Result<MusicFound, String> {
    state.music_catalog.search(&query).await.map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn music_artist(state: tauri::State<'_, AppState>, id: String) -> Result<ArtistPage, String> {
    state.music_catalog.artist(&id).await.map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn music_album(state: tauri::State<'_, AppState>, id: String) -> Result<AlbumPage, String> {
    state.music_catalog.album(&id).await.map_err(|err| format!("{err:#}"))
}

// ----------------------------------------------------------- manga sources --

#[tauri::command]
async fn manga_source_lists(state: tauri::State<'_, AppState>) -> Result<Vec<jp_tv_core::manga_sources::SourceList>, String> {
    Ok(state.manga_sources.lists().await)
}

#[tauri::command]
async fn manga_sources_installed(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<jp_tv_core::manga_sources::InstalledSource>, String> {
    Ok(state.manga_sources.installed())
}

#[tauri::command]
async fn manga_source_install(
    state: tauri::State<'_, AppState>,
    source: jp_tv_core::manga_sources::ListedSource,
) -> Result<jp_tv_core::manga_sources::InstalledSource, String> {
    // A loaded older version goes: the next use loads the new one.
    state.manga_engines.lock().unwrap().remove(&source.id);
    state.manga_sources.install(&source).await.map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn manga_source_uninstall(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    state.manga_engines.lock().unwrap().remove(&id);
    state.manga_sources.uninstall(&id).map_err(|err| format!("{err:#}"))
}

/// An installed source, running (loaded on first use).
fn manga_engine(state: &AppState, id: &str) -> Result<Arc<std::sync::Mutex<manga_runtime::Source>>, String> {
    if let Some(engine) = state.manga_engines.lock().unwrap().get(id) {
        return Ok(engine.clone());
    }
    let dir = state.manga_sources.source_dir(id).map_err(|err| format!("{err:#}"))?;
    if !dir.join("main.wasm").exists() {
        return Err("this source isn't installed (see Sources)".into());
    }
    let source = manga_runtime::Source::load(&dir).map_err(|err| format!("{err:#}"))?;
    let engine = Arc::new(std::sync::Mutex::new(source));
    state.manga_engines.lock().unwrap().insert(id.to_string(), engine.clone());
    Ok(engine)
}

/// Run something with a source on a blocking thread (its requests block).
async fn with_manga_source<T: Send + 'static>(
    state: &AppState,
    id: &str,
    job: impl FnOnce(&mut manga_runtime::Source) -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    let engine = manga_engine(state, id)?;
    tokio::task::spawn_blocking(move || {
        let mut source = engine.lock().map_err(|_| "the source stopped".to_string())?;
        job(&mut source).map_err(|err| format!("{err:#}"))
    })
    .await
    .map_err(|err| err.to_string())?
}

/// What a source can list besides search ("popular", "latest"…).
#[tauri::command]
async fn manga_source_listings(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<Vec<manga_runtime::ListingInfo>, String> {
    with_manga_source(&state, &id, |source| {
        Ok(if source.provides("get_manga_list") { source.info.listings.clone() } else { Vec::new() })
    })
    .await
}

/// A page of a source's manga: a search, a listing, or (neither) what it
/// shows for an empty search.
#[tauri::command]
async fn manga_browse(
    state: tauri::State<'_, AppState>,
    id: String,
    query: Option<String>,
    listing: Option<manga_runtime::ListingInfo>,
    page: i32,
) -> Result<manga_runtime::MangaPageResult, String> {
    with_manga_source(&state, &id, move |source| {
        let query = query.filter(|q| !q.trim().is_empty());
        match (query, listing) {
            (Some(q), _) => source.search(Some(q.trim()), page),
            (None, Some(l)) => source.listing(&l.id, &l.name, l.kind, page),
            (None, None) => source.search(None, page),
        }
    })
    .await
}

/// A manga's details and chapters.
#[tauri::command]
async fn manga_details(
    state: tauri::State<'_, AppState>,
    id: String,
    manga: manga_runtime::Manga,
) -> Result<manga_runtime::Manga, String> {
    with_manga_source(&state, &id, move |source| source.update(&manga, true, true)).await
}

/// Download chapters into the library, one after another, in the
/// background (queued on disk: see `manga_jobs`); `manga-download` events
/// report each chapter's progress, then `manga-text` its text's.
#[tauri::command]
async fn manga_download(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    manga: manga_runtime::Manga,
    chapters: Vec<manga_runtime::Chapter>,
) -> Result<(), String> {
    // The source works (it's installed and loads) before queueing.
    manga_engine(&state, &id)?;
    let jobs = chapters
        .into_iter()
        .map(|chapter| manga_jobs::DownloadJob { source: id.clone(), manga: manga.clone(), chapter, temporary: false, start_page: 0 })
        .collect();
    state.manga_jobs.add_downloads(&app, jobs);
    Ok(())
}

/// Reading a chapter (Netflix-style): it's fetched to read now, ahead of
/// other downloads, its text from the page reached before; not kept (see
/// `manga_read_close`). `volume`: it's here already (ready); else wait for
/// its `manga-download` events. `page`: where to open.
#[derive(Serialize)]
struct ReadStart {
    volume: Option<String>,
    page: usize,
    /// Its text is being read (pages without it yet show blurred).
    text: bool,
}

#[tauri::command]
async fn manga_read(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    manga: manga_runtime::Manga,
    chapter: manga_runtime::Chapter,
    next: Option<manga_runtime::Chapter>,
) -> Result<ReadStart, String> {
    let page = state.manga_reading.start(&id, manga.clone(), chapter.clone(), next);
    let here = state.manga.list().into_iter().find(|v| {
        v.origin.as_ref().is_some_and(|o| o.source == id && o.manga == manga.key && o.chapter == chapter.key)
    });
    if let Some(volume) = here {
        let _ = state.manga.set_page(&volume.id, page);
        // Here but without its text (it failed, or text reading came
        // later): read it now, from this page.
        let text = !volume.has_text && manga_ocr::installed(&ocr_dir(&state));
        if text {
            state.manga_jobs.add_text_first(&app, &volume.id);
        }
        return Ok(ReadStart { volume: Some(volume.id), page, text });
    }
    // The source works (it's installed and loads) before queueing.
    manga_engine(&state, &id)?;
    state
        .manga_jobs
        .add_downloads(&app, vec![manga_jobs::DownloadJob { source: id, manga, chapter, temporary: true, start_page: page }]);
    Ok(ReadStart { volume: None, page, text: manga_ocr::installed(&ocr_dir(&state)) })
}

/// The reader closed (or gave up waiting): a chapter fetched only to read
/// is deleted, and not fetched or read any further.
#[tauri::command]
async fn manga_read_close(
    state: tauri::State<'_, AppState>,
    volume: Option<String>,
    source: String,
    manga: String,
    chapter: String,
) -> Result<(), String> {
    state.manga_jobs.forget_download(&source, &manga, &chapter);
    if let Some(volume) = volume {
        let temporary = state.manga.open(&volume).map(|v| v.volume.temporary).unwrap_or(false);
        if temporary {
            state.manga_jobs.forget_text(&volume);
            state.manga.delete(&volume).map_err(|err| format!("{err:#}"))?;
        }
    }
    Ok(())
}

/// The page reached in a chapter being read (`finished`: its last page is
/// showing).
#[tauri::command]
async fn manga_progress(
    state: tauri::State<'_, AppState>,
    volume: String,
    source: String,
    manga: String,
    chapter: String,
    page: usize,
    pages: usize,
    finished: bool,
) -> Result<(), String> {
    // Its first page: the series' picture (made once, off the main thread).
    let first = state.manga.page_files(&volume).ok().and_then(|files| files.into_iter().next());
    let reading = state.manga_reading.clone();
    tauri::async_runtime::spawn_blocking(move || {
        reading.progress(&source, &manga, &chapter, page, pages, finished, first.as_deref());
    })
    .await
    .map_err(blocking_err)
}

/// Continue reading: the series read last, newest first.
#[derive(Serialize)]
struct ContinueItem {
    #[serde(flatten)]
    progress: manga_reading::ChapterProgress,
    /// The series' picture (the read chapter's first page), a file.
    picture: Option<String>,
}

#[tauri::command]
async fn manga_continue(state: tauri::State<'_, AppState>) -> Result<Vec<ContinueItem>, String> {
    Ok(state
        .manga_reading
        .recent()
        .into_iter()
        .map(|(progress, picture)| ContinueItem { progress, picture })
        .collect())
}

/// What's been read of a series, by chapter.
#[tauri::command]
async fn manga_series_progress(
    state: tauri::State<'_, AppState>,
    source: String,
    manga: String,
) -> Result<Vec<manga_reading::ChapterProgress>, String> {
    Ok(state.manga_reading.of_series(&source, &manga))
}

/// The chapters downloading and the text being generated (or waiting),
/// for the Manga screens when they open.
#[tauri::command]
fn manga_jobs(state: tauri::State<'_, AppState>) -> manga_jobs::Snapshot {
    state.manga_jobs.snapshot()
}

// ------------------------------------------------------- manga text (OCR) --

/// Where the text reading models are kept (downloaded from Settings).
fn ocr_dir(state: &AppState) -> PathBuf {
    state.data_dir.join("ocr")
}

#[derive(Serialize)]
struct OcrStatus {
    installed: bool,
    /// Space it takes, in bytes (installed).
    size: u64,
    /// About how much it downloads, in bytes.
    download_size: u64,
    downloading: bool,
}

#[tauri::command]
async fn ocr_status(state: tauri::State<'_, AppState>) -> Result<OcrStatus, String> {
    let dir = ocr_dir(&state);
    let size = manga_ocr::MODEL_FILES.iter().filter_map(|f| std::fs::metadata(dir.join(f)).ok()).map(|m| m.len()).sum();
    Ok(OcrStatus {
        installed: manga_ocr::installed(&dir),
        size,
        download_size: manga_ocr::MODEL_DOWNLOADS.iter().map(|d| d.2).sum(),
        downloading: state.ocr_installing.load(std::sync::atomic::Ordering::SeqCst),
    })
}

/// Download the text reading models (the user asked, from Settings):
/// `ocr-install` events report bytes so far.
#[tauri::command]
async fn ocr_install(app: AppHandle, state: tauri::State<'_, AppState>) -> Result<(), String> {
    use futures_util::StreamExt;
    use std::sync::atomic::Ordering;
    if state.ocr_installing.swap(true, Ordering::SeqCst) {
        return Err("already downloading".into());
    }
    let flag = state.ocr_installing.clone();
    let dir = ocr_dir(&state);
    let result = async {
        std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
        let client = reqwest::Client::builder()
            .user_agent("Kotoba/0.1 (Japanese reader)")
            .build()
            .map_err(|err| err.to_string())?;
        let total: u64 = manga_ocr::MODEL_DOWNLOADS.iter().map(|d| d.2).sum();
        let mut done_before = 0u64;
        for (file, url, size) in manga_ocr::MODEL_DOWNLOADS {
            let target = dir.join(file);
            if target.exists() {
                done_before += size;
                continue;
            }
            let response = client.get(*url).send().await.map_err(|err| format!("{file}: {err}"))?;
            let response = response.error_for_status().map_err(|err| format!("{file}: {err}"))?;
            let part = dir.join(format!("{file}.part"));
            let mut out = tokio::fs::File::create(&part).await.map_err(|err| err.to_string())?;
            let mut got = 0u64;
            let mut last = std::time::Instant::now();
            let mut body = response.bytes_stream();
            while let Some(chunk) = body.next().await {
                let chunk = chunk.map_err(|err| format!("{file}: {err}"))?;
                tokio::io::AsyncWriteExt::write_all(&mut out, &chunk).await.map_err(|err| err.to_string())?;
                got += chunk.len() as u64;
                if last.elapsed() > std::time::Duration::from_millis(250) {
                    last = std::time::Instant::now();
                    let _ = app.emit("ocr-install", serde_json::json!({ "done": done_before + got, "total": total }));
                }
            }
            tokio::io::AsyncWriteExt::flush(&mut out).await.map_err(|err| err.to_string())?;
            drop(out);
            std::fs::rename(&part, &target).map_err(|err| err.to_string())?;
            done_before += size;
        }
        let _ = app.emit("ocr-install", serde_json::json!({ "done": total, "total": total }));
        Ok::<(), String>(())
    }
    .await;
    flag.store(false, Ordering::SeqCst);
    result
}

#[tauri::command]
async fn ocr_remove(state: tauri::State<'_, AppState>) -> Result<(), String> {
    *state.manga_ocr.lock().map_err(|_| "text reading is busy".to_string())? = None;
    let dir = ocr_dir(&state);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// Generate a library volume's text (one downloaded or imported before
/// text reading was installed, or whose generation failed): queued, then
/// `manga-text` events report pages done.
#[tauri::command]
async fn manga_read_text(app: AppHandle, state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    if !manga_ocr::installed(&ocr_dir(&state)) {
        return Err("install text reading in Settings first".into());
    }
    state.manga_jobs.add_text(&app, &id);
    Ok(())
}

/// Manga text translated (the "?" in the reader's text panel): into the
/// language picked for second subtitles, else English. Google Translate,
/// with DeepL (the user's key) when Google fails or limits requests.
/// Nothing is saved.
#[derive(Serialize)]
struct MangaTranslation {
    translations: Vec<String>,
    service: &'static str,
    language: String,
}

#[tauri::command]
async fn manga_translate(state: tauri::State<'_, AppState>, lines: Vec<String>) -> Result<MangaTranslation, String> {
    use jp_tv_core::secondary;
    let settings = state.settings.read().await.clone();
    let language = settings
        .secondary_language
        .as_deref()
        .and_then(secondary::language)
        .or_else(|| secondary::language("en"))
        .ok_or("no translation language")?;
    let deepl_key = settings.deepl_api_key.as_deref().filter(|k| !k.trim().is_empty());
    let lines: Vec<String> = lines.iter().map(|l| l.replace('\n', "")).collect();
    let (translations, service) = state
        .translator
        .translate_fresh(&lines, language.code, deepl_key, language.deepl)
        .await
        .map_err(|err| format!("{err:#}"))?;
    Ok(MangaTranslation { translations, service, language: language.name.to_string() })
}

/// A manga bubble or a subtitle line explained by the user's AI services
/// (Ask AI): piece by piece, with its grammar, then translated, in the
/// language picked for second subtitles (else English); or, when a part was
/// picked, that part in detail. Streamed as `manga-explain` events for
/// `request`: "start" (a service begins: what came before from another is
/// dropped), "text", "failed" (that service, why). The services are tried
/// in the user's order. Nothing is saved.
#[derive(Serialize)]
struct Explained {
    provider: String,
    model: String,
}

#[tauri::command]
async fn ai_explain(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    request: String,
    // "manga", "video", "song" or "visual_novel".
    kind: String,
    // The manga or show, and the chapter or episode.
    title: String,
    part: String,
    text: String,
    context: Vec<String>,
    focus: Option<(usize, usize)>,
) -> Result<Explained, String> {
    use jp_tv_core::secondary;
    let video = kind == "video";
    let song = kind == "song";
    let novel = kind == "visual_novel";
    // A part picked (character range): it's explained in detail; none (or
    // all of it): the whole line, piece by piece.
    let line = text.replace('\n', "");
    let chars: Vec<char> = line.chars().collect();
    let focus = focus
        .map(|(start, end)| (start.min(chars.len()), end.min(chars.len())))
        .filter(|(start, end)| start < end && !(*start == 0 && *end == chars.len()));
    let picked: Option<String> = focus.map(|(start, end)| chars[start..end].iter().collect());
    let settings = state.settings.read().await.clone();
    if settings.ai_providers.is_empty() {
        return Err("add an AI service in Settings → Manga".into());
    }
    let language = settings
        .secondary_language
        .as_deref()
        .and_then(secondary::language)
        .or_else(|| secondary::language("en"))
        .map(|l| l.name)
        .unwrap_or("English");
    let title = title.trim();
    // The words that differ between a manga and a video.
    let (what, unit, unit_short, context_is, title_label, part_label) = if song {
        (
            if title.is_empty() { "a Japanese song".to_string() } else { format!("\"{title}\" (a Japanese song)") },
            "one line of its lyrics",
            "line",
            "the lyrics up to this line (marked >>> <<<)",
            "Song",
            "Artist",
        )
    } else if novel {
        (
            if title.is_empty() { "a Japanese visual novel".to_string() } else { format!("the visual novel \"{title}\"") },
            "one line of its text (narration or dialogue)",
            "line",
            "the lines read just before it, up to this one (marked >>> <<<)",
            "Visual novel",
            "Scene",
        )
    } else if video {
        (
            if title.is_empty() { "a Japanese show or film".to_string() } else { format!("\"{title}\" (a Japanese show or film)") },
            "one line of dialogue from its Japanese subtitles",
            "line",
            "the lines said just before it, up to this one (marked >>> <<<)",
            "Show",
            "Episode",
        )
    } else {
        (
            if title.is_empty() { "a manga".to_string() } else { format!("the manga \"{title}\"") },
            "one speech bubble or caption",
            "bubble",
            "the bubbles read so far (a few pages, up to this one, which is marked >>> <<<), in reading order",
            "Manga",
            "Chapter",
        )
    };
    let verb = if song { "listen to" } else if video { "watch" } else { "read" };
    let first = if song {
        "Lyrics are often poetic: subjects and particles get dropped, and a line can be a fragment of a sentence running into the next. Say so briefly when that's the case."
    } else if novel {
        "The text comes straight from the game, so it's exact. A line can be a fragment of a sentence that runs on from the one before; say so briefly when that's the case."
    } else if video {
        "If the line looks mistranscribed or cut off mid-sentence (subtitles sometimes are), say so first, briefly."
    } else {
        "If the text looks misread by OCR (a wrong or missing character), say so first, with the likely right text."
    };
    let how = match &picked {
        None => format!(
            "How to explain:\n\
             - {first}\n\
             - Break the {unit_short} into its pieces, in order, as a numbered list. Each item starts with the piece in bold, with its kanji form or reading in brackets when it helps (e.g. **ひとこと（一言）**). Under it, short bullet points: what each part means, a particle's role, a conjugation step by step from the dictionary form (e.g. 添える → 添えます → 添えたい), and what the form adds.\n\
             - Spend more words on what's interesting or hard: an uncommon word, a set phrase, a nuance, slang, dialect, a contraction, wordplay. Keep common things short.\n\
             - When it helps, after the list add \"### Examples\" with a few natural example sentences as a table (Japanese | {language}), and \"### Nuance\" with a short note, e.g. how it differs from a similar word.\n\
             - End with one line: \"**Translation:**\" and a natural translation of the whole {unit_short}, as it's meant in this scene.\n"
        ),
        Some(_) => format!(
            "How to explain: the learner picked one part of the {unit_short}, marked 【 】. Explain that part in detail, in the context of the whole sentence and the scene:\n\
             - Start with the part in bold, with its kanji form or reading in brackets when it helps.\n\
             - How it's built: each piece in it, a particle's role, a conjugation step by step from the dictionary form, and what the form adds. If the part starts or ends inside a word, say what the whole word is.\n\
             - What it means here and why it's used in this sentence: its nuance, tone, and how it differs from similar words or expressions.\n\
             - \"### Examples\": a few natural example sentences with it, as a table (Japanese | {language}).\n\
             - End with one line: \"**Translation:**\" and a natural translation of the whole {unit_short}, as it's meant in this scene.\n"
        ),
    };
    let system = format!(
        "You are a friendly Japanese teacher helping a learner {verb} {what} in Japanese. Explain {unit} to them, in {language}, using Markdown.\n\n\
         Context: you're given the title, the {part_lower}, and {context_is}. Use them: who is speaking and to whom, what is happening in the scene, omitted subjects, tone. If you know this work, use what you know of its characters and story so far to explain the line as it's meant here, without spoiling later events. If you're unsure of something, say so rather than guessing.\n\n\
         You may also get entries from the learner's own dictionaries for words in the {unit_short} (dictionary form, reading, inflection, meanings). Rely on them for readings and meanings, and when a word has several senses, say which one fits here. They come from a simple scan, so a word may be split wrongly; then go by the sentence.\n\n\
         {how}\
         No introduction or closing remarks.",
        part_lower = part_label.to_lowercase(),
    );
    let mut user = String::new();
    if !title.is_empty() {
        user.push_str(&format!("{title_label}: {title}\n"));
    }
    if !part.trim().is_empty() {
        user.push_str(&format!("{part_label}: {}\n", part.trim()));
    }
    let context: Vec<String> = context.iter().map(|l| l.replace('\n', " ")).filter(|l| !l.trim().is_empty()).collect();
    if !context.is_empty() {
        let label = if song {
            "The lyrics so far, in order"
        } else if video {
            "The lines said so far, in order"
        } else {
            "The bubbles read so far, in reading order"
        };
        user.push_str(&format!("\n{label} (the one to explain is marked >>> <<<):\n{}\n", context.join("\n")));
    }
    match (focus, &picked) {
        (Some((start, end)), Some(picked)) => {
            let marked: String = chars[..start].iter().chain(['【'].iter()).chain(chars[start..end].iter()).chain(['】'].iter()).chain(chars[end..].iter()).collect();
            user.push_str(&format!("\nThe {unit_short}:\n{marked}\n\nThe part to explain: {picked}\n"));
        }
        _ => user.push_str(&format!("\nThe {unit_short} to explain:\n{line}\n")),
    }
    // Its words as the user's dictionaries know them (none installed: none):
    // the picked part's, when one was picked.
    let store = state.dictionaries.clone();
    let scanned = picked.clone().unwrap_or_else(|| line.clone());
    let words = tauri::async_runtime::spawn_blocking(move || store.sentence_words(&scanned, 30))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    if !words.is_empty() {
        user.push_str("\nDictionary entries for words in it:\n");
        for word in &words {
            let reading = if word.reading.is_empty() || word.reading == word.expression {
                String::new()
            } else {
                format!("（{}）", word.reading)
            };
            let form = if word.reasons.is_empty() { String::new() } else { format!(" [{}]", word.reasons.join(" < ")) };
            user.push_str(&format!(
                "- {} → {}{}{}: {} ({})\n",
                word.source,
                word.expression,
                reading,
                form,
                word.meanings.join(" | "),
                word.dictionary
            ));
        }
    }

    let emit = |payload: serde_json::Value| {
        let _ = app.emit("manga-explain", payload);
    };
    let mut failures = Vec::new();
    for provider in &settings.ai_providers {
        let (name, model) = (provider.name().to_string(), provider.model().to_string());
        emit(serde_json::json!({ "request": request, "kind": "start", "provider": name, "model": model }));
        let result = jp_tv_core::ai::stream(provider, &system, &user, |text| {
            emit(serde_json::json!({ "request": request, "kind": "text", "text": text }));
        })
        .await;
        match result {
            Ok(()) => return Ok(Explained { provider: name, model }),
            Err(err) => {
                emit(serde_json::json!({ "request": request, "kind": "failed", "provider": name, "error": err.to_string() }));
                failures.push(format!("{name}: {err}"));
            }
        }
    }
    Err(failures.join(" · "))
}

/// The user's AI services, in the order they're tried (names and models
/// only: for the reader's picker).
#[derive(Serialize)]
struct AiChoice {
    name: String,
    model: String,
}

#[tauri::command]
async fn ai_choices(state: tauri::State<'_, AppState>) -> Result<Vec<AiChoice>, String> {
    let settings = state.settings.read().await;
    Ok(settings
        .ai_providers
        .iter()
        .map(|p| AiChoice { name: p.name().to_string(), model: p.model().to_string() })
        .collect())
}

/// Make one of the user's AI services the first tried (picked in the
/// reader): it moves to the top of the list in Settings.
#[tauri::command]
async fn ai_make_default(state: tauri::State<'_, AppState>, index: usize) -> Result<(), String> {
    let mut settings = state.settings.write().await;
    if index >= settings.ai_providers.len() {
        return Err("that AI service isn't there any more".into());
    }
    let provider = settings.ai_providers.remove(index);
    settings.ai_providers.insert(0, provider);
    let bytes = serde_json::to_vec_pretty(&*settings).map_err(|err| err.to_string())?;
    std::fs::write(state.settings_path(), bytes).map_err(|err| err.to_string())
}

/// The AI services Settings offers.
#[tauri::command]
fn ai_presets() -> &'static [jp_tv_core::ai::Preset] {
    jp_tv_core::ai::PRESETS
}

/// Check an AI service (its key and model) with a tiny question.
#[tauri::command]
async fn ai_check(provider: jp_tv_core::ai::AiProvider) -> Result<KeyCheck, String> {
    Ok(match jp_tv_core::ai::check(&provider).await {
        Ok(message) => KeyCheck { valid: Some(true), message },
        Err(err) => {
            let message = err.to_string();
            // Only a rejected key or a missing model is surely wrong; the rest
            // (offline, busy, limits) may pass.
            let wrong = message.contains("rejected the API key") || message.contains("doesn't have the model") || message.starts_with("no ");
            KeyCheck { valid: if wrong { Some(false) } else { None }, message }
        }
    })
}

/// A series' information from AniList, by its title (none when AniList
/// doesn't have it for sure, or can't be reached: it's extra).
#[tauri::command]
async fn manga_series_info(title: String) -> Result<Option<jp_tv_core::manga_info::SeriesInfo>, String> {
    Ok(jp_tv_core::manga_info::find(&title).await.ok().flatten())
}

/// A chapter's name for the library: "Vol. 2 · Ch. 10 · title", or its key.
fn chapter_title(chapter: &manga_runtime::Chapter) -> String {
    let number = |n: f32| if n.fract() == 0.0 { format!("{}", n as i64) } else { format!("{n}") };
    let mut parts = Vec::new();
    if let Some(v) = chapter.volume_number {
        parts.push(format!("Vol. {}", number(v)));
    }
    if let Some(c) = chapter.chapter_number {
        parts.push(format!("Ch. {}", number(c)));
    }
    if let Some(t) = chapter.title.as_ref().filter(|t| !t.trim().is_empty()) {
        parts.push(t.trim().to_string());
    }
    if parts.is_empty() {
        chapter.key.clone()
    } else {
        parts.join(" · ")
    }
}

/// How an API key check went: `valid` false when the service rejected the
/// key, none when it couldn't be checked (offline, service down); `message`
/// says what was found ("Connected · …") or what went wrong.
#[derive(Serialize)]
struct KeyCheck {
    valid: Option<bool>,
    message: String,
}

/// Check an API key with its service ("jimaku", "deepl", "tmdb") before
/// it's saved, or when Settings opens.
#[tauri::command]
async fn check_api_key(state: tauri::State<'_, AppState>, service: String, key: String) -> Result<KeyCheck, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("no key".into());
    }
    let result = match service.as_str() {
        "jimaku" => jp_tv_core::subtitle_sources::check_jimaku_key(key).await,
        "deepl" => state.translator.check_deepl_key(key).await,
        "tmdb" => match jp_tv_core::tmdb::Tmdb::new(key) {
            Ok(tmdb) => tmdb.check().await,
            Err(err) => Err(err),
        },
        other => return Err(format!("unknown service {other}")),
    };
    Ok(match result {
        Ok(message) => KeyCheck { valid: Some(true), message },
        Err(err) => {
            let message = format!("{err:#}");
            let rejected = message.contains("rejected the API key");
            KeyCheck { valid: if rejected { Some(false) } else { None }, message }
        }
    })
}

#[tauri::command]
async fn get_settings(state: tauri::State<'_, AppState>) -> Result<AppSettings, String> {
    Ok(state.settings.read().await.clone())
}

#[tauri::command]
async fn save_settings(state: tauri::State<'_, AppState>, mut settings: AppSettings) -> Result<(), String> {
    // Internal flags aren't edited by the UI; keep them.
    {
        let current = state.settings.read().await;
        settings.cinemeta_removed = current.cinemeta_removed;
        settings.japan_catalog_installed = current.japan_catalog_installed;
        settings.anime_catalog_installed = current.anime_catalog_installed;
        settings.kitsu_removed = current.kitsu_removed;
    }
    let bytes = serde_json::to_vec_pretty(&settings).map_err(|err| err.to_string())?;
    std::fs::write(state.settings_path(), bytes).map_err(|err| err.to_string())?;
    state.japan.set_tmdb_key(settings.tmdb_api_key.clone());
    *state.settings.write().await = settings;
    // Second-subtitle sources were picked under the old settings (e.g.
    // "nothing found" before machine translation was turned on): pick again.
    state.secondary.lock().await.clear();
    Ok(())
}

#[derive(Serialize)]
struct IdentityView {
    identity: MediaIdentity,
    label: String,
}

fn identity_view(identity: MediaIdentity) -> IdentityView {
    IdentityView { label: identity.label(), identity }
}

#[tauri::command]
async fn subtitle_context(state: tauri::State<'_, AppState>, id: String) -> Result<IdentityView, String> {
    let identity = state
        .sessions_identity
        .lock()
        .await
        .get(&id)
        .map(|p| p.identity.clone())
        .unwrap_or_default();
    Ok(identity_view(identity))
}

/// A correction typed into the 字幕 panel.
#[derive(serde::Deserialize)]
struct IdentityOverride {
    title: String,
    episode: Option<u32>,
}

#[derive(Serialize, Clone)]
struct SubtitleSearchResult {
    identity: MediaIdentity,
    label: String,
    candidates: Vec<SubtitleCandidate>,
}

/// Resolve the session's identity to database IDs (once), then search the
/// free Kitsunekko mirror and JP-Subtitles repo and, with a key, Jimaku. An override with a
/// different title re-identifies the show from that title.
#[tauri::command]
async fn subtitle_search(
    state: tauri::State<'_, AppState>,
    id: String,
    over: Option<IdentityOverride>,
) -> Result<SubtitleSearchResult, String> {
    let Some(mut playing) = state.sessions_identity.lock().await.get(&id).cloned() else {
        return Err("player session has ended".to_string());
    };

    if let Some(over) = over {
        let title = over.title.trim();
        if !title.is_empty() && !title.eq_ignore_ascii_case(playing.identity.title.trim()) {
            playing.identity = MediaIdentity {
                title: title.to_string(),
                episode: over.episode,
                source: "manual".into(),
                ..Default::default()
            };
        } else {
            playing.identity.episode = over.episode;
        }
    }
    let result = search_subtitles(&state, &mut playing).await;
    state.sessions_identity.lock().await.insert(id.clone(), playing);
    result
}

/// Resolve `playing`'s identity (in place) and search every subtitle source.
async fn search_subtitles(state: &AppState, playing: &mut PlayingIdentity) -> Result<SubtitleSearchResult, String> {
    playing.identity = media_identity::resolve(playing.identity.clone()).await;
    if let (Some(library_key), false) = (&playing.library_key, playing.identity.source == "filename") {
        state.remember_identity(library_key, &playing.identity).await;
    }

    // All sources in parallel; Jimaku (when keyed) is the more complete one.
    let cache = state.data_dir.join("subtitle-mirror-index.json");
    let repo_cache = state.data_dir.join("jp-subtitles-index.json");
    let key = state.jimaku_key().await;
    let identity = &playing.identity;
    let (jimaku, mirror, repo) = tokio::join!(
        async {
            match &key {
                Some(key) => subtitle_sources::search_jimaku(key, identity).await.map(Some),
                None => Ok(None),
            }
        },
        jp_tv_core::subtitle_mirror::search(identity, &cache),
        jp_tv_core::subtitle_repo::search(identity, &repo_cache),
    );
    let mut candidates = Vec::new();
    let mut errors = Vec::new();
    match jimaku {
        Ok(found) => candidates.extend(found.unwrap_or_default()),
        Err(err) => errors.push(format!("Jimaku: {err:#}")),
    }
    match mirror {
        Ok(found) => {
            // Same file offered by both: keep the first.
            for candidate in found {
                if !candidates.iter().any(|c| c.file_name == candidate.file_name) {
                    candidates.push(candidate);
                }
            }
        }
        Err(err) => errors.push(format!("Kitsunekko mirror: {err:#}")),
    }
    match repo {
        Ok(found) => {
            for candidate in found {
                if !candidates.iter().any(|c| c.file_name == candidate.file_name) {
                    candidates.push(candidate);
                }
            }
        }
        Err(err) => errors.push(format!("JP-Subtitles: {err:#}")),
    }
    if candidates.is_empty() && !errors.is_empty() {
        return Err(errors.join(" · "));
    }
    Ok(SubtitleSearchResult {
        label: playing.identity.label(),
        identity: playing.identity.clone(),
        candidates,
    })
}

#[derive(Serialize)]
struct LoadedSubtitles {
    file_name: String,
    lines: usize,
}

/// Subtitles fetched while the player was opening (video without a
/// Japanese track): the search, and the best match already loaded.
#[derive(Serialize)]
struct PreparedSubtitles {
    search: Option<SubtitleSearchResult>,
    /// URL of the loaded candidate, with what was loaded.
    loaded: Option<(String, LoadedSubtitles)>,
    error: Option<String>,
}

#[derive(Serialize)]
struct OpenedPlayer {
    session: SessionView,
    subtitles: Option<PreparedSubtitles>,
}

#[tauri::command]
async fn subtitle_load(
    state: tauri::State<'_, AppState>,
    id: String,
    url: String,
    file_name: String,
) -> Result<LoadedSubtitles, String> {
    let key = state.jimaku_key().await;
    let episode = state.sessions_identity.lock().await.get(&id).and_then(|p| p.identity.episode);
    let (file_name, cues) = subtitle_sources::load_candidate(key.as_deref(), &url, &file_name, episode)
        .await
        .map_err(|err| format!("{err:#}"))?;
    let lines = cues.len();
    session(&state, &id).await?.set_external_subtitles(cues).await;
    Ok(LoadedSubtitles { file_name, lines })
}

async fn session(state: &AppState, id: &str) -> Result<Arc<jp_tv_core::HlsSession>, String> {
    hls(state)
        .await?
        .get(id)
        .await
        .ok_or_else(|| "player session has ended".to_string())
}

/// Furigana for subtitle lines: each line as parts with readings over kanji.
#[tauri::command]
async fn subtitle_furigana(
    state: tauri::State<'_, AppState>,
    lines: Vec<String>,
) -> Result<Vec<Vec<jp_tv_core::furigana::Part>>, String> {
    let furigana = furigana_analyzer(&state).await?;
    // Words it doesn't know get their reading from the installed dictionaries.
    let dictionaries = state.dictionaries.clone();
    tokio::task::spawn_blocking(move || {
        lines
            .iter()
            .map(|line| {
                // Checked against the installed dictionaries (Jitendex,
                // JmdictFurigana); IPADIC alone when there are none.
                jp_tv_core::furigana::fill_unknown(furigana.annotate_checked(line, &*dictionaries), |word| {
                    dictionaries.reading_of(word).ok().flatten()
                })
            })
            .collect()
    })
    .await
    .map_err(|err| err.to_string())
}

/// Player-side events for the playback diagnostics log.
#[tauri::command]
async fn player_log(state: tauri::State<'_, AppState>, id: String, message: String) -> Result<(), String> {
    session(&state, &id).await?.log(&message);
    Ok(())
}

#[tauri::command]
async fn player_cues(state: tauri::State<'_, AppState>, id: String) -> Result<Vec<Cue>, String> {
    Ok(session(&state, &id).await?.cues().await)
}

#[tauri::command]
async fn player_set_tracks(
    state: tauri::State<'_, AppState>,
    id: String,
    audio: Option<usize>,
    subtitle: Option<usize>,
) -> Result<SessionView, String> {
    let session = session(&state, &id).await?;
    session.set_tracks(audio, subtitle).await;
    Ok(session.view().await)
}

/// Load a subtitle file (dropped onto the player) in place of embedded tracks.
#[tauri::command]
async fn player_load_subtitles(
    state: tauri::State<'_, AppState>,
    id: String,
    path: String,
) -> Result<usize, String> {
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|err| format!("reading {path}: {err}"))?;
    let cues = subtitles::parse(&subtitle_sources::decode_text(&bytes));
    if cues.is_empty() {
        return Err("no subtitle lines found — is this an .ass/.srt/.vtt file?".to_string());
    }
    let count = cues.len();
    session(&state, &id).await?.set_external_subtitles(cues).await;
    Ok(count)
}

#[tauri::command]
/// Word cards keep the whole lookup: every dictionary's definitions,
/// frequencies, pitch, and every kanji in the word.
async fn with_word_details(state: &AppState, line: &mut LineSelection) -> Result<(), String> {
    if let Some(target) = line.target.as_mut() {
        if let Some(entry) = target.entry.take() {
            let store = state.dictionaries.clone();
            let word = target.word.clone();
            let kanji = tauri::async_runtime::spawn_blocking(move || store.kanji(&word))
                .await
                .map_err(blocking_err)?
                .unwrap_or_default();
            let details = jp_tv_core::WordDetails::new(entry, kanji);
            if let Some(first) = details.definitions.first() {
                target.definition = first.text.clone();
                target.dictionary = first.dictionary.clone();
            }
            target.details = Some(details);
        }
    }
    Ok(())
}

/// A screenshot or audio clip captured by a web page (base64).
#[derive(serde::Deserialize)]
struct CapturedFile {
    base64: String,
    /// "jpg", "png", "webm", "mp3"…
    extension: String,
}

impl CapturedFile {
    fn decode(self) -> Result<mining::Captured, String> {
        use base64::Engine;
        // Tolerate a data: URL prefix.
        let data = self.base64.split_once(',').map_or(self.base64.as_str(), |(_, d)| d);
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|err| format!("bad base64: {err}"))?;
        Ok(mining::Captured { bytes, extension: self.extension })
    }
}

/// Mine a line from a page outside Kotoba's player (a streaming site in the
/// web window, later the browser extension): its media was captured there.
#[tauri::command]
async fn web_mine(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    line: LineSelection,
    image: Option<CapturedFile>,
    audio: Option<CapturedFile>,
    title: Option<String>,
) -> Result<MineOutcome, String> {
    mine_captured_line(&app, &state, line, image, audio, title).await
}

async fn mine_captured_line<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    mut line: LineSelection,
    image: Option<CapturedFile>,
    audio: Option<CapturedFile>,
    title: Option<String>,
) -> Result<MineOutcome, String> {
    with_word_details(state, &mut line).await?;
    let image = image.map(CapturedFile::decode).transpose()?;
    let audio = audio.map(CapturedFile::decode).transpose()?;
    let mut outcome = mining::mine_captured(line, image, audio, &state.media_dir(), title)
        .await
        .map_err(|err| format!("{err:#}"))?;
    with_word_audio(&state, &mut outcome.card).await;
    let mut store = state.mining.lock().await;
    store.cards.push(outcome.card.clone());
    store.save(&state.cards_path()).map_err(|err| format!("saving card: {err:#}"))?;
    let _ = app.emit("mined-card", &outcome);
    Ok(outcome)
}

/// A mined word's recording (`jp_tv_core::word_audio`), saved with its card
/// as `<id>.word.mp3`; none when there's no recording or no connection (the
/// card is kept without it).
async fn with_word_audio(state: &AppState, card: &mut MinedCard) {
    let Some(word) = card.word.clone() else { return };
    let reading = card.reading.clone().unwrap_or_default();
    if let Ok(Some(bytes)) = jp_tv_core::word_audio::recording(&word, &reading).await {
        let name = format!("{}.word.mp3", card.id);
        if std::fs::write(state.media_dir().join(&name), bytes).is_ok() {
            card.word_audio = Some(name);
        }
    }
}

/// A word's recording by a native speaker, to play in the dictionary (a
/// data URL); none when there isn't one (the app's own voice says it).
#[tauri::command]
async fn word_audio(expression: String, reading: String) -> Result<Option<String>, String> {
    use base64::Engine;
    let found = jp_tv_core::word_audio::recording(&expression, &reading).await.map_err(|err| format!("{err:#}"))?;
    Ok(found.map(|bytes| format!("data:audio/mpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))))
}

/// Mine a manga text box: the word (or just the sentence), with a picture
/// of the panel it's in (`jp_tv_core::panel`); no audio.
#[tauri::command]
async fn manga_mine(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    page: usize,
    block: usize,
    mut line: LineSelection,
) -> Result<MineOutcome, String> {
    let text_box = state.manga.text_box(&id, page, block).map_err(|err| format!("{err:#}"))?;
    with_word_details(&state, &mut line).await?;
    // Where it's from: the series (the volume's title when imported alone),
    // then the chapter or volume.
    let series = if text_box.series.trim().is_empty() { text_box.title.clone() } else { text_box.series.clone() };
    let chapter = (series != text_box.title).then(|| text_box.title.clone());
    line.show = Some(jp_tv_core::mining::ShowRef {
        title: series.clone(),
        season: None,
        episode: None,
        episode_title: chapter.clone(),
        movie: false,
        ..Default::default()
    });
    let source = match &chapter {
        Some(chapter) => format!("{series} · {chapter} · p. {}", page + 1),
        None => format!("{series} · p. {}", page + 1),
    };
    let (file, size, bbox) = (text_box.file, text_box.page_size, text_box.bbox);
    let picture = tauri::async_runtime::spawn_blocking(move || jp_tv_core::panel::card_picture(&file, size, bbox))
        .await
        .map_err(blocking_err)?;
    let (image, picture_warning) = match picture {
        Ok(bytes) => (Some(mining::Captured { bytes, extension: "jpg".into() }), None),
        Err(err) => (None, Some(format!("picture: {err:#}"))),
    };
    let mut outcome = mining::mine_captured(line, image, None, &state.media_dir(), Some(source))
        .await
        .map_err(|err| format!("{err:#}"))?;
    outcome.warnings.extend(picture_warning);
    // No time in a video.
    outcome.card.start = None;
    outcome.card.end = None;
    with_word_audio(&state, &mut outcome.card).await;
    let mut store = state.mining.lock().await;
    store.cards.push(outcome.card.clone());
    store.save(&state.cards_path()).map_err(|err| format!("saving card: {err:#}"))?;
    let _ = app.emit("mined-card", &outcome);
    Ok(outcome)
}

/// Mine a visual novel's line: the word (or just the sentence), with the
/// game's screen as the picture (taken by the page); no audio.
#[tauri::command]
async fn vn_mine(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    title: String,
    mut line: LineSelection,
    image: Option<CapturedFile>,
) -> Result<MineOutcome, String> {
    with_word_details(&state, &mut line).await?;
    line.show = Some(jp_tv_core::mining::ShowRef { title: title.clone(), visual_novel: true, ..Default::default() });
    let image = image.map(CapturedFile::decode).transpose()?;
    let mut outcome = mining::mine_captured(line, image, None, &state.media_dir(), Some(title))
        .await
        .map_err(|err| format!("{err:#}"))?;
    // No time in a video.
    outcome.card.start = None;
    outcome.card.end = None;
    with_word_audio(&state, &mut outcome.card).await;
    let mut store = state.mining.lock().await;
    store.cards.push(outcome.card.clone());
    store.save(&state.cards_path()).map_err(|err| format!("saving card: {err:#}"))?;
    let _ = app.emit("mined-card", &outcome);
    Ok(outcome)
}

/// Subtitle file text (ASS, SRT, WebVTT, TTML) → timed lines, for pages
/// that fetch subtitles themselves (streaming sites).
#[tauri::command]
fn subtitles_parse(content: String) -> Vec<Cue> {
    subtitles::parse(&content)
}

/// iOS's own alert with a text field (prompt_bridge.m): what was typed, or
/// none when cancelled. Elsewhere an error (the page shows its own dialog).
/// Where this device keeps its sync settings and the cards as they were
/// after the last sync (`sync.rs`).
fn sync_dir(state: &AppState) -> PathBuf {
    state.data_dir.join("sync")
}

/// One sync at a time (a timer and the page may ask together).
static SYNCING: Mutex<()> = Mutex::const_new(());

fn sync_config(state: &AppState) -> sync::Config {
    let mut config: sync::Config = sync::load(&sync_dir(state).join("config.json"));
    if config.device.is_empty() {
        #[cfg(target_os = "ios")]
        let name = {
            unsafe extern "C" {
                fn kotoba_device_model() -> *mut std::ffi::c_char;
            }
            let raw = unsafe { kotoba_device_model() };
            let name = unsafe { std::ffi::CStr::from_ptr(raw) }.to_string_lossy().into_owned();
            unsafe { libc_free(raw.cast()) };
            name
        };
        #[cfg(not(target_os = "ios"))]
        let name = "Mac".to_string();
        let tag = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() ^ d.as_secs() as u32)
            .unwrap_or(0)
            & 0xffff;
        let name: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        config.device = format!("{}-{tag:04x}", if name.is_empty() { "Device" } else { &name });
        let _ = sync::save(&sync_dir(state).join("config.json"), &config);
    }
    config
}

#[cfg(target_os = "ios")]
unsafe fn libc_free(ptr: *mut std::ffi::c_void) {
    unsafe extern "C" {
        fn free(ptr: *mut std::ffi::c_void);
    }
    unsafe { free(ptr) }
}

/// The picked folder, opened (iOS: from its bookmark).
fn sync_folder(config: &sync::Config) -> Option<PathBuf> {
    #[cfg(target_os = "ios")]
    {
        use std::ffi::{CStr, CString};
        unsafe extern "C" {
            fn kotoba_sync_open(bookmark: *const std::ffi::c_char) -> *mut std::ffi::c_char;
        }
        let bookmark = CString::new(config.bookmark.clone()?).ok()?;
        let raw = unsafe { kotoba_sync_open(bookmark.as_ptr()) };
        if raw.is_null() {
            return None;
        }
        let path = unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned();
        unsafe { libc_free(raw.cast()) };
        Some(PathBuf::from(path))
    }
    #[cfg(not(target_os = "ios"))]
    config.path.as_ref().map(PathBuf::from)
}

#[derive(Serialize)]
struct SyncStatus {
    /// The folder's name; none: not syncing.
    folder: Option<String>,
    /// Unix seconds of the last sync.
    last: Option<u64>,
    /// This device's name in the folder.
    device: String,
}

#[tauri::command]
async fn sync_status(state: tauri::State<'_, AppState>) -> Result<SyncStatus, String> {
    let config = sync_config(&state);
    let on = config.bookmark.is_some() || config.path.is_some();
    Ok(SyncStatus { folder: on.then(|| config.folder.clone().unwrap_or_default()), last: config.last, device: config.device })
}

/// Pick the folder to sync through (Files' picker); its name, or none if
/// cancelled. A new folder starts from scratch: everything is sent.
#[tauri::command]
async fn sync_choose_folder(state: tauri::State<'_, AppState>) -> Result<Option<String>, String> {
    #[cfg(target_os = "ios")]
    {
        use std::ffi::{c_char, CStr};
        static WAITING: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<Option<(String, String)>>>> =
            std::sync::Mutex::new(None);
        unsafe extern "C" {
            fn kotoba_pick_sync_folder(done: extern "C" fn(*const c_char, *const c_char));
        }
        extern "C" fn done(bookmark: *const c_char, name: *const c_char) {
            let picked = (!bookmark.is_null() && !name.is_null()).then(|| unsafe {
                (
                    CStr::from_ptr(bookmark).to_string_lossy().into_owned(),
                    CStr::from_ptr(name).to_string_lossy().into_owned(),
                )
            });
            if let Some(waiter) = WAITING.lock().ok().and_then(|mut w| w.take()) {
                let _ = waiter.send(picked);
            }
        }
        let (send, receive) = tokio::sync::oneshot::channel();
        *WAITING.lock().map_err(|_| "busy")? = Some(send);
        unsafe { kotoba_pick_sync_folder(done) };
        let Some((bookmark, name)) = receive.await.map_err(|_| "the picker closed".to_string())? else {
            return Ok(None);
        };
        let _guard = SYNCING.lock().await;
        let mut config = sync_config(&state);
        config.bookmark = Some(bookmark);
        config.folder = Some(name.clone());
        config.last = None;
        let dir = sync_dir(&state);
        sync::save(&dir.join("config.json"), &config).map_err(|err| format!("{err:#}"))?;
        let _ = std::fs::remove_file(dir.join("base.json"));
        return Ok(Some(name));
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = state;
        Err("choosing a folder is on iPhone and iPad for now".to_string())
    }
}

/// Stop syncing on this device (the folder and the other devices keep
/// everything).
#[tauri::command]
async fn sync_stop(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let _guard = SYNCING.lock().await;
    let mut config = sync_config(&state);
    config.bookmark = None;
    config.path = None;
    config.folder = None;
    config.last = None;
    let dir = sync_dir(&state);
    let _ = std::fs::remove_file(dir.join("base.json"));
    sync::save(&dir.join("config.json"), &config).map_err(|err| format!("{err:#}"))
}

/// Send this device's changes and take the others' (none: not syncing).
/// `plan`: the page's study plan, merged with the other devices'.
#[tauri::command]
async fn sync_now(state: tauri::State<'_, AppState>, plan: sync::Plan) -> Result<Option<sync::Outcome>, String> {
    let _guard = SYNCING.lock().await;
    let mut config = sync_config(&state);
    if config.bookmark.is_none() && config.path.is_none() {
        return Ok(None);
    }
    let picked = sync_folder(&config).ok_or("Can't open the sync folder. Choose it again.")?;
    let root = sync::root_of(&picked);
    std::fs::create_dir_all(root.join("devices")).map_err(|err| format!("{err:#}"))?;
    #[cfg(target_os = "ios")]
    {
        // The other devices' logs brought down from iCloud (a few seconds
        // at most; the rest next time).
        let dir = std::ffi::CString::new(root.display().to_string()).map_err(|err| format!("{err:#}"))?;
        tokio::task::spawn_blocking(move || {
            unsafe extern "C" {
                fn kotoba_sync_fetch(dir: *const std::ffi::c_char, wait: f64);
            }
            unsafe { kotoba_sync_fetch(dir.as_ptr(), 6.0) };
        })
        .await
        .map_err(|err| format!("{err:#}"))?;
    }
    let dir = sync_dir(&state);
    let mut base: sync::Base = sync::load(&dir.join("base.json"));
    let mut store = state.mining.lock().await;
    let outcome = sync::run(&mut store, &state.media_dir(), &root, &config.device, &mut base, plan)
        .map_err(|err| format!("syncing: {err:#}"))?;
    store.save(&state.cards_path()).map_err(|err| format!("saving cards: {err:#}"))?;
    drop(store);
    sync::save(&dir.join("base.json"), &base).map_err(|err| format!("{err:#}"))?;
    config.last = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs());
    sync::save(&dir.join("config.json"), &config).map_err(|err| format!("{err:#}"))?;
    Ok(Some(outcome))
}

/// A card's schedule worked out again (answers from another device), its
/// answers left as they are.
#[tauri::command]
async fn set_mined_schedule(state: tauri::State<'_, AppState>, id: String, review: serde_json::Value) -> Result<(), String> {
    let mut store = state.mining.lock().await;
    let card = store.get_mut(&id).ok_or("no such card")?;
    card.review = Some(review);
    store.save(&state.cards_path()).map_err(|err| format!("{err:#}"))
}

/// A review notification to book (`reviewNotifications.ts`): a card's
/// front, its back for the long-press view, and its media by file name.
#[derive(serde::Deserialize, serde::Serialize)]
struct ReviewNotification {
    id: String,
    card: String,
    /// When, in Unix seconds.
    at: u64,
    title: String,
    front: String,
    reading: Option<String>,
    meaning: Option<String>,
    sentence: Option<String>,
    translation: Option<String>,
    image: Option<String>,
    word: Option<String>,
    clip: Option<String>,
}

/// Replace the booked review notifications with these (none: cancel them);
/// false when notifications aren't allowed.
#[tauri::command]
async fn schedule_review_notifications(
    state: tauri::State<'_, AppState>,
    #[allow(unused_mut, unused_variables)] mut items: Vec<ReviewNotification>,
) -> Result<bool, String> {
    #[cfg(target_os = "ios")]
    {
        use std::ffi::{c_char, CString};
        use std::sync::Mutex;
        static WAITING: Mutex<Option<tokio::sync::oneshot::Sender<bool>>> = Mutex::new(None);
        unsafe extern "C" {
            fn kotoba_schedule_reviews(json: *const c_char, done: extern "C" fn(bool));
        }
        extern "C" fn done(granted: bool) {
            if let Some(waiter) = WAITING.lock().ok().and_then(|mut w| w.take()) {
                let _ = waiter.send(granted);
            }
        }
        // Media by full path (the bridge copies them in as attachments).
        let media = state.media_dir();
        let full = |name: &mut Option<String>| {
            *name = name
                .take()
                .filter(|n| mining::is_safe_media_name(n))
                .map(|n| media.join(n))
                .filter(|path| path.exists())
                .map(|path| path.display().to_string());
        };
        for item in &mut items {
            full(&mut item.image);
            full(&mut item.word);
            full(&mut item.clip);
        }
        let json = CString::new(serde_json::to_string(&items).map_err(|err| format!("{err:#}"))?.replace('\0', ""))
            .map_err(|err| format!("{err:#}"))?;
        let (send, receive) = tokio::sync::oneshot::channel();
        *WAITING.lock().map_err(|_| "busy")? = Some(send);
        unsafe { kotoba_schedule_reviews(json.as_ptr(), done) };
        return receive.await.map_err(|_| "notifications didn't answer".to_string());
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = state;
        Ok(false)
    }
}

/// Whether Kofu may send notifications: "unknown" (not asked yet),
/// "allowed" or "blocked" (only the Settings app can change it).
#[tauri::command]
async fn notify_permission() -> Result<String, String> {
    #[cfg(target_os = "ios")]
    {
        use std::sync::Mutex;
        static WAITING: Mutex<Option<tokio::sync::oneshot::Sender<i32>>> = Mutex::new(None);
        unsafe extern "C" {
            fn kotoba_notify_permission(done: extern "C" fn(i32));
        }
        extern "C" fn done(status: i32) {
            if let Some(waiter) = WAITING.lock().ok().and_then(|mut w| w.take()) {
                let _ = waiter.send(status);
            }
        }
        let (send, receive) = tokio::sync::oneshot::channel();
        *WAITING.lock().map_err(|_| "busy")? = Some(send);
        unsafe { kotoba_notify_permission(done) };
        let status = receive.await.map_err(|_| "no answer".to_string())?;
        return Ok(match status {
            0 => "unknown",
            2 => "blocked",
            _ => "allowed",
        }
        .to_string());
    }
    #[cfg(not(target_os = "ios"))]
    Ok("blocked".to_string())
}

/// Open Kofu's notification settings in the Settings app.
#[tauri::command]
async fn open_notification_settings() -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        unsafe extern "C" {
            fn kotoba_open_notification_settings();
        }
        unsafe { kotoba_open_notification_settings() };
    }
    Ok(())
}

/// A grade answered in a review notification, waiting for the schedule.
#[derive(serde::Deserialize, serde::Serialize)]
struct NotificationGrade {
    card: String,
    rating: u8,
    at: u64,
}

/// The grades answered in review notifications since last asked (kept by
/// the notification bridge), taken.
#[tauri::command]
async fn take_notification_grades() -> Result<Vec<NotificationGrade>, String> {
    #[cfg(target_os = "ios")]
    {
        unsafe extern "C" {
            fn kotoba_take_notification_grades() -> *mut std::ffi::c_char;
        }
        let raw = unsafe { kotoba_take_notification_grades() };
        let text = unsafe { std::ffi::CStr::from_ptr(raw) }.to_string_lossy().into_owned();
        unsafe { libc_free(raw.cast()) };
        return serde_json::from_str(&text).map_err(|err| format!("{err:#}"));
    }
    #[cfg(not(target_os = "ios"))]
    Ok(Vec::new())
}

/// A grade given in a review notification (Kofu woken in the background):
/// the page told ("notification-graded"), to book the next notifications.
fn notification_grades_setup(#[allow(unused_variables)] app: &tauri::AppHandle) {
    #[cfg(target_os = "ios")]
    {
        use std::sync::OnceLock;
        use tauri::Emitter;
        static APP: OnceLock<tauri::AppHandle> = OnceLock::new();
        unsafe extern "C" {
            fn kotoba_on_notification_grade(listener: extern "C" fn());
        }
        extern "C" fn graded() {
            if let Some(app) = APP.get() {
                let _ = app.emit("notification-graded", ());
            }
        }
        if APP.set(app.clone()).is_ok() {
            unsafe { kotoba_on_notification_grade(graded) };
        }
    }
}

/// The card of the review notification tapped to open Kofu (taken once).
#[tauri::command]
async fn take_notification_open() -> Result<Option<String>, String> {
    #[cfg(target_os = "ios")]
    {
        unsafe extern "C" {
            fn kotoba_take_notification_open() -> *mut std::ffi::c_char;
        }
        let raw = unsafe { kotoba_take_notification_open() };
        let card = unsafe { std::ffi::CStr::from_ptr(raw) }.to_string_lossy().into_owned();
        unsafe { libc_free(raw.cast()) };
        return Ok(Some(card).filter(|card| !card.is_empty()));
    }
    #[cfg(not(target_os = "ios"))]
    Ok(None)
}

#[tauri::command]
async fn text_prompt(
    title: String,
    placeholder: String,
    #[allow(unused_variables)] initial: Option<String>,
    ok: String,
) -> Result<Option<String>, String> {
    #[cfg(target_os = "ios")]
    {
        use std::collections::HashMap;
        use std::ffi::{c_char, CStr, CString};
        use std::sync::{Mutex, OnceLock};
        type Waiters = Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Option<String>>>>;
        static WAITING: OnceLock<Waiters> = OnceLock::new();
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        unsafe extern "C" {
            fn kotoba_text_prompt(
                ticket: u64,
                title: *const c_char,
                placeholder: *const c_char,
                initial: *const c_char,
                ok: *const c_char,
                done: extern "C" fn(u64, *const c_char),
            );
        }
        extern "C" fn done(ticket: u64, text: *const c_char) {
            let text = (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned());
            if let Some(waiter) = WAITING.get().and_then(|w| w.lock().ok()?.remove(&ticket)) {
                let _ = waiter.send(text);
            }
        }
        let ticket = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (send, receive) = tokio::sync::oneshot::channel();
        WAITING.get_or_init(Default::default).lock().map_err(|_| "prompt busy")?.insert(ticket, send);
        let c = |text: String| CString::new(text.replace('\0', "")).unwrap_or_default();
        let (title, placeholder, initial, ok) = (c(title), c(placeholder), c(initial.unwrap_or_default()), c(ok));
        // The strings are copied before this returns.
        unsafe { kotoba_text_prompt(ticket, title.as_ptr(), placeholder.as_ptr(), initial.as_ptr(), ok.as_ptr(), done) };
        return receive.await.map_err(|_| "the alert closed".to_string());
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (title, placeholder, ok);
        Err("no system prompt here".to_string())
    }
}

/// iOS: hide the status bar (clock, signal, battery) and the home indicator,
/// as video apps do while playing (status_bar_bridge.m). Nothing elsewhere.
#[tauri::command]
fn set_status_bar_hidden(hidden: bool) {
    #[cfg(target_os = "ios")]
    {
        unsafe extern "C" {
            fn kotoba_set_status_bar_hidden(hidden: bool);
        }
        unsafe { kotoba_set_status_bar_hidden(hidden) };
    }
    #[cfg(not(target_os = "ios"))]
    let _ = hidden;
}

/// iPhone: which way the app may face (status_bar_bridge.m). "portrait":
/// upright only, turning back now; "free": as the phone is held (the
/// player); "landscape" / "upright": turn now, still free after (the
/// player's rotate button). Nothing on iPad or elsewhere.
#[tauri::command]
fn set_orientation(mode: String) {
    #[cfg(target_os = "ios")]
    {
        unsafe extern "C" {
            fn kotoba_set_orientation(mode: i32);
        }
        let mode = match mode.as_str() {
            "portrait" => 0,
            "free" => 1,
            "landscape" => 2,
            "upright" => 3,
            _ => return,
        };
        unsafe { kotoba_set_orientation(mode) };
    }
    #[cfg(not(target_os = "ios"))]
    let _ = mode;
}

#[tauri::command]
async fn player_mine(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    mut line: LineSelection,
) -> Result<MineOutcome, String> {
    let session = session(&state, &id).await?;
    with_word_details(&state, &mut line).await?;
    let video = session
        .info
        .video
        .as_ref()
        .map(|track| track.index)
        .ok_or("no video track")?;
    let mut outcome = mining::mine_line(
        &session.source(),
        video,
        session.current_audio().await,
        line,
        &state.media_dir(),
        Some(session.title.clone()),
    )
    .await
    .map_err(|err| format!("{err:#}"))?;

    with_word_audio(&state, &mut outcome.card).await;
    let mut store = state.mining.lock().await;
    store.cards.push(outcome.card.clone());
    store
        .save(&state.cards_path())
        .map_err(|err| format!("saving card: {err:#}"))?;
    let _ = app.emit("mined-card", &outcome);
    Ok(outcome)
}

/// Find the offset (and fps scale) that lines the current subtitles up with
/// speech in the audio around `around` seconds.
#[tauri::command]
async fn subtitle_autosync(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    around: f64,
) -> Result<jp_tv_core::subsync::SyncResult, String> {
    let session = session(&state, &id).await?;
    let cues = session.cues().await;
    // The audio read is the slow part (torrent pieces downloading): report it.
    let progress = |fraction: f32| {
        let _ = app.emit("subsync-progress", serde_json::json!({ "id": id, "progress": fraction }));
    };
    jp_tv_core::subsync::auto_sync(
        &session.source(),
        session.current_audio().await,
        &cues,
        around,
        session.info.duration,
        progress,
    )
    .await
    .map_err(|err| format!("{err:#}"))
}

// ------------------------------------------------------ second subtitles ---

#[derive(Clone)]
enum SecondarySource {
    /// A track inside the video (fills in as the encoder reads on).
    Track(usize, String),
    /// Downloaded from OpenSubtitles.
    Fetched(String, Vec<Cue>),
    /// The Japanese subtitles, machine-translated.
    Machine,
    None,
}

#[derive(Serialize)]
struct SecondaryView {
    /// "track", "opensubtitles" or "machine": how to time them (tracks and
    /// translations follow the video / the Japanese; downloads need syncing).
    source: &'static str,
    label: String,
    cues: Vec<Cue>,
    /// More lines may come (track still being read, Japanese still growing).
    growing: bool,
    /// For machine translations: the service that translated the newest
    /// lines ("Google Translate" / "DeepL"); None when all came from cache.
    service: Option<&'static str>,
}

#[tauri::command]
fn secondary_languages() -> Vec<jp_tv_core::secondary::Language> {
    jp_tv_core::secondary::LANGUAGES.to_vec()
}

/// Second subtitles for a player session in the language chosen in
/// Settings: the video's own track, else OpenSubtitles, else (if allowed) a
/// machine translation of the Japanese. None when off or nothing exists.
#[tauri::command]
async fn secondary_subtitles(state: tauri::State<'_, AppState>, id: String) -> Result<Option<SecondaryView>, String> {
    use jp_tv_core::secondary;
    let settings = state.settings.read().await.clone();
    let Some(language) = settings.secondary_language.as_deref().and_then(secondary::language) else {
        return Ok(None);
    };
    let session = session(&state, &id).await?;
    let key = (id.clone(), language.code.to_string());

    let known = state.secondary.lock().await.get(&key).cloned();
    let source = match known {
        Some(source) => source,
        None => {
            let source = if let Some(track) = secondary::pick_track(&session.info, language) {
                let title = session
                    .info
                    .subtitles
                    .iter()
                    .find(|t| t.index == track)
                    .and_then(|t| t.title.clone())
                    .unwrap_or_else(|| language.name.to_string());
                SecondarySource::Track(track, title)
            } else {
                let playing = state.sessions_identity.lock().await.get(&id).cloned();
                let fetched = match playing {
                    Some(mut playing) => {
                        playing.identity = media_identity::resolve(playing.identity).await;
                        state.sessions_identity.lock().await.insert(id.clone(), playing.clone());
                        secondary::opensubtitles(&playing.identity, language).await.ok().flatten()
                    }
                    None => None,
                };
                match fetched {
                    Some((label, cues)) => SecondarySource::Fetched(label, cues),
                    None if settings.machine_translation => SecondarySource::Machine,
                    None => SecondarySource::None,
                }
            };
            state.secondary.lock().await.insert(key, source.clone());
            source
        }
    };

    Ok(match source {
        SecondarySource::Track(track, title) => Some(SecondaryView {
            source: "track",
            label: title,
            cues: session.track_cues(track),
            growing: true,
            service: None,
        }),
        SecondarySource::Fetched(label, cues) => {
            Some(SecondaryView { source: "opensubtitles", label, cues, growing: false, service: None })
        }
        SecondarySource::Machine => {
            let japanese: Vec<Cue> = session.cues().await.into_iter().filter(|c| !c.positioned).collect();
            let lines: Vec<String> = japanese.iter().map(|c| c.text.replace('\n', " ")).collect();
            let deepl_key = settings.deepl_api_key.as_deref().filter(|k| !k.trim().is_empty());
            let (translated, service) = state
                .translator
                .translate(&lines, language.code, deepl_key, language.deepl)
                .await
                .map_err(|err| format!("{err:#}"))?;
            let cues = japanese
                .into_iter()
                .zip(translated)
                .map(|(cue, text)| Cue { text, ..cue })
                .collect();
            Some(SecondaryView {
                source: "machine",
                label: format!("{} · machine translated", language.name),
                cues,
                growing: true,
                service,
            })
        }
        SecondarySource::None => None,
    })
}

/// Languages with real second subtitles for this video (its own tracks and
/// OpenSubtitles); the rest can only be machine-translated.
#[tauri::command]
async fn secondary_available(state: tauri::State<'_, AppState>, id: String) -> Result<Vec<String>, String> {
    let session = session(&state, &id).await?;
    let playing = state.sessions_identity.lock().await.get(&id).cloned();
    let identity = match playing {
        Some(mut playing) => {
            playing.identity = media_identity::resolve(playing.identity).await;
            state.sessions_identity.lock().await.insert(id.clone(), playing.clone());
            Some(playing.identity)
        }
        None => None,
    };
    Ok(jp_tv_core::secondary::available_languages(&session.info, identity.as_ref())
        .await
        .into_iter()
        .map(str::to_string)
        .collect())
}

/// Line a downloaded second subtitle up with the audio (they're often timed
/// for another release), like `subtitle_autosync` does for the Japanese.
#[tauri::command]
async fn secondary_autosync(
    state: tauri::State<'_, AppState>,
    id: String,
    around: f64,
) -> Result<jp_tv_core::subsync::SyncResult, String> {
    let session = session(&state, &id).await?;
    let cues = {
        let secondary = state.secondary.lock().await;
        secondary
            .iter()
            .find_map(|((session_id, _), source)| match source {
                SecondarySource::Fetched(_, cues) if *session_id == id => Some(cues.clone()),
                _ => None,
            })
            .ok_or("no downloaded second subtitles to sync")?
    };
    jp_tv_core::subsync::auto_sync(
        &session.source(),
        session.current_audio().await,
        &cues,
        around,
        session.info.duration,
        |_| {},
    )
    .await
    .map_err(|err| format!("{err:#}"))
}

/// Line downloaded second subtitles up with the Japanese ones, already in
/// time with the video (`japanese`: each line's start and end as shown).
#[tauri::command]
async fn secondary_align(
    state: tauri::State<'_, AppState>,
    id: String,
    japanese: Vec<(f64, f64)>,
) -> Result<jp_tv_core::subsync::SyncResult, String> {
    let cues = {
        let secondary = state.secondary.lock().await;
        secondary
            .iter()
            .find_map(|((session_id, _), source)| match source {
                SecondarySource::Fetched(_, cues) if *session_id == id => Some(cues.clone()),
                _ => None,
            })
            .ok_or("no downloaded second subtitles to sync")?
    };
    tauri::async_runtime::spawn_blocking(move || jp_tv_core::subsync::align_to_reference(&cues, &japanese))
        .await
        .map_err(blocking_err)?
        .map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn close_player(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    state.sessions_identity.lock().await.remove(&id);
    state.secondary.lock().await.retain(|(session_id, _), _| *session_id != id);
    hls(&state).await?.close(&id).await;
    if let Some(torrent) = state.playing_torrent.lock().await.take() {
        engine(&state).await?.delete(torrent).await.map_err(|err| format!("{err:#}"))?;
    }
    Ok(())
}

/// Delete a torrent that was added but not played (season-pack picker closed).
#[tauri::command]
async fn discard_torrent(state: tauri::State<'_, AppState>, torrent_id: usize) -> Result<(), String> {
    if *state.playing_torrent.lock().await == Some(torrent_id) {
        return Ok(());
    }
    engine(&state).await?.delete(torrent_id).await.map_err(|err| format!("{err:#}"))
}

/// Pause the playing torrent when the video ends (no more uploading) and
/// resume it if playback continues (a seek back may need more pieces).
#[tauri::command]
async fn player_torrent_active(state: tauri::State<'_, AppState>, active: bool) -> Result<(), String> {
    let Some(torrent) = *state.playing_torrent.lock().await else { return Ok(()) };
    let engine = engine(&state).await?;
    let result = if active { engine.resume(torrent).await } else { engine.pause(torrent).await };
    result.map_err(|err| format!("{err:#}"))
}

// ---------------------------------------------------------------- mining ---

/// Newest first.
/// The word splitter behind furigana and study cards, loaded on first use.
async fn furigana_analyzer(state: &AppState) -> Result<Arc<jp_tv_core::furigana::Furigana>, String> {
    let data_dir = state.data_dir.clone();
    state
        .furigana
        .get_or_try_init(|| async move {
            tokio::task::spawn_blocking(move || jp_tv_core::furigana::Furigana::open(&data_dir))
                .await
                .map_err(|err| err.to_string())?
                .map(Arc::new)
                .map_err(|err| format!("{err:#}"))
        })
        .await
        .cloned()
}

/// Study cards look words and kanji up in the installed dictionaries.
struct DictionaryLookups(Arc<DictionaryStore>);

impl jp_tv_core::study_card::Lookups for DictionaryLookups {
    fn gloss(&self, text: &str, base: Option<&str>) -> Option<jp_tv_core::study_card::Gloss> {
        let result = self.0.lookup(text).ok()?;
        let length = text.chars().count();
        // The entry covering the whole word as written, else its dictionary form.
        let group = result
            .groups
            .iter()
            .find(|g| g.source_len == length)
            .or_else(|| base.and_then(|b| result.groups.iter().find(|g| g.expression == b)))?;
        Some(jp_tv_core::study_card::Gloss {
            lemma: group.expression.clone(),
            reading: group.reading.clone(),
            meaning: group
                .definitions
                .first()
                .map(|d| jp_tv_core::dictionary::glossary_plain(&d.glossary))
                .unwrap_or_default(),
        })
    }

    fn kanji_readings(&self, kanji: char) -> Option<Vec<String>> {
        let entry = self.0.kanji(&kanji.to_string()).ok()?.into_iter().next()?;
        let readings: Vec<String> =
            entry.onyomi.split_whitespace().chain(entry.kunyomi.split_whitespace()).map(str::to_string).collect();
        (!readings.is_empty()).then_some(readings)
    }

    fn reading_of(&self, word: &str) -> Option<String> {
        self.0.reading_of(word).ok().flatten()
    }

    fn readings(&self, word: &str) -> Vec<String> {
        jp_tv_core::furigana::ReadingSource::readings(&*self.0, word)
    }

    fn furigana_split(&self, word: &str, reading: &str) -> Option<Vec<jp_tv_core::furigana::Part>> {
        jp_tv_core::furigana::ReadingSource::split(&*self.0, word, reading)
    }
}

/// The kanji-learn study card for a mined card (preview; sending comes later).
#[tauri::command]
async fn study_card(state: tauri::State<'_, AppState>, id: String) -> Result<jp_tv_core::study_card::StudyCard, String> {
    let card = state
        .mining
        .lock()
        .await
        .cards
        .iter()
        .find(|c| c.id == id)
        .cloned()
        .ok_or("card not found")?;
    let analyzer = furigana_analyzer(&state).await?;
    let lookups = DictionaryLookups(state.dictionaries.clone());
    tauri::async_runtime::spawn_blocking(move || {
        let mined = jp_tv_core::study_card::Mined {
            text: &card.text,
            word: card.word.as_deref(),
            reading: card.reading.as_deref(),
            definition: card.definition.as_deref(),
            span: card.word_start.zip(card.word_length),
            translation: card.translation.as_deref(),
        };
        jp_tv_core::study_card::build(&mined, &analyzer, &lookups)
    })
    .await
    .map_err(blocking_err)
}

#[tauri::command]
async fn list_mined_cards(state: tauri::State<'_, AppState>) -> Result<Vec<MinedCard>, String> {
    let store = state.mining.lock().await;
    Ok(store.cards.iter().rev().cloned().collect())
}

#[tauri::command]
async fn update_mined_card(
    state: tauri::State<'_, AppState>,
    id: String,
    text: String,
    note: String,
) -> Result<MinedCard, String> {
    let mut store = state.mining.lock().await;
    let card = store.get_mut(&id).ok_or("card not found")?;
    card.text = text;
    card.note = note;
    let card = card.clone();
    store
        .save(&state.cards_path())
        .map_err(|err| format!("{err:#}"))?;
    Ok(card)
}

/// Sentence translations for study cards mined without one, in the
/// language chosen for second subtitles (the same service; cached on disk).
#[tauri::command]
async fn translate_texts(
    state: tauri::State<'_, AppState>,
    lines: Vec<String>,
) -> Result<Vec<String>, String> {
    use jp_tv_core::secondary;
    let settings = state.settings.read().await.clone();
    let Some(language) = settings.secondary_language.as_deref().and_then(secondary::language) else {
        return Ok(vec![String::new(); lines.len()]);
    };
    let deepl_key = settings.deepl_api_key.as_deref().filter(|k| !k.trim().is_empty());
    state
        .translator
        .translate(&lines, language.code, deepl_key, language.deepl)
        .await
        .map(|(translated, _)| translated)
        .map_err(|err| format!("{err:#}"))
}

/// A card studied: its new spaced-repetition schedule (FSRS, computed by the
/// study screen), and the answer that made it (kept as history, so the
/// parameters can be fitted to this user later).
#[tauri::command]
async fn set_mined_review(
    state: tauri::State<'_, AppState>,
    id: String,
    rating: u8,
    review: serde_json::Value,
    // When it was answered (a review notification's grade, applied later);
    // none: now.
    at: Option<u64>,
) -> Result<(), String> {
    let mut store = state.mining.lock().await;
    let now = at.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or(0)
    });
    if let Some(card) = store.get_mut(&id) {
        card.history.push(jp_tv_core::mining::CardReview { at: now, rating });
        card.review = Some(review);
    }
    store.save(&state.cards_path()).map_err(|err| format!("{err:#}"))
}

/// A deck renamed (a show, manga, episode or chapter): its cards' show
/// as given (their new name), by card id.
#[tauri::command]
async fn set_mined_shows(
    state: tauri::State<'_, AppState>,
    changes: Vec<(String, jp_tv_core::mining::ShowRef)>,
) -> Result<(), String> {
    let mut store = state.mining.lock().await;
    for (id, show) in changes {
        if let Some(card) = store.get_mut(&id) {
            card.show = Some(show);
        }
    }
    store.save(&state.cards_path()).map_err(|err| format!("{err:#}"))
}

/// The deck pictures (artist photos, covers) of `removed` cards that no
/// remaining card uses.
fn remove_unused_deck_pictures(state: &AppState, store: &jp_tv_core::mining::MiningStore, removed: &[jp_tv_core::mining::MinedCard]) {
    let pictures = |card: &jp_tv_core::mining::MinedCard| {
        card.show.iter().flat_map(|show| [show.picture.clone(), show.episode_picture.clone()]).flatten().collect::<Vec<_>>()
    };
    let used: std::collections::HashSet<String> = store.cards.iter().flat_map(pictures).collect();
    for name in removed.iter().flat_map(pictures) {
        if !used.contains(&name) {
            let _ = std::fs::remove_file(state.media_dir().join(name));
        }
    }
}

/// A deck deleted: its cards, and their pictures and audio.
#[tauri::command]
async fn delete_mined_cards(state: tauri::State<'_, AppState>, ids: Vec<String>) -> Result<(), String> {
    let mut store = state.mining.lock().await;
    let mut removed = Vec::new();
    for id in ids {
        if let Some(card) = store.remove(&id) {
            for name in [card.image.clone(), card.audio.clone(), card.word_audio.clone()].into_iter().flatten() {
                let _ = std::fs::remove_file(state.media_dir().join(name));
            }
            removed.push(card);
        }
    }
    remove_unused_deck_pictures(&state, &store, &removed);
    store.save(&state.cards_path()).map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn delete_mined_card(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    let mut store = state.mining.lock().await;
    if let Some(card) = store.remove(&id) {
        for name in [card.image.clone(), card.audio.clone(), card.word_audio.clone()].into_iter().flatten() {
            let _ = std::fs::remove_file(state.media_dir().join(name));
        }
        remove_unused_deck_pictures(&state, &store, std::slice::from_ref(&card));
    }
    store
        .save(&state.cards_path())
        .map_err(|err| format!("{err:#}"))
}

/// The decks made by hand (Add deck), by name.
#[tauri::command]
async fn list_mined_decks(state: tauri::State<'_, AppState>) -> Result<Vec<String>, String> {
    Ok(state.mining.lock().await.decks.clone())
}

/// The decks made by hand, as they are now (one added, renamed or deleted).
#[tauri::command]
async fn set_mined_decks(state: tauri::State<'_, AppState>, decks: Vec<String>) -> Result<(), String> {
    let mut store = state.mining.lock().await;
    let mut seen = std::collections::HashSet::new();
    store.decks = decks
        .into_iter()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty() && seen.insert(name.to_lowercase()))
        .collect();
    store.save(&state.cards_path()).map_err(|err| format!("{err:#}"))
}

/// A card from the Add screen (no `id`) or the Edit screen (its `id`).
#[tauri::command]
async fn save_mined_card(
    state: tauri::State<'_, AppState>,
    id: Option<String>,
    fields: jp_tv_core::mining::CardFields,
) -> Result<MinedCard, String> {
    let media_dir = state.media_dir();
    let mut card = match &id {
        Some(id) => state.mining.lock().await.cards.iter().find(|card| &card.id == id).cloned().ok_or("card not found")?,
        None => mining::new_card(&media_dir).map_err(|err| format!("{err:#}"))?,
    };
    let mut fields = fields;
    // Autofill's entry: the word's details, as mining saves them.
    let details = match fields.entry.take() {
        Some(entry) => {
            let store = state.dictionaries.clone();
            let word = entry.expression.clone();
            let kanji = tauri::async_runtime::spawn_blocking(move || store.kanji(&word))
                .await
                .map_err(blocking_err)?
                .unwrap_or_default();
            Some(jp_tv_core::WordDetails::new(entry, kanji))
        }
        None => None,
    };
    mining::apply_fields(&mut card, fields, &media_dir).await.map_err(|err| format!("{err:#}"))?;
    if let Some(details) = details {
        card.dictionary = details.definitions.first().map(|d| d.dictionary.clone());
        card.details = Some(details);
    }
    let mut store = state.mining.lock().await;
    match store.get_mut(&card.id) {
        Some(stored) => {
            // Its schedule may have moved on while the form was open.
            card.review = stored.review.clone();
            card.history = stored.history.clone();
            *stored = card.clone();
        }
        None => store.cards.push(card.clone()),
    }
    store.save(&state.cards_path()).map_err(|err| format!("{err:#}"))?;
    Ok(card)
}

/// A card's screenshot or audio clip as a data URL, so the webview needs no
/// filesystem access.
#[tauri::command]
async fn mining_media(state: tauri::State<'_, AppState>, name: String) -> Result<String, String> {
    if !mining::is_safe_media_name(&name) {
        return Err("invalid media name".to_string());
    }
    let mime = match name.rsplit('.').next() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("mp3") => "audio/mpeg",
        Some("m4a") => "audio/mp4",
        _ => "application/octet-stream",
    };
    let bytes = tokio::fs::read(state.media_dir().join(&name))
        .await
        .map_err(|err| format!("reading {name}: {err}"))?;
    Ok(format!("data:{mime};base64,{}", b64_engine.encode(bytes)))
}

// ----------------------------------------------------------- dictionaries ---

fn blocking_err(err: tauri::Error) -> String {
    format!("{err:#}")
}

#[tauri::command]
async fn dictionary_list(state: tauri::State<'_, AppState>) -> Result<Vec<DictionaryInfo>, String> {
    state.dictionaries.list().map_err(|err| format!("{err:#}"))
}

#[derive(Serialize)]
struct CatalogView {
    #[serde(flatten)]
    entry: DictionaryCatalogEntry,
    installed: bool,
}

#[tauri::command]
async fn dictionary_catalog(state: tauri::State<'_, AppState>) -> Result<Vec<CatalogView>, String> {
    let installed = state.dictionaries.list().map_err(|err| format!("{err:#}"))?;
    Ok(dictionary::catalog()
        .iter()
        .map(|entry| CatalogView {
            installed: installed.iter().any(|d| d.source_url.as_deref() == Some(entry.url.as_str())),
            entry: entry.clone(),
        })
        .collect())
}

#[derive(Clone, Serialize)]
struct DictionaryProgress {
    /// The catalog URL or file path being installed.
    key: String,
    stage: &'static str,
    /// 0..1, or -1 when unknown.
    progress: f32,
}

fn emit_progress(app: &AppHandle, key: &str, stage: &'static str, progress: f32) {
    let _ = app.emit(
        "dictionary-progress",
        DictionaryProgress { key: key.to_string(), stage, progress },
    );
}

async fn import_with_progress(
    app: AppHandle,
    store: Arc<DictionaryStore>,
    zip: PathBuf,
    key: String,
    source_url: Option<String>,
) -> Result<DictionaryInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut last = -1.0f32;
        store.import_zip(&zip, source_url.as_deref(), |progress| {
            if progress - last >= 0.02 || progress >= 1.0 {
                last = progress;
                emit_progress(&app, &key, "importing", progress);
            }
        })
    })
    .await
    .map_err(blocking_err)?
    .map_err(|err| format!("{err:#}"))
}

/// Catalog URLs being downloaded right now, so the startup install and a
/// click in Settings never fetch the same dictionary twice.
static INSTALLING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Download a dictionary from the built-in catalog and import it.
#[tauri::command]
async fn dictionary_install(app: AppHandle, url: String) -> Result<DictionaryInfo, String> {
    install_catalog_dictionary(&app, &url).await
}

async fn install_catalog_dictionary(app: &AppHandle, url: &str) -> Result<DictionaryInfo, String> {
    // Only catalog URLs: the list is curated and verified.
    if !dictionary::catalog().iter().any(|entry| entry.url == url) {
        return Err("unknown dictionary".to_string());
    }
    {
        let mut installing = INSTALLING.lock().unwrap_or_else(|e| e.into_inner());
        if installing.iter().any(|u| u == url) {
            return Err("already downloading".to_string());
        }
        installing.push(url.to_string());
    }
    let result = download_and_import(app, url).await;
    INSTALLING.lock().unwrap_or_else(|e| e.into_inner()).retain(|u| u != url);
    let _ = app.emit("dictionaries-changed", ());
    result
}

async fn download_and_import(app: &AppHandle, url: &str) -> Result<DictionaryInfo, String> {
    let state = app.state::<AppState>();
    let dir = state.data_dir.join("downloads-tmp");
    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let zip = dir.join(format!(
        "dict-{}-{}.zip",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        url.len()
    ));

    let mut last = -1.0f32;
    let download = dictionary::download(url, &zip, |progress| {
        if progress < 0.0 || progress - last >= 0.02 || progress >= 1.0 {
            last = progress;
            emit_progress(app, url, "downloading", progress);
        }
    })
    .await;
    if let Err(err) = download {
        let _ = std::fs::remove_file(&zip);
        return Err(format!("{err:#}"));
    }

    let result = import_with_progress(
        app.clone(),
        state.dictionaries.clone(),
        zip.clone(),
        url.to_string(),
        Some(url.to_string()),
    )
    .await;
    let _ = std::fs::remove_file(&zip);
    result
}

/// Catalog URLs downloading right now (for Settings opened mid-install).
#[tauri::command]
fn dictionary_installing() -> Vec<String> {
    INSTALLING.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Import a Yomitan dictionary `.zip` the user picked.
#[tauri::command]
async fn dictionary_import_file(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    path: String,
) -> Result<DictionaryInfo, String> {
    import_with_progress(app, state.dictionaries.clone(), PathBuf::from(&path), path, None).await
}

#[tauri::command]
async fn dictionary_set_enabled(
    state: tauri::State<'_, AppState>,
    id: i64,
    enabled: bool,
) -> Result<(), String> {
    state.dictionaries.set_enabled(id, enabled).map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn dictionary_move(state: tauri::State<'_, AppState>, id: i64, direction: i64) -> Result<(), String> {
    state.dictionaries.move_by(id, direction).map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn dictionary_delete(state: tauri::State<'_, AppState>, id: i64) -> Result<(), String> {
    let store = state.dictionaries.clone();
    tauri::async_runtime::spawn_blocking(move || store.delete(id))
        .await
        .map_err(blocking_err)?
        .map_err(|err| format!("{err:#}"))
}

/// Which kinds of dictionaries are on, for saying what's missing instead
/// of showing nothing (popup, Mining page). Any dictionary of a kind counts.
#[derive(Serialize)]
struct Coverage {
    /// Word meanings (definitions, monolingual; not name dictionaries).
    words: bool,
    kanji: bool,
    frequency: bool,
    furigana: bool,
}

fn coverage(state: &AppState) -> Coverage {
    let list = state.dictionaries.list().unwrap_or_default();
    let on: Vec<_> = list.iter().filter(|d| d.enabled).collect();
    let category = |d: &DictionaryInfo| {
        dictionary::catalog()
            .iter()
            .find(|entry| Some(entry.url.as_str()) == d.source_url.as_deref())
            .map(|entry| entry.category)
    };
    Coverage {
        words: on.iter().any(|d| d.terms > 0 && category(d) != Some("Names")),
        kanji: on.iter().any(|d| d.kanji > 0),
        frequency: on.iter().any(|d| d.frequency > 0),
        furigana: on.iter().any(|d| d.furigana > 0),
    }
}

#[tauri::command]
fn dictionary_coverage(state: tauri::State<'_, AppState>) -> Coverage {
    coverage(&state)
}

#[tauri::command]
async fn dictionary_lookup(state: tauri::State<'_, AppState>, text: String) -> Result<LookupResult, String> {
    let store = state.dictionaries.clone();
    tauri::async_runtime::spawn_blocking(move || store.lookup(&text))
        .await
        .map_err(blocking_err)?
        .map_err(|err| format!("{err:#}"))
}

/// The add-on's `fileIdx` indexes the torrent's file list, which matches ours,
/// but it is worth validating before handing a data file to the player.
/// The file to play: the one the stream names; else, in a pack, the one
/// whose name is the episode clicked; else the largest video.
fn pick_file(torrent: &TorrentView, file_idx: Option<usize>, episode: Option<(u32, u32)>) -> Result<FileView, String> {
    if let Some(idx) = file_idx {
        if let Some(file) = torrent.files.iter().find(|f| f.id == idx && f.is_video) {
            return Ok(file.clone());
        }
    }
    let videos: Vec<&FileView> = torrent.files.iter().filter(|f| f.is_video).collect();
    if let (Some((season, number)), true) = (episode, videos.len() > 1) {
        let name = |f: &FileView| f.name.rsplit('/').next().unwrap_or(&f.name).to_string();
        let matching: Vec<&&FileView> =
            videos.iter().filter(|f| episodes::file_is_episode(&name(f), season, number)).collect();
        return match matching.iter().max_by_key(|f| f.len) {
            Some(file) => Ok((**file).clone()),
            // Playing another episode would be worse than saying so.
            None => Err(format!("Couldn't find episode {number} in {}. Try another stream.", torrent.name)),
        };
    }
    videos
        .into_iter()
        .max_by_key(|f| f.len)
        .cloned()
        .or_else(|| torrent.files.iter().max_by_key(|f| f.len).cloned())
        .ok_or_else(|| format!("{} has no playable video file", torrent.name))
}

/// The catalog type a playback hint carries ("series" unless it's a film).
fn hint_type(hint: &Option<IdentityHint>) -> String {
    hint.as_ref().map(|h| h.meta_type.clone()).unwrap_or_else(|| "series".into())
}

/// iPad debug builds, with KOTOBA_SELFTEST set: run every kind of ffmpeg job
/// once on a generated clip (FFmpegKit inside the app), results in
/// `<app data>/selftest.txt`.
#[cfg(all(target_os = "ios", debug_assertions))]
async fn ffmpeg_selftest(data_dir: std::path::PathBuf) {
    use jp_tv_core::{ffrun, media, mining};
    let dir = data_dir.join("selftest");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let mut report = Vec::new();
    let clip = dir.join("clip.mp4");
    let made = ffrun::ffmpeg()
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", "testsrc=d=3:s=640x360:r=24"])
        .args(["-f", "lavfi", "-i", "sine=f=440:d=3"])
        .args(["-c:v", "h264_videotoolbox", "-b:v", "2M", "-c:a", "aac", "-shortest"])
        .arg(&clip)
        .output()
        .await;
    report.push(match made {
        Ok(out) => format!("encode clip: success={} {}", out.success, out.stderr.trim()),
        Err(err) => format!("encode clip: {err:#}"),
    });
    let source = clip.display().to_string();
    match media::probe(&source).await {
        Ok(info) => report.push(format!(
            "probe: duration {:.2}s video {:?} audio {}",
            info.duration,
            info.video.as_ref().map(|v| v.codec.clone()),
            info.audio.len()
        )),
        Err(err) => report.push(format!("probe: {err:#}")),
    }
    let shot = dir.join("shot.jpg");
    report.push(match media::screenshot(&source, 0, 1.0, &shot).await {
        Ok(()) => format!("screenshot: {} bytes", std::fs::metadata(&shot).map(|m| m.len()).unwrap_or(0)),
        Err(err) => format!("screenshot: {err:#}"),
    });
    let audio = dir.join(format!("audio.{}", mining::AUDIO_EXTENSION));
    report.push(match mining::extract_audio(&source, Some(1), 0.5, 2.0, &audio).await {
        Ok(()) => format!("audio clip: {} bytes", std::fs::metadata(&audio).map(|m| m.len()).unwrap_or(0)),
        Err(err) => format!("audio clip: {err:#}"),
    });
    report.push(format!("encoder: {}", media::detect_encoder().await.name));
    // Playback: a 40 s clip through the HLS server, then a jump ahead (the
    // encoder is stopped and restarted, as when seeking).
    let long = dir.join("long.mp4");
    let _ = ffrun::ffmpeg()
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", "testsrc=d=40:s=1280x720:r=24"])
        .args(["-f", "lavfi", "-i", "sine=f=440:d=40"])
        .args(["-c:v", "h264_videotoolbox", "-b:v", "2M", "-c:a", "aac", "-shortest"])
        .arg(&long)
        .output()
        .await;
    let fetch = |url: String| async move {
        tauri::async_runtime::spawn_blocking(move || -> Result<(u16, usize), String> {
            use std::io::{Read, Write};
            let rest = url.trim_start_matches("http://");
            let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            let mut stream = std::net::TcpStream::connect(host).map_err(|e| e.to_string())?;
            stream.set_read_timeout(Some(std::time::Duration::from_secs(60))).ok();
            write!(stream, "GET {path} HTTP/1.0\r\nHost: {host}\r\n\r\n").map_err(|e| e.to_string())?;
            let mut body = Vec::new();
            stream.read_to_end(&mut body).map_err(|e| e.to_string())?;
            let head = String::from_utf8_lossy(&body[..body.len().min(64)]).to_string();
            let status = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
            if body.len() < 1000 {
                return Err(format!("short reply: {:?}", String::from_utf8_lossy(&body)));
            }
            Ok((status, body.len()))
        })
        .await
        .map_err(|e| e.to_string())?
    };
    match jp_tv_core::hls::HlsServer::start(dir.join("hls")).await {
        Ok(server) => match server.open(long.display().to_string(), "selftest".into(), std::time::Duration::from_secs(60)).await {
            Ok(session) => {
                let view = session.view().await;
                let base = view.playlist_url.trim_end_matches("index.m3u8").to_string();
                report.push(format!("hls: {:.1}s, encoder {}", view.duration, view.encoder.name));
                for file in ["index.m3u8", "seg0.ts", "seg1.ts", "seg6.ts", "seg2.ts"] {
                    let started = std::time::Instant::now();
                    report.push(match fetch(format!("{base}{file}")).await {
                        Ok((status, bytes)) => format!(
                            "  {file}: HTTP {status}, {bytes} bytes, {:.1}s",
                            started.elapsed().as_secs_f32()
                        ),
                        Err(err) => format!("  {file}: {err}"),
                    });
                }
                server.close_all().await;
            }
            Err(err) => report.push(format!("hls open: {err:#}")),
        },
        Err(err) => report.push(format!("hls server: {err:#}")),
    }
    let _ = std::fs::write(data_dir.join("selftest.txt"), report.join("\n") + "\n");
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(web_window::plugin()) // experimental, see web_window.rs
        .register_asynchronous_uri_scheme_protocol(vn_tyrano::SCHEME, vn_tyrano::protocol)
        .setup(|app| {
            web_window::setup(app); // experimental, see web_window.rs
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            #[cfg(all(target_os = "ios", debug_assertions))]
            if std::env::var("KOTOBA_SELFTEST").is_ok() {
                tauri::async_runtime::spawn(ffmpeg_selftest(data_dir.clone()));
            }
            let translator = jp_tv_core::translate::Translator::new(data_dir.join("translations"));
            // Player chunks a forced quit left behind (normally removed when
            // the player closes), and the old mpv socket.
            let _ = std::fs::remove_dir_all(data_dir.join("hls"));
            let _ = std::fs::remove_file(data_dir.join("mpv.sock"));
            let mut addons = AddonStore::load(&data_dir.join("addons.json"));
            // The built-in add-on ships with the app: always use the current
            // manifest, not the copy saved at install time (which may predate
            // features like paging and filters).
            let mut refreshed = false;
            for addon in addons.addons.iter_mut() {
                if addon.base_url == japan_catalog::BASE_URL {
                    addon.manifest = japan_catalog::addon().manifest;
                    refreshed = true;
                } else if addon.base_url == anime_catalog::BASE_URL {
                    addon.manifest = anime_catalog::addon().manifest;
                    refreshed = true;
                }
            }
            if refreshed {
                let _ = addons.save(&data_dir.join("addons.json"));
            }
            let mining = MiningStore::load(&data_dir.join("mining").join("cards.json"));
            let dictionaries = Arc::new(DictionaryStore::open(&data_dir.join("dictionaries.db"))?);
            let manga = Arc::new(jp_tv_core::manga::MangaLibrary::new(data_dir.join("manga"))?);
            let manga_sources = Arc::new(jp_tv_core::manga_sources::MangaSources::new(data_dir.join("manga-sources"))?);
            // Music sources once added (torrents): gone.
            let _ = std::fs::remove_file(data_dir.join("music-sources.json"));
            let music_catalog = Arc::new(jp_tv_core::music_catalog::MusicCatalog::new()?);
            app.manage(vn::VnState::new(data_dir.clone())?);
            vn::setup(app.handle());
            notification_grades_setup(app.handle());
            let youtube_music = Arc::new(jp_tv_core::youtube_music::YouTubeMusic::new()?);
            let settings = AppSettings::load(&data_dir.join("settings.json"));
            let japan = JapanCatalog::open(japan_catalog::cache_path(&data_dir));
            japan.set_tmdb_key(settings.tmdb_api_key.clone());
            let anime = AnimeCatalog::open(anime_catalog::cache_path(&data_dir));
            let seeds = jp_tv_core::seeds::Seeds::new();
            // Seed counts were once kept on disk; they're checked fresh now.
            let _ = std::fs::remove_file(data_dir.join("seeds.json"));
            let identities = std::fs::read(data_dir.join("identities.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
            let manga_jobs = manga_jobs::MangaJobs::open(&data_dir);
            let manga_reading = Arc::new(manga_reading::MangaReading::open(&data_dir));
            app.manage(AppState {
                engine: OnceCell::new(),
                data_dir,
                addons: RwLock::new(addons),
                mining: Mutex::new(mining),
                        hls: OnceCell::new(),
                dictionaries,
                manga,
                manga_sources,
                music_catalog,
                youtube_music,
                audio_relay: OnceCell::new(),
                manga_engines: Default::default(),
                manga_ocr: Default::default(),
                manga_jobs,
                manga_reading,
                ocr_installing: Default::default(),
                japan,
                anime,
                seeds,
                settings: RwLock::new(settings),
                sessions_identity: Mutex::new(Default::default()),
                library_identities: Mutex::new(identities),
                playing_torrent: Mutex::new(None),
                open_generation: std::sync::atomic::AtomicU64::new(0),
                furigana: OnceCell::new(),
                translator,
                secondary: Mutex::new(std::collections::HashMap::new()),
            });
            tauri::async_runtime::spawn(install_default_catalogs(app.handle().clone()));
            app.state::<AppState>().manga_jobs.resume(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            vn::vn_catalog,
            vn::vn_genres,
            vn::vn_library,
            vn::vn_download,
            vn::vn_cancel_download,
            vn::vn_extra_sources,
            vn::vn_extra_find,
            vn::vn_extra_search,
            vn::vn_extra_catalog_search,
            vn::vn_extra_download,
            vn::vn_download_link,
            vn::vn_check_torrent,
            vn::vn_pending,
            vn::vn_remove,
            vn::vn_play,
            vn::vn_frame,
            vn::vn_pointer,
            vn::vn_type,
            vn::vn_key,
            vn::vn_menu,
            vn::vn_menu_click,
            vn::vn_keyboard_without_tap,
            vn::vn_stop,
            vn::vn_log,
            engine_info,
            add_torrent,
            list_addons,
            install_addon,
            remove_addon,
            addon_catalogs,
            addon_catalog,
            catalog_status,
            seed_ranks,
            search_all,
            addon_meta,
            anime_episode_art,
            addon_streams,
            open_player,
            player_cues,
            player_set_tracks,
            player_log,
            web_mine,
            subtitles_parse,
            // EXPERIMENTAL: Netflix in a Kotoba window (macOS), see web_window.rs
            web_window::streaming_supported,
            web_window::streaming_open,
            web_window::streaming_netflix,
            tmdb_builtin,
            check_api_key,
            wake_servers,
            manga_list,
            manga_import,
            manga_open,
            manga_set_page,
            manga_delete,
            manga_jobs,
            manga_mine,
            vn_mine,
            word_audio,
            manga_read,
            manga_read_close,
            manga_progress,
            manga_continue,
            manga_series_progress,
            ai_explain,
            ai_presets,
            ai_check,
            ai_choices,
            ai_make_default,
            manga_source_lists,
            manga_sources_installed,
            manga_source_install,
            manga_source_uninstall,
            manga_source_listings,
            manga_browse,
            manga_details,
            manga_download,
            manga_series_info,
            ocr_status,
            ocr_install,
            ocr_remove,
            manga_read_text,
            manga_translate,
            player_view,
            player_load_subtitles,
            player_mine,
            set_status_bar_hidden,
            text_prompt,
            schedule_review_notifications,
            take_notification_grades,
            take_notification_open,
            notify_permission,
            open_notification_settings,
            sync_status,
            sync_choose_folder,
            sync_stop,
            sync_now,
            set_mined_schedule,
            set_orientation,
            music_note,
            music_catalog_search,
            music_home_artists,
            music_home_albums,
            music_foreign_artists,
            music_moods,
            music_playlists,
            music_playlist,
            music_youtube_search,
            music_youtube_stream,
            music_youtube_play,
            music_find_album,
            music_find_artist,
            music_lyrics,
            music_mine,
            music_artist,
            music_album,
            close_player,
            study_card,
            secondary_languages,
            secondary_subtitles,
            secondary_available,
            secondary_autosync,
            secondary_align,
            subtitle_furigana,
            cancel_player_open,
            player_torrent_active,
            discard_torrent,
            get_settings,
            save_settings,
            subtitle_context,
            subtitle_search,
            subtitle_load,
            subtitle_autosync,
            dictionary_list,
            dictionary_catalog,
            dictionary_install,
            dictionary_installing,
            dictionary_coverage,
            dictionary_import_file,
            dictionary_set_enabled,
            dictionary_move,
            dictionary_delete,
            dictionary_lookup,
            list_mined_cards,
            update_mined_card,
            set_mined_review,
            translate_texts,
            delete_mined_card,
            list_mined_decks,
            set_mined_decks,
            save_mined_card,
            mining_media,
            set_mined_shows,
            delete_mined_cards
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // Back in the foreground (e.g. the iPad woke up): the local
            // servers may have been closed while asleep; reopen them now so a
            // paused video carries on.
            #[cfg(mobile)]
            if let tauri::RunEvent::Resumed = event {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = wake(&app.state::<AppState>()).await;
                });
            }
            // Don't leave ffmpeg transcodes running after the window closes,
            // nor watched torrents on disk.
            if let tauri::RunEvent::Exit = event {
                let state = app.state::<AppState>();
                if let Some(server) = state.hls.get().cloned() {
                    tauri::async_runtime::block_on(server.close_all());
                }
                if let Some(engine) = state.engine.get().cloned() {
                    tauri::async_runtime::block_on(engine.delete_all());
                }
            }
        });
}
