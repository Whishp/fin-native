//! Self-contained RU/EN UI strings for Videolibarr screens.
//!
//! Kept inside `plx_videolibarr` so the fork never has to touch upstream's 17 locale files
//! or `ci/readonly_generated.py`'s `I18N_SOURCES` certificate.

use std::ffi::CStr;

/// True when the active app language is Russian (or defaults to Russian for RU-first catalog UX).
pub fn is_ru() -> bool {
    plx_os::i18n::current()
        .format_locale()
        .to_ascii_lowercase()
        .starts_with("ru")
}

pub fn catalog_tab_title() -> &'static str {
    if is_ru() { "Каталог" } else { "Catalog" }
}

pub fn hero_releases_c() -> &'static CStr {
    if is_ru() { c"Раздачи" } else { c"Releases" }
}

pub fn hero_download_c() -> &'static CStr {
    if is_ru() { c"Скачать" } else { c"Download" }
}

pub fn settings_title() -> &'static str {
    if is_ru() { "Каталог (Videolibarr)" } else { "Catalog (Videolibarr)" }
}

pub fn settings_subtitle_connected(source: &str, url: &str) -> String {
    format!("{source} · {url}")
}

pub fn settings_subtitle_unconfigured() -> &'static str {
    if is_ru() { "Не настроен" } else { "Not configured" }
}

pub fn in_library_badge() -> &'static str {
    if is_ru() { "В библиотеке" } else { "In library" }
}
