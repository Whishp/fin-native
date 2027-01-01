//! `CompositeBackend`: wraps `plx_jellyfin`'s `JfBackend` behind `plx_plex::plex::backend::Backend`.
//!
//! All regular Jellyfin libraries, items, Live TV, favorites, playlists, SyncPlay, and remote control
//! delegate verbatim to `inner`. Videolibarr seamlessly layers on top:
//! - Virtual «Каталог» library section (`CATALOG_SECTION_KEY`) with TMDB/CUB shelves, paging, and grid.
//! - Merged Home «Продолжить просмотр» (Jellyfin + Videolibarr online progress).
//! - Merged Search (Jellyfin + Videolibarr catalog, deduplicated by TMDB id).
//! - Native `DetailScreen` / seasons / episodes / recommendations for any `766c6172...` online item.
//! - Native `PosterSource` artwork for `/api/img/*` via `videolibarr`.
//! - Native direct-play via TorrServer (`mde_decision` + `direct_play_url` + `timeline`), with
//!   FinNative's DV Profile 7 FEL and on-TV audio conversion (`ff_audio.rs`) working automatically.

use super::api;
use super::config;
use super::i18n;
use super::id::{self, OnlineId, CATALOG_SECTION_KEY, HUB_PREFIX, IMG_PATH_PREFIX, ITEM_KEY_PREFIX};
use super::models::{OnlineCard, OnlineDetails, OnlineKind, OnlineProgressEntry, OnlineSeason, OnlineSource};
use super::playback;
use super::progress;
use plx_base::task::beside;
use plx_os::devcaps::Caps;
use plx_plex::plex::account::{AudioPreferences, MarkerAccess, PreferenceError};
use plx_plex::plex::backend::Backend;
use plx_plex::plex::discover::{CreditGroup, PersonProfile};
use plx_plex::plex::livetv::{LivePlay, LiveSession, TuneOutcome};
use plx_plex::plex::notify::{Notification, NotifyEnd};
use plx_plex::plex::{
    ArtFetch, DeleteResult, Dvr, EpgChannel, ExternalGuid, Hub, LibrarySection, MediaContainer,
    Meta, MetaType, Metadata, Oldest, PageReq, Playlists, SearchKind, SearchResult, SectionQuery,
    SectionTotal, SortOption, StreamUrl, Tag, TimelineReport, TimelineState, TranscodeSpec,
    Trickplay,
};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const CACHE_TTL: Duration = Duration::from_secs(300);

struct Cached<T> {
    value: T,
    at: Instant,
}

static DETAILS_CACHE: LazyLock<Mutex<HashMap<(OnlineKind, i64), Cached<OnlineDetails>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static SEASONS_CACHE: LazyLock<Mutex<HashMap<i64, Cached<Vec<OnlineSeason>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Look up or fetch `OnlineDetails` with a short 5-minute memory cache so Detail, Related,
/// Release Picker, and playback share one round trip.
pub fn cached_details(kind: OnlineKind, tmdb_id: i64) -> Option<OnlineDetails> {
    let key = (kind, tmdb_id);
    if let Some(hit) = DETAILS_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .filter(|c| c.at.elapsed() < CACHE_TTL)
        .map(|c| c.value.clone())
    {
        return Some(hit);
    }
    let det = api::details(kind, tmdb_id).ok()?;
    let mut g = DETAILS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if g.len() > 128 {
        g.retain(|_, v| v.at.elapsed() < CACHE_TTL);
    }
    g.insert(
        key,
        Cached {
            value: det.clone(),
            at: Instant::now(),
        },
    );
    Some(det)
}

/// Look up or fetch `Vec<OnlineSeason>` for a series with a 5-minute memory cache.
pub fn cached_seasons(tmdb_id: i64) -> Option<Vec<OnlineSeason>> {
    if let Some(hit) = SEASONS_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&tmdb_id)
        .filter(|c| c.at.elapsed() < CACHE_TTL)
        .map(|c| c.value.clone())
    {
        return Some(hit);
    }
    let list = api::seasons(tmdb_id).ok()?;
    let mut g = SEASONS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if g.len() > 64 {
        g.retain(|_, v| v.at.elapsed() < CACHE_TTL);
    }
    g.insert(
        tmdb_id,
        Cached {
            value: list.clone(),
            at: Instant::now(),
        },
    );
    Some(list)
}

/// Resolve an `OnlineCard` for any `rating_key` (either a `766c6172...` online item OR a Jellyfin
/// library item whose `tmdb://...` guid matches Videolibarr's catalog).
pub fn resolve_card_for_rk(rk: &str, fallback_title: &str, fallback_year: Option<i32>, is_series: bool) -> Option<OnlineCard> {
    if let Some(oid) = OnlineId::parse_rk(rk) {
        if let Some(det) = cached_details(oid.kind(), oid.tmdb_id()) {
            return Some(det.card);
        }
        return Some(OnlineCard {
            tmdb_id: oid.tmdb_id(),
            kind: oid.kind(),
            title: fallback_title.to_owned(),
            title_ru: fallback_title.to_owned(),
            year: fallback_year,
            ..Default::default()
        });
    }
    // Library item: ask the active backend for its metadata guid (`tmdb://12345`), else search by title.
    if let Some(b) = plx_plex::plex::backend::active() {
        if let Some(m) = b.metadata(rk) {
            let kind = if m.kind == "show" || m.kind == "season" || m.kind == "episode" {
                OnlineKind::Series
            } else {
                OnlineKind::Movie
            };
            if let Some(tmdb_id) = extract_tmdb_id(&m) {
                if let Some(det) = cached_details(kind, tmdb_id) {
                    return Some(det.card);
                }
                return Some(OnlineCard {
                    tmdb_id,
                    kind,
                    title: m.title.clone(),
                    title_ru: m.title,
                    year: (m.year > 0).then_some(m.year as i32),
                    ..Default::default()
                });
            }
        }
    }
    if !fallback_title.is_empty() {
        if let Ok(items) = api::search(fallback_title) {
            let want = if is_series { OnlineKind::Series } else { OnlineKind::Movie };
            if let Some(hit) = items.into_iter().find(|c| {
                c.kind == want && (fallback_year.is_none() || c.year == fallback_year)
            }) {
                return Some(hit);
            }
        }
    }
    None
}

