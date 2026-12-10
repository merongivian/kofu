import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type Status = { installed: boolean; size: number; download_size: number; downloading: boolean };

const mb = (bytes: number) => `${Math.round(bytes / 1e6)} MB`;

/** Settings: manga text reading (OCR), downloaded by the user. */
export default function OcrSettings({ onError, onNotice }: { onError: (m: string) => void; onNotice: (m: string) => void }) {
  const [status, setStatus] = useState<Status | null>(null);
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);

  const reload = useCallback(() => {
    invoke<Status>("ocr_status")
      .then(setStatus)
      .catch(() => {});
  }, []);

  useEffect(() => {
    reload();
    const stop = listen<{ done: number; total: number }>("ocr-install", (event) => setProgress(event.payload));
    return () => {
      stop.then((unlisten) => unlisten());
    };
  }, [reload]);

  async function install() {
    setProgress({ done: 0, total: status?.download_size ?? 1 });
    setStatus((s) => (s ? { ...s, downloading: true } : s));
    try {
      await invoke("ocr_install");
      onNotice("Text reading installed");
    } catch (err) {
      onError(`Text reading: ${err}`);
    } finally {
      setProgress(null);
      reload();
    }
  }

  async function remove() {
    if (!confirmDelete) {
      setConfirmDelete(true);
      window.setTimeout(() => setConfirmDelete(false), 3000);
      return;
    }
    setConfirmDelete(false);
    try {
      await invoke("ocr_remove");
      onNotice("Text reading removed");
    } catch (err) {
      onError(String(err));
    }
    reload();
  }

  const downloading = status?.downloading || progress !== null;
  const percent = progress && progress.total ? Math.min(100, Math.round((progress.done / progress.total) * 100)) : 0;

  return (
    <div className="settings-field key-field">
      <div className="key-head">
        <label>
          <strong>Manga text reading (OCR)</strong>
          <span className="catalog-desc">
            Reads the text in manga pages on this device, with the same models as mokuro. Chapters you download get boxes
            you can tap for their text. Nothing is sent anywhere.
          </span>
        </label>
        <span className={`key-pill ${status?.installed ? "ok" : downloading ? "checking" : "none"}`}>
          <span className="key-pill-dot" aria-hidden="true" />
          {status?.installed ? "Installed" : downloading ? `Downloading ${percent}%` : "Not installed"}
        </span>
      </div>

      {downloading && (
        <div className="ocr-progress">
          <div className="ocr-progress-fill" style={{ width: `${percent}%` }} />
        </div>
      )}

      <div className="key-saved">
        <span className="key-saved-text">
          {status?.installed
            ? `Installed · ${mb(status.size)}`
            : downloading && progress
              ? `${mb(progress.done)} of ${mb(progress.total)}`
              : `About ${mb(status?.download_size ?? 470e6)} to download (best on Wi-Fi)`}
        </span>
        {!status?.installed && (
          <button type="button" onClick={install} disabled={downloading || !status}>
            {downloading ? "Downloading…" : "Download"}
          </button>
        )}
        {status?.installed && (
          <button type="button" className="secondary danger" onClick={remove}>
            {confirmDelete ? "Tap again to delete" : "Delete"}
          </button>
        )}
      </div>
    </div>
  );
}
