import { Fragment, type ReactNode } from "react";

/**
 * The bit of Markdown AI answers use, as React elements (never as HTML, so
 * nothing in an answer can run): headings, numbered and bulleted lists
 * (nested by indent), tables, paragraphs, and **bold**, *italic*, `code`.
 * Text still streaming in renders as it is so far.
 */
/** Turns a run of plain text into elements (e.g. tappable words). */
export type RenderText = (text: string) => ReactNode;
const plainText: RenderText = (text) => text;

export default function Markdown({ text, className, renderText = plainText }: { text: string; className?: string; renderText?: RenderText }) {
  return <div className={className}>{blocks(text, renderText)}</div>;
}

/** **bold**, *italic* and `code` in a line. */
export function inline(text: string, render: RenderText = plainText): ReactNode[] {
  const out: ReactNode[] = [];
  const pattern = /\*\*(.+?)\*\*|__(.+?)__|`([^`]+)`|\*([^*\s][^*]*?)\*/g;
  let last = 0;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(text))) {
    if (match.index > last) out.push(<Fragment key={out.length}>{render(text.slice(last, match.index))}</Fragment>);
    const key = out.length;
    if (match[1] ?? match[2]) out.push(<strong key={key}>{render(match[1] ?? match[2])}</strong>);
    else if (match[3]) out.push(<code key={key}>{render(match[3])}</code>);
    else out.push(<em key={key}>{render(match[4])}</em>);
    last = match.index + match[0].length;
  }
  if (last < text.length) out.push(<Fragment key={out.length}>{render(text.slice(last))}</Fragment>);
  return out;
}

type Line = { indent: number; text: string };

/** The closing "**Translation:** …" line of an explanation (in a few
 * languages, in case the answer translated the label too). */
export const FINAL_LINE =
  /^\**\s*(translation|traducción|traduccion|traduction|übersetzung|tradução|traducao|traduzione|vertaling|перевод|번역|翻译|翻譯)\s*\**\s*[:：]\s*\**\s*/i;

const BULLET = /^([-*•+])\s+(.*)$/;
const NUMBERED = /^(\d+)[.)]\s+(.*)$/;
const HEADING = /^#{1,6}\s+(.*)$/;
const TABLE_RULE = /^\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?$/;

function blocks(text: string, render: RenderText): ReactNode[] {
  const lines: Line[] = text.split("\n").map((raw) => {
    const expanded = raw.replace(/\t/g, "  ");
    return { indent: expanded.length - expanded.trimStart().length, text: expanded.trim() };
  });
  const out: ReactNode[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (!line.text) {
      i++;
      continue;
    }
    const key = out.length;
    if (/^(-{3,}|\*{3,}|_{3,})$/.test(line.text)) {
      out.push(<hr key={key} />);
      i++;
      continue;
    }
    const heading = line.text.match(HEADING);
    if (heading) {
      out.push(<h4 key={key}>{inline(heading[1], render)}</h4>);
      i++;
      continue;
    }
    if (line.text.startsWith("|")) {
      const rows: string[] = [];
      while (i < lines.length && lines[i].text.startsWith("|")) rows.push(lines[i++].text);
      out.push(table(rows, key, render));
      continue;
    }
    if (NUMBERED.test(line.text)) {
      // A numbered item heads a section: what follows (until the next
      // number at its level) belongs to it.
      const items: { number: string; head: string; body: Line[] }[] = [];
      while (i < lines.length) {
        const current = lines[i];
        const numbered = current.text.match(NUMBERED);
        if (numbered && current.indent <= line.indent) {
          items.push({ number: numbered[1], head: numbered[2], body: [] });
          i++;
        } else if (items.length && (current.indent > line.indent || !endsSection(current.text))) {
          items[items.length - 1].body.push(current);
          i++;
        } else {
          break;
        }
      }
      out.push(
        <ol key={key} className="md-sections" start={Number(items[0].number)}>
          {items.map((item, n) => (
            <li key={n}>
              <div className="md-section-head">
                <span className="md-num">{item.number}</span>
                <span>{inline(item.head, render)}</span>
              </div>
              {blocks(dedent(item.body), render)}
            </li>
          ))}
        </ol>,
      );
      continue;
    }
    if (BULLET.test(line.text)) {
      const items: { text: string; children: Line[] }[] = [];
      while (i < lines.length) {
        const current = lines[i];
        const bullet = current.text.match(BULLET);
        if (bullet && current.indent <= line.indent) {
          items.push({ text: bullet[2], children: [] });
          i++;
        } else if (items.length && current.text && current.indent > line.indent) {
          items[items.length - 1].children.push(current);
          i++;
        } else {
          break;
        }
      }
      out.push(
        <ul key={key}>
          {items.map((item, n) => (
            <li key={n}>
              {inline(item.text, render)}
              {item.children.length > 0 && blocks(dedent(item.children), render)}
            </li>
          ))}
        </ul>,
      );
      continue;
    }
    // A paragraph: lines up to a blank one or another kind of block.
    const parts: string[] = [];
    while (i < lines.length && lines[i].text && (parts.length === 0 || !startsBlock(lines[i].text))) parts.push(lines[i++].text);
    out.push(<p key={key}>{inline(parts.join(" "), render)}</p>);
  }
  return out;
}

/** A numbered section goes on through bullets, tables and paragraphs,
 * until a heading, a rule or the closing translation. */
function endsSection(text: string) {
  return HEADING.test(text) || /^(-{3,}|\*{3,}|_{3,})$/.test(text) || FINAL_LINE.test(text);
}

function startsBlock(text: string) {
  return BULLET.test(text) || NUMBERED.test(text) || HEADING.test(text) || text.startsWith("|");
}

function dedent(lines: Line[]): string {
  const indents = lines.filter((l) => l.text).map((l) => l.indent);
  const least = indents.length ? Math.min(...indents) : 0;
  return lines.map((l) => (l.text ? " ".repeat(l.indent - least) + l.text : "")).join("\n");
}

function table(rows: string[], key: number, render: RenderText): ReactNode {
  const cells = (row: string) =>
    row
      .replace(/^\|/, "")
      .replace(/\|$/, "")
      .split("|")
      .map((c) => c.trim());
  const [head, ...rest] = rows;
  const body = rest.filter((row) => !TABLE_RULE.test(row));
  const hasHead = rest.length > 0 && TABLE_RULE.test(rest[0]);
  return (
    <div key={key} className="md-table">
      <table>
        {hasHead && (
          <thead>
            <tr>
              {cells(head).map((c, n) => (
                <th key={n}>{inline(c, render)}</th>
              ))}
            </tr>
          </thead>
        )}
        <tbody>
          {(hasHead ? body : [head, ...body]).map((row, r) => (
            <tr key={r}>
              {cells(row).map((c, n) => (
                <td key={n}>{inline(c, render)}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
