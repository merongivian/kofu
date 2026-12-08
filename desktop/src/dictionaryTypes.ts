// Kinds of dictionaries, what Kotoba uses each for, and how to tell an
// installed dictionary's kind: by its catalog category when it came from the
// catalog, else by what it contains (so imported .zips count too). Any
// dictionary of a kind does the job; the recommended one is just a default.

import type { DictionaryInfo } from "./dictionary";

/** What each catalog category is used for (shown in the catalog). */
export const CATEGORY_USE: Record<string, string> = {
  "Word meanings": "Meanings in the popup, and word cards when mining.",
  "Word meanings in Japanese": "Meanings explained in Japanese (monolingual): the popup and word cards.",
  Names: "Readings of names (people, places) in the popup.",
  Kanji: "Each kanji's readings and meaning: the popup's kanji section and kanji details on cards.",
  Frequency: "How common a word is: common words first in the popup, frequency tags on cards.",
  "Kanji frequency": "How common each kanji is, in the popup's kanji section.",
  "Pitch accent": "Each word's pitch accent, in the popup and on cards.",
  Furigana: "More accurate furigana, with readings over each kanji.",
};

/** The kinds the checklist in Settings tracks: what mining needs. */
export type NeededKind = {
  key: string;
  label: string;
  use: string;
  /** Catalog categories that provide it. */
  categories: string[];
  /** Catalog id of the suggested default. */
  recommended: string;
  /** Does this installed dictionary provide it? `category` from the catalog when known. */
  provides: (dictionary: DictionaryInfo, category: string | undefined) => boolean;
};

export const NEEDED_KINDS: NeededKind[] = [
  {
    key: "words",
    label: "Word meanings",
    use: "Meanings in the popup, and word cards (⛏) when mining",
    categories: ["Word meanings", "Word meanings in Japanese"],
    recommended: "jitendex",
    provides: (d, category) => d.terms > 0 && category !== "Names",
  },
  {
    key: "kanji",
    label: "Kanji",
    use: "Each kanji's readings and meaning, in the popup and on cards",
    categories: ["Kanji"],
    recommended: "kanjidic-en",
    provides: (d) => d.kanji > 0,
  },
  {
    key: "frequency",
    label: "Frequency",
    use: "Common words first in the popup, frequency tags on cards",
    categories: ["Frequency"],
    recommended: "jpdb-freq",
    provides: (d) => d.frequency > 0,
  },
  {
    key: "furigana",
    label: "Furigana",
    use: "More accurate furigana, readings over each kanji",
    categories: ["Furigana"],
    recommended: "jmdict-furigana",
    provides: (d) => d.furigana > 0,
  },
];

/** A short type name for an installed dictionary. */
export function kindOf(d: DictionaryInfo, category: string | undefined): string {
  if (category) return category;
  if (d.furigana > 0) return "Furigana";
  if (d.terms > 0) return "Word meanings";
  if (d.kanji > 0) return "Kanji";
  if (d.frequency > 0) return "Frequency";
  if (d.meta > 0) return "Pitch accent / other";
  return "Other";
}
