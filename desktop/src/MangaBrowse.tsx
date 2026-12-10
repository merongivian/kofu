import { useCallback, useEffect, useLayoutEffect, useRef, useState, type FormEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import ProgressRing from "./ProgressRing";
import { downloadKey, onDownloadFinished, retryDownload, startDownload, useDownloads } from "./mangaDownloads";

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
/** A downloaded chapter in the library (see `manga_list`). */
type Downloaded = { id: string; page_count: number; origin?: { source: string; manga: string; chapter: string } | null };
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
  onNotice: (message: string) => void;
  /** Read a library volume. */
  onRead: (volumeId: string) => void;
  /** The library changed (a chapter downloaded). */
  onLibraryChanged: () => void;
};

/** Browse and search the installed manga sources; download chapters. */
export default function MangaBrowse({ onError, onNotice, onRead, onLibraryChanged }: Props) {
  const [sources, setSources] = useState<InstalledSource[] | null>(null);
  const [source, setSource] = useState<string | null>(null);
  const [listings, setListings] = useState<Listing[]>([]);
  const [listing, setListing] = useState<Listing | null>(null);
  const [query, setQuery] = useState("");
  const [searched, setSearched] = useState("");
  const [results, setResults] = useState<SourceManga[]>([]);
  const [hasNext, setHasNext] = useState(false);
  const [page, setPage] = useState(1);
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState<SourceManga | null>(null);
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
    setQuery("");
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

  function search(event: FormEvent) {
    event.preventDefault();
    if (!source) return;
    setSearched(query.trim());
    load(source, query.trim(), query.trim() ? null : listing, 1);
  }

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

      <form className="install-bar manga-search" onSubmit={search}>
        <input
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder="Search this source (タイトル)"
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
        />
        <button type="submit" disabled={!source || busy}>
          Search
        </button>
      </form>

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
            <button key={manga.key} className="poster" onClick={() => setOpen(manga)} title={manga.title}>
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

      {open && source && (
        <MangaSheet
          source={source}
          manga={open}
          onClose={() => setOpen(null)}
          onError={onError}
          onNotice={onNotice}
          onRead={onRead}
          onLibraryChanged={onLibraryChanged}
        />
      )}
    </div>
  );
}

/** A chapter's name: "Vol. 2 · Ch. 10 · title". */
function chapterName(chapter: SourceChapter): string {
  const parts = [];
  if (chapter.volume_number != null) parts.push(`Vol. ${chapter.volume_number}`);
  if (chapter.chapter_number != null) parts.push(`Ch. ${chapter.chapter_number}`);
  if (chapter.title?.trim()) parts.push(chapter.title.trim());
  return parts.join(" · ") || chapter.key;
}

