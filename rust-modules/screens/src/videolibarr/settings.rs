//! Videolibarr Settings page (`SettingsPage::Videolibarr`), styled identically to
//! FinNative's `NameScreen` / `Login` form (`RouteGround` + `RouteLayout` + `TextField` + `Button`).

use std::borrow::Cow;
use std::ffi::CString;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use plx_machine::machine::{
    Canon, Cx, Delivery, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled, Host, InputKind,
    Key, LogicalState, Machine, Measure, NavOp, ScreenEvent, TextEdit,
};
use plx_machine::present::Provenance;
use plx_ui::a11y::{A11y, A11yPath, Role, Seg};
use plx_ui::frame::Budget;
use plx_ui::label::{HAlign, Label};
use plx_ui::route_screen::{RouteGround, RouteLayout};
use plx_ui::screen::{
    Activate, At, AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, Focusable, GroupKind, GroupSpec,
    Hover, Placed, RenderStrategy, Screen, Seat, Step, Stop, TextEntry,
};
use plx_ui::text_buffer::TextBuffer;
use plx_ui::text_field::{self, TextField, FIELD_H};
use plx_ui::widgets::Button;
use plx_ui::{theme, Env, Painter, Rect, View};
use plx_videolibarr::videolibarr::{
    api,
    config::{self, OnlineConfig},
    discovery,
    models::OnlineSource,
    progress,
};

use super::SETTINGS_WORD;

const ELEM_URL: u32 = 1;
const ELEM_KEY: u32 = 2;
const ELEM_SOURCE: u32 = 3;
const ELEM_HINT: u32 = 4;
const ELEM_SAVE: u32 = 5;
const ELEMS: [u32; 5] = [ELEM_URL, ELEM_KEY, ELEM_SOURCE, ELEM_HINT, ELEM_SAVE];
const GROUP: GroupId = GroupId(0);
const FIELD_MAX_W: f32 = 820.0;

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_else(|_| CString::new("").unwrap())
}

enum StatusMsg {
    Ok(String),
    Err(String),
    Discovered(Option<discovery::Found>),
}

pub struct VideolibarrSettingsScreen {
    entry: EntryId,
    url: TextBuffer,
    api_key: TextBuffer,
    source: OnlineSource,
    editing_elem: Option<u32>,
    testing: bool,
    discovering: bool,
    status: Option<(String, bool)>,
    ground: RouteGround,
    tx: Sender<StatusMsg>,
    rx: Receiver<StatusMsg>,
}

impl VideolibarrSettingsScreen {
    pub fn new(entry: EntryId) -> Self {
        let cfg = config::current();
        let unconfigured = cfg.url.trim().is_empty();
        let url_str = cfg.url.clone();
        let url_len = url_str.len();
        let key_len = cfg.api_key.len();
        let (tx, rx) = mpsc::channel();
        let mut screen = Self {
            entry,
            url: TextBuffer::new(url_str, url_len),
            api_key: TextBuffer::new(cfg.api_key, key_len),
            source: cfg.default_source,
            editing_elem: None,
            testing: false,
            discovering: false,
            status: None,
            ground: RouteGround::new(),
            tx,
            rx,
        };
        if unconfigured {
            screen.start_discover();
        }
        screen
    }

    fn start_discover(&mut self) {
        if self.discovering {
            return;
        }
        self.discovering = true;
        self.status = Some(("Поиск Videolibarr в локальной сети...".into(), false));
        let tx = self.tx.clone();
        let _ = plx_base::task::spawn_small("vl-settings-disc", move || {
            let found = discovery::discover(std::time::Duration::from_secs(2))
                .into_iter()
                .next();
            let _ = tx.send(StatusMsg::Discovered(found));
        });
    }

    fn key(&self, elem: u32) -> FocusKey<u32> {
        FocusKey {
            entry: self.entry,
            elem,
        }
    }