fn extract_tmdb_id(m: &Metadata) -> Option<i64> {
    if let Some(id) = parse_tmdb_guid(&m.guid) {
        return Some(id);
    }
    for g in &m.guids {
        if let Some(id) = parse_tmdb_guid(&g.id) {
            return Some(id);
        }
    }
    None
}

fn parse_tmdb_guid(s: &str) -> Option<i64> {
    let rest = s.strip_prefix("tmdb://")?;
    let digits = rest.split(['?', '/', '-']).next()?;
    digits.parse::<i64>().ok().filter(|&n| n > 0)
}

fn card_to_metadata(c: &OnlineCard, annotate_library: bool) -> Metadata {
    let rk = c
        .library_item_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| id::format_rk(c.kind, c.tmdb_id));
    let kind = match c.kind {
        OnlineKind::Movie => "movie",
        OnlineKind::Series => "show",
    };
    let key = if c.kind == OnlineKind::Series {
        format!("{ITEM_KEY_PREFIX}{rk}/children")
    } else {
        format!("{ITEM_KEY_PREFIX}{rk}")
    };
    let mut m = Metadata {
        kind: kind.to_owned(),
        rating_key: rk,
        key,
        guid: format!("tmdb://{}", c.tmdb_id),
        guids: vec![ExternalGuid {
            id: format!("tmdb://{}", c.tmdb_id),
        }],
        title: c.display_title().to_owned(),
        library_section_id: CATALOG_SECTION_KEY,
        library_section_title: i18n::catalog_tab_title().to_owned(),
        summary: c.overview.clone(),
        year: i64::from(c.year.unwrap_or(0)),
        thumb: c.poster.clone(),
        art: c.backdrop.clone(),
        edition_title: if annotate_library && c.in_library {
            i18n::in_library_badge().to_owned()
        } else {
            String::new()
        },
        ..Default::default()
    };
    if c.rating > 0.0 {
        m.audience_rating = f64::from(c.rating);
        m.audience_rating_image = "themoviedb://image.rating".to_owned();
    }
    m
}

fn details_to_metadata(rk: &str, d: &OnlineDetails) -> Metadata {
    let mut m = card_to_metadata(&d.card, false);
    m.rating_key = rk.to_owned();
    m.key = if d.card.kind == OnlineKind::Series {
        format!("{ITEM_KEY_PREFIX}{rk}/children")
    } else {
        format!("{ITEM_KEY_PREFIX}{rk}")
    };
    m.tagline = d.tagline.clone();
    if let Some(mins) = d.runtime {
        m.duration = i64::from(mins) * 60_000;
    }
    m.genre = d
        .genres
        .iter()
        .map(|g| Tag {
            tag: g.clone(),
            ..Default::default()
        })
        .collect();
    m.role = d
        .cast
        .iter()
        .map(|p| Tag {
            tag: p.name.clone(),
            role: p.character.clone(),
            thumb: p.profile.clone(),
            ..Default::default()
        })
        .collect();
    if let Some(r) = d.tomato_rating {
        m.rating = f64::from(r) / 10.0;
        m.rating_image = if r >= 60 {
            "rottentomatoes://image.rating.ripe"
        } else {
            "rottentomatoes://image.rating.rotten"
        }
        .to_owned();
    }
    if d.vote_average > 0.0 {
        m.audience_rating = f64::from(d.vote_average);
        m.audience_rating_image = "themoviedb://image.rating".to_owned();
    }
    // Attach saved resume progress if any.
    if let Some(oid) = OnlineId::parse_rk(rk) {
        if let Some(p) = progress::get(&oid.progress_key()) {
            if d.card.kind == OnlineKind::Movie {
                m.view_offset = p.position_ms;
                if p.duration_ms > 0 {
                    m.duration = p.duration_ms;
                }
                if p.watched {
                    m.view_count = 1;
                }
            }
        }
    }
    if d.card.kind == OnlineKind::Movie {
        m.media = vec![playback::media_for(rk, m.duration, None)];
    }
    m
}

fn progress_to_metadata(p: &OnlineProgressEntry) -> Metadata {
    let is_ep = p.kind == OnlineKind::Series && p.season.is_some() && p.episode.is_some();
    let oid = if is_ep {
        OnlineId::Episode {
            tmdb_id: p.tmdb_id,
            season: p.season.unwrap_or(1),
            episode: p.episode.unwrap_or(1),
        }
    } else if p.kind == OnlineKind::Series {
        OnlineId::Series { tmdb_id: p.tmdb_id }
    } else {
        OnlineId::Movie { tmdb_id: p.tmdb_id }
    };
    let rk = oid.to_rk();
    let show_rk = OnlineId::Series { tmdb_id: p.tmdb_id }.to_rk();
    let season_rk = p
        .season
        .map(|s| OnlineId::Season { tmdb_id: p.tmdb_id, season: s }.to_rk())
        .unwrap_or_default();

    let mut m = Metadata {
        kind: if is_ep { "episode" } else if p.kind == OnlineKind::Series { "show" } else { "movie" }.to_owned(),
        rating_key: rk.clone(),
        key: format!("{ITEM_KEY_PREFIX}{rk}"),
        guid: format!("tmdb://{}", p.tmdb_id),
        title: if is_ep && !p.episode_title.is_empty() {
            p.episode_title.clone()
        } else {
            p.display_title().to_owned()
        },
        library_section_id: CATALOG_SECTION_KEY,
        library_section_title: i18n::catalog_tab_title().to_owned(),
        summary: p.overview.clone(),
        year: i64::from(p.year.unwrap_or(0)),
        thumb: if is_ep && !p.still.is_empty() {
            p.still.clone()
        } else if !p.backdrop.is_empty() {
            p.backdrop.clone()
        } else {
            p.poster.clone()
        },
        art: p.backdrop.clone(),
        view_offset: p.position_ms,
        duration: p.duration_ms.max(60_000),
        last_viewed_at: p.updated_at,
        media: vec![playback::media_for(&rk, p.duration_ms, None)],
        ..Default::default()
    };
    if is_ep {
        m.grandparent_rating_key = show_rk;
        m.grandparent_title = p.display_title().to_owned();
        m.grandparent_thumb = p.poster.clone();
        m.parent_rating_key = season_rk;
        m.parent_index = Some(i64::from(p.season.unwrap_or(1)));
        m.index = i64::from(p.episode.unwrap_or(1));
    }
    m
}

