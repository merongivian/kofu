//! Song lyrics for the Music page: timed lyrics (each line with when it's
//! sung) from LRCLIB, the open lyrics database (free, no key); the page
//! follows the song with them. When LRCLIB doesn't have the song, YouTube
//! Music's own lyrics (untimed) are used instead (see `youtube_music`).

use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;

const API: &str = "https://lrclib.net/api";
/// A version this many seconds longer or shorter is another recording.
const LENGTH_SLACK: f64 = 5.0;

/// A line of lyrics: when it starts (seconds; none when untimed).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LyricLine {
    pub start: Option<f64>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Lyrics {
    /// Lines have their times (the page can follow the song).
    pub timed: bool,
    /// Where they're from ("LRCLIB", "YouTube Music · LyricFind"…).
    pub source: String,
    pub lines: Vec<LyricLine>,
}

pub struct Lrclib {
    client: reqwest::Client,
}

impl Lrclib {
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent("Kofu/0.1 (Japanese learning app)")
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self { client })
    }

    /// A song's lyrics, timed if LRCLIB has them so (the recording whose
    /// length matches, when known), else untimed; none if it doesn't have
    /// the song.
    pub async fn find(&self, artist: &str, title: &str, duration: Option<u32>) -> Result<Option<Lyrics>> {
        let found: Value = self
            .client
            .get(format!("{API}/search"))
            .query(&[("artist_name", artist), ("track_name", title)])
            .send()
            .await
            .context("couldn't reach LRCLIB")?
            .json()
            .await
            .context("reading LRCLIB's answer")?;
        let results = found.as_array().cloned().unwrap_or_default();
        let length_ok = |entry: &Value| match (duration, entry.get("duration").and_then(Value::as_f64)) {
            (Some(want), Some(got)) => (f64::from(want) - got).abs() <= LENGTH_SLACK,
            _ => true,
        };
        let synced = |entry: &Value| entry.get("syncedLyrics").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty());
        let plain = |entry: &Value| entry.get("plainLyrics").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty());
        // Timed and the same length; timed at all; untimed.
        let best = results
            .iter()
            .find(|e| synced(e) && length_ok(e))
            .or_else(|| if duration.is_none() { results.iter().find(|e| synced(e)) } else { None })
            .or_else(|| results.iter().find(|e| plain(e) && length_ok(e)));
        let Some(best) = best else { return Ok(None) };
        if let Some(text) = best.get("syncedLyrics").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
            let lines = parse_lrc(text);
            if !lines.is_empty() {
                return Ok(Some(Lyrics { timed: true, source: "LRCLIB".into(), lines }));
            }
        }
        let text = best.get("plainLyrics").and_then(Value::as_str).unwrap_or_default();
        Ok(Some(untimed(text, "LRCLIB")))
    }
}

/// Untimed lyrics from plain text (blank lines dropped).
pub fn untimed(text: &str, source: &str) -> Lyrics {
    Lyrics {
        timed: false,
        source: source.to_string(),
        lines: text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| LyricLine { start: None, text: l.to_string() })
            .collect(),
    }
}

/// LRC: "[mm:ss.xx]text" lines (a line can have several times), metadata
/// tags ("[ar:…]") and empty lines skipped; in time order.
pub fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            if let Some(time) = parse_time(&stripped[..end]) {
                times.push(time);
            }
            rest = stripped[end + 1..].trim_start();
        }
        let words = rest.trim();
        if words.is_empty() {
            continue;
        }
        for start in times {
            lines.push(LyricLine { start: Some(start), text: words.to_string() });
        }
    }
    lines.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    lines
}

/// "mm:ss.xx" (or "mm:ss") in seconds; none for tags like "ar:Name".
fn parse_time(tag: &str) -> Option<f64> {
    let (minutes, seconds) = tag.split_once(':')?;
    let minutes: f64 = minutes.trim().parse().ok()?;
    let seconds: f64 = seconds.trim().parse().ok()?;
    Some(minutes * 60.0 + seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lrc() {
        let lines = parse_lrc("[ar:Someone]\n[00:12.50] 夢ならば\n[00:05.00][01:05.00]繰り返し\n[00:20.00]\n");
        assert_eq!(
            lines,
            vec![
                LyricLine { start: Some(5.0), text: "繰り返し".into() },
                LyricLine { start: Some(12.5), text: "夢ならば".into() },
                LyricLine { start: Some(65.0), text: "繰り返し".into() },
            ]
        );
    }

    #[test]
    fn reads_plain_text() {
        let lyrics = untimed("一行目\n\n二行目\n", "Somewhere");
        assert!(!lyrics.timed);
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.lines[1].start, None);
    }
}
