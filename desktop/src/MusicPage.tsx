import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

// ------------------------------------------------------------------ types --

/** Everything comes from YouTube Music: ids are its pages' ("UC…" for an
 * artist, "MPREb…" for an album) and songs play by their video id. */
type Artist = { id: string; name: string; picture: string | null };
type Album = {
  id: string;
  title: string;
  cover: string | null;
  artist: string;
  artist_id: string | null;
  /** As YouTube Music says it: "アルバム", "シングル", "EP". */
  kind: string | null;
  /** A year, or a date from Japan's chart. */
  released: string | null;
};
type Track = {
  id: number;
  title: string;
  duration: number | null;
  number: number | null;
  artist: string;
  album: string | null;
  /** Its album's page, when known (else found by name). */
  album_id: string | null;
  cover: string | null;
  video_id: string;
};
type Playlist = { id: string; title: string; cover: string | null; tracks: number | null };
type Playlists = { curated: Playlist[]; moods: Playlist[] };
type PlaylistPage = { playlist: Playlist; description: string | null; tracks: Track[] };
type Found = { artists: Artist[]; albums: Album[]; tracks: Track[] };
/** The home's rows: Japan's charts. */
type Home = { artists: Artist[]; albums: Album[]; new_releases: Album[] };
type ArtistPage = { artist: Artist; top: Track[]; albums: Album[]; singles: Album[] };
type AlbumPage = { album: Album; tracks: Track[] };

/** A YouTube Music audio stream (see `music_youtube_stream`). */
type YtStream = {
  video_id: string;
  url: string;
  mime: string;
  bitrate: number | null;
  title: string | null;
  artist: string | null;
  duration: number | null;
};

/** Where the page is: search, an artist, an album (a stack, for back). */
type View =
  | { kind: "artist"; id: string }
  | { kind: "album"; id: string; play?: number }
  /** A YouTube Music playlist ("VL…") or an artist's radio ("radio:<id>"). */
  | { kind: "playlist"; id: string; autoPlay?: boolean };

/** What's playing. */
type Playing = {
  track: Track;
  /** The album's tracks: the next one plays after it. */
  queue: Track[];
  url: string | null;
  /** "connecting" while its audio is found; "failed" when it can't play. */
  status: "connecting" | "ready" | "failed";
  /** Why it failed. */
  reason?: string;
};

// -------------------------------------------------------------- helpers ---

const RECENT_KEY = "kofu.music.recent";

/** A tenth of a second of silence (a WAV), played at a tap to unlock the
 * player on iOS without resuming the song before. */
const SILENCE =
  "data:audio/wav;base64,UklGRiQAAABXQVZFZm10IBAAAAABAAEAQB8AAEAfAAABAAgAZGF0YQAAAAA=";

function readRecent(): Artist[] {
  try {
    const list: Artist[] = JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]");
    // Only YouTube Music artists (older entries had other ids).
    return list.filter((a) => typeof a.id === "string" && a.id.startsWith("UC"));
  } catch {
    return [];
  }
}

function rememberArtist(artist: Artist) {
  try {
    const list = [artist, ...readRecent().filter((a) => a.id !== artist.id)].slice(0, 12);
    localStorage.setItem(RECENT_KEY, JSON.stringify(list));
  } catch {
    // Private mode: nothing remembered.
  }
}

