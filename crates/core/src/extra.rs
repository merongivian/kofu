//! Extra sources a build can include: searches that find a title's
//! releases by its names, for what the stream add-ons don't list (they go
//! by IMDb/Kitsu ids, and many Japanese shows have neither).
//!
//! The public build has none: Kotoba ships no sources. A private build adds
//! its own in `private/` at the repository root (left out of git): a
//! `private/mod.rs` with `pub fn sources() -> Vec<Arc<dyn ExtraSource>>`,
//! compiled in when it exists (see `build.rs`).

use std::sync::{Arc, OnceLock};

use anyhow::Result;
use futures_util::future::BoxFuture;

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
