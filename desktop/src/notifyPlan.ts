/**
 * Which decks review notifications come from, in order (the first is the
 * one sent now). Pure: decks, settings, what it remembers and what the
 * person did in, the new order and memory out (tests/notifyPlan.test.ts).
 *
 * Deck order (Send from):
 * - Types in the order set (My decks, Video, Manga…), each newest or oldest
 *   first; types turned off and skipped decks never sent.
 * - The deck being sent stays until it's finished (nothing new, due or in
 *   learning). Opening a deck in the app makes it that one (unless off).
 * - Then the next deck of its type after it, around to the first; each
 *   type carries on where it was left.
 * - Nonstop: finished decks come back when cards are due. One pass: a deck
 *   sent and finished doesn't, until a deck is opened in the app.
 *
 * Picked decks: the decks on a list made by hand, top to bottom, the same
 * way (each until finished, then the next one down, around to the top).
 *
 * Deck I'm studying: only the deck a card was last studied in, in the app.
 * One pass: until it's caught up; studying again starts it again. Nonstop:
 * it keeps coming back as its cards are due, until another deck is studied.
 */

import type { PlanCard } from "./deckPlan";

export type DeckKind = "custom" | "video" | "manga" | "music" | "visual-novels";

export const KINDS: { kind: DeckKind; label: string }[] = [
  { kind: "custom", label: "My decks" },
  { kind: "video", label: "Video" },
  { kind: "manga", label: "Manga" },
  { kind: "music", label: "Music" },
  { kind: "visual-novels", label: "Visual Novels" },
];

export type NotifyDeck = {
  key: string;
  kind: DeckKind;
  /** When it was made, in milliseconds. */
  created: number;
  cards: PlanCard[];
};

export type DeckOrder = {
  mode: "order" | "picked" | "studying";
  send: "nonstop" | "once";
  /** Send, for Deck I'm studying (its own, so each mode keeps its choice). */
  studySend: "nonstop" | "once";
  /** In order; a type left out comes last, on, newest first. */
  kinds: { kind: DeckKind; on: boolean; newestFirst: boolean }[];
  openingMakesNext: boolean;
  /** Picked decks: their keys, in order. */
  picked: string[];
};

export const DEFAULT_ORDER: DeckOrder = {
  mode: "order",
  send: "nonstop",
  studySend: "once",
  kinds: KINDS.map(({ kind }) => ({ kind, on: true, newestFirst: kind !== "custom" })),
  openingMakesNext: true,
  picked: [],
};

type Stamp = { key: string; at: number };

/** What it remembers between runs (kept as JSON). */
export type NotifyState = {
  /** The deck being sent, since when (or since the opening that picked it). */
  current: Stamp | null;
  /** Each type's deck sent last, to carry on after it. */
  last: Partial<Record<DeckKind, { key: string; created: number }>>;
  /** Picked decks: the one sent last, to carry on below it. */
  lastPicked?: string | null;
  /** Picked decks' own deck being sent and pass (deck order's stay put). */
  currentPicked?: Stamp | null;
  passPicked?: { start: number; done: string[] } | null;
  /** One pass: since when, and the decks sent and finished in it. */
  pass: { start: number; done: string[] } | null;
  /** Deck I'm studying: the run, and whether it's over. */
  run: { key: string; start: number; done: boolean } | null;
  skipped: string[];
};

export const emptyState = (): NotifyState => ({ current: null, last: {}, pass: null, run: null, skipped: [] });

/** What the person did in the app: a deck opened, a card studied. */
export type NotifyEvents = { opened?: Stamp | null; studied?: Stamp | null };

/** Cards still to do now: new, in learning (or relearning), or due. */
export function toDo(cards: PlanCard[], now = Date.now()): number {
  let count = 0;
  for (const card of cards) {
    const review = card.review as { state?: number; dueAt?: string } | null | undefined;
    const state = review?.state ?? 0;
    if (state === 0 || state === 1 || state === 3) count++;
    else if (review?.dueAt && Date.parse(review.dueAt) <= now) count++;
  }
  return count;
}

const finished = (deck: NotifyDeck, now: number) => toDo(deck.cards, now) === 0;

/** The types in order, with any the settings don't name added last. */
function kindsOf(order: DeckOrder): DeckOrder["kinds"] {
  const named = order.kinds.filter((k, i) => order.kinds.findIndex((o) => o.kind === k.kind) === i);
  const missing = KINDS.filter(({ kind }) => !named.some((k) => k.kind === kind)).map(({ kind }) => ({
    kind,
    on: true,
    newestFirst: true,
  }));
  return [...named, ...missing];
}

