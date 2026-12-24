import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { DefaultScheduler, Rating } from "ts-fsrs";
import { loadMedia } from "./miningMedia";
import { playWordThen, prepareWord } from "./wordAudio";

/**
 * What the study screen shows. A mined card fills the picture, the sentence
 * and a dictionary meaning; a plain text card only fills `front` and `back`,
 * so that kind can be added later without touching the screen.
 */
export type StudyCardView = {
  id: string;
  /** The word (or text) on the front. */
  front: string;
  /** Small line under the front once revealed (the reading). */
  hint?: string | null;
  /** What the dictionary voice says when the answer shows. */
  say?: string | null;
  /** The word recording, or the sentence clip from the video. */
  audio?: string | null;
  image?: string | null;
  sentence?: string | null;
  translation?: string | null;
  /** The dictionary's first meaning as plain text (kept short on purpose). */
  meaning?: string | null;
  /** Free text for the answer of a plain card. */
  back?: string | null;
  /** The spaced-repetition schedule saved last time, from `ReviewState`. */
  review?: unknown;
};

/** A card's FSRS schedule, as saved in `cards.json` (`review`). */
export type ReviewState = {
  dueAt: string;
  lastReviewAt: string | null;
  stability: number;
  stabilityFast: number;
  difficulty: number;
  reps: number;
  lapses: number;
  scheduledDays: number;
  learningStep: number;
  /** 0 new, 1 learning, 2 review, 3 relearning. */
  state: number;
  scheduleStatus: "new" | "learning" | "review";
};

type Scheduler = Awaited<ReturnType<typeof DefaultScheduler>>;
/** One card of the FSRS scheduler (its shape is spelled out here because
 * the library's own types are unions of its input and output shapes). */
type FsrsCard = {
  cardId: string | number;
  stability: number;
  stabilityFast: number;
  difficulty: number;
  dueAt: Date;
  lastReviewAt: Date | null;
  reps: number;
  lapses: number;
  scheduledDays: number;
  learningStep: number;
  state: 0 | 1 | 2 | 3;
  scheduleStatus: "new" | "learning" | "review";
};

/** The saved schedule as a FSRS card, or a new card. */
function restore(scheduler: Scheduler, card: StudyCardView, now: Date): FsrsCard {
  const fresh = scheduler.newCard({ cardId: card.id, now }) as unknown as Partial<FsrsCard>;
  const base: FsrsCard = {
    cardId: card.id,
    stability: fresh.stability ?? 0,
    stabilityFast: fresh.stabilityFast ?? 0,
    difficulty: fresh.difficulty ?? 0,
    dueAt: fresh.dueAt ?? now,
    lastReviewAt: fresh.lastReviewAt ?? null,
    reps: fresh.reps ?? 0,
    lapses: fresh.lapses ?? 0,
    scheduledDays: fresh.scheduledDays ?? 0,
    learningStep: fresh.learningStep ?? 0,
    state: (fresh.state ?? 0) as FsrsCard["state"],
    scheduleStatus: fresh.scheduleStatus ?? "new",
  };
  const saved = card.review as ReviewState | null | undefined;
  if (!saved) return base;
  return {
    ...base,
    stability: saved.stability,
    stabilityFast: saved.stabilityFast,
    difficulty: saved.difficulty,
    reps: saved.reps,
    lapses: saved.lapses,
    scheduledDays: saved.scheduledDays,
    learningStep: saved.learningStep ?? 0,
    state: saved.state as FsrsCard["state"],
    dueAt: new Date(saved.dueAt),
    lastReviewAt: saved.lastReviewAt ? new Date(saved.lastReviewAt) : null,
    scheduleStatus:
      saved.scheduleStatus ?? (saved.state === 0 ? "new" : saved.state === 2 ? "review" : "learning"),
  };
}

function savedOf(card: FsrsCard): ReviewState {
  return {
    dueAt: card.dueAt.toISOString(),
    lastReviewAt: card.lastReviewAt ? card.lastReviewAt.toISOString() : null,
    stability: card.stability,
    stabilityFast: card.stabilityFast,
    difficulty: card.difficulty,
    reps: card.reps,
    lapses: card.lapses,
    scheduledDays: card.scheduledDays,
    learningStep: card.learningStep ?? 0,
    state: card.state,
    scheduleStatus: card.scheduleStatus ?? "new",
  };
}

