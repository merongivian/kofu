//! Manga chapter downloads and text generation (OCR), as queues kept on
//! disk: what was waiting, or cut short (the app closed, the iPad turned
//! off), carries on the next time the app opens. One download and one
//! text generation at a time; a chapter's text is generated after it
//! downloads, while the next chapter downloads.
//!
//! What happens is written to `manga-jobs.log` in the app's data folder
//! (kept short), to see why a chapter didn't get its text.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::AppState;

/// A chapter to download.
#[derive(Clone, Serialize, Deserialize)]
pub struct DownloadJob {
    pub source: String,
    pub manga: manga_runtime::Manga,
    pub chapter: manga_runtime::Chapter,
    /// Fetched to read now, not kept (deleted when the reader closes):
    /// ahead of other chapters, its text from the page being read.
    #[serde(default)]
    pub temporary: bool,
    /// The page the reader opens at (its text is read first).
    #[serde(default)]
    pub start_page: usize,
}

impl DownloadJob {
    fn same(&self, other: &DownloadJob) -> bool {
        self.source == other.source && self.manga.key == other.manga.key && self.chapter.key == other.chapter.key
    }

    fn describe(&self) -> String {
        format!("{} {} ({})", self.manga.title, crate::chapter_title(&self.chapter), self.source)
    }
}

/// What's saved: the jobs not done yet, the first of each being worked on.
#[derive(Default, Serialize, Deserialize)]
struct Queue {
    #[serde(default)]
    downloads: Vec<DownloadJob>,
    /// Volume ids whose text is to be generated.
    #[serde(default)]
    texts: Vec<String>,
}

#[derive(Default)]
struct Inner {
    queue: Queue,
    /// A worker is going through each queue.
    downloading: bool,
    /// Volumes whose text generation was stopped (closed, deleted).
    stopped: std::collections::HashSet<String>,
    reading: bool,
    /// How far the first job of each queue is (pages done, of).
    download_progress: Option<(usize, usize)>,
    text_progress: Option<(usize, usize)>,
}

/// The queues, for the app's screens when they open (events tell them
/// what changes after).
#[derive(Serialize)]
pub struct Snapshot {
    downloads: Vec<JobState<DownloadJob>>,
    texts: Vec<JobState<String>>,
}

#[derive(Serialize)]
struct JobState<T> {
    job: T,
    /// "queued", or being worked on: "working".
    status: &'static str,
    done: usize,
    total: usize,
}

pub struct MangaJobs {
    file: PathBuf,
    log_file: PathBuf,
    inner: Mutex<Inner>,
}

/// The log is cut to its newer half past this size.
const LOG_LIMIT: u64 = 256 * 1024;
/// A page whose text couldn't be read is tried again this many times
/// (the iPad may have been going to sleep), a little later.
const PAGE_RETRIES: usize = 2;
const PAGE_RETRY_WAIT: Duration = Duration::from_secs(3);

