//! Visual novels: free Japanese games made with the KiriKiri, NScripter or
//! TyranoScript engines, which the app plays with its built-in engines (iOS:
//! KrKr2 and ONScripter; TyranoScript games are web pages, played in the
//! app's web view).
//!
//! The catalog comes from VNDB (the visual novel database, public API): its
//! releases that are freeware, Japanese, for Windows, made with one of those
//! engines, not adult, and that link to their page on ふりーむ！ (a Japanese
//! free game site), where the game is downloaded from — only when the user
//! asks for that one game. Downloads are unzipped into the library
//! (`data/vn/`).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::extra::{CancelFlag, VnProgress};

const VNDB: &str = "https://api.vndb.org/kana/release";
const VNDB_VN: &str = "https://api.vndb.org/kana/vn";
const FREEM: &str = "https://www.freem.ne.jp";

/// The genres games can be filtered by: VNDB tag names (VNDB also gives a
/// game the parents of its tags, so "Murder Mystery" games have "Mystery").
pub const GENRES: &[&str] = &[
    "Romance",
    "Comedy",
    "Drama",
    "Slice of Life",
    "Mystery",
    "Horror",
    "Thriller",
    "Fantasy",
    "Science Fiction",
    "Action",
    "Nakige",
    "Utsuge",
    "Otome Game",
    "Boy x Boy Romance",
    "Girl x Girl Romance",
];

/// Least tag weight (VNDB: 0–3) for a genre to count.
const GENRE_WEIGHT: f64 = 1.3;

/// A game's genres from its VNDB tags.
fn genres_of(tags: &Value) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for tag in tags.as_array().into_iter().flatten() {
        let Some(name) = tag["name"].as_str() else { continue };
        let weight = tag["rating"].as_f64().unwrap_or(0.0);
        let spoiler = tag["spoiler"].as_u64().unwrap_or(0);
        if weight >= GENRE_WEIGHT && spoiler == 0 && GENRES.contains(&name) && !found.iter().any(|g| g == name) {
            found.push(name.to_string());
        }
    }
    found
}
/// Release pages asked for (100 each): the whole catalog is a few hundred.
const PAGES: u32 = 6;

/// A game in the catalog.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VnTitle {
    /// VNDB's id for the game ("v12345").
    pub id: String,
    /// In Japanese when VNDB has it.
    pub title: String,
    pub cover: Option<String>,
    pub description: Option<String>,
    /// VNDB's length class: 1 (very short) to 5 (very long).
    pub length: Option<u8>,
    /// VNDB's rating, 10–100.
    pub rating: Option<f64>,
    /// "2024-09-15".
    pub released: Option<String>,
    /// Its ふりーむ！ game number (where the public catalog downloads from);
    /// none for games from an extra source's catalog.
    #[serde(default)]
    pub freem: Option<u64>,
    /// Minimum age (0, 6, 12, 15…).
    pub age: Option<u8>,
}

/// The engine a game is made with (and played with).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Kirikiri,
    Nscripter,
    Tyranoscript,
}

impl Engine {
    pub const ALL: [Engine; 3] = [Engine::Kirikiri, Engine::Nscripter, Engine::Tyranoscript];

    /// As VNDB names it.
    fn vndb(self) -> &'static str {
        match self {
            Engine::Kirikiri => "KiriKiri",
            Engine::Nscripter => "NScripter",
            Engine::Tyranoscript => "TyranoScript",
        }
    }

    /// Release pages asked for (100 each).
    fn pages(self) -> u32 {
        match self {
            Engine::Tyranoscript => 8,
            _ => PAGES,
        }
    }
}

/// A game in the catalog and its engine (none known for an extra source's).
#[derive(Debug, Clone, Serialize)]
pub struct CatalogTitle {
    #[serde(flatten)]
    pub title: VnTitle,
    pub engine: Option<Engine>,
}

/// A downloaded game.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VnEntry {
    #[serde(flatten)]
    pub title: VnTitle,
    /// Which engine plays it (found in its files when it's added).
    #[serde(default)]
    pub engine: Engine,
    /// What the engine opens, relative to the library: KiriKiri, the game's
    /// data.xp3, or its folder when it has a startup.tjs instead; NScripter,
    /// the folder with its script (0.txt, nscript.dat…); TyranoScript, the
    /// folder with its index.html.
    pub target: String,
    /// Unix seconds.
    pub added: u64,
}

pub struct VisualNovels {
    dir: PathBuf,
    client: reqwest::Client,
    /// The download site's cookies, also handed to the system's background
    /// downloads (iOS), which make the file request themselves.
    cookies: std::sync::Arc<reqwest::cookie::Jar>,
}

/// A game's file, ready to be fetched by any downloader: its address, the
/// headers to ask with, and where the file goes (then `finish_download`).
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub archive: PathBuf,
}

/// A download started and not yet unpacked (it may outlive the app: iOS
/// downloads in the background).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingDownload {
    pub title: VnTitle,
    pub archive: PathBuf,
    /// Unix seconds.
    pub started: u64,
}

const USER_AGENT: &str = "Kofu/0.1 (Japanese learning app)";

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default()
}

