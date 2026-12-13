import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { SourceManga } from "./MangaBrowse";

type InstalledSource = { id: string; name: string };
type PageResult = { entries: SourceManga[]; has_next_page: boolean };
/** One source's answers to the words typed. */
type Group = { source: InstalledSource; entries: SourceManga[] };

type Item = { kind: "manga"; source: string; manga: SourceManga } | { kind: "all" };

/** Results shown per source in the box. */
const PER_SOURCE = 5;

/**
 * The Manga page's search bar, like Video's: results from every installed
 * source in a box under it as you type (a little after you stop, so the
 * sources aren't asked for every letter); Enter (or See all) shows them
 * all in the page.
 */
export default function MangaSearch({
  onOpen,
  onSeeAll,
}: {
  onOpen: (source: string, manga: SourceManga) => void;
  /** Enter / See all: the results in the page (empty: back to listings). */
  onSeeAll: (query: string) => void;
}) {
  const [text, setText] = useState("");
  const [open, setOpen] = useState(false);
  const [sources, setSources] = useState<InstalledSource[]>([]);
  const [groups, setGroups] = useState<Group[] | null>(null);
  const [loading, setLoading] = useState(false);
  /** Highlighted row; -1 = none, so Enter shows all the results. */
  const [active, setActive] = useState(-1);
  const input = useRef<HTMLInputElement>(null);
  const sequence = useRef(0);
  const query = text.trim();

  useEffect(() => {
    invoke<InstalledSource[]>("manga_sources_installed")
      .then(setSources)
      .catch(() => {});
  }, []);

  // Live results, after a pause in typing; late answers for older words
  // are dropped. Every source at once, each showing as it answers.
  useEffect(() => {
    const seq = ++sequence.current;
    if (query.length < 2 || !sources.length) {
      setGroups(null);
      setLoading(false);
      return;
    }
    setLoading(true);
    const timer = window.setTimeout(() => {
      setGroups([]);
      let pending = sources.length;
      for (const source of sources) {
        invoke<PageResult>("manga_browse", { id: source.id, query, listing: null, page: 1 })
          .then((result) => {
            if (seq !== sequence.current || !result.entries.length) return;
            setGroups((current) => [...(current ?? []), { source, entries: result.entries }]);
          })
          .catch(() => {})
          .finally(() => {
            pending -= 1;
            if (seq === sequence.current && pending === 0) setLoading(false);
          });
      }
    }, 450);
    return () => window.clearTimeout(timer);
  }, [query, sources]);

  const items: Item[] = useMemo(() => {
    const list: Item[] = (groups ?? []).flatMap((group) =>
      group.entries.slice(0, PER_SOURCE).map((manga) => ({ kind: "manga" as const, source: group.source.id, manga })),
    );
    if (query.length >= 2) list.push({ kind: "all" });
    return list;
  }, [groups, query]);

  useEffect(() => setActive(-1), [items.length, query]);

  const close = () => {
    setOpen(false);
    input.current?.blur();
  };

  const activate = useCallback(
    (item: Item | undefined) => {
      if (!item) return;
      if (item.kind === "manga") onOpen(item.source, item.manga);
      else onSeeAll(query);
      close();
    },
    [onOpen, onSeeAll, query],
  );

  function onKeyDown(event: React.KeyboardEvent<HTMLInputElement>) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setOpen(true);
      setActive((i) => (items.length ? (i + 1) % items.length : -1));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setActive((i) => (items.length ? (i <= 0 ? items.length - 1 : i - 1) : -1));
    } else if (event.key === "Enter") {
      event.preventDefault();
      // Enter on a highlighted result opens it; otherwise show all results.
      activate(open && active >= 0 ? items[active] : { kind: "all" });
    } else if (event.key === "Escape") {
      if (text) setText("");
      else close();
    }
  }

  let index = -1;
  const row = (item: Item, content: React.ReactNode, className = "") => {
    index += 1;
    const i = index;
    return (
      <button
        key={i}
        className={`omni-item ${className}${i === active ? " active" : ""}`}
        onMouseEnter={() => setActive(i)}
        onMouseDown={(event) => event.preventDefault()} // keep focus in the input
        onClick={() => activate(item)}
      >
        {content}
      </button>
    );
  };

  const showDropdown = open && query.length >= 2;

  return (
    <div className="omni">
      <div className="searchbar omni-bar">
        <span className="search-icon">⌕</span>
        <input
          ref={input}
          value={text}
          onChange={(event) => {
            setText(event.target.value);
            setOpen(true);
            // Cleared: back to the source's listing.
            if (!event.target.value) onSeeAll("");
          }}
          onFocus={() => setOpen(true)}
          onBlur={() => setOpen(false)}
          onKeyDown={onKeyDown}
          placeholder="Search manga (タイトル)"
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          enterKeyHint="search"
          aria-label="Search manga"
        />
        {loading && <span className="spinner omni-spinner" />}
      </div>

      {showDropdown && (
        <div className="omni-dropdown" role="listbox">
          {(groups ?? []).map((group) => (
            <div key={group.source.id}>
              <div className="omni-heading">{group.source.name}</div>
              {group.entries.slice(0, PER_SOURCE).map((manga) =>
                row(
                  { kind: "manga", source: group.source.id, manga },
                  <>
                    <span className="omni-thumb">
                      {manga.cover ? <img src={manga.cover} alt="" loading="lazy" referrerPolicy="no-referrer" /> : "本"}
                    </span>
                    <span className="omni-text">
                      <strong>{manga.title}</strong>
                      {manga.authors?.length ? <small>{manga.authors.join(", ")}</small> : null}
                    </span>
                  </>,
                ),
              )}
            </div>
          ))}

          {!loading && groups?.length === 0 && <div className="omni-empty">No manga found for “{query}”</div>}
          {loading && !groups?.length && <div className="omni-empty">Searching…</div>}

          {row(
            { kind: "all" },
            <>
              <span className="omni-icon">⌕</span>
              <span className="omni-text">
                <strong>See all results for “{query}”</strong>
              </span>
              <kbd>↵</kbd>
            </>,
            "omni-all",
          )}
        </div>
      )}
    </div>
  );
}
