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
import { gradeAt, type ReviewState } from "./StudyMode";
import { planDecks } from "./deckPlan";
import { groupCards, planLeaves, type MinedCard } from "./MiningPage";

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
};

const KEY = "mining.notifications";
export const DEFAULT_NOTIFY: NotifySettings = { enabled: false, interval: 60, from: "09:00", until: "22:00" };
/** iOS keeps at most 64 pending notifications per app. */
const MAX = 60;

export function notifySettings(): NotifySettings {
  try {
    return { ...DEFAULT_NOTIFY, ...(JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<NotifySettings>) };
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

const dueOf = (card: MinedCard) => {
  const review = card.review as ReviewState | null | undefined;
  return review?.dueAt ? Date.parse(review.dueAt) : 0;
};

/** The deck's cards in the order to send: those due (and in learning)
 * first, soonest due first, then new ones in the order they were added.
 * Cards not due yet are sent when they will be. */
function cardsToSend(cards: MinedCard[], times: number[]): { card: MinedCard; at: number }[] {
  const reviews = cards
    .filter((card) => ((card.review as ReviewState | null | undefined)?.state ?? 0) !== 0)
    .sort((a, b) => dueOf(a) - dueOf(b));
  const fresh = cards
    .filter((card) => ((card.review as ReviewState | null | undefined)?.state ?? 0) === 0)
    .sort((a, b) => a.created_at - b.created_at);
  const out: { card: MinedCard; at: number }[] = [];
  let review = 0;
  let next = 0;
  for (const at of times) {
    if (review < reviews.length && dueOf(reviews[review]) <= at) out.push({ card: reviews[review++], at });
    else if (next < fresh.length) out.push({ card: fresh[next++], at });
    else if (review < reviews.length) {
      // Only reviews not due yet left: the next one, at its time.
      const card = reviews[review++];
      const when = times.find((time) => time >= dueOf(card));
      if (when !== undefined && !out.some((item) => item.at === when)) out.push({ card, at: when });
    }
  }
  return out.sort((a, b) => a.at - b.at);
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
      const deckCards = currentDeck(cards, decks);
      const times = slots(settings, MAX);
      const title = `Review · ${deckName(deckCards[0]) ?? "Kofu"}`;
      const items = cardsToSend(deckCards, times).map(({ card, at }) => ({
        id: `${card.id}-${at}`,
        card: card.id,
        at: Math.round(at / 1000),
        title,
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

/** The cards of the deck to study now (the notifications'). */
export function currentDeck(cards: MinedCard[], decks: string[]): MinedCard[] {
  const deck = planDecks(planLeaves(groupCards(cards, decks)))[0];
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