impl MangaJobs {
    pub fn open(data_dir: &Path) -> Self {
        let file = data_dir.join("manga-jobs.json");
        let queue = std::fs::read(&file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self {
            file,
            log_file: data_dir.join("manga-jobs.log"),
            inner: Mutex::new(Inner { queue, ..Default::default() }),
        }
    }

    /// The app opened: chapters fetched only to read are gone (the reader
    /// isn't open any more); carry on with what was left.
    pub fn resume(&self, app: &AppHandle) {
        let state = app.state::<AppState>();
        let deleted = state.manga.delete_temporary();
        let (downloads, texts) = {
            let mut inner = self.inner.lock().unwrap();
            inner.queue.downloads.retain(|j| !j.temporary);
            inner.queue.texts.retain(|v| !deleted.contains(v));
            self.save(&inner.queue);
            (inner.queue.downloads.len(), inner.queue.texts.len())
        };
        if !deleted.is_empty() {
            self.log(&format!("app opened: deleted {} chapter(s) left from reading", deleted.len()));
        }
        if downloads + texts == 0 {
            return;
        }
        self.log(&format!("app opened: carrying on with {downloads} download(s) and {texts} text generation(s) left from before"));
        self.start_workers(app);
    }

    pub fn snapshot(&self) -> Snapshot {
        let inner = self.inner.lock().unwrap();
        let state = |n: usize, running: bool, progress: Option<(usize, usize)>| {
            let working = n == 0 && running;
            let (done, total) = if working { progress.unwrap_or((0, 0)) } else { (0, 0) };
            (if working { "working" } else { "queued" }, done, total)
        };
        Snapshot {
            downloads: inner
                .queue
                .downloads
                .iter()
                .enumerate()
                .map(|(n, job)| {
                    let (status, done, total) = state(n, inner.downloading, inner.download_progress);
                    JobState { job: job.clone(), status, done, total }
                })
                .collect(),
            texts: inner
                .queue
                .texts
                .iter()
                .enumerate()
                .map(|(n, volume)| {
                    let (status, done, total) = state(n, inner.reading, inner.text_progress);
                    JobState { job: volume.clone(), status, done, total }
                })
                .collect(),
        }
    }

    pub fn add_downloads(&self, app: &AppHandle, jobs: Vec<DownloadJob>) {
        {
            let mut inner = self.inner.lock().unwrap();
            for mut job in jobs {
                if let Some(queued) = inner.queue.downloads.iter_mut().find(|j| j.same(&job)) {
                    // Wanted to keep now: not deleted after reading.
                    queued.temporary &= job.temporary;
                    continue;
                }
                // The series' chapter list isn't needed to download one.
                job.manga.chapters = None;
                self.log(&format!("{} queued: {}", if job.temporary { "reading" } else { "download" }, job.describe()));
                if job.temporary {
                    // To read now: next, after the one downloading.
                    let at = if inner.downloading { 1.min(inner.queue.downloads.len()) } else { 0 };
                    inner.queue.downloads.insert(at, job);
                } else {
                    inner.queue.downloads.push(job);
                }
            }
            self.save(&inner.queue);
        }
        self.start_workers(app);
    }

    pub fn add_text(&self, app: &AppHandle, volume: &str) {
        self.queue_text(app, volume, false);
    }

    /// Text for a chapter being read: next, after the one being generated.
    pub fn add_text_first(&self, app: &AppHandle, volume: &str) {
        self.queue_text(app, volume, true);
    }

    fn queue_text(&self, app: &AppHandle, volume: &str, first: bool) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.stopped.remove(volume);
            if !inner.queue.texts.iter().any(|v| v == volume) {
                if first {
                    let at = if inner.reading { 1.min(inner.queue.texts.len()) } else { 0 };
                    inner.queue.texts.insert(at, volume.to_string());
                } else {
                    inner.queue.texts.push(volume.to_string());
                }
                self.save(&inner.queue);
                self.log(&format!("text queued: {volume}"));
            }
        }
        let _ = app.emit("manga-text", serde_json::json!({ "volume": volume, "queued": true, "done": 0, "total": 0, "error": null, "finished": false }));
        self.start_workers(app);
    }

    /// A volume was removed (or closed, fetched only to read): its text
    /// isn't wanted any more; if it's being generated, that stops after the
    /// page being read.
    pub fn forget_text(&self, volume: &str) {
        let mut inner = self.inner.lock().unwrap();
        let working = inner.reading && inner.queue.texts.first().map(String::as_str) == Some(volume);
        if working {
            inner.stopped.insert(volume.to_string());
        } else {
            inner.queue.texts.retain(|v| v != volume);
            self.save(&inner.queue);
        }
    }

    /// A chapter fetched to read isn't wanted any more (the reader closed
    /// before it was ready): not fetched.
    pub fn forget_download(&self, source: &str, manga: &str, chapter: &str) {
        let mut inner = self.inner.lock().unwrap();
        let downloading = inner.downloading;
        let mut index = 0;
        inner.queue.downloads.retain(|j| {
            let keep = !(j.temporary && j.source == source && j.manga.key == manga && j.chapter.key == chapter && !(downloading && index == 0));
            index += 1;
            keep
        });
        self.save(&inner.queue);
    }

    fn stopped(&self, volume: &str) -> bool {
        self.inner.lock().unwrap().stopped.contains(volume)
    }

    fn start_workers(&self, app: &AppHandle) {
        let mut inner = self.inner.lock().unwrap();
        if !inner.downloading && !inner.queue.downloads.is_empty() {
            inner.downloading = true;
            let app = app.clone();
            std::thread::spawn(move || run_downloads(&app));
        }
        if !inner.reading && !inner.queue.texts.is_empty() {
            inner.reading = true;
            let app = app.clone();
            std::thread::spawn(move || run_texts(&app));
        }
    }

    fn save(&self, queue: &Queue) {
        // Written aside, then moved over: never half a file.
        let tmp = self.file.with_extension("json.tmp");
        let result = serde_json::to_vec_pretty(queue)
            .map_err(std::io::Error::from)
            .and_then(|bytes| std::fs::write(&tmp, bytes))
            .and_then(|()| std::fs::rename(&tmp, &self.file));
        if let Err(err) = result {
            self.log(&format!("couldn't save the queue: {err}"));
        }
    }

    pub fn log(&self, message: &str) {
        eprintln!("manga: {message}");
        if std::fs::metadata(&self.log_file).map(|m| m.len() > LOG_LIMIT).unwrap_or(false) {
            if let Ok(text) = std::fs::read_to_string(&self.log_file) {
                let half = text.len() / 2;
                let cut = text[half..].find('\n').map(|n| half + n + 1).unwrap_or(half);
                let _ = std::fs::write(&self.log_file, &text[cut..]);
            }
        }
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&self.log_file) {
            let _ = writeln!(file, "{} {message}", timestamp());
        }
    }
}

