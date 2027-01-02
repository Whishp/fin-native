//! Typed DTOs for `videolibarr` catalog, release search, voiceovers, and TorrServer streams.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnlineSource {
    #[default]
    Tmdb,
    Cub,
}

impl OnlineSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tmdb => "tmdb",
            Self::Cub => "cub",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tmdb => "TMDB",
            Self::Cub => "CUB",
        }
    }

    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("cub") {
            Self::Cub
        } else {
            Self::Tmdb
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnlineKind {
    #[default]
    Movie,
    Series,
}

impl OnlineKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Series => "series",
        }
    }

    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("series") || s.eq_ignore_ascii_case("tv") || s.eq_ignore_ascii_case("show") {
            Self::Series
        } else {
            Self::Movie
        }
    }
}

/// Convert TMDB full image URL or `/api/img/...` path into a relative `/api/img/...` path
/// served by `videolibarr`'s local disk image cache.
pub fn normalize_img_path(raw: Option<&str>) -> String {
    let s = raw.unwrap_or("").trim();
    if s.is_empty() {
        return String::new();
    }
    if s.starts_with("/api/img/") {
        return s.to_owned();
    }
    if let Some(rest) = s.strip_prefix("https://image.tmdb.org/t/p/") {
        return format!("/api/img/{rest}");
    }
    if let Some(rest) = s.strip_prefix("http://image.tmdb.org/t/p/") {
        return format!("/api/img/{rest}");
    }
    if s.starts_with('/') {
        return format!("/api/img/w342{s}");
    }
    String::new()
}

#[derive(Clone, Debug, Default)]
pub struct OnlineCard {
    pub tmdb_id: i64,
    pub kind: OnlineKind,
    pub title: String,
    pub title_ru: String,
    pub year: Option<i32>,
    pub poster: String,
    pub backdrop: String,
    pub rating: f32,
    pub overview: String,
    pub in_library: bool,
    pub library_item_id: Option<String>,
}

impl OnlineCard {
    pub fn display_title(&self) -> &str {
        if !self.title_ru.is_empty() {
            &self.title_ru
        } else {
            &self.title
        }
    }

