//! Visual novels: the catalog and library (`jp_tv_core::visual_novels`) and,
//! on iOS, playing a game with the built-in engine for it: KiriKiri games
//! with KrKr2, NScripter games with ONScripter (both linked as static
//! libraries: see gen/apple/project.yml). TyranoScript games are web pages:
//! the player page shows them itself (see vn_tyrano.rs), on any platform.
//!
//! KrKr2 runs on a thread of its own (every engine call must come from one
//! thread) and advances one frame of game time per display frame;
//! ONScripter runs on its own thread inside its library, and a thread here
//! follows it. Either way the latest picture is kept for the page
//! (`vn_frame`) and the text on screen is reported as `vn-screen` events.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use jp_tv_core::extra::{CancelFlag, VnCandidate, VnProgress, VnQuery};
use jp_tv_core::visual_novels::{CatalogTitle, Engine, VisualNovels, VnEntry, VnTitle};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

pub struct VnState {
    library: VisualNovels,
    data_dir: PathBuf,
    engine: Mutex<Option<Running>>,
    /// Cancel flags of the downloads running now, by game id.
    download_cancels: Mutex<HashMap<String, CancelFlag>>,
}

impl VnState {
    pub fn new(data_dir: PathBuf) -> anyhow::Result<Self> {
        Ok(Self {
            library: VisualNovels::new(data_dir.join("vn"))?,
            data_dir,
            engine: Mutex::new(None),
            download_cancels: Mutex::new(HashMap::new()),
        })
    }

    pub fn library(&self) -> &VisualNovels {
        &self.library
    }

    /// A line in the games' log (`vn.log` in the app's data).
    pub fn log(&self, line: &str) {
        log(&self.data_dir, line);
    }
}

/// A line from the player page for the games' log (what a TyranoScript
/// game's page reports: it started, its errors).
#[tauri::command]
pub fn vn_log(state: tauri::State<'_, VnState>, line: String) {
    let line: String = line.chars().take(600).collect();
    state.log(&format!("page: {line}"));
}

/// Mark a download as cancellable. Remove it when the download ends.
fn register_download(state: &VnState, id: &str) -> CancelFlag {
    let flag: CancelFlag = Arc::new(AtomicBool::new(false));
    if let Ok(mut cancels) = state.download_cancels.lock() {
        cancels.insert(id.to_string(), flag.clone());
    }
    flag
}

fn unregister_download(state: &VnState, id: &str) {
    if let Ok(mut cancels) = state.download_cancels.lock() {
        cancels.remove(id);
    }
}

#[derive(Clone, Serialize)]
struct DownloadProgress {
    id: String,
    received: u64,
    total: Option<u64>,
}

#[tauri::command]
pub async fn vn_catalog(state: tauri::State<'_, VnState>) -> Result<Vec<CatalogTitle>, String> {
    let (mut titles, base_error) = match state.library.catalog().await {
        Ok(titles) => (titles, None),
        Err(err) => (Vec::new(), Some(format!("{err:#}"))),
    };
    // Catalogs from this build's extra sources (none in the public build):
    // Japanese visual novels to browse, each game listed once.
    let answers = futures_util::future::join_all(jp_tv_core::extra::vn_sources().iter().map(|source| {
        let source = source.clone();
        async move {
            let answer = source.catalog().await;
            (source, answer)
        }
    })).await;
    let mut errors = Vec::new();
    for (source, answer) in answers {
        match answer {
            Ok(mut found) => {
                for title in found.drain(..) {
                    if !titles.iter().any(|t| t.title.id == title.id) {
                        let engine = source.engine_of(&title.id);
                        titles.push(CatalogTitle { title, engine });
                    }
                }
            }
            Err(err) => errors.push(format!("{err:#}")),
        }
    }
    // Nothing came back (the public catalog failed and no extra one
    // answered): show what went wrong.
    if titles.is_empty() {
        if let Some(err) = errors.into_iter().next().or(base_error) {
            return Err(err);
        }
    }
    Ok(titles)
}

/// The genres games can be filtered by, and each of `ids`' genres.
#[derive(Serialize)]
pub struct VnGenres {
    all: Vec<String>,
    by_id: std::collections::HashMap<String, Vec<String>>,
}

#[tauri::command]
pub async fn vn_genres(state: tauri::State<'_, VnState>, ids: Vec<String>) -> Result<VnGenres, String> {
    let by_id = state.library.genres(&ids).await.map_err(|err| format!("{err:#}"))?;
    let all = jp_tv_core::visual_novels::GENRES.iter().map(|g| g.to_string()).collect();
    Ok(VnGenres { all, by_id })
}

#[tauri::command]
pub fn vn_library(state: tauri::State<'_, VnState>) -> Vec<VnEntry> {
    state.library.library()
}

/// Download a game (only the one asked for) into the library; progress comes
/// as `vn-download` events. On iOS the system downloads it (it goes on with
/// the phone locked or the app closed; see `background`).
#[tauri::command]
pub async fn vn_download(app: AppHandle, state: tauri::State<'_, VnState>, title: VnTitle) -> Result<VnEntry, String> {
    let cancel = register_download(&state, &title.id);
    let result = download_game(&app, &state, &title, &cancel).await;
    unregister_download(&state, &title.id);
    result
}

