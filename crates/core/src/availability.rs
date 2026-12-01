//! "Has sources": how many streams each stream add-on offers per title.
//!
//! Counts are cached per add-on, so adding a stream add-on only checks that
//! add-on and removing one just drops its counts. The bounded built-in Japan
//! catalogs (~3,400 titles) are pre-checked in the background, gently; other
//! catalogs are checked as they're browsed.
//!
//! Series are checked by their first episode (stream add-ons index episodes),
//! so a count is a strong signal, not a per-episode guarantee.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock, Semaphore};

use crate::addons::{self, InstalledAddon, ResourceKind};

/// Re-check counts older than this (new releases appear, seeders vanish).
const TTL: u64 = 7 * 24 * 3600;
/// Be gentle with community add-ons you install yourself.
const BACKGROUND_CONCURRENCY: usize = 3;
const BROWSE_CONCURRENCY: usize = 6;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Entry {
    count: u32,
    at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    /// add-on base URL → title id → count.
    by_addon: HashMap<String, HashMap<String, Entry>>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Progress {
    pub running: bool,
    pub done: usize,
    pub total: usize,
}

pub struct Availability {
    path: PathBuf,
    store: RwLock<Store>,
    progress: RwLock<Progress>,
    background: Mutex<()>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn stream_addons(installed: &[InstalledAddon]) -> Vec<InstalledAddon> {
    installed.iter().filter(|a| a.manifest.provides(ResourceKind::Stream)).cloned().collect()
}

/// Ids stream add-ons can't know about (built-in TVmaze/Wikidata entries).
fn unindexable(id: &str) -> bool {
    id.starts_with("tvmaze:") || id.starts_with("wikidata:")
}

/// Stream add-ons answer episodes, not shows: S1E1 for series.
fn query_id(ty: &str, id: &str) -> String {
    match ty {
        "movie" => id.to_string(),
        _ if id.starts_with("kitsu:") && id.matches(':').count() == 1 => format!("{id}:1"),
        _ if id.starts_with("tt") && !id.contains(':') => format!("{id}:1:1"),
        _ => id.to_string(),
    }
}

fn accepts(addon: &InstalledAddon, id: &str) -> bool {
    let prefixes = &addon.manifest.id_prefixes;
    prefixes.is_empty() || prefixes.iter().any(|p| id.starts_with(p.as_str()))
}

impl Availability {
    pub fn open(path: PathBuf) -> Arc<Self> {
        let store = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Arc::new(Self {
            path,
            store: RwLock::new(store),
            progress: RwLock::new(Progress::default()),
            background: Mutex::new(()),
        })
    }

    async fn save(&self) {
        let store = self.store.read().await;
        if let Ok(bytes) = serde_json::to_vec(&*store) {
            let tmp = self.path.with_extension("json.tmp");
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
    }

    pub async fn progress(&self) -> Progress {
        self.progress.read().await.clone()
    }

    /// Forget an add-on's counts (it was removed). No requests needed.
    pub async fn drop_addon(&self, base_url: &str) {
        self.store.write().await.by_addon.remove(base_url);
        self.save().await;
    }

    /// Drop counts of add-ons that are no longer installed.
    pub async fn prune(&self, installed: &[InstalledAddon]) {
        let keep: HashSet<&str> = installed.iter().map(|a| a.base_url.as_str()).collect();
        let mut store = self.store.write().await;
        let before = store.by_addon.len();
        store.by_addon.retain(|url, _| keep.contains(url.as_str()));
        let changed = store.by_addon.len() != before;
        drop(store);
        if changed {
            self.save().await;
        }
    }

    /// Total sources per id across `addons`; ids no add-on has answered for
    /// yet are left out (unknown).
    pub async fn totals(&self, ids: &[String], addons: &[InstalledAddon]) -> HashMap<String, usize> {
        let store = self.store.read().await;
        let mut out = HashMap::new();
        for id in ids {
            if unindexable(id) {
                out.insert(id.clone(), 0);
                continue;
            }
            let mut known = false;
            let mut total = 0usize;
            for addon in addons.iter().filter(|a| accepts(a, &query_id("series", id))) {
                if let Some(entry) = store.by_addon.get(&addon.base_url).and_then(|m| m.get(id)) {
                    known = true;
                    total += entry.count as usize;
                }
            }
            if known {
                out.insert(id.clone(), total);
            }
        }
        out
    }

    /// Ids known to have no sources from any of `addons` (for filtering).
    pub async fn known_empty(&self, ids: impl IntoIterator<Item = String>, addons: &[InstalledAddon]) -> HashSet<String> {
        let ids: Vec<String> = ids.into_iter().collect();
        self.totals(&ids, addons)
            .await
            .into_iter()
            .filter(|(_, total)| *total == 0)
            .map(|(id, _)| id)
            .collect()
    }

    /// Check (ty, id) pairs that have no fresh count for some add-on.
    /// `on_progress(done, total)` is called as checks finish.
    async fn check(
        &self,
        items: &[(String, String)],
        addons: &[InstalledAddon],
        concurrency: usize,
        on_progress: impl Fn(usize, usize),
    ) {
        let at = now();
        let work: Vec<(InstalledAddon, String, String)> = {
            let store = self.store.read().await;
            items
                .iter()
                .filter(|(_, id)| !unindexable(id))
                .flat_map(|(ty, id)| {
                    addons
                        .iter()
                        .filter(|addon| accepts(addon, &query_id(ty, id)))
                        .filter(|addon| {
                            store
                                .by_addon
                                .get(&addon.base_url)
                                .and_then(|m| m.get(id))
                                .is_none_or(|e| at.saturating_sub(e.at) > TTL)
                        })
                        .map(|addon| (addon.clone(), ty.clone(), id.clone()))
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        let total = work.len();
        if total == 0 {
            return;
        }

        let limit = Arc::new(Semaphore::new(concurrency));
        let mut tasks = tokio::task::JoinSet::new();
        for (addon, ty, id) in work {
            let limit = limit.clone();
            tasks.spawn(async move {
                let _permit = limit.acquire_owned().await.ok()?;
                let episode = query_id(&ty, &id);
                let request = addons::fetch_streams(&addon, &ty, &episode);
                match tokio::time::timeout(Duration::from_secs(15), request).await {
                    Ok(Ok(streams)) => Some((addon.base_url, id, streams.len() as u32)),
                    _ => None, // unanswered: try again next time
                }
            });
        }
        let mut done = 0;
        while let Some(joined) = tasks.join_next().await {
            done += 1;
            if let Ok(Some((addon, id, count))) = joined {
                self.store
                    .write()
                    .await
                    .by_addon
                    .entry(addon)
                    .or_default()
                    .insert(id, Entry { count, at: now() });
            }
            on_progress(done, total);
            if done % 100 == 0 {
                self.save().await;
            }
        }
        self.save().await;
    }

    /// Browsing: check what's on screen, then report totals.
    pub async fn check_now(&self, items: &[(String, String)], addons: &[InstalledAddon]) -> HashMap<String, usize> {
        self.check(items, addons, BROWSE_CONCURRENCY, |_, _| {}).await;
        let ids: Vec<String> = items.iter().map(|(_, id)| id.clone()).collect();
        self.totals(&ids, addons).await
    }

    /// Background pass over a bounded list (the built-in catalogs). Only one
    /// runs at a time; anything still fresh is skipped.
    pub async fn precompute(
        self: &Arc<Self>,
        items: Vec<(String, String)>,
        addons: Vec<InstalledAddon>,
        on_progress: impl Fn(Progress) + Send + Sync,
    ) {
        let Ok(_guard) = self.background.try_lock() else { return };
        if addons.is_empty() {
            return;
        }
        let report = |progress: Progress| {
            on_progress(progress.clone());
            if let Ok(mut current) = self.progress.try_write() {
                *current = progress;
            }
        };
        report(Progress { running: true, done: 0, total: items.len() });
        self.check(&items, &addons, BACKGROUND_CONCURRENCY, |done, total| {
            report(Progress { running: true, done, total });
        })
        .await;
        let final_total = self.progress.read().await.total;
        report(Progress { running: false, done: final_total, total: final_total });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn episode_ids_for_series() {
        assert_eq!(query_id("series", "tt0877057"), "tt0877057:1:1");
        assert_eq!(query_id("anime", "kitsu:1376"), "kitsu:1376:1");
        assert_eq!(query_id("movie", "tt0245429"), "tt0245429");
        assert_eq!(query_id("series", "tt0877057:2:3"), "tt0877057:2:3");
    }
}
