import { invoke } from "@tauri-apps/api/core";

/** The clip playing now (a new one stops it). */
let playing: HTMLAudioElement | null = null;

/** Word → the recording's URL (the lookup runs once per word). */
const urls = new Map<string, Promise<string | null>>();
/** Word → its clip, loaded early so reveal plays without a wait. */
const clips = new Map<string, HTMLAudioElement>();

/** The key for a word (the reading tells homographs apart). */
const keyOf = (expression: string, reading: string) => `${expression}\u0000${reading}`;

/** The word's recording URL, asked for once. */
function lookup(expression: string, reading: string): { key: string; pending: Promise<string | null> } {
  const key = keyOf(expression, reading);
  let pending = urls.get(key);
  if (!pending) {
    pending = invoke<string | null>("word_audio", { expression, reading }).catch(() => null);
    urls.set(key, pending);
  }
  return { key, pending };
}

/**
 * Get a word's recording ready while the card's front is showing, so the
 * reveal has no silence (the first look-up can take a moment online).
 */
export async function prepareWord(expression: string, reading: string): Promise<void> {
  const { key, pending } = lookup(expression, reading);
  const url = await pending;
  if (!url || clips.has(key)) return;
  const clip = new Audio(url);
  clip.preload = "auto";
  clip.load();
  clips.set(key, clip);
}

/**
 * Say a word and resolve when it finished: a native speaker's recording
 * when there is one (online, see `word_audio`), else the device's own
 * Japanese voice.
 */
export async function playWordThen(expression: string, reading: string): Promise<void> {
  if (playing) {
    playing.pause();
    playing.currentTime = 0;
  }
  window.speechSynthesis?.cancel();
  const { key, pending } = lookup(expression, reading);
  const url = await pending;
  if (url) {
    const clip = clips.get(key) ?? new Audio(url);
    clips.set(key, clip);
    playing = clip;
    clip.currentTime = 0;
    await new Promise<void>((resolve) => {
      clip.addEventListener("ended", () => resolve(), { once: true });
      clip.addEventListener("error", () => resolve(), { once: true });
      clip.play().catch(() => resolve());
    });
    return;
  }
  if (!("speechSynthesis" in window)) return;
  await new Promise<void>((resolve) => {
    const say = new SpeechSynthesisUtterance(reading || expression);
    say.lang = "ja-JP";
    const voice = window.speechSynthesis.getVoices().find((v) => v.lang.startsWith("ja"));
    if (voice) say.voice = voice;
    say.onend = () => resolve();
    say.onerror = () => resolve();
    window.speechSynthesis.speak(say);
  });
}

/**
 * Say a word: a native speaker's recording when there is one (online, see
 * `word_audio`), else the device's own Japanese voice.
 */
export function playWord(expression: string, reading: string): void {
  void playWordThen(expression, reading);
}