function MangaSheet({
  source,
  manga,
  onClose,
  onError,
  onNotice,
  onRead,
  onLibraryChanged,
}: {
  source: string;
  manga: SourceManga;
  onClose: () => void;
  onError: (message: string) => void;
  onNotice: (message: string) => void;
  onRead: (volumeId: string) => void;
  onLibraryChanged: () => void;
}) {
  const [details, setDetails] = useState<SourceManga | null>(null);
  /** Downloaded chapters (by key): their library volume and page count. */
  const [downloaded, setDownloaded] = useState<Map<string, { id: string; pages: number }>>(new Map());
  const [series, setSeries] = useState<SeriesInfo | null>(null);
  const downloads = useDownloads();

  const refreshDownloaded = useCallback(async () => {
    const volumes = await invoke<Downloaded[]>("manga_list").catch(() => []);
    const mine = new Map<string, { id: string; pages: number }>();
    for (const v of volumes) {
      if (v.origin?.source === source && v.origin.manga === manga.key) mine.set(v.origin.chapter, { id: v.id, pages: v.page_count });
    }
    setDownloaded(mine);
  }, [manga.key, source]);

  useEffect(() => {
    let alive = true;
    invoke<SourceManga>("manga_details", { id: source, manga })
      .then((full) => {
        if (alive) setDetails(full);
      })
      .catch((err) => {
        if (alive) onError(String(err));
      });
    refreshDownloaded();
    setSeries(null);
    invoke<SeriesInfo | null>("manga_series_info", { title: manga.title })
      .then((info) => {
        if (alive) setSeries(info);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [manga, onError, refreshDownloaded, source]);

  // A chapter of this series finished: it's in the library (Read).
  useEffect(
    () =>
      onDownloadFinished((done) => {
        if (done.source === source && done.manga.key === manga.key) refreshDownloaded();
        onLibraryChanged();
      }),
    [manga.key, onLibraryChanged, refreshDownloaded, source],
  );
  const downloadOf = (chapter: SourceChapter) => downloads.find((d) => d.key === downloadKey(source, manga.key, chapter.key));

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

  async function download(list: SourceChapter[]) {
    const wanted = list.filter((c) => !c.locked && !downloaded.has(c.key) && downloadOf(c)?.status !== "downloading");
    if (!wanted.length) return;
    // The library lists them right away, with their progress.
    await startDownload(source, details ?? manga, wanted, chapterName);
    if (wanted.length > 1) onNotice(`Downloading ${wanted.length} chapters`);
  }

  return (
    <div className="sheet-backdrop" onClick={onClose}>
      <div className="sheet manga-sheet" onClick={(event) => event.stopPropagation()}>
        <button className="sheet-close" onClick={onClose} aria-label="Close">
          ✕
        </button>
        <div className="manga-sheet-head">
          {shown.cover && <img className="manga-sheet-cover" src={shown.cover} alt="" referrerPolicy="no-referrer" />}
          <div>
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
          {chapters.some((c) => !c.locked && !downloaded.has(c.key)) && (
            <button className="ghost" onClick={() => download(chapters)}>
              Download all
            </button>
          )}
        </div>

        <div className="manga-chapters-area" ref={listRef}>
        <ol className={`manga-chapters${hasThumbs ? " with-thumbs" : ""}`}>
          {pageChapters.map((chapter) => {
            const volume = downloaded.get(chapter.key);
            const d = downloadOf(chapter);
            // Whatever this source tells about the chapter; nothing it doesn't.
            const meta = [
              chapter.date_uploaded ? new Date(chapter.date_uploaded * 1000).toLocaleDateString() : null,
              chapter.scanlators?.length ? chapter.scanlators.join(", ") : null,
              volume ? `${volume.pages} pages` : null,
            ].filter(Boolean);
            return (
              <li key={chapter.key} className={chapter.locked ? "locked" : ""}>
                {typeof chapter.thumbnail === "string" && chapter.thumbnail && (
                  <img className="manga-chapter-thumb" src={chapter.thumbnail} alt="" loading="lazy" referrerPolicy="no-referrer" />
                )}
                <span className="manga-chapter-text">
                  <span className="manga-chapter-name">
                    {chapter.locked && "🔒 "}
                    {chapterName(chapter)}
                  </span>
                  {meta.length > 0 && <span className="manga-chapter-meta">{meta.join(" · ")}</span>}
                </span>
                {volume ? (
                  <button className="play small" onClick={() => onRead(volume.id)}>
                    Read
                  </button>
                ) : d?.status === "failed" ? (
                  <button className="ghost danger-text" onClick={() => retryDownload(d)} title={d.error ?? undefined}>
                    Retry
                  </button>
                ) : d ? (
                  <span className="manga-chapter-progress">
                    {d.status !== "queued" && <ProgressRing done={d.done} total={d.total} size={18} />}
                    {d.status === "queued"
                      ? "Queued"
                      : d.status === "starting"
                        ? "Starting…"
                        : d.status === "reading"
                          ? `Reading text ${d.done} / ${d.total}`
                          : `Downloading ${d.done} / ${d.total}`}
                  </span>
                ) : chapter.locked ? (
                  <span className="muted">Locked</span>
                ) : (
                  <button className="ghost" onClick={() => download([chapter])}>
                    Download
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