async fn download_game(app: &AppHandle, state: &VnState, title: &VnTitle, cancel: &CancelFlag) -> Result<VnEntry, String> {
    #[cfg(target_os = "ios")]
    {
        // Keep the phone awake (screen on, silent audio in the background)
        // until the download, join, unpack and install are all done.
        let _awake = background::keep_awake();
        let request = state.library.prepare_download(title).await.map_err(|err| format!("{err:#}"))?;
        let archive = match background::download(&title.id, &request, cancel).await {
            Ok(archive) => archive,
            Err(err) => {
                state.library.forget_pending(&title.id);
                let _ = std::fs::remove_file(&request.archive);
                return Err(err);
            }
        };
        let entry = state.library.finish_download(title, &archive).await.map_err(|err| format!("{err:#}"))?;
        let _ = app.emit("vn-library-changed", ());
        Ok(entry)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let id = title.id.clone();
        let result = state
            .library
            .download_cancellable(
                title,
                |received, total| {
                    let _ = app.emit("vn-download", DownloadProgress { id: id.clone(), received, total });
                },
                Some(cancel),
            )
            .await
            .map_err(|err| format!("{err:#}"));
        if result.is_err() {
            state.library.forget_pending(&title.id);
        }
        result
    }
}

/// Stop a running download (the page's Cancel button). The download command
/// then ends with "download cancelled".
#[tauri::command]
pub fn vn_cancel_download(state: tauri::State<'_, VnState>, id: String) -> Result<(), String> {
    if let Ok(cancels) = state.download_cancels.lock() {
        if let Some(flag) = cancels.get(&id) {
            flag.store(true, Ordering::Relaxed);
        }
    }
    #[cfg(target_os = "ios")]
    background::cancel(&id);
    let _ = &state;
    Ok(())
}

/// A game download source this build has (none in the public build): an
/// automatic torrent search. The page shows "Other sources" only when there
/// are any.
#[derive(Serialize)]
pub struct VnSourceInfo {
    id: String,
    name: String,
}

#[tauri::command]
pub fn vn_extra_sources() -> Vec<VnSourceInfo> {
    jp_tv_core::extra::vn_sources()
        .iter()
        .map(|source| VnSourceInfo { id: source.id().to_string(), name: source.name().to_string() })
        .collect()
}

#[derive(Serialize)]
pub struct VnExtraResults {
    found: Vec<VnCandidate>,
    /// Sources that failed (why), shown under the results.
    errors: Vec<String>,
}

/// Ask every extra source for `query`.
async fn search_sources(query: VnQuery) -> VnExtraResults {
    let sources: Vec<_> = jp_tv_core::extra::vn_sources().to_vec();
    let searches = sources.iter().map(|source| {
        let (source, query) = (source.clone(), query.clone());
        async move {
            let result = source.find(query).await;
            (source, result)
        }
    });
    let mut found = Vec::new();
    let mut errors = Vec::new();
    for (source, result) in futures_util::future::join_all(searches).await {
        match result {
            Ok(mut candidates) => found.append(&mut candidates),
            Err(err) => errors.push(format!("{}: {err:#}", source.name())),
        }
    }
    VnExtraResults { found, errors }
}

/// Look for a catalog game on this build's extra sources (torrents, sites),
/// by its VNDB id.
#[tauri::command]
pub async fn vn_extra_find(title: VnTitle) -> VnExtraResults {
    search_sources(VnQuery { id: title.id.clone(), title: title.title.clone() }).await
}

/// Search this build's extra sources by what the user typed, for any Japanese
/// visual novel (the games page's search box).
#[tauri::command]
pub async fn vn_extra_search(query: String) -> VnExtraResults {
    search_sources(VnQuery { id: String::new(), title: query }).await
}

/// Catalog entries from this build's extra sources that match the typed
/// search (poster cards for games not in the loaded catalog).
#[tauri::command]
pub async fn vn_extra_catalog_search(query: String) -> Result<Vec<CatalogTitle>, String> {
    let answers = futures_util::future::join_all(jp_tv_core::extra::vn_sources().iter().map(|source| {
        let source = source.clone();
        let query = query.clone();
        async move {
            let answer = source.search(query).await;
            (source, answer)
        }
    }))
    .await;
    let mut titles: Vec<CatalogTitle> = Vec::new();
    let mut errors = Vec::new();
    for (source, answer) in answers {
        match answer {
            Ok(mut found) => {
                for title in found.drain(..) {
                    if !titles.iter().any(|t| t.title.id == title.id) {
                        let engine = source.engine_of(&title.id);
                        titles.push(CatalogTitle { title, engine });
                    }
                }
            }
            Err(err) => errors.push(format!("{err:#}")),
        }
    }
    if titles.is_empty() {
        if let Some(err) = errors.into_iter().next() {
            return Err(err);
        }
    }
    Ok(titles)
}

/// An empty folder for one game download.
fn download_folder(state: &VnState) -> Result<PathBuf, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let into = state.data_dir.join("vn").join("downloads").join(format!("extra-{nanos:x}"));
    std::fs::create_dir_all(&into).map_err(|err| format!("{err:#}"))?;
    Ok(into)
}

/// Progress events for one game's download (`vn-download`).
fn download_progress(app: &AppHandle, id: &str) -> VnProgress {
    let app = app.clone();
    let id = id.to_string();
    Box::new(move |received: u64, total: Option<u64>| {
        let _ = app.emit("vn-download", DownloadProgress { id: id.clone(), received, total });
    })
}

/// Import a downloaded game (zip or folder) into the library, then clear the
/// download folder. The download runs in the app (keep it open until it ends).
async fn import_download(
    app: AppHandle,
    state: &VnState,
    title: &VnTitle,
    into: PathBuf,
    fetched: futures_util::future::BoxFuture<'static, anyhow::Result<PathBuf>>,
) -> Result<VnEntry, String> {
    let result = match fetched.await {
        Ok(path) => state.library.import(title, &path).await.map_err(|err| format!("{err:#}")),
        Err(err) => Err(format!("{err:#}")),
    };
    let _ = std::fs::remove_dir_all(&into);
    let _ = app.emit("vn-library-changed", ());
    result
}

