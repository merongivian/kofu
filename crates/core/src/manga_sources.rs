//! Manga sources the user adds: Aidoku-compatible source lists (an
//! `index.min.json` address) and the sources installed from them. Kotoba
//! ships none and names none; only Japanese sources are offered.
//!
//! A source is a package (`.aix`, a zip) with a WebAssembly program and its
//! description (`source.json`), kept unpacked in its own folder.

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// The language offered.
const LANGUAGE: &str = "ja";

/// A source as a list offers it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ListedSource {
    pub id: String,
    pub name: String,
    pub version: u32,
    /// Its package's address (resolved against the list's).
    pub download_url: String,
    pub icon_url: Option<String>,
    pub languages: Vec<String>,
    /// 0 safe, 1 some mature content, 2 adult.
    pub content_rating: u8,
    /// The list it's from.
    pub list: String,
}

/// A source list and what it offers (Japanese ones only).
#[derive(Debug, Clone, Serialize)]
pub struct SourceList {
    pub url: String,
    pub name: String,
    pub sources: Vec<ListedSource>,
    /// Why it couldn't be read (the others still show).
    pub error: Option<String>,
}

/// An installed source.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InstalledSource {
    pub id: String,
    pub name: String,
    pub version: u32,
    pub languages: Vec<String>,
    pub content_rating: u8,
    /// The site it reads (shown, never built in).
    pub url: Option<String>,
    /// The list it came from (for updates).
    pub list: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Config {
    lists: Vec<String>,
}

pub struct MangaSources {
    dir: PathBuf,
    client: reqwest::Client,
}

