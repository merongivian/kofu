import { cueKey, type Cue, type RubyPart } from "./types";

/** The span of a line the mouse is over, as the dictionary matched it. */
export type Lit = { cueKey: string; line: number; start: number; length: number } | null;

type Props = {
  cues: Cue[];
  /** Line text → its parts with readings; lines missing here show plain. */
  rubies?: Map<string, RubyPart[]> | null;
  lit: Lit;
  /** The mouse entered a character: look up from there. */
  onScan: (cue: Cue, lineIndex: number, line: string, charIndex: number, element: HTMLElement) => void;
  /** Look up on a tap (click) only, so scrolling a list of lines with a
   * finger doesn't (the iPhone player's subtitle list). */
  tapOnly?: boolean;
};

/** Subtitle cues as real text: one span per character (lookups scan from
 * the hovered one), with furigana when readings are given. */
export default function SubtitleLines({ cues, rubies, lit, onScan, tapOnly = false }: Props) {
  return (
    <>
      {cues.map((cue) => {
        const key = cueKey(cue);
        return (
          <div key={key} className="subtitle-cue">
            {cue.text.split("\n").map((line, lineIndex) => {
              const char = (value: string, index: number) => {
                const on =
                  lit?.cueKey === key && lit.line === lineIndex && index >= lit.start && index < lit.start + lit.length;
                if (tapOnly) {
                  return (
                    <span
                      key={index}
                      className={`sub-char${on ? " lit" : ""}`}
                      onClick={(event) => onScan(cue, lineIndex, line, index, event.currentTarget)}
                    >
                      {value}
                    </span>
                  );
                }
                return (
                  <span
                    key={index}
                    className={`sub-char${on ? " lit" : ""}`}
                    onMouseEnter={(event) => onScan(cue, lineIndex, line, index, event.currentTarget)}
                    // Touch and Pencil (iPad): no hover, so a tap looks the word up.
                    onPointerDown={(event) => {
                      if (event.pointerType !== "mouse") onScan(cue, lineIndex, line, index, event.currentTarget);
                    }}
                  >
                    {value}
                  </span>
                );
              };
              const parts = rubies?.get(line);
              if (!parts) {
                return (
                  <div key={lineIndex} className="subtitle-line">
                    {[...line].map(char)}
                  </div>
                );
              }
              let offset = 0;
              return (
                <div key={lineIndex} className="subtitle-line">
                  {parts.map((part, partIndex) => {
                    const start = offset;
                    const chars = [...part.text];
                    offset += chars.length;
                    const spans = chars.map((value, i) => char(value, start + i));
                    return part.reading ? (
                      <ruby key={partIndex}>
                        {spans}
                        <rt>{part.reading}</rt>
                      </ruby>
                    ) : (
                      spans
                    );
                  })}
                </div>
              );
            })}
          </div>
        );
      })}
    </>
  );
}
