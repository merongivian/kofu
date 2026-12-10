//! Runs Aidoku-compatible manga sources: small WebAssembly programs, one per
//! site, that the user installs from a source list they add (see
//! `jp_tv_core::manga_sources`). Kotoba ships and names none.
//!
//! What a source calls into (web requests, HTML parsing, settings, image
//! drawing…) comes from Aidoku's SDK test runner (vendored, MIT), running on
//! the wasmi interpreter: iOS doesn't allow compiling code at run time. This
//! crate is the other direction: loading a source and asking it for manga,
//! chapters and pages.
//!
//! Calls block (the runner's requests are synchronous): call from a blocking
//! thread.

use std::collections::HashMap;
use std::path::Path;

use aidoku_test_runner::libs::{DefaultValue, ImageData, StoreItem};
use aidoku_test_runner::{imports, WasmEnv};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use wasmer::{FunctionEnv, Instance, Module, Store, Value};

pub use aidoku::{Chapter, Listing, Manga};

/// A page of manga entries (mirrors the SDK's, which only serializes).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MangaPageResult {
    pub entries: Vec<Manga>,
    pub has_next_page: bool,
}

/// A page's content, as sources send it (mirrors the SDK's `PageContent`
/// with its `imports` feature, which the host build of the SDK leaves out).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PageContent {
    /// An image's address, with context for the source's image handling.
    Url(String, Option<HashMap<String, String>>),
    /// Markdown text.
    Text(String),
    /// An image the source drew (a reference in the runner's store).
    Image(i32),
    /// An image inside a zip archive: the archive's address and the path.
    Zip(String, String),
}

/// A page of a chapter (mirrors the SDK's `Page`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page {
    pub content: PageContent,
    pub thumbnail: Option<String>,
    pub has_description: bool,
    pub description: Option<String>,
}

/// An image request as sources describe it (mirrors the SDK's).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ImageRequest {
    url: Option<String>,
    headers: HashMap<String, String>,
}

/// A downloaded image handed to a source's image processing (mirrors the
/// SDK's `ImageResponse`, whose image is a reference in the store).
#[derive(Debug, Serialize, Deserialize)]
struct ImageResponse {
    code: u16,
    headers: HashMap<String, String>,
    request: ImageRequest,
    image: i32,
}

/// What a source's `source.json` says about it.
#[derive(Debug, Clone, Deserialize)]
pub struct SourceInfo {
    pub info: Info,
    #[serde(default)]
    pub listings: Vec<ListingInfo>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Info {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ListingInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: u8,
}

/// A loaded source, ready to be asked things.
pub struct Source {
    store: Store,
    instance: Instance,
    env: FunctionEnv<WasmEnv>,
    pub info: SourceInfo,
}

impl Source {
    /// Load an installed source from its folder (`main.wasm`, `source.json`,
    /// `settings.json` for its settings' defaults) and start it.
    pub fn load(dir: &Path) -> Result<Self> {
        let info: SourceInfo = serde_json::from_slice(&std::fs::read(dir.join("source.json")).context("reading source.json")?)
            .context("reading source.json")?;
        let wasm = std::fs::read(dir.join("main.wasm")).context("reading the source's program")?;
        let mut store = Store::default();
        let module = Module::new(&store, wasm).context("loading the source's program")?;
        let mut env = WasmEnv::new();
        if let Ok(bytes) = std::fs::read(dir.join("settings.json")) {
            if let Ok(settings) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                apply_defaults(&mut env, &settings);
            }
        }
        let env = FunctionEnv::new(&mut store, env);
        let imports = imports::generate_imports(&mut store, &env);
        let instance = Instance::new(&mut store, &module, &imports).context("starting the source")?;
        env.as_mut(&mut store).memory = Some(instance.exports.get_memory("memory")?.clone());
        let mut source = Self { store, instance, env, info };
        source.call_raw("start", &[])?;
        Ok(source)
    }

    /// What the source printed so far (its own log: errors, debugging).
    pub fn log(&self) -> String {
        self.env.as_ref(&self.store).stdout.clone()
    }

    /// Does the source have this function?
    pub fn provides(&self, name: &str) -> bool {
        self.instance.exports.get_function(name).is_ok()
    }

