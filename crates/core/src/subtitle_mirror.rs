//! Free Japanese subtitles without an API key: the Kitsunekko mirror on
//! GitHub (Ajatt-Tools/kitsunekko-mirror), ~8,000 anime and drama titles,
//! updated every few hours.
//!
//! Layout: `subtitles/<category>/<show>/{files…, .kitsuinfo.json}` where the
//! info file carries the show's AniList ID. We cache the list of show folders
//! (a handful of GitHub API calls per day), match folders by title, confirm by
//! AniList ID, and download files from raw.githubusercontent.com.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::identity::{MediaIdentity, MediaKind};
use crate::subtitle_sources::{guess_from_filename, SubtitleCandidate};

const REPO: &str = "Ajatt-Tools/kitsunekko-mirror";
const BRANCH: &str = "main";
const INDEX_MAX_AGE: Duration = Duration::from_secs(24 * 3600);
const CATEGORIES: &[&str] = &["anime_tv", "anime_movie", "drama_tv", "drama_movie"];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Show {
    category: String,
    name: String,
    /// Git tree SHA: listing a folder by SHA is one API call.
    sha: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Index {
    fetched_at: u64,
    shows: Vec<Show>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent("Kotoba/0.1 (Japanese video player)")
        .timeout(Duration::from_secs(30))
        .build()?)
}

async fn github(path: &str) -> Result<Value> {
    let response = client()?
        .get(format!("https://api.github.com/repos/{REPO}/{path}"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("contacting GitHub")?;
    match response.status().as_u16() {
        200 => Ok(response.json().await?),
        403 | 429 => bail!("GitHub rate limit reached for the subtitle mirror — try again within the hour"),
        code => bail!("GitHub answered {code}"),
    }
}

async fn tree(sha: &str) -> Result<Vec<Value>> {
    Ok(github(&format!("git/trees/{sha}")).await?["tree"].as_array().cloned().unwrap_or_default())
}

async fn load_index(cache: &Path) -> Result<Index> {
    if let Some(index) = std::fs::read(cache)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Index>(&bytes).ok())
        .filter(|index| now().saturating_sub(index.fetched_at) < INDEX_MAX_AGE.as_secs() && !index.shows.is_empty())
    {
        return Ok(index);
    }

    let root = tree(BRANCH).await?;
    let subtitles = root
        .iter()
        .find(|e| e["path"] == "subtitles")
        .and_then(|e| e["sha"].as_str())
        .context("mirror layout changed: no subtitles folder")?
        .to_string();
    let mut shows = Vec::new();
    for category in tree(&subtitles).await? {
        let Some(name) = category["path"].as_str().filter(|n| CATEGORIES.contains(n)) else { continue };
        let Some(sha) = category["sha"].as_str() else { continue };
        for show in tree(sha).await? {
            if show["type"] != "tree" {
                continue;
            }
            if let (Some(show_name), Some(show_sha)) = (show["path"].as_str(), show["sha"].as_str()) {
                shows.push(Show { category: name.to_string(), name: show_name.to_string(), sha: show_sha.to_string() });
            }
        }
    }
    let index = Index { fetched_at: now(), shows };
    if let Ok(bytes) = serde_json::to_vec(&index) {
        let _ = std::fs::write(cache, bytes);
    }
    Ok(index)
}

/// Lowercase alphanumerics only (keeps kana/kanji): "DEATH NOTE" == "Death-Note".
fn normalize(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Season spellings reduced to the bare number, the way archives name
/// folders: "Season 3", "Season3", "3rd Season", "第3期" → "3".
fn plain_seasons(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c),
            _ => c,
        })
        .collect();
    let text = text.replace('第', " ").replace('期', " ");
    let words: Vec<&str> = text.split_whitespace().collect();
    let ordinal = |w: &str| {
        let lower = w.to_lowercase();
        ["st", "nd", "rd", "th"]
            .iter()
            .find_map(|suffix| lower.strip_suffix(suffix).filter(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit())).map(str::to_string))
    };
    let is_season = |w: &str| w.eq_ignore_ascii_case("season");
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let word = words[i];
        let lower = word.to_lowercase();
        let next = words.get(i + 1).copied();
        if let Some(number) = ordinal(word).filter(|_| next.is_some_and(is_season)) {
            out.push(number); // "3rd Season"
            i += 2;
        } else if is_season(word) && next.is_some_and(|n| n.chars().all(|c| c.is_ascii_digit())) {
            out.push(next.unwrap_or_default().to_string()); // "Season 3"
            i += 2;
        } else if let Some(digits) = lower.strip_prefix("season").filter(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit())) {
            out.push(digits.to_string()); // "Season3"
            i += 1;
        } else {
            out.push(word.to_string());
            i += 1;
        }
    }
    out.join(" ")
}

