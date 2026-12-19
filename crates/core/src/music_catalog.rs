//! The music catalog, Japanese music only, all from YouTube Music: artists'
//! pages, albums, search, Japan's charts, playlists and radio (every song
//! carries its video id and plays by it). Which albums are popular and new
//! in Japan comes from Apple's Japan chart, each looked up on YouTube Music
//! (those it doesn't have aren't shown). Foreign music is left out: quick
//! rules here (Korean script, foreign names in katakana, K-pop), and the
//! page asks `foreign_artists` (MusicBrainz) in the background for the rest.

use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::musicbrainz::MusicBrainz;
use crate::youtube_music::{YouTubeMusic, YtAlbum, YtArtist, YtPlaylist, YtTrack};

/// Apple's public charts for Japan (which albums are popular and new).
const CHARTS: &str = "https://rss.marketingtools.apple.com/api/v2/jp/music/most-played";
/// "New releases": chart albums out within this many days.
const NEW_DAYS: i64 = 60;
/// Searches for YouTube Music's own playlists of Japanese music by mood and
/// genre: a different set of them each day (see `daily_pick`).
const MOOD_SEARCHES: &[&str] = &[
    "邦楽 チル", "J-POP 作業用", "J-POP ドライブ", "邦楽 リラックス", "J-POP バラード", "J-POP 夏", "J-POP 冬", "J-POP 春",
    "J-POP 失恋", "J-POP パーティー", "シティポップ", "アニソン", "ボカロ", "邦ロック", "アイドル 邦楽", "演歌", "昭和歌謡",
    "平成 J-POP", "令和 J-POP", "邦楽 ローファイ", "雨の日 J-POP", "夜 ドライブ 邦楽", "勉強 J-POP", "朝 J-POP", "ジャズ 日本",
    "ヒップホップ 日本", "ラブソング J-POP", "青春 J-POP", "カラオケ J-POP", "ゲーム音楽 日本", "映画 主題歌 邦楽", "ドラマ 主題歌",
    "女性ボーカル J-POP", "バンド 邦楽", "エモい J-POP", "泣ける J-POP",
];
/// Mood searches shown a day.
const MOODS_A_DAY: usize = 12;
/// Popular artists always shown (the chart's top), and how many more from
/// further down it, picked each day.
const TOP_ARTISTS: usize = 6;
const MORE_ARTISTS: usize = 10;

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
    /// The artist's page, when known (else it's found by name).
    pub artist_id: Option<String>,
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

