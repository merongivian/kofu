import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { confirm } from "@tauri-apps/plugin-dialog";
import { Glossary, KanjiList, PitchView, type Coverage, type WordDetails } from "./dictionary";
import type { ShowRef } from "./overlay/types";
import { loadMedia } from "./miningMedia";
import { StudyDeck, deckCounts, type StudyCardView } from "./StudyMode";
import GlassSelect from "./GlassSelect";
import CardEditor, { type DeckChoice } from "./CardEditor";
import CardBrowse from "./CardBrowse";
import MiningSettings from "./MiningSettings";
import { rebookSoon, syncReviewNotifications } from "./reviewNotifications";
import { syncCards } from "./cardSync";
import { createdTimes, markCreated, markOpenedByHand, markStudied, planDecks, type PlanDeck } from "./deckPlan";

export type MinedCard = {
  id: string;
  created_at: number;
  text: string;
  ass_text: string;
  source_title?: string | null;
  media_title?: string | null;
  start?: number | null;
  end?: number | null;
  time_pos: number;
  image?: string | null;
  audio?: string | null;
  note: string;
  word?: string | null;
  reading?: string | null;
  definition?: string | null;
  dictionary?: string | null;
  details?: WordDetails | null;
  word_start?: number | null;
  word_length?: number | null;
  translation?: string | null;
  show?: ShowRef | null;
  /** The word said by a native speaker (a media file). */
  word_audio?: string | null;
  /** Spaced-repetition schedule set by the study screen (see StudyMode.tsx). */
  review?: unknown;
  /** Every answer given while studying (Browse sorts by how many). */
  history?: { at: number; rating: number }[];
  /** Unix seconds of the last Add / Edit save. */
  modified_at?: number | null;
};

/** A mined card as the study screen shows it: short dictionary info only. */
function studyView(card: MinedCard): StudyCardView {
  return {
    id: card.id,
    front: card.word ?? card.text,
    hint: card.word ? (card.reading ?? null) : null,
    say: card.word,
    audio: card.audio,
    image: card.image,
    sentence: card.word ? card.text : null,
    translation: card.translation,
    // The card's own (edited) meaning, else the dictionary's first.
    meaning: card.definition ?? card.details?.definitions[0]?.text ?? null,
    review: card.review,
  };
}

/** A card's show, season and episode: recorded on newer cards, else read
 * from its title ("Show - S01E02 - Title.mkv", "Show S02E01 Title"). */
function showOf(card: MinedCard): ShowRef {
  if (card.show?.title) return card.show;
  const raw = card.source_title ?? card.media_title ?? "";
  const name = raw
    .replace(/\.(mkv|mp4|avi|webm|m4v|ts)$/i, "")
    .replace(/^\s*(\[[^\]]*\]\s*)+/, "")
    .replace(/[._]+/g, " ");
  const match = name.match(/^(.*?)[\s-]*\bS(\d{1,2})\s?E(\d{1,3})\b[\s-]*(.*)$/i);
  const tidy = (text: string) => text.replace(/\s+/g, " ").replace(/^[\s-]+|[\s-]+$/g, "");
  if (match) {
    return {
      title: tidy(match[1]) || "Unknown",
      season: Number(match[2]),
      episode: Number(match[3]),
      episode_title: tidy(match[4]) || null,
    };
  }
  return { title: tidy(name) || "Unknown", movie: true };
}

type EpisodeGroup = {
  key: string;
  episode: number | null;
  title: string | null;
  cards: MinedCard[];
  /** A deck made by hand inside the show (Add Deck there). */
  custom?: boolean;
};
type SeasonGroup = { season: number | null; episodes: EpisodeGroup[] };
type ShowGroup = {
  title: string;
  movie: boolean;
  latest: number;
  count: number;
  seasons: SeasonGroup[];
  cards: MinedCard[];
  /** Made by hand (Add Deck): one deck, its cards added by hand. */
  custom?: boolean;
};

/** Decks made by hand are kept by name, a deck inside a show or season
 * named as Anki names them: "tricot::My deck", "Show::Season 2::My deck". */
const DECK_SEPARATOR = "::";
function deckPath(show: string, season: number | null, name: string): string {
  return [show, ...(season != null ? [`Season ${season}`] : []), name].join(DECK_SEPARATOR);
}
function parseDeckPath(path: string): { show: string; season: number | null; name: string | null } {
  const parts = path.split(DECK_SEPARATOR);
  if (parts.length === 1) return { show: path, season: null, name: null };
  const season = parts.length > 2 ? Number(/^Season (\d+)$/.exec(parts[1])?.[1] ?? NaN) : NaN;
  return {
    show: parts[0],
    season: Number.isNaN(season) ? null : season,
    name: parts.slice(Number.isNaN(season) ? 1 : 2).join(DECK_SEPARATOR),
  };
}

/** A card mined from a song. Older versions didn't mark them: those read
 * "Artist · Song" as their source and have a time in the song, but no
 * episode number (no video episode is like that). */
const isSongCard = (card: MinedCard) => {
  const show = card.show;
  if (!show) return false;
  if (show.song) return true;
  return (
    !show.movie &&
    show.season == null &&
    show.episode == null &&
    !!show.episode_title &&
    card.start != null &&
    !!card.source_title?.endsWith(` · ${show.episode_title}`)
  );
};

/** Cards by show → season → episode (movies: just the title), newest show
 * first; then the decks made by hand that have no cards yet. */
export function groupCards(cards: MinedCard[], customDecks: string[] = []): ShowGroup[] {
  const shows = new Map<string, ShowGroup>();
  for (const card of cards) {
    const show = showOf(card);
    const movie = Boolean(show.movie) && show.episode == null;
    const key = `${show.title.toLowerCase()}|${movie}`;
    let group = shows.get(key);
    if (!group) {
      group = { title: show.title, movie, latest: 0, count: 0, seasons: [], cards: [] };
      shows.set(key, group);
    }
    // A deck made by hand on its own (one inside a show marks its episode).
    if (show.custom && movie) group.custom = true;
    group.latest = Math.max(group.latest, card.created_at);
    group.count += 1;
    if (movie) {
      group.cards.push(card);
      continue;
    }
    const seasonNo = show.season ?? null;
    let season = group.seasons.find((s) => s.season === seasonNo);
    if (!season) {
      season = { season: seasonNo, episodes: [] };
      group.seasons.push(season);
    }
    // By episode number; manga chapters (no number) by their name.
    const episodeKey = show.episode != null ? `${show.episode}` : show.episode_title ? `t:${show.episode_title}` : "?";
    let episode = season.episodes.find((e) => e.key === episodeKey);
    if (!episode) {
      episode = { key: episodeKey, episode: show.episode ?? null, title: show.episode_title ?? null, cards: [] };
      season.episodes.push(episode);
    }
    episode.title ??= show.episode_title ?? null;
    if (show.custom) episode.custom = true;
    episode.cards.push(card);
  }
  const byNumber = (a: number | null, b: number | null) => (a ?? 1e9) - (b ?? 1e9);
  const inEpisode = (a: MinedCard, b: MinedCard) =>
    (a.start ?? a.time_pos) - (b.start ?? b.time_pos) || a.created_at - b.created_at;
  for (const group of shows.values()) {
    group.cards.sort(inEpisode);
    group.seasons.sort((a, b) => byNumber(a.season, b.season));
    for (const season of group.seasons) {
      season.episodes.sort(
        (a, b) => byNumber(a.episode, b.episode) || (a.title ?? "").localeCompare(b.title ?? "", undefined, { numeric: true }),
      );
      for (const episode of season.episodes) episode.cards.sort(inEpisode);
    }
  }
  for (const path of customDecks) {
    const { show, season: seasonNo, name } = parseDeckPath(path);
    if (name === null) {
      const key = `${show.toLowerCase()}|true`;
      const group = shows.get(key);
      if (group) group.custom = true;
      else shows.set(key, { title: show, movie: true, latest: 0, count: 0, seasons: [], cards: [], custom: true });
      continue;
    }
    // A deck inside a show (or season): with its cards, or empty.
    const key = `${show.toLowerCase()}|false`;
    let group = shows.get(key);
    if (!group) {
      group = { title: show, movie: false, latest: 0, count: 0, seasons: [], cards: [] };
      shows.set(key, group);
    }
    let season = group.seasons.find((s) => s.season === seasonNo);
    if (!season) {
      season = { season: seasonNo, episodes: [] };
      group.seasons.push(season);
      group.seasons.sort((a, b) => byNumber(a.season, b.season));
    }
    const episode = season.episodes.find((e) => e.episode == null && (e.title ?? "").toLowerCase() === name.toLowerCase());
    if (episode) episode.custom = true;
    else {
      season.episodes.push({ key: `t:${name}`, episode: null, title: name, cards: [], custom: true });
      season.episodes.sort(
        (a, b) => byNumber(a.episode, b.episode) || (a.title ?? "").localeCompare(b.title ?? "", undefined, { numeric: true }),
      );
    }
  }
  return [...shows.values()].sort((a, b) => b.latest - a.latest);
}

