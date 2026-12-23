//! Checking a torrent before download: does it hold a KiriKiri, NScripter or
//! TyranoScript game?
//!
//! The app plays KiriKiri (XP3) games (the game's data is a `data.xp3` file,
//! or a folder with `startup.tjs`) and NScripter games (its script,
//! `nscript.dat` or `0.txt`…) and TyranoScript games (`tyrano/` with the
//! game, often inside an Electron `app.asar`). Before a game is downloaded, its page checks
//! the torrent's file list. That list is part of the torrent's metadata (a
//! few KB from its peers), so no game data is downloaded.
//!
//! When the game is inside a zip, rar or 7z file, the app reads just that
//! archive's file list (its table of contents) with small random reads from
//! the torrent, and looks for those game files there. Only the pieces
//! holding the archive's file list are fetched; the archive itself is not
//! downloaded.
//!
//! Each torrent is checked once per app run and the answer is kept.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Looking for the torrent's peers and its metadata.
const METADATA_WAIT: Duration = Duration::from_secs(45);
/// One read from a torrent file (waiting for its piece to arrive).
const READ_WAIT: Duration = Duration::from_secs(25);
/// All the reads needed to list an archive.
const ARCHIVE_WAIT: Duration = Duration::from_secs(90);
/// At most this many archives in a torrent are opened.
const MAX_ARCHIVES: usize = 4;

/// What a check found in a torrent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VnCheck {
    /// `true`: the game's KiriKiri, NScripter or TyranoScript files are there; `false`: they
    /// are not; `null`: the archive could not be read.
    pub supported: Option<bool>,
    /// What was found, for the game's page: "data.xp3",
    /// "data.xp3 inside game.zip", "no game files in the torrent"…
    pub detail: String,
    /// Parts of the game's archive when it is multi-part (a RAR volume set
    /// or a split file like `.7z.001`, `.7z.002`…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<u32>,
    /// `true`: the game's data.xp3 is encrypted (the app cannot open it).
    #[serde(default)]
    pub encrypted: bool,
}

fn cache() -> &'static Mutex<HashMap<String, VnCheck>> {
    static CACHE: OnceLock<Mutex<HashMap<String, VnCheck>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// One lock per torrent hash: two checks of the same torrent wait for each
