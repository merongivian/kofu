import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import type { MinedCard } from "./MiningPage";
import GlassSelect from "./GlassSelect";
import { currentDeck, deckName, notifySettings, saveNotifySettings, syncReviewNotifications, type NotifySettings } from "./reviewNotifications";

const INTERVALS = [
  { minutes: 15, label: "15 minutes" },
  { minutes: 30, label: "30 minutes" },
  { minutes: 60, label: "1 hour" },
  { minutes: 120, label: "2 hours" },
];

/** ⚙ on the decks list: settings for all of mining (review notifications
 * for now). iPhone: a page (‹ or swipe back); iPad: a modal. Changes apply
 * at once, as in iOS's Settings. */
export default function MiningSettings({ onClose }: { onClose: () => void }) {
  const [settings, setSettings] = useState<NotifySettings>(notifySettings);
  /** The deck notifications come from (the first in the decks list). */
  const [deck, setDeck] = useState<string | null>(null);
  useEffect(() => {
    Promise.all([invoke<MinedCard[]>("list_mined_cards"), invoke<string[]>("list_mined_decks")])
      .then(([cards, decks]) => setDeck(deckName(currentDeck(cards, decks)[0])))
      .catch(() => {});
  }, []);
  const change = (next: Partial<NotifySettings>) => {
    const merged = { ...settings, ...next };
    setSettings(merged);
    saveNotifySettings(merged);
    // Booked again (asking iOS's permission the first time); off if denied.
    void syncReviewNotifications().then(() => setSettings(notifySettings()));
  };
  return (
    <div className="card-editor-layer" onClick={(event) => event.target === event.currentTarget && onClose()}>
      <div className="card-editor mining-settings" role="dialog" aria-modal="true" aria-label="Mining settings">
        <header className="card-editor-head">
          <button className="study-back card-editor-back" onClick={onClose} aria-label="Back" data-swipe-back>
            <span className="card-editor-chevron" aria-hidden="true">
              ‹
            </span>
            <span className="card-editor-cancel">Done</span>
          </button>
          <strong>Settings</strong>
          <span className="card-editor-save" aria-hidden="true" />
        </header>
        <div className="card-editor-body">
          <h3 className="form-heading">Review notifications</h3>
          <section className="form-group">
            <label className="form-row">
              <span>Notifications</span>
              <span className="switch">
                <input
                  type="checkbox"
                  checked={settings.enabled}
                  onChange={(event) => change({ enabled: event.target.checked })}
                />
                <span />
              </span>
            </label>
            {settings.enabled && (
              <>
                <div className="form-row">
                  <span>Every</span>
                  <GlassSelect
                    className="form-select"
                    value={String(settings.interval)}
                    aria-label="Every"
                    onChange={(event) => change({ interval: Number(event.target.value) })}
                  >
                    {INTERVALS.map((item) => (
                      <option key={item.minutes} value={item.minutes}>
                        {item.label}
                      </option>
                    ))}
                  </GlassSelect>
                </div>
                <label className="form-row">
                  <span>From</span>
                  <input
                    className="form-time"
                    type="time"
                    value={settings.from}
                    onChange={(event) => event.target.value && change({ from: event.target.value })}
                  />
                </label>
                <label className="form-row">
                  <span>Until</span>
                  <input
                    className="form-time"
                    type="time"
                    value={settings.until}
                    onChange={(event) => event.target.value && change({ until: event.target.value })}
                  />
                </label>
                <div className="form-row">
                  <span>Deck</span>
                  <span className="form-value">{deck ?? "None"}</span>
                </div>
              </>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
