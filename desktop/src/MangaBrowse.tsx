import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { chapterName } from "./mangaDownloads";

/** A manga as sources describe it (Aidoku's `Manga`; passed back as is). */
export type SourceManga = {
  key: string;
  title: string;
  cover?: string | null;
  authors?: string[] | null;
  artists?: string[] | null;
  description?: string | null;
  url?: string | null;
  tags?: string[] | null;
  chapters?: SourceChapter[] | null;
  [field: string]: unknown;
};

export type SourceChapter = {
  key: string;
  title?: string | null;
  chapter_number?: number | null;
  volume_number?: number | null;
  date_uploaded?: number | null;
  scanlators?: string[] | null;
  locked: boolean;
  [field: string]: unknown;
};

type InstalledSource = { id: string; name: string; version: number; url: string | null };
type Listing = { id: string; name: string; kind: number };
type PageResult = { entries: SourceManga[]; has_next_page: boolean };

/** A chapter to read: where it's from, and the chapter after it (none:
 * not known yet, looked up when it opens). */
export type ReadTarget = { source: string; manga: SourceManga; chapter: SourceChapter; next?: SourceChapter | null };

/** What's been read of a chapter (see `manga_reading`). */
export type ChapterProgress = {
  source: string;
  manga: SourceManga;
  chapter: SourceChapter;
  next: SourceChapter | null;
  page: number;
  pages: number;
  finished: boolean;
  updated: number;
};

/** How far into a chapter (0–1): the page reached, counting it. */
export const progressShare = (p: { page: number; pages: number; finished: boolean }) =>
  p.finished ? 1 : p.pages > 0 ? Math.min(1, (p.page + 1) / p.pages) : 0;

/** The chapter after `chapter` in the series: the next number up; without
 * numbers, the next one in reading order (lists are newest first or last). */
export function nextChapter(chapters: SourceChapter[], chapter: SourceChapter): SourceChapter | null {
  const open = chapters.filter((c) => !c.locked);
  const number = chapter.chapter_number;
  if (number != null) {
    const later = open.filter((c) => c.chapter_number != null && c.chapter_number > number);
    if (later.length) return later.reduce((a, b) => (b.chapter_number! < a.chapter_number! ? b : a));
  }
  const index = chapters.findIndex((c) => c.key === chapter.key);
  if (index < 0) return null;
  const numbers = chapters.map((c) => c.chapter_number).filter((n): n is number => n != null);
  const newestFirst = numbers.length >= 2 ? numbers[0] > numbers[numbers.length - 1] : true;
  const candidate = chapters[newestFirst ? index - 1 : index + 1];
  return candidate && !candidate.locked && (number == null || candidate.chapter_number == null) ? candidate : null;
}
/** A series on AniList (see `manga_series_info`): extra, by title. */
type SeriesInfo = {
  anilist_id: number;
  title: string;
  score: number | null;
  genres: string[];
  status: string | null;
  volumes: number | null;
  chapters: number | null;
  year: number | null;
  url: string;
};

type Props = {
  onError: (message: string) => void;
  /** Read a chapter (fetched for it, not kept). */
  onRead: (target: ReadTarget) => void;
  /** A search typed in the Manga page's search bar (`n` counts searches,
   * so the same words can be searched again). */
  search: { text: string; n: number };
  /** A manga picked in the search bar's box (any source): its sheet opens. */
  pick: { source: string; manga: SourceManga; n: number } | null;
};

