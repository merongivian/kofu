// Which decks review notifications come from (src/notifyPlan.ts).
// Run: npm test (node --test, Node 23+ runs TypeScript as is).

import { test } from "node:test";
import assert from "node:assert/strict";
import {
  DEFAULT_ORDER,
  cardsToSend,
  fillSlots,
  laterDecks,
  sendsLaterReviews,
  deckStatus,
  emptyState,
  nextDecks,
  sendNext,
  skipDeck,
  unskipDeck,
  type DeckKind,
  type DeckOrder,
  type NotifyDeck,
  type NotifyEvents,
  type NotifyState,
} from "../src/notifyPlan.ts";

const DAY = 86_400_000;
const NOW = Date.parse("2026-12-25T12:00:00Z");

// Cards: never studied, studied and due later, due now, in learning.
const fresh = () => ({ review: null, created_at: 0 });
const later = () => ({ review: { state: 2, dueAt: new Date(NOW + 3 * DAY).toISOString() }, created_at: 0 });
const due = () => ({ review: { state: 2, dueAt: new Date(NOW - DAY).toISOString() }, created_at: 0 });
const learning = () => ({ review: { state: 1, dueAt: new Date(NOW + 60_000).toISOString() }, created_at: 0 });

/** A deck: `created` in days before NOW; `cards` "n" fresh, "d" due, "l" learning, "x" done (due later). */
function deck(key: string, kind: DeckKind, created: number, cards = "n"): NotifyDeck {
  const make = { n: fresh, d: due, l: learning, x: later } as const;
  return { key, kind, created: NOW - created * DAY, cards: [...cards].map((c) => make[c as keyof typeof make]()) };
}

const order = (patch: Partial<DeckOrder> = {}): DeckOrder => ({ ...DEFAULT_ORDER, ...patch });
const keys = (decks: NotifyDeck[]) => decks.map((d) => d.key);

/** One computation; returns the keys in order and the state after. */
function run(decks: NotifyDeck[], o = order(), state: NotifyState = emptyState(), events: NotifyEvents = {}, now = NOW) {
  const out = nextDecks(decks, o, state, events, now);
  return { keys: keys(out.decks), state: out.state };
}

/** A deck with its cards all done (studied, due later). */
const finish = (d: NotifyDeck): NotifyDeck => ({ ...d, cards: d.cards.map(() => later()) });

// --- Defaults: as Kofu sends now -------------------------------------------

test("defaults: my decks oldest first, then mined decks newest first, type by type", () => {
  const decks = [
    deck("own-new", "custom", 1),
    deck("own-old", "custom", 9),
    deck("video-old", "video", 8),
    deck("video-new", "video", 2),
    deck("manga", "manga", 3),
    deck("music", "music", 4),
    deck("vn", "visual-novels", 5),
  ];
  assert.deepEqual(run(decks).keys, ["own-old", "own-new", "video-new", "video-old", "manga", "music", "vn"]);
});

test("finished decks aren't listed", () => {
  const decks = [deck("a", "custom", 2, "x"), deck("b", "custom", 1, "nd")];
  assert.deepEqual(run(decks).keys, ["b"]);
});

test("nothing to do anywhere: no decks", () => {
  assert.deepEqual(run([deck("a", "custom", 2, "x")]).keys, []);
  assert.deepEqual(run([]).keys, []);
});

test("a deck with cards in learning or due isn't finished", () => {
  assert.deepEqual(run([deck("a", "custom", 2, "xl"), deck("b", "custom", 1, "xd")]).keys, ["a", "b"]);
});

// --- The deck being sent stays until finished ------------------------------

test("the deck being sent stays first until it's finished, even when another comes before it", () => {
  const first = run([deck("b", "custom", 5)]);
  assert.deepEqual(first.keys, ["b"]);
  // An older deck appears (made earlier, or synced in): b stays first.
  const second = run([deck("a", "custom", 9), deck("b", "custom", 5)], order(), first.state);
  assert.deepEqual(second.keys, ["b", "a"]);
});

test("after the deck being sent is finished: the next one after it, then around to the oldest", () => {
  const a = deck("a", "custom", 9), b = deck("b", "custom", 5), c = deck("c", "custom", 1);
  let s = run([a, b, c], order(), emptyState(), { opened: { key: "b", at: NOW - 1000 } });
  assert.deepEqual(s.keys, ["b", "c", "a"]);
  s = run([a, finish(b), c], order(), s.state);
  assert.deepEqual(s.keys, ["c", "a"]);
  s = run([a, finish(b), finish(c)], order(), s.state);
  assert.deepEqual(s.keys, ["a"]);
});

test("mined decks: after one is finished, the next older, then around to the newest", () => {
  const n = deck("new", "video", 1), m = deck("mid", "video", 5), o = deck("old", "video", 9);
  let s = run([n, m, o], order(), emptyState(), { opened: { key: "mid", at: NOW - 1000 } });
  assert.deepEqual(s.keys, ["mid", "old", "new"]);
  s = run([n, finish(m), o], order(), s.state);
  assert.deepEqual(s.keys, ["old", "new"]);
});

