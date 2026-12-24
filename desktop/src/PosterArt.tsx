import { useState } from "react";

/** Poster, or a generated title card when there is none (or it fails to load). */
export function PosterArt({ name, poster }: { name: string; poster?: string | null }) {
  const [failed, setFailed] = useState(false);
  if (poster && !failed) {
    return (
      <div className="poster-art">
        <img src={poster} alt="" loading="lazy" decoding="async" onError={() => setFailed(true)} />
      </div>
    );
  }
  // Catalog names look like "English · 日本語": lead with the Japanese.
  const [english, japanese] = name.split(" · ");
  const hue = [...name].reduce((sum, c) => (sum * 31 + c.charCodeAt(0)) % 360, 7);
  return (
    <div
      className="poster-art title-card"
      style={{
        background: `linear-gradient(160deg, hsl(${hue} 45% 28%), hsl(${(hue + 40) % 360} 50% 14%))`,
      }}
    >
      <span className="title-card-main" lang="ja">
        {japanese ?? english}
      </span>
      {japanese && <span className="title-card-sub">{english}</span>}
    </div>
  );
}