/// other instead of adding the same torrent to the session twice.
fn key_lock(key: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut locks = locks.lock().unwrap_or_else(|e| e.into_inner());
    locks
        .entry(key.to_string())
        .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// Check a magnet link's torrent for a KiriKiri, NScripter or TyranoScript game, without
/// downloading the game. Kept for the app run: a torrent is checked only once.
pub async fn check_torrent(link: &str) -> Result<VnCheck> {
    let link = link.trim();
    if !link.starts_with("magnet:") {
        bail!("only torrents can be checked before download");
    }
    let key = magnet_key(link);
    let _guard = key_lock(&key).lock_owned().await;
    if let Some(found) = cache().lock().ok().and_then(|cache| cache.get(&key).cloned()) {
        return Ok(found);
    }
    let found = check_torrent_now(link).await?;
    // A definite answer is kept; an unreadable archive or a missed peer is
    // tried again next time.
    if found.supported.is_some() {
        if let Ok(mut cache) = cache().lock() {
            cache.insert(key, found.clone());
        }
    }
    Ok(found)
}

/// The torrent's info hash (its key), from the magnet link.
fn magnet_key(link: &str) -> String {
    let lower = link.to_lowercase();
    if let Some(rest) = lower.split("xt=urn:btih:").nth(1) {
        let hash: String = rest.split('&').next().unwrap_or("").to_string();
        if (hash.len() == 40 || hash.len() == 32) && hash.chars().all(|c| c.is_ascii_alphanumeric()) {
            return hash;
        }
    }
    use sha2::{Digest, Sha256};
    Sha256::digest(link.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// One torrent session for all checks in the app run: its peer table and DHT
/// are kept warm, and checks do not compete for a DHT port with each other
/// or with a download.
async fn check_session() -> Result<std::sync::Arc<librqbit::Session>> {
    use librqbit::{DhtSessionConfig, ListenerOptions, Session, SessionOptions};

    static SESSION: tokio::sync::OnceCell<std::sync::Arc<Session>> = tokio::sync::OnceCell::const_new();
    SESSION
        .get_or_try_init(|| async {
            let dir = std::env::temp_dir().join("kofu-vn-check");
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir)?;
            Session::new_with_opts(
                dir,
                SessionOptions {
                    listen: Some(ListenerOptions { enable_upnp_port_forwarding: false, ..Default::default() }),
                    // No saved DHT state: pick a free port (a download may use the usual one).
                    dht: Some(DhtSessionConfig { persistence: None, ..Default::default() }),
                    trackers: crate::visual_novels::tracker_urls(),
                    ..Default::default()
                },
            )
            .await
            .context("starting the torrent session")
        })
        .await
        .cloned()
}

async fn check_torrent_now(magnet: &str) -> Result<VnCheck> {
    let session = check_session().await?;
    check_in_session(&session, magnet).await
}

async fn check_in_session(session: &std::sync::Arc<librqbit::Session>, magnet: &str) -> Result<VnCheck> {
    use librqbit::{AddTorrent, AddTorrentOptions};

    // Paused: fetch the metadata (the file list) only. No game data yet.
    let added = tokio::time::timeout(
        METADATA_WAIT,
        session.add_torrent(
            AddTorrent::from_url(magnet.to_string()),
            Some(AddTorrentOptions { paused: true, overwrite: true, ..Default::default() }),
        ),
    )
    .await
    .map_err(|_| anyhow!("no peer sent the torrent's file list in time (it may have no seeders left)"))?
    .context("adding the torrent")?;
    let handle = added.into_handle().ok_or_else(|| anyhow!("the torrent did not start"))?;
    let outcome = inspect_torrent(session, &handle).await;
    let _ = session.delete(librqbit::api::TorrentIdOrHash::Id(handle.id()), true).await;
    outcome
}

/// Look through a torrent's file list (and its archives' lists) for the game.
async fn inspect_torrent(session: &std::sync::Arc<librqbit::Session>, handle: &std::sync::Arc<librqbit::ManagedTorrent>) -> Result<VnCheck> {
    handle.wait_until_initialized().await.context("reading the torrent's files")?;
    let files: Vec<(String, u64)> = handle
        .with_metadata(|metadata| {
            metadata
                .file_infos
                .iter()
                .map(|file| (file.relative_filename.to_string_lossy().replace('\\', "/"), file.len))
                .collect()
        })
        .context("reading the torrent's files")?;
    let names: Vec<String> = files.iter().map(|(name, _)| name.clone()).collect();
    let index_of = |name: &str| files.iter().position(|(candidate, _)| candidate == name);

    // Is the game's data directly in the torrent?
    let direct = names
        .iter()
        .find(|name| is_data_xp3(name))
        .or_else(|| names.iter().find(|name| is_game_file(name)));
    if let Some(hit) = direct {
        let detail = base_name(hit).to_string();
        if is_data_xp3(hit) {
            if let Some(index) = index_of(hit) {
                let _ = session.unpause(handle).await;
                if let Ok(head) = read_torrent_head(handle, index).await {
                    if crate::visual_novels::xp3_head_state(&head) == Some(false) {
                        return Ok(VnCheck {
                            supported: Some(false),
                            detail: format!("{detail} is encrypted (not supported)"),
                            parts: None,
                            encrypted: true,
                        });
                    }
                }
            }
        }
        return Ok(VnCheck { supported: Some(true), detail, parts: None, encrypted: false });
    }

    // Otherwise look inside the torrent's archives (single files, RAR volume
    // sets or split files like `.7z.001`, `.7z.002`…).
    let groups = crate::visual_novels::archive_groups(&names);
    if groups.is_empty() {
        let detail = if names.iter().any(|name| is_console_file(name)) {
            "no KiriKiri, NScripter or TyranoScript game files in the torrent (a Switch game file)".into()
        } else {
            "no KiriKiri, NScripter or TyranoScript game files in the torrent".into()
        };
        return Ok(VnCheck { supported: Some(false), detail, parts: None, encrypted: false });
    }

    // Let the torrent download small parts: only the pieces read below.
    session.unpause(handle).await.context("starting the torrent")?;
    let mut errors = Vec::new();
    let mut opened = 0usize;
    for group in groups.iter().take(MAX_ARCHIVES) {
        opened += 1;
        let Some(ext) = archive_ext(&group.archive) else {
            errors.push(format!("{}: unknown archive type", base_name(&group.archive)));
            continue;
        };
        let read = if group.join && group.names.len() > 1 {
            let mut parts = Vec::new();
            let mut missing = None;
            for name in &group.names {
                match index_of(name) {
                    Some(index) => parts.push((index, files[index].1)),
                    None => {
                        missing = Some(name.clone());
                        break;
                    }
                }
            }
            match missing {
                Some(name) => Err(anyhow!("{} is not in the torrent", base_name(&name))),
                None => read_archive_names_joined(handle, parts, ext).await,
            }
        } else {
            let open_name = if group.join { &group.names[0] } else { &group.archive };
            match index_of(open_name) {
                Some(index) => read_archive_names(handle, index, ext).await,
                None => Err(anyhow!("{} is not in the torrent", base_name(open_name))),
            }
        };
        match read {
            Ok(inner) => {
                if let Some(hit) = inner.names.iter().find(|name| is_data_xp3(name)).or_else(|| inner.names.iter().find(|name| is_game_file(name))) {
                    let parts = (group.names.len() > 1).then_some(group.names.len() as u32);
                    if is_data_xp3(hit) && inner.xp3_head.as_deref().and_then(crate::visual_novels::xp3_head_state) == Some(false) {
                        return Ok(VnCheck {
                            supported: Some(false),
                            detail: format!("{} inside {} is encrypted (not supported)", base_name(hit), base_name(&group.archive)),
                            parts,
                            encrypted: true,
                        });
                    }
                    return Ok(VnCheck {
                        supported: Some(true),
                        detail: format!("{} inside {}", base_name(hit), base_name(&group.archive)),
                        parts,
                        encrypted: false,
                    });
                }
            }
            Err(err) => errors.push(format!("{}: {err:#}", base_name(&group.archive))),
        }
    }
    if !errors.is_empty() {
        let detail = if errors.len() == opened {
            format!("couldn't check: {}", errors.join("; "))
        } else {
            format!("couldn't check all archives: {}", errors.join("; "))
        };
        return Ok(VnCheck { supported: None, detail, parts: None, encrypted: false });
    }
    let looked: Vec<&str> = groups.iter().take(MAX_ARCHIVES).map(|group| base_name(&group.archive)).collect();
    Ok(VnCheck { supported: Some(false), detail: format!("no KiriKiri, NScripter or TyranoScript game files inside {}", looked.join(", ")), parts: None, encrypted: false })
}

/// The file's name without its folders.
fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// A file the app can start a KiriKiri, NScripter or TyranoScript game
/// with (for TyranoScript: its engine's main file, or the Electron archive
/// a Windows release keeps the game in).
fn is_game_file(path: &str) -> bool {
    let name = base_name(path).to_lowercase();
    let path = path.replace('\\', "/").to_lowercase();
    name == "data.xp3"
        || name == "startup.tjs"
        || crate::visual_novels::NSCRIPTER_SCRIPTS.contains(&name.as_str())
        || path.ends_with("tyrano/plugins/kag/kag.js")
        || path.ends_with("tyrano/tyrano.js")
        || path.ends_with("data/system/config.tjs")
        || name == "app.asar"
}

/// The game's main data file.
fn is_data_xp3(path: &str) -> bool {
    base_name(path).eq_ignore_ascii_case("data.xp3")
}

/// A Switch game file (NSP, XCI, …), which the app cannot use.
fn is_console_file(path: &str) -> bool {
    let name = base_name(path).to_lowercase();
    [".nsp", ".nsz", ".xci", ".xcz"].iter().any(|ext| name.ends_with(ext))
}

/// "zip", "rar" or "7z" for an archive's file name.
fn archive_ext(path: &str) -> Option<&'static str> {
    let name = base_name(path).to_lowercase();
    if name.ends_with(".zip") {
        Some("zip")
    } else if name.ends_with(".rar") {
        Some("rar")
    } else if name.ends_with(".7z") {
        Some("7z")
    } else {
        None
    }
}

/// The names in a torrent file (a zip, rar or 7z archive), reading only the
/// archive's file list from the torrent.
async fn read_archive_names(handle: &std::sync::Arc<librqbit::ManagedTorrent>, file_index: usize, ext: &'static str) -> Result<ArchiveListing> {
    let handle = handle.clone();
    let runtime = tokio::runtime::Handle::current();
    let task = tokio::task::spawn_blocking(move || -> Result<ArchiveListing> {
        let stream = runtime
            .block_on(async {
                tokio::time::timeout(READ_WAIT, handle.stream(file_index)).await
            })
            .map_err(|_| anyhow!("timed out opening the file"))?
            .context("opening the file")?;
        let mut reader = AsyncReader { runtime: runtime.clone(), inner: stream };
        archive_listing(&mut reader, ext)
    });
    tokio::time::timeout(ARCHIVE_WAIT, task)
        .await
        .map_err(|_| anyhow!("timed out reading the archive"))?
        .context("reading the archive")?
}

/// The first bytes of a torrent file (enough to see an XP3 header).
async fn read_torrent_head(handle: &std::sync::Arc<librqbit::ManagedTorrent>, file_index: usize) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut stream = tokio::time::timeout(READ_WAIT, handle.clone().stream(file_index))
        .await
        .map_err(|_| anyhow!("timed out opening the file"))?
        .context("opening the file")?;
    let mut head = vec![0u8; 16];
    let mut read = 0usize;
    while read < head.len() {
        let count = tokio::time::timeout(READ_WAIT, stream.read(&mut head[read..]))
            .await
            .map_err(|_| anyhow!("timed out reading the file"))?
            .context("reading the file")?;
        if count == 0 {
            break;
        }
        read += count;
    }
    head.truncate(read);
    Ok(head)
}

