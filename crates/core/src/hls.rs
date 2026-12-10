//! In-app playback: turn any source (torrent stream, direct URL, local file)
//! into H.264/AAC HLS that every webview can play, so subtitles can be drawn
//! as real, hoverable HTML text on top of the video.
//!
//! Seeking model (same idea as Jellyfin): the playlist lists every 4-second
//! segment of the episode up front. ffmpeg encodes from wherever the player
//! asks, forcing a keyframe exactly every 4 seconds, so segments from
//! different ffmpeg runs line up and stay cached. A request far outside the
//! running job's range restarts ffmpeg at that segment.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use axum::extract::{Path as UrlPath, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde::Serialize;
use crate::ffrun::{self, Child};
use tokio::sync::{Mutex, OnceCell, RwLock};

use crate::media::{self, Encoder, MediaInfo};
use crate::subtitles::{self, Cue};

pub const SEGMENT_SECS: f64 = 4.0;
/// How far past the encoder's progress a request may be before restarting
/// ffmpeg there instead of waiting.
const LOOKAHEAD_SEGMENTS: usize = 3;
const SEGMENT_WAIT: Duration = Duration::from_secs(120);
/// ffmpeg encodes at full speed until this far ahead of the player, then is
/// stopped, and a new one starts where it left off once the player gets
/// within `RESUME_AHEAD`. (Pausing it with SIGSTOP instead broke macOS's
/// hardware encoder: on resume VideoToolbox failed with -17691 and ffmpeg
/// quit.) ffmpeg's own `-readrate` limiter was dropped: in ffmpeg 9 it can
/// sleep forever mid-file, freezing playback.
const MAX_AHEAD: usize = 60;
const RESUME_AHEAD: usize = 30;

pub struct HlsServer {
    /// Local port (may change if the server has to be rebound; sessions
    /// share it, so their playlist addresses follow).
    port: Arc<std::sync::atomic::AtomicU16>,
    /// The server's task, to replace it when it stops answering.
    task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    root: PathBuf,
    encoder: OnceCell<Encoder>,
    sessions: RwLock<HashMap<String, Arc<HlsSession>>>,
}

impl HlsServer {
    /// Bind a local HTTP server; `root` holds per-session segment folders and
    /// is wiped on start.
    pub async fn start(root: PathBuf) -> Result<Arc<Self>> {
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .context("binding HLS server")?;
        let server = Arc::new(Self {
            port: Arc::new(std::sync::atomic::AtomicU16::new(listener.local_addr()?.port())),
            task: std::sync::Mutex::new(None),
            root,
            encoder: OnceCell::new(),
            sessions: RwLock::new(HashMap::new()),
        });
        server.serve(listener);
        Ok(server)
    }

