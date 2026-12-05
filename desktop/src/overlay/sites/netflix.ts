// Netflix, through asbplayer's Netflix script (desktop/vendor/asbplayer,
// extension/src/entrypoints/netflix-page.ts, AGPL-3.0): it reads the title's
// subtitle tracks and download links from Netflix's player, and keeps up
// with Netflix's changes. Kotoba only asks it for tracks (see
// ../asbplayer/events.ts) and picks the Japanese one.
//
// To drop Netflix support: delete this file and its line in ./index.ts.

import "../asbplayer/shim";
import installNetflixScript from "@asbplayer/netflix-page";
import { languageData, syncedData, trackUrl, type AsbTrack } from "../asbplayer/events";
import type { SubtitleSource, SubtitleTrack } from "../types";

const HIDE_STYLE_ID = "kotoba-hide-netflix-subs";

/** Only the playback page: browse pages autoplay trailers, and touching the
 * player there (listing or switching tracks) stops episodes from starting. */
const watching = () => location.pathname.startsWith("/watch");

let installed = false;
/** Start asbplayer's script once, the first time a title plays. */
function install() {
  if (!installed) {
    installed = true;
    installNetflixScript();
  }
}

/** asbplayer marks closed captions with a "-CC" language suffix ("ja-CC"). */
const isCaptions = (track: AsbTrack) => track.language.toLowerCase().endsWith("-cc");

let basename: string | null = null;

export const netflixSource: SubtitleSource = {
  name: "Netflix",
  matches: (url) => /(^|\.)netflix\.com$/.test(url.hostname),
  video: () => {
    if (!watching()) return null;
    const videos = [...document.querySelectorAll("video")];
    return videos.sort((a, b) => b.videoWidth - a.videoWidth)[0] ?? null;
  },
  async tracks() {
    if (!watching()) return [];
    install();
    const data = await syncedData();
    if (data.error) return [];
    basename = data.basename || null;
    return (data.subtitles ?? []).map(
      (track): SubtitleTrack => ({
        // The language tag (with -CC) is what asbplayer fetches by.
        id: track.language,
        language: track.language.toLowerCase().replace(/-cc$/, ""),
        label: track.label,
        closedCaptions: isCaptions(track),
      }),
    );
  },
  async subtitles(wanted) {
    if (!watching()) return null;
    install();
    const find = (tracks?: AsbTrack[]) => tracks?.find((track) => track.language === wanted.id);
    let url = trackUrl(find((await syncedData()).subtitles));
    if (!url) url = trackUrl(find((await languageData(wanted.id)).subtitles));
    if (!url) return null;
    const response = await fetch(url);
    return response.ok ? response.text() : null;
  },
  title: () => basename ?? (document.title.replace(/\s*[-|]\s*Netflix\s*$/i, "").trim() || null),
  hideOwnSubtitles(hide) {
    const existing = document.getElementById(HIDE_STYLE_ID);
    if (!hide) {
      existing?.remove();
      return;
    }
    if (existing) return;
    const style = document.createElement("style");
    style.id = HIDE_STYLE_ID;
    style.textContent = ".player-timedtext { visibility: hidden !important; }";
    document.head.appendChild(style);
  },
};