/// Like `read_archive_names`, over a split archive's pieces (`.7z.001`,
/// `.7z.002`…): the pieces are read as one joined file.
async fn read_archive_names_joined(
    handle: &std::sync::Arc<librqbit::ManagedTorrent>,
    parts: Vec<(usize, u64)>,
    ext: &'static str,
) -> Result<ArchiveListing> {
    let handle = handle.clone();
    let runtime = tokio::runtime::Handle::current();
    let task = tokio::task::spawn_blocking(move || -> Result<ArchiveListing> {
        let total: u64 = parts.iter().map(|(_, len)| *len).sum();
        let mut reader = ChainReader { runtime, handle, files: parts, pos: 0, total };
        archive_listing(&mut reader, ext)
    });
    tokio::time::timeout(ARCHIVE_WAIT, task)
        .await
        .map_err(|_| anyhow!("timed out reading the archive"))?
        .context("reading the archive")?
}

/// A blocking `Read + Seek` over several torrent files as one joined file
/// (the pieces of a split archive).
struct ChainReader {
    runtime: tokio::runtime::Handle,
    handle: std::sync::Arc<librqbit::ManagedTorrent>,
    /// (file index, length) of each piece, in order.
    files: Vec<(usize, u64)>,
    pos: u64,
    total: u64,
}

