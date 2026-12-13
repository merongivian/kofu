//! A word's pronunciation, recorded by a native speaker: from
//! JapanesePod101's word audio (the source Yomitan uses by default), asked
//! for each time (word and reading), nothing kept but what a mined card
//! saves. Words it has no recording for get a stand-in clip ("not
//! available"), recognized by its content.

use std::time::Duration;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

const URL: &str = "https://assets.languagepod101.com/dictionary/japanese/audiomp3.php";
/// SHA-256 of the clip it answers with when it has no recording.
const MISSING: &str = "ae6398b5a27bc8c0a771df6c907ade794be15518174773c58c7c7ddd17098906";

/// The recording of `expression` read as `reading` (an MP3), if there is
/// one; none: no recording of it (the app's own voice can say it).
pub async fn recording(expression: &str, reading: &str) -> Result<Option<Vec<u8>>> {
    let reading = if reading.trim().is_empty() { expression } else { reading };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .context("starting the download")?;
    let response = client
        .get(URL)
        .query(&[("kanji", expression), ("kana", reading)])
        .send()
        .await
        .context("getting the word's audio")?;
    if !response.status().is_success() {
        return Ok(None);
    }
    let bytes = response.bytes().await.context("getting the word's audio")?;
    if bytes.is_empty() || hex(&Sha256::digest(&bytes)) == MISSING {
        return Ok(None);
    }
    Ok(Some(bytes.to_vec()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    /// A word with a recording, and one without. Run by hand (online).
    #[tokio::test]
    #[ignore]
    async fn recordings() {
        let found = super::recording("一言", "ひとこと").await.unwrap();
        assert!(found.is_some_and(|b| b.len() > 1000));
        assert!(super::recording("ほげふがぴよ", "ほげふがぴよ").await.unwrap().is_none());
    }
}