export function nextDecks(
  decks: NotifyDeck[],
  order: DeckOrder,
  given: NotifyState,
  events: NotifyEvents,
  now = Date.now(),
): { decks: NotifyDeck[]; state: NotifyState } {
  const state: NotifyState = JSON.parse(JSON.stringify(given));
  const byKey = new Map(decks.map((deck) => [deck.key, deck]));

  if (order.mode === "studying") {
    const studied = events.studied;
    if (studied && (!state.run || studied.at > state.run.start)) {
      state.run = { key: studied.key, start: studied.at, done: false };
    }
    const deck = state.run && byKey.get(state.run.key);
    if (state.run) {
      // Nonstop: over only when the deck is gone (even one a pass ended).
      state.run.done = order.studySend === "nonstop" ? !deck : state.run.done || !deck || finished(deck, now);
    }
    const sending = deck && state.run && !state.run.done && !finished(deck, now);
    return { decks: sending ? [deck] : [], state };
  }

  const types = kindsOf(order);
  const on = new Set(types.filter((k) => k.on).map((k) => k.kind));
  const isPicked = order.mode === "picked";
  const listed = new Set(order.picked);
  // Picked decks keeps its own bookmark and pass, so switching back and
  // forth leaves each where it was.
  const own = { current: state.current, pass: state.pass };
  if (isPicked) {
    state.current = state.currentPicked ?? null;
    state.pass = state.passPicked ?? null;
  }
  const skipped = new Set(state.skipped);

  // One pass: a new one when a deck is opened after it began.
  if (order.send === "once") {
    const opened = events.opened;
    if (!state.pass || (opened && opened.at > state.pass.start)) {
      state.pass = { start: opened && state.pass ? opened.at : now, done: [] };
    }
  }
  const current = state.current ? byKey.get(state.current.key) : undefined;
  if (state.pass && current && finished(current, now) && !state.pass.done.includes(current.key)) {
    state.pass.done.push(current.key);
  }
  const done = new Set(state.pass && order.send === "once" ? state.pass.done : []);
  const sendable = (deck: NotifyDeck | undefined): deck is NotifyDeck =>
    !!deck && (isPicked ? listed.has(deck.key) : on.has(deck.kind)) && !skipped.has(deck.key) && !done.has(deck.key) && !finished(deck, now);

  // Each type's decks, from the one it was left on (itself included).
  const inOrder = () => {
    if (isPicked) {
      // The list from the deck sent last (itself included), around to the top.
      const list = order.picked.map((key) => byKey.get(key)).filter((deck): deck is NotifyDeck => !!deck);
      const from = Math.max(0, list.findIndex((deck) => deck.key === state.lastPicked));
      return [...list.slice(from), ...list.slice(0, from)].filter(sendable);
    }
    const list: NotifyDeck[] = [];
    for (const type of types.filter((k) => k.on)) {
      const sign = type.newestFirst ? -1 : 1;
      const cmp = (a: { created: number; key: string }, b: { created: number; key: string }) =>
        sign * (a.created - b.created || a.key.localeCompare(b.key));
      const ofType = decks.filter((deck) => deck.kind === type.kind).sort(cmp);
      const last = state.last[type.kind];
      const from = last ? ofType.filter((deck) => cmp(deck, last) >= 0) : ofType;
      const before = last ? ofType.filter((deck) => cmp(deck, last) < 0) : [];
      list.push(...from, ...before);
    }
    return list.filter(sendable);
  };

  // The one sent now: opened since (if that counts), else the one being
  // sent, else the first in order. Its type then carries on after it.
  const opened = events.opened ? byKey.get(events.opened.key) : undefined;
  let pick: NotifyDeck | undefined;
  if (order.openingMakesNext && events.opened && sendable(opened) && events.opened.at >= (state.current?.at ?? -Infinity)) {
    pick = opened;
    state.current = { key: opened.key, at: events.opened.at };
  } else if (sendable(current)) {
    pick = current;
  } else {
    pick = inOrder()[0];
    state.current = pick ? { key: pick.key, at: now } : null;
  }
  if (pick && isPicked) state.lastPicked = pick.key;
  else if (pick) state.last[pick.kind] = { key: pick.key, created: pick.created };
  const ordered = inOrder();
  const result = pick ? [pick, ...ordered.filter((deck) => deck !== pick)] : [];
  if (isPicked) {
    state.currentPicked = state.current;
    state.passPicked = state.pass;
    state.current = own.current;
    state.pass = own.pass;
  }
  return { decks: result, state };
}

/** Up next's Next: this deck sent now (no longer skipped); `picked`: in
 * Picked decks (its own bookmark). */
export function sendNext(state: NotifyState, deck: NotifyDeck, now = Date.now(), picked = false): NotifyState {
  const skipped = state.skipped.filter((key) => key !== deck.key);
  if (picked) return { ...state, currentPicked: { key: deck.key, at: now }, lastPicked: deck.key, skipped };
  return {
    ...state,
    current: { key: deck.key, at: now },
    last: { ...state.last, [deck.kind]: { key: deck.key, created: deck.created } },
    skipped,
  };
}

/** Decks whose reviews are booked when they come due later (they come
 * back): none in one pass; the deck studied, the picked ones, or the types
 * on, not skipped. */
