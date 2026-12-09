//! Seeders per title: the dot on each poster, and sorting by Seeds.
//!
//! Only stream add-ons know seeders, and only per title, so Kotoba asks them
//! about the titles a list shows, a few at a time, in the background. A list
//! (one catalog, sort and filters, as loaded) is a "run": scrolling adds
//! titles to it; a new list starts a new run. Nothing is kept beyond the
//! run: the next list asks again, so counts are always current. A series counts by
//! its first episode. A title's count is the best-seeded release with
//! Japanese audio, which is what the player lists, and a title with a
//! working direct link (no torrent needed) ranks above every seeded one.
//! Add-ons that give neither seeders nor direct links are left out of the
//! rest of the run after a few answers.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::RwLock;

use crate::addons::{self, InstalledAddon, ResourceKind, StreamKind};
use crate::release::Audio;

/// Answers (empty or too slow ones too, not failures) with neither a seeder
/// count nor a direct link before an add-on is left out: it only slows
/// checking down.
const NO_SEEDS_AFTER: u32 = 5;
/// Give up on one title's answer after this.
const TIMEOUT: Duration = Duration::from_secs(25);
/// Give up on one add-on's answer after this. It includes waiting for a
/// turn (each add-on takes a few requests at a time), so not short: a
/// title shows as soon as any add-on reports seeders anyway.
const ADDON_TIMEOUT: Duration = Duration::from_secs(20);

/// A title to check: its type and id, and its names in any language (to
/// ignore releases of other shows an add-on filed under it; empty: no
/// filtering).
#[derive(Debug, Clone, Default)]
pub struct Title {
    pub ty: String,
    pub id: String,
    pub names: Vec<String>,
}

/// What a title is ranked by in the Seeds sort (and its dot shows).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Rank {
    pub direct: bool,
    pub seeds: u32,
}

/// How far the current run has got.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Progress {
    pub running: bool,
    pub done: usize,
    pub total: usize,
}

/// One list's checks.
#[derive(Default)]
struct Run {
    id: u64,
    ranks: HashMap<String, Rank>,
    /// Titles asked about (checked or waiting).
    queued: std::collections::HashSet<String>,
    /// Per add-on: answers (even empty or too slow ones), and how many gave
    /// something to rank by (seeders or a direct link).
    useful_answers: HashMap<String, (u32, u32)>,
    progress: Progress,
}

#[derive(Default)]
pub struct Seeds {
    run: RwLock<Run>,
}

fn stream_addons(installed: &[InstalledAddon]) -> Vec<InstalledAddon> {
    installed.iter().filter(|a| a.manifest.provides(ResourceKind::Stream)).cloned().collect()
}

impl Seeds {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Check `titles` (type, id) as part of `run`: a new run id drops the
    /// previous run (its results and any checks still going); the same id
    /// adds the titles not asked about yet (the next page of the list), and
    /// changes nothing for the rest (the page refreshing). True when this
    /// started a new run.
    pub async fn check(self: &Arc<Self>, run: u64, titles: Vec<Title>, installed: Vec<InstalledAddon>) -> bool {
        let addons = stream_addons(&installed);
        let (fresh, new) = {
            let mut current = self.run.write().await;
            let fresh = current.id != run;
            if fresh {
                *current = Run { id: run, ..Default::default() };
            }
            if addons.is_empty() {
                return fresh;
            }
            let new: Vec<Title> = titles.into_iter().filter(|t| current.queued.insert(t.id.clone())).collect();
            if new.is_empty() {
                return fresh;
            }
            current.progress.running = true;
            current.progress.total += new.len();
            (fresh, new)
        };
        let this = self.clone();
        tokio::spawn(async move { this.drain(run, new, addons).await });
        fresh
    }

