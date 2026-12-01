//! Headless check of the add-on client against live add-ons.
//!
//!   cargo run -p jp_tv_core --example addon_check
//!   cargo run -p jp_tv_core --example addon_check -- https://addon-c.example.org/manifest.json

use jp_tv_core::addons;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "https://other-addon.example.org/manifest.json".to_string());

    let addon = addons::install(&url).await?;
    println!("== {} v{}", addon.manifest.name, addon.manifest.version);
    println!("   root     {}", addon.base_url);
    println!("   resources {:?}", addon.manifest.resources);
    println!("   types     {:?}", addon.manifest.types);
    println!("   catalogs  {}", addon.manifest.catalogs.len());
    for catalog in &addon.manifest.catalogs {
        println!(
            "     - [{}/{}] {} (search: {})",
            catalog.ty,
            catalog.id,
            catalog.name,
            catalog.supports_search()
        );
    }

    // A catalog add-on can be merged with a stream add-on, exactly as the UI
    // does: catalogs for browsing, streams resolved across everything installed.
    let catalog_addon = match addons::install("https://v3-cinemeta.strem.io/manifest.json").await {
        Ok(addon) => Some(addon),
        Err(err) => {
            println!("\n(cinemeta unavailable: {err:#})");
            None
        }
    };

    if let Some(catalog_addon) = &catalog_addon {
        let first = catalog_addon.manifest.catalogs.first();
        if let Some(catalog) = first {
            println!(
                "\n== catalog [{}/{}] {}",
                catalog.ty, catalog.id, catalog.name
            );
            let metas = addons::fetch_catalog(
                &catalog_addon.base_url,
                &catalog.ty,
                &catalog.id,
                &addons::CatalogQuery::default(),
            )
            .await?;
            for meta in metas.iter().take(5) {
                println!(
                    "   {} ({})  poster: {}",
                    meta.name,
                    meta.id,
                    meta.poster.as_deref().unwrap_or("none")
                );
            }
        }
    }

    if let Some(catalog) = addon.manifest.catalogs.iter().find(|c| c.supports_search()) {
        println!(
            "\n== search [{}/{}] for \"love\"",
            catalog.ty, catalog.id
        );
        match addons::fetch_catalog(&addon.base_url, &catalog.ty, &catalog.id, &addons::CatalogQuery { search: Some("love".into()), ..Default::default() }).await {
            Ok(metas) => {
                for meta in metas.iter().take(5) {
                    println!("   {} ({})", meta.name, meta.id);
                }
                println!("   total {} result(s)", metas.len());
            }
            Err(err) => println!("   error: {err:#}"),
        }
    }

    if addon.manifest.provides(addons::ResourceKind::Stream) {
        let probes = [
            ("movie", "tt0087544"),   // Nausicaä — anime film with an IMDb id
            ("series", "tt1234567"),  // deliberately bogus, should just be empty
        ];
        for (ty, id) in probes {
            println!("\n== streams for {ty}/{id}");
            match addons::fetch_streams(&addon, ty, id).await {
                Ok(streams) if streams.is_empty() => println!("   (none)"),
                Ok(streams) => {
                    for stream in streams.iter().take(4) {
                        println!(
                            "   [{:?}] {} | file_idx={:?} magnet={}",
                            stream.kind,
                            stream.title.replace('\n', " · "),
                            stream.file_idx,
                            stream.magnet.as_deref().map(|m| &m[..m.len().min(60)]).unwrap_or("-")
                        );
                    }
                    println!("   total {} stream(s)", streams.len());
                }
                Err(err) => println!("   error: {err:#}"),
            }
        }
    }

    Ok(())
}