fn make_hub(id: &str, title: &str, key: &str, items: Vec<Metadata>, more: bool) -> Hub {
    let size = items.len() as i64;
    let total_size = if more { size + 20 } else { size };
    Hub {
        more,
        kind: "mixed".to_owned(),
        hub_identifier: id.to_owned(),
        key: key.to_owned(),
        title: title.to_owned(),
        metadata: items,
        size,
        total_size,
        ..Default::default()
    }
}

fn catalog_sort_meta(active_source: OnlineSource) -> Meta {
    let make = |key: &str, title: &str| SortOption {
        key: key.to_owned(),
        desc_key: key.to_owned(),
        default_direction: "desc".to_owned(),
        title: title.to_owned(),
    };
    let sorts = match active_source {
        OnlineSource::Tmdb => vec![
            make("vl:tmdb:trending", "TMDB · В тренде"),
            make("vl:tmdb:now_playing", "TMDB · Сейчас в кино"),
            make("vl:tmdb:popular_movies", "TMDB · Популярные фильмы"),
            make("vl:tmdb:popular_series", "TMDB · Популярные сериалы"),
            make("vl:cub:cub_now", "CUB · Сейчас смотрят"),
            make("vl:cub:cub_latest", "CUB · Новинки"),
            make("vl:cub:cub_uhd", "CUB · В 4K"),
        ],
        OnlineSource::Cub => vec![
            make("vl:cub:cub_now", "CUB · Сейчас смотрят"),
            make("vl:cub:cub_latest", "CUB · Новинки"),
            make("vl:cub:cub_fire", "CUB · Популярное"),
            make("vl:cub:cub_uhd", "CUB · В 4K"),
            make("vl:cub:cub_top_movies", "CUB · Топ 100 фильмов"),
            make("vl:cub:cub_top_tv", "CUB · Топ 100 сериалов"),
            make("vl:tmdb:trending", "TMDB · В тренде"),
        ],
    };
    Meta {
        types: vec![MetaType { active: 1, sort: sorts }],
    }
}

fn parse_catalog_sort(sort: &str, default_source: OnlineSource) -> (OnlineSource, String) {
    if let Some(rest) = sort.strip_prefix("vl:") {
        if let Some((src, shelf_raw)) = rest.split_once(':') {
            let shelf = shelf_raw.split(':').next().unwrap_or("");
            if !shelf.is_empty() {
                return (OnlineSource::from_str(src), shelf.to_owned());
            }
        }
    }
    let first = api::shelf_specs(default_source)
        .first()
        .map_or("trending", |s| s.0);
    (default_source, first.to_owned())
}

pub struct CompositeBackend {
    inner: Box<dyn Backend>,
}

impl CompositeBackend {
    pub fn new(inner: Box<dyn Backend>) -> Self {
        Self { inner }
    }

