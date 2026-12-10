import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";

/** How a key check went (see `check_api_key`). */
type KeyCheck = { valid: boolean | null; message: string };

type Status =
  | { kind: "none" }
  | { kind: "checking" }
  | { kind: "ok"; text: string }
  | { kind: "bad"; text: string }
  | { kind: "unknown"; text: string };

type Props = {
  id: string;
  /** "jimaku", "deepl" or "tmdb": what `check_api_key` checks it with. */
  service: string;
  title: string;
  description: string;
  /** The saved key ("" when none). */
  saved: string;
  /** How to get one, a step per line. */
  steps: string[];
  /** Where to get one. */
  site: { url: string; label: string };
  placeholder?: string;
  /** Shown while no key is saved (e.g. "Using the built-in key"). */
  fallback?: string;
  footnote?: string;
  /** Save the key (null: remove it). */
  onSave: (key: string | null) => Promise<void>;
};

/**
 * An API key setting: its state at a glance (a status pill), how to get a
 * key, and a field that checks a key with its service before saving it.
 * A saved key isn't shown again, only that there is one.
 */
export default function ApiKeyField({
  id,
  service,
  title,
  description,
  saved,
  steps,
  site,
  placeholder = "Paste your key",
  fallback,
  footnote,
  onSave,
}: Props) {
  const [draft, setDraft] = useState("");
  const [editing, setEditing] = useState(false);
  const [reveal, setReveal] = useState(false);
  const [status, setStatus] = useState<Status>({ kind: "none" });
  const input = useRef<HTMLInputElement>(null);
  const checkedSaved = useRef("");

  // A saved key: check it once when the page opens (is it still good?).
  useEffect(() => {
    if (!saved || checkedSaved.current === saved) return;
    checkedSaved.current = saved;
    setStatus({ kind: "checking" });
    check(saved).then(setStatus);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [saved]);

  useEffect(() => {
    if (editing) input.current?.focus();
  }, [editing]);

  async function check(key: string): Promise<Status> {
    try {
      const result = await invoke<KeyCheck>("check_api_key", { service, key });
      if (result.valid === true) return { kind: "ok", text: result.message };
      if (result.valid === false) return { kind: "bad", text: result.message };
      return { kind: "unknown", text: result.message };
    } catch (err) {
      return { kind: "unknown", text: String(err) };
    }
  }

  /** Check the saved key again, visibly: "Checking…", then the result,
   * stamped so a repeat answer still shows it happened. */
  async function recheck() {
    setStatus({ kind: "checking" });
    const [result] = await Promise.all([check(saved), new Promise((resolve) => window.setTimeout(resolve, 500))]);
    const at = new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    setStatus(result.kind === "none" || result.kind === "checking" ? result : { ...result, text: `${result.text} · checked at ${at}` });
  }

  async function save() {
    const key = draft.trim();
    if (!key) return;
    setStatus({ kind: "checking" });
    const result = await check(key);
    if (result.kind === "bad") {
      // Not saved: most likely a partial or mistyped copy.
      setStatus({ kind: "bad", text: "That key was rejected. Check you copied all of it." });
      return;
    }
    await onSave(key);
    checkedSaved.current = key;
    setStatus(result.kind === "unknown" ? { kind: "unknown", text: `Saved, but couldn't check it: ${result.text}` } : result);
    setDraft("");
    setReveal(false);
    setEditing(false);
  }

  async function remove() {
    await onSave(null);
    checkedSaved.current = "";
    setStatus({ kind: "none" });
    setEditing(false);
  }

  async function paste() {
    try {
      const text = (await navigator.clipboard.readText()).trim();
      if (text) setDraft(text);
    } catch {
      input.current?.focus(); // no clipboard access: paste by hand
    }
  }

  const showForm = !saved || editing;
  const pill =
    status.kind === "checking"
      ? { level: "checking", text: "Checking…" }
      : status.kind === "ok"
        ? { level: "ok", text: "Connected" }
        : status.kind === "bad"
          ? { level: "bad", text: saved && !editing ? "Key rejected" : "Not saved" }
          : status.kind === "unknown"
            ? { level: "unknown", text: "Couldn't check" }
            : saved
              ? { level: "unknown", text: "Saved" }
              : { level: "none", text: fallback ? "Built-in key" : "Not set" };

  return (
    <div className="settings-field key-field">
      <div className="key-head">
        <label htmlFor={id}>
          <strong>{title}</strong>
          <span className="catalog-desc">{description}</span>
        </label>
        <span className={`key-pill ${pill.level}`}>
          <span className="key-pill-dot" aria-hidden="true" />
          {pill.text}
        </span>
      </div>

      {!showForm && (
        <div className="key-saved">
          <span className="key-saved-mark" aria-hidden="true">
            🔑
          </span>
          <span className="key-saved-text">Key saved</span>
          <button type="button" className="secondary" onClick={recheck} disabled={status.kind === "checking"}>
            {status.kind === "checking" ? "Checking…" : "Check"}
          </button>
          <button type="button" className="secondary" onClick={() => setEditing(true)}>
            Replace
          </button>
          <button type="button" className="secondary danger" onClick={remove}>
            Remove
          </button>
        </div>
      )}

      {showForm && (
        <>
          {!saved && fallback && <p className="catalog-desc">{fallback}</p>}
          <ol className="key-steps">
            {steps.map((step) => (
              <li key={step}>{step}</li>
            ))}
          </ol>
          <button type="button" className="link" onClick={() => openUrl(site.url)}>
            {site.label} ↗
          </button>
          <div className="key-input">
            <input
              ref={input}
              id={id}
              type={reveal ? "text" : "password"}
              value={draft}
              onChange={(event) => setDraft(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") save();
              }}
              placeholder={placeholder}
              spellCheck={false}
              autoComplete="off"
              autoCapitalize="off"
              autoCorrect="off"
            />
            <button
              type="button"
              className="key-eye"
              onClick={() => setReveal((v) => !v)}
              aria-label={reveal ? "Hide key" : "Show key"}
              title={reveal ? "Hide key" : "Show key"}
            >
              {reveal ? "Hide" : "Show"}
            </button>
            <button type="button" className="secondary" onClick={paste}>
              Paste
            </button>
            <button type="button" onClick={save} disabled={!draft.trim() || status.kind === "checking"}>
              {status.kind === "checking" ? "Checking…" : "Save"}
            </button>
            {editing && (
              <button
                type="button"
                className="secondary"
                onClick={() => {
                  setEditing(false);
                  setDraft("");
                }}
              >
                Cancel
              </button>
            )}
          </div>
        </>
      )}

      {(status.kind === "ok" || status.kind === "bad" || status.kind === "unknown") && (
        <p className={`key-status ${status.kind}`}>{status.text}</p>
      )}
      {footnote && <p className="catalog-desc">{footnote}</p>}
    </div>
  );
}