impl MangaSources {
    pub fn new(dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(dir.join("installed")).with_context(|| format!("creating {}", dir.display()))?;
        let client = reqwest::Client::builder()
            .user_agent("Kotoba/0.1 (Japanese reader)")
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { dir, client })
    }

    fn config(&self) -> Config {
        std::fs::read(self.dir.join("lists.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save_config(&self, config: &Config) -> Result<()> {
        std::fs::write(self.dir.join("lists.json"), serde_json::to_vec_pretty(config)?)?;
        Ok(())
    }

    /// The lists added, each read afresh.
    pub async fn lists(&self) -> Vec<SourceList> {
        let urls = self.config().lists;
        let reads = urls.iter().map(|url| async move {
            match self.read_list(url).await {
                Ok((name, sources)) => SourceList { url: url.clone(), name, sources, error: None },
                Err(err) => SourceList { url: url.clone(), name: url.clone(), sources: Vec::new(), error: Some(format!("{err:#}")) },
            }
        });
        futures_util::future::join_all(reads).await
    }

    /// Add a list (checked first: it must read as a source list).
    pub async fn add_list(&self, url: &str) -> Result<SourceList> {
        let url = url.trim().to_string();
        if !url.starts_with("http") {
            bail!("a source list is a web address (…/index.min.json)");
        }
        let (name, sources) = self.read_list(&url).await?;
        let mut config = self.config();
        if !config.lists.contains(&url) {
            config.lists.push(url.clone());
            self.save_config(&config)?;
        }
        Ok(SourceList { url, name, sources, error: None })
    }

    pub fn remove_list(&self, url: &str) -> Result<()> {
        let mut config = self.config();
        config.lists.retain(|u| u != url);
        self.save_config(&config)
    }

    /// A list's name and its Japanese sources. Both the current format
    /// (`{name, sources: [{downloadURL, languages, …}]}`) and the old one
    /// (`[{file, lang, …}]`) read.
    async fn read_list(&self, url: &str) -> Result<(String, Vec<ListedSource>)> {
        let base = reqwest::Url::parse(url).context("not a web address")?;
        let body: serde_json::Value = self
            .client
            .get(base.clone())
            .send()
            .await
            .context("contacting the source list")?
            .error_for_status()?
            .json()
            .await
            .context("not a source list (expected JSON)")?;
        let (name, entries) = match &body {
            serde_json::Value::Array(entries) => (base.host_str().unwrap_or("Source list").to_string(), entries.clone()),
            serde_json::Value::Object(object) => (
                object.get("name").and_then(|n| n.as_str()).unwrap_or(base.host_str().unwrap_or("Source list")).to_string(),
                object.get("sources").and_then(|s| s.as_array()).cloned().context("no sources in this list")?,
            ),
            _ => bail!("not a source list"),
        };
        let text = |v: &serde_json::Value, key: &str| v.get(key).and_then(|x| x.as_str()).map(str::to_string);
        let resolve = |path: &str| base.join(path).map(|u| u.to_string()).ok();
        let sources = entries
            .iter()
            .filter_map(|entry| {
                let languages: Vec<String> = match entry.get("languages").and_then(|l| l.as_array()) {
                    Some(list) => list.iter().filter_map(|l| l.as_str().map(str::to_string)).collect(),
                    None => text(entry, "lang").into_iter().collect(),
                };
                if !languages.iter().any(|l| l == LANGUAGE) {
                    return None;
                }
                let download = text(entry, "downloadURL").or_else(|| text(entry, "file").map(|f| format!("sources/{f}")))?;
                Some(ListedSource {
                    id: text(entry, "id")?,
                    name: text(entry, "name").unwrap_or_default(),
                    version: entry.get("version").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                    download_url: resolve(&download)?,
                    icon_url: text(entry, "iconURL").or_else(|| text(entry, "icon").map(|i| format!("icons/{i}"))).and_then(|i| resolve(&i)),
                    languages,
                    content_rating: entry
                        .get("contentRating")
                        .or_else(|| entry.get("nsfw"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0)
                        .min(2) as u8,
                    list: url.to_string(),
                })
            })
            .collect();
        Ok((name, sources))
    }

    /// The installed sources.
    pub fn installed(&self) -> Vec<InstalledSource> {
        let Ok(entries) = std::fs::read_dir(self.dir.join("installed")) else { return Vec::new() };
        let mut sources: Vec<InstalledSource> = entries
            .flatten()
            .filter_map(|e| std::fs::read(e.path().join("installed.json")).ok())
            .filter_map(|b| serde_json::from_slice(&b).ok())
            .collect();
        sources.sort_by(|a, b| a.name.cmp(&b.name));
        sources
    }

    /// Where an installed source's files are (`main.wasm`, `source.json`…).
    pub fn source_dir(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty() || id.contains(['/', '\\']) || id.starts_with('.') {
            bail!("bad source id");
        }
        Ok(self.dir.join("installed").join(id))
    }

    /// Download and unpack a source (replacing an older version).
    pub async fn install(&self, source: &ListedSource) -> Result<InstalledSource> {
        let bytes = self
            .client
            .get(&source.download_url)
            .send()
            .await
            .context("downloading the source")?
            .error_for_status()?
            .bytes()
            .await?;
        let dir = self.source_dir(&source.id)?;
        let tmp = dir.with_extension("tmp");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        let unpacked = (|| -> Result<serde_json::Value> {
            let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.as_ref())).context("not a source package")?;
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i)?;
                let name = entry.name()?.to_string();
                // Payload/main.wasm, Payload/source.json, …
                let file = name.rsplit('/').next().unwrap_or("").to_string();
                if entry.is_dir() || file.is_empty() || file.starts_with('.') {
                    continue;
                }
                let mut data = Vec::new();
                entry.read_to_end(&mut data)?;
                std::fs::write(tmp.join(&file), data)?;
            }
            if !tmp.join("main.wasm").exists() {
                bail!("the package has no program (main.wasm)");
            }
            serde_json::from_slice(&std::fs::read(tmp.join("source.json")).context("the package has no source.json")?)
                .context("reading source.json")
        })();
        let description = match unpacked {
            Ok(description) => description,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&tmp);
                return Err(err);
            }
        };
        let info = &description["info"];
        let installed = InstalledSource {
            id: source.id.clone(),
            name: info["name"].as_str().unwrap_or(&source.name).to_string(),
            version: info["version"].as_u64().map(|v| v as u32).unwrap_or(source.version),
            languages: source.languages.clone(),
            content_rating: source.content_rating,
            url: info["url"].as_str().map(str::to_string),
            list: source.list.clone(),
        };
        std::fs::write(tmp.join("installed.json"), serde_json::to_vec_pretty(&installed)?)?;
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::rename(&tmp, &dir)?;
        Ok(installed)
    }

    pub fn uninstall(&self, id: &str) -> Result<()> {
        let dir = self.source_dir(id)?;
        std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake list server: the current format, a package, and the old format.
    async fn serve() -> String {
        use axum::routing::get;
        let mut package = Vec::new();
        {
            use std::io::Write;
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut package));
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("Payload/main.wasm", opts).unwrap();
            zip.write_all(b"\0asm\x01\0\0\0").unwrap();
            zip.start_file("Payload/source.json", opts).unwrap();
            zip.write_all(br#"{"info":{"id":"ja.example","name":"Example JA","version":3,"url":"https://example.org"}}"#).unwrap();
            zip.finish().unwrap();
        }
        let current = serde_json::json!({"name": "Test list", "sources": [
            {"id": "ja.example", "name": "Example JA", "version": 3, "downloadURL": "sources/ja.example-v3.aix",
             "iconURL": "icons/ja.example.png", "languages": ["ja"], "contentRating": 0},
            {"id": "multi.example", "name": "Multi", "version": 1, "downloadURL": "sources/multi.aix", "languages": ["en", "ja"], "contentRating": 2},
            {"id": "en.example", "name": "English", "version": 1, "downloadURL": "sources/en.aix", "languages": ["en"]}
        ]});
        let old = serde_json::json!([{"id": "en.old", "name": "Old", "version": 1, "file": "en.old.aix", "lang": "en", "nsfw": 0}]);
        let app = axum::Router::new()
            .route("/index.min.json", get(move || async move { axum::Json(current) }))
            .route("/old/index.min.json", get(move || async move { axum::Json(old) }))
            .route("/sources/ja.example-v3.aix", get(move || async move { package }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    #[tokio::test]
    async fn lists_offer_japanese_sources_and_install_them() {
        let base = serve().await;
        let dir = std::env::temp_dir().join(format!("kotoba-sources-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sources = MangaSources::new(dir.clone()).unwrap();
        let list = sources.add_list(&format!("{base}/index.min.json")).await.unwrap();
        assert_eq!(list.name, "Test list");
        // Japanese and multi-language with Japanese; not English only.
        let ids: Vec<&str> = list.sources.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["ja.example", "multi.example"]);
        assert_eq!(list.sources[0].download_url, format!("{base}/sources/ja.example-v3.aix"));
        assert_eq!(list.sources[1].content_rating, 2);
        // Old format: read, nothing Japanese.
        assert!(sources.add_list(&format!("{base}/old/index.min.json")).await.unwrap().sources.is_empty());
        assert_eq!(sources.lists().await.len(), 2);

        let installed = sources.install(&list.sources[0]).await.unwrap();
        assert_eq!((installed.name.as_str(), installed.version), ("Example JA", 3));
        assert!(sources.source_dir("ja.example").unwrap().join("main.wasm").exists());
        assert_eq!(sources.installed(), vec![installed]);
        sources.uninstall("ja.example").unwrap();
        assert!(sources.installed().is_empty());
        sources.remove_list(&format!("{base}/old/index.min.json")).unwrap();
        assert_eq!(sources.lists().await.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
