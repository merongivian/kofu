//! Which artists are Japanese: MusicBrainz (the open music database) records
//! each artist's country. The Music page shows Japanese music only, and
//! many Japanese artists have Latin names (YOASOBI, tricot), so a name
//! alone can't tell.
//!
//! MusicBrainz asks for at most one request a second: requests here wait
//! their turn, and one asks about many names at once.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::Value;

const API: &str = "https://musicbrainz.org/ws/2/artist";
/// Names asked about in one request.
const PER_REQUEST: usize = 20;
/// Time between requests (MusicBrainz's limit is one a second).
const SPACING: Duration = Duration::from_millis(1100);
/// Tries per request while MusicBrainz is busy.
const RETRIES: usize = 4;

pub struct MusicBrainz {
    client: reqwest::Client,
    /// When the last request was sent.
    last: tokio::sync::Mutex<Option<Instant>>,
}

/// The artists known to be Japanese (see `is_japanese`).
#[derive(Debug, Clone, Default)]
pub struct JapaneseArtists {
    keys: HashSet<String>,
}

impl JapaneseArtists {
    /// Japanese: written in kana or kanji, or (any of the artists, for
    /// "A, B & C" or "A feat. B") placed in Japan by MusicBrainz.
    pub fn is_japanese(&self, artist: &str) -> bool {
        if written_in_japanese(artist) {
            return true;
        }
        artist_parts(artist).iter().any(|part| self.keys.contains(&key(part)))
    }
}

impl MusicBrainz {
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent("Kofu/0.1 (Japanese learning app)")
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self { client, last: tokio::sync::Mutex::new(None) })
    }

    /// Which of `artists` are Japanese. Names in kana/kanji pass without
    /// asking; the rest are looked up (their names and aliases, country JP).
    pub async fn japanese(&self, artists: &[String]) -> Result<JapaneseArtists> {
        let mut names: Vec<String> = Vec::new();
        for artist in artists {
            for part in artist_parts(artist) {
                if !written_in_japanese(&part) && !part.is_empty() && !names.iter().any(|n| key(n) == key(&part)) {
                    names.push(part);
                }
            }
        }
        let mut found = JapaneseArtists::default();
        for chunk in names.chunks(PER_REQUEST) {
            let terms: Vec<String> = chunk
                .iter()
                .flat_map(|name| {
                    let quoted = quote(name);
                    [format!("artist:{quoted}"), format!("alias:{quoted}")]
                })
                .collect();
            let query = format!("({}) AND country:JP", terms.join(" OR "));
            for artist in self.search(&query).await? {
                for name in names_of(&artist) {
                    found.keys.insert(key(&name));
                }
            }
        }
        Ok(found)
    }

    /// One search, after its turn (retried, waiting longer each time, while
    /// MusicBrainz says it's busy: it limits bursts).
    async fn search(&self, query: &str) -> Result<Vec<Value>> {
        for attempt in 0..RETRIES {
            {
                let mut last = self.last.lock().await;
                if let Some(at) = *last {
                    let wait = SPACING.saturating_sub(at.elapsed());
                    if !wait.is_zero() {
                        tokio::time::sleep(wait).await;
                    }
                }
                *last = Some(Instant::now());
            }
            let response = self
                .client
                .get(API)
                .query(&[("query", query), ("fmt", "json"), ("limit", "100")])
                .send()
                .await
                .context("couldn't reach MusicBrainz")?;
            let status = response.status();
            if status.as_u16() == 503 && attempt + 1 < RETRIES {
                tokio::time::sleep(Duration::from_millis(1500 * (attempt as u64 + 1))).await;
                continue;
            }
            if !status.is_success() {
                bail!("MusicBrainz answered {status}");
            }
            let value: Value = response.json().await.context("reading MusicBrainz's answer")?;
            return Ok(value.get("artists").and_then(Value::as_array).cloned().unwrap_or_default());
        }
        bail!("MusicBrainz is busy")
    }
}

/// An artist's name, sort name and aliases (any can be how others write it:
/// 米津玄師 / Kenshi Yonezu).
fn names_of(artist: &Value) -> Vec<String> {
    let mut names = Vec::new();
    for field in ["name", "sort-name"] {
        if let Some(name) = artist.get(field).and_then(Value::as_str) {
            names.push(name.to_string());
        }
    }
    if let Some(aliases) = artist.get("aliases").and_then(Value::as_array) {
        names.extend(aliases.iter().filter_map(|a| a.get("name").and_then(Value::as_str).map(str::to_string)));
    }
    names
}

/// The artists in a credit: "A, B & C", "A feat. B", "A × B", "A x B".
fn artist_parts(artist: &str) -> Vec<String> {
    let mut text = artist.to_string();
    for joiner in [" feat. ", " ft. ", " featuring ", " with ", " x ", " X ", "×", "、", ",", "&", "/"] {
        text = text.replace(joiner, "\u{1}");
    }
    text.split('\u{1}').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

/// A name for comparing: letters and digits only, lowercased.
pub fn key(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Any kana or kanji. (Katakana spellings of foreign names, which Japanese
/// stores use, are told apart by the caller where it matters.)
pub fn written_in_japanese(text: &str) -> bool {
    text.chars().any(|c| matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{FF66}'..='\u{FF9D}'))
}

/// A Lucene phrase: in quotes, with quotes and backslashes escaped.
fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_credits_and_reads_scripts() {
        assert_eq!(artist_parts("YOASOBI feat. Ado & tricot"), vec!["YOASOBI", "Ado", "tricot"]);
        assert!(written_in_japanese("米津玄師"));
        assert!(!written_in_japanese("tricot"));
        let mut known = JapaneseArtists::default();
        known.keys.insert(key("tricot"));
        assert!(known.is_japanese("tricot"));
        assert!(known.is_japanese("Someone, tricot"));
        assert!(known.is_japanese("あいみょん"));
        assert!(!known.is_japanese("Ariana Grande"));
    }

    #[test]
    fn quotes_for_the_query() {
        assert_eq!(quote(r#"A "B" \C"#), r#""A \"B\" \\C""#);
    }
}
