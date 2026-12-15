import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { DictionaryPopup, type Coverage, type LookupResult, type TermGroup } from "./dictionary";
import SubtitleLines from "./overlay/SubtitleLines";
import { hoverOffset, useLookup, type Hover } from "./overlay/useLookup";
import type { Cue } from "./overlay/types";
import MangaSearch from "./MangaSearch";
import MangaBrowse, { nextChapter, progressShare, type ChapterProgress, type ReadTarget, type SourceChapter, type SourceManga } from "./MangaBrowse";
import ProgressRing from "./ProgressRing";
import { playWord } from "./wordAudio";
import { AiExplanation, BubbleHead, EMPTY_EXPLANATION, useAiExplain, type Focus } from "./AiExplain";
import { chapterName } from "./mangaDownloads";

/** A text box on a page: mokuro's block, in the image's pixels. */
type Block = { bbox: [number, number, number, number]; vertical: boolean; font_size: number; lines: string[] };
type Page = { file: string; width: number; height: number; blocks: Block[] };
type OpenVolume = { id: string; title: string; series: string; pages: Page[]; page: number; dir: string };

type Props = {
  onError: (message: string) => void;
  onNotice: (message: string) => void;
  /** Go to Settings (to install text reading). */
  onOpenSettings: () => void;
};

/** A series in Continue reading: its chapter read last, and its picture
 * (that chapter's first page). */
type ContinueItem = ChapterProgress & { picture: string | null };

/** The Manga section (Netflix-style): what's being read, then the sources
 * to browse; a chapter picked is fetched to read, and not kept. */
export default function MangaPage({ onError, onNotice, onOpenSettings }: Props) {
  /** Text reading (OCR) installed: chapters get their text read. */
  const [ocrInstalled, setOcrInstalled] = useState<boolean | null>(null);
  const [reading, setReading] = useState<ReadTarget | null>(null);
  const [continueItems, setContinueItems] = useState<ContinueItem[]>([]);
  /** The manga search bar (where the video search is in Video): a search
   * shown in the page, or a result picked in its box. */
  const [search, setSearch] = useState({ text: "", n: 0 });
  const [pick, setPick] = useState<{ source: string; manga: SourceManga; n: number } | null>(null);

  useEffect(() => {
    invoke<{ installed: boolean }>("ocr_status")
      .then((status) => setOcrInstalled(status.installed))
      .catch(() => setOcrInstalled(false));
  }, []);

  const refreshContinue = useCallback(() => {
    invoke<ContinueItem[]>("manga_continue")
      .then(setContinueItems)
      .catch(() => {});
  }, []);
  useEffect(() => refreshContinue(), [refreshContinue]);

  return (
    <>
      <header className="topbar">
        <MangaSearch
          onOpen={(source, manga) => setPick((current) => ({ source, manga, n: (current?.n ?? 0) + 1 }))}
          onSeeAll={(text) => setSearch((current) => ({ text, n: current.n + 1 }))}
        />
      </header>

      <section className="hero compact manga-hero">
        <div>
          <p className="eyebrow">Manga</p>
          <h2>Read in Japanese</h2>
        </div>
      </section>

      {ocrInstalled === false && (
        <div className="manga-ocr-hint">
          <span>
            Install <strong>text reading</strong> to get each chapter's text, to tap and look up.
          </span>
          <button className="ghost" onClick={onOpenSettings}>
            Open Settings
          </button>
        </div>
      )}

      {continueItems.length > 0 && (
        <section className="continue-reading">
          <h3>Continue reading</h3>
          <div className="continue-cards">
            {continueItems.map((item) => (
              <ContinueCard key={`${item.source}|${item.manga.key}`} item={item} onRead={setReading} />
            ))}
          </div>
        </section>
      )}

      <MangaBrowse onError={onError} onRead={setReading} search={search} pick={pick} />

      {reading && (
        <ChapterSession
          key={`${reading.source}|${reading.manga.key}|${reading.chapter.key}`}
          target={reading}
          ocrInstalled={ocrInstalled !== false}
          onError={onError}
          onNotice={onNotice}
          onNext={setReading}
          onClose={() => {
            setReading(null);
            refreshContinue();
          }}
        />
      )}
    </>
  );
}

/** A series being read: the chapter's first page (finished: the series'
 * cover, and the chapter after it), its name and chapter, how far. */