/** A card's schedule after `rating` given at `at` (a review notification's
 * grade, applied when Kofu next opens): as the study screen grades. */
export async function gradeAt(card: { id: string; review?: unknown }, rating: number, at: Date): Promise<ReviewState> {
  const scheduler = await DefaultScheduler();
  const review = scheduler.review as unknown as (input: { card: FsrsCard; grade: number; now: Date }) => { card: FsrsCard };
  return savedOf(review({ card: restore(scheduler, { id: card.id, front: "", review: card.review }, at), grade: rating, now: at }).card);
}

/**
 * How many cards of a deck are new, learning and to review right now (the
 * same counts the study screen shows), without loading the scheduler.
 */
export function deckCounts(cards: { review?: unknown }[]): { new: number; learning: number; review: number } {
  const now = Date.now();
  const counts = { new: 0, learning: 0, review: 0 };
  for (const card of cards) {
    const saved = card.review as ReviewState | null | undefined;
    const state = saved?.state ?? 0;
    if (state === 0) {
      counts.new++;
      continue;
    }
    const due = saved?.dueAt ? new Date(saved.dueAt).getTime() : 0;
    if (due > now) continue;
    if (state === 2) counts.review++;
    else counts.learning++;
  }
  return counts;
}

/** A card's picture as a data URL. */
function usePicture(name?: string | null): string | null {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    setUrl(null);
    if (name) loadMedia(name).then((value) => alive && setUrl(value)).catch(() => {});
    return () => {
      alive = false;
    };
  }, [name]);
  return url;
}

/** A card's front, and once revealed its back (reading, meaning, picture,
 * sentence, translation): the study screen's and Browse's. */
export function CardFace({
  view,
  revealed,
  translation,
}: {
  view: StudyCardView;
  revealed: boolean;
  /** A machine translation, for a card saved without one. */
  translation?: string;
}) {
  const picture = usePicture(revealed ? view.image : null);
  const shownTranslation = view.translation?.trim() || translation;
  return (
    <>
      <div className="study-term">
        <span className="study-word" lang="ja">
          {view.front}
        </span>
        {revealed && (view.hint || view.meaning) && (
          <span className="study-sub">
            {view.hint && view.hint !== view.front && (
              <span className="study-reading" lang="ja">
                {view.hint}
              </span>
            )}
            {view.meaning && <span className="study-meaning">{view.meaning}</span>}
          </span>
        )}
      </div>
      {revealed && picture && (
        <div className="study-shot">
          <img src={picture} alt="" />
        </div>
      )}
      {revealed && (
        <div className="study-answer">
          {view.sentence && (
            <p className="study-sentence" lang="ja">
              {view.sentence}
            </p>
          )}
          {view.back && <p className="study-back-text">{view.back}</p>}
          {shownTranslation && <p className="study-translation">{shownTranslation}</p>}
        </div>
      )}
    </>
  );
}

/** The answer's sound: the word (the dictionary voice or its recording),
 * then the sentence clip. `stop` cuts it (and any still to come). */
export function useCardSound() {
  const run = useRef(0);
  const clip = useRef<HTMLAudioElement | null>(null);
  const stop = () => {
    run.current++;
    clip.current?.pause();
    window.speechSynthesis?.cancel();
  };
  useEffect(() => stop, []);
  const play = async (view: StudyCardView) => {
    stop();
    const mine = run.current;
    if (view.say) await playWordThen(view.say, view.hint ?? "");
    if (run.current !== mine || !view.audio) return;
    try {
      const url = await loadMedia(view.audio);
      if (run.current !== mine) return;
      const player = new Audio(url);
      clip.current = player;
      await player.play().catch(() => {});
    } catch {
      // A missing clip just means no sound.
    }
  };
  return { play, stop };
}

