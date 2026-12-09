import { useCallback, useRef, useState, type RefObject } from "react";
import type { LookupResult } from "../dictionary";
import { cueKey, type Cue } from "./types";

/** The scanned span under the mouse and its lookup. */
export type Hover = {
  cueKey: string;
  line: number;
  start: number;
  length: number;
  /** Popup position, relative to the stage: the word's top (popup above
   * it) or bottom (`below`), and the height that fits inside the stage. */
  left: number;
  top: number;
  below: boolean;
  maxHeight: number;
  cue: Cue;
  result: LookupResult | null;
};

type Options = {
  /** The element the popup is positioned in. */
  stage: RefObject<HTMLElement | null>;
  lookup: (text: string) => Promise<LookupResult>;
  /** No dictionaries installed: the popup only says so. */
  hasDictionaries: boolean;
  /** Called when the popup closes (e.g. to resume a video paused by hovering). */
  onHide?: () => void;
};

/** Hover lookup over subtitle characters: look up from the hovered character
 * to the end of its line, keep the popup open while the mouse is on it, hide
 * it shortly after the mouse leaves. */
export function useLookup({ stage, lookup, hasDictionaries, onHide }: Options) {
  const [hover, setHover] = useState<Hover | null>(null);
  const hideTimer = useRef<number | undefined>(undefined);
  const seq = useRef(0);
  const lastScan = useRef("");
  const onHideRef = useRef(onHide);
  onHideRef.current = onHide;

  const hide = useCallback(() => {
    window.clearTimeout(hideTimer.current);
    seq.current++;
    lastScan.current = "";
    setHover(null);
    onHideRef.current?.();
  }, []);

  const scheduleHide = useCallback(() => {
    window.clearTimeout(hideTimer.current);
    hideTimer.current = window.setTimeout(hide, 300);
  }, [hide]);

  const keepOpen = useCallback(() => window.clearTimeout(hideTimer.current), []);

  const scan = useCallback(
    (cue: Cue, lineIndex: number, line: string, charIndex: number, element: HTMLElement) => {
      keepOpen();
      const key = cueKey(cue);
      const scanKey = `${key}|${lineIndex}|${charIndex}`;
      if (lastScan.current === scanKey) return;
      lastScan.current = scanKey;

      const box = stage.current?.getBoundingClientRect();
      const rect = element.getBoundingClientRect();
      if (!box) return;
      // Above the word, as tall as the room there allows; below it when
      // there's little room above (a top line of dual subtitles) and more below.
      const GAP = 10;
      const MARGIN = 8;
      const roomAbove = rect.top - box.top - GAP - MARGIN;
      const roomBelow = box.bottom - rect.bottom - GAP - MARGIN;
      const below = roomAbove < 260 && roomBelow > roomAbove;
      const position = {
        left: Math.min(Math.max(rect.left - box.left, 16), box.width - 16),
        top: below ? rect.bottom - box.top : rect.top - box.top,
        below,
        maxHeight: Math.max(120, Math.min(560, below ? roomBelow : roomAbove)),
      };
      const base = { cueKey: key, line: lineIndex, start: charIndex, cue, ...position };
      if (!hasDictionaries) {
        setHover({ ...base, length: 1, result: null });
        return;
      }

      const current = ++seq.current;
      const text = [...line].slice(charIndex).join("");
      lookup(text)
        .then((result) => {
          if (current !== seq.current) return;
          if (!result.groups.length && !result.kanji.length) {
            setHover(null); // punctuation, unknown text
            return;
          }
          setHover({ ...base, length: result.groups[0]?.source_len ?? 1, result });
        })
        .catch(() => {});
    },
    [hasDictionaries, keepOpen, lookup, stage],
  );

  return { hover, setHover, scan, hide, scheduleHide, keepOpen };
}

/** Where the hovered word starts in its cue's whole text (lines joined by
 * "\n"), so a study card quizzes exactly what was looked up. */
export function hoverOffset(hover: Hover): number {
  const lines = hover.cue.text.split("\n");
  return lines.slice(0, hover.line).reduce((sum, line) => sum + [...line].length + 1, 0) + hover.start;
}
