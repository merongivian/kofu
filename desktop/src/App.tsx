import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import MiningPage from "./MiningPage";
import SettingsPage from "./SettingsPage";
import Player, { type SessionView } from "./Player";
import "./App.css";

type FileView = {
  id: number;
  name: string;
  len: number;
  is_video: boolean;
  stream_url: string;
};

type TorrentView = {
  id: number;
  info_hash: string;
  name: string;
  state: string;
  progress: number;
  downloaded_bytes: number;
  total_bytes: number;
  download_speed: string;
  upload_speed: string;
  files: FileView[];
};

type EngineInfo = {
  port: number;
  mpv_available: boolean;
  download_dir: string;
};

type ResourceKind = "catalog" | "meta" | "stream" | "subtitles";

type CatalogDef = {
  type: string;
  id: string;
  name: string;
  extra: { name: string; isRequired: boolean; options: string[] }[];
};

type AddonManifest = {
  id: string;
  name: string;
  description?: string | null;
  version: string;
  logo?: string | null;
  types: string[];
  catalogs: CatalogDef[];
  resources: ResourceKind[];
  // Serde renames this on the wire, so the manifest JSON key is `idPrefixes`.
  idPrefixes: string[];
};

type InstalledAddon = {
  base_url: string;
  manifest: AddonManifest;
};

type CatalogEntry = {
  addon_id: string;
  addon_name: string;
  base_url: string;
  ty: string;
  id: string;
  name: string;
  searchable: boolean;
};

type MetaPreview = {
  id: string;
  type: string;
  name: string;
  poster?: string | null;
  description?: string | null;
  releaseInfo?: string | null;
};

type StreamResult = {
  addon_id: string;
  addon_name: string;
  kind: "torrent" | "url";
  title: string;
  name?: string | null;
  info_hash?: string | null;
  file_idx?: number | null;
  url?: string | null;
  magnet?: string | null;
  filename?: string | null;
  video_size?: number | null;
  source_label?: string | null;
};

type StreamResults = { streams: StreamResult[]; errors: string[] };

// Series torrent streams are keyed to an episode id (`tt0944947:1:1`,
// `kitsu:7442:1`); the bare show id returns nothing.
type VideoEntry = {
  id: string;
  title?: string | null;
  season?: number | null;
  episode?: number | null;
  released?: string | null;
  thumbnail?: string | null;
  overview?: string | null;
};

type MetaDetail = { id: string; type: string; name: string; videos: VideoEntry[] };

