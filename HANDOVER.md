# Kotoba — Handover Document

## Project Summary

**Kotoba** is a desktop app (Tauri 2 + React) for Japanese-only video (anime, J-dramas) that streams torrents locally through mpv, as a lighter alternative to the Refold ASBplayer/mpv+Anki+Yomitan chain.

- **Stack**: Rust + Tauri 2 + React (Vite), librqbit for torrenting + seekable HTTP streaming, mpv as a child process.
- **Video only**: no manga; variety shows, live-action series, anime, etc.
- **Shared codebase** across desktop OSes; iOS deferred.
- **Pluggable source layer**: no bundled catalog; uses Stremio add-on protocol.
- **Mining output**: must hand off to a separate flashcard app (user is building their own mobile flashcard app, not using AnkiConnect).

## Repository Structure

```
japanese_tv/
├── Cargo.toml              # workspace root (members: crates/core, desktop/src-tauri)
├── crates/
│   ├── core/               # jp_tv_core shared crate
│   │   ├── src/
│   │   │   ├── lib.rs      # module exports
│   │   │   ├── addons.rs   # Stremio add-on client (~1000 lines)
│   │   │   ├── engine.rs    # librqbit torrent engine + local HTTP stream server
│   │   │   └── mpv.rs      # mpv launcher + IPC helpers
│   │   └── Cargo.toml
│   └── core/examples/
│       └── addon_check.rs  # headless live add-on tester
└── desktop/
    ├── src/
    │   ├── App.tsx         # main React UI (~900 lines)
    │   └── App.css         # styles
    ├── src-tauri/
    │   ├── src/lib.rs      # Tauri commands
    │   ├── Cargo.toml
    │   └── tauri.conf.json
    ├── package.json
    └── vite.config.ts
```

## Build & Run

```bash
cd /Users/jose/code/projects/japanese_tv
# Rust check
cargo check --workspace
# Frontend build
cd desktop && npm run build
# Run dev (Tauri)
cd desktop && npm run tauri dev
```

- mpv at `/opt/homebrew/bin/mpv` (override with `KOTOBA_MPV`).
- asbplayer is a git submodule (`desktop/vendor/asbplayer`, pinned to a
  release tag): after cloning run `git submodule update --init`. The streaming
  overlay (`desktop/src/overlay`, AGPL-3.0, see its NOTICE.md) bundles its
  site scripts: `npm run build:overlay`. To update: `git -C
  desktop/vendor/asbplayer fetch --tags && git -C desktop/vendor/asbplayer
  checkout vX.Y.Z`, rebuild the overlay, test, commit the new pointer.
- TMDB key: the app's own key is the `APP_KEY` constant in
  `crates/core/src/tmdb.rs` (committed, as Jellyfin/Kodi/MediaElch do). The
  `KOTOBA_TMDB_KEY` environment variable at build time replaces it, and a key
  saved in Settings → Show info overrides both. Non-commercial use only, and
  TMDB's credit line must stay in Settings.
- Add-ons persist to `<app_data>/addons.json` (currently `{"addons": []}` on fresh installs).

## Architecture

### 1. Torrent Engine (`crates/core/src/engine.rs`)
- `Engine` wraps a librqbit session + local HTTP server (ports 3030–3069).
- `add(uri)` → adds magnet/info-hash/.torrent, returns `TorrentView`.
- `stream_url(torrent_id, file_id)` → returns `http://127.0.0.1:port/torrents/{id}/stream/{file}`.
- Range-capable streaming for mpv seeking.

### 2. mpv Playback + IPC (`crates/core/src/mpv.rs`)
- `play_url(url, title, socket)` spawns mpv with `--input-ipc-server`.
- `new_socket_path()` → `/tmp/kotoba-mpv-<pid>-<millis>.sock`, unique per launch. **Must stay short**: macOS caps Unix socket paths at ~104 bytes, and `~/Library/Application Support/com.kotoba.player/…` is too risky (this was the real cause of "Could not create IPC socket").
- `MpvIpc`: JSON IPC client. Sends `{"command": [...], "request_id": n}`, skips interleaved event lines, 10s reply timeout. (Plain-text commands get **no reply** from mpv, which is why the old helpers could never work.)
  - `current_subtitle()` uses the real properties `sub-text`, `sub-text/ass`, `sub-start`, `sub-end`, `time-pos`, `media-title`, `path`, `current-tracks/audio/ff-index` (`sub-line` does not exist).
  - `screenshot()` → `screenshot-to-file <path> video` (no burned-in subs).
  - `bind_mine_key()` → `define-section`/`enable-section` binding `b` → `script-message kotoba-mine`; `next_event()` reads the resulting `client-message`.
  - `show_text()` (OSD feedback), `quit()`, `quit_if_running(socket)`.

