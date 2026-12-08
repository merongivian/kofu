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
import type { CapturedFile, SubtitleSource, SubtitleTrack } from "../types";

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

/** Dolby Vision codecs: copied frames come out green and magenta (the page
 * gets the video without its colour data), so Kotoba's window says it can't
 * play them and Netflix sends the regular version. */
const DOLBY_VISION = /\b(dvh1|dvhe|dva1|dvav|dav1)\b/i;

function refuseDolbyVision() {
  const w = window as unknown as { __kotobaNoDV?: boolean };
  if (w.__kotobaNoDV) return;
  w.__kotobaNoDV = true;
  const isTypeSupported = MediaSource.isTypeSupported.bind(MediaSource);
  MediaSource.isTypeSupported = (type: string) => !DOLBY_VISION.test(type) && isTypeSupported(type);
  const canPlayType = HTMLMediaElement.prototype.canPlayType;
  HTMLMediaElement.prototype.canPlayType = function (type: string) {
    return DOLBY_VISION.test(type) ? "" : canPlayType.call(this, type);
  };
  const capabilities = navigator.mediaCapabilities;
  if (capabilities?.decodingInfo) {
    const decodingInfo = capabilities.decodingInfo.bind(capabilities);
    capabilities.decodingInfo = (config: MediaDecodingConfiguration) =>
      DOLBY_VISION.test(config.video?.contentType ?? "")
        ? Promise.resolve({ supported: false, smooth: false, powerEfficient: false } as MediaCapabilitiesDecodingInfo)
        : decodingInfo(config);
  }
}

/** Netflix's player for the title playing (its own API, as asbplayer uses). */
function netflixPlayer() {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const videoPlayer = (window as any).netflix?.appContext?.state?.playerApp?.getAPI?.()?.videoPlayer;
  const ids: string[] = videoPlayer?.getAllPlayerSessionIds?.() ?? [];
  return ids.length ? videoPlayer.getVideoPlayerBySessionId(ids[ids.length - 1]) : null;
}

/** Netflix's seek-bar preview (320×180, one every 10 s) for `time`: a
 * plain image, so it works where screenshots of the protected video come
 * out black (everything after the first couple of minutes). */
function previewImage(time: number): CapturedFile | null {
  try {
    const frame = netflixPlayer()?.getTrickPlayFrame?.(Math.round(time * 1000));
    const image: ArrayLike<number> | undefined = frame?.image;
    // A JPEG (starts FF D8).
    if (!image || image.length < 100 || image[0] !== 0xff || image[1] !== 0xd8) return null;
    let binary = "";
    for (let i = 0; i < image.length; i += 0x8000) {
      binary += String.fromCharCode(...Array.from(Array.prototype.slice.call(image, i, i + 0x8000) as number[]));
    }
    return { base64: btoa(binary), extension: "jpg" };
  } catch {
    return null;
  }
}

export const netflixSource: SubtitleSource = {
  name: "Netflix",
  matches: (url) => /(^|\.)netflix\.com$/.test(url.hostname),
  prepare: refuseDolbyVision,
  previewImage,
  setPaused(paused) {
    try {
      const player = netflixPlayer();
      if (!player) return false;
      if (paused) player.pause();
      else player.play();
      return true;
    } catch {
      return false;
    }
  },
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
  show() {
    // Netflix's player knows the title it's playing (as asbplayer reads it).
    const id = Number(location.pathname.match(/\/watch\/(\d+)/)?.[1]);
    if (!id) return null;
    try {
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const api = (window as any).netflix?.appContext?.state?.playerApp?.getAPI?.();
      const video = api?.getVideoMetadataByVideoId?.(id)?.getCurrentVideo?.();
      const title = video?.getTitle?.();
      if (typeof title !== "string" || !title) return null;
      if (video.isEpisodic?.() !== true) return { title, movie: true };
      const season = Number(video.getSeason?.()?._season?.seq);
      const episode = Number(video.getEpisodeNumber?.());
      return {
        title,
        season: Number.isFinite(season) && season > 0 ? season : null,
        episode: Number.isFinite(episode) && episode > 0 ? episode : null,
        episode_title: video.getEpisodeTitle?.() || null,
      };
    } catch {
      return null;
    }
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
