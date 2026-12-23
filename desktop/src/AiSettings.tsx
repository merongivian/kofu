import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import GlassSelect from "./GlassSelect";

/** A service Settings offers (see `ai::PRESETS`). */
type Preset = { id: string; name: string; model: string; models: string[]; key_url: string; note: string; keyless: boolean };

/** A service the user added. */
export type AiProvider = { kind: string; key: string; model: string; base_url?: string | null };

type KeyCheck = { valid: boolean | null; message: string };
type Status = { kind: "checking" } | { kind: "ok" | "bad" | "unknown"; text: string };

type Props = {
  /** The services, in the order they're tried. */
  providers: AiProvider[];
  onSave: (providers: AiProvider[], notice: string) => Promise<void>;
};

async function check(provider: AiProvider): Promise<Status> {
  try {
    const result = await invoke<KeyCheck>("ai_check", { provider });
    if (result.valid === true) return { kind: "ok", text: result.message };
    if (result.valid === false) return { kind: "bad", text: result.message };
    return { kind: "unknown", text: result.message };
  } catch (err) {
    return { kind: "unknown", text: String(err) };
  }
}

/**
 * Settings: the AI services that explain subtitle lines and manga text (Ask AI),
 * in the order they're tried: when one fails (key, limits, busy), the next.
 * Keys aren't shown again once saved. Checking asks the service a tiny
 * question, so it's only done when saving or asked (not on every visit).
 */
export default function AiSettings({ providers, onSave }: Props) {
  const [presets, setPresets] = useState<Preset[]>([]);
  /** Row being edited (its index), or "new" for the add form. */
  const [editing, setEditing] = useState<number | "new" | null>(null);
  const [status, setStatus] = useState<Record<number, Status>>({});

  useEffect(() => {
    invoke<Preset[]>("ai_presets")
      .then(setPresets)
      .catch(() => {});
  }, []);

  const presetOf = (kind: string) => presets.find((p) => p.id === kind);
  const nameOf = (p: AiProvider) => presetOf(p.kind)?.name ?? p.kind;
  const modelOf = (p: AiProvider) => p.model.trim() || presetOf(p.kind)?.model || "";

  async function move(index: number, by: -1 | 1) {
    const next = [...providers];
    const [item] = next.splice(index, 1);
    next.splice(index + by, 0, item);
    setStatus({});
    await onSave(next, "Order saved");
  }

  async function remove(index: number) {
    const name = nameOf(providers[index]);
    setStatus({});
    setEditing(null);
    await onSave(
      providers.filter((_, i) => i !== index),
      `${name} removed`,
    );
  }

  async function recheck(index: number) {
    setStatus((s) => ({ ...s, [index]: { kind: "checking" } }));
    const result = await check(providers[index]);
    setStatus((s) => ({ ...s, [index]: result }));
  }

  /** Save a new or edited service, once it answers (a rejected key or a
   * model it doesn't have isn't saved). */
  async function save(provider: AiProvider, index: number | "new"): Promise<Status> {
    const result = await check(provider);
    if (result.kind === "bad") return result;
    const next = index === "new" ? [...providers, provider] : providers.map((p, i) => (i === index ? provider : p));
    const at = index === "new" ? providers.length : index;
    await onSave(next, `${nameOf(provider)} saved`);
    setStatus((s) => ({
      ...s,
      [at]: result.kind === "unknown" ? { kind: "unknown", text: `Saved, but it didn't answer: ${result.text}` } : result,
    }));
    setEditing(null);
    return result;
  }

  return (
    <div className="settings-field key-field ai-settings">
      <div className="key-head">
        <div>
          <strong>AI explanations (optional)</strong>
          <span className="catalog-desc">
            On a subtitle line or a manga bubble, Ask AI explains it piece by piece, with its grammar, then translates it. Add one
            or more services; if the first doesn't answer, the next is tried. Without one, Ask AI shows Google
            Translate (or DeepL).
          </span>
        </div>
      </div>

      {providers.length > 0 && (
        <ol className="ai-list">
          {providers.map((provider, index) => {
            const s = status[index];
            const pill =
              s?.kind === "checking"
                ? { level: "checking", text: "Checking…" }
                : s?.kind === "ok"
                  ? { level: "ok", text: "Connected" }
                  : s?.kind === "bad"
                    ? { level: "bad", text: "Not working" }
                    : s?.kind === "unknown"
                      ? { level: "unknown", text: "Couldn't check" }
                      : { level: "unknown", text: "Saved" };
            return (
              <li key={`${provider.kind}-${index}`} className="ai-row">
                {/* Order, as in the dictionaries list: up and down, on the left. */}
                <div className="dict-order">
                  <button type="button" className="ghost" onClick={() => move(index, -1)} disabled={index === 0} title="Try earlier">
                    ↑
                  </button>
                  <button
                    type="button"
                    className="ghost"
                    onClick={() => move(index, 1)}
                    disabled={index === providers.length - 1}
                    title="Try later"
                  >
                    ↓
                  </button>
                </div>
                <div className="ai-row-main">
                <div className="ai-row-head">
                  <span className="ai-rank">{index + 1}</span>
                  <span className="ai-name">
                    <strong>{nameOf(provider)}</strong>
                    <span className="muted">{modelOf(provider)}</span>
                  </span>
                  <span className={`key-pill ${pill.level}`}>
                    <span className="key-pill-dot" aria-hidden="true" />
                    {pill.text}
                  </span>
                </div>
                {editing === index ? (
                  <ProviderForm
                    presets={presets}
                    initial={provider}
                    onSave={(p) => save(p, index)}
                    onCancel={() => setEditing(null)}
                  />
                ) : (
                  <div className="key-saved">
                    <span className="key-saved-text" />
                    <button type="button" className="secondary" onClick={() => recheck(index)} disabled={s?.kind === "checking"}>
                      Check
                    </button>
                    <button type="button" className="secondary" onClick={() => setEditing(index)}>
                      Edit
                    </button>
                    <button type="button" className="secondary danger" onClick={() => remove(index)}>
                      Remove
                    </button>
                  </div>
                )}
                {s && s.kind !== "checking" && <p className={`key-status ${s.kind}`}>{s.text}</p>}
                </div>
              </li>
            );
          })}
        </ol>
      )}

      {editing === "new" ? (
        <ProviderForm presets={presets} onSave={(p) => save(p, "new")} onCancel={() => setEditing(null)} />
      ) : (
        <div>
          <button type="button" className="secondary" onClick={() => setEditing("new")} disabled={!presets.length}>
            ＋ Add AI service
          </button>
        </div>
      )}
    </div>
  );
}