/// Download the chapters queued, one after another, until none are left.
fn run_downloads(app: &AppHandle) {
    let state = app.state::<AppState>();
    let jobs = &state.manga_jobs;
    loop {
        let job = {
            let mut inner = jobs.inner.lock().unwrap();
            inner.download_progress = None;
            match inner.queue.downloads.first().cloned() {
                Some(job) => job,
                None => {
                    inner.downloading = false;
                    return;
                }
            }
        };
        let volume_id = std::cell::RefCell::new(None::<String>);
        let report = |done: usize, total: usize, error: Option<&str>, finished: bool| {
            if !finished {
                jobs.inner.lock().unwrap().download_progress = Some((done, total));
            }
            let _ = app.emit(
                "manga-download",
                serde_json::json!({
                    "source": job.source, "manga": job.manga.key, "chapter": job.chapter.key,
                    "done": done, "total": total, "error": error, "finished": finished,
                    "volume": volume_id.borrow().clone(),
                }),
            );
        };
        jobs.log(&format!("downloading {}", job.describe()));
        let started = Instant::now();
        let outcome = download(&state, &job, |done, total| report(done, total, None, false));
        // Done with it (either way) before its text is queued, so the
        // library shows it when told it's finished.
        {
            let mut inner = jobs.inner.lock().unwrap();
            if let Some(n) = inner.queue.downloads.iter().position(|j| j.same(&job)) {
                inner.queue.downloads.remove(n);
            }
            jobs.save(&inner.queue);
        }
        match outcome {
            Ok((volume, pages)) => {
                jobs.log(&format!("downloaded {} as {volume}: {pages} pages in {} s", job.describe(), started.elapsed().as_secs()));
                *volume_id.borrow_mut() = Some(volume.clone());
                if job.start_page > 0 {
                    let _ = state.manga.set_page(&volume, job.start_page);
                }
                if manga_ocr::installed(&crate::ocr_dir(&state)) {
                    if job.temporary {
                        jobs.add_text_first(app, &volume);
                    } else {
                        jobs.add_text(app, &volume);
                    }
                } else {
                    jobs.log("text reading isn't installed: no text generated");
                }
                report(pages, pages, None, true);
            }
            Err(error) => {
                jobs.log(&format!("download failed: {}: {error}", job.describe()));
                report(0, 0, Some(&error), true);
            }
        }
    }
}