impl VisualNovels {
    /// `dir`: the library (games and their list).
    pub fn new(dir: PathBuf) -> Result<Self> {
        let cookies = std::sync::Arc::new(reqwest::cookie::Jar::default());
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .cookie_provider(cookies.clone())
            .connect_timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self { dir, client, cookies })
    }

    /// The catalog (every engine's games), newest first.
    pub async fn catalog(&self) -> Result<Vec<CatalogTitle>> {
        let answers = futures_util::future::join_all(Engine::ALL.iter().map(|&engine| self.engine_catalog(engine))).await;
        let mut titles: Vec<CatalogTitle> = Vec::new();
        let mut error = None;
        for answer in answers {
            match answer {
                Ok(found) => {
                    for title in found {
                        if !titles.iter().any(|t| t.title.id == title.title.id) {
                            titles.push(title);
                        }
                    }
                }
                Err(err) => error = Some(err),
            }
        }
        if titles.is_empty() {
            if let Some(err) = error {
                return Err(err);
            }
        }
        titles.sort_by(|a, b| b.title.released.cmp(&a.title.released));
        Ok(titles)
    }

    /// One engine's games.
    async fn engine_catalog(&self, engine: Engine) -> Result<Vec<CatalogTitle>> {
        let mut by_id: HashMap<String, VnTitle> = HashMap::new();
        let mut filters = json!(["and",
            ["engine", "=", engine.vndb()],
            ["freeware", "=", 1],
            ["lang", "=", "ja"],
            ["platform", "=", "win"],
            ["minage", "<", 18]]);
        if engine == Engine::Tyranoscript {
            // Released for browsers too: on ふりーむ！ such games are nearly
            // always played on its site only, with no download.
            filters.as_array_mut().expect("an array").push(json!(["platform", "!=", "web"]));
        }
        for page in 1..=engine.pages() {
            let body = json!({
                "filters": filters,
                "fields": "released,minage,extlinks{url},vns{id,title,alttitle,length,rating,description,image{url,sexual}}",
                "sort": "released",
                "reverse": true,
                "results": 100,
                "page": page,
            });
            let answer: Value = self
                .client
                .post(VNDB)
                .timeout(Duration::from_secs(30))
                .json(&body)
                .send()
                .await
                .context("couldn't reach VNDB")?
                .error_for_status()
                .context("VNDB refused the catalog request")?
                .json()
                .await
                .context("reading VNDB's answer")?;
            for release in answer["results"].as_array().into_iter().flatten() {
                for title in titles_of(release) {
                    // Newest release first: keep the first seen.
                    by_id.entry(title.id.clone()).or_insert(title);
                }
            }
            if answer["more"].as_bool() != Some(true) {
                break;
            }
        }
        Ok(by_id.into_values().map(|title| CatalogTitle { title, engine: Some(engine) }).collect())
    }

    /// Each game's genres (see `GENRES`), by VNDB id: the genre tags VNDB's
    /// users gave it with some weight, spoilers left out. Asked for 100 games
    /// at a time.
    pub async fn genres(&self, ids: &[String]) -> Result<HashMap<String, Vec<String>>> {
        let mut genres: HashMap<String, Vec<String>> = HashMap::new();
        let ids: Vec<&String> = ids.iter().filter(|id| id.starts_with('v')).collect();
        for chunk in ids.chunks(100) {
            let mut filter = vec![json!("or")];
            filter.extend(chunk.iter().map(|id| json!(["id", "=", id])));
            let body = json!({
                "filters": if chunk.len() == 1 { json!(["id", "=", chunk[0]]) } else { Value::Array(filter) },
                "fields": "id,tags{name,rating,spoiler}",
                "results": 100,
            });
            let answer: Value = self
                .client
                .post(VNDB_VN)
                .timeout(Duration::from_secs(30))
                .json(&body)
                .send()
                .await
                .context("couldn't reach VNDB")?
                .error_for_status()
                .context("VNDB refused the genres request")?
                .json()
                .await
                .context("reading VNDB's answer")?;
            for vn in answer["results"].as_array().into_iter().flatten() {
                let Some(id) = vn["id"].as_str() else { continue };
                genres.insert(id.to_string(), genres_of(&vn["tags"]));
            }
        }
        Ok(genres)
    }

    /// The downloaded games, newest first.
    pub fn library(&self) -> Vec<VnEntry> {
        let mut entries: Vec<VnEntry> = std::fs::read(self.list_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        entries.retain(|entry| self.dir.join(&entry.target).exists());
        entries.sort_by(|a, b| b.added.cmp(&a.added));
        entries
    }

    /// Where a library game's engine target is.
    pub fn target_path(&self, entry: &VnEntry) -> PathBuf {
        self.dir.join(&entry.target)
    }

    /// Download `title` from its ふりーむ！ page and add it to the library.
    /// `progress(received, total)` follows the download.
    pub async fn download(&self, title: &VnTitle, progress: impl Fn(u64, Option<u64>)) -> Result<VnEntry> {
        self.download_cancellable(title, progress, None).await
    }

    /// Like `download`, but stops when `cancel` is set.
    pub async fn download_cancellable(
        &self,
        title: &VnTitle,
        progress: impl Fn(u64, Option<u64>),
        cancel: Option<&AtomicBool>,
    ) -> Result<VnEntry> {
        let request = self.prepare_download(title).await?;
        let mut call = self.client.get(&request.url);
        for (name, value) in &request.headers {
            if !name.eq_ignore_ascii_case("cookie") {
                call = call.header(name.as_str(), value.as_str());
            }
        }
        let mut response = call.send().await.context("couldn't start the download")?.error_for_status().context("the download was refused")?;
        let total = response.content_length();
        let mut file = std::fs::File::create(&request.archive)?;
        let mut received = 0u64;
        while let Some(chunk) = response.chunk().await.context("the download stopped")? {
            if is_cancelled(cancel) {
                drop(file);
                let _ = std::fs::remove_file(&request.archive);
                self.forget_pending(&title.id);
                bail!("download cancelled");
            }
            file.write_all(&chunk)?;
            received += chunk.len() as u64;
            progress(received, total);
        }
        drop(file);
        self.finish_download(title, &request.archive).await
    }

    /// The game's file address and how to ask for it (its download page
    /// gives a one-time link); it's then pending until `finish_download`.
    pub async fn prepare_download(&self, title: &VnTitle) -> Result<DownloadRequest> {
        let number = title.freem.context("this game has no ふりーむ！ download")?;
        let page_url = format!("{FREEM}/dl/win/{number}");
        let page = self
            .client
            .get(&page_url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .context("couldn't reach the game's download page")?
            .error_for_status()
            .context("the download page refused")?
            .text()
            .await?;
        let link = download_link(&page, number).context("the download page has no download link")?;
        let url = format!("{FREEM}{link}");
        let mut headers = vec![("Referer".to_string(), page_url), ("User-Agent".to_string(), USER_AGENT.to_string())];
        if let Ok(parsed) = url.parse() {
            use reqwest::cookie::CookieStore;
            if let Some(cookie) = self.cookies.cookies(&parsed).and_then(|v| v.to_str().ok().map(str::to_string)) {
                headers.push(("Cookie".to_string(), cookie));
            }
        }
        std::fs::create_dir_all(self.dir.join("downloads"))?;
        let archive = self.dir.join("downloads").join(format!("{}.download", safe_name(&title.id)));
        let mut pending = self.pending();
        pending.retain(|p| p.title.id != title.id);
        pending.push(PendingDownload { title: title.clone(), archive: archive.clone(), started: now() });
        self.save_pending(&pending)?;
        Ok(DownloadRequest { url, headers, archive })
    }

    /// Unpack a downloaded game file into the library (and forget it as
    /// pending, whatever happens).
    pub async fn finish_download(&self, title: &VnTitle, archive: &Path) -> Result<VnEntry> {
        let result = self.unpack(title, archive).await;
        let _ = std::fs::remove_file(archive);
        self.forget_pending(&title.id);
        result
    }

    /// A download that failed: forget it.
    pub fn forget_pending(&self, id: &str) {
        let mut pending = self.pending();
        pending.retain(|p| p.title.id != id);
        let _ = self.save_pending(&pending);
    }

    /// Downloads started and not unpacked yet.
    pub fn pending(&self) -> Vec<PendingDownload> {
        std::fs::read(self.dir.join("pending.json")).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    fn save_pending(&self, pending: &[PendingDownload]) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.dir.join("pending.json"), serde_json::to_vec_pretty(pending)?)?;
        Ok(())
    }

    async fn unpack(&self, title: &VnTitle, archive: &Path) -> Result<VnEntry> {
        self.import(title, archive).await
    }

    /// Add a game from files downloaded some other way (a build's own extra
    /// source): a zip archive or a folder holding the game. They are copied
    /// into the library and the game's entry is saved.
    pub async fn import(&self, title: &VnTitle, path: &Path) -> Result<VnEntry> {
        let folder = self.dir.join("games").join(safe_name(&title.id));
        let imported = {
            let path = path.to_path_buf();
            let folder = folder.clone();
            tokio::task::spawn_blocking(move || import_into(&path, &folder)).await?
        };
        if let Err(err) = imported {
            let _ = std::fs::remove_dir_all(&folder);
            return Err(err);
        }
        let (target, engine) = match find_game(&folder) {
            Some(found) => found,
            None => {
                let _ = std::fs::remove_dir_all(&folder);
                bail!("this download has no game the app can play (KiriKiri's data.xp3, NScripter's script or a TyranoScript game)");
            }
        };
        if engine == Engine::Kirikiri {
            if let Err(err) = ensure_readable_xp3(&target) {
                let _ = std::fs::remove_dir_all(&folder);
                return Err(err);
            }
        }
        if engine == Engine::Tyranoscript {
            // Only the game's folder is needed (not the Windows player
            // around it: Electron or NW.js, 200 MB or more).
            let _ = keep_only(&folder, &target);
        }
        let entry = VnEntry {
            title: title.clone(),
            engine,
            target: target.strip_prefix(&self.dir).unwrap_or(&target).to_string_lossy().into_owned(),
            added: now(),
        };
        let mut entries = self.library();
        entries.retain(|e| e.title.id != entry.title.id);
        entries.push(entry.clone());
        self.save(&entries)?;
        Ok(entry)
    }

    /// Delete a game from the library (its files too).
    pub fn remove(&self, id: &str) -> Result<()> {
        let mut entries = self.library();
        entries.retain(|e| e.title.id != id);
        self.save(&entries)?;
        let _ = std::fs::remove_dir_all(self.dir.join("games").join(safe_name(id)));
        Ok(())
    }

    fn list_path(&self) -> PathBuf {
        self.dir.join("library.json")
    }

    fn save(&self, entries: &[VnEntry]) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.list_path(), serde_json::to_vec_pretty(entries)?)?;
        Ok(())
    }
}

