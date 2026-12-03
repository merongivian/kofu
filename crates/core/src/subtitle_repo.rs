//! Free Japanese subtitles from the JP-Subtitles repo on GitHub
//! (Matchoo95/JP-Subtitles): ~1,000 folders of Japanese dramas, anime and
//! Netflix shows, mostly as .srt.
//!
//! Layout: `<show folder>/[subfolder/]<files>`, folders named in Japanese
//! (`あまちゃん`), English, or `English - 日本語`, with seasons as suffixes
//! (`Doctor-X２nd`). There are no database IDs, so folders are matched by
//! title (strictly). The full file list is one GitHub API call; we only
//! refetch it when the branch's latest commit changes, checked once a day.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::identity::{MediaIdentity, MediaKind};
use crate::subtitle_mirror::{episode_of, score};
use crate::subtitle_sources::{guess_from_filename, SubtitleCandidate};

const REPO: &str = "Matchoo95/JP-Subtitles";
const BRANCH: &str = "master";
const CHECK_EVERY: Duration = Duration::from_secs(24 * 3600);
/// No IDs to confirm with, so only near-exact title matches count.
const MIN_SCORE: u32 = 80;

#[derive(Debug, Default, Serialize, Deserialize)]
struct Index {
    checked_at: u64,
    commit: String,
    /// (path, size) of every subtitle file.
    files: Vec<(String, u64)>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

async fn github(path: &str) -> Result<Value> {
    let response = reqwest::Client::builder()
        .user_agent("Kotoba/0.1 (Japanese video player)")
        .timeout(Duration::from_secs(30))
        .build()?
        .get(format!("https://api.github.com/repos/{REPO}/{path}"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("contacting GitHub")?;
    match response.status().as_u16() {
        200 => Ok(response.json().await?),
        403 | 429 => bail!("GitHub rate limit reached — try again within the hour"),
        code => bail!("GitHub answered {code}"),
    }
}

fn is_subtitle(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_lowercase();
    matches!(ext.as_str(), "srt" | "ass" | "ssa" | "vtt")
}

async fn load_index(cache: &Path) -> Result<Index> {
    let cached = std::fs::read(cache).ok().and_then(|b| serde_json::from_slice::<Index>(&b).ok());
    if let Some(index) = &cached {
        if now().saturating_sub(index.checked_at) < CHECK_EVERY.as_secs() && !index.files.is_empty() {
            return Ok(cached.unwrap());
        }
    }

    // One call tells us whether anything changed since the last full listing.
    let commit = match github(&format!("commits/{BRANCH}")).await {
        Ok(body) => body["sha"].as_str().unwrap_or_default().to_string(),
        // Offline or rate-limited: an old list beats none.
        Err(err) => return cached.filter(|i| !i.files.is_empty()).ok_or(err),
    };
    let mut index = match cached {
        Some(index) if index.commit == commit && !index.files.is_empty() => index,
        _ => {
            let tree = github(&format!("git/trees/{BRANCH}?recursive=1")).await?;
            let files = tree["tree"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|e| e["type"] == "blob")
                .filter_map(|e| Some((e["path"].as_str()?.to_string(), e["size"].as_u64().unwrap_or(0))))
                .filter(|(path, _)| path.contains('/') && is_subtitle(path))
                .collect();
            Index { checked_at: 0, commit, files }
        }
    };
    index.checked_at = now();
    if let Ok(bytes) = serde_json::to_vec(&index) {
        let _ = std::fs::write(cache, bytes);
    }
    Ok(index)
}

/// Full-width ASCII (`２nd`, `＃03`, `９９．９`) to plain ASCII.
fn halfwidth(text: &str) -> String {
    text.chars()
        .map(|c| match c as u32 {
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            0x3000 => ' ',
            _ => c,
        })
        .collect()
}

/// A folder's season suffix (`2nd`, `Season 3`) and its name without it.
fn split_season(folder: &str) -> (String, Option<u32>) {
    let name = halfwidth(folder);
    let lower = name.to_lowercase();
    for suffix in ["st", "nd", "rd", "th"] {
        if let Some(head) = lower.trim_end().strip_suffix(suffix) {
            let digits: String = head.chars().rev().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && digits.len() <= 2 {
                let season = digits.chars().rev().collect::<String>().parse().ok();
                return (name[..head.len() - digits.len()].trim().to_string(), season);
            }
        }
    }
    if let Some(pos) = lower.rfind("season") {
        let season = lower[pos + 6..].trim().parse().ok();
        if season.is_some() {
            return (name[..pos].trim().to_string(), season);
        }
    }
    (name, None)
}

/// Names a folder goes by: `Erased - 僕だけがいない街` is both.
fn folder_titles(name: &str) -> Vec<String> {
    let mut titles = vec![name.to_string()];
    titles.extend(name.split(" - ").map(|part| part.trim().to_string()).filter(|p| !p.is_empty()));
    titles
}

/// Episode of a file name, reading `＃03` and full-width digits too.
fn file_episode(path: &str) -> Option<u32> {
    let name = path.rsplit('/').next().unwrap_or(path);
    episode_of(&halfwidth(name).replace('#', " "))
}

/// Subtitle files for `identity` from the repo, best first.
pub async fn search(identity: &MediaIdentity, cache: &Path) -> Result<Vec<SubtitleCandidate>> {
    let index = load_index(cache).await?;
    let mut titles: Vec<&str> = vec![identity.title.as_str()];
    titles.extend(identity.alt_titles.iter().map(String::as_str));

    let mut folders: BTreeMap<&str, Vec<&(String, u64)>> = BTreeMap::new();
    for file in &index.files {
        if let Some((folder, _)) = file.0.split_once('/') {
            folders.entry(folder).or_default().push(file);
        }
    }

    // Best title match; a season suffix must agree with the episode's season.
    let best = folders
        .iter()
        .filter_map(|(folder, files)| {
            let (name, season) = split_season(folder);
            if let (Some(want), Some(have)) = (identity.season, season) {
                if want != have {
                    return None;
                }
            }
            let score = folder_titles(&name)
                .iter()
                .flat_map(|f| titles.iter().map(move |t| score(f, t)))
                .max()
                .unwrap_or(0);
            // A season-1 request prefers the folder without a suffix or "1st".
            let season_bonus = u32::from(season == identity.season || (season.is_none() && identity.season == Some(1)));
            (score >= MIN_SCORE).then_some(((score, season_bonus), *folder, files))
        })
        .max_by_key(|(rank, _, _)| *rank);
    let Some((_, folder, files)) = best else { return Ok(Vec::new()) };

    let is_movie = identity.kind == MediaKind::Movie;
    let mut candidates: Vec<SubtitleCandidate> = files
        .iter()
        .filter(|(path, _)| {
            if is_movie {
                return true;
            }
            let guess = guess_from_filename(path);
            if let (Some(want), Some(have)) = (identity.season, guess.season) {
                if want != have {
                    return false;
                }
            }
            match identity.episode {
                Some(episode) => file_episode(path) == Some(episode),
                None => true,
            }
        })
        .map(|(path, size)| SubtitleCandidate {
            source: "jp-subtitles",
            entry: folder.to_string(),
            file_name: path.rsplit('/').next().unwrap_or(path).to_string(),
            url: format!(
                "https://raw.githubusercontent.com/{REPO}/{BRANCH}/{}",
                path.split('/').map(|s| urlencoding::encode(s).into_owned()).collect::<Vec<_>>().join("/")
            ),
            size: *size,
            archive: false,
        })
        .collect();
    candidates.sort_by_key(|c| (!c.file_name.to_lowercase().ends_with(".srt"), c.file_name.clone()));
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seasons_from_folder_names() {
        assert_eq!(split_season("Doctor-X２nd"), ("Doctor-X".into(), Some(2)));
        assert_eq!(split_season("DOCTORS～最強の名医～３rd"), ("DOCTORS~最強の名医~".into(), Some(3)));
        assert_eq!(split_season("あまちゃん"), ("あまちゃん".into(), None));
        assert_eq!(split_season("Ozark Season 2"), ("Ozark".into(), Some(2)));
    }

    #[test]
    fn episodes_from_file_names() {
        assert_eq!(file_episode("Nのために/Nのために＃03.srt"), Some(3));
        assert_eq!(file_episode("ATARU/ATARU＃11.srt"), Some(11));
        assert_eq!(file_episode("13 Reasons Why - 13の理由/13の理由/13の理由.S01E05.JA.srt"), Some(5));
    }

    #[test]
    fn folder_names_split_both_languages() {
        let titles = folder_titles("Erased - 僕だけがいない街");
        assert!(titles.iter().any(|t| score(t, "僕だけがいない街") == 100));
        assert!(titles.iter().any(|t| score(t, "Erased") == 100));
    }
}
