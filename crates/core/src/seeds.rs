//! Seeders per title: the dot on each poster, and sorting by Seeds.
//!
//! Only stream add-ons know seeders, and only per title, so Kotoba asks them
//! about the titles a list shows, a few at a time, in the background. A list
//! (one catalog, sort and filters, as loaded) is a "run": scrolling adds
//! titles to it; a new list starts a new run. Nothing is kept beyond the
//! run: the next list asks again, so counts are always current. A title's
//! count is its best-seeded release with Japanese audio (what the player
//! lists): for a series, for one episode in the middle of its first season
//! (see [`sample_episode`]; season and complete packs show up there too).
//! One request per title and add-on: more (say, one per season) soon has
//! add-ons refusing. A title with a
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
/// Titles each add-on is asked about at the start of a run, all add-ons at
/// once, to learn which give seeders (or direct links). After that a title
/// asks one add-on at a time (see [`Seeds::plan`]): add-ons limit how often
/// they're asked (some to a hundred requests, then one a minute, for a
/// whole household), and playing needs those requests more than the dots.
const LEARN: u32 = 3;
/// Seeders requests per add-on: up to this many at once (a screenful of
/// posters, or a Seeds sort's titles), then [`PACE`] apart, so scrolling
/// through long lists doesn't fire bursts at an add-on. Playing doesn't go
/// through this: it isn't slowed down by it.
const BURST: f64 = 20.0;
const PACE: Duration = Duration::from_secs(1);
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
    /// A series' episode to check, (season, episode) (see
    /// [`sample_episode`]); none: its first episode.
    pub episode: Option<(u32, u32)>,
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

/// How an add-on's answers went in a run.
#[derive(Debug, Default, Clone, Copy)]
struct Record {
    /// Titles it was asked about at the start (see [`LEARN`]).
    learning: u32,
    /// Answers (even empty or too slow ones, not failures).
    answers: u32,
    /// Answers with something to rank by (seeders or a direct link).
    useful: u32,
    /// Answers with seeders.
    seeded: u32,
    /// Answers with a working direct link.
    direct: u32,
}

/// One list's checks.
#[derive(Default)]
struct Run {
    id: u64,
    ranks: HashMap<String, Rank>,
    /// Titles asked about (checked or waiting).
    queued: std::collections::HashSet<String>,
    /// Per add-on (base URL): how its answers went.
    records: HashMap<String, Record>,
    progress: Progress,
}

