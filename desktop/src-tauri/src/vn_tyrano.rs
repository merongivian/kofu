//! TyranoScript games: web pages (HTML, JavaScript, the game's pictures and
//! sounds), played in the app's own web view. The player page shows the
//! game in a frame from the `vngame://` scheme, which serves a library
//! game's files: `vngame://<game id>/index.html` (on Windows and Android,
//! where custom schemes are served over http, `http://vngame.localhost/<game
//! id>/index.html`). Each game is a site of its own, so its saves (the
//! browser storage TyranoScript keeps them in) stay apart from other games'.
//!
//! The game's index.html gets a small script of the app's (vn_tyrano.js):
//! it reports the text on screen and taps on it to the player, which looks
//! the words up as for the other engines.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use jp_tv_core::visual_novels::Engine;
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{Manager, Runtime, UriSchemeContext, UriSchemeResponder};

use crate::vn::VnState;

pub const SCHEME: &str = "vngame";

/// The script added to the game's page.
const HELPER: &str = include_str!("vn_tyrano.js");

/// Bytes served for a range that gives no end (audio and video ask so).
const OPEN_RANGE: u64 = 4 << 20;

/// Each game's folder by its id (as in its address), found once.
fn roots() -> &'static Mutex<HashMap<String, PathBuf>> {
    static ROOTS: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();
    ROOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Serve a request of the game's page (on a thread of its own: files are
/// read from disk).
pub fn protocol<R: Runtime>(ctx: UriSchemeContext<'_, R>, request: Request<Vec<u8>>, responder: UriSchemeResponder) {
    let app = ctx.app_handle().clone();
    std::thread::spawn(move || {
        let response = serve(&app, &request).unwrap_or_else(|(status, message)| {
            // What the game asked for and didn't get, in the games' log.
            if let Some(state) = app.try_state::<VnState>() {
                state.log(&format!("tyrano: {} {} ({message})", status.as_u16(), request.uri()));
            }
            Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .body(message.into_bytes())
                .expect("a plain response")
        });
        responder.respond(response);
    });
}

type Failure = (StatusCode, String);

fn serve<R: Runtime>(app: &tauri::AppHandle<R>, request: &Request<Vec<u8>>) -> Result<Response<Vec<u8>>, Failure> {
    let uri = request.uri();
    let host = uri.host().unwrap_or("");
    let raw_path = uri.path();
    // vngame://<id>/<path>, or http://vngame.localhost/<id>/<path>.
    let (id, path) = if host.is_empty() || host == "localhost" || host.starts_with(&format!("{SCHEME}.")) {
        let rest = raw_path.trim_start_matches('/');
        match rest.split_once('/') {
            Some((id, path)) => (id.to_string(), path.to_string()),
            None => (rest.to_string(), String::new()),
        }
    } else {
        (host.to_string(), raw_path.trim_start_matches('/').to_string())
    };
    let root = game_root(app, &id).ok_or((StatusCode::NOT_FOUND, format!("no game {id}")))?;
    let decoded = urlencoding::decode(&path).map(|p| p.into_owned()).unwrap_or(path);
    let relative = if decoded.is_empty() || decoded.ends_with('/') { format!("{decoded}index.html") } else { decoded };
    let relative = PathBuf::from(relative);
    if relative.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err((StatusCode::FORBIDDEN, "outside the game".into()));
    }
    let file = find_file(&root, &relative)
        .or_else(|| other_format(&root, &relative))
        .ok_or((StatusCode::NOT_FOUND, format!("no file {}", relative.display())))?;
    let kind = content_type(&file);

    // The game's page: with the app's script, first thing in it.
    if relative == Path::new("index.html") {
        if let Some(state) = app.try_state::<VnState>() {
            state.log(&format!("tyrano: page {}", file.display()));
        }
        let page = std::fs::read(&file).map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
        let page = String::from_utf8_lossy(&page).into_owned();
        let script = format!("<script>{HELPER}</script>");
        let at = page.find("<head>").map(|i| i + "<head>".len()).or_else(|| page.find("<head ").and_then(|i| page[i..].find('>').map(|j| i + j + 1)));
        let page = match at {
            Some(at) => format!("{}{script}{}", &page[..at], &page[at..]),
            None => format!("{script}{page}"),
        };
        return Ok(Response::builder()
            .header(header::CONTENT_TYPE, kind)
            .header(header::CACHE_CONTROL, "no-store")
            .body(page.into_bytes())
            .expect("a page"));
    }

    // The game's settings: saves in the web view's storage (a Windows
    // release may keep them in files, which only its Electron player can).
    if relative.to_string_lossy().to_lowercase() == "data/system/config.tjs" {
        let text = std::fs::read(&file).map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
        let text = web_saves(&String::from_utf8_lossy(&text));
        return Ok(Response::builder().header(header::CONTENT_TYPE, kind).body(text.into_bytes()).expect("settings"));
    }

    let mut handle = std::fs::File::open(&file).map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    let size = handle.metadata().map(|m| m.len()).unwrap_or(0);
    let range = request.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).and_then(|v| parse_range(v, size));
    match range {
        Some((start, end)) => {
            let mut bytes = vec![0u8; (end - start + 1) as usize];
            handle.seek(SeekFrom::Start(start)).and_then(|_| handle.read_exact(&mut bytes)).map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
            Ok(Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_TYPE, kind)
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"))
                .header(header::CONTENT_LENGTH, bytes.len().to_string())
                .body(bytes)
                .expect("a part"))
        }
        None => {
            let mut bytes = Vec::with_capacity(size as usize);
            handle.read_to_end(&mut bytes).map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
            Ok(Response::builder()
                .header(header::CONTENT_TYPE, kind)
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_LENGTH, bytes.len().to_string())
                .body(bytes)
                .expect("a file"))
        }
    }
}

