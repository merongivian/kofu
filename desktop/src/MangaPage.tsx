import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { DictionaryPopup, type Coverage, type LookupResult, type TermGroup } from "./dictionary";
import SubtitleLines from "./overlay/SubtitleLines";
import { hoverOffset, useLookup, type Hover } from "./overlay/useLookup";
import type { Cue } from "./overlay/types";
import MangaBrowse from "./MangaBrowse";
import ProgressRing from "./ProgressRing";
import { AiExplanation, BubbleHead, EMPTY_EXPLANATION, useAiExplain, type Focus } from "./AiExplain";
import { dismissDownload, generateText, onDownloadFinished, onTextFinished, retryDownload, useDownloads, useTextJobs } from "./mangaDownloads";

/** A volume as the library lists it (see `manga_list`). */
type VolumeSummary = {
  id: string;
  title: string;
  series: string;
  page_count: number;
  page: number;
  added: number;
  cover: string | null;
  has_text: boolean;
};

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

/** A volume's text being read (see `manga_read_text`). */

/** The Manga section: the library, and the reader over it. */
export default function MangaPage({ onError, onNotice, onOpenSettings }: Props) {
  const [volumes, setVolumes] = useState<VolumeSummary[] | null>(null);
  const [reading, setReading] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  /** A volume asked to be removed: a second tap removes it. */
  const [removing, setRemoving] = useState<string | null>(null);
  const [tab, setTab] = useState<"library" | "browse">("library");
  const downloads = useDownloads();
  const active = downloads.filter((d) => d.status !== "failed").length;
  /** Text reading (OCR) installed: downloads get their text read. */
  const [ocrInstalled, setOcrInstalled] = useState<boolean | null>(null);
  /** Volumes having their text generated (or waiting, or failed), by id. */
  const textJobs = useTextJobs();

  useEffect(() => {
    invoke<{ installed: boolean }>("ocr_status")
      .then((status) => setOcrInstalled(status.installed))
      .catch(() => setOcrInstalled(false));
  }, []);

  const reload = useCallback(async () => {
    try {
      setVolumes(await invoke<VolumeSummary[]>("manga_list"));
    } catch (err) {
      onError(String(err));
    }
  }, [onError]);

  useEffect(() => {
    reload();
  }, [reload]);

  // A download finished: it's a volume now (its card replaces the progress one).
  useEffect(() => onDownloadFinished(() => reload()), [reload]);
  // A volume's text was generated: it has its text now.
  useEffect(() => onTextFinished(() => reload()), [reload]);

  async function importVolumes() {
    // No file-type filter: the iPad's picker greys out types it doesn't know
    // (".mokuro"); the app checks what was picked.
    const picked = await open({ multiple: true, title: "Import manga (.mokuro with its images, or zip/cbz)" });
    const paths = Array.isArray(picked) ? picked : picked ? [picked] : [];
    if (!paths.length) return;
    setImporting(true);
    try {
      const added = await invoke<VolumeSummary[]>("manga_import", { paths });
      onNotice(added.length === 1 ? `Imported ${added[0].title}` : `Imported ${added.length} volumes`);
    } catch (err) {
      onError(String(err));
    } finally {
      setImporting(false);
      reload();
    }
  }

  async function remove(volume: VolumeSummary) {
    if (removing !== volume.id) {
      setRemoving(volume.id);
      window.setTimeout(() => setRemoving((current) => (current === volume.id ? null : current)), 3000);
      return;
    }
    setRemoving(null);
    try {
      await invoke("manga_delete", { id: volume.id });
      onNotice(`Removed ${volume.title}`);
    } catch (err) {
      onError(String(err));
    }
    reload();
  }

  return (
    <>
      <section className="hero compact manga-hero">
        <div>
          <p className="eyebrow">Manga</p>
          <h2>{tab === "library" ? "Your manga" : "Browse sources"}</h2>
          <div className="chip-row manga-tabs" role="tablist">
            <button role="tab" className={`view-chip${tab === "library" ? " on" : ""}`} onClick={() => setTab("library")}>
              Library{active > 0 ? ` · ${active}↓` : ""}
            </button>
            <button role="tab" className={`view-chip${tab === "browse" ? " on" : ""}`} onClick={() => setTab("browse")}>
              Browse
            </button>
          </div>
        </div>
        {tab === "library" && (
          <button className="play" onClick={importVolumes} disabled={importing}>
            {importing ? "Importing…" : "＋ Import file"}
          </button>
        )}
      </section>

      {tab === "browse" && (
        <MangaBrowse onError={onError} onNotice={onNotice} onRead={(id) => setReading(id)} onLibraryChanged={reload} />
      )}

      {ocrInstalled === false && (
        <div className="manga-ocr-hint">
          <span>
            Install <strong>text reading</strong> to get each chapter's text, to tap and look up, when it downloads.
          </span>
          <button className="ghost" onClick={onOpenSettings}>
            Open Settings
          </button>
        </div>
      )}

      {tab === "library" && volumes && volumes.length === 0 && downloads.length === 0 && (
        <div className="empty">
          <div className="empty-mark">本</div>
          <h3>No manga yet</h3>
          <p>
            Import a <code>.cbz</code> or <code>.zip</code> of pages (with its <code>.mokuro</code> file for tap-to-look-up), or
            download chapters from your sources in Browse.
          </p>
        </div>
      )}

      {tab === "library" && volumes && (volumes.length > 0 || downloads.length > 0) && (
        <section className="poster-grid manga-grid">
          {/* Chapters downloading (or waiting, or failed): their cover dimmed,
              progress in the middle; they become volumes when done. */}
          {downloads.map((d) => (
            <div key={d.key} className="manga-card downloading">
              <div className="poster" aria-busy={d.status !== "failed"}>
                <div className="poster-art">
                  {d.manga.cover ? <img src={d.manga.cover} alt="" referrerPolicy="no-referrer" /> : "本"}
                  <div className={`download-overlay${d.status === "failed" ? " failed" : ""}`}>
                    {d.status === "failed" ? (
                      <>
                        <span className="download-failed" title={d.error ?? undefined}>
                          !
                        </span>
                        <button className="ghost" onClick={() => retryDownload(d)}>
                          Retry
                        </button>
                      </>
                    ) : d.status === "queued" ? (
                      <span className="download-label">Queued</span>
                    ) : (
                      <>
                        <ProgressRing done={d.done} total={d.total} size={54} />
                        <span className="download-label">
                          {d.total ? `${d.done} / ${d.total}` : "Starting…"}
                        </span>
                      </>
                    )}
                  </div>
                </div>
                <div className="poster-meta">
                  <strong>{d.name}</strong>
                  <span>{d.manga.title}</span>
                </div>
              </div>
              {d.status === "failed" && (
                <button className="ghost danger manga-remove" onClick={() => dismissDownload(d)}>
                  Remove
                </button>
              )}
            </div>
          ))}
          {volumes.map((volume) => {
            const job = textJobs[volume.id];
            const text = job && job.status !== "failed" ? job : null;
            return (
            <div key={volume.id} className={`manga-card${text ? " downloading" : ""}`}>
              <button className="poster" onClick={() => setReading(volume.id)} title={volume.title}>
                <div className="poster-art">
                  {volume.cover ? <img src={convertFileSrc(volume.cover)} alt="" loading="lazy" /> : "本"}
                  {text && (
                    <div className="download-overlay">
                      {text.status === "queued" ? (
                        <span className="download-label">Waiting to generate text</span>
                      ) : (
                        <>
                          <ProgressRing done={text.done} total={text.total} size={54} />
                          <span className="download-label">
                            {text.total ? `Generating text ${text.done} / ${text.total}` : "Starting…"}
                          </span>
                        </>
                      )}
                    </div>
                  )}
                </div>
                {!volume.has_text && !text && (
                  <span className="seed-badge none" title={job?.error ?? undefined}>
                    {job?.status === "failed" ? "Text failed" : "No text"}
                  </span>
                )}
                <div className="poster-meta">
                  <strong>{volume.title}</strong>
                  <span>
                    {volume.series ? `${volume.series} · ` : ""}
                    {volume.page > 0 ? `p. ${volume.page + 1} / ${volume.page_count}` : `${volume.page_count} pages`}
                  </span>
                </div>
              </button>
              <div className="manga-card-actions">
                {!volume.has_text && ocrInstalled && !text && (
                  <button className="ghost" onClick={() => generateText(volume.id)}>
                    Generate text
                  </button>
                )}
                <button className="ghost danger manga-remove" onClick={() => remove(volume)}>
                  {removing === volume.id ? "Tap again to remove" : "Remove"}
                </button>
              </div>
            </div>
            );
          })}
        </section>
      )}

      {reading && (
        <MangaReader
          key={reading}
          id={reading}
          onClose={() => {
            setReading(null);
            reload();
          }}
          onError={onError}
          onNotice={onNotice}
        />
      )}
    </>
  );
}