impl Read for ChainReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() || self.pos >= self.total {
            return Ok(0);
        }
        let mut done = 0;
        while done < buf.len() && self.pos < self.total {
            let mut start = 0u64;
            let mut found = None;
            for &(index, len) in &self.files {
                if self.pos < start + len {
                    found = Some((index, self.pos - start, len - (self.pos - start)));
                    break;
                }
                start += len;
            }
            let Some((index, offset, remaining)) = found else { break };
            let want = (buf.len() - done).min(remaining as usize);
            let runtime = self.runtime.clone();
            let handle = self.handle.clone();
            let mut slice = &mut buf[done..done + want];
            let read = runtime.block_on(async {
                use tokio::io::{AsyncReadExt, AsyncSeekExt};
                let timed_out = || std::io::Error::new(std::io::ErrorKind::TimedOut, "the torrent did not send the data");
                let other = |err: anyhow::Error| std::io::Error::new(std::io::ErrorKind::Other, err.to_string());
                let mut stream = tokio::time::timeout(READ_WAIT, handle.stream(index))
                    .await
                    .map_err(|_| timed_out())?
                    .map_err(other)?;
                tokio::time::timeout(READ_WAIT, stream.seek(SeekFrom::Start(offset)))
                    .await
                    .map_err(|_| timed_out())??;
                tokio::time::timeout(READ_WAIT, stream.read(&mut slice))
                    .await
                    .map_err(|_| timed_out())?
            })?;
            if read == 0 {
                break;
            }
            done += read;
            self.pos += read as u64;
        }
        Ok(done)
    }
}