    pub fn from_json(v: &Value, default_kind: Option<OnlineKind>) -> Option<Self> {
        let tmdb_id = v.get("tmdb_id")?.as_i64()?;
        let kind = v
            .get("kind")
            .and_then(Value::as_str)
            .map(OnlineKind::from_str)
            .or(default_kind)
            .unwrap_or(OnlineKind::Movie);
        let title = v.get("title").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        let title_ru = v
            .get("title_ru")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if title.is_empty() && title_ru.is_empty() {
            return None;
        }
        let year = v.get("year").and_then(|y| {
            y.as_i64()
                .map(|n| n as i32)
                .or_else(|| y.as_str().and_then(|s| s.parse::<i32>().ok()))
        });
        let poster = normalize_img_path(v.get("poster").and_then(Value::as_str));
        let backdrop = normalize_img_path(v.get("backdrop").and_then(Value::as_str));
        let rating = v
            .get("rating")
            .or_else(|| v.get("vote_average"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as f32;
        let overview = v
            .get("overview")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let library_item_id = v
            .get("library_item_id")
            .or_else(|| v.get("plex_rating_key"))
            .or_else(|| v.get("jellyfin_item_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Some(Self {
            tmdb_id,
            kind,
            title: if title.is_empty() { title_ru.clone() } else { title },
            title_ru,
            year,
            poster,
            backdrop,
            rating,
            overview,
            in_library: v.get("in_library").and_then(Value::as_bool).unwrap_or(false)
                || library_item_id.is_some(),
            library_item_id,
        })
    }
}

#[derive(Clone, Debug)]
pub struct OnlineShelf {
    pub key: String,
    pub title: String,
    pub items: Vec<OnlineCard>,
    pub has_more: bool,
}

#[derive(Clone, Debug, Default)]
pub struct OnlineCredit {
    pub name: String,
    pub character: String,
    pub profile: String,
}

#[derive(Clone, Debug, Default)]
pub struct OnlineDetails {
    pub card: OnlineCard,
    pub library_item_id: Option<String>,
    pub in_watchlist: bool,
    pub genres: Vec<String>,
    pub tagline: String,
    pub runtime: Option<i32>,
    pub imdb_rating: Option<f32>,
    pub tomato_rating: Option<i32>,
    pub vote_average: f32,
    pub status: String,
    pub cast: Vec<OnlineCredit>,
    pub recommendations: Vec<OnlineCard>,
}

#[derive(Clone, Debug)]
pub struct OnlineEpisode {
    pub episode: i32,
    pub title: String,
    pub overview: String,
    pub still: String,
    pub air_date: String,
    pub runtime: Option<i32>,
    pub have: bool,
}

#[derive(Clone, Debug)]
pub struct OnlineSeason {
    pub season: i32,
    pub name: String,
    pub episodes: Vec<OnlineEpisode>,
}

#[derive(Clone, Debug)]
pub struct OnlineRelease {
    pub title: String,
    pub indexer: String,
    pub seeders: i64,
    pub leechers: i64,
    pub size: u64,
    pub publish_date: i64,
    pub score: i64,
    pub resolution: String,
    pub source: String,
    pub codec: String,
    pub audio_codec: String,
    pub hdr: Vec<String>,
    pub eps: Vec<(i32, i32)>,
    pub ru_groups: Vec<String>,
    pub voices_by_type: Vec<(String, Vec<String>)>,
    pub voice_types: Vec<String>,
    pub no_ru_audio: Option<String>,
    pub is_banned: bool,
    pub tv_compat_warnings: Vec<String>,
    /// Exact JSON object returned by `POST /api/search/releases`, passed back verbatim to `/api/stream/prepare`.
    pub raw: Value,
}

/// Playback codec declaration derived from a release's attributes (feeds `Media`/`Stream`
/// in `CompositeBackend::mde_decision` so FinNative's `ff_audio` and `fel.c` engage automatically).
#[derive(Clone, Debug)]
pub struct PlaybackDecl {
    pub vcodec: String,
    pub acodec: String,
    pub is_4k: bool,
    pub dovi_profile: u8,
    pub has_hdr10: bool,
    pub atmos: bool,
    pub container: String,
}

impl OnlineRelease {
    pub fn from_json(v: &Value) -> Option<Self> {
        let title = v.get("title")?.as_str()?.trim().to_owned();
        if title.is_empty() {
            return None;
        }
        let indexer = v.get("indexer").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        let seeders = v.get("seeders").and_then(Value::as_i64).unwrap_or(0);
        let leechers = v.get("leechers").and_then(Value::as_i64).unwrap_or(0);
        let size = v.get("size").and_then(Value::as_u64).unwrap_or(0);
        let publish_date = v.get("publish_date").and_then(Value::as_i64).unwrap_or(0);
        let score = v.get("score").and_then(Value::as_i64).unwrap_or(0);
        let resolution = v
            .get("resolution")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let source = v.get("source").and_then(Value::as_str).unwrap_or("").to_owned();
        let codec = v.get("codec").and_then(Value::as_str).unwrap_or("").to_owned();
        let audio_codec = v.get("audioCodec").and_then(Value::as_str).unwrap_or("").to_owned();
        let hdr = v
            .get("hdr")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let eps = v
            .get("eps")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|pair| {
                        let p = pair.as_array()?;
                        let s = p.first()?.as_i64()? as i32;
                        let e = p.get(1)?.as_i64()? as i32;
                        (s > 0 && e >= 0).then_some((s, e))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let ru_groups = v
            .get("ruGroups")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let is_banned = v.get("isBanned").and_then(Value::as_bool).unwrap_or(false);
        let tv_compat_warnings = v
            .get("tvCompat")
            .and_then(|c| c.get("warnings"))
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();

        Some(Self {
            title,
            indexer,
            seeders,
            leechers,
            size,
            publish_date,
            score,
            resolution,
            source,
            codec,
            audio_codec,
            hdr,
            eps,
            ru_groups,
            voices_by_type: Vec::new(),
            voice_types: Vec::new(),
            no_ru_audio: None,
            is_banned,
            tv_compat_warnings,
            raw: v.clone(),
        })
    }

    /// Derive codec & DV declaration from `videolibarr` metadata for `CompositeBackend::mde_decision`.
    /// Preserves real audio codecs (`dca` for DTS, `truehd`, `flac`, `opus`) so FinNative's
    /// `Convert audio: On the TV` (`ff_audio.rs`) and `liblxa` passthrough make the optimal decision.
    pub fn playback_decl(&self) -> PlaybackDecl {
        let is_4k = self.is_4k();
        let vcodec = match self.codec.to_ascii_lowercase().as_str() {
            "h265" | "hevc" | "x265" => "hevc",
            "av1" => "av1",
            "vp9" => "vp9",
            "h264" | "avc" | "x264" => "h264",
            _ if is_4k => "hevc",
            _ => "h264",
        }
        .to_owned();
        let audio_lc = self.audio_codec.to_ascii_lowercase();
        let acodec = match audio_lc.as_str() {
            "dd+" | "eac3" | "atmos" => "eac3",
            "aac" => "aac",
            "dts" | "dts-es" | "dts-hd-hra" | "dts-hdma" | "dts-x" => "dca",
            "truehd" => "truehd",
            "flac" => "flac",
            "opus" => "opus",
            _ => "ac3",
        }
        .to_owned();
        let has_dv = self.hdr.iter().any(|h| h.eq_ignore_ascii_case("dolby-vision"));
        let has_hdr10 = self.hdr.iter().any(|h| {
            let lc = h.to_ascii_lowercase();
            lc.starts_with("hdr10") || lc == "hdr"
        });
        let dovi_profile = if !has_dv {
            0
        } else if vcodec == "av1" {
            10
        } else if is_dv_profile_5(&self.title) {
            5
        } else if is_dv_profile_7(&self.title) || self.source.eq_ignore_ascii_case("remux") {
            // FinNative supports native DV Profile 7 FEL on webOS 6 (o20n / C1) with automatic P8.1 fallback.
            7
        } else {
            8
        };
        let atmos = audio_lc == "atmos";
        let container = if self.title.to_ascii_lowercase().contains(".mp4") {
            "mp4"
        } else {
            "mkv"
        }
        .to_owned();
        PlaybackDecl {
            vcodec,
            acodec,
            is_4k,
            dovi_profile,
            has_hdr10,
            atmos,
            container,
        }
    }

    fn short_source(&self) -> Option<&'static str> {
        match self.source.to_ascii_lowercase().as_str() {
            "remux" => Some("BDRemux"),
            "webdl" | "web-dl" => Some("WEB-DL"),
            "webrip" | "web-rip" => Some("WEBRip"),
            "bluray" | "bdrip" => Some("BDRip"),
            "hdtv" => Some("HDTV"),
            "dvd" | "dvdrip" => Some("DVD"),
            _ => {
                let lc = self.title.to_ascii_lowercase();
                if lc.contains("remux") {
                    Some("BDRemux")
                } else if lc.contains("web-dl") || lc.contains("webdl") {
                    Some("WEB-DL")
                } else if lc.contains("bdrip") || lc.contains("blu-ray") || lc.contains("bluray") {
                    Some("BDRip")
                } else if lc.contains("webrip") {
                    Some("WEBRip")
                } else {
                    None
                }
            }
        }
    }

    fn short_hdr(&self) -> String {
        let mut tags: Vec<&str> = Vec::new();
        for h in &self.hdr {
            let tag = match h.to_ascii_lowercase().as_str() {
                "dolby-vision" | "dv" => "DV",
                "hdr10+" | "hdr10plus" => "HDR10+",
                "hdr10" => "HDR10",
                "hdr" => "HDR",
                "hlg" => "HLG",
                _ => continue,
            };
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        if tags.contains(&"HDR10+") {
            tags.retain(|t| *t != "HDR10" && *t != "HDR");
        } else if tags.contains(&"HDR10") {
            tags.retain(|t| *t != "HDR");
        }
        tags.join("/")
    }

    fn fmt_size_short(&self) -> Option<String> {
        if self.size == 0 {
            return None;
        }
        let gb = (self.size as f64) / (1024.0 * 1024.0 * 1024.0);
        if gb >= 1.0 {
            Some(format!("{gb:.1} GB"))
        } else {
            let mb = (self.size as f64) / (1024.0 * 1024.0);
            Some(format!("{mb:.0} MB"))
        }
    }

    /// True when the release needs TV-side audio conversion (`ff_audio.rs` DTS/TrueHD/FLAC/Opus -> AC3 5.1).
    pub fn uses_tv_audio_conversion(&self) -> bool {
        let audio_warn = self
            .tv_compat_warnings
            .iter()
            .any(|w| matches!(w.as_str(), "dts" | "truehd" | "flac" | "opus"));
        let audio_lc = self.audio_codec.to_ascii_lowercase();
        let convertible_codec = matches!(
            audio_lc.as_str(),
            "dts" | "dts-es" | "dts-hd-hra" | "dts-hdma" | "dts-x" | "truehd" | "flac" | "opus"
        );
        audio_warn || convertible_codec
    }

    /// True when the release carries a real blocker that even FinNative's TV-side audio converter
    /// and DV P7 FEL cannot play directly (e.g. AVI container, or DTS/TrueHD when TV conversion is off).
    pub fn has_blocking_tv_warn(&self) -> bool {
        let tv_conv = plx_os::devcaps::tv_audio_conversion();
        self.tv_compat_warnings.iter().any(|w| match w.as_str() {
            "dv_mkv_p7" => false, // Native DV Profile 7 FEL / P8.1 fallback in FinNative
            "dts" | "truehd" | "flac" | "opus" => !tv_conv,
            _ => true,
        })
    }

    pub fn is_live(&self) -> bool {
        self.seeders > 0
    }

    pub fn is_4k(&self) -> bool {
        self.resolution.eq_ignore_ascii_case("2160p")
            || self.title.to_ascii_lowercase().contains("2160p")
            || self.title.to_ascii_lowercase().contains("4k")
    }

    pub fn is_1080p(&self) -> bool {
        !self.is_4k()
            && (self.resolution.eq_ignore_ascii_case("1080p")
                || self.title.to_ascii_lowercase().contains("1080p"))
    }

    pub fn has_hdr(&self) -> bool {
        !self.short_hdr().is_empty()
    }

    pub fn quality_badge(&self) -> Option<&'static str> {
        if self.is_4k() {
            Some("4K")
        } else if self.is_1080p() {
            Some("1080p")
        } else if self.resolution.eq_ignore_ascii_case("720p") {
            Some("720p")
        } else {
            None
        }
    }

    pub fn source_badge(&self) -> Option<&'static str> {
        self.short_source()
    }

    pub fn hdr_badge(&self) -> String {
        let hdr = self.short_hdr();
        if hdr.is_empty() {
            "SDR".to_owned()
        } else {
            hdr
        }
    }

    pub fn size_label(&self) -> String {
        self.fmt_size_short().unwrap_or_default()
    }

    /// Upload date formatted as `DD.MM.YYYY` from Unix timestamp seconds (`publish_date`).
    pub fn publish_date_label(&self) -> Option<String> {
        if self.publish_date <= 0 {
            return None;
        }
        let (y, m, d) = unix_days_to_ymd(self.publish_date.div_euclid(86_400));
        if !(1990..=2100).contains(&y) {
            return None;
        }
        Some(format!("{d:02}.{m:02}.{y:04}"))
    }

    /// Compact season / episode coverage label for series releases (`Сезон 3 · 1–8 из 10`, etc.).
    pub fn series_scope_label(&self) -> Option<String> {
        if self.eps.is_empty() {
            return None;
        }
        let mut by_season: std::collections::BTreeMap<i32, Vec<i32>> =
            std::collections::BTreeMap::new();
        for &(s, e) in &self.eps {
            let entry = by_season.entry(s).or_default();
            if e > 0 && !entry.contains(&e) {
                entry.push(e);
            }
        }
        if by_season.is_empty() {
            return None;
        }
        if by_season.len() == 1 {
            let (&season, eps_raw) = by_season.iter().next()?;
            let mut eps = eps_raw.clone();
            eps.sort_unstable();
            if eps.is_empty() {
                return Some(format!("Сезон {season}"));
            }
            if eps.len() == 1 {
                return Some(format!("Сезон {season} \u{b7} {} серия", eps[0]));
            }
            let ranges = format_int_ranges(&eps);
            if let Some(total) = total_episodes_in_title(&self.title) {
                if total >= *eps.last().unwrap_or(&0) {
                    return Some(format!("Сезон {season} \u{b7} {ranges} из {total}"));
                }
            }
            return Some(format!("Сезон {season} \u{b7} {ranges} серии"));
        }

        let all_full = by_season.values().all(Vec::is_empty);
        if all_full {
            let seasons: Vec<i32> = by_season.keys().copied().collect();
            return Some(format!("Сезоны {}", format_int_ranges(&seasons)));
        }
        let parts: Vec<String> = by_season
            .into_iter()
            .map(|(s, mut eps)| {
                eps.sort_unstable();
                if eps.is_empty() {
                    format!("S{s:02}")
                } else {
                    format!("S{s:02} ({})", format_int_ranges(&eps))
                }
            })
            .collect();
        Some(parts.join(", "))
    }

    /// Clean, compact voiceover description for a release row using standard abbreviations
    /// (`DUB`, `MVO`, `DVO`, `AVO`, `VO`, `Orig`, `Sub`, `Ukr`).
    pub fn voices_line(&self) -> String {
        if self.no_ru_audio.is_some() {
            return "Без RU".to_owned();
        }
        if !self.voices_by_type.is_empty() {
            let formatted = format_voices_by_type(&self.voices_by_type);
            if !formatted.is_empty() {
                return formatted;
            }
        }
        let page_types = canonical_voice_types(&self.voice_types);
        let title_markers = parse_title_voice_markers(&self.title);
        if !self.ru_groups.is_empty() {
            let studios = self.ru_groups.join(", ");
            // If we know the exact single Russian voice type (from page or title), prefix it.
            let ru_types: Vec<&str> = if !page_types.is_empty() {
                page_types.iter().map(String::as_str).collect()
            } else {
                title_markers
                    .iter()
                    .filter_map(|m| extract_ru_type_tag(m))
                    .collect()
            };
            let mut uniq_types: Vec<&str> = Vec::new();
            for t in ru_types {
                if !uniq_types.contains(&t) {
                    uniq_types.push(t);
                }
            }
            if uniq_types.len() == 1 {
                return format!("{}: {studios}", uniq_types[0]);
            }
            if !uniq_types.is_empty() {
                return format!("{studios} \u{b7} {}", uniq_types.join(" \u{b7} "));
            }
            return studios;
        }
        if !page_types.is_empty() {
            return page_types.join(" \u{b7} ");
        }
        if !title_markers.is_empty() {
            return title_markers.join(" \u{b7} ");
        }
        "Без описания озвучки".to_owned()
    }

    /// Honest playback mode label for LG webOS online streaming in FinNative:
    /// - `Direct` for native-decodable streams (including DV Profile 7 FEL!),
    /// - `AC3 на ТВ` for DTS/TrueHD/FLAC/Opus when FinNative's on-TV audio converter is active,
    /// - `Нужен транскод` only when a container/codec genuinely cannot direct-play.
    pub fn playback_mode_label(&self) -> &'static str {
        if self.has_blocking_tv_warn() {
            "Нужен транскод"
        } else if self.uses_tv_audio_conversion() && plx_os::devcaps::tv_audio_conversion() {
            "AC3 на ТВ"
        } else {
            "Direct"
        }
    }
}