/// Download a chapter into the library: its volume id and page count.
fn download(state: &AppState, job: &DownloadJob, mut progress: impl FnMut(usize, usize)) -> Result<(String, usize), String> {
    // Already in the library (the app closed just after saving it).
    let existing = state.manga.list().into_iter().find(|v| {
        v.origin.as_ref().is_some_and(|o| o.source == job.source && o.manga == job.manga.key && o.chapter == job.chapter.key)
    });
    if let Some(volume) = existing {
        return Ok((volume.id, volume.page_count));
    }
    // Starting: the page count isn't known yet (a spinner, then a ring).
    progress(0, 0);
    let engine = crate::manga_engine(state, &job.source)?;
    let pages = {
        let mut source = engine.lock().map_err(|_| "the source stopped".to_string())?;
        source.pages(&job.manga, &job.chapter).map_err(|err| format!("{err:#}"))?
    };
    let total = pages.len();
    progress(0, total);
    let mut images = Vec::new();
    for (n, page) in pages.iter().enumerate() {
        let image = match &page.content {
            manga_runtime::PageContent::Url(url, context) => {
                let mut source = engine.lock().map_err(|_| "the source stopped".to_string())?;
                source.page_image(url, context.as_ref()).map_err(|err| format!("page {}: {err:#}", n + 1))?
            }
            // Text pages, drawn or zipped images: not yet.
            _ => continue,
        };
        images.push((image.0, image.1.to_string()));
        progress(n + 1, total);
    }
    let count = images.len();
    let title = crate::chapter_title(&job.chapter);
    let origin = jp_tv_core::manga::Origin { source: job.source.clone(), manga: job.manga.key.clone(), chapter: job.chapter.key.clone() };
    let volume = state
        .manga
        .add_downloaded(&job.manga.title, &title, images, origin, job.temporary)
        .map_err(|err| format!("{err:#}"))?;
    Ok((volume.id, count))
}

/// Generate the queued volumes' text, one after another; the models stay
/// loaded until none are left (they take a lot of memory).
fn run_texts(app: &AppHandle) {
    let state = app.state::<AppState>();
    let jobs = &state.manga_jobs;
    let dir = crate::ocr_dir(&state);
    loop {
        let volume = {
            let mut inner = jobs.inner.lock().unwrap();
            inner.text_progress = None;
            match inner.queue.texts.first().cloned() {
                Some(volume) => volume,
                None => {
                    inner.reading = false;
                    break;
                }
            }
        };
        let report = |done: usize, total: usize, page: Option<usize>, error: Option<&str>, finished: bool| {
            if !finished {
                jobs.inner.lock().unwrap().text_progress = Some((done, total));
            }
            let _ = app.emit(
                "manga-text",
                serde_json::json!({ "volume": volume, "queued": false, "done": done, "total": total, "page": page, "error": error, "finished": finished }),
            );
        };
        jobs.log(&format!("generating text: {volume}"));
        let started = Instant::now();
        let outcome = if manga_ocr::installed(&dir) {
            generate_text(app, &state, &dir, &volume, |done, total, page| report(done, total, page, None, false))
        } else {
            Err("text reading isn't installed (Settings)".to_string())
        };
        {
            let mut inner = jobs.inner.lock().unwrap();
            if let Some(n) = inner.queue.texts.iter().position(|v| *v == volume) {
                inner.queue.texts.remove(n);
            }
            inner.stopped.remove(&volume);
            jobs.save(&inner.queue);
        }
        match outcome {
            Ok(summary) => {
                jobs.log(&format!("text generated: {volume}: {summary} in {} s", started.elapsed().as_secs()));
                report(0, 0, None, None, true);
            }
            Err(error) => {
                jobs.log(&format!("text generation failed: {volume}: {error}"));
                report(0, 0, None, Some(&error), true);
            }
        }
    }
    if let Ok(mut models) = state.manga_ocr.lock() {
        *models = None;
    }
}

