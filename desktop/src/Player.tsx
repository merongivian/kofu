import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import Hls from "hls.js";
import {
  DictionaryPopup,
  type DictionaryInfo,
  type LookupResult,
  type TargetWord,
  type TermGroup,
} from "./dictionary";

export type Track = {
  index: number;
  codec: string;
  language?: string | null;
  title?: string | null;
  default: boolean;
};

export type SessionView = {
  id: string;
  title: string;
  playlist_url: string;
  duration: number;
  info: {
    duration: number;
    video?: Track | null;
    audio: Track[];
    subtitles: Track[];
    image_subtitles: number;
  };
  audio?: number | null;
  subtitle?: number | null;
  external_subtitles: boolean;
  encoder: { name: string; hardware: boolean };
};

type Cue = { start: number; end: number; text: string; style: string; positioned: boolean };

type MineOutcome = { card: { id: string; text: string; word?: string | null }; warnings: string[] };

/** The scanned span under the mouse and its lookup. */
type Hover = {
  cueKey: string;
  line: number;
  start: number;
  length: number;
  left: number;
  top: number;
  cue: Cue;
  result: LookupResult | null;
};

const MINE_KEY = "b";
/** Half the seek thumb's width: where the seek bar's track starts and ends. */
const SEEK_INSET = 7;
const FURIGANA_KEY = "r";
const FURIGANA_STORAGE = "kotoba.furigana";
const SECONDARY_KEY = "s";
const LAST_LANGUAGE_STORAGE = "kotoba.secondary-last";

function lastLanguage(): string | null {
  try {
    return localStorage.getItem(LAST_LANGUAGE_STORAGE);
  } catch {
    return null;
  }
}

function storeLastLanguage(code: string) {
  try {
    localStorage.setItem(LAST_LANGUAGE_STORAGE, code);
  } catch {
    // Remembering is a convenience only.
  }
}
/** "on" = Japanese on the right, second subtitles on the left. */
const SWAP_STORAGE = "kotoba.dual-swap";

/** Second subtitles beside the Japanese, in the language set in Settings. */
type Secondary = {
  /** "track" (inside the video), "opensubtitles", or "machine" (translated Japanese). */
  source: "track" | "opensubtitles" | "machine";
  label: string;
  cues: Cue[];
  /** More lines may come: ask again in a while. */
  growing: boolean;
  /** Machine translations: who translated the newest lines (null = from cache). */
  service: string | null;
};

function storeFlag(key: string, on: boolean) {
  try {
    localStorage.setItem(key, on ? "on" : "off");
  } catch {
    // Remembering is a convenience only.
  }
}

/** A piece of a subtitle line, with its reading when it has kanji. */
type RubyPart = { text: string; reading?: string };

function furiganaPreference(): boolean {
  try {
    return localStorage.getItem(FURIGANA_STORAGE) !== "off";
  } catch {
    return true;
  }
}

const SUBTITLE_SOURCES: Record<string, string> = { jimaku: "Jimaku", kitsunekko: "Kitsunekko", "jp-subtitles": "JP-Subtitles" };
const SUBTITLE_FILE = /\.(ass|ssa|srt|vtt)$/i;