### 2b. Mining (`crates/core/src/mining.rs`)
- `mine(socket, media_dir, source_title)` → `MineOutcome { card: MinedCard, warnings }`. Sentence is required; screenshot/audio failures become warnings.
- Audio clip: ffmpeg cuts `[sub-start − 0.25s, sub-end + 0.25s]` from mpv's `path` (the local torrent HTTP stream), mapping the exact audio track mpv plays (`-map 0:<ff-index>`), to mp3. `KOTOBA_FFMPEG` overrides the binary.
- `MiningStore` persisted at `<app_data>/mining/cards.json` (atomic write), media in `<app_data>/mining/media/<id>.jpg|.mp3`.
- `export(cards, media_dir, parent)` → `<Downloads>/kotoba-export-<ts>/{cards.json, media/}`. **Export contract** for the flashcard app:
  ```json
  { "schema": "kotoba.cards/v1", "exported_at": 1796129578, "media_dir": "media",
    "cards": [{ "id", "created_at", "text", "ass_text", "source_title", "media_title",
                "start", "end", "time_pos", "image", "audio", "note" }] }
  ```

### 3. Stremio Add-on Client (`crates/core/src/addons.rs`)
- Full Stremio protocol: `fetch_manifest`, `parse_resource_kinds`, `install`, `fetch_catalog`, `fetch_streams`, `fetch_meta`, `build_magnet`.
- `AddonStore` load/save/insert/remove/get/catalogs.
- `resources` field has custom deserializer `deserialize_resources` (accepts string or object shapes).
- `fetch_meta` returns `MetaDetail { meta: MetaPreview, videos: Vec<VideoEntry> }`.
- `VideoEntry { id, title, season, episode, released, thumbnail, overview }`.
- `fetch_streams` queries all add-ons concurrently; per-add-on errors → warnings.

### 4. Tauri Commands (`desktop/src-tauri/src/lib.rs`)
- Engine: `engine_info`, `add_torrent`, `list_torrents`, `play_file`
- Add-ons: `list_addons`, `install_addon`, `remove_addon`, `addon_catalogs`, `addon_catalog`, `addon_meta`, `addon_streams`, `play_stream`
- Mining: `mine_current_subtitle`, `mining_status`, `list_mined_cards` (newest first), `update_mined_card(id, text, note)`, `delete_mined_card(id)` (removes media), `mining_media(name)` (data URL), `export_mined_cards` (returns folder path).
- `launch_mpv` (used by `play_file`/`play_stream`) quits the previous mpv, starts the new one, and spawns a **mine listener**: waits for the socket, binds `b`, and on each press mines → saves → shows OSD "Mined: …" in mpv → emits `mined-card` (or `mining-error`) to the webview.
- All commands registered in `invoke_handler`.

### 5. Frontend (`desktop/src/App.tsx`)
- Seanime-style dark UI (nav: library/discover/sources/mining/settings).
- `openMeta` → loads episode list for series, starts on first real season.
- `selectEpisode` → loads streams for that episode.
- `playStream` → invokes `play_stream` command.
- Series modal: wide two-pane (episode list left, stream list right).
- `hasStreamAddon` check for empty-state messaging.
- Mining page lives in `desktop/src/MiningPage.tsx`: player status, "Mine current line" button, live updates from `mined-card` events, editable sentence + note per card, audio playback, delete, "Export JSON" (reveals the folder in Finder).

## Recent Changes (latest session)

1. Rewrote mpv IPC as a JSON client (`MpvIpc`); fixed wrong property names, missing replies, and socket-path length.
2. Added `mining.rs`: card store, screenshot + ffmpeg audio clip, JSON export (`kotoba.cards/v1`).
3. In-player mining key (`b`) with OSD feedback and webview events.
4. Mining page UI (`MiningPage.tsx`) + styles at the end of `App.css`.
5. Each launch quits the previous mpv (fixes stale-socket issue).
6. `--slang` now prefers Japanese subs (`jpn,japanese,ja,eng`): mining needs the Japanese line.
7. Removed `capture_subtitle_screenshot` and `MiningCard` (superseded by `MinedCard`).

