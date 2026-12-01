import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { Glossary, KanjiList, PitchView, type WordDetails } from "./dictionary";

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
};

type MineOutcome = { card: MinedCard; warnings: string[] };

type MiningStatus = { playing: boolean; title?: string | null; mine_key: string };

type Props = {
  onError: (message: string | null) => void;
  onNotice: (message: string | null) => void;
};

function formatTime(seconds?: number | null): string {
  if (seconds == null) return "—";
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const s = Math.floor(seconds % 60);
  const mm = String(m).padStart(h ? 2 : 1, "0");
  return `${h ? `${h}:` : ""}${mm}:${String(s).padStart(2, "0")}`;
}

// Media comes back as data URLs; cache them so re-renders don't re-read disk.
const mediaCache = new Map<string, Promise<string>>();
function loadMedia(name: string): Promise<string> {
  let pending = mediaCache.get(name);
  if (!pending) {
    pending = invoke<string>("mining_media", { name });
    pending.catch(() => mediaCache.delete(name));
    mediaCache.set(name, pending);
  }
  return pending;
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
  onSave,
  onDelete,
}: {
  card: MinedCard;
  onSave: (card: MinedCard, text: string, note: string) => Promise<void>;
  onDelete: (card: MinedCard) => void;
}) {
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
      <div className="mined-shot">
        {image ? <img src={image} alt="" /> : <span>{card.image ? "…" : "no image"}</span>}
      </div>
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
            {card.source_title ?? card.media_title ?? "Unknown source"} ·{" "}
            {formatTime(card.start ?? card.time_pos)}
            {card.end != null ? `–${formatTime(card.end)}` : ""}
          </span>
          <div className="mined-actions">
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
      </div>
    </article>
  );
}

export default function MiningPage({ onError, onNotice }: Props) {
  const [cards, setCards] = useState<MinedCard[]>([]);
  const [status, setStatus] = useState<MiningStatus | null>(null);
  const [mining, setMining] = useState(false);
  const [exporting, setExporting] = useState(false);

  const loadCards = useCallback(async () => {
    try {
      setCards(await invoke<MinedCard[]>("list_mined_cards"));
    } catch (err) {
      onError(String(err));
    }
  }, [onError]);

  useEffect(() => {
    loadCards();
    const poll = async () => {
      try {
        setStatus(await invoke<MiningStatus>("mining_status"));
      } catch {
        /* status is cosmetic */
      }
    };
    poll();
    const timer = setInterval(poll, 2000);
    return () => clearInterval(timer);
  }, [loadCards]);

  // Cards mined with the key inside mpv arrive as events.
  useEffect(() => {
    const unlisten = [
      listen<MineOutcome>("mined-card", ({ payload }) => {
        setCards((current) => [payload.card, ...current.filter((c) => c.id !== payload.card.id)]);
      }),
      listen<string>("mining-error", ({ payload }) => onError(payload)),
    ];
    return () => {
      unlisten.forEach((pending) => pending.then((stop) => stop()));
    };
  }, [onError]);

  async function mineNow() {
    setMining(true);
    onError(null);
    onNotice(null);
    try {
      const outcome = await invoke<MineOutcome>("mine_current_subtitle");
      setCards((current) => [outcome.card, ...current.filter((c) => c.id !== outcome.card.id)]);
      onNotice(
        outcome.warnings.length
          ? `Mined, with gaps: ${outcome.warnings.join("; ")}`
          : `Mined 「${outcome.card.text}」`,
      );
    } catch (err) {
      onError(String(err));
    } finally {
      setMining(false);
    }
  }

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

  const key = status?.mine_key ?? "B";

  return (
    <>
      <section className="hero compact">
        <div>
          <p className="eyebrow">Sentence mining</p>
          <h2>Mining</h2>
          <p className="hero-sub">
            Hover a subtitle in the player and press <strong>＋ Mine</strong> on a word, or press{" "}
            <kbd>{key}</kbd> to save the whole line — each card gets a screenshot and an audio
            clip. Export the deck as JSON for your flashcard app.
          </p>
        </div>
        <div className="hero-stats">
          <div>
            <span>Cards</span>
            <strong>{cards.length}</strong>
          </div>
          <div>
            <span>Player</span>
            <strong>{status?.playing ? "live" : "idle"}</strong>
          </div>
        </div>
      </section>

      <div className="mining-bar">
        <div className="status-row">
          <span className={status?.playing ? "dot ok" : "dot"} />
          <span className="mining-now" title={status?.title ?? undefined}>
            {status?.playing ? status.title : "Nothing playing — start an episode to mine"}
          </span>
        </div>
        <div className="mined-actions">
          <button className="play" disabled={!status?.playing || mining} onClick={mineNow}>
            {mining ? "Mining…" : "✎ Mine current line"}
          </button>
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
              <kbd>{key}</kbd> in mpv.
            </p>
          </div>
        )}
        {cards.map((card) => (
          <CardRow key={card.id} card={card} onSave={save} onDelete={remove} />
        ))}
      </section>
    </>
  );
}
