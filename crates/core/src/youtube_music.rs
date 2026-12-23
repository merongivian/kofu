//! YouTube Music playback for the Music page: search on YouTube Music
//! (InnerTube, the WEB_REMIX client) and stream the audio of the best
//! matching song (the VISIONOS client, which gives direct stream URLs that
//! need no signature cipher or proof-of-origin token).
//!
//! The trick that makes the VISIONOS client answer is a `visitorData` value
//! (read from YouTube's watch page and sent as `X-Goog-Visitor-Id`) plus a
//! `playbackContext` asking for HTML5 playback. Without them YouTube answers
//! LOGIN_REQUIRED ("confirm you're not a bot").

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};

/// YouTube Music's web client (search and metadata).
const WEB_REMIX_NAME: &str = "WEB_REMIX";
const WEB_REMIX_VERSION: &str = "1.20260213.01.00";
const WEB_REMIX_ID: &str = "67";
const WEB_REMIX_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0";

/// The Vision Pro client: direct (unciphered) stream URLs, no PoToken.
const VISIONOS_VERSION: &str = "1.02";
const VISIONOS_ID: &str = "101";
pub const VISIONOS_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

/// YouTube Music search's "Songs" filter: official audio tracks only (no
/// fan videos, live clips or unrelated uploads).
const SONGS_FILTER: &str = "EgWKAQIIAWoKEAkQBRAKEAMQBA==";

/// In a video's title when it isn't the studio recording (pushed down unless
/// the song's own title says so).
const OTHER_VERSIONS: &[&str] = &[
    "live", "ライブ", "cover", "歌ってみた", "カバー", "karaoke", "カラオケ", "instrumental", "off vocal", "remix", "acoustic",
    "music awards", "tv size", "tvsize", "short ver", "reaction", "lesson", "tutorial", "弾いてみた", "叩いてみた", "explained",
];

/// A visitor id works for a long while; renew it after this.
const VISITOR_TTL: Duration = Duration::from_secs(60 * 60 * 4);

/// A song found on YouTube Music.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct YtTrack {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    /// The artist's page ("UC…"), when the list names it.
    #[serde(default)]
    pub artist_id: Option<String>,
    pub album: Option<String>,
    /// Seconds.
    pub duration: Option<u32>,
    pub thumbnail: Option<String>,
}

/// A YouTube Music playlist (a chart, a curated playlist…).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct YtPlaylist {
    /// Its page's id ("VL…").
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub thumbnail: Option<String>,
}

/// An artist on YouTube Music.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct YtArtist {
    /// Their page's id ("UC…").
    pub id: String,
    pub name: String,
    pub picture: Option<String>,
}

/// An album or single on YouTube Music.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct YtAlbum {
    /// Its page's id ("MPREb…").
    pub id: String,
    pub title: String,
    pub artist: String,
    /// As YouTube Music says it: "アルバム", "シングル", "EP".
    pub kind: Option<String>,
    pub year: Option<String>,
    pub cover: Option<String>,
}

/// An artist's page: popular songs, albums, singles and EPs.
#[derive(Debug, Clone, Serialize)]
pub struct YtArtistPage {
    pub artist: YtArtist,
    pub songs: Vec<YtTrack>,
    pub albums: Vec<YtAlbum>,
    pub singles: Vec<YtAlbum>,
}

/// An album's page: its songs (each with its video id).
#[derive(Debug, Clone, Serialize)]
pub struct YtAlbumPage {
    pub album: YtAlbum,
    pub artist_id: Option<String>,
    pub tracks: Vec<YtTrack>,
}

/// What a search finds, by kind.
#[derive(Debug, Clone, Serialize, Default)]
pub struct YtFound {
    pub artists: Vec<YtArtist>,
    pub albums: Vec<YtAlbum>,
    pub songs: Vec<YtTrack>,
}

/// Japan's charts on YouTube Music: playlists (daily top videos, trending
/// songs…) and the most popular artists, most popular first.
#[derive(Debug, Clone, Serialize)]
pub struct JapanCharts {
    pub playlists: Vec<YtPlaylist>,
    pub artists: Vec<YtArtist>,
}

/// YouTube Music search's "Featured playlists" filter (its own playlists).
const PLAYLISTS_FILTER: &str = "EgeKAQQoADgBagwQDhAKEAMQBRAJEAQ%3D";
/// YouTube Music search's "Albums" filter.
const ALBUMS_FILTER: &str = "EgWKAQIYAWoKEAkQChAFEAMQBA%3D%3D";
/// YouTube Music search's "Artists" filter.
const ARTISTS_FILTER: &str = "EgWKAQIgAWoKEAkQChAFEAMQBA%3D%3D";

/// A playable audio stream for a song.
#[derive(Debug, Clone, Serialize)]
pub struct YtStream {
    pub video_id: String,
    pub url: String,
    pub mime: String,
    pub bitrate: Option<u32>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub duration: Option<u32>,
    /// The player client that gave this stream (not sent to the page).
    #[serde(skip)]
    pub client: String,
    /// The user agent that goes with the stream address (not sent to the page).
    #[serde(skip)]
    pub user_agent: String,
}

pub struct YouTubeMusic {
    client: reqwest::Client,
    /// The `visitorData` value and when it was fetched.
    visitor: Mutex<Option<(String, Instant)>>,
    /// The cookies YouTube Music's home page sets, and when: its search and
    /// pages refuse a request with no cookies at all (403, since 2026-12).
    cookies: Mutex<Option<(String, Instant)>>,
}

