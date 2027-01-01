//! `plx_videolibarr`: Videolibarr online catalog, tracker release/voiceover search,
//! qBittorrent download, and TorrServer direct-play layer for FinNative.
//!
//! Sits in the `[videolibarr]` layer of `ci/module-layers.ini`, wrapping `plx_jellyfin`'s
//! `JfBackend` via [`videolibarr::backend::CompositeBackend`] so Home, Library, Search,
//! Detail, Posters, and Player work natively with minimal upstream diff.

pub mod videolibarr;
