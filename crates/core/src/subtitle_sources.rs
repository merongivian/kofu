//! Online Japanese subtitles. Jimaku.cc is the main source of Japanese anime
//! (and some drama) subtitles; its API needs a free per-user key.
//!
//! Also: guessing title/episode from release file names, decoding subtitle
//! files (UTF-8/UTF-16/Shift-JIS), and pulling the right episode out of zips.

use std::io::Read;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::identity::{MediaIdentity, MediaKind};
use crate::subtitles::{self, Cue};

const JIMAKU: &str = "https://jimaku.cc/api";
const USER_AGENT: &str = "Kotoba/0.1 (Japanese video player; subtitle lookup)";
const SUBTITLE_EXTENSIONS: &[&str] = &["ass", "ssa", "srt", "vtt"];

/// What we know about the playing video, for searching subtitles.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MediaContext {
    /// Show/movie title, e.g. "Frieren" or "Sousou no Frieren".
    pub title: String,
    pub episode: Option<u32>,
    pub season: Option<u32>,
    /// Episode count matters less for movies; used to tell Jimaku.
    pub is_movie: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubtitleCandidate {
    pub source: &'static str,
    /// The show entry it belongs to (e.g. "Sousou no Frieren").
    pub entry: String,
    pub file_name: String,
    pub url: String,
    pub size: u64,
    /// .zip archives get unpacked; the episode file inside is chosen at load.
    pub archive: bool,
}

#[derive(Deserialize)]
struct JimakuEntry {
    id: i64,
    name: String,
    #[serde(default)]
    english_name: Option<String>,
    #[serde(default)]
    japanese_name: Option<String>,
}

#[derive(Deserialize)]
struct JimakuFile {
    name: String,
    url: String,
    #[serde(default)]
    size: u64,
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(30))
        .build()?)
}

fn extension(name: &str) -> String {
    name.rsplit('.').next().unwrap_or("").to_lowercase()
}

async fn jimaku_get<T: for<'de> Deserialize<'de>>(api_key: &str, url: &str) -> Result<T> {
    let response = client()?
        .get(url)
        .header("Authorization", api_key)
        .send()
        .await
        .context("contacting jimaku.cc")?;
    match response.status().as_u16() {
        200 => Ok(response.json().await.context("reading jimaku.cc response")?),
        401 | 403 => bail!("Jimaku rejected the API key — check it in Settings → Subtitles"),
        429 => bail!("Jimaku rate limit reached — try again in a minute"),
        code => bail!("jimaku.cc answered {code}"),
    }
}

/// Check a Jimaku API key with one small search. An error says why
/// ("…rejected the API key…" when it's wrong).
pub async fn check_jimaku_key(api_key: &str) -> Result<String> {
    let _: serde_json::Value = jimaku_get(api_key.trim(), &format!("{JIMAKU}/entries/search?anime=true&query=a")).await?;
    Ok("Connected".to_string())
}

/// Find Japanese subtitle files on Jimaku, best first. Exact IDs first
/// (AniList for anime, TMDB for dramas/films); the title only as a fallback.
pub async fn search_jimaku(api_key: &str, identity: &MediaIdentity) -> Result<Vec<SubtitleCandidate>> {
    let mut entries: Vec<JimakuEntry> = Vec::new();
    if let Some(anilist) = identity.anilist {
        entries = jimaku_get(api_key, &format!("{JIMAKU}/entries/search?anilist_id={anilist}")).await?;
    }
    if entries.is_empty() {
        if let Some(tmdb) = identity.tmdb {
            let kind = if identity.kind == MediaKind::Movie { "movie" } else { "tv" };
            for anime in ["false", "true"] {
                entries = jimaku_get(api_key, &format!("{JIMAKU}/entries/search?anime={anime}&tmdb_id={kind}:{tmdb}"))
                    .await?;
                if !entries.is_empty() {
                    break;
                }
            }
        }
    }
    let title = identity.title.trim();
    if entries.is_empty() && !title.is_empty() {
        let query = urlencoding::encode(title);
        let order = if identity.is_anime() || identity.kind == MediaKind::Unknown { ["true", "false"] } else { ["false", "true"] };
        for anime in order {
            entries = jimaku_get(api_key, &format!("{JIMAKU}/entries/search?anime={anime}&query={query}")).await?;
            if !entries.is_empty() {
                break;
            }
        }
    }
    if entries.is_empty() && title.is_empty() && identity.anilist.is_none() && identity.tmdb.is_none() {
        bail!("nothing to search for — enter a title");
    }

    let is_movie = identity.kind == MediaKind::Movie;
    let mut candidates = Vec::new();
    for entry in entries.into_iter().take(3) {
        let mut url = format!("{JIMAKU}/entries/{}/files", entry.id);
        if let (Some(episode), false) = (identity.episode, is_movie) {
            url.push_str(&format!("?episode={episode}"));
        }
        let files: Vec<JimakuFile> = jimaku_get(api_key, &url).await.unwrap_or_default();
        let label = entry
            .english_name
            .clone()
            .filter(|n| !n.is_empty())
            .or(entry.japanese_name.clone())
            .map(|alt| format!("{} ({alt})", entry.name))
            .unwrap_or(entry.name.clone());
        for file in files {
            let ext = extension(&file.name);
            let archive = ext == "zip";
            if !archive && !SUBTITLE_EXTENSIONS.contains(&ext.as_str()) {
                continue; // .rar/.7z/.sup can't be used here
            }
            candidates.push(SubtitleCandidate {
                source: "jimaku",
                entry: label.clone(),
                file_name: file.name,
                url: file.url,
                size: file.size,
                archive,
            });
        }
        if !candidates.is_empty() {
            break; // first matching show is the one
        }
    }

    // Single files before archives; ASS (usually the official/retimed
    // Netflix/Amazon rips) before SRT; then by name for stable order.
    candidates.sort_by(|a, b| {
        a.archive
            .cmp(&b.archive)
            .then(rank_ext(&a.file_name).cmp(&rank_ext(&b.file_name)))
            .then(a.file_name.cmp(&b.file_name))
    });
    Ok(candidates)
}