    fn call_raw(&mut self, name: &str, args: &[Value]) -> Result<Option<i32>> {
        let function = self.instance.exports.get_function(name).with_context(|| format!("the source has no {name}"))?;
        let results = function.call(&mut self.store, args).map_err(|err| anyhow!("{name} failed: {err}"))?;
        Ok(results.first().and_then(|v| v.i32()))
    }

    /// Put something in the runner's store for the source to read.
    fn put<T: Serialize>(&mut self, value: &T) -> Result<i32> {
        self.env.as_mut(&mut self.store).store.store_encoded(value).map_err(|err| anyhow!("encoding: {err}"))
    }

    fn put_string(&mut self, value: &str) -> i32 {
        self.env.as_mut(&mut self.store).store.store(StoreItem::String(value.to_string()))
    }

    fn forget(&mut self, rid: i32) {
        self.env.as_mut(&mut self.store).store.remove(rid);
    }

    /// Call a function that answers with a result (see the SDK's
    /// `register_source`): a pointer to `[length][capacity][postcard bytes]`,
    /// or to `[-1][capacity][length][message]` for an error, or a negative
    /// error code.
    fn call<T: for<'de> Deserialize<'de>>(&mut self, name: &str, args: &[Value]) -> Result<T> {
        let ptr = self.call_raw(name, args)?.ok_or_else(|| anyhow!("{name} gave no answer"))?;
        if ptr < 0 {
            bail!("{} couldn't answer (error {ptr})", self.info.info.name);
        }
        let env = self.env.as_ref(&self.store);
        let first = env.read_u32(&self.store, ptr as u32)? as i32;
        let outcome = if first == -1 {
            let len = env.read_u32(&self.store, ptr as u32 + 8)?;
            let message = env.read_string(&self.store, ptr as u32 + 12, len.saturating_sub(12)).unwrap_or_default();
            Err(anyhow!("{}: {message}", self.info.info.name))
        } else {
            let bytes = env.read_item_bytes(&self.store, ptr as u32)?;
            postcard::from_bytes(&bytes).map_err(|err| anyhow!("reading {name}'s answer: {err}"))
        };
        let _ = self.call_raw("free_result", &[Value::I32(ptr)]);
        outcome
    }

    /// Search by title (`query` none: everything, as the source lists it).
    pub fn search(&mut self, query: Option<&str>, page: i32) -> Result<MangaPageResult> {
        let query = self.put_string(query.unwrap_or(""));
        let filters = self.put(&Vec::<aidoku::FilterValue>::new())?;
        let result = self.call("get_search_manga_list", &[Value::I32(query), Value::I32(page), Value::I32(filters)]);
        self.forget(query);
        self.forget(filters);
        result
    }

    /// A listing's manga ("popular", "latest"…: see `info.listings`).
    pub fn listing(&mut self, id: &str, name: &str, kind: u8, page: i32) -> Result<MangaPageResult> {
        let listing = Listing {
            id: id.to_string(),
            name: name.to_string(),
            kind: if kind == 1 { aidoku::ListingKind::List } else { aidoku::ListingKind::Default },
        };
        let rid = self.put(&listing)?;
        let result = self.call("get_manga_list", &[Value::I32(rid), Value::I32(page)]);
        self.forget(rid);
        result
    }

    /// A manga with its details and/or chapters filled in.
    pub fn update(&mut self, manga: &Manga, details: bool, chapters: bool) -> Result<Manga> {
        let rid = self.put(manga)?;
        let result = self.call(
            "get_manga_update",
            &[Value::I32(rid), Value::I32(details as i32), Value::I32(chapters as i32)],
        );
        self.forget(rid);
        result
    }

