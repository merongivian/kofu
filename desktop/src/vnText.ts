/** A visual novel's own text, as the engine reports it: each character on
 * screen and its box (game pixels), turned into the lines a player reads. */

/** A character on screen (the engine's `screen_text`): text, box, written
 * vertically, which layer. */
export type Glyph = { t: string; x: number; y: number; w: number; h: number; v: boolean; l: number };

export type Box = { x: number; y: number; w: number; h: number };

/** A line of the game's text: wrapped rows joined; each character's box. */
export type ScreenLine = {
  text: string;
  boxes: Box[];
  /** The name shown with it (【わたし】 above a line of dialogue). */
  speaker: string | null;
};

type Row = { y: number; h: number; x0: number; x1: number; glyphs: Glyph[]; text: string };

/** Ends of a sentence: a row ending so isn't continued by the next. */
const ENDS = /[。」』）)!！?？…―]$/;
/** Starts of a paragraph or a line of dialogue. */
const OPENS = /^[　「『（(]/;
/** A row that is only a name: 【わたし】 (KiriKiri games), ◆わたし◆ (some
 * NScripter ones). */
const SPEAKER = /^(?:【([^】]{1,20})】|◆([^◆]{1,20})◆)$/;

/** A quote opened and not closed yet. */
const unclosed = (text: string) => count(text, "「") > count(text, "」") || count(text, "『") > count(text, "』");
const count = (text: string, mark: string) => text.split(mark).length - 1;

export function screenLines(glyphs: Glyph[]): ScreenLine[] {
  // Rows: characters of about the same size at about the same height.
  const rows: (Row & { l: number })[] = [];
  for (const g of glyphs) {
    if (g.v) continue; // written vertically: not yet
    const row = rows.find(
      (r) =>
        r.l === g.l &&
        Math.abs(r.y - g.y) <= g.h / 3 &&
        Math.abs(r.h - g.h) <= Math.max(r.h, g.h) / 4,
    );
    if (row) row.glyphs.push(g);
    else rows.push({ l: g.l, y: g.y, h: g.h, x0: 0, x1: 0, glyphs: [g], text: "" });
  }
  // Furigana: a row of small characters just above a bigger one.
  const shown = rows.filter(
    (r) => !rows.some((o) => o !== r && o.l === r.l && r.h < o.h * 0.7 && o.y - r.y > 0 && o.y - r.y <= o.h),
  );
  for (const r of shown) {
    r.glyphs.sort((a, b) => a.x - b.x);
    r.x0 = r.glyphs[0].x;
    const last = r.glyphs[r.glyphs.length - 1];
    r.x1 = last.x + last.w;
    r.text = r.glyphs.map((g) => g.t).join("");
  }
  // Reading order: top to bottom (a row may be on another layer than the
  // one it continues: some games draw each row on its own).
  shown.sort((a, b) => a.y - b.y || a.x0 - b.x0);
  const sameColumn = (a: Row, b: Row) => Math.abs(a.x0 - b.x0) <= b.h * 2 && Math.abs(a.h - b.h) <= b.h / 4;
  const rightEdge = (r: Row) => Math.max(...shown.filter((o) => sameColumn(o, r)).map((o) => o.x1));

  const lines: ScreenLine[] = [];
  let previous: Row | null = null;
  let speaker: string | null = null;
  for (const r of shown) {
    const name = SPEAKER.exec(r.text);
    if (name) {
      speaker = name[1] ?? name[2];
      previous = null;
      continue;
    }
    const boxes = r.glyphs.map(({ x, y, w, h }) => ({ x, y, w, h }));
    // A row that runs on from the one above: wrapped at the box's edge, or
    // still inside a quote the line opened (「…！ then the rest below).
    const quoted = lines.length > 0 && unclosed(lines[lines.length - 1].text);
    const continues =
      previous !== null &&
      sameColumn(previous, r) &&
      r.y - previous.y > 0 &&
      r.y - previous.y <= previous.h * 2.2 &&
      (quoted || (previous.x1 >= rightEdge(previous) - previous.h * 2 && !ENDS.test(previous.text))) &&
      !OPENS.test(r.text);
    if (continues && lines.length) {
      const line = lines[lines.length - 1];
      line.text += r.text;
      line.boxes.push(...boxes);
    } else {
      lines.push({ text: r.text, boxes, speaker });
      speaker = null;
    }
    previous = r;
  }
  return lines.filter((line) => line.text.trim() && /[^\s　]/.test(line.text));
}

/** The line and character at a point (game pixels). A line's whole row
 * counts, from its first character to its last and half the way to the
 * rows above and below, and the nearest character in it is picked (a
 * fingertip lands a little off); outside every row is not text. */
export function hitTest(lines: ScreenLine[], x: number, y: number): { line: number; char: number } | null {
  // Every row of every line: where its characters are.
  type RowRef = { line: number; chars: number[]; top: number; bottom: number; left: number; right: number };
  const rows: RowRef[] = [];
  lines.forEach((line, lineIndex) => {
    line.boxes.forEach((box, charIndex) => {
      const row = rows.find((r) => r.line === lineIndex && Math.abs(r.top - box.y) <= box.h / 3);
      if (row) {
        row.chars.push(charIndex);
        row.left = Math.min(row.left, box.x);
        row.right = Math.max(row.right, box.x + box.w);
        row.bottom = Math.max(row.bottom, box.y + box.h);
      } else {
        rows.push({ line: lineIndex, chars: [charIndex], top: box.y, bottom: box.y + box.h, left: box.x, right: box.x + box.w });
      }
    });
  });
  for (const row of rows) {
    const height = row.bottom - row.top;
    // Half the gap to the nearest rows above and below (at most half a
    // row's height), and half a character at either end.
    const above = Math.min(height / 2, ...rows.filter((r) => r.bottom <= row.top).map((r) => (row.top - r.bottom) / 2));
    const below = Math.min(height / 2, ...rows.filter((r) => r.top >= row.bottom).map((r) => (r.top - row.bottom) / 2));
    if (y < row.top - above || y > row.bottom + below || x < row.left - height / 2 || x > row.right + height / 2) continue;
    let best = row.chars[0];
    let distance = Infinity;
    for (const char of row.chars) {
      const box = lines[row.line].boxes[char];
      const d = Math.abs(x - (box.x + box.w / 2));
      if (d < distance) {
        distance = d;
        best = char;
      }
    }
    return { line: row.line, char: best };
  }
  return null;
}