fn unix_days_to_ymd(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y, m as u32, d as u32)
}

fn format_int_ranges(nums: &[i32]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < nums.len() {
        let start = nums[i];
        let mut end = start;
        while i + 1 < nums.len() && nums[i + 1] == end + 1 {
            i += 1;
            end = nums[i];
        }
        if start == end {
            parts.push(start.to_string());
        } else {
            parts.push(format!("{start}\u{2013}{end}"));
        }
        i += 1;
    }
    parts.join(", ")
}

fn total_episodes_in_title(title: &str) -> Option<i32> {
    let lower = title.to_lowercase();
    for needle in [" из ", " of "] {
        if let Some(pos) = lower.find(needle) {
            let rest = &lower[pos + needle.len()..];
            let digits: String = rest
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = digits.parse::<i32>() {
                if (2..=200).contains(&n) {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn format_voices_by_type(groups: &[(String, Vec<String>)]) -> String {
    let mut dub: Vec<String> = Vec::new();
    let mut mvo: Vec<String> = Vec::new();
    let mut dvo: Vec<String> = Vec::new();
    let mut avo: Vec<String> = Vec::new();
    let mut vo: Vec<String> = Vec::new();
    let mut other: Vec<String> = Vec::new();

    let push_uniq = |dst: &mut Vec<String>, names: &[String]| {
        for n in names {
            let t = n.trim();
            if !t.is_empty() && !dst.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                dst.push(t.to_owned());
            }
        }
    };

    for (kind, names) in groups {
        match kind.to_ascii_uppercase().as_str() {
            "DUB" => push_uniq(&mut dub, names),
            "MVO" => push_uniq(&mut mvo, names),
            "DVO" => push_uniq(&mut dvo, names),
            "AVO" => push_uniq(&mut avo, names),
            "VO" => push_uniq(&mut vo, names),
            _ => push_uniq(&mut other, names),
        }
    }

    let contains_ci = |list: &[String], name: &str| list.iter().any(|x| x.eq_ignore_ascii_case(name));
    mvo.retain(|n| !contains_ci(&dub, n));
    dvo.retain(|n| !contains_ci(&dub, n) && !contains_ci(&mvo, n));
    avo.retain(|n| !contains_ci(&dub, n) && !contains_ci(&mvo, n) && !contains_ci(&dvo, n));
    vo.retain(|n| {
        !contains_ci(&dub, n)
            && !contains_ci(&mvo, n)
            && !contains_ci(&dvo, n)
            && !contains_ci(&avo, n)
    });
    other.retain(|n| {
        !contains_ci(&dub, n)
            && !contains_ci(&mvo, n)
            && !contains_ci(&dvo, n)
            && !contains_ci(&avo, n)
            && !contains_ci(&vo, n)
    });

    let mut parts: Vec<String> = Vec::new();
    if !dub.is_empty() {
        parts.push(format!("DUB: {}", dub.join(", ")));
    }
    if !mvo.is_empty() {
        parts.push(format!("MVO: {}", mvo.join(", ")));
    }
    if !dvo.is_empty() {
        parts.push(format!("DVO: {}", dvo.join(", ")));
    }
    if !avo.is_empty() {
        parts.push(format!("AVO: {}", avo.join(", ")));
    }
    if !vo.is_empty() {
        parts.push(format!("VO: {}", vo.join(", ")));
    }
    if !other.is_empty() {
        parts.push(other.join(", "));
    }
    parts.join(" \u{b7} ")
}

fn canonical_voice_type(raw: &str) -> Option<&'static str> {
    match raw.trim().to_uppercase().as_str() {
        "DUB" | "ДБ" => Some("DUB"),
        "MVO" | "МВО" | "ПМ" | "ЛМ" => Some("MVO"),
        "DVO" | "ДВО" | "ПД" => Some("DVO"),
        "AVO" | "АВО" | "АП" => Some("AVO"),
        "VO" => Some("VO"),
        _ => None,
    }
}

fn canonical_voice_types(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        if let Some(c) = canonical_voice_type(item) {
            if !out.iter().any(|x| x == c) {
                out.push(c.to_owned());
            }
        }
    }
    // Sort so Russian voice types always precede Orig / Ukr / Sub.
    out.sort_by_key(|m| {
        let tail = m.split_whitespace().last().unwrap_or(m);
        match tail.to_ascii_uppercase().as_str() {
            "DUB" => 0u8,
            "MVO" => 1,
            "DVO" => 2,
            "AVO" => 3,
            "VO" => 4,
            "ORIG" => 5,
            "UKR" => 6,
            "SUB" => 7,
            _ => 8,
        }
    });
    out
}

fn extract_ru_type_tag(marker: &str) -> Option<&'static str> {
    let tail = marker.split_whitespace().last().unwrap_or(marker);
    canonical_voice_type(tail)
}

fn push_unique_marker(out: &mut Vec<String>, label: String) {
    if !label.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(&label)) {
        out.push(label);
    }
}