test("a mined deck finished while my decks aren't: back to my decks where they were left", () => {
  const a = deck("a", "custom", 9), b = deck("b", "custom", 5), m = deck("m", "manga", 1);
  // Sending b, then the manga deck opened, then that one finished.
  let s = run([a, b, m], order(), emptyState(), { opened: { key: "b", at: NOW - 5000 } });
  s = run([a, b, m], order(), s.state, { opened: { key: "m", at: NOW - 1000 } });
  assert.deepEqual(s.keys[0], "m");
  s = run([a, b, finish(m)], order(), s.state, { opened: { key: "m", at: NOW - 1000 } });
  assert.deepEqual(s.keys, ["b", "a"]);
});

test("the deck left off on was deleted: the next by date", () => {
  const a = deck("a", "custom", 9), b = deck("b", "custom", 5), c = deck("c", "custom", 1);
  let s = run([a, b, c], order(), emptyState(), { opened: { key: "b", at: NOW - 1000 } });
  s = run([a, c], order(), s.state);
  assert.deepEqual(s.keys, ["c", "a"]);
});

// --- Opening a deck makes it next ------------------------------------------

test("opening a deck in the app makes it the one sent", () => {
  const decks = [deck("a", "custom", 9), deck("v", "video", 1)];
  let s = run(decks);
  assert.equal(s.keys[0], "a");
  s = run(decks, order(), s.state, { opened: { key: "v", at: NOW } });
  assert.deepEqual(s.keys, ["v", "a"]);
});

test("opening a deck: off, the order stays", () => {
  const decks = [deck("a", "custom", 9), deck("v", "video", 1)];
  const s = run(decks, order({ openingMakesNext: false }), emptyState(), { opened: { key: "v", at: NOW } });
  assert.deepEqual(s.keys, ["a", "v"]);
});

test("an opening from before the deck now was picked doesn't take over again", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("v", "video", 1)];
  let s = run(decks, order(), emptyState(), { opened: { key: "v", at: NOW - 5000 } });
  assert.equal(s.keys[0], "v");
  // "Next" on b afterwards (Up next): b now, the old opening of v ignored.
  s = { ...s, state: { ...s.state, current: { key: "b", at: NOW - 1000 } } };
  s = run(decks, order(), s.state, { opened: { key: "v", at: NOW - 5000 } });
  assert.equal(s.keys[0], "b");
});

test("opening a finished deck doesn't make it the one sent", () => {
  const decks = [deck("a", "custom", 9), deck("v", "video", 1, "x")];
  assert.deepEqual(run(decks, order(), emptyState(), { opened: { key: "v", at: NOW } }).keys, ["a"]);
});

// --- Which types, in what order --------------------------------------------

const kinds = (...list: [DeckKind, boolean, boolean][]) =>
  list.map(([kind, on, newestFirst]) => ({ kind, on, newestFirst }));

test("a type turned off is never sent", () => {
  const decks = [deck("a", "custom", 9), deck("m", "manga", 1), deck("v", "video", 2)];
  const o = order({
    kinds: kinds(["custom", true, false], ["video", true, true], ["manga", false, true], ["music", true, true], ["visual-novels", true, true]),
  });
  assert.deepEqual(run(decks, o).keys, ["a", "v"]);
});

test("the deck being sent, its type turned off: the next one", () => {
  const decks = [deck("a", "custom", 9), deck("m", "manga", 1)];
  let s = run(decks, order(), emptyState(), { opened: { key: "m", at: NOW - 1000 } });
  assert.equal(s.keys[0], "m");
  const o = order({ kinds: DEFAULT_ORDER.kinds.map((k) => (k.kind === "manga" ? { ...k, on: false } : k)) });
  s = run(decks, o, s.state, { opened: { key: "m", at: NOW - 1000 } });
  assert.deepEqual(s.keys, ["a"]);
});

test("opening a deck of a type turned off doesn't make it the one sent", () => {
  const decks = [deck("a", "custom", 9), deck("m", "manga", 1)];
  const o = order({ kinds: DEFAULT_ORDER.kinds.map((k) => (k.kind === "manga" ? { ...k, on: false } : k)) });
  assert.deepEqual(run(decks, o, emptyState(), { opened: { key: "m", at: NOW } }).keys, ["a"]);
});

test("every type off: nothing is sent", () => {
  const o = order({ kinds: DEFAULT_ORDER.kinds.map((k) => ({ ...k, on: false })) });
  assert.deepEqual(run([deck("a", "custom", 9)], o).keys, []);
});

test("types in the order given: manga first", () => {
  const decks = [deck("a", "custom", 9), deck("m", "manga", 1), deck("v", "video", 2)];
  const o = order({
    kinds: kinds(["manga", true, true], ["custom", true, false], ["video", true, true], ["music", true, true], ["visual-novels", true, true]),
  });
  assert.deepEqual(run(decks, o).keys, ["m", "a", "v"]);
});

