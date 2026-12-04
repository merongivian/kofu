//! What exactly is playing, as database IDs rather than a title string.
//!
//! Catalog playback already knows IMDb (Cinemeta) or Kitsu (Anime Kitsu) IDs
//! plus the episode. `resolve` fills in the rest (AniList, MAL, TMDB, TVDB)
//! through ARM (arm.haglund.dev, an open anime ID-mapping service), Kitsu's
//! mapping API and Cinemeta. Files with no catalog entry are parsed from
//! their release name and matched on AniList.
//!
//! Subtitle search then uses exact IDs (Jimaku accepts AniList and TMDB IDs).

use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::subtitle_sources::guess_from_filename;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Anime,
    Series,
    Movie,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MediaIdentity {
    pub kind: MediaKind,
    /// Best display title (romaji for anime when known).
    pub title: String,
    pub imdb: Option<String>,
    pub tmdb: Option<u64>,
    pub tvdb: Option<u64>,
    pub kitsu: Option<u64>,
    pub anilist: Option<u64>,
    pub mal: Option<u64>,
    #[serde(default)]
    pub tvmaze: Option<u64>,
    /// Season as the catalog numbers it (IMDb/TVDB season for series).
    pub season: Option<u32>,
    /// Episode within the season / within the AniList-Kitsu entry for anime.
    pub episode: Option<u32>,
    /// The episode as `season` counts it, when `episode` was remapped to an
    /// anime entry's own numbering (S03E13 → Season 3 Part 2, episode 1).
    #[serde(default)]
    pub tv_episode: Option<u32>,
    /// True once `resolve` ran, so it isn't repeated.
    #[serde(default)]
    pub resolved: bool,
    /// How the identity was found: "catalog", "filename", "manual".
    #[serde(default)]
    pub source: String,
    /// Other names (romaji, English, native, synonyms) for matching
    /// subtitle archives that are organised by title.
    #[serde(default)]
    pub alt_titles: Vec<String>,
}

impl MediaIdentity {
    /// From a Stremio catalog pick: `meta_id` is `tt0877057` or `kitsu:1376`,
    /// `video_id` the episode (`tt0877057:1:5`, `kitsu:1376:5`) or the meta id
    /// for movies.
    pub fn from_stremio(meta_type: &str, meta_id: &str, video_id: Option<&str>, title: &str) -> Self {
        let mut identity = MediaIdentity {
            title: title.to_string(),
            source: "catalog".into(),
            kind: if meta_type == "movie" { MediaKind::Movie } else { MediaKind::Unknown },
            ..Default::default()
        };
        let parts: Vec<&str> = video_id.unwrap_or(meta_id).split(':').collect();
        match parts.as_slice() {
            ["kitsu", id, rest @ ..] => {
                identity.kind = MediaKind::Anime;
                identity.kitsu = id.parse().ok();
                identity.episode = rest.first().and_then(|e| e.parse().ok());
            }
            ["tvmaze", id, rest @ ..] => {
                identity.tvmaze = id.parse().ok();
                identity.season = rest.first().and_then(|s| s.parse().ok());
                identity.episode = rest.get(1).and_then(|e| e.parse().ok());
                identity.kind = MediaKind::Series;
            }
            [imdb, season, episode] if imdb.starts_with("tt") => {
                identity.imdb = Some(imdb.to_string());
                identity.season = season.parse().ok();
                identity.episode = episode.parse().ok();
                if identity.kind == MediaKind::Unknown {
                    identity.kind = MediaKind::Series;
                }
            }
            [imdb] if imdb.starts_with("tt") => {
                identity.imdb = Some(imdb.to_string());
                if identity.kind == MediaKind::Unknown && meta_type == "series" {
                    identity.kind = MediaKind::Series;
                }
            }
            _ => {}
        }
        if identity.kind == MediaKind::Unknown && meta_type == "movie" {
            identity.kind = MediaKind::Movie;
        }
        identity
    }