/// A game's Config.tjs with its saves in browser storage.
fn web_saves(config: &str) -> String {
    config
        .lines()
        .map(|line| {
            let key = line.trim_start().trim_start_matches(';').trim_start();
            if key.starts_with("configSave=") || key.starts_with("configSave =") {
                ";configSave=webstorage"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The folder of the library's TyranoScript game with this id (as its
/// address writes it: letters and digits, any case).
fn game_root<R: Runtime>(app: &tauri::AppHandle<R>, id: &str) -> Option<PathBuf> {
    let id = id.to_lowercase();
    if let Some(root) = roots().lock().ok()?.get(&id).filter(|root| root.is_dir()) {
        return Some(root.clone());
    }
    let state = app.try_state::<VnState>()?;
    let entry = state.library().library().into_iter().find(|e| e.engine == Engine::Tyranoscript && address_id(&e.title.id) == id)?;
    let root = state.library().target_path(&entry);
    roots().lock().ok()?.insert(id, root.clone());
    Some(root)
}

/// A game's id as its address has it.
pub fn address_id(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase()
}

/// The file at `relative` in `root`; names that differ only in case match
/// too (games made on Windows don't always write a file's name as it is).
fn find_file(root: &Path, relative: &Path) -> Option<PathBuf> {
    let exact = root.join(relative);
    if exact.is_file() {
        return Some(exact);
    }
    let mut dir = root.to_path_buf();
    for part in relative.components() {
        let name = part.as_os_str().to_string_lossy().to_lowercase();
        let direct = dir.join(part);
        if direct.exists() {
            dir = direct;
            continue;
        }
        let found = std::fs::read_dir(&dir).ok()?.flatten().find(|item| item.file_name().to_string_lossy().to_lowercase() == name)?;
        dir = found.path();
    }
    dir.is_file().then_some(dir)
}

/// The game's sound in another format, for one it doesn't have: on iPhones
/// (Safari's engine) Tyrano asks for each `.ogg` as `.m4a`, and most games
/// only come with the `.ogg`.
fn other_format(root: &Path, relative: &Path) -> Option<PathBuf> {
    let extension = relative.extension()?.to_str()?.to_lowercase();
    if extension != "m4a" {
        return None;
    }
    ["ogg", "mp3"].iter().find_map(|other| find_file(root, &relative.with_extension(other)))
}

/// `bytes=start-end` (or `start-`, or `-last`) as an inclusive range.
fn parse_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let spec = value.strip_prefix("bytes=")?.split(',').next()?.trim();
    let (start, end) = spec.split_once('-')?;
    if size == 0 {
        return None;
    }
    let (start, end) = if start.is_empty() {
        let last: u64 = end.parse().ok()?;
        (size.saturating_sub(last), size - 1)
    } else {
        let start: u64 = start.parse().ok()?;
        let end = if end.is_empty() { (start + OPEN_RANGE - 1).min(size - 1) } else { end.parse::<u64>().ok()?.min(size - 1) };
        (start, end)
    };
    (start <= end && start < size).then_some((start, end))
}

fn content_type(path: &Path) -> &'static str {
    let extension = path.extension().and_then(|e| e.to_str()).map(str::to_lowercase).unwrap_or_default();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "ks" | "tjs" | "txt" | "csv" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "ogg" | "oga" => "audio/ogg",
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "wav" => "audio/wav",
        "opus" => "audio/ogg",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ranges() {
        assert_eq!(parse_range("bytes=0-1", 10), Some((0, 1)));
        assert_eq!(parse_range("bytes=5-", 10), Some((5, 9)));
        assert_eq!(parse_range("bytes=-3", 10), Some((7, 9)));
        assert_eq!(parse_range("bytes=0-99", 10), Some((0, 9)));
        assert_eq!(parse_range("bytes=12-", 10), None);
    }

    #[test]
    fn saves_in_web_storage() {
        let config = ";projectID=ktnit\r\n;configSave=file\r\n;configSaveOverwrite=false";
        let out = web_saves(config);
        assert!(out.contains(";configSave=webstorage"), "{out}");
        assert!(out.contains(";configSaveOverwrite=false"), "{out}");
        assert!(!out.contains("=file"), "{out}");
    }

    #[test]
    fn finds_files_in_any_case() {
        let dir = std::env::temp_dir().join(format!("kofu-tyrano-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data/BgImage")).unwrap();
        std::fs::write(dir.join("data/BgImage/Room.JPG"), b"x").unwrap();
        assert!(find_file(&dir, Path::new("data/bgimage/room.jpg")).is_some());
        assert!(find_file(&dir, Path::new("data/bgimage/none.jpg")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plays_the_ogg_for_a_missing_m4a() {
        let dir = std::env::temp_dir().join(format!("kofu-tyrano-sound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data/sound")).unwrap();
        std::fs::write(dir.join("data/sound/voice.ogg"), b"x").unwrap();
        assert_eq!(other_format(&dir, Path::new("data/sound/voice.m4a")), Some(dir.join("data/sound/voice.ogg")));
        assert_eq!(other_format(&dir, Path::new("data/sound/none.m4a")), None);
        assert_eq!(other_format(&dir, Path::new("data/sound/voice.png")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