/** The show a deck's new cards carry: the deck's own cards' (so they group
 * with them), or else `empty` (a hand-made deck's, by default on its own). */
function deckShow(cards: MinedCard[], title: string, empty?: ShowRef): ShowRef {
  return cards[0] ? showOf(cards[0]) : (empty ?? { title, movie: true, custom: true });
}

/** Every deck a card can go in (as the Add screen lists them): films,
 * manga volumes and hand-made decks, and each episode or chapter. */
function deckChoices(groups: ShowGroup[]): DeckChoice[] {
  const choices: DeckChoice[] = [];
  for (const group of groups) {
    if (group.movie) {
      choices.push({ key: showKey(group), label: group.title, show: deckShow(group.cards, group.title) });
      continue;
    }
    const many = group.seasons.length > 1;
    for (const season of group.seasons) {
      for (const episode of season.episodes) {
        choices.push({
          key: `${showKey(group)}#${season.season ?? ""}#${episode.key}`,
          label: `${group.title}${many ? ` · Season ${season.season ?? "?"}` : ""} · ${episodeLabel(season.season, episode)}`,
          show: deckShow(episode.cards, group.title, {
            title: group.title,
            season: season.season,
            episode_title: episode.title,
            movie: false,
            custom: true,
          }),
        });
      }
    }
  }
  return choices.sort((a, b) => a.label.localeCompare(b.label, undefined, { numeric: true, sensitivity: "base" }));
}

/** Every deck that's studied (a film, a hand-made deck, an episode or a
 * chapter), for the study order (`deckPlan.ts`). */
export function planLeaves(groups: ShowGroup[]): PlanDeck[] {
  const made = createdTimes();
  const firstCard = (cards: MinedCard[]) =>
    cards.length ? Math.min(...cards.map((card) => card.created_at)) * 1000 : 0;
  const leaves: PlanDeck[] = [];
  for (const group of groups) {
    if (group.movie) {
      leaves.push({
        key: showKey(group),
        own: !!group.custom,
        kind: group.custom ? "custom" : deckKind(group),
        created: made[group.title.toLowerCase()] ?? firstCard(group.cards),
        cards: group.cards,
      });
      continue;
    }
    for (const season of group.seasons) {
      for (const episode of season.episodes) {
        const path = episode.title ? deckPath(group.title, season.season, episode.title).toLowerCase() : "";
        leaves.push({
          key: `${showKey(group)}#${season.season ?? ""}#${episode.key}`,
          own: !!episode.custom,
          kind: episode.custom ? "custom" : deckKind(group),
          created: made[path] ?? firstCard(episode.cards),
          cards: episode.cards,
        });
      }
    }
  }
  return leaves;
}

/** A deck's key in `deckChoices` from where the list is. */
function choiceKey(groups: ShowGroup[], path: ListPath): string {
  if (!path.episode) return path.show ?? "";
  const group = groups.find((g) => showKey(g) === path.show);
  const season =
    "season" in path ? path.season : group?.seasons.find((s) => s.episodes.some((e) => e.key === path.episode))?.season;
  return `${path.show}#${season ?? ""}#${path.episode}`;
}

/** The cards of the deck at `path` now (a film's or hand-made deck's, or an episode's). */
/** The notification tap last opened (kept across visits to Mining, so going
 * back there doesn't open the card again). */
let openedCardTap = 0;

/** Where a card's deck is in the list, and its title (as the study screen
 * shows it when the deck is opened by hand). */
function deckOfCard(groups: ShowGroup[], id: string): { title: string; path: ListPath } | null {
  for (const group of groups) {
    const show = showKey(group);
    if (group.movie) {
      if (group.cards.some((card) => card.id === id)) return { title: group.title, path: { show } };
      continue;
    }
    const manySeasons = group.seasons.length > 1;
    for (const season of group.seasons)
      for (const episode of season.episodes)
        if (episode.cards.some((card) => card.id === id))
          return {
            title: `${group.title} · ${episodeLabel(season.season, episode)}`,
            path: { show, ...(manySeasons ? { season: season.season } : {}), episode: episode.key },
          };
  }
  return null;
}

function cardsAt(groups: ShowGroup[], path: ListPath): MinedCard[] {
  const group = groups.find((g) => showKey(g) === path.show);
  if (!group) return [];
  if (!path.episode) return group.movie ? group.cards : [];
  const seasons = "season" in path ? group.seasons.filter((s) => s.season === path.season) : group.seasons;
  for (const season of seasons) {
    const episode = season.episodes.find((e) => e.key === path.episode);
    if (episode) return episode.cards;
  }
  return [];
}

const pad = (n: number) => String(n).padStart(2, "0");

/** What kanji-learn will get for a card (see core study_card.rs). */
type StudyCard = {
  sentence: string;
  sentenceHiragana: string;
  translation: string | null;
  /** "。" or [text, hira | 0, dictionary index, "w" | "p", note indexes] */
  units: (string | [string, string | 0, number, "w" | "p", number[]])[];
  dictionary: [string, string, string][];
  notes: string[];
  entries: {
    kanji: string;
    word: string;
    reading: string;
    kanjiReading: string | null;
    compoundReading?: string;
    before: string;
    after: string;
  }[];
};