impl YouTubeMusic {
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(WEB_REMIX_UA)
            .timeout(Duration::from_secs(20))
            .build()?;
        Ok(Self { client, visitor: Mutex::new(None), cookies: Mutex::new(None) })
    }

    /// Search YouTube Music for `query` (songs and videos: anything with a
    /// play button that watches a video id).
    pub async fn search(&self, query: &str) -> Result<Vec<YtTrack>> {
        self.search_with(query, false).await
    }

    /// The headers for YouTube Music's own requests (search, pages), with
    /// the cookies a browser would have from its home page.
    async fn music_headers(&self) -> reqwest::header::HeaderMap {
        let mut headers = search_headers();
        let cookies = self.music_cookies().await;
        if let Ok(value) = reqwest::header::HeaderValue::from_str(&cookies) {
            headers.insert(reqwest::header::COOKIE, value);
        }
        headers
    }

    /// The cookies from YouTube Music's home page (kept a few hours), or
    /// just the consent one (`SOCS`) when the page doesn't give any.
    async fn music_cookies(&self) -> String {
        if let Ok(guard) = self.cookies.lock() {
            if let Some((cookies, at)) = guard.as_ref() {
                if at.elapsed() < VISITOR_TTL {
                    return cookies.clone();
                }
            }
        }
        let fetched = self
            .client
            .get("https://music.youtube.com/")
            .header(reqwest::header::ACCEPT_LANGUAGE, "ja-JP,ja;q=0.9")
            .send()
            .await
            .ok()
            .map(|response| {
                response
                    .headers()
                    .get_all(reqwest::header::SET_COOKIE)
                    .iter()
                    .filter_map(|value| value.to_str().ok())
                    .filter_map(|value| value.split(';').next())
                    .map(str::trim)
                    .filter(|pair| pair.contains('='))
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|cookies| !cookies.is_empty());
        match fetched {
            Some(cookies) => {
                if let Ok(mut guard) = self.cookies.lock() {
                    *guard = Some((cookies.clone(), Instant::now()));
                }
                cookies
            }
            None => "SOCS=CAI".to_string(),
        }
    }

    /// A search's raw answer, with a filter (`params`) if given.
    pub async fn search_raw(&self, query: &str, params: Option<&str>) -> Result<Value> {
        let mut body = json!({
            "context": { "client": { "clientName": WEB_REMIX_NAME, "clientVersion": WEB_REMIX_VERSION, "hl": "ja", "gl": "JP" }},
            "query": query,
        });
        if let Some(params) = params {
            body["params"] = json!(urlencoding::decode(params).map(|p| p.into_owned()).unwrap_or_else(|_| params.to_string()));
        }
        let response = self
            .client
            .post("https://music.youtube.com/youtubei/v1/search?prettyPrint=false")
            .headers(self.music_headers().await)
            .json(&body)
            .send()
            .await
            .context("couldn't reach YouTube Music")?;
        let status = response.status();
        if !status.is_success() {
            bail!("YouTube Music answered {status}");
        }
        response.json().await.context("reading YouTube Music's answer")
    }

    /// `songs_only`: the "Songs" filter (official audio tracks).
    async fn search_with(&self, query: &str, songs_only: bool) -> Result<Vec<YtTrack>> {
        let mut body = json!({
            "context": { "client": {
                "clientName": WEB_REMIX_NAME,
                "clientVersion": WEB_REMIX_VERSION,
                "hl": "ja",
                "gl": "JP",
            }},
            "query": query,
        });
        if songs_only {
            body["params"] = json!(SONGS_FILTER);
        }
        let response = self
            .client
            .post("https://music.youtube.com/youtubei/v1/search?prettyPrint=false")
            .headers(self.music_headers().await)
            .json(&body)
            .send()
            .await
            .context("couldn't reach YouTube Music")?;
        let status = response.status();
        if !status.is_success() {
            bail!("YouTube Music answered {status}");
        }
        let value: Value = response.json().await.context("reading YouTube Music's answer")?;
        Ok(parse_search(&value))
    }

    /// A YouTube Music page's data (charts, moods and genres, a playlist…),
    /// as Japan sees it.
    pub async fn browse(&self, browse_id: &str, params: Option<&str>, form: Option<Value>) -> Result<Value> {
        let mut body = json!({
            "context": { "client": {
                "clientName": WEB_REMIX_NAME,
                "clientVersion": WEB_REMIX_VERSION,
                "hl": "ja",
                "gl": "JP",
            }},
            "browseId": browse_id,
        });
        if let Some(params) = params {
            body["params"] = json!(params);
        }
        if let Some(form) = form {
            body["formData"] = form;
        }
        let response = self
            .client
            .post("https://music.youtube.com/youtubei/v1/browse?prettyPrint=false")
            .headers(self.music_headers().await)
            .json(&body)
            .send()
            .await
            .context("couldn't reach YouTube Music")?;
        let status = response.status();
        if !status.is_success() {
            bail!("YouTube Music answered {status}");
        }
        response.json().await.context("reading YouTube Music's answer")
    }

    /// Japan's charts: its chart playlists and most popular artists.
    pub async fn japan_charts(&self) -> Result<JapanCharts> {
        let page = self.browse("FEmusic_charts", None, Some(json!({ "selectedValues": ["JP"] }))).await?;
        let mut cards = Vec::new();
        find_all(&page, "musicTwoRowItemRenderer", &mut cards);
        let mut rows = Vec::new();
        find_all(&page, "musicResponsiveListItemRenderer", &mut rows);
        let artists = rows.iter().filter_map(|row| artist_row(row)).collect();
        Ok(JapanCharts { playlists: cards.iter().filter_map(|c| playlist_card(c)).collect(), artists })
    }

    /// The playlists on YouTube Music's J-Pop page (as Japan sees it).
    pub async fn jpop_playlists(&self) -> Result<Vec<YtPlaylist>> {
        let moods = self.browse("FEmusic_moods_and_genres", None, None).await?;
        let mut buttons = Vec::new();
        find_all(&moods, "musicNavigationButtonRenderer", &mut buttons);
        let jpop = buttons
            .iter()
            .find(|b| b.get("buttonText").map(run_text).is_some_and(|t| t.eq_ignore_ascii_case("J-Pop")))
            .context("YouTube Music has no J-Pop page")?;
        let endpoint = &jpop["clickCommand"]["browseEndpoint"];
        let page = self
            .browse(endpoint["browseId"].as_str().unwrap_or_default(), endpoint["params"].as_str(), None)
            .await?;
        let mut cards = Vec::new();
        find_all(&page, "musicTwoRowItemRenderer", &mut cards);
        Ok(cards.iter().filter_map(|c| playlist_card(c)).collect())
    }

    /// YouTube Music's own playlists found by a search.
    pub async fn search_playlists(&self, query: &str) -> Result<Vec<YtPlaylist>> {
        let answer = self.search_raw(query, Some(PLAYLISTS_FILTER)).await?;
        let mut rows = Vec::new();
        find_all(&answer, "musicResponsiveListItemRenderer", &mut rows);
        Ok(rows
            .iter()
            .filter_map(|row| {
                let id = row.pointer("/navigationEndpoint/browseEndpoint/browseId").and_then(Value::as_str)?;
                if !id.starts_with("VL") {
                    return None;
                }
                let title = row.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text").map(run_text)?;
                let subtitle = row.pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text").map(run_text);
                // Made by YouTube Music (not users' playlists).
                if !subtitle.as_deref().is_some_and(|s| s.starts_with("YouTube Music")) {
                    return None;
                }
                Some(YtPlaylist { id: id.to_string(), title, subtitle, thumbnail: last_thumbnail(row) })
            })
            .collect())
    }

    /// A playlist's title, picture and songs.
    pub async fn playlist(&self, id: &str) -> Result<(String, Option<String>, Vec<YtTrack>)> {
        let page = self.browse(id, None, None).await?;
        let mut headers = Vec::new();
        find_all(&page, "musicResponsiveHeaderRenderer", &mut headers);
        find_all(&page, "musicDetailHeaderRenderer", &mut headers);
        let title = headers.first().and_then(|h| h.get("title")).map(run_text).unwrap_or_default();
        let picture = headers.first().and_then(|h| last_thumbnail(h));
        Ok((title, picture, parse_search(&page)))
    }

    /// An artist's page.
    pub async fn artist_page(&self, id: &str) -> Result<YtArtistPage> {
        let page = self.browse(id, None, None).await?;
        let mut headers = Vec::new();
        find_all(&page, "musicImmersiveHeaderRenderer", &mut headers);
        find_all(&page, "musicVisualHeaderRenderer", &mut headers);
        let header = headers.first().context("YouTube Music has no such artist")?;
        let name = header.get("title").map(run_text).unwrap_or_default();
        let artist = YtArtist { id: id.to_string(), name: name.clone(), picture: last_thumbnail(header) };
        // Popular songs (the list at the top), with the artist filled in.
        let mut shelves = Vec::new();
        find_all(&page, "musicShelfRenderer", &mut shelves);
        let mut songs = shelves.first().map(|shelf| parse_search(shelf)).unwrap_or_default();
        for song in &mut songs {
            if song.artist.is_empty() {
                song.artist = name.clone();
            }
            if song.artist_id.is_none() {
                song.artist_id = Some(id.to_string());
            }
        }
        // Albums, singles and EPs: carousels, told apart by their titles.
        let mut carousels = Vec::new();
        find_all(&page, "musicCarouselShelfRenderer", &mut carousels);
        let (mut albums, mut singles) = (Vec::new(), Vec::new());
        for carousel in carousels {
            let title = carousel.pointer("/header/musicCarouselShelfBasicHeaderRenderer/title").map(run_text).unwrap_or_default();
            let is_albums = title.contains("アルバム") || title.to_lowercase().contains("album");
            let is_singles = title.contains("シングル") || title.to_lowercase().contains("single");
            if !is_albums && !is_singles {
                continue;
            }
            let mut cards = Vec::new();
            find_all(carousel, "musicTwoRowItemRenderer", &mut cards);
            let found = cards.iter().filter_map(|c| album_card(c, &name, if is_singles { "シングル" } else { "アルバム" }));
            if is_singles {
                singles.extend(found);
            } else {
                albums.extend(found);
            }
        }
        Ok(YtArtistPage { artist, songs, albums, singles })
    }

    /// An album's page: its title, artist, cover and songs.
    pub async fn album_page(&self, id: &str) -> Result<YtAlbumPage> {
        let page = self.browse(id, None, None).await?;
        let mut headers = Vec::new();
        find_all(&page, "musicResponsiveHeaderRenderer", &mut headers);
        find_all(&page, "musicDetailHeaderRenderer", &mut headers);
        let header = headers.first().context("YouTube Music has no such album")?;
        let artist = header.get("straplineTextOne").map(run_text).unwrap_or_default();
        let artist_id = header
            .pointer("/straplineTextOne/runs/0/navigationEndpoint/browseEndpoint/browseId")
            .and_then(Value::as_str)
            .map(str::to_string);
        // "アルバム • 2026" (kind and year).
        let subtitle = header.get("subtitle").map(run_text).unwrap_or_default();
        let parts: Vec<&str> = subtitle.split('•').map(str::trim).filter(|p| !p.is_empty()).collect();
        let album = YtAlbum {
            id: id.to_string(),
            title: header.get("title").map(run_text).unwrap_or_default(),
            artist: artist.clone(),
            kind: parts.first().map(|k| k.to_string()),
            year: parts.iter().find(|p| is_year(p)).map(|y| y.to_string()),
            cover: last_thumbnail(header),
        };
        let mut tracks = parse_search(&page);
        for track in &mut tracks {
            if track.artist.is_empty() {
                track.artist = artist.clone();
            }
            if track.artist_id.is_none() {
                track.artist_id = artist_id.clone();
            }
            if track.album.is_none() {
                track.album = Some(album.title.clone());
            }
            if track.thumbnail.is_none() {
                track.thumbnail = album.cover.clone();
            }
        }
        Ok(YtAlbumPage { album, artist_id, tracks })
    }

    /// Artists, albums and songs for a search (each kind its own search).
    pub async fn search_everything(&self, query: &str) -> Result<YtFound> {
        let (artists, albums, songs) = tokio::join!(
            self.search_raw(query, Some(ARTISTS_FILTER)),
            self.search_raw(query, Some(ALBUMS_FILTER)),
            self.search_with(query, true),
        );
        // All refused (YouTube blocking the app, no connection): say so,
        // rather than "nothing found".
        if let (Err(err), Err(_), Err(_)) = (&artists, &albums, &songs) {
            bail!("{err:#}");
        }
        let mut found = YtFound::default();
        if let Ok(answer) = artists {
            let mut rows = Vec::new();
            find_all(&answer, "musicResponsiveListItemRenderer", &mut rows);
            found.artists = rows.iter().filter_map(|r| artist_row(r)).collect();
        }
        if let Ok(answer) = albums {
            let mut rows = Vec::new();
            find_all(&answer, "musicResponsiveListItemRenderer", &mut rows);
            found.albums = rows.iter().filter_map(|r| album_row(r)).collect();
        }
        found.songs = songs.unwrap_or_default();
        Ok(found)
    }

    /// An album by an artist, by its title (none when YouTube Music doesn't
    /// have it as written).
    pub async fn find_album(&self, artist: &str, title: &str) -> Result<Option<YtAlbum>> {
        let answer = self.search_raw(&format!("{artist} {title}"), Some(ALBUMS_FILTER)).await?;
        let mut rows = Vec::new();
        find_all(&answer, "musicResponsiveListItemRenderer", &mut rows);
        let wanted = squash(title);
        Ok(rows
            .iter()
            .filter_map(|r| album_row(r))
            .find(|a| {
                let got = squash(&a.title);
                !wanted.is_empty() && (got == wanted || got.starts_with(&wanted) || wanted.starts_with(&got))
            }))
    }

    /// An artist by name (their YouTube Music page).
    pub async fn find_artist(&self, name: &str) -> Result<Option<YtArtist>> {
        let answer = self.search_raw(name, Some(ARTISTS_FILTER)).await?;
        let mut rows = Vec::new();
        find_all(&answer, "musicResponsiveListItemRenderer", &mut rows);
        let wanted = squash(name);
        let artists: Vec<YtArtist> = rows.iter().filter_map(|r| artist_row(r)).collect();
        Ok(artists.iter().find(|a| squash(&a.name) == wanted).or_else(|| artists.first()).cloned())
    }

    /// A song's lyrics as YouTube Music shows them (untimed), and who
    /// provides them ("LyricFind", "Musixmatch"); none when it has none.
    pub async fn lyrics(&self, video_id: &str) -> Result<Option<(String, String)>> {
        let next = self.up_next(video_id).await?;
        let mut tabs = Vec::new();
        find_all(&next, "tabRenderer", &mut tabs);
        let Some(id) = tabs.iter().find_map(|t| {
            t.pointer("/endpoint/browseEndpoint/browseId").and_then(Value::as_str).filter(|id| id.starts_with("MPLY"))
        }) else {
            return Ok(None);
        };
        let page = self.browse(id, None, None).await?;
        let mut shelves = Vec::new();
        find_all(&page, "musicDescriptionShelfRenderer", &mut shelves);
        let Some(shelf) = shelves.first() else { return Ok(None) };
        let text = shelf.get("description").map(run_text).unwrap_or_default();
        if text.trim().is_empty() {
            return Ok(None);
        }
        // "提供元: LyricFind" → "LyricFind".
        let footer = shelf.get("footer").map(run_text).unwrap_or_default();
        let provider = footer.rsplit([':', '：']).next().unwrap_or("").trim().to_string();
        Ok(Some((text, provider)))
    }

    /// The songs YouTube Music plays after `video_id` (its radio).
    pub async fn radio(&self, video_id: &str) -> Result<Vec<YtTrack>> {
        let answer = self.up_next(video_id).await?;
        let mut items = Vec::new();
        find_all(&answer, "playlistPanelVideoRenderer", &mut items);
        let mut seen = std::collections::HashSet::new();
        Ok(items
            .iter()
            .filter_map(|item| {
                let video_id = item.get("videoId").and_then(Value::as_str)?.to_string();
                let artist = item
                    .pointer("/shortBylineText/runs/0/text")
                    .or_else(|| item.pointer("/longBylineText/runs/0/text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let artist_id = item
                    .pointer("/shortBylineText/runs/0/navigationEndpoint/browseEndpoint/browseId")
                    .or_else(|| item.pointer("/longBylineText/runs/0/navigationEndpoint/browseEndpoint/browseId"))
                    .and_then(Value::as_str)
                    .filter(|id| id.starts_with("UC"))
                    .map(str::to_string);
                Some(YtTrack {
                    title: item.get("title").map(run_text)?,
                    artist,
                    artist_id,
                    album: None,
                    duration: item.get("lengthText").map(run_text).and_then(|t| parse_clock(&t)),
                    thumbnail: last_thumbnail(item),
                    video_id,
                })
            })
            .filter(|t| seen.insert(t.video_id.clone()))
            .collect())
    }

    /// The "up next" list YouTube Music plays after a song: its radio.
    pub async fn up_next(&self, video_id: &str) -> Result<Value> {
        let body = json!({
            "context": { "client": {
                "clientName": WEB_REMIX_NAME,
                "clientVersion": WEB_REMIX_VERSION,
                "hl": "ja",
                "gl": "JP",
            }},
            "videoId": video_id,
            "playlistId": format!("RDAMVM{video_id}"),
            "isAudioOnly": true,
        });
        let response = self
            .client
            .post("https://music.youtube.com/youtubei/v1/next?prettyPrint=false")
            .headers(self.music_headers().await)
            .json(&body)
            .send()
            .await
            .context("couldn't reach YouTube Music")?;
        let status = response.status();
        if !status.is_success() {
            bail!("YouTube Music answered {status}");
        }
        response.json().await.context("reading YouTube Music's answer")
    }

    /// A song's audio stream URL. Tries the cached visitor id first, then a
    /// fresh one (YouTube may reject a stale visitor with a bot check).
    /// With one visitor id it tries every player client in turn.
    pub async fn stream(&self, video_id: &str) -> Result<YtStream> {
        let mut last = None;
        for attempt in 0..2 {
            let visitor = match self.visitor(video_id, attempt > 0).await {
                Ok(visitor) => visitor,
                Err(err) => {
                    last = Some(err);
                    continue;
                }
            };
            match self.stream_with_clients(video_id, &visitor).await {
                Ok(stream) => {
                    // Keep a fresh id only once it has worked (one that hasn't
                    // would only make the next song fail again).
                    self.remember_visitor(&visitor);
                    return Ok(stream);
                }
                Err(err) => last = Some(err),
            }
        }
        Err(last.unwrap_or_else(|| anyhow::anyhow!("couldn't get a stream from YouTube")))
    }

    /// Asks each client YouTube gives direct stream URLs to (Vision Pro,
    /// Android VR, iPhone) until one plays: YouTube tends to refuse one at a time.
    async fn stream_with_clients(&self, video_id: &str, visitor: &str) -> Result<YtStream> {
        let mut first_error = None;
        for client in stream_clients() {
            match self.stream_with(video_id, visitor, &client).await {
                Ok(stream) => return Ok(stream),
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
        Err(first_error.unwrap_or_else(|| anyhow::anyhow!("couldn't get a stream from YouTube")))
    }

    async fn stream_with(&self, video_id: &str, visitor: &str, client: &StreamClient) -> Result<YtStream> {
        let mut player_client = json!({
            "clientName": client.name,
            "clientVersion": client.version,
            "hl": "ja",
            "gl": "JP",
            // YouTube needs the visitor id in the body too, not only in the
            // header: without it it answers "confirm you're not a bot".
            "visitorData": visitor,
        });
        for (key, value) in client.extra {
            player_client[key] = json!(value);
        }
        let body = json!({
            "videoId": video_id,
            "context": { "client": player_client },
            "playbackContext": { "contentPlaybackContext": { "html5Preference": "HTML5_PREF_WANTS" } },
            "contentCheckOk": true,
            "racyCheckOk": true,
        });
        let response = self
            .client
            .post(format!("https://{}/youtubei/v1/player?prettyPrint=false", client.host))
            .headers(player_headers(visitor, client))
            .json(&body)
            .send()
            .await
            .context("couldn't reach YouTube")?;
        let status = response.status();
        if !status.is_success() {
            bail!("YouTube answered {status}");
        }
        let value: Value = response.json().await.context("reading YouTube's answer")?;
        let mut stream = parse_stream(video_id, &value)?;
        stream.client = format!("{} {}", client.name, client.version);
        stream.user_agent = client.user_agent.to_string();
        Ok(stream)
    }

    /// Search YouTube Music for a song ("artist title") and stream the best
    /// match. `duration` (seconds) helps pick the right video (the official
    /// one, not a cover or a long mix).
    pub async fn play(&self, artist: &str, title: &str, duration: Option<u32>) -> Result<YtStream> {
        let query = format!("{} {}", artist.trim(), title.trim());
        let query = query.trim();
        if query.is_empty() {
            bail!("no song name to search on YouTube");
        }
        // Official songs first; everything (videos too) if none matches.
        let mut found_any = false;
        for songs_only in [true, false] {
            let tracks = self.search_with(query, songs_only).await?;
            found_any |= !tracks.is_empty();
            if let Some(best) = pick_best(&tracks, artist, title, duration) {
                return self.stream(&best.video_id).await;
            }
        }
        if found_any {
            bail!("no good match on YouTube Music for “{query}”");
        }
        bail!("nothing found on YouTube Music for “{query}”")
    }

    /// A `visitorData` value from YouTube (cached; `refresh` asks for a new
    /// one). Tries YouTube's own small visitor request first, then its pages;
    /// YouTube sometimes serves a bare page without one.
    async fn visitor(&self, video_id: &str, refresh: bool) -> Result<String> {
        if !refresh {
            if let Ok(guard) = self.visitor.lock() {
                if let Some((value, at)) = guard.as_ref() {
                    if at.elapsed() < VISITOR_TTL {
                        return Ok(value.clone());
                    }
                }
            }
        }
        let value = self.fetch_visitor(video_id).await?;
        if !refresh {
            self.remember_visitor(&value);
        }
        Ok(value)
    }

    fn remember_visitor(&self, value: &str) {
        if let Ok(mut guard) = self.visitor.lock() {
            let same = guard.as_ref().is_some_and(|(kept, _)| kept == value);
            if !same {
                *guard = Some((value.to_string(), Instant::now()));
            }
        }
    }

    /// One fresh visitor id from the first source that gives one.
    async fn fetch_visitor(&self, video_id: &str) -> Result<String> {
        let mut errors: Vec<String> = Vec::new();
        match self.visitor_from_endpoint().await {
            Ok(value) => return Ok(value),
            Err(err) => errors.push(format!("{err:#}")),
        }
        match self.visitor_from_home().await {
            Ok(value) => return Ok(value),
            Err(err) => errors.push(format!("{err:#}")),
        }
        match self.visitor_from_sw().await {
            Ok(value) => return Ok(value),
            Err(err) => errors.push(format!("{err:#}")),
        }
        // YouTube sometimes serves a bare watch page without it: every YouTube
        // Music answer carries one too (its response details), so the same
        // song's "up next" request gives it then.
        match self.visitor_from_watch(video_id).await {
            Ok(value) => return Ok(value),
            Err(err) => errors.push(format!("{err:#}")),
        }
        if let Some(value) = self
            .up_next(video_id)
            .await?
            .pointer("/responseContext/visitorData")
            .and_then(Value::as_str)
            .and_then(normalize_visitor)
        {
            return Ok(value);
        }
        bail!("YouTube gave no visitor id ({})", errors.join("; "))
    }

    /// YouTube Music's own small `visitor_id` request.
    async fn visitor_from_endpoint(&self) -> Result<String> {
        let body = json!({
            "context": { "client": {
                "clientName": WEB_REMIX_NAME,
                "clientVersion": WEB_REMIX_VERSION,
                "hl": "ja",
                "gl": "JP",
            }},
        });
        let mut headers = self.music_headers().await;
        headers.insert("x-goog-fieldmask", reqwest::header::HeaderValue::from_static("responseContext.visitorData"));
        let response = self
            .client
            .post("https://music.youtube.com/youtubei/v1/visitor_id?prettyPrint=false")
            .headers(headers)
            .json(&body)
            .send()
            .await
            .context("couldn't reach YouTube Music")?;
        let status = response.status();
        if !status.is_success() {
            bail!("YouTube Music answered {status}");
        }
        let value: Value = response.json().await.context("reading YouTube Music's answer")?;
        value
            .pointer("/responseContext/visitorData")
            .and_then(Value::as_str)
            .and_then(normalize_visitor)
            .context("YouTube Music's visitor request gave no visitor id")
    }

    /// The signed-out YouTube Music home page.
    async fn visitor_from_home(&self) -> Result<String> {
        let html = self
            .client
            .get("https://music.youtube.com/")
            .header("Accept-Language", "ja-JP,ja;q=0.9")
            .send()
            .await
            .context("couldn't open YouTube Music's home page")?
            .error_for_status()
            .context("YouTube Music refused the home page")?
            .text()
            .await
            .context("reading YouTube Music's home page")?;
        visitor_from_text(&html).context("YouTube Music's home page had no visitor id")
    }

    /// YouTube's service worker data: a small list with a visitor id in it.
    async fn visitor_from_sw(&self) -> Result<String> {
        let text = self
            .client
            .get("https://www.youtube.com/sw.js_data")
            .send()
            .await
            .context("couldn't open YouTube's service worker data")?
            .error_for_status()
            .context("YouTube refused the service worker data")?
            .text()
            .await
            .context("reading YouTube's service worker data")?;
        let body = text.trim_start_matches(")]}'").trim();
        let value: Value = serde_json::from_str(body).context("reading YouTube's service worker data")?;
        let list = value
            .get(0)
            .and_then(|a| a.get(2))
            .and_then(Value::as_array)
            .context("YouTube's service worker data had no visitor list")?;
        list.iter()
            .filter_map(Value::as_str)
            .find_map(normalize_visitor)
            .context("YouTube's service worker data had no visitor id")
    }

    async fn visitor_from_watch(&self, video_id: &str) -> Result<String> {
        let html = self
            .client
            .get(format!("https://www.youtube.com/watch?v={video_id}"))
            .header("Accept-Language", "ja-JP,ja;q=0.9")
            .send()
            .await
            .context("couldn't open YouTube's watch page")?
            .text()
            .await
            .context("reading YouTube's watch page")?;
        visitor_from_text(&html).context("YouTube's page had no visitor id")
    }
}

fn search_headers() -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
    headers.insert(reqwest::header::USER_AGENT, reqwest::header::HeaderValue::from_static(WEB_REMIX_UA));
    headers.insert("x-youtube-client-name", reqwest::header::HeaderValue::from_static(WEB_REMIX_ID));
    headers.insert("x-youtube-client-version", reqwest::header::HeaderValue::from_static(WEB_REMIX_VERSION));
    headers.insert(reqwest::header::ORIGIN, reqwest::header::HeaderValue::from_static("https://music.youtube.com"));
    headers.insert(reqwest::header::REFERER, reqwest::header::HeaderValue::from_static("https://music.youtube.com/"));
    headers.insert(reqwest::header::ACCEPT_LANGUAGE, reqwest::header::HeaderValue::from_static("ja-JP,ja;q=0.9"));
    headers
}

/// A player client YouTube gives direct stream URLs to.
struct StreamClient {
    name: &'static str,
    version: &'static str,
    id: &'static str,
    host: &'static str,
    user_agent: &'static str,
    extra: &'static [(&'static str, &'static str)],
}

/// In the order they are asked: Vision Pro first (the one the app has used),
/// then Android VR and iPhone. YouTube tends to break one client at a time.
fn stream_clients() -> Vec<StreamClient> {
    const VR_UA_1: &str = "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip";
    const VR_UA_2: &str = "com.google.android.apps.youtube.vr.oculus/1.43.32 (Linux; U; Android 12; en_US; Quest 3; Build/SQ3A.220605.009.A1; Cronet/107.0.5284.2)";
    const VR_UA_3: &str = "com.google.android.apps.youtube.vr.oculus/1.61.48 (Linux; U; Android 12; en_US; Oculus Quest 3; Build/SQ3A.220605.009.A1; Cronet/132.0.6808.3)";
    const IOS_UA: &str = "com.google.ios.youtube/21.03.1 (iPhone16,2; U; CPU iOS 18_2 like Mac OS X;)";
    const IOS_PRODUCER_UA: &str = "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";
    vec![
        StreamClient {
            name: "VISIONOS",
            version: VISIONOS_VERSION,
            id: VISIONOS_ID,
            host: "music.youtube.com",
            user_agent: VISIONOS_UA,
            extra: &[
                ("deviceMake", "Apple"),
                ("deviceModel", "RealityDevice17,1"),
                ("userAgent", VISIONOS_UA),
                ("osName", "visionOS"),
                ("osVersion", "26.5.23O471"),
            ],
        },
        StreamClient {
            name: "VISIONOS",
            version: "0.1",
            id: VISIONOS_ID,
            host: "music.youtube.com",
            user_agent: VISIONOS_UA,
            extra: &[
                ("deviceMake", "Apple"),
                ("deviceModel", "RealityDevice17,1"),
                ("userAgent", VISIONOS_UA),
                ("osName", "visionOS"),
                ("osVersion", "26.5.23O471"),
            ],
        },
        StreamClient {
            name: "IOS_PRODUCER",
            version: "0.147.945",
            id: "92",
            host: "www.youtube.com",
            user_agent: IOS_PRODUCER_UA,
            extra: &[
                ("deviceMake", "Apple"),
                ("deviceModel", "iPhone16,2"),
                ("osName", "iPhone"),
                ("osVersion", "18.3.2.22D82"),
                ("userAgent", IOS_PRODUCER_UA),
            ],
        },
        StreamClient {
            name: "ANDROID_VR",
            version: "1.65.10",
            id: "28",
            host: "music.youtube.com",
            user_agent: VR_UA_1,
            extra: &[
                ("osName", "Android"),
                ("osVersion", "12L"),
                ("deviceMake", "Oculus"),
                ("deviceModel", "Quest 3"),
                ("androidSdkVersion", "32"),
                ("userAgent", VR_UA_1),
            ],
        },
        StreamClient {
            name: "ANDROID_VR",
            version: "1.43.32",
            id: "28",
            host: "music.youtube.com",
            user_agent: VR_UA_2,
            extra: &[
                ("osName", "Android"),
                ("osVersion", "12"),
                ("deviceMake", "Oculus"),
                ("deviceModel", "Quest 3"),
                ("androidSdkVersion", "32"),
                ("userAgent", VR_UA_2),
            ],
        },
        StreamClient {
            name: "ANDROID_VR",
            version: "1.61.48",
            id: "28",
            host: "music.youtube.com",
            user_agent: VR_UA_3,
            extra: &[
                ("osName", "Android"),
                ("osVersion", "12"),
                ("deviceMake", "Oculus"),
                ("deviceModel", "Quest 3"),
                ("androidSdkVersion", "32"),
                ("userAgent", VR_UA_3),
            ],
        },
        StreamClient {
            name: "IOS",
            version: "21.03.1",
            id: "5",
            host: "music.youtube.com",
            user_agent: IOS_UA,
            extra: &[("osVersion", "18.2.22C152")],
        },
    ]
}

fn player_headers(visitor: &str, client: &StreamClient) -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
    headers.insert(
        reqwest::header::USER_AGENT,
        reqwest::header::HeaderValue::from_str(client.user_agent).unwrap_or_else(|_| reqwest::header::HeaderValue::from_static(VISIONOS_UA)),
    );
    if let Ok(value) = reqwest::header::HeaderValue::from_str(client.id) {
        headers.insert("x-youtube-client-name", value);
    }
    if let Ok(value) = reqwest::header::HeaderValue::from_str(client.version) {
        headers.insert("x-youtube-client-version", value);
    }
    if let Ok(value) = reqwest::header::HeaderValue::from_str(visitor) {
        headers.insert("x-goog-visitor-id", value);
    }
    headers.insert(reqwest::header::ORIGIN, reqwest::header::HeaderValue::from_static(match client.host {
        "music.youtube.com" => "https://music.youtube.com",
        _ => "https://www.youtube.com",
    }));
    headers.insert(
        reqwest::header::REFERER,
        reqwest::header::HeaderValue::from_static(match client.host {
            "music.youtube.com" => "https://music.youtube.com/",
            _ => "https://www.youtube.com/",
        }),
    );
    headers.insert(reqwest::header::ACCEPT_LANGUAGE, reqwest::header::HeaderValue::from_static("ja-JP,ja;q=0.9"));
    headers
}

/// A visitor id in the raw form YouTube expects (`%3D` decoded).
fn normalize_visitor(raw: &str) -> Option<String> {
    let value = percent_decode(raw)?;
    (value.len() >= 17
        && value.starts_with("Cg")
        && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '=')))
        .then_some(value)
}

