//! Wide frosted-glass release & file picker modal (`FinArg::OnlineReleases`),
//! presented over `DetailScreen` for Videolibarr online titles and Jellyfin library titles.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::ffi::CString;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use plx_machine::machine::{
    Canon, Cx, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled, Host, InputKind, Key,
    LogicalState, Machine, Measure, NavOp, ScreenEvent,
};
use plx_machine::present::Provenance;
use plx_ui::a11y::{A11y, A11yPath, Role, Seg};
use plx_ui::consts::{SCR_H, SCR_W};
use plx_ui::frame::Budget;
use plx_ui::label::{HAlign, Label, VAlign};
use plx_ui::screen::{
    Activate, At, AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, Focusable, GroupKind, GroupSpec,
    Hover, Placed, RenderStrategy, Screen, Scrim, Seat, Step, Stop,
};
use plx_ui::table::{Badge, Row, Section, TableView};
use plx_ui::theme;
use plx_ui::widgets::{self, Ground, SelMark, Spinner, StripLay, TabGround, TabStrip};
use plx_ui::{Env, Rect, View};
use plx_videolibarr::videolibarr::{
    api::{self, ReleaseVoices},
    backend, id,
    models::{OnlineCard, OnlineKind, OnlineRelease, PreparedStream, StreamFile},
    playback,
};

use super::RELEASES_WORD;
use crate::registry::{AppArg, AppFx, AppLike, ContentReq, OnlineReleasesArg, PlayIntent};

pub trait ReleasesHost: AppLike + Host<Arg = AppArg, Elem = u32> {}
impl<H: AppLike + Host<Arg = AppArg, Elem = u32>> ReleasesHost for H {}

const PANEL_W: f32 = 1760.0;
const PANEL_H: f32 = 920.0;
const PANEL_RAD: f32 = 22.0;
const PAD_X: f32 = 36.0;
const CONTENT_INSET: f32 = 24.0;
const HEADER_H: f32 = 82.0;
const CONTROLS_H: f32 = 68.0;
const FOOTER_H: f32 = 20.0;
const STRIP_H: f32 = 40.0;
const STRIP_GAP: f32 = 6.0;
const TRACK_PAD: f32 = 4.0;

const GROUP_TOP_CONTROLS: GroupId = GroupId(0);
const GROUP_LIST: GroupId = GroupId(1);
const GROUP_MODE: GroupId = GroupId(2);

const ELEM_FILTER_ALL: u32 = 10;
const ELEM_FILTER_4K: u32 = 11;
const ELEM_FILTER_1080P: u32 = 12;
const ELEM_FILTER_HDR: u32 = 13;
const ELEM_SORT_SCORE: u32 = 15;
const ELEM_SORT_SEEDS: u32 = 16;
const ELEM_SORT_NEWEST: u32 = 17;
const ELEM_MODE_WATCH: u32 = 20;
const ELEM_MODE_DOWNLOAD: u32 = 21;
const ELEM_ROW_BASE: u32 = 1000;

const MAX_VOICE_INFLIGHT: usize = 3;
const INITIAL_VOICE_PREFETCH: usize = 10;
const VOICE_FOCUS_DWELL_S: f32 = 0.18;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ReleaseFilter {
    All,
    Uhd4k,
    FullHd,
    Hdr,
}

impl ReleaseFilter {
    fn from_elem(e: u32) -> Option<Self> {
        match e {
            ELEM_FILTER_ALL => Some(Self::All),
            ELEM_FILTER_4K => Some(Self::Uhd4k),
            ELEM_FILTER_1080P => Some(Self::FullHd),
            ELEM_FILTER_HDR => Some(Self::Hdr),
            _ => None,
        }
    }

    fn index(self) -> i32 {
        match self {
            Self::All => 0,
            Self::Uhd4k => 1,
            Self::FullHd => 2,
            Self::Hdr => 3,
        }
    }

    fn code(self) -> u8 {
        self.index() as u8
    }

