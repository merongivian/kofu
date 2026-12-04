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
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use axum::extract::{Path as UrlPath, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde::Serialize;
use tokio::process::Child;
use tokio::sync::{Mutex, OnceCell, RwLock};

use crate::media::{self, Encoder, MediaInfo};
use crate::subtitles::{self, Cue};

pub const SEGMENT_SECS: f64 = 4.0;
/// How far past the encoder's progress a request may be before restarting
/// ffmpeg there instead of waiting.
const LOOKAHEAD_SEGMENTS: usize = 3;
const SEGMENT_WAIT: Duration = Duration::from_secs(120);
/// ffmpeg encodes at full speed until this far ahead of the player, then is
/// suspended until the player gets within `RESUME_AHEAD` (Unix; elsewhere it
/// just runs to the end). ffmpeg's own `-readrate` limiter was dropped: in
/// ffmpeg 9 it can sleep forever mid-file, freezing playback.
const MAX_AHEAD: usize = 60;
const RESUME_AHEAD: usize = 30;

pub struct HlsServer {
    port: u16,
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
            port: listener.local_addr()?.port(),
            root,
            encoder: OnceCell::new(),
            sessions: RwLock::new(HashMap::new()),
        });

        let app = Router::new()
            .route("/hls/{id}/{generation}/{file}", get(serve_file))
            .with_state(server.clone());
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("HLS server stopped: {err}");
            }
        });
        Ok(server)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub async fn encoder(&self) -> Encoder {
        self.encoder.get_or_init(media::detect_encoder).await.clone()
    }

    /// Probe `source` and create a session. Encoding starts lazily when the
    /// player asks for the first segment.
    pub async fn open(&self, source: String, title: String) -> Result<Arc<HlsSession>> {
        let info = media::probe(&source).await?;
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
            source,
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
            port: self.port,
        });
        self.sessions.write().await.insert(id, session.clone());

        // Keep the encoder a few minutes ahead of the player, no more.
        let weak = Arc::downgrade(&session);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(session) = weak.upgrade() else { break };
                let mut state = session.state.lock().await;
                session.throttle(&mut state);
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
    /// What ffmpeg reads: the engine's local HTTP stream, a URL, or a path.
    pub source: String,
    pub title: String,
    pub info: MediaInfo,
    pub encoder: Encoder,
    pub segment_count: usize,
    dir: PathBuf,
    port: u16,
    state: Mutex<SessionState>,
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
    /// Stopped by `throttle` (SIGSTOP) until the player catches up.
    suspended: bool,
}

impl Job {
    /// Pause or resume the ffmpeg process.
    fn suspend(&mut self, suspend: bool) {
        if self.suspended == suspend {
            return;
        }
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            let signal = if suspend { libc::SIGSTOP } else { libc::SIGCONT };
            // SAFETY: sending a signal to our own child process.
            if unsafe { libc::kill(pid as libc::pid_t, signal) } == 0 {
                self.suspended = suspend;
            }
        }
    }
}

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
    pub async fn view(&self) -> SessionView {
        let state = self.state.lock().await;
        SessionView {
            id: self.id.clone(),
            title: self.title.clone(),
            playlist_url: format!(
                "http://127.0.0.1:{}/hls/{}/g{}/index.m3u8",
                self.port, self.id, state.generation
            ),
            duration: self.info.duration,
            info: self.info.clone(),
            audio: state.audio,
            subtitle: state.subtitle,
            external_subtitles: state.external.is_some(),
            encoder: self.encoder.clone(),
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
            let _ = job.child.kill().await;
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

    /// Suspend ffmpeg when it's far ahead of the player, resume it when the
    /// player gets close (or asks for something not encoded yet).
    fn throttle(&self, state: &mut SessionState) {
        let dir = self.generation_dir(state.generation);
        let wanted = state.wanted;
        let Some(job) = state.job.as_mut() else { return };
        if wanted < job.start {
            return; // a restart for this request is coming
        }
        let ahead = self.frontier(&dir, job.start).saturating_sub(wanted);
        if !job.suspended && ahead > MAX_AHEAD {
            job.suspend(true);
        } else if job.suspended && ahead < RESUME_AHEAD {
            job.suspend(false);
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
                self.throttle(&mut state);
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
                state.wanted = n;
                self.throttle(&mut state);
                let restart = match state.job.as_mut() {
                    None => true,
                    Some(job) => match job.child.try_wait() {
                        Ok(Some(status)) => {
                            if path.exists() {
                                return Ok(path);
                            }
                            if job.start == n && !status.success() {
                                bail!("ffmpeg failed: {}", self.log_tail());
                            }
                            true
                        }
                        _ => {
                            let frontier = self.frontier(&dir, job.start);
                            n < job.start || n > frontier + LOOKAHEAD_SEGMENTS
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
        if let Some(mut job) = state.job.take() {
            let _ = job.child.kill().await;
        }
        let video = self.info.video.as_ref().ok_or_else(|| anyhow!("no video"))?;
        let dir = self.generation_dir(state.generation);
        std::fs::create_dir_all(&dir)?;
        let start = n as f64 * SEGMENT_SECS;
        let offset = format!("{start:.3}");

        let mut cmd = tokio::process::Command::new(media::ffmpeg_binary());
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"]);
        // Full speed; `throttle` keeps it from running far ahead.
        if n > 0 {
            cmd.args(["-ss", &offset]);
        }
        cmd.arg("-i").arg(&self.source);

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

        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("ffmpeg.log"))?;
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log))
            .kill_on_drop(true);

        let child = cmd
            .spawn()
            .with_context(|| format!("launching {} — is ffmpeg installed?", media::ffmpeg_binary()))?;
        state.job = Some(Job { child, start: n, suspended: false });
        Ok(())
    }

    fn log_tail(&self) -> String {
        std::fs::read_to_string(self.dir.join("ffmpeg.log"))
            .ok()
            .and_then(|log| log.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string))
            .unwrap_or_else(|| "unknown error".to_string())
    }

    async fn stop(&self) {
        if let Some(mut job) = self.state.lock().await.job.take() {
            let _ = job.child.kill().await;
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
