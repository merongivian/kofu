//! The manga library: volumes imported into the app, with mokuro's text
//! boxes (the text in each speech bubble and where it is), for reading with
//! tap-to-look-up.
//!
//! A volume is kept as a folder under the library: its page images (renamed
//! in reading order) and a `volume.json` with the pages, their text boxes and
//! how far it's been read. Imported from what mokuro (github.com/kha-white/
//! mokuro) makes: a `.mokuro` file with the volume's images (a zip or cbz,
//! or a folder), or a zip holding both. Images without a `.mokuro` import
//! too, without text.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "avif", "gif", "bmp"];

/// A text box on a page: mokuro's block. `bbox` is [left, top, right,
/// bottom] in the image's pixels; `font_size` too.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Block {
    pub bbox: [f64; 4],
    pub vertical: bool,
    pub font_size: f64,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page {
    /// The image's file name in the volume's folder.
    pub file: String,
    /// The image's size in pixels (0 when unknown: no text boxes).
    pub width: f64,
    pub height: f64,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Volume {
    pub id: String,
    /// The volume's name ("Vol. 1", or the file's).
    pub title: String,
    /// The series it belongs to, when known.
    pub series: String,
    pub pages: Vec<Page>,
    /// The page last open (0-based).
    pub page: usize,
    /// Seconds since 1970.
    pub added: u64,
    /// Where it was downloaded from (none: imported).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    /// Fetched to read now, not kept: deleted when the reader closes (or
    /// the next time the app opens).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub temporary: bool,
}

/// A text box being mined (see `MangaLibrary::text_box`).
pub struct TextBox {
    pub file: PathBuf,
    pub page_size: (f64, f64),
    pub bbox: [f64; 4],
    pub series: String,
    pub title: String,
}

/// A downloaded chapter's source: which source, series and chapter.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Origin {
    pub source: String,
    pub manga: String,
    pub chapter: String,
}

/// A volume as the library lists it.
#[derive(Debug, Clone, Serialize)]
pub struct VolumeSummary {
    pub id: String,
    pub title: String,
    pub series: String,
    pub page_count: usize,
    pub page: usize,
    pub added: u64,
    /// Its first page's file, full path (the cover).
    pub cover: Option<String>,
    /// Whether it has text to look up (mokuro's boxes).
    pub has_text: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
}

/// A volume to read: the pages and where their files are.
#[derive(Debug, Clone, Serialize)]
pub struct OpenVolume {
    #[serde(flatten)]
    pub volume: Volume,
    /// The folder holding the page files (full path).
    pub dir: String,
}

pub struct MangaLibrary {
    dir: PathBuf,
}

impl MangaLibrary {
    pub fn new(dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(Self { dir })
    }

    fn volume_dir(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty() || id.contains(['/', '\\']) || id.starts_with('.') {
            bail!("bad volume id");
        }
        Ok(self.dir.join(id))
    }

    fn load(&self, id: &str) -> Result<Volume> {
        let path = self.volume_dir(id)?.join("volume.json");
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_slice(&bytes).context("reading the volume")
    }

    fn save(&self, volume: &Volume) -> Result<()> {
        let dir = self.volume_dir(&volume.id)?;
        let tmp = dir.join("volume.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(volume)?)?;
        std::fs::rename(&tmp, dir.join("volume.json"))?;
        Ok(())
    }

    /// Every volume, by series then title (natural order: "2" before "10").
    pub fn list(&self) -> Vec<VolumeSummary> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut volumes: Vec<VolumeSummary> = entries
            .flatten()
            .filter_map(|entry| self.load(&entry.file_name().to_string_lossy()).ok())
            .map(|volume| {
                let dir = self.dir.join(&volume.id);
                VolumeSummary {
                    cover: volume.pages.first().map(|p| dir.join(&p.file).display().to_string()),
                    has_text: volume.pages.iter().any(|p| !p.blocks.is_empty()),
                    page_count: volume.pages.len(),
                    id: volume.id,
                    title: volume.title,
                    series: volume.series,
                    page: volume.page,
                    added: volume.added,
                    origin: volume.origin,
                }
            })
            .collect();
        volumes.sort_by(|a, b| natural_cmp(&a.series, &b.series).then_with(|| natural_cmp(&a.title, &b.title)));
        volumes
    }

