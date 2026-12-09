//! EXPERIMENTAL: streaming sites (Netflix) inside a Kotoba window, macOS only.
//!
//! Tested on macOS: Netflix plays in a Kotoba window (WebKit with FairPlay),
//! its Japanese subtitles can be read through its player API, and the video
//! frame can be copied from the page; the audio can't (silent to the page),
//! so cards from here have no audio yet. Windows (WebView2) is uncertain and
//! Linux (WebKitGTK) can't play DRM video, so it's offered on macOS only.
//!
//! The window: opened from the sidebar ("Netflix") or a show's "Watch on
//! Netflix"; one at a time (opening again brings it forward); login kept by
//! WebKit between sessions. Once a page has loaded, Kotoba's subtitle overlay
//! (desktop/src/overlay, built by `npm run build:overlay`) is added to it:
//! Japanese subtitles with lookups, furigana, second subtitles, timing and
//! mining. Scripts added *while* the page loads broke Netflix playback, so
//! nothing is injected before that. The page reaches Kotoba only through the
//! `kotoba-web` plugin below, granted to this window and these sites only
//! (capabilities/web-window.json).
//!
//! To remove it: delete this file, web_audio.rs (Netflix audio), Info.plist
//! (its audio permission text) and capabilities/web-window.json; in
//! Cargo.toml the macOS `flexaudio` dependency; in lib.rs the
//! `mod web_window;`, `mod web_audio;`, `web_window::setup(app);`,
//! `.plugin(web_window::plugin())` lines and the `web_window::…` commands in
//! the invoke handler; the `kotoba-web` plugin in build.rs; on the frontend
//! the Netflix sidebar entry and "Watch on Netflix" button (App.tsx, marked
//! EXPERIMENTAL) and overlay/sites/netflix.ts with its line in
//! overlay/sites/index.ts. The overlay itself is shared with the browser
//! extension: keep it.
//!
//! Development: `KOTOBA_OPEN_URL=https://www.netflix.com/browse npm run tauri dev`
//! also opens the window at start.

use tauri::plugin::{Builder as PluginBuilder, TauriPlugin};
use tauri::webview::PageLoadEvent;
use tauri::{App, AppHandle, Manager, Runtime, State, Url, WebviewUrl, WebviewWindowBuilder};

use super::{AppState, CapturedFile, Cue, LineSelection, LookupResult, MineOutcome};

/// The streaming window (capabilities/web-window.json grants it the plugin).
const LABEL: &str = "streaming";

/// Sites the window may open (and the overlay knows): Netflix.
const HOSTS: &[&str] = &["netflix.com"];

/// Present as Safari (the same engine): sites refuse browsers they don't know.
const SAFARI: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 \
                      (KHTML, like Gecko) Version/26.5 Safari/605.1.15";

/// TMDB's ids for Netflix in its "where to watch" lists (with and without ads).
const NETFLIX_PROVIDERS: &[u64] = &[8, 1796];

/// Added before the page's own scripts: the window says it can't play Dolby
/// Vision or HDR, so Netflix streams regular (SDR) video. Copied frames of
/// Dolby Vision come out green and magenta, HDR ones washed out, so cards'
/// screenshots need SDR. Netflix decides this when it starts, which is why
/// it can't wait for the overlay. Only answers capability questions; the
/// heavier test script that broke playback did much more.
const SDR_ONLY: &str = r#"(() => {
  if (window.__kotobaNoDV) return;
  window.__kotobaNoDV = true;
  const DV = /\b(dvh1|dvhe|dva1|dvav|dav1)\b/i;
  // Which video formats the page uses (the overlay logs them).
  window.__kotobaCodecs = [];
  const note = (what) => { window.__kotobaCodecs.push(what); if (window.__kotobaCodecs.length > 30) window.__kotobaCodecs.shift(); };
  try {
    const add = MediaSource.prototype.addSourceBuffer;
    MediaSource.prototype.addSourceBuffer = function (type) { note("add " + type); return add.call(this, type); };
    const change = SourceBuffer.prototype.changeType;
    if (change) SourceBuffer.prototype.changeType = function (type) { note("change " + type); return change.call(this, type); };
  } catch (e) {}
  const HDR = /dynamic-range:\s*high|video-dynamic-range:\s*high/i;
  try {
    const isTypeSupported = MediaSource.isTypeSupported.bind(MediaSource);
    MediaSource.isTypeSupported = (type) => !DV.test(type) && isTypeSupported(type);
  } catch (e) {}
  try {
    const canPlayType = HTMLMediaElement.prototype.canPlayType;
    HTMLMediaElement.prototype.canPlayType = function (type) {
      return DV.test(type) ? "" : canPlayType.call(this, type);
    };
  } catch (e) {}
  try {
    const caps = navigator.mediaCapabilities;
    const decodingInfo = caps.decodingInfo.bind(caps);
    caps.decodingInfo = (config) => {
      const video = (config && config.video) || {};
      const hdr = DV.test(video.contentType || "") || video.hdrMetadataType ||
        (video.transferFunction && video.transferFunction !== "srgb");
      return hdr ? Promise.resolve({ supported: false, smooth: false, powerEfficient: false }) : decodingInfo(config);
    };
  } catch (e) {}
  try {
    const matchMedia = window.matchMedia.bind(window);
    window.matchMedia = (query) => (HDR.test(query) ? matchMedia("(max-width: 0px) and (min-width: 1px)") : matchMedia(query));
  } catch (e) {}
})();"#;

