import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";

// The app never zooms as a whole (iPad pinch / double tap): pinching could
// magnify every screen, bars and all, off the edges with no way back. The
// manga reader does its own page zoom.
for (const name of ["gesturestart", "gesturechange", "gestureend"]) {
  document.addEventListener(name, (event) => event.preventDefault(), { passive: false });
}

// Pressed glass (glass.css): the control under the finger gets `data-pressing` (an attribute: React
// rewrites class names, e.g. a tab's when it becomes the current one),
// held at least a moment so a quick tap shows it too.
const PRESSABLE =
  ".tab-item, .nav-item, .play, .ghost, .view-chip, .day-chip, .segmented button, .player-btn, .music-player-btn, .sheet-back, .study-back, .manga-float, .music-back, .episodes-back, .card-browser-back, .browser-action, .add-deck-btn, .study-head-link, .viewer-play, .viewer-step, .browse-order, .header-gear";
let pressed: { el: Element; at: number } | null = null;
const release = () => {
  const was = pressed;
  pressed = null;
  if (!was) return;
  const wait = Math.max(0, 140 - (performance.now() - was.at));
  window.setTimeout(() => was.el.removeAttribute("data-pressing"), wait);
};
document.addEventListener(
  "pointerdown",
  (event) => {
    const el = (event.target as Element | null)?.closest?.(PRESSABLE);
    if (!el || (el as HTMLButtonElement).disabled) return;
    el.setAttribute("data-pressing", "");
    pressed = { el, at: performance.now() };
  },
  { capture: true, passive: true },
);
for (const type of ["pointerup", "pointercancel"]) document.addEventListener(type, release, { capture: true, passive: true });

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