/// The Music home's album rows.
#[derive(Debug, Clone, Serialize)]
pub struct HomeAlbums {
    pub albums: Vec<Album>,
    pub new_releases: Vec<Album>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Playlist {
    pub id: String,
    pub title: String,
    pub cover: Option<String>,
    pub tracks: Option<u32>,
    /// One of YouTube Music's Japan playlists (its charts for Japan, its
    /// J-Pop page): Japanese music, no check needed.
    pub japan: bool,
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
    /// A mix's or radio's artist (their page opens from its header).
    pub artist: Option<Artist>,
}

pub struct MusicCatalog {
    client: reqwest::Client,
    youtube: YouTubeMusic,
    musicbrainz: MusicBrainz,
    lrclib: crate::lyrics::Lrclib,
}

impl MusicCatalog {
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent("Kofu/0.1 (music catalog)")
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self { client, youtube: YouTubeMusic::new()?, musicbrainz: MusicBrainz::new()?, lrclib: crate::lyrics::Lrclib::new()? })
    }

    /// Which of these artists (credits) are foreign, by MusicBrainz: the page
    /// asks in the background and takes them out of what it shows.
    pub async fn foreign_artists(&self, names: Vec<String>) -> Result<Vec<String>> {
        self.musicbrainz.foreign(&names).await
    }

    /// Artists, albums and songs (foreign ones out by the quick rules; the
    /// page checks the rest with `foreign_artists`).
    pub async fn search(&self, query: &str) -> Result<SearchResults> {
        let found = self.youtube.search_everything(query.trim()).await?;
        let ok = |name: &str| !obviously_foreign(name);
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

    /// A song's lyrics: timed from LRCLIB (by artist, title and length; the
    /// lead artist and a bare title tried too), else YouTube Music's own
    /// (untimed); none if neither has them.
    pub async fn lyrics(&self, artist: &str, title: &str, duration: Option<u32>, video_id: &str) -> Result<Option<crate::lyrics::Lyrics>> {
        let lead = artist.split(['、', ',', '&', '×']).next().unwrap_or(artist).split(" feat").next().unwrap_or(artist).trim();
        // Without "(feat. …)", "[Live]" and the like.
        let bare: String = {
            let mut text = title.to_string();
            for (open, close) in [('(', ')'), ('（', '）'), ('[', ']'), ('【', '】')] {
                while let (Some(a), Some(b)) = (text.find(open), text.find(close)) {
                    if a >= b {
                        break;
                    }
                    text.replace_range(a..b + close.len_utf8(), " ");
                }
            }
            text.trim().to_string()
        };
        let mut tries = vec![(artist.to_string(), title.to_string())];
        if lead != artist {
            tries.push((lead.to_string(), title.to_string()));
        }
        if !bare.is_empty() && bare != title {
            tries.push((lead.to_string(), bare));
        }
        let mut untimed = None;
        for (who, what) in tries {
            match self.lrclib.find(&who, &what, duration).await {
                Ok(Some(found)) if found.timed => return Ok(Some(found)),
                Ok(Some(found)) => untimed = untimed.or(Some(found)),
                _ => {}
            }
        }
        if let Ok(Some((text, provider))) = self.youtube.lyrics(video_id).await {
            let source = if provider.is_empty() { "YouTube Music".to_string() } else { format!("YouTube Music · {provider}") };
            let found = crate::lyrics::untimed(&text, &source);
            // LRCLIB's untimed ones if YouTube's are empty.
            if !found.lines.is_empty() {
                return Ok(Some(found));
            }
        }
        Ok(untimed)
    }

    /// An artist's page id, by their name (a song's artist, when the list
    /// didn't name their page): the lead artist of a credit ("A、B").
    pub async fn find_artist(&self, name: &str) -> Result<String> {
        let lead = name.split(['、', ',', '&', '×']).next().unwrap_or(name).split(" feat").next().unwrap_or(name).trim();
        Ok(self.youtube.find_artist(lead).await?.context("this artist isn't on YouTube Music")?.id)
    }

    /// An album's page id, by its artist and title (a song's album, opened
    /// from the player).
    pub async fn find_album(&self, artist: &str, title: &str) -> Result<String> {
        let title = title.trim_end_matches(" - Single").trim_end_matches(" - EP");
        Ok(self.youtube.find_album(artist, title).await?.context("this album isn't on YouTube Music")?.id)
    }
}

impl MusicCatalog {
    /// Japan's most popular artists (YouTube Music's chart for Japan): the
    /// top ones always, then others from further down the chart, a
    /// different set each day (`today`: "YYYY-MM-DD").
    pub async fn home_artists(&self, today: &str) -> Result<Vec<Artist>> {
        let charts = self.youtube.japan_charts().await?;
        let mut ranked: Vec<YtArtist> = charts.artists.into_iter().filter(|a| !obviously_foreign(&a.name)).collect();
        let rest = ranked.split_off(TOP_ARTISTS.min(ranked.len()));
        // The day's picks, in chart order.
        let mut picks = daily_pick(rest.iter().enumerate().collect(), today, MORE_ARTISTS);
        picks.sort_by_key(|(rank, _)| *rank);
        ranked.extend(picks.into_iter().map(|(_, a)| a.clone()));
        Ok(ranked.into_iter().map(artist).collect())
    }

