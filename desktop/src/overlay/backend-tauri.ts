import { invoke } from "@tauri-apps/api/core";
import type { Coverage, LookupResult } from "../dictionary";
import type { Backend, Cue, Language, MineOutcome, RubyPart } from "./types";

/** Kotoba reached from a streaming page that Kotoba itself opened (the web
 * window). Such pages may only call the `kotoba-web` plugin's commands
 * (src-tauri/src/web_window.rs), not the app's own. */
export const tauriBackend: Backend = {
  furigana: (lines) => invoke<RubyPart[][]>("plugin:kotoba-web|furigana", { lines }),
  languages: () => invoke<Language[]>("plugin:kotoba-web|languages"),
  translate: (lines, language) => invoke<string[]>("plugin:kotoba-web|translate", { lines, language }),
  lookup: (text) => invoke<LookupResult>("plugin:kotoba-web|lookup", { text }),
  parseSubtitles: (content) => invoke<Cue[]>("plugin:kotoba-web|parse_subtitles", { content }),
  mine: (line, media) =>
    invoke<MineOutcome>("plugin:kotoba-web|mine", {
      line,
      image: media.image ?? null,
      audio: media.audio ?? null,
      title: media.title ?? null,
      played: media.played ?? null,
    }),
  showApp: () => invoke<void>("plugin:kotoba-web|show_kotoba"),
  coverage: () => invoke<Coverage>("plugin:kotoba-web|coverage"),
  log: (text) => void invoke("plugin:kotoba-web|log", { text }).catch(() => {}),
};