fn rank_ext(name: &str) -> u8 {
    match extension(name).as_str() {
        "srt" => 0, // Netflix/Amazon WEB rips, usually the cleanest text
        "ass" | "ssa" => 1,
        "vtt" => 2,
        _ => 3,
    }
}

/// Download a candidate and parse it into cues (unzipping when needed).
pub async fn load_candidate(
    api_key: Option<&str>,
    candidate_url: &str,
    file_name: &str,
    episode: Option<u32>,
) -> Result<(String, Vec<Cue>)> {
    let mut request = client()?.get(candidate_url);
    if let Some(key) = api_key {
        if candidate_url.starts_with("https://jimaku.cc/") {
            request = request.header("Authorization", key);
        }
    }
    let response = request.send().await.context("downloading subtitles")?.error_for_status()?;
    let bytes = response.bytes().await?.to_vec();

    if extension(file_name) == "zip" {
        let (inner, data) = pick_from_zip(&bytes, episode)?;
        let cues = subtitles::parse(&decode_text(&data));
        if cues.is_empty() {
            bail!("{inner} has no subtitle lines");
        }
        return Ok((inner, cues));
    }
    let cues = subtitles::parse(&decode_text(&bytes));
    if cues.is_empty() {
        bail!("{file_name} has no subtitle lines");
    }
    Ok((file_name.to_string(), cues))
}

/// The subtitle file for `episode` inside a season zip.
fn pick_from_zip(bytes: &[u8], episode: Option<u32>) -> Result<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("reading zip")?;
    let names: Vec<String> = (0..archive.len())
        .filter_map(|i| archive.by_index(i).ok().and_then(|f| f.name().ok().map(|n| n.to_string())))
        .filter(|n| SUBTITLE_EXTENSIONS.contains(&extension(n).as_str()))
        .collect();
    if names.is_empty() {
        bail!("the archive contains no .ass/.srt/.vtt files");
    }
    let chosen = match episode {
        Some(ep) => names
            .iter()
            .find(|n| guess_from_filename(n.rsplit('/').next().unwrap_or(n)).episode == Some(ep))
            .cloned()
            .ok_or_else(|| anyhow!("no file for episode {ep} in the archive"))?,
        None if names.len() == 1 => names[0].clone(),
        None => bail!("the archive has {} files; can't tell which episode", names.len()),
    };
    let mut data = Vec::new();
    archive.by_name(&chosen)?.read_to_end(&mut data)?;
    Ok((chosen.rsplit('/').next().unwrap_or(&chosen).to_string(), data))
}