    /// Japan's popular albums and the newest of them (Apple's chart), each
    /// looked up on YouTube Music (at once), those it has only.
    pub async fn home_albums(&self, today: &str) -> Result<HomeAlbums> {
        let chart: Vec<Value> = self.chart(&format!("{CHARTS}/100/albums.json")).await?.into_iter().filter(japanese).collect();
        let entries: Vec<(String, String, Option<String>)> = chart
            .iter()
            .filter_map(|a| Some((text(a, "name")?, text(a, "artistName")?, text(a, "releaseDate"))))
            .filter(|(_, artist, _)| !obviously_foreign(artist))
            .take(30)
            .collect();
        let cutoff = days_before(today, NEW_DAYS);
        let found = futures_util::future::join_all(entries.iter().map(|(title, artist, _)| async move {
            self.youtube.find_album(artist, title.trim_end_matches(" - Single").trim_end_matches(" - EP")).await.ok().flatten()
        }))
        .await;
        let mut albums = Vec::new();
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
            if !albums.iter().any(|a: &Album| a.id == item.id) {
                albums.push(item);
            }
        }
        new_releases.sort_by(|a, b| b.released.cmp(&a.released));
        Ok(HomeAlbums { albums, new_releases })
    }

    async fn chart(&self, url: &str) -> Result<Vec<Value>> {
        let value: Value = self.client.get(url).send().await.context("couldn't reach the charts")?.json().await.context("reading the charts")?;
        Ok(value.pointer("/feed/results").and_then(Value::as_array).cloned().unwrap_or_default())
    }
}

impl MusicCatalog {
    /// Playlists of Japanese music from YouTube Music: Japan's chart
    /// playlists first, then its J-Pop page's (in a new order each day),
    /// and by mood, its own playlists from a set of Japanese mood and genre
    /// searches that changes each day (`today`: "YYYY-MM-DD").
    pub async fn playlists(&self, today: &str) -> Result<Playlists> {
        let (charts, jpop) = tokio::join!(self.youtube.japan_charts(), self.youtube.jpop_playlists());
        let mut curated: Vec<Playlist> = Vec::new();
        for list in charts.map(|c| c.playlists).unwrap_or_default() {
            curated.push(playlist(list, true));
        }
        // The J-Pop page also lists users' playlists: YouTube Music's own
        // only (their ids start "RDCLAK").
        let editorial: Vec<YtPlaylist> = jpop.unwrap_or_default().into_iter().filter(|l| l.id.starts_with("VLRDCLAK")).collect();
        for list in daily_pick(editorial, today, usize::MAX) {
            if !curated.iter().any(|p| p.id == list.id) {
                curated.push(playlist(list, true));
            }
        }
        if curated.is_empty() {
            bail!("couldn't load YouTube Music's playlists");
        }
        Ok(Playlists { curated, moods: Vec::new() })
    }

    /// Today's mood and genre playlists (YouTube Music's own, from a set of
    /// Japanese searches that changes each day), loaded apart from the
    /// others: a dozen searches take a while.
    pub async fn moods(&self, today: &str) -> Result<Vec<Playlist>> {
        let todays = daily_pick(MOOD_SEARCHES.to_vec(), today, MOODS_A_DAY);
        let searches = futures_util::future::join_all(todays.iter().map(|q| self.youtube.search_playlists(q))).await;
        let mut moods: Vec<Playlist> = Vec::new();
        for found in searches.into_iter().flatten() {
            // The two best of each search (not Korea's: "K-Pop", "K-Drama").
            let japanese = found.into_iter().filter(|l| {
                let title = l.title.trim().to_lowercase();
                !title.starts_with("k-") && !title.contains(" k-") && !title.contains("k-pop")
            });
            for list in japanese.take(2) {
                if !moods.iter().any(|p| p.id == list.id) {
                    moods.push(playlist(list, false));
                }
            }
        }
        Ok(moods)
    }

