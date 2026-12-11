//! Automatic subtitle synchronisation, ffsubsync-style.
//!
//! 1. Decode a few minutes of the episode's audio (mono 16 kHz) with ffmpeg.
//! 2. Mark 10 ms frames as speech / not speech with WebRTC's VAD.
//! 3. Turn the subtitle cues into the same kind of on/off signal.
//! 4. Cross-correlate the two (FFT) over ±`MAX_OFFSET` and take the best lag,
//!    also trying the common 25 ↔ 23.976 fps drift.
//!
//! The result is the offset (and scale) that makes the lines appear while
//! people are talking, plus a confidence score so a poor match isn't applied.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use rustfft::{num_complex::Complex, FftPlanner};
use serde::Serialize;

use crate::ffrun;
use crate::subtitles::Cue;

const RATE: usize = 16_000;
const FRAME: usize = RATE / 100; // 10 ms
const FPS: f64 = 100.0;
/// Largest correction considered, in seconds (covers intro/recap differences).
pub const MAX_OFFSET: f64 = 90.0;
/// Below this the match is too ambiguous to apply automatically.
const MIN_CONFIDENCE: f64 = 6.0;

#[derive(Debug, Clone, Serialize)]
pub struct SyncResult {
    /// Seconds to add to subtitle times (positive = show later).
    pub offset: f64,
    /// Multiply subtitle times by this before adding `offset` (fps drift).
    pub scale: f64,
    /// Peak height in standard deviations of the correlation; higher is surer.
    pub confidence: f64,
    pub confident: bool,
}

