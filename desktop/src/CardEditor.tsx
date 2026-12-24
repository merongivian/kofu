import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { confirm } from "@tauri-apps/plugin-dialog";
import { Furigana, PitchView, glossaryText, type LookupResult, type TermGroup } from "./dictionary";
import type { ShowRef } from "./overlay/types";
import { loadMedia } from "./miningMedia";
import type { MinedCard } from "./MiningPage";

/** A deck a card can go in: its name in the list, and the show its cards carry. */
export type DeckChoice = { key: string; label: string; show: ShowRef };

/** What happens to a picture or a clip on save (see core `MediaEdit`). */
type MediaEdit =
  | { kind: "keep" }
  | { kind: "remove" }
  | { kind: "file"; bytes: string; extension: string }
  | { kind: "mp3"; bytes: string };

/** A media field: the edit, and what to show or play for it now. */
type Media = { edit: MediaEdit; url: string | null };

const KEEP: MediaEdit = { kind: "keep" };

/** A picked file as a data URL, and its type. */
function readFile(file: File): Promise<{ url: string; extension: string }> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const fromName = file.name.includes(".") ? file.name.split(".").pop() : "";
      const fromType = file.type.split("/")[1]?.replace("jpeg", "jpg").replace("mpeg", "mp3").replace("x-m4a", "m4a");
      resolve({ url: String(reader.result), extension: (fromName || fromType || "bin").toLowerCase() });
    };
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

/** A media file of the card as a data URL (none: none). */
function useCardMedia(name?: string | null): string | null {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    if (name) loadMedia(name).then((value) => alive && setUrl(value)).catch(() => {});
    return () => {
      alive = false;
    };
  }, [name]);
  return url;
}

/** One playing clip at a time. */
let playing: HTMLAudioElement | null = null;
function play(url: string) {
  playing?.pause();
  playing = new Audio(url);
  void playing.play().catch(() => {});
}

/**
 * Add a card to a deck, or edit one (mined or added), as Anki's Add and Edit
 * screens: the fields, a picture, the word's pronunciation (looked
 * up in the dictionary, one reading picked) and an audio clip. The card
 * stays in the deck it was opened from (no deck picker, for now). Save is on
 * the top right once the front is filled; leaving with changes asks first.
 */
/** For the editor's buttons that put the keyboard away: the tap doesn't
 * take the focus off the field (`hideKeyboard` lets it go itself). iOS
 * otherwise hands the focus back to the field a moment after such a tap,
 * bringing the keyboard back up. (These buttons don't disable themselves
 * while working either: that also gave the focus back.) */
const keepFocus = {
  onPointerDown: (event: React.PointerEvent) => event.preventDefault(),
  onMouseDown: (event: React.MouseEvent) => event.preventDefault(),
};

/** iOS's web view gives the focus back to the field a few milliseconds
 * after it's let go (with the keyboard): for a moment after the keyboard
 * is put away, the fields are read-only (no keyboard for those) and a focus
 * not from a touch is let go again. */
let guardUntil = 0;
let touchedAt = 0;
let touched: EventTarget | null = null;
if (typeof window !== "undefined" && !(window as unknown as { __kbGuard?: boolean }).__kbGuard) {
  (window as unknown as { __kbGuard?: boolean }).__kbGuard = true;
  document.addEventListener(
    "touchstart",
    (event) => {
      touchedAt = performance.now();
      touched = event.target;
    },
    { capture: true, passive: true },
  );
  document.addEventListener(
    "focusin",
    (event) => {
      const now = performance.now();
      const field = event.target as HTMLElement;
      // A touch on the field itself: you tapped it, it keeps the focus.
      const tappedIt = !!touched && field.contains(touched as Node) && now - touchedAt < 400;
      if (now > guardUntil || tappedIt) return;
      if (!field.closest?.(".card-editor")) return;
      field.blur();
    },
    true,
  );
}

function hideKeyboard() {
  const active = document.activeElement as HTMLElement | null;
  guardUntil = performance.now() + 600;
  const fields = [...document.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>(".card-editor input, .card-editor textarea")].filter(
    (field) => !field.readOnly,
  );
  for (const field of fields) field.readOnly = true;
  if (active && active !== document.body) active.blur();
  window.setTimeout(() => {
    for (const field of fields) if (field.isConnected) field.readOnly = false;
  }, 600);
}