    fn online_metadata(&self, rk: &str) -> Option<Metadata> {
        let oid = OnlineId::parse_rk(rk)?;
        match oid {
            OnlineId::Movie { tmdb_id } | OnlineId::Series { tmdb_id } => {
                let det = cached_details(oid.kind(), tmdb_id)?;
                Some(details_to_metadata(rk, &det))
            }
            OnlineId::Season { tmdb_id, season } => {
                let det = cached_details(OnlineKind::Series, tmdb_id);
                let seasons = cached_seasons(tmdb_id).unwrap_or_default();
                let s = seasons.iter().find(|s| s.season == season);
                let show_rk = OnlineId::Series { tmdb_id }.to_rk();
                let count = s.map_or(0, |x| x.episodes.len() as i64);
                Some(Metadata {
                    kind: "season".to_owned(),
                    rating_key: rk.to_owned(),
                    key: format!("{ITEM_KEY_PREFIX}{rk}/children"),
                    title: s.map_or_else(|| format!("Сезон {season}"), |x| x.name.clone()),
                    index: i64::from(season),
                    parent_rating_key: show_rk,
                    parent_title: det.as_ref().map_or_default(|d| d.card.display_title().to_owned()),
                    parent_thumb: det.as_ref().map_or_default(|d| d.card.poster.clone()),
                    thumb: det.as_ref().map_or_default(|d| d.card.poster.clone()),
                    art: det.as_ref().map_or_default(|d| d.card.backdrop.clone()),
                    leaf_count: count,
                    library_section_id: CATALOG_SECTION_KEY,
                    ..Default::default()
                })
            }
            OnlineId::Episode { tmdb_id, season, episode } => {
                let det = cached_details(OnlineKind::Series, tmdb_id);
                let seasons = cached_seasons(tmdb_id).unwrap_or_default();
                let ep = seasons
                    .iter()
                    .find(|s| s.season == season)
                    .and_then(|s| s.episodes.iter().find(|e| e.episode == episode));
                let show_rk = OnlineId::Series { tmdb_id }.to_rk();
                let season_rk = OnlineId::Season { tmdb_id, season }.to_rk();
                let dur_ms = ep.and_then(|e| e.runtime).map_or(45 * 60_000, |m| i64::from(m) * 60_000);
                let mut m = Metadata {
                    kind: "episode".to_owned(),
                    rating_key: rk.to_owned(),
                    key: format!("{ITEM_KEY_PREFIX}{rk}"),
                    guid: format!("tmdb://{tmdb_id}"),
                    title: ep
                        .map(|e| e.title.clone())
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| format!("Серия {episode}")),
                    summary: ep.map_or_default(|e| e.overview.clone()),
                    originally_available_at: ep.map_or_default(|e| e.air_date.clone()),
                    index: i64::from(episode),
                    parent_index: Some(i64::from(season)),
                    parent_rating_key: season_rk,
                    parent_title: format!("Сезон {season}"),
                    grandparent_rating_key: show_rk,
                    grandparent_title: det.as_ref().map_or_default(|d| d.card.display_title().to_owned()),
                    grandparent_thumb: det.as_ref().map_or_default(|d| d.card.poster.clone()),
                    thumb: ep
                        .map(|e| e.still.clone())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| det.as_ref().map_or_default(|d| d.card.backdrop.clone())),
                    art: det.as_ref().map_or_default(|d| d.card.backdrop.clone()),
                    duration: dur_ms,
                    library_section_id: CATALOG_SECTION_KEY,
                    media: vec![playback::media_for(rk, dur_ms, None)],
                    ..Default::default()
                };
                if let Some(p) = progress::get(&oid.progress_key()) {
                    if p.season == Some(season) && p.episode == Some(episode) {
                        m.view_offset = p.position_ms;
                        if p.watched {
                            m.view_count = 1;
                        }
                    }
                }
                Some(m)
            }
        }
    }

    fn online_children(&self, rk: &str, start: i64, size: i64) -> Option<MediaContainer> {
        let oid = OnlineId::parse_rk(rk)?;
        match oid {
            OnlineId::Series { tmdb_id } => {
                let det = cached_details(OnlineKind::Series, tmdb_id);
                let seasons = cached_seasons(tmdb_id)?;
                let all: Vec<Metadata> = seasons
                    .into_iter()
                    .map(|s| {
                        let srk = OnlineId::Season { tmdb_id, season: s.season }.to_rk();
                        Metadata {
                            kind: "season".to_owned(),
                            rating_key: srk.clone(),
                            key: format!("{ITEM_KEY_PREFIX}{srk}/children"),
                            title: s.name,
                            index: i64::from(s.season),
                            parent_rating_key: rk.to_owned(),
                            parent_title: det.as_ref().map_or_default(|d| d.card.display_title().to_owned()),
                            parent_thumb: det.as_ref().map_or_default(|d| d.card.poster.clone()),
                            thumb: det.as_ref().map_or_default(|d| d.card.poster.clone()),
                            art: det.as_ref().map_or_default(|d| d.card.backdrop.clone()),
                            leaf_count: s.episodes.len() as i64,
                            library_section_id: CATALOG_SECTION_KEY,
                            ..Default::default()
                        }
                    })
                    .collect();
                Some(slice_container(all, start, size))
            }
            OnlineId::Season { tmdb_id, season } => {
                let det = cached_details(OnlineKind::Series, tmdb_id);
                let seasons = cached_seasons(tmdb_id)?;
                let s = seasons.into_iter().find(|x| x.season == season)?;
                let show_rk = OnlineId::Series { tmdb_id }.to_rk();
                let prog = progress::get(&format!("series:{tmdb_id}"));
                let all: Vec<Metadata> = s
                    .episodes
                    .into_iter()
                    .map(|ep| {
                        let erk = OnlineId::Episode {
                            tmdb_id,
                            season,
                            episode: ep.episode,
                        }
                        .to_rk();
                        let dur_ms = ep.runtime.map_or(45 * 60_000, |m| i64::from(m) * 60_000);
                        let mut m = Metadata {
                            kind: "episode".to_owned(),
                            rating_key: erk.clone(),
                            key: format!("{ITEM_KEY_PREFIX}{erk}"),
                            guid: format!("tmdb://{tmdb_id}"),
                            title: if ep.title.is_empty() {
                                format!("Серия {}", ep.episode)
                            } else {
                                ep.title
                            },
                            summary: ep.overview,
                            originally_available_at: ep.air_date,
                            index: i64::from(ep.episode),
                            parent_index: Some(i64::from(season)),
                            parent_rating_key: rk.to_owned(),
                            parent_title: s.name.clone(),
                            grandparent_rating_key: show_rk.clone(),
                            grandparent_title: det
                                .as_ref()
                                .map_or_default(|d| d.card.display_title().to_owned()),
                            grandparent_thumb: det
                                .as_ref()
                                .map_or_default(|d| d.card.poster.clone()),
                            thumb: if !ep.still.is_empty() {
                                ep.still
                            } else {
                                det.as_ref().map_or_default(|d| d.card.backdrop.clone())
                            },
                            art: det.as_ref().map_or_default(|d| d.card.backdrop.clone()),
                            duration: dur_ms,
                            library_section_id: CATALOG_SECTION_KEY,
                            media: vec![playback::media_for(&erk, dur_ms, None)],
                            ..Default::default()
                        };
                        if let Some(ref p) = prog {
                            if p.season == Some(season) && p.episode == Some(ep.episode) {
                                m.view_offset = p.position_ms;
                                if p.watched {
                                    m.view_count = 1;
                                }
                            }
                        }
                        m
                    })
                    .collect();
                Some(slice_container(all, start, size))
            }
            _ => Some(MediaContainer::default()),
        }
    }

    fn catalog_hubs(&self) -> Option<MediaContainer> {
        let cfg = config::current();
        if !cfg.is_configured() {
            return Some(MediaContainer::default());
        }
        let source = cfg.default_source;
        let shelves = api::home_shelves(source).ok()?;
        let out: Vec<Hub> = shelves
            .into_iter()
            .map(|sh| {
                let items: Vec<Metadata> = sh
                    .items
                    .iter()
                    .map(|c| card_to_metadata(c, true))
                    .collect();
                let key = format!("{HUB_PREFIX}{}/{}", source.as_str(), sh.key);
                let id = format!("vl.{}.{}", source.as_str(), sh.key);
                make_hub(&id, &sh.title, &key, items, sh.has_more)
            })
            .collect();
        let size = out.len() as i64;
        Some(MediaContainer {
            size,
            total_size: size,
            hub: out,
            ..Default::default()
        })
    }

    fn catalog_hub_page(&self, key: &str, start: i64, size: i64) -> Option<MediaContainer> {
        let rest = key.strip_prefix(HUB_PREFIX)?;
        let (src_str, shelf_key) = rest.split_once('/')?;
        let source = OnlineSource::from_str(src_str);
        let (items, total) = fetch_catalog_window(source, shelf_key, start, size)?;
        Some(MediaContainer {
            size: items.len() as i64,
            total_size: total,
            offset: start.max(0),
            metadata: items,
            ..Default::default()
        })
    }
}