/// 0..=100 similarity between a folder name and a title.
pub(crate) fn score(folder: &str, title: &str) -> u32 {
    let (folder, title) = (plain_seasons(folder), plain_seasons(title));
    let (folder, title) = (folder.as_str(), title.as_str());
    let (a, b) = (normalize(folder), normalize(title));
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    if a == b {
        return 100;
    }
    if a.contains(&b) || b.contains(&a) {
        let (short, long) = if a.len() < b.len() { (a.len(), b.len()) } else { (b.len(), a.len()) };
        return 50 + (40 * short / long) as u32;
    }
    let words = |s: &str| -> std::collections::HashSet<String> {
        s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
    };
    let (wa, wb) = (words(folder), words(title));
    let shared = wa.intersection(&wb).count();
    let total = wa.union(&wb).count().max(1);
    (45 * shared / total) as u32
}

fn categories_for(identity: &MediaIdentity) -> &'static [&'static str] {
    match (identity.is_anime(), identity.kind) {
        (true, MediaKind::Movie) => &["anime_movie", "anime_tv"],
        (true, _) => &["anime_tv", "anime_movie"],
        (false, MediaKind::Movie) => &["drama_movie", "anime_movie"],
        (false, MediaKind::Series) => &["drama_tv", "anime_tv"],
        _ => CATEGORIES,
    }
}

async fn kitsuinfo(show: &Show) -> Option<Value> {
    let url = raw_url(show, ".kitsuinfo.json");
    let response = client().ok()?.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json().await.ok()
}

fn raw_url(show: &Show, file: &str) -> String {
    let encode = |s: &str| urlencoding::encode(s).into_owned();
    format!(
        "https://raw.githubusercontent.com/{REPO}/{BRANCH}/subtitles/{}/{}/{}",
        encode(&show.category),
        encode(&show.name),
        encode(file)
    )
}

/// Episode number of a subtitle file name, including bracket styles like
/// `[LiouMing][DEATH NOTE][01][XVID 704x396].jp.ssa`.
pub fn episode_of(name: &str) -> Option<u32> {
    if let Some(episode) = guess_from_filename(name).episode {
        return Some(episode);
    }
    name.split(|c: char| matches!(c, '[' | ']' | '(' | ')' | ' ' | '_' | '.' | '-'))
        .find(|token| (1..=3).contains(&token.len()) && token.chars().all(|c| c.is_ascii_digit()))
        .and_then(|token| token.parse().ok())
}