    fn serve(self: &Arc<Self>, listener: tokio::net::TcpListener) {
        let app = Router::new()
            .route("/hls/{id}/{generation}/{file}", get(serve_file))
            // For checking the server really answers (see `ensure_listening`).
            .route("/ping", get(|| async { "ok" }))
            .with_state(self.clone());
        let task = tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("HLS server stopped: {err}");
            }
        });
        if let Ok(mut current) = self.task.lock() {
            if let Some(old) = current.replace(task) {
                old.abort();
            }
        }
    }

    /// Make sure the server still answers, and start it again if not: iOS
    /// closes an app's listening sockets while it's in the background (the
    /// iPad asleep), and the player then gets "connection refused". Same
    /// port when possible, so playlists already handed out keep working.
    pub async fn ensure_listening(self: &Arc<Self>) -> Result<()> {
        // A real request: after iOS suspends the app, the old socket can
        // still take connections while nothing answers them.
        if crate::engine::local_http_answers(self.port(), "/ping").await {
            return Ok(());
        }
        let old = self.task.lock().ok().and_then(|mut t| t.take());
        if let Some(old) = old {
            old.abort();
            let _ = old.await; // its socket closed before binding the port again
        }
        let listener = match crate::engine::bind_again(self.port()).await {
            Some(listener) => listener,
            None => tokio::net::TcpListener::bind("127.0.0.1:0").await.context("binding HLS server")?,
        };
        self.port.store(listener.local_addr()?.port(), std::sync::atomic::Ordering::Relaxed);
        self.serve(listener);
        eprintln!("HLS server restarted on port {}", self.port());
        Ok(())
    }

    pub fn port(&self) -> u16 {
        self.port.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// After the app was suspended (iPad asleep): stop the encoders that
    /// were running. Their input connection likely died while they waited
    /// on it; parked, each starts again from where it got to as soon as the
    /// player needs more.
    pub async fn wake_encoders(&self) {
        let sessions: Vec<Arc<HlsSession>> = self.sessions.read().await.values().cloned().collect();
        for session in sessions {
            session.park_encoder().await;
        }
    }

    /// The torrent stream server moved to another port (it had to be
    /// started again): sessions reading from it read from the new one.
    pub async fn retarget_sources(&self, old_port: u16, new_port: u16) {
        let (old, new) = (format!("127.0.0.1:{old_port}/"), format!("127.0.0.1:{new_port}/"));
        for session in self.sessions.read().await.values() {
            if let Ok(mut source) = session.source.lock() {
                if source.contains(&old) {
                    *source = source.replace(&old, &new);
                }
            }
        }
    }

    /// A line in the playback log for something that happened before any
    /// session (a video that failed to open).
    pub fn log(&self, message: &str) {
        use std::io::Write;
        let path = self.root.with_file_name("playback.log");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = file.write_all(format!("{now} - {message}\n").as_bytes());
        }
    }

    pub async fn encoder(&self) -> Encoder {
        self.encoder.get_or_init(media::detect_encoder).await.clone()
    }

    /// Probe `source` (giving up after `probe_limit`) and create a session.
    /// Encoding starts lazily when the player asks for the first segment.
    pub async fn open(&self, source: String, title: String, probe_limit: Duration) -> Result<Arc<HlsSession>> {
        let info = media::probe_within(&source, probe_limit).await?;
        let encoder = self.encoder().await;

        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let id = format!("s{millis}");
        let dir = self.root.join(&id);
        std::fs::create_dir_all(&dir)?;

        let session = Arc::new(HlsSession {
            id: id.clone(),
            source: std::sync::Mutex::new(source),
            title,
            segment_count: (info.duration / SEGMENT_SECS).ceil().max(1.0) as usize,
            state: Mutex::new(SessionState {
                audio: info.preferred_audio(),
                subtitle: info.preferred_subtitle(),
                generation: 0,
                job: None,
                wanted: 0,
                external: None,
            }),
            info,
            encoder,
            dir,
            port: self.port.clone(),
            log: self.root.with_file_name("playback.log"),
            opened: Instant::now(),
        });
        session.log(&format!(
            "open \"{}\" duration {:.1}s source {}",
            session.title,
            session.info.duration,
            if session.source().starts_with("http") { "stream" } else { "file" }
        ));
        self.sessions.write().await.insert(id, session.clone());

        // Keep the encoder a few minutes ahead of the player, no more.
        let weak = Arc::downgrade(&session);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(session) = weak.upgrade() else { break };
                let mut state = session.state.lock().await;
                session.maintain(&mut state).await;
            }
        });
        Ok(session)
    }

    pub async fn get(&self, id: &str) -> Option<Arc<HlsSession>> {
        self.sessions.read().await.get(id).cloned()
    }

    /// Stop encoding and delete the session's files.
    pub async fn close(&self, id: &str) {
        let Some(session) = self.sessions.write().await.remove(id) else {
            return;
        };
        session.stop().await;
        let _ = std::fs::remove_dir_all(&session.dir);
    }

    pub async fn close_all(&self) {
        let ids: Vec<String> = self.sessions.read().await.keys().cloned().collect();
        for id in ids {
            self.close(&id).await;
        }
    }
}

pub struct HlsSession {
    pub id: String,
    /// What ffmpeg reads: the engine's local HTTP stream, a URL, or a path
    /// (see [`Self::source`]; the stream's port can change, see
    /// [`HlsServer::retarget_sources`]).
    source: std::sync::Mutex<String>,
    pub title: String,
    pub info: MediaInfo,
    pub encoder: Encoder,
    pub segment_count: usize,
    dir: PathBuf,
    port: Arc<std::sync::atomic::AtomicU16>,
    state: Mutex<SessionState>,
    /// Shared playback diagnostics log (data dir), kept after the session.
    log: PathBuf,
    opened: Instant,
}