/// Download one of the game's extra-source candidates into the library;
/// progress comes as `vn-download` events.
#[tauri::command]
pub async fn vn_extra_download(
    app: AppHandle,
    state: tauri::State<'_, VnState>,
    title: VnTitle,
    candidate: VnCandidate,
) -> Result<VnEntry, String> {
    // Keep the phone awake through the torrent download, join and unpack.
    #[cfg(target_os = "ios")]
    let _awake = background::keep_awake();
    let source = jp_tv_core::extra::vn_sources()
        .iter()
        .find(|source| source.id() == candidate.source)
        .cloned()
        .ok_or_else(|| "That source isn't in this build".to_string())?;
    let into = download_folder(&state)?;
    let progress = download_progress(&app, &title.id);
    let cancel = register_download(&state, &title.id);
    let fetched = source.fetch(candidate, into.clone(), progress, Some(cancel));
    let result = import_download(app, &state, &title, into, fetched).await;
    unregister_download(&state, &title.id);
    result
}

/// Check a torrent before download: does it hold a KiriKiri or NScripter
/// game (directly, or inside a zip, rar or 7z file)? Only the torrent's file
/// list is read; the game is not downloaded.
#[tauri::command]
pub async fn vn_check_torrent(link: String) -> Result<jp_tv_core::vn_probe::VnCheck, String> {
    jp_tv_core::vn_probe::check_torrent(&link).await.map_err(|err| format!("{err:#}"))
}

/// Download a game from a link the user pasted (a magnet link or an http(s)
/// link to a zip file) into the library; progress comes as `vn-download`
/// events. This works in every build.
#[tauri::command]
pub async fn vn_download_link(
    app: AppHandle,
    state: tauri::State<'_, VnState>,
    title: VnTitle,
    link: String,
) -> Result<VnEntry, String> {
    let link = link.trim().to_string();
    if link.is_empty() {
        return Err("Paste a magnet link or a zip link first".into());
    }
    // Keep the phone awake through the torrent download, join and unpack.
    #[cfg(target_os = "ios")]
    let _awake = background::keep_awake();
    let into = download_folder(&state)?;
    let progress = download_progress(&app, &title.id);
    let cancel = register_download(&state, &title.id);
    let into_for_fetch = into.clone();
    let fetched = Box::pin(async move {
        jp_tv_core::visual_novels::fetch_link_cancellable(&link, into_for_fetch, progress, Some(cancel)).await
    });
    let result = import_download(app, &state, &title, into, fetched).await;
    unregister_download(&state, &title.id);
    result
}

/// Downloads not finished yet (they may have gone on while the app was
/// closed): the page shows them in the library.
#[tauri::command]
pub fn vn_pending(state: tauri::State<'_, VnState>) -> Vec<VnTitle> {
    state.library.pending().into_iter().map(|p| p.title).collect()
}

/// At startup: reconnect to downloads that went on in the background, and
/// unpack those that finished while the app was closed.
pub fn setup(app: &AppHandle) {
    #[cfg(target_os = "ios")]
    background::setup(app.clone());
    let _ = app;
}

/// iOS: game downloads by the system's background session
/// (download_bridge.m): they go on with the phone locked, the app in the
/// background or closed, and the app is woken when one finishes.
#[cfg(target_os = "ios")]
mod background {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::{c_char, CStr, CString};
    use std::sync::OnceLock;
    use tauri::Manager;

    type Waiter = tokio::sync::oneshot::Sender<Result<PathBuf, String>>;

    static APP: OnceLock<AppHandle> = OnceLock::new();
    static WAITERS: OnceLock<Mutex<HashMap<String, Waiter>>> = OnceLock::new();

    unsafe extern "C" {
        fn kotoba_bg_setup(
            progress: extern "C" fn(*const c_char, i64, i64),
            done: extern "C" fn(*const c_char, *const c_char, *const c_char),
        );
        fn kotoba_bg_download(id: *const c_char, url: *const c_char, headers: *const c_char, destination: *const c_char);
        fn kotoba_bg_cancel(id: *const c_char);
        fn kotoba_keep_awake_start();
        fn kotoba_keep_awake_stop();
    }

    /// Stops the keep-awake when dropped (end of the download or cancel).
    pub struct KeepAwake;

    impl Drop for KeepAwake {
        fn drop(&mut self) {
            unsafe { kotoba_keep_awake_stop() };
        }
    }

    pub fn keep_awake() -> KeepAwake {
        unsafe { kotoba_keep_awake_start() };
        KeepAwake
    }

    fn waiters() -> &'static Mutex<HashMap<String, Waiter>> {
        WAITERS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn text(value: *const c_char) -> Option<String> {
        (!value.is_null()).then(|| unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned())
    }

    extern "C" fn on_progress(id: *const c_char, received: i64, total: i64) {
        if let (Some(app), Some(id)) = (APP.get(), text(id)) {
            let total = (total > 0).then_some(total as u64);
            let _ = app.emit("vn-download", DownloadProgress { id, received: received.max(0) as u64, total });
        }
    }

    extern "C" fn on_done(id: *const c_char, path: *const c_char, error: *const c_char) {
        let Some(id) = text(id) else { return };
        let outcome = match (text(path), text(error)) {
            (Some(path), None) => Ok(PathBuf::from(path)),
            (_, error) => Err(error.unwrap_or_else(|| "the download failed".into())),
        };
        // The page is waiting for it (the app was open): hand it over.
        let waiter = waiters().lock().ok().and_then(|mut w| w.remove(&id));
        let outcome = match waiter {
            Some(waiter) => match waiter.send(outcome) {
                Ok(()) => return,
                Err(outcome) => outcome,
            },
            None => outcome,
        };
        // Nobody waiting (it finished while the app was in the background or
        // closed): unpack it here.
        if let Some(app) = APP.get() {
            let app = app.clone();
            tauri::async_runtime::spawn(async move { finish(&app, &id, outcome).await });
        }
    }