/** Preview of the kanji-learn card: hiragana sentence, tappable words, kanji. */
function StudyPreview({
  id,
  coverage,
  onError,
}: {
  id: string;
  coverage: Coverage | null;
  onError: (message: string | null) => void;
}) {
  const [study, setStudy] = useState<StudyCard | null>(null);

  useEffect(() => {
    let alive = true;
    invoke<StudyCard>("study_card", { id })
      .then((card) => alive && setStudy(card))
      .catch((err) => onError(String(err)));
    return () => {
      alive = false;
    };
  }, [id, onError]);

  if (!study) return <div className="study-preview muted">Building…</div>;
  return (
    <div className="study-preview">
      <p className="study-hiragana" lang="ja">
        {study.sentenceHiragana}
      </p>
      <div className="study-units" lang="ja">
        {study.units.map((unit, i) => {
          if (typeof unit === "string") {
            return (
              <span key={i} className="study-punct">
                {unit}
              </span>
            );
          }
          const [text, hira, entry, kind, notes] = unit;
          const gloss = entry >= 0 ? study.dictionary[entry] : null;
          const title = [
            gloss ? `${gloss[0]}${gloss[1] && gloss[1] !== gloss[0] ? ` 【${gloss[1]}】` : ""}` : null,
            gloss?.[2] || null,
            ...notes.map((n) => `· ${study.notes[n]}`),
          ]
            .filter(Boolean)
            .join("\n");
          return (
            <span key={i} className={`study-unit${kind === "p" ? " particle" : ""}`} title={title || undefined}>
              <small>{hira === 0 ? "\u00a0" : hira}</small>
              {text}
            </span>
          );
        })}
      </div>
      {study.translation && <p className="study-translation">{study.translation}</p>}
      {study.entries.length > 0 ? (
        <table className="study-entries">
          <thead>
            <tr>
              <th>Kanji</th>
              <th>Word</th>
              <th>Reading</th>
              <th>Kanji reading</th>
              <th>Compound</th>
            </tr>
          </thead>
          <tbody>
            {study.entries.map((entry) => (
              <tr key={entry.kanji} lang="ja">
                <td className="study-kanji">{entry.kanji}</td>
                <td>{entry.word}</td>
                <td>{entry.reading}</td>
                <td>{entry.kanjiReading ?? <span className="muted" title="Filled in by kanji-learn from its readings">—</span>}</td>
                <td>{entry.compoundReading ? `${entry.before}[${entry.kanji}]${entry.after} ${entry.compoundReading}` : "—"}</td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : (
        <p className="muted">No kanji to quiz (mine a word with kanji from the dictionary popup).</p>
      )}
      {coverage && !coverage.kanji && study.entries.some((entry) => !entry.kanjiReading) && (
        <p className="mined-missing">
          Kanji readings need a Kanji dictionary (e.g. KANJIDIC): add one in Settings → Dictionaries.
        </p>
      )}
      {coverage && !coverage.words && (
        <p className="mined-missing">
          Word meanings need a word dictionary (e.g. Jitendex, or JMdict in your language): add one in Settings →
          Dictionaries.
        </p>
      )}
    </div>
  );
}

type Props = {
  onError: (message: string | null) => void;
  /** While studying a deck (the app hides its top-left button: the study
   * screen's own ‹ is in that spot). */
  onBackChange?: (back: (() => void) | null) => void;
  /** A review notification was tapped: open its card. */
  openCard?: { id: string; n: number } | null;
};

function formatTime(seconds?: number | null): string {
  if (seconds == null) return "—";
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const s = Math.floor(seconds % 60);
  const mm = String(m).padStart(h ? 2 : 1, "0");
  return `${h ? `${h}:` : ""}${mm}:${String(s).padStart(2, "0")}`;
}

function useMedia(name?: string | null): string | null {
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

function CardRow({
  card,
  coverage,
  onSave,
  onDelete,
  onError,
}: {
  card: MinedCard;
  coverage: Coverage | null;
  onSave: (card: MinedCard, text: string, note: string) => Promise<void>;
  onDelete: (card: MinedCard) => void;
  onError: (message: string | null) => void;
}) {
  const [showStudy, setShowStudy] = useState(false);
  const image = useMedia(card.image);
  const [text, setText] = useState(card.text);
  const [note, setNote] = useState(card.note);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const [showAll, setShowAll] = useState(false);
  const details = card.details;
  const dirty = text !== card.text || note !== card.note;

  useEffect(() => {
    setText(card.text);
    setNote(card.note);
  }, [card.text, card.note]);

  async function playWordAudio() {
    if (!card.word_audio) return;
    const clip = new Audio(await loadMedia(card.word_audio));
    await clip.play().catch(() => {});
  }

  async function playAudio() {
    if (!card.audio) return;
    if (!audioRef.current) {
      audioRef.current = new Audio(await loadMedia(card.audio));
    }
    audioRef.current.currentTime = 0;
    await audioRef.current.play();
  }

  return (
    <article className="mined-card">
      {/* Song cards have no picture (the cover shows on the song's deck). */}
      {!card.show?.song && (
        <div className="mined-shot">
          {image ? <img src={image} alt="" /> : <span>{card.image ? "…" : "no image"}</span>}
        </div>
      )}
      <div className="mined-body">
        {card.word && (
          <div className="mined-word">
            <span className="mined-word-term" lang="ja">
              {card.word}
            </span>
            {card.reading && card.reading !== card.word && (
              <span className="mined-word-reading" lang="ja">
                {card.reading}
              </span>
            )}
            {details?.pitches.slice(0, 1).flatMap((pitch) =>
              pitch.positions.slice(0, 1).map((position) => (
                <PitchView key={position} reading={pitch.reading} position={position} />
              )),
            )}
            {details?.frequencies.slice(0, 3).map((frequency, i) => (
              <span key={i} className="term-chip freq" title={frequency.dictionary}>
                {frequency.dictionary.split(/[\s[(]/)[0]} {frequency.display}
              </span>
            ))}
            {details && details.reasons.length > 0 && (
              <span className="term-chip reason">« {details.reasons.join(" « ")}</span>
            )}
          </div>
        )}
        {card.word && coverage && (() => {
          const missing = [
            !coverage.frequency && !details?.frequencies.length ? "frequency (a Frequency dictionary)" : null,
            !coverage.kanji && /\p{sc=Han}/u.test(card.word) && !details?.kanji.length
              ? "kanji details (a Kanji dictionary)"
              : null,
          ].filter(Boolean);
          return missing.length ? (
            <span className="mined-missing">No {missing.join(" or ")}: add in Settings → Dictionaries.</span>
          ) : null;
        })()}

        {details && details.definitions.length > 0 ? (
          <div className="mined-defs">
            {(showAll ? details.definitions : details.definitions.slice(0, 1)).map((definition, i) => (
              <div key={i} className="term-def">
                <div className="term-def-head">
                  <span className="term-dict">{definition.dictionary}</span>
                </div>
                <Glossary glossary={definition.glossary} />
              </div>
            ))}
            {showAll && details.kanji.length > 0 && <KanjiList kanji={details.kanji} />}
            {(details.definitions.length > 1 || details.kanji.length > 0) && (
              <button className="link mined-more" onClick={() => setShowAll((v) => !v)}>
                {showAll
                  ? "Show less"
                  : `Show all (${details.definitions.length} definitions${
                      details.kanji.length ? `, ${new Set(details.kanji.map((k) => k.character)).size} kanji` : ""
                    })`}
              </button>
            )}
          </div>
        ) : (
          card.definition && (
            <span className="mined-word-def" title={card.dictionary ?? undefined}>
              {card.definition}
            </span>
          )
        )}
        <textarea
          className="mined-text"
          lang="ja"
          value={text}
          rows={2}
          onChange={(event) => setText(event.target.value)}
        />
        <input
          className="mined-note"
          value={note}
          placeholder="Note — target word, meaning…"
          onChange={(event) => setNote(event.target.value)}
        />
        <div className="mined-foot">
          <span className="muted" title={card.media_title ?? undefined}>
            {card.source_title ?? card.media_title ?? "Unknown source"}
            {/* A time in the video (manga cards have none). */}
            {card.start != null && ` · ${formatTime(card.start)}${card.end != null ? `–${formatTime(card.end)}` : ""}`}
          </span>
          <div className="mined-actions">
            <button className={`ghost${showStudy ? " on" : ""}`} onClick={() => setShowStudy((v) => !v)}>
              Study card
            </button>
            {card.word_audio && (
              <button className="ghost" onClick={playWordAudio} title="The word, said by a native speaker">
                ▶ Word
              </button>
            )}
            {card.audio && (
              <button className="ghost" onClick={playAudio}>
                ▶ Audio
              </button>
            )}
            {dirty && (
              <button className="play" onClick={() => onSave(card, text, note)}>
                Save
              </button>
            )}
            <button className="ghost danger" onClick={() => onDelete(card)}>
              Delete
            </button>
          </div>
        </div>
        {showStudy && <StudyPreview id={card.id} coverage={coverage} onError={onError} />}
      </div>
    </article>
  );
}

/** Where the card list is: a show (or manga, or film), a season in it,
 * an episode (or chapter): deeper levels slide in, like a deck tree. */
type ListPath = { show?: string; season?: number | null; episode?: string };

const showKey = (group: ShowGroup) => `${group.title}|${group.movie}`;
const episodeLabel = (season: number | null, episode: EpisodeGroup) =>
  episode.episode != null
    ? `${season != null ? `S${pad(season)}` : ""}E${pad(episode.episode)}${episode.title ? ` · ${episode.title}` : ""}`
    : episode.title ?? "Episode ?";
/** Every card of a show, in order (episode by episode; a film's own). */
const cardsOf = (group: ShowGroup) =>
  group.movie ? group.cards : group.seasons.flatMap((season) => season.episodes.flatMap((episode) => episode.cards));
/** A group's picture: the deck's own when its cards have one (a song's
 * artist photo for the artist, its cover for the song: `level`), else the
 * picture of its card added last (that has one). */
const latestPicture = (cards: MinedCard[], level: "show" | "episode" = "show") => {
  const pictureOf = (card: MinedCard) =>
    (level === "show" ? card.show?.picture : card.show?.episode_picture) ?? card.image ?? null;
  const latest = cards
    .filter(pictureOf)
    .reduce<MinedCard | null>((last, card) => (!last || card.created_at > last.created_at ? card : last), null);
  return latest ? pictureOf(latest) : null;
};
/** What a deck with no picture shows instead: its first card's front
 * (none: "Empty"). */
const firstFront = (cards: MinedCard[]) => {
  const card = cards.find((c) => (c.word ?? c.text).trim());
  return card ? (card.word ?? card.text).trim() : null;
};
/** A manga's cards: no video time and no audio (songs aren't manga). */
const isManga = (group: ShowGroup) =>
  !group.custom &&
  !isCustomGroup(group) &&
  cardsOf(group).every((card) => card.start == null && !card.audio && !isSongCard(card) && !card.show?.visual_novel);
/** A group of decks made by hand (all its decks are). */
const isCustomGroup = (group: ShowGroup) =>
  !group.movie && group.seasons.every((s) => s.episodes.every((e) => e.custom));
/** A visual novel's deck: cards mined while playing it. */
const isVisualNovel = (group: ShowGroup) => cardsOf(group).some((card) => card.show?.visual_novel);
/** An artist's deck: cards mined from songs (Now Playing's lyrics). */
const isMusic = (group: ShowGroup) => cardsOf(group).some(isSongCard);
/** Which filter a deck falls under. */
const deckKind = (group: ShowGroup) =>
  group.custom || isCustomGroup(group) ? "custom" : isMusic(group) ? "music" : isVisualNovel(group) ? "visual-novels" : isManga(group) ? "manga" : "video";

/** "My decks": a group's decks made by hand: all of it when it's one (or
 * a group of them), else the show with only those inside it; none: []. */
const ownDecks = (group: ShowGroup): ShowGroup[] => {
  if (group.custom || isCustomGroup(group)) return [group];
  if (group.movie) return [];
  const seasons = group.seasons
    .map((season) => ({ ...season, episodes: season.episodes.filter((e) => e.custom) }))
    .filter((season) => season.episodes.length > 0);
  if (!seasons.length) return [];
  const cards = seasons.flatMap((season) => season.episodes.flatMap((e) => e.cards));
  return [{ ...group, seasons, count: cards.length }];
};

/** What a deck list row says it is: where its cards are from (Music,
 * Series, Film, Manga, Visual novel); made by hand, "Deck", or "Group" when
 * it holds decks. */
const groupLabel = (group: ShowGroup) =>
  group.custom
    ? "Deck"
    : isCustomGroup(group)
      ? "Group"
      : group.movie
        ? "Film"
        : isMusic(group)
          ? "Music"
          : isVisualNovel(group)
            ? "Visual novel"
            : isManga(group)
              ? "Manga"
              : "Series";
/** A season's or episode's: as its show's, or "Deck" for one made by hand. */
const innerLabel = (group: ShowGroup, episode?: EpisodeGroup) =>
  episode?.custom ? "Deck" : isCustomGroup(group) ? "Group" : group.movie ? "Film" : groupLabel(group);

/**
 * The cards as a list to drill into: shows, manga and films; then seasons
 * (when there are several); then episodes or chapters; then the cards.
 * Each level slides in over the last, with a back button and the path.
 */
function CardBrowser({
  groups: all,
  row,
  customDecks,
  onDecksChange,
  onChanged,
  onError,
  onBackChange,
  openCard,
}: {
  groups: ShowGroup[];
  row: (card: MinedCard) => React.ReactNode;
  /** The decks made by hand, by name. */
  customDecks: string[];
  onDecksChange: (names: string[]) => Promise<void>;
  onBackChange?: (back: (() => void) | null) => void;
  /** A deck was renamed or deleted: the cards again. */
  onChanged: () => Promise<void>;
  onError: (message: string) => void;
  /** A review notification was tapped: study its card's deck, that card
   * first (`n` tells two taps on the same card apart). */
  openCard?: { id: string; n: number } | null;
}) {
  const [path, setPath] = useState<ListPath>({});
  /** The deck row swiped open (its actions showing): one at a time. */
  const [swiped, setSwiped] = useState<string | null>(null);
  /** The deck being studied, full screen: where it is (its cards are read
   * from there, so added and edited cards show). */
  const [study, setStudy] = useState<{ title: string; path: ListPath; first?: string } | null>(null);
  useEffect(() => {
    if (!openCard || openCard.n === openedCardTap || all.length === 0) return;
    openedCardTap = openCard.n;
    const found = deckOfCard(all, openCard.id);
    if (!found) return;
    const parent: ListPath = found.path.episode ? { ...found.path, episode: undefined } : {};
    setPath(parent);
    setStudy({ ...found, first: openCard.id });
    setStudyRun((run) => run + 1);
  }, [openCard, all]);
  /** Study a deck's cards; `path` is where they are. */
  const startStudy = (_cards: MinedCard[], name: string, path: ListPath) => {
    // Opened by hand: the deck studied now (first in the list, and the
    // notifications').
    const key = choiceKey(all, path);
    const leaf = planLeaves(all).find((deck) => deck.key === key);
    markOpenedByHand(key, !!leaf?.own);
    void syncReviewNotifications();
    setStudy({ title: name, path });
  };
  const studyCards = useMemo(() => (study ? cardsAt(all, study.path) : []), [all, study]);
  /** Bumped to start the study screen again (a card added or moved). */
  const [studyRun, setStudyRun] = useState(0);
  /** The Add or Edit screen over it: the card edited (none: adding). */
  /** The card editor: the card edited (none: adding); `added` counts the
   * cards added since it opened, each Save starting an empty form again. */
  const [editor, setEditor] = useState<{ card?: MinedCard; added?: number } | null>(null);
  /** Browse: the deck's cards as a list, over the study screen. */
  const [browsing, setBrowsing] = useState(false);
  const choices = useMemo(() => deckChoices(all), [all]);
  /** The Add Deck dialog is open. */
  const [addingDeck, setAddingDeck] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);

  /** Rename a deck: its cards' show (`field`: the show's name, or the
   * episode's or chapter's). */
  const rename = async (cards: MinedCard[], field: "title" | "episode_title", name: string) => {
    try {
      // (An older song card gets its mark, so it stays one under the new name.)
      await invoke("set_mined_shows", {
        changes: cards.map((card) => [card.id, { ...showOf(card), ...(isSongCard(card) ? { song: true } : {}), [field]: name }]),
      });
      await onChanged();
    } catch (err) {
      onError(String(err));
    }
  };
  const removeDeck = async (cards: MinedCard[], customPath?: string) => {
    try {
      if (cards.length) await invoke("delete_mined_cards", { ids: cards.map((card) => card.id) });
      if (customPath) await onDecksChange(customDecks.filter((name) => name.toLowerCase() !== customPath.toLowerCase()));
      await onChanged();
    } catch (err) {
      onError(String(err));
    }
  };
  /** A hand-made deck renamed: its cards, and its name in the list (`from`
   * and `to` its paths there; `field`, `name` what its cards change). */
  const renameCustom = async (
    cards: MinedCard[],
    from: string,
    to: string,
    field: "title" | "episode_title",
    name: string,
  ) => {
    try {
      await onDecksChange(customDecks.map((path) => (path.toLowerCase() === from.toLowerCase() ? to : path)).concat(
        customDecks.some((path) => path.toLowerCase() === from.toLowerCase()) ? [] : [to],
      ));
    } catch (err) {
      onError(String(err));
    }
    if (cards.length) await rename(cards, field, name);
  };
  /** The hand-made decks inside show `title` (their paths). */
  const insideShow = (title: string) =>
    customDecks.filter((path) => path.toLowerCase().startsWith(`${title.toLowerCase()}${DECK_SEPARATOR}`));
  /** A show renamed or deleted: the hand-made decks inside it go along. */
  const moveInside = async (title: string, to: string | null) => {
    const inside = new Set(insideShow(title));
    if (!inside.size) return;
    await onDecksChange(
      customDecks.flatMap((path) =>
        inside.has(path) ? (to === null ? [] : [to + path.slice(title.length)]) : [path],
      ),
    );
  };
  /** A deck row's swipe actions. */
  const actions = (
    key: string,
    name: string,
    cards: MinedCard[],
    field: "title" | "episode_title" | null,
    /** A deck made by hand: its path in the deck list, and the path a new
     * name gives it. */
    custom?: { path: string; renamed: (name: string) => string },
  ) => ({
    open: swiped === key,
    onOpen: (open: boolean) => setSwiped(open ? key : null),
    name,
    count: cards.length,
    onRename:
      custom && field
        ? (newName: string) => renameCustom(cards, custom.path, custom.renamed(newName), field, newName)
        : field
          ? (newName: string) => rename(cards, field, newName)
          : undefined,
    onDelete: () => removeDeck(cards, custom?.path),
  });
  /** A show's row: as any deck's, its hand-made decks inside following it. */
  const showActions = (g: ShowGroup) => {
    const base = actions(
      `show|${showKey(g)}`,
      g.title,
      cardsOf(g),
      "title",
      g.custom ? { path: g.title, renamed: (name) => name } : undefined,
    );
    return {
      ...base,
      onRename: async (name: string) => {
        try {
          await moveInside(g.title, name);
        } catch (err) {
          onError(String(err));
        }
        await base.onRename?.(name);
      },
      onDelete: async () => {
        try {
          await moveInside(g.title, null);
        } catch (err) {
          onError(String(err));
        }
        await base.onDelete();
      },
    };
  };
  /** Which decks to list: all, from videos (series and films), or manga. */
  const [kind, setKind] = useState<"all" | "custom" | "video" | "manga" | "music" | "visual-novels">("all");
  // In study order (deckPlan.ts): the deck to study now first, so the top
  // one is the one to tap. A show goes where its first deck in that order
  // is; ties by name (numbers in order: "Vol. 2" before "Vol. 10").
  const rank = new Map(planDecks(planLeaves(all)).map((deck, index) => [deck.key, index]));
  const groupRank = (group: ShowGroup) =>
    Math.min(
      ...planLeaves([group]).map((deck) => rank.get(deck.key) ?? Infinity),
      Infinity,
    );
  const groups = (kind === "all" ? all : kind === "custom" ? all.flatMap(ownDecks) : all.filter((g) => deckKind(g) === kind))
    .slice()
    .sort(
      (a, b) =>
        (groupRank(a) === groupRank(b) ? 0 : groupRank(a) < groupRank(b) ? -1 : 1) ||
        a.title.localeCompare(b.title, undefined, { numeric: true, sensitivity: "base" }),
    );
  /** Which way the last move went (the new level slides in from there). */
  const [direction, setDirection] = useState<"in" | "out">("in");
  const go = (next: ListPath, way: "in" | "out") => {
    setDirection(way);
    setPath(next);
  };

  const group = path.show ? groups.find((g) => showKey(g) === path.show) : undefined;
  const manySeasons = !!group && group.seasons.length > 1;
  const season = group && "season" in path ? group.seasons.find((s) => s.season === path.season) : group && !manySeasons ? group.seasons[0] : undefined;
  const episode = season && path.episode ? season.episodes.find((e) => e.key === path.episode) : undefined;
  // A level whose cards are gone (deleted): up to what's left.
  useEffect(() => {
    if (path.show && !group) setPath({});
    else if (path.episode && !episode) setPath((p) => ({ show: p.show, ...("season" in p ? { season: p.season } : {}) }));
  }, [episode, group, path]);

  const up = () => {
    if (path.episode) go({ show: path.show, ...(manySeasons ? { season: path.season } : {}) }, "out");
    else if ("season" in path && manySeasons) go({ show: path.show }, "out");
    else go({}, "out");
  };
  /** Leave the study screen (the cards may have new schedules). */
  const closeStudy = () => {
    setStudy(null);
    setEditor(null);
    setBrowsing(false);
    void onChanged();
  };
  // Tell the app while the study screen is open: its ‹ is where the app's
  // top-left button is (iPhone), so that one hides. A deck's ‹ is lower
  // down, beside its name, so the button stays there.
  const backRef = useRef<() => void>(closeStudy);
  backRef.current = closeStudy;
  const studying = !!study;
  useEffect(() => {
    onBackChange?.(studying ? () => backRef.current() : null);
  }, [studying, onBackChange]);
  useEffect(() => () => onBackChange?.(null), [onBackChange]);

  // What this level lists.
  let level: React.ReactNode;
  // Each show, manga, season, episode or chapter is a deck (as in Anki).
  let title = kind === "custom" ? "My decks" : kind === "video" ? "Video decks" : kind === "manga" ? "Manga decks" : kind === "music" ? "Music decks" : kind === "visual-novels" ? "Visual novel decks" : "All decks";
  if (!group) {
    level = groups.map((g) => (
      <BrowserRow
        key={showKey(g)}
        title={g.title}
        detail={groupLabel(g)}
        {...(g.movie
          ? { counts: { ...deckCounts(g.cards), total: g.cards.length } }
          : { count: g.seasons.reduce((sum, s) => sum + s.episodes.length, 0) })}
        picture={latestPicture(cardsOf(g))}
        placeholder={firstFront(cardsOf(g))}
        onClick={() =>
          g.movie ? startStudy(g.cards, g.title, { show: showKey(g) }) : go({ show: showKey(g) }, "in")
        }
        actions={showActions(g)}
      />
    ));
  } else if (group.movie) {
    title = group.title;
    level = group.cards.map(row);
  } else if (!season) {
    title = group.title;
    level = group.seasons.map((s) => (
      <BrowserRow
        key={s.season ?? "?"}
        title={`Season ${s.season ?? "?"}`}
        detail={s.episodes.every((e) => e.custom) ? "Group" : innerLabel(group)}
        count={s.episodes.length}
        picture={latestPicture(s.episodes.flatMap((e) => e.cards))}
        placeholder={firstFront(s.episodes.flatMap((e) => e.cards))}
        onClick={() => go({ show: path.show, season: s.season }, "in")}
        actions={actions(`season|${s.season}`, `Season ${s.season ?? "?"}`, s.episodes.flatMap((e) => e.cards), null)}
      />
    ));
  } else if (!episode) {
    title = manySeasons ? `${group.title} · Season ${season.season ?? "?"}` : group.title;
    level = season.episodes.map((e) => (
      <BrowserRow
        key={e.key}
        title={episodeLabel(season.season, e)}
        detail={innerLabel(group, e)}
        counts={{ ...deckCounts(e.cards), total: e.cards.length }}
        picture={latestPicture(e.cards, "episode")}
        placeholder={firstFront(e.cards)}
        onClick={() =>
          startStudy(
            e.cards,
            `${group.title} · ${episodeLabel(season.season, e)}`,
            { show: path.show, ...(manySeasons ? { season: path.season } : {}), episode: e.key },
          )
        }
        actions={actions(
          `episode|${e.key}`,
          e.title ?? episodeLabel(season.season, e),
          e.cards,
          "episode_title",
          e.custom && e.title
            ? {
                path: deckPath(group.title, season.season, e.title),
                renamed: (name) => deckPath(group.title, season.season, name),
              }
            : undefined,
        )}
      />
    ));
  } else {
    title = `${group.title} · ${episodeLabel(season.season, episode)}`;
    level = episode.cards.map(row);
  }

  // Nothing at this level: say so (a filter with no decks too).
  if (Array.isArray(level) && level.length === 0) {
    const cardsLevel = !!group && (group.movie || !!episode);
    const what = { all: "", custom: "", video: "video ", manga: "manga ", music: "music ", "visual-novels": "visual novel " }[kind];
    level = (
      <div className="empty empty-list">
        <div className="empty-mark">{cardsLevel ? "▢" : "✎"}</div>
        <h3>{cardsLevel ? "No cards" : group ? "No decks" : `No ${what}decks`}</h3>
      </div>
    );
  }

  /** Add Deck: at the top, or inside a show or season (as a deck there). */
  const canAddDeck = !study && (!group || (!group.movie && !!season && !episode));
  const addDeck = async () => {
          // iOS's own alert with a text field; elsewhere the page's dialog.
          let name: string | null;
          try {
            name = await invoke<string | null>("text_prompt", {
              title: "Add Empty Deck",
              placeholder: "Deck name",
              initial: "",
              ok: "OK",
            });
          } catch {
            setAddingDeck(true);
            return;
          }
          const trimmed = typeof name === "string" ? name.trim() : "";
          if (!trimmed) return;
          if (trimmed.includes(DECK_SEPARATOR)) {
            onError(`A deck's name can't have “${DECK_SEPARATOR}” in it.`);
            return;
          }
          const taken = group && season
            ? season.episodes.some((e) => (e.title ?? "").toLowerCase() === trimmed.toLowerCase())
            : all.some((g) => g.title.toLowerCase() === trimmed.toLowerCase());
          if (taken) {
            onError(`There's already a deck named “${trimmed}”${group ? ` in ${group.title}` : ""}.`);
            return;
          }
          try {
            const path = group && season ? deckPath(group.title, season.season, trimmed) : trimmed;
            markCreated(path);
            await onDecksChange([...customDecks, path]);
          } catch (err) {
            onError(String(err));
          }
        };
  // iPhone: the ⚙ goes in the app's top bar.
  const [headerSlot, setHeaderSlot] = useState<HTMLElement | null>(null);
  useEffect(() => {
    const phone = window.matchMedia("(max-width: 760px)");
    const find = () => setHeaderSlot(phone.matches ? document.querySelector<HTMLElement>(".mobile-header-slot") : null);
    find();
    phone.addEventListener("change", find);
    return () => phone.removeEventListener("change", find);
  }, []);
  const settingsButton = (
    <button className="header-gear" onClick={() => setSettingsOpen(true)} aria-label="Settings" title="Settings">
      <svg viewBox="0 0 24 24" aria-hidden="true">
        <circle cx="12" cy="12" r="3.2" />
        <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
      </svg>
    </button>
  );
  const depth = (path.show ? 1 : 0) + ("season" in path ? 1 : 0) + (path.episode ? 1 : 0);
  return (
    <>
    <div className="card-browser">
      <div className="card-browser-head">
        {group && (
          <button className="card-browser-back" onClick={up} aria-label="Back" data-swipe-back>
            ‹
          </button>
        )}
        <strong>{title}</strong>
        {!group && (
          <GlassSelect
            className="card-browser-kind"
            value={kind}
            onChange={(event) => setKind(event.target.value as typeof kind)}
            aria-label="Which decks"
          >
            <option value="all">All decks</option>
            <option value="custom">My decks</option>
            <option value="video">Video</option>
            <option value="manga">Manga</option>
            <option value="music">Music</option>
            <option value="visual-novels">Visual Novels</option>
          </GlassSelect>
        )}
        {!group && !headerSlot && settingsButton}
      </div>
      <div key={`${depth}|${path.show ?? ""}|${path.season ?? ""}|${path.episode ?? ""}`} className={`card-browser-level slide-${direction}`}>
        {level}
      </div>
    </div>

    {/* Add Deck: at the top, or inside a show or season (as a deck there). */}
    {canAddDeck && (
      <button className="add-deck-btn" onClick={() => void addDeck()}>
        <span aria-hidden="true">＋</span> Add Deck
      </button>
    )}
    {/* iPhone: ⚙ at the right end of the app's top bar (the decks list). */}
    {!study && !group && headerSlot && createPortal(settingsButton, headerSlot)}
    {settingsOpen && (
      <MiningSettings
        onClose={() => setSettingsOpen(false)}
        onSynced={() => void onChanged()}
        deckNames={Object.fromEntries(choices.map((choice) => [choice.key, choice.label]))}
      />
    )}
    {addingDeck && (
      <AddDeckDialog
        taken={group && season ? season.episodes.map((e) => e.title ?? "") : all.map((g) => g.title)}
        onAdd={async (name) => {
          try {
            const path = group && season ? deckPath(group.title, season.season, name) : name;
            markCreated(path);
            await onDecksChange([...customDecks, path]);
            setAddingDeck(false);
          } catch (err) {
            onError(String(err));
          }
        }}
        onClose={() => setAddingDeck(false)}
      />
    )}
    {study && (
      <StudyDeck
        // (Keys unique among these siblings: the same number on two of them
        // left a stray copy of the study screen over the page.)
        key={`study-${studyRun}`}
        title={study.title}
        first={study.first}
        cards={studyCards.map(studyView)}
        onGrade={(id, rating, review) => {
          // Studied in the app: this deck's notifications (Deck I'm studying).
          markStudied(choiceKey(all, study.path));
          invoke("set_mined_review", { id, rating, review })
            .then(() => rebookSoon())
            .catch((err) => onError(String(err)));
        }}
        onEdit={() => {
          // A hand-made or film deck's list is its own level; nothing to
          // list in an empty one.
          if (!studyCards.length) return;
          go(study.path, "in");
          setStudy(null);
        }}
        onAdd={() => setEditor({})}
        onEditCard={(id) => {
          const card = studyCards.find((c) => c.id === id);
          if (card) setEditor({ card });
        }}
        onBrowse={() => {
          // The schedules just studied, for sorting by them.
          void onChanged();
          setBrowsing(true);
        }}
        onBack={closeStudy}
        onError={onError}
      />
    )}
    {study && browsing && (
      <CardBrowse
        title={study.title}
        cards={studyCards}
        toView={studyView}
        onEdit={(card) => setEditor({ card })}
        onClose={() => setBrowsing(false)}
      />
    )}
    {study && editor && (
      <CardEditor
        key={`editor-${editor.added ?? 0}`}
        card={editor.card}
        decks={choices}
        deck={choiceKey(all, study.path)}
        onSaved={async (saved) => {
          const before = editor.card;
          // Added: an empty form again for the next card; edited: back.
          setEditor(before ? null : { added: (editor.added ?? 0) + 1 });
          await onChanged();
          // A new card, or one moved to another deck: study the deck again
          // (the screen's queue is made when it opens).
          const moved = before && JSON.stringify(showOf(before)) !== JSON.stringify(showOf(saved));
          if (!before || moved) setStudyRun((run) => run + 1);
        }}
        onClose={() => setEditor(null)}
        onError={onError}
      />
    )}
    </>
  );
}

/**
 * Add Deck: an alert-style dialog with the name (as iOS's alerts with a
 * text field), Cancel and OK.
 */
function AddDeckDialog({
  taken,
  onAdd,
  onClose,
}: {
  /** Deck names in use. */
  taken: string[];
  onAdd: (name: string) => Promise<void>;
  onClose: () => void;
}) {
  const [name, setName] = useState("");
  const trimmed = name.trim();
  const exists = taken.some((t) => t.toLowerCase() === trimmed.toLowerCase());
  const submit = () => {
    if (trimmed && !exists) void onAdd(trimmed);
  };
  return (
    <div className="alert-backdrop" onClick={(event) => event.target === event.currentTarget && onClose()}>
      <form
        className="alert-box"
        role="dialog"
        aria-label="Add Empty Deck"
        onSubmit={(event) => {
          event.preventDefault();
          submit();
        }}
      >
        <div className="alert-body">
          <strong>Add Empty Deck</strong>
          <input
            value={name}
            onChange={(event) => setName(event.target.value)}
            placeholder="Deck name"
            autoFocus
            enterKeyHint="done"
            aria-label="Deck name"
          />
          {exists && <span className="alert-error">There's a deck with this name.</span>}
        </div>
        <div className="alert-buttons">
          <button type="button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="alert-default" disabled={!trimmed || exists}>
            OK
          </button>
        </div>
      </form>
    </div>
  );
}

/** How far a deck row slides to show its actions (px). */
const ACTIONS_WIDTH = 168;

type RowActions = {
  open: boolean;
  onOpen: (open: boolean) => void;
  /** The deck's name (renaming starts from it). */
  name: string;
  count: number;
  /** None: it can't be renamed (a season is just its number). */
  onRename?: (name: string) => Promise<void>;
  onDelete: () => Promise<void>;
};

/**
 * A deck to open: its picture (its latest card's), name, kind, and how many
 * of its cards are new, learning and to review. Swiped left, it shows Rename
 * and Delete (Delete asks first, with the system's own alert).
 */
function BrowserRow({
  title,
  detail,
  count,
  counts,
  picture,
  placeholder,
  onClick,
  actions,
}: {
  title: string;
  /** With no picture: this text in its place (none: "Empty"). */
  placeholder?: string | null;
  detail?: string;
  /** A grouping (a show, a season): how many items are inside it. */
  count?: number;
  /** A deck: how many of its cards are new, learning and to review. */
  counts?: { new: number; learning: number; review: number; total: number };
  picture?: string | null;
  onClick: () => void;
  actions?: RowActions;
}) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    if (picture) loadMedia(picture).then((value) => alive && setUrl(value)).catch(() => {});
    return () => {
      alive = false;
    };
  }, [picture]);

  // The swipe: following the finger, then open or closed.
  const [drag, setDrag] = useState<number | null>(null);
  const start = useRef<{ x: number; y: number; from: number; horizontal: boolean | null } | null>(null);
  const moved = useRef(false);
  const [renaming, setRenaming] = useState<string | null>(null);
  const open = actions?.open ?? false;
  useEffect(() => {
    if (!open) setRenaming(null);
  }, [open]);

  /** Delete, once the system's own alert says so. */
  const askDelete = async () => {
    if (!actions) return;
    const cards = `${actions.count} card${actions.count === 1 ? "" : "s"}`;
    const sure = await confirm(`“${actions.name}” and its ${cards} will be deleted, with their pictures and audio. This can't be undone.`, {
      title: "Delete deck?",
      kind: "warning",
      okLabel: "Delete",
      cancelLabel: "Cancel",
    }).catch(() => false);
    if (sure) await actions.onDelete();
    else actions.onOpen(false);
  };
  /** Rename with iOS's own alert (as Add Deck), the name filled in;
   * elsewhere the row's own field. */
  const askRename = async () => {
    if (!actions?.onRename) return;
    let name: string | null;
    try {
      name = await invoke<string | null>("text_prompt", {
        title: "Rename Deck",
        placeholder: "Deck name",
        initial: actions.name,
        ok: "OK",
      });
    } catch {
      setRenaming(actions.name);
      return;
    }
    const trimmed = typeof name === "string" ? name.trim() : "";
    if (trimmed && trimmed !== actions.name) await actions.onRename(trimmed);
    actions.onOpen(false);
  };
  const offset = drag ?? (open ? -ACTIONS_WIDTH : 0);

  const onPointerDown = (event: React.PointerEvent) => {
    if (!actions) return;
    start.current = { x: event.clientX, y: event.clientY, from: open ? -ACTIONS_WIDTH : 0, horizontal: null };
    moved.current = false;
  };
  const onPointerMove = (event: React.PointerEvent) => {
    const s = start.current;
    if (!s) return;
    const dx = event.clientX - s.x;
    const dy = event.clientY - s.y;
    if (s.horizontal === null && Math.hypot(dx, dy) > 8) s.horizontal = Math.abs(dx) > Math.abs(dy);
    if (!s.horizontal) return;
    moved.current = true;
    setDrag(Math.max(-ACTIONS_WIDTH - 24, Math.min(0, s.from + dx)));
  };
  const onPointerUp = () => {
    const s = start.current;
    start.current = null;
    if (!s || drag === null) return;
    actions?.onOpen(drag < -ACTIONS_WIDTH / 2);
    setDrag(null);
  };

  return (
    <div className={`browser-row-wrap${actions ? " swipeable" : ""}`}>
      {actions && (
        <div className="browser-row-actions">
          {actions.onRename && (
            <button className="browser-action rename" onClick={() => void askRename()}>
              <svg className="browser-action-icon" viewBox="0 0 24 24" aria-hidden="true">
                <path d="M4 20h4L18.5 9.5a2.1 2.1 0 0 0-4-4L4 16v4Z" />
                <path d="m13.5 6.5 4 4" />
              </svg>
              <span>Rename</span>
            </button>
          )}
          <button className="browser-action delete" onClick={askDelete}>
            <svg className="browser-action-icon" viewBox="0 0 24 24" aria-hidden="true">
              <path d="M4 7h16" />
              <path d="M10 11v6M14 11v6" />
              <path d="M6 7l1 12a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-12" />
              <path d="M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2" />
            </svg>
            <span>Delete</span>
          </button>
        </div>
      )}
      {renaming !== null && actions?.onRename ? (
        <form
          className="browser-row browser-row-rename"
          onSubmit={async (event) => {
            event.preventDefault();
            const name = renaming.trim();
            if (name && name !== actions.name) await actions.onRename!(name);
            setRenaming(null);
            actions.onOpen(false);
          }}
        >
          <input value={renaming} onChange={(event) => setRenaming(event.target.value)} autoFocus aria-label="New name" />
          <button type="button" className="ghost" onClick={() => setRenaming(null)}>
            Cancel
          </button>
          <button type="submit" className="play small">
            Save
          </button>
        </form>
      ) : (
        <button
          className={`browser-row${drag !== null ? " dragging" : ""}`}
          style={{ transform: `translateX(${offset}px)` }}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onPointerCancel={onPointerUp}
          onClick={() => {
            // A swipe isn't a tap; a tap on an open row closes it.
            if (moved.current) return;
            if (open) actions?.onOpen(false);
            else onClick();
          }}
        >
          {picture !== undefined && (
            <span className="browser-row-art">
              {picture ? (
                url && <img src={url} alt="" />
              ) : (
                <span className={`browser-row-art-text${placeholder ? "" : " empty"}`} lang="ja">
                  <span>{placeholder ?? "Empty"}</span>
                </span>
              )}
            </span>
          )}
          <span className="browser-row-text">
            <strong>{title}</strong>
            {detail && <span>{detail}</span>}
            {/* Under the name, so it has the row's width. */}
            {counts && (
            <span className="browser-row-counts">
              <span className="browser-row-count total">
                <b>{counts.total}</b>
                <small>Total</small>
              </span>
              <span className="browser-row-count-divider" aria-hidden="true" />
              <span className={`browser-row-count new${counts.new === 0 ? " zero" : ""}`}>
                <b>{counts.new}</b>
                <small>New</small>
              </span>
              <span className={`browser-row-count learning${counts.learning === 0 ? " zero" : ""}`}>
                <b>{counts.learning}</b>
                <small>Learning</small>
              </span>
              <span className={`browser-row-count review${counts.review === 0 ? " zero" : ""}`}>
                <b>{counts.review}</b>
                <small>Review</small>
              </span>
            </span>
            )}
          </span>
          {!counts && count != null && <span className="browser-row-count-total">{count}</span>}
          <span className="browser-row-chevron" aria-hidden="true">
            ›
          </span>
        </button>
      )}
    </div>
  );
}

export default function MiningPage({ onError, onBackChange, openCard }: Props) {
  const [cards, setCards] = useState<MinedCard[]>([]);
  /** Which kinds of dictionaries are installed, to say what cards will lack. */
  const [coverage, setCoverage] = useState<Coverage | null>(null);
  useEffect(() => {
    invoke<Coverage>("dictionary_coverage").then(setCoverage).catch(() => {});
  }, []);
  const lacking = coverage
    ? [
        !coverage.words ? "word meanings and word cards (a Word meanings dictionary, e.g. Jitendex)" : null,
        !coverage.kanji ? "kanji details (a Kanji dictionary, e.g. KANJIDIC)" : null,
        !coverage.frequency ? "how common words are (a Frequency dictionary, e.g. JPDB)" : null,
      ].filter((item): item is string => Boolean(item))
    : [];

  /** The decks made by hand (Add Deck). */
  const [decks, setDecks] = useState<string[]>([]);
  const loadCards = useCallback(async () => {
    try {
      const [loaded, names] = await Promise.all([
        invoke<MinedCard[]>("list_mined_cards"),
        invoke<string[]>("list_mined_decks"),
      ]);
      setCards(loaded);
      setDecks(names);
    } catch (err) {
      onError(String(err));
    }
  }, [onError]);
  const saveDecks = useCallback(async (names: string[]) => {
    await invoke("set_mined_decks", { decks: names });
    setDecks(await invoke<string[]>("list_mined_decks"));
  }, []);

  useEffect(() => {
    loadCards();
  }, [loadCards]);

  // Review notifications booked again when the cards change (a review, a
  // new card, a deck opened); back in Kofu, grades given in notifications
  // applied first, then the cards reloaded.
  const loaded = useRef(false);
  useEffect(() => {
    if (!loaded.current) {
      loaded.current = cards.length > 0 || decks.length > 0;
      return;
    }
    const timer = window.setTimeout(async () => {
      // Sent to the other devices (and theirs taken), then notifications.
      if (await syncCards()) await loadCards();
      await syncReviewNotifications();
    }, 1500);
    return () => window.clearTimeout(timer);
  }, [cards, decks, loadCards]);
  useEffect(() => {
    const refresh = async () => {
      await syncCards();
      await syncReviewNotifications();
      await loadCards();
    };
    const back = () => {
      if (document.visibilityState === "visible") void refresh();
      // Leaving: this device's changes sent while it still can.
      else void syncCards();
    };
    void refresh();
    document.addEventListener("visibilitychange", back);
    // While on screen: answers from the other devices (e.g. the iPhone's
    // notifications) taken every minute, so the counts here follow.
    const poll = window.setInterval(async () => {
      if (document.visibilityState === "visible" && (await syncCards())) await loadCards();
    }, 60_000);
    return () => {
      window.clearInterval(poll);
      document.removeEventListener("visibilitychange", back);
    };
  }, [loadCards]);

  const groups = useMemo(() => groupCards(cards, decks), [cards, decks]);

  async function save(card: MinedCard, text: string, note: string) {
    try {
      const updated = await invoke<MinedCard>("update_mined_card", { id: card.id, text, note });
      setCards((current) => current.map((c) => (c.id === updated.id ? updated : c)));
    } catch (err) {
      onError(String(err));
    }
  }

  async function remove(card: MinedCard) {
    try {
      await invoke("delete_mined_card", { id: card.id });
      setCards((current) => current.filter((c) => c.id !== card.id));
    } catch (err) {
      onError(String(err));
    }
  }

  return (
    <>
      {lacking.length > 0 && (
        <div className="banner warn">
          New cards will have no {lacking.join(", no ")}. Sentence, screenshot and audio are saved anyway. Add the
          missing types in Settings → Dictionaries (any dictionary of the type works).
        </div>
      )}


      <section className="mined-list">
        {/* Always: Add Deck is on it (the first deck too). */}
        {(
          <CardBrowser
            onBackChange={onBackChange}
            groups={groups}
            customDecks={decks}
            onDecksChange={saveDecks}
            row={(card) => (
              <CardRow key={card.id} card={card} coverage={coverage} onSave={save} onDelete={remove} onError={onError} />
            )}
            onChanged={loadCards}
            onError={onError}
            openCard={openCard}
          />
        )}
      </section>
    </>
  );
}