/// Extract compact voiceover markers (`DUB`, `MVO`, `DVO`, `AVO`, `VO`, `Orig`, `Sub`, `Ukr`)
/// from any tracker title (RuTracker, Kinozal, NNMClub, RuTor, Tapochek).
fn parse_title_voice_markers(title: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();

    // 1. Scan full title for explicit voice markers (optionally prefixed with count like `3x MVO` or `2 х DUB`).
    let tokens: Vec<&str> = title
        .split(|c: char| {
            c.is_whitespace() || matches!(c, '[' | ']' | '(' | ')' | ',' | '/' | '|' | '+' | ';')
        })
        .filter(|t| !t.is_empty())
        .collect();

    let mut i = 0usize;
    while i < tokens.len() {
        let tok = tokens[i].trim_matches(|c: char| c == '.' || c == ':');
        let up = tok.to_uppercase();

        // Check `3x` / `3х` followed by a marker, or combined `3xMVO`.
        let mut count_prefix: Option<u32> = None;
        let mut marker_str = up.as_str();
        let mut advance = 1usize;

        if let Some(n_str) = up.strip_suffix('X').or_else(|| up.strip_suffix('Х')) {
            if let Ok(n) = n_str.parse::<u32>() {
                if (1..=30).contains(&n) && i + 1 < tokens.len() {
                    let next_up = tokens[i + 1].trim_matches(|c: char| c == '.' || c == ':').to_uppercase();
                    if canonical_voice_type(&next_up).is_some() {
                        count_prefix = Some(n);
                        if let Some(c) = canonical_voice_type(&next_up) {
                            let label = if n > 1 { format!("{n}x {c}") } else { c.to_owned() };
                            push_unique_marker(&mut out, label);
                            i += 2;
                            continue;
                        }
                    }
                }
            }
        } else if let Ok(n) = up.parse::<u32>() {
            // `3 x MVO`
            if (1..=30).contains(&n) && i + 2 < tokens.len() {
                let mid = tokens[i + 1].to_uppercase();
                if mid == "X" || mid == "Х" {
                    let next_up = tokens[i + 2].trim_matches(|c: char| c == '.' || c == ':').to_uppercase();
                    if let Some(c) = canonical_voice_type(&next_up) {
                        let label = if n > 1 { format!("{n}x {c}") } else { c.to_owned() };
                        push_unique_marker(&mut out, label);
                        i += 3;
                        continue;
                    }
                }
            }
        } else if let Some(pos) = up.find(|c: char| c == 'X' || c == 'Х') {
            if pos > 0 && up[..pos].chars().all(|c| c.is_ascii_digit()) {
                if let Ok(n) = up[..pos].parse::<u32>() {
                    let rest = &up[pos + up[pos..].chars().next().map_or(1, char::len_utf8)..];
                    if (1..=30).contains(&n) && canonical_voice_type(rest).is_some() {
                        count_prefix = Some(n);
                        marker_str = rest;
                    }
                }
            }
        }

        if let Some(c) = canonical_voice_type(marker_str) {
            // Skip `[UA] DUB` / `Ukr DUB` so Ukrainian-only dub isn't mislabeled as RU DUB.
            let prev_is_uk = i > 0
                && matches!(
                    tokens[i - 1].trim_matches('.').to_uppercase().as_str(),
                    "UA" | "UKR" | "УКР"
                );
            let next_is_uk = i + 1 < tokens.len()
                && matches!(
                    tokens[i + 1].trim_matches('.').to_uppercase().as_str(),
                    "UA" | "UKR" | "УКР"
                );
            if prev_is_uk || next_is_uk {
                push_unique_marker(&mut out, "Ukr".to_owned());
            } else {
                let label = match count_prefix {
                    Some(n) if n > 1 => format!("{n}x {c}"),
                    _ => c.to_owned(),
                };
                push_unique_marker(&mut out, label);
            }
            i += advance;
            continue;
        }

        match marker_str {
            "ORIGINAL" | "ORIG" | "ОРИГИНАЛ" => push_unique_marker(&mut out, "Orig".to_owned()),
            "UKR" | "УКР" | "UA" => push_unique_marker(&mut out, "Ukr".to_owned()),
            _ => {}
        }
        advance = 1;
        i += advance;
    }

    // 2. RuTor pipe-delimited shorthand tags (`| D`, `| P`, `| P2`, `| L`, `| L1`, `| L2`, `| A`, `| M`, `| Sub`, `| Ukr`).
    if let Some(idx) = title.find('|') {
        for seg in title[idx + 1..].split('|') {
            let s = seg.trim();
            if s.is_empty() || is_video_tech_segment(s) {
                continue;
            }
            for piece in s.split(',') {
                let p = piece.trim();
                if p.is_empty() || is_video_tech_segment(p) {
                    continue;
                }
                let mapped = match p.to_uppercase().as_str() {
                    "D" | "DUB" | "ДБ" => Some("DUB"),
                    "P" | "M" | "MVO" | "ПМ" | "МВО" | "ЛМ" => Some("MVO"),
                    "P2" | "L2" | "DVO" | "ДВО" | "ПД" => Some("DVO"),
                    "A" | "AVO" | "АВО" | "АП" => Some("AVO"),
                    "L" | "L1" | "VO" => Some("VO"),
                    "SUB" | "SUBS" => Some("Sub"),
                    "UKR" | "UA" | "УКР" => Some("Ukr"),
                    "ENG" | "ORIGINAL" | "ORIG" => Some("Orig"),
                    _ => None,
                };
                if let Some(tag) = mapped {
                    push_unique_marker(&mut out, tag.to_owned());
                } else if out.is_empty() {
                    // Keep unknown studio/audio token after `|` if no structured markers were found yet.
                    push_unique_marker(&mut out, p.to_owned());
                }
            }
        }
    }

    // Sort so Russian voice types always precede Orig / Ukr / Sub.
    out.sort_by_key(|m| {
        let tail = m.split_whitespace().last().unwrap_or(m);
        match tail.to_ascii_uppercase().as_str() {
            "DUB" => 0u8,
            "MVO" => 1,
            "DVO" => 2,
            "AVO" => 3,
            "VO" => 4,
            "ORIG" => 5,
            "UKR" => 6,
            "SUB" => 7,
            _ => 8,
        }
    });
    out
}