/** Browse and search the installed manga sources; pick a chapter to read. */
export default function MangaBrowse({ onError, onRead, search, pick }: Props) {
  const [sources, setSources] = useState<InstalledSource[] | null>(null);
  const [source, setSource] = useState<string | null>(null);
  const [listings, setListings] = useState<Listing[]>([]);
  const [listing, setListing] = useState<Listing | null>(null);
  const [searched, setSearched] = useState("");
  const [results, setResults] = useState<SourceManga[]>([]);
  const [hasNext, setHasNext] = useState(false);
  const [page, setPage] = useState(1);
  const [busy, setBusy] = useState(false);
  /** The series whose sheet is open, and its source. */
  const [open, setOpen] = useState<{ source: string; manga: SourceManga } | null>(null);
  const request = useRef(0);

  useEffect(() => {
    invoke<InstalledSource[]>("manga_sources_installed")
      .then((found) => {
        setSources(found);
        setSource((current) => current ?? found[0]?.id ?? null);
      })
      .catch((err) => onError(String(err)));
  }, [onError]);

  const load = useCallback(
    async (id: string, q: string, l: Listing | null, p: number) => {
      const mine = ++request.current;
      setBusy(true);
      try {
        const result = await invoke<PageResult>("manga_browse", { id, query: q || null, listing: l, page: p });
        if (mine !== request.current) return;
        setResults((current) => (p === 1 ? result.entries : [...current, ...result.entries]));
        setHasNext(result.has_next_page);
        setPage(p);
      } catch (err) {
        if (mine === request.current) {
          onError(String(err));
          if (p === 1) setResults([]);
          setHasNext(false);
        }
      } finally {
        if (mine === request.current) setBusy(false);
      }
    },
    [onError],
  );

  // A source picked: its listings, then its first listing (or what it
  // shows for an empty search).
  useEffect(() => {
    if (!source) return;
    setResults([]);
    setSearched("");
    setListing(null);
    setListings([]);
    let alive = true;
    invoke<Listing[]>("manga_source_listings", { id: source })
      .then((found) => {
        if (!alive) return;
        setListings(found);
        setListing(found[0] ?? null);
        load(source, "", found[0] ?? null, 1);
      })
      .catch((err) => {
        if (alive) onError(String(err));
      });
    return () => {
      alive = false;
    };
  }, [load, onError, source]);

  // A manga picked in the search bar's box.
  useEffect(() => {
    if (pick) setOpen({ source: pick.source, manga: pick.manga });
  }, [pick]);

  // A search from the page's search bar: in the source shown (empty: back
  // to its listing).
  useEffect(() => {
    if (!source || search.n === 0) return;
    const q = search.text.trim();
    setSearched(q);
    load(source, q, q ? null : listing, 1);
    // Only when a search is made.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [search.n]);

  if (sources && sources.length === 0) {
    return (
      <div className="empty">
        <div className="empty-mark">本</div>
        <h3>No manga sources installed</h3>
        <p>Add a source list and install sources in Sources → Manga sources.</p>
      </div>
    );
  }

  return (
    <div className="manga-browse">
      <div className="chip-row">
        {(sources ?? []).map((s) => (
          <button key={s.id} className={`view-chip${s.id === source ? " on" : ""}`} onClick={() => setSource(s.id)}>
            {s.name}
          </button>
        ))}
      </div>

      {listings.length > 0 && !searched && (
        <div className="chip-row">
          {listings.map((l) => (
            <button
              key={l.id}
              className={`day-chip${listing?.id === l.id ? " on" : ""}`}
              onClick={() => {
                if (!source) return;
                setListing(l);
                load(source, "", l, 1);
              }}
            >
              {l.name}
            </button>
          ))}
        </div>
      )}

      {busy && results.length === 0 && (
        <section className="poster-grid">
          {Array.from({ length: 12 }, (_, i) => (
            <div key={i} className="poster skeleton-poster">
              <span className="skeleton-art" />
              <span className="skeleton-line" />
            </div>
          ))}
        </section>
      )}

      {!busy && results.length === 0 && source && (
        <div className="empty">
          <div className="empty-mark">⌕</div>
          <h3>{searched ? "Nothing found" : "Search this source"}</h3>
          <p>{searched ? "Try another title, in Japanese." : "This source shows nothing until you search."}</p>
        </div>
      )}

      {results.length > 0 && (
        <section className="poster-grid">
          {results.map((manga) => (
            <button key={manga.key} className="poster" onClick={() => source && setOpen({ source, manga })} title={manga.title}>
              <div className="poster-art">
                {manga.cover ? <img src={manga.cover} alt="" loading="lazy" referrerPolicy="no-referrer" /> : "本"}
              </div>
              <div className="poster-meta">
                <strong>{manga.title}</strong>
                <span>{manga.authors?.join(", ") ?? ""}</span>
              </div>
            </button>
          ))}
        </section>
      )}

      {hasNext && source && (
        <div className="manga-more">
          <button className="ghost" disabled={busy} onClick={() => load(source, searched, searched ? null : listing, page + 1)}>
            {busy ? "Loading…" : "Load more"}
          </button>
        </div>
      )}

      {open && (
        <MangaSheet source={open.source} manga={open.manga} onClose={() => setOpen(null)} onError={onError} onRead={onRead} />
      )}
    </div>
  );
}

function MangaSheet({
  source,
  manga,
  onClose,
  onError,
  onRead,
}: {
  source: string;
  manga: SourceManga;
  onClose: () => void;
  onError: (message: string) => void;
  onRead: (target: ReadTarget) => void;
}) {
  const [details, setDetails] = useState<SourceManga | null>(null);
  /** What's been read of this series, by chapter key. */
  const [progress, setProgress] = useState<Map<string, ChapterProgress>>(new Map());
  const [series, setSeries] = useState<SeriesInfo | null>(null);

  useEffect(() => {
    let alive = true;
    invoke<SourceManga>("manga_details", { id: source, manga })
      .then((full) => {
        if (alive) setDetails(full);
      })
      .catch((err) => {
        if (alive) onError(String(err));
      });
    invoke<ChapterProgress[]>("manga_series_progress", { source, manga: manga.key })
      .then((read) => {
        if (alive) setProgress(new Map(read.map((p) => [p.chapter.key, p])));
      })
      .catch(() => {});
    setSeries(null);
    invoke<SeriesInfo | null>("manga_series_info", { title: manga.title })
      .then((info) => {
        if (alive) setSeries(info);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [manga, onError, source]);

  const shown = details ?? manga;
  const chapters = details?.chapters ?? [];

  // The chapters a page at a time: as many rows as fit the sheet (which
  // keeps its size and doesn't scroll).
  const hasThumbs = chapters.some((c) => typeof c.thumbnail === "string" && c.thumbnail);
  const rowHeight = hasThumbs ? CHAPTER_ROW_THUMB : CHAPTER_ROW;
  const listRef = useRef<HTMLDivElement>(null);
  const [perPage, setPerPage] = useState(10);
  const [chapterPage, setChapterPage] = useState(0);
  useLayoutEffect(() => {
    const list = listRef.current;
    if (!list) return;
    const measure = () => setPerPage(Math.max(1, Math.floor((list.clientHeight + CHAPTER_GAP) / (rowHeight + CHAPTER_GAP))));
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(list);
    return () => observer.disconnect();
  }, [rowHeight, details]);
  const pageCount = Math.max(1, Math.ceil(chapters.length / perPage));
  const currentPage = Math.min(chapterPage, pageCount - 1);
  const pageChapters = chapters.slice(currentPage * perPage, currentPage * perPage + perPage);

  const read = (chapter: SourceChapter) => {
    if (chapter.locked) return;
    // The source's details may lack what the listing had (its cover).
    const full = details ? { ...manga, ...details, cover: details.cover ?? manga.cover } : manga;
    onRead({ source, manga: full, chapter, next: details ? nextChapter(chapters, chapter) : undefined });
    onClose();
  };

  // Where to carry on: the chapter read last (unfinished), else the one
  // after it, else the first.
  const last = [...progress.values()].sort((a, b) => b.updated - a.updated)[0];
  const resume = (() => {
    if (!details) return null;
    if (last && !last.finished) {
      const chapter = chapters.find((c) => c.key === last.chapter.key);
      if (chapter) return { chapter, label: `Continue · ${chapterName(chapter)}` };
    }
    if (last) {
      const done = chapters.find((c) => c.key === last.chapter.key);
      const next = done ? nextChapter(chapters, done) : null;
      if (next) return { chapter: next, label: `Up next · ${chapterName(next)}` };
    }
    const first = [...chapters].filter((c) => !c.locked).sort((a, b) => (a.chapter_number ?? 0) - (b.chapter_number ?? 0))[0];
    return first && !last ? { chapter: first, label: `Read · ${chapterName(first)}` } : null;
  })();

  return (
    <div className="sheet-backdrop" onClick={onClose}>
      <div className="sheet manga-sheet" onClick={(event) => event.stopPropagation()}>
        <button className="sheet-close" onClick={onClose} aria-label="Close">
          ✕
        </button>
        {/* iPhone only (hidden by CSS elsewhere): back (the name is just below). */}
        <div className="sheet-topbar">
          <button className="sheet-back" onClick={onClose} aria-label="Back" data-swipe-back="slide">
            ‹
          </button>
        </div>
        <div className="manga-sheet-head">
          {shown.cover && <img className="manga-sheet-cover" src={shown.cover} alt="" referrerPolicy="no-referrer" />}
          <div className="manga-sheet-info">
            <h2>{shown.title}</h2>
            {shown.authors?.length ? <p className="muted">{shown.authors.join(", ")}</p> : null}
            {series && (
              <p className="manga-series-info" title={`From AniList: ${series.title}`}>
                {[
                  series.score != null ? `★ ${series.score}%` : null,
                  series.status,
                  series.volumes != null ? `${series.volumes} vol.` : null,
                  series.chapters != null ? `${series.chapters} ch.` : null,
                  series.year != null ? String(series.year) : null,
                ]
                  .filter(Boolean)
                  .join(" · ")}
                <button className="link" onClick={() => openUrl(series.url)}>
                  AniList ↗
                </button>
              </p>
            )}
            {/* Genres from AniList, else the source's tags. */}
            {(series?.genres.length ? series.genres : shown.tags ?? []).length > 0 && (
              <p className="muted manga-tags">{(series?.genres.length ? series.genres : shown.tags ?? []).slice(0, 8).join(" · ")}</p>
            )}
            {shown.description && <p className="manga-description">{shown.description}</p>}
          </div>
        </div>

        <div className="manga-chapters-head">
          <h3>{details ? `${chapters.length} chapters` : "Loading chapters…"}</h3>
          {resume && (
            <button className="play small" onClick={() => read(resume.chapter)}>
              ▶ {resume.label}
            </button>
          )}
        </div>

        <div className="manga-chapters-area" ref={listRef}>
        <ol className={`manga-chapters${hasThumbs ? " with-thumbs" : ""}`}>
          {pageChapters.map((chapter) => {
            const read_ = progress.get(chapter.key);
            const share = read_ ? progressShare(read_) : 0;
            // Whatever this source tells about the chapter; nothing it doesn't.
            const meta = [
              chapter.date_uploaded ? new Date(chapter.date_uploaded * 1000).toLocaleDateString() : null,
              chapter.scanlators?.length ? chapter.scanlators.join(", ") : null,
              read_ && !read_.finished && read_.pages > 0 ? `p. ${read_.page + 1} / ${read_.pages}` : null,
            ].filter(Boolean);
            return (
              <li
                key={chapter.key}
                className={`${chapter.locked ? "locked" : ""}${read_?.finished ? " finished" : ""}`}
                onClick={() => read(chapter)}
              >
                {typeof chapter.thumbnail === "string" && chapter.thumbnail && (
                  <img className="manga-chapter-thumb" src={chapter.thumbnail} alt="" loading="lazy" referrerPolicy="no-referrer" />
                )}
                <span className="manga-chapter-text">
                  <span className="manga-chapter-name">
                    {chapter.locked && "🔒 "}
                    {chapterName(chapter)}
                  </span>
                  {meta.length > 0 && <span className="manga-chapter-meta">{meta.join(" · ")}</span>}
                  {/* How far it's been read (Netflix-style). */}
                  {read_ && !read_.finished && share > 0 && (
                    <span className="manga-chapter-bar">
                      <span style={{ width: `${share * 100}%` }} />
                    </span>
                  )}
                </span>
                {chapter.locked ? (
                  <span className="muted">Locked</span>
                ) : read_?.finished ? (
                  <span className="manga-chapter-done" title="Read">
                    ✓
                  </span>
                ) : (
                  <button className="ghost" onClick={(event) => {
                    event.stopPropagation();
                    read(chapter);
                  }}>
                    {read_ ? "Continue" : "Read"}
                  </button>
                )}
              </li>
            );
          })}
        </ol>
        </div>

        {pageCount > 1 && (
          <div className="manga-pager">
            <button className="ghost" disabled={currentPage === 0} onClick={() => setChapterPage(currentPage - 1)} aria-label="Previous chapters">
              ‹
            </button>
            <span className="muted">
              {currentPage + 1} / {pageCount}
            </span>
            <button
              className="ghost"
              disabled={currentPage >= pageCount - 1}
              onClick={() => setChapterPage(currentPage + 1)}
              aria-label="More chapters"
            >
              ›
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

/** Chapter row heights (CSS: .manga-chapters li), to fit rows to the sheet. */
const CHAPTER_ROW = 44;
const CHAPTER_ROW_THUMB = 72;
const CHAPTER_GAP = 4;