    async fn finish(app: &AppHandle, id: &str, outcome: Result<PathBuf, String>) {
        // Download already done: stay awake while joining and unpacking.
        let _awake = keep_awake();
        let state = app.state::<VnState>();
        let Some(pending) = state.library.pending().into_iter().find(|p| p.title.id == id) else { return };
        match outcome {
            Ok(archive) => {
                if let Err(err) = state.library.finish_download(&pending.title, &archive).await {
                    log(&state.data_dir, &format!("download {}: {err:#}", pending.title.title));
                }
            }
            Err(err) => {
                state.library.forget_pending(id);
                log(&state.data_dir, &format!("download {}: {err}", pending.title.title));
            }
        }
        let _ = app.emit("vn-library-changed", ());
    }

    pub fn setup(app: AppHandle) {
        if APP.set(app.clone()).is_err() {
            return;
        }
        unsafe { kotoba_bg_setup(on_progress, on_done) };
        // Finished while the app was closed (the file is there): unpack.
        // Started more than two days ago and nothing came: give up on it.
        let state = app.state::<VnState>();
        for pending in state.library.pending() {
            if pending.archive.exists() {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let id = pending.title.id.clone();
                    finish(&app, &id, Ok(pending.archive)).await;
                });
            } else if jp_tv_core_now().saturating_sub(pending.started) > 2 * 24 * 3600 {
                state.library.forget_pending(&pending.title.id);
            }
        }
    }

    fn jp_tv_core_now() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default()
    }

    /// Hand a download to the system and wait for its file.
    pub async fn download(id: &str, request: &jp_tv_core::visual_novels::DownloadRequest, cancel: &AtomicBool) -> Result<PathBuf, String> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        waiters().lock().map_err(|_| "downloads lock")?.insert(id.to_string(), sender);
        let headers: String = request.headers.iter().map(|(name, value)| format!("{name}: {value}\n")).collect();
        let c = |text: &str| CString::new(text).unwrap_or_default();
        let (cid, url, headers, destination) = (c(id), c(&request.url), c(&headers), c(&request.archive.to_string_lossy()));
        unsafe { kotoba_bg_download(cid.as_ptr(), url.as_ptr(), headers.as_ptr(), destination.as_ptr()) };
        if cancel.load(Ordering::Relaxed) {
            cancel_task(id);
        }
        receiver.await.map_err(|_| "the download was lost".to_string())?
    }

    /// Cancel the system download with this id (if it is still running).
    pub fn cancel(id: &str) {
        cancel_task(id);
    }

    fn cancel_task(id: &str) {
        if let Ok(c) = CString::new(id) {
            unsafe { kotoba_bg_cancel(c.as_ptr()) };
        }
    }
}

#[tauri::command]
pub fn vn_remove(state: tauri::State<'_, VnState>, id: String) -> Result<(), String> {
    state.library.remove(&id).map_err(|err| format!("{err:#}"))
}

/// Start playing a library game (one at a time).
#[tauri::command]
pub async fn vn_play(app: AppHandle, state: tauri::State<'_, VnState>, id: String) -> Result<(), String> {
    let entry = state.library.library().into_iter().find(|e| e.title.id == id).ok_or("That game isn't in the library")?;
    let target = state.library.target_path(&entry);
    if entry.engine == Engine::Tyranoscript {
        // Played by the page (a frame showing the game: vn_tyrano.rs).
        if let Some(old) = state.engine.lock().map_err(|_| "engine lock")?.take() {
            old.stop();
        }
        return Ok(());
    }
    if entry.engine == Engine::Nscripter {
        if let Some(old) = state.engine.lock().map_err(|_| "engine lock")?.take() {
            old.stop();
        }
        let handle = match ons::start(app.clone(), target.clone()).await {
            Ok(handle) => handle,
            Err(err) => {
                log(&state.data_dir, &format!("play {} ({}): {err}", entry.title.title, target.display()));
                return Err(err);
            }
        };
        *state.engine.lock().map_err(|_| "engine lock")? = Some(Running::Nscripter(handle));
        return Ok(());
    }
    if target.is_file() {
        use std::io::Read;
        let mut head = [0u8; 16];
        let read = std::fs::File::open(&target)
            .and_then(|mut file| file.read(&mut head))
            .map_err(|err| format!("opening {}: {err}", target.display()))?;
        if jp_tv_core::visual_novels::xp3_head_state(&head[..read]) == Some(false) {
            return Err("This game's data.xp3 is encrypted. The app cannot open it.".into());
        }
    }
    let writable = state.data_dir.join("vn").join("engine");
    std::fs::create_dir_all(&writable).map_err(|err| err.to_string())?;
    if let Some(old) = state.engine.lock().map_err(|_| "engine lock")?.take() {
        old.stop();
    }
    let handle = match engine::start(app.clone(), target.clone(), writable).await {
        Ok(handle) => handle,
        Err(err) => {
            log(&state.data_dir, &format!("play {} ({}): {err}", entry.title.title, target.display()));
            return Err(err);
        }
    };
    *state.engine.lock().map_err(|_| "engine lock")? = Some(Running::Kirikiri(handle));
    Ok(())
}

/// The game's latest picture when it differs from `serial`: 16 bytes
/// (width, height as u32, serial as u64, little-endian) then RGBA rows;
/// empty when nothing new.
#[tauri::command]
pub fn vn_frame(state: tauri::State<'_, VnState>, serial: u64) -> tauri::ipc::Response {
    let frame = state.engine.lock().ok().and_then(|engine| engine.as_ref().map(|e| e.frame()));
    let mut out = Vec::new();
    if let Some(frame) = frame {
        if let Ok(frame) = frame.lock() {
            if frame.serial != serial && !frame.rgba.is_empty() {
                out.reserve(16 + frame.rgba.len());
                out.extend_from_slice(&frame.width.to_le_bytes());
                out.extend_from_slice(&frame.height.to_le_bytes());
                out.extend_from_slice(&frame.serial.to_le_bytes());
                out.extend_from_slice(&frame.rgba);
            }
        }
    }
    tauri::ipc::Response::new(out)
}

