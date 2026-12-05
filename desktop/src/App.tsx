import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import MiningPage from "./MiningPage";
import AnimeFilters, { ANIME_CATALOG, DEFAULT_ANIME_CHOICE, animeQuery, type AnimeChoice } from "./AnimeFilters";
import SettingsPage from "./SettingsPage";
import Player, { type OpenedPlayer } from "./Player";
import PlayerLoading, { type Opening } from "./PlayerLoading";
import OmniSearch from "./OmniSearch";
import { PosterArt } from "./PosterArt";
import SearchPage from "./SearchPage";
import type { CatalogEntry, MetaPreview, SearchGroup } from "./types";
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

/** Menu names for catalog extras that aren't self-explanatory. */
const FILTER_LABELS: Record<string, string> = { day: "Airs on" };

type EngineInfo = {
  port: number;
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
  /** From the release name: Japanese, Japanese + other tracks, or no Japanese. */
  audio: "japanese" | "multi" | "other";
  /** Languages named in the release (ISO 639-1), split into audio and subtitles. */
  languages: { audio: string[]; subs: string[]; multi_subs: boolean };
};

/** Subtitle language (ISO 639-1) → the country flag people associate with it. */
const SUB_FLAGS: Record<string, string> = {
  ja: "JP", en: "GB", fr: "FR", it: "IT", de: "DE", es: "ES", pt: "BR", ru: "RU", uk: "UA", hi: "IN",
  ta: "IN", te: "IN", zh: "CN", ko: "KR", ar: "SA", th: "TH", vi: "VN", id: "ID", pl: "PL", tr: "TR",
  el: "GR", cs: "CZ", hu: "HU", nl: "NL", sv: "SE", no: "NO", da: "DK", fi: "FI", he: "IL", ro: "RO",
};

// Windows' emoji font has no flags (it shows the two letters), so use codes there.
const FLAG_EMOJI = !navigator.userAgent.includes("Windows");

function flagOf(code: string): string {
  const country = SUB_FLAGS[code];
  if (!country || !FLAG_EMOJI) return code.toUpperCase();
  return String.fromCodePoint(...[...country].map((c) => 0x1f1e6 + c.charCodeAt(0) - 65));
}

const LANGUAGE_NAMES = new Intl.DisplayNames(["en"], { type: "language" });

/** Some add-ons' language line ("Dubbed / Dual Audio / 🇬🇧 / 🇮🇹") mixes audio and
 * subtitles; the badges replace it. */
function isLanguageLine(line: string): boolean {
  return /^(?:\s*(?:Dubbed|Dual Audio|Multi Audio|Multi Subs|\p{RI}\p{RI})\s*\/?)+$/u.test(line.trim());
}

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

type MetaDetail = { id: string; type: string; name: string; description?: string | null; videos: VideoEntry[] };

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

/** The user's country (two letters) from the system locale ("en-NO" → NO),
 * for where-to-watch data. */
function userCountry(): string {
  const tags = [Intl.DateTimeFormat().resolvedOptions().locale, ...navigator.languages];
  for (const tag of tags) {
    const region = tag.split(/[-_]/).find((part, index) => index > 0 && /^[A-Za-z]{2}$/.test(part));
    if (region) return region.toUpperCase();
  }
  return "US";
}

const NAV = [
  { key: "discover", label: "Discover", icon: "⌕" },
  { key: "sources", label: "Sources", icon: "◈" },
  { key: "mining", label: "Mining", icon: "✎" },
  { key: "settings", label: "Settings", icon: "⚙" },
];

// Metadata-only catalogs (titles, posters, episode lists, IDs; no video).
// Installed automatically on first launch; listed here to re-add if removed.
const SUGGESTED_ADDONS = [
  { name: "Japan (dramas, reality, films)", url: "kotoba://japan" },
  { name: "Anime", url: "kotoba://anime" },
  { name: "Cinemeta (movies & TV)", url: "https://v3-cinemeta.strem.io/manifest.json" },
];