#[derive(Default)]
pub struct Seeds {
    run: RwLock<Run>,
    /// Per add-on (base URL): requests it can take now (see [`BURST`]), as
    /// of when. Below zero: requests waiting for their turn.
    turns: std::sync::Mutex<HashMap<String, (f64, tokio::time::Instant)>>,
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
        for Title { ty, id, names, episode } in titles {
            let (this, addons) = (self.clone(), addons.clone());
            tasks.spawn(async move {
                if this.run.read().await.id != run {
                    return; // a newer run started: stop asking for this one
                }
                let rank = this.rank(run, &addons, &ty, &id, &names, episode).await;
                let mut current = this.run.write().await;
                if current.id != run {
                    return;
                }
                match rank {
                    Some(rank) => {
                        current.ranks.insert(id, rank);
                    }
                    // No add-on could answer (paused, offline, too slow): not
                    // "nothing found". Left unranked, and asked again the next
                    // time the list checks in.
                    None => {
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

    /// A title's sources, fetched anyway (its page opened): its dot for the
    /// current list, when that hasn't asked about it, so it needn't ask.
    /// `id` is the poster's (a show's, not an episode's); `streams` already
    /// without dead links and other shows' releases.
    pub async fn offer(&self, id: &str, streams: &[crate::addons::StreamResult]) {
        let mut current = self.run.write().await;
        if current.id == 0 || !current.queued.insert(id.to_string()) {
            return;
        }
        current.ranks.insert(id.to_string(), rank_of(streams));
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

    /// Wait for `addon`'s turn (see [`BURST`]). False when `run` was replaced
    /// meanwhile: the request isn't made (and its turn goes back).
    async fn turn(&self, run: u64, addon: &str) -> bool {
        let wait = {
            let mut turns = self.turns.lock().unwrap();
            let now = tokio::time::Instant::now();
            let (left, at) = turns.entry(addon.to_string()).or_insert((BURST, now));
            *left = (*left + now.duration_since(*at).as_secs_f64() / PACE.as_secs_f64()).min(BURST) - 1.0;
            *at = now;
            if *left >= 0.0 { Duration::ZERO } else { PACE.mul_f64(-*left) }
        };
        if wait.is_zero() {
            return true;
        }
        tokio::time::sleep(wait).await;
        if self.run.read().await.id == run {
            return true;
        }
        if let Some((left, _)) = self.turns.lock().unwrap().get_mut(addon) {
            *left += 1.0;
        }
        false
    }

    /// Which add-ons to ask about a title, of those worth asking (not those
    /// that keep answering with nothing to rank by): `together` at once (any
    /// still being learned about, see [`LEARN`], and those with direct links,
    /// so those keep ranking first), then `one_by_one`: the rest, the one
    /// with seeders most often first, each asked only when those before it
    /// answered without seeders. The torrent add-ons mostly list the same
    /// torrents: one answer with seeders is enough for a dot. One that
    /// refuses (rate limits) or is too slow doesn't pass the title on: the
    /// next ones' requests are worth more for playing than for a dot (the
    /// title just shows none until asked again).
    async fn plan(&self, run: u64, addons: &[InstalledAddon]) -> (Vec<InstalledAddon>, Vec<InstalledAddon>) {
        let mut current = self.run.write().await;
        if current.id != run {
            return Default::default();
        }
        let mut together = Vec::new();
        let mut one_by_one = Vec::new();
        for addon in addons {
            let record = current.records.entry(addon.base_url.clone()).or_default();
            if record.answers >= NO_SEEDS_AFTER && record.useful == 0 {
                continue;
            }
            if record.learning < LEARN {
                record.learning += 1;
                together.push(addon.clone());
            } else if record.direct > 0 {
                together.push(addon.clone());
            } else {
                one_by_one.push((record.seeded, addon.clone()));
            }
        }
        // Stable: ties keep the installed order.
        one_by_one.sort_by_key(|(seeded, _)| std::cmp::Reverse(*seeded));
        (together, one_by_one.into_iter().map(|(_, addon)| addon).collect())
    }

    /// The best-seeded Japanese-audio torrent the add-ons asked (see
    /// [`Self::plan`]) have for the title (for a series, `episode`, else its
    /// first), and whether one has a working direct link. `None` when no
    /// add-on answered at all.
    async fn rank(
        &self,
        run: u64,
        addons: &[InstalledAddon],
        ty: &str,
        id: &str,
        names: &[String],
        episode: Option<(u32, u32)>,
    ) -> Option<Rank> {
        use futures_util::StreamExt;
        // No IMDb/Kitsu id: no add-on knows it; only extra sources, by name.
        if !id.starts_with("tt") && !id.starts_with("kitsu:") {
            return self.rank_by_name(run, id, names).await;
        }
        // Episode ids: `tt…:season:episode`; anime (Kitsu) `kitsu:…:episode`,
        // or the bare id for an anime film.
        let stream_ids: Vec<String> = match ty {
            "series" => {
                let (season, number) = episode.unwrap_or((1, 1));
                vec![format!("{id}:{season}:{number}")]
            }
            "anime" => vec![format!("{id}:1"), id.to_string()],
            _ => vec![id.to_string()],
        };
        let ask = |addon: InstalledAddon| {
            let stream_ids = stream_ids.clone();
            async move {
                // The next id only when the one before found nothing.
                let mut last = None;
                for stream_id in &stream_ids {
                    if !self.turn(run, &addon.base_url).await {
                        return (addon.base_url.clone(), Answer::Failed);
                    }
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
        // Answers as they come: the title shows as soon as one has seeders
        // or a working direct link; a slow or blocked add-on can't hold the
        // others back (the next one is asked instead). "Nothing found" needs
        // an actual answer saying so: a failure or a timeout is no answer
        // (the title is then asked again later).
        let (together, one_by_one) = self.plan(run, addons).await;
        let mut one_by_one = one_by_one.into_iter();
        let mut answers: futures_util::stream::FuturesUnordered<_> = together.into_iter().map(ask).collect();
        // The one-by-one add-on being asked, if any.
        let mut asking: Option<String> = None;
        if let Some(addon) = one_by_one.next() {
            asking = Some(addon.base_url.clone());
            answers.push(ask(addon));
        }
        let mut rank: Option<Rank> = None;
        while let Some((addon, answer)) = answers.next().await {
            if asking.as_deref() == Some(addon.as_str()) {
                asking = None;
                // "Nothing" passes it on; a refusal or no answer doesn't.
                let nothing = matches!(&answer, Answer::Got((_, found)) if found.seeds == 0);
                if nothing {
                    if let Some(next) = one_by_one.next() {
                        asking = Some(next.base_url.clone());
                        answers.push(ask(next));
                    }
                }
            }
            {
                let mut current = self.run.write().await;
                if current.id == run {
                    // Too slow counts against an add-on (like an answer with
                    // nothing to rank by); a failure doesn't.
                    let record = current.records.entry(addon).or_default();
                    match &answer {
                        Answer::Got((useful, found)) => {
                            record.answers += 1;
                            record.useful += u32::from(*useful);
                            record.seeded += u32::from(found.seeds > 0);
                            record.direct += u32::from(found.direct);
                        }
                        Answer::TooSlow => record.answers += 1,
                        Answer::Failed => {}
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

    /// A title no add-on knows (no IMDb/Kitsu id): its best-seeded release
    /// among the build's extra sources (see [`crate::extra`]), one quick
    /// search each, paced like the add-ons' requests. `None` when none
    /// answered.
    async fn rank_by_name(&self, run: u64, id: &str, names: &[String]) -> Option<Rank> {
        if names.is_empty() {
            return Some(Rank::default()); // nothing to search by
        }
        let mut rank: Option<Rank> = None;
        for source in crate::extra::sources() {
            if !self.turn(run, &format!("{}{}", crate::extra::ADDON_PREFIX, source.id())).await {
                return None;
            }
            let query = crate::extra::Query { names: names.to_vec(), wanted: None, aired: None, quick: true };
            let Ok(Ok(streams)) = tokio::time::timeout(ADDON_TIMEOUT, source.streams(query)).await else { continue };
            let found = rank_of(&streams);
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


/// The episode a series' seeders are checked on, (season, episode): the
/// middle of its first season (of the episodes aired so far, while that's
/// still airing). The middle shows what a typical episode has (first
/// episodes are often the most downloaded), and add-ons list the season and
/// complete packs holding it too. `seasons`: (number, episode count);
/// `last_aired`: (season, episode). None when unknown or nothing aired.
pub fn sample_episode(seasons: &[(u32, u32)], last_aired: Option<(u32, u32)>) -> Option<(u32, u32)> {
    let (last_season, last_episode) = last_aired?;
    let aired = match last_season {
        0 => return None,
        1 => last_episode,
        _ => seasons.iter().find(|(season, _)| *season == 1)?.1,
    };
    (aired > 0).then(|| (1, aired.div_ceil(2)))
}

/// What a title's streams give to rank by: a direct link, and the
/// best-seeded torrent, Japanese-audio ones only (dead links and other
/// shows' releases already left out).
fn rank_of(streams: &[crate::addons::StreamResult]) -> Rank {
    let japanese = || streams.iter().filter(|s| s.audio != Audio::Other);
    Rank {
        direct: japanese().any(|s| s.kind == StreamKind::Url),
        seeds: japanese().filter(|s| s.kind == StreamKind::Torrent).filter_map(|s| s.seeders).max().unwrap_or(0),
    }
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
        seeds.check(1, vec![Title { ty: "movie".into(), id: "tt1".into(), names: Vec::new(), ..Default::default() }], vec![fast, refusing]).await;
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
        seeds.check(1, vec![Title { ty: "anime".into(), id: "kitsu:1".into(), names: Vec::new(), ..Default::default() }], vec![empty, slow]).await;
        seeds.wait(1, Duration::from_secs(10)).await;
        assert_eq!(seeds.ranks(1).await.get("kitsu:1"), Some(&Rank { direct: false, seeds: 422 }));
    }

    /// Another show's releases filed under this one don't count.
    #[tokio::test]
    async fn other_shows_releases_do_not_count() {
        let addon = fake_addon(Some(18)).await; // its release is "Show 1080p"
        let seeds = Seeds::new();
        let names = vec!["水曜日のダウンタウン".to_string(), "Wednesday's Downtown".to_string()];
        seeds.check(1, vec![Title { ty: "series".into(), id: "tt3".into(), names, ..Default::default() }], vec![addon.clone()]).await;
        seeds.wait(1, Duration::from_secs(10)).await;
        assert_eq!(seeds.ranks(1).await.get("tt3"), Some(&Rank { direct: false, seeds: 0 }));
        // The same answer for a show it does name: counted.
        seeds.check(2, vec![Title { ty: "series".into(), id: "tt4".into(), names: vec!["Show".into()], ..Default::default() }], vec![addon]).await;
        seeds.wait(2, Duration::from_secs(10)).await;
        assert_eq!(seeds.ranks(2).await.get("tt4"), Some(&Rank { direct: false, seeds: 18 }));
    }

    #[test]
    fn a_series_is_checked_in_the_middle_of_its_first_season() {
        let seasons = [(0, 5), (1, 12), (2, 13)];
        assert_eq!(sample_episode(&seasons, Some((2, 4))), Some((1, 6)));
        assert_eq!(sample_episode(&[(1, 13)], Some((2, 1))), Some((1, 7)));
        // First season still airing (4 of 12 out): the middle of those.
        assert_eq!(sample_episode(&[(1, 12)], Some((1, 4))), Some((1, 2)));
        assert_eq!(sample_episode(&[(1, 8)], Some((1, 1))), Some((1, 1)));
        // Unknown, nothing aired, or only specials: none (episode 1 then).
        assert_eq!(sample_episode(&seasons, None), None);
        assert_eq!(sample_episode(&[(0, 3)], Some((0, 3))), None);
    }

    /// A series is asked about its sample episode.
    #[tokio::test]
    async fn a_series_is_asked_about_its_sample_episode() {
        use axum::response::IntoResponse;
        use axum::routing::get;
        let manifest = serde_json::json!({
            "id": "test.episode", "version": "1.0.0", "name": "Test",
            "resources": ["stream"], "types": ["series"], "catalogs": []
        });
        // Only episode 6 of season 1 has a release.
        let app = axum::Router::new()
            .route("/manifest.json", get(move || async move { axum::Json(manifest) }))
            .fallback(|uri: axum::http::Uri| async move {
                let streams = if uri.path().replace("%3A", ":") == "/stream/series/tt7:1:6.json" {
                    vec![serde_json::json!({ "infoHash": "0123456789abcdef0123456789abcdef01234567", "title": "Show 1080p\n👤 90 💾 1 GB" })]
                } else {
                    Vec::new()
                };
                axum::Json(serde_json::json!({ "streams": streams })).into_response()
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let addon = crate::addons::install(&format!("{base}/manifest.json")).await.unwrap();
        let seeds = Seeds::new();
        let title = Title { ty: "series".into(), id: "tt7".into(), episode: Some((1, 6)), ..Default::default() };
        seeds.check(1, vec![title], vec![addon]).await;
        seeds.wait(1, Duration::from_secs(10)).await;
        assert_eq!(seeds.ranks(1).await.get("tt7"), Some(&Rank { direct: false, seeds: 90 }));
    }

    /// A fake add-on counting the stream requests it gets; its streams have
    /// `seeders` (none: no streams).
    async fn counting_addon(seeders: Option<u32>) -> (InstalledAddon, Arc<std::sync::atomic::AtomicUsize>) {
        use axum::response::IntoResponse;
        use axum::routing::get;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = asked.clone();
        let manifest = serde_json::json!({
            "id": "test.counting", "version": "1.0.0", "name": "Test",
            "resources": ["stream"], "types": ["movie"], "catalogs": []
        });
        let app = axum::Router::new().route("/manifest.json", get(move || async move { axum::Json(manifest) })).fallback(
            move || {
                let counter = counter.clone();
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    let streams = seeders.map_or(Vec::new(), |n| {
                        vec![serde_json::json!({ "infoHash": "0123456789abcdef0123456789abcdef01234567", "title": format!("Show 1080p\n👤 {n} 💾 1 GB") })]
                    });
                    axum::Json(serde_json::json!({ "streams": streams })).into_response()
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (crate::addons::install(&format!("{base}/manifest.json")).await.unwrap(), asked)
    }

    /// After the first few titles, a title asks one add-on at a time: the
    /// next only when the ones before had no seeders.
    #[tokio::test]
    async fn one_addon_with_seeders_is_enough() {
        use std::sync::atomic::Ordering;
        let (first, first_asked) = counting_addon(Some(50)).await;
        let (second, second_asked) = counting_addon(Some(80)).await;
        let seeds = Seeds::new();
        let titles: Vec<Title> =
            (1..=8).map(|n| Title { ty: "movie".into(), id: format!("tt{n}"), ..Default::default() }).collect();
        seeds.check(1, titles, vec![first, second]).await;
        seeds.wait(1, Duration::from_secs(10)).await;
        assert_eq!(first_asked.load(Ordering::SeqCst), 8);
        assert_eq!(second_asked.load(Ordering::SeqCst), LEARN as usize);
        assert_eq!(seeds.ranks(1).await.len(), 8);

        // The first has nothing: the second is asked too.
        let (empty, empty_asked) = counting_addon(None).await;
        let (seeded, seeded_asked) = counting_addon(Some(9)).await;
        let titles: Vec<Title> =
            (1..=4).map(|n| Title { ty: "movie".into(), id: format!("tt{n}"), ..Default::default() }).collect();
        seeds.check(2, titles, vec![empty, seeded]).await;
        seeds.wait(2, Duration::from_secs(10)).await;
        assert_eq!((empty_asked.load(Ordering::SeqCst), seeded_asked.load(Ordering::SeqCst)), (4, 4));
        assert_eq!(seeds.ranks(2).await.get("tt4"), Some(&Rank { direct: false, seeds: 9 }));
    }

    /// An add-on that refuses (rate limits) doesn't pass titles on to the
    /// next one: their requests are kept for playing.
    #[tokio::test]
    async fn a_refusal_does_not_spend_the_next_addons_requests() {
        use std::sync::atomic::Ordering;
        let refusing = fake_addon(None).await; // "too many requests"
        let (seeded, seeded_asked) = counting_addon(Some(30)).await;
        let seeds = Seeds::new();
        let titles: Vec<Title> =
            (1..=6).map(|n| Title { ty: "movie".into(), id: format!("tt{n}"), ..Default::default() }).collect();
        seeds.check(1, titles, vec![refusing, seeded]).await;
        seeds.wait(1, Duration::from_secs(30)).await;
        // Only the first few, asked of every add-on to learn about them.
        assert_eq!(seeded_asked.load(Ordering::SeqCst), LEARN as usize);
        assert_eq!(seeds.ranks(1).await.len(), LEARN as usize);
    }

    /// Past a burst, an add-on's seeders requests are spaced out.
    #[tokio::test]
    async fn requests_past_a_burst_wait_their_turn() {
        let seeds = Seeds::default();
        for _ in 0..BURST as usize {
            assert!(seeds.turn(0, "a").await);
        }
        let started = tokio::time::Instant::now();
        assert!(seeds.turn(0, "a").await);
        let waited = started.elapsed();
        assert!(waited >= PACE.mul_f64(0.9) && waited < PACE * 2, "waited {waited:?}");
        // Another add-on has its own turns.
        let started = tokio::time::Instant::now();
        assert!(seeds.turn(0, "b").await);
        assert!(started.elapsed() < Duration::from_millis(50));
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
        seeds.check(1, vec![Title { ty: "movie".into(), id: "tt9".into(), names: Vec::new(), ..Default::default() }], vec![refusing]).await;
        seeds.wait(1, Duration::from_secs(15)).await;
        assert_eq!(seeds.ranks(1).await.get("tt9"), None);
    }

    /// A new run forgets the previous one; the same run id changes nothing.
    #[tokio::test]
    async fn each_run_starts_fresh() {
        let seeds = Seeds::new();
        seeds.run.write().await.ranks.insert("tt1".into(), Rank { direct: false, seeds: 9 });
        assert_eq!(seeds.ranks(0).await.len(), 1);
        seeds.check(1, vec![Title { ty: "series".into(), id: "tt2".into(), names: Vec::new(), ..Default::default() }], Vec::new()).await;
        assert!(seeds.ranks(0).await.is_empty(), "old run's results dropped");
        assert!(seeds.ranks(1).await.is_empty());
        assert!(!seeds.progress().await.running, "no stream add-ons: nothing to check");
    }
}
