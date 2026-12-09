import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { DictionaryInfo } from "./dictionary";
import { CATEGORY_USE, NEEDED_KINDS, kindOf } from "./dictionaryTypes";

type CatalogItem = {
  id: string;
  family: string;
  variant: string;
  category: string;
  description: string;
  size_mb: number;
  url: string;
  /** Suggested while missing: a good starting set (nothing installs by itself). */
  recommended: boolean;
  installed: boolean;
};

type Progress = { key: string; stage: "downloading" | "importing"; progress: number };

type Props = {
  onError: (message: string | null) => void;
  onNotice: (message: string | null) => void;
};

const CATEGORY_ORDER = [
  "Word meanings",
  "Word meanings in Japanese",
  "Names",
  "Kanji",
  "Frequency",
  "Kanji frequency",
  "Pitch accent",
  "Furigana",
];

function formatSize(mb: number): string {
  return mb >= 1 ? `${mb.toFixed(mb >= 10 ? 0 : 1)} MB` : `${Math.max(1, Math.round(mb * 1000))} KB`;
}

function describe(dictionary: DictionaryInfo): string {
  const parts = [];
  if (dictionary.terms) parts.push(`${dictionary.terms.toLocaleString()} terms`);
  if (dictionary.meta) parts.push(`${dictionary.meta.toLocaleString()} frequency/pitch entries`);
  if (dictionary.kanji) parts.push(`${dictionary.kanji.toLocaleString()} kanji`);
  if (dictionary.furigana) parts.push(`${dictionary.furigana.toLocaleString()} words with furigana`);
  return parts.join(" · ");
}

function ProgressBar({ progress }: { progress?: Progress }) {
  if (!progress) return null;
  const label = progress.stage === "downloading" ? "Downloading" : "Importing";
  const value = progress.progress < 0 ? null : Math.round(progress.progress * 100);
  return (
    <div className="dict-progress">
      <div className="progress">
        <div style={{ width: `${value ?? 30}%` }} className={value === null ? "indeterminate" : ""} />
      </div>
      <span className="muted">
        {label}
        {value !== null ? ` ${value}%` : "…"}
      </span>
    </div>
  );
}

type AppSettings = {
  jimaku_api_key?: string | null;
  secondary_language?: string | null;
  machine_translation?: boolean;
  deepl_api_key?: string | null;
  tmdb_api_key?: string | null;
  [internal: string]: unknown;
};

