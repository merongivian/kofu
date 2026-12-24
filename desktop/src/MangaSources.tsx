import { useCallback, useEffect, useMemo, useState } from "react";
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

/** The Sources page's manga part: the Japanese sources of the Aidoku
 * community's list, to install and remove. */
export default function MangaSources({ onError, onNotice }: Props) {
  const [lists, setLists] = useState<SourceList[] | null>(null);
  const [installed, setInstalled] = useState<InstalledSource[]>([]);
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

  // Every source offered (the newest version if one shows twice), plus
  // installed ones the list doesn't offer any more.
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
          <p className="hero-sub">Japanese sources from the Aidoku community list. Browse installed ones in the Manga section.</p>
        </div>
      </section>

      {lists?.map((list) =>
        list.error ? (
          <p key={list.url} className="muted">
            Couldn't read the source list: {list.error}
          </p>
        ) : null,
      )}

      {lists === null && <p className="muted">Loading sources…</p>}

      {lists !== null && shown.length === 0 && orphans.length === 0 && (
        <div className="empty empty-list">
            <div className="empty-mark">本</div>
            <h3>No sources</h3>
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
                <span className="muted">v{source.version} · no longer in the list</span>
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
