//! TorrServer direct-play state, `Media`/`Stream` synthesis (with DV Profile 7 FEL and
//! FinNative's on-TV audio converter metadata), PlayQueue synthesis, and `TimelineReport` sync.

use super::id::{self, OnlineId};
use super::models::{OnlineCard, OnlineProgressEntry, OnlineRelease, PlaybackDecl};
use super::progress;
use plx_plex::plex::{
    Media, MediaContainer, MediaId, MediaPart, Metadata, Stream, StreamUrl, TimelineReport,
    TimelineState,
};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Debug)]
pub struct ProbedTrack {
    pub id: i64,
    pub stream_type: i64,
    pub index: i64,
    pub codec: String,
    pub language: String,
    pub language_code: String,
    pub language_tag: String,
    pub channels: i64,
    pub audio_channel_layout: String,
    pub bitrate: i64,
    pub sampling_rate: i64,
    pub title: String,
    pub is_default: bool,
}

impl ProbedTrack {
    fn to_plex_stream(&self, decision: &str, selected: bool) -> Stream {
        Stream {
            id: self.id,
            stream_type: self.stream_type,
            index: self.index,
            codec: self.codec.clone(),
            decision: decision.to_owned(),
            language: self.language.clone(),
            language_code: self.language_code.clone(),
            language_tag: self.language_tag.clone(),
            channels: self.channels,
            audio_channel_layout: self.audio_channel_layout.clone(),
            bitrate: self.bitrate,
            sampling_rate: self.sampling_rate,
            title: self.title.clone(),
            is_default: i64::from(self.is_default),
            selected: i64::from(selected),
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug)]
pub struct ActiveStream {
    pub rk: String,
    pub progress_key: String,
    pub stream_url: String,
    pub decl: PlaybackDecl,
    pub size_bytes: i64,
    pub duration_ms: i64,
    pub title: String,
    pub title_ru: String,
    pub year: Option<i32>,
    pub poster: String,
    pub backdrop: String,
    pub overview: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub episode_title: String,
    pub still: String,
    pub torrent_hash: String,
    pub file_id: Option<i32>,
    pub release_title: String,
    pub release_json: String,
    pub probed_audio: Vec<ProbedTrack>,
    pub probed_subs: Vec<ProbedTrack>,
}

static ACTIVE: LazyLock<Mutex<HashMap<String, ActiveStream>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Arm a prepared TorrServer stream for `rk` so FinNative's native player plays it directly.
pub fn arm(stream: ActiveStream) {
    let rk = stream.rk.clone();
    ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(rk, stream);
}

/// Record real audio & subtitle tracks probed by the demuxer for an active online stream,
/// so subsequent `mde_decision` calls (e.g. audio track switching) expose exact codecs & channels.
pub fn set_probed_tracks(rk: &str, audio: Vec<ProbedTrack>, subs: Vec<ProbedTrack>) {
    if let Ok(mut map) = ACTIVE.lock() {
        if let Some(a) = map.get_mut(rk) {
            if !audio.is_empty() {
                a.probed_audio = audio;
            }
            a.probed_subs = subs;
        }
    }
}

/// Build and arm an [`ActiveStream`] from a chosen release + prepared TorrServer file URL.
#[allow(clippy::too_many_arguments)]
pub fn arm_from_release(
    rk: &str,
    card: &OnlineCard,
    release: &OnlineRelease,
    torrent_hash: String,
    file_id: Option<i32>,
    file_size: u64,
    stream_url: String,
    season: Option<i32>,
    episode: Option<i32>,
    episode_title: String,
    still: String,
    duration_ms: i64,
) {
    let progress_key = format!("{}:{}", card.kind.as_str(), card.tmdb_id);
    let release_json = serde_json::to_string(&release.raw).unwrap_or_default();
    let decl = release.playback_decl();
    let size_bytes = if file_size > 0 {
        file_size as i64
    } else {
        release.size as i64
    };
    let active = ActiveStream {
        rk: rk.to_owned(),
        progress_key: progress_key.clone(),
        stream_url: stream_url.clone(),
        decl,
        size_bytes,
        duration_ms,
        title: card.title.clone(),
        title_ru: card.title_ru.clone(),
        year: card.year,
        poster: card.poster.clone(),
        backdrop: card.backdrop.clone(),
        overview: card.overview.clone(),
        season,
        episode,
        episode_title: episode_title.clone(),
        still: still.clone(),
        torrent_hash: torrent_hash.clone(),
        file_id,
        release_title: release.title.clone(),
        release_json: release_json.clone(),
        probed_audio: Vec::new(),
        probed_subs: Vec::new(),
    };
    arm(active);

    // Remember the selected stream URL immediately (preserving existing position_ms if any).
    let prev = progress::get(&progress_key);
    let pos = prev
        .as_ref()
        .filter(|p| p.season == season && p.episode == episode)
        .map_or(0, |p| p.position_ms);
    progress::record(OnlineProgressEntry {
        key: progress_key,
        kind: card.kind,
        tmdb_id: card.tmdb_id,
        title: card.title.clone(),
        title_ru: card.title_ru.clone(),
        year: card.year,
        poster: card.poster.clone(),
        backdrop: card.backdrop.clone(),
        overview: card.overview.clone(),
        season,
        episode,
        episode_title,
        still,
        position_ms: pos,
        duration_ms: duration_ms.max(prev.as_ref().map_or(0, |p| p.duration_ms)),
        watched: false,
        torrent_hash,
        file_id,
        stream_url,
        release_title: release.title.clone(),
        release_json,
        updated_at: progress::now_unix_secs(),
    });
}

/// Look up an armed stream for `rk`, falling back to a saved `OnlineProgressEntry` with a
/// known TorrServer `stream_url` (for Continue Watching / Resume).
pub fn get_or_restore(rk: &str) -> Option<ActiveStream> {
    if let Some(a) = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).get(rk).cloned() {
        return Some(a);
    }
    let id = OnlineId::parse_rk(rk)?;
    let p = progress::get(&id.progress_key())?;
    if p.stream_url.is_empty() {
        return None;
    }
    // For episodes, only reuse the saved stream URL if it matches that exact episode.
    if let OnlineId::Episode { season, episode, .. } = id {
        if p.season != Some(season) || p.episode != Some(episode) {
            return None;
        }
    }
    let decl = serde_json::from_str::<Value>(&p.release_json)
        .ok()
        .and_then(|v| OnlineRelease::from_json(&v))
        .map(|r| r.playback_decl())
        .unwrap_or(PlaybackDecl {
            vcodec: "hevc".into(),
            acodec: "eac3".into(),
            is_4k: false,
            dovi_profile: 0,
            has_hdr10: false,
            atmos: false,
            container: "mkv".into(),
        });
    let active = ActiveStream {
        rk: rk.to_owned(),
        progress_key: p.key,
        stream_url: p.stream_url,
        decl,
        size_bytes: 0,
        duration_ms: p.duration_ms,
        title: p.title,
        title_ru: p.title_ru,
        year: p.year,
        poster: p.poster,
        backdrop: p.backdrop,
        overview: p.overview,
        season: p.season,
        episode: p.episode,
        episode_title: p.episode_title,
        still: p.still,
        torrent_hash: p.torrent_hash,
        file_id: p.file_id,
        release_title: p.release_title,
        release_json: p.release_json,
        probed_audio: Vec::new(),
        probed_subs: Vec::new(),
    };
    arm(active.clone());
    Some(active)
}

