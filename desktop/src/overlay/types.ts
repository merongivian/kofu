// Shapes shared by Kotoba's player and the overlay added to streaming pages.
// Nothing here knows about a particular site or how Kotoba is reached.

import type { Coverage, LookupResult, TargetWord } from "../dictionary";

/** One timed subtitle line (or block of lines, joined by "\n"). Seconds. */
export type Cue = { start: number; end: number; text: string; style: string; positioned: boolean };

/** A piece of a subtitle line, with its reading when it has kanji. */
export type RubyPart = { text: string; reading?: string };

export const cueKey = (cue: Cue) => `${cue.start}-${cue.text}`;

/** A line to mine: times on the video's timeline. */
export type MineLine = {
  text: string;
  start: number;
  end: number;
  /** Where the video was when mining (the screenshot's moment). */
  time: number;
  target?: TargetWord | null;
  /** The second subtitles shown with the line. */
  translation?: string | null;
  /** What's playing (the Mining page groups cards by it). */
  show?: ShowRef | null;
};

/** The show (or movie) a card comes from: show → season → episode. */
export type ShowRef = {
  title: string;
  season?: number | null;
  episode?: number | null;
  episode_title?: string | null;
  movie?: boolean;
  /** A song's card: artist → song; no picture of its own. */
  song?: boolean;
  /** A visual novel's card: the game, its screen as the picture. */
  visual_novel?: boolean;
  /** A deck made by hand (Add Deck). */
  custom?: boolean;
  /** The deck list's pictures (media files): a song's artist photo, its cover. */
  picture?: string | null;
  episode_picture?: string | null;
};

/** A screenshot or audio clip captured on the page, base64-encoded. */
export type CapturedFile = { base64: string; extension: string };

export type MineOutcome = { card: { id: string; text: string; word?: string | null }; warnings: string[] };

/** A language second subtitles can be in (Kotoba's list). */
export type Language = { code: string; name: string; common: boolean };

/** How the overlay reaches Kotoba: its commands from the in-app window, or
 * the local bridge from the browser extension. */
export interface Backend {
  furigana(lines: string[]): Promise<RubyPart[][]>;
  /** Languages for second subtitles. */
  languages(): Promise<Language[]>;
  /** Machine-translate lines into `language` (a Language code). */
  translate(lines: string[], language: string): Promise<string[]>;
  lookup(text: string): Promise<LookupResult>;
  parseSubtitles(content: string): Promise<Cue[]>;
  /** `played`: when the line played (wall-clock ms), for sound recorded outside the page. */
  mine(
    line: MineLine,
    media: { image?: CapturedFile; audio?: CapturedFile; title?: string; played?: { from: number; to: number } },
  ): Promise<MineOutcome>;
  /** Bring Kotoba's main window forward, where that's possible. */
  showApp?(): Promise<void>;
  /** Which kinds of dictionaries are installed (to say what's missing). */
  coverage?(): Promise<Coverage>;
  /** A line in Kotoba's log (diagnostics). */
  log?(text: string): void;
}

/** One of a site's text subtitle tracks. */
export type SubtitleTrack = {
  id: string;
  /** Lowercase language tag as the site gives it ("ja", "en", "pt-br"). */
  language: string;
  label: string;
  /** Closed captions: speaker names and sounds ([音楽]) as well. */
  closedCaptions: boolean;
};

/** Where a streaming service's subtitles come from: one per site. */
export interface SubtitleSource {
  /** Short name ("Netflix"), for messages. */
  name: string;
  /** Does this source handle the current page? */
  matches(url: URL): boolean;
  /** The site's own still for `time` (e.g. seek-bar previews), when the
   * video itself can't be copied. */
  previewImage?(time: number): CapturedFile | null;
  /** Pause or resume through the site's own player, which otherwise loses
   * track (Netflix keeps showing its pause screen while the video plays). */
  setPaused?(paused: boolean): boolean;
  /** What's playing: show, season, episode (null when unknown). */
  show?(): ShowRef | null;
  /** Run as soon as the page has loaded, before the video starts (e.g.
   * what the site may stream). */
  prepare?(): void;
  /** The page's main video, once it exists. */
  video(): HTMLVideoElement | null;
  /** The text subtitle tracks the current title has (empty until known). */
  tracks(): Promise<SubtitleTrack[]>;
  /** A track's file text (any format the backend parses), or null. */
  subtitles(track: SubtitleTrack): Promise<string | null>;
  /** Show and episode, for the card's source. */
  title(): string | null;
  /** Hide or show the site's own subtitles while Kotoba's are up. */
  hideOwnSubtitles(hide: boolean): void;
}
