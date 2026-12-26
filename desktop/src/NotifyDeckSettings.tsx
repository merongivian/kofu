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
import { loadNotifyDecks, notifyState, saveNotifyState, studyingDeck, syncReviewNotifications } from "./reviewNotifications";

export type NotifyPage = "main" | "decks" | "up-next" | "pick" | "pick-order" | "study";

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
  // Picked decks still there (a deleted one isn't counted).
  const pickedCount = order.picked.filter((key) => !data || data.all.some((deck) => deck.key === key)).length;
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
          onChange={(event) => {
            const mode = event.target.value as DeckOrder["mode"];
            // Picked decks: chosen only once decks are picked (Done); Back
            // leaves Send from as it was.
            if (mode === "picked") onOpen("pick");
            // Deck I'm studying with no deck being studied: pick one first
            // (Back leaves it as it was, too).
            else if (mode === "studying" && !studyingDeck(data?.all ?? [])) onOpen("study");
            else onChange({ ...order, mode });
          }}
        >
          <option value="order">Deck order</option>
          <option value="picked">Picked decks</option>
          <option value="studying">Deck I'm studying</option>
        </GlassSelect>
      </div>
      {order.mode === "studying" && (
        <button className="form-row form-button" onClick={() => onOpen("study")}>
          <span>Deck</span>
          <span className="form-value form-link">{run && !run.done ? (names[run.key] ?? "Deck") : "Choose…"}</span>
        </button>
      )}
      {order.mode !== "studying" && (
        <button className="form-row form-button" onClick={() => onOpen("up-next")}>
          <span>Up next</span>
          <span className="form-value form-link">{now}</span>
        </button>
      )}
      <div className="form-row">
        <span>Send</span>
        <GlassSelect
          className="form-select"
          value={order.mode === "studying" ? order.studySend : order.send}
          aria-label="Send"
          onChange={(event) => {
            const value = event.target.value as DeckOrder["send"];
            onChange(order.mode === "studying" ? { ...order, studySend: value } : { ...order, send: value });
          }}
        >
          <option value="nonstop">Nonstop</option>
          <option value="once">One pass</option>
        </GlassSelect>
      </div>
      {order.mode !== "studying" && (
        <>
          <button
            className="form-row form-button"
            onClick={() => onOpen(order.mode === "picked" ? "pick" : "decks")}
          >
            <span>Decks</span>
            <span className="form-value form-link">
              {order.mode === "picked"
                ? pickedCount
                  ? `${pickedCount} ${pickedCount === 1 ? "deck" : "decks"}`
                  : "None"
                : decksSummary(order)}
            </span>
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

/** Picked decks › Order: the decks ticked, dragged into order (like Decks'
 * types). Works on the draft; Done keeps it. */
export function PickedOrderPage({
  names,
  data,
  list,
  onChange,
}: {
  names: Record<string, string>;
  data: { all: NotifyDeck[]; order: NotifyDeck[] } | null;
  list: string[];
  onChange: (list: string[]) => void;
}) {
  const byKey = new Map((data?.all ?? []).map((deck) => [deck.key, deck]));
  const listRef = useRef<HTMLDivElement>(null);
  const [dragging, setDragging] = useState<string | null>(null);
  const [draft, setDraft] = useState<string[] | null>(null);
  const shown = (draft ?? list).filter((key) => byKey.has(key));
  const onMove = (event: React.PointerEvent) => {
    if (!dragging || !listRef.current) return;
    const rows = [...listRef.current.querySelectorAll<HTMLElement>("[data-key]")];
    const at = rows.findIndex((row) => {
      const box = row.getBoundingClientRect();
      return event.clientY < box.top + box.height / 2;
    });
    const without = shown.filter((key) => key !== dragging);
    const index = at < 0 ? without.length : Math.min(at, without.length);
    setDraft([...without.slice(0, index), dragging, ...without.slice(index)]);
  };
  const onUp = () => {
    if (draft) onChange(draft);
    setDragging(null);
    setDraft(null);
  };
  if (!data) return null;
  return (
    <section className="form-group" ref={listRef} onPointerMove={onMove} onPointerUp={onUp} onPointerCancel={onUp}>
      {shown.map((key) => {
        const status = deckStatus(byKey.get(key)!);
        return (
          <div key={key} data-key={key} className={`form-row form-order-row${dragging === key ? " dragging" : ""}`}>
            <span
              className="form-drag"
              aria-label={`Move ${names[key] ?? "deck"}`}
              role="button"
              tabIndex={0}
              onPointerDown={(event) => {
                try {
                  listRef.current?.setPointerCapture(event.pointerId);
                } catch {
                  // Already lifted: the moves still reach the list.
                }
                setDragging(key);
              }}
              onKeyDown={(event) => {
                const step = event.key === "ArrowUp" ? -1 : event.key === "ArrowDown" ? 1 : 0;
                const from = shown.indexOf(key);
                const to = from + step;
                if (!step || to < 0 || to >= shown.length) return;
                event.preventDefault();
                const next = [...shown];
                [next[from], next[to]] = [next[to], next[from]];
                onChange(next);
              }}
            >
              <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
                <path d="M2 4.5h12M2 8h12M2 11.5h12" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
              </svg>
            </span>
            <div className="form-order-main">
              <span className="up-next-name">{names[key] ?? "Deck"}</span>
              <span className="form-value">{status.count ? `${status.count} ${status.label}` : "done"}</span>
            </div>
          </div>
        );
      })}
    </section>
  );
}

/** Picked decks: tick decks (several); ticked ones go to the end of the
 * draft. Order, then Done (in the header), keep it. */
export function PickDecksPage({
  names,
  data,
  list,
  onChange,
}: {
  names: Record<string, string>;
  data: { all: NotifyDeck[]; order: NotifyDeck[] } | null;
  list: string[];
  onChange: (list: string[]) => void;
}) {
  const picked = new Set(list);
  return (
    <DeckPicker
      names={names}
      data={data}
      picked={picked}
      onToggle={(keys, on) =>
        onChange(on ? [...list, ...keys.filter((key) => !picked.has(key))] : list.filter((key) => !keys.includes(key)))
      }
    />
  );
}

/** Deck I'm studying › Deck: one deck, picked here as if studied in the app. */
export function StudyDeckPage({
  names,
  data,
  onPick,
}: {
  names: Record<string, string>;
  data: { all: NotifyDeck[]; order: NotifyDeck[] } | null;
  onPick: (key: string) => void;
}) {
  const run = notifyState().run;
  const current = run && !run.done ? run.key : null;
  return (
    <DeckPicker
      names={names}
      data={data}
      single
      picked={new Set(current ? [current] : [])}
      onToggle={(keys, on) => on && keys[0] && onPick(keys[0])}
    />
  );
}

/** Every deck by type, shows opened to their episodes or chapters, ticked
 * when picked (`single`: one at a time, no "All"). */
function DeckPicker({
  names,
  data,
  picked,
  onToggle: toggle,
  single = false,
}: {
  names: Record<string, string>;
  data: { all: NotifyDeck[]; order: NotifyDeck[] } | null;
  picked: Set<string>;
  onToggle: (keys: string[], on: boolean) => void;
  single?: boolean;
}) {
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  if (!data) return null;
  const sorter = (a: string, b: string) => a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" });
  const nameOf = (key: string) => names[key] ?? "Deck";
  return (
    <>
      {KINDS.map(({ kind, label }) => {
        const decks = data.all.filter((deck) => deck.kind === kind);
        if (!decks.length) return null;
        // A show's episodes (keys "show#season#episode") go under it.
        const groups = new Map<string, NotifyDeck[]>();
        for (const deck of decks) {
          const group = deck.key.includes("#") ? deck.key.slice(0, deck.key.indexOf("#")) : deck.key;
          groups.set(group, [...(groups.get(group) ?? []), deck]);
        }
        const rows = [...groups.entries()]
          .map(([group, items]) => ({
            group,
            items: items.sort((a, b) => sorter(nameOf(a.key), nameOf(b.key))),
            title: items.length > 1 || items[0].key.includes("#") ? nameOf(items[0].key).split(" · ")[0] : nameOf(items[0].key),
          }))
          .sort((a, b) => sorter(a.title, b.title));
        return (
          <div key={kind}>
            <h3 className="form-heading">{label}</h3>
            <section className="form-group">
              {rows.map(({ group, items, title }) => {
                if (items.length === 1 && !items[0].key.includes("#")) {
                  const key = items[0].key;
                  return (
                    <button key={key} className="form-row form-button" aria-pressed={picked.has(key)} onClick={() => toggle([key], !picked.has(key))}>
                      <span className="up-next-name">{title}</span>
                      {picked.has(key) && <span className="form-check" aria-hidden="true">✓</span>}
                    </button>
                  );
                }
                const keys = items.map((deck) => deck.key);
                const count = keys.filter((key) => picked.has(key)).length;
                const isOpen = expanded.has(group);
                return (
                  <div key={group}>
                    <button
                      className="form-row form-button"
                      aria-expanded={isOpen}
                      onClick={() =>
                        setExpanded((now) => {
                          const next = new Set(now);
                          if (next.has(group)) next.delete(group);
                          else next.add(group);
                          return next;
                        })
                      }
                    >
                      <span className="up-next-name">{title}</span>
                      <span className="form-value">
                        {count ? (single ? "✓" : `${count} of ${keys.length}`) : keys.length}
                        <span className={`form-chevron${isOpen ? " open" : ""}`} aria-hidden="true">›</span>
                      </span>
                    </button>
                    {isOpen && (
                      <>
                        {!single && (
                          <button className="form-row form-button form-sub" onClick={() => toggle(keys, count < keys.length)}>
                            <span>All</span>
                            {count === keys.length && <span className="form-check" aria-hidden="true">✓</span>}
                          </button>
                        )}
                        {items.map((deck) => (
                          <button
                            key={deck.key}
                            className="form-row form-button form-sub"
                            aria-pressed={picked.has(deck.key)}
                            onClick={() => toggle([deck.key], !picked.has(deck.key))}
                          >
                            <span className="up-next-name">{nameOf(deck.key).split(" · ").slice(1).join(" · ") || nameOf(deck.key)}</span>
                            {picked.has(deck.key) && <span className="form-check" aria-hidden="true">✓</span>}
                          </button>
                        ))}
                      </>
                    )}
                  </div>
                );
              })}
            </section>
          </div>
        );
      })}
      {!data.all.length && <p className="form-note">No decks yet.</p>}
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
                        <button className="swipe-action next" onClick={() => edit((state) => sendNext(state, deck, Date.now(), order.mode === "picked"))}>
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