function ContinueCard({ item, onRead }: { item: ContinueItem; onRead: (target: ReadTarget) => void }) {
  const upNext = item.finished ? item.next : null;
  const caughtUp = item.finished && !item.next;
  const share = upNext ? 0 : progressShare(item);
  const picture = item.finished ? item.manga.cover : item.picture ? convertFileSrc(item.picture) : item.manga.cover;
  const open = () =>
    onRead(
      upNext
        ? { source: item.source, manga: item.manga, chapter: upNext }
        : { source: item.source, manga: item.manga, chapter: item.chapter, next: item.next },
    );
  return (
    <button className="continue-card" onClick={open} title={item.manga.title}>
      <div className="continue-art">
        {picture ? <img src={picture} alt="" loading="lazy" referrerPolicy="no-referrer" /> : <span>本</span>}
        {upNext && <span className="continue-badge">Up next</span>}
        {/* How far (Netflix-style): a bar along the bottom. */}
        {share > 0 && !caughtUp && (
          <span className="continue-bar">
            <span style={{ width: `${share * 100}%` }} />
          </span>
        )}
      </div>
      <div className="continue-meta">
        <strong>{item.manga.title}</strong>
        <span>
          {upNext ? chapterName(upNext) : chapterName(item.chapter)}
          {caughtUp ? " ✓" : !upNext && share > 0 ? ` · ${Math.round(share * 100)}%` : ""}
        </span>
      </div>
    </button>
  );
}


type DownloadEvent = { source: string; manga: string; chapter: string; done: number; total: number; error: string | null; finished: boolean; volume?: string | null };
type TextEvent = { volume: string; done: number; total: number; page?: number | null; error: string | null; finished: boolean };
type TextStep = {
  volume: string;
  step: "models" | "boxes";
  page?: number;
  /** Pages already read before this one, of how many. */
  pages_done?: number;
  pages?: number;
  /** This page's sentences read, of how many. */
  done?: number;
  total?: number;
};

/** The loading screen while the text is read: overall %, and the page and
 * its sentences being read. */
function textStage(step: TextStep | null, text: { done: number; total: number } | null) {
  if (step?.step === "boxes" && step.pages) {
    const pages = step.pages;
    const share = ((step.pages_done ?? 0) + (step.total ? (step.done ?? 0) / step.total : 0)) / pages;
    const percent = Math.min(100, Math.round(share * 100));
    const sentences = step.total ? ` · ${step.done} / ${step.total} sentences` : "";
    return {
      label: `Reading the text · ${percent}%`,
      sub: `Page ${(step.pages_done ?? 0) + 1} of ${pages}${sentences}`,
      done: percent,
      total: 100,
    };
  }
  if (step?.step === "models") return { label: "Getting the text reader ready…", done: 0, total: 0 };
  if (text && text.total > 0) {
    const percent = Math.round((text.done / text.total) * 100);
    return { label: `Reading the text · ${percent}%`, sub: `${text.done} / ${text.total} pages`, done: percent, total: 100 };
  }
  return { label: "Reading the text…", done: 0, total: 0 };
}

/**
 * A chapter picked to read: its pages fetched and all its text read (so
 * turning a page never waits), with progress; then the reader. Closing
 * deletes what was fetched (it's not kept).
 */