test("newest or oldest first, for each type", () => {
  const decks = [deck("a-old", "custom", 9), deck("a-new", "custom", 1), deck("v-old", "video", 8), deck("v-new", "video", 2)];
  const o = order({
    kinds: kinds(["custom", true, true], ["video", true, false], ["manga", true, true], ["music", true, true], ["visual-novels", true, true]),
  });
  assert.deepEqual(run(decks, o).keys, ["a-new", "a-old", "v-old", "v-new"]);
});

test("a type missing from the settings (added later) comes last, newest first", () => {
  const decks = [deck("a", "custom", 9), deck("n", "visual-novels", 1)];
  const o = order({ kinds: kinds(["custom", true, false]) });
  assert.deepEqual(run(decks, o).keys, ["a", "n"]);
});

// --- Skipped decks -----------------------------------------------------------

test("a skipped deck is never sent", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5)];
  assert.deepEqual(run(decks, order(), { ...emptyState(), skipped: ["a"] }).keys, ["b"]);
});

test("skipping the deck being sent: the next one", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5)];
  let s = run(decks);
  assert.equal(s.keys[0], "a");
  s = run(decks, order(), { ...s.state, skipped: ["a"] });
  assert.deepEqual(s.keys, ["b"]);
});

test("opening a skipped deck doesn't send it", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5)];
  const s = run(decks, order(), { ...emptyState(), skipped: ["b"] }, { opened: { key: "b", at: NOW } });
  assert.deepEqual(s.keys, ["a"]);
});

// --- Nonstop and One pass -----------------------------------------------------

test("nonstop: a finished deck comes back once its cards are due", () => {
  const a = deck("a", "custom", 9, "x");
  assert.deepEqual(run([a]).keys, []);
  const dueLater = NOW + 4 * DAY;
  assert.deepEqual(run([a], order(), emptyState(), {}, dueLater).keys, ["a"]);
});

test("one pass: a deck sent and finished doesn't come back when its cards are due", () => {
  const a = deck("a", "custom", 9), b = deck("b", "custom", 5);
  const once = order({ send: "once" });
  let s = run([a, b], once);
  assert.deepEqual(s.keys, ["a", "b"]);
  s = run([finish(a), b], once, s.state);
  assert.deepEqual(s.keys, ["b"]);
  // Days later: a's cards are due again, b still being sent.
  s = run([finish(a), b], once, s.state, {}, NOW + 4 * DAY);
  assert.deepEqual(s.keys, ["b"]);
});

test("one pass: ends after the last deck, even when cards come due", () => {
  const a = deck("a", "custom", 9);
  const once = order({ send: "once" });
  let s = run([a], once);
  s = run([finish(a)], once, s.state);
  assert.deepEqual(s.keys, []);
  s = run([finish(a)], once, s.state, {}, NOW + 4 * DAY);
  assert.deepEqual(s.keys, []);
});

test("one pass: opening a deck in the app starts a new pass", () => {
  const a = deck("a", "custom", 9);
  const once = order({ send: "once" });
  let s = run([a], once);
  s = run([finish(a)], once, s.state);
  const days = NOW + 4 * DAY;
  s = run([finish(a)], once, s.state, { opened: { key: "a", at: days } }, days);
  assert.deepEqual(s.keys, ["a"]);
});

test("one pass: a deck not reached yet still comes, with what's due when it's reached", () => {
  const a = deck("a", "custom", 9), b = deck("b", "custom", 5, "x");
  const once = order({ send: "once" });
  let s = run([a, b], once);
  assert.deepEqual(s.keys, ["a"]);
  // While a is sent, b's cards come due: b comes after a.
  s = run([a, b], once, s.state, {}, NOW + 4 * DAY);
  assert.deepEqual(s.keys, ["a", "b"]);
});

test("one pass: a skipped deck that's undone comes in the pass", () => {
  const a = deck("a", "custom", 9), b = deck("b", "custom", 5);
  const once = order({ send: "once" });
  let s = run([a, b], once, { ...emptyState(), skipped: ["b"] });
  s = run([a, b], once, { ...s.state, skipped: [] });
  assert.deepEqual(s.keys, ["a", "b"]);
});

// --- Deck I'm studying ----------------------------------------------------------

const studying = order({ mode: "studying" });

test("studying: nothing until a deck is studied in the app", () => {
  assert.deepEqual(run([deck("a", "custom", 9)], studying).keys, []);
});

test("studying: opening a deck isn't studying it", () => {
  const s = run([deck("a", "custom", 9)], studying, emptyState(), { opened: { key: "a", at: NOW } });
  assert.deepEqual(s.keys, []);
});

test("studying: only the deck studied, nothing else", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("m", "manga", 1)];
  const s = run(decks, studying, emptyState(), { studied: { key: "b", at: NOW } });
  assert.deepEqual(s.keys, ["b"]);
});

test("studying: a card in learning keeps the run going; caught up ends it", () => {
  const b = deck("b", "custom", 5, "xl");
  let s = run([b], studying, emptyState(), { studied: { key: "b", at: NOW } });
  assert.deepEqual(s.keys, ["b"]);
  s = run([finish(b)], studying, s.state, { studied: { key: "b", at: NOW } });
  assert.deepEqual(s.keys, []);
});