    pub fn open(&self, id: &str) -> Result<OpenVolume> {
        Ok(OpenVolume { volume: self.load(id)?, dir: self.volume_dir(id)?.display().to_string() })
    }

    pub fn set_page(&self, id: &str, page: usize) -> Result<()> {
        let mut volume = self.load(id)?;
        volume.page = page.min(volume.pages.len().saturating_sub(1));
        self.save(&volume)
    }

    /// The page image files of a volume, in order.
    /// A text box, for mining it: its page's image file, the size the text
    /// was read at, the box, and the volume's series and title.
    pub fn text_box(&self, id: &str, page: usize, block: usize) -> Result<TextBox> {
        let volume = self.load(id)?;
        let p = volume.pages.get(page).context("no such page")?;
        let b = p.blocks.get(block).context("no such text box")?;
        Ok(TextBox {
            file: self.volume_dir(id)?.join(&p.file),
            page_size: (p.width, p.height),
            bbox: b.bbox,
            series: volume.series.clone(),
            title: volume.title.clone(),
        })
    }

    pub fn page_files(&self, id: &str) -> Result<Vec<PathBuf>> {
        let volume = self.load(id)?;
        let dir = self.volume_dir(id)?;
        Ok(volume.pages.iter().map(|p| dir.join(&p.file)).collect())
    }

    /// Text read from a volume's pages (on the device): for each page, its
    /// size and text boxes (none: left as it was).
    pub fn set_text(&self, id: &str, pages: Vec<Option<(f64, f64, Vec<Block>)>>) -> Result<()> {
        let mut volume = self.load(id)?;
        for (page, text) in volume.pages.iter_mut().zip(pages) {
            if let Some((width, height, blocks)) = text {
                page.width = width;
                page.height = height;
                page.blocks = blocks;
            }
        }
        self.save(&volume)
    }

    /// One page's text, read on the device (the reader shows it as soon as
    /// it's there).
    pub fn set_page_text(&self, id: &str, index: usize, width: f64, height: f64, blocks: Vec<Block>) -> Result<()> {
        let mut volume = self.load(id)?;
        let page = volume.pages.get_mut(index).context("no such page")?;
        page.width = width;
        page.height = height;
        page.blocks = blocks;
        self.save(&volume)
    }

    /// Delete the chapters fetched only to read (left by a reader that
    /// didn't close: the app quit). Their ids.
    pub fn delete_temporary(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut deleted = Vec::new();
        for entry in entries.flatten() {
            let id = entry.file_name().to_string_lossy().to_string();
            if self.load(&id).is_ok_and(|v| v.temporary) && self.delete(&id).is_ok() {
                deleted.push(id);
            }
        }
        deleted
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let dir = self.volume_dir(id)?;
        std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
    }

    /// Import what was picked: `.mokuro` files with their images (a zip or
    /// cbz of the same name, or a folder of that name next to it), zips
    /// holding both, or zips of images alone (no text). One volume each.
    pub fn import(&self, paths: &[PathBuf]) -> Result<Vec<VolumeSummary>> {
        let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let ext = |p: &Path| p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let mokuros: Vec<&PathBuf> = paths.iter().filter(|p| ext(p) == "mokuro").collect();
        let archives: Vec<&PathBuf> = paths.iter().filter(|p| matches!(ext(p).as_str(), "zip" | "cbz")).collect();
        if mokuros.is_empty() && archives.is_empty() {
            bail!("pick .mokuro files with their images (zip or cbz), or zips/cbz of pages");
        }
        let mut imported = Vec::new();
        let mut used_archives: Vec<&PathBuf> = Vec::new();
        for mokuro in &mokuros {
            let data: MokuroFile = serde_json::from_slice(&std::fs::read(mokuro)?)
                .with_context(|| format!("reading {}", mokuro.display()))?;
            // Its images: a zip/cbz of the same name, or a folder next to it.
            let archive = archives.iter().find(|a| stem(a) == stem(mokuro)).copied();
            let images = match archive {
                Some(archive) => {
                    used_archives.push(archive);
                    images_in_zip(archive)?
                }
                None => {
                    let folder = mokuro.with_extension("");
                    if !folder.is_dir() {
                        bail!(
                            "{}: also pick its images (a zip or cbz named \"{}\")",
                            mokuro.file_name().unwrap_or_default().to_string_lossy(),
                            stem(mokuro)
                        );
                    }
                    images_in_folder(&folder)?
                }
            };
            imported.push(self.add(Some(data), images, &stem(mokuro))?);
        }
        for archive in archives.into_iter().filter(|a| !used_archives.contains(a)) {
            let (mokuro, images) = zip_contents(archive)?;
            imported.push(self.add(mokuro, images, &stem(archive))?);
        }
        Ok(imported)
    }

