import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { DictionaryPopup, type Coverage, type LookupResult, type TermGroup } from "./dictionary";
import { AiExplanation, EMPTY_EXPLANATION, useAiExplain, type Focus } from "./AiExplain";
import SubtitleLines from "./overlay/SubtitleLines";
import { hoverOffset, useLookup } from "./overlay/useLookup";
import type { Cue, MineOutcome, RubyPart } from "./overlay/types";
import { playWord } from "./wordAudio";
import { ChevronDownIcon, GearIcon, NextIcon, PauseIcon, PlayIcon, PreviousIcon } from "./MusicIcons";

/** A song (the Music page's track, what's needed here). */
export type NowTrack = {
  title: string;
  artist: string;
  /** The artist's YouTube Music page (for their photo on mined cards' deck). */
  artist_id?: string | null;
  cover: string | null;
  duration: number | null;
  video_id: string;
};

/** A lyric line's translation (machine translation, for all lines at once). */
type Translations = { lines: string[]; by: string };

type LyricLine = { start: number | null; text: string };
type Lyrics = { timed: boolean; source: string; lines: LyricLine[] };

const FURIGANA_KEY = "kofu.music.furigana";
const TRANSLATE_KEY = "kofu.music.translate";

/** A setting remembered on this device (on unless turned off). */
function readOn(key: string): boolean {
  try {
    return localStorage.getItem(key) !== "off";
  } catch {
    return true;
  }
}

function saveOn(key: string, on: boolean) {
  try {
    localStorage.setItem(key, on ? "on" : "off");
  } catch {
    // Private mode: not remembered.
  }
}

function clock(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return "0:00";
  const s = Math.floor(seconds);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}


type Props = {
  track: NowTrack;
  /** The one audio player (its time drives the lyrics). */
  audio: HTMLAudioElement | null;
  paused: boolean;
  status: "connecting" | "ready" | "failed";
  reason?: string;
  hasNext: boolean;
  onToggle: () => void;
  onNext: () => void;
  onPrevious: () => void;
  onArtist: () => void;
  /** The song's album (its title opens it). */
  onAlbum: () => void;
  onClose: () => void;
  onError: (message: string) => void;
};

/** The song playing, full screen: its cover, controls and lyrics (from
 * `music_lyrics`). Timed lyrics follow the song (the current line lit and
 * kept in view; a line's time plays from there); untimed ones are just
 * there to read. Any word looks up in the dictionary (the song pauses and
 * plays on when back), with furigana over the kanji. */
