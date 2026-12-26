/**
 * Which deck to study, and in what order: the deck list shows this order
 * (the first deck is the one to tap), and review notifications come from
 * the first deck only, never a mix.
 *
 * 1. The deck being studied stays first until it's finished (nothing new,
 *    nothing due, nothing in learning). Opening a deck makes it that one.
 * 2. Decks made by hand before mined ones (episodes, songs, manga…).
 * 3. Own decks in the order they were made: after one is finished, the
 *    next one made after it; after the last, the oldest still unfinished.
 * 4. Mined decks newest first: after one is finished, the next older; after
 *    the oldest, the newest still unfinished.
 * 5. A mined deck finished while own decks are unfinished: back to those,
 *    where they were left.
 * Finished decks come last (they come back when cards are due again).
 */

import { toDo, type DeckKind } from "./notifyPlan";

export { toDo };

export type PlanCard = { review?: unknown; created_at: number };

export type PlanDeck = {
  /** As `deckChoices` keys them (a film's or hand-made deck's, or an episode's). */
  key: string;
  /** Made by hand (Add Deck). */
  own: boolean;
  /** Which filter it falls under (My decks, Video, Manga…). */
  kind: DeckKind;
  /** When it was made, in milliseconds. */
  created: number;
  cards: PlanCard[];
};

/** The study plan, shared with the other devices by sync (`sync.rs`
 * merges it: the latest choice wins). */
export type Plan = {
  active: { key: string; own: boolean; at: number } | null;
  lastOwn: { key: string; own: boolean; at: number } | null;
  /** The deck last opened by hand (not by this order), and the one a card
   * was last studied in, in the app: for review notifications. */
  opened?: { key: string; at: number } | null;
  studied?: { key: string; at: number } | null;
  /** When each hand-made deck was made (path in lower case → ms). */
  created: Record<string, number>;
};

const PLAN = "decks.plan";

export function getPlan(): Plan {
  try {
    const saved = JSON.parse(localStorage.getItem(PLAN) ?? "null") as Plan | null;
    if (saved)
      return {
        active: saved.active ?? null,
        lastOwn: saved.lastOwn ?? null,
        opened: saved.opened ?? null,
        studied: saved.studied ?? null,
        created: saved.created ?? {},
      };
  } catch {
    // Unreadable: start again.
  }
  // Kept as separate keys before sync.
  const active = localStorage.getItem("decks.active");
  const lastOwn = localStorage.getItem("decks.lastOwn");
  let created: Record<string, number> = {};
  try {
    created = JSON.parse(localStorage.getItem("decks.created") ?? "{}") as Record<string, number>;
  } catch {
    created = {};
  }
  return {
    active: active ? { key: active, own: active === lastOwn, at: 0 } : null,
    lastOwn: lastOwn ? { key: lastOwn, own: true, at: 0 } : null,
    created,
  };
}

export function setPlan(plan: Plan) {
  localStorage.setItem(PLAN, JSON.stringify(plan));
}

export const isFinished = (deck: PlanDeck, now = Date.now()) => toDo(deck.cards, now) === 0;

/** A deck opened by hand: it's the one now. */
export function markOpened(key: string, own: boolean) {
  const plan = getPlan();
  const at = Date.now();
  plan.active = { key, own, at };
  if (own) plan.lastOwn = { key, own, at };
  setPlan(plan);
}

/** A deck opened by hand (not picked by this order). */
export function markOpenedByHand(key: string, own: boolean) {
  markOpened(key, own);
  const plan = getPlan();
  plan.opened = { key, at: Date.now() };
  setPlan(plan);
}

/** A card studied in the app, in this deck. */
export function markStudied(key: string) {
  const plan = getPlan();
  plan.studied = { key, at: Date.now() };
  setPlan(plan);
}

/** When a hand-made deck was added (an empty one has no cards to tell). */
export function markCreated(path: string) {
  const plan = getPlan();
  plan.created[path.toLowerCase()] = Date.now();
  setPlan(plan);
}

export function createdTimes(): Record<string, number> {
  return getPlan().created;
}

/** `list` from just after `from` (in its order), then from its start: the
 * decks after the one left, then the ones before it. */
function rotateAfter(list: PlanDeck[], from: PlanDeck | undefined, after: (a: PlanDeck, b: PlanDeck) => boolean) {
  if (!from) return list;
  const later = list.filter((deck) => after(deck, from));
  const rest = list.filter((deck) => !after(deck, from));
  return [...later, ...rest];
}

/** The decks in study order, the first being the one to study now (and
 * the notifications'). Remembers the choice, so "next" follows on. */
export function planDecks(decks: PlanDeck[], now = Date.now()): PlanDeck[] {
  const byKey = new Map(decks.map((deck) => [deck.key, deck]));
  const plan = getPlan();
  const active = byKey.get(plan.active?.key ?? "");
  const lastOwn = byKey.get(plan.lastOwn?.key ?? "");
  const unfinished = decks.filter((deck) => !isFinished(deck, now));
  const finished = decks.filter((deck) => isFinished(deck, now));

  const tie = (a: PlanDeck, b: PlanDeck) => a.created - b.created || a.key.localeCompare(b.key);
  // Own: oldest first, from after the one being studied (or last studied).
  const ownBase = unfinished.filter((deck) => deck.own).sort(tie);
  // From after the own deck being studied (or just finished); back from
  // a mined deck, from the own deck left off on, itself included.
  const own = active?.own
    ? rotateAfter(ownBase, active, (a, b) => tie(a, b) > 0)
    : rotateAfter(ownBase, lastOwn, (a, b) => tie(a, b) >= 0);
  // Mined: newest first, from after (older than) the one being studied.
  const minedBase = unfinished.filter((deck) => !deck.own).sort((a, b) => -tie(a, b));
  const mined = rotateAfter(minedBase, active && !active.own ? active : undefined, (a, b) => tie(a, b) < 0);

  let order = [...own, ...mined];
  // The deck being studied stays first until it's finished.
  if (active && !isFinished(active, now)) order = [active, ...order.filter((deck) => deck !== active)];
  const first = order[0];
  if (first && first.key !== active?.key) markOpened(first.key, first.own);
  // Finished decks last, the most recently made first.
  return [...order, ...finished.sort((a, b) => -tie(a, b))];
}
