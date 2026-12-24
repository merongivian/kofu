import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { PosterArt } from "./PosterArt";
import { DictionaryPopup, type Coverage, type LookupResult, type TermGroup } from "./dictionary";
import SubtitleLines from "./overlay/SubtitleLines";
import { hoverOffset, useLookup } from "./overlay/useLookup";
import type { Cue } from "./overlay/types";
import { playWord } from "./wordAudio";
import { AiExplanation, EMPTY_EXPLANATION, useAiExplain, type Focus } from "./AiExplain";
import { hitTest, screenLines, type Glyph, type ScreenLine } from "./vnText";
import GlassSelect from "./GlassSelect";

/** A game in the catalog (see `jp_tv_core::visual_novels`). */
type VnTitle = {
  id: string;
  title: string;
  cover: string | null;
  description: string | null;
  length: number | null;
  rating: number | null;
  released: string | null;
  /** Its ふりーむ！ download (public catalog games); null for games whose
   * downloads come from other sources (torrents). */
  freem: number | null;
  age: number | null;
  /** The engine it's made with (catalog games; none known for other
   * sources' until downloaded). */
  engine?: Engine | null;
};

type Engine = "kirikiri" | "nscripter" | "tyranoscript";

/** Games added to the list at a time, as it's scrolled. */
const PAGE = 48;

/** Engine names, as the filter and a game's page show them. */
const ENGINES: [Engine | null, string][] = [
  [null, "Any engine"],
  ["kirikiri", "KiriKiri"],
  ["nscripter", "NScripter"],
  ["tyranoscript", "TyranoScript"],
];
const engineName = (engine: Engine | null | undefined) => ENGINES.find(([value]) => value != null && value === engine)?.[1] ?? null;

/** A title written with Japanese (or Chinese) characters. */
const hasJapaneseTitle = (text: string) => /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff]/.test(text);

type VnEntry = VnTitle & { engine: Engine; target: string; added: number };

/** An automatic download search only some builds have (see
 * `vn_extra_sources`): torrents. Empty in the public build (where the user
 * can still paste a link). */
type VnSourceInfo = { id: string; name: string };

/** A game download found by another source: a torrent or a direct link. */
type VnCandidate = {
  source: string;
  id: string;
  title: string;
  site: string;
  size: number | null;
  seeders: number | null;
  url: string;
  /** The VNDB game it is, when known (a text search resolves it). */
  vn_id?: string | null;
  game_title?: string | null;
  /** The release's language(s), when known. */
  language?: string | null;
};

type VnExtraResults = { found: VnCandidate[]; errors: string[] };

/** A torrent check before download (see `vn_check_torrent`): does it hold a
 * KiriKiri, NScripter or TyranoScript game the app can play? */
type VnCheck = { supported: boolean | null; detail: string; parts?: number | null; encrypted?: boolean };
type CandidateCheck = { loading: boolean; result?: VnCheck; error?: string };

type Props = {
  onError: (message: string | null) => void;
  onNotice?: (message: string) => void;
  /** A game's page is open: how to go back to the list (the app's top-left
   * button does it). */
  onBackChange?: (back: (() => void) | null) => void;
};

/** iPhone/iPad: downloads keep the phone awake (silent audio in the background). */
const IS_IOS =
  /iPhone|iPad|iPod/.test(navigator.userAgent) ||
  (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);

const LENGTHS: [number | null, string][] = [
  [null, "Any length"],
  [1, "Very short"],
  [2, "Short"],
  [3, "Medium"],
  [4, "Long"],
  [5, "Very long"],
];

const SORTS = [
  ["new", "Newest"],
  ["rating", "Rating"],
  ["title", "Title"],
] as const;

type Sort = (typeof SORTS)[number][0];

/** Visual novels: free KiriKiri, NScripter and TyranoScript games (VNDB's catalog, downloaded from their
 * official page when picked) and the library; plays them with the built-in
 * engine (iPhone and iPad). */
