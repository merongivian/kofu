import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import Markdown, { FINAL_LINE, inline } from "./Markdown";
import ProgressRing from "./ProgressRing";
import GlassSelect from "./GlassSelect";

/** Ask AI, shared by the manga reader (a bubble's text) and the player (a
 * subtitle line): the user's AI services explain the text, streamed, with
 * a part of it picked to explain in detail. */

/** A part of the text (characters, end excluded); none: all of it. */
export type Focus = [number, number] | null;

/** An explanation: streaming, done, or failed (every service, why);
 * `failures` also lists services that failed before the one that answered. */
export type Explanation = { request: string; focus: Focus; status: "streaming" | "done" | "failed"; text: string; by: string; failures: string[] };
export const EMPTY_EXPLANATION: Explanation = { request: "", focus: null, status: "streaming", text: "", by: "", failures: [] };

/** One of the user's AI services, in the order they're tried. */
export type AiChoice = { name: string; model: string };

/** What to ask about: the text, where it comes from, and what came before
 * it (the asked line marked >>> <<<, nothing after it). */
export type AskInput = { kind: "manga" | "video" | "song" | "visual_novel"; title: string; part: string; text: string; context: string[] };

type ExplainEvent = { request: string; kind: "start" | "text" | "failed"; provider?: string; model?: string; text?: string; error?: string };

/** The user's AI services and the explanations asked for (by key: a box,
 * a subtitle line), each asked afresh every time. */
export function useAiExplain(onError: (message: string) => void) {
  const [choices, setChoices] = useState<AiChoice[]>([]);
  const [explanations, setExplanations] = useState<Record<string, Explanation>>({});
  const explanationsRef = useRef(explanations);
  explanationsRef.current = explanations;
  /** What each key was asked about, for Ask again and another service. */
  const asks = useRef(new Map<string, AskInput>());

  useEffect(() => {
    invoke<AiChoice[]>("ai_choices")
      .then(setChoices)
      .catch(() => {});
  }, []);

  /** Ask about `key` (with `input`, or what it was asked about before). */
  const ask = useCallback(async (key: string, input?: AskInput, focus: Focus = null) => {
    const what = input ?? asks.current.get(key);
    if (!what) return;
    asks.current.set(key, what);
    const request = `${key}:${Date.now()}`;
    // Only this request's answer shows (an earlier one still streaming for
    // the same key is left out).
    const update = (change: (e: Explanation) => Explanation) =>
      setExplanations((current) => {
        const x = current[key];
        return x?.request === request ? { ...current, [key]: change(x) } : current;
      });
    setExplanations((current) => ({ ...current, [key]: { ...EMPTY_EXPLANATION, request, focus } }));
    const stop = await listen<ExplainEvent>("manga-explain", ({ payload: e }) => {
      if (e.request !== request) return;
      if (e.kind === "start") update((x) => ({ ...x, text: "", by: `${e.provider} · ${e.model}` }));
      else if (e.kind === "text") update((x) => ({ ...x, text: x.text + (e.text ?? "") }));
      else update((x) => ({ ...x, text: "", failures: [...x.failures, `${e.provider}: ${e.error}`] }));
    });
    try {
      await invoke("ai_explain", { request, ...what, focus });
      update((x) => ({ ...x, status: "done" }));
    } catch (err) {
      update((x) => ({ ...x, status: "failed", failures: x.failures.length ? x.failures : [String(err)] }));
    } finally {
      stop();
    }
  }, []);

  /** Another service picked: it's tried first from now on (top of the
   * list in Settings), and asked about `key` now (the same part). */
  const pick = useCallback(
    async (index: number, key: string | null) => {
      try {
        await invoke("ai_make_default", { index });
        setChoices(await invoke<AiChoice[]>("ai_choices"));
      } catch (err) {
        onError(String(err));
        return;
      }
      if (key) ask(key, undefined, explanationsRef.current[key]?.focus ?? null);
    },
    [ask, onError],
  );

  return { choices, ready: choices.length > 0, explanations, ask, pick };
}

/**
 * The text, to pick a part of with iOS's own text selection (press and
 * hold, then drag its handles). What's asked about is underlined: all of
 * it at first, then the last selection (kept so Ask again can use it after
 * the tap clears it); a plain tap on the text goes back to all of it. Ask
 * again explains the pick (all of it: the whole text, piece by piece).
 */
