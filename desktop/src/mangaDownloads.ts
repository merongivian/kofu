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
   * `done` of `total` pages; failed: `error`. (Its text is generated after,
   * as a volume: see `useTextJobs`.) */
  status: "queued" | "starting" | "downloading" | "failed";
  done: number;
  total: number;
  error: string | null;
};

type Event = {
  source: string;
  manga: string;
  chapter: string;
  done: number;
  total: number;
  error: string | null;
  finished: boolean;
};

/** A volume's text being generated (or waiting, or failed). */
export type TextJob = {
  status: "queued" | "working" | "failed";
  done: number;
  total: number;
  error: string | null;
};

type TextEvent = { volume: string; queued: boolean; done: number; total: number; error: string | null; finished: boolean };

/** What the app was doing when a screen opens (it carries on after the
 * app restarts): see `manga_jobs`. */
type Snapshot = {
  downloads: { job: { source: string; manga: SourceManga; chapter: SourceChapter }; status: "queued" | "working"; done: number; total: number }[];
  texts: { job: string; status: "queued" | "working"; done: number; total: number }[];
};

/** A chapter's name: "Vol. 2 · Ch. 10 · title". */
export function chapterName(chapter: SourceChapter): string {
  const parts = [];
  if (chapter.volume_number != null) parts.push(`Vol. ${chapter.volume_number}`);
  if (chapter.chapter_number != null) parts.push(`Ch. ${chapter.chapter_number}`);
  if (chapter.title?.trim()) parts.push(chapter.title.trim());
  return parts.join(" · ") || chapter.key;
}

export const downloadKey = (source: string, manga: string, chapter: string) => `${source}\u0000${manga}\u0000${chapter}`;

const downloads = new Map<string, Download>();
let snapshot: Download[] = [];
const listeners = new Set<() => void>();
/** Called when a chapter finished downloading (it's in the library now). */
const finishedListeners = new Set<(download: Download) => void>();
let texts: Record<string, TextJob> = {};
/** Called when a volume's text was generated. */
const textListeners = new Set<(volume: string) => void>();
let listening = false;

function changed() {
  snapshot = [...downloads.values()];
  listeners.forEach((listener) => listener());
}

function setText(volume: string, job: TextJob | null) {
  const next = { ...texts };
  if (job) next[volume] = job;
  else delete next[volume];
  texts = next;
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
      const status = e.total ? "downloading" : "starting";
      downloads.set(key, { ...current, status, done: e.done, total: e.total, error: null });
    }
    changed();
  }).then(() =>
    listen<TextEvent>("manga-text", (event) => {
      const e = event.payload;
      if (e.finished && e.error) {
        setText(e.volume, { status: "failed", done: 0, total: 0, error: e.error });
      } else if (e.finished) {
        setText(e.volume, null);
        textListeners.forEach((listener) => listener(e.volume));
      } else {
        setText(e.volume, { status: e.queued ? "queued" : "working", done: e.done, total: e.total, error: null });
      }
    }),
  ).then(async () => {
    // Listening: now what was going on already (or left from before the
    // app closed, carrying on).
    const jobs = await invoke<Snapshot>("manga_jobs").catch(() => null);
    if (!jobs) return;
    for (const d of jobs.downloads) {
      const key = downloadKey(d.job.source, d.job.manga.key, d.job.chapter.key);
      if (downloads.has(key)) continue;
      const status = d.status === "queued" ? "queued" : d.total ? "downloading" : "starting";
      downloads.set(key, { key, ...d.job, name: chapterName(d.job.chapter), status, done: d.done, total: d.total, error: null });
    }
    changed();
    for (const t of jobs.texts) {
      if (!texts[t.job]) setText(t.job, { status: t.status, done: t.done, total: t.total, error: null });
    }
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

/** Generate a volume's text (queued behind others). */
export async function generateText(volume: string): Promise<void> {
  ensureListening();
  setText(volume, { status: "queued", done: 0, total: 0, error: null });
  try {
    await invoke("manga_read_text", { id: volume });
  } catch (err) {
    setText(volume, { status: "failed", done: 0, total: 0, error: String(err) });
  }
}

export function onTextFinished(listener: (volume: string) => void): () => void {
  ensureListening();
  textListeners.add(listener);
  return () => textListeners.delete(listener);
}

/** Volumes whose text is being generated, waiting, or failed, by id. */
export function useTextJobs(): Record<string, TextJob> {
  return useSyncExternalStore(subscribe, () => texts);
}