    fn rect(elem: u32, _measure: &dyn Measure) -> Option<Rect> {
        let layout = RouteLayout::screen();
        let w = layout.content.w.min(FIELD_MAX_W);
        let x = layout.content.x;
        let top = layout.content.y + 40.0;
        let gap = theme::space::MD;
        let btn_h = layout.action.h;
        let btn_w = w.min(560.0);
        match elem {
            ELEM_URL => Some(Rect::new(x, top, w, FIELD_H)),
            ELEM_KEY => Some(Rect::new(x, top + FIELD_H + gap, w, FIELD_H)),
            ELEM_SOURCE => Some(Rect::new(x, top + 2.0 * (FIELD_H + gap) + 12.0, btn_w, btn_h)),
            ELEM_HINT => Some(Rect::new(
                x,
                top + 2.0 * (FIELD_H + gap) + 12.0 + btn_h + gap,
                btn_w,
                btn_h,
            )),
            ELEM_SAVE => Some(Rect::new(
                x,
                top + 2.0 * (FIELD_H + gap) + 12.0 + 2.0 * (btn_h + gap),
                btn_w,
                btn_h,
            )),
            _ => None,
        }
    }

    fn stop_rect(elem: u32, measure: &dyn Measure) -> Option<Rect> {
        let r = Self::rect(elem, measure)?;
        Some(if elem == ELEM_URL || elem == ELEM_KEY {
            text_field::plate(r)
        } else {
            r
        })
    }

    fn set_editing<H: Host<Elem = u32>>(&mut self, target: Option<u32>, fx: &mut Effects<'_, H>) {
        if self.editing_elem == target {
            return;
        }
        let was_up = self.editing_elem.is_some();
        let now_up = target.is_some();
        self.editing_elem = target;
        if was_up != now_up {
            let me = fx.from();
            fx.push(Fx::Deliver(me, Delivery::Keyboard { up: now_up }));
        }
        fx.invalidate(Provenance::Input);
    }

    fn current_cfg(&self) -> OnlineConfig {
        OnlineConfig {
            url: self.url.text().trim().to_owned(),
            api_key: self.api_key.text().trim().to_owned(),
            default_source: self.source,
        }
    }

    fn save_and_test<H: Host<Elem = u32>>(&mut self, fx: &mut Effects<'_, H>) {
        if self.testing {
            return;
        }
        self.set_editing(None, fx);
        let cfg = self.current_cfg();
        if let Err(e) = config::save(cfg.clone()) {
            self.status = Some((format!("Ошибка сохранения: {e}"), true));
            fx.invalidate(Provenance::Input);
            return;
        }
        if !cfg.is_configured() {
            self.status = Some(("Отключено (URL пустой)".into(), false));
            fx.invalidate(Provenance::Input);
            return;
        }
        self.testing = true;
        self.status = Some(("Проверка подключения...".into(), false));
        let tx = self.tx.clone();
        let _ = plx_base::task::spawn_small("vl-status", move || {
            match api::status(Some(&cfg)) {
                Ok(st) => {
                    progress::spawn_refresh_from_server();
                    let ts = if st.configured {
                        "TorrServer OK"
                    } else {
                        "TorrServer не настроен"
                    };
                    let _ = tx.send(StatusMsg::Ok(format!("Сохранено · Подключено ({ts})")));
                }
                Err(e) => {
                    let _ = tx.send(StatusMsg::Err(format!(
                        "Сохранено, но нет связи: {}",
                        e.message()
                    )));
                }
            }
        });
        fx.invalidate(Provenance::Input);
    }
}

impl LogicalState for VideolibarrSettingsScreen {
    fn write(&self, c: &mut Canon) {
        c.str(self.url.text())
            .u8(match self.source {
                OnlineSource::Tmdb => 0,
                OnlineSource::Cub => 1,
            })
            .bool(self.editing_elem.is_some())
            .bool(self.testing)
            .bool(self.discovering);
    }

    fn probe(&self, out: &mut String) {
        out.push_str(SETTINGS_WORD);
    }
}

