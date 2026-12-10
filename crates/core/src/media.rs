//! ffmpeg/ffprobe plumbing shared by in-app playback (HLS) and mining.

use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::Value;

use crate::ffrun;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Track {
    /// Absolute stream index in the container (what `-map 0:N` takes).
    pub index: usize,
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MediaInfo {
    pub duration: f64,
    pub video: Option<Track>,
    pub audio: Vec<Track>,
    /// Text-based subtitle tracks only; image subs (PGS/VobSub) can't become
    /// hoverable text without OCR.
    pub subtitles: Vec<Track>,
    /// Image-based subtitle tracks we skipped, so the UI can say why.
    pub image_subtitles: usize,
}

const TEXT_SUBTITLE_CODECS: &[&str] = &["ass", "ssa", "subrip", "srt", "mov_text", "webvtt", "text"];

fn is_japanese(language: Option<&str>) -> bool {
    matches!(language, Some("jpn" | "ja" | "jp" | "japanese"))
}

impl MediaInfo {
    /// The Japanese audio track if tagged, else the default, else the first.
    pub fn preferred_audio(&self) -> Option<usize> {
        self.audio
            .iter()
            .find(|t| is_japanese(t.language.as_deref()))
            .or_else(|| self.audio.iter().find(|t| t.default))
            .or_else(|| self.audio.first())
            .map(|t| t.index)
    }

    /// Only a Japanese track: English subs are useless for mining, so the user
    /// is better served by an empty overlay and a prompt to drop a file in.
    pub fn preferred_subtitle(&self) -> Option<usize> {
        self.subtitles
            .iter()
            .find(|t| is_japanese(t.language.as_deref()))
            .map(|t| t.index)
    }
}

/// ffmpeg's "Server returned 403 Forbidden (access denied)" and the like,
/// as something to act on.
fn refused_link(stderr: &str) -> Option<String> {
    let line = stderr.lines().find(|l| l.contains("Server returned 4"))?;
    let code: String = line.split("Server returned ").nth(1)?.chars().take(3).collect();
    let why = match code.as_str() {
        "401" | "403" => "refused access",
        "404" | "410" => "no longer has this video",
        _ => "refused the request",
    };
    Some(format!(
        "This source {why} ({code}): the link may have expired or be locked to another site. Try another source."
    ))
}

pub async fn probe(input: &str) -> Result<MediaInfo> {
    probe_within(input, Duration::from_secs(60)).await
}

/// [`probe`], giving up after `limit` (a slow torrent can take minutes to
/// deliver the bits ffprobe reads; its caller watches it's still moving).
pub async fn probe_within(input: &str, limit: Duration) -> Result<MediaInfo> {
    let mut command = ffrun::ffprobe();
    command
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(input);
    let output = tokio::time::timeout(limit, command.output())
        .await
        .map_err(|_| anyhow!("Reading the video took too long ({} s). Try a source with more seeders.", limit.as_secs()))??;
    if !output.success {
        if let Some(refused) = refused_link(&output.stderr) {
            bail!("{refused}");
        }
        bail!("ffprobe failed: {}", output.stderr.trim());
    }

    let json: Value = serde_json::from_slice(&output.stdout).context("parsing ffprobe output")?;
    let duration = json["format"]["duration"]
        .as_str()
        .and_then(|d| d.parse::<f64>().ok())
        .filter(|d| *d > 0.0)
        .ok_or_else(|| anyhow!("stream has no known duration"))?;

    let mut info = MediaInfo {
        duration,
        video: None,
        audio: Vec::new(),
        subtitles: Vec::new(),
        image_subtitles: 0,
    };

    for stream in json["streams"].as_array().into_iter().flatten() {
        let codec = stream["codec_name"].as_str().unwrap_or("").to_string();
        let track = Track {
            index: stream["index"].as_u64().unwrap_or(0) as usize,
            codec: codec.clone(),
            language: stream["tags"]["language"].as_str().map(str::to_lowercase),
            title: stream["tags"]["title"].as_str().map(str::to_string),
            default: stream["disposition"]["default"].as_u64() == Some(1),
        };
        match stream["codec_type"].as_str() {
            // Cover art shows up as a video stream; skip it.
            Some("video") if stream["disposition"]["attached_pic"].as_u64() != Some(1) => {
                if info.video.is_none() {
                    info.video = Some(track);
                }
            }
            Some("audio") => info.audio.push(track),
            Some("subtitle") if TEXT_SUBTITLE_CODECS.contains(&codec.as_str()) => {
                info.subtitles.push(track)
            }
            Some("subtitle") => info.image_subtitles += 1,
            _ => {}
        }
    }

    if info.video.is_none() {
        bail!("no video stream found");
    }
    Ok(info)
}

/// An H.264 encoder that works on this machine. Output is always H.264 so
/// every webview can play it; only the encoder doing the work varies.
#[derive(Debug, Clone, Serialize)]
pub struct Encoder {
    pub name: String,
    pub hardware: bool,
    #[serde(skip)]
    pub args: Vec<String>,
}

fn encoder(name: &str, hardware: bool, args: &[&str]) -> Encoder {
    Encoder {
        name: name.to_string(),
        hardware,
        args: args.iter().map(|a| a.to_string()).collect(),
    }
}

fn candidates() -> Vec<Encoder> {
    let mut list = Vec::new();
    if cfg!(target_vendor = "apple") {
        // Every Mac since ~2011, and every iPad, has a hardware H.264 encoder
        // behind VideoToolbox (the iPad's ffmpeg has no libx264 at all).
        list.push(encoder("h264_videotoolbox", true, &["-b:v", "8M", "-maxrate", "12M"]));
    } else {
        list.push(encoder("h264_nvenc", true, &["-preset", "p4", "-rc", "vbr", "-cq", "21", "-b:v", "0"]));
        list.push(encoder("h264_qsv", true, &["-preset", "veryfast", "-global_quality", "21"]));
        if cfg!(windows) {
            list.push(encoder("h264_amf", true, &["-quality", "speed", "-rc", "cqp", "-qp_i", "21", "-qp_p", "21"]));
        }
    }
    list.push(encoder("libx264", false, &["-preset", "veryfast", "-crf", "21"]));
    list
}

/// Try each candidate on a tiny clip and return the first that encodes.
/// `KOTOBA_HLS_ENCODER=libx264` (or another name) forces a choice.
pub async fn detect_encoder() -> Encoder {
    let all = candidates();
    if let Ok(forced) = std::env::var("KOTOBA_HLS_ENCODER") {
        if let Some(found) = all.iter().find(|e| e.name == forced) {
            return found.clone();
        }
    }
    for candidate in &all {
        if encoder_works(candidate).await {
            return candidate.clone();
        }
    }
    all.last().cloned().expect("libx264 is always a candidate")
}

async fn encoder_works(candidate: &Encoder) -> bool {
    let mut command = ffrun::ffmpeg();
    command
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi"])
        .args(["-i", "color=c=black:s=320x240:d=0.5"])
        .args(["-vf", "format=yuv420p", "-c:v", &candidate.name])
        .args(&candidate.args)
        .args(["-f", "null", "-"]);
    matches!(
        tokio::time::timeout(Duration::from_secs(15), command.output()).await,
        Ok(Ok(output)) if output.success
    )
}

/// Grab one frame at `time` as a JPEG (no subtitles burned in).
pub async fn screenshot(source: &str, video_index: usize, time: f64, output: &Path) -> Result<()> {
    let mut command = ffrun::ffmpeg();
    command
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-ss", &format!("{:.3}", time.max(0.0))])
        .arg("-i")
        .arg(source)
        .args(["-map", &format!("0:{video_index}"), "-frames:v", "1"])
        .args(["-vf", "scale='min(1280,iw)':-2,format=yuvj420p", "-q:v", "3"])
        .arg(output);
    let result = tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .map_err(|_| anyhow!("ffmpeg screenshot timed out"))??;
    if !result.success || !output.exists() {
        bail!("ffmpeg screenshot failed: {}", result.last_error());
    }
    Ok(())
}

#[cfg(test)]
mod refused_tests {
    #[test]
    fn explains_refused_links() {
        let message = super::refused_link("[https @ 0x1] Server returned 403 Forbidden (access denied)\nfoo: error").unwrap();
        assert!(message.starts_with("This source refused access (403)"), "{message}");
        assert!(super::refused_link("Server returned 404 Not Found").unwrap().contains("no longer has"));
        assert!(super::refused_link("Invalid data found when processing input").is_none());
    }
}