/// Decodes `%XX` escapes (a visitor id from YouTube's API is URL-encoded).
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = value.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `"VISITOR_DATA":"…"` inside a YouTube page or YouTube Music answer.
fn visitor_from_text(text: &str) -> Option<String> {
    for marker in ["\"VISITOR_DATA\":\"", "VISITOR_DATA\":\"", "\"visitorData\":\""] {
        if let Some(start) = text.find(marker) {
            let rest = &text[start + marker.len()..];
            let Some(end) = rest.find('"') else { continue };
            if let Some(value) = normalize_visitor(&rest[..end]) {
                return Some(value);
            }
        }
    }
    None
}

/// The songs and videos in a YouTube Music search answer: all
/// `musicResponsiveListItemRenderer` entries that play a video.
pub fn parse_search(value: &Value) -> Vec<YtTrack> {
    let mut items = Vec::new();
    collect_items(value, &mut items);
    let mut tracks: Vec<YtTrack> = items.into_iter().filter_map(track_from_item).collect();
    // The same video can appear twice (a song and its video).
    let mut seen = std::collections::HashSet::new();
    tracks.retain(|t| seen.insert(t.video_id.clone()));
    tracks
}

fn collect_items<'a>(value: &'a Value, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            if let Some(item) = map.get("musicResponsiveListItemRenderer") {
                out.push(item);
            }
            for child in map.values() {
                collect_items(child, out);
            }
        }
        Value::Array(list) => {
            for child in list {
                collect_items(child, out);
            }
        }
        _ => {}
    }
}

