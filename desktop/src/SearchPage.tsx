import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { PosterArt } from "./PosterArt";
import type { MetaPreview, SearchGroup } from "./types";

type Props = {
  query: string;
  /** Results already fetched by the search box, to avoid a second round trip. */
  prefetched: SearchGroup[] | null;
  onOpen: (meta: MetaPreview) => void;
};

/** One horizontally scrolling row of posters, with arrow buttons. */
function Row({ group, onOpen }: { group: SearchGroup; onOpen: (meta: MetaPreview) => void }) {
  const track = useRef<HTMLDivElement>(null);
  const scroll = (direction: number) =>
    track.current?.scrollBy({ left: direction * track.current.clientWidth * 0.85, behavior: "smooth" });

  return (
    <section className="result-row">
      <header>
        <h3>
          {group.catalog.name}
          <span className="result-count">{group.metas.length}</span>
        </h3>
        <span className="muted">{group.catalog.addon_name}</span>
        <div className="row-arrows">
          <button className="ghost" onClick={() => scroll(-1)} aria-label="Scroll left">
            ‹
          </button>
          <button className="ghost" onClick={() => scroll(1)} aria-label="Scroll right">
            ›
          </button>
        </div>
      </header>
      <div className="row-track" ref={track}>
        {group.metas.map((meta) => (
          <button key={`${meta.type}-${meta.id}`} className="poster" onClick={() => onOpen(meta)} title={meta.name}>
            <PosterArt name={meta.name} poster={meta.poster} />
            <div className="poster-meta">
              <strong>{meta.name}</strong>
              <span>{meta.releaseInfo ?? meta.type}</span>
            </div>
          </button>
        ))}
      </div>
    </section>
  );
}

export default function SearchPage({ query, prefetched, onOpen }: Props) {
  const [groups, setGroups] = useState<SearchGroup[] | null>(prefetched);
  const [loading, setLoading] = useState(!prefetched);

  useEffect(() => {
    if (prefetched) {
      setGroups(prefetched);
      setLoading(false);
      return;
    }
    let alive = true;
    setLoading(true);
    invoke<SearchGroup[]>("search_all", { query })
      .then((found) => alive && setGroups(found))
      .catch(() => alive && setGroups([]))
      .finally(() => alive && setLoading(false));
    return () => {
      alive = false;
    };
  }, [query, prefetched]);

  const total = groups?.reduce((sum, g) => sum + g.metas.length, 0) ?? 0;

  return (
    <>
      <section className="search-hero">
        <p className="eyebrow">Search</p>
        <h2>“{query}”</h2>
        <p className="muted">
          {loading ? "Searching every catalog…" : `${total} titles in ${groups?.length ?? 0} catalogs`}
        </p>
      </section>

      {loading && !groups && (
        <div className="result-skeleton">
          {Array.from({ length: 3 }, (_, i) => (
            <div key={i} className="skeleton-row">
              {Array.from({ length: 6 }, (_, j) => (
                <span key={j} />
              ))}
            </div>
          ))}
        </div>
      )}

      {!loading && groups?.length === 0 && (
        <div className="empty">
          <div className="empty-mark">∅</div>
          <h3>Nothing found</h3>
          <p>Try the original Japanese title or its romaji, e.g. “Hanzawa Naoki” or 半沢直樹.</p>
        </div>
      )}

      {groups?.map((group) => (
        <Row key={`${group.catalog.base_url}|${group.catalog.ty}|${group.catalog.id}`} group={group} onOpen={onOpen} />
      ))}
    </>
  );
}
