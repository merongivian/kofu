use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use librqbit::http_api::{HttpApi, HttpApiOptions};
use librqbit::{
    AddTorrent, AddTorrentOptions, Api, ManagedTorrent, Session, SessionOptions, TorrentStatsState,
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
    pub files: Vec<FileView>,
}

/// Owns the BitTorrent session and the local HTTP endpoint the player streams from.
pub struct Engine {
    session: Arc<Session>,
    port: u16,
    torrents: RwLock<HashMap<usize, Arc<ManagedTorrent>>>,
}

impl Engine {
    pub async fn start(download_dir: PathBuf) -> Result<Arc<Self>> {
        tokio::fs::create_dir_all(&download_dir)
            .await
            .with_context(|| format!("creating download dir {}", download_dir.display()))?;

        let session = Session::new_with_opts(download_dir, SessionOptions::default()).await?;

        let (port, listener) = bind_stream_listener()?;

        let api = Api::new(session.clone(), None, None);
        let http = HttpApi::new(
            api,
            Some(HttpApiOptions {
                allow_create: true,
                ..Default::default()
            }),
        );
        tokio::spawn(async move {
            if let Err(err) = http.make_http_api_and_run(listener, None).await {
                eprintln!("stream server stopped: {err:#}");
            }
        });

        Ok(Arc::new(Self {
            session,
            port,
            torrents: RwLock::new(HashMap::new()),
        }))
    }

    pub fn port(&self) -> u16 {
        self.port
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
            std::time::Duration::from_secs(45),
            self.session.add_torrent(
                AddTorrent::from_url(uri.to_owned()),
                Some(AddTorrentOptions {
                    overwrite: true,
                    ..Default::default()
                }),
            ),
        )
        .await
        .map_err(|_| {
            anyhow!("timed out after 45s waiting for torrent metadata — the swarm may be dead")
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

    pub async fn list(&self) -> Vec<TorrentView> {
        let handles: Vec<_> = self.torrents.read().await.values().cloned().collect();
        handles.iter().filter_map(|h| self.view(h).ok()).collect()
    }

    /// Stream URL for a specific file inside a managed torrent.
    pub async fn stream_url(&self, torrent_id: usize, file_id: usize) -> Result<String> {
        let torrents = self.torrents.read().await;
        let handle = torrents
            .get(&torrent_id)
            .ok_or_else(|| anyhow!("unknown torrent {torrent_id}"))?;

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
                self.port, torrent_id, file_id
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

        let (download_speed, upload_speed) = match &stats.live {
            Some(live) => (
                live.download_speed.to_string(),
                live.upload_speed.to_string(),
            ),
            None => ("—".to_string(), "—".to_string()),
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
                                self.port, id, index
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
            files,
        })
    }
}

/// Bind to loopback only: the stream endpoint should never be exposed on the LAN
/// until we deliberately add a "share to my other devices" toggle.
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