fn track_from_item(item: &Value) -> Option<YtTrack> {
    let video_id = item
        .pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId")
        .or_else(|| item.pointer("/playlistItemData/videoId"))
        .and_then(Value::as_str)
        .filter(|id| id.len() == 11)?
        .to_string();
    let title = columns_text(item, "flexColumns", "musicResponsiveListItemFlexColumnRenderer", 0)?;
    // Everything after the title: "Song • Artist • Album • 3:20" (or
    // "Video • Channel • 12M views").
    let mut parts: Vec<String> = Vec::new();
    for index in 1..3 {
        if let Some(text) = columns_text(item, "flexColumns", "musicResponsiveListItemFlexColumnRenderer", index) {
            parts.extend(text.split('•').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()));
        }
    }
    parts.extend(
        fixed_texts(item).into_iter().flat_map(|t| {
            t.split('•').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect::<Vec<_>>()
        }),
    );
    let mut duration = None;
    let mut rest: Vec<String> = Vec::new();
    for part in parts {
        if duration.is_none() {
            if let Some(seconds) = parse_clock(&part) {
                duration = Some(seconds);
                continue;
            }
        }
        if is_kind(&part) || is_year(&part) || is_stat(&part) {
            continue;
        }
        rest.push(part);
    }
    let artist = rest.first().cloned().unwrap_or_default();
    let album = rest.get(1).cloned();
    // The first link to an artist's page in the details.
    let artist_id = (1..3).find_map(|index| {
        item.pointer(&format!("/flexColumns/{index}/musicResponsiveListItemFlexColumnRenderer/text/runs"))?
            .as_array()?
            .iter()
            .find_map(|run| run.pointer("/navigationEndpoint/browseEndpoint/browseId")?.as_str().filter(|id| id.starts_with("UC")))
            .map(str::to_string)
    });
    let thumbnail = item
        .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
        .and_then(Value::as_array)
        .and_then(|list| list.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(YtTrack { video_id, title, artist, artist_id, album, duration, thumbnail })
}

