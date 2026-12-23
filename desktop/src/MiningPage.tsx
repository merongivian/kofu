import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { confirm } from "@tauri-apps/plugin-dialog";
import { Glossary, KanjiList, PitchView, type Coverage, type WordDetails } from "./dictionary";
import type { ShowRef } from "./overlay/types";
import { loadMedia } from "./miningMedia";
import { StudyDeck, deckCounts, type StudyCardView } from "./StudyMode";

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
    meaning: card.details?.definitions[0]?.text ?? card.definition ?? null,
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

type EpisodeGroup = { key: string; episode: number | null; title: string | null; cards: MinedCard[] };
type SeasonGroup = { season: number | null; episodes: EpisodeGroup[] };
type ShowGroup = { title: string; movie: boolean; latest: number; count: number; seasons: SeasonGroup[]; cards: MinedCard[] };

/** Cards by show → season → episode (movies: just the title), newest show first. */
function groupCards(cards: MinedCard[]): ShowGroup[] {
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
  return [...shows.values()].sort((a, b) => b.latest - a.latest);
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
  onNotice: (message: string | null) => void;
  /** While studying a deck (the app hides its top-left button: the study
   * screen's own ‹ is in that spot). */
  onBackChange?: (back: (() => void) | null) => void;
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
/** A manga's cards: no video time and no audio (songs aren't manga). */
const isManga = (group: ShowGroup) =>
  cardsOf(group).every((card) => card.start == null && !card.audio && !card.show?.song && !card.show?.visual_novel);
/** A visual novel's deck: cards mined while playing it. */
const isVisualNovel = (group: ShowGroup) => cardsOf(group).some((card) => card.show?.visual_novel);
/** An artist's deck: cards mined from songs (Now Playing's lyrics). */
const isMusic = (group: ShowGroup) => cardsOf(group).some((card) => card.show?.song);
/** Which filter a deck falls under. */
const deckKind = (group: ShowGroup) =>
  isMusic(group) ? "music" : isVisualNovel(group) ? "visual-novels" : isManga(group) ? "manga" : "video";

/**
 * The cards as a list to drill into: shows, manga and films; then seasons
 * (when there are several); then episodes or chapters; then the cards.
 * Each level slides in over the last, with a back button and the path.
 */
function CardBrowser({
  groups: all,
  row,
  onChanged,
  onError,
  onNotice,
  onBackChange,
}: {
  groups: ShowGroup[];
  row: (card: MinedCard) => React.ReactNode;
  onBackChange?: (back: (() => void) | null) => void;
  /** A deck was renamed or deleted: the cards again. */
  onChanged: () => Promise<void>;
  onError: (message: string) => void;
  onNotice: (message: string) => void;
}) {
  const [path, setPath] = useState<ListPath>({});
  /** The deck row swiped open (its actions showing): one at a time. */
  const [swiped, setSwiped] = useState<string | null>(null);
  /** The deck being studied, full screen (its card list is behind Edit). */
  const [study, setStudy] = useState<{ cards: MinedCard[]; title: string; path: ListPath } | null>(null);
  /** Study a deck's cards; `path` is where Edit shows them as a list. */
  const startStudy = (cards: MinedCard[], name: string, path: ListPath) => setStudy({ cards, title: name, path });

  /** Rename a deck: its cards' show (`field`: the show's name, or the
   * episode's or chapter's). */
  const rename = async (cards: MinedCard[], field: "title" | "episode_title", name: string) => {
    try {
      await invoke("set_mined_shows", { changes: cards.map((card) => [card.id, { ...showOf(card), [field]: name }]) });
      await onChanged();
    } catch (err) {
      onError(String(err));
    }
  };
  const removeDeck = async (cards: MinedCard[]) => {
    try {
      await invoke("delete_mined_cards", { ids: cards.map((card) => card.id) });
      await onChanged();
    } catch (err) {
      onError(String(err));
    }
  };
  /** A deck row's swipe actions. */
  const actions = (key: string, name: string, cards: MinedCard[], field: "title" | "episode_title" | null) => ({
    open: swiped === key,
    onOpen: (open: boolean) => setSwiped(open ? key : null),
    name,
    count: cards.length,
    onRename: field ? (newName: string) => rename(cards, field, newName) : undefined,
    onDelete: () => removeDeck(cards),
  });
  /** Fitting FSRS to this user's answers is running (it takes a moment). */
  const [training, setTraining] = useState(false);
  const train = async () => {
    setTraining(true);
    try {
      const result = await invoke<{ weights: number[]; reviews: number }>("optimize_fsrs");
      onNotice(`Trained on ${result.reviews} answers. The next study session uses them.`);
    } catch (err) {
      onError(String(err));
    } finally {
      setTraining(false);
    }
  };
  /** Which decks to list: all, from videos (series and films), or manga. */
  const [kind, setKind] = useState<"all" | "video" | "manga" | "music" | "visual-novels">("all");
  // Alphabetical, like Anki's decks (numbers in order: "Vol. 2" before
  // "Vol. 10").
  const groups = (kind === "all" ? all : all.filter((g) => deckKind(g) === kind))
    .slice()
    .sort((a, b) => a.title.localeCompare(b.title, undefined, { numeric: true, sensitivity: "base" }));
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
  let title = kind === "video" ? "Video decks" : kind === "manga" ? "Manga decks" : kind === "music" ? "Music decks" : kind === "visual-novels" ? "Visual novel decks" : "All decks";
  if (!group) {
    level = groups.map((g) => (
      <BrowserRow
        key={showKey(g)}
        title={g.title}
        detail={g.movie ? "Film" : isMusic(g) ? "Artist" : isVisualNovel(g) ? "Visual novel" : isManga(g) ? "Manga" : "Series"}
        {...(g.movie
          ? { counts: deckCounts(g.cards) }
          : { count: g.seasons.reduce((sum, s) => sum + s.episodes.length, 0) })}
        picture={latestPicture(cardsOf(g))}
        onClick={() =>
          g.movie ? startStudy(g.cards, g.title, { show: showKey(g) }) : go({ show: showKey(g) }, "in")
        }
        actions={actions(`show|${showKey(g)}`, g.title, cardsOf(g), "title")}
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
        count={s.episodes.length}
        picture={latestPicture(s.episodes.flatMap((e) => e.cards))}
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
        counts={deckCounts(e.cards)}
        picture={latestPicture(e.cards, "episode")}
        onClick={() =>
          startStudy(
            e.cards,
            `${group.title} · ${episodeLabel(season.season, e)}`,
            { show: path.show, ...(manySeasons ? { season: path.season } : {}), episode: e.key },
          )
        }
        actions={actions(`episode|${e.key}`, e.title ?? episodeLabel(season.season, e), e.cards, "episode_title")}
      />
    ));
  } else {
    title = `${group.title} · ${episodeLabel(season.season, episode)}`;
    level = episode.cards.map(row);
  }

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
          <select
            className="card-browser-kind"
            value={kind}
            onChange={(event) => setKind(event.target.value as typeof kind)}
            aria-label="Which decks"
          >
            <option value="all">All decks</option>
            <option value="video">Video</option>
            <option value="manga">Manga</option>
            <option value="music">Music</option>
            <option value="visual-novels">Visual Novels</option>
          </select>
        )}
        {!group && (
          <button className="ghost" onClick={() => void train()} disabled={training}>
            {training ? "Training…" : "Train"}
          </button>
        )}
      </div>
      <div key={`${depth}|${path.show ?? ""}|${path.season ?? ""}|${path.episode ?? ""}`} className={`card-browser-level slide-${direction}`}>
        {level}
      </div>
    </div>
    {study && (
      <StudyDeck
        title={study.title}
        cards={study.cards.map(studyView)}
        onGrade={(id, rating, review) => {
          invoke("set_mined_review", { id, rating, review }).catch((err) => onError(String(err)));
        }}
        onEdit={() => {
          go(study.path, "in");
          setStudy(null);
        }}
        onBack={closeStudy}
        onError={onError}
      />
    )}
    </>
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
  onClick,
  actions,
}: {
  title: string;
  detail?: string;
  /** A grouping (a show, a season): how many items are inside it. */
  count?: number;
  /** A deck: how many of its cards are new, learning and to review. */
  counts?: { new: number; learning: number; review: number };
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
            <button className="browser-action rename" onClick={() => setRenaming(actions.name)}>
              Rename
            </button>
          )}
          <button className="browser-action delete" onClick={askDelete}>
            Delete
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
          {picture !== undefined && <span className="browser-row-art">{url && <img src={url} alt="" />}</span>}
          <span className="browser-row-text">
            <strong>{title}</strong>
            {detail && <span>{detail}</span>}
          </span>
          {counts ? (
            <span className="browser-row-counts">
              <span className={`browser-row-count new${counts.new === 0 ? " zero" : ""}`}>
                <small>New</small>
                <b>{counts.new}</b>
              </span>
              <span className={`browser-row-count learning${counts.learning === 0 ? " zero" : ""}`}>
                <small>Learning</small>
                <b>{counts.learning}</b>
              </span>
              <span className={`browser-row-count review${counts.review === 0 ? " zero" : ""}`}>
                <small>Review</small>
                <b>{counts.review}</b>
              </span>
            </span>
          ) : (
            count != null && <span className="browser-row-count-total">{count}</span>
          )}
          <span className="browser-row-chevron" aria-hidden="true">
            ›
          </span>
        </button>
      )}
    </div>
  );
}