/** The pages shown together: two side by side in landscape (the cover
 * alone), right to left. */
function spreadAt(page: number, count: number, spread: boolean): number[] {
  if (!spread || page === 0) return [page];
  const first = page % 2 === 1 ? page : page - 1;
  return first + 1 < count ? [first, first + 1] : [first];
}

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
  onClose,
  onError,
  onNotice,
}: {
  id: string;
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

  const count = volume?.pages.length ?? 0;
  const spread = box.width > box.height;
  const shown = useMemo(() => (volume ? spreadAt(page, count, spread) : []), [count, page, spread, volume]);

  // Remember the page (a moment after turning, not on every flick).
  useEffect(() => {
    if (!volume) return;
    const timer = window.setTimeout(() => invoke("manga_set_page", { id, page }).catch(() => {}), 600);
    return () => window.clearTimeout(timer);
  }, [id, page, volume]);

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
        else onClose();
      } else if (event.key === "ArrowLeft") go(1); // right to left: left is forward
      else if (event.key === "ArrowRight") go(-1);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [go, hide, hover, onClose]);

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
          className="manga-text-panel"
          lang="ja"
          onPointerDown={(event) => {
            event.stopPropagation();
            // Tapping the panel but not a word: the dictionary goes.
            if (hover && !(event.target as HTMLElement).closest(".sub-char, .dict-popup")) hide();
          }}
          onPointerUp={(event) => event.stopPropagation()}
        >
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

      {hover && (
        <div
          className={`dict-popup${hover.below ? " below" : ""}`}
          style={{ left: hover.left, top: hover.top, maxHeight: hover.maxHeight }}
          onMouseEnter={keepOpen}
          onMouseLeave={scheduleHide}
          onPointerUp={(event) => event.stopPropagation()}
          onWheel={(event) => event.stopPropagation()}
        >
          <DictionaryPopup result={hover.result} coverage={coverage} mined={mined} miningWord={miningWord} onMine={mineWord} />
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
      )}

    </div>

      {/* Floating over the full-screen pages, always there: back to the
          library and the page number. */}
      <button className="manga-float library" onClick={onClose} title="Back to the library (Esc)">
        ‹ Library
      </button>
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
