//! Shared playback spine for the Japanese video player.
//!
//! Deliberately UI-free: the same crate is meant to back the desktop app and,
//! later, a remote/companion client that just consumes the HTTP stream.

pub mod addons;
pub mod audio_relay;
pub mod ai;
pub mod anime_catalog;
pub mod deinflect;
pub mod dictionary;
pub mod engine;
pub mod episodes;
pub mod ffrun;
pub mod hls;
pub mod identity;
pub mod japan_catalog;
pub mod manga;
pub mod manga_sources;
pub mod lyrics;
pub mod manga_info;
pub mod music_catalog;
pub mod visual_novels;
pub mod vn_probe;
pub mod musicbrainz;
pub mod youtube_music;
pub mod panel;
pub mod word_audio;
pub mod media;
pub mod mining;
pub mod release;
pub mod seeds;
pub mod subsync;
pub mod subtitle_mirror;
pub mod subtitle_repo;
pub mod furigana;
pub mod study_card;
pub mod secondary;
pub mod tmdb;
pub mod extra;
// A build's own extra sources, when `private/` exists (see `extra`).
#[cfg(kotoba_private)]
#[path = "../../../private/mod.rs"]
mod private;
pub mod translate;
pub mod subtitle_sources;
pub mod subtitles;

pub use addons::{
    build_magnet, AddonManifest, AddonStore, CatalogDef, CatalogEntry, InstalledAddon, MetaDetail,
    MetaPreview, ResourceKind, StreamKind, StreamResult, VideoEntry,
};
pub use dictionary::{DictionaryInfo, DictionaryStore, LookupResult};
pub use engine::{Engine, FileView, TorrentView};
pub use hls::{HlsServer, HlsSession, SessionView};
pub use identity::{MediaIdentity, MediaKind};
pub use mining::{LineSelection, MineOutcome, MinedCard, MiningStore, TargetWord, WordDetails};
pub use subtitles::Cue;
