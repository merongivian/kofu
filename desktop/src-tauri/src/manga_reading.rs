//! What's been read, chapter by chapter (Netflix-style): the page reached,
//! of how many, finished or not, and the chapter after it; kept whether or
//! not the chapter was kept. Plus, per series, a small picture of the
//! first page of the chapter being read (for Continue reading: its pages
//! are deleted when the reader closes).

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct ChapterProgress {
    pub source: String,
    pub manga: manga_runtime::Manga,
    pub chapter: manga_runtime::Chapter,
    /// The chapter after it in the series, when there is one.
    #[serde(default)]
    pub next: Option<manga_runtime::Chapter>,
    /// The page reached (0-based), of `pages` (0: not known yet).
    pub page: usize,
    pub pages: usize,
    /// Read to the end (reading it again from the start: not, until the
    /// end again).
    pub finished: bool,
    /// Unix seconds.
    pub updated: u64,
    /// The series' picture (the chapter's first page), a file in the
    /// pictures folder; only on the chapter read last of its series.
    #[serde(default)]
    pub thumbnail: Option<String>,
}

impl ChapterProgress {
    fn same(&self, source: &str, manga: &str, chapter: &str) -> bool {
        self.source == source && self.manga.key == manga && self.chapter.key == chapter
    }
}

pub struct MangaReading {
    file: PathBuf,
    /// Pictures: inside the manga folder, where the app can show images.
    pictures: PathBuf,
    entries: Mutex<Vec<ChapterProgress>>,
}

/// Continue reading shows this many series.
const CONTINUE: usize = 5;
/// Pictures are this big (longest side).
const PICTURE_SIZE: u32 = 480;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl MangaReading {
    pub fn open(data_dir: &Path) -> Self {
        let file = data_dir.join("manga-reading.json");
        let mut entries: Vec<ChapterProgress> =
            std::fs::read(&file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        // Marked finished while partway (an older version kept "finished"
        // when a chapter was read again): partway it is.
        for entry in &mut entries {
            if entry.finished && entry.pages > 0 && entry.page + 1 < entry.pages {
                entry.finished = false;
            }
        }
        Self { file, pictures: data_dir.join("manga").join("reading-pictures"), entries: Mutex::new(entries) }
    }

    fn save(&self, entries: &[ChapterProgress]) {
        let tmp = self.file.with_extension("json.tmp");
        if let Ok(bytes) = serde_json::to_vec_pretty(entries) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &self.file);
            }
        }
    }

    /// Where reading a chapter starts: the page reached before (0: new).
    /// Records it as being read now, with the chapter after it.
    pub fn start(
        &self,
        source: &str,
        mut manga: manga_runtime::Manga,
        chapter: manga_runtime::Chapter,
        next: Option<manga_runtime::Chapter>,
    ) -> usize {
        manga.chapters = None;
        let mut entries = self.entries.lock().unwrap();
        let page = match entries.iter_mut().find(|e| e.same(source, &manga.key, &chapter.key)) {
            Some(entry) => {
                entry.updated = now();
                // A source's details may lack the cover: keep the one known.
                if manga.cover.is_none() {
                    manga.cover = entry.manga.cover.take();
                }
                entry.manga = manga;
                entry.next = next.or(entry.next.take());
                if entry.finished {
                    // Finished: read again from the start (it's being read
                    // again, so not finished until the end again).
                    entry.finished = false;
                    entry.page = 0;
                }
                entry.page
            }
            None => {
                entries.push(ChapterProgress {
                    source: source.to_string(),
                    manga,
                    chapter,
                    next,
                    page: 0,
                    pages: 0,
                    finished: false,
                    updated: now(),
                    thumbnail: None,
                });
                0
            }
        };
        self.save(&entries);
        page
    }

    /// The page reached in a chapter being read (`finished`: its last page
    /// is showing). `first_page`: the chapter's first page image, for the
    /// series' picture.
    pub fn progress(&self, source: &str, manga: &str, chapter: &str, page: usize, pages: usize, finished: bool, first_page: Option<&Path>) {
        let mut entries = self.entries.lock().unwrap();
        let Some(index) = entries.iter().position(|e| e.same(source, manga, chapter)) else { return };
        {
            let entry = &mut entries[index];
            entry.page = page;
            entry.pages = pages;
            entry.finished = finished;
            entry.updated = now();
        }
        // The series' picture: this chapter's first page (others' go).
        if entries[index].thumbnail.is_none() {
            if let Some(picture) = first_page.and_then(|path| self.make_picture(path, source, manga, chapter)) {
                for other in entries.iter_mut().filter(|e| e.source == source && e.manga.key == manga) {
                    if let Some(old) = other.thumbnail.take() {
                        if old != picture {
                            let _ = std::fs::remove_file(self.pictures.join(&old));
                        }
                    }
                }
                entries[index].thumbnail = Some(picture);
            }
        }
        self.save(&entries);
    }

    fn make_picture(&self, page: &Path, source: &str, manga: &str, chapter: &str) -> Option<String> {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (source, manga, chapter).hash(&mut hasher);
        let name = format!("{:016x}.jpg", hasher.finish());
        let image = image::open(page).ok()?;
        let small = image.thumbnail(PICTURE_SIZE, PICTURE_SIZE);
        std::fs::create_dir_all(&self.pictures).ok()?;
        small.to_rgb8().save(self.pictures.join(&name)).ok()?;
        Some(name)
    }

    /// The series read last, newest first: each one's latest chapter.
    pub fn recent(&self) -> Vec<(ChapterProgress, Option<String>)> {
        let entries = self.entries.lock().unwrap();
        let mut latest: Vec<&ChapterProgress> = Vec::new();
        for entry in entries.iter() {
            match latest.iter_mut().find(|e| e.source == entry.source && e.manga.key == entry.manga.key) {
                Some(found) if found.updated >= entry.updated => {}
                Some(found) => *found = entry,
                None => latest.push(entry),
            }
        }
        latest.sort_by(|a, b| b.updated.cmp(&a.updated));
        latest
            .into_iter()
            .take(CONTINUE)
            .map(|entry| {
                // The series' picture, wherever it's kept among its chapters.
                let picture = entries
                    .iter()
                    .filter(|e| e.source == entry.source && e.manga.key == entry.manga.key)
                    .find_map(|e| e.thumbnail.as_ref())
                    .map(|name| self.pictures.join(name).display().to_string());
                (entry.clone(), picture)
            })
            .collect()
    }

    /// What's been read of a series, by chapter.
    pub fn of_series(&self, source: &str, manga: &str) -> Vec<ChapterProgress> {
        self.entries.lock().unwrap().iter().filter(|e| e.source == source && e.manga.key == manga).cloned().collect()
    }
}