/// Only macOS plays these sites' copy-protected video in an app window.
fn supported() -> bool {
    cfg!(target_os = "macos")
}

/// At start, with `KOTOBA_OPEN_URL` set (development): open the window.
pub fn setup(app: &App) {
    let Some(url) = std::env::var("KOTOBA_OPEN_URL").ok().and_then(|u| u.parse::<Url>().ok()) else { return };
    if let Err(err) = open_window(app.handle(), url) {
        eprintln!("streaming window: {err}");
    }
}

fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| HOSTS.iter().any(|allowed| host == *allowed || host.ends_with(&format!(".{allowed}"))))
}

/// Open `url` in the streaming window: create it, or reuse and bring it forward.
fn open_window<R: Runtime>(app: &AppHandle<R>, url: Url) -> Result<(), String> {
    if !allowed(&url) {
        return Err(format!("{url} isn't a supported streaming site"));
    }
    if let Some(window) = app.get_webview_window(LABEL) {
        window.navigate(url).map_err(|err| err.to_string())?;
        #[cfg(desktop)]
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }
    WebviewWindowBuilder::new(app, LABEL, WebviewUrl::External(url))
        .title("Kotoba · Netflix")
        .inner_size(1280.0, 800.0)
        .user_agent(SAFARI)
        .initialization_script(SDR_ONLY)
        // After each page load: the overlay, which waits for a video itself.
        .on_page_load(|webview, payload| {
            if payload.event() == PageLoadEvent::Finished {
                match overlay_script() {
                    Ok(script) => {
                        let _ = webview.eval(&format!(
                            "if (!window.KotobaOverlay) {{ {script}\n }} KotobaOverlay.prepare(); \
                             setTimeout(() => console.log('Kotoba overlay:', KotobaOverlay.mount()), 1500);"
                        ));
                    }
                    Err(err) => eprintln!("streaming window: {err}"),
                }
            }
        })
        .build()
        .map_err(|err| err.to_string())?;
    // The page can't hear Netflix's sound: record it outside (web_audio.rs).
    #[cfg(target_os = "macos")]
    {
        let app = app.clone();
        super::web_audio::recorder().start(move || app.get_webview_window(LABEL).is_some());
    }
    Ok(())
}

/// The built overlay bundle (development builds read it from disk).
fn overlay_script() -> Result<String, String> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/overlay-dist/kotoba-overlay.js");
    std::fs::read_to_string(path).map_err(|err| format!("{path}: {err} (run `npm run build:overlay`)"))
}

// ------------------------------------------- commands for the app ---

/// Whether the Netflix entry and buttons should show (macOS only).
#[tauri::command]
pub fn streaming_supported() -> bool {
    supported()
}

/// Open Netflix (its home page, or `url` on it) in the streaming window.
#[tauri::command]
pub fn streaming_open(app: AppHandle, url: Option<String>) -> Result<(), String> {
    if !supported() {
        return Err("Netflix in Kotoba needs macOS".into());
    }
    let url = url.unwrap_or_else(|| "https://www.netflix.com/browse".into());
    open_window(&app, url.parse().map_err(|_| format!("bad address: {url}"))?)
}

/// Where a catalog title is on Netflix, when it is in this country.
#[derive(serde::Serialize)]
pub struct NetflixLink {
    /// The title's Netflix id (netflix.com/title/<id>), from Wikidata; None
    /// when Wikidata doesn't know it (then its search is the way in).
    id: Option<String>,
}

/// Is this catalog title on Netflix in `country` (two-letter code), and
/// where? Availability from TMDB's "where to watch" data, the title's
/// Netflix id from Wikidata (open data, nothing scraped). None when not on
/// Netflix there, or unknown.
#[tauri::command]
pub async fn streaming_netflix(
    state: State<'_, AppState>,
    ty: String,
    id: String,
    country: String,
) -> Result<Option<NetflixLink>, String> {
    if !supported() {
        return Ok(None);
    }
    let providers = state.japan.providers(&ty, &id, &country).await;
    if !providers.iter().any(|p| NETFLIX_PROVIDERS.contains(p)) {
        return Ok(None);
    }
    Ok(Some(NetflixLink { id: state.japan.netflix_id(&ty, &id).await }))
}