fn columns_text(item: &Value, key: &str, renderer: &str, index: usize) -> Option<String> {
    let runs = item
        .get(key)?
        .get(index)?
        .get(renderer)?
        .pointer("/text/runs")
        .and_then(Value::as_array)?;
    let text: String = runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect();
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn fixed_texts(item: &Value) -> Vec<String> {
    let Some(list) = item.get("fixedColumns").and_then(Value::as_array) else { return Vec::new() };
    list.iter()
        .filter_map(|col| {
            let runs = col.pointer("/musicResponsiveListItemFixedColumnRenderer/text/runs").and_then(Value::as_array)?;
            let text: String = runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect();
            let text = text.trim().to_string();
            (!text.is_empty()).then_some(text)
        })
        .collect()
}

/// "3:20" or "1:02:03" → seconds.
pub fn parse_clock(text: &str) -> Option<u32> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 || !parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty()) {
        return None;
    }
    let mut seconds = 0u32;
    for part in parts {
        seconds = seconds * 60 + part.parse::<u32>().ok()?;
    }
    Some(seconds)
}

fn is_kind(text: &str) -> bool {
    matches!(
        text,
        "曲" | "動画" | "シングル" | "アルバム" | "EP" | "プレイリスト" | "ポッドキャスト" | "チャンネル" | "アーティスト" | "Song" | "Video"
            | "Single" | "Album" | "Playlist" | "Artist"
    )
}

