// Talking to an asbplayer site script running in the page. Its protocol:
// dispatch `asbplayer-get-synced-data` on `document`, and it answers with an
// `asbplayer-synced-data` event whose detail lists the title's subtitle
// tracks; a track whose url is "lazy" is fetched on request with
// `asbplayer-get-synced-language-data` (detail: its language), answered by
// `asbplayer-synced-language-data`.

/** asbplayer's VideoData / VideoDataSubtitleTrack, as much as Kotoba uses. */
export type AsbTrack = { id: string; label: string; language: string; url?: string | string[]; extension: string };
export type AsbVideoData = { basename: string; error?: string; subtitles?: AsbTrack[] };

/** Dispatch `request` and wait for the `response` event's detail. */
function ask(request: string, response: string, detail?: unknown, timeout = 20000): Promise<AsbVideoData> {
  return new Promise((resolve, reject) => {
    const timer = window.setTimeout(() => {
      document.removeEventListener(response, onResponse);
      reject(new Error(`no answer from asbplayer's site script (${request})`));
    }, timeout);
    const onResponse = (event: Event) => {
      window.clearTimeout(timer);
      document.removeEventListener(response, onResponse);
      resolve((event as CustomEvent<AsbVideoData>).detail);
    };
    document.addEventListener(response, onResponse);
    document.dispatchEvent(new CustomEvent(request, { detail }));
  });
}

/** The title's tracks and name. */
export const syncedData = () => ask("asbplayer-get-synced-data", "asbplayer-synced-data");

/** Same, after making sure `language`'s track has a download URL. */
export const languageData = (language: string) =>
  ask("asbplayer-get-synced-language-data", "asbplayer-synced-language-data", language);

/** A track's URL, when it has one. */
export function trackUrl(track: AsbTrack | undefined): string | null {
  const url = Array.isArray(track?.url) ? track?.url[0] : track?.url;
  return url && url !== "lazy" ? url : null;
}