    /// A page's image, ready to save: requested the way the source says
    /// (its headers, a referer), and unscrambled by the source when it does
    /// that (some sites cut their pages into shuffled tiles). Returns the
    /// image file's bytes and its extension.
    pub fn page_image(&mut self, url: &str, context: Option<&HashMap<String, String>>) -> Result<(Vec<u8>, &'static str)> {
        let context_rid = |this: &mut Self| -> Result<i32> {
            match context {
                Some(ctx) => this.put(ctx),
                None => Ok(-1),
            }
        };
        // How to ask for it.
        let mut request = ImageRequest { url: Some(url.to_string()), headers: HashMap::new() };
        if self.provides("get_image_request") {
            let url_rid = self.put(&url.to_string())?;
            let ctx = context_rid(self)?;
            let rid: Result<i32> = self.call("get_image_request", &[Value::I32(url_rid), Value::I32(ctx)]);
            self.forget(url_rid);
            if ctx >= 0 {
                self.forget(ctx);
            }
            if let Ok(rid) = rid {
                let env = self.env.as_mut(&mut self.store);
                if let Some(made) = env.store.get_mut(rid).and_then(|item| item.as_request()) {
                    if let Some(u) = &made.url {
                        request.url = Some(u.to_string());
                    }
                    for (name, value) in made.headers.iter() {
                        if let Ok(value) = value.to_str() {
                            request.headers.insert(name.to_string(), value.to_string());
                        }
                    }
                }
                env.store.remove(rid);
            }
        }
        if !request.headers.keys().any(|k| k.eq_ignore_ascii_case("referer")) {
            if let Some(site) = &self.info.info.url {
                request.headers.insert("Referer".into(), format!("{}/", site.trim_end_matches('/')));
            }
        }
        if !request.headers.keys().any(|k| k.eq_ignore_ascii_case("user-agent")) {
            request.headers.insert(
                "User-Agent".into(),
                "Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1".into(),
            );
        }
        // Get it.
        let target = request.url.clone().unwrap_or_else(|| url.to_string());
        let client = reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(60)).build()?;
        let mut get = client.get(&target);
        for (name, value) in &request.headers {
            get = get.header(name, value);
        }
        let response = get.send().context("downloading the page")?;
        let code = response.status().as_u16();
        let headers: HashMap<String, String> = response
            .headers()
            .iter()
            .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.to_string(), v.to_string())))
            .collect();
        let bytes = response.bytes().context("downloading the page")?.to_vec();
        if code >= 400 {
            bail!("the site answered {code} for a page image");
        }
        if !self.provides("process_page_image") {
            let ext = match image::guess_format(&bytes) {
                Ok(image::ImageFormat::Png) => "png",
                Ok(image::ImageFormat::WebP) => "webp",
                Ok(image::ImageFormat::Gif) => "gif",
                Ok(image::ImageFormat::Avif) => "avif",
                _ => "jpg",
            };
            return Ok((bytes, ext));
        }
        // The source's own processing (unscrambling).
        let decoded = image::load_from_memory(&bytes).context("reading the page image")?.to_rgba8();
        let (width, height) = (decoded.width() as i32, decoded.height() as i32);
        let image_rid = self.env.as_mut(&mut self.store).store.store(StoreItem::ImageData(ImageData {
            data: decoded.into_raw(),
            width,
            height,
        }));
        let response = ImageResponse { code, headers, request, image: image_rid };
        let response_rid = self.put(&response)?;
        let ctx = context_rid(self)?;
        let result: Result<i32> = self.call("process_page_image", &[Value::I32(response_rid), Value::I32(ctx)]);
        self.forget(response_rid);
        if ctx >= 0 {
            self.forget(ctx);
        }
        let out_rid = result?;
        let env = self.env.as_ref(&self.store);
        let out = env.store.get(out_rid).and_then(|item| item.as_image_data()).map(|d| (d.width, d.height, d.data.clone()));
        self.forget(out_rid);
        self.forget(image_rid);
        let (w, h, rgba) = out.context("the source's image processing gave no image")?;
        let picture = image::RgbaImage::from_raw(w as u32, h as u32, rgba).context("the processed image is malformed")?;
        let mut jpeg = Vec::new();
        image::DynamicImage::ImageRgba8(picture)
            .to_rgb8()
            .write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
            .context("saving the page")?;
        Ok((jpeg, "jpg"))
    }

    /// A chapter's pages.
    pub fn pages(&mut self, manga: &Manga, chapter: &Chapter) -> Result<Vec<Page>> {
        let m = self.put(manga)?;
        let c = self.put(chapter)?;
        let result = self.call("get_page_list", &[Value::I32(m), Value::I32(c)]);
        self.forget(m);
        self.forget(c);
        result
    }
}