    /// Wait until `run`'s checks are done, at most `limit`.
    pub async fn wait(&self, run: u64, limit: Duration) {
        let until = tokio::time::Instant::now() + limit;
        while tokio::time::Instant::now() < until {
            {
                let current = self.run.read().await;
                if current.id != run || !current.progress.running {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Check every title at once: each add-on's own limit (a few requests at
    /// a time, see `addons`) keeps this gentle, and a slow add-on only holds
    /// up its own requests, not other add-ons'.
    async fn drain(self: Arc<Self>, run: u64, titles: Vec<Title>, addons: Vec<InstalledAddon>) {
        let addons = Arc::new(addons);
        let mut tasks = tokio::task::JoinSet::new();
        for Title { ty, id, names } in titles {
            let (this, addons) = (self.clone(), addons.clone());
            tasks.spawn(async move {
                if this.run.read().await.id != run {
                    return; // a newer run started: stop asking for this one
                }
                let asked = this.asked(run, &addons).await;
                let rank = tokio::time::timeout(TIMEOUT, this.rank(run, &asked, &ty, &id, &names)).await;
                let mut current = this.run.write().await;
                if current.id != run {
                    return;
                }
                match rank {
                    Ok(Some(rank)) => {
                        current.ranks.insert(id, rank);
                    }
                    // No add-on could answer (paused, offline, too slow): not
                    // "nothing found". Left unranked, and asked again the next
                    // time the list checks in.
                    _ => {
                        current.queued.remove(&id);
                    }
                }
                current.progress.done += 1;
                // Every batch of the run done (scrolling may have added more).
                if current.progress.done >= current.progress.total {
                    current.progress.running = false;
                }
            });
        }
        while tasks.join_next().await.is_some() {}
    }

    /// Which of `ids` `run` hasn't been asked about yet (all, for a new run).
    pub async fn not_asked(&self, run: u64, ids: &[String]) -> Vec<String> {
        let current = self.run.read().await;
        ids.iter().filter(|id| current.id != run || !current.queued.contains(*id)).cloned().collect()
    }

    /// Ranks found so far by `run` (empty for any other run).
    pub async fn ranks(&self, run: u64) -> HashMap<String, Rank> {
        let current = self.run.read().await;
        if current.id == run { current.ranks.clone() } else { HashMap::new() }
    }

    pub async fn progress(&self) -> Progress {
        self.run.read().await.progress.clone()
    }

    /// The add-ons worth asking: not those that keep answering with nothing
    /// to rank by.
    async fn asked(&self, run: u64, addons: &[InstalledAddon]) -> Vec<InstalledAddon> {
        let current = self.run.read().await;
        if current.id != run {
            return Vec::new();
        }
        addons
            .iter()
            .filter(|a| {
                current.useful_answers.get(&a.base_url).is_none_or(|(all, useful)| *all < NO_SEEDS_AFTER || *useful > 0)
            })
            .cloned()
            .collect()
    }

    /// The best-seeded Japanese-audio torrent any add-on has for the title
    /// (its first episode for a series), and whether one has a working
    /// direct link. `None` when no add-on answered at all.
    async fn rank(&self, run: u64, addons: &[InstalledAddon], ty: &str, id: &str, names: &[String]) -> Option<Rank> {
        use futures_util::StreamExt;
        // Episode ids: `tt…:season:episode`; anime (Kitsu) `kitsu:…:episode`,
        // or the bare id for an anime film.
        let stream_ids: Vec<String> = match ty {
            "series" => vec![format!("{id}:1:1")],
            "anime" => vec![format!("{id}:1"), id.to_string()],
            _ => vec![id.to_string()],
        };
        let ask = |addon: &InstalledAddon| {
            let stream_ids = stream_ids.clone();
            let addon = addon.clone();
            async move {
                // The next id only when the one before found nothing.
                let mut last = None;
                for stream_id in &stream_ids {
                    last = tokio::time::timeout(ADDON_TIMEOUT, addons::fetch_streams(&addon, ty, stream_id)).await.ok();
                    if !matches!(&last, Some(Ok(found)) if found.is_empty()) {
                        break;
                    }
                }
                let answer = match last {
                    Some(Ok(streams)) => {
                        // Releases of other shows the add-on filed under this one.
                        let streams: Vec<_> = streams.into_iter().filter(|s| release_names_show(s, names)).collect();
                        Answer::Got(what_it_has(&streams).await)
                    }
                    Some(Err(_)) => Answer::Failed,
                    None => Answer::TooSlow,
                };
                (addon.base_url.clone(), answer)
            }
        };
        // Answers as they come, from whichever add-ons are installed: the
        // title shows as soon as one has seeders or a working direct link; a
        // slow or blocked add-on can't hold the others back. "Nothing found"
        // needs an actual answer saying so: a failure or a timeout is no
        // answer (the title is then asked again later).
        let mut answers: futures_util::stream::FuturesUnordered<_> = addons.iter().map(ask).collect();
        let mut rank: Option<Rank> = None;
        while let Some((addon, answer)) = answers.next().await {
            {
                let mut current = self.run.write().await;
                if current.id == run {
                    // Too slow counts against an add-on (like an answer with
                    // nothing to rank by); a failure doesn't.
                    let useful = match &answer {
                        Answer::Got((useful, _)) => Some(*useful),
                        Answer::TooSlow => Some(false),
                        Answer::Failed => None,
                    };
                    if let Some(useful) = useful {
                        let tally = current.useful_answers.entry(addon).or_default();
                        tally.0 += 1;
                        tally.1 += u32::from(useful);
                    }
                }
            }
            let Answer::Got((_, found)) = answer else { continue };
            let so_far = rank.unwrap_or_default();
            let merged = Rank { seeds: so_far.seeds.max(found.seeds), direct: so_far.direct || found.direct };
            rank = Some(merged);
            if merged.seeds > 0 || merged.direct {
                self.show(run, id, merged).await;
            }
        }
        rank
    }

    /// A title's dot so far (the list reads it while checks go on).
    async fn show(&self, run: u64, id: &str, rank: Rank) {
        let mut current = self.run.write().await;
        if current.id == run {
            current.ranks.insert(id.to_string(), rank);
        }
    }

}

/// Does this stream's release name (its file name, else its title lines)
/// name the show? See [`crate::episodes::names_the_show`].
/// A stream without any release name (only the add-on's name, a quality
/// and stats) can't be judged: it's kept.
pub fn release_names_show(stream: &crate::addons::StreamResult, names: &[String]) -> bool {
    // The text that can name a release: the file name, and the stream's
    // lines after the add-on's own `name` (its first lines, when it has
    // one), without stat lines ("👤 4 💾 2 GB …", flags) or a bare quality
    // ("1080p", "4k").
    let name_lines = stream.name.as_deref().map_or(0, |name| name.lines().count());
    let named_lines: Vec<&str> = stream
        .title
        .lines()
        .skip(name_lines)
        .map(str::trim)
        .filter(|line| line.chars().next().is_some_and(char::is_alphanumeric) || line.starts_with('['))
        .filter(|line| !is_quality(line))
        .collect();
    if stream.filename.is_none() && named_lines.is_empty() {
        return true;
    }
    let release = format!("{}\n{}", stream.filename.as_deref().unwrap_or(""), named_lines.join("\n"));
    crate::episodes::names_the_show(&release, names)
}

/// "1080p", "4k", "720p HDR": a quality, not a name.
fn is_quality(line: &str) -> bool {
    line.split_whitespace().all(|word| {
        let w = word.to_lowercase();
        w.ends_with('p') && w[..w.len() - 1].chars().all(|c| c.is_ascii_digit())
            || matches!(w.as_str(), "4k" | "8k" | "hdr" | "sdr" | "dv" | "uhd" | "hd" | "sd" | "cam" | "scr" | "unknown")
    })
}

/// One add-on's answer about a title.
enum Answer {
    /// It answered: useful at all (seeders or a direct link), and what for.
    Got((bool, Rank)),
    /// It failed or is paused: says nothing about the title.
    Failed,
    /// No answer in time: says nothing either (but counts against it).
    TooSlow,
}

/// What one add-on's answer gives to rank by: whether it was useful at all
/// (seeders or a direct link), its best-seeded Japanese-audio torrent, and
/// whether one of its direct links actually plays (some are dead or locked
/// to another site).
async fn what_it_has(streams: &[crate::addons::StreamResult]) -> (bool, Rank) {
    let japanese = || streams.iter().filter(|s| s.audio != Audio::Other);
    let links: Vec<&str> = japanese().filter(|s| s.kind == StreamKind::Url).filter_map(|s| s.url.as_deref()).take(3).collect();
    let mut direct = false;
    for link in links {
        if addons::link_works(link).await == Some(true) {
            direct = true;
            break;
        }
    }
    let seeded = streams.iter().any(|s| s.seeders.is_some());
    let seeds = japanese().filter(|s| s.kind == StreamKind::Torrent).filter_map(|s| s.seeders).max().unwrap_or(0);
    (seeded || direct, Rank { direct, seeds })
}


/// Order titles for the Seeds sort: those with a direct link first (by
/// seeds among them), then by seeds, most first; titles not checked yet
/// keep their order after them, and titles with nothing go last.
pub fn sort_by_seeds<T>(items: &mut [T], ranks: &HashMap<String, Rank>, id: impl Fn(&T) -> &str) {
    items.sort_by_key(|item| match ranks.get(id(item)) {
        Some(rank) if rank.direct => (0, u32::MAX - rank.seeds),
        Some(rank) if rank.seeds > 0 => (1, u32::MAX - rank.seeds),
        Some(_) => (3, 0),
        None => (2, 0),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_links_then_most_seeded_then_unchecked_then_none() {
        let rank = |direct, seeds| Rank { direct, seeds };
        let ranks: HashMap<String, Rank> = [
            ("a".into(), rank(false, 5)),
            ("b".into(), rank(false, 0)),
            ("c".into(), rank(false, 120)),
            ("d".into(), rank(true, 0)),
            ("e".into(), rank(true, 3)),
        ]
        .into_iter()
        .collect();
        let mut items = vec!["a", "b", "x", "c", "d", "y", "e"];
        sort_by_seeds(&mut items, &ranks, |s| s);
        assert_eq!(items, vec!["e", "d", "c", "a", "x", "y", "b"]);
    }

    /// A fake stream add-on on this machine: its manifest, and for streams
    /// either an answer with `seeders` or "too many requests".
    async fn fake_addon(seeders: Option<u32>) -> InstalledAddon {
        fake_addon_after(seeders, Duration::ZERO, false).await
    }

    /// Same, answering after `delay`; `empty`: answers with no streams.
    async fn fake_addon_after(seeders: Option<u32>, delay: Duration, empty: bool) -> InstalledAddon {
        use axum::routing::get;
        let manifest = serde_json::json!({
            "id": "test.addon", "version": "1.0.0", "name": "Test",
            "resources": ["stream"], "types": ["movie", "series"], "catalogs": []
        });
        let app = axum::Router::new()
            .route("/manifest.json", get(move || async move { axum::Json(manifest) }))
            .fallback(move || async move {
                tokio::time::sleep(delay).await;
                if empty {
                    return axum::Json(serde_json::json!({ "streams": [] })).into_response();
                }
                match seeders {
                    Some(n) => axum::Json(serde_json::json!({ "streams": [
                        { "infoHash": "0123456789abcdef0123456789abcdef01234567", "title": format!("Show 1080p\n👤 {n} 💾 1 GB") }
                    ]}))
                    .into_response(),
                    None => (axum::http::StatusCode::TOO_MANY_REQUESTS, "slow down").into_response(),
                }
            });
        use axum::response::IntoResponse;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        crate::addons::install(&format!("{base}/manifest.json")).await.unwrap()
    }

    /// Whatever the add-ons are: one that answers shows the dot at once,
    /// one that keeps refusing doesn't hold it back.
    #[tokio::test]
    async fn a_refusing_addon_does_not_hold_up_the_others() {
        let fast = fake_addon(Some(42)).await;
        let refusing = fake_addon(None).await;
        let seeds = Seeds::new();
        let started = std::time::Instant::now();
        seeds.check(1, vec![Title { ty: "movie".into(), id: "tt1".into(), names: Vec::new() }], vec![fast, refusing]).await;
        loop {
            if seeds.ranks(1).await.contains_key("tt1") || started.elapsed() > Duration::from_secs(10) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(seeds.ranks(1).await.get("tt1"), Some(&Rank { direct: false, seeds: 42 }));
        assert!(started.elapsed() < Duration::from_secs(1), "waited {:?}", started.elapsed());
    }

    /// "No sources" needs every add-on to have answered: a fast "nothing"
    /// mustn't win over seeders that come a moment later.
    #[tokio::test]
    async fn a_fast_nothing_does_not_hide_later_seeders() {
        let empty = fake_addon_after(None, Duration::ZERO, true).await;
        let slow = fake_addon_after(Some(422), Duration::from_millis(800), false).await;
        let seeds = Seeds::new();
        seeds.check(1, vec![Title { ty: "anime".into(), id: "kitsu:1".into(), names: Vec::new() }], vec![empty, slow]).await;
        seeds.wait(1, Duration::from_secs(10)).await;
        assert_eq!(seeds.ranks(1).await.get("kitsu:1"), Some(&Rank { direct: false, seeds: 422 }));
    }

    /// Another show's releases filed under this one don't count.
    #[tokio::test]
    async fn other_shows_releases_do_not_count() {
        let addon = fake_addon(Some(18)).await; // its release is "Show 1080p"
        let seeds = Seeds::new();
        let names = vec!["水曜日のダウンタウン".to_string(), "Wednesday's Downtown".to_string()];
        seeds.check(1, vec![Title { ty: "series".into(), id: "tt3".into(), names }], vec![addon.clone()]).await;
        seeds.wait(1, Duration::from_secs(10)).await;
        assert_eq!(seeds.ranks(1).await.get("tt3"), Some(&Rank { direct: false, seeds: 0 }));
        // The same answer for a show it does name: counted.
        seeds.check(2, vec![Title { ty: "series".into(), id: "tt4".into(), names: vec!["Show".into()] }], vec![addon]).await;
        seeds.wait(2, Duration::from_secs(10)).await;
        assert_eq!(seeds.ranks(2).await.get("tt4"), Some(&Rank { direct: false, seeds: 18 }));
    }

    /// A stream with no release name at all can't be judged: kept.
    #[test]
    fn nameless_streams_are_kept() {
        let stream = |title: &str, filename: Option<&str>| crate::addons::StreamResult {
            addon_id: String::new(),
            addon_name: String::new(),
            kind: StreamKind::Torrent,
            title: title.into(),
            name: Some("Some add-on\n1080p".into()),
            info_hash: None,
            file_idx: None,
            url: None,
            magnet: None,
            filename: filename.map(str::to_string),
            video_size: None,
            audio: Audio::Japanese,
            languages: Default::default(),
            seeders: Some(4),
        };
        let names = vec!["Spirited Away".to_string()];
        assert!(release_names_show(&stream("Some add-on\n1080p\n👤 4 💾 2.27 GB ⚙️ Some source", None), &names));
        assert!(!release_names_show(&stream("Some add-on\n1080p\nWednesday S01E01 1080p\n👤 18", None), &names));
        assert!(release_names_show(&stream("Some add-on\n1080p\nSpirited.Away.2001.2160p\n👤 9", None), &names));
        assert!(!release_names_show(&stream("Some add-on\n1080p\n👤 4", Some("Mononoke - Episode 1.mp4")), &names));
    }

    /// No add-on could answer: no label at all (not "No sources").
    #[tokio::test]
    async fn no_answer_is_not_nothing_found() {
        let refusing = fake_addon(None).await;
        let seeds = Seeds::new();
        seeds.check(1, vec![Title { ty: "movie".into(), id: "tt9".into(), names: Vec::new() }], vec![refusing]).await;
        seeds.wait(1, Duration::from_secs(15)).await;
        assert_eq!(seeds.ranks(1).await.get("tt9"), None);
    }

    /// A new run forgets the previous one; the same run id changes nothing.
    #[tokio::test]
    async fn each_run_starts_fresh() {
        let seeds = Seeds::new();
        seeds.run.write().await.ranks.insert("tt1".into(), Rank { direct: false, seeds: 9 });
        assert_eq!(seeds.ranks(0).await.len(), 1);
        seeds.check(1, vec![Title { ty: "series".into(), id: "tt2".into(), names: Vec::new() }], Vec::new()).await;
        assert!(seeds.ranks(0).await.is_empty(), "old run's results dropped");
        assert!(seeds.ranks(1).await.is_empty());
        assert!(!seeds.progress().await.running, "no stream add-ons: nothing to check");
    }
}
