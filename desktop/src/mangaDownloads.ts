import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { SourceChapter, SourceManga } from "./MangaBrowse";

/** A chapter being downloaded (or waiting, or failed): kept here, outside
 * the pages, so the series sheet, the library and the tab badge all show
 * the same progress, whichever section is open. */
export type Download = {
  key: string;
  source: string;
  manga: SourceManga;
  chapter: SourceChapter;
  /** Its name in the library ("Ch. 3 · title"). */
  name: string;
  /** queued: behind others; starting: getting the page list; downloading:
   * `done` of `total` pages; reading: its text, `done` of `total` pages
   * (text reading installed); failed: `error`. */
  status: "queued" | "starting" | "downloading" | "reading" | "failed";
  done: number;
  total: number;
  error: string | null;
};

type Event = {
  source: string;
  manga: string;
  chapter: string;
  /** "text": reading the downloaded chapter's text. */
  stage?: string;
  done: number;
  total: number;
  error: string | null;
  finished: boolean;
};

export const downloadKey = (source: string, manga: string, chapter: string) => `${source}\u0000${manga}\u0000${chapter}`;

const downloads = new Map<string, Download>();
let snapshot: Download[] = [];
const listeners = new Set<() => void>();
/** Called when a chapter finished downloading (it's in the library now). */
const finishedListeners = new Set<(download: Download) => void>();
let listening = false;

function changed() {
  snapshot = [...downloads.values()];
  listeners.forEach((listener) => listener());
}

function ensureListening() {
  if (listening) return;
  listening = true;
  listen<Event>("manga-download", (event) => {
    const e = event.payload;
    const key = downloadKey(e.source, e.manga, e.chapter);
    const current = downloads.get(key);
    if (!current) return;
    if (e.finished && e.error) {
      downloads.set(key, { ...current, status: "failed", error: e.error });
    } else if (e.finished) {
      downloads.delete(key);
      finishedListeners.forEach((listener) => listener(current));
    } else {
      const status = e.stage === "text" ? "reading" : e.total ? "downloading" : "starting";
      downloads.set(key, { ...current, status, done: e.done, total: e.total, error: null });
    }
    changed();
  });
}

/** Download chapters of a series (one after another): each shows as
 * queued until its turn. */
export async function startDownload(
  source: string,
  manga: SourceManga,
  chapters: SourceChapter[],
  name: (chapter: SourceChapter) => string,
): Promise<void> {
  ensureListening();
  const wanted = chapters.filter((c) => {
    const d = downloads.get(downloadKey(source, manga.key, c.key));
    return !d || d.status === "failed";
  });
  if (!wanted.length) return;
  for (const chapter of wanted) {
    const key = downloadKey(source, manga.key, chapter.key);
    downloads.set(key, { key, source, manga, chapter, name: name(chapter), status: "queued", done: 0, total: 0, error: null });
  }
  changed();
  try {
    await invoke("manga_download", { id: source, manga, chapters: wanted });
  } catch (err) {
    for (const chapter of wanted) {
      const key = downloadKey(source, manga.key, chapter.key);
      const d = downloads.get(key);
      if (d) downloads.set(key, { ...d, status: "failed", error: String(err) });
    }
    changed();
  }
}

/** Try a failed chapter again. */
export function retryDownload(download: Download) {
  startDownload(download.source, download.manga, [download.chapter], () => download.name);
}

/** Forget a failed chapter (its card goes away). */
export function dismissDownload(download: Download) {
  downloads.delete(download.key);
  changed();
}

export function onDownloadFinished(listener: (download: Download) => void): () => void {
  ensureListening();
  finishedListeners.add(listener);
  return () => finishedListeners.delete(listener);
}

function subscribe(listener: () => void) {
  ensureListening();
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Every chapter downloading, waiting or failed. */
export function useDownloads(): Download[] {
  return useSyncExternalStore(subscribe, () => snapshot);
}