fn is_video_tech_segment(seg: &str) -> bool {
    let lc = seg.trim().to_ascii_lowercase();
    if lc.is_empty() {
        return true;
    }
    let exact = [
        "4k", "uhd", "2160p", "1080p", "720p", "hdr", "hdr10", "hdr10+", "hdr10plus",
        "dolby vision", "dv", "hlg", "sdr", "dv/hdr", "dv/hdr10", "dv/hdr10+",
        "dolby vision profile 5", "dolby vision profile 7", "dolby vision profile 8",
        "dolby vision profile 8.1", "profile 5", "profile 7", "profile 8", "profile 8.1",
        "p5", "p7", "p8", "p8.1", "hybrid", "hevc", "h265", "h.265", "x265", "h264", "h.264",
        "x264", "avc", "av1", "10-bit", "10bit", "8-bit", "60fps", "60 fps", "open matte",
        "imax", "imax enhanced", "remux", "bdremux", "uhd bdremux", "web-dl", "webdl",
        "web-dlrip", "webrip", "web-rip", "bdrip", "blu-ray", "bluray", "hdtv", "dvdrip",
        "itunes", "netflix", "amazon", "amzn", "dsnp", "disney+", "apple tv+", "atvp", "nf",
        "hmax", "max", "ma", "vudu", "hulu", "ddp", "dd+", "dd5.1", "ddp5.1", "atmos",
        "dolby atmos", "truehd", "dts", "dts-hd", "dts-hd ma", "ac3", "eac3", "aac", "flac",
        "mkv", "mp4", "ts", "m2ts",
    ];
    if exact.contains(&lc.as_str()) {
        return true;
    }
    if lc.starts_with("dolby vision") || lc.starts_with("hdr10") || lc.starts_with("profile ") {
        return true;
    }
    let words: Vec<&str> = lc
        .split(|c: char| c.is_whitespace() || matches!(c, '/' | ',' | '+' | '(' | ')'))
        .filter(|w| !w.is_empty())
        .collect();
    !words.is_empty()
        && words.iter().all(|w| {
            exact.contains(w)
                || w.ends_with("fps")
                || w.ends_with("bit")
                || matches!(
                    *w,
                    "dolby" | "vision" | "profile" | "enhanced" | "matte" | "open" | "uhd"
                        | "sdr" | "hdr" | "dv" | "4k" | "5" | "7" | "8" | "8.1" | "10"
                        | "2160p" | "1080p" | "720p" | "5.1" | "7.1" | "2.0"
                )
        })
}

