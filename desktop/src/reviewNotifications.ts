/**
 * Review notifications: cards of one deck (the first in study order,
 * `deckPlan.ts`) sent through the day, one at a time, every `interval`
 * minutes between `from` and `until`. A notification shows the card's
 * front; long-pressed, its back (with the word and sentence played) and
 * Again / Hard / Good / Easy. A grade given there is kept by the iOS side
 * and applied here, at the time it was given, when Kofu next opens.
 */

import { invoke } from "@tauri-apps/api/core";
import { syncCards } from "./cardSync";
import { gradeAt } from "./StudyMode";
import { getPlan } from "./deckPlan";
import { groupCards, planLeaves, type MinedCard } from "./MiningPage";
import {
  DEFAULT_ORDER,
  emptyState,
  fillSlots,
  laterDecks,
  nextDecks,
  type DeckOrder,
  type NotifyDeck,
  type NotifyState,
} from "./notifyPlan";

/** Notifications are for the iPhone only (the one in your pocket); iPad
 * and Mac don't send them. */
export const NOTIFY_DEVICE = /iPhone/.test(navigator.userAgent);

export type NotifySettings = {
  enabled: boolean;
  /** Minutes between two cards. */
  interval: number;
  /** "HH:MM": none before this time, or after `until`. */
  from: string;
  until: string;
  /** Which decks, in what order (notifyPlan.ts). */
  order: DeckOrder;
};

const KEY = "mining.notifications";
export const DEFAULT_NOTIFY: NotifySettings = {
  enabled: false,
  interval: 60,
  from: "09:00",
  until: "22:00",
  order: DEFAULT_ORDER,
};
/** iOS keeps at most 64 pending notifications per app. */
const MAX = 60;

export function notifySettings(): NotifySettings {
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<NotifySettings>;
    return { ...DEFAULT_NOTIFY, ...saved, order: { ...DEFAULT_ORDER, ...saved.order } };
  } catch {
    return DEFAULT_NOTIFY;
  }
}

export function saveNotifySettings(settings: NotifySettings) {
  localStorage.setItem(KEY, JSON.stringify(settings));
}

const minutesOf = (time: string) => {
  const [h, m] = time.split(":").map(Number);
  return (h || 0) * 60 + (m || 0);
};

/** The next `count` times (ms) in the window, every `interval` minutes,
 * from now. A window past midnight (22:00 to 02:00) works too. */
export function slots(settings: NotifySettings, count: number, now = new Date()): number[] {
  const from = minutesOf(settings.from);
  let until = minutesOf(settings.until);
  if (until <= from) until += 24 * 60;
  const step = Math.max(5, settings.interval);
  const times: number[] = [];
  const firstDay = new Date(now);
  firstDay.setHours(0, 0, 0, 0);
  // From yesterday: a window past midnight may still be on.
  for (let day = -1; times.length < count && day < 30; day++) {
    const start = new Date(firstDay);
    start.setDate(start.getDate() + day);
    for (let minute = from; minute <= until && times.length < count; minute += step) {
      const at = new Date(start);
      at.setMinutes(minute);
      // A minute from now at the earliest (not one right away).
      if (at.getTime() > now.getTime() + 60_000) times.push(at.getTime());
    }
  }
  return times;
}


/** The grades given in notifications, applied at the time they were given
 * (oldest first, so each builds on the one before). Returns how many. */
export async function applyNotificationGrades(): Promise<number> {
  const grades = await invoke<{ card: string; rating: number; at: number }[]>("take_notification_grades");
  if (!grades.length) return 0;
  const cards = new Map((await invoke<MinedCard[]>("list_mined_cards")).map((card) => [card.id, card]));
  let applied = 0;
  for (const grade of grades.sort((a, b) => a.at - b.at)) {
    const card = cards.get(grade.card);
    if (!card || grade.rating < 1 || grade.rating > 4) continue;
    const review = await gradeAt(card, grade.rating, new Date(grade.at * 1000));
    await invoke("set_mined_review", { id: card.id, rating: grade.rating, review, at: grade.at });
    card.review = review;
    applied++;
  }
  return applied;
}

let soon = 0;

/** Book the notifications again a few seconds from now (again later if
 * called meanwhile): after grades in the study screen, so a card just
 * reviewed in Kofu isn't sent as a notification too. */
export function rebookSoon(delay = 3000): void {
  window.clearTimeout(soon);
  soon = window.setTimeout(() => void syncReviewNotifications(), delay);
}

let running: Promise<void> | null = null;

/** Grades from notifications applied, then the notifications booked again
 * from the deck to study now (none when off). Runs one at a time. */