function PartPicker({ text, focus, onAsk }: { text: string; focus: Focus; onAsk: (focus: Focus) => void }) {
  const chars = [...text];
  const [pick, setPick] = useState<Focus>(focus);
  const textRef = useRef<HTMLDivElement>(null);
  // Other text, or another answer's part: start from that.
  useEffect(() => {
    setPick(focus);
  }, [text, focus]);

  // What's selected in the text, as character offsets.
  useEffect(() => {
    const onChange = () => {
      const element = textRef.current;
      const selection = document.getSelection();
      if (!element || !selection || selection.isCollapsed || selection.rangeCount === 0) return;
      const range = selection.getRangeAt(0);
      if (!element.contains(range.startContainer) || !element.contains(range.endContainer)) return;
      const offset = (node: Node, at: number) => {
        const before = document.createRange();
        before.selectNodeContents(element);
        before.setEnd(node, at);
        return [...before.toString()].length;
      };
      const start = offset(range.startContainer, range.startOffset);
      const end = offset(range.endContainer, range.endOffset);
      if (end > start) setPick(start === 0 && end === chars.length ? null : [start, end]);
    };
    document.addEventListener("selectionchange", onChange);
    return () => document.removeEventListener("selectionchange", onChange);
  }, [chars.length]);

  const [start, end] = pick ?? [0, chars.length];
  return (
    <div className="manga-part-picker">
      <div
        ref={textRef}
        className="manga-part-text"
        lang="ja"
        onClick={() => {
          // A plain tap (nothing selected): all of it again.
          if (document.getSelection()?.isCollapsed) setPick(null);
        }}
      >
        {/* A span per character, always: only classes change while
            selecting, so iOS's selection isn't disturbed. */}
        {chars.map((char, i) => (
          // What's asked about is underlined: all of it at first.
          <span key={i} className={i >= start && i < end ? "picked" : undefined}>
            {char}
          </span>
        ))}
      </div>
      <button
        className="manga-part-ask"
        onClick={() => {
          document.getSelection()?.removeAllRanges();
          onAsk(pick);
        }}
      >
        Ask again
      </button>
    </div>
  );
}

/** A bubble's top line: the AI service (a dropdown with several), what went
 * wrong, and ✕ to close it (it stays until closed). */
export function BubbleHead({
  by,
  onClose,
  choices,
  onPick,
  message,
}: {
  by: string;
  onClose: () => void;
  choices?: AiChoice[];
  onPick?: (index: number) => void;
  /** What went wrong (after the service). */
  message?: ReactNode;
}) {
  // Several AI services: pick another one (asks it now, and it's tried
  // first from then on).
  const picked = choices?.findIndex((c) => `${c.name} · ${c.model}` === by) ?? -1;
  return (
    <div className="manga-bubble-head">
      {choices && choices.length > 1 && onPick ? (
        <GlassSelect
          className="manga-ai-picker"
          value={picked >= 0 ? picked : 0}
          onChange={(event) => onPick(Number(event.target.value))}
          aria-label="AI service"
        >
          {choices.map((choice, index) => (
            <option key={index} value={index}>
              {choice.name} · {choice.model}
            </option>
          ))}
        </GlassSelect>
      ) : (
        <span className="manga-translation-by">{by}</span>
      )}
      {/* What went wrong: after the service, before ✕. */}
      {message ? <div className="manga-bubble-message">{message}</div> : <span className="manga-bubble-gap" />}
      <button className="manga-bubble-close" onClick={onClose} aria-label="Close">
        ✕
      </button>
    </div>
  );
}

/** The explanation: the service and what went wrong on top, the text to
 * pick a part of with Ask again, the answer, and a translation under it
 * (machine translation, or the second subtitles) for comparison. */
export function AiExplanation({
  explanation,
  translation,
  onClose,
  choices,
  onPick,
  text,
  onAsk,
  className,
}: {
  explanation: Explanation;
  translation?: { text: string; by: string };
  onClose: () => void;
  choices: AiChoice[];
  onPick: (index: number) => void;
  /** The text, to pick a part of. */
  text: string;
  onAsk: (focus: Focus) => void;
  /** Extra class for where it shows (a side panel in the player). */
  className?: string;
}) {
  // The closing translation line is set apart under the rest.
  const lines = explanation.text.split("\n");
  let finalAt = -1;
  lines.forEach((line, i) => {
    if (FINAL_LINE.test(line.trim())) finalAt = i;
  });
  const body = (finalAt >= 0 ? lines.slice(0, finalAt) : lines).join("\n");
  const final = finalAt >= 0 ? lines.slice(finalAt).join(" ").trim().replace(FINAL_LINE, "") : "";
  // Services that failed (the next was tried), or all of them failed.
  const current = explanation.by.split(" · ")[0];
  const waiting = explanation.status === "streaming" && !explanation.text.trim();
  const message =
    explanation.status === "failed" ? (
      <>
        <strong className="bad">{choices.length > 1 ? "None of your AI services answered" : "The AI didn't answer"}</strong>
        {explanation.failures.map((failure, i) => (
          <span key={i}>{failure}</span>
        ))}
      </>
    ) : explanation.failures.length > 0 ? (
      <>
        {explanation.failures.map((failure, i) => (
          <span key={i} className="warn">
            {failure}
          </span>
        ))}
        <strong>{waiting ? `Trying ${current || "the next one"}…` : `Answered by ${current}`}</strong>
      </>
    ) : null;
  return (
    <div className={`manga-translation-bubble manga-explain-bubble${className ? ` ${className}` : ""}`} role="status" lang="en">
      <BubbleHead by={explanation.by} onClose={onClose} choices={choices} onPick={onPick} message={message} />
      <PartPicker text={text} focus={explanation.focus} onAsk={onAsk} />
      <div className="manga-explain-scroll">
        {body.trim() && <Markdown text={body} className="explain-md" />}
        {final && <p className="explain-final">{inline(final)}</p>}
        {waiting && (
          <p className="explain-wait">
            <ProgressRing done={0} total={0} size={14} /> {current ? `Asking ${current}…` : "Asking…"}
          </p>
        )}
        {translation?.text && (
          <p className="explain-machine">
            <span>{translation.by}</span>
            {translation.text}
          </p>
        )}
      </div>
    </div>
  );
}