impl<H: Host<Elem = u32>> Machine<H> for VideolibarrSettingsScreen {
    type Ev = ScreenEvent<H>;

    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        match ev {
            ScreenEvent::Tick(_) => {
                loop {
                    match self.rx.try_recv() {
                        Ok(StatusMsg::Ok(m)) => {
                            self.testing = false;
                            self.status = Some((m, false));
                            fx.invalidate(Provenance::Lifecycle);
                        }
                        Ok(StatusMsg::Err(m)) => {
                            self.testing = false;
                            self.status = Some((m, true));
                            fx.invalidate(Provenance::Lifecycle);
                        }
                        Ok(StatusMsg::Discovered(Some(f))) => {
                            self.discovering = false;
                            let len = f.address.len();
                            self.url = TextBuffer::new(f.address.clone(), len);
                            self.status = Some((
                                format!("Найден сервер: {} ({})", f.name, f.address),
                                false,
                            ));
                            fx.invalidate(Provenance::Lifecycle);
                        }
                        Ok(StatusMsg::Discovered(None)) => {
                            self.discovering = false;
                            let hint = config::default_url_hint();
                            if self.url.text().trim().is_empty() && !hint.is_empty() {
                                let len = hint.len();
                                self.url = TextBuffer::new(hint, len);
                                self.status = Some((
                                    "Сервер не ответил — подставлен адрес Jellyfin :8092".into(),
                                    false,
                                ));
                            } else {
                                self.status = Some((
                                    "Сервер Videolibarr в локальной сети не найден".into(),
                                    true,
                                ));
                            }
                            fx.invalidate(Provenance::Lifecycle);
                        }
                        Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                    }
                }
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                if self.editing_elem.is_some_and(|e| e != to.elem) {
                    self.set_editing(None, fx);
                }
                fx.invalidate(Provenance::Input);
                Handled::Yes
            }
            ScreenEvent::Activate(elem) => {
                match *elem {
                    ELEM_URL | ELEM_KEY => {
                        let next = if self.editing_elem == Some(*elem) {
                            None
                        } else {
                            Some(*elem)
                        };
                        self.set_editing(next, fx);
                    }
                    ELEM_SOURCE => {
                        self.source = match self.source {
                            OnlineSource::Tmdb => OnlineSource::Cub,
                            OnlineSource::Cub => OnlineSource::Tmdb,
                        };
                        let _ = config::save(self.current_cfg());
                        self.status = Some((
                            format!("Источник каталога: {}", self.source.label()),
                            false,
                        ));
                        fx.invalidate(Provenance::Input);
                    }
                    ELEM_HINT => {
                        self.set_editing(None, fx);
                        self.start_discover();
                        fx.invalidate(Provenance::Input);
                    }
                    ELEM_SAVE => self.save_and_test(fx),
                    _ => {}
                }
                Handled::Yes
            }
            ScreenEvent::Input(input) => match &input.kind {
                InputKind::SystemKeyboard(false) => {
                    self.editing_elem = None;
                    fx.invalidate(Provenance::Input);
                    Handled::Yes
                }
                InputKind::Text(edit) => {
                    match self.editing_elem {
                        Some(ELEM_URL) => {
                            self.url.edit(edit);
                            fx.invalidate(Provenance::Input);
                        }
                        Some(ELEM_KEY) => {
                            self.api_key.edit(edit);
                            fx.invalidate(Provenance::Input);
                        }
                        _ => {}
                    }
                    Handled::Yes
                }
                InputKind::Key { key, sym, edge, .. } if *edge != Edge::Up => {
                    if let Some(editing) = self.editing_elem {
                        let edit = match (key, *sym) {
                            (Key::Left, _) => Some(TextEdit::Left),
                            (Key::Right, _) => Some(TextEdit::Right),
                            (_, plx_ui::consts::SDLK_BACKSPACE) => Some(TextEdit::Backspace),
                            (_, plx_ui::consts::SDLK_CLEAR) => Some(TextEdit::Clear),
                            _ => None,
                        };
                        if let Some(ed) = edit {
                            if editing == ELEM_URL {
                                self.url.edit(&ed);
                            } else {
                                self.api_key.edit(&ed);
                            }
                            fx.invalidate(Provenance::Input);
                            return Handled::Yes;
                        }
                        match key {
                            Key::Back | Key::Ok => {
                                self.set_editing(None, fx);
                                return Handled::Yes;
                            }
                            Key::Up | Key::Down => {
                                self.set_editing(None, fx);
                                return Handled::No;
                            }
                            _ => return Handled::Yes,
                        }
                    }
                    if *key == Key::Back {
                        fx.push(Fx::Nav(NavOp::Pop));
                        return Handled::Yes;
                    }
                    Handled::No
                }
                _ => Handled::No,
            },
            ScreenEvent::WillLeave(_)
            | ScreenEvent::Cover
            | ScreenEvent::Suspend
            | ScreenEvent::Unmount => {
                self.set_editing(None, fx);
                Handled::No
            }
            _ => Handled::No,
        }
    }
}

