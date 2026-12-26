import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { confirm } from "@tauri-apps/plugin-dialog";
import GlassSelect from "./GlassSelect";
import {
  NotifyDeckRows,
  NotifyDecksPage,
  PickDecksPage,
  StudyDeckPage,
  PickedOrderPage,
  NotifyUpNextPage,
  useNotifyDecks,
  type NotifyPage,
} from "./NotifyDeckSettings";
import { type DeckOrder } from "./notifyPlan";
import { markStudied } from "./deckPlan";
import {
  clearSyncError,
  lastError,
  syncCards,
  type SyncStatus,
} from "./cardSync";
import {
  NOTIFY_DEVICE,
  notifySettings,
  saveNotifySettings,
  syncReviewNotifications,
  type NotifySettings,
} from "./reviewNotifications";

const INTERVALS = [
  { minutes: 15, label: "15 minutes" },
  { minutes: 30, label: "30 minutes" },
  { minutes: 60, label: "1 hour" },
  { minutes: 120, label: "2 hours" },
];

/** ⚙ on the decks list: settings for all of mining (review notifications
 * for now). iPhone: a page (‹ or swipe back); iPad: a modal. Changes apply
 * at once, as in iOS's Settings. */
/** "Just now", "5 min ago", "Yesterday 14:02"… */
function ago(seconds: number): string {
  const minutes = Math.round((Date.now() / 1000 - seconds) / 60);
  if (minutes < 1) return "Just now";
  if (minutes < 60) return `${minutes} min ago`;
  const date = new Date(seconds * 1000);
  const time = date.toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
  });
  const today = new Date();
  if (date.toDateString() === today.toDateString()) return time;
  return `${date.toLocaleDateString([], { month: "short", day: "numeric" })} ${time}`;
}

