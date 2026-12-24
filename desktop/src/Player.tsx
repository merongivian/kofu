import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import Hls from "hls.js";
import {
  DictionaryPopup,
  type Coverage,
  type LookupResult,
  type TargetWord,
  type TermGroup,
} from "./dictionary";
import SubtitleLines from "./overlay/SubtitleLines";
import { hoverOffset, useLookup, type Hover } from "./overlay/useLookup";
import { playWord } from "./wordAudio";
import { AiExplanation, EMPTY_EXPLANATION, useAiExplain, type Focus } from "./AiExplain";
import { cueKey, type Cue, type MineOutcome, type RubyPart, type ShowRef } from "./overlay/types";
import GlassSelect from "./GlassSelect";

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


const MINE_KEY = "b";
/** Phone-sized screens (iPhone portrait): the video on top, the subtitles as
 * a list under it. Wider screens (iPad, desktop) keep them over the video. */
const PHONE_QUERY = "(max-width: 600px)";
/** A phone on its side: subtitles over the video (Japanese, the translation
 * under it), a word's definitions or the AI in a panel on the right. */
const PHONE_LANDSCAPE_QUERY = "(max-height: 500px) and (orientation: landscape)";
/** On an iPhone (the rotate button; iPad turns by itself). */
const IPHONE = /iPhone/.test(navigator.userAgent);
/** No mouse or trackpad (iPhone, iPad by touch): tapping a word always
 * pauses, so the "hover pause" option isn't offered. */
const TOUCH_ONLY = window.matchMedia("(hover: none)").matches;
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