function duration(seconds: number | null): string {
  if (seconds == null) return "";
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

function year(date: string | null): string {
  return date ? date.slice(0, 4) : "";
}

/** "Album", "Single", "EP" (YouTube Music says them in Japanese). */
function kindLabel(kind: string | null): string {
  if (!kind) return "Album";
  if (kind.includes("シングル") || /single/i.test(kind)) return "Single";
  if (/ep/i.test(kind)) return "EP";
  return "Album";
}

// ------------------------------------------------------------------ page --

type Props = {
  onError: (message: string) => void;
  /** Another section is shown: only the player stays (music plays on). */
  hidden?: boolean;
  /** Back to the Music section (from the player, elsewhere). */
  onShow?: () => void;
  /** Whether there's a page to go back to (the app's top-left button). */
  onBackChange?: (back: (() => void) | null) => void;
};

/** Music: search the catalog (artists, albums, songs), browse artists,
 * albums, charts and playlists; songs play from YouTube Music (see
 * `music_youtube_play`); when one can't, the player says why. */
export default function MusicPage({ onError, hidden = false, onShow, onBackChange }: Props) {
  const [stack, setStack] = useState<View[]>([]);
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<Found | null>(null);
  const [searching, setSearching] = useState(false);
  const [recent, setRecent] = useState<Artist[]>(readRecent);
  const [home, setHome] = useState<Home | null>(null);
  const [lists, setLists] = useState<Playlists | null>(null);
  const [homeError, setHomeError] = useState<string | null>(null);

  // The home's rows (Japan's charts), fresh each time Music opens.
  useEffect(() => {
    const today = new Date().toISOString().slice(0, 10);
    invoke<Home>("music_home", { today })
      .then(setHome)
      .catch((err) => setHomeError(String(err)));
    invoke<Playlists>("music_playlists")
      .then(setLists)
      .catch(() => {});
  }, []);

  /** A song's album by its name (when its page isn't known). */
  const openAlbumByName = async (artist: string, title: string) => {
    try {
      const id = await invoke<string>("music_find_album", { artist, title });
      go({ kind: "album", id });
    } catch (err) {
      onError(String(err));
    }
  };
  const [playing, setPlaying] = useState<Playing | null>(null);
  const [paused, setPaused] = useState(true);
  const [progress, setProgress] = useState(0);
  /** A song that hasn't started a while after asking (a slow connection). */
  const [stalled, setStalled] = useState(false);
  const audioRef = useRef<HTMLAudioElement>(null);
  const mainRef = useRef<HTMLElement>(null);
  const playRun = useRef(0);
  // Search as you type (a moment after the last key).
  useEffect(() => {
    const words = query.trim();
    if (!words) {
      setFound(null);
      return;
    }
    let alive = true;
    setSearching(true);
    const timer = window.setTimeout(() => {
      invoke<Found>("music_catalog_search", { query: words })
        .then((result) => alive && setFound(result))
        .catch((err) => alive && onError(String(err)))
        .finally(() => alive && setSearching(false));
    }, 350);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [query, onError]);

  const go = (view: View) => {
    setStack((current) => [...current, view]);
    mainRef.current?.scrollIntoView({ block: "start" });
  };
  const back = useCallback(() => setStack((current) => current.slice(0, -1)), []);
  const view = stack[stack.length - 1];

  // iPhone: the app's top-left button goes back while on an artist or album.
  const canGoBack = !hidden && stack.length > 0;
  useEffect(() => {
    onBackChange?.(canGoBack ? back : null);
  }, [back, canGoBack, onBackChange]);
  useEffect(() => () => onBackChange?.(null), [onBackChange]);

  /** Play a song from YouTube Music (the next one in `queue` plays after it). */
  const play = useCallback(
    async (track: Track, queue: Track[]) => {
      const run = ++playRun.current;
      // While still in the tap: the song before stops, and the player is
      // started on a moment of silence (not the song before, which would
      // play on) so it counts as started by the user and the new song may
      // start by itself once it's found.
      const audio = audioRef.current;
      if (audio) {
        audio.pause();
        audio.src = SILENCE;
        audio.play().catch(() => {});
      }
      setPlaying({ track, queue, url: null, status: "connecting" });
      try {
        // Every song is YouTube Music's: it plays by its id.
        const yt = await invoke<YtStream>("music_youtube_stream", { videoId: track.video_id });
        if (run !== playRun.current) return;
        setPlaying({ track, queue, url: yt.url, status: "ready" });
      } catch (err) {
        invoke("music_note", { line: `youtube couldn't play "${track.artist} - ${track.title}": ${err}` }).catch(() => {});
        if (run !== playRun.current) return;
        setPlaying({ track, queue, url: null, status: "failed", reason: String(err) });
      }
    },
    [],
  );

  // The song's audio into the one player, and playing.
  useEffect(() => {
    const audio = audioRef.current;
    if (!audio) return;
    const url = playing?.url;
    if (!url) {
      // Waiting for the new song, or it failed: nothing of the one before.
      if (playing?.status !== "ready") {
        audio.pause();
        if (audio.getAttribute("src") !== SILENCE) audio.removeAttribute("src");
      }
      return;
    }
    if (audio.getAttribute("src") !== url) {
      audio.src = url;
      setProgress(0);
    }
    audio.play().catch((err) => {
      // Blocked from starting itself: ▶ starts it.
      invoke("music_note", { line: `${playing?.track.title}: play() refused: ${err}` }).catch(() => {});
      setPaused(true);
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [playing?.url]);

  // Not playing 20 s after a song was asked for: say so.
  useEffect(() => {
    setStalled(false);
    if (!playing?.url) return;
    const timer = window.setTimeout(() => {
      const audio = audioRef.current;
      if (audio && audio.currentTime === 0) setStalled(true);
    }, 20000);
    return () => window.clearTimeout(timer);
  }, [playing?.url]);

  // The next track when one ends.
  const playNext = useCallback(() => {
    if (!playing) return;
    const index = playing.queue.indexOf(playing.track);
    const next = playing.queue[index + 1];
    if (!next) return;
    play(next, playing.queue);
  }, [play, playing]);

  // The track before (or this one from its start, past its first seconds).
  const playPrevious = useCallback(() => {
    if (!playing) return;
    const audio = audioRef.current;
    const index = playing.queue.indexOf(playing.track);
    const before = playing.queue[index - 1];
    if (!before || (audio && audio.currentTime > 3)) {
      if (audio) audio.currentTime = 0;
      return;
    }
    play(before, playing.queue);
  }, [play, playing]);

  const togglePlay = useCallback(() => {
    const audio = audioRef.current;
    if (!audio) return;
    if (audio.paused) audio.play().catch(() => {});
    else audio.pause();
  }, []);

  // The lock screen and Control Center: the song, its cover, and the buttons.
  useEffect(() => {
    const session = navigator.mediaSession;
    if (!session || !playing) return;
    try {
      session.metadata = new MediaMetadata({
        title: playing.track.title,
        artist: playing.track.artist,
        album: playing.track.album ?? "",
        artwork: playing.track.cover ? [{ src: playing.track.cover, sizes: "1000x1000", type: "image/jpeg" }] : [],
      });
      session.setActionHandler("play", () => audioRef.current?.play().catch(() => {}));
      session.setActionHandler("pause", () => audioRef.current?.pause());
      session.setActionHandler("nexttrack", playNext);
      session.setActionHandler("previoustrack", playPrevious);
    } catch {
      // An older web view: no lock-screen controls.
    }
  }, [playNext, playPrevious, playing]);

  // A video opening pauses the music.
  useEffect(() => {
    const pause = () => audioRef.current?.pause();
    window.addEventListener("kofu:pause-music", pause);
    return () => window.removeEventListener("kofu:pause-music", pause);
  }, []);

  // Other sections leave room for the player at the bottom.
  useEffect(() => {
    document.documentElement.classList.toggle("music-playing", !!playing);
    return () => document.documentElement.classList.remove("music-playing");
  }, [playing]);

  return (
    <section ref={mainRef} className={`music-page${hidden ? " hidden" : ""}`}>
      {/* Kept while another section shows (hidden), so the page is as left. */}
      <div className="music-content" style={hidden ? { display: "none" } : undefined}>
      {view?.kind === "playlist" ? (
        <PlaylistView
          key={`playlist-${view.id}`}
          id={view.id}
          autoPlay={!!view.autoPlay}
          onError={onError}
          onBack={back}
          onPlay={play}
          playingId={playing?.track.id ?? null}
        />
      ) : view?.kind === "artist" ? (
        <ArtistView
          key={`artist-${view.id}`}
          id={view.id}
          onBack={back}
          onError={onError}
          onAlbum={(album) => go({ kind: "album", id: album.id })}
          onTrack={(track, list) => play(track, list)}
          onRadio={(id) => go({ kind: "playlist", id: `radio:${id}`, autoPlay: true })}
          onSeen={(artist) => {
            rememberArtist(artist);
            setRecent(readRecent());
          }}
          playingId={playing?.track.id ?? null}
        />
      ) : view?.kind === "album" ? (
        <AlbumView
          key={`album-${view.id}`}
          id={view.id}
          autoPlay={view.play ?? null}
          onBack={back}
          onError={onError}
          onArtist={(id) => go({ kind: "artist", id })}
          onPlay={play}
          playing={playing}
        />
      ) : (
        <div className="music-home">
          <div className="music-searchbar">
            <input
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder="Artists, albums, songs"
              enterKeyHint="search"
              autoCorrect="off"
            />
            {query && (
              <button className="music-clear" onClick={() => setQuery("")} aria-label="Clear">
                ✕
              </button>
            )}
          </div>

          {!query.trim() && recent.length > 0 && (
            <Row title="Recently viewed">
              {recent.map((artist) => (
                <ArtistCircle key={artist.id} artist={artist} onOpen={() => go({ kind: "artist", id: artist.id })} />
              ))}
            </Row>
          )}
          {!query.trim() && (
            <>
              {homeError && <p className="music-error">Couldn't load the charts: {homeError}</p>}
              {!home && !homeError && <HomeSkeleton />}
              {home && home.artists.length > 0 && (
                <Row title="Popular artists">
                  {home.artists.map((artist) => (
                    <ArtistCircle key={artist.id} artist={artist} onOpen={() => go({ kind: "artist", id: artist.id })} />
                  ))}
                </Row>
              )}
              {home && home.albums.length > 0 && (
                <Row title="Popular albums & singles">
                  {home.albums.map((album) => (
                    <AlbumCard key={album.id} album={album} onOpen={() => go({ kind: "album", id: album.id })} />
                  ))}
                </Row>
              )}
              {home && home.new_releases.length > 0 && (
                <Row title="New releases">
                  {home.new_releases.map((album) => (
                    <AlbumCard key={album.id} album={album} showDate onOpen={() => go({ kind: "album", id: album.id })} />
                  ))}
                </Row>
              )}
              {lists && lists.curated.length > 0 && (
                <Row title="Playlists">
                  {lists.curated.map((list) => (
                    <PlaylistCard key={list.id} list={list} onOpen={() => go({ kind: "playlist", id: list.id })} />
                  ))}
                </Row>
              )}
              {lists && lists.moods.length > 0 && (
                <Row title="Moods">
                  {lists.moods.map((list) => (
                    <PlaylistCard key={list.id} list={list} onOpen={() => go({ kind: "playlist", id: list.id })} />
                  ))}
                </Row>
              )}
            </>
          )}

          {query.trim() && searching && !found && <p className="muted music-wait">Searching…</p>}
          {found && query.trim() && (
            <>
              {found.artists.length > 0 && (
                <Row title="Artists">
                  {found.artists.map((artist) => (
                    <ArtistCircle key={artist.id} artist={artist} onOpen={() => go({ kind: "artist", id: artist.id })} />
                  ))}
                </Row>
              )}
              {found.albums.length > 0 && (
                <Row title="Albums">
                  {found.albums.map((album) => (
                    <AlbumCard key={album.id} album={album} onOpen={() => go({ kind: "album", id: album.id })} />
                  ))}
                </Row>
              )}
              {found.tracks.length > 0 && (
                <div className="music-block">
                  <h3 className="music-row-title">Songs</h3>
                  <TrackList
                    tracks={found.tracks}
                    withCover
                    playingId={playing?.track.id ?? null}
                    onPick={(track) => play(track, found.tracks)}
                  />
                </div>
              )}
              {found.artists.length + found.albums.length + found.tracks.length === 0 && <p className="muted">Nothing found.</p>}
            </>
          )}
        </div>
      )}

      </div>

      {playing && (
        <div className={`music-player${paused ? "" : " playing"}`}>
          <div className="music-player-bar" style={{ width: `${progress * 100}%` }} />
          <button
            className="music-player-art"
            onClick={() => {
              onShow?.();
              const track = playing.track;
              if (track.album_id) {
                if (!(view?.kind === "album" && view.id === track.album_id)) go({ kind: "album", id: track.album_id });
              } else if (track.album) {
                openAlbumByName(track.artist, track.album);
              }
            }}
            aria-label="Open the album"
          >
            {playing.track.cover ? <img src={playing.track.cover} alt="" /> : <span>♪</span>}
          </button>
          <div className="music-player-text">
            <strong>{playing.track.title}</strong>
            <span className="muted">
              {playing.status === "failed" ? (
                <span className="music-failed">Couldn't play: {playing.reason}</span>
              ) : playing.status === "connecting" ? (
                "Loading…"
              ) : stalled ? (
                "Still loading… (slow connection?)"
              ) : (
                playing.track.artist
              )}
            </span>
          </div>
          <button className="music-player-btn" onClick={togglePlay} aria-label={paused ? "Play" : "Pause"} disabled={!playing.url}>
            {paused ? "▶" : "❚❚"}
          </button>
          <button
            className="music-player-btn"
            onClick={playNext}
            aria-label="Next"
            disabled={playing.queue.indexOf(playing.track) >= playing.queue.length - 1}
          >
            ⏭
          </button>
        </div>
      )}

      {/* One player for every song: iOS lets an element that a tap started
          play on (a new one each song was blocked from starting itself). */}
      <audio
        ref={audioRef}
        onPlay={() => setPaused(false)}
        onPlaying={() => setStalled(false)}
        onPause={() => setPaused(true)}
        // The unlocking silence ending isn't a song ending.
        onEnded={(event) => {
          if (event.currentTarget.getAttribute("src") !== SILENCE) playNext();
        }}
        onError={(event) => {
          const audio = event.currentTarget;
          const src = audio.getAttribute("src");
          if (!src || src === SILENCE) return;
          const reason = `the audio didn't load (error ${audio.error?.code ?? "?"}${audio.error?.message ? `: ${audio.error.message}` : ""})`;
          invoke("music_note", { line: `${playing?.track.artist} - ${playing?.track.title}: ${reason}` }).catch(() => {});
          setPlaying((current) => (current ? { ...current, status: "failed", reason, url: null } : current));
        }}
        onTimeUpdate={(event) => {
          const audio = event.currentTarget;
          setProgress(audio.duration ? audio.currentTime / audio.duration : 0);
        }}
      />
    </section>
  );
}

// ------------------------------------------------------------ pieces ------

function Row({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <div className="music-block">
      <h3 className="music-row-title">{title}</h3>
      <div className="music-row">{children}</div>
    </div>
  );
}

function ArtistCircle({ artist, onOpen }: { artist: Artist; onOpen: () => void }) {
  return (
    <button className="music-artist-card" onClick={onOpen}>
      <span className="music-circle">{artist.picture ? <img src={artist.picture} alt="" loading="lazy" /> : <span>♪</span>}</span>
      <span className="music-card-name">{artist.name}</span>
    </button>
  );
}

function AlbumCard({ album, onOpen, showYear, showDate }: { album: Album; onOpen: () => void; showYear?: boolean; showDate?: boolean }) {
  return (
    <button className="music-album-card" onClick={onOpen}>
      <span className="music-cover">{album.cover ? <img src={album.cover} alt="" loading="lazy" /> : <span>♪</span>}</span>
      <span className="music-card-name">{album.title}</span>
      <span className="music-card-sub muted">
        {showYear
          ? [year(album.released), kindLabel(album.kind)].filter(Boolean).join(" · ")
          : showDate && album.released && album.released.length >= 10
            ? `${album.released.slice(5).replace("-", "/")} · ${album.artist}`
            : album.artist}
      </span>
    </button>
  );
}

/** A playlist: its cover (a title card when it has none), its title. */
function PlaylistCard({ list, onOpen }: { list: Playlist; onOpen: () => void }) {
  return (
    <button className="music-album-card" onClick={onOpen}>
      <span className={`music-cover${list.cover ? "" : " music-cover-title"}`}>
        {list.cover ? <img src={list.cover} alt="" loading="lazy" /> : <span>{list.title}</span>}
      </span>
      <span className="music-card-name">{list.title}</span>
      {list.tracks ? <span className="music-card-sub muted">{list.tracks} songs</span> : null}
    </button>
  );
}

function PlaylistView({
  id,
  autoPlay,
  onError,
  onBack,
  onPlay,
  playingId,
}: {
  id: string;
  autoPlay: boolean;
  onError: (message: string) => void;
  onBack: () => void;
  onPlay: (track: Track, queue: Track[]) => void;
  playingId: number | null;
}) {
  const [page, setPage] = useState<PlaylistPage | null>(null);
  const started = useRef(false);
  useEffect(() => {
    invoke<PlaylistPage>("music_playlist", { id })
      .then((result) => {
        setPage(result);
        // An artist's radio starts as it opens.
        if (autoPlay && !started.current && result.tracks[0]) {
          started.current = true;
          onPlay(result.tracks[0], result.tracks);
        }
      })
      .catch((err) => onError(String(err)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id]);

  return (
    <div className="music-album">
      <div className="music-hero album">
        {page?.playlist.cover && <img className="music-hero-bg" src={page.playlist.cover} alt="" />}
        <button className="music-back" onClick={onBack}>
          ‹ Back
        </button>
        <span className={`music-cover big${page?.playlist.cover ? "" : " music-cover-title"}`}>
          {page?.playlist.cover ? <img src={page.playlist.cover} alt="" /> : <span>{page?.playlist.title ?? "♪"}</span>}
        </span>
        <h2>{page?.playlist.title ?? " "}</h2>
        {page?.description && <p className="muted music-description">{page.description}</p>}
        {page && page.tracks.length > 0 && (
          <button className="play music-play-all" onClick={() => onPlay(page.tracks[0], page.tracks)}>
            ▶ Play
          </button>
        )}
      </div>
      {!page && <p className="muted music-wait">Loading…</p>}
      {page && <TrackList tracks={page.tracks} withCover playingId={playingId} onPick={(track) => onPlay(track, page.tracks)} />}
    </div>
  );
}

/** Rows while the charts load (grey circles and squares). */
function HomeSkeleton() {
  return (
    <>
      <div className="music-block">
        <h3 className="music-row-title">Popular artists</h3>
        <div className="music-row">
          {Array.from({ length: 6 }, (_, i) => (
            <span key={i} className="music-circle music-skeleton" />
          ))}
        </div>
      </div>
      <div className="music-block">
        <h3 className="music-row-title">Popular albums & singles</h3>
        <div className="music-row">
          {Array.from({ length: 5 }, (_, i) => (
            <span key={i} className="music-cover music-skeleton" />
          ))}
        </div>
      </div>
    </>
  );
}

function TrackList({
  tracks,
  onPick,
  withCover,
  numbered,
  playingId,
}: {
  tracks: Track[];
  onPick: (track: Track) => void;
  withCover?: boolean;
  numbered?: boolean;
  playingId: number | null;
}) {
  return (
    <ol className="music-songs">
      {tracks.map((track, index) => (
        <li key={`${track.id}-${index}`}>
          <button className={`music-song${playingId === track.id ? " now" : ""}`} onClick={() => onPick(track)}>
            {withCover ? (
              <span className="music-song-art">{track.cover ? <img src={track.cover} alt="" loading="lazy" /> : null}</span>
            ) : numbered ? (
              <span className="music-song-num muted">{track.number ?? index + 1}</span>
            ) : null}
            <span className="music-song-text">
              <span className="music-song-title">{track.title}</span>
              {withCover && <span className="muted">{[track.artist, track.album].filter(Boolean).join(" · ")}</span>}
            </span>
            <span className="muted music-song-time">{duration(track.duration)}</span>
          </button>
        </li>
      ))}
    </ol>
  );
}

function ArtistView({
  id,
  onBack,
  onError,
  onAlbum,
  onTrack,
  onRadio,
  onSeen,
  playingId,
}: {
  id: string;
  onBack: () => void;
  onError: (message: string) => void;
  onAlbum: (album: Album) => void;
  onTrack: (track: Track, list: Track[]) => void;
  onRadio: (artistId: string) => void;
  onSeen: (artist: Artist) => void;
  playingId: number | null;
}) {
  const [page, setPage] = useState<ArtistPage | null>(null);
  useEffect(() => {
    invoke<ArtistPage>("music_artist", { id })
      .then((result) => {
        setPage(result);
        onSeen(result.artist);
      })
      .catch((err) => onError(String(err)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id]);

  const albums = page?.albums ?? [];
  const singles = page?.singles ?? [];

  return (
    <div className="music-artist">
      <div className="music-hero">
        {page?.artist.picture && <img className="music-hero-bg" src={page.artist.picture} alt="" />}
        <button className="music-back" onClick={onBack}>
          ‹ Back
        </button>
        <span className="music-circle big">
          {page?.artist.picture ? <img src={page.artist.picture} alt="" /> : <span>♪</span>}
        </span>
        <h2>{page?.artist.name ?? " "}</h2>
        {page && (
          <button className="play music-play-all" onClick={() => onRadio(page.artist.id)}>
            ▶ Radio
          </button>
        )}
      </div>

      {!page && <p className="muted music-wait">Loading…</p>}
      {page && page.top.length > 0 && (
        <div className="music-block">
          <h3 className="music-row-title">Popular</h3>
          <TrackList
            tracks={page.top.slice(0, 5)}
            withCover
            playingId={playingId}
            onPick={(track) => onTrack(track, page.top.slice(0, 5))}
          />
        </div>
      )}
      {albums.length > 0 && (
        <Row title="Albums">
          {albums.map((album) => (
            <AlbumCard key={album.id} album={album} showYear onOpen={() => onAlbum(album)} />
          ))}
        </Row>
      )}
      {singles.length > 0 && (
        <Row title="Singles & EPs">
          {singles.map((album) => (
            <AlbumCard key={album.id} album={album} showYear onOpen={() => onAlbum(album)} />
          ))}
        </Row>
      )}
    </div>
  );
}

function AlbumView({
  id,
  autoPlay,
  onBack,
  onError,
  onArtist,
  onPlay,
  playing,
}: {
  id: string;
  autoPlay: number | null;
  onBack: () => void;
  onError: (message: string) => void;
  onArtist: (id: string) => void;
  onPlay: (track: Track, queue: Track[]) => void;
  playing: Playing | null;
}) {
  const [page, setPage] = useState<AlbumPage | null>(null);
  const started = useRef(false);

  useEffect(() => {
    invoke<AlbumPage>("music_album", { id })
      .then(setPage)
      .catch((err) => onError(String(err)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id]);

  // A song tapped elsewhere: plays once the album is in.
  useEffect(() => {
    if (started.current || autoPlay == null || !page) return;
    const track = page.tracks.find((t) => t.id === autoPlay);
    if (!track) return;
    started.current = true;
    onPlay(track, page.tracks);
  }, [autoPlay, onPlay, page]);

  const album = page?.album;
  return (
    <div className="music-album">
      <div className="music-hero album">
        {album?.cover && <img className="music-hero-bg" src={album.cover} alt="" />}
        <button className="music-back" onClick={onBack}>
          ‹ Back
        </button>
        <span className="music-cover big">{album?.cover ? <img src={album.cover} alt="" /> : <span>♪</span>}</span>
        <h2>{album?.title ?? " "}</h2>
        {album && (
          <>
            <button className="music-artist-link" onClick={() => album.artist_id != null && onArtist(album.artist_id)}>
              {album.artist}
            </button>
            <div className="music-chips">
              {[kindLabel(album.kind), year(album.released), page?.tracks.length ? `${page.tracks.length} songs` : ""]
                .filter(Boolean)
                .map((text) => (
                  <span key={text} className="muted">
                    {text}
                  </span>
                ))}
            </div>
            <button
              className="play music-play-all"
              disabled={!page?.tracks.length}
              onClick={() => page && onPlay(page.tracks[0], page.tracks)}
            >
              ▶ Play
            </button>
          </>
        )}
      </div>

      {!page && <p className="muted music-wait">Loading…</p>}
      {page && (
        <TrackList
          tracks={page.tracks}
          numbered
          playingId={playing?.track.id ?? null}
          onPick={(track) => onPlay(track, page.tracks)}
        />
      )}
    </div>
  );
}