test("studying: once over, cards coming due don't start it again", () => {
  const b = deck("b", "custom", 5);
  let s = run([b], studying, emptyState(), { studied: { key: "b", at: NOW } });
  s = run([finish(b)], studying, s.state, { studied: { key: "b", at: NOW } });
  const days = NOW + 4 * DAY;
  s = run([finish(b)], studying, s.state, { studied: { key: "b", at: NOW } }, days);
  assert.deepEqual(s.keys, []);
});

test("studying: studying again starts a new run", () => {
  const b = deck("b", "custom", 5);
  let s = run([b], studying, emptyState(), { studied: { key: "b", at: NOW } });
  s = run([finish(b)], studying, s.state, { studied: { key: "b", at: NOW } });
  const days = NOW + 4 * DAY;
  s = run([finish(b)], studying, s.state, { studied: { key: "b", at: days } }, days);
  assert.deepEqual(s.keys, ["b"]);
});

test("studying: another deck studied takes over", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5)];
  let s = run(decks, studying, emptyState(), { studied: { key: "a", at: NOW - 1000 } });
  assert.deepEqual(s.keys, ["a"]);
  s = run(decks, studying, s.state, { studied: { key: "b", at: NOW } });
  assert.deepEqual(s.keys, ["b"]);
});

test("studying: the deck studied was deleted: nothing", () => {
  const s = run([deck("a", "custom", 9)], studying, emptyState(), { studied: { key: "gone", at: NOW } });
  assert.deepEqual(s.keys, []);
});

test("studying: types turned off and skipped decks don't matter (those rows are hidden)", () => {
  const o = order({ mode: "studying", kinds: DEFAULT_ORDER.kinds.map((k) => ({ ...k, on: false })) });
  const s = run([deck("m", "manga", 1)], o, { ...emptyState(), skipped: ["m"] }, { studied: { key: "m", at: NOW } });
  assert.deepEqual(s.keys, ["m"]);
});

// Deck I'm studying, Nonstop: the deck keeps sending as its cards come due,
// until another deck is studied.
const studyingNonstop = order({ mode: "studying", studySend: "nonstop" });

test("studying: One pass unless set otherwise", () => {
  assert.equal(DEFAULT_ORDER.studySend, "once");
  const b = deck("b", "custom", 5);
  let s = run([b], studying, emptyState(), { studied: { key: "b", at: NOW } });
  s = run([finish(b)], studying, s.state, {});
  s = run([finish(b)], studying, s.state, {}, NOW + 4 * DAY);
  assert.deepEqual(s.keys, []);
});

test("studying nonstop: caught up, nothing now; cards coming due send it again", () => {
  const b = deck("b", "custom", 5);
  let s = run([b], studyingNonstop, emptyState(), { studied: { key: "b", at: NOW } });
  assert.deepEqual(s.keys, ["b"]);
  s = run([finish(b)], studyingNonstop, s.state, {});
  assert.deepEqual(s.keys, []);
  assert.equal(s.state.run?.done, false);
  s = run([finish(b)], studyingNonstop, s.state, {}, NOW + 4 * DAY);
  assert.deepEqual(s.keys, ["b"]);
});

test("studying nonstop: another deck studied takes over for good", () => {
  const a = deck("a", "custom", 9);
  const b = deck("b", "custom", 5);
  let s = run([a, b], studyingNonstop, emptyState(), { studied: { key: "a", at: NOW - 1000 } });
  s = run([a, b], studyingNonstop, s.state, { studied: { key: "b", at: NOW } });
  assert.deepEqual(s.keys, ["b"]);
  s = run([a, finish(b)], studyingNonstop, s.state, { studied: { key: "b", at: NOW } }, NOW + 4 * DAY);
  assert.deepEqual(s.keys, ["b"]);
});

test("studying nonstop: the deck deleted: nothing, and over", () => {
  const b = deck("b", "custom", 5);
  let s = run([b], studyingNonstop, emptyState(), { studied: { key: "b", at: NOW } });
  s = run([], studyingNonstop, s.state, {});
  assert.deepEqual(s.keys, []);
  assert.equal(s.state.run?.done, true);
});

test("studying: switching One pass to Nonstop brings back a run that was over", () => {
  const b = deck("b", "custom", 5);
  let s = run([b], studying, emptyState(), { studied: { key: "b", at: NOW } });
  s = run([finish(b)], studying, s.state, {});
  assert.equal(s.state.run?.done, true);
  s = run([finish(b)], studyingNonstop, s.state, {}, NOW + 4 * DAY);
  assert.deepEqual(s.keys, ["b"]);
});

test("studying: deck order's Send doesn't change it", () => {
  const b = deck("b", "custom", 5);
  const o = order({ mode: "studying", send: "nonstop", studySend: "once" });
  let s = run([b], o, emptyState(), { studied: { key: "b", at: NOW } });
  s = run([finish(b)], o, s.state, {});
  s = run([finish(b)], o, s.state, {}, NOW + 4 * DAY);
  assert.deepEqual(s.keys, []);
});

