import { invoke } from "@tauri-apps/api/core";

/** The clip playing now (a new one stops it). */
let playing: HTMLAudioElement | null = null;

/**
 * Say a word: a native speaker's recording when there is one (online, see
 * `word_audio`), else the device's own Japanese voice.
 */
export async function playWord(expression: string, reading: string): Promise<void> {
  playing?.pause();
  window.speechSynthesis?.cancel();
  const url = await invoke<string | null>("word_audio", { expression, reading }).catch(() => null);
  if (url) {
    playing = new Audio(url);
    await playing.play().catch(() => {});
    return;
  }
  if (!("speechSynthesis" in window)) return;
  const say = new SpeechSynthesisUtterance(reading || expression);
  say.lang = "ja-JP";
  const voice = window.speechSynthesis.getVoices().find((v) => v.lang.startsWith("ja"));
  if (voice) say.voice = voice;
  window.speechSynthesis.speak(say);
}