Verified headlessly with `crates/core/examples/mine_check.rs` against real mpv 0.42 on a generated clip: sentence + timing, screenshot, 3.0s audio clip, `None` between lines, the `b` key event, and export. **Not yet verified**: the full GUI flow in `npm run tauri dev` with a real torrent.

## What's NOT Done (Next Steps)

### High Priority
- [ ] **Manual end-to-end test** in the app with a real torrent + Japanese subs (press `b` in mpv, check the Mining page).
- [ ] **Subtitle pipeline**: many releases have no Japanese subs embedded. Attach external `.ass`/`.srt` (`sub-add` over IPC) from add-on `subtitles` resources or a local file / Jimaku-style source.

### Medium Priority
- [ ] **Local network broadcast** of mined cards to the mobile app (alternative to file export).
- [ ] Mining from direct-URL (non-torrent) streams: audio cut works via ffmpeg over HTTP but may be slow/time out (30s cap).
- [ ] **mpv window embedding** (`--wid`), still deferred.
- [ ] Settings page (mine key, screenshot with/without subs, audio padding, export location).

### Low Priority
- [ ] **Subtitle retiming**: `alass` integration.
- [ ] Mining several consecutive lines into one card.
- [ ] **Git**: the repo is still not initialised (no commits).

## Key Design Decisions

1. **mpv as external process**: mpv handles ASS subtitles, hardware acceleration, seeking. IPC socket is the mining bridge. User asked about embedding; explained tradeoffs.
2. **No AnkiConnect**: User is building their own flashcard app. Mining data should be exportable as JSON.
3. **Stremio add-on protocol**: No custom plugin format; all sources speak HTTP manifest + resource endpoints.
4. **resources deserializer**: Custom `deserialize_resources` accepts both string and object shapes (fixes reload bug).
5. **Series episode support**: `fetch_meta` returns video list; UI starts on first real season (skips season 0/Specials).

## Known Issues

1. `sub-start`/`sub-end` include `sub-delay`; if the user shifts subs in mpv, the audio clip follows the shifted timing (usually what you want).
2. The mine listener's OSD message and webview event fire per keypress; rapid repeated presses run sequentially (each waits for ffmpeg).
3. Sandboxed shells can't create the `/tmp` socket; run `mine_check` unsandboxed.

## File Locations (Key)

| File | Purpose |
|------|---------|
| `crates/core/src/mpv.rs` | mpv launcher + JSON IPC client |
| `crates/core/src/mining.rs` | card store, media capture, export |
| `crates/core/examples/mine_check.rs` | headless mpv mining test |
| `desktop/src/MiningPage.tsx` | Mining page UI |
| `crates/core/src/lib.rs` | module exports (mpv, engine, addons) |
| `crates/core/src/addons.rs` | Stremio add-on client |
| `crates/core/src/engine.rs` | torrent engine + stream server |
| `desktop/src-tauri/src/lib.rs` | Tauri commands |
| `desktop/src-tauri/Cargo.toml` | Rust deps (base64 added) |
| `desktop/src/App.tsx` | React UI |
| `desktop/src/App.css` | Styles |

## Testing

```bash
# Rust
cargo check --workspace
# Frontend
cd desktop && npm run build
# Headless add-on test
cargo run -p jp_tv_core --example addon_check -- <manifest-url>
# Headless mining test (needs mpv + ffmpeg; any video with an embedded sub track)
cargo run -p jp_tv_core --example mine_check -- <video> <out-dir>
```

## User Preferences (from conversation)

- **No AnkiConnect**: Building own flashcard app (mobile).
- **Video only**: No manga; anime, dramas, variety shows, movies.
- **UI inspiration**: Seanime-style dark theme.
- **mpv external is OK**: User asked about embedding but the design uses external mpv for subtitle support + mining.
- **Mining to own flashcard app**: JSON export or local network broadcast preferred.
- **Subtitle focus**: User wants to "think about the subtitles stuff" — the pipeline for capturing and mining subtitles.
- **Not yet implemented**: external subtitle attachment, retiming, network sync to mobile.