test("switching back to deck order: as if studying never happened", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5)];
  let s = run(decks, studying, emptyState(), { studied: { key: "b", at: NOW } });
  s = run(decks, order(), s.state);
  assert.deepEqual(s.keys, ["a", "b"]);
});

// --- Picked decks: a list made by hand -------------------------------------------

const picked = (list: string[], patch: Partial<DeckOrder> = {}) => order({ mode: "picked", picked: list, ...patch });

test("picked: nothing picked by default, nothing sent", () => {
  assert.deepEqual(DEFAULT_ORDER.picked, []);
  assert.deepEqual(run([deck("a", "custom", 9)], picked([])).keys, []);
});

test("picked: the list's order, not types or dates", () => {
  const decks = [deck("own", "custom", 9), deck("v", "video", 1), deck("m", "manga", 5)];
  assert.deepEqual(run(decks, picked(["m", "own", "v"])).keys, ["m", "own", "v"]);
});

test("picked: decks not on the list never sent, even opened", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5)];
  const s = run(decks, picked(["a"]), emptyState(), { opened: { key: "b", at: NOW } });
  assert.deepEqual(s.keys, ["a"]);
});

test("picked: a deck stays until finished, then the next one down, around to the top", () => {
  const [a, b, c] = [deck("a", "custom", 9), deck("b", "video", 5), deck("c", "manga", 1)];
  const o = picked(["a", "b", "c"]);
  let s = run([a, b, c], o);
  assert.deepEqual(s.keys, ["a", "b", "c"]);
  s = run([a, b, c], o, s.state);
  assert.deepEqual(s.keys, ["a", "b", "c"]);
  s = run([finish(a), b, c], o, s.state);
  assert.deepEqual(s.keys, ["b", "c"]);
  s = run([finish(a), b, finish(c)], o, s.state);
  assert.deepEqual(s.keys, ["b"]);
  // b done, a has a card due again (nonstop): back around to the top.
  s = run([deck("a", "custom", 9, "xd"), finish(b), finish(c)], o, s.state);
  assert.deepEqual(s.keys, ["a"]);
});

test("picked: after the current one, carries on below it, then wraps", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("c", "custom", 1)];
  const o = picked(["a", "b", "c"]);
  let s = run(decks, o, emptyState(), { opened: { key: "b", at: NOW } });
  assert.deepEqual(s.keys, ["b", "c", "a"]);
  s = run([decks[0], finish(decks[1]), decks[2]], o, s.state);
  assert.deepEqual(s.keys, ["c", "a"]);
});

test("picked: one pass goes down the list once; opening a listed deck starts again", () => {
  const [a, b] = [deck("a", "custom", 9), deck("b", "custom", 5)];
  const o = picked(["a", "b"], { send: "once" });
  let s = run([a, b], o);
  s = run([finish(a), b], o, s.state);
  assert.deepEqual(s.keys, ["b"]);
  s = run([finish(a), finish(b)], o, s.state);
  assert.deepEqual(s.keys, []);
  s = run([a, b].map(finish), o, s.state, {}, NOW + 4 * DAY);
  assert.deepEqual(s.keys, []);
  s = run([a, b].map(finish), o, s.state, { opened: { key: "a", at: NOW + 4 * DAY } }, NOW + 4 * DAY);
  assert.deepEqual(s.keys, ["a", "b"]);
});

test("picked: opening a listed deck makes it next, unless turned off", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5)];
  assert.deepEqual(run(decks, picked(["a", "b"]), emptyState(), { opened: { key: "b", at: NOW } }).keys, ["b", "a"]);
  const off = picked(["a", "b"], { openingMakesNext: false });
  assert.deepEqual(run(decks, off, emptyState(), { opened: { key: "b", at: NOW } }).keys, ["a", "b"]);
});

test("picked: a deleted deck on the list is passed over", () => {
  const decks = [deck("a", "custom", 9), deck("c", "custom", 1)];
  assert.deepEqual(run(decks, picked(["gone", "c", "a"])).keys, ["c", "a"]);
});

test("picked: reordering keeps the current deck first, the rest in the new order", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("c", "custom", 1)];
  let s = run(decks, picked(["a", "b", "c"]));
  s = run(decks, picked(["c", "b", "a"]), s.state);
  assert.deepEqual(s.keys, ["a", "c", "b"]);
});

test("picked: removing the current deck from the list moves on", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5)];
  let s = run(decks, picked(["a", "b"]));
  s = run(decks, picked(["b"]), s.state);
  assert.deepEqual(s.keys, ["b"]);
});

test("picked: Skip and Next work as in deck order", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("c", "custom", 1)];
  const o = picked(["a", "b", "c"]);
  let s = run(decks, o);
  s = run(decks, o, skipDeck(s.state, "a"));
  assert.deepEqual(s.keys, ["b", "c"]);
  s = run(decks, o, sendNext(s.state, decks[2], NOW + 1000, true), {}, NOW + 1000);
  assert.deepEqual(s.keys, ["c", "b"]);
});