/// The pointer on the game (touch): `phase` "down", "move" or "up" at (x, y)
/// in game pixels; `click` on an "up" that never moved (a tap). `button`
/// "left" (one finger) or "right" (two fingers).
#[tauri::command]
pub fn vn_pointer(state: tauri::State<'_, VnState>, phase: String, x: i32, y: i32, button: Option<String>, click: Option<bool>) -> Result<(), String> {
    let params = serde_json::json!({ "phase": phase, "x": x, "y": y, "button": button.unwrap_or_else(|| "left".into()), "click": click.unwrap_or(false) });
    run(&state, "pointer", params, None)
}

/// Text typed on the phone's keyboard, into the game (a name, say).
#[tauri::command]
pub fn vn_type(state: tauri::State<'_, VnState>, text: String) -> Result<(), String> {
    for code in text.encode_utf16() {
        run(&state, "keypress", serde_json::json!({ "code": code }), None)?;
    }
    Ok(())
}

/// A key pressed and released: Windows key codes (8 Backspace, 13 Enter).
#[tauri::command]
pub fn vn_key(state: tauri::State<'_, VnState>, vk: u32) -> Result<(), String> {
    run(&state, "key", serde_json::json!({ "vk": vk, "down": true }), None)?;
    run(&state, "key", serde_json::json!({ "vk": vk, "down": false }), None)
}

/// An item of the game's own menu bar (KiriKiri games are Windows programs
/// with one: save, load, history, skip…), as the game labels it now.
#[derive(Serialize)]
pub struct MenuEntry {
    path: Vec<u32>,
    caption: String,
    enabled: bool,
    /// It opens more items (shown under it).
    group: bool,
}

/// The game's menu bar, two levels deep, without what it hides.
#[tauri::command]
pub async fn vn_menu(state: tauri::State<'_, VnState>) -> Result<Vec<MenuEntry>, String> {
    // NScripter games have no menu bar (their menu is the right click's).
    if state.engine.lock().map_err(|_| "engine lock")?.as_ref().is_some_and(|e| matches!(e, Running::Nscripter(_))) {
        return Ok(Vec::new());
    }
    // One line per item: path, caption, enabled, children (tab-separated).
    const SCRIPT: &str = r#"(typeof global.kag == "undefined" || kag.menu === void) ? "" : (function(){ var out = []; var top = kag.menu.children; for (var i = 0; i < top.count; i++) { var m = top[i]; if (!m.visible) continue; out.add(i + "\t" + m.caption + "\t" + (m.enabled ? 1 : 0) + "\t" + m.children.count); for (var j = 0; j < m.children.count; j++) { var c = m.children[j]; if (!c.visible) continue; out.add(i + "." + j + "\t" + c.caption + "\t" + (c.enabled ? 1 : 0) + "\t" + c.children.count); } } return out.join("\n"); })()"#;
    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
    run(&state, "eval", serde_json::json!({ "script": SCRIPT }), Some(reply_tx))?;
    let value = tauri::async_runtime::spawn_blocking(move || reply_rx.recv_timeout(std::time::Duration::from_secs(3)).ok().flatten())
        .await
        .map_err(|err| err.to_string())?
        .ok_or("The game didn't answer")?;
    let text = value.get("value").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let path = fields.next()?.split('.').map(|n| n.parse().ok()).collect::<Option<Vec<u32>>>()?;
            let caption = fields.next()?.to_string();
            let enabled = fields.next()? == "1";
            let group = fields.next()?.parse::<u32>().ok()? > 0;
            Some(MenuEntry { path, caption, enabled, group })
        })
        .collect())
}

/// Run an item of the game's menu bar (as if picked from it).
#[tauri::command]
pub fn vn_menu_click(state: tauri::State<'_, VnState>, path: Vec<u32>) -> Result<(), String> {
    let item: String = path.iter().map(|n| format!(".children[{n}]")).collect();
    run(&state, "eval", serde_json::json!({ "script": format!("kag.menu{item}.click()") }), None)
}

/// iPhone: while a game is open, its text fields may bring up the keyboard
/// without a tap of their own (keyboard_bridge.m); elsewhere iOS's rule stays.
#[tauri::command]
pub fn vn_keyboard_without_tap(allowed: bool) {
    #[cfg(target_os = "ios")]
    {
        unsafe extern "C" {
            fn kotoba_set_keyboard_without_tap(allowed: bool);
        }
        unsafe { kotoba_set_keyboard_without_tap(allowed) };
    }
    #[cfg(not(target_os = "ios"))]
    let _ = allowed;
}

/// A text field of the game focused (KAG's EditLayer) and what it holds, for
/// the keyboard.
#[allow(dead_code)]
#[derive(Clone, PartialEq, Default, Serialize)]
pub struct EditState {
    editing: bool,
    text: String,
}

/// Send a control command to the running game's engine thread.
fn run(state: &VnState, method: &str, params: serde_json::Value, reply: Option<std::sync::mpsc::Sender<Option<serde_json::Value>>>) -> Result<(), String> {
    let engine = state.engine.lock().map_err(|_| "engine lock")?;
    engine.as_ref().ok_or("No game is running")?.send(Command::Run(method.to_string(), params.to_string(), reply));
    Ok(())
}

#[tauri::command]
pub fn vn_stop(state: tauri::State<'_, VnState>) {
    if let Ok(mut engine) = state.engine.lock() {
        if let Some(handle) = engine.take() {
            handle.stop();
        }
    }
}

/// A line in `vn.log` (the app's data folder): why a game didn't play.
fn log(data_dir: &std::path::Path, line: &str) {
    use std::io::Write;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default();
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(data_dir.join("vn.log")) {
        let _ = writeln!(file, "{stamp} {line}");
    }
}

