use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use librqbit::http_api::{HttpApi, HttpApiOptions};
use librqbit::{
    AddTorrent, AddTorrentOptions, Api, ListenerOptions, ManagedTorrent, Session, SessionOptions, TorrentStatsState,
};
use librqbit_dualstack_sockets::{BindOpts, TcpListener};
use serde::Serialize;
use tokio::sync::RwLock;

const VIDEO_EXTS: [&str; 10] = [
    "mkv", "mp4", "avi", "m4v", "webm", "ts", "m2ts", "mov", "ogv", "wmv",
];

fn is_video(path: &str) -> bool {
    match std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
    {
        Some(ext) => VIDEO_EXTS.contains(&ext.as_str()),
        None => false,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FileView {
    pub id: usize,
    pub name: String,
    pub len: u64,
    pub is_video: bool,
    pub stream_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TorrentView {
    pub id: usize,
    pub info_hash: String,
    pub name: String,
    pub state: String,
    /// 0.0 ..= 1.0
    pub progress: f64,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub download_speed: String,
    pub upload_speed: String,
    /// Peers currently connected.
    pub peers: usize,
    pub files: Vec<FileView>,
}

/// Owns the BitTorrent session and the local HTTP endpoint the player streams from.
///
/// Torrents are for watching, not keeping: each one downloads into its own
/// folder under `streaming/`, which is deleted when the torrent is, and
/// whatever a crash left there is cleared at the next start.
pub struct Engine {
    session: Arc<Session>,
    /// Local stream port (may change if the server has to be rebound).
    port: std::sync::atomic::AtomicU16,
    /// The stream server's task, to replace it when it stops answering.
    server: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    torrents: RwLock<HashMap<usize, Arc<ManagedTorrent>>>,
    streaming_dir: PathBuf,
    /// The one file each torrent is downloading.
    focused: RwLock<HashMap<usize, usize>>,
}

/// Added to every torrent (long-running public trackers).
const PUBLIC_TRACKERS: &[&str] = &[
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://tracker.dler.org:6969/announce",
    "udp://explodie.org:6969/announce",
    "https://tracker.opentrackr.org:443/announce",
];

/// How long to look for a torrent's peers before giving up: rare torrents
/// (a few seeders, found through DHT) can take a minute or two.
const METADATA_WAIT: std::time::Duration = std::time::Duration::from_secs(150);

/// Download folder of torrents being watched (only the engine writes here).
const STREAMING: &str = "streaming";

impl Engine {
    pub async fn start(download_dir: PathBuf) -> Result<Arc<Self>> {
        tokio::fs::create_dir_all(&download_dir)
            .await
            .with_context(|| format!("creating download dir {}", download_dir.display()))?;
        // Leftovers from a crash or a forced quit.
        let streaming_dir = download_dir.join(STREAMING);
        let _ = tokio::fs::remove_dir_all(&streaming_dir).await;

        let session = Session::new_with_opts(
            download_dir,
            SessionOptions {
                // Accept incoming connections and ask the router to forward
                // the port (UPnP): in a small swarm the few seeders are often
                // behind a router too, and two such peers can only meet if
                // one of them can be reached.
                listen: Some(ListenerOptions { enable_upnp_port_forwarding: true, ..Default::default() }),
                // Well-known public trackers on every torrent, on top of the
                // ones in its magnet: more ways to find the few peers there are.
                trackers: PUBLIC_TRACKERS.iter().filter_map(|t| reqwest::Url::parse(t).ok()).collect(),
                ..Default::default()
            },
        )
        .await?;

        let (port, listener) = bind_stream_listener()?;
        let server = serve_streams(&session, listener);

        Ok(Arc::new(Self {
            session,
            port: std::sync::atomic::AtomicU16::new(port),
            server: std::sync::Mutex::new(Some(server)),
            torrents: RwLock::new(HashMap::new()),
            streaming_dir,
            focused: RwLock::new(HashMap::new()),
        }))
    }

    pub fn port(&self) -> u16 {
        self.port.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Accepts a magnet link, an info hash, or a local .torrent path.
    pub async fn add(&self, uri: &str) -> Result<TorrentView> {
        let uri = uri.trim();
        if uri.is_empty() {
            return Err(anyhow!("empty torrent"));
        }

        // A magnet with no reachable peers would otherwise hang the UI while it
        // waits for metadata that is never coming.
        let response = tokio::time::timeout(
            METADATA_WAIT,
            self.session.add_torrent(
                AddTorrent::from_url(uri.to_owned()),
                Some(AddTorrentOptions {
                    overwrite: true,
                    // Nothing downloads until a file is picked (`stream_url`):
                    // a season pack shouldn't fetch every episode.
                    paused: true,
                    // Own folder per torrent, so deleting it removes everything.
                    sub_folder: Some(format!("{STREAMING}/{}", unique_name())),
                    ..Default::default()
                }),
            ),
        )
        .await
        .map_err(|_| {
            anyhow!(
                "No one sharing this torrent could be reached in {} minutes — it may have no seeders left. Try another stream.",
                METADATA_WAIT.as_secs_f64() / 60.0
            )
        })?
        .with_context(|| format!("adding torrent {uri}"))?;

        let handle = response
            .into_handle()
            .ok_or_else(|| anyhow!("torrent was listed but not started"))?;

        self.torrents
            .write()
            .await
            .insert(handle.id(), handle.clone());

        self.view(&handle)
    }

    async fn focus(&self, handle: &Arc<ManagedTorrent>, file_id: usize) -> Result<()> {
        let id = handle.id();
        if self.focused.read().await.get(&id) != Some(&file_id) {
            handle.wait_until_initialized().await?;
            // A running torrent has to restart to reopen files for a new choice.
            let was_running = !handle.is_paused();
            if was_running {
                self.session.pause(handle).await?;
            }
            self.session
                .update_only_files(handle, &std::iter::once(file_id).collect())
                .await
                .context("choosing the file to download")?;
            self.focused.write().await.insert(id, file_id);
        }
        if handle.is_paused() {
            self.session.unpause(handle).await?;
        }
        Ok(())
    }

    /// Stop uploading (and downloading) without deleting anything.
    pub async fn pause(&self, torrent_id: usize) -> Result<()> {
        let handle = self.handle(torrent_id).await?;
        if !handle.is_paused() {
            self.session.pause(&handle).await?;
        }
        Ok(())
    }

    pub async fn resume(&self, torrent_id: usize) -> Result<()> {
        let handle = self.handle(torrent_id).await?;
        if handle.is_paused() {
            self.session.unpause(&handle).await?;
        }
        Ok(())
    }

    /// Stop a torrent and delete its downloaded files.
    pub async fn delete(&self, torrent_id: usize) -> Result<()> {
        self.torrents.write().await.remove(&torrent_id);
        self.focused.write().await.remove(&torrent_id);
        self.session.delete(torrent_id.into(), true).await
    }

    /// Delete every torrent (on quit).
    pub async fn delete_all(&self) {
        let ids: Vec<usize> = self.torrents.read().await.keys().copied().collect();
        for id in ids {
            let _ = self.delete(id).await;
        }
        let _ = tokio::fs::remove_dir_all(&self.streaming_dir).await;
    }

    async fn handle(&self, torrent_id: usize) -> Result<Arc<ManagedTorrent>> {
        self.torrents
            .read()
            .await
            .get(&torrent_id)
            .cloned()
            .ok_or_else(|| anyhow!("unknown torrent {torrent_id}"))
    }

    /// One torrent's current state.
    pub async fn get(&self, torrent_id: usize) -> Option<TorrentView> {
        let handle = self.handle(torrent_id).await.ok()?;
        self.view(&handle).ok()
    }

    pub async fn list(&self) -> Vec<TorrentView> {
        let handles: Vec<_> = self.torrents.read().await.values().cloned().collect();
        handles.iter().filter_map(|h| self.view(h).ok()).collect()
    }

    /// Stream URL for a file inside a managed torrent. The torrent then
    /// downloads that file only (and starts, if it was waiting).
    pub async fn stream_url(&self, torrent_id: usize, file_id: usize) -> Result<String> {
        let handle = self.handle(torrent_id).await?;
        self.focus(&handle, file_id).await?;

        let valid = handle
            .with_metadata(|meta| {
                meta.file_infos
                    .get(file_id)
                    .map(|f| f.relative_filename.to_string_lossy().to_string())
            })
            .unwrap_or(None);

        match valid {
            Some(name) => Ok(format!(
                "http://127.0.0.1:{}/torrents/{}/stream/{}",
                self.port(), torrent_id, file_id
            ))
            .map(|url| {
                let _ = name;
                url
            }),
            None => Err(anyhow!("file {file_id} not found in torrent {torrent_id}")),
        }
    }

    fn view(&self, handle: &Arc<ManagedTorrent>) -> Result<TorrentView> {
        let stats = handle.stats();
        let id = handle.id();

        let state = match &stats.state {
            TorrentStatsState::Live => "live",
            TorrentStatsState::Paused => "paused",
            TorrentStatsState::Initializing { .. } => "initializing",
            TorrentStatsState::Error => "error",
        }
        .to_string();

        let (download_speed, upload_speed, peers) = match &stats.live {
            Some(live) => (
                live.download_speed.to_string(),
                live.upload_speed.to_string(),
                live.snapshot.peer_stats.live as usize,
            ),
            None => ("—".to_string(), "—".to_string(), 0),
        };

        let files = handle
            .with_metadata(|meta| {
                meta.file_infos
                    .iter()
                    .enumerate()
                    .map(|(index, file)| {
                        let name = file.relative_filename.to_string_lossy().to_string();
                        FileView {
                            id: index,
                            is_video: is_video(&name),
                            name,
                            len: file.len,
                            stream_url: format!(
                                "http://127.0.0.1:{}/torrents/{}/stream/{}",
                                self.port(), id, index
                            ),
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let progress = if stats.total_bytes == 0 {
            0.0
        } else {
            stats.progress_bytes as f64 / stats.total_bytes as f64
        };

        Ok(TorrentView {
            id,
            info_hash: handle.info_hash().as_string(),
            name: handle.name().unwrap_or_else(|| "Untitled torrent".to_string()),
            state,
            progress,
            downloaded_bytes: stats.progress_bytes,
            total_bytes: stats.total_bytes,
            download_speed,
            upload_speed,
            peers,
            files,
        })
    }
}

/// Bind to loopback only: the stream endpoint should never be exposed on the LAN
/// until we deliberately add a "share to my other devices" toggle.
/// The local HTTP server players stream torrents from.
fn serve_streams(session: &Arc<Session>, listener: TcpListener) -> tokio::task::JoinHandle<()> {
    let api = Api::new(session.clone(), None, None);
    let http = HttpApi::new(api, Some(HttpApiOptions { allow_create: true, ..Default::default() }));
    tokio::spawn(async move {
        if let Err(err) = http.make_http_api_and_run(listener, None).await {
            eprintln!("stream server stopped: {err:#}");
        }
    })
}

/// Does something answer on this local port?
pub async fn local_port_answers(port: u16) -> bool {
    let connect = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port));
    matches!(tokio::time::timeout(std::time::Duration::from_secs(1), connect).await, Ok(Ok(_)))
}

/// Does a local HTTP server on this port really answer (a request, not
/// just a connection: after iOS suspends the app, a dead server's socket
/// can still take connections)?
pub async fn local_http_answers(port: u16, path: &str) -> bool {
    let Ok(client) = reqwest::Client::builder().no_proxy().timeout(std::time::Duration::from_millis(1500)).build() else {
        return false;
    };
    client.get(format!("http://127.0.0.1:{port}{path}")).send().await.is_ok_and(|r| r.status().is_success())
}

/// Listen on this local port again, the old server just stopped: retried
/// for a moment (its socket may take a little to go away). None if the
/// port stays taken.
pub async fn bind_again(port: u16) -> Option<tokio::net::TcpListener> {
    for _ in 0..10 {
        let socket = tokio::net::TcpSocket::new_v4().ok()?;
        let _ = socket.set_reuseaddr(true);
        if socket.bind((Ipv4Addr::LOCALHOST, port).into()).is_ok() {
            if let Ok(listener) = socket.listen(1024) {
                return Some(listener);
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    None
}

impl Engine {
    /// Make sure the stream server still answers, and start it again if
    /// not: iOS closes an app's listening sockets while it's in the
    /// background, and players then get "connection refused". Same port
    /// when possible.
    pub async fn ensure_listening(&self) -> Result<()> {
        // A real request (see `local_http_answers`).
        if local_http_answers(self.port(), "/").await {
            return Ok(());
        }
        let old = self.server.lock().ok().and_then(|mut s| s.take());
        if let Some(old) = old {
            old.abort();
            let _ = old.await; // its socket closed before binding the port again
        }
        let same: SocketAddr = (Ipv4Addr::LOCALHOST, self.port()).into();
        let opts = || BindOpts { request_dualstack: false, reuseport: false, device: None };
        let mut again = None;
        for _ in 0..10 {
            if let Ok(listener) = TcpListener::bind_tcp(same, opts()) {
                again = Some(listener);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let (port, listener) = match again {
            Some(listener) => (self.port(), listener),
            None => bind_stream_listener()?,
        };
        self.port.store(port, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut server) = self.server.lock() {
            *server = Some(serve_streams(&self.session, listener));
        }
        eprintln!("stream server restarted on port {port}");
        Ok(())
    }
}

fn bind_stream_listener() -> Result<(u16, TcpListener)> {
    let mut last_err = None;
    for port in 3030u16..3070 {
        let addr: SocketAddr = (Ipv4Addr::LOCALHOST, port).into();
        match TcpListener::bind_tcp(
            addr,
            BindOpts {
                request_dualstack: false,
                reuseport: false,
                device: None,
            },
        ) {
            Ok(listener) => return Ok((port, listener)),
            Err(err) => last_err = Some(err),
        }
    }
    Err(anyhow!(
        "could not bind a local stream port: {}",
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "unknown error".into())
    ))
}

/// A folder name no other torrent in this run uses.
fn unique_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos:x}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}
