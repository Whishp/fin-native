//! Videolibarr integration core.

pub mod api;
pub mod backend;
pub mod config;
pub mod discovery;
pub mod i18n;
pub mod id;
pub mod models;
pub mod playback;
pub mod progress;

/// Load persisted `videolibarr.json` + `online_progress.json` and install
/// `CompositeBackend` wrapping `JfBackend` as the active `plx_plex` backend.
pub fn install() {
    let cfg = config::load();
    progress::load();
    let (_jf, inner) = plx_jellyfin::jellyfin::backend::create();
    plx_plex::plex::backend::install(Box::new(backend::CompositeBackend::new(inner)));
    if !cfg.is_configured() {
        discovery::spawn_boot_autodiscover();
    }
}
