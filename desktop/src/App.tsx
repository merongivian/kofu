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
import { syncReviewNotifications } from "./reviewNotifications";
import { syncCards } from "./cardSync";
import MiningPage from "./MiningPage";
import VisualNovelsPage from "./VisualNovelsPage";
import MangaPage from "./MangaPage";
import MangaSources from "./MangaSources";
import MusicPage from "./MusicPage";
import AnimeFilters, { ANIME_CATALOG, DEFAULT_ANIME_CHOICE, animeQuery, type AnimeChoice } from "./AnimeFilters";
import SettingsPage from "./SettingsPage";
import Player, { type OpenedPlayer } from "./Player";
import PlayerLoading, { type Opening } from "./PlayerLoading";
import OmniSearch from "./OmniSearch";
import { PosterArt } from "./PosterArt";
import SearchPage from "./SearchPage";
import type { CatalogEntry, MetaPreview, SearchGroup } from "./types";
import "./App.css";
import "./glass.css";
import GlassSelect from "./GlassSelect";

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
  { key: "mining", label: "Mining", icon: "✎" },
  { key: "discover", label: "Video", icon: "▶" },
  { key: "manga", label: "Manga", icon: "本" },
  { key: "music", label: "Music", icon: "♪" },
  { key: "visual-novels", label: "Visual Novels", icon: "語" },
  { key: "sources", label: "Sources", icon: "◈" },
  { key: "settings", label: "Settings", icon: "⚙" },
];

/** Two sections are one tab (Video's search is Video's). */
const sameTab = (a: string, b: string) => (a === "search" ? "discover" : a) === (b === "search" ? "discover" : b);

/** The tab bar's sections (iPhone); the rest are under More. */
const TABS = [
  { key: "mining", short: "Mining", icon: "✎" },
  { key: "discover", short: "Video", icon: "▶" },
  { key: "manga", short: "Manga", icon: "本" },
  { key: "music", short: "Music", icon: "♪" },
  { key: "visual-novels", short: "Novels", icon: "語" },
];

// Metadata-only catalogs (titles, posters, episode lists, IDs; no video).
// Installed automatically on first launch; listed here to re-add if removed.
/** What the stream add-ons have for a title: the dot on its poster. */
type SeedRank = { direct: boolean; seeds: number };

/** "1 seeder", "23 seeders", "1.2k seeders". */
function seedersText(seeds: number): string {
  if (seeds === 1) return "1 seeder";
  const count = seeds >= 1000 ? `${(seeds / 1000).toFixed(seeds >= 10_000 ? 0 : 1).replace(/\.0$/, "")}k` : `${seeds}`;
  return `${count} seeders`;
}

/** The poster label: a working direct link, then how well seeded (for a
 * series, its first episode's best release). */
function seedDot(rank: SeedRank): { level: string; text: string; title: string } {
  if (rank.direct) return { level: "direct", text: "Direct link", title: "Plays from a direct link, no torrent needed" };
  const level = rank.seeds >= 50 ? "high" : rank.seeds >= 10 ? "mid" : rank.seeds >= 1 ? "low" : "none";
  if (rank.seeds === 0) return { level, text: "No sources", title: "Your stream add-ons have nothing for this" };
  return { level, text: seedersText(rank.seeds), title: `${rank.seeds} seeders: people sharing it right now` };
}

/** Longest wait for a page's seeders before showing it anyway (a slow or
 * stuck add-on mustn't hold the list back; late dots fill in after). */
const SEEDS_WAIT_MS = 12_000;

/** Streams from a build's extra sources (found by the show's names; none
 * in the public build) have add-on ids starting with this. */
const EXTRA_SOURCE_PREFIX = "extra:";

/** A stream id's show: `tt1:2:3` → `tt1`, `tvmaze:7:2026:19` → `tvmaze:7`. */
function showId(id: string): string {
  const parts = /^(kitsu|tvmaze|tmdb):/.test(id) ? 2 : 1;
  return id.split(":").slice(0, parts).join(":");
}

/** A poster whose sources come mostly from extra sources: shows no add-on
 * knows (no IMDb/Kitsu id: only extra sources find them, by name; listed
 * only in builds that have some), or ones opened whose sources were mostly
 * theirs. */
function foundByName(id: string, opened: Set<string>): boolean {
  return !/^(tt|kitsu:)/.test(id) || opened.has(id);
}

/** About how many posters fit on screen (the grid's columns times the rows
 * the window shows): the ones whose seeders a list waits for. */
function postersOnScreen(): number {
  const width = document.querySelector(".poster-grid")?.clientWidth || window.innerWidth;
  const gap = 16;
  const columns = Math.max(1, Math.floor((width + gap) / (150 + gap)));
  const posterHeight = ((width - gap * (columns - 1)) / columns) * 1.5 + 60;
  return columns * Math.max(1, Math.ceil(window.innerHeight / posterHeight));
}

/** How long a green notice stays up. */
const NOTICE_MS = 4000;

const SUGGESTED_ADDONS = [
  { name: "Japan (dramas, reality, films)", url: "kotoba://japan" },
  { name: "Anime", url: "kotoba://anime" },
  { name: "Cinemeta (movies & TV)", url: "https://v3-cinemeta.strem.io/manifest.json" },
];