/// Speech/non-speech per 10 ms frame for `[start, start + duration)` of the
/// given audio stream. `progress` gets 0..1 as the audio arrives (with
/// torrents, that is the download of those minutes).
pub async fn speech_frames(
    source: &str,
    audio_index: Option<usize>,
    start: f64,
    duration: f64,
    progress: impl Fn(f32) + Send,
) -> Result<Vec<bool>> {
    let map = audio_index.map_or_else(|| "0:a:0".to_string(), |i| format!("0:{i}"));
    // Raw PCM into a temporary file (ffmpeg runs inside the app on iPad, with
    // no stdout to read), watched for progress.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file = std::env::temp_dir().join(format!("kotoba-sync-{}-{n}.pcm", std::process::id()));
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(file.clone());
    let mut child = ffrun::ffmpeg()
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
        .args(["-ss", &format!("{:.3}", start.max(0.0))])
        .arg("-i")
        .arg(source)
        .args(["-t", &format!("{duration:.3}"), "-map", &map, "-vn", "-sn"])
        .args(["-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le"])
        .arg(&file)
        .spawn()?;

    let expected = (duration * RATE as f64 * 2.0) as usize;
    let watch = async {
        let mut last = -1.0f32;
        loop {
            let done = child.try_wait()?.is_some();
            let size = std::fs::metadata(&file).map(|m| m.len() as usize).unwrap_or(0);
            let fraction = (size as f32 / expected.max(1) as f32).min(1.0);
            if fraction - last >= 0.01 {
                last = fraction;
                progress(fraction);
            }
            if done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        child.wait_with_output().await
    };
    let output = tokio::time::timeout(Duration::from_secs(180), watch)
        .await
        .map_err(|_| anyhow!("reading the audio took too long — is the torrent still downloading?"))??;
    if !output.success {
        bail!("ffmpeg: {}", output.last_error());
    }
    let pcm = std::fs::read(&file).context("reading the decoded audio")?;
    let samples: Vec<i16> = pcm
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    if samples.len() < FRAME * 100 {
        bail!("not enough audio to sync against");
    }

    // The VAD isn't Send; run it on a blocking thread.
    tokio::task::spawn_blocking(move || {
        let mut vad = webrtc_vad::Vad::new_with_rate_and_mode(
            webrtc_vad::SampleRate::Rate16kHz,
            webrtc_vad::VadMode::Aggressive,
        );
        samples
            .chunks_exact(FRAME)
            .map(|frame| vad.is_voice_segment(frame).unwrap_or(false))
            .collect()
    })
    .await
    .map_err(|err| anyhow!("{err}"))
}

/// Best offset/scale aligning `cues` with speech detected in a window that
/// starts at `window_start` seconds.
pub fn align(cues: &[Cue], speech: &[bool], window_start: f64) -> Result<SyncResult> {
    let dialogue: Vec<&Cue> = cues.iter().filter(|c| !c.positioned && c.end > c.start).collect();
    if dialogue.len() < 5 {
        bail!("not enough subtitle lines to sync");
    }
    let window_end = window_start + speech.len() as f64 / FPS;
    let lag = (MAX_OFFSET * FPS) as usize;

    // Speech signal, centred so silence counts against a match.
    let speech_mean = speech.iter().filter(|s| **s).count() as f64 / speech.len() as f64;
    let a: Vec<f64> = speech.iter().map(|s| if *s { 1.0 } else { 0.0 } - speech_mean).collect();

    let mut planner = FftPlanner::<f64>::new();
    let mut best: Option<SyncResult> = None;
    for scale in [1.0, 25.0 / 23.976, 23.976 / 25.0] {
        // Subtitle signal over [window_start - MAX, window_end + MAX].
        let b_start = window_start - MAX_OFFSET;
        let b_len = speech.len() + 2 * lag;
        let mut b = vec![0.0f64; b_len];
        let mut lines_in_range = 0;
        for cue in &dialogue {
            let (s, e) = (cue.start * scale, cue.end * scale);
            if e < b_start || s > window_end + MAX_OFFSET {
                continue;
            }
            lines_in_range += 1;
            let from = (((s - b_start) * FPS).floor().max(0.0) as usize).min(b_len);
            let to = (((e - b_start) * FPS).ceil().max(0.0) as usize).min(b_len);
            b[from..to].iter_mut().for_each(|v| *v = 1.0);
        }
        if lines_in_range < 5 {
            continue;
        }
        let b_mean = b.iter().sum::<f64>() / b.len() as f64;
        b.iter_mut().for_each(|v| *v -= b_mean);

        let corr = cross_correlate(&mut planner, &a, &b);
        // corr[k] = Σ a[i]·b[i+k], k ∈ 0..=2·lag; offset = (lag − k)/FPS.
        let valid = &corr[..=2 * lag];
        let (k, peak) = valid
            .iter()
            .enumerate()
            .max_by(|x, y| x.1.total_cmp(y.1))
            .map(|(k, v)| (k, *v))
            .unwrap_or((lag, 0.0));
        let mean = valid.iter().sum::<f64>() / valid.len() as f64;
        let std = (valid.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / valid.len() as f64).sqrt();
        let confidence = if std > 0.0 { (peak - mean) / std } else { 0.0 };
        let candidate = SyncResult {
            offset: (lag as f64 - k as f64) / FPS,
            scale,
            confidence,
            confident: confidence >= MIN_CONFIDENCE,
        };
        // Only prefer a rescale when it is clearly better.
        let better = match &best {
            None => true,
            Some(current) => candidate.confidence > current.confidence * if scale == 1.0 { 1.0 } else { 1.15 },
        };
        if better {
            best = Some(candidate);
        }
    }
    best.ok_or_else(|| anyhow!("no subtitle lines near this part of the video"))
}

/// Best offset/scale aligning `cues` with other subtitles already in time
/// with the video (`reference`: start and end of each of their lines, in
/// seconds): the same dialogue, so their lines come and go together. Used
/// for second subtitles once the Japanese are synced; no audio needed.
pub fn align_to_reference(cues: &[Cue], reference: &[(f64, f64)]) -> Result<SyncResult> {
    let lines: Vec<&(f64, f64)> = reference.iter().filter(|(s, e)| e > s && *s >= 0.0).collect();
    if lines.len() < 5 {
        bail!("not enough Japanese lines to sync against");
    }
    // The reference's lines as "speech", over the whole stretch they cover
    // (at most two hours).
    let first = lines.iter().map(|(s, _)| *s).fold(f64::MAX, f64::min);
    let last = lines.iter().map(|(_, e)| *e).fold(0.0, f64::max);
    let start = (first - 5.0).max(0.0);
    let end = (last + 5.0).min(start + 7200.0);
    let mut speech = vec![false; ((end - start) * FPS).ceil() as usize];
    for (s, e) in lines {
        let from = (((s - start) * FPS).floor().max(0.0) as usize).min(speech.len());
        let to = (((e - start) * FPS).ceil().max(0.0) as usize).min(speech.len());
        speech[from..to].iter_mut().for_each(|v| *v = true);
    }
    align(cues, &speech, start)
}

/// Linear cross-correlation of `a` (short) against `b` (long) via FFT.
fn cross_correlate(planner: &mut FftPlanner<f64>, a: &[f64], b: &[f64]) -> Vec<f64> {
    let n = (a.len() + b.len()).next_power_of_two();
    let to_complex = |v: &[f64]| {
        let mut out: Vec<Complex<f64>> = v.iter().map(|x| Complex::new(*x, 0.0)).collect();
        out.resize(n, Complex::new(0.0, 0.0));
        out
    };
    let (mut fa, mut fb) = (to_complex(a), to_complex(b));
    let forward: Arc<dyn rustfft::Fft<f64>> = planner.plan_fft_forward(n);
    forward.process(&mut fa);
    forward.process(&mut fb);
    // corr[k] = IFFT(conj(A)·B)[k]
    let mut product: Vec<Complex<f64>> = fa.iter().zip(&fb).map(|(x, y)| x.conj() * y).collect();
    planner.plan_fft_inverse(n).process(&mut product);
    product.iter().map(|c| c.re / n as f64).collect()
}

/// Analyse audio around `around` (seconds) and align `cues` to it.
pub async fn auto_sync(
    source: &str,
    audio_index: Option<usize>,
    cues: &[Cue],
    around: f64,
    duration: f64,
    progress: impl Fn(f32) + Send,
) -> Result<SyncResult> {
    // ~4 minutes is enough for a stable constant offset; centre it a bit
    // before the playhead, where the stream is already downloaded.
    let window = 240.0f64.min(duration);
    let start = (around - 30.0).clamp(0.0, (duration - window).max(0.0));
    let speech = speech_frames(source, audio_index, start, window, progress).await?;
    let cues = cues.to_vec();
    tokio::task::spawn_blocking(move || align(&cues, &speech, start)).await.map_err(|err| anyhow!("{err}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start: f64, end: f64) -> Cue {
        Cue { start, end, text: "x".into(), style: String::new(), positioned: false }
    }

    #[test]
    fn finds_constant_offset() {
        // Speech at irregular intervals; subtitles 3.4 s early.
        let mut speech = vec![false; 240 * 100];
        let mut cues = Vec::new();
        let mut t = 5.0;
        let mut i = 0u32;
        while t < 230.0 {
            let len = 1.0 + (i % 5) as f64 * 0.7;
            let (s, e) = ((t * 100.0) as usize, ((t + len) * 100.0) as usize);
            speech[s..e].iter_mut().for_each(|v| *v = true);
            cues.push(cue(t - 3.4, t + len - 3.4));
            t += len + 0.8 + (i * 7 % 11) as f64 * 0.4;
            i += 1;
        }
        let result = align(&cues, &speech, 0.0).unwrap();
        assert!((result.offset - 3.4).abs() < 0.05, "{result:?}");
        assert_eq!(result.scale, 1.0);
        assert!(result.confident, "{result:?}");
    }

    #[test]
    fn aligns_to_other_subtitles() {
        // Japanese lines in time; the second subtitles 8.8 s late, with
        // lines split a little differently.
        let mut japanese = Vec::new();
        let mut second = Vec::new();
        let mut t = 3.0;
        let mut i = 0u32;
        while t < 1300.0 {
            let len = 1.2 + (i % 4) as f64 * 0.8;
            japanese.push((t, t + len));
            second.push(cue(t + 8.8 + 0.1, t + len + 8.8 - 0.1));
            t += len + 0.6 + (i * 5 % 9) as f64 * 0.5;
            i += 1;
        }
        let result = align_to_reference(&second, &japanese).unwrap();
        assert!((result.offset + 8.8).abs() < 0.1, "{result:?}");
        assert!(result.confident, "{result:?}");
    }
}
