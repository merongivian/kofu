import { createElement, Fragment, type CSSProperties, type ReactNode } from "react";

// ------------------------------------------------------------------ types --

export type Tag = { name: string; category: string; notes: string };
export type Definition = {
  dictionary: string;
  dictionary_id: number;
  tags: Tag[];
  glossary: unknown;
};
export type Frequency = { dictionary: string; display: string; value?: number | null };
export type Pitch = { dictionary: string; reading: string; positions: number[] };
export type TermGroup = {
  expression: string;
  reading: string;
  source: string;
  source_len: number;
  reasons: string[];
  definitions: Definition[];
  frequencies: Frequency[];
  pitches: Pitch[];
};
export type KanjiEntry = {
  character: string;
  dictionary: string;
  onyomi: string;
  kunyomi: string;
  meanings: string[];
  frequencies: Frequency[];
};

/** One block per character, merging what each kanji dictionary says. */
export function KanjiList({ kanji }: { kanji: KanjiEntry[] }) {
  const byChar = new Map<string, KanjiEntry[]>();
  for (const entry of kanji) byChar.set(entry.character, [...(byChar.get(entry.character) ?? []), entry]);
  return (
    <>
      {[...byChar.entries()].map(([character, entries]) => (
        <section key={character} className="kanji-entry">
          <span className="kanji-char">{character}</span>
          <div className="kanji-body">
            {entries.map((entry, i) => (
              <div key={i} className="kanji-source">
                <div className="kanji-readings">
                  {entry.onyomi && <span>音 {entry.onyomi}</span>}
                  {entry.kunyomi && <span>訓 {entry.kunyomi}</span>}
                  {entry.frequencies.slice(0, 2).map((f, j) => (
                    <span key={j} className="term-chip freq" title={f.dictionary}>
                      {f.dictionary.split(/[\s[(]/)[0]} {f.display}
                    </span>
                  ))}
                </div>
                {entry.meanings.length > 0 && (
                  <div className="kanji-meanings">{entry.meanings.slice(0, 8).join(", ")}</div>
                )}
              </div>
            ))}
          </div>
        </section>
      ))}
    </>
  );
}
export type LookupResult = { groups: TermGroup[]; kanji: KanjiEntry[] };

export type DictionaryInfo = {
  id: number;
  title: string;
  revision: string;
  author?: string | null;
  url?: string | null;
  description?: string | null;
  attribution?: string | null;
  terms: number;
  meta: number;
  kanji: number;
  /** Words with furigana (JmdictFurigana). */
  furigana: number;
  /** Frequency entries (meta also counts pitch accent). */
  frequency: number;
  priority: number;
  enabled: boolean;
  source_url?: string | null;
};

/** Which kinds of dictionaries are on (Kotoba's `dictionary_coverage`), so
 * the popup and Mining page say what's missing instead of showing nothing.
 * Any dictionary of a kind counts: Jitendex, a JMdict in another language… */
export type Coverage = { words: boolean; kanji: boolean; frequency: boolean; furigana: boolean };

/** "Missing: kanji details, frequency — …" for what a word's entry lacks. */
export function missingNote(coverage: Coverage | null, hasKanji: boolean): string | null {
  if (!coverage) return null;
  const missing = [
    !coverage.kanji && hasKanji ? "kanji details (a Kanji dictionary, e.g. KANJIDIC)" : null,
    !coverage.frequency ? "how common it is (a Frequency dictionary, e.g. JPDB)" : null,
  ].filter(Boolean);
  return missing.length ? `Missing ${missing.join(" and ")}: add in Settings → Dictionaries.` : null;
}

export type TargetWord = {
  word: string;
  reading: string;
  /** The popup entry; the backend stores all of it on the card. */
  entry?: TermGroup;
  /** Where the popup matched the word in the line's text, in characters. */
  start?: number;
  length?: number;
};

export type CardDefinition = { dictionary: string; tags: string[]; text: string; glossary: unknown };

export type WordDetails = {
  reasons: string[];
  definitions: CardDefinition[];
  frequencies: Frequency[];
  pitches: Pitch[];
  kanji: KanjiEntry[];
};

// ------------------------------------------- Yomitan structured content --

type ScNode =
  | string
  | ScNode[]
  | {
      type?: string;
      tag?: string;
      text?: string;
      content?: ScNode;
      style?: Record<string, string | number>;
      data?: Record<string, string>;
      title?: string;
      colSpan?: number;
      rowSpan?: number;
      lang?: string;
    }
  | null
  | undefined;

const TAGS = new Set([
  "span", "div", "ol", "ul", "li", "table", "thead", "tbody", "tfoot", "tr", "td", "th",
  "ruby", "rt", "rp", "details", "summary", "b", "i", "em", "strong", "sup", "sub",
]);

const STYLE_KEYS = new Set([
  "fontStyle", "fontWeight", "fontSize", "color", "backgroundColor", "textDecorationLine",
  "textDecorationStyle", "textDecorationColor", "verticalAlign", "textAlign", "marginTop",
  "marginLeft", "marginRight", "marginBottom", "paddingTop", "paddingLeft", "paddingRight",
  "paddingBottom", "padding", "listStyleType", "borderStyle", "borderWidth", "borderColor",
  "borderRadius", "wordBreak", "whiteSpace", "textEmphasis",
]);

function safeStyle(style?: Record<string, string | number>): CSSProperties | undefined {
  if (!style) return undefined;
  const out: Record<string, string | number> = {};
  for (const [key, value] of Object.entries(style)) {
    // Strings only from an allowlist, and never url(): dictionaries are untrusted.
    if (STYLE_KEYS.has(key) && !String(value).includes("url(")) out[key] = value;
  }
  return out as CSSProperties;
}

function renderSc(node: ScNode, key?: number | string): ReactNode {
  if (node == null) return null;
  if (typeof node === "string") return node;
  if (Array.isArray(node)) return node.map((child, i) => <Fragment key={i}>{renderSc(child, i)}</Fragment>);
  if (node.type === "structured-content") return renderSc(node.content, key);
  if (node.type === "text") return node.text ?? null;
  if (node.type === "image" || node.tag === "img") return null;
  if (!node.tag) return renderSc(node.content, key);
  if (node.tag === "br") return <br key={key} />;

  const tag = TAGS.has(node.tag) ? node.tag : "span"; // links become plain spans
  const props: Record<string, unknown> = { key, style: safeStyle(node.style) };
  if (node.title) props.title = node.title;
  if (node.lang) props.lang = node.lang;
  if ((tag === "td" || tag === "th") && node.colSpan) props.colSpan = node.colSpan;
  if ((tag === "td" || tag === "th") && node.rowSpan) props.rowSpan = node.rowSpan;
  for (const [name, value] of Object.entries(node.data ?? {})) {
    if (/^[a-z0-9-]+$/i.test(name)) props[`data-sc-${name}`] = String(value);
  }
  return createElement(tag, props, renderSc(node.content));
}

/** One glossary array (strings, structured content, or deinflection pairs). */
export function Glossary({ glossary }: { glossary: unknown }) {
  const items = Array.isArray(glossary) ? (glossary as ScNode[]) : [glossary as ScNode];
  const rendered = items
    .map((item) => {
      // `[form, [rules]]` entries from "forms" dictionaries.
      if (Array.isArray(item) && typeof item[0] === "string" && Array.isArray(item[1])) {
        return `→ ${item[0]}`;
      }
      return renderSc(item);
    })
    .filter((node) => node !== null && node !== "");
  if (rendered.length === 1) return <div className="gloss">{rendered[0]}</div>;
  return (
    <ol className="gloss">
      {rendered.map((node, i) => (
        <li key={i}>{node}</li>
      ))}
    </ol>
  );
}

// Parts of Jitendex/JMdict structured content that are context, not meaning.
const SKIP_IN_TEXT = new Set(["example-sentence", "attribution", "xref", "forms", "references", "extra-info"]);
const BLOCK = new Set(["li", "div", "tr", "ol", "ul", "details"]);

/** Plain text for flashcards: meanings only, one sense per line. */
export function glossaryText(glossary: unknown): string {
  const parts: string[] = [];
  const walk = (node: ScNode) => {
    if (node == null) return;
    if (typeof node === "string") {
      parts.push(node);
      return;
    }
    if (Array.isArray(node)) {
      if (typeof node[0] === "string" && Array.isArray(node[1])) return;
      node.forEach(walk);
      return;
    }
    if (node.type === "text") parts.push(node.text ?? "");
    if (node.type === "image" || node.tag === "rt" || node.tag === "rp" || node.tag === "img") return;
    if (node.data?.content && SKIP_IN_TEXT.has(node.data.content)) return;
    if (node.data?.content === "part-of-speech-info" || node.data?.content === "misc-info") return;
    const block = node.tag ? BLOCK.has(node.tag) : false;
    if (block) parts.push("\n");
    walk(node.content);
    if (block) parts.push("\n");
  };
  const items = Array.isArray(glossary) ? glossary : [glossary];
  for (const item of items as ScNode[]) {
    walk(item);
    parts.push("\n");
  }
  return parts
    .join("")
    .split("\n")
    .map((line) => line.replace(/\s+/g, " ").trim())
    .filter(Boolean)
    .join("; ")
    .slice(0, 500);
}

// ---------------------------------------------------------------- pitch --

const SMALL_KANA = new Set([..."ゃゅょぁぃぅぇぉゎャュョァィゥェォヮ"]);

function morae(reading: string): string[] {
  const out: string[] = [];
  for (const char of reading) {
    if (SMALL_KANA.has(char) && out.length) out[out.length - 1] += char;
    else out.push(char);
  }
  return out;
}

/** Reading drawn with a high/low line and a downstep mark. */
export function PitchView({ reading, position }: { reading: string; position: number }) {
  const parts = morae(reading);
  return (
    <span className="pitch" title={`Pitch accent [${position}]`}>
      {parts.map((mora, i) => {
        const n = i + 1;
        const high = position === 0 ? n > 1 : position === 1 ? n === 1 : n > 1 && n <= position;
        const drop = position > 0 && n === position;
        return (
          <span key={i} className={`mora${high ? " high" : ""}${drop ? " drop" : ""}`}>
            {mora}
          </span>
        );
      })}
      <span className="pitch-num">[{position}]</span>
    </span>
  );
}

// ---------------------------------------------------------------- popup --

export function Furigana({ expression, reading }: { expression: string; reading: string }) {
  if (!reading || reading === expression) return <span className="term-expression">{expression}</span>;
  return (
    <ruby className="term-expression">
      {expression}
      <rt>{reading}</rt>
    </ruby>
  );
}

export function DictionaryPopup({
  result,
  coverage,
  mined,
  miningWord,
  onMine,
  onPlay,
}: {
  result: LookupResult | null;
  /** Unknown (null): assume both, say nothing. */
  coverage: Coverage | null;
  mined: Set<string>;
  miningWord: string | null;
  /** Absent: no mining here (no Mine buttons). */
  onMine?: (group: TermGroup) => void;
  /** Say a word (▶ next to it); absent: no button. */
  onPlay?: (group: TermGroup) => void;
}) {
  const noWords = coverage !== null && !coverage.words;
  const noKanji = coverage !== null && !coverage.kanji;
  const missingWords = (
    <div className="dict-empty">
      No word dictionary installed, so no meanings. Add one in <strong>Settings → Dictionaries</strong>: Jitendex
      (English, recommended), JMdict in your language, or a Japanese-only one.
    </div>
  );
  if (noWords && noKanji) return missingWords;
  if (!result) return <div className="dict-empty">Looking up…</div>;
  if (!result.groups.length && !result.kanji.length) return noWords ? missingWords : <div className="dict-empty">No matches</div>;

  return (
    <div className="dict-results">
      {noWords && missingWords}
      {result.groups.map((group) => {
        const key = `${group.expression}|${group.reading}`;
        const isMined = mined.has(group.expression);
        return (
          <section key={key} className="term">
            <header className="term-head">
              <Furigana expression={group.expression} reading={group.reading} />
              {onPlay && (
                <button className="term-play" onClick={() => onPlay(group)} title="Hear it" aria-label="Hear it">
                  ▶
                </button>
              )}
              {onMine && (
                <button
                  className={`term-mine${isMined ? " mined" : ""}`}
                  disabled={miningWord === key}
                  onClick={() => onMine(group)}
                  title={isMined ? "Already mined — mine again" : "Mine this word with the sentence"}
                >
                  {miningWord === key ? "…" : isMined ? "✓ Mined" : "＋ Mine"}
                </button>
              )}
            </header>

            <div className="term-meta">
              {group.reasons.length > 0 && (
                <span className="term-chip reason">« {group.reasons.join(" « ")}</span>
              )}
              {group.frequencies.slice(0, 3).map((frequency, i) => (
                <span key={i} className="term-chip freq" title={frequency.dictionary}>
                  {frequency.dictionary.split(/[\s[(]/)[0]} {frequency.display}
                </span>
              ))}
              {group.pitches.slice(0, 1).flatMap((pitch) =>
                pitch.positions.slice(0, 2).map((position) => (
                  <PitchView key={`${pitch.dictionary}-${position}`} reading={pitch.reading} position={position} />
                )),
              )}
            </div>

            {group.definitions.map((definition, i) => (
              <div key={i} className="term-def">
                <div className="term-def-head">
                  <span className="term-dict">{definition.dictionary}</span>
                  {definition.tags
                    .filter((tag) => tag.name !== "★" && tag.name !== "⭐")
                    .slice(0, 6)
                    .map((tag) => (
                      <span key={tag.name} className="term-tag" title={tag.notes || tag.name}>
                        {tag.name}
                      </span>
                    ))}
                </div>
                <Glossary glossary={definition.glossary} />
              </div>
            ))}
          </section>
        );
      })}

      <KanjiList kanji={result.kanji} />
      {result.groups.length > 0 && missingNote(coverage, result.groups.some((g) => /\p{sc=Han}/u.test(g.expression))) && (
        <div className="dict-note">
          {missingNote(coverage, result.groups.some((g) => /\p{sc=Han}/u.test(g.expression)))}
        </div>
      )}
    </div>
  );
}