export default function SettingsPage({ onError, onNotice }: Props) {
  const [installed, setInstalled] = useState<DictionaryInfo[]>([]);
  const [catalog, setCatalog] = useState<CatalogItem[]>([]);
  const [showCatalog, setShowCatalog] = useState(false);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [progress, setProgress] = useState<Record<string, Progress>>({});
  const [busy, setBusy] = useState<Set<string>>(new Set());
  /** Catalog URLs downloading from an earlier visit (installs keep going
   * when Settings is closed). */
  const [inFlight, setInFlight] = useState<string[]>([]);
  const [jimakuKey, setJimakuKey] = useState("");
  const [savedKey, setSavedKey] = useState("");
  const [deeplKey, setDeeplKey] = useState("");
  const [savedDeeplKey, setSavedDeeplKey] = useState("");
  const [tmdbKey, setTmdbKey] = useState("");
  const [savedTmdbKey, setSavedTmdbKey] = useState("");
  /** This copy of the app has a TMDB key built in. */
  const [tmdbBuiltin, setTmdbBuiltin] = useState(false);
  /** Every setting as loaded: saving sends them all back, changed or not. */
  const [settings, setSettings] = useState<AppSettings | null>(null);

  useEffect(() => {
    invoke<AppSettings>("get_settings")
      .then((loaded) => {
        setSettings(loaded);
        setJimakuKey(loaded.jimaku_api_key ?? "");
        setSavedKey(loaded.jimaku_api_key ?? "");
        setDeeplKey(loaded.deepl_api_key ?? "");
        setSavedDeeplKey(loaded.deepl_api_key ?? "");
        setTmdbKey(loaded.tmdb_api_key ?? "");
        setSavedTmdbKey(loaded.tmdb_api_key ?? "");
      })
      .catch(() => {});
    invoke<boolean>("tmdb_builtin")
      .then(setTmdbBuiltin)
      .catch(() => {});
  }, []);

  async function saveSettings(change: Partial<AppSettings>, notice: string) {
    if (!settings) return;
    const next = { ...settings, ...change };
    try {
      await invoke("save_settings", { settings: next });
      setSettings(next);
      onNotice(notice);
    } catch (err) {
      onError(String(err));
    }
  }

  async function saveKey() {
    await saveSettings({ jimaku_api_key: jimakuKey.trim() || null }, "Jimaku key saved");
    setSavedKey(jimakuKey.trim());
  }

  async function saveTmdbKey() {
    await saveSettings({ tmdb_api_key: tmdbKey.trim() || null }, "TMDB key saved");
    setSavedTmdbKey(tmdbKey.trim());
  }

  async function saveDeeplKey() {
    await saveSettings({ deepl_api_key: deeplKey.trim() || null }, "DeepL key saved");
    setSavedDeeplKey(deeplKey.trim());
  }

  const reload = useCallback(async () => {
    try {
      const [list, items, downloading] = await Promise.all([
        invoke<DictionaryInfo[]>("dictionary_list"),
        invoke<CatalogItem[]>("dictionary_catalog"),
        invoke<string[]>("dictionary_installing"),
      ]);
      setInstalled(list);
      setCatalog(items);
      setInFlight(downloading);
    } catch (err) {
      onError(String(err));
    }
  }, [onError]);

  useEffect(() => {
    reload();
    const stop = listen<Progress>("dictionary-progress", ({ payload }) =>
      setProgress((current) => ({ ...current, [payload.key]: payload })),
    );
    const changed = listen("dictionaries-changed", () => reload());
    return () => {
      stop.then((unlisten) => unlisten());
      changed.then((unlisten) => unlisten());
    };
  }, [reload]);

  const markBusy = (key: string, on: boolean) =>
    setBusy((current) => {
      const next = new Set(current);
      if (on) next.add(key);
      else next.delete(key);
      return next;
    });

  const clearProgress = (key: string) =>
    setProgress((current) => {
      const next = { ...current };
      delete next[key];
      return next;
    });

  async function install(item: CatalogItem) {
    markBusy(item.url, true);
    onError(null);
    try {
      const info = await invoke<DictionaryInfo>("dictionary_install", { url: item.url });
      onNotice(`Installed ${info.title}`);
    } catch (err) {
      onError(`${item.family} (${item.variant}): ${err}`);
    } finally {
      markBusy(item.url, false);
      clearProgress(item.url);
      await reload();
    }
  }

  /** The suggestion for every kind still missing, one after another. */
  async function installRecommended() {
    for (const item of missingSuggestions.filter((c) => !installing(c.url))) {
      await install(item);
    }
  }

  async function importFile() {
    const picked = await open({
      multiple: true,
      title: "Import Yomitan dictionaries",
      filters: [{ name: "Yomitan dictionary", extensions: ["zip"] }],
    });
    const paths = Array.isArray(picked) ? picked : picked ? [picked] : [];
    for (const path of paths) {
      markBusy(path, true);
      try {
        const info = await invoke<DictionaryInfo>("dictionary_import_file", { path });
        onNotice(`Imported ${info.title}`);
      } catch (err) {
        onError(`${path.split(/[\\/]/).pop()}: ${err}`);
      } finally {
        markBusy(path, false);
        clearProgress(path);
        await reload();
      }
    }
  }

  async function run(action: Promise<unknown>) {
    try {
      await action;
    } catch (err) {
      onError(String(err));
    }
    await reload();
  }

  async function remove(dictionary: DictionaryInfo) {
    if (!window.confirm(`Remove ${dictionary.title}?`)) return;
    markBusy(String(dictionary.id), true);
    await run(invoke("dictionary_delete", { id: dictionary.id }));
    markBusy(String(dictionary.id), false);
  }

  /** category → family → variants, in catalog order. */
  const grouped = useMemo(() => {
    const categories = new Map<string, Map<string, CatalogItem[]>>();
    for (const item of catalog) {
      const families = categories.get(item.category) ?? new Map<string, CatalogItem[]>();
      families.set(item.family, [...(families.get(item.family) ?? []), item]);
      categories.set(item.category, families);
    }
    const order = [...CATEGORY_ORDER, ...[...categories.keys()].filter((c) => !CATEGORY_ORDER.includes(c))];
    return order
      .filter((c) => categories.has(c))
      .map((c) => [c, [...categories.get(c)!.entries()]] as const);
  }, [catalog]);

  const toggleFamily = (family: string) =>
    setExpanded((current) => {
      const next = new Set(current);
      if (next.has(family)) next.delete(family);
      else next.add(family);
      return next;
    });

  const installing = (url: string) => busy.has(url) || inFlight.includes(url);

  const installButton = (item: CatalogItem) =>
    item.installed ? (
      <span className="badge ok">Installed</span>
    ) : (
      <button className="play" disabled={installing(item.url)} onClick={() => install(item)}>
        {installing(item.url) ? "Installing…" : "Install"}
      </button>
    );

  /** Catalog category of an installed dictionary (when it came from the catalog). */
  const categoryOf = (d: DictionaryInfo) => catalog.find((c) => c.url === d.source_url)?.category;
  /** What mining needs, kind by kind: which dictionaries provide it, else the suggestion. */
  const kinds = NEEDED_KINDS.map((kind) => ({
    kind,
    providers: installed.filter((d) => d.enabled && kind.provides(d, categoryOf(d))),
    turnedOff: installed.some((d) => !d.enabled && kind.provides(d, categoryOf(d))),
    suggestion: catalog.find((c) => c.id === kind.recommended),
  }));
  const missingSuggestions = kinds
    .filter(({ providers, suggestion }) => providers.length === 0 && suggestion && !suggestion.installed)
    .map(({ suggestion }) => suggestion!);
  const importing = [...busy].filter((key) => !key.startsWith("http") && !/^\d+$/.test(key));

  return (
    <>
      <section className="settings-block">
        <h2>Subtitles</h2>
        <div className="settings-field">
          <label htmlFor="jimaku-key">
            <strong>Jimaku API key (optional)</strong>
            <span className="catalog-desc">Japanese subtitles download automatically without it; a key adds Jimaku's results.</span>
          </label>
          <div className="install-bar">
            <input
              id="jimaku-key"
              type="password"
              value={jimakuKey}
              onChange={(event) => setJimakuKey(event.target.value)}
              placeholder="Paste your key"
              spellCheck={false}
            />
            <button type="button" disabled={jimakuKey.trim() === savedKey} onClick={saveKey}>
              Save
            </button>
          </div>
          <button className="link" onClick={() => openUrl("https://jimaku.cc/account")}>
            Get a free key at jimaku.cc → Account
          </button>
        </div>

        <div className="settings-field">
          <label className="settings-check">
            <input
              type="checkbox"
              checked={settings?.machine_translation ?? true}
              disabled={!settings}
              onChange={(event) =>
                saveSettings(
                  { machine_translation: event.target.checked },
                  event.target.checked ? "Machine translation on" : "Machine translation off",
                )
              }
            />
            <span>
              <strong>Machine-translate when no second subtitles exist</strong>
              <span className="catalog-desc">
                When there are no real subtitles in the language picked in the player's Translation panel, the Japanese is
                translated with Google Translate's free web service (unofficial, may stop working). A DeepL key below
                takes over if it does.
              </span>
            </span>
          </label>
        </div>

        <div className="settings-field">
          <label htmlFor="deepl-key">
            <strong>DeepL API key (optional)</strong>
            <span className="catalog-desc">Used for machine translation when Google Translate doesn't work.</span>
          </label>
          <div className="install-bar">
            <input
              id="deepl-key"
              type="password"
              value={deeplKey}
              onChange={(event) => setDeeplKey(event.target.value)}
              placeholder="Paste your key"
              spellCheck={false}
            />
            <button type="button" disabled={deeplKey.trim() === savedDeeplKey} onClick={saveDeeplKey}>
              Save
            </button>
          </div>
          <button className="link" onClick={() => openUrl("https://www.deepl.com/pro-api")}>
            Get a free key at deepl.com (500,000 characters a month)
          </button>
        </div>
      </section>

      <section className="settings-block">
        <h2>Show info</h2>
        <div className="settings-field">
          <label htmlFor="tmdb-key">
            <strong>TMDB API key{tmdbBuiltin ? " (optional)" : ""}</strong>
            <span className="catalog-desc">
              {tmdbBuiltin
                ? "Kotoba has a key built in. Paste your own to use it instead."
                : "Finds lesser-known Japanese dramas, variety shows and films, with their episode lists."}
            </span>
          </label>
          <div className="install-bar">
            <input
              id="tmdb-key"
              type="password"
              value={tmdbKey}
              onChange={(event) => setTmdbKey(event.target.value)}
              placeholder="Paste your API key or read access token"
              spellCheck={false}
            />
            <button type="button" disabled={tmdbKey.trim() === savedTmdbKey} onClick={saveTmdbKey}>
              Save
            </button>
          </div>
          <button className="link" onClick={() => openUrl("https://www.themoviedb.org/settings/api")}>
            Get a free key at themoviedb.org → Settings → API
          </button>
          <p className="catalog-desc">This product uses the TMDB API but is not endorsed or certified by TMDB.</p>
        </div>
      </section>

      <section className="hero compact">
        <div>
          <p className="eyebrow">Settings</p>
          <h2>Dictionaries</h2>
          <p className="hero-sub">
            Hover a subtitle to look words up. Kotoba reads Yomitan-format dictionaries: pick from
            the list, or import any Yomitan <code>.zip</code> you already have. Nothing is installed
            for you: the recommended ones below are a good start, and any others work just as well.
          </p>
        </div>
      </section>

      <div className="settings-actions">
        <button className="play" onClick={() => setShowCatalog(true)}>
          ＋ Add dictionary
        </button>
        <button className="ghost" onClick={importFile}>
          Import .zip…
        </button>
      </div>

      <section className="kinds">
        <div className="kinds-head">
          <span>
            <strong>What Kotoba needs</strong>
            <span className="muted"> · any dictionary of each kind works; the recommended one is a good default</span>
          </span>
          {missingSuggestions.length > 1 && (
            <button
              className="play"
              onClick={installRecommended}
              disabled={missingSuggestions.every((c) => installing(c.url))}
            >
              Install all recommended ({formatSize(missingSuggestions.reduce((sum, c) => sum + c.size_mb, 0))})
            </button>
          )}
        </div>
        {kinds.map(({ kind, providers, turnedOff, suggestion }) => (
          <div key={kind.key} className={`kind-row${providers.length ? " ok" : ""}`}>
            <span className="kind-mark" aria-hidden>
              {providers.length ? "✓" : "○"}
            </span>
            <div className="kind-main">
              <strong>{kind.label}</strong>
              <span className="catalog-desc">{kind.use}</span>
            </div>
            <div className="kind-status">
              {providers.length > 0 ? (
                <span>{providers.map((d) => d.title).join(", ")}</span>
              ) : (
                <>
                  {suggestion && (
                    <div className="kind-suggestion">
                      <span className="muted">
                        Recommended: {suggestion.family}
                        {suggestion.variant !== "—" ? ` · ${suggestion.variant}` : ""} ({formatSize(suggestion.size_mb)})
                      </span>
                      {installButton(suggestion)}
                    </div>
                  )}
                  <span className="muted">
                    {turnedOff ? "Installed but turned off. " : ""}Or any “{kind.categories.join("” / “")}” dictionary
                    from Add dictionary.
                  </span>
                  {suggestion && <ProgressBar progress={progress[suggestion.url]} />}
                </>
              )}
            </div>
          </div>
        ))}
      </section>

      {importing.map((key) => (
        <div key={key} className="dict-row">
          <div className="dict-row-main">
            <strong>{key.split(/[\\/]/).pop()}</strong>
            <ProgressBar progress={progress[key] ?? { key, stage: "importing", progress: -1 }} />
          </div>
        </div>
      ))}

      <section className="dict-list">
        {installed.length > 1 && (
          <p className="dict-order-note">
            Order matters: when several dictionaries have the same word, the one higher in the list shows
            first in the popup, and its reading and definition go on word cards. Use ↑ ↓ to rearrange.
          </p>
        )}
        {installed.length === 0 && importing.length === 0 && (
          <div className="empty" onClick={() => setShowCatalog(true)}>
            <div className="empty-mark">辞</div>
            <h3>No dictionaries yet</h3>
            <p>
              Add at least one word meanings dictionary (Jitendex for English, JMdict for Spanish
              and others). A frequency list sorts results by how common words are.
            </p>
          </div>
        )}

        {installed.map((dictionary, index) => {
          return (
          <article key={dictionary.id} className={`dict-row${dictionary.enabled ? "" : " disabled"}`}>
            <div className="dict-order">
              <button
                className="ghost"
                disabled={index === 0}
                onClick={() => run(invoke("dictionary_move", { id: dictionary.id, direction: -1 }))}
                title="Higher priority"
              >
                ↑
              </button>
              <button
                className="ghost"
                disabled={index === installed.length - 1}
                onClick={() => run(invoke("dictionary_move", { id: dictionary.id, direction: 1 }))}
                title="Lower priority"
              >
                ↓
              </button>
            </div>
            <div className="dict-row-main">
              <div className="catalog-title">
                <strong>{dictionary.title}</strong>
                <span className="badge">{kindOf(dictionary, categoryOf(dictionary))}</span>
              </div>
              {catalog.find((c) => c.url === dictionary.source_url) && (
                <span className="catalog-desc">
                  {catalog.find((c) => c.url === dictionary.source_url)!.description}
                </span>
              )}
              <span className="muted">
                {describe(dictionary)}
                {dictionary.revision ? ` · ${dictionary.revision}` : ""}
              </span>
              {dictionary.attribution && <span className="dict-attribution">{dictionary.attribution}</span>}
            </div>
            <>
                <label className="switch" title={dictionary.enabled ? "Enabled" : "Disabled"}>
                  <input
                    type="checkbox"
                    checked={dictionary.enabled}
                    onChange={(event) =>
                      run(invoke("dictionary_set_enabled", { id: dictionary.id, enabled: event.target.checked }))
                    }
                  />
                  <span />
                </label>
                <button
                  className="ghost danger"
                  disabled={busy.has(String(dictionary.id))}
                  onClick={() => remove(dictionary)}
                >
                  {busy.has(String(dictionary.id)) ? "Removing…" : "Remove"}
                </button>
            </>
          </article>
          );
        })}
      </section>

      {showCatalog && (
        <div className="sheet-backdrop" onClick={() => setShowCatalog(false)}>
          <div className="sheet wide catalog-sheet" onClick={(event) => event.stopPropagation()}>
            <header className="sheet-head">
              <div>
                <h2>Add dictionary</h2>
              </div>
              <button className="ghost" onClick={() => setShowCatalog(false)}>
                Close
              </button>
            </header>

            {grouped.map(([category, families]) => (
              <section key={category} className="catalog-group">
                <h3>{category}</h3>
                {CATEGORY_USE[category] && <p className="catalog-desc catalog-use">{CATEGORY_USE[category]}</p>}
                {families.map(([family, variants]) => {
                  if (variants.length === 1) {
                    const item = variants[0];
                    return (
                      <div key={family} className="catalog-item">
                        <div className="dict-row-main">
                          <div className="catalog-title">
                            <strong>{family}</strong>
                            <span className="muted">{formatSize(item.size_mb)}</span>
                            {item.recommended && <span className="badge">recommended</span>}
                          </div>
                          <span className="catalog-desc">{item.description}</span>
                          <ProgressBar progress={progress[item.url]} />
                        </div>
                        {installButton(item)}
                      </div>
                    );
                  }
                  const open = expanded.has(family);
                  const installedCount = variants.filter((v) => v.installed).length;
                  return (
                    <div key={family} className="catalog-family">
                      <button className="catalog-item catalog-toggle" onClick={() => toggleFamily(family)}>
                        <div className="catalog-title">
                          <span className="chevron">{open ? "▾" : "▸"}</span>
                          <strong>{family}</strong>
                          <span className="muted">{variants.length} options</span>
                          {installedCount > 0 && <span className="badge ok">{installedCount} installed</span>}
                          {variants.some((v) => v.recommended) && <span className="badge">recommended</span>}
                        </div>
                        <span className="catalog-desc">{variants[0].description}</span>
                      </button>
                      {open &&
                        variants.map((item) => (
                          <div key={item.id} className="catalog-item catalog-variant">
                            <div className="dict-row-main">
                              <div className="catalog-title">
                                <span>{item.variant}</span>
                                <span className="muted">{formatSize(item.size_mb)}</span>
                              </div>
                              <ProgressBar progress={progress[item.url]} />
                            </div>
                            {installButton(item)}
                          </div>
                        ))}
                    </div>
                  );
                })}
              </section>
            ))}

            <p className="muted catalog-foot">
              Other Yomitan dictionaries:{" "}
              <button
                className="link"
                onClick={() => {
                  setShowCatalog(false);
                  importFile();
                }}
              >
                Import .zip…
              </button>
            </p>
          </div>
        </div>
      )}
    </>
  );
}