/// Fetch enough consecutive 20-item remote TMDB/CUB pages in parallel to fill the requested
/// `(start, size)` window (e.g. `PageCache`'s 60-item pages = 3 parallel fetches) and compute
/// a `total_size` that lets `PageCache` keep requesting subsequent pages cleanly.
fn fetch_catalog_window(
    source: OnlineSource,
    shelf_key: &str,
    start: i64,
    size: i64,
) -> Option<(Vec<Metadata>, i64)> {
    const REMOTE_PAGE: i64 = 20;
    const MAX_PAGES_PER_REQ: u32 = 4;
    const TOTAL_CAP: i64 = 1000;

    let start = start.max(0);
    let want = if size > 0 { size } else { 60 };
    let first_page = ((start / REMOTE_PAGE) + 1) as u32;
    let last_idx = start + want - 1;
    let last_page = (((last_idx / REMOTE_PAGE) + 1) as u32)
        .min(first_page.saturating_add(MAX_PAGES_PER_REQ - 1));
    let pages: Vec<u32> = (first_page..=last_page).collect();

    let fetched: Vec<Result<(Vec<OnlineCard>, bool, Option<u64>), api::ApiError>> =
        if pages.len() == 1 {
            vec![api::shelf_page(source, shelf_key, pages[0])]
        } else {
            std::thread::scope(|s| {
                let handles: Vec<_> = pages
                    .iter()
                    .copied()
                    .map(|p| beside(s, "vl-cat-page", move || api::shelf_page(source, shelf_key, p)))
                    .collect();
                handles.into_iter().map(|h| h.finish()).collect()
            })
        };

    let mut combined: Vec<OnlineCard> = Vec::new();
    let mut any_ok = false;
    let mut has_more = false;
    let mut remote_total_pages: Option<u64> = None;

    for res in fetched {
        match res {
            Ok((cards, more, tp)) => {
                any_ok = true;
                if let Some(t) = tp.filter(|&n| n > 0) {
                    remote_total_pages = Some(remote_total_pages.map_or(t, |cur| cur.min(t)));
                }
                let empty = cards.is_empty();
                combined.extend(cards);
                has_more = more && !empty;
                if empty || !more {
                    break;
                }
            }
            Err(_) => {
                if !any_ok {
                    return None;
                }
                has_more = false;
                break;
            }
        }
    }

    let skip = (start % REMOTE_PAGE) as usize;
    let items: Vec<Metadata> = combined
        .into_iter()
        .skip(skip)
        .take(want as usize)
        .map(|c| card_to_metadata(&c, true))
        .collect();
    let end = start + items.len() as i64;
    let total = if !has_more || (items.len() as i64) < want {
        end
    } else if let Some(tp) = remote_total_pages {
        ((tp as i64).saturating_mul(REMOTE_PAGE))
            .min(TOTAL_CAP)
            .max(end + 60)
    } else {
        (end + 60).min(TOTAL_CAP)
    };
    Some((items, total))
}

fn slice_container(all: Vec<Metadata>, start: i64, size: i64) -> MediaContainer {
    let total = all.len() as i64;
    let s = start.max(0) as usize;
    let items: Vec<Metadata> = if size > 0 {
        all.into_iter().skip(s).take(size as usize).collect()
    } else {
        all.into_iter().skip(s).collect()
    };
    MediaContainer {
        size: items.len() as i64,
        total_size: total,
        offset: start.max(0),
        metadata: items,
        ..Default::default()
    }
}

impl Backend for CompositeBackend {
    fn friendly_name(&self) -> Option<String> {
        self.inner.friendly_name()
    }
    fn machine_identity(&self) -> Option<String> {
        self.inner.machine_identity()
    }

    fn sections(&self) -> Option<MediaContainer> {
        let mut mc = self.inner.sections()?;
        if config::is_configured()
            && !mc.directory.iter().any(|d| d.key == CATALOG_SECTION_KEY.to_string())
        {
            mc.directory.push(LibrarySection {
                key: CATALOG_SECTION_KEY.to_string(),
                kind: "movie".to_owned(),
                title: i18n::catalog_tab_title().to_owned(),
                size: 200,
                agent: "tv.plex.agents.none".to_owned(),
                scanner: "Plex Video Files".to_owned(),
            });
            mc.size = mc.directory.len() as i64;
            mc.total_size = mc.size;
        }
        Some(mc)
    }

    fn home_hubs(&self, count: i64) -> Option<MediaContainer> {
        self.inner.home_hubs(count)
    }
    fn home_hubs_page(&self, count: i64, req: PageReq) -> Option<MediaContainer> {
        self.inner.home_hubs_page(count, req)
    }

    fn library_hubs(&self, section_key: i64, count: i64) -> Option<MediaContainer> {
        if section_key == CATALOG_SECTION_KEY {
            return self.catalog_hubs();
        }
        self.inner.library_hubs(section_key, count)
    }
    fn library_hubs_page(&self, section_key: i64, count: i64, req: PageReq) -> Option<MediaContainer> {
        if section_key == CATALOG_SECTION_KEY {
            if req.start > 0 {
                return Some(MediaContainer::default());
            }
            return self.catalog_hubs();
        }
        self.inner.library_hubs_page(section_key, count, req)
    }

    fn hub_items_paged(&self, key: &str, start: i64, size: i64) -> Option<MediaContainer> {
        if key.starts_with(HUB_PREFIX) {
            return self.catalog_hub_page(key, start, size);
        }
        if key == "/hubs/jf/deck" {
            return self.continue_watching_page(start, size);
        }
        self.inner.hub_items_paged(key, start, size)
    }

    fn continue_watching(&self, count: i64) -> Option<MediaContainer> {
        progress::ensure_synced();
        let mut mc = self.inner.continue_watching(count);
        let online_entries = progress::active_entries();
        if online_entries.is_empty() {
            return mc;
        }
        let online_meta: Vec<Metadata> = online_entries.iter().map(progress_to_metadata).collect();
        match mc.as_mut() {
            Some(container) => {
                if let Some(hub) = container.hub.first_mut() {
                    let mut merged = std::mem::take(&mut hub.metadata);
                    merged.extend(online_meta);
                    merged.sort_by(|a, b| b.last_viewed_at.cmp(&a.last_viewed_at));
                    if count > 0 {
                        merged.truncate(count as usize);
                    }
                    hub.size = merged.len() as i64;
                    hub.total_size = hub.total_size.max(hub.size);
                    hub.metadata = merged;
                } else {
                    let hub = make_hub(
                        "home.continue",
                        plx_os::i18n::msg::browse_home_continue_watching(),
                        "/hubs/jf/deck",
                        online_meta,
                        false,
                    );
                    container.hub.push(hub);
                    container.size = container.hub.len() as i64;
                }
                mc
            }
            None => {
                let hub = make_hub(
                    "home.continue",
                    plx_os::i18n::msg::browse_home_continue_watching(),
                    "/hubs/jf/deck",
                    online_meta,
                    false,
                );
                Some(MediaContainer {
                    size: 1,
                    total_size: 1,
                    hub: vec![hub],
                    ..Default::default()
                })
            }
        }
    }