function formatBytes(bytes: number): string {
  if (!bytes) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  return `${(bytes / 1024 ** i).toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}

const catalogKey = (catalog: CatalogEntry) =>
  `${catalog.base_url}|${catalog.ty}|${catalog.id}`;

// Season packs list one torrent several times (one per file), so the file
// index is part of the identity.
const streamKey = (stream: StreamResult) =>
  `${stream.addon_id}|${stream.info_hash ?? stream.url ?? stream.title}|${stream.file_idx ?? ""}`;

const NAV = [
  { key: "library", label: "Library", icon: "▤" },
  { key: "discover", label: "Discover", icon: "⌕" },
  { key: "sources", label: "Sources", icon: "◈" },
  { key: "mining", label: "Mining", icon: "✎" },
  { key: "settings", label: "Settings", icon: "⚙" },
];

// Verified live: manifest parses, and the catalog/stream endpoint answers.
const SUGGESTED_ADDONS = [
  { name: "Example add-on (streams)", url: "https://addon.example.org/manifest.json" },
  { name: "Example add-on B", url: "https://addon-b.example.org/manifest.json" },
  { name: "Cinemeta (movies & TV)", url: "https://v3-cinemeta.strem.io/manifest.json" },
  { name: "Anime Kitsu (anime)", url: "https://anime-kitsu.strem.fun/manifest.json" },
  {
    name: "Torrent Catalogs (top seeded)",
    url: "https://addon-d.example.org/manifest.json",
  },
  { name: "Example add-on C", url: "https://addon-c.example.org/manifest.json" },
];

export default function App() {
  const [torrents, setTorrents] = useState<TorrentView[]>([]);
  const [info, setInfo] = useState<EngineInfo | null>(null);
  const [magnet, setMagnet] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [section, setSection] = useState("library");
  const inputRef = useRef<HTMLInputElement>(null);

  const [addons, setAddons] = useState<InstalledAddon[]>([]);
  const [catalogs, setCatalogs] = useState<CatalogEntry[]>([]);
  const [manifestUrl, setManifestUrl] = useState("");
  const [installing, setInstalling] = useState(false);
  const [activeCatalog, setActiveCatalog] = useState<string | null>(null);
  const [metas, setMetas] = useState<MetaPreview[]>([]);
  const [metaBusy, setMetaBusy] = useState(false);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<MetaPreview | null>(null);
  const [streams, setStreams] = useState<StreamResult[]>([]);
  const [streamErrors, setStreamErrors] = useState<string[]>([]);
  const [streamBusy, setStreamBusy] = useState(false);
  const [playingKey, setPlayingKey] = useState<string | null>(null);
  const [videos, setVideos] = useState<VideoEntry[]>([]);
  const [season, setSeason] = useState(1);
  const [episodeId, setEpisodeId] = useState<string | null>(null);
  const [player, setPlayer] = useState<SessionView | null>(null);
  const [openingFile, setOpeningFile] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      const [list, engineInfo] = await Promise.all([
        invoke<TorrentView[]>("list_torrents"),
        invoke<EngineInfo>("engine_info"),
      ]);
      setTorrents(list);
      setInfo(engineInfo);
    } catch (err) {
      setError(String(err));
    }
  }, []);

  const loadAddons = useCallback(async () => {
    try {
      const [list, entries] = await Promise.all([
        invoke<InstalledAddon[]>("list_addons"),
        invoke<CatalogEntry[]>("addon_catalogs"),
      ]);
      setAddons(list);
      setCatalogs(entries);
      setActiveCatalog((current) => {
        if (current && entries.some((entry) => catalogKey(entry) === current)) {
          return current;
        }
        return entries.length ? catalogKey(entries[0]) : null;
      });
    } catch (err) {
      setError(String(err));
    }
  }, []);

  useEffect(() => {
    refresh();
    loadAddons();
    const timer = setInterval(refresh, 1500);
    return () => clearInterval(timer);
  }, [refresh, loadAddons]);

  // Dev hook: `VITE_KOTOBA_AUTOPLAY=/path/to/video npm run tauri dev` opens
  // the in-app player on a local file at startup.
  useEffect(() => {
    const path = import.meta.env.DEV ? import.meta.env.VITE_KOTOBA_AUTOPLAY : undefined;
    if (!path) return;
    invoke<SessionView>("open_player", { url: path, title: path.split("/").pop() ?? path })
      .then(setPlayer)
      .catch((err) => setError(String(err)));
  }, []);

  const activeCatalogEntry = useMemo(
    () => catalogs.find((entry) => catalogKey(entry) === activeCatalog) ?? null,
    [catalogs, activeCatalog],
  );

  const loadCatalog = useCallback(
    async (entry: CatalogEntry | null, search: string) => {
      if (!entry) {
        setMetas([]);
        return;
      }
      setMetaBusy(true);
      setError(null);
      try {
        const result = await invoke<MetaPreview[]>("addon_catalog", {
          baseUrl: entry.base_url,
          ty: entry.ty,
          id: entry.id,
          search: search.trim() || null,
        });
        setMetas(result);
      } catch (err) {
        setError(String(err));
        setMetas([]);
      } finally {
        setMetaBusy(false);
      }
    },
    [],
  );

  useEffect(() => {
    setQuery("");
    loadCatalog(activeCatalogEntry, "");
  }, [activeCatalogEntry, loadCatalog]);

  async function addTorrent(event: FormEvent) {
    event.preventDefault();
    const uri = magnet.trim();
    if (!uri || busy) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const added = await invoke<TorrentView>("add_torrent", { uri });
      setMagnet("");
      setNotice(
        `${added.name} added — ${added.files.filter((f) => f.is_video).length} video file(s)`,
      );
      await refresh();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function play(torrent: TorrentView, file: FileView) {
    const key = `${torrent.id}:${file.id}`;
    setOpeningFile(key);
    setError(null);
    try {
      setPlayer(
        await invoke<SessionView>("open_player", {
          torrentId: torrent.id,
          fileId: file.id,
          title: file.name.split("/").pop() ?? torrent.name,
        }),
      );
    } catch (err) {
      setError(String(err));
    } finally {
      setOpeningFile(null);
    }
  }

  async function playInMpv(torrent: TorrentView, file: FileView) {
    setError(null);
    try {
      await invoke<number>("play_file", {
        torrentId: torrent.id,
        fileId: file.id,
        title: `${torrent.name} — ${file.name}`,
      });
    } catch (err) {
      setError(String(err));
    }
  }

  // ------------------------------------------------------------- add-ons --

  async function installAddon(event: FormEvent) {
    event.preventDefault();
    const url = manifestUrl.trim();
    if (!url || installing) return;
    setInstalling(true);
    setError(null);
    setNotice(null);
    try {
      const addon = await invoke<InstalledAddon>("install_addon", { url });
      setManifestUrl("");
      setNotice(`${addon.manifest.name} ${addon.manifest.version} installed`);
      await loadAddons();
    } catch (err) {
      setError(String(err));
    } finally {
      setInstalling(false);
    }
  }

  async function removeAddon(addon: InstalledAddon) {
    setError(null);
    try {
      await invoke("remove_addon", { baseUrl: addon.base_url });
      setNotice(`${addon.manifest.name} removed`);
      await loadAddons();
    } catch (err) {
      setError(String(err));
    }
  }

  async function searchCatalog(event: FormEvent) {
    event.preventDefault();
    await loadCatalog(activeCatalogEntry, query);
  }

  async function loadStreams(ty: string, id: string) {
    setStreams([]);
    setStreamErrors([]);
    setStreamBusy(true);
    try {
      const result = await invoke<StreamResults>("addon_streams", { ty, id });
      setStreams(result.streams);
      setStreamErrors(result.errors);
    } catch (err) {
      setError(String(err));
    } finally {
      setStreamBusy(false);
    }
  }

  async function openMeta(meta: MetaPreview) {
    setSelected(meta);
    setVideos([]);
    setEpisodeId(null);
    setError(null);

    const ty = meta.type || activeCatalogEntry?.ty || "movie";

    // Look for an episode list first: stream add-ons only answer per-episode ids.
    if (ty === "series" || ty === "anime") {
      setStreamBusy(true);
      try {
        const detail = await invoke<MetaDetail>("addon_meta", { ty, id: meta.id });
        const found = detail.videos ?? [];
        if (found.length > 0) {
          // Add-ons list extras as season 0; start on a real season when there is one.
          const available = [...new Set(found.map((video) => video.season ?? 1))].sort(
            (a, b) => a - b,
          );
          const firstSeason = available.find((value) => value >= 1) ?? available[0];
          const first = found.find((video) => (video.season ?? 1) === firstSeason);
          setVideos(found);
          setSeason(firstSeason);
          if (first) {
            setEpisodeId(first.id);
            await loadStreams(ty, first.id);
            return;
          }
        }
      } catch (err) {
        setError(String(err));
      }
    }

    await loadStreams(ty, meta.id);
  }

  async function selectEpisode(video: VideoEntry) {
    setEpisodeId(video.id);
    await loadStreams(
      selected?.type || activeCatalogEntry?.ty || "series",
      video.id,
    );
  }

  const seasons = useMemo(
    () => [...new Set(videos.map((video) => video.season ?? 1))].sort((a, b) => a - b),
    [videos],
  );

  const seasonVideos = useMemo(
    () =>
      videos
        .filter((video) => (video.season ?? 1) === season)
        .sort((a, b) => (a.episode ?? 0) - (b.episode ?? 0)),
    [videos, season],
  );

  function streamTitle(stream: StreamResult): string {
    return stream.filename ?? stream.title.split("\n")[0];
  }

  async function playStream(stream: StreamResult) {
    setPlayingKey(streamKey(stream));
    setError(null);
    setNotice(null);
    try {
      setPlayer(
        await invoke<SessionView>("open_player", {
          magnet: stream.magnet ?? null,
          fileIdx: stream.file_idx ?? null,
          url: stream.url ?? null,
          title: streamTitle(stream),
          // Exact catalog IDs (IMDb/Kitsu + episode) for finding subtitles.
          hint: selected
            ? {
                meta_type: selected.type || activeCatalogEntry?.ty || "movie",
                meta_id: selected.id,
                video_id: activeVideo?.id ?? null,
                title: selected.name,
              }
            : null,
        }),
      );
    } catch (err) {
      setError(String(err));
    } finally {
      setPlayingKey(null);
    }
  }

  async function playStreamInMpv(stream: StreamResult) {
    setPlayingKey(streamKey(stream));
    setError(null);
    setNotice(null);
    try {
      await invoke("play_stream", {
        magnet: stream.magnet ?? null,
        fileIdx: stream.file_idx ?? null,
        url: stream.url ?? null,
        title: stream.filename ?? stream.title.split("\n")[0],
      });
      setNotice("Sending to mpv… press B in the player to mine a line.");
      await refresh();
    } catch (err) {
      setError(String(err));
    } finally {
      setPlayingKey(null);
    }
  }

  // A catalog add-on can't play anything on its own: you need at least one
  // add-on that answers `/stream/...`, or every sheet comes back empty.
  const hasStreamAddon = useMemo(
    () => addons.some((addon) => (addon.manifest.resources ?? []).includes("stream")),
    [addons],
  );

  const shownMetas = useMemo(() => {
    if (!query.trim() || activeCatalogEntry?.searchable) return metas;
    const needle = query.trim().toLowerCase();
    return metas.filter((meta) => meta.name.toLowerCase().includes(needle));
  }, [metas, query, activeCatalogEntry]);

  const activeVideo = videos.find((video) => video.id === episodeId) ?? null;

  // Shared between the movie layout and the right-hand pane of a series.
  const streamPanel = (
    <>
      {streamBusy && <p className="muted">Asking your add-ons for sources…</p>}

      {!streamBusy && streams.length === 0 && (
        <p className="muted">
          {hasStreamAddon
            ? "No sources for this episode. Torrent add-ons match by IMDb or Kitsu id, so obscure Japanese releases often come back empty."
            : "Nothing to play yet: a catalog add-on only lists titles. Install a stream add-on in Sources, then reopen this title."}
        </p>
      )}

      <ul className="stream-list">
        {streams.map((stream) => (
          <li key={streamKey(stream)}>
            <div className="stream-meta">
              <div className="stream-title">
                {stream.title.split("\n").map((line, index) => (
                  <span key={index} className={index === 0 ? "" : "muted"}>
                    {line}
                  </span>
                ))}
              </div>
              <div className="badge-row">
                <span className={stream.kind === "torrent" ? "badge ok" : "badge"}>
                  {stream.kind === "torrent" ? "torrent" : "direct url"}
                </span>
                <span className="badge dim">{stream.addon_name}</span>
                {stream.video_size ? (
                  <span className="badge dim">{formatBytes(stream.video_size)}</span>
                ) : null}
                {stream.source_label && (
                  <span className="badge dim">{stream.source_label}</span>
                )}
              </div>
            </div>
            <div className="play-actions">
              <button
                className="play"
                disabled={playingKey === streamKey(stream)}
                onClick={() => playStream(stream)}
              >
                {playingKey === streamKey(stream) ? "Starting…" : "▶ Play"}
              </button>
              <button
                className="ghost"
                disabled={playingKey === streamKey(stream)}
                onClick={() => playStreamInMpv(stream)}
                title="Open in external mpv"
              >
                mpv
              </button>
            </div>
          </li>
        ))}
      </ul>

      {streamErrors.length > 0 && (
        <div className="stream-errors">
          {streamErrors.map((message, index) => (
            <p key={index} className="muted">
              {message}
            </p>
          ))}
        </div>
      )}
    </>
  );

  return (
    <div className="app">
      <aside className="sidebar">
        <div className="brand">
          <div className="brand-mark">こ</div>
          <div>
            <h1>Kotoba</h1>
            <p>Japanese video, one app</p>
          </div>
        </div>

        <nav>
          {NAV.map((item) => (
            <button
              key={item.key}
              className={section === item.key ? "nav-item active" : "nav-item"}
              onClick={() => setSection(item.key)}
            >
              <span className="nav-icon">{item.icon}</span>
              {item.label}
            </button>
          ))}
        </nav>

        <div className="sidebar-footer">
          <div className="status-row">
            <span className={info ? "dot ok" : "dot"} />
            {info ? `stream :${info.port}` : "starting engine…"}
          </div>
          <div className="status-row">
            <span className={info?.mpv_available ? "dot ok" : "dot bad"} />
            {info?.mpv_available ? "mpv detected" : "mpv missing"}
          </div>
          <div className="status-row">
            <span className={addons.length ? "dot ok" : "dot"} />
            {addons.length
              ? `${addons.length} add-on${addons.length > 1 ? "s" : ""}`
              : "no add-ons"}
          </div>
          <div className="path" title={info?.download_dir}>
            {info?.download_dir ?? ""}
          </div>
        </div>
      </aside>

      <main className="main">
        <header className="topbar">
          <form className="searchbar" onSubmit={addTorrent}>
            <span className="search-icon">⌕</span>
            <input
              ref={inputRef}
              value={magnet}
              onChange={(e) => setMagnet(e.target.value)}
              placeholder="Paste a magnet link or .torrent URL"
              spellCheck={false}
            />
            <button type="submit" disabled={busy || !magnet.trim()}>
              {busy ? "Resolving…" : "Add"}
            </button>
          </form>
          <div className="chip">日本語 audio preferred</div>
        </header>

        {info && !info.mpv_available && (
          <div className="banner warn">
            mpv isn't on your PATH. Install it (<code>brew install mpv</code>) or set{" "}
            <code>KOTOBA_MPV</code>. Playback buttons will fail until then.
          </div>
        )}
        {error && <div className="banner error">{error}</div>}
        {notice && <div className="banner notice">{notice}</div>}

        {section === "library" && (
          <>
            <section className="hero">
              <div>
                <p className="eyebrow">Now in the session</p>
                <h2>
                  {torrents.length
                    ? `${torrents.length} torrent${torrents.length > 1 ? "s" : ""} loaded`
                    : "Nothing playing yet"}
                </h2>
                <p className="hero-sub">
                  Drop a release in, pick the video file, and playback opens in mpv — styled
                  <code> .ass</code> subtitles intact.
                </p>
              </div>
              <div className="hero-stats">
                <div>
                  <span>Download</span>
                  <strong>{torrents[0]?.download_speed ?? "—"}</strong>
                </div>
                <div>
                  <span>Upload</span>
                  <strong>{torrents[0]?.upload_speed ?? "—"}</strong>
                </div>
              </div>
            </section>

            <section className="grid">
              {torrents.length === 0 && (
                <div className="empty" onClick={() => inputRef.current?.focus()}>
                  <div className="empty-mark">＋</div>
                  <h3>Add your first release</h3>
                  <p>
                    Paste a magnet link above, or browse the catalogs your add-ons provide in
                    Discover.
                  </p>
                </div>
              )}

              {torrents.map((torrent) => (
                <article className="card" key={torrent.id}>
                  <div className="card-head">
                    <div>
                      <h3 title={torrent.name}>{torrent.name}</h3>
                      <p className="muted">
                        {torrent.state} · {formatBytes(torrent.downloaded_bytes)} /{" "}
                        {formatBytes(torrent.total_bytes)}
                      </p>
                    </div>
                    <span className={torrent.state === "live" ? "tag ok" : "tag"}>
                      {Math.round(torrent.progress * 100)}%
                    </span>
                  </div>

                  <div className="progress">
                    <div style={{ width: `${Math.max(2, torrent.progress * 100)}%` }} />
                  </div>

                  <ul className="files">
                    {torrent.files
                      .filter((file) => file.is_video)
                      .map((file) => (
                        <li key={file.id}>
                          <div className="file-meta">
                            <span className="file-name" title={file.name}>
                              {file.name.split("/").pop()}
                            </span>
                            <span className="muted">{formatBytes(file.len)}</span>
                          </div>
                          <div className="play-actions">
                            <button
                              className="play"
                              disabled={openingFile === `${torrent.id}:${file.id}`}
                              onClick={() => play(torrent, file)}
                            >
                              {openingFile === `${torrent.id}:${file.id}` ? "Starting…" : "▶ Play"}
                            </button>
                            <button
                              className="ghost"
                              onClick={() => playInMpv(torrent, file)}
                              title="Open in external mpv"
                            >
                              mpv
                            </button>
                          </div>
                        </li>
                      ))}
                    {torrent.files.filter((f) => f.is_video).length === 0 && (
                      <li className="muted">No video files in this torrent.</li>
                    )}
                  </ul>
                </article>
              ))}
            </section>
          </>
        )}

        {section === "discover" && (
          <>
            {addons.length === 0 ? (
              <section className="placeholder">
                <h2>No catalogs yet</h2>
                <p>
                  Discover is driven entirely by add-ons you install yourself. Head to{" "}
                  <button className="link" onClick={() => setSection("sources")}>
                    Sources
                  </button>{" "}
                  and paste the manifest URL of an add-on you choose.
                </p>
              </section>
            ) : (
              <>
                <div className="catalog-row">
                  {catalogs.map((entry) => (
                    <button
                      key={catalogKey(entry)}
                      className={
                        catalogKey(entry) === activeCatalog
                          ? "catalog-chip active"
                          : "catalog-chip"
                      }
                      onClick={() => setActiveCatalog(catalogKey(entry))}
                      title={entry.addon_name}
                    >
                      {entry.name}
                      <span className="catalog-type">{entry.ty}</span>
                    </button>
                  ))}
                </div>

                <form className="catalog-search" onSubmit={searchCatalog}>
                  <input
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder={
                      activeCatalogEntry?.searchable
                        ? "Search this catalog"
                        : "Filter loaded titles"
                    }
                    spellCheck={false}
                  />
                  <button type="submit" disabled={metaBusy}>
                    {metaBusy ? "Loading…" : "Search"}
                  </button>
                </form>

                <section className="poster-grid">
                  {shownMetas.map((meta) => (
                    <button
                      key={`${meta.type}-${meta.id}`}
                      className="poster"
                      onClick={() => openMeta(meta)}
                      title={meta.name}
                    >
                      <div className="poster-art">
                        {meta.poster ? (
                          <img src={meta.poster} alt="" loading="lazy" />
                        ) : (
                          <span>{meta.name.slice(0, 2)}</span>
                        )}
                      </div>
                      <div className="poster-meta">
                        <strong>{meta.name}</strong>
                        <span>{meta.releaseInfo ?? meta.type}</span>
                      </div>
                    </button>
                  ))}

                  {!metaBusy && shownMetas.length === 0 && (
                    <div className="empty">
                      <div className="empty-mark">∅</div>
                      <h3>This catalog returned nothing</h3>
                      <p>
                        Try another catalog, or a search term — most add-ons index by their
                        upstream site's titles.
                      </p>
                    </div>
                  )}
                </section>
              </>
            )}
          </>
        )}

        {section === "sources" && (
          <>
            <section className="hero compact">
              <div>
                <p className="eyebrow">Add-on client</p>
                <h2>Sources</h2>
                <p className="hero-sub">
                  Kotoba speaks the Stremio add-on protocol, so community add-ons and
                  Asian-drama gateways all work. Nothing is bundled: only what you install
                  appears here.
                </p>
              </div>
            </section>

            <form className="install-bar" onSubmit={installAddon}>
              <input
                value={manifestUrl}
                onChange={(e) => setManifestUrl(e.target.value)}
                placeholder="https://…/manifest.json"
                spellCheck={false}
              />
              <button type="submit" disabled={installing || !manifestUrl.trim()}>
                {installing ? "Installing…" : "Install"}
              </button>
            </form>

            <div className="suggestions">
              {SUGGESTED_ADDONS.map((suggestion) => (
                <button
                  key={suggestion.url}
                  className="suggestion"
                  onClick={() => setManifestUrl(suggestion.url)}
                >
                  + {suggestion.name}
                </button>
              ))}
            </div>

            <section className="addon-list">
              {addons.length === 0 && (
                <div className="empty">
                  <div className="empty-mark">◈</div>
                  <h3>No add-ons installed</h3>
                  <p>Paste a manifest URL above, or pick a suggestion.</p>
                </div>
              )}

              {addons.map((addon) => (
                <article className="addon" key={addon.base_url}>
                  <div className="addon-head">
                    <div>
                      <h3>{addon.manifest.name}</h3>
                      <p className="muted">
                        v{addon.manifest.version} · {addon.manifest.id}
                      </p>
                    </div>
                    <button className="ghost" onClick={() => removeAddon(addon)}>
                      Remove
                    </button>
                  </div>

                  {addon.manifest.description && (
                    <p className="addon-desc">{addon.manifest.description}</p>
                  )}

                  <div className="badge-row">
                    {addon.manifest.resources.map((resource) => (
                      <span key={resource} className="badge">
                        {resource}
                      </span>
                    ))}
                    {addon.manifest.catalogs.length > 0 && (
                      <span className="badge">
                        {addon.manifest.catalogs.length} catalog
                        {addon.manifest.catalogs.length > 1 ? "s" : ""}
                      </span>
                    )}
                    {(addon.manifest.idPrefixes?.length ?? 0) > 0 && (
                      <span className="badge dim">
                        ids: {addon.manifest.idPrefixes.join(", ")}
                      </span>
                    )}
                  </div>

                  <p className="addon-url">{addon.base_url}</p>
                </article>
              ))}
            </section>
          </>
        )}

        {section === "mining" && <MiningPage onError={setError} onNotice={setNotice} />}

        {section === "settings" && <SettingsPage onError={setError} onNotice={setNotice} />}
      </main>

      {selected && (
        <div className="sheet-backdrop" onClick={() => setSelected(null)}>
          <div
            className={`sheet${videos.length > 0 ? " wide" : ""}`}
            onClick={(event) => event.stopPropagation()}
          >
            <header className="sheet-head">
              <div className="sheet-title">
                {selected.poster && (
                  <img className="sheet-poster" src={selected.poster} alt="" />
                )}
                <div>
                  <h2>{selected.name}</h2>
                  <p className="muted">
                    {selected.releaseInfo ? `${selected.releaseInfo} · ` : ""}
                    {selected.type || activeCatalogEntry?.ty} · {selected.id}
                  </p>
                </div>
              </div>
              <button className="ghost" onClick={() => setSelected(null)}>
                Close
              </button>
            </header>

            {videos.length > 0 ? (
              <div className="sheet-split">
                <div className="episode-pane">
                  <div className="episode-pane-head">
                    <select
                      className="season-select"
                      value={season}
                      onChange={(event) => setSeason(Number(event.target.value))}
                    >
                      {seasons.map((value) => (
                        <option key={value} value={value}>
                          {value === 0 ? "Specials" : `Season ${value}`}
                        </option>
                      ))}
                    </select>
                    <span className="muted">
                      {seasonVideos.length} episode
                      {seasonVideos.length === 1 ? "" : "s"}
                    </span>
                  </div>

                  <ul className="episode-list">
                    {seasonVideos.map((video) => (
                      <li key={video.id}>
                        <button
                          className={`episode-row${video.id === episodeId ? " active" : ""}`}
                          onClick={() => selectEpisode(video)}
                        >
                          <span className="episode-thumb">
                            {video.thumbnail ? (
                              <img src={video.thumbnail} alt="" loading="lazy" />
                            ) : (
                              <span className="episode-thumb-fallback">
                                {video.episode ?? "?"}
                              </span>
                            )}
                            <em>{video.episode ?? "?"}</em>
                          </span>
                          <span className="episode-body">
                            <strong>
                              {video.title || `Episode ${video.episode ?? ""}`}
                            </strong>
                            {video.overview && <small>{video.overview}</small>}
                          </span>
                        </button>
                      </li>
                    ))}
                  </ul>
                </div>

                <div className="stream-pane">
                  <div className="stream-pane-head">
                    <h3>
                      {activeVideo
                        ? `Season ${activeVideo.season ?? 1} · Episode ${activeVideo.episode ?? "?"}`
                        : "Sources"}
                    </h3>
                    {activeVideo?.title && <p className="muted">{activeVideo.title}</p>}
                  </div>
                  {streamPanel}
                </div>
              </div>
            ) : (
              <>
                {selected.description && (
                  <p className="sheet-desc">{selected.description}</p>
                )}
                {streamPanel}
              </>
            )}
          </div>
        </div>
      )}
      {player && (
        <Player
          initial={player}
          onClose={() => setPlayer(null)}
          onOpenSettings={() => {
            setPlayer(null);
            setSection("settings");
          }}
        />
      )}
    </div>
  );
}