impl<H: Host<Elem = u32>> Focusable<H> for VideolibarrSettingsScreen {
    fn groups(&self, cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        let extent = ELEMS
            .iter()
            .filter_map(|&e| Self::stop_rect(e, cx.measure))
            .reduce(|a, b| a.union(b))
            .unwrap_or(Rect::FULL);
        out.push(GroupSpec {
            id: GROUP,
            kind: GroupKind::Free,
            seat: Seat::First,
            reachable: AxisMask::BOTH,
            edge: [EdgeRule::Stop; 4],
            extent,
            len: ELEMS.len(),
            elem: ElemKind::Bare,
        });
    }

    fn group_of(&self, elem: &u32, _: &Cx<'_, H>) -> Option<GroupId> {
        ELEMS.contains(elem).then_some(GROUP)
    }

    fn neighbour(&self, key: FocusKey<u32>, dir: Dir, _: &Cx<'_, H>) -> Step<u32> {
        let Some(pos) = ELEMS.iter().position(|&e| e == key.elem) else {
            return Step::Edge;
        };
        match dir {
            Dir::Up if pos > 0 => Step::Move(self.key(ELEMS[pos - 1])),
            Dir::Down if pos + 1 < ELEMS.len() => Step::Move(self.key(ELEMS[pos + 1])),
            _ => Step::Edge,
        }
    }

    fn place(&self, elem: &u32, cx: &Cx<'_, H>, _: At) -> Option<Placed> {
        let index = ELEMS.iter().position(|e| e == elem)?;
        let rect = Self::stop_rect(*elem, cx.measure)?;
        Some(Placed {
            rect,
            rest_rect: rect,
            clip: Rect::FULL,
            index: Some(index as u32),
        })
    }

    fn reconcile(&self, want: FocusKey<u32>, _: &Cx<'_, H>) -> FocusKey<u32> {
        if want.entry == self.entry && ELEMS.contains(&want.elem) {
            want
        } else {
            self.key(ELEM_URL)
        }
    }

    fn seat(&self, _: GroupId, _: Placed, _: &Cx<'_, H>) -> FocusKey<u32> {
        self.key(ELEM_URL)
    }

    fn a11y(&self, elem: &u32, _: &Cx<'_, H>) -> Option<A11y<'_>> {
        let (word, role) = match *elem {
            ELEM_URL => ("url", Role::Field),
            ELEM_KEY => ("api_key", Role::Field),
            ELEM_SOURCE => ("source", Role::Button),
            ELEM_HINT => ("autofill", Role::Button),
            ELEM_SAVE => ("save", Role::Button),
            _ => return None,
        };
        Some(A11y::new(A11yPath::new().name(word), role))
    }

    fn a11y_elems(&self, g: GroupId, _: &Cx<'_, H>, out: &mut Vec<u32>) {
        if g == GROUP {
            out.extend(ELEMS);
        }
    }

    fn a11y_find(&self, path: &A11yPath, _: &Cx<'_, H>) -> Option<u32> {
        let mut segs = path.segs();
        match (segs.next(), segs.next()) {
            (Some(Seg::Name("url")), None) => Some(ELEM_URL),
            (Some(Seg::Name("api_key")), None) => Some(ELEM_KEY),
            (Some(Seg::Name("source")), None) => Some(ELEM_SOURCE),
            (Some(Seg::Name("autofill")), None) => Some(ELEM_HINT),
            (Some(Seg::Name("save")), None) => Some(ELEM_SAVE),
            _ => None,
        }
    }
}

impl<H: Host<Elem = u32>> Screen<H> for VideolibarrSettingsScreen {
    fn name(&self) -> &'static str {
        SETTINGS_WORD
    }

    fn state(&self) -> &dyn LogicalState {
        self
    }

    fn crumb(&self, _: &Cx<'_, H>) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed("Videolibarr"))
    }

    fn render(&self) -> RenderStrategy {
        RenderStrategy::Page
    }

