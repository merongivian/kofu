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
const FURIGANA_KEY = "r";
const FURIGANA_STORAGE = "kotoba.furigana";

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
  const [syncPanel, setSyncPanel] = useState(false);
  const [syncing, setSyncing] = useState(false);
  /** 0..1 while the audio for auto-sync is being read (downloaded). */
  const [syncProgress, setSyncProgress] = useState(0);
  /** Name of the loaded external subtitle file, to remember its sync. */
  const [subName, setSubName] = useState<string | null>(null);
  const [time, setTime] = useState(0);
  const [paused, setPaused] = useState(true);
  const [buffering, setBuffering] = useState(true);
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
      try {
        localStorage.setItem(FURIGANA_STORAGE, on ? "off" : "on");
      } catch {
        // Remembering is a convenience only.
      }
      return !on;
    });
  }, []);

  const active = useMemo(
    () => dialogue.filter((cue) => cue.start * scale + offset <= time && time < cue.end * scale + offset),
    [dialogue, offset, scale, time],
  );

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
      try {
        const outcome = await invoke<MineOutcome>("player_mine", {
          id: session.id,
          line: {
            text: cue.text,
            start: cue.start * scale + offset,
            end: cue.end * scale + offset,
            time: Math.min(Math.max(video.currentTime, cue.start * scale + offset), cue.end * scale + offset),
            target: target ?? null,
          },
        });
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
    [offset, scale, session.id, showToast],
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
      setOffset(next);
      showToast(`Subtitle offset ${next >= 0 ? "+" : ""}${next.toFixed(3)}s`);
    },
    [dialogue, offset, scale, showToast, time],
  );

  const nudge = useCallback(
    (delta: number) => {
      setOffset((current) => {
        const next = Math.round((current + delta) * 1000) / 1000;
        showToast(`Subtitle offset ${next >= 0 ? "+" : ""}${next.toFixed(3)}s`);
        return next;
      });
    },
    [showToast],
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
        if (result.confident) {
          setOffset(Math.round(result.offset * 1000) / 1000);
          setScale(result.scale);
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
    [session.id, showToast],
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
      // The backend keeps the whole entry: all dictionaries, frequency, pitch, kanji.
      await mine(hover.cue, { word: group.expression, reading: group.reading, entry: group });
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
      else if (event.key.toLowerCase() === MINE_KEY && !modifier) mine(currentLine());
      else if (event.key === "Escape") {
        if (hover) hideLookup();
        else if (fullscreen) toggleFullscreen();
        else close();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [alignTo, close, currentLine, fullscreen, hideLookup, hover, mine, nudge, seekBy, toggleFullscreen, toggleFurigana, togglePlay, wake]);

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
        onPlaying={() => setBuffering(false)}
        onCanPlay={() => setBuffering(false)}
      />

      {buffering && <div className="player-spinner" role="status" aria-label="Loading" />}

      {active.length > 0 && (
        <div
          className={`subtitle-box${controls || paused ? " raised" : ""}${furigana ? " furigana" : ""}`}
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
              onChange={(event) => setOffset(Number(event.target.value) || 0)}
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
                setOffset(0);
                setScale(1);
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
        <input
          className="player-seek"
          type="range"
          min={0}
          max={session.duration}
          step={0.1}
          value={Math.min(time, session.duration)}
          onChange={(event) => {
            if (videoRef.current) videoRef.current.currentTime = Number(event.target.value);
          }}
        />
        <div className="player-row">
          <button className="player-btn" onClick={togglePlay} title="Play/pause (Space)">
            {paused ? "▶" : "❚❚"}
          </button>
          <span className="player-time">
            {formatTime(time)} / {formatTime(session.duration)}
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