export default function App() {
  const [, setInfo] = useState<EngineInfo | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** The show or episode whose sources are listed. */
  const [streamsId, setStreamsId] = useState<string | null>(null);
  /** The latest sources request: answers to older ones are ignored. */
  const streamsRequest = useRef(0);
  /** What the listed sources are for, to ask again when add-ons change. */
  const streamsFor = useRef<{ ty: string; id: string } | null>(null);
  /** Why the catalog is still changing (first build, seeds being checked):
   * shown above the grid; while `busy`, the list refreshes itself. */
  const [catalogStatus, setCatalogStatus] = useState<{ note: string; busy: boolean } | null>(null);
  /** The first build of the Japanese catalogs, with nothing to show yet. */
  const [catalogBuilding, setCatalogBuilding] = useState(false);
  const catalogLoad = useRef(0);
  /** Seeders per title on screen (the dot on each poster), for this list. */
  const [seedRanks, setSeedRanks] = useState<Record<string, SeedRank>>({});
  /** The list whose seeders are being followed (one loop per list). */
  const seedsFollowed = useRef(0);
  /** Bumped when titles join the list's seeders checks. */
  const seedsAdded = useRef(0);
  /** The list's titles whose seeders were asked for: those that came on
   * screen (posters never scrolled to cost add-on requests for nothing). */
  const seedWanted = useRef<Set<string>>(new Set());
  /** Titles whose seeders are being checked (their pill shimmers until in). */
  const [seedsPending, setSeedsPending] = useState<Set<string>>(new Set());
  /** Next titles being checked before they're shown (placeholder posters). */
  const [notice, setNotice] = useState<string | null>(null);
  // iPhone: the app stays upright; only the player turns on its side.
  useEffect(() => void invoke("set_orientation", { mode: "portrait" }).catch(() => {}), []);
  // Green notices go by themselves (errors stay until dismissed).
  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(null), NOTICE_MS);
    return () => window.clearTimeout(timer);
  }, [notice]);
  // The app opens on Mining (the first link).
  const [section, setSection] = useState("mining");
  /** A page inside a section to go back from (Music's artist or album):
   * the top-left button is ‹ instead of ☰ on iPhone. */
  const [sectionBack, setSectionBack] = useState<(() => void) | null>(null);
  const onMusicBack = useCallback((back: (() => void) | null) => setSectionBack(() => back), []);
  /** A visual novel's page is open: the top-left button goes back to the list. */
  const [visualNovelsBack, setVisualNovelsBack] = useState<(() => void) | null>(null);
  const onVisualNovelsBack = useCallback((back: (() => void) | null) => setVisualNovelsBack(() => back), []);
  /** Studying a mining deck: the study screen's ‹ is where the top-left
   * button is, so that one hides (iPhone; they'd overlap). */
  const [miningBack, setMiningBack] = useState<(() => void) | null>(null);
  const onMiningBack = useCallback((back: (() => void) | null) => setMiningBack(() => back), []);
  /** Music was opened once: it stays (its player plays on elsewhere). */
  const [musicOpened, setMusicOpened] = useState(false);
  useEffect(() => {
    if (section === "music") setMusicOpened(true);
  }, [section]);
  const [menuOpen, setMenuOpen] = useState(false);
  /** The tab bar shrinks while a page scrolls down (as iOS's does), and
   * grows back when it scrolls up. */
  const [tabsSmall, setTabsSmall] = useState(false);
  useEffect(() => {
    setTabsSmall(false);
  }, [section]);
  /** iPhone: the search fields sit at the bottom, so they follow the
   * keyboard up. The keyboard's height (what it covers of the page) goes in
   * --kb, the visible height in --vvh, and "kb-open" while it's up. */
  useEffect(() => {
    const view = window.visualViewport;
    if (!view) return;
    const root = document.documentElement;
    const update = () => {
      const covered = Math.max(0, Math.round(window.innerHeight - view.height - view.offsetTop));
      root.style.setProperty("--kb", `${covered}px`);
      root.style.setProperty("--vvh", `${Math.round(view.height)}px`);
      root.classList.toggle("kb-open", covered > 80);
    };
    update();
    view.addEventListener("resize", update);
    view.addEventListener("scroll", update);
    return () => {
      view.removeEventListener("resize", update);
      view.removeEventListener("scroll", update);
      root.classList.remove("kb-open");
    };
  }, []);
  useEffect(() => {
    const last = new WeakMap<EventTarget, number>();
    const onScroll = (event: Event) => {
      const target = event.target;
      const el = target === document ? document.scrollingElement : (target as Element | null);
      if (!el || !(el instanceof Element)) return;
      // The top bars frost over once their page scrolls under them (glass.css).
      el.classList.toggle("is-scrolled", el.scrollTop > 4);
      if (!el.closest(".main")) return;
      // Where it was when the bar last changed (or the page started).
      const top = el.scrollTop;
      const anchor = last.get(el) ?? 0;
      if (top < 40) {
        setTabsSmall(false);
        last.set(el, top);
      } else if (top > anchor + 24) {
        setTabsSmall(true);
        last.set(el, top);
      } else if (top < anchor - 24) {
        setTabsSmall(false);
        last.set(el, top);
      }
    };
    document.addEventListener("scroll", onScroll, { capture: true, passive: true });
    return () => document.removeEventListener("scroll", onScroll, { capture: true });
  }, []);
  const topBack = menuOpen ? null : section === "music" ? sectionBack : section === "visual-novels" ? visualNovelsBack : null;
  const hideMenuButton = !menuOpen && section === "mining" && !!miningBack;
  const inputRef = useRef<HTMLInputElement>(null);

  // iPhone: a swipe right from the screen's left edge goes back where a page
  // has a back button (a page open over another slides away under the
  // finger, like a card; one with nothing loaded under it just goes back),
  // else it pulls the menu out (where ☰ is); a swipe left pushes the open
  // menu back. Not in the players and the reader (their own touches), nor
  // on wider screens (shows open there as panels, the menu is always out).
  const edgeSwipe = useRef({ back: null as (() => void) | null, menuOpen: false });
  edgeSwipe.current = { back: topBack ?? (section === "mining" ? miningBack : null), menuOpen };
  useEffect(() => {
    const EDGE = 24;
    const MENU = 250;
    const phone = window.matchMedia("(max-width: 760px)");
    type Drag = {
      x: number;
      y: number;
      t: number;
      dx: number;
      locked: boolean;
      mode: "back" | "open" | "close";
      card?: HTMLElement;
      action?: () => void;
    };
    let drag: Drag | null = null;
    const menuParts = () =>
      [".main", ".menu-btn", ".sidebar"].map((selector) => document.querySelector<HTMLElement>(selector)).filter((el): el is HTMLElement => !!el);

    // The page's own back button on top (a show's page over the list…).
    const pageBack = () => {
      const buttons = [...document.querySelectorAll<HTMLElement>("[data-swipe-back]")].filter((el) => {
        const box = el.getBoundingClientRect();
        return box.width > 0 && box.height > 0;
      });
      const uncovered = buttons.filter((el) => {
        const box = el.getBoundingClientRect();
        const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
        return !!hit && el.contains(hit);
      });
      return uncovered[uncovered.length - 1] ?? buttons[buttons.length - 1] ?? null;
    };

    const setMenu = (offset: number) => {
      for (const el of menuParts()) {
        el.style.transition = "none";
        el.style.transform = el.classList.contains("sidebar") ? `translateX(${offset - MENU}px)` : `translateX(${offset}px)`;
      }
    };
    const releaseMenu = () => {
      for (const el of menuParts()) {
        el.style.transition = "";
        el.style.transform = "";
      }
    };
    const releaseCard = (card: HTMLElement) => {
      card.style.transition = "";
      card.style.transform = "";
      card.style.boxShadow = "";
    };

    const onStart = (event: TouchEvent) => {
      drag = null;
      const touch = event.touches[0];
      const target = event.target as Element | null;
      if (!phone.matches || event.touches.length !== 1 || !touch) return;
      if (target?.closest?.(".player, .vn-player, .manga-reader, .now-playing, input, textarea, [data-no-edge-swipe]")) return;
      const base = { x: touch.clientX, y: touch.clientY, t: event.timeStamp, dx: 0, locked: false };
      if (edgeSwipe.current.menuOpen) {
        drag = { ...base, mode: "close" };
        return;
      }
      if (touch.clientX > EDGE) return;
      const button = pageBack();
      if (button) {
        const card = button.dataset.swipeBack === "slide" ? (button.closest<HTMLElement>(".sheet-backdrop") ?? undefined) : undefined;
        drag = { ...base, mode: "back", card, action: () => button.click() };
      } else if (edgeSwipe.current.back) {
        drag = { ...base, mode: "back", action: edgeSwipe.current.back };
      } else {
        drag = { ...base, mode: "open" };
      }
    };

    const onMove = (event: TouchEvent) => {
      const touch = event.touches[0];
      if (!drag || !touch) return;
      const dx = touch.clientX - drag.x;
      const dy = touch.clientY - drag.y;
      if (!drag.locked) {
        if (Math.abs(dx) < 8 && Math.abs(dy) < 8) return;
        // Up or down first: a scroll, not a swipe.
        if (Math.abs(dy) > Math.abs(dx)) {
          drag = null;
          return;
        }
        drag.locked = true;
      }
      if (event.cancelable) event.preventDefault();
      drag.dx = dx;
      if (drag.mode === "back" && drag.card) {
        drag.card.style.transition = "none";
        drag.card.style.transform = `translateX(${Math.max(0, dx)}px)`;
        drag.card.style.boxShadow = "-10px 0 28px rgba(0, 0, 0, 0.35)";
      } else if (drag.mode === "open") {
        setMenu(Math.min(MENU, Math.max(0, dx)));
      } else if (drag.mode === "close") {
        setMenu(Math.min(MENU, Math.max(0, MENU + dx)));
      }
    };

    const onEnd = (event: TouchEvent) => {
      const done = drag;
      drag = null;
      if (!done?.locked) return;
      const speed = done.dx / Math.max(1, event.timeStamp - done.t); // px per ms
      if (done.mode === "back") {
        const card = done.card;
        const away = done.dx > window.innerWidth * 0.3 || (speed > 0.5 && done.dx > 40);
        if (!card) {
          if (away) done.action?.();
          return;
        }
        card.style.transition = "transform 0.2s ease-out";
        card.style.transform = away ? "translateX(100%)" : "translateX(0)";
        window.setTimeout(() => {
          if (away) done.action?.();
          requestAnimationFrame(() => releaseCard(card));
        }, 200);
      } else {
        const shown = done.mode === "open" ? Math.max(0, done.dx) : MENU + Math.min(0, done.dx);
        const open = done.mode === "open" ? shown > MENU / 3 || speed > 0.5 : !(shown < (MENU * 2) / 3 || speed < -0.5);
        releaseMenu();
        setMenuOpen(open);
      }
    };

    const onCancel = () => {
      const done = drag;
      drag = null;
      if (!done?.locked) return;
      if (done.card) releaseCard(done.card);
      else releaseMenu();
    };

    window.addEventListener("touchstart", onStart, { passive: true });
    window.addEventListener("touchmove", onMove, { passive: false });
    window.addEventListener("touchend", onEnd, { passive: true });
    window.addEventListener("touchcancel", onCancel, { passive: true });
    return () => {
      window.removeEventListener("touchstart", onStart);
      window.removeEventListener("touchmove", onMove);
      window.removeEventListener("touchend", onEnd);
      window.removeEventListener("touchcancel", onCancel);
    };
  }, []);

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
  /** Shows of the list whose opened sources came mostly from extra sources
   * (their posters get tinted). This list only. */
  const [foundByNameShows, setFoundByNameShows] = useState<Set<string>>(new Set());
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
  /** iPhone: an episode was tapped, so its sources replace the episode list. */
  const [episodePicked, setEpisodePicked] = useState(false);
  const [player, setPlayer] = useState<OpenedPlayer | null>(null);
  const [openingFile, setOpeningFile] = useState<string | null>(null);
  /** A pasted torrent with several videos (e.g. a season pack): pick one. */
  const [pack, setPack] = useState<TorrentView | null>(null);
  /** The section a show's page (or a torrent's) was opened in: it shows
   * there only, and is still open on coming back (another tab tapped
   * meanwhile). */
  const [openedIn, setOpenedIn] = useState(section);
  useEffect(() => {
    if (selected || pack) setOpenedIn(section);
    // Only when one opens, not on each section change.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selected, pack]);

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


  useEffect(() => {
    // Sources arrive add-on by add-on: show each as it comes in.
    const partial = listen<{ request: number; results: StreamResults }>("streams-partial", (event) => {
      if (event.payload.request !== streamsRequest.current) return;
      setStreams(event.payload.results.streams);
      setStreamErrors(event.payload.results.errors);
    });
    const stop = listen("addons-changed", () => loadAddons());
    return () => {
      stop.then((unlisten) => unlisten());
      partial.then((unlisten) => unlisten());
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

  /** Ends the wait for the player being opened (it was closed meanwhile). */
  const stopWaiting = useRef<(() => void) | null>(null);

  /** Show the player's loading screen at once, then the player when ready.
   * Closing the loading screen ends the wait at once (the Play button is
   * free again), even while the backend is still connecting; if it opens
   * the player after all, it's closed straight away. */
  const openPlayback = useCallback(
    async (args: Record<string, unknown>, show: Omit<Opening, "request" | "stage">) => {
      const request = ++openRequest.current;
      setError(null);
      setOpening({ ...show, request, stage: "starting" });
      const closed = new Promise<"closed">((resolve) => {
        stopWaiting.current = () => resolve("closed");
      });
      const opening = invoke<OpenedPlayer>("open_player", { ...args, request });
      // Closed while it was opening: when it does open, close it again.
      opening
        .then((opened) => {
          if (openRequest.current !== request) invoke("close_player", { id: opened.session.id }).catch(() => {});
        })
        .catch(() => {});
      try {
        const result = await Promise.race([opening, closed]);
        if (result === "closed" || openRequest.current !== request) return;
        setPlayer(result);
      } catch (err) {
        if (openRequest.current === request) setError(String(err));
      } finally {
        if (openRequest.current === request) {
          setOpening(null);
          stopWaiting.current = null;
        }
      }
    },
    [],
  );

  const cancelOpening = useCallback(() => {
    openRequest.current++;
    setOpening(null);
    stopWaiting.current?.();
    stopWaiting.current = null;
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
      const load = ++catalogLoad.current;
      setSeedRanks({});
      seedWanted.current = new Set();
      setSeedsPending(new Set());
      setFoundByNameShows(new Set());
      if (!entry) {
        setMetas([]);
        setCatalogBuilding(false);
        setCatalogStatus(null);
        return;
      }
      setMetaBusy(true);
      setError(null);
      setHasMore(false);
      setCatalogBuilding(false);
      setCatalogStatus(null);
      const stale = () => load !== catalogLoad.current;
      const pageAt = (skip: number) =>
        invoke<MetaPreview[]>("addon_catalog", {
          baseUrl: entry.base_url,
          ty: entry.ty,
          id: entry.id,
          search: search.trim() || null,
          genre: filter,
          sort: order,
          skip,
          filters: menus,
          // A Seeds sort is checked afresh each time it's picked: this load's.
          seedsRun: load,
        });
      const firstPage = () => pageAt(0);
      // Every page loaded so far again (new shows join as the catalog fills
      // in; Seeds pages re-sort as counts arrive), keeping the scroll position.
      const refresh = async () => {
        try {
          const wanted = Math.max(1, metasRef.current.length);
          const result: MetaPreview[] = [];
          while (result.length < wanted) {
            const page = await pageAt(result.length);
            if (stale()) return;
            if (page.length === 0) break;
            result.push(...page);
          }
          const key = (m: MetaPreview) => `${m.type}-${m.id}`;
          setMetas((current) => {
            const fresh = new Set(result.map(key));
            return [...result, ...current.filter((m) => !fresh.has(key(m)))];
          });
          setHasMore(entry.pageable && result.length > 0 && order !== "Seeds");
        } catch (err) {
          if (!stale() && String(err) !== "catalog-building") setError(String(err));
        }
      };
      type Status = { note: string; busy: boolean } | null;
      const status = () =>
        invoke<Status>("catalog_status", { baseUrl: entry.base_url, sort: order }).catch((): Status => null);
      // Still changing (the Japanese catalogs' first build, seeds being
      // checked): refresh every few seconds until done (at most 20 minutes,
      // in case it never finishes, e.g. offline).
      let following = false;
      const follow = async () => {
        if (following) return;
        following = true;
        try {
          await followLoop();
        } finally {
          following = false;
        }
      };
      const followLoop = async () => {
        const until = Date.now() + 20 * 60_000;
        while (!stale() && Date.now() < until) {
          const current = await status();
          if (stale()) return;
          setCatalogStatus(current);
          if (!current?.busy) {
            setCatalogBuilding(false);
            await refresh();
            return;
          }
          // Seeds come in fast: look again sooner.
          await new Promise((resolve) => window.setTimeout(resolve, order === "Seeds" ? 2000 : 5000));
          if (stale()) return;
          await refresh();
        }
        if (!stale()) {
          setCatalogBuilding(false);
          setCatalogStatus(null);
        }
      };
      try {
        const result = await firstPage();
        if (stale()) return;
        // The Seeds sort: loading posters until the seeders of those on
        // screen are in (it's ordered by them). Otherwise the posters show
        // at once, their pills shimmering until their seeders are in; the
        // rest are asked for as they come on screen.
        const onScreen = result.slice(0, postersOnScreen());
        if (order === "Seeds") {
          await awaitSeeds(load, onScreen);
          if (stale()) return;
        }
        setMetas(result);
        // Any still out (a slow add-on): their dots fill in as they come.
        followSeeds(load, onScreen);
        setHasMore(entry.pageable && result.length > 0 && order !== "Seeds");
        (async () => {
          // Seeds start being checked with this request: give them a moment.
          if (order === "Seeds") await new Promise((resolve) => window.setTimeout(resolve, 300));
          const current = await status();
          if (stale()) return;
          setCatalogStatus(current);
          // Seeds: always re-sort once (checks may have finished in between).
          if (current?.busy || order === "Seeds") follow();
        })();
      } catch (err) {
        if (stale()) return;
        setMetas([]);
        if (String(err) === "catalog-building") {
          setCatalogBuilding(true);
          follow();
        } else {
          setError(String(err));
        }
      } finally {
        if (load === catalogLoad.current) setMetaBusy(false);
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
  const hasStreamAddonRef = useRef(false);
  const metasRef = useRef(metas);
  metasRef.current = metas;

  /** Ask for the seeders of the titles on screen (`shown`, plus whatever the
   * list holds by then), checking back until every one is done. One loop
   * per list; a newer list ends it. */
  const followSeeds = useCallback(async (load: number, shown: MetaPreview[]) => {
    for (const m of shown) seedWanted.current.add(m.id);
    // Any title: the app checks those it can (see `seedable`).
    const checkable = shown;
    setSeedsPending((current) => new Set([...current, ...checkable.map((m) => m.id)]));
    seedsAdded.current += 1;
    if (seedsFollowed.current === load) {
      // Already following this list: just add the new titles.
      invoke("seed_ranks", { run: load, titles: shown.map((m) => [m.type, m.id]) }).catch(() => {});
      return;
    }
    seedsFollowed.current = load;
    let titles = shown;
    // Titles no add-on could answer are asked again each round: give up
    // after a while (an add-on may stay paused).
    const until = Date.now() + 2 * 60_000;
    while (catalogLoad.current === load && Date.now() < until) {
      const added = seedsAdded.current;
      const answer = await invoke<{ ranks: Record<string, SeedRank>; busy: boolean }>("seed_ranks", {
        run: load,
        titles: titles.map((m) => [m.type, m.id]),
      }).catch(() => null);
      if (!answer || catalogLoad.current !== load) break;
      setSeedRanks((current) => ({ ...current, ...answer.ranks }));
      // Done, unless titles came on screen meanwhile (they're asked next round).
      if (!answer.busy && added === seedsAdded.current) break;
      await new Promise((resolve) => window.setTimeout(resolve, 1500));
      titles = metasRef.current.filter((m) => seedWanted.current.has(m.id));
    }
    if (seedsFollowed.current === load) seedsFollowed.current = 0;
    // Titles still without seeders (no add-on could answer): no more shimmer.
    if (catalogLoad.current === load) setSeedsPending(new Set());
  }, []);

  /** Wait (at most `SEEDS_WAIT_MS`) for the seeders of `titles`, so they're
   * shown with their dots: true when every one that can be checked is in.
   * Skipped without stream add-ons (nothing to check). */
  const awaitSeeds = useCallback(async (load: number, titles: MetaPreview[]) => {
    if (!hasStreamAddonRef.current) return;
    const checkable = titles;
    if (checkable.length === 0) return;
    for (const m of checkable) seedWanted.current.add(m.id);
    const until = Date.now() + SEEDS_WAIT_MS;
    while (catalogLoad.current === load && Date.now() < until) {
      const answer = await invoke<{ ranks: Record<string, SeedRank>; busy: boolean }>("seed_ranks", {
        run: load,
        titles: checkable.map((m) => [m.type, m.id]),
      }).catch(() => null);
      if (!answer || catalogLoad.current !== load) return;
      setSeedRanks((current) => ({ ...current, ...answer.ranks }));
      if (!answer.busy || checkable.every((m) => answer.ranks[m.id])) return;
      await new Promise((resolve) => window.setTimeout(resolve, 400));
    }
  }, []);

  const loadMore = useCallback(async () => {
    const entry = activeCatalogEntry;
    if (!entry || !hasMore || loadingMore.current || metaBusy) return;
    loadingMore.current = true;
    const load = catalogLoad.current;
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
      if (catalogLoad.current !== load) return;
      // Their seeders are asked for as they come on screen.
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
    const request = ++streamsRequest.current;
    streamsFor.current = { ty, id };
    setStreamsId(id);
    setStreams([]);
    setStreamErrors([]);
    setStreamBusy(true);
    try {
      const result = await invoke<StreamResults>("addon_streams", { ty, id, request });
      if (request !== streamsRequest.current) return;
      setStreams(result.streams);
      setStreamErrors(result.errors);
      // Tint the show's poster when most sources came from extra sources.
      const fromSearch = result.streams.filter((s) => s.addon_id.startsWith(EXTRA_SOURCE_PREFIX)).length;
      const show = showId(id);
      setFoundByNameShows((current) => {
        const next = new Set(current);
        if (fromSearch > 0 && fromSearch * 2 > result.streams.length) next.add(show);
        else next.delete(show);
        return next;
      });
    } catch (err) {
      if (request === streamsRequest.current) setError(String(err));
    } finally {
      if (request === streamsRequest.current) setStreamBusy(false);
    }
  }

  async function openMeta(meta: MetaPreview) {
    setSelected(meta);
    setVideos([]);
    setEpisodeId(null);
    setEpisodePicked(false);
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
    setEpisodePicked(true);
    // iPhone: the sources replace the list, so start them at the top.
    if (window.matchMedia("(max-width: 760px)").matches) {
      document.querySelector(".sheet-split")?.scrollIntoView({ block: "start" });
    }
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
  hasStreamAddonRef.current = hasStreamAddon;

  // Posters coming on screen (or about to): ask for their seeders.
  useEffect(() => {
    if (metaBusy || !hasStreamAddon) return;
    let timer = 0;
    const fresh = new Set<string>();
    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          const id = (entry.target as HTMLElement).dataset.seedId;
          if (entry.isIntersecting && id && !seedWanted.current.has(id)) fresh.add(id);
        }
        if (fresh.size === 0) return;
        window.clearTimeout(timer);
        timer = window.setTimeout(() => {
          const shown = metasRef.current.filter((m) => fresh.has(m.id));
          fresh.clear();
          if (shown.length) followSeeds(catalogLoad.current, shown);
        }, 150);
      },
      // A little ahead of scrolling, so dots are usually in on arrival.
      { rootMargin: "300px 0px" },
    );
    document.querySelectorAll<HTMLElement>(".poster[data-seed-id]").forEach((el) => observer.observe(el));
    return () => {
      window.clearTimeout(timer);
      observer.disconnect();
    };
  }, [metas, metaBusy, hasStreamAddon, followSeeds]);

  // Stream add-ons added or removed: the open show's sources are out of
  // date, so ask again.
  const streamAddonKey = useMemo(
    () =>
      addons
        .filter((addon) => (addon.manifest.resources ?? []).includes("stream"))
        .map((addon) => addon.base_url)
        .sort()
        .join(","),
    [addons],
  );
  const lastStreamAddonKey = useRef(streamAddonKey);
  useEffect(() => {
    if (lastStreamAddonKey.current === streamAddonKey) return;
    lastStreamAddonKey.current = streamAddonKey;
    const current = streamsFor.current;
    if (selected && current) loadStreams(current.ty, current.id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [streamAddonKey]);


  const activeVideo = videos.find((video) => video.id === episodeId) ?? null;

  // Only releases with a Japanese audio track (dubs and other languages are hidden).
  const japaneseStreams = streams.filter((stream) => stream.audio !== "other");

  // Shared between the movie layout and the right-hand pane of a series.
  const streamPanel = (
    <>
      {streamBusy && (
        <p className="muted">
          {streams.length > 0 ? "Still asking your other add-ons…" : "Asking your add-ons for sources…"}
        </p>
      )}

      {!streamBusy && streams.length > 0 && japaneseStreams.length === 0 && (
        <p className="muted">Only dubbed or other-language sources for this episode.</p>
      )}

      {!streamBusy && streams.length === 0 && (
        <div className="no-sources">
          {!hasStreamAddon ? (
            <>
              <strong>No sources yet</strong>
              <p>
                Kofu doesn't come with any sources. Add a stream add-on (by its manifest URL) in Sources to play
                shows.
              </p>
            </>
          ) : streamsId?.startsWith("tvmaze:") ? (
            <>
              <strong>Your add-ons can't look up this show</strong>
              <p>
                It's only listed on TVmaze, without an IMDb ID, and add-ons find sources by IMDb or Kitsu ID. An add-on
                that searches by title would be needed.
              </p>
            </>
          ) : (
            <>
              <strong>No sources found</strong>
              {streamErrors.length > 0 ? (
                // Why, when an add-on couldn't answer (e.g. limiting requests).
                streamErrors.map((message, index) => <p key={index}>{message}</p>)
              ) : (
                <p>Your add-ons have nothing for this one. Obscure Japanese releases are often missing; try another add-on.</p>
              )}
            </>
          )}
          <button
            className="ghost"
            onClick={() => {
              // The show is a sheet over the page: close it too.
              setSelected(null);
              setSection("sources");
            }}
          >
            Open Sources
          </button>
        </div>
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

      {streamErrors.length > 0 && streams.length > 0 && (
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

  // A review notification tapped: Mining, studying its card. Asked on open
  // and back in Kofu, and once more a moment later (iOS may tell Kofu of the
  // tap just after the app is back).
  const [openCard, setOpenCard] = useState<{ id: string; n: number } | null>(null);
  useEffect(() => {
    const take = () =>
      invoke<string | null>("take_notification_open")
        .then((id) => {
          if (!id) return;
          setSection("mining");
          setOpenCard({ id, n: Date.now() });
        })
        .catch(() => {});
    let later = 0;
    const back = () => {
      if (document.visibilityState !== "visible") return;
      void take();
      window.clearTimeout(later);
      later = window.setTimeout(take, 800);
    };
    back();
    document.addEventListener("visibilitychange", back);
    return () => {
      window.clearTimeout(later);
      document.removeEventListener("visibilitychange", back);
    };
  }, []);

  // Grades given in review notifications applied, and the notifications
  // booked again, on open and back in Kofu (Mining may not be on screen).
  useEffect(() => {
    const refresh = () => void syncCards().then(() => syncReviewNotifications());
    const back = () => {
      if (document.visibilityState === "visible") refresh();
      // Leaving (locked, home): booked from what was just studied, so cards
      // reviewed in Kofu don't come again as notifications.
      else void syncReviewNotifications();
    };
    refresh();
    document.addEventListener("visibilitychange", back);
    // A grade given in a notification (Kofu woken in the background for it):
    // the next notifications booked with it, the next deck's if it finished one.
    const graded = listen("notification-graded", () => void syncReviewNotifications());
    return () => {
      document.removeEventListener("visibilitychange", back);
      void graded.then((stop) => stop());
    };
  }, []);

  return (
    <div className={`app${menuOpen ? " menu-open" : ""}${tabsSmall ? " tabs-small" : ""}`}>
      {hideMenuButton ? null : topBack ? (
        <button className="menu-btn" onClick={topBack} aria-label="Back">
          ‹
        </button>
      ) : (
        <button
          className="menu-btn burger"
          onClick={() => setMenuOpen((open) => !open)}
          aria-label="Menu"
          aria-expanded={menuOpen}
        >
          ☰
        </button>
      )}
      {menuOpen && (
        <button className="menu-scrim" aria-label="Close menu" onClick={() => setMenuOpen(false)} />
      )}
      <aside className={`sidebar${menuOpen ? " open" : ""}`}>
        <div className="brand">
          <div className="brand-mark">こ</div>
          <div>
            <h1>Kofu</h1>
            <p>Mine Japanese from everything</p>
          </div>
        </div>

        <nav>
          {NAV.map((item) => (
            <button
              key={item.key}
              className={section === item.key ? "nav-item active" : "nav-item"}
              onClick={() => { setSection(item.key); setMenuOpen(false); }}
            >
              <span className="nav-icon">{item.icon}</span>
              {item.label}
            </button>
          ))}
          {streaming && (
            // EXPERIMENTAL: opens Netflix in its own Kotoba window.
            <button className="nav-item" onClick={() => openNetflix()} title="Netflix with Kofu's subtitles (opens a window)">
              <span className="nav-icon">▶</span>
              Netflix
            </button>
          )}
        </nav>

      </aside>

      <main className="main">
        {/* iPhone only (hidden by CSS elsewhere): pinned bar naming the section. */}
        <div className="mobile-header">
          {NAV.find((item) => item.key === (section === "search" ? "discover" : section))?.label}
          {/* For a page's buttons in this bar (Mining's ⚙): React fills
              this bar's text, so they go in a spot of their own. */}
          <span className="mobile-header-slot" />
        </div>
        {/* The video search: only in Video (and its results); Manga has
            its own, in the same place. */}
        {(section === "discover" || section === "search") && (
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
        )}

        {/* Float above sheets (the episode list) so they're never hidden. */}
        {(error || notice) && (
          <div className="app-alerts">
            {error && (
              <div className="app-alert banner error" role="alert">
                <span>{error}</span>
                <button className="app-alert-close" onClick={() => setError(null)} aria-label="Dismiss">
                  ✕
                </button>
              </div>
            )}
            {notice && (
              <div className="app-alert banner notice" role="status">
                <span>{notice}</span>
                <button className="app-alert-close" onClick={() => setNotice(null)} aria-label="Dismiss">
                  ✕
                </button>
              </div>
            )}
          </div>
        )}

        {section === "discover" && (
          <>
            {addons.length === 0 ? (
              <section className="placeholder">
                <h2>No catalogs yet</h2>
                <p>
                  Video is driven entirely by add-ons you install yourself. Head to{" "}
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
                        <GlassSelect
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
                        </GlassSelect>
                      </label>
                    ) : (
                      sortSiblings.length > 1 && (
                        // Add-ons like Cinemeta expose each order as its own catalog.
                        <label className="toolbar-field">
                          <span>Sort</span>
                          <GlassSelect
                            className="filter-select"
                            value={activeCatalog ?? ""}
                            onChange={(event) => setActiveCatalog(event.target.value)}
                          >
                            {sortSiblings.map((entry) => (
                              <option key={catalogKey(entry)} value={catalogKey(entry)}>
                                {entry.name}
                              </option>
                            ))}
                          </GlassSelect>
                        </label>
                      )
                    )}

                    {activeCatalogEntry.genres.length > 0 && (
                      <label className="toolbar-field">
                        <span>Show</span>
                        <GlassSelect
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
                        </GlassSelect>
                      </label>
                    )}

                    {activeCatalogEntry.filters.map((menu) => (
                      <label className="toolbar-field" key={menu.name}>
                        <span>{FILTER_LABELS[menu.name] ?? menu.name.charAt(0).toUpperCase() + menu.name.slice(1)}</span>
                        <GlassSelect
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
                        </GlassSelect>
                      </label>
                    ))}
                  </div>
                )}

                  <>
                    {catalogStatus && !metaBusy && metas.length > 0 && (
                      <p className="catalog-building">
                        {catalogStatus.busy && <span className="spinner" aria-hidden="true" />} {catalogStatus.note}
                      </p>
                    )}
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
                          className={`poster${foundByName(meta.id, foundByNameShows) ? " found-by-name" : ""}`}
                          data-seed-id={meta.id}
                          onClick={() => openMeta(meta)}
                          title={meta.name}
                        >
                          <PosterArt name={meta.name} poster={meta.poster} />
                          {hasStreamAddon && !seedRanks[meta.id] && seedsPending.has(meta.id) && (
                            <span className="seed-badge loading" aria-label="Checking seeders" />
                          )}
                          {hasStreamAddon && seedRanks[meta.id] && (() => {
                            const dot = seedDot(seedRanks[meta.id]);
                            return (
                              <span className={`seed-badge ${dot.level}`} title={dot.title}>
                                <span className="seed-dot" aria-hidden="true" />
                                {dot.text}
                              </span>
                            );
                          })()}

                          <div className="poster-meta">
                            <strong>{meta.name}</strong>
                            <span>{meta.releaseInfo ?? meta.type}</span>
                          </div>
                        </button>
                      ))}

                      {!metaBusy && metas.length === 0 && catalogBuilding && (
                        <div className="empty">
                          <div className="empty-mark">
                            <div className="spinner" role="status" aria-label="Building" />
                          </div>
                          <h3>Building the Japanese catalogs</h3>
                          <p>First run only, it takes a few minutes. Shows appear here on their own.</p>
                        </div>
                      )}
                      {!metaBusy && metas.length === 0 && !catalogBuilding && (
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
                  Kofu speaks the Stremio add-on protocol. Catalogs list shows and episodes;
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

                  <p className="addon-url" title={addon.base_url}>{addon.base_url}</p>
                </article>
              ))}
            </section>

            <MangaSources onError={setError} onNotice={setNotice} />
          </>
        )}

        {section === "manga" && <MangaPage onError={setError} onNotice={setNotice} onOpenSettings={() => setSection("settings")} />}
        {/* Kept once opened: the music plays on in other sections. */}
        {musicOpened && (
          <MusicPage
            hidden={section !== "music"}
            onError={setError}
            onShow={() => setSection("music")}
            onBackChange={onMusicBack}
          />
        )}
        {section === "visual-novels" && <VisualNovelsPage onError={setError} onNotice={setNotice} onBackChange={onVisualNovelsBack} />}
        {section === "mining" && <MiningPage onError={setError} onBackChange={onMiningBack} openCard={openCard} />}

        {section === "settings" && <SettingsPage onError={setError} onNotice={setNotice} />}
      </main>

      {/* iPhone (hidden by CSS elsewhere): the sections in a floating glass
          bar at the bottom; More opens the menu (Sources, Settings). */}
      <nav className="tab-bar" aria-label="Sections">
        {TABS.map((item) => {
          const active = (section === "search" ? "discover" : section) === item.key;
          return (
            <button
              key={item.key}
              className={`tab-item${active ? " active" : ""}`}
              aria-current={active ? "page" : undefined}
              onClick={() => {
                setMenuOpen(false);
                // Shrunk to the current tab: a tap just opens the bar again.
                if (tabsSmall) {
                  setTabsSmall(false);
                  return;
                }
                // The tab you're in, tapped again: back to its first page
                // (as iOS does), closing what's open over it.
                if (active) {
                  setSelected(null);
                  if (pack) closePack();
                  document.querySelectorAll<HTMLElement>('[data-swipe-back="slide"]').forEach((back) => back.click());
                }
                setSection(item.key);
              }}
            >
              <span className="tab-icon">{item.icon}</span>
              <span className="tab-label">{item.short}</span>
            </button>
          );
        })}
        <button
          className={`tab-item${section === "sources" || section === "settings" ? " active" : ""}`}
          aria-label="More: Sources, Settings"
          onClick={() => {
            if (tabsSmall) {
              setTabsSmall(false);
              return;
            }
            setMenuOpen((open) => !open);
          }}
        >
          <span className="tab-icon">•••</span>
          <span className="tab-label">More</span>
        </button>
      </nav>

      {pack && sameTab(openedIn, section) && (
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

      {selected && sameTab(openedIn, section) && (
        <div className="sheet-backdrop" onClick={() => setSelected(null)}>
          <div
            className={`sheet${videos.length > 0 ? " wide" : ""}`}
            onClick={(event) => event.stopPropagation()}
          >
            {/* iPhone only (hidden by CSS elsewhere): the show is a full page. */}
            <div className="sheet-topbar">
              <button className="sheet-back" onClick={() => setSelected(null)} aria-label="Back" data-swipe-back="slide">
                ‹
              </button>
              <span>{selected.name}</span>
            </div>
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
                <button className="ghost sheet-close" onClick={() => setSelected(null)}>
                  Close
                </button>
              </div>
            </header>

            {videos.length > 0 ? (
              <div className={`sheet-split${episodePicked ? " picked" : ""}`}>
                <div className="episode-pane">
                  <div className="episode-pane-head">
                    <GlassSelect
                      className="season-select"
                      value={season}
                      onChange={(event) => setSeason(Number(event.target.value))}
                    >
                      {seasons.map((value) => (
                        <option key={value} value={value}>
                          {value === 0 ? "Specials" : `Season ${value}`}
                        </option>
                      ))}
                    </GlassSelect>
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
                    <button
                      className="episodes-back"
                      data-swipe-back
                      onClick={() => {
                        setEpisodePicked(false);
                        // Back where the tapped episode is in the list.
                        requestAnimationFrame(() =>
                          document.querySelector(".episode-row.active")?.scrollIntoView({ block: "center" }),
                        );
                      }}
                    >
                      ‹ Episodes
                    </button>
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