/// True when `rk` already has an armed or persisted TorrServer stream ready to play immediately.
pub fn has_ready_stream(rk: &str) -> bool {
    get_or_restore(rk).is_some()
}

/// Build the `Media` model entry for an online item (used by `metadata` and `mde_decision`).
pub fn media_for(rk: &str, duration_ms: i64, decision: Option<&str>) -> Media {
    media_for_selected(rk, duration_ms, decision, 0, 0)
}

pub fn media_for_selected(
    rk: &str,
    duration_ms: i64,
    decision: Option<&str>,
    sel_audio_id: i64,
    sel_sub_id: i64,
) -> Media {
    let active = get_or_restore(rk);
    let has_active = active.is_some();
    let (decl, size, dur, title, probed_audio, probed_subs) = match active {
        Some(a) => (
            a.decl,
            a.size_bytes,
            if a.duration_ms > 0 { a.duration_ms } else { duration_ms },
            a.release_title,
            a.probed_audio,
            a.probed_subs,
        ),
        None => (
            PlaybackDecl {
                vcodec: "hevc".into(),
                acodec: "eac3".into(),
                is_4k: false,
                dovi_profile: 0,
                has_hdr10: false,
                atmos: false,
                container: "mkv".into(),
            },
            0,
            duration_ms,
            String::new(),
            Vec::new(),
            Vec::new(),
        ),
    };

    let (width, height, res) = if !has_active {
        (0, 0, "")
    } else if decl.is_4k {
        (3840, 2160, "4k")
    } else {
        (1920, 1080, "1080")
    };
    let dovi_present = i64::from(decl.dovi_profile > 0);
    let dovi_el_present = i64::from(decl.dovi_profile == 7);
    let dovi_bl_compat = match decl.dovi_profile {
        5 => 0,
        7 => 6,
        8 | 10 => 1,
        _ => 0,
    };
    let color_trc = if decl.has_hdr10 || decl.dovi_profile == 7 || decl.dovi_profile == 8 {
        "smpte2084"
    } else {
        ""
    };
    let dec = decision.unwrap_or("");
    let video_stream = Stream {
        id: 1,
        stream_type: 1,
        index: 0,
        codec: decl.vcodec.clone(),
        width,
        height,
        decision: dec.to_owned(),
        frame_rate: 23.976,
        color_trc: color_trc.to_owned(),
        dovi_present,
        dovi_profile: i64::from(decl.dovi_profile),
        dovi_bl_compat_id: dovi_bl_compat,
        dovi_el_present,
        dovi_bl_present: dovi_present,
        dovi_rpu_present: dovi_present,
        bit_depth: if decl.has_hdr10 || dovi_present != 0 { 10 } else { 8 },
        is_default: 1,
        selected: 1,
        ..Default::default()
    };

    let mut streams = vec![video_stream];
    let mut media_audio_codec = decl.acodec.clone();
    let mut media_audio_channels = 6i64;

    if !probed_audio.is_empty() {
        let pick_id = if sel_audio_id > 0 && probed_audio.iter().any(|s| s.id == sel_audio_id) {
            sel_audio_id
        } else {
            probed_audio[0].id
        };
        for s in &probed_audio {
            let selected = s.id == pick_id;
            if selected {
                if !s.codec.is_empty() {
                    media_audio_codec = s.codec.clone();
                }
                if s.channels > 0 {
                    media_audio_channels = s.channels;
                }
            }
            streams.push(s.to_plex_stream(dec, selected));
        }
        for s in &probed_subs {
            let selected = sel_sub_id > 0 && s.id == sel_sub_id;
            streams.push(s.to_plex_stream(dec, selected));
        }
    } else if has_active {
        let audio_profile = if decl.atmos {
            "dolby digital plus + dolby atmos"
        } else {
            ""
        };
        streams.push(Stream {
            id: 2,
            stream_type: 2,
            index: 1,
            codec: decl.acodec.clone(),
            decision: dec.to_owned(),
            language: "Russian".to_owned(),
            language_code: "rus".to_owned(),
            language_tag: "ru".to_owned(),
            channels: 6,
            sampling_rate: 48_000,
            audio_channel_layout: "5.1(side)".to_owned(),
            profile: audio_profile.to_owned(),
            is_default: 1,
            selected: 1,
            ..Default::default()
        });
    }

    let part_id = id::stable_i64(rk);
    let part = MediaPart {
        id: part_id,
        duration: dur,
        key: id::part_key_for(rk, &decl.container),
        decision: dec.to_owned(),
        file: title.clone(),
        size,
        container: decl.container.clone(),
        stream: streams,
    };

    Media {
        id: MediaId(part_id),
        selected: decision.is_some(),
        audio_channels: media_audio_channels,
        title,
        video_codec: decl.vcodec,
        audio_codec: media_audio_codec,
        width,
        height,
        video_resolution: res.to_owned(),
        container: decl.container,
        part: vec![part],
        ..Default::default()
    }
}