/// A request to the running game's engine thread.
#[allow(dead_code)]
pub enum Command {
    /// A control command (method, JSON params) and where its result goes.
    Run(String, String, Option<std::sync::mpsc::Sender<Option<serde_json::Value>>>),
    Stop,
}

/// The game playing now, and which engine plays it.
enum Running {
    Kirikiri(engine::Handle),
    Nscripter(ons::Handle),
}

impl Running {
    fn send(&self, command: Command) {
        match self {
            Running::Kirikiri(handle) => handle.send(command),
            Running::Nscripter(handle) => handle.send(command),
        }
    }
    fn stop(self) {
        match self {
            Running::Kirikiri(handle) => handle.stop(),
            Running::Nscripter(handle) => handle.stop(),
        }
    }
    fn frame(&self) -> Arc<Mutex<Frame>> {
        match self {
            Running::Kirikiri(handle) => handle.frame.clone(),
            Running::Nscripter(handle) => handle.frame.clone(),
        }
    }
}

/// The latest picture the engine presented.
#[derive(Default)]
pub struct Frame {
    width: u32,
    height: u32,
    serial: u64,
    rgba: Vec<u8>,
}

#[cfg(target_os = "ios")]
mod engine {
    use super::*;
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    unsafe extern "C" {
        fn krkr2_ios_prepare() -> *mut c_char;
        fn krkr2_ios_start(resources: *const c_char, writable: *const c_char, game: *const c_char) -> *mut c_char;
        fn krkr2_ios_command(method: *const c_char, params: *const c_char) -> *mut c_char;
        fn krkr2_ios_step(frames: c_int);
        fn krkr2_ios_frame(width: *mut u32, height: *mut u32, serial: *mut u64) -> *const c_void;
        fn krkr2_ios_live() -> c_int;
        fn krkr2_ios_error() -> *mut c_char;
        fn krkr2_ios_stop();
        fn krkr2_ios_abort();
        fn krkr2_ios_free(text: *mut c_char);
    }

    pub struct Handle {
        sender: mpsc::Sender<Command>,
        pub frame: Arc<Mutex<Frame>>,
        /// The game's run is over (the engine thread is free again).
        done: Arc<std::sync::atomic::AtomicBool>,
    }

    /// How long a game may take to start, and to close when asked.
    const START_WAIT: Duration = Duration::from_secs(20);
    const STOP_WAIT: Duration = Duration::from_secs(3);

    impl Handle {
        pub fn send(&self, command: Command) {
            let _ = self.sender.send(command);
        }
        /// Close the game; one stuck in a script loop is made to stop.
        pub fn stop(self) {
            let _ = self.sender.send(Command::Stop);
            let done = self.done.clone();
            std::thread::spawn(move || {
                std::thread::sleep(STOP_WAIT);
                if !done.load(std::sync::atomic::Ordering::SeqCst) {
                    unsafe { krkr2_ios_abort() };
                }
            });
        }
    }

    /// Text the engine owns, taken over (and freed).
    fn take(text: *mut c_char) -> Option<String> {
        if text.is_null() {
            return None;
        }
        let out = unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned();
        unsafe { krkr2_ios_free(text) };
        Some(out)
    }

    fn command(method: &str, params: &str) -> Option<serde_json::Value> {
        let method = CString::new(method).ok()?;
        let params = CString::new(params).ok()?;
        let reply = take(unsafe { krkr2_ios_command(method.as_ptr(), params.as_ptr()) })?;
        let value: serde_json::Value = serde_json::from_str(&reply).ok()?;
        value.get("result").cloned()
    }

    /// One game at a time, on one thread for the app's lifetime (the engine
    /// wants every call from the same thread): each job plays a game until it
    /// ends or is stopped, then the next one starts from a clean engine.
    struct Job {
        app: AppHandle,
        resources: PathBuf,
        writable: PathBuf,
        game: PathBuf,
        commands: mpsc::Receiver<Command>,
        frame: Arc<Mutex<Frame>>,
        ready: tokio::sync::oneshot::Sender<Result<(), String>>,
        done: Arc<std::sync::atomic::AtomicBool>,
    }

    static WORKER: std::sync::OnceLock<Mutex<mpsc::Sender<Job>>> = std::sync::OnceLock::new();
    /// SDL's video system was started (once, on the main thread).
    static PREPARED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    fn worker() -> Result<mpsc::Sender<Job>, String> {
        if let Some(sender) = WORKER.get() {
            return sender.lock().map(|s| s.clone()).map_err(|_| "engine lock".to_string());
        }
        let (sender, jobs) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("krkr2".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                for job in jobs {
                    run(job.app, job.resources, job.writable, job.game, job.commands, job.frame, job.ready);
                    job.done.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            })
            .map_err(|err| err.to_string())?;
        let _ = WORKER.set(Mutex::new(sender.clone()));
        Ok(sender)
    }