struct SessionState {
    audio: Option<usize>,
    subtitle: Option<usize>,
    /// Bumped when the audio track changes: old segments have the wrong audio,
    /// so they live in a folder of their own and the player reloads.
    generation: u64,
    job: Option<Job>,
    /// Segment the player asked for last: where it is watching.
    wanted: usize,
    /// A subtitle file the user dropped in; replaces embedded tracks.
    external: Option<Vec<Cue>>,
}

struct Job {
    child: Child,
    start: usize,
    /// No longer running and already dealt with: stopped far enough ahead
    /// of the player, or exited and logged. Restarted from its frontier.
    parked: bool,
    /// Its frontier when last seen moving, and when: an encoder that stops
    /// moving while the player waits on it is started again (see
    /// [`ENCODER_STALLED`]).
    moved: (usize, Instant),
}

/// A running encoder whose frontier hasn't moved for this long while the
/// player needs what it should be making is started again: after the iPad
/// slept, ffmpeg can be left waiting forever on a connection that died.
const ENCODER_STALLED: Duration = Duration::from_secs(40);

/// What the frontend needs to drive the player.
#[derive(Debug, Clone, Serialize)]
pub struct SessionView {
    pub id: String,
    pub title: String,
    pub playlist_url: String,
    pub duration: f64,
    pub info: MediaInfo,
    pub audio: Option<usize>,
    pub subtitle: Option<usize>,
    pub external_subtitles: bool,
    pub encoder: Encoder,
}

impl HlsSession {
    /// Stop a running encoder and park it (see [`HlsServer::wake_encoders`]).
    async fn park_encoder(&self) {
        let mut state = self.state.lock().await;
        let dir = self.generation_dir(state.generation);
        if let Some(job) = state.job.as_mut().filter(|job| !job.parked) {
            job.child.kill().await;
            job.parked = true;
            let frontier = self.frontier(&dir, job.start);
            self.drop_cut_short(&dir, frontier);
            self.log(&format!("encoder stopped after sleep at seg {frontier}"));
        }
    }