/// A VNDB release's games that can be downloaded from ふりーむ！.
fn titles_of(release: &Value) -> Vec<VnTitle> {
    let Some(freem) = release["extlinks"].as_array().into_iter().flatten().find_map(|link| freem_number(link["url"].as_str()?)) else {
        return Vec::new();
    };
    release["vns"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|vn| {
            let id = vn["id"].as_str()?.to_string();
            let title = vn["alttitle"].as_str().filter(|t| !t.is_empty()).or(vn["title"].as_str())?.to_string();
            // No suggestive covers in the list.
            let cover = vn["image"]["url"]
                .as_str()
                .filter(|_| vn["image"]["sexual"].as_f64().unwrap_or(0.0) < 0.5)
                .map(str::to_string);
            Some(VnTitle {
                id,
                title,
                cover,
                description: vn["description"].as_str().map(clean_description),
                length: vn["length"].as_u64().map(|l| l as u8),
                rating: vn["rating"].as_f64(),
                released: release["released"].as_str().map(str::to_string),
                freem: Some(freem),
                age: release["minage"].as_u64().map(|a| a as u8),
            })
        })
        .collect()
}

/// "https://www.freem.ne.jp/win/game/34298" → 34298.
fn freem_number(url: &str) -> Option<u64> {
    let rest = url.split("freem.ne.jp/win/game/").nth(1)?;
    rest.trim_end_matches('/').split(['/', '?', '#']).next()?.parse().ok()
}