function formatTime(seconds: number): string {
  if (!Number.isFinite(seconds)) return "0:00";
  const s = Math.max(0, Math.floor(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const mm = h ? String(m).padStart(2, "0") : String(m);
  return `${h ? `${h}:` : ""}${mm}:${String(s % 60).padStart(2, "0")}`;
}

function trackLabel(track: Track): string {
  const parts = [track.language?.toUpperCase(), track.title, track.codec].filter(Boolean);
  return parts.join(" · ") || `Track ${track.index}`;
}

type MediaIdentity = {
  kind: "anime" | "series" | "movie" | "unknown";
  title: string;
  episode?: number | null;
  season?: number | null;
  anilist?: number | null;
  tmdb?: number | null;
  imdb?: string | null;
};
type IdentityView = { identity: MediaIdentity; label: string };
type SearchResult = IdentityView & { candidates: SubtitleCandidate[] };

/** Subtitles searched (and the best one loaded) while the player opened. */
export type PreparedSubtitles = {
  search: SearchResult | null;
  /** [candidate URL, what was loaded] */
  loaded: [string, { file_name: string; lines: number }] | null;
  error: string | null;
};

export type OpenedPlayer = { session: SessionView; subtitles: PreparedSubtitles | null };

type SubtitleCandidate = {
  source: string;
  entry: string;
  file_name: string;
  url: string;
  size: number;
  archive: boolean;
};

const cueKey = (cue: Cue) => `${cue.start}-${cue.text}`;

export default function Player({
  initial,
  prepared,
  onClose,
  onOpenSettings,
}: {
  initial: SessionView;
  /** Subtitles fetched before playback; null = search after opening. */
  prepared?: PreparedSubtitles | null;
  onClose: () => void;
  /** Leave the player and open Settings (to add the Jimaku key). */
  onOpenSettings: () => void;
}) {
  const [session, setSession] = useState(initial);
  const [cues, setCues] = useState<Cue[]>([]);
  /** Subtitle timing: shown at cue.start × scale + offset (scale fixes fps drift). */
  const [offset, setOffset] = useState(0);
  const [scale, setScale] = useState(1);
  /** What last changed the timing, for the playback log. */
  const timingCause = useRef("start");
  const [syncPanel, setSyncPanel] = useState(false);
  const [syncing, setSyncing] = useState(false);
  /** 0..1 while the audio for auto-sync is being read (downloaded). */
  const [syncProgress, setSyncProgress] = useState(0);
  /** Name of the loaded external subtitle file, to remember its sync. */
  const [subName, setSubName] = useState<string | null>(null);
  const [time, setTime] = useState(0);
  const [paused, setPaused] = useState(true);
  const [buffering, setBuffering] = useState(true);
  /** Seek bar position while dragging; the video only jumps on release. */
  const [scrub, setScrub] = useState<number | null>(null);
  const scrubRef = useRef<number | null>(null);
  const seekBarRef = useRef<HTMLDivElement>(null);
  /** Mouse over the seek bar: where (px) and the time there. */
  const [seekHover, setSeekHover] = useState<{ x: number; time: number } | null>(null);
  /** Time under a mouse x on the seek bar. The track spans the thumb's travel
   * (SEEK_INSET from each end), like the native range input underneath. */
  const seekPoint = (clientX: number) => {
    const bar = seekBarRef.current;
    if (!bar || !session.duration) return null;
    const rect = bar.getBoundingClientRect();
    const span = Math.max(1, rect.width - 2 * SEEK_INSET);
    const fraction = Math.min(1, Math.max(0, (clientX - rect.left - SEEK_INSET) / span));
    return { x: SEEK_INSET + fraction * span, time: fraction * session.duration };
  };
  /** Pixel x on the seek bar for a time. */
  const seekX = (value: number) => {
    const width = seekBarRef.current?.clientWidth ?? 0;
    return SEEK_INSET + (Math.min(value, session.duration) / (session.duration || 1)) * Math.max(1, width - 2 * SEEK_INSET);
  };
  const [fullscreen, setFullscreen] = useState(false);
  const [controls, setControls] = useState(true);
  const [pauseOnHover, setPauseOnHover] = useState(true);
  const [hover, setHover] = useState<Hover | null>(null);
  const [hasDictionaries, setHasDictionaries] = useState(true);
  const [mined, setMined] = useState<Set<string>>(new Set());
  const [miningWord, setMiningWord] = useState<string | null>(null);
  const [subsPanel, setSubsPanel] = useState(false);
  const [subQuery, setSubQuery] = useState<{ title: string; episode: number | null }>({ title: "", episode: null });
  const [matchLabel, setMatchLabel] = useState<string | null>(null);
  const [candidates, setCandidates] = useState<SubtitleCandidate[] | null>(null);
  const [subsBusy, setSubsBusy] = useState<string | null>(null);
  const [subsError, setSubsError] = useState<string | null>(null);
  const [loadedSub, setLoadedSub] = useState<string | null>(null);
  /** Readings over kanji (on unless turned off in the player). */
  const [furigana, setFurigana] = useState(furiganaPreference);
  /** Subtitle line → its parts with readings. */
  const [rubies, setRubies] = useState<Map<string, RubyPart[]>>(() => new Map());
  /** File name of the subtitles loaded from outside the video (online or dropped). */
  const [externalName, setExternalName] = useState<string | null>(null);
  const [hasJimakuKey, setHasJimakuKey] = useState(true);
  const [toast, setToast] = useState<{ text: string; error?: boolean } | null>(null);
  const [dragOver, setDragOver] = useState(false);
  const [mining, setMining] = useState(false);

  const videoRef = useRef<HTMLVideoElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const resumeAt = useRef(0);
  const pausedByHover = useRef(false);
  const hideTimer = useRef<number | undefined>(undefined);
  const toastTimer = useRef<number | undefined>(undefined);
  /** Set after its definition; lets earlier callbacks trigger sync. */
  const afterSubtitlesLoadedRef = useRef<((name: string) => void) | null>(null);
  const popupHideTimer = useRef<number | undefined>(undefined);
  const lookupSeq = useRef(0);
  const lastScan = useRef("");

  const showToast = useCallback((text: string, error = false) => {
    setToast({ text, error });
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), error ? 6000 : 2500);
  }, []);

  useEffect(() => {
    invoke<DictionaryInfo[]>("dictionary_list")
      .then((list) => setHasDictionaries(list.some((d) => d.enabled)))
      .catch(() => {});
    invoke<{ word?: string | null }[]>("list_mined_cards")
      .then((cards) => setMined(new Set(cards.flatMap((c) => (c.word ? [c.word] : [])))))
      .catch(() => {});
  }, []);

  // --------------------------------------------------------------- source --
  useEffect(() => {
    const video = videoRef.current;
    if (!video) return;
    let hls: Hls | null = null;
    const url = session.playlist_url;

    if (video.canPlayType("application/vnd.apple.mpegurl")) {
      video.src = url; // WebKit (macOS) plays HLS natively
    } else if (Hls.isSupported()) {
      hls = new Hls({ maxBufferLength: 30 });
      hls.on(Hls.Events.ERROR, (_, data) => {
        if (data.fatal) showToast(`Playback error: ${data.details}`, true);
      });
      hls.loadSource(url);
      hls.attachMedia(video);
    } else {
      showToast("This system's webview can't play HLS video", true);
      return;
    }

    const start = resumeAt.current;
    const onLoaded = () => {
      if (start > 0) video.currentTime = start;
      video.play().catch(() => setPaused(true));
    };
    video.addEventListener("loadedmetadata", onLoaded, { once: true });

    return () => {
      video.removeEventListener("loadedmetadata", onLoaded);
      hls?.destroy();
      video.removeAttribute("src");
      video.load();
    };
  }, [session.playlist_url, showToast]);

  // Embedded subtitle tracks fill in as the transcoder reads ahead.
  useEffect(() => {
    let alive = true;
    const load = async () => {
      try {
        const next = await invoke<Cue[]>("player_cues", { id: session.id });
        if (alive) setCues(next);
      } catch {
        /* session closing */
      }
    };
    load();
    const timer = window.setInterval(load, session.external_subtitles ? 30000 : 2000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [session.id, session.subtitle, session.external_subtitles]);

  // Frame-accurate clock for the subtitle overlay (timeupdate is ~4 Hz).
  useEffect(() => {
    let frame = 0;
    const tick = () => {
      const video = videoRef.current;
      if (video) setTime((current) => (Math.abs(current - video.currentTime) > 0.02 ? video.currentTime : current));
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, []);

  /** Parts of the video already loaded, [start, end] in seconds, for the seek bar. */
  const [loaded, setLoaded] = useState<[number, number][]>([]);
  useEffect(() => {
    const video = videoRef.current;
    if (!video) return;
    const update = () => {
      const ranges: [number, number][] = [];
      for (let i = 0; i < video.buffered.length; i++) ranges.push([video.buffered.start(i), video.buffered.end(i)]);
      setLoaded((current) =>
        current.length === ranges.length &&
        current.every(([a, b], i) => Math.abs(a - ranges[i][0]) < 0.5 && Math.abs(b - ranges[i][1]) < 0.5)
          ? current
          : ranges,
      );
    };
    const events = ["progress", "timeupdate", "seeked", "emptied", "loadeddata"];
    for (const name of events) video.addEventListener(name, update);
    return () => {
      for (const name of events) video.removeEventListener(name, update);
    };
  }, [session.playlist_url]);

  // ------------------------------------------------------ playback log --
  // Diagnostics (data dir/playback.log): stalls, seeks and timing changes,
  // to track down subtitles drifting out of sync.
  const playbackLog = useCallback(
    (message: string) => {
      invoke("player_log", { id: session.id, message }).catch(() => {});
    },
    [session.id],
  );

  useEffect(() => {
    const video = videoRef.current;
    if (!video) return;
    // Only waits long enough to see (the spinner), seeks and errors.
    let waitingSince = 0;
    const at = () => video.currentTime.toFixed(2);
    const handlers: Record<string, () => void> = {
      waiting: () => {
        if (!waitingSince) waitingSince = performance.now();
      },
      seeking: () => {
        if (!waitingSince) waitingSince = performance.now();
        playbackLog(`seek to ${at()}`);
      },
      playing: () => {
        const waited = waitingSince ? (performance.now() - waitingSince) / 1000 : 0;
        if (waited >= 1) playbackLog(`waited ${waited.toFixed(1)}s, playing at ${at()}`);
        waitingSince = 0;
      },
      seeked: () => {
        if (video.paused) waitingSince = 0;
      },
      pause: () => {
        waitingSince = 0; // a wait while paused isn't one you sit through
      },
      error: () => playbackLog(`video error ${video.error?.code ?? "?"} ${video.error?.message ?? ""} at ${at()}`),
    };
    for (const [name, handler] of Object.entries(handlers)) video.addEventListener(name, handler);
    return () => {
      for (const [name, handler] of Object.entries(handlers)) video.removeEventListener(name, handler);
    };
  }, [playbackLog, session.playlist_url]);

  useEffect(() => {
    playbackLog(
      `subtitle timing offset ${offset.toFixed(3)} scale ${scale} (${timingCause.current}) at ${(videoRef.current?.currentTime ?? 0).toFixed(2)}`,
    );
  }, [offset, scale, playbackLog]);

  // --------------------------------------------------- online subtitles --
  const loadSubtitle = useCallback(
    async (candidate: SubtitleCandidate) => {
      setSubsBusy(candidate.url);
      setSubsError(null);
      try {
        const loaded = await invoke<{ file_name: string; lines: number }>("subtitle_load", {
          id: session.id,
          url: candidate.url,
          fileName: candidate.file_name,
        });
        setLoadedSub(candidate.url);
        setExternalName(loaded.file_name);
        setSession((current) => ({ ...current, external_subtitles: true }));
        setCues(await invoke<Cue[]>("player_cues", { id: session.id }));
        showToast(`Subtitles: ${loaded.file_name} (${loaded.lines} lines)`);
        afterSubtitlesLoadedRef.current?.(loaded.file_name);
      } catch (err) {
        setSubsError(String(err));
      } finally {
        setSubsBusy(null);
      }
    },
    [session.id, showToast],
  );

  /** `over` = a correction typed in the panel; omitted for the automatic search. */
  const searchSubtitles = useCallback(
    async (over: { title: string; episode: number | null } | null, autoLoad: boolean) => {
      setSubsBusy("search");
      setSubsError(null);
      try {
        const result = await invoke<SearchResult>("subtitle_search", { id: session.id, over });
        const found = result.candidates;
        setMatchLabel(result.label);
        setSubQuery({ title: result.identity.title, episode: result.identity.episode ?? null });
        setCandidates(found);
        if (autoLoad && found.length) await loadSubtitle(found[0]);
        if (autoLoad && !found.length) {
          showToast(`No Japanese subtitles found for ${result.label}`, true);
        }
      } catch (err) {
        setSubsError(String(err));
        if (autoLoad) showToast(String(err), true);
      } finally {
        setSubsBusy((current) => (current === "search" ? null : current));
      }
    },
    [loadSubtitle, session.id, showToast],
  );

  // No Japanese track in the file: fetch subtitles automatically.
  useEffect(() => {
    let alive = true;
    (async () => {
      const view = await invoke<IdentityView>("subtitle_context", { id: session.id }).catch(() => null);
      if (!alive || !view) return;
      setMatchLabel(view.label);
      setSubQuery({ title: view.identity.title, episode: view.identity.episode ?? null });
      const settings = await invoke<{ jimaku_api_key?: string | null }>("get_settings").catch(() => null);
      const hasKey = Boolean(settings?.jimaku_api_key);
      if (!alive) return;
      setHasJimakuKey(hasKey);
      if (initial.subtitle != null) return;
      if (!prepared) {
        // Free sources always; Jimaku too when a key is set.
        await searchSubtitles(null, true);
        return;
      }
      // Already searched (and loaded) while the player was opening.
      if (prepared.search) {
        setMatchLabel(prepared.search.label);
        setSubQuery({
          title: prepared.search.identity.title,
          episode: prepared.search.identity.episode ?? null,
        });
        setCandidates(prepared.search.candidates);
      }
      if (prepared.loaded) {
        const [url, loaded] = prepared.loaded;
        setLoadedSub(url);
        setExternalName(loaded.file_name);
        setCues(await invoke<Cue[]>("player_cues", { id: session.id }).catch(() => []));
        if (!alive) return;
        afterSubtitlesLoadedRef.current?.(loaded.file_name);
      } else if (prepared.error) {
        setSubsError(prepared.error);
        showToast(prepared.error, true);
      } else if (prepared.search) {
        showToast(`No Japanese subtitles found for ${prepared.search.label}`, true);
      }
    })();
    return () => {
      alive = false;
    };
    // Once per session; later searches come from the panel.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session.id]);

  // -------------------------------------------------------------- subtitles --
  const dialogue = useMemo(() => cues.filter((cue) => !cue.positioned), [cues]);

  // Furigana for every line of the loaded subtitles, worked out in one batch.
  useEffect(() => {
    if (!furigana) return;
    const missing = [
      ...new Set(dialogue.flatMap((cue) => cue.text.split("\n")).filter((line) => /\p{sc=Han}/u.test(line))),
    ].filter((line) => !rubies.has(line));
    if (!missing.length) return;
    let alive = true;
    invoke<RubyPart[][]>("subtitle_furigana", { lines: missing })
      .then((parts) => {
        if (!alive) return;
        setRubies((current) => {
          const next = new Map(current);
          missing.forEach((line, index) => next.set(line, parts[index]));
          return next;
        });
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [dialogue, furigana, rubies]);

  const toggleFurigana = useCallback(() => {
    setFurigana((on) => {
      storeFlag(FURIGANA_STORAGE, !on);
      return !on;
    });
  }, []);

  // ------------------------------------------------------ second subtitles --
  const [secondary, setSecondary] = useState<Secondary | null>(null);
  /** Language chosen in the 訳 panel (null = off); saved with the settings. */
  const [secondaryLanguage, setSecondaryLanguage] = useState<string | null>(null);
  const [machineTranslation, setMachineTranslation] = useState(false);
  const [languages, setLanguages] = useState<{ code: string; name: string; common: boolean }[]>([]);
  const [secondaryPanel, setSecondaryPanel] = useState(false);
  /** Languages with real subtitles for this video (null while checking). */
  const [included, setIncluded] = useState<string[] | null>(null);

  useEffect(() => {
    let alive = true;
    setIncluded(null);
    invoke<string[]>("secondary_available", { id: session.id })
      .then((codes) => alive && setIncluded(codes))
      .catch(() => alive && setIncluded([]));
    return () => {
      alive = false;
    };
  }, [session.id]);
  /** Why second subtitles failed last (e.g. translation service down). */
  const [secondaryError, setSecondaryError] = useState<string | null>(null);
  /** Service that machine-translated (kept when later lines come from cache). */
  const [translationService, setTranslationService] = useState<string | null>(null);
  /** null = not looked yet / looking; "none" = nothing for this video. */
  const [secondaryStatus, setSecondaryStatus] = useState<"loading" | "found" | "none" | null>(null);
  const showSecondary = secondaryLanguage !== null;
  /** Automatic timing of downloaded second subtitles (synced to the audio). */
  const [secondarySync, setSecondarySync] = useState({ offset: 0, scale: 1 });
  /** Manual shifts made to the Japanese, applied to real second subtitles
   *  too (machine translations follow the Japanese timing on their own). */
  const [secondaryShift, setSecondaryShift] = useState(0);
  const secondaryBusy = useRef(false);
  const secondarySynced = useRef(false);
  const secondarySource = useRef<Secondary["source"] | null>(null);
  secondarySource.current = secondary?.source ?? null;

  /** Line downloaded second subtitles up with the audio. */
  const syncSecondary = useCallback(
    async (around: number) => {
      try {
        const result = await invoke<{ offset: number; scale: number; confident: boolean }>("secondary_autosync", {
          id: session.id,
          around,
        });
        if (result.confident) setSecondarySync({ offset: result.offset, scale: result.scale });
      } catch {
        // Keep the timing it had.
      }
    },
    [session.id],
  );

  /** A manual timing change to the Japanese: move real second subtitles along. */
  const shiftSecondary = useCallback((delta: number) => {
    if (secondarySource.current && secondarySource.current !== "machine") {
      setSecondaryShift((current) => Math.round((current + delta) * 1000) / 1000);
    }
  }, []);

  useEffect(() => {
    invoke<{ secondary_language?: string | null; machine_translation?: boolean }>("get_settings")
      .then((settings) => {
        setSecondaryLanguage(settings.secondary_language ?? null);
        setMachineTranslation(Boolean(settings.machine_translation));
      })
      .catch(() => {});
    invoke<{ code: string; name: string; common: boolean }[]>("secondary_languages")
      .then(setLanguages)
      .catch(() => {});
  }, []);

  /** Save a second-subtitle choice (kept for the next videos too). */
  const saveSecondary = useCallback(
    async (change: { secondary_language?: string | null; machine_translation?: boolean }) => {
      const settings = await invoke<Record<string, unknown>>("get_settings");
      await invoke("save_settings", { settings: { ...settings, ...change } });
      if ("secondary_language" in change) {
        setSecondaryLanguage(change.secondary_language ?? null);
        if (change.secondary_language) storeLastLanguage(change.secondary_language);
      }
      if ("machine_translation" in change) setMachineTranslation(Boolean(change.machine_translation));
    },
    [],
  );

  useEffect(() => {
    setSecondary(null);
    setSecondarySync({ offset: 0, scale: 1 });
    setSecondaryShift(0);
    setSecondaryError(null);
    setTranslationService(null);
    secondarySynced.current = false;
    if (!secondaryLanguage) {
      setSecondaryStatus(null);
      return;
    }
    setSecondaryStatus("loading");
    let alive = true;
    let timer: number | undefined;
    let lastError = "";
    const load = async () => {
      if (secondaryBusy.current) {
        timer = window.setTimeout(load, 500);
        return;
      }
      secondaryBusy.current = true;
      try {
        const found = await invoke<Secondary | null>("secondary_subtitles", { id: session.id });
        if (!alive) return;
        setSecondary(found);
        setSecondaryStatus(found ? "found" : "none");
        setSecondaryError(null);
        lastError = "";
        if (found?.service) setTranslationService(found.service);
        if (found?.source === "opensubtitles" && !secondarySynced.current) {
          secondarySynced.current = true;
          syncSecondary(videoRef.current?.currentTime ?? 0);
        }
        if (found?.growing) timer = window.setTimeout(load, 4000);
      } catch (err) {
        // Translation failed (rate limit, bad key…): say why — again only if
        // the reason changes — keep any lines already translated, retry later.
        if (!alive) return;
        const message = String(err);
        setSecondaryError(message);
        setSecondaryStatus((current) => (current === "found" ? current : "none"));
        if (message !== lastError) showToast(`Second subtitles: ${message}`, true);
        lastError = message;
        timer = window.setTimeout(load, 30000);
      } finally {
        secondaryBusy.current = false;
      }
    };
    load();
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [session.id, secondaryLanguage, machineTranslation, showToast, syncSecondary]);

  /** The language menu: what this video includes, then what can only be
   *  machine-translated (common languages first in each). */
  const languageGroups = useMemo(() => {
    const ordered = [...languages].sort(
      (a, b) => Number(b.common) - Number(a.common) || a.name.localeCompare(b.name),
    );
    if (included === null) {
      return [{ label: "All languages (checking this video…)", list: ordered, machine: false, disabled: false }];
    }
    return [
      {
        label: "Included with this video",
        list: ordered.filter((l) => included.includes(l.code)),
        machine: false,
        disabled: false,
      },
      {
        label: machineTranslation ? "Machine translated" : "Machine translated (off in Settings)",
        list: ordered.filter((l) => !included.includes(l.code)),
        machine: true,
        disabled: !machineTranslation,
      },
    ].filter((group) => group.list.length > 0);
  }, [included, languages, machineTranslation]);

  /** S: off, or back on in the last language used (or open the panel). */
  const toggleSecondary = useCallback(() => {
    if (secondaryLanguage) {
      saveSecondary({ secondary_language: null }).catch((err) => showToast(String(err), true));
      return;
    }
    const last = lastLanguage();
    if (last) saveSecondary({ secondary_language: last }).catch((err) => showToast(String(err), true));
    else setSecondaryPanel(true);
  }, [saveSecondary, secondaryLanguage, showToast]);

  /** Each second-subtitle line tied to the Japanese line it overlaps most,
   *  so the two appear and disappear together; lines matching no Japanese
   *  line ("orphans") keep their own timing. Recomputed only when the
   *  subtitles or their timing change, not on every frame. */
  const secondaryPairs = useMemo(() => {
    if (!secondary || !showSecondary) return null;
    const [shift, stretch] =
      secondary.source === "machine"
        ? [offset, scale] // follows the Japanese it was translated from
        : secondary.source === "opensubtitles"
          ? [secondarySync.offset + secondaryShift, secondarySync.scale]
          : [secondaryShift, 1]; // a track inside the video: already timed to it
    const japanese = dialogue
      .map((cue) => ({ cue, start: cue.start * scale + offset, end: cue.end * scale + offset }))
      .sort((a, b) => a.start - b.start);
    const byJapanese = new Map<Cue, Cue[]>();
    const orphans: { cue: Cue; start: number; end: number }[] = [];
    let first = 0;
    for (const cue of secondary.cues) {
      if (cue.positioned) continue;
      const start = cue.start * stretch + shift;
      const end = cue.end * stretch + shift;
      // Japanese lines are sorted by start; skip the ones long over.
      while (first < japanese.length && japanese[first].end < start - 30) first++;
      let best: (typeof japanese)[number] | null = null;
      let bestOverlap = 0;
      for (let j = first; j < japanese.length && japanese[j].start < end; j++) {
        const overlap = Math.min(end, japanese[j].end) - Math.max(start, japanese[j].start);
        if (overlap > bestOverlap) {
          bestOverlap = overlap;
          best = japanese[j];
        }
      }
      // A real match covers a fair part of the shorter of the two lines.
      if (best && bestOverlap >= 0.3 * Math.min(end - start, best.end - best.start)) {
        const list = byJapanese.get(best.cue) ?? [];
        list.push(cue);
        byJapanese.set(best.cue, list);
      } else {
        orphans.push({ cue, start, end });
      }
    }
    return { byJapanese, orphans };
  }, [dialogue, offset, scale, secondary, secondaryShift, secondarySync, showSecondary]);
  const dual = Boolean(secondary && showSecondary);
  /** Japanese on the right instead of the left. */
  const [swapped, setSwapped] = useState(() => {
    try {
      return localStorage.getItem(SWAP_STORAGE) === "on";
    } catch {
      return false;
    }
  });
  /** Put the second subtitles on the left (Japanese right) or the right. */
  const secondaryOnLeft = useCallback((left: boolean) => {
    storeFlag(SWAP_STORAGE, left);
    setSwapped(left);
  }, []);

  const active = useMemo(
    () => dialogue.filter((cue) => cue.start * scale + offset <= time && time < cue.end * scale + offset),
    [dialogue, offset, scale, time],
  );

  /** Second-subtitle lines on screen now: those of the Japanese lines on
   *  screen, plus unmatched ones that are due. */
  const secondaryActive = useMemo(() => {
    if (!secondaryPairs) return [];
    const lines = active.flatMap((cue) => secondaryPairs.byJapanese.get(cue) ?? []);
    for (const orphan of secondaryPairs.orphans) {
      if (orphan.start <= time && time < orphan.end) lines.push(orphan.cue);
    }
    return [...new Set(lines)];
  }, [active, secondaryPairs, time]);

  /** The line to mine: the one on screen, else the last one shown. */
  const currentLine = useCallback((): Cue | null => {
    if (active.length) return active[active.length - 1];
    let last: Cue | null = null;
    for (const cue of dialogue) {
      if (cue.start * scale + offset <= time) last = cue;
      else break;
    }
    return last;
  }, [active, dialogue, offset, scale, time]);

  const mine = useCallback(
    async (cue: Cue | null, target?: TargetWord) => {
      const video = videoRef.current;
      if (!cue || !video) {
        showToast("No subtitle line to mine yet", true);
        return;
      }
      setMining(true);
      playbackLog(`mine line ${(cue.start * scale + offset).toFixed(2)}–${(cue.end * scale + offset).toFixed(2)} at ${video.currentTime.toFixed(2)}`);
      try {
        const outcome = await invoke<MineOutcome>("player_mine", {
          id: session.id,
          line: {
            text: cue.text,
            start: cue.start * scale + offset,
            end: cue.end * scale + offset,
            time: Math.min(Math.max(video.currentTime, cue.start * scale + offset), cue.end * scale + offset),
            target: target ?? null,
            // The second subtitles shown with this line: its translation.
            translation:
              secondaryPairs?.byJapanese
                .get(cue)
                ?.map((line) => line.text.replace(/\n/g, " "))
                .join(" ") || null,
          },
        });
        if (outcome.warnings.length) playbackLog(`mined with gaps: ${outcome.warnings.join("; ")}`);
        if (target) setMined((current) => new Set(current).add(target.word));
        showToast(
          outcome.warnings.length
            ? `Mined with gaps: ${outcome.warnings.join("; ")}`
            : `Mined 「${target?.word ?? outcome.card.text.split("\n")[0]}」`,
          outcome.warnings.length > 0,
        );
      } catch (err) {
        showToast(String(err), true);
      } finally {
        setMining(false);
      }
    },
    [offset, playbackLog, scale, secondaryPairs, session.id, showToast],
  );

  /** asbplayer-style: make the previous/next line start right now. */
  const alignTo = useCallback(
    (direction: -1 | 1) => {
      const now = videoRef.current?.currentTime ?? time;
      const started = dialogue.filter((cue) => cue.start * scale + offset <= now + 0.01);
      const target =
        direction > 0
          ? dialogue.find((cue) => cue.start * scale + offset > now + 0.01)
          : started[started.length - 2] ?? started[0];
      if (!target) return;
      const next = now - target.start * scale;
      timingCause.current = `align ${direction > 0 ? "next" : "previous"} line`;
      setOffset(next);
      shiftSecondary(next - offset);
      showToast(`Subtitle offset ${next >= 0 ? "+" : ""}${next.toFixed(3)}s`);
    },
    [dialogue, offset, scale, shiftSecondary, showToast, time],
  );

  const nudge = useCallback(
    (delta: number) => {
      timingCause.current = `nudge ${delta > 0 ? "+" : ""}${delta}`;
      setOffset((current) => {
        const next = Math.round((current + delta) * 1000) / 1000;
        showToast(`Subtitle offset ${next >= 0 ? "+" : ""}${next.toFixed(3)}s`);
        return next;
      });
      shiftSecondary(delta);
    },
    [shiftSecondary, showToast],
  );

  // ---------------------------------------------------------------- sync --
  const syncKey = subName ? `kotoba.sync|${session.title}|${subName}` : null;

  // Remember the timing per video + subtitle file.
  useEffect(() => {
    if (!syncKey) return;
    try {
      if (offset === 0 && scale === 1) localStorage.removeItem(syncKey);
      else localStorage.setItem(syncKey, JSON.stringify({ offset, scale }));
    } catch {
      /* storage unavailable */
    }
  }, [offset, scale, syncKey]);

  useEffect(() => {
    const stop = listen<{ id: string; progress: number }>("subsync-progress", ({ payload }) => {
      if (payload.id === session.id) setSyncProgress(payload.progress);
    });
    return () => {
      stop.then((unlisten) => unlisten());
    };
  }, [session.id]);

  const autoSync = useCallback(
    async (quiet = false) => {
      const video = videoRef.current;
      setSyncProgress(0);
      setSyncing(true);
      try {
        const result = await invoke<{ offset: number; scale: number; confidence: number; confident: boolean }>(
          "subtitle_autosync",
          { id: session.id, around: video?.currentTime ?? 0 },
        );
        playbackLog(`auto-sync: offset ${result.offset.toFixed(2)} scale ${result.scale} confidence ${result.confidence.toFixed(1)}`);
        if (result.confident) {
          timingCause.current = "auto-sync";
          setOffset(Math.round(result.offset * 1000) / 1000);
          setScale(result.scale);
          // Second subtitles: drop manual shifts, re-sync a downloaded file.
          setSecondaryShift(0);
          if (secondarySource.current === "opensubtitles") syncSecondary(video?.currentTime ?? 0);
          const drift = result.scale !== 1 ? " (fps corrected)" : "";
          showToast(`Synced: ${result.offset >= 0 ? "+" : ""}${result.offset.toFixed(2)}s${drift}`);
        } else if (!quiet) {
          showToast("Couldn't find a confident match — adjust manually (Ctrl+←/→ on a line)", true);
        }
      } catch (err) {
        if (!quiet) showToast(String(err), true);
      } finally {
        setSyncing(false);
      }
    },
    [playbackLog, session.id, showToast, syncSecondary],
  );

  /** New external subtitles: reuse remembered timing, else auto-sync. */
  const afterSubtitlesLoaded = useCallback(
    (name: string) => {
      setSubName(name);
      let saved: { offset: number; scale: number } | null = null;
      try {
        const raw = localStorage.getItem(`kotoba.sync|${session.title}|${name}`);
        saved = raw ? JSON.parse(raw) : null;
      } catch {
        saved = null;
      }
      timingCause.current = `subtitles loaded: ${name}${saved ? ", remembered timing" : ""}`;
      if (saved) {
        setOffset(saved.offset);
        setScale(saved.scale);
      } else {
        setOffset(0);
        setScale(1);
        autoSync(true);
      }
    },
    [autoSync, session.title],
  );

  afterSubtitlesLoadedRef.current = afterSubtitlesLoaded;

  // --------------------------------------------------------------- controls --
  const togglePlay = useCallback(() => {
    const video = videoRef.current;
    if (!video) return;
    if (video.paused) {
      setHover(null);
      video.play().catch(() => {});
    } else video.pause();
  }, []);

  const seekBy = useCallback((delta: number) => {
    const video = videoRef.current;
    if (video) video.currentTime = Math.max(0, Math.min(session.duration, video.currentTime + delta));
  }, [session.duration]);

  const toggleFullscreen = useCallback(async () => {
    const win = getCurrentWindow();
    const next = !(await win.isFullscreen());
    await win.setFullscreen(next);
    setFullscreen(next);
  }, []);

  /** The video reached its end (torrent paused until playback resumes). */
  const finished = useRef(false);

  const close = useCallback(async () => {
    if (fullscreen) await getCurrentWindow().setFullscreen(false).catch(() => {});
    await invoke("close_player", { id: session.id }).catch(() => {});
    onClose();
  }, [fullscreen, onClose, session.id]);

  /** End this session (stops its ffmpeg) and jump to Settings. */
  const openSettings = useCallback(async () => {
    if (fullscreen) await getCurrentWindow().setFullscreen(false).catch(() => {});
    await invoke("close_player", { id: session.id }).catch(() => {});
    onOpenSettings();
  }, [fullscreen, onOpenSettings, session.id]);

  const wake = useCallback(() => {
    setControls(true);
    window.clearTimeout(hideTimer.current);
    hideTimer.current = window.setTimeout(() => {
      if (!videoRef.current?.paused) setControls(false);
    }, 2500);
  }, []);

  // ------------------------------------------------------- dictionary hover --
  const hideLookup = useCallback(() => {
    window.clearTimeout(popupHideTimer.current);
    lookupSeq.current++;
    lastScan.current = "";
    setHover(null);
    if (pausedByHover.current) {
      pausedByHover.current = false;
      videoRef.current?.play().catch(() => {});
    }
  }, []);

  const scheduleHide = useCallback(() => {
    window.clearTimeout(popupHideTimer.current);
    popupHideTimer.current = window.setTimeout(hideLookup, 300);
  }, [hideLookup]);

  const keepOpen = useCallback(() => window.clearTimeout(popupHideTimer.current), []);

  /** Look up the text from the hovered character to the end of its line. */
  const scan = useCallback(
    (cue: Cue, lineIndex: number, line: string, charIndex: number, element: HTMLElement) => {
      keepOpen();
      const key = cueKey(cue);
      const scanKey = `${key}|${lineIndex}|${charIndex}`;
      if (lastScan.current === scanKey) return;
      lastScan.current = scanKey;

      const stage = stageRef.current?.getBoundingClientRect();
      const rect = element.getBoundingClientRect();
      if (!stage) return;
      const position = {
        left: Math.min(Math.max(rect.left - stage.left, 16), stage.width - 16),
        top: rect.top - stage.top,
      };
      const base = { cueKey: key, line: lineIndex, start: charIndex, cue, ...position };
      if (!hasDictionaries) {
        setHover({ ...base, length: 1, result: null });
        return;
      }

      const seq = ++lookupSeq.current;
      const text = [...line].slice(charIndex).join("");
      invoke<LookupResult>("dictionary_lookup", { text })
        .then((result) => {
          if (seq !== lookupSeq.current) return;
          if (!result.groups.length && !result.kanji.length) {
            setHover(null); // punctuation, unknown text
            return;
          }
          setHover({ ...base, length: result.groups[0]?.source_len ?? 1, result });
        })
        .catch(() => {});
    },
    [hasDictionaries, keepOpen],
  );

  const mineWord = useCallback(
    async (group: TermGroup) => {
      if (!hover) return;
      setMiningWord(`${group.expression}|${group.reading}`);
      // Where the word sits in the cue's text (lines joined by \n), so the
      // study card quizzes exactly what was looked up.
      const lines = hover.cue.text.split("\n");
      const start =
        lines.slice(0, hover.line).reduce((sum, line) => sum + [...line].length + 1, 0) + hover.start;
      // The backend keeps the whole entry: all dictionaries, frequency, pitch, kanji.
      await mine(hover.cue, {
        word: group.expression,
        reading: group.reading,
        entry: group,
        start,
        length: group.source_len,
      });
      setMiningWord(null);
    },
    [hover, mine],
  );

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (target && ["INPUT", "SELECT", "TEXTAREA"].includes(target.tagName)) return;
      const modifier = event.ctrlKey || event.metaKey;
      wake();
      if (event.key === " ") {
        event.preventDefault();
        togglePlay();
      } else if (event.key === "ArrowLeft") {
        event.preventDefault();
        modifier ? alignTo(-1) : seekBy(-5);
      } else if (event.key === "ArrowRight") {
        event.preventDefault();
        modifier ? alignTo(1) : seekBy(5);
      } else if (event.key === "[") nudge(-0.1);
      else if (event.key === "]") nudge(0.1);
      else if (event.key.toLowerCase() === "f") toggleFullscreen();
      else if (event.key.toLowerCase() === FURIGANA_KEY && !modifier) toggleFurigana();
      else if (event.key.toLowerCase() === SECONDARY_KEY && !modifier) toggleSecondary();
      else if (event.key.toLowerCase() === MINE_KEY && !modifier) mine(currentLine());
      else if (event.key === "Escape") {
        if (hover) hideLookup();
        else if (fullscreen) toggleFullscreen();
        else close();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [alignTo, close, currentLine, fullscreen, hideLookup, hover, mine, nudge, seekBy, toggleFullscreen, toggleFurigana, toggleSecondary, togglePlay, wake]);

  // Drop a subtitle file (e.g. from jimaku.cc) anywhere on the player.
  useEffect(() => {
    const stop = getCurrentWebview().onDragDropEvent(async ({ payload }) => {
      if (payload.type === "enter" || payload.type === "over") setDragOver(true);
      else if (payload.type === "leave") setDragOver(false);
      else if (payload.type === "drop") {
        setDragOver(false);
        const path = payload.paths.find((p) => SUBTITLE_FILE.test(p));
        if (!path) {
          showToast("Drop an .ass, .srt or .vtt subtitle file", true);
          return;
        }
        try {
          const count = await invoke<number>("player_load_subtitles", { id: session.id, path });
          setSession((current) => ({ ...current, external_subtitles: true }));
          setCues(await invoke<Cue[]>("player_cues", { id: session.id }));
          const name = path.split(/[\\/]/).pop() ?? path;
          setExternalName(name);
          showToast(`Loaded ${count} lines from ${name}`);
          afterSubtitlesLoadedRef.current?.(name);
        } catch (err) {
          showToast(String(err), true);
        }
      }
    });
    return () => {
      stop.then((unlisten) => unlisten());
    };
  }, [session.id, showToast]);

  async function setTracks(audio: number | null, subtitle: number | null) {
    try {
      const view = await invoke<SessionView>("player_set_tracks", { id: session.id, audio, subtitle });
      if (view.playlist_url !== session.playlist_url) {
        resumeAt.current = videoRef.current?.currentTime ?? 0;
      }
      timingCause.current = "track change";
      setOffset(0);
      setScale(1);
      setSubName(null);
      setSession(view);
    } catch (err) {
      showToast(String(err), true);
    }
  }

  const subtitleChoice = session.external_subtitles
    ? "external"
    : session.subtitle != null
      ? String(session.subtitle)
      : "off";

  const noSubtitles =
    !session.external_subtitles && session.subtitle == null && subsBusy === null && !subsPanel;

  return (
    <div
      className={`player${controls || paused ? "" : " idle"}`}
      ref={stageRef}
      onMouseMove={wake}
    >
      <video
        ref={videoRef}
        className="player-video"
        playsInline
        onClick={() => (hover ? hideLookup() : togglePlay())}
        onDoubleClick={toggleFullscreen}
        onPlay={() => {
          setPaused(false);
          // Resumed after the end (a seek back): the torrent may need more pieces.
          if (finished.current) {
            finished.current = false;
            invoke("player_torrent_active", { active: true }).catch(() => {});
          }
        }}
        onEnded={() => {
          // Watched: stop sharing now; files go when the player closes.
          finished.current = true;
          invoke("player_torrent_active", { active: false }).catch(() => {});
        }}
        onPause={() => setPaused(true)}
        onWaiting={() => setBuffering(true)}
        onSeeking={() => setBuffering(true)}
        onSeeked={(event) => {
          if (event.currentTarget.readyState >= 3) setBuffering(false);
        }}
        onPlaying={() => setBuffering(false)}
        onCanPlay={() => setBuffering(false)}
      />

      {buffering && <div className="player-spinner" role="status" aria-label="Loading" />}

      {active.length > 0 && (
        <div
          className={`subtitle-box${controls || paused ? " raised" : ""}${furigana ? " furigana" : ""}${dual ? ` dual${swapped ? " swapped" : ""}` : ""}`}
          lang="ja"
          onMouseEnter={() => {
            keepOpen();
            if (pauseOnHover && videoRef.current && !videoRef.current.paused) {
              pausedByHover.current = true;
              videoRef.current.pause();
            }
          }}
          onMouseLeave={scheduleHide}
        >
          {active.map((cue) => {
            const key = cueKey(cue);
            return (
              <div key={key} className="subtitle-cue">
                {cue.text.split("\n").map((line, lineIndex) => {
                  // One span per character (hover lookup scans from it).
                  const char = (value: string, index: number) => {
                    const lit =
                      hover?.cueKey === key &&
                      hover.line === lineIndex &&
                      index >= hover.start &&
                      index < hover.start + hover.length;
                    return (
                      <span
                        key={index}
                        className={`sub-char${lit ? " lit" : ""}`}
                        onMouseEnter={(event) => scan(cue, lineIndex, line, index, event.currentTarget)}
                      >
                        {value}
                      </span>
                    );
                  };
                  const parts = furigana ? rubies.get(line) : undefined;
                  if (!parts) {
                    return (
                      <div key={lineIndex} className="subtitle-line">
                        {[...line].map(char)}
                      </div>
                    );
                  }
                  let offset = 0;
                  return (
                    <div key={lineIndex} className="subtitle-line">
                      {parts.map((part, partIndex) => {
                        const start = offset;
                        const chars = [...part.text];
                        offset += chars.length;
                        const spans = chars.map((value, i) => char(value, start + i));
                        return part.reading ? (
                          <ruby key={partIndex}>
                            {spans}
                            <rt>{part.reading}</rt>
                          </ruby>
                        ) : (
                          spans
                        );
                      })}
                    </div>
                  );
                })}
              </div>
            );
          })}
        </div>
      )}

      {dual && secondaryActive.length > 0 && (
        <div
          className={`subtitle-box secondary-box${swapped ? " swapped" : ""}${controls || paused ? " raised" : ""}`}
          title={secondary?.label}
        >
          {secondaryActive.map((cue) => (
            <div key={cueKey(cue)} className="subtitle-cue">
              {cue.text.split("\n").map((line, index) => (
                <div key={index} className="subtitle-line secondary-line">
                  {line}
                </div>
              ))}
            </div>
          ))}
        </div>
      )}

      {hover && (
        <div
          className="dict-popup"
          style={{ left: hover.left, top: hover.top }}
          onMouseEnter={keepOpen}
          onMouseLeave={scheduleHide}
          onClick={(event) => event.stopPropagation()}
          onWheel={(event) => event.stopPropagation()}
        >
          <DictionaryPopup
            result={hover.result}
            hasDictionaries={hasDictionaries}
            mined={mined}
            miningWord={miningWord}
            onMine={mineWord}
          />
          <div className="dict-popup-foot">
            <button className="ghost" disabled={mining} onClick={() => mine(hover.cue)}>
              ✎ Mine sentence only
            </button>
          </div>
        </div>
      )}

      {noSubtitles && (
        <div className="player-hint">
          No Japanese subtitles found.{" "}
          <button className="link" onClick={() => setSubsPanel(true)}>
            Search
          </button>{" "}
          or drop an .ass / .srt file here.
        </div>
      )}

      {secondaryPanel && (
        <div className="subs-panel secondary-panel" onClick={(event) => event.stopPropagation()}>
          <header>
            <strong>Second subtitles</strong>
            <button className="player-btn" onClick={() => setSecondaryPanel(false)} aria-label="Close">
              ✕
            </button>
          </header>

          <div className="panel-row">
            <label htmlFor="secondary-language">Language</label>
            <select
              id="secondary-language"
              value={secondaryLanguage ?? ""}
              onChange={(event) =>
                saveSecondary({ secondary_language: event.target.value || null }).catch((err) =>
                  showToast(String(err), true),
                )
              }
            >
              <option value="">Off</option>
              {languageGroups.map((group) => (
                <optgroup key={group.label} label={group.label}>
                  {group.list.map((language) => (
                    <option key={language.code} value={language.code} disabled={group.disabled}>
                      {language.name}
                      {group.machine && language.code === secondaryLanguage ? " · machine translated" : ""}
                    </option>
                  ))}
                </optgroup>
              ))}
            </select>
          </div>

          {showSecondary && secondary?.source === "machine" && (
            <div className="machine-note" role="note">
              <strong>Machine translated</strong>
              <span>
                No {languages.find((l) => l.code === secondaryLanguage)?.name ?? ""} subtitles exist for this video,
                so the Japanese is translated automatically. Expect some mistakes.
              </span>
            </div>
          )}

          {showSecondary && (
            <div className="panel-row">
              <span id="secondary-side">Show on</span>
              <div className="segmented" role="radiogroup" aria-labelledby="secondary-side">
                {[
                  { left: true, label: "Left" },
                  { left: false, label: "Right" },
                ].map((side) => (
                  <button
                    key={side.label}
                    role="radio"
                    aria-checked={swapped === side.left}
                    className={swapped === side.left ? "on" : ""}
                    onClick={() => secondaryOnLeft(side.left)}
                  >
                    {side.label}
                  </button>
                ))}
              </div>
            </div>
          )}

          {showSecondary && (
            <p className={`secondary-status${secondaryStatus === "none" ? " missing" : ""}`}>
              {secondaryStatus === "loading" && "Looking for subtitles…"}
              {secondaryStatus === "found" &&
                secondary &&
                (secondary.source === "track"
                  ? "From the video itself"
                  : secondary.source === "opensubtitles"
                    ? "From OpenSubtitles, synced to the audio"
                    : `Translated with ${translationService ?? "Google Translate or DeepL"}`)}
              {secondaryError && (
                <span className="secondary-error">
                  {secondaryStatus === "found" ? "Newer lines couldn't be translated: " : ""}
                  {secondaryError}
                </span>
              )}
              {secondaryStatus === "none" &&
                !secondaryError &&
                (machineTranslation ? (
                  "None for this video."
                ) : (
                  <>
                    None for this video.{" "}
                    <button className="link" onClick={openSettings}>
                      Machine translation is off in Settings
                    </button>
                  </>
                ))}
            </p>
          )}
        </div>
      )}

      {subsPanel && (
        <div className="subs-panel" onClick={(event) => event.stopPropagation()}>
          <header>
            <strong>字幕 Subtitles</strong>
            <button className="player-btn" onClick={() => setSubsPanel(false)}>
              ✕
            </button>
          </header>
          {(
            <>
              {matchLabel && <p className="subs-match">Matched: {matchLabel}</p>}
              <form
                className="subs-search"
                onSubmit={(event) => {
                  event.preventDefault();
                  searchSubtitles(subQuery, false);
                }}
              >
                <input
                  value={subQuery.title}
                  onChange={(event) => setSubQuery({ ...subQuery, title: event.target.value })}
                  placeholder="Title"
                  spellCheck={false}
                />
                <input
                  className="subs-episode"
                  type="number"
                  min={0}
                  value={subQuery.episode ?? ""}
                  onChange={(event) =>
                    setSubQuery({
                      ...subQuery,
                      episode: event.target.value === "" ? null : Number(event.target.value),
                    })
                  }
                  placeholder="Ep"
                />
                <button className="play" type="submit" disabled={subsBusy === "search"}>
                  {subsBusy === "search" ? "…" : "Search"}
                </button>
              </form>
              {subsError && <p className="subs-error">{subsError}</p>}
              {candidates && candidates.length === 0 && !subsError && <p className="muted">No results</p>}
              <ul className="subs-results">
                {candidates?.map((candidate) => (
                  <li key={candidate.url}>
                    <button
                      className={loadedSub === candidate.url ? "active" : ""}
                      disabled={subsBusy !== null}
                      onClick={() => loadSubtitle(candidate)}
                      title={candidate.entry}
                    >
                      <span className="subs-name">{candidate.file_name}</span>
                      <span className="muted subs-meta">
                        <span className="subs-source">{SUBTITLE_SOURCES[candidate.source] ?? candidate.source}</span>
                        {subsBusy === candidate.url
                          ? "loading…"
                          : loadedSub === candidate.url
                            ? "✓ loaded"
                            : candidate.archive
                              ? "zip"
                              : candidate.file_name.split(".").pop()}
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
              {!hasJimakuKey && (
                <p className="muted subs-foot">
                  More results with a free{" "}
                  <button className="link" onClick={openSettings}>
                    Jimaku key
                  </button>
                </p>
              )}
            </>
          )}
        </div>
      )}

      {syncing && (
        <div className="sync-status" role="status">
          <span className="spinner" />
          <span>
            Syncing subtitles ·{" "}
            {syncProgress < 1 ? `reading audio ${Math.round(syncProgress * 100)}%` : "matching…"}
          </span>
          <span className="sync-status-bar">
            <span style={{ width: `${Math.max(4, syncProgress * 100)}%` }} />
          </span>
        </div>
      )}

      {syncPanel && (
        <div className="subs-panel sync-panel" onClick={(event) => event.stopPropagation()}>
          <header>
            <strong>Subtitle timing</strong>
            <button className="player-btn" onClick={() => setSyncPanel(false)}>
              ✕
            </button>
          </header>
          <div className="sync-value">
            <input
              type="number"
              step={0.1}
              value={Math.round(offset * 100) / 100}
              onChange={(event) => {
                const next = Number(event.target.value) || 0;
                timingCause.current = "typed in timing panel";
                shiftSecondary(next - offset);
                setOffset(next);
              }}
              aria-label="Offset in seconds"
            />
            <span className="muted">s{scale !== 1 ? ` · ×${scale.toFixed(4)}` : ""}</span>
          </div>
          <div className="sync-buttons">
            {[-1, -0.1, 0.1, 1].map((delta) => (
              <button key={delta} className="player-btn" onClick={() => nudge(delta)}>
                {delta > 0 ? "+" : "−"}
                {Math.abs(delta)}s
              </button>
            ))}
          </div>
          <div className="sync-buttons">
            <button className="play" disabled={syncing || dialogue.length === 0} onClick={() => autoSync()}>
              {syncing ? "Analysing audio…" : "Auto-sync"}
            </button>
            <button
              className="ghost"
              onClick={() => {
                timingCause.current = "reset";
                setOffset(0);
                setScale(1);
                setSecondaryShift(0);
              }}
            >
              Reset
            </button>
          </div>
          <p className="muted sync-help">
            <kbd>Ctrl</kbd>+<kbd>←</kbd>/<kbd>→</kbd> when a line is spoken: snap previous/next line to now ·{" "}
            <kbd>[</kbd> <kbd>]</kbd> ±0.1s · positive = later
          </p>
        </div>
      )}

      {dragOver && <div className="drop-zone">Drop subtitle file</div>}
      {toast && <div className={`player-toast${toast.error ? " error" : ""}`}>{toast.text}</div>}

      <header className="player-top">
        <button className="player-btn" onClick={close} title="Close (Esc)">
          ✕
        </button>
        <span className="player-title" title={session.title}>
          {session.title}
        </span>
        <span className="player-chip" title="Video encoder">
          {session.encoder.hardware ? "HW" : "CPU"} · {session.encoder.name}
        </span>
      </header>

      <footer className="player-bar" onClick={(event) => event.stopPropagation()}>
        <div
          className="player-seek"
          ref={seekBarRef}
          onPointerMove={(event) => setSeekHover(seekPoint(event.clientX))}
          onPointerLeave={() => setSeekHover(null)}
        >
          <div className="player-seek-track">
            {loaded.map(([start, end]) => (
              <span
                key={start}
                className="player-seek-loaded"
                style={{
                  left: `${(start / session.duration) * 100}%`,
                  width: `${(Math.max(0, Math.min(end, session.duration) - start) / session.duration) * 100}%`,
                }}
              />
            ))}
            <span
              className="player-seek-played"
              style={{ width: `${(Math.min(scrub ?? time, session.duration) / session.duration) * 100}%` }}
            />
          </div>
          {(scrub != null || seekHover) && (
            <div
              className="player-seek-tip"
              style={{ left: scrub != null ? seekX(scrub) : seekHover!.x }}
            >
              {formatTime(scrub ?? seekHover!.time)}
            </div>
          )}
          <input
            type="range"
            min={0}
            max={session.duration}
            step={0.1}
            value={Math.min(scrub ?? time, session.duration)}
            onPointerDown={(event) => {
              // Our own maths, so the click lands exactly on the time shown.
              event.preventDefault();
              event.currentTarget.focus();
              const place = (clientX: number) => {
                const point = seekPoint(clientX);
                if (!point) return;
                scrubRef.current = point.time;
                setScrub(point.time);
              };
              place(event.clientX);
              const move = (e: PointerEvent) => place(e.clientX);
              // Jump once, where the drag ends (even if released off the bar).
              const release = () => {
                window.removeEventListener("pointermove", move);
                window.removeEventListener("pointerup", release);
                window.removeEventListener("pointercancel", release);
                const target = scrubRef.current;
                scrubRef.current = null;
                setScrub(null);
                if (target != null && videoRef.current) videoRef.current.currentTime = target;
              };
              window.addEventListener("pointermove", move);
              window.addEventListener("pointerup", release);
              window.addEventListener("pointercancel", release);
            }}
            onChange={(event) => {
              // Keyboard (arrow keys on the focused bar).
              if (scrubRef.current == null && videoRef.current) videoRef.current.currentTime = Number(event.target.value);
            }}
            aria-label="Seek"
          />
        </div>
        <div className="player-row">
          <button className="player-btn" onClick={togglePlay} title="Play/pause (Space)">
            {paused ? "▶" : "❚❚"}
          </button>
          <span className="player-time">
            {formatTime(scrub ?? time)} / {formatTime(session.duration)}
          </span>
          <button
            className="player-btn mine"
            disabled={mining}
            onClick={() => mine(currentLine())}
            title={`Mine current line (${MINE_KEY.toUpperCase()})`}
          >
            {mining ? "Mining…" : `✎ Mine line (${MINE_KEY.toUpperCase()})`}
          </button>

          <span className="player-spacer" />

          <button
            className={`player-btn${syncPanel ? " on" : ""}`}
            onClick={() => setSyncPanel((open) => !open)}
            title="Subtitle timing"
          >
            {syncing
              ? "Sync…"
              : offset !== 0 || scale !== 1
                ? `Sync ${offset >= 0 ? "+" : ""}${offset.toFixed(2)}s`
                : "Sync"}
          </button>
          <label className="player-toggle" title="Pause while the mouse is over the subtitles">
            <input
              type="checkbox"
              checked={pauseOnHover}
              onChange={(event) => setPauseOnHover(event.target.checked)}
            />
            hover pause
          </label>
          <select
            className="player-select"
            value={session.audio ?? ""}
            onChange={(event) => setTracks(Number(event.target.value), session.subtitle ?? null)}
            title="Audio track"
          >
            {session.info.audio.map((track) => (
              <option key={track.index} value={track.index}>
                🔊 {trackLabel(track)}
              </option>
            ))}
          </select>
          <select
            className="player-select"
            value={subtitleChoice}
            onChange={(event) =>
              event.target.value !== "external" &&
              setTracks(
                session.audio ?? null,
                event.target.value === "off" ? null : Number(event.target.value),
              )
            }
            title="Subtitles — or drop a file onto the player"
          >
            <option value="off">💬 Off</option>
            {session.info.subtitles.map((track) => (
              <option key={track.index} value={track.index}>
                💬 {trackLabel(track)}
              </option>
            ))}
            {session.external_subtitles && (
              <option value="external" title={externalName ?? undefined}>
                💬 {shortName(externalName)}
              </option>
            )}
          </select>
          <button
            className={`player-btn${subsPanel ? " on" : ""}`}
            onClick={() => setSubsPanel((open) => !open)}
            title="Find subtitles online"
          >
            {subsBusy === "search" ? "字幕…" : "字幕"}
          </button>
          <button
            className={`player-btn${showSecondary ? " on" : ""}`}
            onClick={() => setSecondaryPanel((open) => !open)}
            title={secondary ? `Second subtitles: ${secondary.label} (S)` : "Second subtitles (S)"}
            lang="ja"
          >
            訳
          </button>
          <button
            className={`player-btn${furigana ? " on" : ""}`}
            onClick={toggleFurigana}
            title={`Furigana ${furigana ? "on" : "off"} (R)`}
            lang="ja"
          >
            ふ
          </button>
          <button className="player-btn" onClick={toggleFullscreen} title="Fullscreen (F)">
            {fullscreen ? "⤡" : "⤢"}
          </button>
        </div>
      </footer>
    </div>
  );
}

/** A subtitle file name short enough for the track menu. */
function shortName(name: string | null): string {
  if (!name) return "Loaded file";
  const base = name.replace(/\.(ass|ssa|srt|vtt)$/i, "");
  return base.length > 32 ? `${base.slice(0, 31)}…` : base;
}
