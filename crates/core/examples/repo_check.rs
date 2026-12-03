//! `cargo run -p jp_tv_core --example repo_check -- <cache-dir>` — JP-Subtitles repo, end to end.
use std::path::PathBuf;

use jp_tv_core::identity::{resolve, MediaIdentity};
use jp_tv_core::{subtitle_repo, subtitle_sources};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::args().nth(1).expect("cache dir"));
    std::fs::create_dir_all(&dir)?;
    let cache = dir.join("jp-subtitles-index.json");
    for identity in [
        MediaIdentity::from_stremio("series", "tt2188562", Some("tt2188562:1:12"), "Amachan"),
        MediaIdentity::from_stremio("series", "tt2349912", Some("tt2349912:2:3"), "Doctor-X"),
        MediaIdentity::from_stremio("series", "tt3963878", Some("tt3963878:1:4"), "N no Tame ni"),
        MediaIdentity::from_stremio("series", "tt3032476", Some("tt3032476:1:2"), "Better Call Saul"),
        MediaIdentity::from_stremio("movie", "tt0111161", None, "The Shawshank Redemption"),
    ] {
        let identity = resolve(identity).await;
        let found = subtitle_repo::search(&identity, &cache).await?;
        println!("{} (alt: {:?}) → {} files", identity.label(), identity.alt_titles.iter().take(3).collect::<Vec<_>>(), found.len());
        for c in found.iter().take(2) {
            println!("    [{}] {}", c.entry, c.file_name);
        }
        if let Some(first) = found.first() {
            let (name, cues) = subtitle_sources::load_candidate(None, &first.url, &first.file_name, identity.episode).await?;
            let sample: Vec<_> = cues.iter().take(2).map(|c| format!("{:.1}s {}", c.start, c.text)).collect();
            println!("    loaded {name}: {} lines, e.g. {:?}", cues.len(), sample);
        }
    }
    Ok(())
}