/// Default values from a source's `settings.json` (switches, selects,
/// text…), as Aidoku sets them before a source first runs.
fn apply_defaults(env: &mut WasmEnv, settings: &serde_json::Value) {
    let Some(items) = settings.as_array() else { return };
    for item in items {
        if let Some(children) = item.get("items") {
            apply_defaults(env, children);
        }
        let (Some(key), Some(default)) = (item.get("key").and_then(|k| k.as_str()), item.get("default")) else {
            continue;
        };
        let value = match default {
            serde_json::Value::Bool(b) => DefaultValue::Bool(*b),
            serde_json::Value::Number(n) if n.is_i64() => DefaultValue::Int(n.as_i64().unwrap_or(0) as i32),
            serde_json::Value::Number(n) => DefaultValue::Float(n.as_f64().unwrap_or(0.0) as f32),
            serde_json::Value::String(s) => DefaultValue::String(s.clone()),
            serde_json::Value::Array(list) => {
                DefaultValue::StringArray(list.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            }
            _ => continue,
        };
        env.defaults.set(key.to_string(), value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against a real installed source (network): set KOTOBA_SOURCE_DIR to
    /// an unpacked source's folder. `cargo test -p manga_runtime -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_real_source_lists_opens_and_pages() {
        let dir = std::env::var("KOTOBA_SOURCE_DIR").expect("KOTOBA_SOURCE_DIR");
        let mut source = Source::load(Path::new(&dir)).unwrap();
        println!("{} listings: {:?}", source.info.info.name, source.info.listings.iter().map(|l| &l.name).collect::<Vec<_>>());
        let query = std::env::var("KOTOBA_QUERY").ok();
        let found = match source.info.listings.first().cloned() {
            Some(l) if query.is_none() && source.provides("get_manga_list") => source.listing(&l.id, &l.name, l.kind, 1).unwrap(),
            _ => source.search(query.as_deref(), 1).unwrap(),
        };
        println!("{} entries, next page: {}\nlog: {}", found.entries.len(), found.has_next_page, source.log());
        for m in found.entries.iter().take(3) {
            println!("  {} | cover {:?}", m.title, m.cover);
        }
        let manga = source.update(&found.entries[0], true, true).unwrap();
        let chapters = manga.chapters.clone().unwrap_or_default();
        println!("{}: {} chapters", manga.title, chapters.len());
        let count = |f: &dyn Fn(&Chapter) -> bool| chapters.iter().filter(|c| f(c)).count();
        println!(
            "fields: title {} number {} volume {} date {} scanlators {} thumbnail {} locked {} url {}",
            count(&|c| c.title.is_some()), count(&|c| c.chapter_number.is_some()), count(&|c| c.volume_number.is_some()),
            count(&|c| c.date_uploaded.is_some()), count(&|c| c.scanlators.as_ref().is_some_and(|s| !s.is_empty())),
            count(&|c| c.thumbnail.is_some()), count(&|c| c.locked), count(&|c| c.url.is_some())
        );
        println!("first: {:?}", chapters.first());
        println!("manga: authors {:?} tags {:?} status {:?} description {}", manga.authors, manga.tags.as_ref().map(|t| t.len()), manga.status, manga.description.as_ref().map(|d| d.chars().count()).unwrap_or(0));
        let chapter = chapters.last().expect("a chapter");
        let pages = source.pages(&manga, chapter).unwrap();
        println!("chapter {:?}: {} pages, first {:?}", chapter.title, pages.len(), pages.first().map(|p| &p.content));
        if let Some(PageContent::Url(url, ctx)) = pages.first().map(|p| p.content.clone()) {
            let (bytes, ext) = source.page_image(&url, ctx.as_ref()).unwrap();
            let out = std::env::temp_dir().join(format!("kotoba-page.{ext}"));
            std::fs::write(&out, &bytes).unwrap();
            println!("first page image: {} bytes -> {}", bytes.len(), out.display());
        }
        println!("log: {}", source.log());
    }
}

#[cfg(test)]
mod send_check {
    fn send<T: Send>() {}
    #[test]
    fn a_source_can_move_to_another_thread() {
        send::<super::Source>();
    }
}