    /// A downloaded chapter as a volume: its page images in order (bytes and
    /// file extension), from `origin`. Replaces an earlier download of the
    /// same chapter.
    pub fn add_downloaded(
        &self,
        series: &str,
        title: &str,
        pages: Vec<(Vec<u8>, String)>,
        origin: Origin,
        temporary: bool,
    ) -> Result<VolumeSummary> {
        if pages.is_empty() {
            bail!("{title}: no pages");
        }
        for old in self.list().into_iter().filter(|v| v.origin.as_ref() == Some(&origin)) {
            let _ = self.delete(&old.id);
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let mut id = format!("v{}", now.as_millis());
        let mut n = 1;
        while self.dir.join(&id).exists() {
            n += 1;
            id = format!("v{}-{n}", now.as_millis());
        }
        let dir = self.volume_dir(&id)?;
        std::fs::create_dir_all(&dir)?;
        let result = (|| -> Result<()> {
            let mut stored = Vec::new();
            for (index, (bytes, ext)) in pages.into_iter().enumerate() {
                let file = format!("{index:04}.{ext}");
                std::fs::write(dir.join(&file), bytes)?;
                stored.push(Page { file, width: 0.0, height: 0.0, blocks: Vec::new() });
            }
            let volume = Volume {
                id: id.clone(),
                title: title.to_string(),
                series: series.to_string(),
                pages: stored,
                page: 0,
                added: now.as_secs(),
                origin: Some(origin),
                temporary,
            };
            self.save(&volume)
        })();
        if let Err(err) = result {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
        self.list().into_iter().find(|v| v.id == id).context("listing the new volume")
    }

    /// A new volume from mokuro's data (if any) and its images (file name →
    /// bytes, any order).
    fn add(&self, mokuro: Option<MokuroFile>, images: Vec<(String, Vec<u8>)>, name: &str) -> Result<VolumeSummary> {
        if images.is_empty() {
            bail!("{name}: no page images found");
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        // Unique even for several volumes imported in the same millisecond.
        let mut id = format!("v{}", now.as_millis());
        let mut n = 1;
        while self.dir.join(&id).exists() {
            n += 1;
            id = format!("v{}-{n}", now.as_millis());
        }
        let dir = self.volume_dir(&id)?;
        std::fs::create_dir_all(&dir)?;
        let result = (|| {
            // Images by base name, to match mokuro's pages ("vol1/001.jpg").
            let mut by_name: HashMap<String, (String, Vec<u8>)> = HashMap::new();
            let mut order: Vec<String> = Vec::new();
            for (path, bytes) in images {
                let base = base_name(&path);
                order.push(path.clone());
                by_name.insert(base, (path, bytes));
            }
            order.sort_by(|a, b| natural_cmp(a, b));
            let mut pages = Vec::new();
            let store = |index: usize, path: &str, bytes: &[u8]| -> Result<String> {
                let ext = Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or("jpg".into());
                let file = format!("{index:04}.{ext}");
                std::fs::write(dir.join(&file), bytes)?;
                Ok(file)
            };
            match &mokuro {
                Some(data) if !data.pages.is_empty() => {
                    for (index, page) in data.pages.iter().enumerate() {
                        let Some((path, bytes)) = by_name.get(&base_name(&page.img_path)) else { continue };
                        let file = store(index, path, bytes)?;
                        let blocks = page
                            .blocks
                            .iter()
                            .filter(|b| !b.lines.is_empty())
                            .map(|b| Block { bbox: b.bbox, vertical: b.vertical, font_size: b.font_size, lines: b.lines.clone() })
                            .collect();
                        pages.push(Page { file, width: page.img_width, height: page.img_height, blocks });
                    }
                    if pages.is_empty() {
                        bail!("{name}: none of mokuro's pages matched the images picked");
                    }
                }
                _ => {
                    for (index, path) in order.iter().enumerate() {
                        let (_, bytes) = &by_name[&base_name(path)];
                        let file = store(index, path, bytes)?;
                        pages.push(Page { file, width: 0.0, height: 0.0, blocks: Vec::new() });
                    }
                }
            }
            let (series, title) = match &mokuro {
                Some(data) => (data.title.clone(), if data.volume.is_empty() { name.to_string() } else { data.volume.clone() }),
                None => (String::new(), name.to_string()),
            };
            let volume = Volume { id: id.clone(), title, series, pages, page: 0, added: now.as_secs(), origin: None, temporary: false };
            self.save(&volume)?;
            Ok(volume)
        })();
        match result {
            Ok(volume) => Ok(self.list().into_iter().find(|v| v.id == volume.id).context("listing the new volume")?),
            Err(err) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(err)
            }
        }
    }
}

/// What mokuro writes (`.mokuro`, version 0.2+); only what's used.
#[derive(Debug, Deserialize)]
struct MokuroFile {
    #[serde(default)]
    title: String,
    #[serde(default)]
    volume: String,
    #[serde(default)]
    pages: Vec<MokuroPage>,
}

#[derive(Debug, Deserialize)]
struct MokuroPage {
    #[serde(default)]
    img_path: String,
    #[serde(default)]
    img_width: f64,
    #[serde(default)]
    img_height: f64,
    #[serde(default)]
    blocks: Vec<MokuroBlock>,
}

#[derive(Debug, Deserialize)]
struct MokuroBlock {
    #[serde(rename = "box")]
    bbox: [f64; 4],
    #[serde(default)]
    vertical: bool,
    #[serde(default)]
    font_size: f64,
    #[serde(default)]
    lines: Vec<String>,
}

fn base_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_lowercase()
}

fn is_image(name: &str) -> bool {
    let lower = name.to_lowercase();
    !base_name(&lower).starts_with('.') && IMAGE_EXTENSIONS.iter().any(|ext| lower.ends_with(&format!(".{ext}")))
}

/// A zip's `.mokuro` (if it has one) and its images.
fn zip_contents(path: &Path) -> Result<(Option<MokuroFile>, Vec<(String, Vec<u8>)>)> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file).with_context(|| format!("reading {}", path.display()))?;
    let mut mokuro = None;
    let mut images = Vec::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name()?.to_string();
        if name.to_lowercase().ends_with(".mokuro") && mokuro.is_none() {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            mokuro = Some(serde_json::from_slice(&bytes).with_context(|| format!("reading {name}"))?);
        } else if is_image(&name) {
            let mut bytes = Vec::with_capacity(entry.size() as usize);
            entry.read_to_end(&mut bytes)?;
            images.push((name, bytes));
        }
    }
    Ok((mokuro, images))
}

