import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import { invoke } from "@tauri-apps/api/core";
import { PosterArt } from "./PosterArt";
import type { MetaPreview, SearchGroup } from "./types";

const RECENT_KEY = "kotoba.recentSearches";
const PER_GROUP = 4;

/** Magnet links, .torrent URLs and bare info hashes go to the torrent engine. */
export function isTorrentInput(text: string): boolean {
  const value = text.trim();
  return (
    /^magnet:\?/i.test(value) ||
    /^https?:\/\/\S+\.torrent(\?\S*)?$/i.test(value) ||
    /^[a-f0-9]{40}$/i.test(value) ||
    /^[a-z2-7]{32}$/i.test(value)
  );
}

function loadRecent(): string[] {
  try {
    return JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]");
  } catch {
    return [];
  }
}

export function rememberSearch(query: string) {
  const value = query.trim();
  if (!value) return;
  try {
    const next = [value, ...loadRecent().filter((q) => q.toLowerCase() !== value.toLowerCase())].slice(0, 8);
    localStorage.setItem(RECENT_KEY, JSON.stringify(next));
  } catch {
    /* storage unavailable */
  }
}

type Item =
  | { kind: "torrent" }
  | { kind: "meta"; meta: MetaPreview; group: SearchGroup }
  | { kind: "all" }
  | { kind: "recent"; query: string };

type Props = {
  inputRef: RefObject<HTMLInputElement | null>;
  busy: boolean;
  onOpen: (meta: MetaPreview) => void;
  onAddTorrent: (uri: string) => Promise<boolean>;
  onSeeAll: (query: string, groups: SearchGroup[] | null) => void;
};

export default function OmniSearch({ inputRef, busy, onOpen, onAddTorrent, onSeeAll }: Props) {
  const [text, setText] = useState("");
  const [open, setOpen] = useState(false);
  const [groups, setGroups] = useState<SearchGroup[] | null>(null);
  const [loading, setLoading] = useState(false);
  /** Highlighted row; -1 = none, so Enter opens the full results page. */
  const [active, setActive] = useState(-1);
  const [recent, setRecent] = useState<string[]>(loadRecent);
  const sequence = useRef(0);
  const query = text.trim();
  const torrent = isTorrentInput(query);

  // Live results, debounced; late answers for older keystrokes are dropped.
  useEffect(() => {
    const seq = ++sequence.current;
    if (torrent || query.length < 2) {
      setGroups(null);
      setLoading(false);
      return;
    }
    setLoading(true);
    const timer = window.setTimeout(async () => {
      try {
        const found = await invoke<SearchGroup[]>("search_all", { query });
        if (seq === sequence.current) setGroups(found);
      } catch {
        if (seq === sequence.current) setGroups([]);
      } finally {
        if (seq === sequence.current) setLoading(false);
      }
    }, 280);
    return () => window.clearTimeout(timer);
  }, [query, torrent]);

  // ⌘K / Ctrl+K anywhere focuses search.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "k" && (event.metaKey || event.ctrlKey)) {
        event.preventDefault();
        inputRef.current?.focus();
        inputRef.current?.select();
        setOpen(true);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [inputRef]);

  const items: Item[] = useMemo(() => {
    if (torrent) return [{ kind: "torrent" }];
    if (!query) return recent.map((q) => ({ kind: "recent" as const, query: q }));
    const list: Item[] = (groups ?? []).flatMap((group) =>
      group.metas.slice(0, PER_GROUP).map((meta) => ({ kind: "meta" as const, meta, group })),
    );
    if (query.length >= 2) list.push({ kind: "all" });
    return list;
  }, [groups, query, recent, torrent]);

  useEffect(() => setActive(-1), [items.length, query]);

  const close = () => {
    setOpen(false);
    inputRef.current?.blur();
  };

  const activate = useCallback(
    async (item: Item | undefined) => {
      if (!item) return;
      if (item.kind === "recent") {
        setText(item.query);
        inputRef.current?.focus();
        return;
      }
      if (item.kind === "torrent") {
        if (await onAddTorrent(query)) setText("");
        close();
        return;
      }
      rememberSearch(query);
      setRecent(loadRecent());
      if (item.kind === "meta") onOpen(item.meta);
      else onSeeAll(query, groups);
      close();
    },
    // close() only touches refs/setters
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [groups, inputRef, onAddTorrent, onOpen, onSeeAll, query],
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
      const chosen = open && active >= 0 ? items[active] : undefined;
      activate(chosen ?? (torrent ? { kind: "torrent" } : query ? { kind: "all" } : undefined));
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

  const showDropdown = open && (items.length > 0 || loading || (query.length >= 2 && groups !== null));

  return (
    <div className="omni">
      <div className="searchbar omni-bar">
        <span className="search-icon">⌕</span>
        <input
          ref={inputRef}
          value={text}
          onChange={(event) => {
            setText(event.target.value);
            setOpen(true);
          }}
          onFocus={() => setOpen(true)}
          onBlur={() => setOpen(false)}
          onKeyDown={onKeyDown}
          placeholder={
            // iPhone (a narrower field, at the bottom): the short one.
            window.matchMedia("(max-width: 760px)").matches
              ? "Shows, films, anime or a magnet"
              : "Search dramas, reality, films, anime…  or paste a magnet"
          }
          spellCheck={false}
          aria-label="Search"
        />
        {loading ? <span className="spinner omni-spinner" /> : <kbd className="omni-hint">⌘K</kbd>}
      </div>

      {showDropdown && (
        <div className="omni-dropdown" role="listbox">
          {torrent &&
            row(
              { kind: "torrent" },
              <>
                <span className="omni-icon">⤓</span>
                <span className="omni-text">
                  <strong>{busy ? "Adding…" : "Add torrent"}</strong>
                  <small>{query.length > 60 ? `${query.slice(0, 60)}…` : query}</small>
                </span>
              </>,
            )}

          {!torrent && !query && recent.length > 0 && (
            <>
              <div className="omni-heading">
                Recent
                <button
                  className="link"
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => {
                    localStorage.removeItem(RECENT_KEY);
                    setRecent([]);
                  }}
                >
                  Clear
                </button>
              </div>
              {recent.map((q) =>
                row(
                  { kind: "recent", query: q },
                  <>
                    <span className="omni-icon">↺</span>
                    <span className="omni-text">
                      <strong>{q}</strong>
                    </span>
                  </>,
                ),
              )}
            </>
          )}

          {!torrent &&
            (groups ?? []).map((group) => (
              <div key={`${group.catalog.base_url}|${group.catalog.ty}|${group.catalog.id}`}>
                <div className="omni-heading">
                  {group.catalog.name}
                  <span>{group.catalog.addon_name}</span>
                </div>
                {group.metas.slice(0, PER_GROUP).map((meta) =>
                  row(
                    { kind: "meta", meta, group },
                    <>
                      <span className="omni-thumb">
                        <PosterArt name={meta.name} poster={meta.poster} />
                      </span>
                      <span className="omni-text">
                        <strong>{meta.name}</strong>
                        <small>{[meta.releaseInfo, meta.type].filter(Boolean).join(" · ")}</small>
                      </span>
                    </>,
                  ),
                )}
              </div>
            ))}

          {!torrent && query.length >= 2 && groups?.length === 0 && !loading && (
            <div className="omni-empty">No titles found for “{query}”</div>
          )}

          {!torrent &&
            query.length >= 2 &&
            row(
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