test("picked: types turned off don't matter (the list is the choice)", () => {
  const o = picked(["m"], { kinds: DEFAULT_ORDER.kinds.map((k) => ({ ...k, on: false })) });
  assert.deepEqual(run([deck("m", "manga", 1)], o).keys, ["m"]);
});

test("picked: a state saved before picked decks existed still works", () => {
  const old = { current: null, last: {}, pass: null, run: null, skipped: [] } as unknown as NotifyState;
  assert.deepEqual(run([deck("a", "custom", 9)], picked(["a"]), old).keys, ["a"]);
});

test("picked then back to deck order: deck order carries on as it was", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("c", "custom", 1)];
  let s = run(decks);
  assert.deepEqual(s.keys, ["a", "b", "c"]);
  s = run(decks, picked(["c"]), s.state);
  assert.deepEqual(s.keys, ["c"]);
  s = run(decks, order(), s.state);
  assert.equal(s.keys.length, 3);
});

// --- Pure ------------------------------------------------------------------------

test("the state given isn't changed", () => {
  const state = emptyState();
  const before = JSON.stringify(state);
  run([deck("a", "custom", 9), deck("b", "custom", 5)], order(), state, { opened: { key: "b", at: NOW } });
  run([deck("a", "custom", 9)], order({ send: "once" }), state);
  assert.equal(JSON.stringify(state), before);
});

test("the state survives JSON (it's kept in localStorage)", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("c", "custom", 1)];
  let s = run(decks, order({ send: "once" }), emptyState(), { opened: { key: "b", at: NOW - 1000 } });
  const copy = JSON.parse(JSON.stringify(s.state)) as NotifyState;
  s = run([decks[0], finish(decks[1]), decks[2]], order({ send: "once" }), copy);
  assert.deepEqual(s.keys, ["c", "a"]);
});

// --- Up next: Next, Skip, Undo, and what each deck has left -------------------

test("Next: that deck is sent now, the rest keep their order", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("c", "custom", 1)];
  let s = run(decks);
  assert.deepEqual(s.keys, ["a", "b", "c"]);
  s = run(decks, order(), sendNext(s.state, decks[2], NOW + 1000), {}, NOW + 1000);
  assert.deepEqual(s.keys, ["c", "a", "b"]);
});

test("Next beats an earlier opening; a later opening beats Next", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5)];
  const opened = { key: "a", at: NOW };
  let s = run(decks, order(), emptyState(), { opened });
  s = run(decks, order(), sendNext(s.state, decks[1], NOW + 1000), { opened }, NOW + 1000);
  assert.equal(s.keys[0], "b");
  s = run(decks, order(), s.state, { opened: { key: "a", at: NOW + 2000 } }, NOW + 2000);
  assert.equal(s.keys[0], "a");
});

test("Next on a skipped deck: no longer skipped", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5)];
  const state = sendNext({ ...emptyState(), skipped: ["b"] }, decks[1], NOW);
  assert.deepEqual(run(decks, order(), state).keys, ["b", "a"]);
});

test("Skip and Undo", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5)];
  let state = skipDeck(emptyState(), "a");
  assert.deepEqual(state.skipped, ["a"]);
  assert.deepEqual(skipDeck(state, "a").skipped, ["a"]);
  assert.deepEqual(run(decks, order(), state).keys, ["b"]);
  state = unskipDeck(state, "a");
  assert.deepEqual(run(decks, order(), state).keys, ["a", "b"]);
});

test("what a deck has left: new cards to see (left), or only reviews (due)", () => {
  assert.deepEqual(deckStatus(deck("a", "custom", 1, "nnxd"), NOW), { count: 3, label: "left" });
  assert.deepEqual(deckStatus(deck("b", "custom", 1, "xdd"), NOW), { count: 2, label: "due" });
  assert.deepEqual(deckStatus(deck("c", "custom", 1, "xl"), NOW), { count: 1, label: "due" });
});

// --- Which cards are booked, at what times ---------------------------------------

const HOUR = 3_600_000;
const hours = (n: number) => Array.from({ length: n }, (_, i) => NOW + (i + 1) * HOUR);
const card = (id: string, review: unknown, created = 0) => ({ id, review, created_at: created });
const dueIn = (ms: number, state = 2) => ({ state, dueAt: new Date(NOW + ms).toISOString() });

test("cards: due ones first (soonest first), then new ones in the order added", () => {
  const cards = [card("new2", null, 2), card("due2", dueIn(-HOUR)), card("new1", null, 1), card("due1", dueIn(-2 * HOUR))];
  const out = cardsToSend(cards, hours(4), true).map((item) => item.card.id);
  assert.deepEqual(out, ["due1", "due2", "new1", "new2"]);
});

test("cards: nonstop, a review not due yet is sent at its time", () => {
  const cards = [card("new", null), card("later", dueIn(2.5 * HOUR))];
  const out = cardsToSend(cards, hours(5), true);
  assert.deepEqual(out.map((item) => [item.card.id, (item.at - NOW) / HOUR]), [["new", 1], ["later", 3]]);
});