    fn continue_watching_page(&self, start: i64, size: i64) -> Option<MediaContainer> {
        let jf = self.inner.continue_watching_page(start, size);
        let online_entries = progress::active_entries();
        if online_entries.is_empty() {
            return jf;
        }
        if start > 0 {
            return jf;
        }
        let mut merged = jf.map(|c| c.metadata).unwrap_or_default();
        merged.extend(online_entries.iter().map(progress_to_metadata));
        merged.sort_by(|a, b| b.last_viewed_at.cmp(&a.last_viewed_at));
        Some(slice_container(merged, start, size))
    }

    fn remove_from_continue_watching(&self, rating_key: &str) -> bool {
        if let Some(oid) = OnlineId::parse_rk(rating_key) {
            return progress::remove(&oid.progress_key());
        }
        self.inner.remove_from_continue_watching(rating_key)
    }

    fn section_items_query(&self, q: &SectionQuery<'_>) -> Option<MediaContainer> {
        if q.section_key != CATALOG_SECTION_KEY {
            return self.inner.section_items_query(q);
        }
        let cfg = config::current();
        if !cfg.is_configured() {
            return Some(MediaContainer::default());
        }
        let (source, shelf_key) = parse_catalog_sort(q.sort, cfg.default_source);
        let (items, total) = fetch_catalog_window(source, &shelf_key, q.start, q.size)?;
        let mut mc = MediaContainer {
            size: items.len() as i64,
            total_size: total,
            offset: q.start.max(0),
            metadata: items,
            ..Default::default()
        };
        if q.include_meta {
            mc.meta = Some(catalog_sort_meta(source));
        }
        Some(mc)
    }

    fn section_directory(
        &self,
        section_key: i64,
        directory: &str,
        filters: &[(String, String)],
    ) -> Option<MediaContainer> {
        if section_key == CATALOG_SECTION_KEY {
            return Some(MediaContainer::default());
        }
        self.inner.section_directory(section_key, directory, filters)
    }

    fn section_total(&self, section_key: i64, terms: &[(String, String)]) -> Option<SectionTotal> {
        if section_key == CATALOG_SECTION_KEY {
            return Some(SectionTotal::Ignored);
        }
        self.inner.section_total(section_key, terms)
    }

    fn section_oldest(&self, section_key: i64, terms: &[(String, String)], field: &str) -> Option<Oldest> {
        if section_key == CATALOG_SECTION_KEY {
            return Some(Oldest::Nothing);
        }
        self.inner.section_oldest(section_key, terms, field)
    }

    fn search(&self, query: &str, limit: i64, section_id: i64) -> Option<MediaContainer> {
        if !config::is_configured() {
            return self.inner.search(query, limit, section_id);
        }
        let (jf_mc, vl_cards) = std::thread::scope(|s| {
            let vl = beside(s, "vl-search", || api::search(query).ok().unwrap_or_default());
            let jf = self.inner.search(query, limit, section_id);
            (jf, vl.finish())
        });
        if vl_cards.is_empty() {
            return jf_mc;
        }
        let mut mc = jf_mc.unwrap_or_default();
        let mut seen_tmdb: HashSet<i64> = HashSet::new();
        for hub in &mc.hub {
            for m in &hub.metadata {
                if let Some(tid) = extract_tmdb_id(m) {
                    seen_tmdb.insert(tid);
                }
            }
        }
        let mut extra_movies: Vec<Metadata> = Vec::new();
        let mut extra_shows: Vec<Metadata> = Vec::new();
        for c in &vl_cards {
            if seen_tmdb.contains(&c.tmdb_id) {
                continue;
            }
            let meta = card_to_metadata(c, true);
            match c.kind {
                OnlineKind::Movie => extra_movies.push(meta),
                OnlineKind::Series => extra_shows.push(meta),
            }
        }
        for (id, title, mut extra) in [
            ("movie", plx_os::i18n::msg::browse_kind_movies(), extra_movies),
            ("show", plx_os::i18n::msg::browse_kind_shows(), extra_shows),
        ] {
            if extra.is_empty() {
                continue;
            }
            if let Some(hub) = mc.hub.iter_mut().find(|h| h.hub_identifier == id) {
                hub.metadata.append(&mut extra);
                hub.size = hub.metadata.len() as i64;
                hub.total_size = hub.total_size.max(hub.size);
            } else {
                mc.hub.push(make_hub(id, title, "", extra, false));
            }
        }
        mc.size = mc.hub.len() as i64;
        Some(mc)
    }

    fn search_typed(&self, query: &str, kind: SearchKind, req: PageReq) -> Option<MediaContainer> {
        if !config::is_configured() || matches!(kind, SearchKind::People) || req.start > 0 {
            return self.inner.search_typed(query, kind, req);
        }
        let (jf_mc, vl_cards) = std::thread::scope(|s| {
            let vl = beside(s, "vl-search", || api::search(query).ok().unwrap_or_default());
            let jf = self.inner.search_typed(query, kind, req);
            (jf, vl.finish())
        });
        let want = match kind {
            SearchKind::Movies => OnlineKind::Movie,
            SearchKind::Tv => OnlineKind::Series,
            SearchKind::People => return jf_mc,
        };
        let mut mc = jf_mc.unwrap_or_default();
        let mut seen_tmdb: HashSet<i64> = HashSet::new();
        for sr in &mc.search_result {
            if let Some(ref m) = sr.metadata {
                if let Some(tid) = extract_tmdb_id(m) {
                    seen_tmdb.insert(tid);
                }
            }
        }
        for c in vl_cards.into_iter().filter(|c| c.kind == want) {
            if seen_tmdb.contains(&c.tmdb_id) {
                continue;
            }
            mc.search_result.push(SearchResult {
                metadata: Some(card_to_metadata(&c, true)),
                directory: None,
            });
        }
        mc.size = mc.search_result.len() as i64;
        mc.total_size = mc.total_size.max(mc.size);
        Some(mc)
    }

