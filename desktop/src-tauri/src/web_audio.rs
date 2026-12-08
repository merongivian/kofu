//! EXPERIMENTAL (with web_window.rs): audio for cards mined on Netflix.
//!
//! Netflix's page can't hear its own (protected) sound, so Kotoba records it
//! outside the page: a Core Audio process tap (macOS 14.4+, through the
//! flexaudio crate) on the WebKit helper process that plays Kotoba's web
//! sound. While the Netflix window is open, the last couple of minutes stay
//! in memory; mining cuts the stretch when the line played (the overlay
//! reports it in wall-clock time) and saves it as a WAV.
//!
//! macOS asks once for permission to record audio from other apps
//! (NSAudioCaptureUsageDescription in Info.plist).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flexaudio::{OutputFormat, ProcessMode, SourceKind, StreamConfig};

const RATE: u32 = 44_100;
/// How much sound to keep: mining a line a minute or two after it played.
const KEEP: Duration = Duration::from_secs(150);

/// Recorded sound, chunk by chunk, each with the wall-clock time it ended.
#[derive(Default)]
struct Ring {
    chunks: VecDeque<(f64, Vec<f32>)>,
    /// Why there's no sound, for the mining toast.
    problem: Option<String>,
}

#[derive(Default, Clone)]
pub struct Recorder {
    ring: Arc<Mutex<Ring>>,
    running: Arc<AtomicBool>,
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

unsafe extern "C" {
    /// The app a process counts as part of (WebKit helpers → their app).
    fn responsibility_get_pid_responsible_for_pid(pid: i32) -> i32;
}

/// WebKit's helper processes that play sound for this app (its own GPU
/// process; Safari's or other apps' have another owner).
fn webkit_audio_pids() -> Vec<u32> {
    // SAFETY: plain libSystem calls on process ids.
    let owner = unsafe { responsibility_get_pid_responsible_for_pid(std::process::id() as i32) };
    let mut pids: Vec<u32> = flexaudio::processes()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.bundle_id.as_deref().is_some_and(|b| b.starts_with("com.apple.WebKit.GPU")))
        .filter(|p| unsafe { responsibility_get_pid_responsible_for_pid(p.pid as i32) } == owner)
        .map(|p| p.pid)
        .collect();
    pids.sort_unstable();
    pids
}

impl Recorder {
    /// Start recording, while `keep_going` says so (the Netflix window is open).
    pub fn start(&self, keep_going: impl Fn() -> bool + Send + 'static) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let this = self.clone();
        std::thread::spawn(move || {
            this.run(&keep_going);
            this.running.store(false, Ordering::SeqCst);
            this.ring.lock().map(|mut ring| ring.chunks.clear()).ok();
        });
    }

    fn set_problem(&self, problem: Option<String>) {
        if let Ok(mut ring) = self.ring.lock() {
            ring.problem = problem;
        }
    }

    fn run(&self, keep_going: &dyn Fn() -> bool) {
        while keep_going() {
            // WebKit starts its audio helper with the first sound.
            let Some(pid) = webkit_audio_pids().into_iter().last() else {
                self.set_problem(Some("no sound from the Netflix window yet".into()));
                std::thread::sleep(Duration::from_secs(2));
                continue;
            };
            let config = StreamConfig {
                kind: SourceKind::ProcessLoopback,
                target_pid: Some(pid),
                mode: ProcessMode::Include,
                silence_probe: false,
                output: OutputFormat { sample_rate: RATE, channels: 1 },
                ring_capacity_chunks: 200,
                ..Default::default()
            };
            let mut stream = match flexaudio::open(config).and_then(|mut s| s.start().map(|_| s)) {
                Ok(stream) => stream,
                Err(err) => {
                    eprintln!("netflix audio: {err}");
                    self.set_problem(Some(format!("can't record Kotoba's sound ({err})")));
                    std::thread::sleep(Duration::from_secs(3));
                    continue;
                }
            };
            self.set_problem(None);
            eprintln!("netflix audio: recording WebKit audio process {pid}");
            let mut last_check = std::time::Instant::now();
            let mut peak = 0f32;
            let mut samples = 0usize;
            loop {
                let mut got = false;
                while let Some(chunk) = stream.poll_chunk() {
                    got = true;
                    let end = now_ms();
                    samples += chunk.data.len();
                    peak = chunk.data.iter().fold(peak, |m, s| m.max(s.abs()));
                    if let Ok(mut ring) = self.ring.lock() {
                        ring.chunks.push_back((end, chunk.data));
                        let cutoff = end - KEEP.as_millis() as f64;
                        while ring.chunks.front().is_some_and(|(t, _)| *t < cutoff) {
                            ring.chunks.pop_front();
                        }
                    }
                }
                if !got {
                    std::thread::sleep(Duration::from_millis(15));
                }
                if last_check.elapsed() > Duration::from_secs(2) {
                    last_check = std::time::Instant::now();
                    while let Some(event) = stream.poll_event() {
                        eprintln!("netflix audio: {event:?}");
                    }
                    // Every ~30 s: is sound arriving?
                    if samples > (RATE as usize) * 30 {
                        eprintln!("netflix audio: {}s recorded, loudest {peak:.3}", samples / RATE as usize);
                        samples = 0;
                        peak = 0.0;
                    }
                    // Window closed, or WebKit restarted its helper.
                    if !keep_going() || !webkit_audio_pids().contains(&pid) {
                        break;
                    }
                }
            }
            stream.stop();
        }
    }

    /// The sound from `from` to `to` (wall-clock ms) as a WAV file, or why not.
    pub fn clip(&self, from: f64, to: f64) -> Result<Vec<u8>, String> {
        let ring = self.ring.lock().map_err(|_| "audio recorder failed")?;
        if !self.running.load(Ordering::SeqCst) {
            return Err("audio recording isn't running".into());
        }
        let mut samples: Vec<f32> = Vec::new();
        for (end, data) in &ring.chunks {
            let start = end - data.len() as f64 * 1000.0 / RATE as f64;
            if *end <= from || start >= to {
                continue;
            }
            for (i, sample) in data.iter().enumerate() {
                let t = start + i as f64 * 1000.0 / RATE as f64;
                if t >= from && t < to {
                    samples.push(*sample);
                }
            }
        }
        if samples.len() < (RATE / 10) as usize {
            return Err(ring.problem.clone().unwrap_or_else(|| "the line's sound wasn't recorded".into()));
        }
        if samples.iter().all(|s| s.abs() < 1e-6) {
            return Err(ring
                .problem
                .clone()
                .unwrap_or_else(|| "recorded silence (allow audio recording in System Settings → Privacy)".into()));
        }
        Ok(wav(&samples))
    }
}

/// 16-bit mono WAV.
fn wav(samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// The one recorder (one Netflix window at a time).
pub fn recorder() -> &'static Recorder {
    static RECORDER: std::sync::OnceLock<Recorder> = std::sync::OnceLock::new();
    RECORDER.get_or_init(Recorder::default)
}