export default function CardEditor({
  card,
  decks,
  deck: initialDeck,
  onSaved,
  onClose,
  onError,
}: {
  /** The card edited; none: a new card. */
  card?: MinedCard;
  decks: DeckChoice[];
  /** The deck it opens in (its key). */
  deck: string;
  onSaved: (card: MinedCard) => void;
  onClose: () => void;
  onError: (message: string) => void;
}) {
  // A sentence card (mined without a word) has the sentence as its front.
  const sentenceCard = !!card && !card.word;
  const initial = useMemo(
    () => ({
      deck: initialDeck,
      front: card ? (card.word ?? card.text) : "",
      reading: card?.reading ?? "",
      meaning: card ? (card.definition ?? card.details?.definitions[0]?.text ?? "") : "",
      sentence: card && card.word ? card.text : "",
      translation: card?.translation ?? "",
      note: card?.note ?? "",
    }),
    // The form starts from the card as it was when opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );
  const [fields, setFields] = useState(initial);
  const set = (name: keyof typeof initial) => (event: { target: { value: string } }) =>
    setFields((current) => ({ ...current, [name]: event.target.value }));

  const savedImage = useCardMedia(card?.image);
  const savedAudio = useCardMedia(card?.audio);
  const savedWord = useCardMedia(card?.word_audio);
  const [image, setImage] = useState<Media>({ edit: KEEP, url: null });
  const [audio, setAudio] = useState<Media>({ edit: KEEP, url: null });
  const [wordAudio, setWordAudio] = useState<Media>({ edit: KEEP, url: null });
  /** What each media field shows: the new one, else the saved one (none once removed). */
  const shown = (media: Media, saved: string | null) =>
    media.edit.kind === "keep" ? saved : media.edit.kind === "remove" ? null : media.url;

  const dirty =
    (Object.keys(initial) as (keyof typeof initial)[]).some((name) => fields[name] !== initial[name]) ||
    [image, audio, wordAudio].some((media) => media.edit.kind !== "keep");
  const valid = fields.front.trim() !== "";
  const canSave = valid && (!card || dirty);

  const [saving, setSaving] = useState(false);
  async function save() {
    if (!canSave || saving) return;
    // Before the form is made again for the next card: its field going
    // away with the keyboard up leaves iOS's keyboard showing.
    hideKeyboard();
    const choice = decks.find((d) => d.key === fields.deck) ?? decks[0];
    if (!choice) return;
    // A sentence card with no sentence of its own stays one (its front is
    // the sentence); otherwise the front is the word.
    const keepsSentence = sentenceCard && fields.sentence.trim() === "";
    setSaving(true);
    try {
      const saved = await invoke<MinedCard>("save_mined_card", {
        id: card?.id ?? null,
        fields: {
          // Edited: where it is now (as it was mined); new: the deck's.
          show: card?.show ?? choice.show,
          word: keepsSentence ? null : fields.front,
          reading: fields.reading,
          definition: fields.meaning,
          text: keepsSentence ? fields.front : fields.sentence,
          translation: fields.translation,
          note: fields.note,
          image: image.edit,
          audio: audio.edit,
          word_audio: wordAudio.edit,
          // The entry Autofill used, while it still fits the front.
          entry: entryFits ? entry : null,
        },
      });
      onSaved(saved);
    } catch (err) {
      onError(String(err));
      setSaving(false);
    }
  }

  /** Back: straight out, or after the alert when there are changes. */
  async function back() {
    // A new card: anything typed or picked (the deck alone isn't a change).
    const typed = (Object.keys(fields) as (keyof typeof fields)[]).some((name) => name !== "deck" && fields[name].trim() !== "");
    const picked = [image, audio, wordAudio].some((media) => media.edit.kind !== "keep");
    const changed = card ? dirty : typed || picked;
    if (!changed) return onClose();
    const discard = await confirm(card ? "Your changes to this card will be lost." : "This card won't be added.", {
      title: "Discard changes?",
      kind: "warning",
      okLabel: "Discard",
      cancelLabel: "Keep Editing",
    }).catch(() => false);
    if (discard) onClose();
  }

  // Autofill: the front's entry in the dictionaries fills Reading (when the
  // front has kanji), Meaning and the pronunciation, all from that entry;
  // Change picks another entry or meaning. The entry is saved with the
  // card (its details, as when mining).
  /** The entry used: its first definition is the meaning picked. */
  const [entry, setEntry] = useState<TermGroup | null>(null);
  /** The front's entries (exact matches), from the last Autofill. */
  const [entries, setEntries] = useState<TermGroup[] | null>(null);
  const [choosing, setChoosing] = useState(false);
  const [filling, setFilling] = useState(false);
  /** A short word under Front ("Not in your dictionaries."). */
  const [fillNote, setFillNote] = useState<string | null>(null);
  /** The pronunciation being fetched (its recording comes from online). */
  const [fetchingSound, setFetchingSound] = useState(false);
  const run = useRef(0);
  const front = fields.front.trim();
  /** The entry still fits the front (it wasn't changed since). */
  const entryFits = !!entry && (entry.source === front || entry.expression === front || entry.reading === front);

  /** The entries for exactly what's in Front (conjugated forms too, as
   * 食べた → 食べる; not shorter words it starts with). */
  async function entriesFor(text: string): Promise<TermGroup[]> {
    const result = await invoke<LookupResult>("dictionary_lookup", { text });
    return result.groups.filter(
      (group) => group.definitions.length > 0 && (group.source === text || group.expression === text || group.reading === text),
    );
  }

  /** Fill from `group`, its definition `index` as the meaning. */
  function apply(group: TermGroup, index: number) {
    const definitions = [group.definitions[index], ...group.definitions.filter((_, i) => i !== index)];
    const chosen = { ...group, definitions };
    setEntry(chosen);
    setFillNote(null);
    const kanji = (text: string) => /\p{sc=Han}/u.test(text);
    // Typed in kana (はし), the word picked is written in kanji: the front
    // becomes its spelling (箸) and the kana its reading. Not for words the
    // dictionary marks as usually written in kana ("uk").
    const usuallyKana = definitions[0].tags.some((tag) => tag.name === "uk");
    setFields((current) => {
      const spell = !kanji(current.front) && kanji(group.expression) && !usuallyKana;
      const nextFront = spell ? group.expression : current.front;
      return {
        ...current,
        front: nextFront,
        reading: kanji(nextFront) ? group.reading : "",
        meaning: glossaryText(definitions[0].glossary),
      };
    });
    // Its pronunciation: this entry's word and reading.
    const mine = ++run.current;
    setFetchingSound(true);
    invoke<string | null>("word_audio", { expression: group.expression, reading: group.reading })
      .catch(() => null)
      .then((url) => {
        if (run.current !== mine) return;
        setFetchingSound(false);
        if (url) setWordAudio({ edit: { kind: "mp3", bytes: url }, url });
        // No recording: not the old word's either.
        else setWordAudio({ edit: { kind: "remove" }, url: null });
      });
  }


  async function autofill() {
    if (!front || filling) return;
    hideKeyboard();
    setFilling(true);
    setChoosing(false);
    try {
      const found = await entriesFor(front);
      setEntries(found);
      const spellings = new Set(found.map((group) => group.expression));
      if (found.length === 0) setFillNote("Not in your dictionaries.");
      // Kana with several words read that way (はし: 箸, 橋, 端…): which
      // one is meant, picked in the sheet rather than guessed.
      else if (!/\p{sc=Han}/u.test(front) && spellings.size > 1) {
        setFillNote(null);
        setChoosing(true);
      } else apply(found[0], 0);
    } catch (err) {
      onError(String(err));
    } finally {
      setFilling(false);
    }
  }

  /** Change: every entry and meaning for the front, to pick from. */
  async function openChoices() {
    hideKeyboard();
    if (!entries) {
      try {
        setEntries(await entriesFor(front));
      } catch (err) {
        onError(String(err));
        return;
      }
    }
    setChoosing(true);
  }

  /** Hear an entry before picking it. */
  async function listen(group: TermGroup) {
    const url = await invoke<string | null>("word_audio", { expression: group.expression, reading: group.reading }).catch(() => null);
    if (url) play(url);
    else setFillNote(`No recording of ${group.expression}【${group.reading}】.`);
  }

  const imageInput = useRef<HTMLInputElement>(null);
  const audioInput = useRef<HTMLInputElement>(null);
  async function pick(file: File | undefined, setMedia: (media: Media) => void) {
    if (!file) return;
    try {
      const { url, extension } = await readFile(file);
      setMedia({ edit: { kind: "file", bytes: url, extension }, url });
    } catch (err) {
      onError(String(err));
    }
  }

  const imageUrl = shown(image, savedImage);
  const audioUrl = shown(audio, savedAudio);
  const wordUrl = shown(wordAudio, savedWord);
  const hasImage = image.edit.kind === "keep" ? !!card?.image : image.edit.kind !== "remove";
  const hasAudio = audio.edit.kind === "keep" ? !!card?.audio : audio.edit.kind !== "remove";
  const hasWord = wordAudio.edit.kind === "keep" ? !!card?.word_audio : wordAudio.edit.kind !== "remove";

  return (
    // iPhone: a page over the study screen (‹ to go back, or swipe). iPad:
    // a modal over it (Cancel), which a tap outside doesn't close, so no
    // changes are lost by accident (as iOS's form sheets).
    <div className="card-editor-layer">
    {/* Behind the meaning sheet, the form can't take the focus: iOS gave it
        back to Front as the sheet opened, bringing the keyboard up. */}
    <div
      className="card-editor"
      role="dialog"
      aria-modal="true"
      aria-label={card ? "Edit card" : "Add card"}
      inert={choosing && !!entries}
    >
      <header className="card-editor-head">
        <button className="study-back card-editor-back" onClick={() => void back()} aria-label="Back" data-swipe-back>
          <span className="card-editor-chevron" aria-hidden="true">
            ‹
          </span>
          <span className="card-editor-cancel">Cancel</span>
        </button>
        <strong>{card ? "Edit" : "Add"}</strong>
        <button
          className="play small card-editor-save"
          disabled={!canSave}
          aria-busy={saving}
          {...keepFocus}
          onClick={() => void save()}
        >
          {saving ? "Saving…" : "Save"}
        </button>
      </header>

      <div className="card-editor-body">
        <section className="form-group">
          <div className="form-field">
            <span>Front</span>
            <div className="form-front">
              <input
                lang="ja"
                value={fields.front}
                onChange={set("front")}
                placeholder="Word"
                autoCapitalize="off"
                autoCorrect="off"
                aria-label="Front"
              />
              <button
                className="ghost form-autofill"
                disabled={!front}
                aria-busy={filling}
                {...keepFocus}
                onClick={() => void autofill()}
              >
                {filling ? "…" : "Autofill"}
              </button>
            </div>
            {entryFits && entry && (
              <div className="form-source">
                <span lang="ja">
                  {entry.definitions[0]?.dictionary} · {entry.expression}
                  {entry.reading && entry.reading !== entry.expression && `【${entry.reading}】`}
                </span>
                <button className="link" {...keepFocus} onClick={() => void openChoices()}>
                  Change
                </button>
              </div>
            )}
            {fillNote && <span className="form-note">{fillNote}</span>}
          </div>
          <label className="form-field">
            <span>Reading</span>
            <input lang="ja" value={fields.reading} onChange={set("reading")} placeholder="かな" autoCapitalize="off" autoCorrect="off" />
          </label>
          <label className="form-field">
            <span>Meaning</span>
            <textarea value={fields.meaning} onChange={set("meaning")} rows={2} placeholder="Back of the card" />
          </label>
        </section>

        <section className="form-group">
          <label className="form-field">
            <span>Sentence</span>
            <textarea lang="ja" value={fields.sentence} onChange={set("sentence")} rows={2} autoCapitalize="off" autoCorrect="off" />
          </label>
          <label className="form-field">
            <span>Translation</span>
            <textarea value={fields.translation} onChange={set("translation")} rows={2} />
          </label>
        </section>

        <section className="form-group">
          <div className="form-field">
            <span>Picture</span>
            {hasImage && (
              <div className="form-picture">{imageUrl ? <img src={imageUrl} alt="" /> : <span className="muted">…</span>}</div>
            )}
            <div className="form-actions">
              <button className="ghost" onClick={() => imageInput.current?.click()}>
                {hasImage ? "Replace" : "Add Picture"}
              </button>
              {hasImage && (
                <button className="ghost danger" onClick={() => setImage({ edit: { kind: "remove" }, url: null })}>
                  Remove
                </button>
              )}
            </div>
            <input
              ref={imageInput}
              type="file"
              accept="image/*"
              hidden
              onChange={(event) => {
                void pick(event.target.files?.[0], setImage);
                event.target.value = "";
              }}
            />
          </div>

          <div className="form-field">
            <span>Dictionary pronunciation</span>
            <div className="form-actions">
              {fetchingSound ? (
                <span className="muted">Getting it…</span>
              ) : hasWord ? (
                <>
                  <button className="ghost" disabled={!wordUrl} onClick={() => wordUrl && play(wordUrl)}>
                    ▶ Play
                  </button>
                  <button className="ghost danger" onClick={() => setWordAudio({ edit: { kind: "remove" }, url: null })}>
                    Remove
                  </button>
                </>
              ) : (
                <span className="muted">Autofill adds it.</span>
              )}
            </div>
          </div>

          <div className="form-field">
            <span>Audio</span>
            <div className="form-actions">
              {hasAudio && (
                <button className="ghost" disabled={!audioUrl} onClick={() => audioUrl && play(audioUrl)}>
                  ▶ Play
                </button>
              )}
              <button className="ghost" onClick={() => audioInput.current?.click()}>
                {hasAudio ? "Replace" : "Add Audio"}
              </button>
              {hasAudio && (
                <button className="ghost danger" onClick={() => setAudio({ edit: { kind: "remove" }, url: null })}>
                  Remove
                </button>
              )}
            </div>
            <input
              ref={audioInput}
              type="file"
              accept="audio/*"
              hidden
              onChange={(event) => {
                void pick(event.target.files?.[0], setAudio);
                event.target.value = "";
              }}
            />
          </div>
        </section>

        <section className="form-group">
          <label className="form-field">
            <span>Note</span>
            <textarea value={fields.note} onChange={set("note")} rows={2} />
          </label>
        </section>
      </div>
    </div>
    {choosing && entries && (
      <ChoiceSheet
        front={front}
        entries={entries}
        current={entryFits ? entry : null}
        onPick={(group, index) => {
          apply(group, index);
          setChoosing(false);
        }}
        onListen={(group) => void listen(group)}
        onClose={() => setChoosing(false)}
      />
    )}
    </div>
  );
}

/** Change: the front's entries as the dictionary shows them (furigana,
 * pitch, frequency, ▶), each meaning short; tapping one uses it. A sheet
 * from the bottom on iPhone, a panel over the editor on iPad. */
function ChoiceSheet({
  front,
  entries,
  current,
  onPick,
  onListen,
  onClose,
}: {
  front: string;
  entries: TermGroup[];
  current: TermGroup | null;
  onPick: (group: TermGroup, index: number) => void;
  onListen: (group: TermGroup) => void;
  onClose: () => void;
}) {
  const spellings = new Set(entries.map((group) => group.expression)).size;
  return (
    <div className="choice-backdrop" onClick={onClose}>
      <div className="choice-sheet" role="dialog" aria-modal="true" aria-label="Choose the meaning" onClick={(e) => e.stopPropagation()}>
        <div className="phone-sheet-grip" aria-hidden="true" />
        <header className="choice-head">
          <div>
            <strong>Choose the meaning</strong>
            {spellings > 1 && !/\p{sc=Han}/u.test(front) && (
              <span className="choice-sub" lang="ja">
                {spellings} words are read {front}
              </span>
            )}
          </div>
          <button className="link" onClick={onClose}>
            Done
          </button>
        </header>
        <div className="choice-body">
          {entries.length === 0 && <p className="muted">Not in your dictionaries.</p>}
          {entries.map((group, g) => (
            <section key={`${group.expression}|${group.reading}|${g}`} className="term">
              <header className="term-head">
                <Furigana expression={group.expression} reading={group.reading} />
                <button className="term-play" onClick={() => onListen(group)} title="Hear it" aria-label="Hear it">
                  ▶
                </button>
              </header>
              {(group.frequencies.length > 0 || group.pitches.length > 0) && (
                <div className="term-meta">
                  {group.frequencies.slice(0, 2).map((frequency, i) => (
                    <span key={i} className="term-chip freq" title={frequency.dictionary}>
                      {frequency.dictionary.split(/[\s[(]/)[0]} {frequency.display}
                    </span>
                  ))}
                  {group.pitches.slice(0, 1).flatMap((pitch) =>
                    pitch.positions.slice(0, 2).map((position) => (
                      <PitchView key={`${pitch.dictionary}-${position}`} reading={pitch.reading} position={position} />
                    )),
                  )}
                </div>
              )}
              {group.definitions.map((definition, i) => {
                const on =
                  !!current &&
                  current.expression === group.expression &&
                  current.reading === group.reading &&
                  current.definitions[0]?.dictionary === definition.dictionary &&
                  glossaryText(current.definitions[0].glossary) === glossaryText(definition.glossary);
                return (
                  <button key={i} className={`form-choice${on ? " on" : ""}`} onClick={() => onPick(group, i)}>
                    <small>
                      {definition.dictionary}
                      {on && " · in use"}
                    </small>
                    <span>{glossaryText(definition.glossary)}</span>
                  </button>
                );
              })}
            </section>
          ))}
        </div>
      </div>
    </div>
  );
}
