//! Extra sources a build can include: searches that find a title's
//! releases by its names, for what the stream add-ons don't list (they go
//! by IMDb/Kitsu ids, and many Japanese shows have neither).
//!
//! The public build has none: Kotoba ships no sources. A private build adds
//! its own in `private/` at the repository root (left out of git): a
//! `private/mod.rs` with `pub fn sources() -> Vec<Arc<dyn ExtraSource>>`,
//! compiled in when it exists (see `build.rs`).

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::addons::StreamResult;
use crate::episodes::Wanted;

/// Streams from an extra source have `addon_id` `extra:<its id>`.
pub const ADDON_PREFIX: &str = "extra:";

/// What to look for.
#[derive(Debug, Clone)]
pub struct Query {
    /// The title's names, Japanese first.
    pub names: Vec<String>,
    /// The episode or film; none: anything naming the title.
    pub wanted: Option<Wanted>,
    /// When the episode (or film) first aired, `YYYY-MM-DD`, if known:
    /// variety shows' releases go by air date ("2026.07.06", "260706").
    pub aired: Option<String>,
    /// Just a seeders count for a poster: one quick search is enough.
    pub quick: bool,
}

pub trait ExtraSource: Send + Sync {
    /// A short id (its streams' `addon_id` is `extra:<id>`).
    fn id(&self) -> &str;
    fn streams(&self, query: Query) -> BoxFuture<'static, Result<Vec<StreamResult>>>;
}

#[cfg(kotoba_private)]
fn built_in() -> Vec<Arc<dyn ExtraSource>> {
    crate::private::sources()
}

#[cfg(not(kotoba_private))]
fn built_in() -> Vec<Arc<dyn ExtraSource>> {
    Vec::new()
}

/// This build's extra sources (none in the public one).
pub fn sources() -> &'static [Arc<dyn ExtraSource>] {
    static SOURCES: OnceLock<Vec<Arc<dyn ExtraSource>>> = OnceLock::new();
    SOURCES.get_or_init(built_in)
}

/// Whether this build has any: titles without IMDb/Kitsu ids are then
/// worth listing (they can find sources by name).
pub fn available() -> bool {
    !sources().is_empty()
}

/// What a visual-novel source looks a game up by.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VnQuery {
    /// VNDB's id for the game ("v12345"), when looking up one game of the
    /// catalog. Empty for a text search (`title` is then what the user typed:
    /// any Japanese visual novel).
    pub id: String,
    /// The game's title (Japanese when VNDB has it), or the search text.
    pub title: String,
}

/// A game download found by a visual-novel source: a torrent or a direct link.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VnCandidate {
    /// The source that found it (see `VnSource::id`).
    pub source: String,
    /// Unique within its source.
    pub id: String,
    /// The release's name.
    pub title: String,
    /// Where it comes from (the site or tracker's own name, given by the source).
    pub site: String,
    /// Bytes, when known.
    pub size: Option<u64>,
    /// Seeders, when it's a torrent.
    pub seeders: Option<u32>,
    /// A magnet link or an http(s) link.
    pub url: String,
    /// The game it is on VNDB, when known (a text search finds it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vn_id: Option<String>,
    /// The game's title (Japanese when VNDB has it), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_title: Option<String>,
    /// The release's language(s), when known ("Japanese", "Japanese, English").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// A source's progress: bytes received and the total, when known.
pub type VnProgress = Box<dyn Fn(u64, Option<u64>) + Send + Sync>;

/// Set to `true` to stop a download.
pub type CancelFlag = Arc<AtomicBool>;

/// A visual-novel download source a build can include (never published):
/// torrent searches, a site. The public build has none, so only its own
/// free catalog downloads and links the user pastes are there.
pub trait VnSource: Send + Sync {
    /// A short id (its downloads' `source`).
    fn id(&self) -> &str;
    /// Its name for the app.
    fn name(&self) -> &str;
    /// Downloads of this game (torrents, links). Empty when there are none.
    fn find(&self, query: VnQuery) -> BoxFuture<'static, Result<Vec<VnCandidate>>>;
    /// Download `candidate` into `into` (an existing empty folder) and return
    /// the zip file or the folder holding the game. `progress(received, total)`
    /// follows the download.
    fn fetch(
        &self,
        candidate: VnCandidate,
        into: PathBuf,
        progress: VnProgress,
        cancel: Option<CancelFlag>,
    ) -> BoxFuture<'static, Result<PathBuf>>;
    /// Catalog entries this source adds to the games page: Japanese visual
    /// novels to browse (name, cover, synopsis). None by default.
    fn catalog(&self) -> BoxFuture<'static, Result<Vec<crate::visual_novels::VnTitle>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Catalog entries that match the typed search (games not in the loaded
    /// catalog yet). None by default.
    fn search(&self, _text: String) -> BoxFuture<'static, Result<Vec<crate::visual_novels::VnTitle>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// The engine a catalog game is made with, when the source knows it.
    fn engine_of(&self, _vn_id: &str) -> Option<crate::visual_novels::Engine> {
        None
    }
}

#[cfg(kotoba_private)]
fn vn_built_in() -> Vec<Arc<dyn VnSource>> {
    crate::private::vn_sources()
}

#[cfg(not(kotoba_private))]
fn vn_built_in() -> Vec<Arc<dyn VnSource>> {
    Vec::new()
}

/// This build's visual-novel sources (none in the public one).
pub fn vn_sources() -> &'static [Arc<dyn VnSource>] {
    static VN_SOURCES: OnceLock<Vec<Arc<dyn VnSource>>> = OnceLock::new();
    VN_SOURCES.get_or_init(vn_built_in)
}

/// Whether this build can download games from other sources.
pub fn vn_available() -> bool {
    !vn_sources().is_empty()
}