test("cards: one pass or studying, a review not due yet isn't sent", () => {
  const cards = [card("new", null), card("later", dueIn(3 * 86_400_000))];
  assert.deepEqual(cardsToSend(cards, hours(80), false).map((item) => item.card.id), ["new"]);
});

test("cards: one pass or studying, a card in learning is still sent at its time", () => {
  const cards = [card("learn", dueIn(1.5 * HOUR, 1))];
  const out = cardsToSend(cards, hours(4), false);
  assert.deepEqual(out.map((item) => [item.card.id, (item.at - NOW) / HOUR]), [["learn", 2]]);
});

test("cards: more cards than times: only as many as there are times", () => {
  const cards = Array.from({ length: 10 }, (_, i) => card(`n${i}`, null, i));
  assert.equal(cardsToSend(cards, hours(3), true).length, 3);
});

test("later reviews only in nonstop deck order", () => {
  assert.equal(sendsLaterReviews(DEFAULT_ORDER), true);
  assert.equal(sendsLaterReviews({ ...DEFAULT_ORDER, send: "once" }), false);
  assert.equal(sendsLaterReviews({ ...DEFAULT_ORDER, mode: "studying" }), false);
  assert.equal(sendsLaterReviews({ ...DEFAULT_ORDER, mode: "studying", studySend: "nonstop" }), true);
  assert.equal(sendsLaterReviews({ ...DEFAULT_ORDER, mode: "studying", send: "once", studySend: "nonstop" }), true);
  assert.equal(sendsLaterReviews({ ...DEFAULT_ORDER, mode: "picked" }), true);
  assert.equal(sendsLaterReviews({ ...DEFAULT_ORDER, mode: "picked", send: "once" }), false);
});

// --- Edits (Next, Skip) and changing the settings afterwards -------------------

test("a deck picked with Next stays first when the order or newest/oldest changes", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("v", "video", 1)];
  let s = run(decks);
  s = run(decks, order(), sendNext(s.state, decks[1], NOW + 1000), {}, NOW + 1000);
  assert.equal(s.keys[0], "b");
  const changed = order({
    kinds: kinds(["video", true, false], ["custom", true, true], ["manga", true, true], ["music", true, true], ["visual-novels", true, true]),
  });
  s = run(decks, changed, s.state, {}, NOW + 2000);
  assert.deepEqual(s.keys, ["b", "v", "a"]);
  s = run(decks, order({ send: "once" }), s.state, {}, NOW + 3000);
  assert.equal(s.keys[0], "b");
});

test("skipped decks stay skipped when the settings change", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("v", "video", 1)];
  const state = skipDeck(emptyState(), "a");
  assert.deepEqual(run(decks, order({ send: "once" }), state).keys, ["b", "v"]);
  const videoFirst = order({ kinds: kinds(["video", true, true], ["custom", true, false]) });
  assert.deepEqual(run(decks, videoFirst, state).keys, ["v", "b"]);
  // Studying and back: still skipped.
  let s = run(decks, order({ mode: "studying" }), state, { studied: { key: "a", at: NOW } });
  s = run(decks, order(), s.state);
  assert.deepEqual(s.keys, ["b", "v"]);
});

// --- Each way of picking keeps its own bookmark ------------------------------------

test("bookmarks: Picked decks and back to deck order: deck order carries on with its own deck", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("c", "custom", 1)];
  let s = run(decks);
  assert.deepEqual(s.keys[0], "a");
  s = run(decks, picked(["c", "b"]), s.state);
  assert.deepEqual(s.keys[0], "c");
  s = run(decks, order(), s.state);
  assert.deepEqual(s.keys, ["a", "b", "c"]);
});

test("bookmarks: back to Picked decks carries on with its own deck", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("c", "custom", 1)];
  const o = picked(["a", "b", "c"]);
  let s = run(decks, o, emptyState(), { opened: { key: "b", at: NOW } });
  assert.equal(s.keys[0], "b");
  s = run(decks, order(), s.state);
  assert.equal(s.keys[0], "a");
  s = run(decks, o, s.state);
  assert.equal(s.keys[0], "b");
});

test("bookmarks: Next in Picked decks doesn't move deck order's deck", () => {
  const decks = [deck("a", "custom", 9), deck("b", "custom", 5), deck("c", "custom", 1)];
  const o = picked(["a", "b", "c"]);
  let s = run(decks, o);
  s = run(decks, o, sendNext(s.state, decks[2], NOW + 1000, true), {}, NOW + 1000);
  assert.equal(s.keys[0], "c");
  s = run(decks, order(), s.state, {}, NOW + 1000);
  assert.equal(s.keys[0], "a");
});

test("bookmarks: a pass in Picked decks doesn't end deck order's pass", () => {
  const [a, b] = [deck("a", "custom", 9), deck("b", "custom", 5)];
  let s = run([a, b], picked(["a"], { send: "once" }));
  s = run([finish(a), b], picked(["a"], { send: "once" }), s.state);
  assert.deepEqual(s.keys, []);
  s = run([deck("a", "custom", 9, "d"), b], order({ send: "once" }), s.state);
  assert.deepEqual(s.keys, ["a", "b"]);
});