export default function MiningPage({ onError, onNotice, onBackChange }: Props) {
  const [cards, setCards] = useState<MinedCard[]>([]);
  const [exporting, setExporting] = useState(false);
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

  const loadCards = useCallback(async () => {
    try {
      setCards(await invoke<MinedCard[]>("list_mined_cards"));
    } catch (err) {
      onError(String(err));
    }
  }, [onError]);

  useEffect(() => {
    loadCards();
  }, [loadCards]);

  const groups = useMemo(() => groupCards(cards), [cards]);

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

  async function exportCards() {
    setExporting(true);
    onError(null);
    try {
      const path = await invoke<string>("export_mined_cards");
      onNotice(`Exported ${cards.length} card${cards.length === 1 ? "" : "s"} to ${path}`);
      await revealItemInDir(`${path}/cards.json`).catch(() => {});
    } catch (err) {
      onError(String(err));
    } finally {
      setExporting(false);
    }
  }

  return (
    <>
      <section className="hero compact">
        <div>
          <p className="eyebrow">Sentence mining</p>
          <h2>Mining</h2>
          <p className="hero-sub">
            Hover a subtitle in the player and press <strong>＋ Mine</strong> on a word, or press{" "}
            <kbd>B</kbd> to save the whole line — each card gets a screenshot and an audio
            clip. Export the deck as JSON for your flashcard app.
          </p>
        </div>
        <div className="hero-stats">
          <div>
            <span>Cards</span>
            <strong>{cards.length}</strong>
          </div>
        </div>
      </section>

      {lacking.length > 0 && (
        <div className="banner warn">
          New cards will have no {lacking.join(", no ")}. Sentence, screenshot and audio are saved anyway. Add the
          missing types in Settings → Dictionaries (any dictionary of the type works).
        </div>
      )}

      <div className="mining-bar">
        <div className="mined-actions">
          <button className="ghost" disabled={!cards.length || exporting} onClick={exportCards}>
            {exporting ? "Exporting…" : "Export JSON"}
          </button>
        </div>
      </div>

      <section className="mined-list">
        {cards.length === 0 && (
          <div className="empty">
            <div className="empty-mark">✎</div>
            <h3>No cards yet</h3>
            <p>
              Play something with Japanese subtitles, pause on a line you want, and press{" "}
              <kbd>B</kbd> in the player.
            </p>
          </div>
        )}
        {cards.length > 0 && (
          <CardBrowser
            onBackChange={onBackChange}
            groups={groups}
            row={(card) => (
              <CardRow key={card.id} card={card} coverage={coverage} onSave={save} onDelete={remove} onError={onError} />
            )}
            onChanged={loadCards}
            onError={onError}
            onNotice={onNotice}
          />
        )}
      </section>
    </>
  );
}