    fn item_key(&self, raw: &str) -> Option<String> {
        if id::is_online_rk(raw) {
            return Some(raw.to_owned());
        }
        self.inner.item_key(raw)
    }

    fn metadata(&self, rating_key: &str) -> Option<Metadata> {
        if id::is_online_rk(rating_key) {
            return self.online_metadata(rating_key);
        }
        self.inner.metadata(rating_key)
    }

    fn metadata_many(&self, rating_keys: &[&str]) -> Option<MediaContainer> {
        let mut online_rks = Vec::new();
        let mut jf_rks = Vec::new();
        for &rk in rating_keys {
            if id::is_online_rk(rk) {
                online_rks.push(rk);
            } else {
                jf_rks.push(rk);
            }
        }
        if online_rks.is_empty() {
            return self.inner.metadata_many(rating_keys);
        }
        let mut out = if jf_rks.is_empty() {
            Vec::new()
        } else {
            self.inner
                .metadata_many(&jf_rks)
                .map(|c| c.metadata)
                .unwrap_or_default()
        };
        for rk in online_rks {
            if let Some(m) = self.online_metadata(rk) {
                out.push(m);
            }
        }
        Some(MediaContainer {
            size: out.len() as i64,
            total_size: out.len() as i64,
            metadata: out,
            ..Default::default()
        })
    }

    fn children_paged(&self, rating_key: &str, start: i64, size: i64) -> Option<MediaContainer> {
        if id::is_online_rk(rating_key) {
            return self.online_children(rating_key, start, size);
        }
        self.inner.children_paged(rating_key, start, size)
    }

    fn extras(&self, rating_key: &str) -> Option<MediaContainer> {
        if id::is_online_rk(rating_key) {
            return Some(MediaContainer::default());
        }
        self.inner.extras(rating_key)
    }

    fn related(&self, rating_key: &str) -> Option<MediaContainer> {
        if let Some(oid) = OnlineId::parse_rk(rating_key) {
            let det = cached_details(oid.kind(), oid.tmdb_id())?;
            if det.recommendations.is_empty() {
                return None;
            }
            let items: Vec<Metadata> = det
                .recommendations
                .iter()
                .map(|c| card_to_metadata(c, true))
                .collect();
            let hub = make_hub(
                "similar",
                plx_os::i18n::msg::browse_jf_more_like_this(),
                "",
                items,
                false,
            );
            return Some(MediaContainer {
                size: 1,
                total_size: 1,
                hub: vec![hub],
                ..Default::default()
            });
        }
        self.inner.related(rating_key)
    }

    fn trickplay(&self, rating_key: &str, part_id: i64) -> Option<Trickplay> {
        if id::is_online_rk(rating_key) {
            return None;
        }
        self.inner.trickplay(rating_key, part_id)
    }
    fn trickplay_sheet(&self, rating_key: &str, part_id: i64, info: &Trickplay, sheet: u32) -> Option<Vec<u8>> {
        if id::is_online_rk(rating_key) {
            return None;
        }
        self.inner.trickplay_sheet(rating_key, part_id, info, sheet)
    }
    fn person_media(&self, person_id: &str) -> Option<MediaContainer> {
        self.inner.person_media(person_id)
    }
    fn person_profile(&self, person_id: &str) -> Option<PersonProfile> {
        self.inner.person_profile(person_id)
    }
    fn person_credits(&self, person_id: &str) -> Option<Vec<CreditGroup>> {
        self.inner.person_credits(person_id)
    }

    fn scrobble(&self, rating_key: &str) -> bool {
        if let Some(oid) = OnlineId::parse_rk(rating_key) {
            let mut e = progress::get(&oid.progress_key()).unwrap_or(OnlineProgressEntry {
                key: oid.progress_key(),
                kind: oid.kind(),
                tmdb_id: oid.tmdb_id(),
                season: oid.season(),
                episode: oid.episode(),
                ..Default::default()
            });
            e.watched = true;
            progress::record(e);
            return true;
        }
        self.inner.scrobble(rating_key)
    }
    fn unscrobble(&self, rating_key: &str) -> bool {
        if let Some(oid) = OnlineId::parse_rk(rating_key) {
            return progress::remove(&oid.progress_key());
        }
        self.inner.unscrobble(rating_key)
    }

    fn search_subtitles(&self, rating_key: &str, language: &str) -> Option<MediaContainer> {
        if id::is_online_rk(rating_key) {
            return None;
        }
        self.inner.search_subtitles(rating_key, language)
    }
    fn add_subtitle(&self, rating_key: &str, candidate_key: &str) -> bool {
        if id::is_online_rk(rating_key) {
            return false;
        }
        self.inner.add_subtitle(rating_key, candidate_key)
    }

    fn image_transcode_path(&self, src_path: &str, w: i64, h: i64, png: bool) -> String {
        if src_path.starts_with(IMG_PATH_PREFIX) {
            let base = config::current().normalized_url();
            if !base.is_empty() {
                return format!("{base}{src_path}");
            }
            return String::new();
        }
        self.inner.image_transcode_path(src_path, w, h, png)
    }

    fn art_outlives_grant(&self, path: &str) -> bool {
        if path.contains(IMG_PATH_PREFIX) {
            return true;
        }
        self.inner.art_outlives_grant(path)
    }

    fn fetch_art(&self, path: &str) -> Option<ArtFetch> {
        let base = config::current().normalized_url();
        if !base.is_empty() && path.starts_with(&base) {
            return Some(api::fetch_art_url(path));
        }
        self.inner.fetch_art(path)
    }

