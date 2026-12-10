//! A manga series' information from AniList (score, genres, status,
//! volumes…), found by its title: manga sources give little of it. Only a
//! confident match counts (the same title, or nearly, in any of AniList's
//! spellings); otherwise nothing is shown rather than another series'.

use anyhow::Result;
use serde::Serialize;
use serde_json::{json, Value};

use crate::episodes::key;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SeriesInfo {
    pub anilist_id: u64,
    /// AniList's title (Japanese when it has it).
    pub title: String,
    /// Average score out of 100.
    pub score: Option<u32>,
    pub genres: Vec<String>,
    /// "Finished", "Publishing"…
    pub status: Option<String>,
    pub volumes: Option<u32>,
    pub chapters: Option<u32>,
    pub year: Option<u32>,
    pub url: String,
}

const QUERY: &str = r#"query ($search: String) {
  Page(perPage: 6) {
    media(search: $search, type: MANGA) {
      id title { romaji english native } synonyms averageScore genres status
      volumes chapters startDate { year } siteUrl countryOfOrigin
    }
  }
}"#;

/// The series these titles name (a source's title, Japanese or romaji), if
/// AniList has it for sure.
pub async fn find(title: &str) -> Result<Option<SeriesInfo>> {
    let body = crate::anime_catalog::anilist(QUERY, json!({ "search": title })).await?;
    let candidates = body["data"]["Page"]["media"].as_array().cloned().unwrap_or_default();
    Ok(best_match(title, &candidates))
}

/// The candidate whose title (any spelling) is the wanted one, or nearly
/// (one contains the other, most of it): Japanese ones first.
fn best_match(wanted: &str, candidates: &[Value]) -> Option<SeriesInfo> {
    let wanted = key(wanted);
    if wanted.chars().count() < 2 {
        return None;
    }
    let names = |media: &Value| -> Vec<String> {
        let t = &media["title"];
        let mut out: Vec<String> = ["native", "romaji", "english"].iter().filter_map(|k| t[k].as_str().map(key)).collect();
        out.extend(media["synonyms"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(key)));
        out.retain(|n| !n.is_empty());
        out
    };
    let fits = |name: &str| {
        if name == wanted {
            return 2;
        }
        let (short, long) = if name.chars().count() < wanted.chars().count() { (name, wanted.as_str()) } else { (wanted.as_str(), name) };
        let ratio = short.chars().count() as f64 / long.chars().count().max(1) as f64;
        u8::from(long.contains(short) && ratio >= 0.6)
    };
    let mut best: Option<(u8, bool, &Value)> = None;
    for media in candidates {
        let fit = names(media).iter().map(|n| fits(n)).max().unwrap_or(0);
        if fit == 0 {
            continue;
        }
        let japanese = media["countryOfOrigin"].as_str() == Some("JP");
        if best.is_none_or(|(f, j, _)| (fit, japanese) > (f, j)) {
            best = Some((fit, japanese, media));
        }
    }
    let media = best?.2;
    let number = |v: &Value| v.as_u64().map(|n| n as u32);
    let t = &media["title"];
    Some(SeriesInfo {
        anilist_id: media["id"].as_u64()?,
        title: t["native"].as_str().or(t["romaji"].as_str()).unwrap_or_default().to_string(),
        score: number(&media["averageScore"]),
        genres: media["genres"].as_array().into_iter().flatten().filter_map(|g| g.as_str().map(str::to_string)).collect(),
        status: media["status"].as_str().map(|s| {
            match s {
                "FINISHED" => "Finished",
                "RELEASING" => "Publishing",
                "NOT_YET_RELEASED" => "Not yet published",
                "CANCELLED" => "Cancelled",
                "HIATUS" => "On hiatus",
                other => other,
            }
            .to_string()
        }),
        volumes: number(&media["volumes"]),
        chapters: number(&media["chapters"]),
        year: number(&media["startDate"]["year"]),
        url: media["siteUrl"].as_str().unwrap_or_default().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(id: u64, native: &str, romaji: &str, country: &str) -> Value {
        json!({ "id": id, "title": { "native": native, "romaji": romaji, "english": null }, "synonyms": [],
                "averageScore": 80, "genres": ["Romance"], "status": "RELEASING", "volumes": 3, "chapters": null,
                "startDate": { "year": 2023 }, "siteUrl": format!("https://anilist.co/manga/{id}"), "countryOfOrigin": country })
    }

    #[test]
    fn matches_the_same_title_in_any_spelling() {
        let found = [media(1, "恋の果てまで", "Koi no Hate Made", "JP"), media(2, "恋", "Koi", "JP")];
        assert_eq!(best_match("Koi no Hate Made", &found).unwrap().anilist_id, 1);
        assert_eq!(best_match("恋の果てまで", &found).unwrap().anilist_id, 1);
        let info = best_match("恋の果てまで", &found).unwrap();
        assert_eq!((info.status.as_deref(), info.volumes, info.year), (Some("Publishing"), Some(3), Some(2023)));
    }

    #[test]
    fn another_series_is_not_a_match() {
        // Search results that only share a word: nothing, not a guess.
        let found = [media(3, "恋は雨上がりのように", "Koi wa Ameagari no You ni", "JP")];
        assert!(best_match("おうちで恋が待ってる", &found).is_none());
        // Nearly the same (a subtitle more): still the series.
        let found = [media(4, "おうちで恋が待ってる", "Ouchi de Koi ga Matteru", "JP")];
        assert_eq!(best_match("おうちで恋が待ってる！", &found).unwrap().anilist_id, 4);
    }

    #[test]
    fn japanese_wins_a_tie() {
        let found = [media(5, "Dear", "Dear", "KR"), media(6, "Dear", "Dear", "JP")];
        assert_eq!(best_match("Dear", &found).unwrap().anilist_id, 6);
    }

    /// Network: `cargo test -p jp_tv_core manga_info -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn real_titles() {
        for title in ["おうちで恋が待ってる", "Koi no Hate Made, Yayami no Ou ni Sarawarete", "ワンピース"] {
            println!("{title}: {:?}", find(title).await.unwrap());
        }
    }
}
