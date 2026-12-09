//! Running ffmpeg and ffprobe.
//!
//! On desktop they're separate programs. iOS doesn't let an app start
//! programs, so the iPad app links FFmpegKit (ffmpeg's command-line tools
//! built as a library) and runs the same arguments inside the app, through
//! three C functions its Xcode project provides
//! (desktop/src-tauri/gen/apple/Sources/desktop/ffmpeg_bridge.m).
//!
//! Neither side gets a live stdout: ffprobe's output and both tools' error
//! text come back when the run ends, and anything streamed goes to a file.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Ffmpeg,
    Ffprobe,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Tool::Ffmpeg => "ffmpeg",
            Tool::Ffprobe => "ffprobe",
        }
    }
}

/// What a finished run left behind.
pub struct Output {
    pub success: bool,
    /// ffprobe's report (empty for ffmpeg).
    pub stdout: Vec<u8>,
    /// Error text (with `-loglevel error`, only problems).
    pub stderr: String,
}

impl Output {
    /// The last line of error text: the useful part of ffmpeg's complaints.
    pub fn last_error(&self) -> &str {
        self.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("unknown error")
    }
}

pub struct Command {
    tool: Tool,
    args: Vec<OsString>,
    /// Append error text here instead of collecting it (long runs).
    log: Option<PathBuf>,
}

pub fn ffmpeg() -> Command {
    Command { tool: Tool::Ffmpeg, args: Vec::new(), log: None }
}

pub fn ffprobe() -> Command {
    Command { tool: Tool::Ffprobe, args: Vec::new(), log: None }
}

impl Command {
    pub fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.args.push(arg.as_ref().to_os_string());
        self
    }

    pub fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        for arg in args {
            self.arg(arg);
        }
        self
    }

    /// Append error text to `path` instead of keeping it.
    pub fn log_to(&mut self, path: &Path) -> &mut Self {
        self.log = Some(path.to_path_buf());
        self
    }

    /// Run to the end. Dropping the future stops the run.
    pub async fn output(&mut self) -> Result<Output> {
        let mut child = self.spawn()?;
        child.wait_with_output().await
    }

    /// Start a run.
    pub fn spawn(&mut self) -> Result<Child> {
        platform::spawn(self.tool, &self.args, self.log.as_deref())
            .with_context(|| format!("launching {} — is ffmpeg installed?", self.tool.name()))
    }
}

pub use platform::Child;

#[cfg(not(target_os = "ios"))]
mod platform {
    use super::*;
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    pub fn binary(tool: Tool) -> String {
        match tool {
            Tool::Ffmpeg => std::env::var("KOTOBA_FFMPEG").unwrap_or_else(|_| "ffmpeg".into()),
            Tool::Ffprobe => std::env::var("KOTOBA_FFPROBE").unwrap_or_else(|_| "ffprobe".into()),
        }
    }

    pub struct Child(tokio::process::Child);

    pub(super) fn spawn(tool: Tool, args: &[OsString], log: Option<&Path>) -> Result<Child> {
        let mut command = tokio::process::Command::new(binary(tool));
        command.args(args).stdin(Stdio::null()).kill_on_drop(true);
        command.stdout(if tool == Tool::Ffprobe { Stdio::piped() } else { Stdio::null() });
        match log {
            Some(path) => {
                let file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
                command.stderr(Stdio::from(file));
            }
            None => {
                command.stderr(Stdio::piped());
            }
        }
        Ok(Child(command.spawn()?))
    }

    impl Child {
        /// `Some(success)` once it has finished.
        pub fn try_wait(&mut self) -> Result<Option<bool>> {
            Ok(self.0.try_wait()?.map(|status| status.success()))
        }

        pub fn start_kill(&mut self) {
            let _ = self.0.start_kill();
        }

        pub async fn kill(&mut self) {
            let _ = self.0.kill().await;
        }

        pub async fn wait_with_output(&mut self) -> Result<Output> {
            let mut stdout = Vec::new();
            let mut stderr = String::new();
            let out = self.0.stdout.take();
            let err = self.0.stderr.take();
            let read_out = async {
                if let Some(mut out) = out {
                    let _ = out.read_to_end(&mut stdout).await;
                }
            };
            let read_err = async {
                if let Some(mut err) = err {
                    let _ = err.read_to_string(&mut stderr).await;
                }
            };
            tokio::join!(read_out, read_err);
            let status = self.0.wait().await?;
            Ok(Output { success: status.success(), stdout, stderr })
        }
    }
}

