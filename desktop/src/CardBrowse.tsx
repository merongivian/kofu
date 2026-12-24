import { useEffect, useMemo, useState } from "react";
import { DefaultScheduler } from "ts-fsrs";
import GlassSelect from "./GlassSelect";
import { loadMedia } from "./miningMedia";
import { CardFace, useCardSound, type ReviewState, type StudyCardView } from "./StudyMode";
import type { MinedCard } from "./MiningPage";

/**
 * Browse: a deck's cards as a list, sorted as Anki's browser sorts (card
 * modified, difficulty, due, stability, position, retrievability,
 * reviews), up or down. A card opens in a viewer: its position as the
 * title, Edit, ▶ to show the back (■ hides it), and ◀ ▶ at the bottom to
 * go through them (each shows the back first, then moves on).
 */

type SortKey = "modified" | "difficulty" | "due" | "stability" | "position" | "retrievability" | "reviews";

const SORTS: { key: SortKey; label: string }[] = [
  { key: "modified", label: "Card Modified" },
  { key: "difficulty", label: "Difficulty" },
  { key: "due", label: "Due" },
  { key: "stability", label: "Stability" },
  { key: "position", label: "Position" },
  { key: "retrievability", label: "Retrievability" },
  { key: "reviews", label: "Reviews" },
];

type Scheduler = Awaited<ReturnType<typeof DefaultScheduler>>;

const DAY = 86_400_000;

/** A card's value for `key` (none: it has none, as a new card's due: listed last). */
function sortValue(card: MinedCard, key: SortKey, scheduler: Scheduler | null, now: number): number | null {
  const review = card.review as ReviewState | null | undefined;
  const studied = !!review && review.state !== 0;
  switch (key) {
    case "modified": {
      const reviewed = review?.lastReviewAt ? Date.parse(review.lastReviewAt) / 1000 : 0;
      return Math.max(card.created_at, card.modified_at ?? 0, reviewed);
    }
    case "position":
      return card.created_at;
    case "reviews":
      return card.history?.length ?? review?.reps ?? 0;
    case "due":
      return studied ? Date.parse(review!.dueAt) : null;
    case "difficulty":
      return studied ? review!.difficulty : null;
    case "stability":
      return studied ? review!.stability : null;
    case "retrievability": {
      if (!studied || !review!.lastReviewAt || !scheduler) return null;
      const elapsed = Math.max(0, (now - Date.parse(review!.lastReviewAt)) / DAY);
      try {
        const model = scheduler.model as unknown as {
          forgettingCurve: (memory: { stability: number; stabilityFast: number; difficulty: number }, days: number) => number;
        };
        return model.forgettingCurve(
          { stability: review!.stability, stabilityFast: review!.stabilityFast, difficulty: review!.difficulty },
          elapsed,
        );
      } catch {
        return null;
      }
    }
  }
}

/** Anki's sort-order icon: lines getting shorter, an arrow beside them
 * pointing the way the list runs. */
function OrderIcon({ descending }: { descending: boolean }) {
  return (
    <svg viewBox="0 0 24 24" className="browse-order-icon" aria-hidden="true">
      <path d="M4 6h9M4 12h7M4 18h5" />
      <g style={{ transform: descending ? "none" : "rotate(180deg)", transformOrigin: "18px 12px", transition: "transform 0.25s ease" }}>
        <path d="M18 5v14M14.5 15.5 18 19l3.5-3.5" />
      </g>
    </svg>
  );
}

function Thumb({ name }: { name?: string | null }) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    setUrl(null);
    if (name) loadMedia(name).then((value) => alive && setUrl(value)).catch(() => {});
    return () => {
      alive = false;
    };
  }, [name]);
  if (!name) return null;
  return <span className="browse-thumb">{url && <img src={url} alt="" />}</span>;
}

