/**
 * Settings › Review notifications: which decks they come from (notifyPlan.ts).
 * The rows in Settings, and their two pages: Decks (which types, in what
 * order, newest or oldest first) and Up next (the decks in the order they'll
 * be sent; swiped left, Next or Skip).
 */

import { useEffect, useRef, useState } from "react";
import GlassSelect from "./GlassSelect";
import {
  deckStatus,
  KINDS,
  sendNext,
  skipDeck,
  unskipDeck,
  type DeckKind,
  type DeckOrder,
  type NotifyDeck,
} from "./notifyPlan";
import { loadNotifyDecks, notifyState, saveNotifyState, syncReviewNotifications } from "./reviewNotifications";

export type NotifyPage = "main" | "decks" | "up-next";

const labelOf = (kind: DeckKind) => KINDS.find((k) => k.kind === kind)?.label ?? kind;

/** The decks now and in order, again whenever `bump` changes. */
export function useNotifyDecks(bump: unknown) {
  const [data, setData] = useState<{ all: NotifyDeck[]; order: NotifyDeck[] } | null>(null);
  useEffect(() => {
    let alive = true;
    loadNotifyDecks()
      .then((value) => alive && setData(value))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [bump]);
  return data;
}

/** "All", "All but Manga", "Manga", "My decks, Music"… */
function decksSummary(order: DeckOrder): string {
  const kinds = [
    ...order.kinds,
    ...KINDS.filter(({ kind }) => !order.kinds.some((k) => k.kind === kind)).map(({ kind }) => ({ kind, on: true })),
  ];
  const on = kinds.filter((k) => k.on);
  const off = kinds.filter((k) => !k.on);
  if (!off.length) return "All";
  if (off.length === 1 && on.length > 2) return `All but ${labelOf(off[0].kind)}`;
  return on.map((k) => labelOf(k.kind)).join(", ") || "None";
}

export function NotifyDeckRows({
  order,
  onChange,
  onOpen,
  names,
  data,
}: {
  order: DeckOrder;
  onChange: (order: DeckOrder) => void;
  onOpen: (page: NotifyPage) => void;
  names: Record<string, string>;
  data: { all: NotifyDeck[]; order: NotifyDeck[] } | null;
}) {
  const first = data?.order[0];
  const run = notifyState().run;
  const now = first
    ? (names[first.key] ?? "Deck")
    : order.mode === "studying"
      ? !run
        ? "Study a deck to start"
        : run.done
          ? "Done"
          : "Nothing due"
      : "Nothing due";
  return (
    <>
      <div className="form-row">
        <span>Send from</span>
        <GlassSelect
          className="form-select"
          value={order.mode}
          aria-label="Send from"
          onChange={(event) => onChange({ ...order, mode: event.target.value as DeckOrder["mode"] })}
        >
          <option value="order">Deck order</option>
          <option value="studying">Deck I'm studying</option>
        </GlassSelect>
      </div>
      <button className="form-row form-button" onClick={() => onOpen("up-next")}>
        <span>Up next</span>
        <span className="form-value form-link">{now}</span>
      </button>
      <div className="form-row">
        <span>Send</span>
        <GlassSelect
          className="form-select"
          value={order.mode === "order" ? order.send : order.studySend}
          aria-label="Send"
          onChange={(event) => {
            const value = event.target.value as DeckOrder["send"];
            onChange(order.mode === "order" ? { ...order, send: value } : { ...order, studySend: value });
          }}
        >
          <option value="nonstop">Nonstop</option>
          <option value="once">One pass</option>
        </GlassSelect>
      </div>
      {order.mode === "order" && (
        <>
          <button className="form-row form-button" onClick={() => onOpen("decks")}>
            <span>Decks</span>
            <span className="form-value form-link">{decksSummary(order)}</span>
          </button>
          <label className="form-row">
            <span>Opening a deck makes it next</span>
            <span className="switch">
              <input
                type="checkbox"
                checked={order.openingMakesNext}
                onChange={(event) => onChange({ ...order, openingMakesNext: event.target.checked })}
              />
              <span />
            </span>
          </label>
        </>
      )}
    </>
  );
}

/** Decks: which types are sent (one at least), dragged into order, each
 * newest or oldest first. Every type, with decks of it or not yet. */
export function NotifyDecksPage({
  order,
  onChange,
}: {
  order: DeckOrder;
  onChange: (order: DeckOrder) => void;
}) {
  // Every type in the settings' order (any missing added).
  const kinds = [
    ...order.kinds,
    ...KINDS.filter(({ kind }) => !order.kinds.some((k) => k.kind === kind)).map(({ kind }) => ({ kind, on: true, newestFirst: true })),
  ];
  const shown = kinds;
  const onCount = shown.filter((k) => k.on).length;
  const toggle = (kind: DeckKind) => {
    const item = kinds.find((k) => k.kind === kind);
    if (!item || (item.on && onCount <= 1)) return;
    onChange({ ...order, kinds: kinds.map((k) => (k.kind === kind ? { ...k, on: !k.on } : k)) });
  };

  // Dragging a type by its handle: its place among the others follows the finger.
  const listRef = useRef<HTMLDivElement>(null);
  const [dragging, setDragging] = useState<DeckKind | null>(null);
  const [draft, setDraft] = useState<DeckKind[] | null>(null);
  const ordered = (draft ?? kinds.map((k) => k.kind)).filter((kind) => shown.some((k) => k.kind === kind && k.on));
  const onMove = (event: React.PointerEvent) => {
    if (!dragging || !listRef.current) return;
    const rows = [...listRef.current.querySelectorAll<HTMLElement>("[data-kind]")];
    const at = rows.findIndex((row) => {
      const box = row.getBoundingClientRect();
      return event.clientY < box.top + box.height / 2;
    });
    const without = ordered.filter((kind) => kind !== dragging);
    const index = at < 0 ? without.length : Math.min(at, without.length);
    const next = [...without.slice(0, index), dragging, ...without.slice(index)];
    // Types hidden (off, or no decks) keep their places after the shown ones.
    const rest = kinds.map((k) => k.kind).filter((kind) => !next.includes(kind));
    setDraft([...next, ...rest]);
  };
  const onUp = () => {
    if (draft) onChange({ ...order, kinds: draft.map((kind) => kinds.find((k) => k.kind === kind)!) });
    setDragging(null);
    setDraft(null);
  };

  const setNewest = (kind: DeckKind, newestFirst: boolean) =>
    onChange({ ...order, kinds: kinds.map((k) => (k.kind === kind ? { ...k, newestFirst } : k)) });
  return (
    <>
      <h3 className="form-heading">Send</h3>
      <section className="form-group">
        {shown.map((k) => (
          <button key={k.kind} className="form-row form-button" onClick={() => toggle(k.kind)} aria-pressed={k.on}>
            <span>{labelOf(k.kind)}</span>
            {k.on && <span className="form-check" aria-hidden="true">✓</span>}
          </button>
        ))}
      </section>
      <h3 className="form-heading">Order</h3>
      <section className="form-group" ref={listRef} onPointerMove={onMove} onPointerUp={onUp} onPointerCancel={onUp}>
        {ordered.map((kind) => {
          const item = kinds.find((k) => k.kind === kind)!;
          return (
            <div key={kind} data-kind={kind} className={`form-row form-order-row${dragging === kind ? " dragging" : ""}`}>
              <span
                className="form-drag"
                aria-label={`Move ${labelOf(kind)}`}
                role="button"
                tabIndex={0}
                onPointerDown={(event) => {
                  // The list follows the finger even off the handle.
                  try {
                    (event.currentTarget.parentElement?.parentElement as HTMLElement | null)?.setPointerCapture(event.pointerId);
                  } catch {
                    // No such pointer (already lifted): the moves still reach the list.
                  }
                  setDragging(kind);
                }}
                onKeyDown={(event) => {
                  // Keyboard: arrows move it up or down.
                  const step = event.key === "ArrowUp" ? -1 : event.key === "ArrowDown" ? 1 : 0;
                  if (!step) return;
                  event.preventDefault();
                  const all = kinds.map((k) => k.kind);
                  const from = all.indexOf(kind);
                  const visible = ordered;
                  const to = visible[visible.indexOf(kind) + step];
                  if (!to) return;
                  const swapped = [...all];
                  swapped[from] = to;
                  swapped[all.indexOf(to)] = kind;
                  onChange({ ...order, kinds: swapped.map((k) => kinds.find((x) => x.kind === k)!) });
                }}
              >
                <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
                  <path d="M2 4.5h12M2 8h12M2 11.5h12" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
                </svg>
              </span>
              <div className="form-order-main">
                <span>{labelOf(kind)}</span>
                <GlassSelect
                  className="form-select"
                  value={item.newestFirst ? "newest" : "oldest"}
                  aria-label={`${labelOf(kind)} order`}
                  onChange={(event) => setNewest(kind, event.target.value === "newest")}
                >
                  <option value="newest">Newest first</option>
                  <option value="oldest">Oldest first</option>
                </GlassSelect>
              </div>
            </div>
          );
        })}
      </section>
    </>
  );
}

const UP_NEXT = 5;
const SWIPE = 150;

/** Up next: the next decks in order, how much each has; swiped left, Next
 * (sent now) or Skip (never, until Undo). */
export function NotifyUpNextPage({
  order,
  names,
  data,
  onChanged,
}: {
  order: DeckOrder;
  names: Record<string, string>;
  data: { all: NotifyDeck[]; order: NotifyDeck[] } | null;
  onChanged: () => void;
}) {
  const [open, setOpen] = useState<string | null>(null);
  if (!data) return null;
  const skipped = notifyState().skipped.filter((key) => data.all.some((deck) => deck.key === key));
  const edit = (change: (state: ReturnType<typeof notifyState>) => ReturnType<typeof notifyState>) => {
    saveNotifyState(change(notifyState()));
    setOpen(null);
    void syncReviewNotifications().then(onChanged);
  };
  const shown = data.order.slice(0, UP_NEXT);
  const more = data.order.length - shown.length;
  const studying = order.mode === "studying";
  return (
    <>
      {shown.length ? (
        <section className="form-group">
          {shown.map((deck, index) => {
            const status = deckStatus(deck);
            return (
              <SwipeRow
                key={deck.key}
                open={!studying && open === deck.key}
                onOpen={(value) => setOpen(value ? deck.key : null)}
                actions={
                  studying ? null : (
                    <>
                      {index > 0 && (
                        <button className="swipe-action next" onClick={() => edit((state) => sendNext(state, deck))}>
                          Next
                        </button>
                      )}
                      <button className="swipe-action skip" onClick={() => edit((state) => skipDeck(state, deck.key))}>
                        Skip
                      </button>
                    </>
                  )
                }
              >
                <span className={`up-next-dot${index === 0 ? " now" : ""}`} aria-hidden="true" />
                <span className="up-next-name">{names[deck.key] ?? "Deck"}</span>
                <span className="form-value">
                  {status.count} {status.label}
                  {index === 0 ? " · now" : ""}
                </span>
              </SwipeRow>
            );
          })}
        </section>
      ) : (
        <p className="form-note">
          {studying
            ? !notifyState().run
              ? "Study a deck to start."
              : notifyState().run?.done
                ? "Done. Study a deck to start again."
                : "Nothing due."
            : "Nothing due."}
        </p>
      )}
      {more > 0 && <p className="form-note up-next-more">and {more} more {more === 1 ? "deck" : "decks"}</p>}
      {!studying && skipped.length > 0 && (
        <>
          <h3 className="form-heading">Skipped</h3>
          <section className="form-group">
            {skipped.map((key) => (
              <div key={key} className="form-row">
                <span className="up-next-name">{names[key] ?? "Deck"}</span>
                <button className="form-inline-button" onClick={() => edit((state) => unskipDeck(state, key))}>
                  Undo
                </button>
              </div>
            ))}
          </section>
        </>
      )}
    </>
  );
}

/** A row that swipes left to show its actions (one open at a time). */
function SwipeRow({
  open,
  onOpen,
  actions,
  children,
}: {
  open: boolean;
  onOpen: (open: boolean) => void;
  actions: React.ReactNode | null;
  children: React.ReactNode;
}) {
  const [drag, setDrag] = useState<number | null>(null);
  const start = useRef<{ x: number; y: number; from: number; horizontal: boolean | null } | null>(null);
  const offset = drag ?? (open ? -SWIPE : 0);
  return (
    <div className="swipe-row">
      {actions && <div className="swipe-actions">{actions}</div>}
      <div
        className={`form-row swipe-row-main${drag !== null ? " dragging" : ""}`}
        style={{ transform: `translateX(${offset}px)` }}
        onPointerDown={(event) => {
          if (!actions) return;
          start.current = { x: event.clientX, y: event.clientY, from: open ? -SWIPE : 0, horizontal: null };
        }}
        onPointerMove={(event) => {
          const s = start.current;
          if (!s) return;
          const dx = event.clientX - s.x;
          const dy = event.clientY - s.y;
          if (s.horizontal === null && Math.hypot(dx, dy) > 8) s.horizontal = Math.abs(dx) > Math.abs(dy);
          if (!s.horizontal) return;
          setDrag(Math.max(-SWIPE - 24, Math.min(0, s.from + dx)));
        }}
        onPointerUp={() => {
          const s = start.current;
          start.current = null;
          if (!s) return;
          if (drag !== null) onOpen(drag < -SWIPE / 2);
          else if (open) onOpen(false);
          setDrag(null);
        }}
        onPointerCancel={() => {
          start.current = null;
          setDrag(null);
        }}
      >
        {children}
      </div>
    </div>
  );
}