#[cfg(target_os = "ios")]
mod platform {
    use super::*;
    use std::ffi::{c_char, CString};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    // Provided by the iOS app (ffmpeg_bridge.m), over FFmpegKit.
    unsafe extern "C" {
        /// Start `tool` (0 ffmpeg, 1 ffprobe) with a JSON array of arguments.
        /// Error text is appended to `log_path`; ffprobe's report is written
        /// to `out_path` when it ends. Returns a run id, or -1.
        fn kotoba_ff_start(tool: i32, args_json: *const c_char, log_path: *const c_char, out_path: *const c_char) -> i64;
        /// The exit code once finished; `KOTOBA_FF_RUNNING` before.
        fn kotoba_ff_state(id: i64) -> i32;
        fn kotoba_ff_cancel(id: i64);
    }
    const RUNNING: i32 = -1000;

    pub struct Child {
        id: i64,
        tool: Tool,
        log: PathBuf,
        /// Our own log file (removed when done), unless the caller gave one.
        own_log: bool,
        out: PathBuf,
        done: Option<bool>,
    }

    fn scratch(kind: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("kotoba-ff-{}-{n}.{kind}", std::process::id()))
    }

    pub(super) fn spawn(tool: Tool, args: &[OsString], log: Option<&Path>) -> Result<Child> {
        let args: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let json = CString::new(serde_json::to_string(&args)?)?;
        let (log, own_log) = match log {
            Some(path) => (path.to_path_buf(), false),
            None => (scratch("log"), true),
        };
        let out = scratch("out");
        let log_c = CString::new(log.to_string_lossy().as_bytes())?;
        let out_c = CString::new(out.to_string_lossy().as_bytes())?;
        let code = match tool {
            Tool::Ffmpeg => 0,
            Tool::Ffprobe => 1,
        };
        // SAFETY: NUL-terminated strings that outlive the call; the bridge copies them.
        let id = unsafe { kotoba_ff_start(code, json.as_ptr(), log_c.as_ptr(), out_c.as_ptr()) };
        anyhow::ensure!(id >= 0, "FFmpegKit didn't start");
        Ok(Child { id, tool, log, own_log, out, done: None })
    }

    impl Child {
        pub fn try_wait(&mut self) -> Result<Option<bool>> {
            if self.done.is_none() {
                // SAFETY: plain call with an id the bridge gave us.
                let state = unsafe { kotoba_ff_state(self.id) };
                if state != RUNNING {
                    self.done = Some(state == 0);
                }
            }
            Ok(self.done)
        }

        pub fn start_kill(&mut self) {
            if self.done.is_none() {
                // SAFETY: as above.
                unsafe { kotoba_ff_cancel(self.id) };
            }
        }

        pub async fn kill(&mut self) {
            self.start_kill();
            for _ in 0..100 {
                if self.try_wait().ok().flatten().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        pub async fn wait_with_output(&mut self) -> Result<Output> {
            let success = loop {
                if let Some(success) = self.try_wait()? {
                    break success;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            };
            // FFmpegKit mixes ffprobe's report into its log text: keep the JSON.
            let stdout = if self.tool == Tool::Ffprobe {
                let text = std::fs::read(&self.out).unwrap_or_default();
                let start = text.iter().position(|&b| b == b'{');
                let end = text.iter().rposition(|&b| b == b'}');
                match (start, end) {
                    (Some(start), Some(end)) if start < end => text[start..=end].to_vec(),
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            };
            let stderr = if self.own_log { std::fs::read_to_string(&self.log).unwrap_or_default() } else { String::new() };
            Ok(Output { success, stdout, stderr })
        }
    }

    impl Drop for Child {
        fn drop(&mut self) {
            // Like kill_on_drop on desktop.
            self.start_kill();
            let _ = std::fs::remove_file(&self.out);
            if self.own_log {
                let _ = std::fs::remove_file(&self.log);
            }
        }
    }
}

#[cfg(all(test, not(target_os = "ios")))]
mod tests {
    use super::*;

    /// The desktop programs through the wrapper (skipped without ffmpeg).
    #[tokio::test]
    async fn runs_ffmpeg_and_ffprobe() {
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("kotoba-ffrun-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mp4");
        let made = ffmpeg()
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=d=1:s=160x90"])
            .arg(&clip)
            .output()
            .await
            .unwrap();
        assert!(made.success, "{}", made.stderr);

        let probe = ffprobe()
            .args(["-v", "error", "-print_format", "json", "-show_format"])
            .arg(&clip)
            .output()
            .await
            .unwrap();
        assert!(probe.success);
        let json: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
        assert!(json["format"]["duration"].is_string());

        let failed = ffmpeg().args(["-hide_banner", "-i", "/no/such/file.mkv"]).output().await.unwrap();
        assert!(!failed.success);
        assert!(failed.last_error().contains("No such file"), "{}", failed.stderr);

        // A long run: still going, then stopped.
        let mut child = ffmpeg()
            .args(["-hide_banner", "-loglevel", "error", "-re", "-f", "lavfi", "-i", "testsrc=d=30"])
            .args(["-f", "null", "-"])
            .spawn()
            .unwrap();
        assert_eq!(child.try_wait().unwrap(), None);
        child.kill().await;
        assert!(child.try_wait().unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