fn has_word_pattern(title: &str, patterns: &[&str]) -> bool {
    let lc = title.to_ascii_lowercase();
    let bytes = lc.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric();
    for pat in patterns {
        let mut start = 0;
        while let Some(pos) = lc[start..].find(pat) {
            let abs = start + pos;
            let end = abs + pat.len();
            let left_ok = abs == 0 || !is_word(bytes[abs - 1]);
            let right_ok = end == bytes.len() || !is_word(bytes[end]);
            if left_ok && right_ok {
                return true;
            }
            start = abs + 1;
        }
    }
    false
}

fn is_dv_profile_5(title: &str) -> bool {
    has_word_pattern(title, &["profile 5", "profile5", "profile.5", "dv5", "p5"])
}

fn is_dv_profile_7(title: &str) -> bool {
    has_word_pattern(title, &["profile 7", "profile7", "profile.7", "dv7", "p7", "fel"])
}

#[derive(Clone, Debug)]
pub struct StreamFile {
    pub id: i32,
    pub name: String,
    pub size: u64,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub stream_url: String,
}

#[derive(Clone, Debug)]
pub struct PreparedStream {
    pub hash: String,
    pub recommended_file_id: Option<i32>,
    pub files: Vec<StreamFile>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OnlineProgressEntry {
    pub key: String,
    pub kind: OnlineKind,
    pub tmdb_id: i64,
    pub title: String,
    #[serde(default)]
    pub title_ru: String,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub poster: String,
    #[serde(default)]
    pub backdrop: String,
    #[serde(default)]
    pub overview: String,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default)]
    pub episode_title: String,
    #[serde(default)]
    pub still: String,
    #[serde(default)]
    pub position_ms: i64,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub watched: bool,
    #[serde(default)]
    pub torrent_hash: String,
    #[serde(default)]
    pub file_id: Option<i32>,
    #[serde(default)]
    pub stream_url: String,
    #[serde(default)]
    pub release_title: String,
    #[serde(default)]
    pub release_json: String,
    #[serde(default)]
    pub updated_at: i64,
}

