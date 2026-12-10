import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";

// The app never zooms as a whole (iPad pinch / double tap): pinching could
// magnify every screen, bars and all, off the edges with no way back. The
// manga reader does its own page zoom.
for (const name of ["gesturestart", "gesturechange", "gestureend"]) {
  document.addEventListener(name, (event) => event.preventDefault(), { passive: false });
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
