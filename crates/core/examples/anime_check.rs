//! Live check of the built-in anime catalog (AniList + id mapping).
use jp_tv_core::anime_catalog::AnimeCatalog;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).expect("cache path");
    let catalog = AnimeCatalog::open(path.into());
    for (sort, filter, search) in [
        (None, None, None),
        (Some("Popular"), None, None),
        (Some("Top rated"), None, None),
        (Some("Newest"), None, None),
        (None, Some("Airing now"), None),
        (None, Some("Movies"), None),
        (None, None, Some("進撃の巨人")),
        (None, None, Some("frieren")),
    ] {
        let items = catalog.catalog(search, filter, sort, 0).await?;
        let names: Vec<_> = items.iter().take(4).map(|m| format!("{} [{}]", m.name, m.id)).collect();
        println!("{sort:?} {filter:?} {search:?}: {} → {names:?}", items.len());
    }
    let page2 = catalog.catalog(None, None, None, 50).await?;
    println!("page 2: {} items, first {:?}", page2.len(), page2.first().map(|m| &m.name));
    let first = catalog.catalog(None, None, None, 0).await?;
    let meta = catalog.meta(&first[0].id).await?;
    println!(
        "meta {}: {} episodes, desc {:?}, ep1 {:?}",
        meta.name,
        meta.videos.len(),
        meta.description.as_deref().map(|d| &d[..d.len().min(60)]),
        meta.videos.first().map(|v| (&v.id, &v.title))
    );
    let frieren = catalog.catalog(Some("frieren"), None, None, 0).await?;
    let meta = catalog.meta(&frieren[0].id).await?;
    println!("meta {}: {} episodes, ep1 {:?}", meta.name, meta.videos.len(), meta.videos.first().map(|v| (&v.id, &v.title)));
    Ok(())
}
