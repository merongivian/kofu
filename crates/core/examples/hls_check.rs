//! Headless check of in-app playback: `cargo run -p jp_tv_core --example hls_check -- <video> <work-dir>`
//! Set KOTOBA_HLS_ENCODER=libx264 to exercise the software fallback.
use std::path::PathBuf;
use std::time::Instant;

use jp_tv_core::{mining, HlsServer, LineSelection};

async fn fetch(url: &str) -> anyhow::Result<(u16, Vec<u8>)> {
    let response = reqwest::get(url).await?;
    Ok((response.status().as_u16(), response.bytes().await?.to_vec()))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let video = args.next().expect("video");
    let work = PathBuf::from(args.next().expect("work dir"));

    let server = HlsServer::start(work.join("hls")).await?;
    let session = server.open(video.clone(), "check".into()).await?;
    let view = session.view().await;
    println!("encoder: {} (hardware: {})", view.encoder.name, view.encoder.hardware);
    println!("duration {:.1}s, {} segments, audio {:?}, subtitle {:?}", view.duration, session.segment_count, view.audio, view.subtitle);
    println!("tracks: audio={:?}", view.info.audio.iter().map(|t| (t.index, t.language.clone(), t.codec.clone())).collect::<Vec<_>>());

    let (status, playlist) = fetch(&view.playlist_url).await?;
    let playlist = String::from_utf8(playlist)?;
    println!("playlist {status}: {} lines, ends with ENDLIST: {}", playlist.lines().count(), playlist.trim_end().ends_with("#EXT-X-ENDLIST"));

    let base = view.playlist_url.trim_end_matches("index.m3u8").to_string();
    for n in [0usize, 1, 2, 50, 51, 3] {
        let started = Instant::now();
        let (status, bytes) = fetch(&format!("{base}seg{n}.ts")).await?;
        println!("seg{n}: {status} {} KB in {:.2}s", bytes.len() / 1024, started.elapsed().as_secs_f64());
        std::fs::write(work.join(format!("seg{n}.ts")), &bytes)?;
    }

    let cues = session.cues().await;
    let dialogue: Vec<_> = cues.iter().filter(|c| !c.positioned).collect();
    println!("cues so far: {} ({} dialogue, {} signs)", cues.len(), dialogue.len(), cues.len() - dialogue.len());
    for cue in dialogue.iter().take(2).chain(dialogue.iter().filter(|c| c.start > 195.0).take(1)) {
        println!("  {:.2}-{:.2} {}", cue.start, cue.end, cue.text);
    }

    let line = dialogue.iter().find(|c| c.start > 195.0).unwrap_or(&dialogue[0]);
    let started = Instant::now();
    let outcome = mining::mine_line(
        &video,
        view.info.video.as_ref().unwrap().index,
        view.audio,
        LineSelection { text: line.text.clone(), start: line.start, end: line.end, time: line.start + 1.0, target: None },
        &work.join("media"),
        Some("check".into()),
    )
    .await?;
    println!("mined in {:.2}s: {} image={:?} audio={:?} warnings={:?}", started.elapsed().as_secs_f64(), outcome.card.text, outcome.card.image, outcome.card.audio, outcome.warnings);

    server.close_all().await;
    Ok(())
}
