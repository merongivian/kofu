//! `cargo run -p jp_tv_core --example dict_check -- <work-dir> [catalog-id…]`
//! Downloads + imports catalog dictionaries, then runs sample lookups.
use std::path::PathBuf;
use std::time::Instant;

use jp_tv_core::dictionary::{self, DictionaryStore};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let work = PathBuf::from(args.next().expect("work dir"));
    let ids: Vec<String> = args.collect();
    std::fs::create_dir_all(&work)?;
    let store = DictionaryStore::open(&work.join("dictionaries.db"))?;

    for id in &ids {
        let entry = dictionary::catalog().iter().find(|e| &e.id == id).expect("catalog id");
        if store.list()?.iter().any(|d| d.source_url.as_deref() == Some(entry.url.as_str())) {
            println!("{id}: already installed");
            continue;
        }
        let zip = work.join(format!("{id}.zip"));
        let t = Instant::now();
        dictionary::download(&entry.url, &zip, |_| {}).await?;
        let downloaded = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let info = store.import_zip(&zip, Some(&entry.url), |_| {})?;
        println!("{id}: “{}” rev {} — {} terms, {} meta, {} kanji (download {:.1}s, import {:.1}s)",
            info.title, info.revision, info.terms, info.meta, info.kanji, downloaded, t.elapsed().as_secs_f64());
        std::fs::remove_file(zip).ok();
    }

    for text in ["食べさせられなかった", "散歩でも行きましょうか。", "傘を持っていく。", "降るかもしれないから", "行こう！", "きれいだね", "ラーメン食べに行こうよ", "賛成！", "勉強したくない", "見せてくれ"] {
        let t = Instant::now();
        let result = store.lookup(text)?;
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let top: Vec<String> = result.groups.iter().take(3).map(|g| {
            let gloss = g.definitions.first().map(|d| flatten(&d.glossary)).unwrap_or_default();
            let freq = g.frequencies.first().map(|f| format!(" freq {}", f.display)).unwrap_or_default();
            let pitch = g.pitches.first().map(|p| format!(" pitch {:?}", p.positions)).unwrap_or_default();
            format!("{}【{}】({}) [{}]{}{} {}", g.expression, g.reading, g.source, g.reasons.join("←"), freq, pitch, gloss.chars().take(50).collect::<String>())
        }).collect();
        println!("{text} ({ms:.1}ms, {} groups, {} kanji)\n    {}", result.groups.len(), result.kanji.len(), top.join("\n    "));
    }
    Ok(())
}

fn flatten(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(a) => a.iter().map(flatten).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("; "),
        serde_json::Value::Object(o) => {
            if o.get("tag").and_then(|t| t.as_str()).is_some_and(|t| t == "rt" || t == "rp") { return String::new(); }
            o.get("content").or(o.get("text")).map(flatten).unwrap_or_default()
        }
        _ => String::new(),
    }
}