/** Adding a service, or changing one: which, its key, its model. */
function ProviderForm({
  presets,
  initial,
  onSave,
  onCancel,
}: {
  presets: Preset[];
  initial?: AiProvider;
  onSave: (provider: AiProvider) => Promise<Status>;
  onCancel: () => void;
}) {
  const [kind, setKind] = useState(initial?.kind ?? presets[0]?.id ?? "gemini");
  /** Editing: the saved key, hidden unless Show is tapped. */
  const [key, setKey] = useState(initial?.key ?? "");
  const [model, setModel] = useState(initial?.model ?? "");
  const [baseUrl, setBaseUrl] = useState(initial?.base_url ?? "");
  const [reveal, setReveal] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const keyInput = useRef<HTMLInputElement>(null);
  const preset = presets.find((p) => p.id === kind);
  const needsKey = !preset?.keyless;
  const custom = kind === "custom";

  useEffect(() => {
    keyInput.current?.focus();
  }, []);

  async function paste() {
    try {
      const text = (await navigator.clipboard.readText()).trim();
      if (text) setKey(text);
    } catch {
      keyInput.current?.focus(); // no clipboard access: paste by hand
    }
  }

  async function submit() {
    if (needsKey && !key.trim()) return;
    if (custom && !baseUrl.trim()) {
      setError("Type the server's address, e.g. http://192.168.1.10:11434/v1");
      return;
    }
    if (custom && !model.trim()) {
      setError("Type the model's name.");
      return;
    }
    setBusy(true);
    setError(null);
    const provider: AiProvider = {
      kind,
      key: key.trim(),
      model: model.trim(),
      base_url: custom ? baseUrl.trim() : null,
    };
    const result = await onSave(provider);
    setBusy(false);
    if (result.kind === "bad") setError(`It didn't work: ${result.text}. Nothing was saved.`);
  }

  return (
    <div className="ai-form">
      {!initial && (
        <label className="ai-form-row">
          <span>Service</span>
          <GlassSelect value={kind} onChange={(event) => setKind(event.target.value)}>
            {presets.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name} — {p.note}
              </option>
            ))}
          </GlassSelect>
        </label>
      )}
      {preset?.key_url && (
        <button type="button" className="link" onClick={() => openUrl(preset.key_url)}>
          Get a {preset.name} key ↗
        </button>
      )}
      {custom && (
        <label className="ai-form-row">
          <span>Address</span>
          <input
            value={baseUrl}
            onChange={(event) => setBaseUrl(event.target.value)}
            placeholder="http://192.168.1.10:11434/v1"
            spellCheck={false}
            autoCapitalize="off"
            autoCorrect="off"
          />
        </label>
      )}
      <div className="key-input">
        <input
          ref={keyInput}
          type={reveal ? "text" : "password"}
          value={key}
          onChange={(event) => setKey(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") submit();
          }}
          placeholder={preset?.keyless ? "API key (if it needs one)" : "Paste your key"}
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="off"
          autoCorrect="off"
        />
        <button type="button" className="key-eye" onClick={() => setReveal((v) => !v)}>
          {reveal ? "Hide" : "Show"}
        </button>
        <button type="button" className="secondary" onClick={paste}>
          Paste
        </button>
      </div>
      <label className="ai-form-row">
        <span>Model</span>
        <input
          value={model}
          onChange={(event) => setModel(event.target.value)}
          placeholder={preset?.model || "model name"}
          list={`ai-models-${kind}`}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
        />
        <datalist id={`ai-models-${kind}`}>
          {preset?.models.map((m) => <option key={m} value={m} />)}
        </datalist>
      </label>
      <div className="key-saved">
        <span className="key-saved-text" />
        <button type="button" className="secondary" onClick={onCancel}>
          Cancel
        </button>
        <button type="button" onClick={submit} disabled={busy || (needsKey && !key.trim())}>
          {busy ? "Checking…" : "Save"}
        </button>
      </div>
      {error && <p className="key-status bad">{error}</p>}
    </div>
  );
}