export default function NowPlaying({ track, audio, paused, status, reason, hasNext, onToggle, onNext, onPrevious, onArtist, onAlbum, onClose, onError }: Props) {
  const [lyrics, setLyrics] = useState<Lyrics | null | undefined>(undefined);
  const [time, setTime] = useState(0);
  const [length, setLength] = useState(track.duration ?? 0);
  const [furigana, setFurigana] = useState(() => readOn(FURIGANA_KEY));
  /** Each line's translation under it (remembered on or off). */
  const [translate, setTranslate] = useState(() => readOn(TRANSLATE_KEY));
  const [translations, setTranslations] = useState<Translations | null>(null);
  /** Why the lines couldn't be translated (shown, not hidden). */
  const [translateError, setTranslateError] = useState<string | null>(null);
  /** The line the AI is explaining (its index), over the lyrics. */
  const [aiLine, setAiLine] = useState<number | null>(null);
  const ai = useAiExplain(onError);
  const [mined, setMined] = useState<Set<string>>(new Set());
  const [miningWord, setMiningWord] = useState<string | null>(null);
  const [toast, setToast] = useState<{ text: string; error?: boolean } | null>(null);
  /** The ⚙ sheet (as in the video player): its main list or the language page. */
  const [gear, setGear] = useState<null | "main" | "language">(null);
  const [languages, setLanguages] = useState<{ code: string; name: string; common: boolean }[]>([]);
  const [language, setLanguage] = useState<string | null>(null);
  const sheetTouch = useRef<number | null>(null);
  const [rubies, setRubies] = useState<Map<string, RubyPart[]>>(() => new Map());
  const [coverage, setCoverage] = useState<Coverage | null>(null);
  /** Following the song (off after a scroll by hand, back with "Now"). */
  const [follow, setFollow] = useState(true);
  const listRef = useRef<HTMLDivElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  /** The song was playing when a word was looked up (it plays on after). */
  const resume = useRef(false);

  // The song's lyrics, afresh for each song.
  useEffect(() => {
    let alive = true;
    setLyrics(undefined);
    setFollow(true);
    invoke<Lyrics | null>("music_lyrics", {
      artist: track.artist,
      title: track.title,
      duration: track.duration,
      videoId: track.video_id,
    })
      .then((found) => alive && setLyrics(found))
      .catch(() => alive && setLyrics(null));
    return () => {
      alive = false;
    };
  }, [track.video_id, track.artist, track.title, track.duration]);

  useEffect(() => {
    invoke<Coverage>("dictionary_coverage")
      .then(setCoverage)
      .catch(() => {});
  }, []);

  // The audio's time (the lyrics follow it).
  useEffect(() => {
    if (!audio) return;
    const update = () => {
      setTime(audio.currentTime);
      if (Number.isFinite(audio.duration) && audio.duration > 0) setLength(audio.duration);
    };
    update();
    audio.addEventListener("timeupdate", update);
    audio.addEventListener("durationchange", update);
    audio.addEventListener("seeked", update);
    return () => {
      audio.removeEventListener("timeupdate", update);
      audio.removeEventListener("durationchange", update);
      audio.removeEventListener("seeked", update);
    };
  }, [audio]);

  // Lines as subtitle cues (each to the next one's start), so the subtitle
  // pieces (lookups, furigana) work on them.
  const cues: Cue[] = useMemo(
    () =>
      (lyrics?.lines ?? []).map((line, index, all) => {
        const start = line.start ?? index;
        const next = all[index + 1]?.start;
        return { start, end: next ?? start + 8, text: line.text, style: "", positioned: false };
      }),
    [lyrics],
  );

  // Furigana for the lines with kanji (one batch per song).
  useEffect(() => {
    if (!furigana) return;
    const missing = [...new Set(cues.map((c) => c.text).filter((line) => /\p{sc=Han}/u.test(line)))].filter((line) => !rubies.has(line));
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
  }, [cues, furigana, rubies]);

  const toggleFurigana = () => {
    setFurigana((on) => {
      saveOn(FURIGANA_KEY, !on);
      return !on;
    });
  };
  const toggleTranslate = () => {
    setTranslate((on) => {
      saveOn(TRANSLATE_KEY, !on);
      return !on;
    });
  };

  // The song's lines translated (one request for all), when shown.
  useEffect(() => {
    setTranslations(null);
    setTranslateError(null);
  }, [lyrics]);
  useEffect(() => {
    if (!translate || translations || translateError || !lyrics?.lines.length) return;
    let alive = true;
    invoke<{ translations: string[]; service: string; language: string }>("manga_translate", { lines: lyrics.lines.map((l) => l.text) })
      .then((result) => alive && setTranslations({ lines: result.translations, by: `${result.service} · ${result.language}` }))
      .catch((err) => alive && setTranslateError(String(err)));
    return () => {
      alive = false;
    };
  }, [lyrics, translate, translations, translateError]);

  // The translation language (the same setting as second subtitles').
  useEffect(() => {
    invoke<{ secondary_language?: string | null }>("get_settings")
      .then((settings) => setLanguage(settings.secondary_language ?? null))
      .catch(() => {});
    invoke<{ code: string; name: string; common: boolean }[]>("secondary_languages")
      .then(setLanguages)
      .catch(() => {});
  }, []);

  /** Translate into another language (saved for videos too); lyrics are
   * translated again. */
  const pickLanguage = async (code: string) => {
    try {
      const settings = await invoke<Record<string, unknown>>("get_settings");
      await invoke("save_settings", { settings: { ...settings, secondary_language: code } });
      setLanguage(code);
      setTranslations(null);
      setTranslateError(null);
      setGear("main");
    } catch (err) {
      showToast(String(err), true);
    }
  };

  const closeGear = () => setGear(null);

  const showToast = (text: string, error = false) => {
    setToast({ text, error });
    window.setTimeout(() => setToast((current) => (current?.text === text ? null : current)), error ? 5000 : 2500);
  };

  /** Mine a word (from the dictionary) with its line: the line's audio clip
   * from the song, the cover as the picture (see `music_mine`). */
  const mine = async (index: number, target?: { word: string; reading: string; entry: TermGroup; start: number; length: number }) => {
    const cue = cues[index];
    if (!cue) return;
    const timed = !!lyrics?.timed;
    try {
      const outcome = await invoke<MineOutcome>("music_mine", {
        videoId: track.video_id,
        title: track.title,
        artist: track.artist,
        artistId: track.artist_id,
        cover: track.cover,
        line: {
          text: cue.text,
          start: timed ? cue.start : 0,
          end: timed ? Math.min(cue.end, length || cue.end) : 0,
          time: timed ? cue.start : 0,
          target: target ?? null,
          translation: translations?.lines[index] ?? null,
          show: null,
        },
      });
      if (target) setMined((current) => new Set(current).add(target.word));
      showToast(
        outcome.warnings.length ? `Mined with gaps: ${outcome.warnings.join("; ")}` : `Mined 「${target?.word ?? cue.text}」`,
        outcome.warnings.length > 0,
      );
    } catch (err) {
      showToast(String(err), true);
    }
  };

  /** Ask the AI about a line (or a part of it), with the lyrics before it. */
  const askAi = (index: number, focus: Focus = null) => {
    const cue = cues[index];
    if (!cue) return;
    const key = `${track.video_id}:${index}`;
    const before = cues.slice(Math.max(0, index - 12), index).map((c) => c.text);
    ai.ask(key, { kind: "song", title: track.title, part: track.artist, text: cue.text, context: [...before, `>>> ${cue.text} <<<`] }, focus);
    // The song waits while the explanation is read (plays on when back).
    if (audio && !audio.paused) {
      resume.current = true;
      audio.pause();
    }
    hide();
    setAiLine(index);
  };

  // The line being sung (timed lyrics only).
  const current = useMemo(() => {
    if (!lyrics?.timed) return -1;
    let index = -1;
    for (let i = 0; i < cues.length; i++) {
      if (cues[i].start <= time + 0.15) index = i;
      else break;
    }
    return index;
  }, [cues, lyrics, time]);

  // Kept in view, a third down the list, while following.
  useEffect(() => {
    if (!follow || current < 0) return;
    const list = listRef.current;
    const row = list?.querySelector<HTMLElement>(`[data-line="${current}"]`);
    if (!list || !row) return;
    list.scrollTo({ top: row.offsetTop - list.clientHeight / 3, behavior: "smooth" });
  }, [current, follow]);

  const lookupWord = useCallback((text: string) => invoke<LookupResult>("dictionary_lookup", { text }), []);
  const hasDictionaries = coverage === null || coverage.words || coverage.kanji;
  const { hover, scan, hide } = useLookup({ stage: stageRef, lookup: lookupWord, hasDictionaries });

  // A word tapped: the song pauses while its definitions show.
  const lookUp = useCallback(
    (...args: Parameters<typeof scan>) => {
      if (!hover && audio && !audio.paused) {
        resume.current = true;
        audio.pause();
      }
      scan(...args);
    },
    [audio, hover, scan],
  );
  /** The line a looked-up word is in. */
  const hoverIndex = hover ? cues.findIndex((c) => c.start === hover.cue.start && c.text === hover.cue.text) : -1;
  const mineWord = async (group: TermGroup) => {
    if (!hover || hoverIndex < 0) return;
    setMiningWord(`${group.expression}|${group.reading}`);
    await mine(hoverIndex, { word: group.expression, reading: group.reading, entry: group, start: hoverOffset(hover), length: group.source_len });
    setMiningWord(null);
  };
  const backToLyrics = () => {
    hide();
    setAiLine(null);
    if (resume.current) {
      resume.current = false;
      audio?.play().catch(() => {});
    }
  };

  const seek = (seconds: number) => {
    if (!audio) return;
    audio.currentTime = seconds;
    setFollow(true);
    if (audio.paused) audio.play().catch(() => {});
  };

  return (
    <div className="now-playing" ref={stageRef}>
      {/* The cover, blurred, behind everything (its colors set the mood). */}
      {track.cover && <img className="now-backdrop" src={track.cover} alt="" />}
      <div className="now-head">
        <button className="now-close" onClick={onClose} aria-label="Close">
          <ChevronDownIcon size={28} />
        </button>
        <span className="now-label">Now playing</span>
        <button className="now-close" onClick={() => setGear("main")} aria-label="Settings">
          <GearIcon size={22} />
        </button>
      </div>

      <div className="now-song">
        <span className="now-cover">{track.cover ? <img src={track.cover} alt="" /> : <span>♪</span>}</span>
        <div className="now-text">
          <button className="now-title" onClick={onAlbum}>
            {track.title}
          </button>
          <button className="now-artist" onClick={onArtist}>
            {track.artist}
          </button>
        </div>
      </div>

      <div className="now-seek">
        <input
          type="range"
          min={0}
          max={length || 1}
          step={0.5}
          value={Math.min(time, length || 1)}
          style={{ ["--pct" as string]: `${length ? Math.min(100, (time / length) * 100) : 0}%` }}
          onChange={(event) => seek(Number(event.target.value))}
          aria-label="Position"
          disabled={status !== "ready"}
        />
        <div className="now-times">
          <span>{clock(time)}</span>
          <span>{clock(length)}</span>
        </div>
      </div>

      <div className="now-controls">
        <button onClick={onPrevious} aria-label="Previous">
          <PreviousIcon size={30} />
        </button>
        <button className="now-play" onClick={onToggle} aria-label={paused ? "Play" : "Pause"} disabled={status !== "ready"}>
          {paused ? <PlayIcon size={30} /> : <PauseIcon size={30} />}
        </button>
        <button onClick={onNext} aria-label="Next" disabled={!hasNext}>
          <NextIcon size={30} />
        </button>
      </div>
      {status === "failed" && <p className="music-failed now-status">Couldn't play: {reason}</p>}
      {status === "connecting" && <p className="now-status">Loading…</p>}

      {/* The lyrics: the video player's subtitle list (same look). */}
      <div className={`now-lyrics phone-panel${furigana ? " furigana" : ""}`}>
        {lyrics === undefined ? (
          <div className="now-lyrics-wait" aria-busy="true">
            {Array.from({ length: 6 }, (_, i) => (
              <span key={i} className="music-bone music-shimmer" style={{ width: `${80 - (i % 3) * 15}%`, height: 18 }} />
            ))}
          </div>
        ) : lyrics === null || lyrics.lines.length === 0 ? (
          <p className="muted now-none">No lyrics for this song.</p>
        ) : (
          <>
            <div className="now-lyrics-source">
              <span>
                <strong>Lyrics</strong> · {lyrics.timed ? lyrics.source : `not timed · ${lyrics.source}`}
              </span>
            </div>
            {translate && translateError && <p className="now-translate-error">Translation unavailable: {translateError}</p>}
            <div className="phone-subs" ref={listRef} onTouchMove={() => setFollow(false)} onWheel={() => setFollow(false)} lang="ja">
              {cues.map((cue, index) => (
                <div key={`${index}-${cue.start}`} data-line={index} className={`phone-line${index === current ? " now" : ""}`}>
                  {lyrics.timed && (
                    <button className="phone-line-time" lang="en" onClick={() => seek(cue.start)} aria-label={`Play from ${clock(cue.start)}`}>
                      {clock(cue.start)}
                    </button>
                  )}
                  <div className="phone-line-body">
                    <SubtitleLines cues={[cue]} rubies={furigana ? rubies : null} lit={null} onScan={lookUp} tapOnly />
                    {translate && translations?.lines[index] && (
                      <div className="phone-line-translation" lang="en">
                        {translations.lines[index]}
                      </div>
                    )}
                    {index === current && ai.ready && (
                      <div className="phone-line-actions" lang="en">
                        <button className="phone-chip" onClick={() => askAi(index)}>
                          ✦ Ask AI
                        </button>
                      </div>
                    )}
                  </div>
                </div>
              ))}
            </div>
            {lyrics.timed && !follow && current >= 0 && (
              <button className="phone-now-btn" onClick={() => setFollow(true)}>
                ↓ Back to now
              </button>
            )}
          </>
        )}
      </div>

      {/* A word's definitions, over the lyrics; its line stays in sight. */}
      {hover && (
        <div className={`phone-view now-dict${furigana ? " furigana" : ""}`}>
          <div className="phone-view-head">
            <button className="phone-back" onClick={backToLyrics}>
              ‹ Lyrics
            </button>
          </div>
          <div className="phone-sentence" lang="ja">
            <SubtitleLines cues={[hover.cue]} rubies={furigana ? rubies : null} lit={hover} onScan={lookUp} tapOnly />
            {translate && hoverIndex >= 0 && translations?.lines[hoverIndex] && (
              <div className="phone-line-translation" lang="en">
                {translations.lines[hoverIndex]}
              </div>
            )}
            <div lang="en">
              {ai.ready && hover.result && hover.result.groups.length > 0 && (
                <button
                  className="phone-chip phone-sentence-ai"
                  onClick={() => {
                    const at = [...hover.cue.text].slice(0, hoverOffset(hover)).filter((c) => c !== "\n").length;
                    askAi(hoverIndex, [at, at + hover.length]);
                  }}
                >
                  ✦ Ask AI
                </button>
              )}
            </div>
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

      {/* The AI's explanation of a line, over the lyrics. */}
      {aiLine !== null && cues[aiLine] && (
        <div className="phone-view now-dict">
          <div className="phone-view-head">
            <button className="phone-back" onClick={backToLyrics}>
              ‹ Lyrics
            </button>
          </div>
          <div className="now-ai">
            <AiExplanation
              className="phone-ai"
              explanation={ai.explanations[`${track.video_id}:${aiLine}`] ?? EMPTY_EXPLANATION}
              translation={translations?.lines[aiLine] ? { text: translations.lines[aiLine], by: translations.by } : undefined}
              onClose={backToLyrics}
              choices={ai.choices}
              onPick={(choice) => ai.pick(choice, `${track.video_id}:${aiLine}`)}
              text={cues[aiLine].text}
              onAsk={(focus) => askAi(aiLine, focus)}
            />
          </div>
        </div>
      )}

      {toast && <div className={`now-toast${toast.error ? " error" : ""}`}>{toast.text}</div>}

      {/* Settings, a sheet from the bottom (as in the video player). */}
      {gear && (
        <div className="phone-sheet-backdrop now-sheet-backdrop" onClick={closeGear}>
          <div
            className="phone-sheet"
            onClick={(event) => event.stopPropagation()}
            onTouchStart={(event) => (sheetTouch.current = event.touches[0].clientY)}
            onTouchEnd={(event) => {
              // Swiped down (not while scrolling the language list): close.
              const from = sheetTouch.current;
              sheetTouch.current = null;
              const scroller = (event.target as HTMLElement).closest(".phone-sheet-page");
              if (scroller && scroller.scrollTop > 0) return;
              if (from != null && event.changedTouches[0].clientY - from > 60) closeGear();
            }}
          >
            <div className="phone-sheet-grip" />
            {gear === "main" ? (
              <div className="phone-sheet-main">
                {/* Each line's translation under it. */}
                <button className="phone-sheet-row" onClick={toggleTranslate}>
                  <span>Translation</span>
                  <span className={`phone-switch${translate ? " on" : ""}`} aria-hidden="true" />
                </button>
                <button className="phone-sheet-row" onClick={() => setGear("language")}>
                  <span>Translation language</span>
                  <span className="phone-sheet-value">{languages.find((l) => l.code === language)?.name ?? "English"} ›</span>
                </button>
                <button className="phone-sheet-row" onClick={toggleFurigana}>
                  <span>Furigana</span>
                  <span className={`phone-switch${furigana ? " on" : ""}`} aria-hidden="true" />
                </button>
              </div>
            ) : (
              <div className="phone-sheet-sub" key="language">
                <div className="phone-sheet-head">
                  <button className="phone-back" onClick={() => setGear("main")}>
                    ‹ Settings
                  </button>
                  <strong>Translation language</strong>
                </div>
                <div className="phone-sheet-page">
                  {[...languages]
                    .sort((a, b) => Number(b.common) - Number(a.common) || a.name.localeCompare(b.name))
                    .map((l) => (
                      <button key={l.code} className="phone-sheet-row" onClick={() => pickLanguage(l.code)}>
                        <span>{l.name}</span>
                        {l.code === (language ?? "en") && <span className="phone-sheet-value">✓</span>}
                      </button>
                    ))}
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