/// Subtitle files for `identity` from the mirror, best first.
pub async fn search(identity: &MediaIdentity, cache: &Path) -> Result<Vec<SubtitleCandidate>> {
    let index = load_index(cache).await?;
    let categories = categories_for(identity);
    let mut titles: Vec<&str> = vec![identity.title.as_str()];
    titles.extend(identity.alt_titles.iter().map(String::as_str));

    let mut ranked: Vec<(u32, &Show)> = index
        .shows
        .iter()
        .filter(|show| categories.contains(&show.category.as_str()))
        .map(|show| (titles.iter().map(|t| score(&show.name, t)).max().unwrap_or(0), show))
        .filter(|(score, _)| *score >= 40)
        .collect();
    // Preferred category first, then similarity.
    ranked.sort_by(|a, b| {
        let cat = |s: &Show| categories.iter().position(|c| *c == s.category).unwrap_or(9);
        b.0.cmp(&a.0).then(cat(a.1).cmp(&cat(b.1)))
    });

    // Confirm by AniList ID when we know it; otherwise trust a strong title match.
    let mut chosen = None;
    for (score, show) in ranked.iter().take(6) {
        match identity.anilist {
            Some(anilist) => {
                if let Some(info) = kitsuinfo(show).await {
                    if info["anilist_id"].as_u64() == Some(anilist) {
                        chosen = Some(*show);
                        break;
                    }
                }
            }
            None if *score >= 80 => {
                chosen = Some(*show);
                break;
            }
            None => {}
        }
    }
    // Known AniList ID but no folder carries it: fall back to an exact title.
    if chosen.is_none() {
        chosen = ranked.first().filter(|(score, _)| *score >= 95).map(|(_, show)| *show);
    }
    let Some(show) = chosen else { return Ok(Vec::new()) };

    let is_movie = identity.kind == MediaKind::Movie || show.category.ends_with("movie");
    let mut candidates: Vec<SubtitleCandidate> = tree(&show.sha)
        .await?
        .into_iter()
        .filter_map(|file| {
            let name = file["path"].as_str()?.to_string();
            let ext = name.rsplit('.').next()?.to_lowercase();
            if !matches!(ext.as_str(), "ass" | "ssa" | "srt" | "vtt") {
                return None;
            }
            if !is_movie {
                if let Some(episode) = identity.episode {
                    if episode_of(&name) != Some(episode) {
                        return None;
                    }
                }
            }
            Some(SubtitleCandidate {
                source: "kitsunekko",
                entry: show.name.clone(),
                url: raw_url(show, &name),
                size: file["size"].as_u64().unwrap_or(0),
                file_name: name,
                archive: false,
            })
        })
        .collect();
    // Netflix/Amazon-timed .srt first (cleanest text), then .ass/.ssa.
    candidates.sort_by(|a, b| {
        let rank = |c: &SubtitleCandidate| {
            let lower = c.file_name.to_lowercase();
            let web = lower.contains("netflix") || lower.contains("amazon") || lower.contains("web");
            (!web, !lower.ends_with(".srt"))
        };
        rank(a).cmp(&rank(b)).then(a.file_name.cmp(&b.file_name))
    });
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn season_spellings_match() {
        assert_eq!(score("Shingeki no Kyojin 3", "Shingeki no Kyojin Season 3"), 100);
        assert_eq!(score("Shingeki no Kyojin 3 Part 2", "Shingeki no Kyojin Season 3 Part 2"), 100);
        assert_eq!(score("Jujutsu Kaisen 2", "Jujutsu Kaisen 2nd Season"), 100);
        assert_eq!(score("Oshi no Ko 2", "【推しの子】 第2期"), score("Oshi no Ko 2", "【推しの子】 2"));
        assert_eq!(score("Kusuriya no Hitorigoto 2", "Kusuriya no Hitorigoto Season2"), 100);
        // A different season is still a different show.
        assert!(score("Shingeki no Kyojin 2", "Shingeki no Kyojin Season 3") < 80);
    }

    #[test]
    fn episodes_from_subtitle_names() {
        assert_eq!(episode_of("DEATH NOTE - 01 [Re-Timed for Netflix(US)].srt"), Some(1));
        assert_eq!(episode_of("[LiouMing][DEATH NOTE][12][XVID 704x396].jp.ssa"), Some(12));
        assert_eq!(episode_of("[zza] Death Note - 24 [1080p.x265].ssa"), Some(24));
    }

    #[test]
    fn title_scores() {
        assert_eq!(score("DEATH NOTE", "Death Note"), 100);
        assert!(score("DEATH NOTE Rewrite", "Death Note") < 100);
        assert!(score("Dead Mount Death Play", "Death Note") < 40);
    }
}