    /// From a release name such as `[Group] Sousou no Frieren - 05 (1080p).mkv`.
    pub fn from_filename(name: &str) -> Self {
        let guess = guess_from_filename(name);
        MediaIdentity {
            kind: if guess.episode.is_some() { MediaKind::Unknown } else { MediaKind::Movie },
            title: guess.title,
            season: guess.season,
            episode: guess.episode,
            source: "filename".into(),
            ..Default::default()
        }
    }

    pub fn is_anime(&self) -> bool {
        self.kind == MediaKind::Anime || self.anilist.is_some() || self.kitsu.is_some()
    }

    /// e.g. "Death Note · ep 1 · AniList 1535"
    pub fn label(&self) -> String {
        let mut parts = vec![if self.title.is_empty() { "Unknown".to_string() } else { self.title.clone() }];
        match (self.season, self.episode) {
            (Some(s), Some(e)) if !self.is_anime() => parts.push(format!("S{s}E{e}")),
            (_, Some(e)) => parts.push(format!("ep {e}")),
            _ => {}
        }
        if let Some(id) = self.anilist {
            parts.push(format!("AniList {id}"));
        } else if let Some(id) = self.tmdb {
            parts.push(format!("TMDB {id}"));
        } else if let Some(id) = &self.imdb {
            parts.push(id.clone());
        }
        parts.join(" · ")
    }
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent("Kotoba/0.1 (Japanese video player)")
        .timeout(Duration::from_secs(15))
        .build()?)
}

async fn get_json(url: &str) -> Result<Value> {
    let response = client()?.get(url).send().await.with_context(|| format!("GET {url}"))?;
    if !response.status().is_success() {
        bail!("{url} answered {}", response.status());
    }
    Ok(response.json().await?)
}

fn as_u64(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str().and_then(|s| s.parse().ok()))
}

/// Copy ARM's mapping fields onto the identity (never overwriting known ones).
fn apply_arm(identity: &mut MediaIdentity, entry: &Value) {
    identity.anilist = identity.anilist.or_else(|| as_u64(&entry["anilist"]));
    identity.mal = identity.mal.or_else(|| as_u64(&entry["myanimelist"]));
    identity.kitsu = identity.kitsu.or_else(|| as_u64(&entry["kitsu"]));
    identity.tmdb = identity.tmdb.or_else(|| as_u64(&entry["themoviedb"]));
    identity.tvdb = identity.tvdb.or_else(|| as_u64(&entry["thetvdb"]));
    if identity.imdb.is_none() {
        identity.imdb = entry["imdb"].as_str().map(str::to_string);
    }
    if identity.anilist.is_some() || identity.kitsu.is_some() {
        identity.kind = match entry["media"].as_str() {
            Some("MOVIE") if identity.episode.is_none() => MediaKind::Movie,
            _ => MediaKind::Anime,
        };
    }
}

/// For an IMDb show ARM returns one entry per anime season; pick the one for
/// our season (by TVDB, then TMDB season numbering).
fn pick_season<'a>(entries: &'a [Value], season: Option<u32>) -> Option<&'a Value> {
    let season = season.map(u64::from);
    entries
        .iter()
        .find(|e| season.is_some() && as_u64(&e["thetvdb-season"]) == season)
        .or_else(|| entries.iter().find(|e| season.is_some() && as_u64(&e["themoviedb-season"]) == season))
        .or_else(|| (entries.len() == 1).then(|| &entries[0]))
        .or_else(|| season.map_or(entries.first(), |_| None))
}

/// AniList GraphQL title search (free, no key), for file names.
async fn anilist_search(title: &str) -> Result<Option<Value>> {
    let query = "query ($search: String) { Page(perPage: 5) { media(search: $search, type: ANIME) {
        id idMal format episodes seasonYear title { romaji english native } } } }";
    let response = client()?
        .post("https://graphql.anilist.co")
        .json(&json!({ "query": query, "variables": { "search": title } }))
        .send()
        .await
        .context("contacting AniList")?;
    if !response.status().is_success() {
        bail!("AniList answered {}", response.status());
    }
    let body: Value = response.json().await?;
    Ok(body["data"]["Page"]["media"].as_array().and_then(|list| list.first()).cloned())
}