    pub async fn start(app: AppHandle, game: PathBuf, writable: PathBuf) -> Result<Handle, String> {
        // The engine's fonts and locale, bundled with the app (its krkr2/
        // folder, next to the executable on iOS).
        let resources = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("krkr2")))
            .filter(|dir| dir.exists())
            .ok_or("the engine's resources aren't in the app")?;
        // SDL's video system starts on the main thread (it touches UIKit).
        if !PREPARED.load(std::sync::atomic::Ordering::SeqCst) {
            let (prepared_tx, prepared_rx) = tokio::sync::oneshot::channel::<Option<String>>();
            app.run_on_main_thread(move || {
                let _ = prepared_tx.send(take(unsafe { krkr2_ios_prepare() }));
            })
            .map_err(|err| err.to_string())?;
            if let Some(error) = prepared_rx.await.map_err(|_| "the engine couldn't prepare".to_string())? {
                return Err(error);
            }
            PREPARED.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let frame = Arc::new(Mutex::new(Frame::default()));
        let (sender, commands) = mpsc::channel::<Command>();
        let (ready, mut ready_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        worker()?
            .send(Job { app, resources, writable, game, commands, frame: frame.clone(), ready, done: done.clone() })
            .map_err(|_| "the engine isn't running".to_string())?;
        let started = match tokio::time::timeout(START_WAIT, &mut ready_rx).await {
            Ok(answer) => answer,
            Err(_) => {
                // Stuck starting (a script loop): make it stop; it answers
                // with why.
                unsafe { krkr2_ios_abort() };
                ready_rx.await
            }
        };
        started.map_err(|_| "the engine stopped while starting".to_string())??;
        Ok(Handle { sender, frame, done })
    }

    fn run(
        app: AppHandle,
        resources: PathBuf,
        writable: PathBuf,
        game: PathBuf,
        commands: mpsc::Receiver<Command>,
        frame: Arc<Mutex<Frame>>,
        ready: tokio::sync::oneshot::Sender<Result<(), String>>,
    ) {
        let path = |p: &PathBuf| CString::new(p.to_string_lossy().as_bytes()).unwrap_or_default();
        // The app's data folder (writable is data/vn/engine), for vn.log.
        let data_dir = writable.parent().and_then(|d| d.parent()).map(PathBuf::from);
        let (resources, writable, game) = (path(&resources), path(&writable), path(&game));
        if let Some(error) = take(unsafe { krkr2_ios_start(resources.as_ptr(), writable.as_ptr(), game.as_ptr()) }) {
            let _ = ready.send(Err(error));
            return;
        }
        let _ = ready.send(Ok(()));
        let step = Duration::from_micros(16_667);
        let mut next = Instant::now();
        let mut last_serial = u64::MAX;
        let mut last_text = String::new();
        let mut last_edit = EditState::default();
        let mut tick = 0u64;
        'game: loop {
            while let Ok(request) = commands.try_recv() {
                match request {
                    Command::Run(method, params, reply) => {
                        let result = command(&method, &params);
                        if let Some(reply) = reply {
                            let _ = reply.send(result);
                        }
                    }
                    Command::Stop => {
                        // As when the player closes the game's window: KAG
                        // games keep their settings (language, text speed,
                        // read marks) by saving them then.
                        command(
                            "eval",
                            r#"{"script":"(typeof global.kag != \"undefined\" && typeof global.kag.saveSystemVariables != \"undefined\") ? (global.kag.saveSystemVariables(), 1) : 0"}"#,
                        );
                        break 'game;
                    }
                }
            }
            unsafe { krkr2_ios_step(1) };
            if unsafe { krkr2_ios_live() } == 0 {
                // The game quit (its own menu), or an error ended it: why.
                let error = take(unsafe { krkr2_ios_error() });
                if let (Some(error), Some(dir)) = (&error, &data_dir) {
                    super::log(dir, &format!("game ended: {error}"));
                }
                let _ = app.emit("vn-ended", error);
                break;
            }
            let (mut width, mut height, mut serial) = (0u32, 0u32, 0u64);
            let pixels = unsafe { krkr2_ios_frame(&mut width, &mut height, &mut serial) };
            if !pixels.is_null() && serial != last_serial {
                last_serial = serial;
                let bytes = unsafe { std::slice::from_raw_parts(pixels as *const u8, width as usize * height as usize * 4) };
                if let Ok(mut shared) = frame.lock() {
                    shared.width = width;
                    shared.height = height;
                    shared.serial = serial;
                    shared.rgba.clear();
                    shared.rgba.extend_from_slice(bytes);
                    // The game's picture is opaque, as a game window shows it:
                    // its alpha can be anything (0 after some blends), which
                    // the page's canvas would turn into see-through black.
                    for pixel in shared.rgba.chunks_exact_mut(4) {
                        pixel[3] = 255;
                    }
                }
            }
            // The text field and the text on screen, a few times a second.
            tick += 1;
            if tick % 6 == 0 {
                // A text field focused: "1" and its text, else "0".
                let edit = command(
                    "eval",
                    r#"{"script":"(typeof global.kag == \"undefined\" || kag.focusedLayer === null || !(kag.focusedLayer instanceof \"EditLayer\")) ? \"0\" : (\"1\" + kag.focusedLayer.text)"}"#,
                )
                .and_then(|v| v.get("value").and_then(|t| t.as_str()).map(str::to_string))
                .unwrap_or_default();
                let edit = match edit.strip_prefix('1') {
                    Some(text) => EditState { editing: true, text: text.to_string() },
                    None => EditState::default(),
                };
                if edit != last_edit {
                    last_edit = edit.clone();
                    let _ = app.emit("vn-edit", edit);
                }
                // The game's own text on screen (each character and its
                // box), for reading and looking up: sent when it changes.
                if let Some(glyphs) = command("screen_text", "{}").and_then(|v| v.get("glyphs").cloned()) {
                    let text = glyphs.to_string();
                    if text != last_text {
                        last_text = text;
                        let _ = app.emit("vn-screen", glyphs);
                    }
                }
            }
            next += step;
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else {
                next = now;
            }
        }
        unsafe { krkr2_ios_stop() };
    }

}

/// NScripter games: ONScripter (its library runs the game on a thread of its
/// own; a thread here follows it: frames, text, ending).
#[cfg(target_os = "ios")]
mod ons {
    use super::*;
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    use tauri::Manager;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    unsafe extern "C" {
        fn ons_embed_start(game: *const c_char, saves: *const c_char, font: *const c_char) -> *mut c_char;
        fn ons_embed_command(method: *const c_char, params: *const c_char) -> *mut c_char;
        fn ons_embed_frame(width: *mut u32, height: *mut u32, serial: *mut u64) -> *const c_void;
        fn ons_embed_live() -> c_int;
        fn ons_embed_error() -> *mut c_char;
        fn ons_embed_stop(wait_ms: c_int) -> c_int;
        fn ons_embed_free(text: *mut c_char);
    }

