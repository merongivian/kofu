//! Which artists are foreign: MusicBrainz (the open music database) records
//! each artist's country. The Music page shows Japanese music only; many
//! Japanese artists have Latin names (YOASOBI, tricot) and many aren't in
//! MusicBrainz, so only artists it places in another country (and in no
//! case in Japan) are taken out; those it doesn't know stay.
//!
//! MusicBrainz asks for at most one request a second: requests here wait
//! their turn, and one asks about many names at once.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::Value;

const API: &str = "https://musicbrainz.org/ws/2/artist";
/// Names asked about in one request (few: a name matches many artists, and
/// one answer holds at most 100).
const PER_REQUEST: usize = 10;
/// Time between requests (MusicBrainz's limit is one a second).
const SPACING: Duration = Duration::from_millis(1100);
/// Tries per request while MusicBrainz is busy.
const RETRIES: usize = 4;

pub struct MusicBrainz {
    client: reqwest::Client,
    /// When the last request was sent.
    last: tokio::sync::Mutex<Option<Instant>>,
}

impl MusicBrainz {
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent("Kofu/0.1 (Japanese learning app)")
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self { client, last: tokio::sync::Mutex::new(None) })
    }

    /// Which of `artists` are foreign: MusicBrainz has an artist of that
    /// name (or alias) from another country, and none from Japan. A credit
    /// ("A feat. B") goes by its lead artist; names in kana/kanji aren't
    /// asked about. The answer holds the credits as given.
    pub async fn foreign(&self, artists: &[String]) -> Result<Vec<String>> {
        let lead = |artist: &str| artist_parts(artist).into_iter().next().unwrap_or_default();
        let mut names: Vec<String> = Vec::new();
        for artist in artists {
            let name = lead(artist);
            if !written_in_japanese(&name) && !name.is_empty() && !names.iter().any(|n| key(n) == key(&name)) {
                names.push(name);
            }
        }
        // Per name asked: seen from Japan, seen from elsewhere.
        let mut japan: HashSet<String> = HashSet::new();
        let mut elsewhere: HashSet<String> = HashSet::new();
        for chunk in names.chunks(PER_REQUEST) {
            let wanted: HashSet<String> = chunk.iter().map(|n| key(n)).collect();
            let terms: Vec<String> = chunk
                .iter()
                .flat_map(|name| {
                    let quoted = quote(name);
                    [format!("artist:{quoted}"), format!("alias:{quoted}")]
                })
                .collect();
            for artist in self.search(&terms.join(" OR ")).await? {
                let country = artist.get("country").and_then(Value::as_str).unwrap_or("");
                let area = artist.pointer("/area/name").and_then(Value::as_str).unwrap_or("");
                for name in names_of(&artist) {
                    let k = key(&name);
                    if !wanted.contains(&k) {
                        continue;
                    }
                    if country == "JP" || area == "Japan" {
                        japan.insert(k);
                    } else if !country.is_empty() {
                        elsewhere.insert(k);
                    }
                }
            }
        }
        let is_foreign = |name: &str| elsewhere.contains(&key(name)) && !japan.contains(&key(name));
        let mut out: Vec<String> = artists.iter().filter(|a| is_foreign(&lead(a))).cloned().collect();
        out.dedup();
        Ok(out)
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
    fn splits_credits() {
        assert_eq!(artist_parts("YOASOBI feat. Ado & tricot"), vec!["YOASOBI", "Ado", "tricot"]);
    }

    #[test]
    fn reads_scripts() {
        assert!(written_in_japanese("米津玄師"));
        assert!(written_in_japanese("あいみょん"));
        assert!(!written_in_japanese("tricot"));
        assert_eq!(key("Mrs. GREEN APPLE"), "mrsgreenapple");
    }

    #[test]
    fn quotes_for_the_query() {
        assert_eq!(quote(r#"A "B" \C"#), r#""A \"B\" \\C""#);
    }
}