impl OnlineProgressEntry {
    pub fn display_title(&self) -> &str {
        if !self.title_ru.is_empty() {
            &self.title_ru
        } else {
            &self.title
        }
    }

    pub fn is_in_progress(&self) -> bool {
        !self.watched
            && self.position_ms >= 15_000
            && (self.duration_ms <= 0 || self.position_ms < (self.duration_ms * 9) / 10)
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let key = v.get("key")?.as_str()?.trim().to_owned();
        if key.is_empty() {
            return None;
        }
        let kind = OnlineKind::from_str(v.get("kind").and_then(Value::as_str).unwrap_or("movie"));
        let tmdb_id = v.get("tmdb_id")?.as_i64()?;
        let title = v.get("title").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        if title.is_empty() {
            return None;
        }
        Some(Self {
            key,
            kind,
            tmdb_id,
            title,
            title_ru: v.get("title_ru").and_then(Value::as_str).unwrap_or("").trim().to_owned(),
            year: v.get("year").and_then(Value::as_i64).map(|n| n as i32),
            poster: normalize_img_path(v.get("poster").and_then(Value::as_str)),
            backdrop: normalize_img_path(v.get("backdrop").and_then(Value::as_str)),
            overview: v.get("overview").and_then(Value::as_str).unwrap_or("").trim().to_owned(),
            season: v.get("season").and_then(Value::as_i64).map(|n| n as i32),
            episode: v.get("episode").and_then(Value::as_i64).map(|n| n as i32),
            episode_title: v
                .get("episode_title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned(),
            still: normalize_img_path(v.get("still").and_then(Value::as_str)),
            position_ms: v.get("position_ms").and_then(Value::as_i64).unwrap_or(0).max(0),
            duration_ms: v.get("duration_ms").and_then(Value::as_i64).unwrap_or(0).max(0),
            watched: v.get("watched").and_then(Value::as_bool).unwrap_or(false),
            torrent_hash: v.get("torrent_hash").and_then(Value::as_str).unwrap_or("").to_owned(),
            file_id: v.get("file_id").and_then(Value::as_i64).map(|n| n as i32),
            stream_url: v.get("stream_url").and_then(Value::as_str).unwrap_or("").to_owned(),
            release_title: v.get("release_title").and_then(Value::as_str).unwrap_or("").to_owned(),
            release_json: v.get("release_json").and_then(Value::as_str).unwrap_or("").to_owned(),
            updated_at: v.get("updated_at").and_then(Value::as_i64).unwrap_or(0),
        })
    }
}

#[derive(Clone, Debug)]
pub struct StreamStatus {
    pub configured: bool,
    pub public_url: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rel(title: &str, codec: &str, audio: &str, hdr: &[&str], warnings: &[&str]) -> OnlineRelease {
        OnlineRelease::from_json(&json!({
            "title": title,
            "indexer": "RuTor",
            "seeders": 42,
            "size": 25_000_000_000u64,
            "score": 600,
            "resolution": "2160p",
            "source": "remux",
            "codec": codec,
            "audioCodec": audio,
            "hdr": hdr,
            "tvCompat": {
                "level": if warnings.is_empty() { "ok" } else { "warn" },
                "warnings": warnings,
            }
        }))
        .expect("valid release")
    }