    fn text_entry(&self) -> TextEntry {
        match self.editing_elem {
            Some(ELEM_URL) => TextEntry::Plain,
            Some(ELEM_KEY) => TextEntry::Secret,
            _ => TextEntry::None,
        }
    }

    fn prepare(&mut self, _: &mut Budget, _: &Cx<'_, H>) {}

    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        let p = f.painter;
        self.ground.draw_default(Painter::root());
        let focus = f.focus.current.filter(|k| k.entry == self.entry).map(|k| k.elem);
        let measure = f.measure;
        let layout = RouteLayout::screen();
        layout.draw_narrative(
            p,
            Some("VIDEOLIBARR"),
            "Каталог и онлайн-раздачи",
            "Укажите адрес сервера Videolibarr (например http://server:8092) и источник каталога TMDB или CUB.",
            measure,
        );

        if let Some(rect) = Self::rect(ELEM_URL, measure) {
            TextField::new(c"URL сервера Videolibarr", self.url.text())
                .caret(self.url.caret())
                .hot(if focus == Some(ELEM_URL) { 1.0 } else { 0.0 })
                .editing(self.editing_elem == Some(ELEM_URL), true)
                .draw(p, rect, measure);
        }

        if let Some(rect) = Self::rect(ELEM_KEY, measure) {
            let masked = if self.editing_elem == Some(ELEM_KEY) {
                self.api_key.text().to_owned()
            } else if self.api_key.text().is_empty() {
                String::new()
            } else {
                "••••••••".to_owned()
            };
            TextField::new(c"API-ключ (необязательно)", &masked)
                .caret(self.api_key.caret())
                .hot(if focus == Some(ELEM_KEY) { 1.0 } else { 0.0 })
                .editing(self.editing_elem == Some(ELEM_KEY), true)
                .draw(p, rect, measure);
        }

        let env = Env::inert();
        let src_lbl = cstr(&format!("Источник каталога: {}", self.source.label()));
        if let Some(rect) = Self::rect(ELEM_SOURCE, measure) {
            let scale = if focus == Some(ELEM_SOURCE) { f.press.scale } else { 1.0 };
            Button::new(src_lbl.as_ptr(), theme::size::BODY, rect)
                .focused(focus == Some(ELEM_SOURCE))
                .scale(scale)
                .draw(&env, p);
        }

        if let Some(rect) = Self::rect(ELEM_HINT, measure) {
            let scale = if focus == Some(ELEM_HINT) { f.press.scale } else { 1.0 };
            let disc_lbl = if self.discovering {
                c"Поиск в локальной сети..."
            } else {
                c"Найти сервер в сети"
            };
            Button::new(disc_lbl.as_ptr(), theme::size::BODY, rect)
                .focused(focus == Some(ELEM_HINT))
                .scale(scale)
                .draw(&env, p);
        }

        let save_lbl = if self.testing {
            c"Проверка..."
        } else {
            c"Сохранить и проверить"
        };
        if let Some(rect) = Self::rect(ELEM_SAVE, measure) {
            let scale = if focus == Some(ELEM_SAVE) { f.press.scale } else { 1.0 };
            Button::new(save_lbl.as_ptr(), theme::size::BODY, rect)
                .focused(focus == Some(ELEM_SAVE))
                .scale(scale)
                .draw(&env, p);
        }

        if let Some((ref msg, is_err)) = self.status {
            if let Some(save_r) = Self::rect(ELEM_SAVE, measure) {
                let ink = if is_err {
                    theme::DANGER
                } else {
                    theme::RATING_AUDIENCE
                };
                let mc = cstr(msg);
                Label::new(mc.as_ptr(), theme::size::BODY, ink)
                    .h(HAlign::Left)
                    .draw(
                        p,
                        Rect::new(save_r.x, save_r.y + save_r.h + 20.0, FIELD_MAX_W, 40.0),
                    );
            }
        }

        for elem in ELEMS {
            if let Some(rect) = Self::stop_rect(elem, measure) {
                f.stop(
                    p,
                    Stop {
                        key: self.key(elem),
                        rect,
                        rest_rect: rect,
                        clip: Rect::FULL,
                        hover: Hover::Focus,
                        activate: Activate::Direct,
                    },
                );
            }
        }
    }
}
