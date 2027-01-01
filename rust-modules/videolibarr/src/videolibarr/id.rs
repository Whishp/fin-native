//! 32-char lowercase hex `rating_key` codec for Videolibarr online items.
//!
//! Every key uses the 8-char magic prefix `766c6172` (ASCII `"vlar"`), so it:
//! - passes `plx_plex::plex::artwork::is_rating_key` (all lowercase hex digits),
//! - passes Jellyfin GUID length checks (32 lowercase hex chars),
//! - never collides with Jellyfin UUIDv4 item ids,
//! - encodes kind + TMDB id + optional season/episode losslessly with zero allocations on check.
//!
//! Layout (32 hex chars = 16 bytes):
//!   `[0..8]`   = `766c6172` ("vlar")
//!   `[8..10]`  = kind (`01` Movie, `02` Series, `03` Season, `04` Episode)
//!   `[10..24]` = tmdb_id (56-bit unsigned big-endian hex, 14 chars)
//!   `[24..28]` = season  (16-bit unsigned big-endian hex, 4 chars)
//!   `[28..32]` = episode (16-bit unsigned big-endian hex, 4 chars)

use super::models::OnlineKind;

pub const MAGIC_HEX: &str = "766c6172";

/// Virtual library section key for the «Каталог» tab in the top navigation strip.
pub const CATALOG_SECTION_KEY: i64 = 999_901;

/// Prefix for pageable catalog shelves under `/hubs/` (admitted by `is_pageable_hub_key`).
pub const HUB_PREFIX: &str = "/hubs/vl/";

/// Prefix for online item keys (`/vl/items/{rk}`).
pub const ITEM_KEY_PREFIX: &str = "/vl/items/";

/// Prefix for direct-play part keys (`/vl/stream/{rk}.mkv`).
pub const PART_KEY_PREFIX: &str = "/vl/stream/";

/// Prefix for Videolibarr proxied TMDB/CUB artwork paths.
pub const IMG_PATH_PREFIX: &str = "/api/img/";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OnlineId {
    Movie { tmdb_id: i64 },
    Series { tmdb_id: i64 },
    Season { tmdb_id: i64, season: i32 },
    Episode { tmdb_id: i64, season: i32, episode: i32 },
}

impl OnlineId {
    pub fn kind(self) -> OnlineKind {
        match self {
            Self::Movie { .. } => OnlineKind::Movie,
            Self::Series { .. } | Self::Season { .. } | Self::Episode { .. } => OnlineKind::Series,
        }
    }

    pub fn tmdb_id(self) -> i64 {
        match self {
            Self::Movie { tmdb_id }
            | Self::Series { tmdb_id }
            | Self::Season { tmdb_id, .. }
            | Self::Episode { tmdb_id, .. } => tmdb_id,
        }
    }

    pub fn season(self) -> Option<i32> {
        match self {
            Self::Season { season, .. } | Self::Episode { season, .. } => Some(season),
            _ => None,
        }
    }

    pub fn episode(self) -> Option<i32> {
        match self {
            Self::Episode { episode, .. } => Some(episode),
            _ => None,
        }
    }

    /// Encode into a 32-character lowercase hex `rating_key`.
    pub fn to_rk(self) -> String {
        let (tag, tmdb, s, e): (u8, u64, u16, u16) = match self {
            Self::Movie { tmdb_id } => (0x01, tmdb_id.max(0) as u64, 0, 0),
            Self::Series { tmdb_id } => (0x02, tmdb_id.max(0) as u64, 0, 0),
            Self::Season { tmdb_id, season } => {
                (0x03, tmdb_id.max(0) as u64, season.clamp(0, u16::MAX as i32) as u16, 0)
            }
            Self::Episode { tmdb_id, season, episode } => (
                0x04,
                tmdb_id.max(0) as u64,
                season.clamp(0, u16::MAX as i32) as u16,
                episode.clamp(0, u16::MAX as i32) as u16,
            ),
        };
        format!("{MAGIC_HEX}{tag:02x}{tmdb:014x}{s:04x}{e:04x}")
    }

    /// Decode a 32-character lowercase hex `rating_key`.
    pub fn parse_rk(rk: &str) -> Option<Self> {
        if rk.len() != 32 || !rk.starts_with(MAGIC_HEX) {
            return None;
        }
        let tag = u8::from_str_radix(&rk[8..10], 16).ok()?;
        let tmdb = u64::from_str_radix(&rk[10..24], 16).ok()? as i64;
        let season = u16::from_str_radix(&rk[24..28], 16).ok()? as i32;
        let episode = u16::from_str_radix(&rk[28..32], 16).ok()? as i32;
        if tmdb <= 0 {
            return None;
        }
        match tag {
            0x01 => Some(Self::Movie { tmdb_id: tmdb }),
            0x02 => Some(Self::Series { tmdb_id: tmdb }),
            0x03 if season > 0 => Some(Self::Season { tmdb_id: tmdb, season }),
            0x04 if season > 0 && episode > 0 => {
                Some(Self::Episode { tmdb_id: tmdb, season, episode })
            }
            _ => None,
        }
    }

    /// Progress key used by Videolibarr `/api/stream/progress` (`"movie:<id>"` / `"series:<id>"`).
    pub fn progress_key(self) -> String {
        format!("{}:{}", self.kind().as_str(), self.tmdb_id())
    }
}

/// Fast O(1) check whether a `rating_key` belongs to Videolibarr.
pub fn is_online_rk(rk: &str) -> bool {
    rk.len() == 32 && rk.starts_with(MAGIC_HEX)
}

/// Encode a movie or show `rating_key`.
pub fn format_rk(kind: OnlineKind, tmdb_id: i64) -> String {
    match kind {
        OnlineKind::Movie => OnlineId::Movie { tmdb_id }.to_rk(),
        OnlineKind::Series => OnlineId::Series { tmdb_id }.to_rk(),
    }
}

/// Stable positive 63-bit integer id derived from an online `rating_key` (for `MediaId` / `Part.id`).
pub fn stable_i64(s: &str) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    ((h & 0x7fff_ffff_ffff_ffff) as i64).max(1)
}

/// Build the part key for an online stream (`"/vl/stream/{rk}.mkv"`).
pub fn part_key_for(rk: &str, container: &str) -> String {
    let ext = if container.is_empty() { "mkv" } else { container };
    format!("{PART_KEY_PREFIX}{rk}.{ext}")
}

/// Extract the online `rating_key` from a `/vl/stream/{rk}.<ext>` part key.
pub fn rk_from_part_key(part_key: &str) -> Option<&str> {
    let rest = part_key.strip_prefix(PART_KEY_PREFIX)?;
    let rk = rest.split(['.', '?']).next()?;
    is_online_rk(rk).then_some(rk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_all_online_id_variants() {
        let cases = [
            OnlineId::Movie { tmdb_id: 693_134 },
            OnlineId::Series { tmdb_id: 124_364 },
            OnlineId::Season { tmdb_id: 124_364, season: 3 },
            OnlineId::Episode { tmdb_id: 124_364, season: 3, episode: 5 },
        ];
        for id in cases {
            let rk = id.to_rk();
            assert_eq!(rk.len(), 32);
            assert!(rk.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
            assert!(is_online_rk(&rk));
            assert_eq!(OnlineId::parse_rk(&rk), Some(id));
            let pk = part_key_for(&rk, "mkv");
            assert_eq!(rk_from_part_key(&pk), Some(rk.as_str()));
        }
        assert!(!is_online_rk("a1b2c3d4e5f60718293a4b5c6d7e8f90"));
        assert_eq!(OnlineId::parse_rk("movie:12345"), None);
    }
}