    fn matches(self, rel: &OnlineRelease) -> bool {
        match self {
            Self::All => true,
            Self::Uhd4k => rel.is_4k(),
            Self::FullHd => rel.is_1080p(),
            Self::Hdr => rel.has_hdr(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ReleaseSort {
    Score,
    Seeds,
    Newest,
}

impl ReleaseSort {
    fn from_elem(e: u32) -> Option<Self> {
        match e {
            ELEM_SORT_SCORE => Some(Self::Score),
            ELEM_SORT_SEEDS => Some(Self::Seeds),
            ELEM_SORT_NEWEST => Some(Self::Newest),
            _ => None,
        }
    }

    fn index(self) -> i32 {
        match self {
            Self::Score => 0,
            Self::Seeds => 1,
            Self::Newest => 2,
        }
    }

    fn code(self) -> u8 {
        self.index() as u8
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ActionMode {
    Watch,
    Download,
}

impl ActionMode {
    fn index(self) -> i32 {
        match self {
            Self::Watch => 0,
            Self::Download => 1,
        }
    }

    fn code(self) -> u8 {
        self.index() as u8
    }
}

enum WorkerMsg {
    ReleasesLoaded {
        card: OnlineCard,
        releases: Vec<OnlineRelease>,
    },
    ReleasesError(String),
    VoicesLoaded {
        idx: usize,
        voices: ReleaseVoices,
    },
    VoicesFailed {
        idx: usize,
    },
    StreamPrepared {
        release: OnlineRelease,
        prepared: PreparedStream,
    },
    ActionError(String),
    DownloadSent(String),
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_else(|_| CString::new("").unwrap())
}

fn fmt_bytes(b: u64) -> String {
    if b == 0 {
        return String::new();
    }
    let gb = (b as f64) / (1024.0 * 1024.0 * 1024.0);
    if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        let mb = (b as f64) / (1024.0 * 1024.0);
        format!("{mb:.0} MB")
    }
}

fn release_headline(rel: &OnlineRelease) -> String {
    let voices = rel.voices_line();
    let core = if !voices.is_empty() {
        voices
    } else {
        rel.title.clone()
    };
    if let Some(scope) = rel.series_scope_label() {
        format!("{scope} \u{b7} {core}")
    } else {
        core
    }
}

fn release_subline(rel: &OnlineRelease) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !rel.indexer.is_empty() {
        parts.push(rel.indexer.clone());
    }
    let sz = rel.size_label();
    if !sz.is_empty() {
        parts.push(sz);
    }
    parts.push(format!("Сиды {}", rel.seeders));
    parts.push(format!("Пиры {}", rel.leechers));
    if let Some(dt) = rel.publish_date_label() {
        parts.push(dt);
    }
    parts.push(rel.playback_mode_label().to_owned());
    parts.join(" \u{b7} ")
}

fn panel_rect() -> Rect {
    Rect::new(
        (SCR_W - PANEL_W) * 0.5,
        (SCR_H - PANEL_H) * 0.5,
        PANEL_W,
        PANEL_H,
    )
}

fn content_span() -> (f32, f32) {
    let p = panel_rect();
    let left = p.x + PAD_X + CONTENT_INSET;
    let right = p.x + p.w - PAD_X - CONTENT_INSET;
    (left, right)
}

fn table_rect() -> Rect {
    let p = panel_rect();
    let top = p.y + HEADER_H + CONTROLS_H + 4.0;
    Rect::new(
        p.x + PAD_X,
        top,
        p.w - 2.0 * PAD_X,
        (p.y + p.h - FOOTER_H - top).max(200.0),
    )
}

fn segmented_track_rect(lays: &[StripLay], top: f32) -> Option<Rect> {
    let first = widgets::strip_pill_rect(lays.first()?, top, STRIP_H);
    let last = widgets::strip_pill_rect(lays.last()?, top, STRIP_H);
    Some(Rect::new(
        first.x - TRACK_PAD,
        top - TRACK_PAD,
        last.x + last.w - first.x + 2.0 * TRACK_PAD,
        STRIP_H + 2.0 * TRACK_PAD,
    ))
}

fn strip_total_w(lays: &[StripLay]) -> f32 {
    segmented_track_rect(lays, 0.0).map_or(0.0, |r| r.w)
}

fn draw_segmented_track(p: plx_ui::Painter, lays: &[StripLay], top: f32) {
    if let Some(tr) = segmented_track_rect(lays, top) {
        let rad = tr.h * 0.5;
        p.rrect(tr, rad, rad, [1.0, 1.0, 1.0, 0.065]);
    }
}

fn draw_hairline(p: plx_ui::Painter, y: f32) {
    let (left, right) = content_span();
    p.rect(
        Rect::new(left, y, (right - left).max(0.0), 1.5),
        0.0,
        [1.0, 1.0, 1.0, 0.09],
        [1.0, 1.0, 1.0, 0.09],
        0.0,
    );
}

pub struct OnlineReleasesScreen {
    entry: EntryId,
    arg: OnlineReleasesArg,
    card: Option<OnlineCard>,
    releases: Vec<OnlineRelease>,
    visible_idx: Vec<usize>,
    filter: ReleaseFilter,
    sort: ReleaseSort,
    mode: ActionMode,
    files: Option<(OnlineRelease, PreparedStream)>,
    table: TableView,
    filter_strip: TabStrip,
    sort_strip: TabStrip,
    mode_strip: TabStrip,
    spin_ms: u32,
    loading: bool,
    busy_text: Option<String>,
    banner: Option<(String, bool)>,
    voice_pending: Vec<bool>,
    voice_done: Vec<bool>,
    voice_queue: VecDeque<usize>,
    voice_inflight: usize,
    focus_dwell_idx: Option<usize>,
    focus_dwell_elapsed: f32,
    seat_first_row: bool,
    tx: Sender<WorkerMsg>,
    rx: Receiver<WorkerMsg>,
}

impl OnlineReleasesScreen {
    pub fn new(entry: EntryId, arg: OnlineReleasesArg) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut table = TableView::new();
        table.tall_rows(true);
        let screen = Self {
            entry,
            arg,
            card: None,
            releases: Vec::new(),
            visible_idx: Vec::new(),
            filter: ReleaseFilter::All,
            sort: ReleaseSort::Score,
            mode: ActionMode::Watch,
            files: None,
            table,
            filter_strip: TabStrip::new(),
            sort_strip: TabStrip::new(),
            mode_strip: TabStrip::new(),
            spin_ms: 0,
            loading: true,
            busy_text: None,
            banner: None,
            voice_pending: Vec::new(),
            voice_done: Vec::new(),
            voice_queue: VecDeque::new(),
            voice_inflight: 0,
            focus_dwell_idx: None,
            focus_dwell_elapsed: 0.0,
            seat_first_row: false,
            tx,
            rx,
        };
        screen.spawn_search();
        screen
    }

    fn key(&self, elem: u32) -> FocusKey<u32> {
        FocusKey {
            entry: self.entry,
            elem,
        }
    }

    fn spawn_search(&self) {
        let tx = self.tx.clone();
        let arg = self.arg.clone();
        let _ = plx_base::task::spawn_small("vl-releases", move || {
            let Some(card) = backend::resolve_card_for_rk(
                &arg.rk,
                &arg.title,
                arg.year,
                arg.is_series,
            ) else {
                let _ = tx.send(WorkerMsg::ReleasesError(
                    "Не удалось определить TMDB ID для поиска раздач".into(),
                ));
                return;
            };
            match api::search_releases(&card, arg.season, arg.episode) {
                Ok(releases) => {
                    let _ = tx.send(WorkerMsg::ReleasesLoaded { card, releases });
                }
                Err(e) => {
                    let _ = tx.send(WorkerMsg::ReleasesError(e.message()));
                }
            }
        });
    }

    fn rebuild_visible(&mut self) {
        self.visible_idx = self
            .releases
            .iter()
            .enumerate()
            .filter(|(_, r)| self.filter.matches(r))
            .map(|(i, _)| i)
            .collect();

        match self.sort {
            ReleaseSort::Score => {}
            ReleaseSort::Seeds => {
                self.visible_idx.sort_by(|&a, &b| {
                    let ra = &self.releases[a];
                    let rb = &self.releases[b];
                    rb.seeders
                        .cmp(&ra.seeders)
                        .then_with(|| rb.score.cmp(&ra.score))
                });
            }
            ReleaseSort::Newest => {
                self.visible_idx.sort_by(|&a, &b| {
                    let ra = &self.releases[a];
                    let rb = &self.releases[b];
                    rb.publish_date
                        .cmp(&ra.publish_date)
                        .then_with(|| rb.seeders.cmp(&ra.seeders))
                });
            }
        }
        self.rebuild_table();
    }

    fn rebuild_table(&mut self) {
        let mut sec = Section::new("");
        if let Some((_, ref prep)) = self.files {
            for f in &prep.files {
                let mut detail_parts: Vec<String> = Vec::new();
                if let (Some(s), Some(e)) = (f.season, f.episode) {
                    detail_parts.push(format!("S{s:02}E{e:02}"));
                }
                let sz = fmt_bytes(f.size);
                if !sz.is_empty() {
                    detail_parts.push(sz);
                }
                let row = Row::new(&f.name)
                    .server_label()
                    .detail(detail_parts.join(" \u{b7} "))
                    .server_detail();
                sec = sec.row(row);
            }
        } else {
            for &idx in &self.visible_idx {
                let rel = &self.releases[idx];
                let mut row = Row::new(release_headline(rel))
                    .server_label()
                    .detail(release_subline(rel))
                    .server_detail();
                if rel.no_ru_audio.is_some() || !rel.is_live() {
                    row = row.dim(true);
                }
                if let Some(src) = rel.source_badge() {
                    row = row.badge(Badge::Text(src.to_owned()));
                }
                if let Some(q) = rel.quality_badge() {
                    row = row.badge(Badge::Text(q.to_owned()));
                }
                row = row.badge(Badge::Text(rel.hdr_badge()));
                sec = sec.row(row);
            }
        }
        let empty = if self.loading {
            "Поиск раздач..."
        } else if self.files.is_some() {
            "Нет видеофайлов в раздаче"
        } else {
            "Раздачи не найдены"
        };
        let count = self.row_count() as i32;
        let next_sel = if count > 0 {
            self.table.sel.clamp(0, count - 1)
        } else {
            0
        };
        self.table.set_sections(vec![sec], next_sel, false);
        self.table.set_empty_text(Some(empty));
    }

    fn row_count(&self) -> usize {
        if let Some((_, ref prep)) = self.files {
            prep.files.len()
        } else {
            self.visible_idx.len()
        }
    }

    fn queue_voice_index(&mut self, idx: usize, front: bool) {
        if idx >= self.releases.len()
            || self.voice_done.get(idx).copied().unwrap_or(true)
            || self.voice_pending.get(idx).copied().unwrap_or(true)
        {
            return;
        }
        if self.voice_queue.contains(&idx) {
            return;
        }
        if front {
            self.voice_queue.push_front(idx);
        } else {
            self.voice_queue.push_back(idx);
        }
    }

    fn queue_voice_window(&mut self, center_vis: usize, radius: usize, front: bool) {
        if self.visible_idx.is_empty() {
            return;
        }
        let lo = center_vis.saturating_sub(radius);
        let hi = (center_vis + radius).min(self.visible_idx.len().saturating_sub(1));
        for vis in lo..=hi {
            let idx = self.visible_idx[vis];
            self.queue_voice_index(idx, front);
        }
    }

    fn pump_voice_queue(&mut self) {
        while self.voice_inflight < MAX_VOICE_INFLIGHT {
            let Some(idx) = self.voice_queue.pop_front() else {
                break;
            };
            if idx >= self.releases.len() || self.voice_done[idx] || self.voice_pending[idx] {
                continue;
            }
            self.voice_pending[idx] = true;
            self.voice_inflight += 1;
            let rel = self.releases[idx].clone();
            let tx = self.tx.clone();
            let _ = plx_base::task::spawn_small("vl-voices", move || {
                match api::fetch_release_voices(&rel) {
                    Ok(voices) => {
                        let _ = tx.send(WorkerMsg::VoicesLoaded { idx, voices });
                    }
                    Err(_) => {
                        let _ = tx.send(WorkerMsg::VoicesFailed { idx });
                    }
                }
            });
        }
    }

    fn launch_file<H: ReleasesHost>(
        &mut self,
        release: &OnlineRelease,
        hash: String,
        file: &StreamFile,
        fx: &mut Effects<'_, H>,
    ) {
        let Some(ref card) = self.card else { return };
        let season = file.season.or(self.arg.season);
        let episode = file.episode.or(self.arg.episode);
        let play_rk = match (card.kind, season, episode) {
            (OnlineKind::Series, Some(s), Some(e)) => id::OnlineId::Episode {
                tmdb_id: card.tmdb_id,
                season: s,
                episode: e,
            }
            .to_rk(),
            _ => id::format_rk(card.kind, card.tmdb_id),
        };
        let show_rk = if card.kind == OnlineKind::Series {
            id::OnlineId::Series {
                tmdb_id: card.tmdb_id,
            }
            .to_rk()
        } else {
            String::new()
        };
        let decl = release.playback_decl();
        playback::arm_from_release(
            &play_rk,
            card,
            release,
            hash,
            Some(file.id),
            file.size,
            file.stream_url.clone(),
            season,
            episode,
            String::new(),
            String::new(),
            0,
        );
        let context = match (season, episode) {
            (Some(s), Some(e)) => format!("S{s:02}E{e:02}"),
            _ => release.title.clone(),
        };
        let play = PlayIntent::Item {
            sid: plx_media::route::item_sid(self.arg.sid),
            rk: play_rk.clone(),
            part: id::part_key_for(&play_rk, &decl.container),
            vcodec: decl.vcodec,
            acodec: decl.acodec,
            title: card.display_title().to_owned(),
            context,
            version: None,
            show_rk,
        };
        let resume_ns = self.arg.resume_ms.max(0) * 1_000_000;
        fx.push(Fx::Nav(NavOp::Pop));
        fx.push(Fx::App(AppFx::Content(ContentReq::Play { play, resume_ns })));
    }

    fn activate_row<H: ReleasesHost>(&mut self, vis_idx: usize, fx: &mut Effects<'_, H>) {
        if self.busy_text.is_some() {
            return;
        }
        if let Some((ref rel, ref prep)) = self.files.clone() {
            if let Some(file) = prep.files.get(vis_idx) {
                self.launch_file(rel, prep.hash.clone(), file, fx);
            }
            return;
        }
        let Some(&idx) = self.visible_idx.get(vis_idx) else {
            return;
        };
        let Some(ref card) = self.card else { return };
        let rel = self.releases[idx].clone();
        let tx = self.tx.clone();
        let card_clone = card.clone();
        let season = self.arg.season;
        let episode = self.arg.episode;

        match self.mode {
            ActionMode::Watch => {
                self.busy_text = Some("Подготовка потока TorrServer...".into());
                self.banner = None;
                let _ = plx_base::task::spawn_small("vl-prepare", move || {
                    match api::prepare_stream(
                        &rel,
                        card_clone.kind,
                        card_clone.display_title(),
                        season,
                        episode,
                    ) {
                        Ok(prepared) => {
                            let _ = tx.send(WorkerMsg::StreamPrepared {
                                release: rel,
                                prepared,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(WorkerMsg::ActionError(e.message()));
                        }
                    }
                });
            }
            ActionMode::Download => {
                self.busy_text = Some("Отправка раздачи в загрузки...".into());
                self.banner = None;
                let title = rel.title.clone();
                let _ = plx_base::task::spawn_small("vl-download", move || {
                    match api::download_release(&card_clone, &rel, season, episode) {
                        Ok(()) => {
                            let _ = tx.send(WorkerMsg::DownloadSent(format!(
                                "Отправлено в загрузки: {title}"
                            )));
                        }
                        Err(e) => {
                            let _ = tx.send(WorkerMsg::ActionError(e.message()));
                        }
                    }
                });
            }
        }
        fx.invalidate(Provenance::Input);
    }

    fn poll_worker<H: ReleasesHost>(&mut self, fx: &mut Effects<'_, H>) {
        let mut dirty = false;
        loop {
            match self.rx.try_recv() {
                Ok(WorkerMsg::ReleasesLoaded { card, releases }) => {
                    self.loading = false;
                    self.card = Some(card);
                    let n = releases.len();
                    self.releases = releases;
                    self.voice_pending = vec![false; n];
                    self.voice_done = vec![false; n];
                    self.voice_queue.clear();
                    self.rebuild_visible();
                    if !self.visible_idx.is_empty() {
                        self.seat_first_row = true;
                        self.table.sel = 0;
                        self.table.list_focused = true;
                    }
                    for i in 0..INITIAL_VOICE_PREFETCH.min(self.visible_idx.len()) {
                        let ridx = self.visible_idx[i];
                        self.queue_voice_index(ridx, false);
                    }
                    self.pump_voice_queue();
                    dirty = true;
                }
                Ok(WorkerMsg::ReleasesError(msg)) => {
                    self.loading = false;
                    self.banner = Some((msg, true));
                    self.rebuild_table();
                    dirty = true;
                }
                Ok(WorkerMsg::VoicesLoaded { idx, voices }) => {
                    self.voice_inflight = self.voice_inflight.saturating_sub(1);
                    if idx < self.releases.len() {
                        self.voice_pending[idx] = false;
                        self.voice_done[idx] = true;
                        let rel = &mut self.releases[idx];
                        if voices.status == "no_ru" {
                            rel.no_ru_audio = Some("Без русской озвучки".into());
                            rel.voices_by_type.clear();
                            rel.ru_groups.clear();
                        } else {
                            if !voices.voices_by_type.is_empty() {
                                rel.voices_by_type = voices.voices_by_type;
                            }
                            if !voices.voices.is_empty() {
                                rel.ru_groups = voices.voices;
                            }
                        }
                        self.rebuild_table();
                    }
                    self.pump_voice_queue();
                    dirty = true;
                }
                Ok(WorkerMsg::VoicesFailed { idx }) => {
                    self.voice_inflight = self.voice_inflight.saturating_sub(1);
                    if idx < self.voice_pending.len() {
                        self.voice_pending[idx] = false;
                        self.voice_done[idx] = true;
                    }
                    self.pump_voice_queue();
                }
                Ok(WorkerMsg::StreamPrepared { release, prepared }) => {
                    self.busy_text = None;
                    if prepared.files.is_empty() {
                        self.banner = Some(("В раздаче не найдены видеофайлы".into(), true));
                    } else if prepared.files.len() == 1 {
                        let f = prepared.files[0].clone();
                        self.launch_file(&release, prepared.hash, &f, fx);
                    } else if let Some(rec_id) = prepared.recommended_file_id {
                        if let Some(f) = prepared.files.iter().find(|f| f.id == rec_id).cloned() {
                            self.launch_file(&release, prepared.hash, &f, fx);
                        } else {
                            self.files = Some((release, prepared));
                            self.rebuild_table();
                        }
                    } else {
                        self.files = Some((release, prepared));
                        self.rebuild_table();
                    }
                    dirty = true;
                }
                Ok(WorkerMsg::ActionError(msg)) => {
                    self.busy_text = None;
                    self.banner = Some((msg, true));
                    dirty = true;
                }
                Ok(WorkerMsg::DownloadSent(msg)) => {
                    self.busy_text = None;
                    self.banner = Some((msg, false));
                    dirty = true;
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        if dirty {
            fx.invalidate(Provenance::Lifecycle);
        }
    }

    fn filter_labels(&self) -> [String; 4] {
        if self.loading || self.releases.is_empty() {
            [
                "Все".to_owned(),
                "4K".to_owned(),
                "1080p".to_owned(),
                "HDR".to_owned(),
            ]
        } else {
            let n_all = self.releases.len();
            let n_4k = self.releases.iter().filter(|r| r.is_4k()).count();
            let n_1080 = self.releases.iter().filter(|r| r.is_1080p()).count();
            let n_hdr = self.releases.iter().filter(|r| r.has_hdr()).count();
            [
                format!("Все ({n_all})"),
                format!("4K ({n_4k})"),
                format!("1080p ({n_1080})"),
                format!("HDR ({n_hdr})"),
            ]
        }
    }

    fn sort_labels() -> [&'static str; 3] {
        ["Скоринг", "Сиды", "Новизна"]
    }

    fn mode_labels() -> [&'static str; 2] {
        ["Смотреть", "Скачать"]
    }

    fn filter_lays(&self, measure: &dyn Measure) -> (f32, Vec<StripLay>) {
        let p = panel_rect();
        let (left, _) = content_span();
        let x = left + TRACK_PAD;
        let y = p.y + HEADER_H + (CONTROLS_H - STRIP_H) * 0.5;
        let lays = widgets::strip_layout_measured(
            self.filter_labels().into_iter(),
            x,
            theme::size::BODY,
            STRIP_GAP,
            measure,
        );
        (y, lays)
    }

    fn sort_lays(measure: &dyn Measure) -> (f32, Vec<StripLay>) {
        let p = panel_rect();
        let (_, right) = content_span();
        let y = p.y + HEADER_H + (CONTROLS_H - STRIP_H) * 0.5;
        let probe = widgets::strip_layout_measured(
            Self::sort_labels().into_iter().map(str::to_owned),
            0.0,
            theme::size::BODY,
            STRIP_GAP,
            measure,
        );
        let x = right - strip_total_w(&probe) + TRACK_PAD;
        let lays = widgets::strip_layout_measured(
            Self::sort_labels().into_iter().map(str::to_owned),
            x,
            theme::size::BODY,
            STRIP_GAP,
            measure,
        );
        (y, lays)
    }

    fn mode_lays(measure: &dyn Measure) -> (f32, Vec<StripLay>) {
        let p = panel_rect();
        let (_, right) = content_span();
        let y = p.y + (HEADER_H - STRIP_H) * 0.5;
        let probe = widgets::strip_layout_measured(
            Self::mode_labels().into_iter().map(str::to_owned),
            0.0,
            theme::size::BODY,
            STRIP_GAP,
            measure,
        );
        let x = right - strip_total_w(&probe) + TRACK_PAD;
        let lays = widgets::strip_layout_measured(
            Self::mode_labels().into_iter().map(str::to_owned),
            x,
            theme::size::BODY,
            STRIP_GAP,
            measure,
        );
        (y, lays)
    }

    fn pill_rect(&self, elem: u32, measure: &dyn Measure) -> Option<Rect> {
        let (y, lays, idx) = match elem {
            ELEM_FILTER_ALL => {
                let (y, l) = self.filter_lays(measure);
                (y, l, 0)
            }
            ELEM_FILTER_4K => {
                let (y, l) = self.filter_lays(measure);
                (y, l, 1)
            }
            ELEM_FILTER_1080P => {
                let (y, l) = self.filter_lays(measure);
                (y, l, 2)
            }
            ELEM_FILTER_HDR => {
                let (y, l) = self.filter_lays(measure);
                (y, l, 3)
            }
            ELEM_SORT_SCORE => {
                let (y, l) = Self::sort_lays(measure);
                (y, l, 0)
            }
            ELEM_SORT_SEEDS => {
                let (y, l) = Self::sort_lays(measure);
                (y, l, 1)
            }
            ELEM_SORT_NEWEST => {
                let (y, l) = Self::sort_lays(measure);
                (y, l, 2)
            }
            ELEM_MODE_WATCH => {
                let (y, l) = Self::mode_lays(measure);
                (y, l, 0)
            }
            ELEM_MODE_DOWNLOAD => {
                let (y, l) = Self::mode_lays(measure);
                (y, l, 1)
            }
            _ => return None,
        };
        let lay = lays.get(idx)?;
        Some(widgets::strip_pill_rect(lay, y, STRIP_H))
    }
}

impl LogicalState for OnlineReleasesScreen {
    fn write(&self, c: &mut Canon) {
        self.arg.write(c);
        c.u8(self.mode.code())
            .u8(self.filter.code())
            .u8(self.sort.code())
            .bool(self.files.is_some())
            .u32(self.table.sel.max(0) as u32)
            .u32(self.row_count() as u32)
            .bool(self.loading || self.busy_text.is_some());
        self.table.write_motion(c);
    }

    fn probe(&self, out: &mut String) {
        out.push_str(RELEASES_WORD);
    }
}

impl<H: ReleasesHost> Machine<H> for OnlineReleasesScreen {
    type Ev = ScreenEvent<H>;

    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                self.poll_worker(fx);
                let dt = t.dt().min(0.05);
                if self.loading || self.busy_text.is_some() {
                    self.spin_ms = self.spin_ms.wrapping_add((dt * 1000.0) as u32);
                    fx.invalidate(Provenance::Lifecycle);
                }
                self.table.update(dt, table_rect().h);
                if let Some(vis) = self.focus_dwell_idx {
                    self.focus_dwell_elapsed += dt;
                    if self.focus_dwell_elapsed >= VOICE_FOCUS_DWELL_S {
                        self.focus_dwell_idx = None;
                        self.queue_voice_window(vis, 4, true);
                        self.pump_voice_queue();
                    }
                }
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                self.seat_first_row = false;
                if to.entry == self.entry && to.elem >= ELEM_ROW_BASE {
                    let row = (to.elem - ELEM_ROW_BASE) as usize;
                    self.table.sel = row as i32;
                    self.table.list_focused = true;
                    self.focus_dwell_idx = Some(row);
                    self.focus_dwell_elapsed = 0.0;
                } else {
                    self.table.list_focused = false;
                }
                fx.invalidate(Provenance::Input);
                Handled::Yes
            }
            ScreenEvent::Activate(elem) => {
                if let Some(f) = ReleaseFilter::from_elem(*elem) {
                    self.filter = f;
                    self.rebuild_visible();
                    fx.invalidate(Provenance::Input);
                } else if let Some(s) = ReleaseSort::from_elem(*elem) {
                    self.sort = s;
                    self.rebuild_visible();
                    fx.invalidate(Provenance::Input);
                } else if *elem == ELEM_MODE_WATCH {
                    self.mode = ActionMode::Watch;
                    fx.invalidate(Provenance::Input);
                } else if *elem == ELEM_MODE_DOWNLOAD {
                    self.mode = ActionMode::Download;
                    fx.invalidate(Provenance::Input);
                } else if *elem >= ELEM_ROW_BASE {
                    let row = (*elem - ELEM_ROW_BASE) as usize;
                    self.activate_row(row, fx);
                }
                Handled::Yes
            }
            ScreenEvent::Input(input) => match &input.kind {
                InputKind::Key { key: Key::Back, edge, .. } if *edge != Edge::Up => {
                    if self.files.is_some() {
                        self.files = None;
                        self.rebuild_table();
                        fx.invalidate(Provenance::Input);
                    } else {
                        fx.push(Fx::Nav(NavOp::Pop));
                    }
                    Handled::Yes
                }
                _ => Handled::No,
            },
            _ => Handled::No,
        }
    }
}

impl<H: ReleasesHost> Focusable<H> for OnlineReleasesScreen {
    fn groups(&self, _cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        let p = panel_rect();
        if self.files.is_none() {
            out.push(GroupSpec {
                id: GROUP_MODE,
                kind: GroupKind::Row { wrap: false },
                seat: Seat::First,
                reachable: AxisMask::BOTH,
                edge: [EdgeRule::Stop, EdgeRule::Geometric, EdgeRule::Stop, EdgeRule::Stop],
                extent: Rect::new(p.x, p.y, p.w, HEADER_H),
                len: 2,
                elem: ElemKind::Bare,
            });
            out.push(GroupSpec {
                id: GROUP_TOP_CONTROLS,
                kind: GroupKind::Row { wrap: false },
                seat: Seat::Nearest,
                reachable: AxisMask::BOTH,
                edge: [EdgeRule::Geometric, EdgeRule::Geometric, EdgeRule::Stop, EdgeRule::Stop],
                extent: Rect::new(p.x, p.y + HEADER_H, p.w, CONTROLS_H),
                len: 7,
                elem: ElemKind::Bare,
            });
        }
        let rows = self.row_count();
        if rows > 0 {
            out.push(GroupSpec {
                id: GROUP_LIST,
                kind: GroupKind::Column,
                seat: Seat::First,
                reachable: AxisMask::BOTH,
                edge: [EdgeRule::Geometric, EdgeRule::Stop, EdgeRule::Stop, EdgeRule::Stop],
                extent: table_rect(),
                len: rows,
                elem: ElemKind::Bare,
            });
        }
    }

    fn group_of(&self, elem: &u32, _: &Cx<'_, H>) -> Option<GroupId> {
        match *elem {
            ELEM_MODE_WATCH | ELEM_MODE_DOWNLOAD => Some(GROUP_MODE),
            ELEM_FILTER_ALL | ELEM_FILTER_4K | ELEM_FILTER_1080P | ELEM_FILTER_HDR
            | ELEM_SORT_SCORE | ELEM_SORT_SEEDS | ELEM_SORT_NEWEST => Some(GROUP_TOP_CONTROLS),
            e if e >= ELEM_ROW_BASE && ((e - ELEM_ROW_BASE) as usize) < self.row_count() => {
                Some(GROUP_LIST)
            }
            _ => None,
        }
    }

    fn neighbour(&self, key: FocusKey<u32>, dir: Dir, _: &Cx<'_, H>) -> Step<u32> {
        let top_order = [
            ELEM_FILTER_ALL,
            ELEM_FILTER_4K,
            ELEM_FILTER_1080P,
            ELEM_FILTER_HDR,
            ELEM_SORT_SCORE,
            ELEM_SORT_SEEDS,
            ELEM_SORT_NEWEST,
        ];
        match (key.elem, dir) {
            (ELEM_MODE_WATCH, Dir::Right) => Step::Move(self.key(ELEM_MODE_DOWNLOAD)),
            (ELEM_MODE_DOWNLOAD, Dir::Left) => Step::Move(self.key(ELEM_MODE_WATCH)),
            (e, Dir::Left) if top_order.contains(&e) => {
                let pos = top_order.iter().position(|&x| x == e).unwrap_or(0);
                if pos > 0 {
                    Step::Move(self.key(top_order[pos - 1]))
                } else {
                    Step::Edge
                }
            }
            (e, Dir::Right) if top_order.contains(&e) => {
                let pos = top_order.iter().position(|&x| x == e).unwrap_or(0);
                if pos + 1 < top_order.len() {
                    Step::Move(self.key(top_order[pos + 1]))
                } else {
                    Step::Edge
                }
            }
            (e, Dir::Up) if e >= ELEM_ROW_BASE => {
                let row = (e - ELEM_ROW_BASE) as usize;
                if row > 0 {
                    Step::Move(self.key(ELEM_ROW_BASE + (row - 1) as u32))
                } else {
                    Step::Edge
                }
            }
            (e, Dir::Down) if e >= ELEM_ROW_BASE => {
                let row = (e - ELEM_ROW_BASE) as usize;
                if row + 1 < self.row_count() {
                    Step::Move(self.key(ELEM_ROW_BASE + (row + 1) as u32))
                } else {
                    Step::Edge
                }
            }
            _ => Step::Edge,
        }
    }

    fn place(&self, elem: &u32, cx: &Cx<'_, H>, _: At) -> Option<Placed> {
        if let Some(r) = self.pill_rect(*elem, cx.measure) {
            return Some(Placed {
                rect: r,
                rest_rect: r,
                clip: panel_rect(),
                index: None,
            });
        }
        if *elem >= ELEM_ROW_BASE {
            let row = (*elem - ELEM_ROW_BASE) as usize;
            if row < self.row_count() {
                let tr = table_rect();
                let r = Rect::new(tr.x, tr.y + (row as f32) * 96.0, tr.w, 96.0);
                return Some(Placed {
                    rect: r,
                    rest_rect: r,
                    clip: tr,
                    index: Some(row as u32),
                });
            }
        }
        None
    }

    fn reconcile(&self, want: FocusKey<u32>, _: &Cx<'_, H>) -> FocusKey<u32> {
        if self.seat_first_row && self.row_count() > 0 {
            return self.key(ELEM_ROW_BASE);
        }
        if want.entry == self.entry {
            if want.elem >= ELEM_ROW_BASE {
                let count = self.row_count();
                if count > 0 {
                    let row = ((want.elem - ELEM_ROW_BASE) as usize).min(count - 1);
                    return self.key(ELEM_ROW_BASE + row as u32);
                }
            } else if self.files.is_none() {
                return want;
            }
        }
        if self.row_count() > 0 {
            self.key(ELEM_ROW_BASE)
        } else {
            self.key(ELEM_FILTER_ALL)
        }
    }

    fn seat(&self, g: GroupId, from: Placed, _: &Cx<'_, H>) -> FocusKey<u32> {
        let p = panel_rect();
        match g {
            GROUP_MODE => self.key(ELEM_MODE_WATCH),
            GROUP_TOP_CONTROLS => {
                if from.rect.x >= p.x + p.w * 0.5 {
                    self.key(ELEM_SORT_SCORE)
                } else {
                    self.key(ELEM_FILTER_ALL)
                }
            }
            _ if self.row_count() > 0 => self.key(ELEM_ROW_BASE),
            _ => self.key(ELEM_FILTER_ALL),
        }
    }

    fn a11y(&self, elem: &u32, _: &Cx<'_, H>) -> Option<A11y<'_>> {
        if *elem >= ELEM_ROW_BASE {
            let row = (*elem - ELEM_ROW_BASE) as usize;
            if row < self.row_count() {
                return Some(A11y::new(A11yPath::new().name("row").index(row), Role::Row));
            }
            return None;
        }
        let word = match *elem {
            ELEM_FILTER_ALL => "filter_all",
            ELEM_FILTER_4K => "filter_4k",
            ELEM_FILTER_1080P => "filter_1080p",
            ELEM_FILTER_HDR => "filter_hdr",
            ELEM_SORT_SCORE => "sort_score",
            ELEM_SORT_SEEDS => "sort_seeds",
            ELEM_SORT_NEWEST => "sort_newest",
            ELEM_MODE_WATCH => "mode_watch",
            ELEM_MODE_DOWNLOAD => "mode_download",
            _ => return None,
        };
        Some(A11y::new(A11yPath::new().name(word), Role::Button))
    }

    fn a11y_elems(&self, g: GroupId, _: &Cx<'_, H>, out: &mut Vec<u32>) {
        match g {
            GROUP_MODE => out.extend([ELEM_MODE_WATCH, ELEM_MODE_DOWNLOAD]),
            GROUP_TOP_CONTROLS => out.extend([
                ELEM_FILTER_ALL,
                ELEM_FILTER_4K,
                ELEM_FILTER_1080P,
                ELEM_FILTER_HDR,
                ELEM_SORT_SCORE,
                ELEM_SORT_SEEDS,
                ELEM_SORT_NEWEST,
            ]),
            GROUP_LIST => {
                for i in 0..self.row_count() {
                    out.push(ELEM_ROW_BASE + i as u32);
                }
            }
            _ => {}
        }
    }

    fn a11y_find(&self, path: &A11yPath, _: &Cx<'_, H>) -> Option<u32> {
        let mut segs = path.segs();
        match (segs.next(), segs.next()) {
            (Some(Seg::Name("row")), Some(Seg::Index(i))) if i < self.row_count() => {
                Some(ELEM_ROW_BASE + i as u32)
            }
            (Some(Seg::Name("filter_all")), None) => Some(ELEM_FILTER_ALL),
            (Some(Seg::Name("filter_4k")), None) => Some(ELEM_FILTER_4K),
            (Some(Seg::Name("filter_1080p")), None) => Some(ELEM_FILTER_1080P),
            (Some(Seg::Name("filter_hdr")), None) => Some(ELEM_FILTER_HDR),
            (Some(Seg::Name("sort_score")), None) => Some(ELEM_SORT_SCORE),
            (Some(Seg::Name("sort_seeds")), None) => Some(ELEM_SORT_SEEDS),
            (Some(Seg::Name("sort_newest")), None) => Some(ELEM_SORT_NEWEST),
            (Some(Seg::Name("mode_watch")), None) => Some(ELEM_MODE_WATCH),
            (Some(Seg::Name("mode_download")), None) => Some(ELEM_MODE_DOWNLOAD),
            _ => None,
        }
    }
}

impl<H: ReleasesHost> Screen<H> for OnlineReleasesScreen {
    fn name(&self) -> &'static str {
        RELEASES_WORD
    }

    fn state(&self) -> &dyn LogicalState {
        self
    }

    fn crumb(&self, _: &Cx<'_, H>) -> Option<Cow<'_, str>> {
        None
    }

    fn scrim(&self) -> Scrim {
        Scrim::dim(theme::underlay::DIM_PANEL)
    }

    fn render(&self) -> RenderStrategy {
        RenderStrategy::Page
    }

    fn prepare(&mut self, _: &mut Budget, _: &Cx<'_, H>) {}

    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        let p = f.painter;
        let panel = panel_rect();
        widgets::panel_ground(p, panel, PANEL_RAD, f.underlay, Ground::Sheet);

        let title = if self.files.is_some() {
            "Выбор файла".to_owned()
        } else {
            let base = self
                .card
                .as_ref()
                .map_or(self.arg.title.as_str(), OnlineCard::display_title);
            match (self.arg.season, self.arg.episode) {
                (Some(s), Some(e)) => format!("{base} \u{b7} S{s:02}E{e:02}"),
                (Some(s), None) => format!("{base} \u{b7} Сезон {s}"),
                _ => base.to_owned(),
            }
        };
        let (content_left, content_right) = content_span();
        let title_c = cstr(&title);
        Label::new(title_c.as_ptr(), theme::size::TITLE, theme::TEXT_PRIMARY)
            .bold()
            .h(HAlign::Left)
            .v(VAlign::Middle)
            .draw(
                p,
                Rect::new(
                    content_left,
                    panel.y + 12.0,
                    (content_right - content_left - 360.0).max(200.0),
                    HEADER_H - 20.0,
                ),
            );
        if self.files.is_some() {
            draw_hairline(p, panel.y + HEADER_H - 1.0);
        }

        let focus_elem = f.focus.current.filter(|k| k.entry == self.entry).map(|k| k.elem);

        if self.files.is_none() {
            let (mode_y, mode_lays) = Self::mode_lays(f.measure);
            let mode_foc = match focus_elem {
                Some(ELEM_MODE_WATCH) => 0,
                Some(ELEM_MODE_DOWNLOAD) => 1,
                _ => -1,
            };
            self.mode_strip.update(
                self.mode.index(),
                mode_foc,
                |i| widgets::strip_span(&mode_lays, i, STRIP_H),
                SelMark::Travels,
                0.016,
            );
            draw_segmented_track(p, &mode_lays, mode_y);
            widgets::draw_strip(
                p,
                &self.mode_strip,
                &mode_lays,
                mode_y,
                STRIP_H,
                0.0,
                TabGround::Tracked { glass: false },
            );

            let (ctrl_y, flays) = self.filter_lays(f.measure);
            let filter_foc = match focus_elem {
                Some(ELEM_FILTER_ALL) => 0,
                Some(ELEM_FILTER_4K) => 1,
                Some(ELEM_FILTER_1080P) => 2,
                Some(ELEM_FILTER_HDR) => 3,
                _ => -1,
            };
            self.filter_strip.update(
                self.filter.index(),
                filter_foc,
                |i| widgets::strip_span(&flays, i, STRIP_H),
                SelMark::Travels,
                0.016,
            );
            draw_segmented_track(p, &flays, ctrl_y);
            widgets::draw_strip(
                p,
                &self.filter_strip,
                &flays,
                ctrl_y,
                STRIP_H,
                0.0,
                TabGround::Tracked { glass: false },
            );

            let (_, slays) = Self::sort_lays(f.measure);
            let sort_foc = match focus_elem {
                Some(ELEM_SORT_SCORE) => 0,
                Some(ELEM_SORT_SEEDS) => 1,
                Some(ELEM_SORT_NEWEST) => 2,
                _ => -1,
            };
            self.sort_strip.update(
                self.sort.index(),
                sort_foc,
                |i| widgets::strip_span(&slays, i, STRIP_H),
                SelMark::Travels,
                0.016,
            );
            draw_segmented_track(p, &slays, ctrl_y);
            widgets::draw_strip(
                p,
                &self.sort_strip,
                &slays,
                ctrl_y,
                STRIP_H,
                0.0,
                TabGround::Tracked { glass: false },
            );
            draw_hairline(p, panel.y + HEADER_H + CONTROLS_H - 1.0);

            for elem in [
                ELEM_MODE_WATCH,
                ELEM_MODE_DOWNLOAD,
                ELEM_FILTER_ALL,
                ELEM_FILTER_4K,
                ELEM_FILTER_1080P,
                ELEM_FILTER_HDR,
                ELEM_SORT_SCORE,
                ELEM_SORT_SEEDS,
                ELEM_SORT_NEWEST,
            ] {
                if let Some(rect) = self.pill_rect(elem, f.measure) {
                    f.stop(
                        p,
                        Stop {
                            key: self.key(elem),
                            rect,
                            rest_rect: rect,
                            clip: panel,
                            hover: Hover::Focus,
                            activate: Activate::Direct,
                        },
                    );
                }
            }
        }

        let tr = table_rect();
        if self.loading || self.busy_text.is_some() {
            let cx = tr.x + tr.w * 0.5;
            let cy = tr.y + tr.h * 0.42;
            Spinner::new(cx, cy, 24.0)
                .phase(self.spin_ms)
                .draw(&Env::inert(), p);
            let msg = self
                .busy_text
                .as_deref()
                .unwrap_or("Поиск раздач на трекерах...");
            let msg_c = cstr(msg);
            Label::new(msg_c.as_ptr(), theme::size::BODY, theme::TEXT_SECONDARY)
                .h(HAlign::Center)
                .draw(p, Rect::new(tr.x, cy + 44.0, tr.w, 36.0));
        } else {
            self.table.draw(p, tr, f.measure);
            let tops = self.table.rest_tops();
            let scroll = self.table.scroll_pos();
            let top0 = tr.y + 16.0;
            for (i, &cy) in tops.iter().enumerate() {
                let rh = tops.get(i + 1).map(|&next| (next - cy).max(60.0)).unwrap_or(98.0);
                let sy = top0 + cy - scroll;
                if sy + rh <= tr.y || sy >= tr.y + tr.h {
                    continue;
                }
                let rect = Rect::new(
                    tr.x + CONTENT_INSET,
                    sy,
                    (tr.w - 2.0 * CONTENT_INSET).max(0.0),
                    rh,
                );
                f.stop(
                    p,
                    Stop {
                        key: self.key(ELEM_ROW_BASE + i as u32),
                        rect,
                        rest_rect: rect,
                        clip: tr,
                        hover: Hover::Focus,
                        activate: Activate::Direct,
                    },
                );
            }
        }

        if let Some((ref text, is_err)) = self.banner {
            let ink = if is_err {
                theme::DANGER
            } else {
                theme::RATING_AUDIENCE
            };
            let bc = cstr(text);
            Label::new(bc.as_ptr(), theme::size::CAPTION, ink)
                .h(HAlign::Center)
                .draw(
                    p,
                    Rect::new(
                        panel.x + PAD_X,
                        panel.y + panel.h - 40.0,
                        panel.w - 2.0 * PAD_X,
                        28.0,
                    ),
                );
        }
    }
}