/// "2026" or "2026年".
fn is_year(text: &str) -> bool {
    let text = text.trim_end_matches('年');
    text.len() == 4 && text.chars().all(|c| c.is_ascii_digit()) && (text.starts_with("19") || text.starts_with("20"))
}

/// "再生回数 12億 回", "259万回視聴", "月間視聴者数: …": counts, not names.
fn is_stat(text: &str) -> bool {
    ["回視聴", "再生回数", "視聴者数", "週", "月間", "views", "plays"].iter().any(|w| text.contains(w))
}

/// The stream in YouTube's player answer: the best audio-only format with a
/// direct URL (m4a AAC first, which iOS plays best; else WebM Opus; else the
/// HLS manifest if that's all there is).
pub fn parse_stream(video_id: &str, value: &Value) -> Result<YtStream> {
    let status = value.pointer("/playabilityStatus/status").and_then(Value::as_str).unwrap_or("");
    if status != "OK" {
        let reason = value
            .pointer("/playabilityStatus/reason")
            .and_then(Value::as_str)
            .unwrap_or("this track can't be played");
        bail!("YouTube won't play this track: {reason}");
    }
    let details = value.get("videoDetails");
    let title = details.and_then(|d| d.get("title")).and_then(Value::as_str).map(str::to_string);
    let artist = details.and_then(|d| d.get("author")).and_then(Value::as_str).map(str::to_string);
    let duration = details
        .and_then(|d| d.get("lengthSeconds"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u32>().ok());

    let formats: Vec<&Value> = value
        .pointer("/streamingData/adaptiveFormats")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter(|f| f.get("url").and_then(Value::as_str).is_some()).collect())
        .unwrap_or_default();
    let audio = |prefix: &str| -> Option<&Value> {
        formats
            .iter()
            .copied()
            .filter(|f| f.get("mimeType").and_then(Value::as_str).is_some_and(|m| m.starts_with(prefix)))
            .max_by_key(|f| f.get("bitrate").and_then(Value::as_u64).unwrap_or(0))
    };
    let stream = |format: &Value| {
        let url = format.get("url").and_then(Value::as_str).unwrap_or_default().to_string();
        let mime = format.get("mimeType").and_then(Value::as_str).unwrap_or("audio/mp4").to_string();
        let bitrate = format.get("bitrate").and_then(Value::as_u64).map(|n| n as u32);
        YtStream { video_id: video_id.to_string(), url, mime, bitrate, title: title.clone(), artist: artist.clone(), duration, client: String::new(), user_agent: String::new() }
    };
    // AAC first (plays everywhere), then HLS (Apple's own streaming).
    if let Some(format) = audio("audio/mp4") {
        return Ok(stream(format));
    }
    if let Some(hls) = value.pointer("/streamingData/hlsManifestUrl").and_then(Value::as_str) {
        return Ok(YtStream {
            video_id: video_id.to_string(),
            url: hls.to_string(),
            mime: "application/vnd.apple.mpegurl".into(),
            bitrate: None,
            title,
            artist,
            duration,
            client: String::new(),
            user_agent: String::new(),
        });
    }
    // WebM (Opus) last, and never on iOS: its web view can't play it (the
    // player only says "error 4").
    if let Some(format) = audio("audio/webm") {
        if cfg!(target_os = "ios") {
            bail!("YouTube only has this song in a format iPhones can't play (WebM)");
        }
        return Ok(stream(format));
    }
    bail!("YouTube returned no playable audio for this track")
}