// --- Filling the notifications: the next decks once a deck runs out ---------------

const tagged = (out: { deck: string; card: { id: string }; at: number }[]) =>
  out.map((item) => [item.deck, item.card.id, (item.at - NOW) / HOUR]);

test("fill: the first deck's cards, then the next deck's in the slots left", () => {
  const out = fillSlots(
    [
      { key: "A", cards: [card("a1", null, 1), card("a2", null, 2)] },
      { key: "B", cards: [card("b1", null, 1)] },
    ],
    [],
    hours(5),
  );
  assert.deepEqual(tagged(out), [["A", "a1", 1], ["A", "a2", 2], ["B", "b1", 3]]);
});

test("fill: never more than there are slots", () => {
  const many = (k: string) => ({ key: k, cards: Array.from({ length: 4 }, (_, i) => card(`${k}${i}`, null, i)) });
  assert.equal(fillSlots([many("A"), many("B")], [], hours(6)).length, 6);
});

test("fill: a card in learning keeps its time; the next deck fills around it", () => {
  const out = fillSlots(
    [
      { key: "A", cards: [card("learn", dueIn(2.5 * HOUR, 1))] },
      { key: "B", cards: [card("b1", null, 1), card("b2", null, 2)] },
    ],
    [],
    hours(4),
  );
  assert.deepEqual(tagged(out), [["B", "b1", 1], ["B", "b2", 2], ["A", "learn", 3]]);
});

test("fill: reviews not due yet only from the decks that come back, at or after their time", () => {
  const back = { key: "C", cards: [card("c-later", dueIn(2.5 * HOUR))] };
  const out = fillSlots([{ key: "A", cards: [card("a1", null)] }], [back], hours(5));
  assert.deepEqual(tagged(out), [["A", "a1", 1], ["C", "c-later", 3]]);
  // Not a deck that comes back: not booked.
  const none = fillSlots([{ key: "A", cards: [card("a1", null), card("a-later", dueIn(2.5 * HOUR))] }], [], hours(5));
  assert.deepEqual(tagged(none), [["A", "a1", 1]]);
});

test("fill: a later review whose slot is taken goes to the next free one", () => {
  const out = fillSlots(
    [{ key: "A", cards: [card("a1", null, 1), card("a2", null, 2), card("a3", null, 3)] }],
    [{ key: "C", cards: [card("c-later", dueIn(1.5 * HOUR))] }],
    hours(5),
  );
  assert.deepEqual(tagged(out), [["A", "a1", 1], ["A", "a2", 2], ["A", "a3", 3], ["C", "c-later", 4]]);
});

test("fill: a card is booked once, even when its deck is in both lists", () => {
  const A = { key: "A", cards: [card("a1", null), card("a-later", dueIn(2.5 * HOUR))] };
  const out = fillSlots([A], [A], hours(5));
  assert.deepEqual(tagged(out), [["A", "a1", 1], ["A", "a-later", 3]]);
});

test("fill: nothing to send, nothing booked", () => {
  assert.deepEqual(fillSlots([], [], hours(5)), []);
});

// --- Which decks come back when their cards are due ---------------------------------

test("come back: deck order nonstop: types on, not skipped, finished ones too", () => {
  const decks = [deck("a", "custom", 9, "x"), deck("m", "manga", 1, "x"), deck("v", "video", 2, "x")];
  const o = order({ kinds: DEFAULT_ORDER.kinds.map((k) => (k.kind === "manga" ? { ...k, on: false } : k)) });
  const out = laterDecks(decks, o, { ...emptyState(), skipped: ["v"] }).map((d) => d.key);
  assert.deepEqual(out, ["a"]);
});

test("come back: one pass: none", () => {
  assert.deepEqual(laterDecks([deck("a", "custom", 9, "x")], order({ send: "once" }), emptyState()), []);
  assert.deepEqual(laterDecks([deck("a", "custom", 9, "x")], picked(["a"], { send: "once" }), emptyState()), []);
});

test("come back: Picked decks: only the decks on the list", () => {
  const decks = [deck("a", "custom", 9, "x"), deck("b", "custom", 5, "x")];
  assert.deepEqual(laterDecks(decks, picked(["b"]), emptyState()).map((d) => d.key), ["b"]);
});

test("come back: studying: the deck studied when nonstop, none when one pass", () => {
  const decks = [deck("a", "custom", 9, "x"), deck("b", "custom", 5, "x")];
  const state = { ...emptyState(), run: { key: "b", start: NOW, done: false } };
  assert.deepEqual(laterDecks(decks, studyingNonstop, state).map((d) => d.key), ["b"]);
  assert.deepEqual(laterDecks(decks, studying, state), []);
  assert.deepEqual(laterDecks(decks, studyingNonstop, { ...state, run: { ...state.run, done: true } }), []);
});