    /// What ffmpeg reads (see the field).
    pub fn source(&self) -> String {
        self.source.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub async fn view(&self) -> SessionView {
        let state = self.state.lock().await;
        SessionView {
            id: self.id.clone(),
            title: self.title.clone(),
            playlist_url: format!(
                "http://127.0.0.1:{}/hls/{}/g{}/index.m3u8",
                self.port.load(std::sync::atomic::Ordering::Relaxed),
                self.id,
                state.generation
            ),
            duration: self.info.duration,
            info: self.info.clone(),
            audio: state.audio,
            subtitle: state.subtitle,
            external_subtitles: state.external.is_some(),
            encoder: self.encoder.clone(),
        }
    }

    /// Append a line to the playback diagnostics log.
    pub fn log(&self, message: &str) {
        use std::io::Write;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let line = format!(
            "{now} {} +{:.1}s {message}\n",
            self.id,
            self.opened.elapsed().as_secs_f64()
        );
        // Start over once it gets big; it's only for diagnosing.
        if std::fs::metadata(&self.log).map(|m| m.len() > 2_000_000).unwrap_or(false) {
            let _ = std::fs::remove_file(&self.log);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&self.log) {
            let _ = file.write_all(line.as_bytes());
        }
    }

    pub async fn current_audio(&self) -> Option<usize> {
        self.state.lock().await.audio
    }

    fn generation_dir(&self, generation: u64) -> PathBuf {
        self.dir.join(format!("g{generation}"))
    }

    fn subtitle_file(&self, track: usize, start: usize) -> PathBuf {
        self.dir.join(format!("subs-{track}-{start}.ass"))
    }

    fn playlist(&self) -> String {
        let mut out = String::from(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:0\n\
             #EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n",
        );
        for n in 0..self.segment_count {
            let remaining = self.info.duration - n as f64 * SEGMENT_SECS;
            let length = remaining.min(SEGMENT_SECS);
            out.push_str(&format!("#EXTINF:{length:.3},\nseg{n}.ts\n"));
        }
        out.push_str("#EXT-X-ENDLIST\n");
        out
    }

    /// Switch audio track and/or embedded subtitle track. Changing audio
    /// returns `true`: the player must reload the (new) playlist URL.
    pub async fn set_tracks(&self, audio: Option<usize>, subtitle: Option<usize>) -> bool {
        let mut state = self.state.lock().await;
        state.subtitle = subtitle;
        state.external = None;
        if audio == state.audio {
            return false;
        }
        state.audio = audio;
        state.generation += 1;
        if let Some(mut job) = state.job.take() {
            job.child.kill().await;
        }
        true
    }

    pub async fn set_external_subtitles(&self, cues: Vec<Cue>) {
        self.state.lock().await.external = Some(cues);
    }

    /// Cues for the active subtitle source. Embedded tracks fill in as the
    /// encoder reads further into the file.
    pub async fn cues(&self) -> Vec<Cue> {
        let (external, track) = {
            let state = self.state.lock().await;
            (state.external.clone(), state.subtitle)
        };
        if let Some(cues) = external {
            return cues;
        }
        let Some(track) = track else { return Vec::new() };
        self.track_cues(track)
    }

    /// Cues of one embedded text track (filled in as the encoder reads on).
    pub fn track_cues(&self, track: usize) -> Vec<Cue> {
        let prefix = format!("subs-{track}-");
        let mut lists = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with(&prefix) {
                    if let Ok(content) = std::fs::read_to_string(entry.path()) {
                        lists.push(subtitles::parse(&content));
                    }
                }
            }
        }
        subtitles::merge(lists)
    }

    /// Keep the encoder the right distance ahead of the player: stop it when
    /// it's far ahead, start a new one where it stopped when the player gets
    /// close, and pick up straight away after a crash.
    async fn maintain(&self, state: &mut SessionState) {
        let dir = self.generation_dir(state.generation);
        let wanted = state.wanted;
        let Some(job) = state.job.as_mut() else { return };
        if wanted < job.start {
            return; // a restart for this request is coming
        }
        if !job.parked {
            if let Ok(Some(success)) = job.child.try_wait() {
                job.parked = true;
                let frontier = self.frontier(&dir, job.start);
                let status = if success { "ok" } else { "failed" };
                self.log(&format!("encoder from seg {} exited ({status}), frontier seg {frontier}", job.start));
                self.drop_cut_short(&dir, frontier);
            } else {
                let frontier = self.frontier(&dir, job.start);
                if frontier != job.moved.0 {
                    job.moved = (frontier, Instant::now());
                } else if wanted >= frontier && job.moved.1.elapsed() >= ENCODER_STALLED {
                    // Stuck (see ENCODER_STALLED): start again from here.
                    self.log(&format!("encoder stalled at seg {frontier}, started again"));
                    if let Err(err) = self.start_job(state, frontier.max(wanted)).await {
                        self.log(&format!("encoder restart failed: {err:#}"));
                    }
                    return;
                }
                if frontier.saturating_sub(wanted) > MAX_AHEAD {
                    job.child.kill().await;
                    job.parked = true;
                    let frontier = self.frontier(&dir, job.start);
                    self.drop_cut_short(&dir, frontier);
                    self.log(&format!("encoder parked at seg {frontier}, player at seg {wanted}"));
                }
                return;
            }
        }
        // Parked: carry on from its frontier once the player is close (not
        // after an encoder that failed without getting anywhere: no loops).
        let frontier = self.frontier(&dir, job.start);
        if frontier > job.start
            && frontier < self.segment_count
            && wanted <= frontier
            && frontier - wanted < RESUME_AHEAD
        {
            if let Err(err) = self.start_job(state, frontier).await {
                self.log(&format!("encoder restart failed: {err:#}"));
            }
        }
    }

    /// First segment at or after `start` that doesn't exist yet.
    fn frontier(&self, dir: &Path, start: usize) -> usize {
        (start..self.segment_count)
            .find(|n| !dir.join(format!("seg{n}.ts")).exists())
            .unwrap_or(self.segment_count)
    }

    /// Wait for segment `n`, (re)starting ffmpeg when it isn't coming.
    async fn segment(&self, generation: u64, n: usize) -> Result<PathBuf> {
        if n >= self.segment_count {
            bail!("segment {n} out of range");
        }
        let dir = self.generation_dir(generation);
        let path = dir.join(format!("seg{n}.ts"));
        let deadline = Instant::now() + SEGMENT_WAIT;
        // Note where the player is, even when the segment is ready: that's
        // what lets a suspended encoder resume in time.
        {
            let mut state = self.state.lock().await;
            if state.generation == generation {
                state.wanted = n;
                self.maintain(&mut state).await;
            }
        }

        loop {
            if path.exists() {
                return Ok(path);
            }
            {
                let mut state = self.state.lock().await;
                if state.generation != generation {
                    bail!("stale playlist");
                }
                // The player has since asked for something else (a seek):
                // give up on this one unless the encoder is heading here
                // anyway, so a stale request can't hold up the new spot or
                // pull the encoder back.
                if state.wanted != n {
                    let covered = state
                        .job
                        .as_ref()
                        .is_some_and(|job| n >= job.start && n <= self.frontier(&dir, job.start) + LOOKAHEAD_SEGMENTS);
                    if !covered {
                        bail!("superseded by a request for segment {}", state.wanted);
                    }
                }
                self.maintain(&mut state).await;
                let restart = match state.job.as_mut() {
                    None => true,
                    Some(job) if job.parked => {
                        if job.start == n && self.frontier(&dir, n) == n {
                            bail!("ffmpeg failed: {}", self.log_tail());
                        }
                        true
                    }
                    Some(job) => match job.child.try_wait() {
                        Ok(Some(success)) => {
                            job.parked = true;
                            let status = if success { "ok" } else { "failed" };
                            let (start, frontier) = (job.start, self.frontier(&dir, job.start));
                            self.log(&format!("encoder from seg {start} exited ({status}), frontier seg {frontier}"));
                            self.drop_cut_short(&dir, frontier);
                            if path.exists() {
                                return Ok(path);
                            }
                            if job.start == n && !success {
                                bail!("ffmpeg failed: {}", self.log_tail());
                            }
                            true
                        }
                        _ => {
                            let frontier = self.frontier(&dir, job.start);
                            let far = n < job.start || n > frontier + LOOKAHEAD_SEGMENTS;
                            if far {
                                self.log(&format!(
                                    "seek to seg {n} outside encoder range (from seg {}, frontier seg {frontier})",
                                    job.start
                                ));
                            }
                            far
                        }
                    },
                };
                if restart {
                    self.start_job(&mut state, n).await?;
                }
            }
            if Instant::now() > deadline {
                bail!("timed out waiting for segment {n}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn start_job(&self, state: &mut SessionState, n: usize) -> Result<()> {
        let dir = self.generation_dir(state.generation);
        if let Some(mut job) = state.job.take() {
            job.child.kill().await;
            // Stopped mid-segment (see drop_cut_short).
            let frontier = self.frontier(&dir, job.start);
            self.drop_cut_short(&dir, frontier);
        }
        let video = self.info.video.as_ref().ok_or_else(|| anyhow!("no video"))?;
        std::fs::create_dir_all(&dir)?;
        let start = n as f64 * SEGMENT_SECS;
        let offset = format!("{start:.3}");

        let mut cmd = ffrun::ffmpeg();
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"]);
        // Full speed; `maintain` keeps it from running far ahead.
        if n > 0 {
            cmd.args(["-ss", &offset]);
        }
        cmd.arg("-i").arg(self.source());

        // Video + audio → HLS.
        cmd.args(["-map", &format!("0:{}", video.index)]);
        if let Some(audio) = state.audio {
            cmd.args(["-map", &format!("0:{audio}")]);
        }
        cmd.args(["-c:v", &self.encoder.name]).args(&self.encoder.args);
        cmd.args(["-vf", "scale='min(1920,iw)':-2,format=yuv420p"]);
        cmd.args(["-force_key_frames", &format!("expr:gte(t,n_forced*{SEGMENT_SECS})")]);
        cmd.args(["-c:a", "aac", "-ac", "2", "-b:a", "192k"]);
        cmd.args(["-output_ts_offset", &offset, "-muxdelay", "0", "-muxpreload", "0"]);
        cmd.args(["-f", "hls", "-hls_time", &SEGMENT_SECS.to_string(), "-hls_list_size", "0"]);
        cmd.args(["-hls_segment_type", "mpegts", "-hls_flags", "temp_file+independent_segments"]);
        cmd.args(["-start_number", &n.to_string(), "-hls_segment_filename"]);
        cmd.arg(dir.join("seg%d.ts")).arg(dir.join("job.m3u8"));

        // Every text subtitle track → its own .ass, so switching tracks is instant.
        for track in &self.info.subtitles {
            cmd.args(["-map", &format!("0:{}", track.index)]);
            cmd.args(["-c:s", "ass", "-ignore_readorder", "1", "-flush_packets", "1"]);
            cmd.args(["-output_ts_offset", &offset, "-f", "ass"]);
            cmd.arg(self.subtitle_file(track.index, n));
        }

        let child = cmd.log_to(&self.dir.join("ffmpeg.log")).spawn()?;
        state.job = Some(Job { child, start: n, parked: false, moved: (n, Instant::now()) });
        self.log(&format!("encoder start at seg {n} ({start:.0}s)"));
        Ok(())
    }

    /// An encoder that stops early (the stream ended or broke mid-file, or
    /// it was stopped: on iPad, where ffmpeg runs in the app, stopping it
    /// lets it finish cleanly) still writes its last segment, cut short or
    /// empty. Played as is, the picture freezes for the missing part; delete
    /// it so it gets encoded again.
    fn drop_cut_short(&self, dir: &Path, frontier: usize) {
        let Some(last) = frontier.checked_sub(1) else { return };
        if frontier >= self.segment_count {
            return; // the real end of the video
        }
        let Ok(list) = std::fs::read_to_string(dir.join("job.m3u8")) else { return };
        let name = format!("seg{last}.ts");
        let mut length = None;
        let mut pending = None;
        for line in list.lines() {
            if let Some(value) = line.strip_prefix("#EXTINF:") {
                pending = value.trim_end_matches(',').split(',').next().and_then(|v| v.parse::<f64>().ok());
            } else if line.trim() == name {
                length = pending;
            }
        }
        let empty = std::fs::metadata(dir.join(&name)).map(|m| m.len() == 0).unwrap_or(false);
        // Not in the playlist: written as the encoder was stopped, never finished.
        let length = length.unwrap_or(0.0);
        if empty || length < SEGMENT_SECS - 0.25 {
            self.log(&format!("seg {last} cut short ({length:.2}s), dropped to re-encode"));
            let _ = std::fs::remove_file(dir.join(name));
        }
    }

    fn log_tail(&self) -> String {
        std::fs::read_to_string(self.dir.join("ffmpeg.log"))
            .ok()
            .and_then(|log| log.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string))
            .unwrap_or_else(|| "unknown error".to_string())
    }

    async fn stop(&self) {
        if let Some(mut job) = self.state.lock().await.job.take() {
            job.child.kill().await;
        }
    }
}

async fn serve_file(
    State(server): State<Arc<HlsServer>>,
    UrlPath((id, generation, file)): UrlPath<(String, String, String)>,
) -> Response {
    let Some(session) = server.get(&id).await else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };
    let Some(generation) = generation.strip_prefix('g').and_then(|g| g.parse::<u64>().ok()) else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let mut response = if file == "index.m3u8" {
        (
            [
                (header::CONTENT_TYPE, "application/vnd.apple.mpegurl"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            session.playlist(),
        )
            .into_response()
    } else if let Some(n) = file
        .strip_prefix("seg")
        .and_then(|f| f.strip_suffix(".ts"))
        .and_then(|n| n.parse::<usize>().ok())
    {
        match session.segment(generation, n).await {
            Ok(path) => match tokio::fs::read(&path).await {
                Ok(bytes) => ([(header::CONTENT_TYPE, "video/mp2t")], bytes).into_response(),
                Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
            },
            Err(err) => (StatusCode::SERVICE_UNAVAILABLE, format!("{err:#}")).into_response(),
        }
    } else {
        StatusCode::NOT_FOUND.into_response()
    };

    // hls.js (Windows/Linux webviews) fetches segments with XHR.
    response
        .headers_mut()
        .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    response
}

#[cfg(test)]
mod restart_tests {
    /// A server iOS closed (here: stopped) is noticed and started again, and
    /// really answers (same port when it can be had; sessions follow its
    /// port either way).
    #[tokio::test]
    async fn a_closed_server_comes_back() {
        let root = std::env::temp_dir().join(format!("kotoba-hls-restart-{}", std::process::id()));
        let server = super::HlsServer::start(root.clone()).await.unwrap();
        assert!(crate::engine::local_http_answers(server.port(), "/ping").await);

        // What sleep does to it: the server is gone (a bare connection may
        // still be taken, which is why answers are checked by a request).
        if let Some(task) = server.task.lock().unwrap().take() {
            task.abort();
            let _ = task.await;
        }

        server.ensure_listening().await.unwrap();
        assert!(crate::engine::local_http_answers(server.port(), "/ping").await);
        let _ = std::fs::remove_dir_all(root);
    }
}