/// Romaji/English/native titles and synonyms of an AniList entry.
async fn anilist_titles(id: u64) -> Result<Vec<String>> {
    let query = "query ($id: Int) { Media(id: $id, type: ANIME) { synonyms title { romaji english native } } }";
    let response = client()?
        .post("https://graphql.anilist.co")
        .json(&json!({ "query": query, "variables": { "id": id } }))
        .send()
        .await
        .context("contacting AniList")?;
    let body: Value = response.json().await?;
    let media = &body["data"]["Media"];
    let mut titles: Vec<String> = ["romaji", "english", "native"]
        .iter()
        .filter_map(|k| media["title"][k].as_str().map(str::to_string))
        .collect();
    titles.extend(media["synonyms"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)));
    Ok(titles)
}

/// Fill in every ID we can. Network failures leave fields empty rather than
/// failing: subtitle search falls back to the title.
pub async fn resolve(identity: MediaIdentity) -> MediaIdentity {
    if identity.resolved {
        return identity;
    }
    // A Kitsu id from the anime catalog already names the exact entry and
    // its own episode; anything else may use TV-style season numbering.
    let exact_entry = identity.kitsu.is_some();
    let mut identity = resolve_ids(identity).await;
    if !exact_entry {
        remap_anime_episode(&mut identity).await;
    }
    if let (Some(anilist), true) = (identity.anilist, identity.alt_titles.is_empty()) {
        if let Ok(titles) = anilist_titles(anilist).await {
            identity.alt_titles = titles;
        }
    }
    // Live action: subtitle archives name dramas in Japanese (あまちゃん), so
    // fetch the Japanese and English names Wikidata keeps for the IMDb id.
    if let (Some(imdb), None, true) = (identity.imdb.clone(), identity.anilist, identity.alt_titles.is_empty()) {
        if let Ok(titles) = wikidata_titles(&imdb).await {
            identity.alt_titles = titles;
        }
    }
    identity
}

/// Anime databases (AniList, Kitsu, and so Jimaku and Kitsunekko's folders)
/// list each season, and each half of a split season, as its own show with
/// its own episode 1. Files and TV databases instead say S03E13, or count
/// episodes across the whole run (episode 50). Find the entry that episode
/// really belongs to: ARM lists every anime entry filed under the same TVDB
/// show, and ani.zip says which TVDB season/episode (and absolute number)
/// each of their episodes is.
async fn remap_anime_episode(identity: &mut MediaIdentity) {
    if identity.kind != MediaKind::Anime {
        return;
    }
    let (Some(tvdb), Some(episode)) = (identity.tvdb, identity.episode) else { return };
    let Ok(Value::Array(entries)) = get_json(&format!("https://arm.haglund.dev/api/v2/thetvdb?id={tvdb}")).await else {
        return;
    };
    let mut anilist_ids: Vec<u64> = entries.iter().filter_map(|e| as_u64(&e["anilist"])).collect();
    anilist_ids.dedup();
    anilist_ids.truncate(30);
    let episodes = futures_util::future::join_all(anilist_ids.iter().map(|id| async move {
        let body = get_json(&format!("https://api.ani.zip/mappings?anilist_id={id}")).await.ok()?;
        Some((*id, body["episodes"].clone()))
    }))
    .await;
    let episodes: Vec<(u64, Value)> = episodes.into_iter().flatten().collect();
    let has_episode = |id: u64, number: u32| {
        episodes.iter().any(|(entry, eps)| *entry == id && eps.get(number.to_string()).is_some())
    };

    let found = match identity.season {
        // TVDB numbering: S03E13.
        Some(season) => find_episode(&episodes, |ep| {
            as_u64(&ep["seasonNumber"]) == Some(season.into()) && as_u64(&ep["episodeNumber"]) == Some(episode.into())
        }),
        // No season: fine if the matched entry has this episode, else it's
        // counted across the whole show.
        None if identity.anilist.is_some_and(|id| has_episode(id, episode)) => None,
        None => find_episode(&episodes, |ep| as_u64(&ep["absoluteEpisodeNumber"]) == Some(episode.into())),
    };
    let Some((anilist, number)) = found else { return };
    if identity.anilist == Some(anilist) && identity.episode == Some(number) {
        return;
    }
    let entry = entries.iter().find(|e| as_u64(&e["anilist"]) == Some(anilist));
    identity.anilist = Some(anilist);
    identity.kitsu = entry.and_then(|e| as_u64(&e["kitsu"]));
    identity.mal = entry.and_then(|e| as_u64(&e["myanimelist"]));
    if identity.season.is_some() {
        identity.tv_episode = identity.episode;
    }
    identity.episode = Some(number);
    // Titles of that entry ("… Season 3"), not of the first season.
    identity.alt_titles.clear();
    if let Ok(titles) = anilist_titles(anilist).await {
        if let Some(first) = titles.first() {
            identity.title = first.clone();
        }
        identity.alt_titles = titles;
    }
}