/// VNDB's descriptions use [url=…]text[/url] and [spoiler] markup.
pub fn clean_description(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('[') {
        out.push_str(&rest[..start]);
        match rest[start..].find(']') {
            Some(end) => rest = &rest[start + end + 1..],
            None => {
                rest = &rest[start..];
                break;
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// The page's one-time link to the file: "/dl/download/win/<n>/<token>".
fn download_link(page: &str, number: u64) -> Option<String> {
    let prefix = format!("/dl/download/win/{number}/");
    let start = page.find(&prefix)?;
    let token: String = page[start + prefix.len()..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    (!token.is_empty()).then(|| format!("{prefix}{token}"))
}

/// An id usable as a folder name.
fn safe_name(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// Trackers added to game torrents (long-running public ones).
const TRACKERS: &[&str] = &[
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://explodie.org:6969/announce",
];
/// The public trackers torrent downloads and torrent checks use.
pub(crate) fn tracker_urls() -> std::collections::HashSet<reqwest::Url> {
    TRACKERS.iter().filter_map(|t| reqwest::Url::parse(t).ok()).collect()
}

/// How long to look for a torrent's peers before giving up.
const METADATA_WAIT: Duration = Duration::from_secs(150);
/// A torrent download with no progress for this long: give up.
const STALL_WAIT: Duration = Duration::from_secs(600);

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

/// Resolves once `cancel` is set (never, when there is no cancel flag).
async fn wait_cancelled(cancel: Option<&AtomicBool>) {
    if let Some(flag) = cancel {
        while !flag.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    } else {
        std::future::pending::<()>().await;
    }
}

/// Download a game from a link the user pasted: a magnet link (with the app's
/// torrent engine) or an http(s) link to a zip file. It goes into `into` (an
/// existing empty folder); the zip file or the folder holding the game is
/// returned, ready for `VisualNovels::import`. `progress(received, total)`
/// follows the download.
pub async fn fetch_link(link: &str, into: PathBuf, progress: VnProgress) -> Result<PathBuf> {
    fetch_link_cancellable(link, into, progress, None).await
}

/// Like `fetch_link`, but stops when `cancel` is set.
pub async fn fetch_link_cancellable(
    link: &str,
    into: PathBuf,
    progress: VnProgress,
    cancel: Option<CancelFlag>,
) -> Result<PathBuf> {
    let link = link.trim();
    if link.starts_with("magnet:") {
        torrent_fetch(link, into, progress, cancel.as_deref()).await
    } else if link.starts_with("http://") || link.starts_with("https://") {
        url_fetch(link, into, progress, cancel.as_deref()).await
    } else {
        bail!("paste a magnet link (magnet:?…) or an http(s) link to a zip file")
    }
}

/// Download a torrent (magnet) into `into` and return it once every file is
/// there.
async fn torrent_fetch(
    magnet: &str,
    into: PathBuf,
    progress: VnProgress,
    cancel: Option<&AtomicBool>,
) -> Result<PathBuf> {
    use librqbit::{
        AddTorrent, AddTorrentOptions, DhtSessionConfig, ListenerOptions, Session, SessionOptions, TorrentStatsState,
    };

    let session = Session::new_with_opts(
        into.clone(),
        SessionOptions {
            listen: Some(ListenerOptions { enable_upnp_port_forwarding: true, ..Default::default() }),
            // The app's streaming session keeps the saved DHT port. This
            // temporary download session must pick a free port, or it fails
            // with "address already in use" while the app is running.
            dht: Some(DhtSessionConfig { persistence: None, ..Default::default() }),
            trackers: tracker_urls(),
            ..Default::default()
        },
    )
    .await
    .context("starting the torrent session")?;

    let outcome = async {
        if is_cancelled(cancel) {
            bail!("download cancelled");
        }
        let added = tokio::select! {
            result = tokio::time::timeout(
                METADATA_WAIT,
                session.add_torrent(
                    AddTorrent::from_url(magnet.to_string()),
                    Some(AddTorrentOptions { overwrite: true, ..Default::default() }),
                ),
            ) => result
                .map_err(|_| anyhow!("No one sharing this torrent could be reached (it may have no seeders left)"))
                .context("adding the torrent")?,
            _ = wait_cancelled(cancel) => bail!("download cancelled"),
        };
        let handle = added?.into_handle().ok_or_else(|| anyhow!("the torrent did not start"))?;
        tokio::select! {
            result = handle.wait_until_initialized() => result.context("starting the torrent")?,
            _ = wait_cancelled(cancel) => bail!("download cancelled"),
        }
        let mut last_change = std::time::Instant::now();
        let mut last_bytes = 0u64;
        loop {
            if is_cancelled(cancel) {
                bail!("download cancelled");
            }
            let stats = handle.stats();
            if matches!(stats.state, TorrentStatsState::Error) {
                bail!("the torrent stopped with an error");
            }
            progress(stats.progress_bytes, (stats.total_bytes > 0).then_some(stats.total_bytes));
            if stats.total_bytes > 0 && stats.progress_bytes >= stats.total_bytes {
                break;
            }
            if stats.progress_bytes != last_bytes {
                last_bytes = stats.progress_bytes;
                last_change = std::time::Instant::now();
            } else if stats.total_bytes > 0 && last_change.elapsed() > STALL_WAIT {
                bail!("the download made no progress for {} minutes", STALL_WAIT.as_secs() / 60);
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(into.clone())
    }
    .await;
    session.stop().await;
    outcome
}

/// Download an http(s) link into `into` as a file.
async fn url_fetch(url: &str, into: PathBuf, progress: VnProgress, cancel: Option<&AtomicBool>) -> Result<PathBuf> {
    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(15))
        .build()?;
    let mut response = client.get(url).send().await.context("couldn't start the download")?;
    if !response.status().is_success() {
        bail!("the download site answered {}", response.status().as_u16());
    }
    let total = response.content_length();
    let path = url.split(['?', '#']).next().unwrap_or(url).trim_end_matches('/');
    let raw = path.rsplit('/').next().unwrap_or("game.zip");
    let name: String = raw.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')).collect();
    let name = if name.is_empty() { "game.zip".to_string() } else { name };
    let file_path = into.join(name);
    let mut file = std::fs::File::create(&file_path)?;
    let mut received = 0u64;
    while let Some(chunk) = response.chunk().await.context("the download stopped")? {
        if is_cancelled(cancel) {
            drop(file);
            let _ = std::fs::remove_file(&file_path);
            bail!("download cancelled");
        }
        file.write_all(&chunk)?;
        received += chunk.len() as u64;
        progress(received, total);
    }
    drop(file);
    Ok(file_path)
}

/// Put a downloaded game (an archive file or a folder) into `folder`,
/// replacing what was there before. Archives inside it (a zip in a folder, a
/// rar in a zip…) are unpacked until the game's data.xp3 is found.
fn import_into(path: &Path, folder: &Path) -> Result<()> {
    let _ = std::fs::remove_dir_all(folder);
    if path.is_dir() {
        copy_tree(path, folder)?;
    } else {
        std::fs::create_dir_all(folder)?;
        extract_archive(path, folder)?;
    }
    unpack_nested(folder)
}

/// What kind of archive a file is (by its first bytes, else its extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    Zip,
    Rar,
    SevenZ,
}

fn archive_kind(path: &Path) -> Option<ArchiveKind> {
    let mut head = [0u8; 8];
    let read = std::fs::File::open(path).and_then(|mut file| file.read(&mut head)).unwrap_or(0);
    let head = &head[..read];
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
        return Some(ArchiveKind::Zip);
    }
    if head.starts_with(b"Rar!\x1a\x07") {
        return Some(ArchiveKind::Rar);
    }
    if head.starts_with(b"7z\xbc\xaf\x27\x1c") {
        return Some(ArchiveKind::SevenZ);
    }
    let extension = path.extension().and_then(|e| e.to_str()).map(str::to_lowercase);
    match extension.as_deref() {
        Some("zip") => Some(ArchiveKind::Zip),
        Some("rar") => Some(ArchiveKind::Rar),
        Some("7z") => Some(ArchiveKind::SevenZ),
        _ => None,
    }
}

/// One archive in a list of files: a single archive, a RAR volume set
/// (`.part1.rar`, `.part2.rar`… or `.rar`, `.r00`…) or a file split into
/// numbered pieces (`.7z.001`, `.7z.002`… or `.z01`, `.zip`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArchiveGroup {
    /// The files of the set in volume order (volume 1 / piece 1 first).
    pub names: Vec<String>,
    /// The archive to open: the single archive, the first RAR volume, or the
    /// joined file for a split archive ("game.7z" for "game.7z.001"…).
    pub archive: String,
    /// The pieces are raw bytes of one file: join them first.
    pub join: bool,
}

struct GroupBuilder {
    archive: String,
    join: bool,
    parts: Vec<(u64, String)>,
}

fn archive_name_ext(lower: &str) -> Option<&'static str> {
    if lower.ends_with(".zip") {
        Some("zip")
    } else if lower.ends_with(".rar") {
        Some("rar")
    } else if lower.ends_with(".7z") {
        Some("7z")
    } else {
        None
    }
}

/// Group file names (paths with `/` or `\` separators) into archives: single
/// files, RAR volume sets and split archives.
pub(crate) fn archive_groups(names: &[String]) -> Vec<ArchiveGroup> {
    let mut groups: HashMap<String, GroupBuilder> = HashMap::new();
    for raw in names {
        let name = raw.replace('\\', "/");
        let name = name.trim_start_matches('/').to_string();
        if name.is_empty() {
            continue;
        }
        let (dir, file) = match name.rsplit_once('/') {
            Some((dir, file)) => (dir.to_string(), file.to_string()),
            None => (String::new(), name.clone()),
        };
        let dir_key = dir.to_lowercase();
        let lower = file.to_lowercase();

        // RAR volumes: name.rar (volume 1), name.r00, name.r01… and
        // name.part1.rar, name.part2.rar…
        if let Some(stem) = lower.strip_suffix(".rar") {
            if let Some(pos) = stem.rfind(".part") {
                let digits = &stem[pos + 5..];
                if !digits.is_empty() && digits.len() <= 4 && digits.bytes().all(|b| b.is_ascii_digit()) {
                    let key = format!("part:{dir_key}/{}", &stem[..pos]);
                    let order = digits.parse::<u64>().unwrap_or(0);
                    groups
                        .entry(key)
                        .or_insert_with(|| GroupBuilder { archive: String::new(), join: false, parts: Vec::new() })
                        .parts
                        .push((order, name.clone()));
                    continue;
                }
            }
            let key = format!("oldrar:{dir_key}/{stem}");
            groups
                .entry(key)
                .or_insert_with(|| GroupBuilder { archive: String::new(), join: false, parts: Vec::new() })
                .parts
                .push((0, name.clone()));
            continue;
        }
        if let Some(pos) = lower.rfind(".r") {
            let digits = &lower[pos + 2..];
            if !digits.is_empty() && digits.len() <= 4 && digits.bytes().all(|b| b.is_ascii_digit()) {
                let key = format!("oldrar:{dir_key}/{}", &lower[..pos]);
                let order = 1 + digits.parse::<u64>().unwrap_or(0);
                groups
                    .entry(key)
                    .or_insert_with(|| GroupBuilder { archive: String::new(), join: false, parts: Vec::new() })
                    .parts
                    .push((order, name.clone()));
                continue;
            }
        }
        // Raw split pieces: name.zip.001, name.7z.001, name.rar.002…
        if let Some(pos) = lower.rfind('.') {
            let digits = &lower[pos + 1..];
            if digits.len() >= 3
                && digits.len() <= 4
                && digits.bytes().all(|b| b.is_ascii_digit())
                && archive_name_ext(&lower[..pos]).is_some()
            {
                let base = &lower[..pos];
                let key = format!("split:{dir_key}/{base}");
                let order = digits.parse::<u64>().unwrap_or(0);
                let archive_file = &file[..file.len() - 1 - digits.len()];
                let archive = if dir.is_empty() {
                    archive_file.to_string()
                } else {
                    format!("{dir}/{archive_file}")
                };
                groups
                    .entry(key)
                    .or_insert_with(|| GroupBuilder { archive, join: true, parts: Vec::new() })
                    .parts
                    .push((order, name.clone()));
                continue;
            }
        }
        // Split zip: name.z01, name.z02… and the last part name.zip.
        if lower.ends_with(".zip") {
            let key = format!("zipsplit:{dir_key}/{}", &lower[..lower.len() - 4]);
            let entry = groups
                .entry(key)
                .or_insert_with(|| GroupBuilder { archive: String::new(), join: true, parts: Vec::new() });
            entry.archive = name.clone();
            entry.join = true;
            entry.parts.push((u64::MAX, name.clone()));
            continue;
        }
        if let Some(pos) = lower.rfind(".z") {
            let digits = &lower[pos + 2..];
            if !digits.is_empty() && digits.len() <= 3 && digits.bytes().all(|b| b.is_ascii_digit()) {
                let key = format!("zipsplit:{dir_key}/{}", &lower[..pos]);
                let order = digits.parse::<u64>().unwrap_or(0);
                let entry = groups
                    .entry(key)
                    .or_insert_with(|| GroupBuilder { archive: String::new(), join: true, parts: Vec::new() });
                entry.join = true;
                entry.parts.push((order, name.clone()));
                continue;
            }
        }
        if lower.ends_with(".7z") {
            let key = format!("single:{dir_key}/{lower}");
            groups.insert(key, GroupBuilder { archive: name.clone(), join: false, parts: vec![(0, name.clone())] });
        }
    }
    let mut out: Vec<ArchiveGroup> = Vec::new();
    for (key, mut group) in groups {
        group.parts.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        group.parts.dedup_by(|a, b| a.1 == b.1);
        if group.parts.is_empty() {
            continue;
        }
        let kind = key.split(':').next().unwrap_or("");
        if kind == "oldrar" && !group.parts.iter().any(|(order, _)| *order == 0) {
            continue;
        }
        if kind == "zipsplit" && !group.parts.iter().any(|(_, part)| part.to_lowercase().ends_with(".zip")) {
            continue;
        }
        let names: Vec<String> = group.parts.into_iter().map(|(_, part)| part).collect();
        // One piece is just a single file; only 2+ pieces are joined.
        let join = group.join && (kind == "split" || kind == "zipsplit") && names.len() > 1;
        let archive = if group.archive.is_empty() || (kind == "split" && !join) { names[0].clone() } else { group.archive };
        out.push(ArchiveGroup { names, archive, join });
    }
    out.sort_by(|a, b| a.archive.cmp(&b.archive));
    out
}

/// Unpack one archive (zip, rar or 7z) into `folder`.
fn extract_archive(path: &Path, folder: &Path) -> Result<()> {
    match archive_kind(path) {
        Some(ArchiveKind::Zip) => unzip(path, folder),
        Some(ArchiveKind::Rar) => {
            let mut reader = rar_rs::ArchiveReader::open(path).context("reading the rar archive")?;
            reader.extract_all(folder).context("unpacking the rar archive")?;
            Ok(())
        }
        Some(ArchiveKind::SevenZ) => {
            std::fs::create_dir_all(folder)?;
            sevenz_rust2::decompress_file(path, folder).map_err(|err| anyhow!("unpacking the 7z archive: {err}"))
        }
        None => bail!("the file isn't an archive the app can unpack (zip, rar or 7z)"),
    }
}

/// An archive to unpack (see `archive_groups`): one file, the volumes of a
/// RAR set, or the pieces of a split archive.
struct ArchiveSet {
    files: Vec<PathBuf>,
    archive: PathBuf,
    join: bool,
}

/// Find the shallowest archive (or multi-part archive set) in `folder`, up
/// to four levels deep.
fn find_archive_set(folder: &Path) -> Option<ArchiveSet> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut stack = vec![(folder.to_path_buf(), 0usize, String::new())];
    while let Some((dir, depth, prefix)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for item in read.flatten() {
            let path = item.path();
            let name = item.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            if path.is_dir() {
                if depth < 4 {
                    stack.push((path, depth + 1, relative));
                }
            } else if path.is_file() {
                files.push((relative, path));
            }
        }
    }
    let names: Vec<String> = files.iter().map(|(name, _)| name.clone()).collect();
    let group = archive_groups(&names)
        .into_iter()
        .min_by_key(|group| group.names.iter().map(|name| name.matches('/').count()).min().unwrap_or(0))?;
    let by_name: HashMap<&str, &PathBuf> = files.iter().map(|(name, path)| (name.as_str(), path)).collect();
    let set_files: Vec<PathBuf> = group
        .names
        .iter()
        .filter_map(|name| by_name.get(name.as_str()).map(|path| (*path).clone()))
        .collect();
    if set_files.len() != group.names.len() {
        return None;
    }
    let archive = if group.join {
        folder.join(&group.archive)
    } else {
        by_name.get(group.archive.as_str()).map(|path| (*path).clone())?
    };
    Some(ArchiveSet { files: set_files, archive, join: group.join })
}

/// Join the pieces of a split archive into one file.
fn join_volumes(parts: &[PathBuf], archive: &Path) -> Result<()> {
    let mut out = std::fs::File::create(archive).context("creating the joined archive")?;
    for part in parts {
        let mut input = std::fs::File::open(part).with_context(|| format!("opening {}", part.display()))?;
        std::io::copy(&mut input, &mut out).context("joining the archive parts")?;
    }
    out.flush()?;
    Ok(())
}

/// Unpack archives found in `folder` until the game's data.xp3 is there (a
/// rar in a folder, a zip in a zip…). Multi-part archives are joined or read
/// as a set. Each archive and its parts are removed after unpacking.
fn unpack_nested(folder: &Path) -> Result<()> {
    for _ in 0..4 {
        if find_game(folder).is_some() {
            return Ok(());
        }
        let Some(set) = find_archive_set(folder) else { return unpack_web_app(folder) };
        if set.join {
            if let Err(err) = join_volumes(&set.files, &set.archive) {
                let _ = std::fs::remove_file(&set.archive);
                return Err(err);
            }
        }
        let result = extract_archive(&set.archive, folder);
        if set.join {
            let _ = std::fs::remove_file(&set.archive);
        }
        result?;
        for file in &set.files {
            let _ = std::fs::remove_file(file);
        }
    }
    Ok(())
}

/// Copy a folder's files and subfolders (symlinks are skipped).
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for item in std::fs::read_dir(from)?.flatten() {
        let path = item.path();
        let Ok(kind) = item.file_type() else { continue };
        let target = to.join(item.file_name());
        if kind.is_dir() {
            copy_tree(&path, &target)?;
        } else if kind.is_file() {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// Unzip `archive` into `folder`. Japanese zips usually store names in
/// Shift-JIS without saying so: names that aren't UTF-8 are read as that.
fn unzip(archive: &Path, folder: &Path) -> Result<()> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).context("reading the zip archive")?;
    std::fs::create_dir_all(folder)?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        let name = entry_name(entry.name_raw());
        let relative = PathBuf::from(name.replace('\\', "/"));
        // Never outside the folder.
        if relative.components().any(|c| !matches!(c, Component::Normal(_))) {
            continue;
        }
        let path = folder.join(&relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&path)?;
        let mut buffer = vec![0u8; 1 << 16];
        loop {
            let read = entry.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            out.write_all(&buffer[..read])?;
        }
    }
    Ok(())
}

/// The start of a plain (not encrypted) XP3 archive.
const XP3_MAGIC: &[u8] = b"XP3\r\n \n\x1a\x8b\x67\x01";

/// What the first bytes of a data.xp3 file say: `Some(true)` for a plain
/// XP3 archive, `Some(false)` for an encrypted or damaged file, `None` when
/// too few bytes were read to tell.
pub fn xp3_head_state(head: &[u8]) -> Option<bool> {
    if head.starts_with(XP3_MAGIC) {
        Some(true)
    } else if head.len() >= 8 {
        Some(false)
    } else {
        None
    }
}

/// Refuse a game whose data.xp3 is encrypted: the engine cannot open it.
fn ensure_readable_xp3(target: &Path) -> Result<()> {
    if target.is_dir() {
        return Ok(());
    }
    let mut file = std::fs::File::open(target).with_context(|| format!("opening {}", target.display()))?;
    let mut head = [0u8; 16];
    let mut read = 0;
    while read < head.len() {
        let count = file.read(&mut head[read..])?;
        if count == 0 {
            break;
        }
        read += count;
    }
    if xp3_head_state(&head[..read]) == Some(false) {
        bail!("this game's data.xp3 is encrypted (the app cannot open it)");
    }
    Ok(())
}

/// A zip entry's name: UTF-8, else Shift-JIS.
fn entry_name(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(name) => name.to_string(),
        Err(_) => encoding_rs::SHIFT_JIS.decode(raw).0.into_owned(),
    }
}

