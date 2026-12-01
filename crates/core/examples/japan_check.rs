//! `cargo run -p jp_tv_core --example japan_check -- <dir> <seconds>` — built-in Japan catalogs, live.
use std::time::Duration;

use jp_tv_core::japan_catalog::{cache_path, JapanCatalog};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let dir = std::path::PathBuf::from(args.next().expect("dir"));
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(45);
    std::fs::create_dir_all(&dir).unwrap();
    let catalog = JapanCatalog::open(cache_path(&dir));
    catalog.refresh_in_background();
    tokio::time::sleep(Duration::from_secs(secs)).await;

    for (id, label) in [("jp.dramas", "Dramas"), ("jp.reality", "Reality & Variety"), ("jp.films", "Films")] {
        let items = catalog.catalog(id, None, None, None, 0, None).await;
        let names: Vec<String> = items.iter().take(10).map(|m| format!("{} [{}]", m.name, m.id)).collect();
        println!("{label}: {} items\n    {}", items.len(), names.join("\n    "));
    }
    for q in ["terrace", "hanzawa", "samurai"] {
        let mut found = Vec::new();
        for id in ["jp.dramas", "jp.reality", "jp.films"] {
            found.extend(catalog.catalog(id, Some(q), None, None, 0, None).await.into_iter().take(2).map(|m| m.name));
        }
        println!("search {q:?}: {found:?}");
    }
    let reality = catalog.catalog("jp.reality", None, None, None, 0, None).await;
    if let Some(tvmaze) = reality.iter().chain(catalog.catalog("jp.dramas", None, None, None, 0, None).await.iter()).find(|m| m.id.starts_with("tvmaze:")).cloned() {
        match catalog.meta("series", &tvmaze.id).await {
            Ok(meta) => println!("meta {} ({}): {} episodes, first {:?}", tvmaze.name, tvmaze.id, meta.videos.len(), meta.videos.first().map(|v| (&v.id, &v.title))),
            Err(err) => println!("meta error: {err:#}"),
        }
    }
}