    #[test]
    fn voices_scope_and_dv_fel_mapping() {
        let p7 = rel(
            "Dune 2 (2024) UHD BDRemux 2160p DV Profile 7 FEL",
            "hevc",
            "truehd",
            &["dolby-vision", "hdr10"],
            &["dv_mkv_p7"],
        );
        let decl = p7.playback_decl();
        assert_eq!(decl.dovi_profile, 7);
        assert_eq!(decl.acodec, "truehd");
        assert!(p7.uses_tv_audio_conversion());

        let mut grouped = rel("Dune 2 (2024) UHD BDRemux", "hevc", "eac3", &["dolby-vision"], &[]);
        grouped.voices_by_type = vec![
            ("DUB".into(), vec!["Bravo Records".into(), "Red Head Sound".into()]),
            ("MVO".into(), vec!["Red Head Sound".into(), "LostFilm".into()]),
            ("VO".into(), vec!["Юрий Сербин".into()]),
        ];
        assert_eq!(
            grouped.voices_line(),
            "DUB: Bravo Records, Red Head Sound \u{b7} MVO: LostFilm \u{b7} VO: Юрий Сербин"
        );

        let rutracker = rel(
            "Дюна 2 (2024) BDRemux 2160p [3x DUB, 2x MVO, DVO, AVO, Original]",
            "hevc",
            "eac3",
            &["hdr10"],
            &[],
        );
        assert_eq!(
            rutracker.voices_line(),
            "3x DUB \u{b7} 2x MVO \u{b7} DVO \u{b7} AVO \u{b7} Orig"
        );

        let rutor_p_ukr = rel(
            "Извне (2022) WEB-DL 1080p | P | Ukr",
            "h264",
            "ac3",
            &[],
            &[],
        );
        assert_eq!(rutor_p_ukr.voices_line(), "MVO \u{b7} Ukr");

        let mut page_types_only = rel("Фильм (2024) BDRemux 2160p", "hevc", "ac3", &[], &[]);
        page_types_only.voice_types = vec!["DUB".into(), "DVO".into()];
        assert_eq!(page_types_only.voices_line(), "DUB \u{b7} DVO");

        grouped.eps = (1..=8).map(|e| (4, e)).collect();
        grouped.title = "Извне [04x01-08 из 10] WEB-DL 1080p".into();
        assert_eq!(grouped.series_scope_label().as_deref(), Some("Сезон 4 \u{b7} 1\u{2013}8 из 10"));

        grouped.publish_date = 1_715_806_800;
        assert_eq!(grouped.publish_date_label().as_deref(), Some("15.05.2024"));
    }
}
