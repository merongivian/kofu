//! TMDB (themoviedb.org): the widest source for Japanese live-action TV and
//! films — late-night dramas, variety shows and small films that TVmaze and
//! Wikidata miss, with full episode lists and IMDb ids (which stream add-ons
//! need).
//!
//! The key comes from Settings, else the app's own ([`APP_KEY`], or
//! `KOTOBA_TMDB_KEY` at build time to swap it). Both kinds TMDB hands out
//! work: the short v3 "API key" and the long v4 "Read Access Token".
//!
//! This product uses the TMDB API but is not endorsed or certified by TMDB.

use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::addons::{MetaDetail, VideoEntry};

const API: &str = "https://api.themoviedb.org/3";
const IMAGES: &str = "https://image.tmdb.org/t/p";
/// TMDB genre ids for unscripted TV: Reality, Talk, Documentary.
const UNSCRIPTED: &[u64] = &[10764, 10767, 99];
/// News: left out, like TVmaze's news shows.
const NEWS: u64 = 10763;
/// Animation: anime has its own catalog (AniList).
const ANIMATION: u64 = 16;
/// Most search results worth an extra request each (for the IMDb id).
const SEARCH_LIMIT: usize = 20;

/// Kotoba's own TMDB key, registered for non-commercial use. Like Jellyfin,
/// Kodi and MediaElch, it ships in the source: a desktop app can't hide it
/// anyway. Users can override it in Settings (e.g. if it's ever disabled).
const APP_KEY: &str = "b9dbed19d2f158c0b6d8c71da734c035";

/// The key built into this copy of the app, if any.
pub fn builtin_key() -> Option<&'static str> {
    option_env!("KOTOBA_TMDB_KEY")
        .unwrap_or(APP_KEY)
        .trim()
        .split_whitespace()
        .next()
        .filter(|key| !key.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tv,
    Movie,
}

impl Kind {
    fn path(self) -> &'static str {
        match self {
            Kind::Tv => "tv",
            Kind::Movie => "movie",
        }
    }
}

/// A Japanese title found by search.
#[derive(Debug, Clone)]
pub struct Found {
    pub tmdb: u64,
    pub kind: Kind,
    /// English (or romanised) title.
    pub name: String,
    /// Original Japanese title.
    pub original: Option<String>,
    pub overview: Option<String>,
    pub poster: Option<String>,
    pub year: Option<String>,
    pub imdb: Option<String>,
    /// Reality, talk or documentary rather than drama.
    pub unscripted: bool,
}

impl Found {
    /// The id the rest of the app uses: IMDb when known (stream add-ons look
    /// titles up by it), else `tmdb:<id>`.
    pub fn id(&self) -> String {
        self.imdb.clone().unwrap_or_else(|| format!("tmdb:{}", self.tmdb))
    }
}

pub struct Tmdb {
    key: String,
    client: reqwest::Client,
}

impl Tmdb {
    pub fn new(key: &str) -> Result<Self> {
        Ok(Self {
            key: key.trim().to_string(),
            client: reqwest::Client::builder()
                .user_agent("Kotoba/0.1 (Japanese video player)")
                .timeout(Duration::from_secs(20))
                .build()?,
        })
    }

    /// Check the key with one small request ("TMDB rejected the API key"
    /// when it's wrong).
    pub async fn check(&self) -> Result<String> {
        self.get("/configuration", &[]).await?;
        Ok("Connected".to_string())
    }

    async fn get(&self, path: &str, params: &[(&str, &str)]) -> Result<Value> {
        let mut attempt = 0;
        let response = loop {
            let mut request = self.client.get(format!("{API}{path}")).query(params);
            // v4 tokens are JWTs (eyJ…) sent as a bearer token; v3 keys go in the query.
            request = if self.key.starts_with("eyJ") {
                request.bearer_auth(&self.key)
            } else {
                request.query(&[("api_key", self.key.as_str())])
            };
            let response = request.send().await.context("contacting TMDB")?;
            // Rate limited (about 40 requests a second): wait and retry.
            if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS && attempt < 3 {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            break response;
        };
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!("TMDB rejected the API key");
        }
        if !status.is_success() {
            anyhow::bail!("TMDB answered {status}");
        }
        response.json().await.context("reading TMDB's answer")
    }