export default function MiningSettings({
  onClose,
  onSynced,
  deckNames,
}: {
  onClose: () => void;
  onSynced: () => void;
  /** Each deck's name by its key (Up next). */
  deckNames: Record<string, string>;
}) {
  // A page inside Settings (Decks, Up next, one type's order), ‹ back to it.
  const [page, setPage] = useState<NotifyPage>("main");
  const [bump, setBump] = useState(0);
  const decks = useNotifyDecks(bump);
  const refresh = () => setBump((n) => n + 1);
  // Sync: the folder shared with the other devices.
  const [sync, setSync] = useState<SyncStatus | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [syncError, setSyncError] = useState<string | null>(lastError);
  const loadSync = () =>
    invoke<SyncStatus>("sync_status")
      .then(setSync)
      .catch(() => {});
  useEffect(() => {
    void loadSync();
  }, []);
  const syncNow = async () => {
    setSyncing(true);
    clearSyncError();
    await syncCards();
    setSyncError(lastError);
    setSyncing(false);
    await loadSync();
    onSynced();
  };
  const chooseFolder = async () => {
    try {
      const name = await invoke<string | null>("sync_choose_folder");
      if (name) {
        await loadSync();
        await syncNow();
      }
    } catch (err) {
      setSyncError(String(err));
    }
  };
  const stopSync = async () => {
    await invoke("sync_stop").catch(() => {});
    setSyncError(null);
    await loadSync();
  };

  const [settings, setSettings] = useState<NotifySettings>(notifySettings);
  /** Turned on: iOS asks the first time; after "Don't Allow" it never asks
   * again, so Settings is offered instead. */
  const toggle = async (on: boolean) => {
    if (!on) return change({ enabled: false });
    const permission = await invoke<string>("notify_permission").catch(() => "unknown");
    if (permission === "blocked") {
      const open = await confirm("Notifications are turned off for Kofu. You can turn them on in Settings.", {
        title: "Notifications Off",
        okLabel: "Open Settings",
        cancelLabel: "Cancel",
      }).catch(() => false);
      if (open) await invoke("open_notification_settings").catch(() => {});
      return;
    }
    change({ enabled: true });
  };
  const change = (next: Partial<NotifySettings>) => {
    const merged = { ...settings, ...next };
    setSettings(merged);
    saveNotifySettings(merged);
    // Booked again (asking iOS's permission the first time); off if denied.
    void syncReviewNotifications().then(() => {
      setSettings(notifySettings());
      refresh();
    });
  };
  const changeOrder = (order: DeckOrder) => change({ order });
  const pageTitle =
    page === "main"
      ? "Settings"
      : page === "decks"
        ? "Decks"
        : page === "pick"
          ? "Pick Decks"
          : page === "pick-order"
            ? "Order"
          : page === "study"
            ? "Deck"
            : "Up next";
  // Picked decks: the decks ticked and their order, kept only with Done.
  const [draft, setDraft] = useState<string[]>([]);
  const open = (next: NotifyPage) => {
    if (next === "pick") setDraft(settings.order.picked.filter((key) => !decks || decks.all.some((deck) => deck.key === key)));
    setPage(next);
  };
  const finishPicking = () => {
    changeOrder({ ...settings.order, mode: "picked", picked: draft });
    setPage("main");
  };
  // Back from picking: nothing kept (Send from stays as it was).
  const back = () => (page === "main" ? onClose() : setPage(page === "pick-order" ? "pick" : "main"));
  const action =
    page === "pick" && draft.length > 1
      ? { label: "Order", run: () => setPage("pick-order") }
      : (page === "pick" && draft.length === 1) || page === "pick-order"
        ? { label: "Done", run: finishPicking }
        : null;
  return (
    <div
      className="card-editor-layer"
      onClick={(event) => event.target === event.currentTarget && onClose()}
    >
      <div
        className="card-editor mining-settings"
        role="dialog"
        aria-modal="true"
        aria-label="Mining settings"
      >
        <header className="card-editor-head">
          <button
            className="study-back card-editor-back"
            onClick={back}
            aria-label="Back"
            data-swipe-back
          >
            <span className="card-editor-chevron" aria-hidden="true">
              ‹
            </span>
            <span className="card-editor-cancel">{page === "main" ? "Done" : "Back"}</span>
          </button>
          <strong>{pageTitle}</strong>
          {action ? (
            <button className="card-editor-save settings-action" onClick={action.run}>
              {action.label}
            </button>
          ) : (
            <span className="card-editor-save" aria-hidden="true" />
          )}
        </header>
        {page === "decks" ? (
          <div className="card-editor-body">
            <NotifyDecksPage order={settings.order} onChange={changeOrder} />
          </div>
        ) : page === "pick" ? (
          <div className="card-editor-body">
            <PickDecksPage names={deckNames} data={decks} list={draft} onChange={setDraft} />
          </div>
        ) : page === "pick-order" ? (
          <div className="card-editor-body">
            <PickedOrderPage names={deckNames} data={decks} list={draft} onChange={setDraft} />
          </div>
        ) : page === "study" ? (
          <div className="card-editor-body">
            <StudyDeckPage
              names={deckNames}
              data={decks}
              onPick={(key) => {
                // As if a card of it were studied in the app: a new run (and
                // Send from becomes Deck I'm studying, if it wasn't).
                markStudied(key);
                setPage("main");
                if (settings.order.mode !== "studying") changeOrder({ ...settings.order, mode: "studying" });
                else void syncReviewNotifications().then(refresh);
              }}
            />
          </div>
        ) : page === "up-next" ? (
          <div className="card-editor-body">
            <NotifyUpNextPage order={settings.order} names={deckNames} data={decks} onChanged={refresh} />
          </div>
        ) : (
        <div className="card-editor-body">
          <h3 className="form-heading">Sync</h3>
          <p className="form-note">
            To share your cards between devices, tap Folder on each one and pick iCloud Drive. Kofu keeps them
            in a Kofu folder there. iOS asks once per device.
          </p>
          <section className="form-group">
            <button
              className="form-row form-button"
              onClick={() => void chooseFolder()}
            >
              <span>Folder</span>
              <span className="form-value">
                {sync?.folder ? sync.folder : "Choose…"}
              </span>
            </button>
            {sync?.folder && (
              <>
                <button
                  className="form-row form-button"
                  disabled={syncing}
                  onClick={() => void syncNow()}
                >
                  <span>Sync Now</span>
                  <span className="form-value">
                    {syncing ? "Syncing…" : sync.last ? ago(sync.last) : ""}
                  </span>
                </button>
                <div className="form-row">
                  <span>This device</span>
                  <span className="form-value">{sync.device}</span>
                </div>
              </>
            )}
            {syncError && <p className="form-error">{syncError}</p>}
          </section>
          {sync?.folder && (
            <section className="form-group">
              <button
                className="form-row form-button danger"
                onClick={() => void stopSync()}
              >
                <span>Stop Syncing</span>
              </button>
            </section>
          )}

          {NOTIFY_DEVICE && (
            <>
              <h3 className="form-heading">Review notifications</h3>
              <section className="form-group">
                <label className="form-row">
                  <span>Notifications</span>
                  <span className="switch">
                    <input
                      type="checkbox"
                      checked={settings.enabled}
                      onChange={(event) => void toggle(event.target.checked)}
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
                        onChange={(event) =>
                          change({ interval: Number(event.target.value) })
                        }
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
                        onChange={(event) =>
                          event.target.value &&
                          change({ from: event.target.value })
                        }
                      />
                    </label>
                    <label className="form-row">
                      <span>Until</span>
                      <input
                        className="form-time"
                        type="time"
                        value={settings.until}
                        onChange={(event) =>
                          event.target.value &&
                          change({ until: event.target.value })
                        }
                      />
                    </label>
                  </>
                )}
              </section>
              {settings.enabled && (
                <>
                  <h3 className="form-heading">Decks</h3>
                  <section className="form-group">
                    <NotifyDeckRows
                      order={settings.order}
                      onChange={changeOrder}
                      onOpen={open}
                      names={deckNames}
                      data={decks}
                    />
                  </section>
                </>
              )}
            </>
          )}
        </div>
        )}
      </div>
    </div>
  );
}