    /// A playlist's songs (a YouTube Music playlist, "VL…"), or an artist's
    /// radio or mix ("radio:<artist id>", "mix:<artist id>"). Foreign songs
    /// out by the quick rules (the page checks mood playlists and radio
    /// with `foreign_artists`).
    pub async fn playlist(&self, id: &str, today: &str) -> Result<PlaylistPage> {
        if let Some(artist_id) = id.strip_prefix("radio:") {
            return self.radio(id, artist_id, None).await;
        }
        if let Some(artist_id) = id.strip_prefix("mix:") {
            return self.radio(id, artist_id, Some(today)).await;
        }
        let (title, picture, songs) = self.youtube.playlist(id).await?;
        let tracks = quick_filter(songs);
        Ok(PlaylistPage {
            playlist: Playlist { id: id.into(), title, cover: picture, tracks: Some(tracks.len() as u32), japan: false },
            description: None,
            tracks,
            artist: None,
        })
    }

    /// An artist's radio: YouTube Music's "up next" after their top song.
    /// A mix (`today` given) starts from a different one of their top songs
    /// each day, so it changes day to day.
    async fn radio(&self, id: &str, artist_id: &str, today: Option<&str>) -> Result<PlaylistPage> {
        let page = self.youtube.artist_page(artist_id).await?;
        let top: Vec<&YtTrack> = page.songs.iter().take(5).collect();
        let seed = match today {
            Some(day) => daily_pick(top, day, 1).into_iter().next(),
            None => page.songs.first(),
        }
        .context("this artist has no songs on YouTube Music")?;
        let songs = self.youtube.radio(&seed.video_id).await?;
        let tracks = quick_filter(songs);
        let name = page.artist.name.clone();
        let (title, description) = match today {
            Some(_) => (format!("{name} Mix"), format!("Today's mix from {name}")),
            None => (format!("{name} Radio"), format!("{name} and artists like them")),
        };
        Ok(PlaylistPage {
            playlist: Playlist { id: id.into(), title, cover: page.artist.picture.clone(), tracks: None, japan: false },
            description: Some(description),
            tracks,
            artist: Some(artist(page.artist)),
        })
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

fn playlist(list: YtPlaylist, japan: bool) -> Playlist {
    Playlist { id: list.id, title: list.title, cover: list.thumbnail, tracks: None, japan }
}

/// YouTube Music songs as tracks, without the obviously foreign ones.
fn quick_filter(songs: Vec<YtTrack>) -> Vec<Track> {
    songs.into_iter().filter(|s| !obviously_foreign(&s.artist)).map(|s| track(s, None, None)).collect()
}

/// Foreign at a glance: Korean script, or a western name in katakana.
fn obviously_foreign(name: &str) -> bool {
    name.chars().any(|c| matches!(c, '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}'))
        || foreign_in_katakana(name)
}

/// The same `count` items of `items` all day, a different set (and order)
/// the next: shuffled with the day as the seed.
fn daily_pick<T>(mut items: Vec<T>, today: &str, count: usize) -> Vec<T> {
    let mut seed = today.bytes().fold(0x9E37_79B9_7F4A_7C15u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3));
    for i in (1..items.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        items.swap(i, (seed % (i as u64 + 1)) as usize);
    }
    items.truncate(count);
    items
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
        artist_id: song.artist_id,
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
    fn picks_the_same_each_day_and_others_the_next() {
        let pool: Vec<u32> = (0..36).collect();
        let today = daily_pick(pool.clone(), "2026-12-18", 12);
        assert_eq!(today, daily_pick(pool.clone(), "2026-12-18", 12));
        assert_ne!(today, daily_pick(pool.clone(), "2026-12-19", 12));
        assert_eq!(today.len(), 12);
    }

    #[test]
    fn spots_obviously_foreign_names() {
        assert!(obviously_foreign("아이유"));
        assert!(obviously_foreign("アリアナ・グランデ"));
        assert!(!obviously_foreign("YOASOBI"));
        assert!(!obviously_foreign("米津玄師"));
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






