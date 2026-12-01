//! `cargo run -p jp_tv_core --example mirror_check -- <cache-dir>` — free subtitle mirror, end to end.
use std::path::PathBuf;
use std::time::Instant;

use jp_tv_core::identity::{resolve, MediaIdentity};
use jp_tv_core::{subtitle_mirror, subtitle_sources};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::args().nth(1).expect("cache dir"));
    std::fs::create_dir_all(&dir)?;
    let cache = dir.join("mirror-index.json");
    for identity in [
        MediaIdentity::from_filename("Death Note - 01x01 - Rebirth.mkv"),
        MediaIdentity::from_stremio("series", "kitsu:46474", Some("kitsu:46474:5"), "Frieren: Beyond Journey's End"),
        MediaIdentity::from_stremio("movie", "tt0245429", None, "Spirited Away"),
    ] {
        let t = Instant::now();
        let identity = resolve(identity).await;
        let found = subtitle_mirror::search(&identity, &cache).await?;
        println!("{} → {} files ({:.1}s)", identity.label(), found.len(), t.elapsed().as_secs_f64());
        for c in found.iter().take(3) {
            println!("    [{}] {}", c.entry, c.file_name);
        }
        if let Some(first) = found.first() {
            let (name, cues) = subtitle_sources::load_candidate(None, &first.url, &first.file_name, identity.episode).await?;
            let sample: Vec<_> = cues.iter().filter(|c| !c.positioned).take(2).map(|c| format!("{:.1}s {}", c.start, c.text)).collect();
            println!("    loaded {name}: {} lines, e.g. {:?}", cues.len(), sample);
        }
    }
    Ok(())
}
