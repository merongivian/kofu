import { useMemo } from "react";
import type { Language, SubtitleTrack } from "./types";

type Props = {
  /** Visible (the mouse moved recently, or the panel is open). */
  awake: boolean;
  tracks: SubtitleTrack[];
  trackId: string | null;
  onTrack: (id: string) => void;
  languages: Language[];
  /** Languages the site has its own subtitles in (tags like "en", "pt-br"). */
  siteLanguages: string[];
  secondLanguage: string | null;
  onSecondLanguage: (code: string | null) => void;
  /** Where the second subtitles come from, or why they're missing. */
  secondNote: string | null;
  /** Second subtitles on the left. */
  swapped: boolean;
  onSide: (left: boolean) => void;
  furigana: boolean;
  onFurigana: () => void;
  offset: number;
  onNudge: (delta: number) => void;
  onResetOffset: () => void;
  pauseOnHover: boolean;
  onPauseOnHover: () => void;
  onMine: () => void;
  /** Bring Kotoba's main window forward (absent where impossible). */
  onShowApp?: () => void;
  panelOpen: boolean;
  onPanel: (open: boolean) => void;
};

const base = (tag: string) => tag.toLowerCase().split(/[-_]/)[0];

/** Kotoba's tools beside the site's own controls: mining, second
 * subtitles, furigana, and a panel with the subtitle track, second-subtitle
 * language and side, timing, and hover pause — as in the torrent player. */
export default function Toolbar(props: Props) {
  const {
    awake,
    tracks,
    trackId,
    onTrack,
    languages,
    siteLanguages,
    secondLanguage,
    onSecondLanguage,
    secondNote,
    swapped,
    onSide,
    furigana,
    onFurigana,
    offset,
    onNudge,
    onResetOffset,
    pauseOnHover,
    onPauseOnHover,
    onMine,
    onShowApp,
    panelOpen,
    onPanel,
  } = props;

  const japanese = tracks.filter((track) => base(track.language) === "ja");
  const groups = useMemo(() => {
    const onSite = new Set(siteLanguages.map(base));
    const ordered = [...languages].sort((a, b) => Number(b.common) - Number(a.common) || a.name.localeCompare(b.name));
    return [
      { label: "On this site", list: ordered.filter((l) => onSite.has(base(l.code))) },
      { label: "Machine translated", list: ordered.filter((l) => !onSite.has(base(l.code))) },
    ].filter((group) => group.list.length > 0);
  }, [languages, siteLanguages]);

  return (
    <div className={`kotoba-toolbar${awake ? "" : " asleep"}`} onClick={(event) => event.stopPropagation()}>
      <div className="kotoba-toolbar-row">
        {onShowApp && (
          <button className="kotoba-tool" onClick={onShowApp} title="Back to Kotoba (this window stays open)">
            ⌂ Kotoba
          </button>
        )}
        <button className="kotoba-tool" onClick={onMine} title="Mine current line (B)">
          ⛏ Mine
        </button>
        <button
          className={`kotoba-tool${secondLanguage ? " on" : ""}`}
          onClick={() => (secondLanguage ? onSecondLanguage(null) : onPanel(true))}
          title="Second subtitles (S)"
          lang="ja"
        >
          訳
        </button>
        <button
          className={`kotoba-tool${furigana ? " on" : ""}`}
          onClick={onFurigana}
          title={`Furigana ${furigana ? "on" : "off"} (R)`}
          lang="ja"
        >
          ふ
        </button>
        <button
          className={`kotoba-tool${panelOpen ? " on" : ""}`}
          onClick={() => onPanel(!panelOpen)}
          title="Subtitle settings"
        >
          ⚙
        </button>
      </div>

      {panelOpen && (
        <div className="kotoba-panel">
          <label className="kotoba-field">
            <span>Japanese</span>
            <select value={trackId ?? ""} onChange={(event) => onTrack(event.target.value)}>
              {japanese.length === 0 && <option value="">None on this title</option>}
              {japanese.map((track) => (
                <option key={track.id} value={track.id}>
                  {track.closedCaptions ? "Closed captions (CC)" : "Subtitles"}
                </option>
              ))}
            </select>
          </label>

          <label className="kotoba-field">
            <span lang="ja">訳 Second</span>
            <select
              value={secondLanguage ?? ""}
              onChange={(event) => onSecondLanguage(event.target.value || null)}
            >
              <option value="">Off</option>
              {groups.map((group) => (
                <optgroup key={group.label} label={group.label}>
                  {group.list.map((language) => (
                    <option key={language.code} value={language.code}>
                      {language.name}
                    </option>
                  ))}
                </optgroup>
              ))}
            </select>
          </label>
          {secondLanguage && (
            <>
              <div className="kotoba-field">
                <span>Show on</span>
                <div className="kotoba-segmented">
                  {[
                    { left: true, label: "Left" },
                    { left: false, label: "Right" },
                  ].map((side) => (
                    <button
                      key={side.label}
                      className={swapped === side.left ? "on" : ""}
                      onClick={() => onSide(side.left)}
                    >
                      {side.label}
                    </button>
                  ))}
                </div>
              </div>
              {secondNote && <p className="kotoba-note">{secondNote}</p>}
            </>
          )}

          <div className="kotoba-field">
            <span>Timing</span>
            <strong className="kotoba-offset">
              {offset >= 0 ? "+" : ""}
              {offset.toFixed(2)}s
            </strong>
          </div>
          <div className="kotoba-buttons">
            {[-1, -0.1, 0.1, 1].map((delta) => (
              <button key={delta} className="kotoba-tool" onClick={() => onNudge(delta)}>
                {delta > 0 ? "+" : "−"}
                {Math.abs(delta)}s
              </button>
            ))}
            <button className="kotoba-tool" onClick={onResetOffset} disabled={offset === 0}>
              Reset
            </button>
          </div>
          <p className="kotoba-note">[ ] nudge · Ctrl+←/→ line up the previous/next line</p>

          <label className="kotoba-check">
            <input type="checkbox" checked={pauseOnHover} onChange={onPauseOnHover} />
            Pause while the mouse is over the subtitles
          </label>
        </div>
      )}
    </div>
  );
}
