//! Plays a song's audio (from `youtube_music`) through a local address.
//!
//! YouTube's audio addresses refuse open-ended requests ("bytes=1000-",
//! the rest of the file: 403), which is how the web view's player asks, so
//! songs failed to load ("error 4"). Bounded ones of any size are fine, so
//! the relay turns "from X to the end" into "from X to X + 100 MB" (YouTube
//! answers with what there is) and passes the answer straight through.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

/// How far past the asked start a request reaches (beyond any song).
const REACH: u64 = 100 * 1024 * 1024;
/// Songs remembered (the one playing, the next, those before).
const KEPT: usize = 64;

/// A song's audio: its address and the headers to ask for it with.
#[derive(Debug, Clone)]
pub struct AudioSource {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

type LogFn = Arc<dyn Fn(String) + Send + Sync>;

pub struct AudioRelay {
    port: AtomicU16,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    sources: Mutex<HashMap<u64, AudioSource>>,
    next: AtomicU64,
    client: reqwest::Client,
    log: Option<LogFn>,
}

impl AudioRelay {
    pub async fn start() -> Result<Arc<Self>> {
        Self::start_inner(None).await
    }

    /// Like `start`, sending each request and YouTube's answer to `log`.
    pub async fn start_logging(log: impl Fn(String) + Send + Sync + 'static) -> Result<Arc<Self>> {
        Self::start_inner(Some(Arc::new(log))).await
    }

    async fn start_inner(log: Option<LogFn>) -> Result<Arc<Self>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.context("binding the audio relay")?;
        let relay = Arc::new(Self {
            port: AtomicU16::new(listener.local_addr()?.port()),
            task: Mutex::new(None),
            sources: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
            client: reqwest::Client::builder().build()?,
            log,
        });
        relay.serve(listener);
        Ok(relay)
    }

    fn note(&self, line: String) {
        if let Some(log) = &self.log {
            log(line);
        }
    }

    fn serve(self: &Arc<Self>, listener: tokio::net::TcpListener) {
        let app = Router::new()
            .route("/audio/{id}", get(relay))
            .route("/ping", get(|| async { "ok" }))
            .with_state(self.clone());
        let task = tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("audio relay stopped: {err}");
            }
        });
        if let Ok(mut current) = self.task.lock() {
            if let Some(old) = current.replace(task) {
                old.abort();
            }
        }
    }

    /// Answering again after iOS closed it in the background (same port when
    /// possible, so the player's address keeps working).
    pub async fn ensure_listening(self: &Arc<Self>) -> Result<()> {
        if crate::engine::local_http_answers(self.port(), "/ping").await {
            return Ok(());
        }
        self.note("relay restarted (was not answering)".into());
        let old = self.task.lock().ok().and_then(|mut t| t.take());
        if let Some(old) = old {
            old.abort();
            let _ = old.await;
        }
        let listener = match crate::engine::bind_again(self.port()).await {
            Some(listener) => listener,
            None => tokio::net::TcpListener::bind("127.0.0.1:0").await.context("binding the audio relay")?,
        };
        self.port.store(listener.local_addr()?.port(), Ordering::Relaxed);
        self.serve(listener);
        Ok(())
    }

    pub fn port(&self) -> u16 {
        self.port.load(Ordering::Relaxed)
    }

    /// A song's local address (the player plays it from there).
    pub fn register(&self, source: AudioSource) -> String {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut sources) = self.sources.lock() {
            sources.insert(id, source);
            while sources.len() > KEPT {
                let Some(oldest) = sources.keys().min().copied() else { break };
                sources.remove(&oldest);
            }
        }
        format!("http://127.0.0.1:{}/audio/{id}", self.port())
    }
}

/// The range to ask YouTube for: bounded (see the module's note).
pub fn bounded_range(asked: Option<&str>) -> String {
    let start = asked
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|r| r.split(',').next())
        .and_then(|r| r.split_once('-'))
        .map(|(from, to)| (from.trim().parse::<u64>().ok(), to.trim()))
        .unwrap_or((Some(0), ""));
    match start {
        // Already bounded ("bytes=0-1"): as asked.
        (Some(_), to) if !to.is_empty() => asked.unwrap_or_default().to_string(),
        (Some(from), _) => format!("bytes={from}-{}", from + REACH - 1),
        // "bytes=-500" (the last bytes) or anything odd: as asked.
        (None, _) => asked.unwrap_or("bytes=0-").to_string(),
    }
}

async fn relay(State(relay): State<Arc<AudioRelay>>, Path(id): Path<u64>, headers: HeaderMap) -> Response {
    let Some(source) = relay.sources.lock().ok().and_then(|s| s.get(&id).cloned()) else {
        return (StatusCode::NOT_FOUND, "no such song").into_response();
    };
    let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let wanted = bounded_range(asked);
    relay.note(format!("relay {id}: asked={asked:?} -> {wanted}"));
    let mut request = relay.client.get(&source.url).header(header::RANGE, &wanted);
    for (name, value) in &source.headers {
        request = request.header(name, value);
    }
    let upstream = match request.send().await {
        Ok(upstream) => upstream,
        Err(err) => {
            relay.note(format!("relay {id}: YouTube unreachable: {err}"));
            return (StatusCode::BAD_GATEWAY, format!("{err}")).into_response();
        }
    };
    relay.note(format!(
        "relay {id}: YouTube answered {} ct={:?} cl={:?} cr={:?}",
        upstream.status(),
        upstream.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        upstream.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()),
        upstream.headers().get(header::CONTENT_RANGE).and_then(|v| v.to_str().ok()),
    ));
    // Asked for the whole file (no range): a plain answer.
    let status = if asked.is_none() && upstream.status().as_u16() == 206 { 200 } else { upstream.status().as_u16() };
    let mut response = Response::builder().status(status);
    for name in [header::CONTENT_TYPE, header::CONTENT_LENGTH, header::ACCEPT_RANGES] {
        if let Some(value) = upstream.headers().get(name.as_str()) {
            response = response.header(name, value.as_bytes());
        }
    }
    if asked.is_some() {
        if let Some(value) = upstream.headers().get(header::CONTENT_RANGE.as_str()) {
            response = response.header(header::CONTENT_RANGE, value.as_bytes());
        }
    }
    response
        .body(Body::from_stream(upstream.bytes_stream()))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_open_ranges() {
        assert_eq!(bounded_range(Some("bytes=0-")), format!("bytes=0-{}", REACH - 1));
        assert_eq!(bounded_range(Some("bytes=5000-")), format!("bytes=5000-{}", 5000 + REACH - 1));
        assert_eq!(bounded_range(Some("bytes=0-1")), "bytes=0-1");
        assert_eq!(bounded_range(None), format!("bytes=0-{}", REACH - 1));
    }
}