/// The engine's target in an unpacked game: its data.xp3 (shallowest), else
/// a folder with a startup.tjs.
/// The game in `folder` and its engine: KiriKiri's data first (see
/// `find_target`), else an NScripter script.
fn find_game(folder: &Path) -> Option<(PathBuf, Engine)> {
    find_target(folder)
        .map(|t| (t, Engine::Kirikiri))
        .or_else(|| find_nscripter(folder).map(|t| (t, Engine::Nscripter)))
        .or_else(|| find_tyrano(folder).map(|t| (t, Engine::Tyranoscript)))
}

/// The folder of a TyranoScript game (its index.html, the engine in
/// `tyrano/` and the game in `data/`), the shallowest one.
fn find_tyrano(folder: &Path) -> Option<PathBuf> {
    let mut found: Option<(usize, PathBuf)> = None;
    let mut stack = vec![(folder.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if dir.join("index.html").is_file() && dir.join("tyrano").is_dir() && dir.join("data").is_dir() {
            if found.as_ref().is_none_or(|(d, _)| depth < *d) {
                found = Some((depth, dir.clone()));
            }
            continue;
        }
        if depth >= 6 {
            continue;
        }
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for item in read.flatten() {
            if item.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push((item.path(), depth + 1));
            }
        }
    }
    found.map(|(_, dir)| dir)
}