/// Read a volume's text, page by page, each saved with the volume as it's
/// read (the reader shows it at once). The next page is always the first
/// not done from where the reader is (the page last open: a reader that
/// skipped ahead gets that page next), going round. A page that fails is
/// tried again a little later, then left without text. Stops when the
/// volume isn't wanted any more (`forget_text`).
fn generate_text(
    app: &AppHandle,
    state: &AppState,
    dir: &Path,
    id: &str,
    mut progress: impl FnMut(usize, usize, Option<usize>),
) -> Result<String, String> {
    let jobs = &state.manga_jobs;
    let opened = state.manga.open(id).map_err(|err| format!("{err:#}"))?;
    let files = state.manga.page_files(id).map_err(|err| format!("{err:#}"))?;
    let mut guard = state.manga_ocr.lock().map_err(|_| "text reading stopped".to_string())?;
    if guard.is_none() {
        // The reader waiting for it says what's happening.
        let _ = app.emit("manga-text-step", serde_json::json!({ "volume": id, "step": "models" }));
        let started = Instant::now();
        *guard = Some(manga_ocr::MangaOcr::load(dir).map_err(|err| format!("loading the models: {err:#}"))?);
        jobs.log(&format!("models loaded in {} s", started.elapsed().as_secs()));
    }
    let reader = guard.as_mut().expect("loaded above");
    let total = files.len();
    progress(0, total, None);
    let mut read = vec![false; total];
    let mut at = opened.volume.page.min(total.saturating_sub(1));
    let (mut boxes, mut failed, mut first_error) = (0, 0, None);
    for done in 0..total {
        if jobs.stopped(id) {
            return Err("stopped: not wanted any more".into());
        }
        // Where the reader is now (it may have moved on).
        if done > 0 {
            if let Ok(now) = state.manga.open(id) {
                at = now.volume.page.min(total - 1);
            }
        }
        let n = (0..total).map(|k| (at + k) % total).find(|n| !read[*n]).unwrap_or(0);
        read[n] = true;
        let file = &files[n];
        let mut attempt = 0;
        let page = loop {
            // How many of the page's sentences (text boxes) are read, for
            // the loading screen.
            let step = |boxes_done: usize, boxes: usize| {
                let _ = app.emit(
                    "manga-text-step",
                    serde_json::json!({ "volume": id, "step": "boxes", "page": n, "pages_done": done, "pages": total, "done": boxes_done, "total": boxes }),
                );
            };
            match reader.read_file_with(file, step) {
                Ok(page) => break Some(page),
                Err(err) => {
                    jobs.log(&format!("page {} of {id} failed (try {}): {err:#}", n + 1, attempt + 1));
                    if attempt == PAGE_RETRIES {
                        failed += 1;
                        first_error.get_or_insert_with(|| format!("page {}: {err:#}", n + 1));
                        break None;
                    }
                    attempt += 1;
                    std::thread::sleep(PAGE_RETRY_WAIT);
                }
            }
        };
        if let Some((width, height, found)) = page {
            boxes += found.len();
            let blocks = found
                .into_iter()
                .map(|b| jp_tv_core::manga::Block {
                    bbox: b.bbox.map(f64::from),
                    vertical: b.vertical,
                    font_size: b.font_size as f64,
                    lines: vec![b.text],
                })
                .collect();
            state
                .manga
                .set_page_text(id, n, width as f64, height as f64, blocks)
                .map_err(|err| format!("saving page {}: {err:#}", n + 1))?;
        }
        progress(done + 1, total, Some(n));
    }
    if total > 0 && failed == total {
        return Err(first_error.unwrap_or_default());
    }
    Ok(format!("{total} pages, {boxes} text boxes, {failed} page(s) failed"))
}

/// Now, as "2026-12-11 16:08:36Z" (UTC).
fn timestamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days since 1970 to a date (Howard Hinnant's civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year}-{month:02}-{day:02} {:02}:{:02}:{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
}
