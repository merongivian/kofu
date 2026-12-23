import type { CatalogEntry } from "./types";
import GlassSelect from "./GlassSelect";

/** Base URL of the built-in anime catalog (its own, simpler filter bar). */
export const ANIME_CATALOG = "kotoba://anime";

/** Which list: one tap each. */
export const ANIME_VIEWS = ["Trending", "Popular", "Top rated", "Airing", "Season", "Seeds"] as const;
export type AnimeView = (typeof ANIME_VIEWS)[number];

/** What kind of title: combines with every list. */
export const ANIME_TYPES = ["All", "Series", "Movies"] as const;
export type AnimeType = (typeof ANIME_TYPES)[number];

/** Everything the bar decides, kept together. */
export type AnimeChoice = {
  view: AnimeView;
  type: AnimeType;
  genre: string | null;
  /** Under Season: which one (default: the current season). */
  season?: string;
  /** Under Airing: a weekday, or every day. */
  day?: string;
};

export const DEFAULT_ANIME_CHOICE: AnimeChoice = { view: "Trending", type: "All", genre: null };

const DAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/** Today in Japan, as one of DAYS (episodes air on Japanese time). */
function japanToday(): string {
  const day = new Date(Date.now() + 9 * 3600 * 1000).getUTCDay(); // 0 = Sunday
  return DAYS[(day + 6) % 7];
}

/** Movies don't air week by week. */
function allowed(view: AnimeView, type: AnimeType): boolean {
  return !(view === "Airing" && type === "Movies");
}

/** The catalog request for a choice: sort label and extras. */
export function animeQuery(choice: AnimeChoice, entry: CatalogEntry): { sort: string | null; filters: Record<string, string> } {
  const seasons = entry.filters.find((menu) => menu.name === "season")?.options ?? [];
  const filters: Record<string, string> = {};
  if (choice.type !== "All") filters.format = choice.type;
  let sort: string | null = null;
  switch (choice.view) {
    case "Trending":
      break;
    case "Popular":
      sort = "Popular";
      break;
    case "Top rated":
      sort = "Top rated";
      break;
    case "Airing":
      sort = "Popular";
      filters.status = "Airing now";
      if (choice.day) filters.day = choice.day;
      break;
    case "Season":
      sort = "Popular";
      filters.season = choice.season ?? seasons[0] ?? "";
      break;
    case "Seeds":
      // The 20 trending titles, sorted by what your stream add-ons have.
      sort = "Seeds";
      break;
  }
  return { sort, filters };
}

type Props = {
  entry: CatalogEntry;
  choice: AnimeChoice;
  onChange: (choice: AnimeChoice) => void;
};

/** Type switch and genre menu; the lists as chips; under Airing the days
 * of the week, under Season the season menu. */
export default function AnimeFilters({ entry, choice, onChange }: Props) {
  const seasons = entry.filters.find((menu) => menu.name === "season")?.options ?? [];
  const today = japanToday();

  const pickType = (type: AnimeType) => {
    // Movies while on Airing: show popular movies instead.
    const view = allowed(choice.view, type) ? choice.view : "Popular";
    onChange({ ...choice, type, view, day: view === "Airing" ? choice.day : undefined });
  };

  return (
    <div className="anime-filters">
      <div className="anime-filters-row">
        <div className="segmented" role="radiogroup" aria-label="Type">
          {ANIME_TYPES.map((type) => (
            <button
              key={type}
              role="radio"
              aria-checked={choice.type === type}
              className={choice.type === type ? "on" : ""}
              onClick={() => pickType(type)}
            >
              {type}
            </button>
          ))}
        </div>
        <span className="player-spacer" />
        <GlassSelect
          className="filter-select"
          value={choice.genre ?? ""}
          onChange={(event) => onChange({ ...choice, genre: event.target.value || null })}
          aria-label="Genre"
        >
          <option value="">All genres</option>
          {entry.genres.map((option) => (
            <option key={option} value={option}>
              {option}
            </option>
          ))}
        </GlassSelect>
      </div>

      <div className="chip-row" role="tablist" aria-label="List">
        {ANIME_VIEWS.map((view) => {
          const disabled = !allowed(view, choice.type);
          return (
            <button
              key={view}
              role="tab"
              aria-selected={choice.view === view}
              disabled={disabled}
              title={disabled ? "Movies don't air weekly" : undefined}
              className={`view-chip${choice.view === view ? " on" : ""}`}
              onClick={() => onChange({ ...choice, view, day: undefined, season: undefined })}
            >
              {view}
            </button>
          );
        })}
      </div>

      {choice.view === "Airing" && (
        <div className="chip-row sub" role="tablist" aria-label="Airs on">
          <button
            role="tab"
            aria-selected={!choice.day}
            className={`day-chip${!choice.day ? " on" : ""}`}
            onClick={() => onChange({ ...choice, day: undefined })}
          >
            Every day
          </button>
          {DAYS.map((day) => (
            <button
              key={day}
              role="tab"
              aria-selected={choice.day === day}
              className={`day-chip${choice.day === day ? " on" : ""}`}
              onClick={() => onChange({ ...choice, day })}
              title={day === today ? `${day} (today in Japan)` : day}
            >
              {day === today ? "Today" : day.slice(0, 3)}
            </button>
          ))}
        </div>
      )}

      {choice.view === "Season" && seasons.length > 0 && (
        <div className="chip-row sub">
          <GlassSelect
            className="filter-select"
            value={choice.season ?? seasons[0]}
            onChange={(event) => onChange({ ...choice, season: event.target.value })}
            aria-label="Season"
          >
            {seasons.map((option, index) => (
              <option key={option} value={option}>
                {index === 0 ? `${option} (now)` : option}
              </option>
            ))}
          </GlassSelect>
        </div>
      )}
    </div>
  );
}
