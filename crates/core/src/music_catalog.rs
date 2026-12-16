//! The music catalog, Japanese music only, all from YouTube Music: artists'
//! pages, albums, search, Japan's charts, playlists and radio (every song
//! carries its video id and plays by it). Which albums are popular and new
//! in Japan comes from Apple's Japan chart, each looked up on YouTube Music
//! (those it doesn't have aren't shown). Whether an artist is Japanese is
//! asked of MusicBrainz (see `musicbrainz`).

use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::musicbrainz::{JapaneseArtists, MusicBrainz};
use crate::youtube_music::{YouTubeMusic, YtAlbum, YtArtist, YtPlaylist, YtTrack};

/// Apple's public charts for Japan (which albums are popular and new).
const CHARTS: &str = "https://rss.marketingtools.apple.com/api/v2/jp/music/most-played";
/// "New releases": chart albums out within this many days.
const NEW_DAYS: i64 = 60;
/// Searches for YouTube Music's own playlists of Japanese music by mood.
const MOOD_SEARCHES: &[&str] = &[
    "邦楽 チル", "J-POP 作業用", "J-POP ドライブ", "邦楽 リラックス", "J-POP バラード", "J-POP 夏", "J-POP 失恋", "J-POP パーティー",
    "シティポップ", "アニソン", "ボカロ", "邦ロック",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Artist {
    /// Their YouTube Music page ("UC…").
    pub id: String,
    pub name: String,
    pub picture: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Album {
    /// Its YouTube Music page ("MPREb…").
    pub id: String,
    pub title: String,
    pub cover: Option<String>,
    pub artist: String,
    pub artist_id: Option<String>,
    /// As YouTube Music says it: "アルバム", "シングル", "EP".
    pub kind: Option<String>,
    /// A year, or a date ("2026-11-04") from the chart.
    pub released: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Track {
    /// A number for lists (from the video id).
    pub id: u64,
    pub title: String,
    /// Seconds.
    pub duration: Option<u32>,
    pub number: Option<u32>,
    pub artist: String,
    pub album: Option<String>,
    /// Its album's page, when known (else it's found by name).
    pub album_id: Option<String>,
    pub cover: Option<String>,
    /// What it plays by.
    pub video_id: String,
}

/// What a search finds, by kind.
#[derive(Debug, Clone, Serialize)]
pub struct SearchResults {
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArtistPage {
    pub artist: Artist,
    pub top: Vec<Track>,
    pub albums: Vec<Album>,
    pub singles: Vec<Album>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlbumPage {
    pub album: Album,
    pub tracks: Vec<Track>,
}

/// The Music home's rows.
#[derive(Debug, Clone, Serialize)]
pub struct Home {
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub new_releases: Vec<Album>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Playlist {
    pub id: String,
    pub title: String,
    pub cover: Option<String>,
    pub tracks: Option<u32>,
}

/// Curated playlists, by kind.
#[derive(Debug, Clone, Serialize)]
pub struct Playlists {
    pub curated: Vec<Playlist>,
    pub moods: Vec<Playlist>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlaylistPage {
    pub playlist: Playlist,
    pub description: Option<String>,
    pub tracks: Vec<Track>,
}

pub struct MusicCatalog {
    client: reqwest::Client,
    youtube: YouTubeMusic,
    musicbrainz: MusicBrainz,
}

impl MusicCatalog {
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent("Kofu/0.1 (music catalog)")
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self { client, youtube: YouTubeMusic::new()?, musicbrainz: MusicBrainz::new()? })
    }

    /// Which of these artists are Japanese (MusicBrainz; names in kana or
    /// kanji pass). If MusicBrainz can't be asked, only those pass.
    async fn japanese_artists(&self, names: Vec<String>) -> JapaneseArtists {
        self.musicbrainz.japanese(&names).await.unwrap_or_default()
    }

    /// Artists, albums and songs, by Japanese artists only.
    pub async fn search(&self, query: &str) -> Result<SearchResults> {
        let found = self.youtube.search_everything(query.trim()).await?;
        let names = found
            .artists
            .iter()
            .map(|a| a.name.clone())
            .chain(found.albums.iter().map(|a| a.artist.clone()))
            .chain(found.songs.iter().map(|s| s.artist.clone()))
            .collect();
        let japanese = self.japanese_artists(names).await;
        let ok = |name: &str| japanese.is_japanese(name) && !foreign_in_katakana(name);
        Ok(SearchResults {
            artists: found.artists.into_iter().filter(|a| ok(&a.name)).map(artist).collect(),
            albums: found.albums.into_iter().filter(|a| ok(&a.artist)).map(|a| album(a, None)).collect(),
            tracks: found.songs.into_iter().filter(|s| ok(&s.artist)).map(|s| track(s, None, None)).collect(),
        })
    }

    pub async fn artist(&self, id: &str) -> Result<ArtistPage> {
        let page = self.youtube.artist_page(id).await?;
        Ok(ArtistPage {
            top: page.songs.into_iter().map(|s| track(s, None, None)).collect(),
            albums: page.albums.into_iter().map(|a| album(a, Some(id))).collect(),
            singles: page.singles.into_iter().map(|a| album(a, Some(id))).collect(),
            artist: artist(page.artist),
        })
    }

    pub async fn album(&self, id: &str) -> Result<AlbumPage> {
        let page = self.youtube.album_page(id).await?;
        let tracks = page
            .tracks
            .into_iter()
            .enumerate()
            .map(|(i, s)| {
                let mut t = track(s, Some(id), page.album.cover.clone());
                t.number = Some(i as u32 + 1);
                t
            })
            .collect();
        Ok(AlbumPage { album: album(page.album, page.artist_id.as_deref()), tracks })
    }

    /// An album's page id, by its artist and title (a song's album, opened
    /// from the player).
    pub async fn find_album(&self, artist: &str, title: &str) -> Result<String> {
        let title = title.trim_end_matches(" - Single").trim_end_matches(" - EP");
        Ok(self.youtube.find_album(artist, title).await?.context("this album isn't on YouTube Music")?.id)
    }
}

impl MusicCatalog {
    /// The home's rows: Japan's most popular artists (YouTube Music's chart)
    /// and Japan's popular albums and the newest of them (Apple's chart),
    /// those on YouTube Music only. Japanese music only.
    pub async fn home(&self, today: &str) -> Result<Home> {
        let albums_url = format!("{CHARTS}/100/albums.json");
        let (albums, charts) = tokio::join!(self.chart(&albums_url), self.youtube.japan_charts());
        // Apple's chart failing leaves the albums rows empty, not the home.
        let chart: Vec<Value> = albums.unwrap_or_default().into_iter().filter(japanese).collect();
        let chart_artists = charts.map(|c| c.artists).unwrap_or_default();
        let names = chart_artists.iter().map(|a| a.name.clone()).chain(chart.iter().filter_map(|a| text(a, "artistName"))).collect();
        let japanese_artists = self.japanese_artists(names).await;
        let ok = |name: &str| japanese_artists.is_japanese(name) && !foreign_in_katakana(name);

        let artists: Vec<Artist> = chart_artists.into_iter().filter(|a| ok(&a.name)).take(16).map(artist).collect();

        // Chart albums (title, artist, release date), then the newest ones.
        let entries: Vec<(String, String, Option<String>)> = chart
            .iter()
            .filter_map(|a| Some((text(a, "name")?, text(a, "artistName")?, text(a, "releaseDate"))))
            .filter(|(_, artist, _)| ok(artist))
            .take(30)
            .collect();
        let cutoff = days_before(today, NEW_DAYS);
        // Each looked up on YouTube Music (at once): kept if it's there.
        let found = futures_util::future::join_all(entries.iter().map(|(title, artist, _)| async move {
            self.youtube.find_album(artist, title.trim_end_matches(" - Single").trim_end_matches(" - EP")).await.ok().flatten()
        }))
        .await;
        let mut popular = Vec::new();
        let mut new_releases = Vec::new();
        for ((_, _, released), found) in entries.into_iter().zip(found) {
            let Some(found) = found else { continue };
            let mut item = album(found, None);
            if released.is_some() {
                item.released = released.clone();
            }
            if released.as_deref().is_some_and(|d| d >= cutoff.as_str()) {
                new_releases.push(item.clone());
            }
            if !popular.iter().any(|a: &Album| a.id == item.id) {
                popular.push(item);
            }
        }
        new_releases.sort_by(|a, b| b.released.cmp(&a.released));
        Ok(Home { artists, albums: popular, new_releases })
    }

    async fn chart(&self, url: &str) -> Result<Vec<Value>> {
        let value: Value = self.client.get(url).send().await.context("couldn't reach the charts")?.json().await.context("reading the charts")?;
        Ok(value.pointer("/feed/results").and_then(Value::as_array).cloned().unwrap_or_default())
    }
}

impl MusicCatalog {
    /// Playlists of Japanese music from YouTube Music: Japan's chart
    /// playlists and its J-Pop page's playlists, and by mood, its own
    /// playlists found by Japanese mood searches.
    pub async fn playlists(&self) -> Result<Playlists> {
        let (charts, jpop) = tokio::join!(self.youtube.japan_charts(), self.youtube.jpop_playlists());
        let mut curated: Vec<Playlist> = Vec::new();
        // The J-Pop page also lists users' playlists: YouTube Music's own
        // only (their ids start "RDCLAK").
        let editorial = jpop.unwrap_or_default().into_iter().filter(|l| l.id.starts_with("VLRDCLAK"));
        for list in charts.map(|c| c.playlists).unwrap_or_default().into_iter().chain(editorial) {
            if !curated.iter().any(|p| p.id == list.id) {
                curated.push(playlist(list));
            }
        }
        let searches = futures_util::future::join_all(MOOD_SEARCHES.iter().map(|q| self.youtube.search_playlists(q))).await;
        let mut moods: Vec<Playlist> = Vec::new();
        for found in searches.into_iter().flatten() {
            // The two best of each search.
            for list in found.into_iter().filter(|l| !l.title.to_lowercase().contains("k-pop")).take(2) {
                if !moods.iter().any(|p| p.id == list.id) && !curated.iter().any(|p| p.id == list.id) {
                    moods.push(playlist(list));
                }
            }
        }
        if curated.is_empty() && moods.is_empty() {
            bail!("couldn't load YouTube Music's playlists");
        }
        Ok(Playlists { curated, moods })
    }

    /// A playlist's songs (a YouTube Music playlist, "VL…"), or an artist's
    /// radio ("radio:<artist id>"): Japanese music only.
    pub async fn playlist(&self, id: &str) -> Result<PlaylistPage> {
        if let Some(artist_id) = id.strip_prefix("radio:") {
            return self.radio(id, artist_id).await;
        }
        let (title, picture, songs) = self.youtube.playlist(id).await?;
        let tracks = self.only_japanese(songs).await;
        Ok(PlaylistPage {
            playlist: Playlist { id: id.into(), title, cover: picture, tracks: Some(tracks.len() as u32) },
            description: None,
            tracks,
        })
    }

    /// An artist's radio: YouTube Music's "up next" after their top song.
    async fn radio(&self, id: &str, artist_id: &str) -> Result<PlaylistPage> {
        let page = self.youtube.artist_page(artist_id).await?;
        let seed = page.songs.first().context("this artist has no songs on YouTube Music")?;
        let songs = self.youtube.radio(&seed.video_id).await?;
        let tracks = self.only_japanese(songs).await;
        let name = page.artist.name;
        Ok(PlaylistPage {
            playlist: Playlist { id: id.into(), title: format!("{name} Radio"), cover: page.artist.picture, tracks: None },
            description: Some(format!("{name} and artists like them")),
            tracks,
        })
    }

    /// YouTube Music songs as tracks, by Japanese artists only.
    async fn only_japanese(&self, songs: Vec<YtTrack>) -> Vec<Track> {
        let japanese = self.japanese_artists(songs.iter().map(|s| s.artist.clone()).collect()).await;
        songs.into_iter().filter(|s| japanese.is_japanese(&s.artist)).map(|s| track(s, None, None)).collect()
    }
}

fn artist(a: YtArtist) -> Artist {
    Artist { id: a.id, name: a.name, picture: a.picture }
}

fn album(a: YtAlbum, artist_id: Option<&str>) -> Album {
    Album {
        id: a.id,
        title: a.title,
        cover: a.cover,
        artist: a.artist,
        artist_id: artist_id.map(str::to_string),
        kind: a.kind,
        released: a.year.map(|y| y.trim_end_matches('年').to_string()),
    }
}

fn playlist(list: YtPlaylist) -> Playlist {
    Playlist { id: list.id, title: list.title, cover: list.thumbnail, tracks: None }
}

/// A YouTube Music song as a track (`album_id`/`cover`: its album's, when
/// it's from an album page).
fn track(song: YtTrack, album_id: Option<&str>, cover: Option<String>) -> Track {
    // A number for lists' keys, from the video id.
    let id = song.video_id.bytes().fold(1_469_598_103_934_665_603u64, |h, b| (h ^ u64::from(b)).wrapping_mul(1_099_511_628_211));
    Track {
        id,
        title: song.title,
        duration: song.duration,
        number: None,
        artist: song.artist,
        album: song.album,
        album_id: album_id.map(str::to_string),
        cover: song.thumbnail.or(cover),
        video_id: song.video_id,
    }
}

/// A western name as Japanese stores write it: katakana with "・"
/// (アリアナ・グランデ). Japanese names rarely have the dot.
fn foreign_in_katakana(name: &str) -> bool {
    name.contains('・') && name.chars().all(|c| matches!(c, '\u{30A0}'..='\u{30FF}' | ' '))
}

/// A chart entry of Japanese music: not K-pop or children's music, and not
/// a western name in katakana.
fn japanese(entry: &Value) -> bool {
    let genres: Vec<String> =
        entry.get("genres").and_then(Value::as_array).map(|g| g.iter().filter_map(|g| text(g, "name")).collect()).unwrap_or_default();
    // K-pop, and children's music (lullabies, music boxes) that charts too.
    if genres.iter().any(|g| g == "K-Pop" || g == "チルドレン・ミュージック") {
        return false;
    }
    let name = text(entry, "artistName").unwrap_or_default();
    !(foreign_in_katakana(&name) && !genres.iter().any(|g| g == "J-Pop" || g == "アニメ"))
}

/// "YYYY-MM-DD", `days` before `today` (also "YYYY-MM-DD").
fn days_before(today: &str, days: i64) -> String {
    let parts: Vec<i64> = today.split('-').filter_map(|p| p.parse().ok()).collect();
    let [y, m, d] = parts[..] else { return String::new() };
    // Days since 1970 and back (civil calendar, Howard Hinnant's algorithm).
    let (y2, m2) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let z = era * 146097 + doe - 719468 - days;
    let era = (z + 719468).div_euclid(146097);
    let doe = z + 719468 - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_days_back() {
        assert_eq!(days_before("2026-12-15", 60), "2026-10-16");
        assert_eq!(days_before("2026-03-01", 1), "2026-02-28");
        assert_eq!(days_before("2024-03-01", 1), "2024-02-29");
    }

    #[test]
    fn keeps_japanese_music() {
        let entry = |name: &str, genre: &str| serde_json::json!({ "artistName": name, "genres": [{ "name": genre }] });
        assert!(japanese(&entry("スピッツ", "ロック")));
        assert!(japanese(&entry("藤井 風", "J-Pop")));
        assert!(!japanese(&entry("アリアナ・グランデ", "ポップ")));
        assert!(!japanese(&entry("ILLIT", "K-Pop")));
    }
}


