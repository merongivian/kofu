import { useCallback, useEffect, useMemo, useState, type FormEvent } from "react";
import { invoke } from "@tauri-apps/api/core";

/** A source a list offers (see `manga_sources`). */
type ListedSource = {
  id: string;
  name: string;
  version: number;
  download_url: string;
  icon_url: string | null;
  languages: string[];
  /** 0 safe, 1 some mature content, 2 adult. */
  content_rating: number;
  list: string;
};
type SourceList = { url: string; name: string; sources: ListedSource[]; error: string | null };
type InstalledSource = {
  id: string;
  name: string;
  version: number;
  languages: string[];
  content_rating: number;
  url: string | null;
  list: string;
};

type Props = { onError: (message: string) => void; onNotice: (message: string) => void };

/** The Sources page's manga part: source lists the user adds (Aidoku
 * format) and the Japanese sources installed from them. */
export default function MangaSources({ onError, onNotice }: Props) {
  const [lists, setLists] = useState<SourceList[] | null>(null);
  const [installed, setInstalled] = useState<InstalledSource[]>([]);
  const [listUrl, setListUrl] = useState("");
  const [adding, setAdding] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);

  const reload = useCallback(async () => {
    try {
      const [fresh, have] = await Promise.all([
        invoke<SourceList[]>("manga_source_lists"),
        invoke<InstalledSource[]>("manga_sources_installed"),
      ]);
      setLists(fresh);
      setInstalled(have);
    } catch (err) {
      onError(String(err));
    }
  }, [onError]);

  useEffect(() => {
    reload();
  }, [reload]);

  async function addList(event: FormEvent) {
    event.preventDefault();
    setAdding(true);
    try {
      const list = await invoke<SourceList>("manga_source_list_add", { url: listUrl });
      onNotice(`Added ${list.name}: ${list.sources.length} Japanese source${list.sources.length === 1 ? "" : "s"}`);
      setListUrl("");
      await reload();
    } catch (err) {
      onError(String(err));
    } finally {
      setAdding(false);
    }
  }

  async function act(id: string, action: () => Promise<unknown>, done: string) {
    setBusy(id);
    try {
      await action();
      onNotice(done);
    } catch (err) {
      onError(String(err));
    } finally {
      setBusy(null);
      reload();
    }
  }

  // Every source offered (the newest version when lists overlap), plus
  // installed ones no list offers any more.
  const offered = useMemo(() => {
    const byId = new Map<string, ListedSource>();
    for (const list of lists ?? []) {
      for (const source of list.sources) {
        const seen = byId.get(source.id);
        if (!seen || source.version > seen.version) byId.set(source.id, source);
      }
    }
    return [...byId.values()].sort((a, b) => a.name.localeCompare(b.name, "ja"));
  }, [lists]);
  const installedIds = new Map(installed.map((s) => [s.id, s]));
  const shown = offered;
  const orphans = installed.filter((s) => !offered.some((o) => o.id === s.id));

  return (
    <section className="manga-sources">
      <section className="hero compact">
        <div>
          <p className="eyebrow">Manga</p>
          <h2>Manga sources</h2>
          <p className="hero-sub">
            Add a source list (Aidoku format, an <code>index.min.json</code> address) to get its Japanese sources. Browse
            and download from installed sources in the Manga section.
          </p>
        </div>
      </section>

      <form className="install-bar" onSubmit={addList}>
        <input
          value={listUrl}
          onChange={(event) => setListUrl(event.target.value)}
          placeholder="https://…/index.min.json"
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
        />
        <button type="submit" disabled={adding || !listUrl.trim()}>
          {adding ? "Adding…" : "Add list"}
        </button>
      </form>

      {lists && lists.length > 0 && (
        <div className="source-lists">
          {lists.map((list) => (
            <div key={list.url} className="source-list-row">
              <div>
                <strong>{list.name}</strong>
                <span className="muted">
                  {list.error ? ` · couldn't read it: ${list.error}` : ` · ${list.sources.length} Japanese`}
                </span>
                <p className="addon-url" title={list.url}>{list.url}</p>
              </div>
              <button
                className="ghost"
                onClick={() => act(list.url, () => invoke("manga_source_list_remove", { url: list.url }), `Removed ${list.name}`)}
              >
                Remove
              </button>
            </div>
          ))}
        </div>
      )}

      {lists && lists.length === 0 && installed.length === 0 && (
        <div className="empty">
          <div className="empty-mark">本</div>
          <h3>No manga sources</h3>
          <p>Paste a source list address above. Kofu comes with none.</p>
        </div>
      )}

      {(shown.length > 0 || orphans.length > 0) && (
        <div className="manga-source-grid">
          {shown.map((source) => {
            const have = installedIds.get(source.id);
            const update = have && source.version > have.version;
            return (
              <article key={source.id} className={`manga-source${have ? " installed" : ""}`}>
                {source.icon_url ? <img src={source.icon_url} alt="" className="manga-source-icon" /> : <span className="manga-source-icon" />}
                <div className="manga-source-text">
                  <strong>{source.name}</strong>
                  <span className="muted">
                    {source.languages.length > 1 ? "Several languages" : "Japanese"}
                    {source.content_rating === 1 ? " · mature" : source.content_rating >= 2 ? " · 18+" : ""}
                    {have ? ` · v${have.version}` : ""}
                  </span>
                </div>
                <div className="manga-source-actions">
                  {(!have || update) && (
                    <button
                      className="play small"
                      disabled={busy === source.id}
                      onClick={() =>
                        act(source.id, () => invoke("manga_source_install", { source }), `${update ? "Updated" : "Installed"} ${source.name}`)
                      }
                    >
                      {busy === source.id ? "…" : update ? `Update to v${source.version}` : "Install"}
                    </button>
                  )}
                  {have && (
                    <button
                      className="ghost"
                      disabled={busy === source.id}
                      onClick={() => act(source.id, () => invoke("manga_source_uninstall", { id: source.id }), `Removed ${source.name}`)}
                    >
                      Remove
                    </button>
                  )}
                </div>
              </article>
            );
          })}
          {orphans.map((source) => (
            <article key={source.id} className="manga-source installed">
              <span className="manga-source-icon" />
              <div className="manga-source-text">
                <strong>{source.name}</strong>
                <span className="muted">v{source.version} · no longer in your lists</span>
              </div>
              <div className="manga-source-actions">
                <button
                  className="ghost"
                  disabled={busy === source.id}
                  onClick={() => act(source.id, () => invoke("manga_source_uninstall", { id: source.id }), `Removed ${source.name}`)}
                >
                  Remove
                </button>
              </div>
            </article>
          ))}
        </div>
      )}

    </section>
  );
}