/// (AniList id, its own episode number) of the first episode matching `wanted`.
fn find_episode(entries: &[(u64, Value)], wanted: impl Fn(&Value) -> bool) -> Option<(u64, u32)> {
    entries.iter().find_map(|(id, episodes)| {
        episodes.as_object()?.iter().find_map(|(key, ep)| {
            let number: u32 = key.parse().ok()?; // skip specials ("S1")
            wanted(ep).then_some((*id, number))
        })
    })
}

/// Japanese and English labels and aliases of the Wikidata item for an IMDb id.
async fn wikidata_titles(imdb: &str) -> Result<Vec<String>> {
    const API: &str = "https://www.wikidata.org/w/api.php";
    let search = get_json(&format!(
        "{API}?action=query&list=search&srsearch=haswbstatement:P345={imdb}&srlimit=1&format=json"
    ))
    .await?;
    let Some(item) = search["query"]["search"][0]["title"].as_str() else { return Ok(Vec::new()) };
    let body = get_json(&format!(
        "{API}?action=wbgetentities&ids={item}&props=labels|aliases&languages=ja|en&format=json"
    ))
    .await?;
    let entity = &body["entities"][item];
    let mut titles = Vec::new();
    for lang in ["ja", "en"] {
        if let Some(label) = entity["labels"][lang]["value"].as_str() {
            titles.push(label.to_string());
        }
        for alias in entity["aliases"][lang].as_array().into_iter().flatten() {
            if let Some(alias) = alias["value"].as_str() {
                titles.push(alias.to_string());
            }
        }
    }
    titles.dedup();
    Ok(titles)
}