    /// Japanese-language live-action series and films matching `query`
    /// (titles in any language, Japanese included).
    pub async fn search(&self, query: &str) -> Result<Vec<Found>> {
        let body = self
            .get("/search/multi", &[("query", query), ("language", "en-US"), ("include_adult", "false")])
            .await?;
        let mut found: Vec<Found> = body["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(parse_result)
            .take(SEARCH_LIMIT)
            .collect();
        // IMDb ids, all at once.
        let ids = futures_util::future::join_all(found.iter().map(|f| self.imdb_id(f.kind, f.tmdb))).await;
        for (item, imdb) in found.iter_mut().zip(ids) {
            item.imdb = imdb;
        }
        Ok(found)
    }

    /// The best-known Japanese-language live-action series or films, up to
    /// `pages` × 20, with IMDb ids filled in (8 lookups at a time). Series by
    /// popularity (brings up domestic variety and dramas); films by vote
    /// count, since film popularity is full of 10-vote spikes (often
    /// softcore pink films).
    pub async fn discover(&self, kind: Kind, pages: u32) -> Result<Vec<Found>> {
        let media_type = kind.path();
        let order = match kind {
            Kind::Tv => "popularity.desc",
            Kind::Movie => "vote_count.desc",
        };
        let mut found = Vec::new();
        for page in 1..=pages {
            let page_text = page.to_string();
            let body = self
                .get(
                    &format!("/discover/{media_type}"),
                    &[
                        ("with_original_language", "ja"),
                        ("without_genres", "16"),
                        ("sort_by", order),
                        ("include_adult", "false"),
                        ("language", "en-US"),
                        ("page", &page_text),
                    ],
                )
                .await?;
            for result in body["results"].as_array().into_iter().flatten() {
                let mut result = result.clone();
                result["media_type"] = Value::from(media_type);
                found.extend(parse_result(&result));
            }
            if u64::from(page) >= body["total_pages"].as_u64().unwrap_or(0) {
                break;
            }
        }
        // Owned ids, not borrows of `found`: keeps the future Send for spawn.
        let targets: Vec<(Kind, u64)> = found.iter().map(|f| (f.kind, f.tmdb)).collect();
        let mut ids: Vec<Option<String>> = Vec::with_capacity(targets.len());
        for chunk in targets.chunks(8) {
            let lookups = chunk.iter().map(|(kind, id)| self.imdb_id(*kind, *id));
            ids.extend(futures_util::future::join_all(lookups).await);
        }
        for (item, imdb) in found.iter_mut().zip(ids) {
            item.imdb = imdb;
        }
        Ok(found)
    }

    pub async fn imdb_id(&self, kind: Kind, tmdb: u64) -> Option<String> {
        let body = self.get(&format!("/{}/{tmdb}/external_ids", kind.path()), &[]).await.ok()?;
        imdb_from(&body)
    }

    /// TMDB's entry for an IMDb id.
    pub async fn find_imdb(&self, imdb: &str) -> Result<Option<(Kind, u64)>> {
        let body = self.get(&format!("/find/{imdb}"), &[("external_source", "imdb_id")]).await?;
        let first = |key: &str| body[key].as_array().and_then(|list| list.first()).and_then(|r| r["id"].as_u64());
        Ok(first("tv_results").map(|id| (Kind::Tv, id)).or_else(|| first("movie_results").map(|id| (Kind::Movie, id))))
    }

    /// A series with every episode. Episode ids use the IMDb id when TMDB
    /// knows it (`tt…:season:episode`, what stream add-ons expect), else
    /// `tmdb:<id>:season:episode`. `id` is what the meta itself is called.
    pub async fn series(&self, tmdb: u64, id: &str) -> Result<MetaDetail> {
        let show = self
            .get(&format!("/tv/{tmdb}"), &[("language", "en-US"), ("append_to_response", "external_ids")])
            .await?;
        let base = imdb_from(&show["external_ids"]).unwrap_or_else(|| format!("tmdb:{tmdb}"));
        let seasons: Vec<u64> = show["seasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s["season_number"].as_u64())
            .filter(|n| *n > 0) // season 0 = specials
            .collect();

        // Up to 20 seasons per request.
        let mut videos = Vec::new();
        for chunk in seasons.chunks(20) {
            let append = chunk.iter().map(|n| format!("season/{n}")).collect::<Vec<_>>().join(",");
            let body = self
                .get(&format!("/tv/{tmdb}"), &[("language", "en-US"), ("append_to_response", &append)])
                .await?;
            for n in chunk {
                videos.extend(episodes(&body[format!("season/{n}")], &base));
            }
        }
        Ok(MetaDetail {
            id: id.to_string(),
            ty: "series".to_string(),
            name: title(&show, "name").unwrap_or_default(),
            description: text(&show["overview"]),
            videos,
        })
    }

    /// The names torrents may use: the original (Japanese) title, its
    /// romaji, then the English one. Duplicates and long-winded alternates
    /// (special-episode names) left out.
    pub async fn titles(&self, kind: Kind, tmdb: u64) -> Result<Vec<String>> {
        let body = self
            .get(&format!("/{}/{tmdb}", kind.path()), &[("language", "en-US"), ("append_to_response", "alternative_titles")])
            .await?;
        let (name, original, list) = match kind {
            Kind::Tv => ("name", "original_name", "results"),
            Kind::Movie => ("title", "original_title", "titles"),
        };
        let alternates: Vec<(String, String, String)> = body["alternative_titles"][list]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| {
                Some((
                    t["iso_3166_1"].as_str()?.to_string(),
                    text(&t["title"])?,
                    t["type"].as_str().unwrap_or_default().to_lowercase(),
                ))
            })
            .collect();
        let romaji = alternates
            .iter()
            .filter(|(country, title, kind)| country == "JP" && (kind == "romaji" || title.is_ascii()))
            .map(|(_, title, _)| title.clone());
        let mut titles: Vec<String> = Vec::new();
        for title in title(&body, original).into_iter().chain(romaji).chain(title(&body, name)) {
            let short = title.chars().count() <= 40;
            if short && !titles.iter().any(|t| t.eq_ignore_ascii_case(&title)) {
                titles.push(title);
            }
        }
        Ok(titles)
    }

    /// Streaming services (TMDB provider ids) that include a title in a
    /// subscription in `country` (two-letter code), from TMDB's "where to
    /// watch" data (JustWatch).
    /// Every name a show or film goes by: original, English, alternative
    /// titles and translations in every language ("El viaje de Chihiro",
    /// "La città incantata"…). To recognise its releases, which are often
    /// named in the uploader's language (and many keep the Japanese audio).
    pub async fn names(&self, kind: Kind, tmdb: u64) -> Result<Vec<String>> {
        Ok(self.names_and_seasons(kind, tmdb).await?.names)
    }

    /// A title's names (as [`Tmdb::names`]) and, for a series, its seasons
    /// and latest aired episode, from one request.
    pub async fn names_and_seasons(&self, kind: Kind, tmdb: u64) -> Result<NamesAndSeasons> {
        let body = self
            .get(
                &format!("/{}/{tmdb}", kind.path()),
                &[("language", "en-US"), ("append_to_response", "alternative_titles,translations")],
            )
            .await?;
        let (name, original, list, field) = match kind {
            Kind::Tv => ("name", "original_name", "results", "name"),
            Kind::Movie => ("title", "original_title", "titles", "title"),
        };
        let alternatives = body["alternative_titles"][list].as_array().into_iter().flatten().filter_map(|t| text(&t["title"]));
        let translations =
            body["translations"]["translations"].as_array().into_iter().flatten().filter_map(|t| text(&t["data"][field]));
        let mut names: Vec<String> = Vec::new();
        for title in title(&body, original).into_iter().chain(title(&body, name)).chain(alternatives).chain(translations) {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(&title)) {
                names.push(title);
            }
        }
        let number = |v: &Value| v.as_u64().and_then(|n| u32::try_from(n).ok());
        let seasons = body["seasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| Some((number(&s["season_number"])?, number(&s["episode_count"])?)))
            .collect();
        let last = &body["last_episode_to_air"];
        let last_aired = number(&last["season_number"]).zip(number(&last["episode_number"]));
        Ok(NamesAndSeasons { names, seasons, last_aired })
    }

    pub async fn providers(&self, kind: Kind, tmdb: u64, country: &str) -> Result<Vec<u64>> {
        let body = self.get(&format!("/{}/{tmdb}/watch/providers", kind.path()), &[]).await?;
        let country = country.to_ascii_uppercase();
        Ok(body["results"][country.as_str()]["flatrate"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["provider_id"].as_u64())
            .collect())
    }

    pub async fn movie(&self, tmdb: u64, id: &str) -> Result<MetaDetail> {
        let movie = self.get(&format!("/movie/{tmdb}"), &[("language", "en-US")]).await?;
        Ok(MetaDetail {
            id: id.to_string(),
            ty: "movie".to_string(),
            name: title(&movie, "title").unwrap_or_default(),
            description: text(&movie["overview"]),
            videos: Vec::new(),
        })
    }
}

/// See [`Tmdb::names_and_seasons`].
#[derive(Debug, Clone, Default)]
pub struct NamesAndSeasons {
    pub names: Vec<String>,
    /// (season number, episode count); season 0 is specials.
    pub seasons: Vec<(u32, u32)>,
    /// (season, episode) of the latest episode aired.
    pub last_aired: Option<(u32, u32)>,
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn title(value: &Value, key: &str) -> Option<String> {
    text(&value[key])
}

fn imdb_from(external_ids: &Value) -> Option<String> {
    text(&external_ids["imdb_id"]).filter(|id| id.starts_with("tt"))
}

fn image(path: &Value, size: &str) -> Option<String> {
    text(path).map(|path| format!("{IMAGES}/{size}{path}"))
}

/// A search hit, when it's Japanese-language live action.
fn parse_result(result: &Value) -> Option<Found> {
    let kind = match result["media_type"].as_str()? {
        "tv" => Kind::Tv,
        "movie" => Kind::Movie,
        _ => return None,
    };
    if result["original_language"].as_str()? != "ja" {
        return None;
    }
    let genres: Vec<u64> = result["genre_ids"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
    if genres.contains(&ANIMATION) || (kind == Kind::Tv && genres.contains(&NEWS)) {
        return None;
    }
    let (name_key, original_key, date_key) = match kind {
        Kind::Tv => ("name", "original_name", "first_air_date"),
        Kind::Movie => ("title", "original_title", "release_date"),
    };
    let name = title(result, name_key)?;
    let original = title(result, original_key).filter(|o| o != &name);
    Some(Found {
        tmdb: result["id"].as_u64()?,
        kind,
        name,
        original,
        overview: text(&result["overview"]),
        poster: image(&result["poster_path"], "w342"),
        year: text(&result[date_key]).and_then(|date| date.get(..4).map(str::to_string)),
        imdb: None,
        unscripted: genres.iter().any(|g| UNSCRIPTED.contains(g)),
    })
}

fn episodes(season: &Value, base: &str) -> Vec<VideoEntry> {
    season["episodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|ep| {
            let season = ep["season_number"].as_u64()? as u32;
            let number = ep["episode_number"].as_u64()? as u32;
            Some(VideoEntry {
                id: format!("{base}:{season}:{number}"),
                name: None,
                title: text(&ep["name"]),
                season: Some(season),
                episode: Some(number),
                released: text(&ep["air_date"]),
                thumbnail: image(&ep["still_path"], "w300"),
                overview: text(&ep["overview"]),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_japanese_live_action_only() {
        let drama = json!({"media_type": "tv", "id": 1, "name": "Midnight Diner", "original_name": "深夜食堂",
            "original_language": "ja", "genre_ids": [18], "first_air_date": "2009-10-10", "poster_path": "/p.jpg"});
        let found = parse_result(&drama).unwrap();
        assert_eq!(found.original.as_deref(), Some("深夜食堂"));
        assert_eq!(found.year.as_deref(), Some("2009"));
        assert_eq!(found.poster.as_deref(), Some("https://image.tmdb.org/t/p/w342/p.jpg"));
        assert!(!found.unscripted);
        assert_eq!(found.id(), "tmdb:1");

        let variety = json!({"media_type": "tv", "id": 2, "name": "Gaki no Tsukai", "original_language": "ja", "genre_ids": [10764]});
        assert!(parse_result(&variety).unwrap().unscripted);

        let anime = json!({"media_type": "tv", "id": 3, "name": "X", "original_language": "ja", "genre_ids": [16]});
        assert!(parse_result(&anime).is_none());
        let korean = json!({"media_type": "tv", "id": 4, "name": "Y", "original_language": "ko", "genre_ids": [18]});
        assert!(parse_result(&korean).is_none());
        let person = json!({"media_type": "person", "id": 5, "name": "Z", "original_language": "ja"});
        assert!(parse_result(&person).is_none());
    }

    #[test]
    fn episode_ids_follow_the_base() {
        let season = json!({"episodes": [
            {"season_number": 1, "episode_number": 1, "name": "Pilot", "air_date": "2009-10-10", "still_path": "/s.jpg"},
            {"season_number": 1, "episode_number": 2, "name": ""}
        ]});
        let videos = episodes(&season, "tt1234567");
        assert_eq!(videos[0].id, "tt1234567:1:1");
        assert_eq!(videos[0].thumbnail.as_deref(), Some("https://image.tmdb.org/t/p/w300/s.jpg"));
        assert_eq!(videos[1].title, None);
        assert_eq!(episodes(&season, "tmdb:9")[1].id, "tmdb:9:1:2");
    }

    #[test]
    fn imdb_ids_must_look_like_imdb() {
        assert_eq!(imdb_from(&json!({"imdb_id": "tt0944947"})).as_deref(), Some("tt0944947"));
        assert_eq!(imdb_from(&json!({"imdb_id": ""})), None);
        assert_eq!(imdb_from(&json!({"imdb_id": null})), None);
    }
}
