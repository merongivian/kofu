//! End-to-end check of the playback spine, without any UI.
//!
//! Adds a legal, well-seeded public torrent (Debian's netinst ISO by default),
//! then hits our local stream endpoint with a `Range` request the way a video player would.
//!
//!     cargo run -p jp_tv_core --example stream_check [torrent-url-or-magnet]

use std::time::Duration;

use jp_tv_core::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const DEFAULT_TORRENT: &str =
    "https://cdimage.debian.org/debian-cd/current/amd64/bt-cd/debian-13.8.0-amd64-netinst.iso.torrent";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let uri = std::env::args().nth(1).unwrap_or_else(|| DEFAULT_TORRENT.to_string());
    let dir = std::env::temp_dir().join("kotoba-stream-check");

    let engine = Engine::start(dir).await?;
    println!("stream server listening on :{}", engine.port());

    let view = engine.add(&uri).await?;
    println!(
        "added {:?} — {} files, state={}",
        view.name,
        view.files.len(),
        view.state
    );

    let file = view
        .files
        .iter()
        .find(|f| f.len > 0)
        .ok_or_else(|| anyhow::anyhow!("torrent has no files"))?;
    println!("target file: {} ({} bytes)", file.name, file.len);
    println!("stream url:  {}", file.stream_url);

    // Wait until pieces near the start are actually available.
    let mut waited = 0;
    while waited < 90 {
        tokio::time::sleep(Duration::from_secs(3)).await;
        waited += 3;
        let list = engine.list().await;
        let Some(t) = list.first() else { continue };
        println!(
            "  {} {:.1}%  down={}  up={}",
            t.state,
            t.progress * 100.0,
            t.download_speed,
            t.upload_speed
        );
        if t.downloaded_bytes > 2_000_000 {
            break;
        }
    }

    let rest = file
        .stream_url
        .strip_prefix("http://")
        .ok_or_else(|| anyhow::anyhow!("unexpected stream url"))?;
    let (host, path) = rest
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("malformed stream url"))?;

    let mut socket = TcpStream::connect(host).await?;
    let request = format!(
        "GET /{path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes=0-65535\r\nConnection: close\r\n\r\n"
    );
    socket.write_all(request.as_bytes()).await?;

    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(90), socket.read_to_end(&mut response)).await??;

    let head = String::from_utf8_lossy(&response[..response.len().min(400)]);
    println!("--- response ---\n{head}");

    anyhow::ensure!(
        head.starts_with("HTTP/1.1 206"),
        "expected 206 Partial Content from the stream endpoint"
    );
    anyhow::ensure!(
        response.len() > 1024,
        "expected a body with streamed bytes, got {} bytes",
        response.len()
    );

    println!("PASS: range request served {} bytes from the live swarm", response.len());
    Ok(())
}