// ------------------------------------------- commands for the page ---

/// The `kotoba-web` plugin: what the overlay on a streaming page calls
/// (`plugin:kotoba-web|lookup` …). Each is a thin wrapper over the app's own.
pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
    PluginBuilder::new("kotoba-web")
        .invoke_handler(tauri::generate_handler![
            lookup,
            furigana,
            parse_subtitles,
            mine,
            languages,
            translate,
            show_kotoba,
            coverage,
            log
        ])
        .build()
}

#[tauri::command]
async fn lookup(state: State<'_, AppState>, text: String) -> Result<LookupResult, String> {
    super::dictionary_lookup(state, text).await
}

#[tauri::command]
async fn furigana(
    state: State<'_, AppState>,
    lines: Vec<String>,
) -> Result<Vec<Vec<jp_tv_core::furigana::Part>>, String> {
    super::subtitle_furigana(state, lines).await
}

#[tauri::command]
fn parse_subtitles(content: String) -> Vec<Cue> {
    super::subtitles_parse(content)
}

#[tauri::command]
async fn mine<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    line: LineSelection,
    image: Option<CapturedFile>,
    audio: Option<CapturedFile>,
    title: Option<String>,
    played: Option<Played>,
) -> Result<MineOutcome, String> {
    // No sound from the page: cut it from Kotoba's own recording.
    let mut audio_problem = None;
    let audio = match (audio, played.filter(|p| p.to > p.from).ok_or("the line didn't play (mine it after it plays)")) {
        (Some(audio), _) => Some(audio),
        (None, Ok(played)) => match recorded(&played) {
            Ok(file) => Some(file),
            Err(err) => {
                audio_problem = Some(err);
                None
            }
        },
        (None, Err(problem)) => {
            audio_problem = Some(problem.to_string());
            None
        }
    };
    if let Some(problem) = &audio_problem {
        eprintln!("netflix audio: card without audio: {problem}");
    }
    let mut outcome = super::mine_captured_line(&app, &state, line, image, audio, title).await?;
    if let Some(problem) = audio_problem {
        outcome.warnings.push(format!("no audio: {problem}"));
    }
    Ok(outcome)
}

/// When the mined line played, in wall-clock milliseconds (Date.now()).
#[derive(serde::Deserialize)]
struct Played {
    from: f64,
    to: f64,
}

#[cfg(target_os = "macos")]
fn recorded(played: &Played) -> Result<CapturedFile, String> {
    use base64::Engine;
    // A little before and after, as player cards have.
    let wav = super::web_audio::recorder().clip(played.from - 150.0, played.to + 250.0)?;
    Ok(CapturedFile { base64: base64::engine::general_purpose::STANDARD.encode(wav), extension: "wav".into() })
}

#[cfg(not(target_os = "macos"))]
fn recorded(_played: &Played) -> Result<CapturedFile, String> {
    Err("needs macOS".into())
}

/// Languages second subtitles can be in (as the player's menu lists them).
#[tauri::command]
fn languages() -> Vec<jp_tv_core::secondary::Language> {
    super::secondary_languages()
}

/// Machine-translate subtitle lines (Google, else DeepL with a key), when no
/// real second subtitles exist; off when machine translation is off in Settings.
#[tauri::command]
async fn translate(state: State<'_, AppState>, lines: Vec<String>, language: String) -> Result<Vec<String>, String> {
    let settings = state.settings.read().await.clone();
    if !settings.machine_translation {
        return Err("Machine translation is off in Settings".into());
    }
    let language = jp_tv_core::secondary::language(&language).ok_or("unknown language")?;
    let deepl_key = settings.deepl_api_key.as_deref().filter(|key| !key.trim().is_empty());
    state
        .translator
        .translate(&lines, language.code, deepl_key, language.deepl)
        .await
        .map(|(translated, _service)| translated)
        .map_err(|err| format!("{err:#}"))
}

/// The overlay's ⌂ button: bring Kotoba's main window forward.
#[tauri::command]
fn show_kotoba<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    let window = app.get_webview_window("main").ok_or("Kotoba's window isn't open")?;
    #[cfg(desktop)]
    let _ = window.unminimize();
    window.show().map_err(|err| err.to_string())?;
    window.set_focus().map_err(|err| err.to_string())
}

/// Which kinds of dictionaries are on (the popup says what's missing).
#[tauri::command]
fn coverage(state: State<'_, AppState>) -> super::Coverage {
    super::coverage(&state)
}

/// A diagnostic line from the overlay (screenshot decisions and the like).
#[tauri::command]
fn log(text: String) {
    eprintln!("overlay: {}", text.chars().take(800).collect::<String>());
}