    fn sidecar_subtitle_detailed(&self, key: &str, codec: &str) -> Result<Vec<u8>, String> {
        self.inner.sidecar_subtitle_detailed(key, codec)
    }
    fn theme_bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        self.inner.theme_bytes(path)
    }

    fn mde_decision(
        &self,
        rating_key: &str,
        media_index: usize,
        session: &str,
        audio_stream_id: i64,
        subtitle_stream_id: i64,
        caps: &Caps,
        forced: bool,
    ) -> Option<MediaContainer> {
        if id::is_online_rk(rating_key) {
            let meta = self.online_metadata(rating_key)?;
            return Some(playback::mde_decision(
                rating_key,
                meta,
                audio_stream_id,
                subtitle_stream_id,
            ));
        }
        self.inner.mde_decision(
            rating_key,
            media_index,
            session,
            audio_stream_id,
            subtitle_stream_id,
            caps,
            forced,
        )
    }

    fn direct_play_url(&self, part_key: &str, session: &str) -> Option<StreamUrl> {
        if part_key.starts_with(id::PART_KEY_PREFIX) {
            return playback::direct_play_url(part_key);
        }
        self.inner.direct_play_url(part_key, session)
    }

    fn play_queue(&self, rating_key: &str, continuous: bool) -> Option<MediaContainer> {
        if id::is_online_rk(rating_key) {
            let meta = self.online_metadata(rating_key)?;
            return Some(playback::play_queue(meta));
        }
        self.inner.play_queue(rating_key, continuous)
    }

    fn play_queue_window(&self, id_str: &str, center: i64) -> Option<MediaContainer> {
        self.inner.play_queue_window(id_str, center)
    }

    fn timeline(&self, r: &TimelineReport<'_>) -> bool {
        if id::is_online_rk(r.rating_key) {
            return playback::record_timeline(r);
        }
        self.inner.timeline(r)
    }

    fn transcode_decision(&self, spec: &TranscodeSpec<'_>) -> Option<MediaContainer> {
        self.inner.transcode_decision(spec)
    }
    fn transcode_start_url(&self, spec: &TranscodeSpec<'_>) -> Option<StreamUrl> {
        self.inner.transcode_start_url(spec)
    }
    fn conversion_keeps_file_time(&self) -> bool {
        self.inner.conversion_keeps_file_time()
    }
    fn runs_watch_party(&self) -> bool {
        self.inner.runs_watch_party()
    }
    fn video_transcoding_off(&self) -> bool {
        self.inner.video_transcoding_off()
    }
    fn refresh_video_transcoding(&self) {
        self.inner.refresh_video_transcoding()
    }
    fn conversion_carries_subtitles(&self) -> bool {
        self.inner.conversion_carries_subtitles()
    }
    fn transcode_stop(&self, session: &str) -> bool {
        self.inner.transcode_stop(session)
    }
    fn transcode_session_present(&self, session: &str) -> Option<bool> {
        self.inner.transcode_session_present(session)
    }
    fn transcode_resource_reconciled(&self, session: &str) -> Option<bool> {
        self.inner.transcode_resource_reconciled(session)
    }

    fn live_tv_dvrs(&self) -> (Option<i32>, Option<Vec<Dvr>>) {
        self.inner.live_tv_dvrs()
    }
    fn epg_channels(&self, epg: &str) -> (Option<i32>, Option<Vec<EpgChannel>>) {
        self.inner.epg_channels(epg)
    }
    fn epg_guide(&self, epg: &str, now: i64, until: i64) -> Option<Vec<Metadata>> {
        self.inner.epg_guide(epg, now, until)
    }
    fn tune(
        &self,
        off: &plx_base::task::OffFrame,
        dvr: &str,
        channel: &str,
        playback: &str,
    ) -> TuneOutcome {
        self.inner.tune(off, dvr, channel, playback)
    }
    fn live_part(
        &self,
        off: &plx_base::task::OffFrame,
        session: &LiveSession,
        playback: &str,
    ) -> Option<LivePlay> {
        self.inner.live_part(off, session, playback)
    }
    fn live_timeline(
        &self,
        session: &LiveSession,
        state: TimelineState,
        watched_ms: i64,
        playback: &str,
    ) -> bool {
        self.inner.live_timeline(session, state, watched_ms, playback)
    }

    fn favorite_mark(&self, rating_key: &str) -> Option<bool> {
        if id::is_online_rk(rating_key) {
            return None;
        }
        self.inner.favorite_mark(rating_key)
    }
    fn set_favorite_mark(&self, rating_key: &str, favourite: bool) {
        if !id::is_online_rk(rating_key) {
            self.inner.set_favorite_mark(rating_key, favourite);
        }
    }
    fn take_favorite_landed(&self) -> bool {
        self.inner.take_favorite_landed()
    }
    fn playlists(&self) -> Option<&'static dyn Playlists> {
        self.inner.playlists()
    }
    fn media_deletion_allowed(&self) -> Option<Option<bool>> {
        self.inner.media_deletion_allowed()
    }
    fn delete_item(
        &self,
        rating_key: &str,
        admitted: &mut dyn FnMut() -> bool,
    ) -> Option<DeleteResult> {
        if id::is_online_rk(rating_key) {
            return None;
        }
        self.inner.delete_item(rating_key, admitted)
    }
    fn take_remote_keys(&self) -> Vec<String> {
        self.inner.take_remote_keys()
    }
    fn allow_remote_control(&self, allowed: bool) {
        self.inner.allow_remote_control(allowed)
    }
    fn end_session(&self) {
        self.inner.end_session()
    }
    fn signed_in_user(&self) -> Option<(String, String)> {
        self.inner.signed_in_user()
    }
    fn signed_in_generation(&self) -> u32 {
        self.inner.signed_in_generation()
    }
    fn notifications(
        &self,
        off: &plx_base::task::OffFrame,
        cancel: &AtomicBool,
        on: &mut dyn FnMut(Notification),
    ) -> NotifyEnd {
        self.inner.notifications(off, cancel, on)
    }
    fn audio_preferences(&self) -> Result<AudioPreferences, PreferenceError> {
        self.inner.audio_preferences()
    }
    fn save_audio_preferences(
        &self,
        previous: &AudioPreferences,
        next: &AudioPreferences,
    ) -> Result<AudioPreferences, PreferenceError> {
        self.inner.save_audio_preferences(previous, next)
    }
    fn marker_access(&self) -> Result<MarkerAccess, PreferenceError> {
        self.inner.marker_access()
    }
}
