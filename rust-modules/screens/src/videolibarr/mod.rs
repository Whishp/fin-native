//! Videolibarr UI screens (`OnlineReleasesScreen` and `VideolibarrSettingsScreen`),
//! mounted through FinNative's `AppArg::Fin(FinArg)` and `SettingsPage::Videolibarr`.

pub mod releases;
pub mod settings;

pub const RELEASES_WORD: &str = "videolibarr_releases";
pub const SETTINGS_WORD: &str = "videolibarr_settings";
