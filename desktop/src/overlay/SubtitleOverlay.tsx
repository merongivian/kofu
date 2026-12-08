import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { DictionaryPopup, type Coverage, type TargetWord, type TermGroup } from "../dictionary";
import { screenshot } from "./capture";
import SubtitleLines from "./SubtitleLines";
import Toolbar from "./Toolbar";
import type { Backend, Cue, Language, RubyPart, SubtitleSource, SubtitleTrack } from "./types";
import { cueKey } from "./types";
import { hoverOffset, useLookup } from "./useLookup";

const MINE_KEY = "b";
const FURIGANA_KEY = "r";
const SECONDARY_KEY = "s";
// Shared with Kotoba's player where the meaning is the same.
const FURIGANA_STORAGE = "kotoba.furigana";
const SWAP_STORAGE = "kotoba.dual-swap";
const SECONDARY_STORAGE = "kotoba.web-secondary";
const LAST_SECONDARY_STORAGE = "kotoba.secondary-last";
const HOVER_PAUSE_STORAGE = "kotoba.hover-pause";
const TRACK_STORAGE = "kotoba.web-track";

type Props = { source: SubtitleSource; backend: Backend };

function read(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function write(key: string, value: string | null) {
  try {
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    /* storage unavailable */
  }
}

/** Does a site's language tag ("pt-br", "en") mean a Kotoba language code? */
function sameLanguage(tag: string, code: string): boolean {
  const base = (value: string) => value.toLowerCase().split(/[-_]/)[0];
  return tag.toLowerCase() === code.toLowerCase() || base(tag) === base(code);
}

/** Kotoba's subtitle layer over a streaming site's video: the site's
 * Japanese subtitles as hoverable text with furigana, dictionary popup,
 * mining, second subtitles and timing — the torrent player's tools, next to
 * the site's own playback controls. */
export default function SubtitleOverlay({ source, backend }: Props) {
  const [video, setVideo] = useState<HTMLVideoElement | null>(null);
  const [tracks, setTracks] = useState<SubtitleTrack[]>([]);
  const [trackId, setTrackId] = useState<string | null>(null);
  const [cues, setCues] = useState<Cue[]>([]);
  const [rubies, setRubies] = useState<Map<string, RubyPart[]>>(() => new Map());
  const [furigana, setFurigana] = useState(() => read(FURIGANA_STORAGE) !== "off");
  const [pauseOnHover, setPauseOnHover] = useState(() => read(HOVER_PAUSE_STORAGE) !== "off");
  const [languages, setLanguages] = useState<Language[]>([]);
  const [secondLanguage, setSecondLanguage] = useState<string | null>(() => read(SECONDARY_STORAGE));
  const [secondCues, setSecondCues] = useState<Cue[]>([]);
  const [secondNote, setSecondNote] = useState<string | null>(null);
  const [swapped, setSwapped] = useState(() => read(SWAP_STORAGE) === "on");
  const [offset, setOffset] = useState(0);
  const [time, setTime] = useState(0);
  const [rect, setRect] = useState<{ left: number; top: number; width: number; height: number } | null>(null);
  const [toast, setToast] = useState<{ text: string; error?: boolean } | null>(null);
  const [mined, setMined] = useState<Set<string>>(new Set());
  const [miningWord, setMiningWord] = useState<string | null>(null);
  const [toolbarAwake, setToolbarAwake] = useState(true);
  const [panelOpen, setPanelOpen] = useState(false);
  const stageRef = useRef<HTMLDivElement>(null);
  const pausedByHover = useRef(false);
  const toastTimer = useRef<number | undefined>(undefined);
  const sleepTimer = useRef<number | undefined>(undefined);

  const showToast = useCallback((text: string, error = false) => {
    setToast({ text, error });
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 3500);
  }, []);

  // The page's video: sites swap it between episodes, so keep looking.
  useEffect(() => {
    const timer = window.setInterval(() => {
      const found = source.video();
      setVideo((current) => (current === found ? current : found));
    }, 500);
    return () => window.clearInterval(timer);
  }, [source]);

  /** Which kinds of dictionaries are installed (null: unknown, say nothing). */
  const [coverage, setCoverage] = useState<Coverage | null>(null);
  useEffect(() => {
    backend.languages().then(setLanguages).catch(() => {});
    backend.coverage?.().then(setCoverage).catch(() => {});
  }, [backend]);

  // The title's tracks, again whenever the page moves to another title.
  useEffect(() => {
    if (!video) return;
    let alive = true;
    let page = "";
    const check = async () => {
      if (location.pathname === page) return;
      const found = await source.tracks().catch(() => []);
      if (!alive || !found.length) return;
      page = location.pathname;
      setTracks(found);
      setOffset(0);
      // The remembered choice (subtitles or CC), else plain subtitles.
      const japanese = found.filter((track) => sameLanguage(track.language, "ja"));
      const preferCaptions = read(TRACK_STORAGE) === "cc";
      const pick =
        japanese.find((track) => track.closedCaptions === preferCaptions) ?? japanese[0] ?? null;
      setTrackId(pick?.id ?? null);
      if (!pick) showToast(`Kotoba: no Japanese subtitles on ${source.name} for this title`, true);
    };
    void check();
    const timer = window.setInterval(check, 2000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [showToast, source, video]);

  /** Download and parse a track. */
  const loadTrack = useCallback(
    async (track: SubtitleTrack): Promise<Cue[]> => {
      const text = await source.subtitles(track);
      if (!text) throw new Error(`${track.label} couldn't be downloaded`);
      return (await backend.parseSubtitles(text)).filter((cue) => !cue.positioned);
    },
    [backend, source],
  );

  // The Japanese subtitles.
  useEffect(() => {
    const track = tracks.find((candidate) => candidate.id === trackId);
    if (!track) {
      setCues([]);
      return;
    }
    let alive = true;
    loadTrack(track)
      .then((parsed) => {
        if (!alive) return;
        setCues(parsed);
        setRubies(new Map());
        source.hideOwnSubtitles(true);
        showToast(`Kotoba: ${parsed.length} Japanese lines`);
      })
      .catch((err) => alive && showToast(`Kotoba: ${err}`, true));
    return () => {
      alive = false;
    };
  }, [loadTrack, showToast, source, trackId, tracks]);

  useEffect(() => () => source.hideOwnSubtitles(false), [source]);

  // Second subtitles: the site's own track in that language, else machine
  // translation of the Japanese (which then follows its timing).
  const secondTrack = useMemo(
    () => (secondLanguage ? tracks.find((t) => !t.closedCaptions && sameLanguage(t.language, secondLanguage)) : undefined),
    [secondLanguage, tracks],
  );
  useEffect(() => {
    setSecondCues([]);
    setSecondNote(null);
    if (!secondLanguage || !cues.length) return;
    let alive = true;
    const run = async () => {
      if (secondTrack) {
        const parsed = await loadTrack(secondTrack);
        if (alive) {
          setSecondCues(parsed);
          setSecondNote(`From ${source.name}`);
        }
        return;
      }
      const translated = await backend.translate(
        cues.map((cue) => cue.text.replace(/\n/g, " ")),
        secondLanguage,
      );
      if (!alive) return;
      setSecondCues(cues.map((cue, index) => ({ ...cue, text: translated[index] ?? "" })));
      setSecondNote("Machine translated");
    };
    run().catch((err) => {
      if (!alive) return;
      setSecondNote(String(err));
      showToast(`Second subtitles: ${err}`, true);
    });
    return () => {
      alive = false;
    };
  }, [backend, cues, loadTrack, secondLanguage, secondTrack, showToast, source]);

  // Frame clock and the video's place on screen.
  useEffect(() => {
    if (!video) return;
    let frame = 0;
    const tick = () => {
      setTime((current) => (Math.abs(current - video.currentTime) > 0.02 ? video.currentTime : current));
      const box = video.getBoundingClientRect();
      setRect((current) =>
        current &&
        current.left === box.left &&
        current.top === box.top &&
        current.width === box.width &&
        current.height === box.height
          ? current
          : { left: box.left, top: box.top, width: box.width, height: box.height },
      );
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [video]);

  // The offset moves the Japanese (and translations made from it); a site's
  // own second track already matches the video.
  const shifted = useCallback((cue: Cue) => ({ ...cue, start: cue.start + offset, end: cue.end + offset }), [offset]);
  const active = useMemo(
    () => cues.filter((cue) => cue.start + offset <= time && time < cue.end + offset).map(shifted),
    [cues, offset, shifted, time],
  );
  const secondActive = useMemo(() => {
    const lag = secondTrack ? 0 : offset;
    return secondCues.filter((cue) => cue.start + lag <= time && time < cue.end + lag && cue.text.trim());
  }, [offset, secondCues, secondTrack, time]);
  const dual = Boolean(secondLanguage) && secondCues.length > 0;

  // Furigana for every line with kanji, in one batch.
  useEffect(() => {
    if (!furigana) return;
    const missing = [
      ...new Set(cues.flatMap((cue) => cue.text.split("\n")).filter((line) => /\p{sc=Han}/u.test(line))),
    ].filter((line) => !rubies.has(line));
    if (!missing.length) return;
    let alive = true;
    backend
      .furigana(missing)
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
  }, [backend, cues, furigana, rubies]);

  const lookup = useCallback((text: string) => backend.lookup(text), [backend]);
  const { hover, scan, hide, scheduleHide, keepOpen } = useLookup({
    stage: stageRef,
    lookup,
    hasDictionaries: coverage === null || coverage.words || coverage.kanji,
    onHide: () => {
      if (pausedByHover.current) {
        pausedByHover.current = false;
        video?.play().catch(() => {});
      }
    },
  });

  /** The line on screen, else the last one that started (timing applied). */
  const currentLine = useCallback((): Cue | null => {
    if (active.length) return active[0];
    let last: Cue | null = null;
    for (const cue of cues) if (cue.start + offset <= time) last = cue;
    return last ? shifted(last) : null;
  }, [active, cues, offset, shifted, time]);

  const mine = useCallback(
    async (cue: Cue | null, target?: TargetWord) => {
      if (!cue || !video) {
        showToast("No subtitle line to mine yet", true);
        return;
      }
      const image = screenshot(video);
      const translation =
        secondCues
          .filter((line) => line.start < cue.end && line.end > cue.start)
          .map((line) => line.text.replace(/\n/g, " "))
          .join(" ") || null;
      try {
        const outcome = await backend.mine(
          {
            text: cue.text,
            start: cue.start,
            end: cue.end,
            time: Math.min(Math.max(video.currentTime, cue.start), cue.end),
            target: target ?? null,
            translation,
          },
          { image: image ?? undefined, title: source.title() ?? undefined },
        );
        if (target) setMined((current) => new Set(current).add(target.word));
        const word = target?.word ?? outcome.card.text.split("\n")[0];
        const missing = [image ? null : "no screenshot", ...outcome.warnings].filter(Boolean);
        showToast(missing.length ? `Mined 「${word}」 (${missing.join("; ")})` : `Mined 「${word}」`, missing.length > 0);
      } catch (err) {
        showToast(String(err), true);
      }
    },
    [backend, secondCues, showToast, source, video],
  );

  const mineWord = useCallback(
    async (group: TermGroup) => {
      if (!hover) return;
      setMiningWord(`${group.expression}|${group.reading}`);
      await mine(hover.cue, {
        word: group.expression,
        reading: group.reading,
        entry: group,
        start: hoverOffset(hover),
        length: group.source_len,
      } as TargetWord);
      setMiningWord(null);
    },
    [hover, mine],
  );

  // ------------------------------------------------------------- settings --
  const toggleFurigana = useCallback(() => {
    setFurigana((on) => {
      write(FURIGANA_STORAGE, on ? "off" : "on");
      return !on;
    });
  }, []);

  const togglePauseOnHover = useCallback(() => {
    setPauseOnHover((on) => {
      write(HOVER_PAUSE_STORAGE, on ? "off" : "on");
      return !on;
    });
  }, []);

  const chooseSecondLanguage = useCallback((code: string | null) => {
    setSecondLanguage(code);
    write(SECONDARY_STORAGE, code);
    if (code) write(LAST_SECONDARY_STORAGE, code);
  }, []);

  /** S: off, or back on in the last language used. */
  const toggleSecond = useCallback(() => {
    if (secondLanguage) chooseSecondLanguage(null);
    else {
      const last = read(LAST_SECONDARY_STORAGE);
      if (last) chooseSecondLanguage(last);
      else setPanelOpen(true);
    }
  }, [chooseSecondLanguage, secondLanguage]);

  const chooseSide = useCallback((left: boolean) => {
    setSwapped(left);
    write(SWAP_STORAGE, left ? "on" : "off");
  }, []);

  const chooseTrack = useCallback(
    (id: string) => {
      setTrackId(id);
      write(TRACK_STORAGE, tracks.find((track) => track.id === id)?.closedCaptions ? "cc" : "plain");
    },
    [tracks],
  );

  const nudge = useCallback(
    (delta: number) => {
      setOffset((current) => {
        const next = Math.round((current + delta) * 1000) / 1000;
        showToast(`Subtitle offset ${next >= 0 ? "+" : ""}${next.toFixed(2)}s`);
        return next;
      });
    },
    [showToast],
  );

  /** Make the previous/next line start right now (as in the player). */
  const alignTo = useCallback(
    (direction: -1 | 1) => {
      if (!video) return;
      const now = video.currentTime;
      const started = cues.filter((cue) => cue.start + offset <= now + 0.01);
      const target =
        direction > 0 ? cues.find((cue) => cue.start + offset > now + 0.01) : (started[started.length - 2] ?? started[0]);
      if (!target) return;
      const next = Math.round((now - target.start) * 1000) / 1000;
      setOffset(next);
      showToast(`Subtitle offset ${next >= 0 ? "+" : ""}${next.toFixed(2)}s`);
    },
    [cues, offset, showToast, video],
  );

  // The toolbar shows on mouse movement and fades after a moment.
  useEffect(() => {
    const wake = () => {
      setToolbarAwake(true);
      window.clearTimeout(sleepTimer.current);
      sleepTimer.current = window.setTimeout(() => setToolbarAwake(false), 2500);
    };
    wake();
    window.addEventListener("mousemove", wake, true);
    return () => {
      window.removeEventListener("mousemove", wake, true);
      window.clearTimeout(sleepTimer.current);
    };
  }, []);

  // Kotoba's keys, ahead of the site's own (which don't use these).
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.composedPath()[0] as HTMLElement | null;
      if (target && (["INPUT", "SELECT", "TEXTAREA"].includes(target.tagName) || target.isContentEditable)) return;
      const modifier = event.ctrlKey || event.metaKey;
      const key = event.key.toLowerCase();
      const handled = () => {
        event.stopPropagation();
        event.preventDefault();
      };
      if (modifier && (event.key === "ArrowLeft" || event.key === "ArrowRight")) {
        handled();
        alignTo(event.key === "ArrowLeft" ? -1 : 1);
        return;
      }
      if (modifier || event.altKey) return;
      if (key === MINE_KEY) {
        handled();
        void mine(hover?.cue ?? currentLine());
      } else if (key === FURIGANA_KEY) {
        handled();
        toggleFurigana();
      } else if (key === SECONDARY_KEY) {
        handled();
        toggleSecond();
      } else if (event.key === "[") {
        handled();
        nudge(-0.1);
      } else if (event.key === "]") {
        handled();
        nudge(0.1);
      } else if (key === "escape" && (hover || panelOpen)) {
        handled();
        hide();
        setPanelOpen(false);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [alignTo, currentLine, hide, hover, mine, nudge, panelOpen, toggleFurigana, toggleSecond]);

  if (!rect) return null;
  return (
    <div
      ref={stageRef}
      className="kotoba-stage"
      style={{ left: rect.left, top: rect.top, width: rect.width, height: rect.height }}
    >
      <Toolbar
        awake={toolbarAwake || panelOpen}
        tracks={tracks}
        trackId={trackId}
        onTrack={chooseTrack}
        languages={languages}
        siteLanguages={tracks.filter((t) => !t.closedCaptions).map((t) => t.language)}
        secondLanguage={secondLanguage}
        onSecondLanguage={chooseSecondLanguage}
        secondNote={secondNote}
        swapped={swapped}
        onSide={chooseSide}
        furigana={furigana}
        onFurigana={toggleFurigana}
        offset={offset}
        onNudge={nudge}
        onResetOffset={() => setOffset(0)}
        pauseOnHover={pauseOnHover}
        onPauseOnHover={togglePauseOnHover}
        onMine={() => void mine(currentLine())}
        onShowApp={backend.showApp ? () => void backend.showApp?.().catch((err) => showToast(String(err), true)) : undefined}
        panelOpen={panelOpen}
        onPanel={setPanelOpen}
      />

      {active.length > 0 && (
        <div
          className={`subtitle-box${furigana ? " furigana" : ""}${dual ? ` dual${swapped ? " swapped" : ""}` : ""}`}
          lang="ja"
          onMouseEnter={() => {
            keepOpen();
            if (pauseOnHover && video && !video.paused) {
              pausedByHover.current = true;
              video.pause();
            }
          }}
          onMouseLeave={scheduleHide}
        >
          <SubtitleLines cues={active} rubies={furigana ? rubies : null} lit={hover} onScan={scan} />
        </div>
      )}

      {dual && secondActive.length > 0 && (
        <div className={`subtitle-box secondary-box${swapped ? " swapped" : ""}`}>
          {secondActive.map((cue) => (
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
            coverage={coverage}
            mined={mined}
            miningWord={miningWord}
            onMine={mineWord}
          />
          <div className="dict-popup-foot">
            <button className="ghost" onClick={() => void mine(hover.cue)}>
              Mine line (B)
            </button>
          </div>
        </div>
      )}

      {toast && <div className={`kotoba-toast${toast.error ? " error" : ""}`}>{toast.text}</div>}
    </div>
  );
}