export function syncReviewNotifications(): Promise<void> {
  if (running) return running.then(() => syncReviewNotifications());
  running = (async () => {
    try {
      // Answers given in notifications sent to the other devices right away,
      // so their deck counts match.
      if (await applyNotificationGrades()) await syncCards();
      const settings = notifySettings();
      if (!NOTIFY_DEVICE) return;
      if (!settings.enabled) {
        await invoke("schedule_review_notifications", { items: [] });
        return;
      }
      const [cards, decks] = await Promise.all([
        invoke<MinedCard[]>("list_mined_cards"),
        invoke<string[]>("list_mined_decks"),
      ]);
      const items = bookings(cards, decks).items.map(({ card, at }) => ({
        id: `${card.id}-${at}`,
        card: card.id,
        at: Math.round(at / 1000),
        title: `Review · ${deckName(card) ?? "Kofu"}`,
        front: card.word ?? card.text,
        reading: card.word ? (card.reading ?? null) : null,
        meaning: card.definition ?? card.details?.definitions[0]?.text ?? null,
        sentence: card.word ? card.text : null,
        translation: card.translation ?? null,
        image: card.image ?? null,
        word: card.word_audio ?? null,
        clip: card.audio ?? null,
      }));
      const granted = await invoke<boolean>("schedule_review_notifications", { items });
      if (!granted) saveNotifySettings({ ...settings, enabled: false });
    } catch (err) {
      console.warn("review notifications", err);
    } finally {
      running = null;
    }
  })();
  return running;
}

const STATE = "notify.state";

/** What the deck order remembers (the deck being sent, skipped ones…). */
export function notifyState(): NotifyState {
  try {
    return { ...emptyState(), ...(JSON.parse(localStorage.getItem(STATE) ?? "{}") as Partial<NotifyState>) };
  } catch {
    return emptyState();
  }
}

export function saveNotifyState(state: NotifyState) {
  localStorage.setItem(STATE, JSON.stringify(state));
}

/** Every deck, and the ones to send in order (the first: now), from the
 * settings and what was opened and studied in the app. */
export function notifyDecks(cards: MinedCard[], decks: string[]): { all: NotifyDeck[]; order: NotifyDeck[] } {
  const all = planLeaves(groupCards(cards, decks));
  const plan = getPlan();
  const out = nextDecks(all, notifySettings().order, notifyState(), {
    opened: plan.opened ?? null,
    studied: plan.studied ?? null,
  });
  saveNotifyState(out.state);
  return { all, order: out.decks };
}

/** The deck Deck I'm studying would send from (being studied, its run not
 * over), whatever Send from is now; null if none. */
export function studyingDeck(all: NotifyDeck[]): string | null {
  const plan = getPlan();
  const { state } = nextDecks(all, { ...notifySettings().order, mode: "studying" }, notifyState(), {
    opened: plan.opened ?? null,
    studied: plan.studied ?? null,
  });
  return state.run && !state.run.done ? state.run.key : null;
}

/** What's booked: the decks in order filling the times, one deck after
 * another, then reviews coming due in decks that come back. */
export function bookings(cards: MinedCard[], decks: string[]) {
  const settings = notifySettings();
  const { all, order } = notifyDecks(cards, decks);
  const byId = new Map(cards.map((card) => [card.id, card]));
  const own = (deck: NotifyDeck) => ({
    key: deck.key,
    cards: deck.cards.map((card) => byId.get((card as MinedCard).id)).filter((card): card is MinedCard => !!card),
  });
  const items = settings.enabled
    ? fillSlots(order.map(own), laterDecks(all, settings.order, notifyState()).map(own), slots(settings, MAX))
    : [];
  return { all, order, items };
}

/** The same, the cards and decks loaded (Settings' Up next). */
export async function loadNotifyDecks(): Promise<{ all: NotifyDeck[]; order: NotifyDeck[] }> {
  const [cards, decks] = await Promise.all([
    invoke<MinedCard[]>("list_mined_cards"),
    invoke<string[]>("list_mined_decks"),
  ]);
  return notifyDecks(cards, decks);
}

/** The cards of the deck to send now. */
export function currentDeck(cards: MinedCard[], decks: string[]): MinedCard[] {
  const deck = notifyDecks(cards, decks).order[0];
  const ids = new Set((deck?.cards ?? []).map((card) => (card as MinedCard).id));
  return cards.filter((card) => ids.has(card.id));
}

/** A deck's name from one of its cards ("Dekiru3 9-1", "tricot · Vocab"). */
export function deckName(card: MinedCard | undefined): string | null {
  const show = card?.show;
  if (!show?.title) return card?.source_title ?? null;
  if (show.movie || !show.episode_title) return show.title;
  return `${show.title} · ${show.episode_title}`;
}