    /// How long a game may take to close (it saves first).
    const STOP_WAIT_MS: c_int = 3000;

    pub struct Handle {
        sender: mpsc::Sender<Command>,
        pub frame: Arc<Mutex<Frame>>,
    }

    impl Handle {
        pub fn send(&self, command: Command) {
            let _ = self.sender.send(command);
        }
        pub fn stop(self) {
            let _ = self.sender.send(Command::Stop);
        }
    }

    fn take(text: *mut c_char) -> Option<String> {
        if text.is_null() {
            return None;
        }
        let out = unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned();
        unsafe { ons_embed_free(text) };
        Some(out)
    }

    fn command(method: &str, params: &str) -> Option<serde_json::Value> {
        let method = CString::new(method).ok()?;
        let params = CString::new(params).ok()?;
        let reply = take(unsafe { ons_embed_command(method.as_ptr(), params.as_ptr()) })?;
        let value: serde_json::Value = serde_json::from_str(&reply).ok()?;
        value.get("result").cloned()
    }

    /// Start `game` (its folder; saves go there too, as on Windows).
    pub async fn start(app: AppHandle, game: PathBuf) -> Result<Handle, String> {
        // The font the game's text is drawn with (bundled with KrKr2's
        // resources; Windows games ask for MS Gothic and the like).
        let font = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("krkr2").join("NotoSansCJK-Regular.ttc")))
            .filter(|font| font.exists())
            .ok_or("the engine's font isn't in the app")?;
        let data_dir = app.path().app_data_dir().ok();
        let started = tauri::async_runtime::spawn_blocking(move || {
            // A game still closing (another one was just opened) ends first.
            if unsafe { ons_embed_live() } != 0 {
                unsafe { ons_embed_stop(STOP_WAIT_MS) };
            }
            let path = |p: &PathBuf| CString::new(p.to_string_lossy().as_bytes()).unwrap_or_default();
            let (game, font) = (path(&game), path(&font));
            match take(unsafe { ons_embed_start(game.as_ptr(), game.as_ptr(), font.as_ptr()) }) {
                Some(error) => Err(error),
                None => Ok(()),
            }
        })
        .await
        .map_err(|err| err.to_string())?;
        started?;
        let frame = Arc::new(Mutex::new(Frame::default()));
        let (sender, commands) = mpsc::channel::<Command>();
        let shared = frame.clone();
        std::thread::Builder::new()
            .name("onscripter".into())
            .spawn(move || follow(app, commands, shared, data_dir))
            .map_err(|err| err.to_string())?;
        Ok(Handle { sender, frame })
    }

    fn follow(app: AppHandle, commands: mpsc::Receiver<Command>, frame: Arc<Mutex<Frame>>, data_dir: Option<PathBuf>) {
        let step = Duration::from_micros(16_667);
        let mut next = Instant::now();
        let mut last_serial = u64::MAX;
        let mut last_text = String::new();
        let mut tick = 0u64;
        loop {
            loop {
                match commands.try_recv() {
                    Ok(Command::Run(method, params, reply)) => {
                        let result = command(&method, &params);
                        if let Some(reply) = reply {
                            let _ = reply.send(result);
                        }
                    }
                    Ok(Command::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                        unsafe { ons_embed_stop(STOP_WAIT_MS) };
                        return;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            if unsafe { ons_embed_live() } == 0 {
                // The game quit (its own menu), or an error ended it: why.
                let error = take(unsafe { ons_embed_error() });
                if let (Some(error), Some(dir)) = (&error, &data_dir) {
                    super::log(dir, &format!("game ended: {error}"));
                }
                let _ = app.emit("vn-ended", error);
                unsafe { ons_embed_stop(0) };
                return;
            }
            let (mut width, mut height, mut serial) = (0u32, 0u32, 0u64);
            let pixels = unsafe { ons_embed_frame(&mut width, &mut height, &mut serial) };
            if !pixels.is_null() && serial != last_serial {
                last_serial = serial;
                let bytes = unsafe { std::slice::from_raw_parts(pixels as *const u8, width as usize * height as usize * 4) };
                if let Ok(mut shared) = frame.lock() {
                    shared.width = width;
                    shared.height = height;
                    shared.serial = serial;
                    shared.rgba.clear();
                    shared.rgba.extend_from_slice(bytes);
                    for pixel in shared.rgba.chunks_exact_mut(4) {
                        pixel[3] = 255;
                    }
                }
            }
            tick += 1;
            if tick % 6 == 0 {
                if let Some(glyphs) = command("screen_text", "{}").and_then(|v| v.get("glyphs").cloned()) {
                    let text = glyphs.to_string();
                    if text != last_text {
                        last_text = text;
                        let _ = app.emit("vn-screen", glyphs);
                    }
                }
            }
            next += step;
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else {
                next = now;
            }
        }
    }
}

#[cfg(not(target_os = "ios"))]
mod ons {
    use super::*;

    pub struct Handle {
        pub frame: Arc<Mutex<Frame>>,
    }

    impl Handle {
        pub fn send(&self, _command: Command) {}
        pub fn stop(self) {}
    }

    pub async fn start(_app: AppHandle, _game: PathBuf) -> Result<Handle, String> {
        Err("Playing visual novels works on iPhone and iPad for now".into())
    }
}

#[cfg(not(target_os = "ios"))]
mod engine {
    use super::*;

    pub struct Handle {
        pub frame: Arc<Mutex<Frame>>,
    }

    impl Handle {
        pub fn send(&self, _command: Command) {}
        pub fn stop(self) {}
    }

    pub async fn start(_app: AppHandle, _game: PathBuf, _writable: PathBuf) -> Result<Handle, String> {
        Err("Playing visual novels works on iPhone and iPad for now".into())
    }
}
