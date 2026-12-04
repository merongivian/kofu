import { useEffect } from "react";

/** What the loading screen shows while `open_player` runs. */
export type Opening = {
  request: number;
  title: string;
  /** Episode line, e.g. "S1 · E3 — Title". */
  subtitle?: string | null;
  art?: string | null;
  stage: string;
  speed?: string | null;
  peers?: number | null;
  downloaded?: number | null;
};

const STAGES: Record<string, string> = {
  starting: "Starting…",
  connecting: "Finding peers…",
  buffering: "Downloading the beginning…",
  preparing: "Preparing video…",
  subtitles: "Loading Japanese subtitles…",
};

function megabytes(bytes: number): string {
  return `${(bytes / 1_048_576).toFixed(bytes < 10_485_760 ? 1 : 0)} MB`;
}

/** Full-screen player stand-in shown the moment you press play. */
export default function PlayerLoading({
  opening,
  onCancel,
}: {
  opening: Opening;
  onCancel: () => void;
}) {
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onCancel();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onCancel]);

  const stats = [
    opening.peers ? `${opening.peers} peer${opening.peers === 1 ? "" : "s"}` : null,
    opening.speed && opening.speed !== "—" ? opening.speed : null,
    opening.downloaded ? megabytes(opening.downloaded) : null,
  ].filter(Boolean);

  return (
    <div className="player player-loading">
      {opening.art && <img className="player-loading-art" src={opening.art} alt="" />}
      <header className="player-top">
        <button className="player-btn" onClick={onCancel} title="Close (Esc)">
          ✕
        </button>
        <span className="player-title" title={opening.title}>
          {opening.title}
        </span>
      </header>
      <div className="player-loading-body">
        <div className="player-loading-ring" />
        {opening.subtitle && <p className="player-loading-episode">{opening.subtitle}</p>}
        <p className="player-loading-stage">{STAGES[opening.stage] ?? STAGES.starting}</p>
        {stats.length > 0 && <p className="player-loading-stats">{stats.join(" · ")}</p>}
      </div>
    </div>
  );
}