async fn resolve_ids(mut identity: MediaIdentity) -> MediaIdentity {
    identity.resolved = true;

    // Anime from the Kitsu catalog: one ARM call gives everything.
    if let Some(kitsu) = identity.kitsu {
        match get_json(&format!("https://arm.haglund.dev/api/v2/ids?source=kitsu&id={kitsu}")).await {
            Ok(entry) if entry.is_object() => apply_arm(&mut identity, &entry),
            _ => {
                // Fallback: Kitsu's own mappings.
                if let Ok(body) = get_json(&format!("https://kitsu.io/api/edge/anime/{kitsu}/mappings")).await {
                    for mapping in body["data"].as_array().into_iter().flatten() {
                        let site = mapping["attributes"]["externalSite"].as_str().unwrap_or("");
                        let id = as_u64(&mapping["attributes"]["externalId"]);
                        match site {
                            "anilist/anime" => identity.anilist = identity.anilist.or(id),
                            "myanimelist/anime" => identity.mal = identity.mal.or(id),
                            _ => {}
                        }
                    }
                }
            }
        }
        identity.kind = MediaKind::Anime;
        return identity;
    }

    // TVmaze-only shows (from the built-in Japan catalog): TVmaze knows the
    // IMDb/TVDB ids when they exist.
    if let (Some(tvmaze), None) = (identity.tvmaze, &identity.imdb) {
        if let Ok(show) = get_json(&format!("https://api.tvmaze.com/shows/{tvmaze}")).await {
            identity.imdb = show["externals"]["imdb"].as_str().map(str::to_string);
            identity.tvdb = identity.tvdb.or_else(|| as_u64(&show["externals"]["thetvdb"]));
            if identity.title.is_empty() {
                identity.title = show["name"].as_str().unwrap_or_default().to_string();
            }
        }
    }

    // IMDb title: is it anime? ARM knows; otherwise Cinemeta gives TMDB/TVDB.
    if let Some(imdb) = identity.imdb.clone() {
        if let Ok(Value::Array(entries)) = get_json(&format!("https://arm.haglund.dev/api/v2/imdb?id={imdb}")).await {
            if let Some(entry) = pick_season(&entries, identity.season) {
                apply_arm(&mut identity, entry);
            }
        }
        if identity.tmdb.is_none() || identity.tvdb.is_none() {
            let ty = if identity.kind == MediaKind::Movie { "movie" } else { "series" };
            if let Ok(body) = get_json(&format!("https://v3-cinemeta.strem.io/meta/{ty}/{imdb}.json")).await {
                identity.tmdb = identity.tmdb.or_else(|| as_u64(&body["meta"]["moviedb_id"]));
                identity.tvdb = identity.tvdb.or_else(|| as_u64(&body["meta"]["tvdb_id"]));
            }
        }
        return identity;
    }

    // Only a title (file name, manual search): match it on AniList.
    if !identity.title.is_empty() {
        if let Ok(Some(media)) = anilist_search(&identity.title).await {
            identity.anilist = as_u64(&media["id"]);
            identity.mal = as_u64(&media["idMal"]);
            if let Some(romaji) = media["title"]["romaji"].as_str() {
                identity.title = romaji.to_string();
            }
            identity.kind = match media["format"].as_str() {
                Some("MOVIE") => MediaKind::Movie,
                _ => MediaKind::Anime,
            };
            if let Some(anilist) = identity.anilist {
                if let Ok(entry) = get_json(&format!("https://arm.haglund.dev/api/v2/ids?source=anilist&id={anilist}")).await {
                    if entry.is_object() {
                        apply_arm(&mut identity, &entry);
                    }
                }
            }
        }
    }
    identity
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stremio_ids() {
        let id = MediaIdentity::from_stremio("series", "kitsu:1376", Some("kitsu:1376:5"), "Death Note");
        assert_eq!((id.kind, id.kitsu, id.episode), (MediaKind::Anime, Some(1376), Some(5)));

        let id = MediaIdentity::from_stremio("series", "tt0877057", Some("tt0877057:1:3"), "Death Note");
        assert_eq!((id.imdb.as_deref(), id.season, id.episode), (Some("tt0877057"), Some(1), Some(3)));

        let id = MediaIdentity::from_stremio("series", "tvmaze:8722", Some("tvmaze:8722:2:3"), "Terrace House");
        assert_eq!((id.tvmaze, id.season, id.episode), (Some(8722), Some(2), Some(3)));

        let id = MediaIdentity::from_stremio("movie", "tt0245429", None, "Spirited Away");
        assert_eq!((id.kind, id.imdb.as_deref(), id.episode), (MediaKind::Movie, Some("tt0245429"), None));
    }

    #[test]
    fn arm_season_pick() {
        let entries = vec![
            json!({"anilist": 16498, "thetvdb-season": 1}),
            json!({"anilist": 20958, "thetvdb-season": 2}),
        ];
        assert_eq!(as_u64(&pick_season(&entries, Some(2)).unwrap()["anilist"]), Some(20958));
        assert!(pick_season(&entries, Some(9)).is_none());
    }
}