/// Subtitle bytes → text. Japanese subs come as UTF-8 (± BOM), UTF-16 (common
/// for fansub ASS) or Shift-JIS (older files).
pub fn decode_text(bytes: &[u8]) -> String {
    if let Some((encoding, bom)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding.decode_without_bom_handling(&bytes[bom..]).0.into_owned();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    // UTF-16 without BOM: lots of NUL bytes in alternate positions.
    let nuls_odd = bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count();
    if bytes.len() > 16 && nuls_odd > bytes.len() / 8 {
        return encoding_rs::UTF_16LE.decode_without_bom_handling(bytes).0.into_owned();
    }
    let (text, _, had_errors) = encoding_rs::SHIFT_JIS.decode(bytes);
    if !had_errors {
        return text.into_owned();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Guess title/season/episode from a release name such as
/// `[Group] Sousou no Frieren - 05 (1080p) [ABCD1234].mkv` or
/// `Show.Name.S01E05.1080p.WEB.mkv`.
pub fn guess_from_filename(name: &str) -> MediaContext {
    let stem = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim_end_matches(|c: char| c != '.')
        .trim_end_matches('.');
    let stem = if stem.is_empty() { name } else { stem };

    // Drop [group]/(1080p)/【...】 tags.
    let mut cleaned = String::new();
    let mut depth = 0;
    for c in stem.chars() {
        match c {
            '[' | '(' | '【' => depth += 1,
            ']' | ')' | '】' if depth > 0 => depth -= 1,
            _ if depth == 0 => cleaned.push(c),
            _ => {}
        }
    }
    let spaced = cleaned.replace(['.', '_'], " ");
    let words: Vec<&str> = spaced.split_whitespace().collect();

    let mut title_end = words.len();
    let mut season = None;
    let mut episode = None;
    for (i, word) in words.iter().enumerate() {
        let upper = word.to_uppercase();
        // S01E05 / S1E5
        if let Some(rest) = upper.strip_prefix('S') {
            if let Some((s, e)) = rest.split_once('E') {
                if let (Ok(s), Ok(e)) = (s.parse(), e.trim_end_matches(|c: char| !c.is_ascii_digit()).parse()) {
                    season = Some(s);
                    episode = Some(e);
                    title_end = title_end.min(i);
                    break;
                }
            }
        }
        // 01x05 (season x episode)
        if let Some((s, e)) = upper.split_once('X') {
            if let (Ok(s), Ok(e)) = (s.parse::<u32>(), e.parse::<u32>()) {
                season = Some(s);
                episode = Some(e);
                title_end = title_end.min(if i > 0 && words[i - 1] == "-" { i - 1 } else { i });
                break;
            }
        }
        // E05 / EP05 / 第5話
        let digits = upper.trim_start_matches("EP").trim_start_matches('E');
        if (upper.starts_with('E')) && !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
            episode = digits.parse().ok();
            title_end = title_end.min(i);
            break;
        }
        // "Title - 05" (the usual fansub form)
        if *word == "-" {
            if let Some(next) = words.get(i + 1) {
                let num = next.trim_end_matches(|c: char| !c.is_ascii_digit());
                if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) && num.len() <= 4 {
                    episode = num.parse().ok();
                    title_end = title_end.min(i);
                    break;
                }
            }
        }
        if let Some(n) = word.strip_prefix('第').and_then(|w| w.strip_suffix('話')) {
            episode = n.parse().ok();
            title_end = title_end.min(i);
            break;
        }
    }
    // Bare trailing number: "Show Name 05 1080p"
    if episode.is_none() {
        for (i, word) in words.iter().enumerate().skip(1) {
            if word.len() <= 3 && word.chars().all(|c| c.is_ascii_digit()) {
                episode = word.parse().ok();
                title_end = title_end.min(i);
                break;
            }
        }
    }
    // Quality/source words end the title even without an episode (movies).
    const NOISE: &[&str] = &["1080P", "720P", "2160P", "480P", "WEB", "WEBRIP", "WEB-DL", "BLURAY", "BDRIP", "HEVC", "X264", "X265", "AAC", "FLAC"];
    if let Some(i) = words.iter().position(|w| NOISE.contains(&w.to_uppercase().as_str())) {
        title_end = title_end.min(i);
    }

    let title = words[..title_end.min(words.len())]
        .join(" ")
        .trim_matches(|c: char| c == '-' || c.is_whitespace())
        .to_string();
    MediaContext { title, episode, season, is_movie: episode.is_none() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_release_names() {
        let g = guess_from_filename("[Group] Sousou no Frieren - 05 (1080p) [ABCD1234].mkv");
        assert_eq!((g.title.as_str(), g.episode), ("Sousou no Frieren", Some(5)));

        let g = guess_from_filename("Shingeki.no.Kyojin.S02E07.1080p.WEB.H264.mkv");
        assert_eq!((g.title.as_str(), g.season, g.episode), ("Shingeki no Kyojin", Some(2), Some(7)));

        let g = guess_from_filename("[Group] Spy x Family - 12 [1080p][Multiple Subtitle].mkv");
        assert_eq!((g.title.as_str(), g.episode), ("Spy x Family", Some(12)));

        let g = guess_from_filename("Sen to Chihiro no Kamikakushi (2001) [BluRay 1080p].mkv");
        assert_eq!((g.title.as_str(), g.episode), ("Sen to Chihiro no Kamikakushi", None));

        let g = guess_from_filename("Death Note - 01x01");
        assert_eq!((g.title.as_str(), g.season, g.episode), ("Death Note", Some(1), Some(1)));

        let g = guess_from_filename("Hunter x Hunter (2011) - 001 [BD 1080p].mkv");
        assert_eq!((g.title.as_str(), g.episode), ("Hunter x Hunter", Some(1)));
    }

    #[test]
    fn decodes_japanese_encodings() {
        let text = "今日はいい天気";
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode(text);
        assert_eq!(decode_text(&sjis), text);

        let mut utf16: Vec<u8> = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_text(&utf16), text);
        assert_eq!(decode_text(text.as_bytes()), text);
    }
}