/// Answer `Backend::mde_decision` for an online item with `directplay` on its armed TorrServer stream.
pub fn mde_decision(
    rk: &str,
    mut meta: Metadata,
    audio_stream_id: i64,
    subtitle_stream_id: i64,
) -> MediaContainer {
    let dur = meta.duration;
    meta.media = vec![media_for_selected(
        rk,
        dur,
        Some("directplay"),
        audio_stream_id,
        subtitle_stream_id,
    )];
    MediaContainer {
        size: 1,
        total_size: 1,
        general_decision_code: Some(1000),
        direct_play_decision_code: Some(1000),
        metadata: vec![meta],
        ..Default::default()
    }
}

/// Answer `Backend::direct_play_url` for a `/vl/stream/{rk}.<ext>` part key.
pub fn direct_play_url(part_key: &str) -> Option<StreamUrl> {
    let rk = id::rk_from_part_key(part_key)?;
    let active = get_or_restore(rk)?;
    if active.stream_url.is_empty() {
        return None;
    }
    Some(StreamUrl::parse(&active.stream_url))
}

/// Build a single-item `PlayQueue` container for an online playback item.
pub fn play_queue(mut meta: Metadata) -> MediaContainer {
    let qid = id::stable_i64(&meta.rating_key);
    meta.play_queue_item_id = qid;
    MediaContainer {
        size: 1,
        total_size: 1,
        play_queue_id: qid,
        play_queue_selected_item_id: qid,
        play_queue_version: 1,
        play_queue_total_count: 1,
        play_queue_selected_item_offset: 0,
        metadata: vec![meta],
        ..Default::default()
    }
}

