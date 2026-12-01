use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;

/// mpv is what actually renders video and ASS subtitles; the app only drives it.
fn mpv_binary() -> String {
    std::env::var("KOTOBA_MPV").unwrap_or_else(|_| "mpv".to_string())
}

pub fn mpv_available() -> bool {
    Command::new(mpv_binary())
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Key pressed inside the mpv window to mine the current line. `b` is unbound
/// in mpv's default input.conf.
pub const MINE_KEY: &str = "b";
/// `script-message` name mpv emits when [`MINE_KEY`] is pressed.
pub const MINE_MESSAGE: &str = "kotoba-mine";

/// A fresh IPC socket path for one mpv launch.
///
/// Unix socket paths are capped at ~104 bytes on macOS, which an app data dir
/// under `~/Library/Application Support/...` can exceed, so sockets live in
/// `/tmp` instead. Unique per launch so a quitting mpv can never unlink its
/// successor's socket.
pub fn new_socket_path() -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    PathBuf::from(format!("/tmp/kotoba-mpv-{}-{stamp}.sock", std::process::id()))
}

/// Launch mpv on a stream URL and return its process id.
///
/// The IPC socket is the mining bridge: the app asks mpv for the subtitle line
/// at the playhead without changing how playback works.
pub fn play_url(url: &str, title: &str, ipc_socket: &Path) -> Result<u32> {
    let child = Command::new(mpv_binary())
        .arg(url)
        .arg("--force-window=yes")
        .arg("--keep-open=yes")
        .arg("--alang=jpn,japanese,ja,eng")
        .arg("--slang=jpn,japanese,ja,eng")
        .arg("--sub-auto=fuzzy")
        .arg("--cache=yes")
        .arg("--demuxer-max-bytes=256MiB")
        .arg(format!("--title={title}"))
        .arg(format!("--input-ipc-server={}", ipc_socket.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("launching {} — is mpv installed?", mpv_binary()))?;

    Ok(child.id())
}

// ── IPC ────────────────────────────────────────────────────────────────────

const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// One JSON IPC connection to a running mpv.
///
/// mpv only answers JSON commands (plain-text input.conf commands get no
/// reply), and it interleaves asynchronous event lines with replies, so each
/// command carries a `request_id` and unrelated lines are skipped.
pub struct MpvIpc {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    next_id: u64,
}

impl MpvIpc {
    pub async fn connect(socket_path: &Path) -> Result<Self> {
        let stream = tokio::time::timeout(Duration::from_secs(2), UnixStream::connect(socket_path))
            .await
            .map_err(|_| anyhow!("timed out connecting to mpv"))?
            .context("connecting to mpv IPC socket — is mpv running?")?;
        let (reader, writer) = stream.into_split();
        Ok(Self {
            reader: BufReader::new(reader),
            writer,
            next_id: 1,
        })
    }

    async fn read_line(&mut self) -> Result<Option<Value>> {
        let mut line = String::new();
        let read = self
            .reader
            .read_line(&mut line)
            .await
            .context("reading mpv IPC")?;
        if read == 0 {
            return Ok(None);
        }
        Ok(Some(serde_json::from_str(line.trim()).unwrap_or(Value::Null)))
    }

    /// Run a command (e.g. `["get_property", "sub-text"]`) and return its `data`.
    pub async fn command(&mut self, args: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;

        let mut payload = json!({ "command": args, "request_id": id }).to_string();
        payload.push('\n');
        self.writer
            .write_all(payload.as_bytes())
            .await
            .context("writing to mpv IPC")?;

        let reply = tokio::time::timeout(REPLY_TIMEOUT, async {
            loop {
                let Some(message) = self.read_line().await? else {
                    bail!("mpv closed the IPC connection");
                };
                if message.get("request_id").and_then(Value::as_u64) == Some(id) {
                    return Ok(message);
                }
            }
        })
        .await
        .map_err(|_| anyhow!("mpv did not answer in time"))??;

        match reply.get("error").and_then(Value::as_str) {
            Some("success") => Ok(reply.get("data").cloned().unwrap_or(Value::Null)),
            Some(error) => Err(anyhow!("mpv: {error}")),
            None => Err(anyhow!("malformed mpv reply: {reply}")),
        }
    }

    /// A property value, or `None` when mpv reports it unavailable (e.g.
    /// `sub-text` between lines).
    pub async fn get(&mut self, property: &str) -> Option<Value> {
        self.command(json!(["get_property", property]))
            .await
            .ok()
            .filter(|value| !value.is_null())
    }

    async fn get_f64(&mut self, property: &str) -> Option<f64> {
        self.get(property).await.and_then(|v| v.as_f64())
    }

    async fn get_string(&mut self, property: &str) -> Option<String> {
        self.get(property)
            .await
            .and_then(|v| v.as_str().map(str::to_string))
    }

    /// Wait for the next asynchronous event (`{"event": ...}`). `None` once
    /// mpv exits.
    pub async fn next_event(&mut self) -> Result<Option<Value>> {
        loop {
            let Some(message) = self.read_line().await? else {
                return Ok(None);
            };
            if message.get("event").is_some() {
                return Ok(Some(message));
            }
        }
    }

    /// Bind [`MINE_KEY`] in the mpv window to emit [`MINE_MESSAGE`] as a
    /// `client-message` event, which the app listens for.
    pub async fn bind_mine_key(&mut self) -> Result<()> {
        let contents = format!("{MINE_KEY} script-message {MINE_MESSAGE}\n");
        self.command(json!(["define-section", "kotoba", contents, "force"]))
            .await?;
        self.command(json!(["enable-section", "kotoba"])).await?;
        Ok(())
    }

    /// Show a short message on mpv's OSD.
    pub async fn show_text(&mut self, text: &str, millis: u32) -> Result<()> {
        self.command(json!(["show-text", text, millis])).await?;
        Ok(())
    }

    pub async fn quit(&mut self) -> Result<()> {
        self.command(json!(["quit"])).await?;
        Ok(())
    }

    /// The subtitle line under the playhead, or `None` between lines.
    pub async fn current_subtitle(&mut self) -> Result<Option<SubtitleInfo>> {
        let time_pos = self.get_f64("time-pos").await.unwrap_or(0.0);
        let text = self.get_string("sub-text").await.unwrap_or_default();
        if text.trim().is_empty() {
            return Ok(None);
        }

        Ok(Some(SubtitleInfo {
            text: text.trim().to_string(),
            ass_text: self.get_string("sub-text/ass").await.unwrap_or_default(),
            start: self.get_f64("sub-start").await,
            end: self.get_f64("sub-end").await,
            time_pos,
            media_title: self.get_string("media-title").await,
            path: self.get_string("path").await,
            audio_stream_index: self
                .get("current-tracks/audio/ff-index")
                .await
                .and_then(|v| v.as_u64()),
        }))
    }

    /// Write the current frame (without subtitles, since the card carries the
    /// text) to `output_path`.
    pub async fn screenshot(&mut self, output_path: &Path) -> Result<()> {
        let path = output_path
            .to_str()
            .ok_or_else(|| anyhow!("screenshot path is not UTF-8"))?;
        self.command(json!(["screenshot-to-file", path, "video"]))
            .await?;
        Ok(())
    }
}

/// Ask whatever mpv owns `socket_path` to quit. Errors are ignored: usually it
/// just means nothing is listening.
pub async fn quit_if_running(socket_path: &Path) {
    if let Ok(mut ipc) = MpvIpc::connect(socket_path).await {
        let _ = ipc.quit().await;
    }
}

/// Information about the subtitle line at the playhead.
#[derive(Debug, Clone, Serialize)]
pub struct SubtitleInfo {
    /// Plain text of the subtitle line
    pub text: String,
    /// ASS-formatted text (with tags), empty when the track isn't ASS
    pub ass_text: String,
    /// Start time of this line in seconds (includes sub-delay)
    pub start: Option<f64>,
    /// End time of this line in seconds
    pub end: Option<f64>,
    /// Current playback position in seconds
    pub time_pos: f64,
    /// mpv's idea of the title (the `--title` we passed wins for the window,
    /// but this is the file/stream name)
    pub media_title: Option<String>,
    /// The URL or path mpv is playing; used to cut the audio clip
    pub path: Option<String>,
    /// ffmpeg stream index of the audio track mpv is playing, so the clip uses
    /// the same (Japanese) track the viewer hears.
    pub audio_stream_index: Option<u64>,
}