fn images_in_zip(path: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    Ok(zip_contents(path)?.1)
}

fn images_in_folder(dir: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let mut images = Vec::new();
    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if entry.path().is_file() && is_image(&name) {
            images.push((name, std::fs::read(entry.path())?));
        }
    }
    Ok(images)
}

/// Text order with numbers compared by value ("p2" before "p10").
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let chunks = |s: &str| -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for c in s.to_lowercase().chars() {
            let digit = c.is_ascii_digit();
            match out.last_mut() {
                Some((d, text)) if *d == digit => text.push(c),
                _ => out.push((digit, c.to_string())),
            }
        }
        out
    };
    let (a, b) = (chunks(a), chunks(b));
    for (x, y) in a.iter().zip(b.iter()) {
        let order = match (x.0, y.0) {
            (true, true) => {
                let (nx, ny) = (x.1.trim_start_matches('0'), y.1.trim_start_matches('0'));
                nx.len().cmp(&ny.len()).then_with(|| nx.cmp(ny))
            }
            _ => x.1.cmp(&y.1),
        };
        if order != std::cmp::Ordering::Equal {
            return order;
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_with(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, bytes) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    const MOKURO: &str = r#"{"version":"0.2.1","title":"Series","volume":"Vol 1","pages":[
        {"img_path":"Vol 1/002.jpg","img_width":800,"img_height":1200,"blocks":[
            {"box":[10,20,110,220],"vertical":true,"font_size":30,"lines":["こんにちは","世界"]}]},
        {"img_path":"Vol 1/010.jpg","img_width":800,"img_height":1200,"blocks":[]}]}"#;

    fn library() -> (MangaLibrary, PathBuf) {
        let root = std::env::temp_dir().join(format!("kotoba-manga-{}-{}", std::process::id(), rand_suffix()));
        (MangaLibrary::new(root.join("lib")).unwrap(), root)
    }

    fn rand_suffix() -> u128 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
    }

    #[test]
    fn imports_a_mokuro_file_with_its_zip() {
        let (lib, root) = library();
        let mokuro = root.join("Vol 1.mokuro");
        std::fs::write(&mokuro, MOKURO).unwrap();
        let zip = root.join("Vol 1.cbz");
        zip_with(&zip, &[("Vol 1/010.jpg", b"ten"), ("Vol 1/002.jpg", b"two")]);
        let imported = lib.import(&[mokuro, zip]).unwrap();
        assert_eq!(imported.len(), 1);
        let v = lib.open(&imported[0].id).unwrap();
        assert_eq!((v.volume.series.as_str(), v.volume.title.as_str()), ("Series", "Vol 1"));
        assert_eq!(v.volume.pages.len(), 2);
        // Mokuro's order, its boxes, the right image for each page.
        assert_eq!(v.volume.pages[0].blocks[0].lines, vec!["こんにちは", "世界"]);
        assert!(v.volume.pages[0].blocks[0].vertical);
        assert_eq!(std::fs::read(Path::new(&v.dir).join(&v.volume.pages[0].file)).unwrap(), b"two");
        assert!(imported[0].has_text);
        lib.set_page(&imported[0].id, 1).unwrap();
        assert_eq!(lib.list()[0].page, 1);
        lib.delete(&imported[0].id).unwrap();
        assert!(lib.list().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn imports_a_zip_holding_both_or_images_alone() {
        let (lib, root) = library();
        let both = root.join("both.zip");
        zip_with(&both, &[("Vol 1.mokuro", MOKURO.as_bytes()), ("Vol 1/002.jpg", b"two"), ("Vol 1/010.jpg", b"ten")]);
        let plain = root.join("Plain 3.cbz");
        zip_with(&plain, &[("p10.png", b"b"), ("p2.png", b"a"), ("__MACOSX/._p2.png", b"x"), ("notes.txt", b"n")]);
        let imported = lib.import(&[both, plain]).unwrap();
        assert_eq!(imported.len(), 2);
        assert!(imported[0].has_text);
        let plain = lib.open(&imported[1].id).unwrap();
        assert!(!imported[1].has_text);
        assert_eq!(plain.volume.title, "Plain 3");
        // Natural order, hidden files left out.
        assert_eq!(plain.volume.pages.len(), 2);
        assert_eq!(std::fs::read(Path::new(&plain.dir).join(&plain.volume.pages[0].file)).unwrap(), b"a");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_mokuro_file_alone_asks_for_its_images() {
        let (lib, root) = library();
        let mokuro = root.join("Vol 1.mokuro");
        std::fs::write(&mokuro, MOKURO).unwrap();
        let err = lib.import(&[mokuro]).unwrap_err().to_string();
        assert!(err.contains("also pick its images"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn natural_order() {
        let mut names = vec!["Vol 10", "Vol 2", "vol 1"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, vec!["vol 1", "Vol 2", "Vol 10"]);
    }
}
