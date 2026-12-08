// Entry point of the overlay bundle added to streaming pages (built by
// `npm run build:overlay` into one script with React and the styles).
// `KotobaOverlay.mount()` picks the subtitle source for the page and draws
// Kotoba's subtitle layer in a shadow DOM, isolated from the site's styles.

import { createRoot } from "react-dom/client";
import overlayCss from "./overlay.css?inline";
import pageCss from "./page.css?inline";
import SubtitleOverlay from "./SubtitleOverlay";
import { tauriBackend } from "./backend-tauri";
import { SOURCES } from "./sites";
import type { Backend } from "./types";

const HOST_ID = "kotoba-overlay";

/** Set the page up for the overlay, right after it loads (the overlay
 * itself is drawn a moment later). Returns the source's name. */
export function prepare(): string | null {
  const url = new URL(location.href);
  const source = SOURCES.find((candidate) => candidate.matches(url));
  source?.prepare?.();
  return source?.name ?? null;
}

/** Draw the overlay on this page, once. Returns the source's name, or null
 * when no source handles this page. */
export function mount(backend: Backend = tauriBackend): string | null {
  if (document.getElementById(HOST_ID)) return "already mounted";
  const url = new URL(location.href);
  const source = SOURCES.find((candidate) => candidate.matches(url));
  if (!source) return null;

  const host = document.createElement("div");
  host.id = HOST_ID;
  const shadow = host.attachShadow({ mode: "open" });
  const style = document.createElement("style");
  style.textContent = `${overlayCss}\n${pageCss}`;
  const root = document.createElement("div");
  shadow.append(style, root);

  // In fullscreen only the fullscreen element is drawn: follow it there.
  const place = () => (document.fullscreenElement ?? document.body).appendChild(host);
  place();
  document.addEventListener("fullscreenchange", place);

  createRoot(root).render(<SubtitleOverlay source={source} backend={backend} />);
  return source.name;
}
