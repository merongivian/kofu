// Every streaming service the overlay can read subtitles from. Adding one:
// a file implementing SubtitleSource, plus a line here. Removing one: the
// reverse.

import type { SubtitleSource } from "../types";
import { netflixSource } from "./netflix";

export const SOURCES: SubtitleSource[] = [netflixSource];