/// Record playback progress reported by FinNative's native player (`Backend::timeline`).
pub fn record_timeline(r: &TimelineReport<'_>) -> bool {
    let Some(oid) = OnlineId::parse_rk(r.rating_key) else {
        return false;
    };
    let active = get_or_restore(r.rating_key);
    let progress_key = oid.progress_key();
    let watched = r.duration_ms > 0 && r.time_ms >= (r.duration_ms * 9) / 10;
    let should_save = matches!(r.state, TimelineState::Paused | TimelineState::Stopped)
        || r.time_ms >= 15_000
        || watched;
    if !should_save {
        return true;
    }

    let entry = match active {
        Some(a) => OnlineProgressEntry {
            key: progress_key,
            kind: oid.kind(),
            tmdb_id: oid.tmdb_id(),
            title: a.title,
            title_ru: a.title_ru,
            year: a.year,
            poster: a.poster,
            backdrop: a.backdrop,
            overview: a.overview,
            season: oid.season().or(a.season),
            episode: oid.episode().or(a.episode),
            episode_title: a.episode_title,
            still: a.still,
            position_ms: r.time_ms.max(0),
            duration_ms: r.duration_ms.max(a.duration_ms),
            watched,
            torrent_hash: a.torrent_hash,
            file_id: a.file_id,
            stream_url: a.stream_url,
            release_title: a.release_title,
            release_json: a.release_json,
            updated_at: progress::now_unix_secs(),
        },
        None => OnlineProgressEntry {
            key: progress_key,
            kind: oid.kind(),
            tmdb_id: oid.tmdb_id(),
            season: oid.season(),
            episode: oid.episode(),
            position_ms: r.time_ms.max(0),
            duration_ms: r.duration_ms.max(0),
            watched,
            updated_at: progress::now_unix_secs(),
            ..Default::default()
        },
    };
    progress::record(entry);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchosen_online_item_has_no_stub_audio_and_probed_tracks_drive_mde() {
        let rk = "766c61726d393939393939";
        let pre = media_for(rk, 7_200_000, None);
        assert_eq!(pre.part[0].stream.len(), 1, "unchosen item must omit stub audio");

        arm(ActiveStream {
            rk: rk.to_owned(),
            progress_key: "movie:999999".into(),
            stream_url: "http://127.0.0.1:8090/stream/test.mkv".into(),
            decl: PlaybackDecl {
                vcodec: "hevc".into(),
                acodec: "ac3".into(),
                is_4k: true,
                dovi_profile: 0,
                has_hdr10: true,
                atmos: false,
                container: "mkv".into(),
            },
            size_bytes: 1_000_000,
            duration_ms: 7_200_000,
            title: "Test".into(),
            title_ru: "Тест".into(),
            year: Some(2026),
            poster: String::new(),
            backdrop: String::new(),
            overview: String::new(),
            season: None,
            episode: None,
            episode_title: String::new(),
            still: String::new(),
            torrent_hash: "abc".into(),
            file_id: Some(1),
            release_title: "Test.mkv".into(),
            release_json: String::new(),
            probed_audio: Vec::new(),
            probed_subs: Vec::new(),
        });

        set_probed_tracks(
            rk,
            vec![
                ProbedTrack {
                    id: 2,
                    stream_type: 2,
                    index: 1,
                    codec: "ac3".into(),
                    language: "Русский".into(),
                    language_code: "rus".into(),
                    language_tag: "ru".into(),
                    channels: 6,
                    audio_channel_layout: "5.1(side)".into(),
                    bitrate: 640,
                    sampling_rate: 48_000,
                    title: "Dub".into(),
                    is_default: true,
                },
                ProbedTrack {
                    id: 3,
                    stream_type: 2,
                    index: 2,
                    codec: "dca".into(),
                    language: "English".into(),
                    language_code: "eng".into(),
                    language_tag: "en".into(),
                    channels: 8,
                    audio_channel_layout: "7.1".into(),
                    bitrate: 1509,
                    sampling_rate: 48_000,
                    title: "Original DTS-HD".into(),
                    is_default: false,
                },
            ],
            vec![ProbedTrack {
                id: 1000,
                stream_type: 3,
                index: 3,
                codec: "srt".into(),
                language: "Русский".into(),
                language_code: "rus".into(),
                language_tag: "ru".into(),
                channels: 0,
                audio_channel_layout: String::new(),
                bitrate: 0,
                sampling_rate: 0,
                title: "Forced".into(),
                is_default: false,
            }],
        );

        let mc = mde_decision(rk, Metadata { duration: 7_200_000, ..Default::default() }, 3, 1000);
        let m = &mc.metadata[0].media[0];
        assert_eq!(m.audio_codec, "dca");
        assert_eq!(m.audio_channels, 8);
        assert_eq!(m.part[0].stream.len(), 4);
        assert_eq!(m.part[0].stream[1].selected, 0);
        assert_eq!(m.part[0].stream[2].selected, 1);
        assert_eq!(m.part[0].stream[3].selected, 1);
    }
}