/** A card's show/season/episode from the player's identification. */
function showOf(identity: MediaIdentity | null): ShowRef | null {
  if (!identity?.title) return null;
  if (identity.kind === "movie") return { title: identity.title, movie: true };
  return {
    title: identity.title,
    season: identity.season ?? (identity.episode != null ? 1 : null),
    episode: identity.episode ?? null,
  };
}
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
  /** Which kinds of dictionaries are on (null until known). */
  const [coverage, setCoverage] = useState<Coverage | null>(null);
  const hasDictionaries = coverage === null || coverage.words || coverage.kanji;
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
  const [phone, setPhone] = useState(() => window.matchMedia(PHONE_QUERY).matches);
  useEffect(() => {
    const query = window.matchMedia(PHONE_QUERY);
    const update = () => setPhone(query.matches);
    query.addEventListener("change", update);
    return () => query.removeEventListener("change", update);
  }, []);
  const [phoneLand, setPhoneLand] = useState(() => window.matchMedia(PHONE_LANDSCAPE_QUERY).matches);
  useEffect(() => {
    const query = window.matchMedia(PHONE_LANDSCAPE_QUERY);
    const update = () => setPhoneLand(query.matches);
    query.addEventListener("change", update);
    return () => query.removeEventListener("change", update);
  }, []);
  /** iPhone on its side with the camera cut-out on the right (turned
   * clockwise): the lookup panel opens on the left, away from it. */
  const [notchRight, setNotchRight] = useState(false);
  useEffect(() => {
    const update = () => {
      // iOS: window.orientation is -90 when turned clockwise (top on the right).
      const legacy = (window as unknown as { orientation?: number }).orientation;
      const angle = typeof legacy === "number" ? (legacy + 360) % 360 : screen.orientation?.angle ?? 0;
      setNotchRight(angle === 270);
    };
    update();
    window.addEventListener("orientationchange", update);
    screen.orientation?.addEventListener?.("change", update);
    return () => {
      window.removeEventListener("orientationchange", update);
      screen.orientation?.removeEventListener?.("change", update);
    };
  }, []);
  /** iPhone on its side (not the portrait list layout). */
  const land = phoneLand && !phone;
  /** Any iPhone layout: options in the ⚙ sheet, lookups beside the video. */
  const compact = phone || land;
  /** iPhone: the ⚙ sheet with the player's options. */
  const [gearOpen, setGearOpen] = useState(false);
  /** The ⚙ sheet's page: its list, or one option opened from it. */
  const [gearPage, setGearPage] = useState<"main" | "search" | "translation" | "timing">("main");
  /** Back on the sheet's list from an option (it slides back in). */
  const [gearBack, setGearBack] = useState(false);
  const sheetTouch = useRef<number | null>(null);
  /** iPhone: the subtitle list keeps the current line in view (off once
   * scrolled by hand, back with "Back to now" or on play). */
  const [follow, setFollow] = useState(true);
  const listRef = useRef<HTMLDivElement>(null);

  const videoRef = useRef<HTMLVideoElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const resumeAt = useRef(0);
  const pausedByHover = useRef(false);
  const hideTimer = useRef<number | undefined>(undefined);
  const toastTimer = useRef<number | undefined>(undefined);
  /** Set after its definition; lets earlier callbacks trigger sync. */
  const afterSubtitlesLoadedRef = useRef<((name: string) => void) | null>(null);

  // Dictionary hover over the subtitles (shared with the streaming-page overlay).
  const lookupWord = useCallback((text: string) => invoke<LookupResult>("dictionary_lookup", { text }), []);
  const {
    hover,
    setHover,
    scan,
    hide: hideLookup,
    scheduleHide,
    keepOpen,
  } = useLookup({
    stage: stageRef,
    lookup: lookupWord,
    hasDictionaries,
    // A video paused by hovering the subtitles plays on when the popup closes.
    onHide: () => {
      if (pausedByHover.current) {
        pausedByHover.current = false;
        videoRef.current?.play().catch(() => {});
      }
    },
  });

  const showToast = useCallback((text: string, error = false) => {
    setToast({ text, error });
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), error ? 6000 : 2500);
  }, []);

  useEffect(() => {
    invoke<Coverage>("dictionary_coverage")
      .then(setCoverage)
      .catch(() => {});
    invoke<{ word?: string | null }[]>("list_mined_cards")
      .then((cards) => setMined(new Set(cards.flatMap((c) => (c.word ? [c.word] : [])))))
      .catch(() => {});
  }, []);

  // --------------------------------------------------------------- source --
  /** Bumped to load the video again (see `revive`). */
  const [reloads, setReloads] = useState(0);
  /** Whether the video starts playing once loaded (a revived one stays paused
   * unless it was playing). */
  const playOnLoad = useRef(true);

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
      if (playOnLoad.current) video.play().catch(() => setPaused(true));
      else setPaused(true);
      playOnLoad.current = true;
    };
    video.addEventListener("loadedmetadata", onLoaded, { once: true });

    return () => {
      video.removeEventListener("loadedmetadata", onLoaded);
      hls?.destroy();
      video.removeAttribute("src");
      video.load();
    };
  }, [session.playlist_url, showToast, reloads]);

  /** Load the video again where it was: after the iPad slept (iOS drops the
   * video's decoder, leaving a black picture that won't play) or a playback
   * error. The app's local servers are made to listen again first. */
  const lastRevive = useRef(0);
  /** Where the video last really was: iOS resets a dropped video to 0:00,
   * so a reload goes back here instead. */
  const lastGood = useRef(0);
  useEffect(() => {
    const video = videoRef.current;
    if (!video) return;
    const onTime = () => {
      if (video.currentTime > 0.5 && !video.error) lastGood.current = video.currentTime;
    };
    video.addEventListener("timeupdate", onTime);
    return () => video.removeEventListener("timeupdate", onTime);
  }, []);
  const revive = useCallback(
    async (play: boolean) => {
      const video = videoRef.current;
      if (!video || Date.now() - lastRevive.current < 4000) return;
      lastRevive.current = Date.now();
      await invoke("wake_servers").catch(() => {});
      resumeAt.current = lastGood.current || resumeAt.current;
      playOnLoad.current = play;
      // The video server may be on another port now: take its new address.
      const view = await invoke<SessionView>("player_view", { id: session.id }).catch(() => null);
      if (view && view.playlist_url !== session.playlist_url) setSession(view);
      else setReloads((n) => n + 1);
    },
    [session.id, session.playlist_url],
  );

  // Back from sleep or the background (more than a few seconds): reload, to
  // be sure the picture comes back. A playback error: reload too.
  useEffect(() => {
    const video = videoRef.current;
    let hiddenAt = 0;
    const onVisibility = () => {
      if (document.visibilityState === "hidden") {
        hiddenAt = Date.now();
        return;
      }
      if (hiddenAt && Date.now() - hiddenAt > 5000) revive(false);
      hiddenAt = 0;
    };
    const onError = () => revive(!(videoRef.current?.paused ?? true));
    document.addEventListener("visibilitychange", onVisibility);
    video?.addEventListener("error", onError);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      video?.removeEventListener("error", onError);
    };
  }, [revive]);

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

  /** What's playing, as identified for the subtitle search (cards record it). */
  const identityRef = useRef<MediaIdentity | null>(null);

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
        identityRef.current = result.identity;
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
      identityRef.current = view.identity;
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
        identityRef.current = prepared.search.identity;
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

  /** The Japanese lines and their timing now (for lining the second ones
   * up), kept in refs so the second subtitles aren't loaded again when they
   * change. */
  const timingRef = useRef({ offset, scale });
  timingRef.current = { offset, scale };
  const dialogueRef = useRef(dialogue);
  dialogueRef.current = dialogue;

  /** Line downloaded second subtitles up: with the Japanese lines (in time
   * with the video: `timing`, else as they are now) and with the audio,
   * the Japanese first when they were just synced. True when one was sure
   * enough to apply; each try goes in the playback log. */
  const syncSecondary = useCallback(
    async (around: number, japaneseFirst = false, timing?: { offset: number; scale: number }) => {
      type Sync = { offset: number; scale: number; confidence: number; confident: boolean };
      const t = timing ?? timingRef.current;
      const japanese = dialogueRef.current.map((c) => [c.start * t.scale + t.offset, c.end * t.scale + t.offset]);
      const byJapanese = () =>
        japanese.length >= 5 ? invoke<Sync>("secondary_align", { id: session.id, japanese }) : Promise.reject("no Japanese lines");
      const byAudio = () => invoke<Sync>("secondary_autosync", { id: session.id, around });
      const tries: [string, () => Promise<Sync>][] = japaneseFirst
        ? [["with the Japanese", byJapanese], ["with the audio", byAudio]]
        : [["with the audio", byAudio], ["with the Japanese", byJapanese]];
      for (const [how, run] of tries) {
        try {
          const result = await run();
          playbackLog(
            `second subtitles sync ${how}: offset ${result.offset.toFixed(2)} scale ${result.scale} confidence ${result.confidence.toFixed(1)}${result.confident ? "" : " (not sure: not applied)"}`,
          );
          if (result.confident) {
            setSecondarySync({ offset: result.offset, scale: result.scale });
            setSecondaryShift(0);
            return true;
          }
        } catch (err) {
          playbackLog(`second subtitles sync ${how} failed: ${err}`);
        }
      }
      return false;
    },
    [playbackLog, session.id],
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

  // ------------------------------------------------------------- Ask AI --
  // A subtitle line explained by the user's AI services, in a panel on the
  // right (the video pauses; the Japanese line moves left of the panel).
  const ai = useAiExplain(useCallback((message: string) => showToast(message, true), [showToast]));
  /** The line the AI panel is about (its key), or none. */
  const [aiFor, setAiFor] = useState<{ key: string; cue: Cue } | null>(null);
  /** The video was playing when asked: it plays on when the panel closes. */
  const aiResume = useRef(false);
  /** The line's translation under the explanation: its second subtitles,
   * else machine translation. */
  const [aiTranslation, setAiTranslation] = useState<{ key: string; text: string; by: string } | null>(null);

  const askLine = useCallback(
    (cue: Cue | null, focus: Focus = null) => {
      if (!cue) return;
      const video = videoRef.current;
      if (!aiFor) {
        // Paused by hovering the line (a mouse): it was playing, so it plays
        // on when the panel closes, not when the dictionary does.
        aiResume.current = pausedByHover.current || (!!video && !video.paused);
        pausedByHover.current = false;
      }
      video?.pause();
      hideLookup();
      const key = cueKey(cue);
      setAiFor({ key, cue });
      const text = cue.text.replace(/\n/g, "");
      // What was said before it (nothing after: no spoilers), the line marked.
      const index = dialogue.indexOf(cue);
      const before = index > 0 ? dialogue.slice(Math.max(0, index - 15), index).map((c) => c.text.replace(/\n/g, " ")) : [];
      const show = showOf(identityRef.current);
      const part = show && !show.movie && show.episode != null ? `Season ${show.season ?? 1}, episode ${show.episode}` : "";
      ai.ask(key, { kind: "video", title: show?.title ?? "", part, text, context: [...before, `>>> ${text} <<<`] }, focus);
      const pair = secondaryPairs?.byJapanese.get(cue);
      if (pair?.length) {
        setAiTranslation({ key, text: pair.map((c) => c.text.replace(/\n/g, " ")).join(" "), by: secondary?.label ?? "Second subtitles" });
      } else {
        setAiTranslation(null);
        invoke<{ translations: string[]; service: string; language: string }>("manga_translate", { lines: [text] })
          .then((result) => setAiTranslation({ key, text: result.translations[0] ?? "", by: `${result.service} · ${result.language}` }))
          .catch(() => {});
      }
    },
    [ai, aiFor, dialogue, hideLookup, secondary, secondaryPairs],
  );

  /** "Ask AI" in the dictionary: the looked-up word, in its line. */
  const askAboutWord = useCallback(
    (word: Hover) => {
      const at = [...word.cue.text].slice(0, hoverOffset(word)).filter((c) => c !== "\n").length;
      askLine(word.cue, [at, at + word.length]);
    },
    [askLine],
  );

  const closeAi = useCallback(() => {
    setAiFor(null);
    if (aiResume.current) {
      aiResume.current = false;
      videoRef.current?.play().catch(() => {});
    }
  }, []);

  // iPhone: the subtitle list follows playback, the line playing a third
  // down the list (as the lyrics in Music), so the lines before it show too.
  const nowCue = currentLine();
  const nowIndex = nowCue ? dialogue.indexOf(nowCue) : -1;
  useEffect(() => {
    if (!phone || !follow || hover || aiFor || nowIndex < 0) return;
    const list = listRef.current;
    const row = list?.querySelector<HTMLElement>(`[data-index="${nowIndex}"]`);
    if (!list || !row) return;
    list.scrollTo({ top: Math.max(0, row.offsetTop - list.clientHeight / 3), behavior: "smooth" });
  }, [phone, follow, hover, aiFor, nowIndex]);

  /** iPhone: a tapped word pauses the video while its definitions show. */
  const phoneScan = useCallback(
    (...args: Parameters<typeof scan>) => {
      videoRef.current?.pause();
      scan(...args);
    },
    [scan],
  );

  // iPhone: the panels open as pages of the ⚙ sheet (whatever opened them).
  useEffect(() => {
    if (!compact) return;
    const page = subsPanel ? "search" : secondaryPanel ? "translation" : syncPanel ? "timing" : null;
    if (!page) return;
    setSubsPanel(false);
    setSecondaryPanel(false);
    setSyncPanel(false);
    setGearPage(page);
    setGearOpen(true);
  }, [compact, subsPanel, secondaryPanel, syncPanel]);

  // iPhone: the status bar and home indicator hide like in video apps: all
  // the time on its side (they'd sit on the top bar), upright while playing
  // with the controls away. Back when the player closes.
  const barsHidden = land || (phone && !paused && !controls);
  useEffect(() => {
    invoke("set_status_bar_hidden", { hidden: barsHidden }).catch(() => {});
  }, [barsHidden]);
  useEffect(() => () => void invoke("set_status_bar_hidden", { hidden: false }).catch(() => {}), []);

  // A video opening pauses the music (see MusicPage).
  useEffect(() => {
    window.dispatchEvent(new Event("kofu:pause-music"));
  }, []);

  // iPhone: the rest of the app stays upright; the player turns with the
  // phone, or with its rotate button (like YouTube's), and turns back on close.
  useEffect(() => {
    invoke("set_orientation", { mode: "free" }).catch(() => {});
    return () => void invoke("set_orientation", { mode: "portrait" }).catch(() => {});
  }, []);
  const rotate = useCallback(() => {
    invoke("set_orientation", { mode: land ? "upright" : "landscape" }).catch(() => {});
  }, [land]);

  /** iPhone: back from the dictionary or the AI to the subtitle list. */
  const backToList = useCallback(() => {
    hideLookup();
    aiResume.current = false;
    setAiFor(null);
    // iPhone (either way): going back plays on (as the ▶ would).
    videoRef.current?.play().catch(() => {});
  }, [hideLookup]);

  /** The Japanese line said at `at` seconds (for the seek preview). */
  const lineAt = useCallback(
    (at: number): string | null => {
      const cue = dialogue.find((c) => c.start * scale + offset <= at && at < c.end * scale + offset);
      return cue ? cue.text.replace(/\n/g, " ") : null;
    },
    [dialogue, offset, scale],
  );

  const mine = useCallback(
    async (cue: Cue | null, target?: TargetWord) => {
      const video = videoRef.current;
      if (!cue || !video) {
        showToast("No subtitle line to mine yet", true);
        return;
      }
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
            show: showOf(identityRef.current),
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
          // Second subtitles: drop manual shifts, re-sync a downloaded file
          // (with the Japanese, now in time, first).
          setSecondaryShift(0);
          const drift = result.scale !== 1 ? " (fps corrected)" : "";
          const synced = `Synced: ${result.offset >= 0 ? "+" : ""}${result.offset.toFixed(2)}s${drift}`;
          if (secondarySource.current === "opensubtitles") {
            const second = await syncSecondary(video?.currentTime ?? 0, true, { offset: result.offset, scale: result.scale });
            showToast(second ? `${synced} · second subtitles too` : `${synced} · couldn't sync the second subtitles`, !second);
          } else {
            showToast(synced);
          }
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
      // A video that can't play any more (iOS dropped it while asleep):
      // load it again where it was, playing.
      video.play().catch(() => revive(true));
      window.setTimeout(() => {
        const v = videoRef.current;
        if (v && (v.error || v.readyState === 0)) revive(true);
      }, 4000);
    } else video.pause();
  }, [revive]);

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

  const wake = useCallback((ms = 2500) => {
    setControls(true);
    window.clearTimeout(hideTimer.current);
    hideTimer.current = window.setTimeout(() => {
      if (!videoRef.current?.paused) setControls(false);
    }, ms);
  }, []);

  // ------------------------------------------------------------ touch taps --
  // Like phone and tablet video apps: a tap shows or hides the controls (it
  // doesn't pause); a double tap on the left or right side skips back or
  // forward 10 s, each further quick tap there adding 10 s more. Taps on the
  // subtitles never get here (they look words up).
  const [skipFlash, setSkipFlash] = useState<{ side: "back" | "forward"; seconds: number; key: number } | null>(null);
  const skipFlashTimer = useRef<number | undefined>(undefined);
  const lastTap = useRef<{ at: number; side: "back" | "middle" | "forward" } | null>(null);
  const skipStreak = useRef<{ side: "back" | "forward"; seconds: number; at: number } | null>(null);
  const singleTap = useRef<number | undefined>(undefined);
  /** The last press was a finger: the click the browser adds after it is ignored. */
  const touched = useRef(false);

  const skip = useCallback(
    (side: "back" | "forward") => {
      const now = Date.now();
      const streak = skipStreak.current;
      const seconds = streak && streak.side === side && now - streak.at < 900 ? streak.seconds + SKIP_SECONDS : SKIP_SECONDS;
      skipStreak.current = { side, seconds, at: now };
      seekBy(side === "back" ? -SKIP_SECONDS : SKIP_SECONDS);
      setSkipFlash({ side, seconds, key: now });
      window.clearTimeout(skipFlashTimer.current);
      skipFlashTimer.current = window.setTimeout(() => setSkipFlash(null), 800);
    },
    [seekBy],
  );

  const onVideoTap = useCallback(
    (event: React.PointerEvent<HTMLVideoElement>) => {
      if (event.pointerType !== "touch") return;
      touched.current = true;
      const box = event.currentTarget.getBoundingClientRect();
      const x = (event.clientX - box.left) / box.width;
      const side = x < 0.35 ? "back" : x > 0.65 ? "forward" : "middle";
      const now = Date.now();
      const last = lastTap.current;
      lastTap.current = { at: now, side };
      if (side !== "middle") {
        const streak = skipStreak.current;
        // A second tap on the same side, or another while skipping there.
        const double = last && last.side === side && now - last.at < 320;
        const continuing = streak && streak.side === side && now - streak.at < 900;
        if (double || continuing) {
          window.clearTimeout(singleTap.current);
          skip(side);
          return;
        }
      }
      // A single tap (once it's clear no second one follows).
      window.clearTimeout(singleTap.current);
      singleTap.current = window.setTimeout(
        () => {
          // iPhone (either way): a tap on the video plays or pauses (playing
          // closes the definitions or the AI); pausing shows the controls.
          if (compact) togglePlay();
          else if (hover && !compact) hideLookup();
          else if (aiFor && !compact) closeAi();
          else if (controls && !videoRef.current?.paused) {
            window.clearTimeout(hideTimer.current);
            setControls(false);
          } else wake(4000);
        },
        side === "middle" ? 0 : 320,
      );
    },
    [aiFor, closeAi, compact, controls, hideLookup, hover, land, skip, togglePlay, wake],
  );

  const mineWord = useCallback(
    async (group: TermGroup) => {
      if (!hover) return;
      setMiningWord(`${group.expression}|${group.reading}`);
      const start = hoverOffset(hover);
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
        else if (aiFor) closeAi();
        else if (fullscreen) toggleFullscreen();
        else close();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [aiFor, alignTo, close, closeAi, currentLine, fullscreen, hideLookup, hover, mine, nudge, seekBy, toggleFullscreen, toggleFurigana, toggleSecondary, togglePlay, wake]);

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

  const audioSelect = (className: string) => (
    <GlassSelect
      className={className}
      value={session.audio ?? ""}
      onChange={(event) => setTracks(Number(event.target.value), session.subtitle ?? null)}
      title="Audio track"
    >
      {session.info.audio.map((track) => (
        <option key={track.index} value={track.index}>
          🔊 {trackLabel(track)}
        </option>
      ))}
    </GlassSelect>
  );

  const subtitleSelect = (className: string) => (
    <GlassSelect
      className={className}
      value={subtitleChoice}
      onChange={(event) =>
        event.target.value !== "external" &&
        setTracks(session.audio ?? null, event.target.value === "off" ? null : Number(event.target.value))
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
    </GlassSelect>
  );

  // The panels' contents: popovers on iPad and desktop, pages of the ⚙
  // sheet on an iPhone.
  const secondaryBody = (
    <>

          <div className="panel-row">
            <label htmlFor="secondary-language">Language</label>
            <GlassSelect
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
            </GlassSelect>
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

          {showSecondary && !phone && (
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
    </>
  );

  const searchBody = (
    <>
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
    </>
  );

  const syncBody = (
    <>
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
    </>
  );

  // iPhone: a word's definitions and the AI's explanation (over the list
  // when upright, in a panel right of the video on its side).
  const lookupViews = (
    <>
          {/* A word's definitions, over the list (which keeps its place). */}
          {hover && !aiFor && (
            <div className="phone-view">
              <div className="phone-view-head">
                <button className="phone-back" onClick={backToList}>
                  {phone ? "‹ Subtitles" : "‹ Back"}
                </button>
              </div>
              {/* The sentence stays in sight, the word marked; another word
                  in it can be tapped too. */}
              <div className="phone-sentence" lang="ja">
                <SubtitleLines cues={[hover.cue]} rubies={furigana ? rubies : null} lit={hover} onScan={phoneScan} tapOnly />
                {(() => {
                  const pair = secondaryPairs?.byJapanese.get(hover.cue);
                  return pair?.length ? (
                    <div className="phone-line-translation" lang="en">
                      {pair.map((line) => line.text.replace(/\n/g, " ")).join(" ")}
                    </div>
                  ) : null;
                })()}
                {ai.ready && hover.result && hover.result.groups.length > 0 && (
                  <button className="phone-chip phone-sentence-ai" lang="en" onClick={() => askAboutWord(hover)}>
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
          )}

          {/* The AI's explanation, over the list; its sentence (with the part
              asked about) stays at the top. */}
          {aiFor && (
            <div className="phone-view">
              <div className="phone-view-head">
                <button className="phone-back" onClick={backToList}>
                  {phone ? "‹ Subtitles" : "‹ Back"}
                </button>
              </div>
              <AiExplanation
                className="phone-ai"
                explanation={ai.explanations[aiFor.key] ?? EMPTY_EXPLANATION}
                translation={aiTranslation?.key === aiFor.key ? aiTranslation : undefined}
                onClose={backToList}
                choices={ai.choices}
                onPick={(index) => ai.pick(index, aiFor.key)}
                text={aiFor.cue.text.replace(/\n/g, "")}
                onAsk={(focus) => ai.ask(aiFor.key, undefined, focus)}
              />
            </div>
          )}
    </>
  );

  const noSubtitles =
    !session.external_subtitles && session.subtitle == null && subsBusy === null && !subsPanel;

  return (
    <div
      className={`player${controls || paused ? "" : " idle"}${aiFor ? " ai-open" : ""}${phone ? " phone" : ""}${land ? " phone-land" : ""}${land && (hover || aiFor) ? " side-open" : ""}${land && notchRight ? " side-left" : ""}`}
      ref={stageRef}
      // iPhone (either way): taps on the video bring the controls back. iOS
      // fakes a mouse move on every tap, and showing the controls then drops
      // that tap (a word would need two).
      onMouseMove={compact ? undefined : () => wake()}
    >
      {/* The video and everything over it: the whole screen, except on an
          iPhone, where it's the top and the subtitles are listed under it. */}
      <div className="player-stage">
      <video
        ref={videoRef}
        className="player-video"
        playsInline
        onPointerUp={onVideoTap}
        onClick={() => {
          // A finger's tap was handled on release (see `onVideoTap`).
          if (touched.current) {
            touched.current = false;
            return;
          }
          if (hover) hideLookup();
          else if (aiFor) closeAi();
          else togglePlay();
        }}
        onDoubleClick={() => {
          if (!touched.current) toggleFullscreen();
        }}
        onPlay={() => {
          setPaused(false);
          if (compact) {
            // iPhone: playing again closes the definitions or the AI (and the
            // list, when upright, follows the video again).
            if (hover) hideLookup();
            aiResume.current = false;
            setAiFor(null);
            setFollow(true);
          }
          // Playing: the controls fade after a moment (a tap brings them back).
          wake(3000);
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

      {/* A big play/pause button in the middle: while paused, and on touch
          screens whenever the controls are up (skipping is a double tap on
          either side). Hidden while a word is looked up (the popup has the
          stage). */}
      {/* Not on an iPhone on its side: it would sit on the subtitles (the
          bar's small ▶ plays there). */}
      {!land && (controls || paused) && !buffering && (!hover || phone) && (
        <div className={`player-center${paused ? " paused" : ""}`}>
          <button
            className="center-btn play"
            onClick={(event) => {
              event.stopPropagation();
              togglePlay();
              wake(4000);
            }}
            aria-label={paused ? "Play" : "Pause"}
          >
            {paused ? <PlayIcon /> : <PauseIcon />}
          </button>
        </div>
      )}

      {skipFlash && (
        <div key={skipFlash.key} className={`skip-flash ${skipFlash.side}`} aria-live="polite">
          <span className="skip-flash-arrows">{skipFlash.side === "back" ? "«" : "»"}</span>
          {skipFlash.seconds} s
        </div>
      )}

      {!phone && !(land && (hover || aiFor)) && active.length > 0 && (
        <div
          className={`subtitle-box${furigana ? " furigana" : ""}${dual && !land ? ` dual${swapped ? " swapped" : ""}` : ""}`}
          lang="ja"
          // Not on an iPhone on its side: iOS fakes the hover on the first
          // tap, and as it shows the controls, it drops that tap (a word
          // would need two).
          onMouseEnter={
            land
              ? undefined
              : () => {
                  keepOpen();
                  if ((pauseOnHover || TOUCH_ONLY) && videoRef.current && !videoRef.current.paused) {
                    pausedByHover.current = true;
                    videoRef.current.pause();
                  }
                }
          }
          onMouseLeave={land ? undefined : scheduleHide}
        >
          <SubtitleLines
            cues={active}
            rubies={furigana ? rubies : null}
            lit={hover}
            onScan={land ? phoneScan : scan}
            // iPhone on its side: look up when the finger lifts, else the
            // lift lands on the video (the subtitles hide for the panel) and
            // closes it again.
            tapOnly={land}
          />
          {/* iPhone on its side: the translation under the Japanese. */}
          {land &&
            dual &&
            secondaryActive.map((cue) => (
              <div key={cueKey(cue)} className="subtitle-line secondary-line" lang="en">
                {cue.text.replace(/\n/g, " ")}
              </div>
            ))}
          {ai.ready && !aiFor && !land && (paused || controls) && (
            // The line explained by the AI (the panel on the right).
            <button
              className="ai-round-btn sub-ask-ai"
              onClick={() => askLine(active[active.length - 1])}
              title="Ask AI about this line"
              aria-label="Ask AI about this line"
            >
              ✦ Ask AI
            </button>
          )}
        </div>
      )}

      {!compact && aiFor && (
        <AiExplanation
          className="player-ai-panel"
          explanation={ai.explanations[aiFor.key] ?? EMPTY_EXPLANATION}
          translation={aiTranslation?.key === aiFor.key ? aiTranslation : undefined}
          onClose={closeAi}
          choices={ai.choices}
          onPick={(index) => ai.pick(index, aiFor.key)}
          text={aiFor.cue.text.replace(/\n/g, "")}
          onAsk={(focus) => ai.ask(aiFor.key, undefined, focus)}
        />
      )}

      {!compact && dual && secondaryActive.length > 0 && (
        <div
          className={`subtitle-box secondary-box${swapped ? " swapped" : ""}`}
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

      {!compact && hover && (
        <div
          className={`dict-popup${hover.below ? " below" : ""}`}
          style={{ left: hover.left, top: hover.top, maxHeight: hover.maxHeight }}
          onMouseEnter={keepOpen}
          onMouseLeave={scheduleHide}
          onClick={(event) => event.stopPropagation()}
          onWheel={(event) => event.stopPropagation()}
        >
          <DictionaryPopup
            result={hover.result}
            coverage={coverage}
            mined={mined}
            miningWord={miningWord}
            onMine={mineWord}
            onPlay={(group) => playWord(group.expression, group.reading)}
          />
          {ai.ready && hover.result && hover.result.groups.length > 0 && (
          <div className="dict-popup-foot">
            {ai.ready && hover.result && hover.result.groups.length > 0 && (
              <button className="dict-ask-ai" onClick={() => askAboutWord(hover)}>
                ✦ Ask AI
              </button>
            )}
          </div>
          )}
        </div>
      )}

      {noSubtitles && !phone && (
        <div className="player-hint">
          No Japanese subtitles found.{" "}
          <button className="link" onClick={() => setSubsPanel(true)}>
            Search
          </button>{" "}
          or drop an .ass / .srt file here.
        </div>
      )}

      {secondaryPanel && !compact && (
        <div className="subs-panel secondary-panel" onClick={(event) => event.stopPropagation()}>
          <header>
            <strong>Second subtitles</strong>
            <button className="player-btn" onClick={() => setSecondaryPanel(false)} aria-label="Close">
              ✕
            </button>
          </header>
          {secondaryBody}
        </div>
      )}

      {subsPanel && !compact && (
        <div className="subs-panel" onClick={(event) => event.stopPropagation()}>
          <header>
            <strong>Subtitles</strong>
            <button className="player-btn" onClick={() => setSubsPanel(false)}>
              ✕
            </button>
          </header>
          {searchBody}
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

      {syncPanel && !compact && (
        <div className="subs-panel sync-panel" onClick={(event) => event.stopPropagation()}>
          <header>
            <strong>Subtitle timing</strong>
            <button className="player-btn" onClick={() => setSyncPanel(false)}>
              ✕
            </button>
          </header>
          {syncBody}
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
        {compact && (
          <button className="player-btn" onClick={() => setGearOpen(true)} aria-label="Player settings">
            ⚙
          </button>
        )}
      </header>

      <footer className="player-bar" onClick={(event) => event.stopPropagation()}>
        <div
          className={`player-seek${scrub != null ? " scrubbing" : ""}`}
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
          {/* Our own knob, so it sits on the line the same on every screen. */}
          <span className="player-seek-knob" style={{ left: seekX(scrub ?? time) }} />
          {(scrub != null || seekHover) && (
            <div
              className={`player-seek-tip${scrub != null && lineAt(scrub) ? " with-line" : ""}`}
              style={{
                left:
                  scrub != null && lineAt(scrub)
                    ? // Wide with a line: kept inside the bar's ends.
                      Math.min(Math.max(seekX(scrub), 160), (seekBarRef.current?.clientWidth ?? 0) - 160)
                    : scrub != null
                      ? seekX(scrub)
                      : seekHover!.x,
              }}
            >
              {/* Dragging: the line said there, to find a scene by its words. */}
              {scrub != null && lineAt(scrub) && (
                <span className="player-seek-line" lang="ja">
                  {lineAt(scrub)}
                </span>
              )}
              <span className="player-seek-time">{formatTime(scrub ?? seekHover!.time)}</span>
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
              // A finger seeks by dragging only: a tap on the bar (say, to
              // bring the controls up) doesn't jump. A mouse click jumps.
              const finger = event.pointerType === "touch";
              const startX = event.clientX;
              if (finger) wake(4000);
              else place(event.clientX);
              const move = (e: PointerEvent) => {
                if (finger && scrubRef.current == null && Math.abs(e.clientX - startX) < 6) return;
                place(e.clientX);
              };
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
          {!TOUCH_ONLY && (
            <label className="player-toggle" title="Pause while the mouse is over the subtitles">
              <input
                type="checkbox"
                checked={pauseOnHover}
                onChange={(event) => setPauseOnHover(event.target.checked)}
              />
              hover pause
            </label>
          )}
          {audioSelect("player-select")}
          {subtitleSelect("player-select")}
          <button
            className={`player-btn${subsPanel ? " on" : ""}`}
            onClick={() => setSubsPanel((open) => !open)}
            title="Find subtitles online"
          >
            {subsBusy === "search" ? "Subtitles…" : "Subtitles"}
          </button>
          <button
            className={`player-btn${showSecondary ? " on" : ""}`}
            onClick={() => setSecondaryPanel((open) => !open)}
            title={secondary ? `Second subtitles: ${secondary.label} (S)` : "Second subtitles (S)"}
          >
            Translation
          </button>
          <button
            className={`player-btn${furigana ? " on" : ""}`}
            onClick={toggleFurigana}
            title={`Furigana ${furigana ? "on" : "off"} (R)`}
          >
            Furigana
          </button>
          <button className="player-btn" onClick={toggleFullscreen} title="Fullscreen (F)">
            {fullscreen ? "⤡" : "⤢"}
          </button>
          {IPHONE && compact && (
            <button
              className="player-btn player-rotate"
              onClick={rotate}
              title={land ? "Upright" : "On its side"}
              aria-label={land ? "Turn upright" : "Turn on its side"}
            >
              <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
                {land ? (
                  <path d="M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5" />
                ) : (
                  <path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5" />
                )}
              </svg>
            </button>
          )}
        </div>
      </footer>
      </div>

      {phone && (
        <div className={`phone-panel${furigana ? " furigana" : ""}`}>
          <div
            ref={listRef}
            className="phone-subs"
            onTouchMove={() => setFollow(false)}
            onWheel={() => setFollow(false)}
          >
            {dialogue.length === 0 && (
              <p className="phone-empty">
                {subsBusy === "search" ? (
                  "Looking for subtitles…"
                ) : (
                  <>
                    No Japanese subtitles.{" "}
                    <button className="link" onClick={() => setSubsPanel(true)}>
                      Search
                    </button>
                  </>
                )}
              </p>
            )}
            {dialogue.map((cue, index) => {
              const now = index === nowIndex;
              const translation = secondaryPairs?.byJapanese.get(cue);
              return (
                <div key={cueKey(cue)} data-index={index} className={`phone-line${now ? " now" : ""}`} lang="ja">
                  {/* Jump here (playing on if it was playing); the words are for lookups. */}
                  <button
                    className="phone-line-time"
                    lang="en"
                    onClick={() => {
                      const video = videoRef.current;
                      if (video) video.currentTime = cue.start * scale + offset + 0.01;
                      setFollow(true);
                    }}
                    aria-label={`Play from ${formatTime(Math.max(0, cue.start * scale + offset))}`}
                  >
                    {formatTime(Math.max(0, cue.start * scale + offset))}
                  </button>
                  <div className="phone-line-body">
                  <SubtitleLines
                    cues={[cue]}
                    rubies={furigana ? rubies : null}
                    lit={null}
                    onScan={phoneScan}
                    tapOnly
                  />
                  {translation?.length ? (
                    <div className="phone-line-translation" lang="en">
                      {translation.map((line) => line.text.replace(/\n/g, " ")).join(" ")}
                    </div>
                  ) : null}
                  {now && ai.ready && (
                    <div className="phone-line-actions" lang="en">
                      {ai.ready && (
                        <button className="phone-chip" onClick={() => askLine(cue)}>
                          ✦ Ask AI
                        </button>
                      )}
                    </div>
                  )}
                  </div>
                </div>
              );
            })}
          </div>

          {!follow && !hover && !aiFor && nowIndex >= 0 && (
            <button className="phone-now-btn" onClick={() => setFollow(true)}>
              ↓ Back to now
            </button>
          )}

          {lookupViews}
        </div>
      )}

      {land && (hover || aiFor) && <div className={`phone-side${furigana ? " furigana" : ""}`}>{lookupViews}</div>}

      {compact && gearOpen && (
        <div
          className="phone-sheet-backdrop"
          onClick={() => {
            setGearOpen(false);
            setGearPage("main");
            setGearBack(false);
          }}
        >
          <div
            className="phone-sheet"
            onClick={(event) => event.stopPropagation()}
            onTouchStart={(event) => (sheetTouch.current = event.touches[0].clientY)}
            onTouchEnd={(event) => {
              // Swiped down (not while scrolling a page's list): close.
              const from = sheetTouch.current;
              sheetTouch.current = null;
              const scroller = (event.target as HTMLElement).closest(".phone-sheet-page");
              if (scroller && scroller.scrollTop > 0) return;
              if (from != null && event.changedTouches[0].clientY - from > 60) {
                setGearOpen(false);
                setGearPage("main");
                setGearBack(false);
              }
            }}
          >
            <div className="phone-sheet-grip" />
            {gearPage === "main" ? (
              <div className={`phone-sheet-main${gearBack ? " back" : ""}`}>
                <label className="phone-sheet-row">
                  <span>Audio</span>
                  {audioSelect("phone-sheet-select")}
                </label>
                <label className="phone-sheet-row">
                  <span>Subtitles</span>
                  {subtitleSelect("phone-sheet-select")}
                </label>
                <button className="phone-sheet-row" onClick={() => setGearPage("search")}>
                  <span>Find subtitles online</span>
                  <span className="phone-sheet-value">›</span>
                </button>
                {/* Dual subtitles: the translation under each Japanese line. */}
                <button className="phone-sheet-row" onClick={toggleSecondary}>
                  <span>Dual subtitles</span>
                  <span className={`phone-switch${showSecondary ? " on" : ""}`} aria-hidden="true" />
                </button>
                <button className="phone-sheet-row" onClick={() => setGearPage("translation")}>
                  <span>Translation language</span>
                  <span className="phone-sheet-value">
                    {(secondaryLanguage && languages.find((l) => l.code === secondaryLanguage)?.name) || "Off"} ›
                  </span>
                </button>
                <button className="phone-sheet-row" onClick={toggleFurigana}>
                  <span>Furigana</span>
                  <span className={`phone-switch${furigana ? " on" : ""}`} aria-hidden="true" />
                </button>
                <button className="phone-sheet-row" onClick={() => setGearPage("timing")}>
                  <span>Subtitle timing</span>
                  <span className="phone-sheet-value">
                    {offset !== 0 || scale !== 1 ? `${offset >= 0 ? "+" : ""}${offset.toFixed(2)}s` : ""} ›
                  </span>
                </button>
              </div>
            ) : (
              // An option's own page, slid in over the list; ‹ goes back to it.
              <div className="phone-sheet-sub" key={gearPage}>
                <div className="phone-sheet-head">
                  <button
                    className="phone-back"
                    onClick={() => {
                      setGearPage("main");
                      setGearBack(true);
                    }}
                  >
                    ‹ Settings
                  </button>
                  <strong>
                    {gearPage === "search" ? "Find subtitles" : gearPage === "translation" ? "Translation" : "Subtitle timing"}
                  </strong>
                </div>
                <div className="phone-sheet-page">
                  {gearPage === "search" ? searchBody : gearPage === "translation" ? secondaryBody : syncBody}
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

/** A subtitle file name short enough for the track menu. */
function shortName(name: string | null): string {
  if (!name) return "Loaded file";
  const base = name.replace(/\.(ass|ssa|srt|vtt)$/i, "");
  return base.length > 32 ? `${base.slice(0, 31)}…` : base;
}

/** Seconds a skip button or a double tap jumps (as most video apps do). */
const SKIP_SECONDS = 10;

function PlayIcon() {
  return (
    <svg viewBox="0 0 24 24" width="100%" height="100%" aria-hidden="true">
      <path d="M8 5.5v13a1 1 0 0 0 1.5.86l10.4-6.5a1 1 0 0 0 0-1.72L9.5 4.64A1 1 0 0 0 8 5.5z" fill="currentColor" />
    </svg>
  );
}

function PauseIcon() {
  return (
    <svg viewBox="0 0 24 24" width="100%" height="100%" aria-hidden="true">
      <rect x="6" y="5" width="4.2" height="14" rx="1.2" fill="currentColor" />
      <rect x="13.8" y="5" width="4.2" height="14" rx="1.2" fill="currentColor" />
    </svg>
  );
}
