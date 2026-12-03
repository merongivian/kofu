//! Classify a live list of releases (run: `cargo run --example release_check -- movie tt0245429`).
use jp_tv_core::addons::{self, AddonStore};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let (ty, id) = (args.next().unwrap(), args.next().unwrap());
    let home = std::env::var("HOME")?;
    let store = AddonStore::load(std::path::Path::new(&format!("{home}/Library/Application Support/com.kotoba.player/addons.json")));
    let mut counts = std::collections::BTreeMap::new();
    for addon in store.addons.iter().filter(|a| a.manifest.provides(addons::ResourceKind::Stream)) {
        for s in addons::fetch_streams(addon, &ty, &id).await? {
            *counts.entry(format!("{:?}", s.audio)).or_insert(0) += 1;
            if format!("{:?}", s.audio) == "Other" {
                println!("HIDDEN  {} | audio {:?} subs {:?}", s.title.lines().skip(1).collect::<Vec<_>>().join(" ¦ ").chars().take(150).collect::<String>(), s.languages.audio, s.languages.subs);
            }
        }
    }
    println!("{counts:?}");
    Ok(())
}