/// The best search result for a song. Its title must match, and its artist
/// too, unless the title is exactly the same and so is its length (a
/// channel's name can differ from the artist's). Live versions, covers,
/// karaoke and the like are pushed down unless the song's title says so; a
/// matching length breaks ties.
pub fn pick_best<'a>(tracks: &'a [YtTrack], artist: &str, title: &str, duration: Option<u32>) -> Option<&'a YtTrack> {
    let want_title = squash(title);
    let want_artist = squash(artist);
    if want_title.is_empty() {
        return tracks.first();
    }
    let wanted_lower = title.to_lowercase();
    // A title in Latin letters only (romaji or English).
    let romanized = !japanese(title);
    let mut scored: Vec<(i32, &YtTrack)> = tracks
        .iter()
        .filter_map(|track| {
            let cand_title = squash(&track.title);
            let cand_base = squash(&base_title(&track.title));
            let cand_artist = squash(&track.artist);
            let by_artist = !want_artist.is_empty()
                && !cand_artist.is_empty()
                && (cand_artist.contains(&want_artist) || want_artist.contains(&cand_artist) || cand_title.contains(&want_artist));
            let length = match (duration, track.duration) {
                (Some(want), Some(got)) => Some(want.abs_diff(got)),
                _ => None,
            };
            let exact = cand_title == want_title || cand_base == want_title;
            let mut score = if exact {
                100
            } else if !cand_title.is_empty() && (cand_title.contains(&want_title) || want_title.contains(&cand_title)) {
                60
            } else if contains_either(&cand_base, &want_title) {
                40
            } else if by_artist && romanized && japanese(&track.title) && length.is_some_and(|d| d <= 4) {
                // The catalog's romaji ("Hashire") for a title YouTube Music
                // has in kanji/kana (走れ): can't be compared, so only by the
                // same artist with the very same length.
                50
            } else {
                return None;
            };
            // Not by the artist: only the very same song, same length.
            if !by_artist && !(exact && length.is_some_and(|d| d <= 5)) {
                return None;
            }
            if by_artist {
                score += 25;
            }
            score += match length {
                Some(0..=4) => 30,
                Some(5..=15) => 15,
                Some(16..=40) => 0,
                Some(_) => -40,
                None => 0,
            };
            let lower = track.title.to_lowercase();
            if OTHER_VERSIONS.iter().any(|w| lower.contains(w) && !wanted_lower.contains(w)) {
                score -= 50;
            }
            Some((score, track))
        })
        .filter(|(score, _)| *score >= 40)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.first().map(|(_, track)| *track)
}

/// Written in Japanese: any kana or kanji.
fn japanese(text: &str) -> bool {
    text.chars().any(|c| matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{FF66}'..='\u{FF9D}'))
}

/// Every value under `key`, anywhere in an answer.
fn find_all<'a>(value: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            if let Some(found) = map.get(key) {
                out.push(found);
            }
            for child in map.values() {
                find_all(child, key, out);
            }
        }
        Value::Array(list) => {
            for child in list {
                find_all(child, key, out);
            }
        }
        _ => {}
    }
}