impl Seek for ChainReader {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let next = match from {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::End(n) => self.total as i128 + n as i128,
            SeekFrom::Current(n) => self.pos as i128 + n as i128,
        };
        if next < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before the start"));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

/// A blocking `Read + Seek` over a torrent file (random reads; only the
/// pieces asked for are fetched).
struct AsyncReader<R> {
    runtime: tokio::runtime::Handle,
    inner: R,
}

impl<R: tokio::io::AsyncRead + tokio::io::AsyncSeek + Unpin> Read for AsyncReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let runtime = self.runtime.clone();
        let inner = &mut self.inner;
        runtime.block_on(async {
            tokio::time::timeout(READ_WAIT, tokio::io::AsyncReadExt::read(inner, buf))
                .await
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "the torrent did not send the data"))?
        })
    }
}

impl<R: tokio::io::AsyncRead + tokio::io::AsyncSeek + Unpin> Seek for AsyncReader<R> {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let runtime = self.runtime.clone();
        let inner = &mut self.inner;
        runtime.block_on(async {
            tokio::time::timeout(READ_WAIT, tokio::io::AsyncSeekExt::seek(inner, from))
                .await
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "the torrent did not send the data"))?
        })
    }
}

/// What an archive's file list shows: its names, and the start of its
/// data.xp3 (when the archive format lets it be read without unpacking all).
struct ArchiveListing {
    names: Vec<String>,
    xp3_head: Option<Vec<u8>>,
}

/// The file names in an archive, from its header or its table of contents
/// (the archive's data is not read).
fn archive_listing<R: Read + Seek>(reader: &mut R, ext: &str) -> Result<ArchiveListing> {
    let mut head = [0u8; 8];
    let read = read_up_to(reader, &mut head)?;
    reader.seek(SeekFrom::Start(0))?;
    let head = &head[..read];
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
        return zip_listing(reader);
    }
    if head.starts_with(b"7z\xbc\xaf\x27\x1c") {
        return sevenz_listing(reader);
    }
    if head.starts_with(b"Rar!\x1a\x07\x01") {
        return Ok(ArchiveListing { names: rar5_names(reader)?, xp3_head: None });
    }
    if head.starts_with(b"Rar!\x1a\x07\x00") {
        return Ok(ArchiveListing { names: rar4_names(reader)?, xp3_head: None });
    }
    match ext {
        "zip" => zip_listing(reader),
        "7z" => sevenz_listing(reader),
        "rar" => bail!("not a readable rar archive"),
        _ => bail!("unknown archive type"),
    }
}

fn zip_listing<R: Read + Seek>(reader: &mut R) -> Result<ArchiveListing> {
    let mut archive = zip::ZipArchive::new(reader).context("reading the zip's file list")?;
    let mut names = Vec::new();
    let mut xp3_head = None;
    for index in 0..archive.len() {
        let Ok(mut entry) = archive.by_index(index) else { continue };
        let name = decode_name(entry.name_raw());
        names.push(name.clone());
        if xp3_head.is_none() && is_data_xp3(&name) {
            let mut head = vec![0u8; 16];
            if let Ok(read) = read_up_to(&mut entry, &mut head) {
                head.truncate(read);
                xp3_head = Some(head);
            }
        }
    }
    Ok(ArchiveListing { names, xp3_head })
}

fn sevenz_listing<R: Read + Seek>(reader: &mut R) -> Result<ArchiveListing> {
    use sevenz_rust2::EntryDecision;
    let mut archive = sevenz_rust2::ArchiveReader::new(reader, sevenz_rust2::Password::empty())
        .map_err(|err| anyhow!("reading the 7z's file list: {err}"))?;
    let names: Vec<String> = archive.archive().files.iter().map(|file| file.name.clone()).collect();
    let mut xp3_head = None;
    if names.iter().any(|name| is_data_xp3(name)) {
        let mut found = None;
        let scanned = archive.for_each_entries_with_decision(|entry, rd| {
            if is_data_xp3(&entry.name) {
                let mut head = vec![0u8; 16];
                let read = read_up_to(rd, &mut head).unwrap_or(0);
                head.truncate(read);
                found = Some(head);
                return Ok(EntryDecision::Stop);
            }
            Ok(EntryDecision::Continue)
        });
        if scanned.is_ok() || found.is_some() {
            xp3_head = found;
        }
    }
    Ok(ArchiveListing { names, xp3_head })
}