export default function VisualNovelsPage({ onError, onNotice, onBackChange }: Props) {
  const [tab, setTab] = useState<"browse" | "library">("browse");
  const [catalog, setCatalog] = useState<VnTitle[] | null>(null);
  const [library, setLibrary] = useState<VnEntry[]>([]);
  const [length, setLength] = useState<number | null>(null);
  const [sort, setSort] = useState<Sort>("new");
  const [genre, setGenre] = useState<string | null>(null);
  const [engine, setEngine] = useState<Engine | null>(null);
  /** The genres to pick from, and each game's (VNDB tags), as they load. */
  const [genres, setGenres] = useState<string[]>([]);
  const [genresById, setGenresById] = useState<Record<string, string[]>>({});
  const genresAsked = useRef<Set<string>>(new Set());
  const [query, setQuery] = useState("");
  const [open, setOpen] = useState<VnTitle | null>(null);
  const [progress, setProgress] = useState<Record<string, { received: number; total: number | null }>>({});
  /** Games downloading now: in the library already, with their progress. */
  const [downloading, setDownloading] = useState<Record<string, VnTitle>>({});
  const [playing, setPlaying] = useState<VnEntry | null>(null);
  /** Other sources this build has (none in the public build). */
  const [extraSources, setExtraSources] = useState<VnSourceInfo[]>([]);
  const [extra, setExtra] = useState<Record<string, { loading: boolean; found: VnCandidate[]; errors: string[] }>>({});
  const [link, setLink] = useState("");
  /** Before-download checks of the torrents on a game's page, by candidate. */
  const [checks, setChecks] = useState<Record<string, CandidateCheck>>({});
  const checksStarted = useRef<Set<string>>(new Set());
  /** Torrents found for what's typed in the browse search (builds with a
   * search source only). */
  const [torrentSearch, setTorrentSearch] = useState<{ query: string; loading: boolean; found: VnCandidate[]; errors: string[] } | null>(null);
  /** Visual novel cards (poster, name) found for what's typed in the browse
   * search, also ones not in the loaded catalog (builds with a search source
   * only). Tap one: its page shows the synopsis and the torrent links. */
  const [catalogHits, setCatalogHits] = useState<{ query: string; loading: boolean; found: VnTitle[]; error: string | null } | null>(null);

  // A game's page: the app's top-left button goes back to the list.
  const listScroll = useRef(0);
  const scroller = () => document.querySelector<HTMLElement>(".main");
  const openTitle = (title: VnTitle) => {
    listScroll.current = scroller()?.scrollTop ?? 0;
    setOpen(title);
    requestAnimationFrame(() => scroller()?.scrollTo({ top: 0 }));
  };
  const back = useCallback(() => {
    setOpen(null);
    requestAnimationFrame(() => scroller()?.scrollTo({ top: listScroll.current }));
  }, []);
  useEffect(() => {
    onBackChange?.(open ? back : null);
  }, [open, back, onBackChange]);
  useEffect(() => () => onBackChange?.(null), [onBackChange]);

  const loadLibrary = useCallback(() => {
    invoke<VnEntry[]>("vn_library").then(setLibrary).catch(() => {});
    // Downloads still going (they go on with the app closed, on iPhone).
    invoke<VnTitle[]>("vn_pending")
      .then((pending) => {
        const ids = new Set(pending.map((t) => t.id));
        setDownloading(Object.fromEntries(pending.map((t) => [t.id, t])));
        setProgress((current) => {
          const next: typeof current = {};
          for (const id of ids) next[id] = current[id] ?? { received: 0, total: null };
          return next;
        });
      })
      .catch(() => {});
  }, []);

  // A download finished (maybe while the app was in the background).
  useEffect(() => {
    const stop = listen("vn-library-changed", () => loadLibrary());
    return () => void stop.then((fn) => fn());
  }, [loadLibrary]);

  useEffect(() => {
    loadLibrary();
    invoke<VnTitle[]>("vn_catalog")
      .then(setCatalog)
      .catch((err) => {
        setCatalog([]);
        onError(String(err));
      });
    invoke<VnSourceInfo[]>("vn_extra_sources")
      .then(setExtraSources)
      .catch(() => setExtraSources([]));
  }, [loadLibrary, onError]);

  // Genres of the catalog's and the library's games, asked for once each.
  useEffect(() => {
    const ids = [...(catalog ?? []), ...library]
      .map((title) => title.id)
      .filter((id) => id.startsWith("v") && !genresAsked.current.has(id));
    if (ids.length === 0) return;
    ids.forEach((id) => genresAsked.current.add(id));
    invoke<{ all: string[]; by_id: Record<string, string[]> }>("vn_genres", { ids })
      .then(({ all, by_id }) => {
        setGenres(all);
        setGenresById((current) => ({ ...current, ...by_id }));
      })
      .catch(() => ids.forEach((id) => genresAsked.current.delete(id)));
  }, [catalog, library]);

  // A game's page: look for it on the other sources (when this build has a
  // search), except games with their own download button.
  const hasExtraSearch = extraSources.length > 0;
  useEffect(() => {
    if (!open || !hasExtraSearch || open.freem != null) return;
    let alive = true;
    setExtra((current) => ({ ...current, [open.id]: { loading: true, found: [], errors: [] } }));
    invoke<VnExtraResults>("vn_extra_find", { title: open })
      .then((results) => {
        if (alive) setExtra((current) => ({ ...current, [open.id]: { loading: false, ...results } }));
      })
      .catch((err) => {
        if (alive) setExtra((current) => ({ ...current, [open.id]: { loading: false, found: [], errors: [String(err)] } }));
      });
    return () => {
      alive = false;
    };
  }, [open, hasExtraSearch]);

  // The browse search: search the other sources for what's typed (a short
  // pause after typing, so every letter doesn't send a request).
  useEffect(() => {
    const text = query.trim();
    if (tab !== "browse" || !hasExtraSearch || text.length < 2) {
      setTorrentSearch(null);
      setCatalogHits(null);
      return;
    }
    let alive = true;
    setTorrentSearch({ query: text, loading: true, found: [], errors: [] });
    setCatalogHits({ query: text, loading: true, found: [], error: null });
    const timer = window.setTimeout(() => {
      invoke<VnExtraResults>("vn_extra_search", { query: text })
        .then((results) => {
          if (alive) setTorrentSearch({ query: text, loading: false, ...results });
        })
        .catch((err) => {
          if (alive) setTorrentSearch({ query: text, loading: false, found: [], errors: [String(err)] });
        });
      invoke<VnTitle[]>("vn_extra_catalog_search", { query: text })
        .then((found) => {
          if (alive) setCatalogHits({ query: text, loading: false, found, error: null });
        })
        .catch((err) => {
          if (alive) setCatalogHits({ query: text, loading: false, found: [], error: String(err) });
        });
    }, 450);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [query, tab, hasExtraSearch]);

  useEffect(() => {
    const unlisten = listen<{ id: string; received: number; total: number | null }>("vn-download", (event) => {
      const { id, received, total } = event.payload;
      setProgress((current) => ({ ...current, [id]: { received, total } }));
    });
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, []);

  const shown = useMemo(() => {
    const words = query.trim().toLowerCase();
    // The library: games downloading first, then the downloaded ones.
    const inLibrary: VnTitle[] = [...Object.values(downloading).filter((t) => !library.some((e) => e.id === t.id)), ...library];
    const list = (tab === "browse" ? catalog ?? [] : inLibrary).filter(
      (title) =>
        (length == null || title.length === length) &&
        (engine == null || engineOf(title) === engine) &&
        (genre == null || (genresById[title.id] ?? []).includes(genre)) &&
        (!words || title.title.toLowerCase().includes(words)),
    );
    const sorted = [...list];
    if (tab === "library" && sort === "new") return sorted;
    // Japanese-titled games first, then the best rated.
    if (sort === "rating")
      sorted.sort(
        (a, b) =>
          Number(hasJapaneseTitle(b.title)) - Number(hasJapaneseTitle(a.title)) || (b.rating ?? 0) - (a.rating ?? 0),
      );
    else if (sort === "title") sorted.sort((a, b) => a.title.localeCompare(b.title, "ja"));
    else sorted.sort((a, b) => (b.released ?? "").localeCompare(a.released ?? ""));
    return sorted;
  }, [catalog, library, downloading, tab, length, sort, query, genre, genresById, engine]);

  /** How many of `shown` are on the page: a screenful at first, more as the
   * list nears the bottom (the whole catalog at once made scrolling, and the
   * tab bar's animation, stutter). Back to the start when the list changes. */
  const [limit, setLimit] = useState(PAGE);
  // A new list (other tab, filter, search or order): back to the start. Not
  // on every recompute of `shown` (genres arriving), which would undo paging.
  useEffect(() => setLimit(PAGE), [tab, length, sort, query, genre, engine]);
  const moreRef = useRef<HTMLDivElement>(null);
  // Near the bottom of the list: the next page. Checked on scroll, and after
  // each page (the screen may still not be full).
  useEffect(() => {
    if (limit >= shown.length) return;
    const main = document.querySelector<HTMLElement>(".main");
    if (!main) return;
    const check = () => {
      const more = moreRef.current;
      if (more && more.getBoundingClientRect().top < main.getBoundingClientRect().bottom + 900) {
        main.removeEventListener("scroll", check);
        setLimit((current) => current + PAGE);
      }
    };
    main.addEventListener("scroll", check, { passive: true });
    const first = requestAnimationFrame(check);
    return () => {
      cancelAnimationFrame(first);
      main.removeEventListener("scroll", check);
    };
  }, [limit, shown.length]);

  /** Browse ↔ Library: each starts with no filters. */
  const switchTab = (next: "browse" | "library") => {
    if (next === tab) return;
    setTab(next);
    setQuery("");
    setGenre(null);
    setEngine(null);
    setLength(null);
    setSort("new");
  };

  const owned = (id: string) => library.find((entry) => entry.id === id) ?? null;
  /** A game's engine: found in its files once downloaded, else the catalog's. */
  function engineOf(title: VnTitle): Engine | null {
    return library.find((entry) => entry.id === title.id)?.engine ?? title.engine ?? null;
  }

  /** Run a game download and track its progress/state while it goes. */
  const runDownload = async (title: VnTitle, start: () => Promise<unknown>) => {
    if (
      IS_IOS &&
      !window.confirm(
        "The phone will not turn off while the game downloads and unpacks. Keep the app open until it finishes.",
      )
    ) {
      return;
    }
    setProgress((current) => ({ ...current, [title.id]: { received: 0, total: null } }));
    setDownloading((current) => ({ ...current, [title.id]: title }));
    try {
      await start();
      loadLibrary();
    } catch (err) {
      const message = String(err);
      if (!/cancel/i.test(message)) onError(message);
    } finally {
      setProgress((current) => {
        const next = { ...current };
        delete next[title.id];
        return next;
      });
      setDownloading((current) => {
        const next = { ...current };
        delete next[title.id];
        return next;
      });
    }
  };

  const cancelDownload = (id: string) => {
    invoke("vn_cancel_download", { id }).catch((err) => onError(String(err)));
  };

  const download = (title: VnTitle) => runDownload(title, () => invoke<VnEntry>("vn_download", { title }));

  const downloadExtra = (title: VnTitle, candidate: VnCandidate) =>
    runDownload(title, () => invoke<VnEntry>("vn_extra_download", { title, candidate }));

  const downloadLink = (title: VnTitle, link: string) =>
    runDownload(title, () => invoke<VnEntry>("vn_download_link", { title, link }));

  /** A library title for a torrent search result (its VNDB game when known). */
  const titleFromCandidate = (candidate: VnCandidate): VnTitle => ({
    id: candidate.vn_id ?? `torrent-${candidate.id.slice(0, 12)}`,
    title: candidate.game_title ?? candidate.title,
    cover: null,
    description: null,
    length: null,
    rating: null,
    released: null,
    freem: null,
    age: null,
  });

  const extraNow = open ? extra[open.id] : undefined;
  const foundForCheck = extraNow && !extraNow.loading ? extraNow.found : null;
  // Only torrents the check confirmed to hold KiriKiri, NScripter or TyranoScript game
  // files are shown: a Switch port, another engine's game, an installer… is
  // not listed. An encrypted data.xp3 is listed but cannot be downloaded.
  const shownCandidates = extraNow
    ? extraNow.found.filter((candidate) => {
        const result = checks[`${candidate.source}:${candidate.id}`]?.result;
        return result?.supported === true || result?.encrypted === true;
      })
    : [];
  const pendingChecks = extraNow
    ? extraNow.found.some((candidate) => {
        const check = checks[`${candidate.source}:${candidate.id}`];
        return !check || check.loading;
      })
    : false;
  const checkEngine = open ? engineOf(open) : null;
  const checkingTorrents =
    checkEngine === "nscripter"
      ? "Checking torrents for NScripter scripts (nscript.dat, 0.txt)…"
      : checkEngine === "kirikiri"
        ? "Checking torrents for XP3…"
        : "Checking torrents…";
  const checkingMoreTorrents =
    checkEngine === "nscripter"
      ? "Checking more torrents for NScripter scripts…"
      : checkEngine === "kirikiri"
        ? "Checking more torrents for XP3…"
        : "Checking more torrents…";

  // A game's page: check its torrents before download (four at a time). Each
  // check reads the torrent's file list, and its archives' lists (zip, rar,
  // 7z), for KiriKiri, NScripter or TyranoScript game files. A failed or unreadable check
  // is tried again next time.
  useEffect(() => {
    if (!open || !hasExtraSearch || !foundForCheck || foundForCheck.length === 0) return;
    let alive = true;
    const queue = foundForCheck;
    const runOne = async (candidate: VnCandidate) => {
      const key = `${candidate.source}:${candidate.id}`;
      if (checksStarted.current.has(key)) return;
      checksStarted.current.add(key);
      setChecks((prev) => ({ ...prev, [key]: { loading: true } }));
      try {
        const result = await invoke<VnCheck>("vn_check_torrent", { link: candidate.url });
        if (!alive) {
          checksStarted.current.delete(key);
          return;
        }
        if (result.supported == null) checksStarted.current.delete(key);
        setChecks((prev) => ({ ...prev, [key]: { loading: false, result } }));
      } catch (err) {
        if (!alive) {
          checksStarted.current.delete(key);
          return;
        }
        checksStarted.current.delete(key);
        setChecks((prev) => ({ ...prev, [key]: { loading: false, error: String(err) } }));
      }
    };
    const workers = Math.min(4, queue.length);
    for (let worker = 0; worker < workers; worker += 1) {
      (async () => {
        for (let index = worker; index < queue.length; index += workers) {
          if (!alive) return;
          await runOne(queue[index]);
        }
      })();
    }
    return () => {
      alive = false;
    };
  }, [open, hasExtraSearch, foundForCheck]);

  const remove = async (id: string) => {
    try {
      await invoke("vn_remove", { id });
      loadLibrary();
      setOpen(null);
    } catch (err) {
      onError(String(err));
    }
  };

  const play = async (entry: VnEntry) => {
    try {
      await invoke("vn_play", { id: entry.id });
      setOpen(null);
      setPlaying(entry);
    } catch (err) {
      onError(String(err));
    }
  };

  return (
    <div className="vn-page">
      {open ? (
        <div className="vn-detail">
      <div className="vn-sheet-head">
        <PosterArt name={open.title} poster={open.cover} />
        <div>
          <h2 lang="ja">{open.title}</h2>
          {engineName(engineOf(open)) && <span className="vn-engine-tag">{engineName(engineOf(open))}</span>}
          <p className="muted">
            {[open.released?.slice(0, 4), lengthName(open.length), open.rating ? `★ ${(open.rating / 10).toFixed(1)}` : null]
              .filter(Boolean)
              .join(" · ")}
          </p>
          <div className="vn-actions">
            {owned(open.id) ? (
              <>
                <button className="play" onClick={() => play(owned(open.id)!)}>
                  Play
                </button>
                <button className="ghost" onClick={() => remove(open.id)}>
                  Delete
                </button>
              </>
            ) : progress[open.id] ? (
              <div className="vn-progress-row">
                <div
                  className="vn-progress"
                  role="progressbar"
                  aria-label="Download progress"
                  aria-valuemin={0}
                  aria-valuemax={100}
                  aria-valuenow={fraction(progress[open.id]) != null ? Math.round(fraction(progress[open.id])! * 100) : undefined}
                >
                  <span
                    className={`vn-progress-fill${fraction(progress[open.id]) == null ? " unknown" : ""}`}
                    style={{ width: `${(fraction(progress[open.id]) ?? 1) * 100}%` }}
                  />
                  <span className="vn-progress-label">
                    <DownloadGlyph />
                    {percent(progress[open.id])}
                  </span>
                </div>
                <button className="vn-cancel" onClick={() => cancelDownload(open.id)} aria-label="Cancel download" title="Cancel download">
                  <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
                    <path d="M6 6l12 12M18 6L6 18" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" />
                  </svg>
                </button>
              </div>
            ) : open.freem != null ? (
              <button className="vn-download" onClick={() => download(open)}>
                <DownloadGlyph />
                Download
              </button>
            ) : null}
          </div>
        </div>
      </div>
      {!owned(open.id) && !progress[open.id] && (
        <div className="vn-extra">
          <h3 className="vn-extra-title">Other sources</h3>
          <form
            className="vn-link"
            onSubmit={(event) => {
              event.preventDefault();
              const url = link.trim();
              if (!url) return;
              setLink("");
              downloadLink(open, url);
            }}
          >
            <input value={link} onChange={(event) => setLink(event.target.value)} placeholder="Paste a magnet or zip link" />
            <button type="submit" className="ghost" disabled={!link.trim()}>
              Add
            </button>
          </form>
          {hasExtraSearch &&
            open.freem == null &&
            (extraNow?.loading ? (
              <p className="muted">Looking in {extraSources.map((source) => source.name).join(", ")}…</p>
            ) : extraNow && extraNow.found.length > 0 ? (
              <>
                {shownCandidates.length > 0 ? (
                  <ul className="vn-candidates">
                    {shownCandidates.map((candidate) => {
                      const key = `${candidate.source}:${candidate.id}`;
                      const check = checks[key];
                      const encrypted = check?.result?.encrypted === true;
                      return (
                        <li key={key}>
                          <button
                            className="vn-candidate"
                            disabled={encrypted}
                            onClick={() => {
                              if (!encrypted) downloadExtra(open, candidate);
                            }}
                          >
                            <span className="vn-candidate-title">{candidate.game_title ?? candidate.title}</span>
                            <span className="vn-candidate-meta">
                              {[
                                candidate.game_title && candidate.game_title !== candidate.title ? candidate.title : null,
                                candidate.language,
                                candidate.site,
                                candidate.size ? `${(candidate.size / 1048576).toFixed(0)} MB` : null,
                                candidate.seeders != null ? `↑ ${candidate.seeders}` : null,
                              ]
                                .filter(Boolean)
                                .join(" · ")}
                            </span>
                            {encrypted ? (
                              <span className="vn-check bad">Encrypted XP3 — not supported</span>
                            ) : (
                              check?.result && (
                                <span className="vn-check ok">
                                  Game files ✓ {check.result.detail}
                                  {check.result.parts != null && check.result.parts > 1
                                    ? ` · Multi-part (${check.result.parts} parts, joined automatically)`
                                    : ""}
                                </span>
                              )
                            )}
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                ) : pendingChecks ? (
                  <p className="muted">{checkingTorrents}</p>
                ) : (
                  <p className="muted">
                    {extraNow.errors.length > 0
                      ? `Couldn't search: ${extraNow.errors.join("; ")}`
                      : "No playable torrents found."}
                  </p>
                )}
                {pendingChecks && shownCandidates.length > 0 && <p className="muted">{checkingMoreTorrents}</p>}
              </>
            ) : (
              <p className="muted">
                {extraNow && extraNow.errors.length > 0 ? `Couldn't search: ${extraNow.errors.join("; ")}` : "No torrents found."}
              </p>
            ))}
          {extraNow && extraNow.found.length > 0 && extraNow.errors.length > 0 && (
            <p className="muted">{extraNow.errors.join("; ")}</p>
          )}
        </div>
      )}
      {open.description && (
        <p className="vn-description" lang="ja">
          {open.description}
        </p>
      )}
      <p className="vn-credit muted">
        Data: VNDB{open.freem != null ? " · Download: ふりーむ！" : ""}
      </p>
        </div>
      ) : (
        <>
      <div className="chip-row">
        <button className={`view-chip${tab === "browse" ? " on" : ""}`} onClick={() => switchTab("browse")}>
          Browse
        </button>
        <button className={`view-chip${tab === "library" ? " on" : ""}`} onClick={() => switchTab("library")}>
          Library{library.length + Object.keys(downloading).length ? ` · ${new Set([...library.map((e) => e.id), ...Object.keys(downloading)]).size}` : ""}
        </button>
      </div>
      <div className="vn-filters">
        <input
          className="vn-search"
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder="Search"
          autoCapitalize="off"
          autoCorrect="off"
          spellCheck={false}
          enterKeyHint="search"
        />
        <div className="chip-row sub">
          {ENGINES.map(([value, label]) => (
            <button key={label} className={`day-chip${engine === value ? " on" : ""}`} onClick={() => setEngine(value)}>
              {label}
            </button>
          ))}
        </div>
        <div className="chip-row sub">
          {LENGTHS.map(([value, label]) => (
            <button key={label} className={`day-chip${length === value ? " on" : ""}`} onClick={() => setLength(value)}>
              {label}
            </button>
          ))}
        </div>
        <div className="chip-row sub">
          {SORTS.map(([value, label]) => (
            <button key={value} className={`day-chip${sort === value ? " on" : ""}`} onClick={() => setSort(value)}>
              {label}
            </button>
          ))}
          <GlassSelect
            className={`day-chip vn-genre-select${genre ? " on" : ""}`}
            value={genre ?? ""}
            onChange={(event) => setGenre(event.target.value || null)}
            aria-label="Genre"
          >
            <option value="">All genres</option>
            {genres.map((option) => (
              <option key={option} value={option}>
                {option}
              </option>
            ))}
          </GlassSelect>
        </div>
      </div>

      {tab === "browse" && catalog === null ? (
        <section className="poster-grid" aria-busy="true">
          {Array.from({ length: 12 }, (_, i) => (
            <div key={i} className="poster">
              <div className="poster-art music-shimmer" />
            </div>
          ))}
        </section>
      ) : shown.length === 0 ? (
        <div className="empty empty-list">
            <div className="empty-mark">{tab === "library" ? "語" : "⌕"}</div>
            <h3>{tab === "library" ? "No games" : "Nothing found"}</h3>
          </div>
      ) : (
        <section className="poster-grid vn-grid">
          {shown.slice(0, limit).map((title) => (
            <button key={title.id} className="poster" onClick={() => openTitle(title)} title={title.title}>
              <PosterArt name={title.title} poster={title.cover} />
              <div className="poster-meta">
                <strong lang="ja">{title.title}</strong>
              </div>
              {progress[title.id] && <span className="vn-badge">{percent(progress[title.id])}</span>}
            </button>
          ))}
        </section>
      )}
      {shown.length > limit && <div ref={moreRef} className="vn-load-more" aria-hidden="true" />}

      {tab === "browse" && hasExtraSearch && catalogHits && (
        <section className="vn-catalog-hits">
          <h3 className="vn-extra-title">Visual novels · “{catalogHits.query}”</h3>
          {catalogHits.loading ? (
            <p className="muted">Searching…</p>
          ) : catalogHits.found.length > 0 ? (
            <div className="poster-grid">
              {catalogHits.found.map((title) => (
                <button key={title.id} className="poster" onClick={() => openTitle(title)} title={title.title}>
                  <PosterArt name={title.title} poster={title.cover} />
                  <div className="poster-meta">
                    <strong lang="ja">{title.title}</strong>
                  </div>
                  {progress[title.id] && <span className="vn-badge">{percent(progress[title.id])}</span>}
                </button>
              ))}
            </div>
          ) : catalogHits.error ? (
            <p className="muted">Couldn't search: {catalogHits.error}</p>
          ) : null}
        </section>
      )}

      {tab === "browse" && hasExtraSearch && torrentSearch && !(catalogHits && catalogHits.found.length > 0) && (
        <section className="vn-torrents">
          <h3 className="vn-extra-title">
            From {extraSources.map((source) => source.name).join(", ")} · “{torrentSearch.query}”
          </h3>
          {torrentSearch.loading ? (
            <p className="muted">Searching…</p>
          ) : torrentSearch.found.length > 0 ? (
            <ul className="vn-candidates">
              {torrentSearch.found.map((candidate) => {
                const title = titleFromCandidate(candidate);
                const busy = progress[title.id];
                return (
                  <li key={`${candidate.source}:${candidate.id}`} className="vn-candidate-row">
                    <button className="vn-candidate" disabled={!!busy} onClick={() => downloadExtra(title, candidate)}>
                      <span className="vn-candidate-title">{candidate.game_title ?? candidate.title}</span>
                      <span className="vn-candidate-meta">
                        {[
                          busy ? `Downloading ${percent(busy)}` : null,
                          candidate.game_title && candidate.game_title !== candidate.title ? candidate.title : null,
                          candidate.language,
                          candidate.site,
                          candidate.size ? `${(candidate.size / 1048576).toFixed(0)} MB` : null,
                          candidate.seeders != null ? `↑ ${candidate.seeders}` : null,
                        ]
                          .filter(Boolean)
                          .join(" · ")}
                      </span>
                    </button>
                    {busy && (
                      <button className="ghost" onClick={() => cancelDownload(title.id)}>
                        Cancel
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          ) : (
            <p className="muted">
              {torrentSearch.errors.length > 0 ? `Couldn't search: ${torrentSearch.errors.join("; ")}` : "No torrents found."}
            </p>
          )}
        </section>
      )}

        </>
      )}

      {playing && <VnPlayer entry={playing} onClose={() => setPlaying(null)} onError={onError} onNotice={onNotice} />}
    </div>
  );
}

/** How far a download is (0–1), when its size is known. */
function fraction(p: { received: number; total: number | null }): number | null {
  return p.total ? Math.min(1, p.received / p.total) : null;
}

function DownloadGlyph() {
  return (
    <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
      <path d="M12 4v11m0 0l-4.5-4.5M12 15l4.5-4.5M5 19h14" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

function percent(p: { received: number; total: number | null }): string {
  if (!p.total) return `${(p.received / 1048576).toFixed(1)} MB`;
  return `${Math.floor((p.received / p.total) * 100)}%`;
}

function lengthName(length: number | null): string | null {
  return LENGTHS.find(([value]) => value === length && value != null)?.[1] ?? null;
}

/** An item of the game's own menu bar (see `vn_menu`). */
type MenuEntry = { path: number[]; caption: string; enabled: boolean; group: boolean };

/** A menu label as the game writes it, without its Windows shortcut ("(&S)")
 * or key hint. */
function cleanCaption(caption: string): string {
  return caption.replace(/\(&.\)/g, "").replace(/\t.*$/, "").replace(/\s*(\.\.\.|…)$/, "").trim();
}

/** English for the usual KAG menu items (the game's label stays first). */
const GLOSSES: [RegExp, string][] = [
  [/栞をはさむ|セーブ/, "Save"],
  [/栞をたどる|ロード/, "Load"],
  [/履歴/, "History"],
  [/スキップ/, "Skip"],
  [/自動的に読み進むウェイト/, "Auto speed"],
  [/自動/, "Auto"],
  [/消す/, "Hide text"],
  [/前に戻る/, "Back"],
  [/タイトル/, "Title"],
  [/終了/, "Quit"],
  [/表示速度/, "Text speed"],
  [/一度読んだ/, "Read text"],
  [/文字表示/, "Text"],
  [/システム/, "System"],
];

const gloss = (caption: string) => GLOSSES.find(([pattern]) => pattern.test(caption))?.[1] ?? null;

/** Items that mean nothing on a phone (window size, full screen). */
const offPhone = (caption: string) => /フルスクリーン|ウィンドウ表示|^画面/.test(caption);

/** A finger that stays down this long (or moves) presses and drags, for the
 * game's sliders; a quicker one is a click (as Kirikiroid2 does). */
const HOLD_MS = 150;
const MOVE_PX = 8;
/** On the game's text a finger may wander this far and still pick the
 * word (fingers shift); further, the touch does nothing. */
const TEXT_SLOP_PX = 28;

/** A line read, for the panel's list and the AI's context. */
type ReadLine = { text: string; speaker: string | null };
const UPRIGHT_QUERY = "(orientation: portrait)";

/** Each line's translation under it (remembered on or off). */
const TRANSLATE_KEY = "kofu.vn.translate";
const readOn = (key: string) => {
  try {
    return localStorage.getItem(key) !== "0";
  } catch {
    return true;
  }
};

/** A read line as the dictionary and the AI take it. */
const cueOf = (index: number, line: ReadLine): Cue => ({ start: index, end: index + 1, text: line.text, style: "", positioned: false });

/** A TyranoScript game's address (served by the app: see vn_tyrano.rs);
 * each game a site of its own. */
function gameAddress(id: string): string {
  const site = id.replace(/[^A-Za-z0-9]/g, "").toLowerCase();
  return /Windows|Android/.test(navigator.userAgent) ? `http://vngame.localhost/${site}/index.html` : `vngame://${site}/index.html`;
}

/** What a TyranoScript game's page tells the player (see vn_tyrano.js). */
type FrameMessage =
  | { kofu: "screen"; glyphs: Glyph[]; speaker: string | null }
  | { kofu: "tap"; x: number; y: number }
  | { kofu: "size"; width: number; height: number }
  | { kofu: "picture"; id: number; data: string | null }
  | { kofu: "ended" }
  | { kofu: "log"; text: string };

/** The game, sideways and full screen (as visual novel players do). Touch
 * works as a mouse: a tap clicks, touch and hold drags, two fingers are a
 * right click. One faint ⋯ opens: the game's own menu bar (as Kirikiroid2
 * shows it), the keyboard (games that ask for a name) and close. */
function VnPlayer({
  entry,
  onClose,
  onError,
  onNotice,
}: {
  entry: VnEntry;
  onClose: () => void;
  onError: (m: string | null) => void;
  onNotice?: (m: string) => void;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  /** TyranoScript games are web pages: shown in a frame (touches go to the
   * game itself), not drawn on the canvas. */
  const web = entry.engine === "tyranoscript";
  const frameRef = useRef<HTMLIFrameElement>(null);
  const [gameSize, setGameSize] = useState<{ width: number; height: number } | null>(null);
  /** The game's page is up but the game hasn't started: on phones TyranoScript
   * waits on a black screen for a first tap (it may only start sound then). */
  /** The game's page never answered (it didn't load). */
  const [silent, setSilent] = useState(false);
  const answered = useRef(false);
  /** The element showing the game. */
  const stageElement = (): HTMLElement | null => (web ? frameRef.current : canvasRef.current);
  const toFrame = (message: object) => frameRef.current?.contentWindow?.postMessage(message, "*");
  const keyboardRef = useRef<HTMLInputElement>(null);
  const [gameMenu, setGameMenu] = useState<MenuEntry[] | null>(null);
  /** The game has a text field focused (a name to type): the keyboard. */
  const editing = useRef(false);
  const [quitting, setQuitting] = useState(false);
  const size = useRef({ width: 0, height: 0 });
  /** Where the last touch was (game pixels): Back's right click goes there,
   * so it doesn't move the game's pointer onto something. */
  const lastAt = useRef({ x: 2, y: 2 });

  // ------------------------------------------------- the game's own text --
  // What the game shows (the engine says which characters are where), the
  // lines read so far, and the panel beside the game: the lines, a word
  // looked up (tap it in the game), or the AI's explanation.
  const [screen, setScreen] = useState<ScreenLine[]>([]);
  const screenRef = useRef<ScreenLine[]>([]);
  const [read, setRead] = useState<ReadLine[]>([]);
  const readRef = useRef<ReadLine[]>([]);
  readRef.current = read;
  const [panel, setPanel] = useState(false);
  /** The phone held upright: the game on top, its lines under it (as the
   * video player upright); the game's text isn't tapped for words then. */
  const [upright, setUpright] = useState(() => window.matchMedia(UPRIGHT_QUERY).matches);
  useEffect(() => {
    const query = window.matchMedia(UPRIGHT_QUERY);
    const changed = () => setUpright(query.matches);
    query.addEventListener("change", changed);
    return () => query.removeEventListener("change", changed);
  }, []);
  const uprightRef = useRef(upright);
  uprightRef.current = upright;
  /** The lines show: always upright, beside the game when asked sideways. */
  const showLines = panel || upright;
  const panelRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const [coverage, setCoverage] = useState<Coverage | null>(null);
  const hasDictionaries = coverage === null || coverage.words || coverage.kanji;
  const lookupWord = useCallback((text: string) => invoke<LookupResult>("dictionary_lookup", { text }), []);
  // Positioned against the player, which is always there (the panel may
  // not be yet: a word tapped in the game opens it).
  const playerRef = useRef<HTMLDivElement>(null);
  const { hover, scan, hide } = useLookup({ stage: playerRef, lookup: lookupWord, hasDictionaries });
  const ai = useAiExplain(useCallback((message: string) => onError(message), [onError]));
  /** The line the AI explains (its place in `read`). */
  const [aiFor, setAiFor] = useState<number | null>(null);
  const [mined, setMined] = useState<Set<string>>(new Set());
  const [miningWord, setMiningWord] = useState<string | null>(null);

  // Translations of the lines (machine translation, as for lyrics), by
  // their text: each line once, when it's done appearing.
  const [translate, setTranslate] = useState(() => readOn(TRANSLATE_KEY));
  const [translations, setTranslations] = useState<Record<string, string>>({});
  const [translatedBy, setTranslatedBy] = useState("");
  const [translateError, setTranslateError] = useState<string | null>(null);
  const asked = useRef(new Set<string>());
  useEffect(() => {
    if (!showLines || !translate || translateError) return;
    const timer = window.setTimeout(() => {
      const lines = readRef.current
        .slice(-40)
        .map((l) => l.text)
        .filter((text) => !asked.current.has(text));
      if (!lines.length) return;
      lines.forEach((text) => asked.current.add(text));
      invoke<{ translations: string[]; service: string; language: string }>("manga_translate", { lines })
        .then((result) => {
          setTranslatedBy(`${result.service} · ${result.language}`);
          setTranslations((current) => {
            const next = { ...current };
            lines.forEach((text, i) => (next[text] = result.translations[i] ?? ""));
            return next;
          });
        })
        .catch((err) => {
          lines.forEach((text) => asked.current.delete(text));
          setTranslateError(String(err));
        });
    }, 700);
    return () => window.clearTimeout(timer);
  }, [read, showLines, translate, translateError]);

  const toggleTranslate = () => {
    const on = !translate;
    setTranslate(on);
    setTranslateError(null);
    try {
      localStorage.setItem(TRANSLATE_KEY, on ? "1" : "0");
    } catch {
      // Remembered for this time only.
    }
  };
  const translationOf = (text: string) => (translate ? translations[text] || null : null);

  // The game's place changes (the panel opens): the marked word follows.
  const [, setLayout] = useState(0);
  useEffect(() => {
    const element = stageElement();
    if (!element) return;
    const observer = new ResizeObserver(() => setLayout((n) => n + 1));
    observer.observe(element);
    return () => observer.disconnect();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    invoke<Coverage>("dictionary_coverage")
      .then(setCoverage)
      .catch(() => {});
  }, []);

  /** The text on screen now (from the engine or the game's page). */
  const showScreen = (now: ScreenLine[]) => {
    screenRef.current = now;
    setScreen(now);
    // New lines join the list; one still appearing (letter by letter)
    // grows in place.
    setRead((old) => {
      let next = old;
      for (const line of now) {
        const recent = next.slice(-40);
        if (recent.some((r) => r.text.startsWith(line.text))) continue;
        const last = next[next.length - 1];
        const entry = { text: line.text, speaker: line.speaker };
        next = last && line.text.startsWith(last.text) ? [...next.slice(0, -1), entry] : [...next, entry];
      }
      return next.length > 300 ? next.slice(-300) : next;
    });
  };

  useEffect(() => {
    if (web) return;
    const stop = listen<Glyph[]>("vn-screen", (event) => showScreen(screenLines(event.payload)));
    return () => void stop.then((fn) => fn());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /** A line on screen as read (its place in the list). */
  const readIndexOf = (text: string) => {
    const lines = readRef.current;
    for (let i = lines.length - 1; i >= 0; i--) if (lines[i].text.startsWith(text)) return i;
    return -1;
  };

  /** Look up the word at a character of a line on screen (held finger). */
  const lookUpOnScreen = (lineIndex: number, char: number) => {
    const line = screenRef.current[lineIndex];
    const index = readIndexOf(line?.text ?? "");
    const element = stageElement();
    if (!line || index < 0 || !element) return;
    const entry = readRef.current[index];
    setAiFor(null);
    setPanel(true);
    scan(cueOf(index, entry), 0, entry.text, char, element);
  };
  const lookUpRef = useRef(lookUpOnScreen);
  lookUpRef.current = lookUpOnScreen;

  // A TyranoScript game's page: its text, taps on it, its size, pictures.
  const pictures = useRef(new Map<number, (data: string | null) => void>());
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useEffect(() => {
    if (!web) return;
    const received = (event: MessageEvent) => {
      if (!frameRef.current || event.source !== frameRef.current.contentWindow) return;
      const message = event.data as FrameMessage;
      if (!message || typeof message !== "object") return;
      answered.current = true;
      setSilent(false);
      if (message.kofu === "log") {
        invoke("vn_log", { line: message.text }).catch(() => {});
      } else if (message.kofu === "screen") {
        const lines = screenLines(message.glyphs ?? []);
        // The game's name box: the speaker of its text.
        if (message.speaker && lines.length) lines[0] = { ...lines[0], speaker: message.speaker };
        showScreen(lines);
      } else if (message.kofu === "tap") {
        const hit = hitTest(screenRef.current, message.x, message.y);
        if (hit) lookUpRef.current(hit.line, hit.char);
      } else if (message.kofu === "size") {
        if (message.width > 0 && message.height > 0) setGameSize({ width: message.width, height: message.height });
      } else if (message.kofu === "picture") {
        pictures.current.get(message.id)?.(message.data);
        pictures.current.delete(message.id);
      } else if (message.kofu === "ended") {
        closeRef.current();
      }
    };
    window.addEventListener("message", received);
    // Nothing from the game's page in a while: it didn't load.
    const timer = window.setTimeout(() => {
      if (answered.current) return;
      setSilent(true);
      invoke("vn_log", { line: `no answer from ${gameAddress(entry.id)}` }).catch(() => {});
    }, 8000);
    return () => {
      window.removeEventListener("message", received);
      window.clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Upright, taps on the game's text go to the game (as for the others).
  useEffect(() => {
    if (web) toFrame({ kofu: "lookup", on: !upright });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [upright]);

  /** The game's picture (JPEG data URL) for a mined card. */
  const gamePicture = (): Promise<string | null> => {
    if (!web) return Promise.resolve(canvasRef.current?.toDataURL("image/jpeg", 0.85) ?? null);
    return new Promise((resolve) => {
      const id = Date.now() + Math.random();
      const timer = window.setTimeout(() => {
        pictures.current.delete(id);
        resolve(null);
      }, 5000);
      pictures.current.set(id, (data) => {
        window.clearTimeout(timer);
        resolve(data);
      });
      toFrame({ kofu: "picture", id });
    });
  };

  const closePanel = () => {
    hide();
    setAiFor(null);
    setPanel(false);
  };

  // The list shows the latest line.
  useEffect(() => {
    const list = listRef.current;
    if (list && showLines && !hover && aiFor === null) list.scrollTop = list.scrollHeight;
  }, [read, showLines, hover, aiFor]);

  /** Ask the AI about a read line (a part of it: `focus`): what was read
   * before it is the context, nothing after. */
  const askAi = (index: number, focus: Focus = null) => {
    const line = readRef.current[index];
    if (!line) return;
    const context = readRef.current
      .slice(Math.max(0, index - 30), index + 1)
      .map((l, i, all) => {
        const text = l.speaker ? `${l.speaker}：${l.text}` : l.text;
        return i === all.length - 1 ? `>>> ${text} <<<` : text;
      });
    hide();
    setAiFor(index);
    setPanel(true);
    ai.ask(`vn-${index}`, { kind: "visual_novel", title: entry.title, part: "", text: line.text, context }, focus);
  };

  /** Mine the looked-up word: the line as its sentence, the game's screen
   * as its picture. */
  async function mineWord(group: TermGroup) {
    if (!hover) return;
    const word = hover;
    setMiningWord(`${group.expression}|${group.reading}`);
    try {
      const picture = await gamePicture();
      const outcome = await invoke<{ warnings: string[] }>("vn_mine", {
        title: entry.title,
        line: {
          text: word.cue.text,
          start: 0,
          end: 0,
          time: 0,
          translation: null,
          target: { word: group.expression, reading: group.reading, entry: group, start: hoverOffset(word), length: group.source_len },
        },
        image: picture ? { base64: picture, extension: "jpg" } : null,
      });
      setMined((current) => new Set(current).add(group.expression));
      if (outcome.warnings.length) onError(`Mined with gaps: ${outcome.warnings.join("; ")}`);
      else onNotice?.(`Mined 「${group.expression}」`);
    } catch (err) {
      onError(String(err));
    } finally {
      setMiningWord(null);
    }
  }

  /** The looked-up word marked on the game, when its line is on screen. */
  const litBoxes = (() => {
    if (!hover || !showLines) return [];
    const line = screen.find((l) => hover.cue.text.startsWith(l.text) && l.boxes.length > hover.start);
    return line ? line.boxes.slice(hover.start, hover.start + hover.length) : [];
  })();

  // As the phone is held (upright: the game on top, its lines below), and
  // without the status bar while playing; the rest of the app stays upright.
  useEffect(() => {
    invoke("set_orientation", { mode: "free" }).catch(() => {});
    invoke("set_status_bar_hidden", { hidden: true }).catch(() => {});
    invoke("vn_keyboard_without_tap", { allowed: true }).catch(() => {});
    return () => {
      invoke("vn_keyboard_without_tap", { allowed: false }).catch(() => {});
      invoke("set_orientation", { mode: "portrait" }).catch(() => {});
      invoke("set_status_bar_hidden", { hidden: false }).catch(() => {});
    };
  }, []);

  // The latest picture, fetched whenever it changed.
  useEffect(() => {
    if (web) return;
    let alive = true;
    let serial = 0;
    let busy = false;
    let frame = 0;
    const tick = async () => {
      if (!alive) return;
      if (!busy) {
        busy = true;
        try {
          const buffer = await invoke<ArrayBuffer>("vn_frame", { serial });
          if (buffer.byteLength > 16) {
            const view = new DataView(buffer);
            const width = view.getUint32(0, true);
            const height = view.getUint32(4, true);
            serial = Number(view.getBigUint64(8, true));
            const canvas = canvasRef.current;
            if (canvas && width && height) {
              if (canvas.width !== width || canvas.height !== height) {
                canvas.width = width;
                canvas.height = height;
              }
              size.current = { width, height };
              const pixels = new Uint8ClampedArray(buffer, 16, width * height * 4);
              canvas.getContext("2d")?.putImageData(new ImageData(pixels, width, height), 0, 0);
            }
          }
        } catch {
          // The game may be starting or closing.
        }
        busy = false;
      }
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => {
      alive = false;
      cancelAnimationFrame(frame);
    };
  }, []);

  useEffect(() => {
    // The game quit by itself (its own menu), or an error ended it.
    const stop = listen<string | null>("vn-ended", (event) => {
      if (event.payload) onError(`The game stopped: ${event.payload}`);
      onClose();
    });
    return () => void stop.then((fn) => fn());
  }, [onClose, onError]);

  // The game's text field: focused → the keyboard, with the field's text
  // (kept in step with what the game holds: it may cut it to its length).
  const composing = useRef(false);
  useEffect(() => {
    const stop = listen<{ editing: boolean; text: string }>("vn-edit", (event) => {
      const { editing: now, text } = event.payload;
      editing.current = now;
      const input = keyboardRef.current;
      if (!input) return;
      if (!now) {
        if (document.activeElement === input) input.blur();
        return;
      }
      if (!composing.current && text !== typed.current) {
        typed.current = text;
        input.value = text;
      }
      if (document.activeElement !== input) input.focus();
    });
    return () => void stop.then((fn) => fn());
  }, []);

  const fail = (err: unknown) => onError(String(err));
  const close = () => {
    invoke("vn_stop").catch(() => {});
    onClose();
  };

  /** Where the game's picture is in the canvas element (fitted inside it,
   * centred), in page pixels. */
  const pictureBox = () => {
    if (web) {
      // The game's page: its own coordinates are the frame's.
      const frame = frameRef.current;
      if (!frame) return null;
      const box = frame.getBoundingClientRect();
      return { left: box.left, top: box.top, scale: 1, element: box };
    }
    const canvas = canvasRef.current;
    const { width, height } = size.current;
    if (!canvas || !width) return null;
    const box = canvas.getBoundingClientRect();
    const scale = Math.min(box.width / width, box.height / height);
    const left = box.left + (box.width - width * scale) / 2;
    const top = box.top + (box.height - height * scale) / 2;
    return { left, top, scale, element: box };
  };

  /** A screen point in game pixels. */
  const toGame = (clientX: number, clientY: number) => {
    const picture = pictureBox();
    if (!picture) return null;
    const { width, height } = size.current;
    return {
      x: Math.min(width - 1, Math.max(0, Math.round((clientX - picture.left) / picture.scale))),
      y: Math.min(height - 1, Math.max(0, Math.round((clientY - picture.top) / picture.scale))),
    };
  };

  const pointer = (phase: "down" | "move" | "up", at: { x: number; y: number }, button = "left", click = false) => {
    lastAt.current = { x: at.x, y: at.y };
    return invoke("vn_pointer", { phase, x: at.x, y: at.y, button, click }).catch(fail);
  };

  /** Back: a right click, which KiriKiri games mostly treat as cancel / back
   * (as Esc): close a menu or the history, leave settings. */
  const back = () => {
    if (web) {
      toFrame({ kofu: "back" });
      return;
    }
    const at = lastAt.current;
    pointer("down", at, "right");
    pointer("up", at, "right", true);
  };

  // Touch as a mouse (see HOLD_MS): one finger left, two fingers right.
  const touch = useRef<{
    fingers: Set<number>;
    start: { x: number; y: number; time: number; clientX: number; clientY: number } | null;
    pressed: boolean;
    right: boolean;
    timer: number;
    /** Started on the game's text: the word there is looked up on release
     * (never a click or a drag: the game's text doesn't move the story on). */
    onText: { line: number; char: number } | null;
    /** Slid away from the text: nothing happens on release. */
    cancelled: boolean;
  }>({ fingers: new Set(), start: null, pressed: false, right: false, timer: 0, onText: null, cancelled: false });

  const press = () => {
    const t = touch.current;
    if (t.pressed || t.right || !t.start) return;
    t.pressed = true;
    pointer("down", t.start);
  };

  const onPointerDown = (event: React.PointerEvent<HTMLCanvasElement>) => {
    const t = touch.current;
    const at = toGame(event.clientX, event.clientY);
    if (!at) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    t.fingers.add(event.pointerId);
    if (t.fingers.size === 1) {
      t.start = { ...at, time: Date.now(), clientX: event.clientX, clientY: event.clientY };
      t.pressed = false;
      t.right = false;
      t.cancelled = false;
      // On the game's text: the word is looked up when the finger lifts.
      // Elsewhere holding presses, for sliders.
      t.onText = uprightRef.current ? null : hitTest(screenRef.current, at.x, at.y);
      if (!t.onText) t.timer = window.setTimeout(press, HOLD_MS);
    } else if (t.fingers.size === 2) {
      // A second finger: a right click (the first one's press is let go).
      window.clearTimeout(t.timer);
      if (t.pressed && t.start) pointer("up", t.start);
      t.pressed = false;
      t.right = true;
    }
  };

  const onPointerMove = (event: React.PointerEvent<HTMLCanvasElement>) => {
    const t = touch.current;
    if (t.fingers.size !== 1 || t.right || !t.start) return;
    const distance = Math.hypot(event.clientX - t.start.clientX, event.clientY - t.start.clientY);
    if (t.onText) {
      // Text is never dragged: a shifting finger still picks the word; one
      // slid well away lets go of it without a click.
      if (distance > TEXT_SLOP_PX) t.cancelled = true;
      return;
    }
    const moved = distance > MOVE_PX;
    if (!t.pressed && moved) {
      window.clearTimeout(t.timer);
      press();
    }
    if (t.pressed) {
      const at = toGame(event.clientX, event.clientY);
      if (at) pointer("move", at);
    }
  };

  const onPointerUp = (event: React.PointerEvent<HTMLCanvasElement>) => {
    const t = touch.current;
    if (!t.fingers.delete(event.pointerId)) return;
    if (t.fingers.size > 0) return;
    window.clearTimeout(t.timer);
    const at = toGame(event.clientX, event.clientY) ?? t.start;
    if (!at || !t.start) return;
    if (t.onText && !t.right) {
      // The game's text: its word in the dictionary, no click.
      if (!t.cancelled) lookUpOnScreen(t.onText.line, t.onText.char);
      t.start = null;
      t.onText = null;
      t.cancelled = false;
      return;
    }
    // A tap while the game's field is focused brings the keyboard back (iOS
    // shows it during a tap).
    if (editing.current && !t.pressed && !t.right) keyboardRef.current?.focus();
    if (t.right) {
      pointer("down", t.start, "right");
      pointer("up", t.start, "right", true);
    } else if (t.pressed) {
      pointer("up", at);
    } else {
      pointer("down", t.start);
      pointer("up", t.start, "left", true);
    }
    t.start = null;
    t.pressed = false;
    t.right = false;
    t.onText = null;
  };

  const openGameMenu = async () => {
    try {
      setGameMenu(await invoke<MenuEntry[]>("vn_menu"));
    } catch (err) {
      fail(err);
    }
  };

  const pick = (item: MenuEntry) => {
    setGameMenu(null);
    invoke("vn_menu_click", { path: item.path }).catch(fail);
  };

  // The phone's keyboard, into the game: committed text only (a Japanese
  // keyboard's composing kana go in once chosen).
  const typed = useRef("");
  const sendTyped = (value: string) => {
    const before = typed.current;
    let common = 0;
    while (common < before.length && common < value.length && before[common] === value[common]) common++;
    for (let i = common; i < before.length; i++) invoke("vn_key", { vk: 8 }).catch(fail);
    if (value.length > common) invoke("vn_type", { text: value.slice(common) }).catch(fail);
    typed.current = value;
  };

  // The game's menu bar, as a list: its groups as headings.
  const menuItems = (gameMenu ?? []).filter((item) => !offPhone(cleanCaption(item.caption)));

  return (
    <div className={`vn-player ${upright ? "upright" : "land"}${panel && !upright ? " with-side" : ""}`} ref={playerRef}>
      <div className="vn-stage">
        <div className="vn-screen">
          {web ? (
            <iframe
              ref={frameRef}
              className="vn-frame"
              src={gameAddress(entry.id)}
              title={entry.title}
              allow="autoplay; fullscreen"
              onLoad={() => {
                invoke("vn_log", { line: `frame loaded ${gameAddress(entry.id)}` }).catch(() => {});
                toFrame({ kofu: "lookup", on: !uprightRef.current });
              }}
              style={gameSize ? { aspectRatio: `${gameSize.width} / ${gameSize.height}` } : undefined}
            />
          ) : (
            <canvas
              ref={canvasRef}
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={onPointerUp}
              onPointerCancel={onPointerUp}
              onContextMenu={(e) => e.preventDefault()}
            />
          )}
          {web && silent && (
            <div className="vn-frame-hint" lang="en">
              The game didn't load.
            </div>
          )}
          {litBoxes.length > 0 &&
            (() => {
              const picture = pictureBox();
              if (!picture) return null;
              return litBoxes.map((box, i) => (
                <div
                  key={i}
                  className="vn-lit"
                  style={{
                    left: picture.left - picture.element.left + box.x * picture.scale,
                    top: picture.top - picture.element.top + box.y * picture.scale,
                    width: box.w * picture.scale,
                    height: box.h * picture.scale,
                  }}
                />
              ));
            })()}
          {/* KiriKiri games' menu bar; the others have none (their menu is
              the right click's, or on screen: the back button). */}
          {entry.engine === "kirikiri" && (
            <button className="vn-more" onClick={openGameMenu} aria-label="Game menu">
              ⋯
            </button>
          )}
          {/* See-through media buttons over the game. */}
          <button className="vn-media vn-media-exit" onClick={() => setQuitting(true)} aria-label="Quit the game">
            <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true">
              <path d="M12 3v8" />
              <path d="M6.6 6.6a8 8 0 1 0 10.8 0" />
            </svg>
          </button>
          {/* Shows or hides the lines beside the game. */}
          {!upright && (
          <button
            className={`vn-media vn-media-lines${panel ? " on" : ""}`}
            onClick={() => (panel ? closePanel() : setPanel(true))}
            aria-label={panel ? "Hide the lines" : "Show the lines"}
          >
            <svg viewBox="0 0 24 24" width="21" height="21" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true">
              <path d="M5 7h14" />
              <path d="M5 12h14" />
              <path d="M5 17h9" />
            </svg>
          </button>
          )}
          <button className="vn-media vn-media-back" onClick={back} aria-label="Back">
            <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="M9 14 4 9l5-5" />
              <path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11" />
            </svg>
          </button>
        </div>
      </div>

      {showLines && (
        <div className="vn-side" ref={panelRef} lang="ja">
          {aiFor !== null && read[aiFor] ? (
            <div className="phone-view">
              <div className="phone-view-head">
                <button className="phone-back" onClick={() => setAiFor(null)} lang="en">
                  ‹ Lines
                </button>
              </div>
              <AiExplanation
                className="phone-ai"
                explanation={ai.explanations[`vn-${aiFor}`] ?? EMPTY_EXPLANATION}
                translation={
                  translationOf(read[aiFor].text) ? { text: translationOf(read[aiFor].text) ?? "", by: translatedBy } : undefined
                }
                onClose={() => setAiFor(null)}
                choices={ai.choices}
                onPick={(index) => ai.pick(index, `vn-${aiFor}`)}
                text={read[aiFor].text}
                onAsk={(focus) => askAi(aiFor, focus)}
              />
            </div>
          ) : hover ? (
            <div className="phone-view">
              <div className="phone-view-head">
                <button className="phone-back" onClick={hide} lang="en">
                  ‹ Lines
                </button>
                {!upright && (
                  <button className="vn-side-close" onClick={closePanel} aria-label="Close" lang="en">
                    ✕
                  </button>
                )}
              </div>
              {/* The line stays in sight, the word marked; another word in
                  it can be tapped too. */}
              <div className="phone-sentence">
                {read[hover.cue.start]?.speaker && <div className="vn-speaker">{read[hover.cue.start].speaker}</div>}
                <SubtitleLines cues={[hover.cue]} lit={hover} onScan={scan} tapOnly />
                {translationOf(hover.cue.text) && (
                  <div className="phone-line-translation" lang="en">
                    {translationOf(hover.cue.text)}
                  </div>
                )}
                {ai.ready && hover.result && hover.result.groups.length > 0 && (
                  <button
                    className="phone-chip phone-sentence-ai"
                    lang="en"
                    onClick={() => {
                      const at = hoverOffset(hover);
                      askAi(hover.cue.start, [at, at + hover.length]);
                    }}
                  >
                    ✦ Ask AI
                  </button>
                )}
              </div>
              <div className="phone-dict">
                <DictionaryPopup
                  result={hover.result}
                  coverage={coverage}
                  mined={mined}
                  miningWord={miningWord}
                  onMine={mineWord}
                  onPlay={(group) => playWord(group.expression, group.reading)}
                />
              </div>
            </div>
          ) : (
            <div className="phone-view">
              <div className="phone-view-head">
                <span className="vn-side-title" lang="en">
                  Lines
                </span>
                <span className="vn-side-tools" lang="en">
                  <button className={`phone-chip vn-translate-chip${translate ? " on" : ""}`} onClick={toggleTranslate}>
                    English
                  </button>
                  {!upright && (
                    <button className="vn-side-close" onClick={closePanel} aria-label="Close">
                      ✕
                    </button>
                  )}
                </span>
              </div>
              {translate && translateError && <p className="now-translate-error" lang="en">Translation unavailable: {translateError}</p>}
              {/* As the video's and the song's lines: the newest marked, each
                  with its translation under it. */}
              <div className="phone-subs vn-lines" ref={listRef}>
                {read.length === 0 ? (
                  <p className="vn-lines-empty" lang="en">
                    The game's text shows here as you read. Tap a word in the game, or here, to look it up.
                  </p>
                ) : (
                  read.slice(-80).map((line, i, shown) => {
                    const index = read.length - shown.length + i;
                    const latest = index === read.length - 1;
                    const translation = translationOf(line.text);
                    return (
                      <div key={index} className={`phone-line${latest ? " now" : ""}`}>
                        <div className="phone-line-body">
                          {line.speaker && <div className="vn-speaker">{line.speaker}</div>}
                          <SubtitleLines cues={[cueOf(index, line)]} lit={null} onScan={scan} tapOnly />
                          {translation && (
                            <div className="phone-line-translation" lang="en">
                              {translation}
                            </div>
                          )}
                          {latest && ai.ready && (
                            <div className="phone-line-actions" lang="en">
                              <button className="phone-chip" onClick={() => askAi(index)}>
                                ✦ Ask AI
                              </button>
                            </div>
                          )}
                        </div>
                      </div>
                    );
                  })
                )}
              </div>
            </div>
          )}
        </div>
      )}

      <input
        ref={keyboardRef}
        className="vn-keyboard-input"
        autoCapitalize="off"
        autoCorrect="off"
        enterKeyHint="done"
        onInput={(e) => {
          if (!(e.nativeEvent as InputEvent).isComposing) sendTyped(e.currentTarget.value);
        }}
        onCompositionStart={() => (composing.current = true)}
        onCompositionEnd={(e) => {
          composing.current = false;
          sendTyped(e.currentTarget.value);
        }}
        onKeyDown={(e) => {
          // The keyboard's return key: Enter in the game (confirms the field).
          if (e.key === "Enter" && !composing.current) {
            e.preventDefault();
            invoke("vn_key", { vk: 13 }).catch(fail);
          }
        }}
      />

      {quitting && (
        <div className="vn-menu-backdrop" onClick={() => setQuitting(false)}>
          <div className="vn-menu vn-confirm" onClick={(e) => e.stopPropagation()}>
            <p>
              <strong>Quit the game?</strong>
              <br />
              Progress since your last save will be lost.
            </p>
            <button className="danger" onClick={close}>
              Quit
            </button>
            <button onClick={() => setQuitting(false)}>Keep playing</button>
          </div>
        </div>
      )}

      {gameMenu && (
        <div className="vn-menu-backdrop" onClick={() => setGameMenu(null)}>
          <div className="vn-menu vn-game-menu" onClick={(e) => e.stopPropagation()}>
            {menuItems.length === 0 ? (
              <p className="vn-menu-empty">This game has no menu here.</p>
            ) : (
              menuItems.map((item) => {
                const caption = cleanCaption(item.caption);
                if (caption === "-") return <hr key={item.path.join(".")} />;
                const english = gloss(caption);
                if (item.path.length === 1)
                  return (
                    <div key={item.path.join(".")} className="vn-menu-heading" lang="ja">
                      {caption}
                      {english && <span lang="en"> · {english}</span>}
                    </div>
                  );
                return (
                  <button key={item.path.join(".")} disabled={!item.enabled || item.group} onClick={() => pick(item)} lang="ja">
                    {caption}
                    {english && <span className="vn-gloss" lang="en">{english}</span>}
                  </button>
                );
              })
            )}
          </div>
        </div>
      )}
    </div>
  );
}