/// A text made of runs ({"runs": [{"text": …}]}).
fn run_text(value: &Value) -> String {
    value
        .get("runs")
        .and_then(Value::as_array)
        .map(|runs| runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect())
        .or_else(|| value.get("simpleText").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

/// The largest picture of an item.
fn last_thumbnail(value: &Value) -> Option<String> {
    let mut lists = Vec::new();
    find_all(value, "thumbnails", &mut lists);
    lists.iter().find_map(|list| list.as_array()?.last()?.get("url")?.as_str().map(str::to_string))
}

/// An artist in a list (charts, search): their name, page and picture.
fn artist_row(row: &Value) -> Option<YtArtist> {
    let id = row.pointer("/navigationEndpoint/browseEndpoint/browseId").and_then(Value::as_str)?;
    if !id.starts_with("UC") {
        return None;
    }
    let name = row.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text").map(run_text)?;
    if name.is_empty() {
        return None;
    }
    Some(YtArtist { id: id.to_string(), name, picture: last_thumbnail(row) })
}

/// An album in a search's list: "アルバム • スピッツ • 2026年".
fn album_row(row: &Value) -> Option<YtAlbum> {
    let id = row.pointer("/navigationEndpoint/browseEndpoint/browseId").and_then(Value::as_str)?;
    if !id.starts_with("MPRE") {
        return None;
    }
    let title = row.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text").map(run_text)?;
    let details = row.pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text").map(run_text).unwrap_or_default();
    let parts: Vec<&str> = details.split('•').map(str::trim).filter(|p| !p.is_empty()).collect();
    Some(YtAlbum {
        id: id.to_string(),
        title,
        artist: parts.get(1).map(|a| a.to_string()).unwrap_or_default(),
        kind: parts.first().map(|k| k.to_string()),
        year: parts.iter().find(|p| is_year(p)).map(|y| y.to_string()),
        cover: last_thumbnail(row),
    })
}

/// An album card on an artist's page: its title and year.
fn album_card(card: &Value, artist: &str, kind: &str) -> Option<YtAlbum> {
    let id = card.pointer("/navigationEndpoint/browseEndpoint/browseId").and_then(Value::as_str)?;
    if !id.starts_with("MPRE") {
        return None;
    }
    let subtitle = card.get("subtitle").map(run_text).unwrap_or_default();
    Some(YtAlbum {
        id: id.to_string(),
        title: card.get("title").map(run_text).filter(|t| !t.is_empty())?,
        artist: artist.to_string(),
        kind: Some(kind.to_string()),
        year: subtitle.split('•').map(str::trim).find(|p| is_year(p)).map(str::to_string),
        cover: last_thumbnail(card),
    })
}

/// A playlist card (charts, genre pages): only those that open a playlist.
fn playlist_card(card: &Value) -> Option<YtPlaylist> {
    let id = card.pointer("/navigationEndpoint/browseEndpoint/browseId").and_then(Value::as_str)?;
    if !id.starts_with("VL") {
        return None;
    }
    Some(YtPlaylist {
        id: id.to_string(),
        title: card.get("title").map(run_text).filter(|t| !t.is_empty())?,
        subtitle: card.get("subtitle").map(run_text).filter(|t| !t.is_empty()),
        thumbnail: last_thumbnail(card),
    })
}

fn contains_either(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && (a.contains(b) || b.contains(a))
}

/// A song title without what video titles add: "(Official Video)",
/// "[MV]", " - Topic".
fn base_title(title: &str) -> String {
    let mut text = title.to_string();
    for open in ['(', '（', '[', '【'] {
        let close = match open {
            '(' => ')',
            '（' => '）',
            '[' => ']',
            _ => '】',
        };
        if let (Some(start), Some(end)) = (text.find(open), text.rfind(close)) {
            if start < end {
                text.replace_range(start..=end, " ");
            }
        }
    }
    text.trim().to_string()
}

fn squash(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against YouTube Music itself: `cargo test -p jp_tv_core live_search -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn live_search() {
        let yt = YouTubeMusic::new().unwrap();
        for (name, params) in [("artists", Some(ARTISTS_FILTER)), ("albums", Some(ALBUMS_FILTER)), ("any", None)] {
            match yt.search_raw("YOASOBI", params).await {
                Ok(answer) => {
                    let mut rows = Vec::new();
                    find_all(&answer, "musicResponsiveListItemRenderer", &mut rows);
                    println!("{name}: {} rows", rows.len());
                }
                Err(err) => println!("{name}: {err:#}"),
            }
        }
        match yt.search_with("YOASOBI", true).await {
            Ok(songs) => println!("songs: {}", songs.len()),
            Err(err) => println!("songs: {err:#}"),
        }
        let found = yt.search_everything("YOASOBI").await.unwrap();
        println!("everything: {} artists, {} albums, {} songs", found.artists.len(), found.albums.len(), found.songs.len());
        if let Some(artist) = found.artists.first() {
            match yt.artist_page(&artist.id).await {
                Ok(page) => println!("artist page: {} songs, {} albums", page.songs.len(), page.albums.len()),
                Err(err) => println!("artist page: {err:#}"),
            }
        }
        if let Some(album) = found.albums.first() {
            match yt.album_page(&album.id).await {
                Ok(page) => println!("album page: {} tracks", page.tracks.len()),
                Err(err) => println!("album page: {err:#}"),
            }
        }
        if let Some(song) = found.songs.first() {
            match yt.stream(&song.video_id).await {
                Ok(_) => println!("stream: ok"),
                Err(err) => println!("stream: {err:#}"),
            }
        }
    }

    #[test]
    fn reads_song_and_skips_artist_rows() {
        let answer = json!({
            "contents": { "tabbedSearchResultsRenderer": { "tabs": [ { "tabRenderer": { "content": {
                "sectionListRenderer": { "contents": [ { "musicShelfRenderer": { "contents": [
                    { "musicResponsiveListItemRenderer": {
                        "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [
                            { "url": "https://i.ytimg.com/vi/abc/1.jpg" }
                        ] } } },
                        "overlay": { "musicItemThumbnailOverlayRenderer": { "content": { "musicPlayButtonRenderer": {
                            "playNavigationEndpoint": { "watchEndpoint": { "videoId": "SX_ViT4Ra7k" } }
                        } } } },
                        "flexColumns": [
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [ { "text": "Lemon" } ] } } },
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [
                                { "text": "曲" }, { "text": " • " }, { "text": "米津玄師" }
                            ] } } }
                        ]
                    } },
                    { "musicResponsiveListItemRenderer": {
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "UCC_OGcKdYY" } },
                        "flexColumns": [
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [ { "text": "米津玄師" } ] } } },
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [ { "text": "アーティスト" } ] } } }
                        ]
                    } },
                    { "musicResponsiveListItemRenderer": {
                        "overlay": { "musicItemThumbnailOverlayRenderer": { "content": { "musicPlayButtonRenderer": {
                            "playNavigationEndpoint": { "watchEndpoint": { "videoId": "pvc2MIM2zpY" } }
                        } } } },
                        "flexColumns": [
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [ { "text": "Lemon (Lyrics)" } ] } } },
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [
                                { "text": "動画" }, { "text": " • " }, { "text": "Hollow of Japan" }, { "text": " • " }, { "text": "259万回視聴" }
                            ] } } }
                        ]
                    } }
                ] } } ] }
            } } } ] } }
        })
        .to_string();
        let value: Value = serde_json::from_str(&answer).unwrap();
        let tracks = parse_search(&value);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].video_id, "SX_ViT4Ra7k");
        assert_eq!(tracks[0].title, "Lemon");
        assert_eq!(tracks[0].artist, "米津玄師");
        assert_eq!(tracks[0].thumbnail.as_deref(), Some("https://i.ytimg.com/vi/abc/1.jpg"));
        assert_eq!(tracks[1].video_id, "pvc2MIM2zpY");
        assert_eq!(tracks[1].artist, "Hollow of Japan");
        assert_eq!(tracks[1].album, None);
    }

    #[test]
    fn reads_stream_and_picks_m4a() {
        let answer = json!({
            "playabilityStatus": { "status": "OK" },
            "videoDetails": { "title": "Lemon", "author": "米津玄師", "lengthSeconds": "274" },
            "streamingData": { "adaptiveFormats": [
                { "itag": 251, "mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 153279, "url": "https://x/webm" },
                { "itag": 140, "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "bitrate": 130788, "url": "https://x/m4a" },
                { "itag": 139, "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"", "bitrate": 50195, "url": "https://x/m4a-low" },
                { "itag": 137, "mimeType": "video/mp4; codecs=\"avc1\"", "bitrate": 4000000, "url": "https://x/video" }
            ] }
        });
        let stream = parse_stream("SX_ViT4Ra7k", &answer).unwrap();
        assert_eq!(stream.url, "https://x/m4a");
        assert_eq!(stream.mime, "audio/mp4; codecs=\"mp4a.40.2\"");
        assert_eq!(stream.duration, Some(274));
    }

    #[test]
    fn says_why_youtube_refused() {
        let answer = json!({ "playabilityStatus": { "status": "LOGIN_REQUIRED", "reason": "ログインしてください。" } });
        let err = parse_stream("x", &answer).unwrap_err().to_string();
        assert!(err.contains("YouTube won't play this track"));
    }

    #[test]
    fn picks_the_matching_song() {
        let track = |id: &str, title: &str, artist: &str, duration: Option<u32>| YtTrack {
            video_id: id.into(),
            title: title.into(),
            artist: artist.into(),
            artist_id: None,
            album: None,
            duration,
            thumbnail: None,
        };
        let list = vec![
            track("aaaaaaaaaaa", "Lemon (Cover)", "Someone", Some(240)),
            track("bbbbbbbbbbb", "Lemon", "Kenshi Yonezu", Some(600)),
            track("ccccccccccc", "Lemon", "Kenshi Yonezu", Some(274)),
        ];
        let best = pick_best(&list, "Kenshi Yonezu", "Lemon", Some(274)).unwrap();
        assert_eq!(best.video_id, "ccccccccccc");
    }

    #[test]
    fn skips_other_artists_and_live_versions() {
        let track = |id: &str, title: &str, artist: &str, duration: Option<u32>| YtTrack {
            video_id: id.into(),
            title: title.into(),
            artist: artist.into(),
            artist_id: None,
            album: None,
            duration,
            thumbnail: None,
        };
        // A title that merely contains the word, by someone else.
        let list = vec![track("aaaaaaaaaaa", "Warp Knitting Machines Explained", "Some Channel", Some(600))];
        assert!(pick_best(&list, "tricot", "WARP", Some(200)).is_none());
        // The live clip loses to the studio song.
        let list = vec![
            track("aaaaaaaaaaa", "tricot \"SUKIMA - YOSOIKI\" live at Bush Hall", "tricot", Some(260)),
            track("bbbbbbbbbbb", "YOSOIKI", "tricot", Some(214)),
        ];
        assert_eq!(pick_best(&list, "tricot", "YOSOIKI", Some(214)).unwrap().video_id, "bbbbbbbbbbb");
        // The catalog's romaji for the kanji title, same artist and length.
        let list = vec![
            track("ddddddddddd", "飛べ", "tricot", Some(201)),
            track("eeeeeeeeeee", "走れ", "tricot", Some(187)),
        ];
        assert_eq!(pick_best(&list, "tricot", "Hashire", Some(188)).unwrap().video_id, "eeeeeeeeeee");
        // …but not another song of theirs with a different length.
        let list = vec![track("ddddddddddd", "飛べ", "tricot", Some(201))];
        assert!(pick_best(&list, "tricot", "Hashire", Some(188)).is_none());
        // Same song, a channel named differently, the very same length: kept.
        let list = vec![track("ccccccccccc", "IRIS OUT", "米津玄師", Some(150))];
        assert!(pick_best(&list, "Kenshi Yonezu", "IRIS OUT", Some(151)).is_some());
    }

    #[test]
    fn reads_visitor_from_page() {
        let html = r#"<script>window.WIZ={"VISITOR_DATA":"CgtFa094UlNjSjY5AAAA_BBBB%3D%3D"}</script>"#;
        assert_eq!(visitor_from_text(html).as_deref(), Some("CgtFa094UlNjSjY5AAAA_BBBB=="));
        // A page without a usable id is skipped, not returned.
        assert_eq!(visitor_from_text(r#"{"VISITOR_DATA":""}"#), None);
    }

    #[test]
    fn asks_more_than_one_client() {
        let clients = stream_clients();
        assert_eq!(clients[0].name, "VISIONOS");
        assert!(clients.iter().any(|c| c.name == "ANDROID_VR"));
        assert!(clients.iter().any(|c| c.name == "IOS"));
    }
}






