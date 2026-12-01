//! `cargo run -p jp_tv_core --example meta_check` — built-in episode lists for IMDb titles.
#[tokio::main]
async fn main() {
    let dir = std::env::temp_dir().join("kotoba-meta-check");
    let catalog = jp_tv_core::japan_catalog::JapanCatalog::open(dir.join("x.json"));
    for (ty, id) in [("series", "tt10795658"), ("series", "tt1118526"), ("series", "tt6686450"), ("movie", "tt0047478")] {
        match catalog.meta(ty, id).await {
            Ok(meta) => println!("{id}: {} · {} episodes, first {:?}", meta.name, meta.videos.len(), meta.videos.first().map(|v| (&v.id, &v.title))),
            Err(err) => println!("{id}: error {err:#}"),
        }
    }
}
