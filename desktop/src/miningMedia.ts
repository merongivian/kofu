import { invoke } from "@tauri-apps/api/core";

// Media comes back as data URLs; cache them so re-renders don't re-read disk.
const mediaCache = new Map<string, Promise<string>>();

/** A card's picture or audio clip as a data URL (`mining_media`). */
export function loadMedia(name: string): Promise<string> {
  let pending = mediaCache.get(name);
  if (!pending) {
    pending = invoke<string>("mining_media", { name });
    pending.catch(() => mediaCache.delete(name));
    mediaCache.set(name, pending);
  }
  return pending;
}