export function laterDecks(decks: NotifyDeck[], order: DeckOrder, state: NotifyState): NotifyDeck[] {
  if (order.mode === "studying") {
    const run = state.run;
    if (order.studySend !== "nonstop" || !run || run.done) return [];
    return decks.filter((deck) => deck.key === run.key);
  }
  if (order.send === "once") return [];
  const skipped = new Set(state.skipped);
  if (order.mode === "picked") {
    const byKey = new Map(decks.map((deck) => [deck.key, deck]));
    return order.picked
      .map((key) => byKey.get(key))
      .filter((deck): deck is NotifyDeck => !!deck && !skipped.has(deck.key));
  }
  const on = new Set(kindsOf(order).filter((k) => k.on).map((k) => k.kind));
  return decks.filter((deck) => on.has(deck.kind) && !skipped.has(deck.key));
}

/** The notifications booked at `times`: the decks to send now in order,
 * each in the slots the ones before left (cards in learning at their time),
 * then reviews coming due in the decks that come back, at the first free
 * slot from their time. */
export function fillSlots<T extends SendCard & { id: string }>(
  now: { key: string; cards: T[] }[],
  later: { key: string; cards: T[] }[],
  times: number[],
): { deck: string; card: T; at: number }[] {
  let free = [...times].sort((a, b) => a - b);
  const out: { deck: string; card: T; at: number }[] = [];
  const booked = new Set<string>();
  for (const deck of now) {
    if (!free.length) break;
    const cards = deck.cards.filter((card) => !booked.has(card.id));
    for (const { card, at } of cardsToSend(cards, free, false)) {
      out.push({ deck: deck.key, card, at });
      booked.add(card.id);
    }
    const taken = new Set(out.map((item) => item.at));
    free = free.filter((at) => !taken.has(at));
  }
  const first = times.length ? Math.min(...times) : 0;
  const coming = later
    .flatMap((deck) => deck.cards.map((card) => ({ deck: deck.key, card })))
    .filter(({ card }) => !booked.has(card.id) && stateOf(card) === 2 && dueOf(card) > first)
    .sort((a, b) => dueOf(a.card) - dueOf(b.card));
  for (const { deck, card } of coming) {
    if (booked.has(card.id)) continue;
    const at = free.find((time) => time >= dueOf(card));
    if (at === undefined) continue;
    out.push({ deck, card, at });
    booked.add(card.id);
    free = free.filter((time) => time !== at);
  }
  return out.sort((a, b) => a.at - b.at);
}

/** Up next's Skip: never sent until Undo. */
export function skipDeck(state: NotifyState, key: string): NotifyState {
  return state.skipped.includes(key) ? state : { ...state, skipped: [...state.skipped, key] };
}

export function unskipDeck(state: NotifyState, key: string): NotifyState {
  return { ...state, skipped: state.skipped.filter((k) => k !== key) };
}

/** What a deck has to do: "12 left" while it has new cards, else "3 due". */
export function deckStatus(deck: NotifyDeck, now = Date.now()): { count: number; label: "left" | "due" } {
  const fresh = deck.cards.some((card) => ((card.review as { state?: number } | null | undefined)?.state ?? 0) === 0);
  return { count: toDo(deck.cards, now), label: fresh ? "left" : "due" };
}

/** Reviews that come due later are booked at their time only when the
 * notifications go on (nonstop deck order); a run or a pass ends instead. */
export const sendsLaterReviews = (order: DeckOrder) =>
  (order.mode === "studying" ? order.studySend : order.send) === "nonstop";

type SendCard = PlanCard & { review?: unknown };

const dueOf = (card: SendCard) => {
  const review = card.review as { dueAt?: string } | null | undefined;
  return review?.dueAt ? Date.parse(review.dueAt) : 0;
};
const stateOf = (card: SendCard) => (card.review as { state?: number } | null | undefined)?.state ?? 0;

/** A deck's cards booked at `times`: those due (and in learning) first,
 * soonest due first, then new ones in the order added. Cards not due yet:
 * sent when they are, in learning always, reviews only if `laterReviews`. */
export function cardsToSend<T extends SendCard>(cards: T[], times: number[], laterReviews: boolean): { card: T; at: number }[] {
  const now = times[0] ?? Date.now();
  const reviews = cards
    .filter((card) => stateOf(card) !== 0)
    .filter((card) => laterReviews || stateOf(card) !== 2 || dueOf(card) <= now)
    .sort((a, b) => dueOf(a) - dueOf(b));
  const fresh = cards.filter((card) => stateOf(card) === 0).sort((a, b) => a.created_at - b.created_at);
  const out: { card: T; at: number }[] = [];
  let review = 0;
  let next = 0;
  for (const at of times) {
    if (review < reviews.length && dueOf(reviews[review]) <= at) out.push({ card: reviews[review++], at });
    else if (next < fresh.length) out.push({ card: fresh[next++], at });
    else if (review < reviews.length) {
      // Only cards not due yet left: the next one, at its time.
      const card = reviews[review++];
      const when = times.find((time) => time >= dueOf(card));
      if (when !== undefined && !out.some((item) => item.at === when)) out.push({ card, at: when });
    }
  }
  return out.sort((a, b) => a.at - b.at);
}