function ChapterSession({
  target,
  ocrInstalled,
  onError,
  onNotice,
  onNext,
  onClose,
}: {
  target: ReadTarget;
  ocrInstalled: boolean;
  onError: (message: string) => void;
  onNotice: (message: string) => void;
  onNext: (target: ReadTarget) => void;
  onClose: () => void;
}) {
  const { source, manga, chapter } = target;
  const [volume, setVolume] = useState<string | null>(null);
  const [pages, setPages] = useState<{ done: number; total: number } | null>(null);
  const [text, setText] = useState<{ done: number; total: number } | null>(null);
  const [ready, setReady] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const [next, setNext] = useState<SourceChapter | null | undefined>(target.next);
  const volumeRef = useRef<string | null>(null);
  /** Text pages done, by volume (its events may come before its id is known). */
  const textDone = useRef(new Map<string, { done: number; total: number; finished: boolean }>());
  /** What the text reader is doing for the first page: getting ready, or
   * reading its sentences (how many of how many), by volume. */
  const steps = useRef(new Map<string, TextStep>());
  const [step, setStep] = useState<TextStep | null>(null);
  const closed = useRef(false);

  // The chapter after this one, when it wasn't known (for Next chapter).
  useEffect(() => {
    if (target.next !== undefined) return;
    let alive = true;
    invoke<SourceManga>("manga_details", { id: source, manga })
      .then((full) => {
        if (alive) setNext(nextChapter(full.chapters ?? [], chapter));
      })
      .catch(() => {
        if (alive) setNext(null);
      });
    return () => {
      alive = false;
    };
  }, [chapter, manga, source, target.next]);

  /** Enough text to open (or none to wait for). */
  const check = useCallback(
    (id: string) => {
      const t = textDone.current.get(id);
      if (!ocrInstalled || !t) return;
      setText({ done: t.done, total: t.total });
      // All of it before opening: reading then never waits.
      if (t.finished) setReady(true);
    },
    [ocrInstalled],
  );

  const arrived = useCallback(
    (id: string) => {
      volumeRef.current = id;
      setVolume(id);
      if (!ocrInstalled) setReady(true);
      else {
        setStep(steps.current.get(id) ?? null);
        check(id);
      }
    },
    [check, ocrInstalled],
  );

  useEffect(() => {
    let alive = true;
    const stops = [
      listen<TextStep>("manga-text-step", ({ payload: e }) => {
        steps.current.set(e.volume, e);
        if (e.volume === volumeRef.current) setStep(e);
      }),
      listen<DownloadEvent>("manga-download", ({ payload: e }) => {
        if (e.source !== source || e.manga !== manga.key || e.chapter !== chapter.key) return;
        if (e.finished && e.error) setFailed(e.error);
        else if (e.finished && e.volume) arrived(e.volume);
        else setPages({ done: e.done, total: e.total });
      }),
      listen<TextEvent>("manga-text", ({ payload: e }) => {
        if (e.finished && e.error && e.volume === volumeRef.current) {
          // No text (it failed): read without it.
          setReady(true);
          return;
        }
        textDone.current.set(e.volume, { done: e.done, total: e.total, finished: e.finished });
        if (e.volume === volumeRef.current) check(e.volume);
      }),
    ];
    Promise.all(stops).then(() =>
      invoke<{ volume: string | null; page: number; text: boolean }>("manga_read", { id: source, manga, chapter, next: target.next ?? null })
        .then((start) => {
          if (!alive || !start.volume) return;
          // Here already (kept, or still from before): read now, or once its
          // first page's text is in when it has none yet.
          if (start.text) arrived(start.volume);
          else {
            volumeRef.current = start.volume;
            setVolume(start.volume);
            setReady(true);
          }
        })
        .catch((err) => {
          if (alive) setFailed(String(err));
        }),
    );
    return () => {
      alive = false;
      stops.forEach((stop) => stop.then((unlisten) => unlisten()));
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const close = useCallback(
    async (then?: () => void) => {
      if (closed.current) return;
      closed.current = true;
      await invoke("manga_read_close", { volume: volumeRef.current, source, manga: manga.key, chapter: chapter.key }).catch(() => {});
      (then ?? onClose)();
    },
    [chapter.key, manga.key, onClose, source],
  );

  if (ready && volume) {
    return (
      <MangaReader
        id={volume}
        reading={{ source, manga, chapter }}
        next={next ?? null}
        onNext={(chapterAfter) => close(() => onNext({ source, manga, chapter: chapterAfter }))}
        onClose={() => close()}
        onError={onError}
        onNotice={onNotice}
      />
    );
  }

  // Getting it ready: the series' cover, the chapter, how far.
  const stage = failed
    ? null
    : volume || text
      ? textStage(step, text)
        : pages && pages.total > 0
          ? { label: `Getting the pages · ${pages.done} / ${pages.total}`, done: pages.done, total: pages.total }
          : { label: "Getting the chapter…", done: 0, total: 0 };
  return (
    <div className="chapter-loading">
      {manga.cover && <img className="chapter-loading-art" src={manga.cover} alt="" referrerPolicy="no-referrer" />}
      {/* Top left, like the video's loading screen. */}
      <button className="chapter-loading-close" onClick={() => close()} title="Close" aria-label="Close">
        ✕
      </button>
      <div className="chapter-loading-body">
        <strong>{manga.title}</strong>
        <span>{chapterName(chapter)}</span>
        {stage ? (
          <>
            <div className="chapter-loading-progress">
              <ProgressRing done={stage.done} total={stage.total} size={22} />
              <span>{stage.label}</span>
            </div>
            {"sub" in stage && stage.sub && <span className="chapter-loading-sub">{stage.sub}</span>}
          </>
        ) : (
          <p className="chapter-loading-error">Couldn't get it: {failed}</p>
        )}
        {failed && (
          <button className="ghost" onClick={() => close()}>
            Back
          </button>
        )}
      </div>
    </div>
  );
}

/** The pages shown together: two side by side in landscape (the cover
 * alone), right to left. */
function spreadAt(page: number, count: number, spread: boolean): number[] {
  if (!spread || page === 0) return [page];
  const first = page % 2 === 1 ? page : page - 1;
  return first + 1 < count ? [first, first + 1] : [first];
}

/** An iPhone, upright or on its side. */
const PHONE_READER_QUERY = "(max-width: 600px), (max-height: 500px) and (orientation: landscape)";

/** How far a page can be zoomed in. */
const MAX_ZOOM = 4;
/** Double tap zooms in this far, at the tap. */
const TAP_ZOOM = 2.5;
/** Two taps this close in time (ms) and space (px) are a double tap. */
const DOUBLE_TAP_MS = 280;
const DOUBLE_TAP_PX = 30;

type Zoom = { scale: number; x: number; y: number };
const NO_ZOOM: Zoom = { scale: 1, x: 0, y: 0 };

function MangaReader({
  id,
  reading,
  next,
  onNext,
  onClose,
  onError,
  onNotice,
}: {
  id: string;
  /** Where the chapter is from: its progress is kept (Continue reading). */
  reading?: { source: string; manga: SourceManga; chapter: SourceChapter };
  /** The chapter after it (Next chapter, on its last page). */
  next?: SourceChapter | null;
  onNext?: (chapter: SourceChapter) => void;
  onClose: () => void;
  onError: (message: string) => void;
  onNotice: (message: string) => void;
}) {
  const [volume, setVolume] = useState<OpenVolume | null>(null);
  const [page, setPage] = useState(0);
  /** Image sizes learned on load, for pages mokuro didn't measure. */
  const [sizes, setSizes] = useState<Record<string, [number, number]>>({});
  const [box, setBox] = useState({ width: window.innerWidth, height: window.innerHeight });
  /** The text box tapped (its text shows). */
  const [active, setActive] = useState<string | null>(null);
  const [coverage, setCoverage] = useState<Coverage | null>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const [zoom, setZoom] = useState<Zoom>(NO_ZOOM);
  /** Translations of text boxes (by box key), fetched when Ask AI is first
   * tapped on a page (that page's boxes at once); kept while reading. */
  const [translations, setTranslations] = useState<Record<string, { text: string; by: string }>>({});
  const [translating, setTranslating] = useState(false);
  /** The box whose translation bubble is open. */
  const [bubbleFor, setBubbleFor] = useState<string | null>(null);
  /** AI services added in Settings (with any, Ask AI explains instead of
   * only translating) and the explanations asked for, by box key. */
  const ai = useAiExplain(onError);
  const aiReady = ai.ready;
  const zoomRef = useRef(zoom);
  zoomRef.current = zoom;

  useEffect(() => {
    invoke<OpenVolume>("manga_open", { id })
      .then((opened) => {
        setVolume(opened);
        setPage(opened.page);
      })
      .catch((err) => {
        onError(String(err));
        onClose();
      });
    invoke<Coverage>("dictionary_coverage")
      .then(setCoverage)
      .catch(() => {});
  }, [id, onClose, onError]);



  // The stage's size: pages are fitted to it.
  useLayoutEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const measure = () => setBox({ width: stage.clientWidth, height: stage.clientHeight });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(stage);
    return () => observer.disconnect();
  }, [volume]);

  const hasDictionaries = coverage === null || coverage.words || coverage.kanji;
  const lookupWord = useCallback((text: string) => invoke<LookupResult>("dictionary_lookup", { text }), []);
  const { hover, scan, hide, scheduleHide, keepOpen } = useLookup({ stage: stageRef, lookup: lookupWord, hasDictionaries });
  /** iPhone (either way): the dictionary opens above the whole text, like
   * the AI bubble, not over the word. */
  const [phone, setPhone] = useState(() => window.matchMedia(PHONE_READER_QUERY).matches);
  useEffect(() => {
    const query = window.matchMedia(PHONE_READER_QUERY);
    const update = () => setPhone(query.matches);
    query.addEventListener("change", update);
    return () => query.removeEventListener("change", update);
  }, []);
  /** The text's panel: the room above it (its top, as --room) caps the
   * dictionary and the AI bubble, so they stay clear of the status bar and
   * the camera. */
  const textPanelRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const panel = textPanelRef.current;
    if (!panel) return;
    const update = () => panel.style.setProperty("--room", `${panel.getBoundingClientRect().top}px`);
    update();
    const observer = new ResizeObserver(update);
    observer.observe(panel);
    window.addEventListener("resize", update);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", update);
    };
  }, [active, phone]);

  const count = volume?.pages.length ?? 0;
  const spread = box.width > box.height;
  const shown = useMemo(() => (volume ? spreadAt(page, count, spread) : []), [count, page, spread, volume]);

  // Remember the page (a moment after turning, not on every flick), and
  // how far into the chapter (finished: its last page is showing).
  const lastShown = volume ? spreadAt(page, volume.pages.length, box.width > box.height).slice(-1)[0] : 0;
  const atEnd = !!volume && lastShown >= volume.pages.length - 1;
  const saveProgress = useCallback(async () => {
    if (!volume) return;
    await Promise.all([
      invoke("manga_set_page", { id, page }).catch(() => {}),
      reading
        ? invoke("manga_progress", {
            volume: id,
            source: reading.source,
            manga: reading.manga.key,
            chapter: reading.chapter.key,
            page: lastShown,
            pages: volume.pages.length,
            finished: atEnd,
          }).catch(() => {})
        : null,
    ]);
  }, [atEnd, id, lastShown, page, reading, volume]);
  useEffect(() => {
    if (!volume) return;
    const timer = window.setTimeout(saveProgress, 600);
    return () => window.clearTimeout(timer);
  }, [saveProgress, volume]);
  /** Leaving: where it got to is saved first (not lost to the moment's wait). */
  const leave = useCallback(async () => {
    await saveProgress();
    onClose();
  }, [onClose, saveProgress]);

  // The next pages, ready before they're turned to.
  useEffect(() => {
    if (!volume) return;
    for (let i = page + 1; i <= Math.min(count - 1, page + 3); i++) {
      const img = new Image();
      img.src = convertFileSrc(`${volume.dir}/${volume.pages[i].file}`);
    }
  }, [count, page, volume]);

  const go = useCallback(
    (direction: 1 | -1) => {
      hide();
      setActive(null);
      setBubbleFor(null);
      setZoom(NO_ZOOM);
      setPage((current) => {
        const group = spreadAt(current, count, spread);
        const next = direction === 1 ? group[group.length - 1] + 1 : group[0] - 1;
        if (next < 0 || next >= count) return current;
        return direction === 1 ? next : spreadAt(next, count, spread)[0];
      });
    },
    [count, hide, spread],
  );

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        if (hover) hide();
        else leave();
      } else if (event.key === "ArrowLeft") go(1); // right to left: left is forward
      else if (event.key === "ArrowRight") go(-1);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [go, hide, hover, leave]);

  // Zoom: keep the stage's content inside it (no empty space dragged in).
  const clampZoom = useCallback(
    (z: Zoom): Zoom => {
      const scale = Math.min(MAX_ZOOM, Math.max(1, z.scale));
      if (scale === 1) return NO_ZOOM;
      const minX = box.width - box.width * scale;
      const minY = box.height - box.height * scale;
      return { scale, x: Math.min(0, Math.max(minX, z.x)), y: Math.min(0, Math.max(minY, z.y)) };
    },
    [box.height, box.width],
  );
  /** Zoom to `scale` keeping the stage point (px, py) where it is. */
  const zoomAround = useCallback(
    (scale: number, px: number, py: number, from: Zoom = zoomRef.current) => {
      const cx = (px - from.x) / from.scale;
      const cy = (py - from.y) / from.scale;
      setZoom(clampZoom({ scale, x: px - cx * scale, y: py - cy * scale }));
    },
    [clampZoom],
  );

  // Gestures on the stage: pinch to zoom (and pan while pinching), drag to
  // pan when zoomed, double tap to zoom in at the tap (or back out). A
  // single tap, once it's clear no second one follows: left side forward,
  // right side back (right to left), middle shows or hides the bars; not
  // zoomed, a swipe right turns forward. Taps on a bubble's text look it up
  // (SubtitleLines) and do nothing else here.
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const gesture = useRef<
    | { kind: "pinch"; distance: number; mid: { x: number; y: number }; from: Zoom }
    | { kind: "pan"; start: { x: number; y: number }; from: Zoom; moved: boolean }
    | null
  >(null);
  const press = useRef<{ x: number; y: number; onText: boolean; pinched: boolean } | null>(null);
  const lastTap = useRef<{ at: number; x: number; y: number } | null>(null);
  const tapTimer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(tapTimer.current), []);

  const local = (event: React.PointerEvent) => {
    const rect = stageRef.current?.getBoundingClientRect();
    return { x: event.clientX - (rect?.left ?? 0), y: event.clientY - (rect?.top ?? 0) };
  };
  const pinchState = () => {
    const [a, b] = [...pointers.current.values()];
    return { distance: Math.hypot(a.x - b.x, a.y - b.y) || 1, mid: { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 } };
  };

  const onPointerDown = (event: React.PointerEvent) => {
    if ((event.target as HTMLElement).closest(".dict-popup, .manga-bar")) return;
    const point = local(event);
    pointers.current.set(event.pointerId, point);
    if (pointers.current.size === 2) {
      const { distance, mid } = pinchState();
      gesture.current = { kind: "pinch", distance, mid, from: zoomRef.current };
      if (press.current) press.current.pinched = true;
      window.clearTimeout(tapTimer.current);
      return;
    }
    press.current = { ...point, onText: !!(event.target as HTMLElement).closest(".manga-block"), pinched: false };
    gesture.current = { kind: "pan", start: point, from: zoomRef.current, moved: false };
  };

  const onPointerMove = (event: React.PointerEvent) => {
    if (!pointers.current.has(event.pointerId)) return;
    const point = local(event);
    pointers.current.set(event.pointerId, point);
    const g = gesture.current;
    if (g?.kind === "pinch" && pointers.current.size >= 2) {
      const { distance, mid } = pinchState();
      const scale = g.from.scale * (distance / g.distance);
      // The content point under the first midpoint follows the fingers.
      const cx = (g.mid.x - g.from.x) / g.from.scale;
      const cy = (g.mid.y - g.from.y) / g.from.scale;
      setZoom(clampZoom({ scale, x: mid.x - cx * Math.min(MAX_ZOOM, Math.max(1, scale)), y: mid.y - cy * Math.min(MAX_ZOOM, Math.max(1, scale)) }));
    } else if (g?.kind === "pan") {
      const dx = point.x - g.start.x;
      const dy = point.y - g.start.y;
      if (Math.hypot(dx, dy) > 6) g.moved = true;
      if (g.from.scale > 1 && g.moved) setZoom(clampZoom({ ...g.from, x: g.from.x + dx, y: g.from.y + dy }));
    }
  };

  const onPointerUp = (event: React.PointerEvent) => {
    if (!pointers.current.has(event.pointerId)) return;
    const point = local(event);
    pointers.current.delete(event.pointerId);
    if (pointers.current.size > 0) {
      // One finger of a pinch lifted: carry on panning with the other.
      const [rest] = [...pointers.current.values()];
      gesture.current = { kind: "pan", start: rest, from: zoomRef.current, moved: true };
      return;
    }
    gesture.current = null;
    const start = press.current;
    press.current = null;
    if (!start || start.pinched) return;
    const dx = point.x - start.x;
    const dy = point.y - start.y;
    const zoomed = zoomRef.current.scale > 1;
    // A swipe: turns the page when not zoomed (zoomed, it panned).
    if (Math.hypot(dx, dy) > 10) {
      if (!zoomed && Math.abs(dx) > 50 && Math.abs(dx) > Math.abs(dy)) go(dx > 0 ? 1 : -1);
      return;
    }
    if (start.onText) return; // looked up
    // A double tap: zoom in at the tap, or back out.
    const now = Date.now();
    const last = lastTap.current;
    if (last && now - last.at < DOUBLE_TAP_MS && Math.hypot(point.x - last.x, point.y - last.y) < DOUBLE_TAP_PX) {
      lastTap.current = null;
      window.clearTimeout(tapTimer.current);
      if (zoomed) setZoom(NO_ZOOM);
      else zoomAround(TAP_ZOOM, point.x, point.y, NO_ZOOM);
      return;
    }
    lastTap.current = { at: now, ...point };
    window.clearTimeout(tapTimer.current);
    tapTimer.current = window.setTimeout(() => {
      // A tap outside closes the top layer only: the dictionary, then the
      // AI or translation bubble, then the text panel.
      if (hover) {
        hide();
        return;
      }
      if (bubbleFor) {
        setBubbleFor(null);
        return;
      }
      if (active) {
        setActive(null);
        return;
      }
      // The same zoomed or not: the sides turn the page (zoom resets).
      const x = point.x / (box.width || window.innerWidth);
      if (x < 0.3) go(1);
      else if (x > 0.7) go(-1);
    }, DOUBLE_TAP_MS);
  };

  const onPointerCancel = (event: React.PointerEvent) => {
    pointers.current.delete(event.pointerId);
    if (pointers.current.size === 0) {
      gesture.current = null;
      press.current = null;
    }
  };

  // A trackpad pinch (or Ctrl + wheel) on the Mac: a listener that can
  // stop the browser's own page zoom (React's wheel listeners can't).
  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const onWheel = (event: WheelEvent) => {
      if (!event.ctrlKey) return;
      event.preventDefault();
      const rect = stage.getBoundingClientRect();
      zoomAround(zoomRef.current.scale * Math.exp(-event.deltaY / 100), event.clientX - rect.left, event.clientY - rect.top);
    };
    stage.addEventListener("wheel", onWheel, { passive: false });
    return () => stage.removeEventListener("wheel", onWheel);
  }, [zoomAround, volume]);

  /** The machine translation of the shown pages' boxes (those not done
   * yet), in one request; false when it failed. */
  async function fetchTranslations(quiet: boolean): Promise<boolean> {
    if (!volume) return false;
    const keys: string[] = [];
    const lines: string[] = [];
    for (const pageIndex of shown) {
      volume.pages[pageIndex].blocks.forEach((block, b) => {
        const key = `${pageIndex}-${b}`;
        if (!translations[key]) {
          keys.push(key);
          lines.push(block.lines.join(""));
        }
      });
    }
    if (!keys.length) return true;
    try {
      const result = await invoke<{ translations: string[]; service: string; language: string }>("manga_translate", { lines });
      setTranslations((current) => {
        const next = { ...current };
        keys.forEach((key, i) => {
          next[key] = { text: result.translations[i] ?? "", by: `${result.service} · ${result.language}` };
        });
        return next;
      });
      return true;
    } catch (err) {
      if (!quiet) onError(String(err));
      return false;
    }
  }

  /** Ask the AI services about a box: its explanation streams in. */
  async function explain(key: string, focus: Focus = null) {
    if (!volume) return;
    const [pageIndex, blockIndex] = key.split("-").map(Number);
    const text = volume.pages[pageIndex]?.blocks[blockIndex]?.lines.join("") ?? "";
    // What was read up to it (the two pages before, then this page up to
    // the box), the box marked: nothing after it (no spoilers, and clear
    // which one is asked about).
    const context: string[] = [];
    for (let p = Math.max(0, pageIndex - 2); p <= pageIndex; p++) {
      const blocks = volume.pages[p]?.blocks ?? [];
      blocks.forEach((block, b) => {
        if (p < pageIndex || b < blockIndex) context.push(block.lines.join(""));
        else if (b === blockIndex) context.push(`>>> ${block.lines.join("")} <<<`);
      });
    }
    ai.ask(key, { kind: "manga", title: volume.series, part: volume.title, text, context: context.slice(-60) }, focus);
  }

  /** Words mined from this volume (their Mine buttons show done), and the
   * one being mined. */
  const [mined, setMined] = useState<Set<string>>(new Set());
  const [miningWord, setMiningWord] = useState<string | null>(null);

  /** Mine in the dictionary: a card with the word, the box's text as its
   * sentence, its translation, and a picture of the panel. */
  async function mineWord(group: TermGroup) {
    if (!hover || !active) return;
    const [pageIndex, blockIndex] = active.split("-").map(Number);
    const word = hover;
    setMiningWord(`${group.expression}|${group.reading}`);
    try {
      const text = word.cue.text;
      let translation: string | null = translations[active]?.text ?? null;
      if (!translation) {
        translation = await invoke<{ translations: string[] }>("manga_translate", { lines: [text.replace(/\n/g, "")] })
          .then((result) => result.translations[0] ?? null)
          .catch(() => null);
      }
      const outcome = await invoke<{ warnings: string[] }>("manga_mine", {
        id,
        page: pageIndex,
        block: blockIndex,
        line: {
          text,
          start: 0,
          end: 0,
          time: 0,
          translation,
          // The backend keeps the whole entry: all dictionaries, frequency, pitch, kanji.
          target: { word: group.expression, reading: group.reading, entry: group, start: hoverOffset(word), length: group.source_len },
        },
      });
      setMined((current) => new Set(current).add(group.expression));
      if (outcome.warnings.length) onError(`Mined with gaps: ${outcome.warnings.join("; ")}`);
      else onNotice(`Mined 「${group.expression}」`);
    } catch (err) {
      onError(String(err));
    } finally {
      setMiningWord(null);
    }
  }

  /** "Ask AI about …" in the dictionary: the word's part of the box,
   * explained in the AI bubble. */
  function askAboutWord(word: Hover) {
    if (!active) return;
    // Its place in the box's text (lines joined without breaks).
    const at = [...word.cue.text].slice(0, hoverOffset(word)).filter((c) => c !== "\n").length;
    hide();
    setBubbleFor(active);
    explain(active, [at, at + word.length]);
    fetchTranslations(true);
  }

  async function showTranslation() {
    if (!volume || !active) return;
    hide();
    if (bubbleFor === active) {
      setBubbleFor(null);
      return;
    }
    if (aiReady) {
      // Asked afresh every time.
      setBubbleFor(active);
      explain(active);
      fetchTranslations(true);
      return;
    }
    if (translations[active]) {
      setBubbleFor(active);
      return;
    }
    setTranslating(true);
    const ok = await fetchTranslations(false);
    setTranslating(false);
    if (ok) setBubbleFor(active);
  }

  // The tapped box's text, for the panel.
  const selectedBlock = (() => {
    if (!volume || !active) return null;
    const [pageIndex, blockIndex] = active.split("-").map(Number);
    const block = volume.pages[pageIndex]?.blocks[blockIndex];
    if (!block) return null;
    const cue: Cue = { start: pageIndex * 1000 + blockIndex, end: pageIndex * 1000 + blockIndex + 1, text: block.lines.join("\n"), style: "", positioned: false };
    return { cue };
  })();

  // The dictionary: over the word, or (iPhone) above the text's panel.
  const dictPopup = hover && (
    <div
      className={`dict-popup${phone ? " in-panel" : hover.below ? " below" : ""}`}
      style={phone ? undefined : { left: hover.left, top: hover.top, maxHeight: hover.maxHeight }}
      onMouseEnter={keepOpen}
      onMouseLeave={scheduleHide}
      onPointerUp={(event) => event.stopPropagation()}
      onWheel={(event) => event.stopPropagation()}
    >
      {phone && (
        // iPhone: the page can't be tapped to close it (it's under the
        // panel), so ✕, like the AI bubble's.
        <div className="dict-popup-head">
          <button className="manga-bubble-close" onClick={hide} aria-label="Close">
            ✕
          </button>
        </div>
      )}
      <DictionaryPopup
        result={hover.result}
        coverage={coverage}
        mined={mined}
        miningWord={miningWord}
        onMine={mineWord}
        onPlay={(group) => playWord(group.expression, group.reading)}
      />
      {aiReady && active && hover.result && hover.result.groups.length > 0 && (
        // The looked-up word explained by the AI, in the context of the
        // whole sentence: at the bottom, as in the player (the top right
        // is for Mine buttons).
        <div className="dict-popup-foot">
          <button className="dict-ask-ai" onClick={() => askAboutWord(hover)}>
            ✦ Ask AI
          </button>
        </div>
      )}
    </div>
  );

  if (!volume) return <div className="manga-reader" />;

  // Fit the shown pages side by side into the stage.
  const sizeOf = (p: Page): [number, number] =>
    p.width > 0 && p.height > 0 ? [p.width, p.height] : sizes[p.file] ?? [1000, 1500];
  const ordered = [...shown].reverse(); // right to left: the first page on the right
  const ratios = ordered.map((i) => {
    const [w, h] = sizeOf(volume.pages[i]);
    return w / h;
  });
  const pageHeight = Math.min(box.height, box.width / ratios.reduce((a, b) => a + b, 0));

  // One layout: the pages full screen, with the library button, the page
  // number and a thin progress line over them. Nothing shows or hides.
  return (
    <div className="manga-reader">
    <div
      className={`manga-stage${zoom.scale > 1 ? " zoomed" : ""}`}
      ref={stageRef}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerCancel}
    >
      <div
        className="manga-spread"
        style={{ transform: `translate(${zoom.x}px, ${zoom.y}px) scale(${zoom.scale})`, transformOrigin: "0 0" }}
      >
        {ordered.map((index, n) => {
          const p = volume.pages[index];
          const [w, h] = sizeOf(p);
          return (
            <div key={p.file} className="manga-page" style={{ width: ratios[n] * pageHeight, height: pageHeight }}>
              <img
                src={convertFileSrc(`${volume.dir}/${p.file}`)}
                alt=""
                draggable={false}
                onLoad={(event) => {
                  const img = event.currentTarget;
                  if (!(p.width > 0) && !sizes[p.file]) {
                    setSizes((current) => ({ ...current, [p.file]: [img.naturalWidth, img.naturalHeight] }));
                  }
                }}
              />
              {/* The text boxes: tap one for its text in the panel below
                  (as in mokuro). */}
              {p.blocks.map((block, b) => {
                const key = `${index}-${b}`;
                const [x1, y1, x2, y2] = block.bbox;
                return (
                  <button
                    key={key}
                    className={`manga-block${active === key ? " active" : ""}`}
                    style={{
                      left: `${(x1 / w) * 100}%`,
                      top: `${(y1 / h) * 100}%`,
                      width: `${((x2 - x1) / w) * 100}%`,
                      height: `${((y2 - y1) / h) * 100}%`,
                    }}
                    onClick={() => {
                      hide();
                      setActive(active === key ? null : key);
                    }}
                    aria-label={block.lines.join(" ")}
                  />
                );
              })}
            </div>
          );
        })}
      </div>

      {selectedBlock && (
        <div
          ref={textPanelRef}
          className="manga-text-panel"
          lang="ja"
          onPointerDown={(event) => {
            event.stopPropagation();
            // Tapping the panel but not a word: the dictionary goes.
            if (hover && !(event.target as HTMLElement).closest(".sub-char, .dict-popup")) hide();
          }}
          onPointerUp={(event) => event.stopPropagation()}
        >
          {phone && dictPopup}
          {bubbleFor === active && active && aiReady && (
            <AiExplanation
              explanation={ai.explanations[active] ?? EMPTY_EXPLANATION}
              translation={translations[active]}
              onClose={() => setBubbleFor(null)}
              choices={ai.choices}
              onPick={(index) => ai.pick(index, bubbleFor)}
              text={selectedBlock.cue.text.replace(/\n/g, "")}
              onAsk={(focus) => explain(active, focus)}
            />
          )}
          {bubbleFor === active && active && !aiReady && translations[active] && (
            <div className="manga-translation-bubble" role="status">
              <BubbleHead by={translations[active].by} onClose={() => setBubbleFor(null)} />
              <p>{translations[active].text || "(no translation)"}</p>
            </div>
          )}
          {/* On the left, away from ✕ (on the right). */}
          <button
            className={`ai-round-btn manga-translate-btn${bubbleFor === active ? " on" : ""}`}
            onClick={showTranslation}
            disabled={translating}
            title="Ask AI"
            aria-label="Ask AI"
          >
            {translating ? <ProgressRing done={0} total={0} size={16} /> : "AI"}
          </button>
          <div className="manga-text-lines">
            {/* No dictionary while a bubble (AI or translation) is open: the
                two would cover each other. */}
            <SubtitleLines cues={[selectedBlock.cue]} lit={hover} onScan={bubbleFor === active ? () => {} : scan} />
          </div>
          <button
            className="manga-text-close"
            onClick={() => {
              hide();
              setActive(null);
              setBubbleFor(null);
            }}
            aria-label="Close"
          >
            ✕
          </button>
        </div>
      )}

      {!phone && dictPopup}

    </div>

      {/* Floating over the full-screen pages, always there: back, and the
          page number. */}
      <button className="manga-float library" onClick={leave} title="Back (Esc)">
        ‹ Back
      </button>
      {/* The last page: the next chapter (Netflix's Next episode). */}
      {atEnd && next && onNext && (
        <button
          className="manga-float next-chapter"
          onClick={async () => {
            await saveProgress();
            onNext(next);
          }}
        >
          Next · {chapterName(next)} ›
        </button>
      )}
      <span className="manga-float page-number">
        {shown.map((i) => i + 1).join("–")} / {count}
      </span>
      {/* How far through: a thin line along the bottom edge (an
          indication only), filling from the right like the pages. */}
      {count > 1 && (
        <div className="manga-progress-line" style={{ width: `${((shown[shown.length - 1] + 1) / count) * 100}%` }} />
      )}
    </div>
  );
}
