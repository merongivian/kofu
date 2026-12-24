/**
 * Cards shared between this device and the others through a folder
 * (`src-tauri/src/sync.rs`): changes sent and taken when Kofu opens, comes
 * back, or the cards change; answers given on another device worked into
 * the schedule here, in the order they were given.
 */

import { invoke } from "@tauri-apps/api/core";
import { getPlan, setPlan, type Plan } from "./deckPlan";
import { gradeAt, type ReviewState } from "./StudyMode";

export type SyncStatus = { folder: string | null; last: number | null; device: string };

type Answer = { at: number; rating: number };
type Outcome = {
  sent: number;
  received: number;
  reschedule: { id: string; history: Answer[]; added: Answer[]; review: ReviewState | null }[];
  plan: Plan;
};

/** A card's schedule from its answers: on top of the one here when the new
 * answers all came after it; else worked out again from the first answer. */
async function scheduleOf(item: Outcome["reschedule"][number]): Promise<ReviewState | null> {
  const last = item.review?.lastReviewAt ? Date.parse(item.review.lastReviewAt) / 1000 : -Infinity;
  const onTop = item.review && item.added.every((answer) => answer.at >= last);
  // Answers missing from its history (from before answers were kept): only
  // the new ones can go on top.
  const whole = !item.review || item.history.length >= (item.review.reps ?? 0);
  const answers = onTop || !whole ? item.added.filter((answer) => answer.at >= last) : item.history;
  let review: ReviewState | undefined = onTop || !whole ? (item.review ?? undefined) : undefined;
  for (const answer of [...answers].sort((a, b) => a.at - b.at)) {
    review = await gradeAt({ id: item.id, review }, answer.rating, new Date(answer.at * 1000));
  }
  return review ?? null;
}

let running: Promise<boolean> | null = null;

/** Send and take changes (nothing when sync is off). True when anything
 * came from another device (the cards to load again). */
export function syncCards(): Promise<boolean> {
  if (running) return running;
  running = (async () => {
    try {
      const outcome = await invoke<Outcome | null>("sync_now", { plan: getPlan() });
      if (!outcome) return false;
      lastError = null;
      setPlan(outcome.plan);
      for (const item of outcome.reschedule) {
        const review = await scheduleOf(item);
        if (review) await invoke("set_mined_schedule", { id: item.id, review });
      }
      return outcome.received > 0;
    } catch (err) {
      console.warn("sync", err);
      lastError = String(err);
      return false;
    } finally {
      running = null;
    }
  })();
  return running;
}

/** The last sync's error, for Settings. */
export let lastError: string | null = null;
export const clearSyncError = () => {
  lastError = null;
};
