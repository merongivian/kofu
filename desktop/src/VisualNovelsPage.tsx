import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { PosterArt } from "./PosterArt";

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
};

type VnEntry = VnTitle & { target: string; added: number };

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
 * KiriKiri game's data.xp3? */
type VnCheck = { supported: boolean | null; detail: string; parts?: number | null; encrypted?: boolean };
type CandidateCheck = { loading: boolean; result?: VnCheck; error?: string };

type Props = {
  onError: (message: string | null) => void;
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

/** Visual novels: free KiriKiri games (VNDB's catalog, downloaded from their
 * official page when picked) and the library; plays them with the built-in
 * engine (iPhone and iPad). */
export default function VisualNovelsPage({ onError, onBackChange }: Props) {
  const [tab, setTab] = useState<"browse" | "library">("browse");
  const [catalog, setCatalog] = useState<VnTitle[] | null>(null);
  const [library, setLibrary] = useState<VnEntry[]>([]);
  const [length, setLength] = useState<number | null>(null);
  const [sort, setSort] = useState<Sort>("new");
  const [genre, setGenre] = useState<string | null>(null);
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
  // search).
  const hasExtraSearch = extraSources.length > 0;
  useEffect(() => {
    if (!open || !hasExtraSearch) return;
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
        (genre == null || (genresById[title.id] ?? []).includes(genre)) &&
        (!words || title.title.toLowerCase().includes(words)),
    );
    const sorted = [...list];
    if (tab === "library" && sort === "new") return sorted;
    if (sort === "rating") sorted.sort((a, b) => (b.rating ?? 0) - (a.rating ?? 0));
    else if (sort === "title") sorted.sort((a, b) => a.title.localeCompare(b.title, "ja"));
    else sorted.sort((a, b) => (b.released ?? "").localeCompare(a.released ?? ""));
    return sorted;
  }, [catalog, library, downloading, tab, length, sort, query, genre, genresById]);

  /** Browse ↔ Library: each starts with no filters. */
  const switchTab = (next: "browse" | "library") => {
    if (next === tab) return;
    setTab(next);
    setQuery("");
    setGenre(null);
    setLength(null);
    setSort("new");
  };

  const owned = (id: string) => library.find((entry) => entry.id === id) ?? null;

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
  // Only torrents the check confirmed to hold data.xp3 are shown: a Switch
  // port, another engine's game, an installer… is not listed. An encrypted
  // data.xp3 is listed but cannot be downloaded.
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

  // A game's page: check its torrents before download (four at a time). Each
  // check reads the torrent's file list, and its archives' lists (zip, rar,
  // 7z), for data.xp3. A failed or unreadable check is tried again next time.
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
                                  XP3 ✓ {check.result.detail}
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
                  <p className="muted">Checking torrents for XP3…</p>
                ) : (
                  <p className="muted">
                    {extraNow.errors.length > 0
                      ? `Couldn't search: ${extraNow.errors.join("; ")}`
                      : "No playable torrents found."}
                  </p>
                )}
                {pendingChecks && shownCandidates.length > 0 && <p className="muted">Checking more torrents for XP3…</p>}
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
        <input className="vn-search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Search" />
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
          <select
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
          </select>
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
        <p className="muted">{tab === "library" ? "No games yet." : "Nothing matches."}</p>
      ) : (
        <section className="poster-grid">
          {shown.map((title) => (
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

      {playing && <VnPlayer entry={playing} onClose={() => setPlaying(null)} onError={onError} />}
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

/** The game, sideways and full screen (as visual novel players do). Touch
 * works as a mouse: a tap clicks, touch and hold drags, two fingers are a
 * right click. One faint ⋯ opens: the game's own menu bar (as Kirikiroid2
 * shows it), the keyboard (games that ask for a name) and close. */
function VnPlayer({ onClose, onError }: { entry: VnEntry; onClose: () => void; onError: (m: string | null) => void }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const keyboardRef = useRef<HTMLInputElement>(null);
  const [gameMenu, setGameMenu] = useState<MenuEntry[] | null>(null);
  /** The game has a text field focused (a name to type): the keyboard. */
  const editing = useRef(false);
  const [quitting, setQuitting] = useState(false);
  const size = useRef({ width: 0, height: 0 });
  /** Where the last touch was (game pixels): Back's right click goes there,
   * so it doesn't move the game's pointer onto something. */
  const lastAt = useRef({ x: 2, y: 2 });

  // Sideways and without the status bar while playing (as videos); the rest
  // of the app stays upright.
  useEffect(() => {
    invoke("set_orientation", { mode: "landscape" }).catch(() => {});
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

  /** A screen point in game pixels. */
  const toGame = (clientX: number, clientY: number) => {
    const canvas = canvasRef.current;
    if (!canvas || !size.current.width) return null;
    const box = canvas.getBoundingClientRect();
    return {
      x: Math.round(((clientX - box.left) / box.width) * size.current.width),
      y: Math.round(((clientY - box.top) / box.height) * size.current.height),
    };
  };

  const pointer = (phase: "down" | "move" | "up", at: { x: number; y: number }, button = "left", click = false) => {
    lastAt.current = { x: at.x, y: at.y };
    return invoke("vn_pointer", { phase, x: at.x, y: at.y, button, click }).catch(fail);
  };

  /** Back: a right click, which KiriKiri games mostly treat as cancel / back
   * (as Esc): close a menu or the history, leave settings. */
  const back = () => {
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
  }>({ fingers: new Set(), start: null, pressed: false, right: false, timer: 0 });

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
      t.timer = window.setTimeout(press, HOLD_MS);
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
    const moved = Math.hypot(event.clientX - t.start.clientX, event.clientY - t.start.clientY) > MOVE_PX;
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
    <div className="vn-player land">
      <div className="vn-stage">
        <div className="vn-screen">
          <canvas
            ref={canvasRef}
            onPointerDown={onPointerDown}
            onPointerMove={onPointerMove}
            onPointerUp={onPointerUp}
            onPointerCancel={onPointerUp}
            onContextMenu={(e) => e.preventDefault()}
          />
          <button className="vn-more" onClick={openGameMenu} aria-label="Game menu">
            ⋯
          </button>
          {/* See-through media buttons over the game. */}
          <button className="vn-media vn-media-exit" onClick={() => setQuitting(true)} aria-label="Quit the game">
            <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true">
              <path d="M12 3v8" />
              <path d="M6.6 6.6a8 8 0 1 0 10.8 0" />
            </svg>
          </button>
          <button className="vn-media vn-media-back" onClick={back} aria-label="Back">
            <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="M9 14 4 9l5-5" />
              <path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11" />
            </svg>
          </button>
        </div>
      </div>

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