// Sentence → machine translation (Google, else DeepL), so a card is only
// translated once per app run; the Rust side caches it on disk too.
const translations = new Map<string, string>();

const GRADES = [
  { rating: Rating.Again, label: "Again", className: "again" },
  { rating: Rating.Hard, label: "Hard", className: "hard" },
  { rating: Rating.Good, label: "Good", className: "good" },
  { rating: Rating.Easy, label: "Easy", className: "easy" },
] as const;

/**
 * Full-screen study, as in Anki: the front is just the word; tapping shows
 * the answer (and plays the word, then the sentence). The bottom shows how
 * many cards are new, learning and to review, then the four grades.
 * Spacing is FSRS-7 (`ts-fsrs`).
 */
export function StudyDeck({
  title,
  cards,
  onGrade,
  onEdit,
  onAdd,
  onEditCard,
  onBrowse,
  onBack,
  onError,
  first,
}: {
  title: string;
  cards: StudyCardView[];
  /** The card was graded: save its new schedule. */
  onGrade: (id: string, rating: number, review: ReviewState) => void;
  /** The deck's cards as a list (Edit with no card showing). */
  onEdit: () => void;
  /** Add a card to this deck. */
  onAdd?: () => void;
  /** Edit the card showing. */
  onEditCard?: (id: string) => void;
  /** All the deck's cards, as a list to sort and look through. */
  onBrowse?: () => void;
  onBack: () => void;
  onError: (message: string) => void;
  /** A card to show first (its review notification was tapped), due or not. */
  first?: string;
}) {
  const [scheduler, setScheduler] = useState<Scheduler | null>(null);
  const [queue, setQueue] = useState<FsrsCard[] | null>(null);
  const [revealed, setRevealed] = useState(false);
  const [studied, setStudied] = useState(0);
  const cardsById = useMemo(() => new Map(cards.map((card) => [card.id, card])), [cards]);
  /** Translations fetched for cards mined without one, by card id. */
  const [translated, setTranslated] = useState<Record<string, string>>({});

  // The queue: the cards due now (soonest first), then the new ones.
  useEffect(() => {
    let alive = true;
    DefaultScheduler()
      .then((created) => {
        if (!alive) return;
        const now = new Date();
        const built = cards.map((card) => restore(created, card, now));
        const due = built
          .filter((card) => card.state !== 0 && card.dueAt.getTime() <= now.getTime())
          .sort((a, b) => a.dueAt.getTime() - b.dueAt.getTime());
        const fresh = built.filter((card) => card.state === 0);
        const queued = [...due, ...fresh];
        if (first) {
          const at = queued.findIndex((card) => String(card.cardId) === first);
          const card = at >= 0 ? queued.splice(at, 1)[0] : built.find((card) => String(card.cardId) === first);
          if (card) queued.unshift(card);
        }
        setScheduler(created);
        setQueue(queued);
      })
      .catch((err) => onError(String(err)));
    return () => {
      alive = false;
    };
    // The deck is fixed while studying it.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const current = queue?.[0];
  const view = current ? cardsById.get(String(current.cardId)) : undefined;

  // Get the word's recording and the sentence clip ready while the front
  // shows, so the reveal's audio starts at once.
  useEffect(() => {
    if (view?.say) void prepareWord(view.say, view.hint ?? "");
    if (view?.audio) loadMedia(view.audio).catch(() => {});
  }, [view?.say, view?.hint, view?.audio]);

  // Numbers only in the footer: the deck list names them.
  const counts = useMemo(() => {
    const result = { new: 0, learning: 0, review: 0 };
    for (const card of queue ?? []) {
      if (card.state === 0) result.new++;
      else if (card.state === 2) result.review++;
      else result.learning++;
    }
    return result;
  }, [queue]);

  // Audio: the word first (the dictionary voice), then the sentence clip.
  const sound = useCardSound();
  const stopAudio = sound.stop;

  async function reveal() {
    if (!current || !view || revealed) return;
    setRevealed(true);
    // No saved translation (mined without second subtitles): translate it.
    if (!view.translation?.trim() && view.sentence) {
      const sentence = view.sentence;
      const known = translations.get(sentence);
      if (known) setTranslated((all) => ({ ...all, [view.id]: known }));
      else {
        void invoke<string[]>("translate_texts", { lines: [sentence] })
          .then(([text]) => {
            if (!text?.trim()) return;
            translations.set(sentence, text);
            setTranslated((all) => ({ ...all, [view.id]: text }));
          })
          // No service reachable: show no translation.
          .catch(() => {});
      }
    }
    await sound.play(view);
  }

  async function grade(rating: number) {
    if (!scheduler || !current) return;
    stopAudio();
    const [card, ...rest] = queue ?? [];
    const now = new Date();
    try {
      // The library's own types mix its input and output card shapes.
      const review = scheduler.review as unknown as (input: {
        card: FsrsCard;
        grade: number;
        now: Date;
      }) => { card: FsrsCard };
      const next = review({ card, grade: rating, now }).card;
      onGrade(String(next.cardId), rating, savedOf(next));
      // Learn again in this session when the step is short (as Anki does).
      const soon = next.scheduleStatus === "learning" && next.dueAt.getTime() - now.getTime() <= 15 * 60_000;
      setQueue(soon ? [...rest, next] : rest);
      setStudied((count) => count + 1);
      setRevealed(false);
    } catch (err) {
      onError(String(err));
    }
  }

  // Space reveals; 1–4 grade.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      // Typing in a form over it (Add, Edit) isn't studying.
      if (event.target instanceof HTMLElement && event.target.closest("input, textarea, select, [contenteditable]")) return;
      if (event.code === "Space" || event.key === "Enter") {
        if (revealed) return;
        event.preventDefault();
        void reveal();
      } else if (revealed && ["1", "2", "3", "4"].includes(event.key)) {
        void grade(Number(event.key));
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  return (
    <div className="study-screen">
      <header className="study-head">
        <button className="study-back" onClick={onBack} aria-label="Back">
          ‹
        </button>
        <strong>{title}</strong>
        <div className="study-head-actions">
          {onAdd && (
            <button className="link study-head-link" onClick={onAdd}>
              Add
            </button>
          )}
          {/* The card showing (as Anki's Edit); with none, the deck's list. */}
          <button
            className="link study-head-link"
            onClick={() => (view && onEditCard ? onEditCard(view.id) : onEdit())}
          >
            Edit
          </button>
          {onBrowse && (
            <button className="link study-head-link" onClick={onBrowse}>
              Browse
            </button>
          )}
        </div>
      </header>

      {queue === null ? (
        <div className="study-stage">
          <p className="muted">Loading…</p>
        </div>
      ) : cards.length === 0 ? (
        <div className="study-stage study-done">
          <div className="study-done-mark">▢</div>
          <h2>No cards</h2>
          <button className="play" onClick={onBack}>
            Back to decks
          </button>
        </div>
      ) : !current || !view ? (
        <div className="study-stage study-done">
          <div className="study-done-mark">✓</div>
          <h2>All done</h2>
          <p className="muted">
            {studied === 0
              ? "Nothing is due in this deck."
              : `You studied ${studied} card${studied === 1 ? "" : "s"}.`}
          </p>
          <button className="play" onClick={onBack}>
            Back to decks
          </button>
        </div>
      ) : (
        <>
          <div className="study-stage" onClick={() => void reveal()}>
            <CardFace view={view} revealed={revealed} translation={translated[view.id]} />
          </div>

          <footer className="study-foot">
            {revealed ? (
              <div className="study-grades">
                {GRADES.map(({ rating, label, className }) => (
                  <button key={label} className={`study-grade ${className}`} onClick={() => void grade(rating)}>
                    {label}
                  </button>
                ))}
              </div>
            ) : (
              <div className="study-counts">
                <span className="study-count new">
                  <b>{counts.new}</b>
                </span>
                <span className="study-count learning">
                  <b>{counts.learning}</b>
                </span>
                <span className="study-count review">
                  <b>{counts.review}</b>
                </span>
              </div>
            )}
          </footer>
        </>
      )}
    </div>
  );
}