export default function CardBrowse({
  title,
  cards,
  toView,
  onEdit,
  onClose,
}: {
  title: string;
  cards: MinedCard[];
  toView: (card: MinedCard) => StudyCardView;
  onEdit: (card: MinedCard) => void;
  onClose: () => void;
}) {
  const [sort, setSort] = useState<SortKey>(() => (localStorage.getItem("browse.sort") as SortKey) || "position");
  const [descending, setDescending] = useState(() => localStorage.getItem("browse.descending") === "1");
  useEffect(() => {
    localStorage.setItem("browse.sort", sort);
    localStorage.setItem("browse.descending", descending ? "1" : "0");
  }, [sort, descending]);

  // Retrievability needs FSRS's forgetting curve.
  const [scheduler, setScheduler] = useState<Scheduler | null>(null);
  useEffect(() => {
    let alive = true;
    DefaultScheduler()
      .then((created) => alive && setScheduler(created))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, []);

  const sorted = useMemo(() => {
    const now = Date.now();
    const rows = cards.map((card) => ({ card, value: sortValue(card, sort, scheduler, now) }));
    rows.sort((a, b) => {
      // Cards with no value (new cards' due…) last, either way.
      if (a.value === null || b.value === null) {
        if (a.value === b.value) return a.card.created_at - b.card.created_at;
        return a.value === null ? 1 : -1;
      }
      const order = a.value - b.value || a.card.created_at - b.card.created_at || a.card.id.localeCompare(b.card.id);
      return descending ? -order : order;
    });
    return rows.map((row) => row.card);
  }, [cards, sort, descending, scheduler]);

  const [viewing, setViewing] = useState<string | null>(null);

  return (
    <div className="study-screen card-browse">
      <header className="study-head">
        <button className="study-back" onClick={onClose} aria-label="Back" data-swipe-back>
          ‹
        </button>
        <strong>{title}</strong>
        <span className="browse-count">{cards.length}</span>
      </header>

      <div className="browse-tools">
        <button
          className="ghost browse-order"
          onClick={() => setDescending((value) => !value)}
          aria-label={descending ? "Descending: tap for ascending" : "Ascending: tap for descending"}
          title={descending ? "Descending" : "Ascending"}
        >
          <OrderIcon descending={descending} />
        </button>
        <GlassSelect
          className="browse-sort"
          value={sort}
          aria-label="Sort by"
          onChange={(event) => setSort(event.target.value as SortKey)}
        >
          {SORTS.map((option) => (
            <option key={option.key} value={option.key}>
              {option.label}
            </option>
          ))}
        </GlassSelect>
      </div>

      <div className="browse-list">
        {sorted.length === 0 && (
          <div className="empty empty-list">
            <div className="empty-mark">▢</div>
            <h3>No cards</h3>
          </div>
        )}
        {sorted.map((card) => {
          const view = toView(card);
          const back = view.meaning || view.back || view.translation || (card.word ? null : view.sentence);
          return (
            <button key={card.id} className="browse-row" onClick={() => setViewing(card.id)}>
              <span className="browse-row-text">
                <strong lang="ja">{view.front}</strong>
                {back && <span>{back}</span>}
              </span>
              <Thumb name={card.image} />
            </button>
          );
        })}
      </div>

      {viewing && sorted.some((card) => card.id === viewing) && (
        <CardViewer
          cards={sorted}
          id={viewing}
          toView={toView}
          onMove={setViewing}
          onEdit={onEdit}
          onClose={() => setViewing(null)}
        />
      )}
    </div>
  );
}

/** One card at a time, in the list's order. */
function CardViewer({
  cards,
  id,
  toView,
  onMove,
  onEdit,
  onClose,
}: {
  cards: MinedCard[];
  id: string;
  toView: (card: MinedCard) => StudyCardView;
  onMove: (id: string) => void;
  onEdit: (card: MinedCard) => void;
  onClose: () => void;
}) {
  const index = cards.findIndex((card) => card.id === id);
  const card = cards[index];
  const view = useMemo(() => toView(card), [card, toView]);
  const [revealed, setRevealed] = useState(false);
  const sound = useCardSound();

  const show = () => {
    setRevealed(true);
    void sound.play(view);
  };
  const hide = () => {
    sound.stop();
    setRevealed(false);
  };
  /** ◀ / ▶: the back first; shown already, the card before or after. */
  const step = (by: -1 | 1) => {
    if (!revealed) return show();
    const next = cards[index + by];
    if (!next) return;
    sound.stop();
    setRevealed(false);
    onMove(next.id);
  };

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.target instanceof HTMLElement && event.target.closest("input, textarea, select, [contenteditable]")) return;
      if (event.key === "ArrowLeft") step(-1);
      else if (event.key === "ArrowRight") step(1);
      else if (event.code === "Space") {
        event.preventDefault();
        if (revealed) hide();
        else show();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  return (
    <div className="study-screen card-viewer">
      <header className="study-head">
        <button className="study-back" onClick={onClose} aria-label="Back" data-swipe-back>
          ‹
        </button>
        <strong className="viewer-title">
          {index + 1} / {cards.length}
        </strong>
        <div className="study-head-actions">
          <button className="link study-head-link" onClick={() => onEdit(card)}>
            Edit
          </button>
          <button
            className="viewer-play"
            onClick={() => (revealed ? hide() : show())}
            aria-label={revealed ? "Hide the back" : "Show the back"}
          >
            {revealed ? (
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <rect x="6.5" y="6.5" width="11" height="11" rx="2" />
              </svg>
            ) : (
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d="M8 5.5v13l10.5-6.5L8 5.5Z" />
              </svg>
            )}
          </button>
        </div>
      </header>

      <div className="study-stage" onClick={() => !revealed && show()}>
        <CardFace view={view} revealed={revealed} />
      </div>

      <footer className="viewer-foot">
        <button
          className="viewer-step"
          onClick={() => step(-1)}
          disabled={revealed && index === 0}
          aria-label={revealed ? "Previous card" : "Show the back"}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M16 5.5v13L5.5 12 16 5.5Z" />
          </svg>
        </button>
        <button
          className="viewer-step"
          onClick={() => step(1)}
          disabled={revealed && index === cards.length - 1}
          aria-label={revealed ? "Next card" : "Show the back"}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M8 5.5v13L18.5 12 8 5.5Z" />
          </svg>
        </button>
      </footer>
    </div>
  );
}