/// RAR5: walk the block headers (each file's header has its name), skipping
/// over the file data.
fn rar5_names<R: Read + Seek>(reader: &mut R) -> Result<Vec<String>> {
    use rar_rs::wire::{FileHeader, read_block};
    let len = reader.seek(SeekFrom::End(0))?;
    let mut names = Vec::new();
    let mut pos = 8u64;
    for _ in 0..20000 {
        if pos >= len {
            break;
        }
        reader.seek(SeekFrom::Start(pos))?;
        let meta = match read_block(reader, None) {
            Ok(Some(meta)) => meta,
            Ok(None) => break,
            Err(err) => bail!("reading the rar's file list: {err}"),
        };
        if meta.block_type == 2 {
            if let Ok(header) = FileHeader::from_raw(&meta.raw, meta.data_offset) {
                if !header.is_directory && !header.name.is_empty() {
                    names.push(header.name);
                }
            }
        } else if meta.block_type == 5 {
            break;
        }
        if meta.data_end <= pos {
            break;
        }
        pos = meta.data_end;
    }
    Ok(names)
}

/// RAR 4.x: walk the block headers (file headers carry the name and the
/// packed size to skip).
fn rar4_names<R: Read + Seek>(reader: &mut R) -> Result<Vec<String>> {
    const FILE_HEAD: u8 = 0x74;
    const END_HEAD: u8 = 0x7b;
    const LONG_BLOCK: u16 = 0x8000;
    const LARGE: u16 = 0x0100;
    const UNICODE: u16 = 0x0200;

    let len = reader.seek(SeekFrom::End(0))?;
    let mut names = Vec::new();
    let mut pos = 7u64;
    for _ in 0..20000 {
        if pos + 7 > len {
            break;
        }
        reader.seek(SeekFrom::Start(pos))?;
        let mut base = [0u8; 7];
        if read_up_to(reader, &mut base)? < 7 {
            break;
        }
        let head_type = base[2];
        let flags = u16::from_le_bytes([base[3], base[4]]);
        let head_size = u16::from_le_bytes([base[5], base[6]]) as u64;
        if head_size < 7 {
            bail!("reading the rar's file list: bad header");
        }
        if head_type == END_HEAD {
            break;
        }
        let mut head = vec![0u8; head_size as usize];
        head[..7].copy_from_slice(&base);
        if head_size > 7 {
            read_up_to(reader, &mut head[7..])?;
        }
        let long = flags & LONG_BLOCK != 0;
        let packed = if long && head.len() >= 11 {
            u32::from_le_bytes(head[7..11].try_into().unwrap()) as u64
        } else {
            0
        };
        let mut data_size = packed;
        if head_type == FILE_HEAD && head.len() >= 32 {
            let large = flags & LARGE != 0;
            if large && head.len() >= 40 {
                data_size = (u64::from(u32::from_le_bytes(head[32..36].try_into().unwrap())) << 32) | u64::from(packed as u32);
            }
            let name_size = u16::from_le_bytes(head[26..28].try_into().unwrap()) as usize;
            let name_start = if large { 40 } else { 32 };
            if name_size > 0 && name_start + name_size <= head.len() {
                let raw = &head[name_start..name_start + name_size];
                // With the Unicode flag the name field holds the encoded name,
                // a NUL, then extra Unicode data: the encoded name is enough.
                let raw = if flags & UNICODE != 0 { raw.split(|&b| b == 0).next().unwrap_or(raw) } else { raw };
                let name = decode_name(raw);
                if !name.is_empty() {
                    names.push(name.replace('\\', "/"));
                }
            }
        }
        pos += head_size + data_size;
    }
    Ok(names)
}