export default function App() {
  const [info, setInfo] = useState<EngineInfo | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [section, setSection] = useState("discover");
  const inputRef = useRef<HTMLInputElement>(null);

  const [addons, setAddons] = useState<InstalledAddon[]>([]);
  const [catalogs, setCatalogs] = useState<CatalogEntry[]>([]);
  const [manifestUrl, setManifestUrl] = useState("");
  const [installing, setInstalling] = useState(false);
  const [activeCatalog, setActiveCatalog] = useState<string | null>(null);
  const [metas, setMetas] = useState<MetaPreview[]>([]);
  const [metaBusy, setMetaBusy] = useState(false);
  const [genre, setGenre] = useState<string | null>(null);
  const [sort, setSort] = useState<string | null>(null);
  /** Values picked in the catalog's other menus (season, air day…). */
  const [filters, setFilters] = useState<Record<string, string>>({});
  /** EXPERIMENTAL (src-tauri/src/web_window.rs): Netflix in a Kotoba window, macOS only. */
  const [streaming, setStreaming] = useState(false);
  /** The open show on Netflix in this country (TMDB), with its Netflix id
   * when Wikidata has it; null when not on Netflix here. */
  const [netflix, setNetflix] = useState<{ id: string | null } | null>(null);
  /** The built-in anime catalog's filter bar. */
  const [animeChoice, setAnimeChoice] = useState<AnimeChoice>(DEFAULT_ANIME_CHOICE);
  const [hasMore, setHasMore] = useState(false);
  const loadingMore = useRef(false);
  const sentinelRef = useRef<HTMLDivElement>(null);
  const [searchPage, setSearchPage] = useState<{ query: string; groups: SearchGroup[] | null } | null>(null);
  const [selected, setSelected] = useState<MetaPreview | null>(null);
  const [streams, setStreams] = useState<StreamResult[]>([]);
  const [streamErrors, setStreamErrors] = useState<string[]>([]);
  const [streamBusy, setStreamBusy] = useState(false);
  const [playingKey, setPlayingKey] = useState<string | null>(null);
  /** Loading screen shown while a player opens (null when none). */
  const [opening, setOpening] = useState<Opening | null>(null);
  const openRequest = useRef(0);
  const [videos, setVideos] = useState<VideoEntry[]>([]);
  /** What the show is about: from the catalog entry, else its full metadata. */
  const [about, setAbout] = useState<string | null>(null);
  const openedId = useRef<string | null>(null);
  const [season, setSeason] = useState(1);
  const [episodeId, setEpisodeId] = useState<string | null>(null);
  const [player, setPlayer] = useState<OpenedPlayer | null>(null);
  const [openingFile, setOpeningFile] = useState<string | null>(null);
  /** A pasted torrent with several videos (e.g. a season pack): pick one. */
  const [pack, setPack] = useState<TorrentView | null>(null);

  const refresh = useCallback(async () => {
    try {
      setInfo(await invoke<EngineInfo>("engine_info"));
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
        const browsable = entries.filter((entry) => !entry.search_required);
        return browsable.length ? catalogKey(browsable[0]) : null;
      });
    } catch (err) {
      setError(String(err));
    }
  }, []);

  // Required dictionaries download in the background on first launch.
  const [dictionaryDownload, setDictionaryDownload] = useState<number | null>(null);
  useEffect(() => {
    const progress = listen<{ stage: string; progress: number }>("dictionary-progress", ({ payload }) =>
      setDictionaryDownload(payload.progress),
    );
    const changed = listen("dictionaries-changed", async () => {
      const downloading = await invoke<string[]>("dictionary_installing").catch(() => []);
      if (downloading.length === 0) setDictionaryDownload(null);
    });
    const failed = listen<string>("dictionary-failed", ({ payload }) => {
      setDictionaryDownload(null);
      setError(`Couldn't download a dictionary (${payload}). Kotoba retries next launch, or from Settings.`);
    });
    return () => {
      for (const stop of [progress, changed, failed]) stop.then((unlisten) => unlisten());
    };
  }, []);

  useEffect(() => {
    const stop = listen("addons-changed", () => loadAddons());
    return () => {
      stop.then((unlisten) => unlisten());
    };
  }, [loadAddons]);

  useEffect(() => {
    refresh();
    loadAddons();
  }, [refresh, loadAddons]);

  // Progress of the player being opened, for its loading screen.
  useEffect(() => {
    const unlisten = listen<{
      request: number | null;
      stage: string;
      speed?: string;
      peers?: number;
      downloaded?: number;
    }>("player-progress", ({ payload }) => {
      setOpening((current) =>
        current && payload.request === current.request
          ? {
              ...current,
              stage: payload.stage,
              speed: payload.speed ?? current.speed,
              peers: payload.peers ?? current.peers,
              downloaded: payload.downloaded ?? current.downloaded,
            }
          : current,
      );
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, []);

  /** Show the player's loading screen at once, then the player when ready. */
  const openPlayback = useCallback(
    async (args: Record<string, unknown>, show: Omit<Opening, "request" | "stage">) => {
      const request = ++openRequest.current;
      setError(null);
      setOpening({ ...show, request, stage: "starting" });
      try {
        const opened = await invoke<OpenedPlayer>("open_player", { ...args, request });
        if (openRequest.current !== request) {
          // Closed while it was opening.
          invoke("close_player", { id: opened.session.id }).catch(() => {});
          return;
        }
        setPlayer(opened);
      } catch (err) {
        if (openRequest.current === request) setError(String(err));
      } finally {
        if (openRequest.current === request) setOpening(null);
      }
    },
    [],
  );

  const cancelOpening = useCallback(() => {
    openRequest.current++;
    setOpening(null);
    invoke("cancel_player_open").catch(() => {});
  }, []);

  // Dev hook: `VITE_KOTOBA_AUTOPLAY=/path/to/video npm run tauri dev` opens
  // the in-app player on a local file at startup.
  useEffect(() => {
    const path = import.meta.env.DEV ? import.meta.env.VITE_KOTOBA_AUTOPLAY : undefined;
    if (!path) return;
    const title = path.split("/").pop() ?? path;
    openPlayback({ url: path, title }, { title });
  }, [openPlayback]);

  const activeCatalogEntry = useMemo(
    () => catalogs.find((entry) => catalogKey(entry) === activeCatalog) ?? null,
    [catalogs, activeCatalog],
  );

  const loadCatalog = useCallback(
    async (
      entry: CatalogEntry | null,
      search: string,
      filter: string | null,
      order: string | null = null,
      menus: Record<string, string> = {},
    ) => {
      if (!entry) {
        setMetas([]);
        return;
      }
      setMetaBusy(true);
      setError(null);
      setHasMore(false);
      try {
        const result = await invoke<MetaPreview[]>("addon_catalog", {
          baseUrl: entry.base_url,
          ty: entry.ty,
          id: entry.id,
          search: search.trim() || null,
          genre: filter,
          sort: order,
          skip: 0,
          filters: menus,
        });
        setMetas(result);
        setHasMore(entry.pageable && result.length > 0);
      } catch (err) {
        setError(String(err));
        setMetas([]);
      } finally {
        setMetaBusy(false);
      }
    },
    [],
  );

  // New catalog: reset search; catalogs that need a filter (e.g. by year) start on the first one.
  useEffect(() => {
    const initial = activeCatalogEntry?.genre_required ? activeCatalogEntry.genres[0] ?? null : null;
    // Required menus start on their first value; the rest on "All".
    const menus: Record<string, string> = {};
    for (const menu of activeCatalogEntry?.filters ?? []) {
      if (menu.required && menu.options.length) menus[menu.name] = menu.options[0];
    }
    setGenre(initial);
    setSort(null);
    setFilters(menus);
    setAnimeChoice(DEFAULT_ANIME_CHOICE);
    loadCatalog(activeCatalogEntry, "", initial, null, menus);
  }, [activeCatalogEntry, loadCatalog]);

  /** Next page as the grid scrolls (Stremio `skip` paging). */
  const loadMore = useCallback(async () => {
    const entry = activeCatalogEntry;
    if (!entry || !hasMore || loadingMore.current || metaBusy) return;
    loadingMore.current = true;
    try {
      const page = await invoke<MetaPreview[]>("addon_catalog", {
        baseUrl: entry.base_url,
        ty: entry.ty,
        id: entry.id,
        search: null,
        genre,
        sort,
        skip: metas.length,
        filters,
      });
      const known = new Set(metas.map((m) => `${m.type}-${m.id}`));
      const fresh = page.filter((m) => !known.has(`${m.type}-${m.id}`));
      setMetas((current) => [...current, ...fresh]);
      setHasMore(fresh.length > 0);
    } catch {
      setHasMore(false);
    } finally {
      loadingMore.current = false;
    }
  }, [activeCatalogEntry, filters, genre, hasMore, metaBusy, metas, sort]);

  useEffect(() => {
    const sentinel = sentinelRef.current;
    if (!sentinel) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) loadMore();
      },
      { rootMargin: "800px" },
    );
    observer.observe(sentinel);
    return () => observer.disconnect();
  }, [loadMore, section]);

  /** From the search box: magnet / .torrent URL / info hash. */
  async function addTorrent(uri: string): Promise<boolean> {
    if (!uri || busy) return false;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const added = await invoke<TorrentView>("add_torrent", { uri });
      const videos = added.files.filter((f) => f.is_video);
      if (videos.length === 0) {
        setError(`${added.name} has no video files.`);
        return false;
      }
      if (videos.length === 1) await play(added, videos[0]);
      else setPack(added);
      return true;
    } catch (err) {
      setError(String(err));
      return false;
    } finally {
      setBusy(false);
    }
  }

  /** Picker closed without playing: nothing to keep, delete the torrent. */
  function closePack() {
    if (pack) invoke("discard_torrent", { torrentId: pack.id }).catch(() => {});
    setPack(null);
  }

  async function play(torrent: TorrentView, file: FileView) {
    const key = `${torrent.id}:${file.id}`;
    setOpeningFile(key);
    setPack(null);
    const title = file.name.split("/").pop() ?? torrent.name;
    try {
      await openPlayback({ torrentId: torrent.id, fileId: file.id, title }, { title });
    } finally {
      setOpeningFile(null);
    }
  }

  // ------------------------------------------------------------- add-ons --

  async function installAddon(event: FormEvent) {
    event.preventDefault();
    await installAddonUrl(manifestUrl.trim());
  }

  async function installAddonUrl(url: string) {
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

  const browsableCatalogs = useMemo(() => catalogs.filter((c) => !c.search_required), [catalogs]);

  /** Same add-on and type, different order (e.g. Cinemeta Popular / Featured / New). */
  const sortSiblings = useMemo(
    () =>
      activeCatalogEntry
        ? browsableCatalogs.filter(
            (c) =>
              c.base_url === activeCatalogEntry.base_url && c.ty === activeCatalogEntry.ty && c.sorts.length === 0,
          )
        : [],
    [activeCatalogEntry, browsableCatalogs],
  );

  /** One chip per add-on + type: alternative orders live in the Sort menu. */
  const catalogChips = useMemo(() => {
    const groups = new Map<string, CatalogEntry[]>();
    for (const entry of browsableCatalogs) {
      // Catalogs with their own sort option are distinct lists (e.g. Japan
      // Dramas vs Reality); only sort-less ones are orders of the same list.
      const key = entry.sorts.length > 0 ? catalogKey(entry) : `${entry.base_url}|${entry.ty}`;
      groups.set(key, [...(groups.get(key) ?? []), entry]);
    }
    return [...groups.values()].map((members) => ({
      first: members[0],
      // A lone catalog keeps its name; a group of orders is named after its add-on.
      label: members.length > 1 ? members[0].addon_name : members[0].name,
      keys: new Set(members.map(catalogKey)),
    }));
  }, [browsableCatalogs]);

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
    setAbout(meta.description || null);
    openedId.current = meta.id;

    const ty = meta.type || activeCatalogEntry?.ty || "movie";
    const isSeries = ty === "series" || ty === "anime";

    // Movies skip the meta request below; fetch it on the side for the description.
    if (!isSeries && !meta.description) {
      invoke<MetaDetail>("addon_meta", { ty, id: meta.id })
        .then((detail) => {
          if (detail.description && openedId.current === meta.id) setAbout((current) => current ?? detail.description ?? null);
        })
        .catch(() => {});
    }

    // Look for an episode list first: stream add-ons only answer per-episode ids.
    if (isSeries) {
      setStreamBusy(true);
      try {
        const detail = await invoke<MetaDetail>("addon_meta", { ty, id: meta.id });
        if (detail.description && openedId.current === meta.id) setAbout((current) => current ?? detail.description ?? null);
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
          fillEpisodeArt(meta.id, found);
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

  /** Anime episodes AniList/ani.zip had no stills for: ask again for the
   *  slower TVMaze ones in the background and swap them in. */
  function fillEpisodeArt(showId: string, found: VideoEntry[]) {
    if (!showId.startsWith("kitsu:") || found.every((video) => video.thumbnail)) return;
    invoke<VideoEntry[]>("anime_episode_art", { id: showId })
      .then((filled) => {
        if (openedId.current !== showId) return;
        const byId = new Map(filled.map((video) => [video.id, video]));
        const byEpisode = new Map(filled.map((video) => [video.episode, video]));
        // Another add-on's list may have won; match its episodes by number.
        const singleSeason = new Set(found.map((video) => video.season ?? 1)).size === 1;
        setVideos((current) =>
          current.map((video) => {
            const extra =
              byId.get(video.id) ?? (singleSeason ? byEpisode.get(video.episode) : undefined);
            if (!extra) return video;
            return {
              ...video,
              thumbnail: video.thumbnail || extra.thumbnail,
              title: video.title || extra.title,
              overview: video.overview || extra.overview,
            };
          }),
        );
      })
      .catch(() => {});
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
    setNotice(null);
    const episode = activeVideo
      ? [
          activeVideo.episode != null
            ? `S${activeVideo.season ?? 1} · E${activeVideo.episode}`
            : null,
          activeVideo.title,
        ]
          .filter(Boolean)
          .join(" — ")
      : null;
    try {
      await openPlayback(
        {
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
        },
        { title: selected?.name ?? streamTitle(stream), subtitle: episode, art: selected?.poster },
      );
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


  const activeVideo = videos.find((video) => video.id === episodeId) ?? null;

  // Only releases with a Japanese audio track (dubs and other languages are hidden).
  const japaneseStreams = streams.filter((stream) => stream.audio !== "other");

  // Shared between the movie layout and the right-hand pane of a series.
  const streamPanel = (
    <>
      {streamBusy && <p className="muted">Asking your add-ons for sources…</p>}

      {!streamBusy && streams.length > 0 && japaneseStreams.length === 0 && (
        <p className="muted">Only dubbed or other-language sources for this episode.</p>
      )}

      {!streamBusy && streams.length === 0 && (
        <p className="muted">
          {hasStreamAddon
            ? "No sources for this episode. Torrent add-ons match by IMDb or Kitsu id, so obscure Japanese releases often come back empty."
            : "Catalogs only list titles. To play from here, add a stream add-on by its manifest URL in Sources."}
        </p>
      )}

      <ul className="stream-list">
        {japaneseStreams.map((stream) => (
          <li key={streamKey(stream)}>
            <div className="stream-meta">
              <div className="stream-title">
                {stream.title.split("\n").filter((line) => !isLanguageLine(line)).map((line, index) => (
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
                {stream.audio === "multi" && (
                  <span className="badge dim" title="Also has other audio tracks, so the file is larger">
                    + other audio
                  </span>
                )}
                {stream.languages.subs.length > 0 && (
                  <span
                    className={`badge sub-flags${stream.languages.subs.includes("ja") ? " ok" : " dim"}`}
                    title={`Subtitles: ${stream.languages.subs.map((code) => LANGUAGE_NAMES.of(code) ?? code).join(", ")}`}
                  >
                    {stream.languages.subs.map(flagOf).join(" ")}
                  </span>
                )}
                {stream.languages.subs.length === 0 && stream.languages.multi_subs && (
                  <span className="badge dim" title="Several subtitle languages (not named in the release)">
                    Multi subs
                  </span>
                )}
                {stream.video_size ? (
                  <span className="badge dim">{formatBytes(stream.video_size)}</span>
                ) : null}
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

  // EXPERIMENTAL: Netflix in a Kotoba window (macOS only).
  useEffect(() => {
    invoke<boolean>("streaming_supported").then(setStreaming).catch(() => {});
  }, []);

  useEffect(() => {
    setNetflix(null);
    if (!streaming || !selected) return;
    let alive = true;
    invoke<{ id: string | null } | null>("streaming_netflix", { ty: selected.type, id: selected.id, country: userCountry() })
      .then((link) => alive && setNetflix(link))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [selected, streaming]);

  /** Netflix in its window: a title's own page (by its Netflix id), else a
   * search for it, else the home page. */
  const openNetflix = (title?: { id: string | null; name: string }) => {
    const url = !title
      ? null
      : title.id
        ? `https://www.netflix.com/title/${title.id}`
        : `https://www.netflix.com/search?q=${encodeURIComponent(title.name)}`;
    invoke("streaming_open", { url }).catch((err) => setError(String(err)));
  };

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
          {streaming && (
            // EXPERIMENTAL: opens Netflix in its own Kotoba window.
            <button className="nav-item" onClick={() => openNetflix()} title="Netflix with Kotoba's subtitles (opens a window)">
              <span className="nav-icon">▶</span>
              Netflix
            </button>
          )}
        </nav>

        <div className="sidebar-footer">
          <div className="status-row">
            <span className={info ? "dot ok" : "dot"} />
            {info ? `stream :${info.port}` : "starting engine…"}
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
          <OmniSearch
            inputRef={inputRef}
            busy={busy}
            onOpen={openMeta}
            onAddTorrent={addTorrent}
            onSeeAll={(query, groups) => {
              setSearchPage({ query, groups });
              setSection("search");
            }}
          />
        </header>

        {/* Floats above sheets (the episode list) so it's never hidden. */}
        {error && (
          <div className="app-alert banner error" role="alert">
            <span>{error}</span>
            <button className="app-alert-close" onClick={() => setError(null)} aria-label="Dismiss">
              ✕
            </button>
          </div>
        )}
        {notice && <div className="banner notice">{notice}</div>}
        {dictionaryDownload !== null && section !== "settings" && (
          <div className="banner notice">
            Setting up dictionaries{dictionaryDownload >= 0 ? ` (${Math.round(dictionaryDownload * 100)}%)` : "…"}
          </div>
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
                  and add a catalog.
                </p>
              </section>
            ) : (
              <>
                <div className="catalog-row">
                  {catalogChips.map((chip) => (
                    <button
                      key={catalogKey(chip.first)}
                      className={
                        activeCatalog && chip.keys.has(activeCatalog)
                          ? "catalog-chip active"
                          : "catalog-chip"
                      }
                      onClick={() => {
                        if (!activeCatalog || !chip.keys.has(activeCatalog)) setActiveCatalog(catalogKey(chip.first));
                      }}
                      title={chip.first.addon_name}
                    >
                      {chip.label}
                      <span className="catalog-type">{chip.first.ty}</span>
                    </button>
                  ))}
                </div>

                {activeCatalogEntry?.base_url === ANIME_CATALOG && (
                  <AnimeFilters
                    entry={activeCatalogEntry}
                    choice={animeChoice}
                    onChange={(choice) => {
                      const query = animeQuery(choice, activeCatalogEntry);
                      setAnimeChoice(choice);
                      setGenre(choice.genre);
                      setSort(query.sort);
                      setFilters(query.filters);
                      loadCatalog(activeCatalogEntry, "", choice.genre, query.sort, query.filters);
                    }}
                  />
                )}

                {activeCatalogEntry && activeCatalogEntry.base_url !== ANIME_CATALOG && (
                  <div className="discover-toolbar">
                    {activeCatalogEntry.sorts.length > 0 ? (
                      // The add-on sorts server-side: true ordering of the whole list.
                      <label className="toolbar-field">
                        <span>Sort</span>
                        <select
                          className="filter-select"
                          value={sort ?? activeCatalogEntry.sorts[0]}
                          onChange={(event) => {
                            const next = event.target.value === activeCatalogEntry.sorts[0] ? null : event.target.value;
                            setSort(next);
                            loadCatalog(activeCatalogEntry, "", genre, next, filters);
                          }}
                        >
                          {activeCatalogEntry.sorts.map((option) => (
                            <option key={option} value={option}>
                              {option}
                            </option>
                          ))}
                        </select>
                      </label>
                    ) : (
                      sortSiblings.length > 1 && (
                        // Add-ons like Cinemeta expose each order as its own catalog.
                        <label className="toolbar-field">
                          <span>Sort</span>
                          <select
                            className="filter-select"
                            value={activeCatalog ?? ""}
                            onChange={(event) => setActiveCatalog(event.target.value)}
                          >
                            {sortSiblings.map((entry) => (
                              <option key={catalogKey(entry)} value={catalogKey(entry)}>
                                {entry.name}
                              </option>
                            ))}
                          </select>
                        </label>
                      )
                    )}

                    {activeCatalogEntry.genres.length > 0 && (
                      <label className="toolbar-field">
                        <span>Show</span>
                        <select
                          className="filter-select"
                          value={genre ?? ""}
                          onChange={(event) => {
                            const next = event.target.value || null;
                            setGenre(next);
                            loadCatalog(activeCatalogEntry, "", next, sort, filters);
                          }}
                        >
                          {!activeCatalogEntry.genre_required && <option value="">All</option>}
                          {activeCatalogEntry.genres.map((option) => (
                            <option key={option} value={option}>
                              {option}
                            </option>
                          ))}
                        </select>
                      </label>
                    )}

                    {activeCatalogEntry.filters.map((menu) => (
                      <label className="toolbar-field" key={menu.name}>
                        <span>{FILTER_LABELS[menu.name] ?? menu.name.charAt(0).toUpperCase() + menu.name.slice(1)}</span>
                        <select
                          className="filter-select"
                          value={filters[menu.name] ?? ""}
                          onChange={(event) => {
                            const next = { ...filters };
                            if (event.target.value) next[menu.name] = event.target.value;
                            else delete next[menu.name];
                            setFilters(next);
                            loadCatalog(activeCatalogEntry, "", genre, sort, next);
                          }}
                        >
                          {!menu.required && <option value="">{menu.name === "season" ? "All time" : "All"}</option>}
                          {menu.options.map((option) => (
                            <option key={option} value={option}>
                              {option}
                            </option>
                          ))}
                        </select>
                      </label>
                    ))}
                  </div>
                )}

                  <>
                    <section className={`poster-grid${metaBusy ? "" : " fade-in"}`} key={metaBusy ? "loading" : "ready"}>
                      {metaBusy &&
                        Array.from({ length: 18 }, (_, i) => (
                          <div key={`skeleton-${i}`} className="poster skeleton-poster">
                            <span className="skeleton-art" />
                            <span className="skeleton-line" />
                            <span className="skeleton-line short" />
                          </div>
                        ))}
                      {!metaBusy && metas.map((meta) => (
                        <button
                          key={`${meta.type}-${meta.id}`}
                          className="poster"
                          onClick={() => openMeta(meta)}
                          title={meta.name}
                        >
                          <PosterArt name={meta.name} poster={meta.poster} />
                          <div className="poster-meta">
                            <strong>{meta.name}</strong>
                            <span>{meta.releaseInfo ?? meta.type}</span>
                          </div>
                        </button>
                      ))}

                      {!metaBusy && metas.length === 0 && (
                        <div className="empty">
                          <div className="empty-mark">∅</div>
                          <h3>Nothing here</h3>
                          <p>Try another filter or catalog, or search all catalogs.</p>
                        </div>
                      )}
                    </section>
                    <div ref={sentinelRef} className="grid-sentinel">
                      {hasMore && metas.length > 0 && <span className="muted">Loading more…</span>}
                    </div>
                  </>
              </>
            )}
          </>
        )}

        {section === "search" && searchPage && (
          <SearchPage query={searchPage.query} prefetched={searchPage.groups} onOpen={openMeta} />
        )}

        {section === "sources" && (
          <>
            <section className="hero compact">
              <div>
                <p className="eyebrow">Add-on client</p>
                <h2>Sources</h2>
                <p className="hero-sub">
                  Kotoba speaks the Stremio add-on protocol. Catalogs list shows and episodes;
                  stream add-ons, which you add by URL, provide the video.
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
              {SUGGESTED_ADDONS.map((suggestion) => {
                const installed = addons.some(
                  (addon) => addon.base_url === suggestion.url.replace(/\/manifest\.json$/, ""),
                );
                return (
                  <button
                    key={suggestion.url}
                    className={`suggestion${installed ? " installed" : ""}`}
                    disabled={installed || installing}
                    onClick={() => installAddonUrl(suggestion.url)}
                    title={installed ? "Installed" : "Install"}
                  >
                    {installed ? "✓" : "+"} {suggestion.name}
                  </button>
                );
              })}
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

      {pack && (
        <div className="sheet-backdrop" onClick={closePack}>
          <div className="sheet" onClick={(event) => event.stopPropagation()}>
            <header className="sheet-head">
              <div className="sheet-title">
                <h2 title={pack.name}>{pack.name}</h2>
              </div>
              <button className="ghost" onClick={closePack}>
                Close
              </button>
            </header>
            <ul className="files">
              {pack.files
                .filter((file) => file.is_video)
                .sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }))
                .map((file) => (
                  <li key={file.id}>
                    <div className="file-meta">
                      <span className="file-name" title={file.name}>
                        {file.name.split("/").pop()}
                      </span>
                      <span className="muted">{formatBytes(file.len)}</span>
                    </div>
                    <button
                      className="play"
                      disabled={openingFile === `${pack.id}:${file.id}`}
                      onClick={() => play(pack, file)}
                    >
                      {openingFile === `${pack.id}:${file.id}` ? "Starting…" : "▶ Play"}
                    </button>
                  </li>
                ))}
            </ul>
          </div>
        </div>
      )}

      {selected && (
        <div className="sheet-backdrop" onClick={() => setSelected(null)}>
          <div
            className={`sheet${videos.length > 0 ? " wide" : ""}`}
            onClick={(event) => event.stopPropagation()}
          >
            <header className="sheet-head">
              <div className={`sheet-title${about ? " with-desc" : ""}`}>
                {selected.poster && (
                  <img className="sheet-poster" src={selected.poster} alt="" />
                )}
                <div>
                  <h2>{selected.name}</h2>
                  <p className="muted">
                    {selected.releaseInfo ? `${selected.releaseInfo} · ` : ""}
                    {selected.type || activeCatalogEntry?.ty} · {selected.id}
                  </p>
                  {about && (
                    <p className="sheet-desc" title={about}>
                      {about}
                    </p>
                  )}
                </div>
              </div>
              <div className="sheet-actions">
                {netflix && (
                  // EXPERIMENTAL: on Netflix in this country (TMDB) → its page there
                  // (id from Wikidata), else its search.
                  <button
                    className="play"
                    onClick={() => openNetflix({ id: netflix.id, name: selected.name.split(" · ")[0] })}
                  >
                    ▶ Watch on Netflix
                  </button>
                )}
                <button className="ghost" onClick={() => setSelected(null)}>
                  Close
                </button>
              </div>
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
                          <EpisodeThumb
                            still={video.thumbnail}
                            art={selected.poster}
                            episode={video.episode}
                          />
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
              streamPanel
            )}
          </div>
        </div>
      )}
      {opening && !player && <PlayerLoading opening={opening} onCancel={cancelOpening} />}
      {player && (
        <Player
          initial={player.session}
          prepared={player.subtitles}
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

/** An episode still; without one (or if it fails to load), the show's
 *  artwork dimmed behind the episode number. */
function EpisodeThumb({
  still,
  art,
  episode,
}: {
  still?: string | null;
  art?: string | null;
  episode?: number | null;
}) {
  const [broken, setBroken] = useState(false);
  const number = episode ?? "?";
  if (still && !broken) {
    return (
      <span className="episode-thumb">
        <img src={still} alt="" loading="lazy" onError={() => setBroken(true)} />
        <em>{number}</em>
      </span>
    );
  }
  return (
    <span className="episode-thumb">
      {art && <img className="episode-thumb-art" src={art} alt="" loading="lazy" />}
      <span className="episode-thumb-fallback">{number}</span>
    </span>
  );
}