/// A web game packaged for Windows: unpack the package so its files are
/// there. Electron keeps the game in `resources/app.asar` (or plain in
/// `resources/app/`, nothing to do); NW.js in a `package.nw` zip, or a zip
/// joined to the end of the game's .exe.
fn unpack_web_app(folder: &Path) -> Result<()> {
    let mut asars = Vec::new();
    let mut packages = Vec::new();
    let mut exes = Vec::new();
    let mut stack = vec![(folder.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for item in read.flatten() {
            let path = item.path();
            let Ok(kind) = item.file_type() else { continue };
            if kind.is_dir() {
                if depth < 4 {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let name = item.file_name().to_string_lossy().to_lowercase();
            if name.ends_with(".asar") {
                asars.push(path);
            } else if name == "package.nw" {
                packages.push(path);
            } else if name.ends_with(".exe") && item.metadata().is_ok_and(|m| m.len() > 1 << 20) {
                exes.push(path);
            }
        }
    }
    for asar in asars {
        // resources/app.asar → resources/app/
        let out = asar.with_extension("");
        if out.exists() {
            continue;
        }
        extract_asar(&asar, &out)?;
        let _ = std::fs::remove_file(&asar);
        if find_game(folder).is_some() {
            return Ok(());
        }
    }
    for package in packages.into_iter().chain(exes) {
        let out = package.with_file_name(format!("{}.app", package.file_name().unwrap_or_default().to_string_lossy()));
        // An .exe without a zip at its end isn't an error: most aren't.
        if unzip(&package, &out).is_err() {
            let _ = std::fs::remove_dir_all(&out);
            continue;
        }
        if find_game(folder).is_some() {
            return Ok(());
        }
        let _ = std::fs::remove_dir_all(&out);
    }
    Ok(())
}

/// Unpack an Electron archive (asar): a JSON index of the files, then their
/// bytes. Files kept outside it (`app.asar.unpacked/`) are copied in.
fn extract_asar(path: &Path, out: &Path) -> Result<()> {
    use std::io::{Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let mut head = [0u8; 16];
    file.read_exact(&mut head).context("reading the asar archive")?;
    let word = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().expect("4 bytes")) as u64;
    // A pickle holding a pickle holding the JSON string.
    let header_size = word(4);
    let json_len = word(12);
    if word(0) != 4 || json_len > header_size || header_size > 512 << 20 {
        bail!("not an asar archive");
    }
    let mut index = vec![0u8; json_len as usize];
    file.read_exact(&mut index)?;
    let index: Value = serde_json::from_slice(&index).context("reading the asar index")?;
    let base = 8 + header_size;
    let unpacked = PathBuf::from(format!("{}.unpacked", path.display()));
    let mut stack = vec![(index, PathBuf::new())];
    while let Some((node, relative)) = stack.pop() {
        if let Some(files) = node["files"].as_object() {
            std::fs::create_dir_all(out.join(&relative))?;
            for (name, child) in files {
                let child_path = relative.join(name);
                if child_path.components().any(|c| !matches!(c, Component::Normal(_))) {
                    continue;
                }
                stack.push((child.clone(), child_path));
            }
            continue;
        }
        if node.get("link").is_some() {
            continue;
        }
        let target = out.join(&relative);
        if node["unpacked"].as_bool() == Some(true) {
            let _ = std::fs::copy(unpacked.join(&relative), &target);
            continue;
        }
        let size = node["size"].as_u64().unwrap_or(0);
        let offset: u64 = match &node["offset"] {
            Value::String(text) => text.parse().unwrap_or(0),
            other => other.as_u64().unwrap_or(0),
        };
        file.seek(SeekFrom::Start(base + offset))?;
        let mut output = std::fs::File::create(&target)?;
        std::io::copy(&mut (&mut file).take(size), &mut output)?;
    }
    Ok(())
}

/// Remove everything in `folder` but `keep` (a folder inside it).
fn keep_only(folder: &Path, keep: &Path) -> Result<()> {
    let Ok(relative) = keep.strip_prefix(folder) else { return Ok(()) };
    let mut dir = folder.to_path_buf();
    for part in relative.components() {
        let next = dir.join(part);
        for item in std::fs::read_dir(&dir)?.flatten() {
            let path = item.path();
            if path == next {
                continue;
            }
            if item.file_type().is_ok_and(|t| t.is_dir()) {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
        }
        dir = next;
    }
    Ok(())
}

/// NScripter's script files (what ONScripter looks for).
pub(crate) const NSCRIPTER_SCRIPTS: &[&str] = &["0.txt", "00.txt", "nscr_sec.dat", "nscript.___", "nscript.dat", "onscript.nt2", "onscript.nt3"];

/// The folder holding an NScripter game's script, the shallowest one.
fn find_nscripter(folder: &Path) -> Option<PathBuf> {
    let mut found: Option<(usize, PathBuf)> = None;
    let mut stack = vec![(folder.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for item in read.flatten() {
            let path = item.path();
            if path.is_dir() {
                if depth < 4 {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let name = item.file_name().to_string_lossy().to_lowercase();
            if NSCRIPTER_SCRIPTS.contains(&name.as_str()) && found.as_ref().is_none_or(|(d, _)| depth < *d) {
                found = Some((depth, dir.clone()));
            }
        }
    }
    found.map(|(_, dir)| dir)
}

fn find_target(folder: &Path) -> Option<PathBuf> {
    let mut found: Option<(usize, PathBuf)> = None;
    let mut startup: Option<(usize, PathBuf)> = None;
    let mut stack = vec![(folder.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for item in read.flatten() {
            let path = item.path();
            if path.is_dir() {
                if depth < 4 {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let name = item.file_name().to_string_lossy().to_lowercase();
            if name == "data.xp3" && found.as_ref().is_none_or(|(d, _)| depth < *d) {
                found = Some((depth, path));
            } else if name == "startup.tjs" && startup.as_ref().is_none_or(|(d, _)| depth < *d) {
                startup = Some((depth, dir.clone()));
            }
        }
    }
    found.or(startup).map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_freem_numbers() {
        assert_eq!(freem_number("https://www.freem.ne.jp/win/game/34298"), Some(34298));
        assert_eq!(freem_number("https://www.freem.ne.jp/win/game/34298/"), Some(34298));
        assert_eq!(freem_number("https://example.com/win/game/1"), None);
    }

    #[test]
    fn finds_the_download_link() {
        let page = r#"<a href="/dl/download/win/34298/514fe659097f0b3153a74da04bfe27a6" class="btn">"#;
        assert_eq!(download_link(page, 34298).as_deref(), Some("/dl/download/win/34298/514fe659097f0b3153a74da04bfe27a6"));
        assert_eq!(download_link(page, 1), None);
    }

    #[test]
    fn cleans_vndb_markup() {
        assert_eq!(clean_description("A [url=https://x]story[/url] about [spoiler]it[/spoiler]."), "A story about it.");
    }

    #[test]
    fn finds_an_nscripter_game() {
        let dir = std::env::temp_dir().join(format!("kofu-vn-ns-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ゲーム/savedata")).unwrap();
        std::fs::write(dir.join("ゲーム/nscript.dat"), b"x").unwrap();
        std::fs::write(dir.join("ゲーム/arc.nsa"), b"x").unwrap();
        let (target, engine) = find_game(&dir).unwrap();
        assert_eq!(engine, Engine::Nscripter);
        assert!(target.ends_with("ゲーム"));
        // KiriKiri's data wins when both are there.
        std::fs::write(dir.join("ゲーム/data.xp3"), b"XP3").unwrap();
        assert_eq!(find_game(&dir).unwrap().1, Engine::Kirikiri);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_shift_jis_names() {
        let (raw, _, _) = encoding_rs::SHIFT_JIS.encode("ゲーム/data.xp3");
        assert_eq!(entry_name(&raw), "ゲーム/data.xp3");
        assert_eq!(entry_name("ゲーム/a.txt".as_bytes()), "ゲーム/a.txt");
    }

    #[test]
    fn imports_a_folder_with_a_zipped_game() {
        let dir = std::env::temp_dir().join(format!("kofu-vn-import-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let from = dir.join("download");
        std::fs::create_dir_all(&from).unwrap();
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(from.join("game.zip")).unwrap());
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("ゲーム/data.xp3", options).unwrap();
            zip.write_all(b"XP3").unwrap();
            zip.finish().unwrap();
        }
        std::fs::write(from.join("readme.txt"), b"hi").unwrap();
        let folder = dir.join("out");
        import_into(&from, &folder).unwrap();
        let target = find_target(&folder).unwrap();
        assert!(target.ends_with("ゲーム/data.xp3"), "{target:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An asar archive holding `files` (name → bytes, one folder deep).
    fn asar_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tree = serde_json::Map::new();
        let mut data = Vec::new();
        for (name, bytes) in files {
            let mut node = &mut tree;
            let parts: Vec<&str> = name.split('/').collect();
            for dir in &parts[..parts.len() - 1] {
                let entry = node.entry(dir.to_string()).or_insert_with(|| json!({"files": {}}));
                node = entry["files"].as_object_mut().unwrap();
            }
            node.insert(parts[parts.len() - 1].to_string(), json!({"size": bytes.len(), "offset": data.len().to_string()}));
            data.extend_from_slice(bytes);
        }
        let index = serde_json::to_vec(&json!({"files": tree})).unwrap();
        let padded = (index.len() + 3) / 4 * 4;
        let mut out = Vec::new();
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&((padded + 8) as u32).to_le_bytes());
        out.extend_from_slice(&((padded + 4) as u32).to_le_bytes());
        out.extend_from_slice(&(index.len() as u32).to_le_bytes());
        out.extend_from_slice(&index);
        out.resize(16 + padded, 0);
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn imports_an_electron_tyrano_game() {
        let dir = std::env::temp_dir().join(format!("kofu-vn-asar-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let from = dir.join("download");
        std::fs::create_dir_all(from.join("game-win32-x64/resources")).unwrap();
        std::fs::write(from.join("game-win32-x64/game.exe"), b"MZ").unwrap();
        let asar = asar_with(&[
            ("index.html", b"<html></html>"),
            ("tyrano/tyrano.js", b"// engine"),
            ("data/scenario/first.ks", "はじめ".as_bytes()),
        ]);
        std::fs::write(from.join("game-win32-x64/resources/app.asar"), asar).unwrap();
        let folder = dir.join("out");
        import_into(&from, &folder).unwrap();
        let (target, engine) = find_game(&folder).unwrap();
        assert_eq!(engine, Engine::Tyranoscript);
        assert!(target.ends_with("resources/app"), "{target:?}");
        assert_eq!(std::fs::read_to_string(target.join("data/scenario/first.ks")).unwrap(), "はじめ");
        keep_only(&folder, &target).unwrap();
        assert!(!folder.join("game-win32-x64/game.exe").exists());
        assert!(target.join("index.html").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn imports_an_nwjs_game_joined_to_its_exe() {
        let dir = std::env::temp_dir().join(format!("kofu-vn-nw-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let from = dir.join("download");
        std::fs::create_dir_all(&from).unwrap();
        let mut exe = vec![0x4du8; 2 << 20];
        {
            let mut cursor = std::io::Cursor::new(Vec::new());
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            for name in ["index.html", "tyrano/tyrano.js", "data/system/Config.tjs"] {
                zip.start_file(name, options).unwrap();
                zip.write_all(b"x").unwrap();
            }
            zip.finish().unwrap();
            exe.extend_from_slice(cursor.get_ref());
        }
        std::fs::write(from.join("Game.exe"), exe).unwrap();
        let folder = dir.join("out");
        import_into(&from, &folder).unwrap();
        let (target, engine) = find_game(&folder).unwrap();
        assert_eq!(engine, Engine::Tyranoscript);
        assert!(target.join("data/system/Config.tjs").exists(), "{target:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn imports_a_rar_game() {
        let dir = std::env::temp_dir().join(format!("kofu-vn-rar-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("game.rar");
        {
            let mut writer = rar_rs::ArchiveWriter::create(&archive).unwrap();
            writer.add_bytes("ゲーム/data.xp3", b"XP3").unwrap();
            writer.finish().unwrap();
        }
        // A folder holding the rar (a torrent download).
        let from = dir.join("download");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::copy(&archive, from.join("game.rar")).unwrap();
        let folder = dir.join("out");
        import_into(&from, &folder).unwrap();
        let target = find_target(&folder).unwrap();
        assert!(target.ends_with("data.xp3"), "{target:?}");
        assert!(!folder.join("game.rar").exists(), "the archive should be removed");
        // The rar itself (a link download).
        let single = dir.join("single");
        import_into(&archive, &single).unwrap();
        assert!(find_target(&single).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn imports_a_7z_game() {
        let dir = std::env::temp_dir().join(format!("kofu-vn-7z-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("src");
        std::fs::create_dir_all(src.join("ゲーム")).unwrap();
        std::fs::write(src.join("ゲーム/data.xp3"), b"XP3").unwrap();
        let from = dir.join("download");
        std::fs::create_dir_all(&from).unwrap();
        let archive = from.join("game.7z");
        sevenz_rust2::compress_to_path(&src, &archive).unwrap();
        let folder = dir.join("out");
        import_into(&from, &folder).unwrap();
        let target = find_target(&folder).unwrap();
        assert!(target.ends_with("data.xp3"), "{target:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unpacks_a_zip_inside_a_zip() {
        let dir = std::env::temp_dir().join(format!("kofu-vn-nested-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let inner = dir.join("inner.zip");
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&inner).unwrap());
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("game/data.xp3", options).unwrap();
            zip.write_all(b"XP3").unwrap();
            zip.finish().unwrap();
        }
        let outer = dir.join("outer.zip");
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&outer).unwrap());
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("inner.zip", options).unwrap();
            zip.write_all(&std::fs::read(&inner).unwrap()).unwrap();
            zip.finish().unwrap();
        }
        let folder = dir.join("out");
        import_into(&outer, &folder).unwrap();
        assert!(find_target(&folder).unwrap().ends_with("data.xp3"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_archive_without_xp3_has_no_target() {
        let dir = std::env::temp_dir().join(format!("kofu-vn-noxp3-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("other.7z");
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("readme.txt"), b"hi").unwrap();
        sevenz_rust2::compress_to_path(&src, &archive).unwrap();
        let folder = dir.join("out");
        import_into(&archive, &folder).unwrap();
        assert!(find_target(&folder).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn groups_multi_part_archives() {
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // 7z split into .001, .002, .003 pieces: joined in order.
        let groups = archive_groups(&names(&["Game/game.7z.001", "Game/game.7z.002", "Game/game.7z.003"]));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].names, names(&["Game/game.7z.001", "Game/game.7z.002", "Game/game.7z.003"]));
        assert_eq!(groups[0].archive, "Game/game.7z");
        assert!(groups[0].join);
        // RAR parts: opened from part 1, not joined.
        let groups = archive_groups(&names(&["game.part10.rar", "game.part2.rar", "game.part1.rar"]));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].names, names(&["game.part1.rar", "game.part2.rar", "game.part10.rar"]));
        assert_eq!(groups[0].archive, "game.part1.rar");
        assert!(!groups[0].join);
        // Old RAR volumes: .rar then .r00, .r01.
        let groups = archive_groups(&names(&["game.r01", "game.rar", "game.r00"]));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].names, names(&["game.rar", "game.r00", "game.r01"]));
        assert_eq!(groups[0].archive, "game.rar");
        assert!(!groups[0].join);
        // Split zip: .z01, .z02 then .zip, joined in that order.
        let groups = archive_groups(&names(&["game.zip", "game.z01"]));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].names, names(&["game.z01", "game.zip"]));
        assert_eq!(groups[0].archive, "game.zip");
        assert!(groups[0].join);
        // A single archive stays a single file.
        let groups = archive_groups(&names(&["game.7z", "readme.txt"]));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].names, names(&["game.7z"]));
        assert!(!groups[0].join);
    }

    #[test]
    fn imports_a_split_7z_game() {
        let dir = std::env::temp_dir().join(format!("kofu-vn-split7z-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("src");
        std::fs::create_dir_all(src.join("ゲーム")).unwrap();
        std::fs::write(src.join("ゲーム/data.xp3"), b"XP3").unwrap();
        let archive = dir.join("game.7z");
        sevenz_rust2::compress_to_path(&src, &archive).unwrap();
        let bytes = std::fs::read(&archive).unwrap();
        let from = dir.join("download");
        std::fs::create_dir_all(&from).unwrap();
        let chunk = (bytes.len() / 2).max(1);
        for (i, part) in bytes.chunks(chunk).enumerate() {
            std::fs::write(from.join(format!("game.7z.{:03}", i + 1)), part).unwrap();
        }
        let folder = dir.join("out");
        import_into(&from, &folder).unwrap();
        let target = find_target(&folder).unwrap();
        assert!(target.ends_with("data.xp3"), "{target:?}");
        // The pieces and the joined file are removed.
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(!left.iter().any(|n| n.to_string_lossy().starts_with("game.7z")), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn imports_a_multipart_rar_game() {
        let dir = std::env::temp_dir().join(format!("kofu-vn-multirar-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let from = dir.join("download");
        std::fs::create_dir_all(&from).unwrap();
        let payload = vec![0x5au8; 24 * 1024];
        {
            let mut writer = rar_rs::ArchiveWriter::create_with(
                from.join("game.rar"),
                rar_rs::WriterOptions::new().volume_size(8 * 1024),
            )
            .unwrap();
            writer
                .add_bytes_with(
                    "ゲーム/data.xp3",
                    &payload,
                    rar_rs::EntryWriteOptions::new().compression_level(rar_rs::CompressionLevel::STORE),
                )
                .unwrap();
            writer.finish().unwrap();
        }
        let parts: Vec<_> = std::fs::read_dir(&from).unwrap().flatten().map(|e| e.path()).collect();
        assert!(parts.len() > 1, "expected several parts, got {parts:?}");
        let folder = dir.join("out");
        import_into(&from, &folder).unwrap();
        let target = find_target(&folder).unwrap();
        assert!(target.ends_with("data.xp3"), "{target:?}");
        // The volume parts are removed.
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(!left.iter().any(|n| n.to_string_lossy().contains(".part")), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unzips_and_finds_the_game() {
        let dir = std::env::temp_dir().join(format!("kofu-vn-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("game.zip");
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("ゲーム/data.xp3", options).unwrap();
            zip.write_all(b"XP3").unwrap();
            zip.start_file("ゲーム/readme.txt", options).unwrap();
            zip.write_all(b"hi").unwrap();
            zip.finish().unwrap();
        }
        let folder = dir.join("out");
        unzip(&archive, &folder).unwrap();
        let target = find_target(&folder).unwrap();
        assert!(target.ends_with("ゲーム/data.xp3"), "{target:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}


#[cfg(test)]
mod real_download {
    /// `KOFU_VN_IMPORT=<zip or folder> KOFU_VN_OUT=<folder> cargo test -- --ignored real_download`
    #[test]
    #[ignore]
    fn imports_a_real_download() {
        let from = std::path::PathBuf::from(std::env::var("KOFU_VN_IMPORT").unwrap());
        let out = std::path::PathBuf::from(std::env::var("KOFU_VN_OUT").unwrap());
        super::import_into(&from, &out).unwrap();
        let (target, engine) = super::find_game(&out).unwrap();
        if engine == super::Engine::Tyranoscript {
            super::keep_only(&out, &target).unwrap();
        }
        println!("{engine:?} {}", target.display());
    }
}