/// A file name's bytes: UTF-8, else Shift-JIS (Japanese archives).
fn decode_name(raw: &[u8]) -> String {
    let raw = raw.strip_suffix(&[0]).unwrap_or(raw);
    let name = match std::str::from_utf8(raw) {
        Ok(name) => name.to_string(),
        Err(_) => encoding_rs::SHIFT_JIS.decode(raw).0.into_owned(),
    };
    // Fullwidth slashes are folder separators too.
    name.replace(['／', '＼'], "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn zip_with(names: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (name, data) in names {
                zip.start_file(*name, options).unwrap();
                std::io::Write::write_all(&mut zip, data).unwrap();
            }
            zip.finish().unwrap();
        }
        out.into_inner()
    }

    #[test]
    fn finds_game_files_and_archives() {
        assert!(is_game_file("ゲーム/data.xp3"));
        assert!(is_game_file("DATA.XP3"));
        assert!(is_game_file("startup.tjs"));
        assert!(is_game_file("narcissu/nscript.dat"));
        assert!(is_game_file("NSCRIPTER/0.txt"));
        assert!(!is_game_file("game.exe"));
        assert_eq!(archive_ext("folder/Game.zip"), Some("zip"));
        assert_eq!(archive_ext("Game.RAR"), Some("rar"));
        assert_eq!(archive_ext("Game.7z"), Some("7z"));
        assert_eq!(archive_ext("data.xp3"), None);
    }

    #[test]
    fn reads_zip_names() {
        let bytes = zip_with(&[("ゲーム/data.xp3", b"XP3"), ("readme.txt", b"hi")]);
        let mut reader = Cursor::new(bytes);
        let listing = archive_listing(&mut reader, "zip").unwrap();
        let names = listing.names;
        assert!(names.iter().any(|n| n == "ゲーム/data.xp3"), "{names:?}");
        assert_eq!(listing.xp3_head.as_deref(), Some(&b"XP3"[..]));
    }

    #[test]
    fn reads_data_xp3_head_from_archives() {
        let plain = b"XP3\r\n \n\x1a\x8b\x67\x01rest";
        assert_eq!(crate::visual_novels::xp3_head_state(plain), Some(true));
        assert_eq!(crate::visual_novels::xp3_head_state(b"garbage, encrypted archive"), Some(false));
        assert_eq!(crate::visual_novels::xp3_head_state(b"XP3"), None);

        let bytes = zip_with(&[("game/data.xp3", plain)]);
        let mut reader = Cursor::new(bytes);
        let listing = archive_listing(&mut reader, "zip").unwrap();
        assert_eq!(crate::visual_novels::xp3_head_state(listing.xp3_head.as_deref().unwrap()), Some(true));

        let encrypted = zip_with(&[("game/data.xp3", b"\x01\x02\x03\x04\x05\x06\x07\x08encrypted")]);
        let mut reader = Cursor::new(encrypted);
        let listing = archive_listing(&mut reader, "zip").unwrap();
        assert_eq!(crate::visual_novels::xp3_head_state(listing.xp3_head.as_deref().unwrap()), Some(false));
    }

    #[test]
    fn reads_7z_names() {
        let dir = std::env::temp_dir().join(format!("kofu-probe-7z-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("src");
        std::fs::create_dir_all(src.join("ゲーム")).unwrap();
        std::fs::write(src.join("ゲーム/data.xp3"), b"XP3").unwrap();
        let archive = dir.join("game.7z");
        sevenz_rust2::compress_to_path(&src, &archive).unwrap();
        let bytes = std::fs::read(&archive).unwrap();
        let mut reader = Cursor::new(bytes);
        let names = archive_listing(&mut reader, "7z").unwrap().names;
        assert!(names.iter().any(|n| n.ends_with("data.xp3")), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_rar_names() {
        let dir = std::env::temp_dir().join(format!("kofu-probe-rar-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("game.rar");
        {
            let mut writer = rar_rs::ArchiveWriter::create(&archive).unwrap();
            writer.add_bytes("ゲーム/data.xp3", b"XP3").unwrap();
            writer.add_bytes("readme.txt", b"hi").unwrap();
            writer.finish().unwrap();
        }
        let bytes = std::fs::read(&archive).unwrap();
        let mut reader = Cursor::new(bytes);
        let names = archive_listing(&mut reader, "rar").unwrap().names;
        assert!(names.iter().any(|n| n.ends_with("data.xp3")), "{names:?}");
        assert!(names.iter().any(|n| n == "readme.txt"), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_torrent_keys() {
        let magnet = "magnet:?xt=urn:btih:ABCDEF0123456789ABCDEF0123456789ABCDEF01&dn=game";
        assert_eq!(magnet_key(magnet), "abcdef0123456789abcdef0123456789abcdef01");
        assert_eq!(magnet_key("magnet:?xt=urn:btih:zz").len(), 64);
    }
}

/// Read until `buf` is full or the end is reached.
fn read_up_to<R: Read + ?Sized>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        match reader.read(&mut buf[done..]) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(done)
}

