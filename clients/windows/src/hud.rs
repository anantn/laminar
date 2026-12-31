//! While streaming: the quick menu (laminar_live::ring) in the glass of a
//! bar, More where it was, and the Reconnecting chip. Nothing else covers the
//! picture.
use super::panel;
use super::ui::*;
use anyhow::Result;
use laminar_live::monitors::Choice;
use laminar_live::ring::{self, Ring, Step};
use laminar_live::shortcut::{self, Bar, STAYS, Shortcut};
use sdl3::{
    event::Event,
    keyboard::{Keycode as Key, Mod, Scancode},
    pixels::Color,
    render::{BlendMode, FRect, WindowCanvas},
};

#[derive(Debug)]
pub enum Action {
    None,
    Consumed,
    /// Stop the files on their way.
    StopCopy,
    /// Something the viewer does: handled exactly like its letter.
    Command(Key),
    /// A per-computer choice (0 screen, 1 bandwidth) and its value: reconnect.
    Choose(u8, u32),
    /// These keys pressed together on the computer.
    Shortcut(Vec<u16>),
    /// A finger or a shortcut that belongs to the picture, from its start.
    GiveBack(Vec<Event>),
}

/// The shared icon a shortcut shows ("sc.NAME" in icons.json).
fn shortcut_icon(name: &str) -> &'static str {
    const SC: [&str; 16] = [
        "sc.command", "sc.search", "sc.sparkle", "sc.voice", "sc.terminal", "sc.play", "sc.camera", "sc.lock", "sc.grid",
        "sc.window", "sc.moon", "sc.bolt", "sc.star", "sc.undo", "sc.copy", "sc.key",
    ];
    shortcut::ICONS.iter().position(|&i| i == name).map_or(SC[0], |i| SC[i])
}

/// What one of More's rows does.
#[derive(Clone, Debug, PartialEq)]
enum Do {
    Key(Key),
    /// A spot that is not on the ring.
    Spot(&'static str),
    Edit,
}

/// One of More's rows as drawn: what it does, its name now, its value and
/// its letter.
struct Row {
    does: Do,
    title: String,
    value: String,
    letter: String,
}
impl Row {
    /// It opens a list to choose from.
    fn list(&self) -> bool {
        matches!(self.does, Do::Key(Key::B | Key::V) | Do::Edit)
    }
}

/// What each of More's rows does, for the rows Windows, Linux and the Deck
/// have (icons.json "panel").
fn does(id: &str) -> Option<Do> {
    Some(Do::Key(match id {
        "fullScreen" => Key::F,
        "lockMouse" => Key::R,
        "ctrlCommand" => Key::M,
        "bandwidth" => Key::B,
        "screen" => Key::V,
        "end" => Key::Q,
        "sound" => Key::S,
        "microphone" => Key::T,
        "editBar" => return Some(Do::Edit),
        _ => return None,
    }))
}

/// A menu opened with a controller closes by itself this long after a press.
const IDLE: f64 = 8.;
/// A finger that rests at the edge this long is the picture's.
const REST: f64 = 0.25;

/// "Edit quick menu" is open in More's place.
#[derive(Default)]
struct Edit {
    focus: usize,
    /// The next keys pressed are a new shortcut; the modifiers down now.
    recording: Option<Vec<u16>>,
}

/// A press that began on the menu: where, on what, and whether it dragged.
struct Press {
    hit: Option<u8>,
    moved: bool,
}

pub struct Hud {
    ring: Ring,
    /// What the ring shows, in order.
    spots: Vec<String>,
    /// The finger that may be pulling it from the edge, since when, and its
    /// events until that is known. How many fingers are down.
    pull: Option<(u64, f64, Vec<Event>)>,
    fingers: usize,
    /// The computer's sound plays here (More's Sound), remembered for it.
    pub sound: bool,
    hits: Vec<(FRect, u8)>,
    /// Where the waiting ring's names lie, in the order of its spots.
    names: Vec<FRect>,
    last_bytes: u64,
    last_at: f64,
    rate: f32,
    /// The mark: 2 all well, 1 rough (felt.rs).
    felt: u8,
    pub quiet_since: f64,
    pub toast_until: f64,
    pub toast: String,
    /// Files or images on their way, once they take longer than a second.
    pub copying: Option<String>,
    /// Where to click to stop them.
    stop: Option<FRect>,
    /// Mirror of the session's mouse lock, for its name.
    pub relative: bool,
    /// The window is full screen now, for the same.
    pub full: bool,
    /// The computer is a Mac, or has Windows.
    pub host: (bool, bool),
    /// The microphone: on, off, or None when the host can't take it.
    pub mic: Option<bool>,
    pub administrator: Option<String>,
    /// Switched on, and closed until an app on the computer listens.
    pub mic_waits: bool,
    /// Dictating, not, or None when the host has it turned off.
    pub dictating: Option<bool>,
    /// What the host heard and hasn't typed yet.
    pub caption: String,
    /// Ctrl as Command: on, off, or None when the host isn't a Mac.
    pub mac_keys: Option<bool>,
    /// Opened with a controller: More has one focus for the D-pad.
    pub pad: bool,
    /// The arrow keys walk More: it has a focus too.
    keyed: bool,
    row: usize, // usize::MAX follows End session as rows come and go.
    /// The last press on the controller.
    pressed_at: f64,
    /// A choice open from the panel: which (0 screen, 1 bandwidth), its
    /// options, and the focused one.
    sub: Option<(u8, Vec<Choice>, usize)>,
    edit: Option<Edit>,
    /// The menu as arranged here for this computer: its order and shortcuts.
    pub bar: Bar,
    /// The computer it is kept for (`shell::bar_of`).
    of: String,
    /// More is open where the ring was.
    more: bool,
    /// Where the menu was drawn, for the notice of a locked computer.
    pub bar_rect: FRect,
    press: Option<Press>,
    /// When the ring and More opened, for their fade.
    opened_at: f64,
    more_at: f64,
    /// The time of the last draw, for what input starts.
    t_now: f64,
    /// Where the pointer is, in logical pixels.
    hover: Option<(f32, f32)>,
    /// Frames shown in the last second, for More.
    frames: (f64, u32, u32),
}

impl Hud {
    pub fn new() -> Self {
        Self {
            ring: Ring::new(1.),
            spots: vec![],
            pull: None,
            fingers: 0,
            sound: true,
            hits: vec![],
            names: vec![],
            last_bytes: 0,
            last_at: 0.,
            rate: 0.,
            felt: 2,
            quiet_since: 0.,
            // At each start, long enough to read, until the menu has been
            // opened once: it is also the way out (the same rule in every app).
            toast_until: 12.,
            toast: tr!("Press Ctrl twice for the menu").into(),
            copying: None,
            stop: None,
            relative: false,
            full: false,
            host: (false, false),
            mic: None,
            administrator: None,
            mic_waits: false,
            dictating: None,
            caption: String::new(),
            mac_keys: None,
            pad: false,
            keyed: false,
            row: 0,
            pressed_at: 0.,
            sub: None,
            edit: None,
            bar: Default::default(),
            of: String::new(),
            more: false,
            bar_rect: FRect::new(0., 0., 0., 0.),
            press: None,
            opened_at: 0.,
            more_at: 0.,
            t_now: 0.,
            hover: None,
            frames: (0., 0, 0),
        }
    }

    /// Track the link: bytes stop arriving when the host goes away.
    pub fn link(&mut self, now: f64, (_, bytes, felt): (f32, u64, u8)) {
        if bytes != self.last_bytes {
            if now - self.last_at >= 1. {
                self.rate = ((bytes - self.last_bytes.min(bytes)) as f64 * 8. / (now - self.last_at) / 1e6) as f32;
                self.last_bytes = bytes;
                self.last_at = now;
            }
            self.quiet_since = now;
        } else if self.last_at == 0. {
            self.last_at = now;
            self.quiet_since = now;
        }
        self.felt = felt;
    }

    /// Pictures without a computer: Mb/s and, when not 0, the pictures a
    /// second to show.
    pub fn example(&mut self, (mbps, fps): (f32, u32)) {
        self.rate = mbps;
        if fps > 0 {
            self.frames.2 = fps;
        }
    }
    /// Pictures only: a spot lit.
    pub fn light(&mut self, i: usize) {
        for _ in 0..=i {
            self.ring.turn(1, 0.);
        }
    }
    /// Pictures only: More open, or one of its lists.
    pub fn open_more(&mut self, list: Option<&str>) {
        self.take(STAYS);
        self.more_at = -1.;
        match list {
            Some("screen") => self.open_sub(Key::V),
            Some("bandwidth") => self.open_sub(Key::B),
            Some("edit") => self.edit = Some(Edit::default()),
            _ => {}
        }
    }

    /// A new picture was shown: counted for the frame rate in More.
    pub fn frame(&mut self, now: f64) {
        self.frames.1 += 1;
        if now - self.frames.0 >= 1. {
            self.frames.2 = (self.frames.1 as f64 / (now - self.frames.0).max(1.)).round() as u32;
            self.frames = (now, 0, self.frames.2);
        }
    }

    /// Silent for 2.5 s: freeze, dim and say so.
    pub fn stalled(&self, now: f64) -> bool {
        now - self.quiet_since > 2.5
    }

    /// Something of its own is on the screen, or about to be.
    pub fn lively(&self, now: f64) -> bool {
        self.open()
            || self.pull.is_some()
            || self.copying.is_some()
            || self.dictating == Some(true)
            || now < self.toast_until
            || self.stalled(now)
    }
    pub fn state(&self, now: f64) -> State {
        if self.stalled(now) {
            State::Reconnecting
        } else if self.felt < 2 {
            State::Adapting
        } else {
            State::Streaming
        }
    }

    /// The microphone's switch, whether or not an app has opened it.
    fn switched(&self) -> Option<bool> {
        self.mic.map(|live| live || self.mic_waits)
    }

    /// The time, before events and what they start.
    pub fn at(&mut self, now: f64) {
        self.t_now = now;
    }
    /// The ring or More is on the screen.
    pub fn open(&self) -> bool {
        self.more || self.ring.shown()
    }
    pub fn grab_keys(&self) -> bool {
        !self.open() || self.edit.as_ref().is_some_and(|e| e.recording.is_some())
    }
    pub fn over(&self, p: (f32, f32), width: f32) -> bool {
        self.stop.is_some_and(|r| super::cursor::inside(r, p))
            || self.mic == Some(true) && super::cursor::inside(mic_dot(width), p)
    }
    pub fn close(&mut self) {
        self.ring.close();
        (self.more, self.sub, self.edit, self.press, self.keyed) = (false, None, None, None, false);
    }
    /// The spots this person has on the ring.
    fn menu(&self, most: usize) -> Vec<String> {
        let all: Vec<&str> = self.offered().iter().map(|s| s.id).collect();
        let first = ring::first(panel::first_spots(panel::device()), self.of.ends_with(" steam"));
        self.bar.spots(&first, &all, most)
    }
    /// The spots this viewer has, without those that do
    /// nothing on the computer: it has no keys for them, or no dictation.
    fn offered(&self) -> Vec<panel::Spot> {
        let (mac, windows) = self.host;
        panel::spots(panel::device()).into_iter().filter(|s| ring::has(s.id, mac, windows) && (s.id != "dictate" || self.dictating.is_some())).collect()
    }
    /// The menu is the computer's: a Mac or a Windows PC, and what it started in.
    pub fn there(&mut self, of: &str, (mac, windows): (bool, bool)) {
        if self.of != of || self.host != (mac, windows) {
            let mut set = super::shell::settings();
            self.bar = set.bars.remove(of).unwrap_or(if mac && !of.ends_with(" steam") { set.bar } else { Bar::default() });
            (self.of, self.host) = (of.into(), (mac, windows));
        }
    }
    /// Two Ctrl taps, or the controller: opens the ring round `at` (the middle
    /// of the screen without one), or closes what is open.
    pub fn call(&mut self, at: Option<(f32, f32)>, (w, h): (f32, f32), pad: bool, now: f64) {
        let was = self.open();
        self.close();
        if was {
            return;
        }
        (self.pad, self.pressed_at, self.opened_at, self.t_now) = (pad, now, now, now);
        super::shell::opened_menu();
        self.toast_until = self.toast_until.min(now); // It told how to open this.
        self.spots = self.menu(ring::MOST_WHOLE);
        let (x, y) = at.unwrap_or((w / 2., h / 2.));
        self.ring = Ring::new(Shape::for_screen(w, h, pad || super::deck()).d / 40.);
        self.ring.open(x, y, w, h, self.spots.len());
    }

    /// Does what the ring decided.
    fn told(&mut self, step: Step) -> Action {
        if step == Step::Take
            && let Some(id) = usize::try_from(self.ring.lit).ok().and_then(|i| self.spots.get(i)).cloned()
        {
            return self.take(&id);
        }
        Action::Consumed
    }
    /// What a spot does.
    fn take(&mut self, id: &str) -> Action {
        self.ring.phase = ring::Phase::Closed;
        match id {
            STAYS => {
                (self.more, self.more_at, self.row, self.sub, self.edit) = (true, self.t_now, usize::MAX, None, None);
                Action::Consumed
            }
            "dictate" => Action::Command(Key::D),
            "lockMouse" => Action::Command(Key::R),
            "fullScreen" => Action::Command(Key::F),
            _ => Action::Shortcut(match self.bar.shortcut(id) {
                Some(own) => own.keys.clone(),
                None => ring::keys(id, self.host.0, self.host.1).to_vec(),
            }),
        }
    }
    /// The controller's back button let go: what is lit is taken, as with a
    /// thumb. Pressed only for a moment, the ring stays for the stick and A.
    pub fn let_go(&mut self, now: f64) -> Action {
        if self.ring.shown() && self.ring.lit >= 0 && now - self.opened_at > 0.25 {
            let step = self.ring.choose();
            return self.told(step);
        }
        Action::None
    }
    /// The left stick, up is negative. True when another spot is lit.
    pub fn stick(&mut self, x: f32, y: f32, now: f64) -> bool {
        if x.hypot(y) >= 0.5 {
            self.pressed_at = now;
        }
        self.ring.stick(x, y, now) == Step::Lit
    }
    /// The ring is out and waits, so the stick points at its spots.
    pub fn round(&self) -> bool {
        self.ring.shown()
    }
    /// Nothing was pressed on the controller for a while: the menu goes away.
    pub fn idle(&self, now: f64) -> bool {
        self.pad && self.open() && now - self.pressed_at > IDLE
    }

    /// A finger that rests at the edge pulls nothing: its events, for the picture.
    pub fn rested(&mut self, now: f64) -> Vec<Event> {
        match &self.pull {
            Some((_, since, _)) if !self.ring.shown() && now - since > REST => {
                self.ring.close();
                self.pull.take().map_or(vec![], |p| p.2)
            }
            _ => vec![],
        }
    }
    /// A finger on a touch screen: pulls the ring from a side edge.
    fn finger(&mut self, e: &Event, w: f32, h: f32) -> Action {
        use sdl3::sys::touch::*;
        let now = self.t_now;
        let (kind, touch, id, x, y) = match *e {
            Event::FingerDown { touch_id, finger_id, x, y, .. } => (0, touch_id, finger_id, x * w, y * h),
            Event::FingerMotion { touch_id, finger_id, x, y, .. } => (1, touch_id, finger_id, x * w, y * h),
            Event::FingerUp { touch_id, finger_id, x, y, .. } => (2, touch_id, finger_id, x * w, y * h),
            _ => {
                (self.pull, self.fingers) = (None, 0);
                if self.ring.phase != ring::Phase::Waiting {
                    self.ring.close();
                }
                return Action::None;
            }
        };
        if touch == SDL_MOUSE_TOUCHID.0 {
            return Action::None;
        }
        let alone = self.fingers == 0;
        match kind {
            0 => self.fingers += 1,
            2 => self.fingers = self.fingers.saturating_sub(1),
            _ => {}
        }
        if let Some((mine, since, mut kept)) = self.pull.take() {
            let step = if mine != id {
                // Two fingers are the picture's, unless the ring is already out.
                if self.ring.shown() { Step::Nothing } else { Step::GiveBack }
            } else if kind == 1 {
                self.aimed(x, y, |r, x, y| r.moved(x, y, now))
            } else {
                self.aimed(x, y, |r, x, y| r.up(x, y, now))
            };
            kept.push(e.clone());
            if step == Step::GiveBack {
                self.ring.close();
                return Action::GiveBack(kept);
            }
            if mine != id || kind == 1 {
                self.pull = Some((mine, since, kept));
            } else {
                self.opened_at = now - 1.;
            }
            return self.told(step);
        }
        if self.open() {
            return Action::Consumed; // The mouse that SDL makes of it chooses.
        }
        let direct = || unsafe { SDL_GetTouchDeviceType(SDL_TouchID(touch)) == SDL_TOUCH_DEVICE_DIRECT };
        if kind == 0 && alone && direct() {
            let spots = self.menu(ring::MOST_PULLED);
            self.ring = Ring::new(Shape::for_screen(w, h, true).d / 40.);
            if self.ring.down(x, y, w, 0., h, spots.len()) {
                (self.spots, self.pad, self.opened_at) = (spots, false, now - 1.);
                self.pull = Some((id, now, vec![e.clone()]));
                return Action::Consumed;
            }
        }
        Action::None
    }

    fn hit(&self, x: f32, y: f32) -> Option<u8> {
        self.hits.iter().find(|(r, _)| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h).map(|h| h.1)
    }

    /// `k` scales window points to logical pixels; (w, h) is logical.
    pub fn event(&mut self, e: &Event, k: f32, w: f32, h: f32) -> Action {
        let now = self.t_now;
        if matches!(e, Event::MouseButtonDown { .. } | Event::FingerDown { .. }) {
            self.keyed = false;
        }
        match e {
            Event::Window { win_event: sdl3::event::WindowEvent::FocusLost, .. } if !(super::deck() && self.pad) => {
                self.close();
                Action::None // Input still has to release the keys.
            }
            Event::FingerDown { .. } | Event::FingerMotion { .. } | Event::FingerUp { .. } | Event::FingerCanceled { .. } => {
                self.finger(e, w, h)
            }
            Event::KeyDown { keycode, scancode, keymod, repeat, .. } if self.open() => {
                use super::input::{MenuKey, menu_key, with_modifiers};
                match if self.grab_keys() { MenuKey::Menu } else { menu_key(e) } {
                    MenuKey::Desktop => return Action::Consumed,
                    MenuKey::Menu => {
                        let action = keycode.map_or(Action::Consumed, |key| self.key(key, *scancode, *keymod, *repeat));
                        if !matches!(action, Action::None) {
                            return action;
                        }
                    }
                    MenuKey::Host => {}
                }
                self.close();
                Action::GiveBack(with_modifiers(e))
            }
            Event::KeyUp { scancode: Some(s), .. } if self.recording().is_some() => {
                let usage = *s as i32 as u16;
                if let Some(down) = self.recording() {
                    down.retain(|&u| u != usage);
                }
                Action::Consumed
            }
            // The ring is still the thumb's.
            Event::MouseButtonDown { .. } | Event::MouseButtonUp { .. } | Event::MouseMotion { .. } if self.pull.is_some() => {
                Action::None
            }
            Event::MouseButtonDown { x, y, .. } => {
                let (x, y) = (x / k, y / k);
                if self.stop.is_some_and(|r| super::cursor::inside(r, (x, y))) {
                    return Action::StopCopy;
                }
                if !self.open() {
                    if !super::deck() && self.over((x, y), w) {
                        self.call(None, (w, h), false, now);
                        self.take(STAYS);
                        return Action::Consumed;
                    }
                    return Action::None;
                }
                let hit = if self.more { self.hit(x, y) } else { None };
                if self.more && hit.is_none() {
                    self.close();
                    return Action::Consumed;
                }
                self.press = Some(Press { hit, moved: false });
                Action::Consumed
            }
            Event::MouseMotion { x, y, .. } => {
                let (x, y) = (x / k, y / k);
                self.hover = Some((x, y));
                if self.ring.shown() {
                    self.aimed(x, y, |r, x, y| r.point(x, y, now));
                } else if self.more {
                    self.keyed = false;
                }
                // Dragged in the editor's list: its spots change places.
                if self.edit.is_some()
                    && let Some(Press { hit: Some(from @ MORE..DROP), .. }) = self.press
                    && let Some(to @ MORE..DROP) = self.hit(x, y)
                    && from != to
                {
                    let spots = self.menu(ring::MOST_WHOLE);
                    if usize::from(from.max(to) - MORE) < spots.len() {
                        self.bar.shift(&spots[usize::from(from - MORE)], i32::from(to) - i32::from(from), &spots);
                        self.kept();
                        self.press = Some(Press { hit: Some(to), moved: true });
                    }
                }
                if self.press.is_some() { Action::Consumed } else { Action::None }
            }
            Event::MouseButtonUp { x, y, .. } => {
                let Some(press) = self.press.take() else { return Action::None };
                if self.ring.shown() {
                    let step = self.aimed(x / k, y / k, |r, x, y| r.up(x, y, now));
                    return self.told(step);
                }
                match self.hit(x / k, y / k).filter(|&id| Some(id) == press.hit && !press.moved) {
                    Some(BACK) => self.back(),
                    Some(id @ DROP..) => {
                        self.drop_shortcut(usize::from(id - DROP));
                        Action::Consumed
                    }
                    Some(id @ MORE..) => self.choose_row(usize::from(id - MORE)),
                    _ => Action::Consumed,
                }
            }
            _ => Action::None,
        }
    }

    fn recording(&mut self) -> Option<&mut Vec<u16>> {
        self.edit.as_mut()?.recording.as_mut()
    }
    /// A key while the menu is open. None: not the menu's.
    fn key(&mut self, key: Key, scancode: Option<Scancode>, mods: Mod, repeat: bool) -> Action {
        let now = self.t_now;
        if let Some(down) = self.recording() {
            // SDL numbers keys as USB does.
            let Some(usage) = scancode.map(|s| s as i32 as u16).filter(|_| !repeat) else { return Action::Consumed };
            down.push(usage);
            if shortcut::is_modifier(usage) {
                return Action::Consumed;
            }
            // Modifiers first, the left ones, each once.
            let mut keys: Vec<u16> = down.iter().filter(|u| shortcut::is_modifier(**u)).map(|u| 224 + (u - 224) % 4).collect();
            keys.sort_unstable();
            keys.dedup();
            let alone = keys.is_empty();
            if let Some(e) = &mut self.edit {
                e.recording = None;
            }
            if alone && key == Key::Escape {
                return Action::Consumed;
            }
            if shortcut::key_name(usage) != "?" {
                keys.push(usage);
                self.add_shortcut(keys);
            }
            return Action::Consumed;
        }
        let way = match key {
            Key::Up => (0, -1),
            Key::Down => (0, 1),
            Key::Tab if mods.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD) => (0, -1),
            Key::Tab => (0, 1),
            Key::Left => (-1, 0),
            Key::Right => (1, 0),
            _ => (0, 0),
        };
        match key {
            Key::Escape => self.back(),
            Key::Up | Key::Down | Key::Left | Key::Right | Key::Tab => {
                let first = !self.keyed && !self.pad && self.more && self.sub.is_none() && self.edit.is_none();
                self.keyed = true;
                if first && way.1 != 0 {
                    self.row = if way.1 > 0 { 0 } else { usize::MAX };
                    return Action::Consumed;
                }
                if key == Key::Tab && self.ring.shown() {
                    self.ring.turn(way.1, now);
                    return Action::Consumed;
                }
                self.walk(way)
            }
            Key::Return | Key::KpEnter | Key::Space => {
                if repeat {
                    return Action::Consumed;
                }
                if self.ring.shown() {
                    self.keyed = true;
                    let step = self.ring.choose();
                    return self.told(step);
                }
                if !self.keyed && !self.pad {
                    return Action::Consumed;
                }
                self.choose_row(self.focus())
            }
            Key::F | Key::Q | Key::S | Key::R | Key::D => Action::Command(key),
            Key::M if self.host.0 => Action::Command(key),
            #[cfg(windows)]
            Key::V => Action::Command(key),
            _ => Action::None,
        }
    }
    /// One step back: from a list to More, from More or the ring to the picture.
    fn back(&mut self) -> Action {
        if self.recording().is_some() {
            self.edit.as_mut().unwrap().recording = None;
        } else if self.edit.take().is_some() {
            // Editing the ring may have added or removed rows above this one.
            self.row = self.rows().iter().position(|r| r.does == Do::Edit).unwrap_or(0);
        } else if self.sub.take().is_none() {
            self.close();
        }
        Action::Consumed
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        c: &mut WindowCanvas,
        p: &mut Painter,
        now: f64,
        host: &str,
        rtt: f32,
    ) -> Result<()> {
        let (pw, ph) = c.output_size()?;
        let (w, h) = (pw as f32 / p.k, ph as f32 / p.k);
        p.t = now as f32;
        p.frost_us = 0;
        self.t_now = now;
        let state = self.state(now);
        self.hits.clear();
        if state == State::Reconnecting {
            dim(c, p, w, h)?;
            chip(c, p, w, h, host, now - self.quiet_since, "")?;
        }
        // The native title bar isn't visible in full screen or on the Deck.
        if let Some(app) = &self.administrator {
            let f = Font::Semi(14);
            let room = w - 112. - p.measure(&administrator(""), f)?.0;
            let app = super::shell::fit(p, app, f, room)?;
            note(c, p, w, 16., &administrator(&app), MIST, false)?;
        }
        if self.mic == Some(true) && !self.open() {
            // A live mic: one small coral dot; a click opens More.
            let d = mic_dot(w);
            p.circle(c, d.x + 12., d.y + 12., 6., OVERLAY_STRONG)?;
            p.circle(c, d.x + 12., d.y + 12., 5., CORAL)?;
        }
        self.stop = None;
        if let Some(text) = &self.copying {
            let (tw, _) = p.measure(text, Font::Ui(13))?;
            let r = FRect::new((w - tw - 68.) / 2., h - 96., tw + 68., 36.);
            p.rrect(c, r, 18., OVERLAY_STRONG)?;
            p.text(c, text, r.x + 16., r.y + 9., Font::Ui(13), MIST)?;
            let stop = FRect::new(r.x + r.w - 40., r.y, 40., 36.);
            p.text(c, "×", stop.x + 12., stop.y + 7., Font::Semi(14), MIST)?;
            self.stop = Some(stop);
        } else if now < self.toast_until {
            let (tw, _) = p.measure(&self.toast, Font::Ui(13))?;
            let t = FRect::new((w - tw) / 2. - 16., h - 96., tw + 32., 36.);
            p.rrect(c, t, 18., OVERLAY_STRONG)?;
            p.text(c, &self.toast, t.x + 16., t.y + 9., Font::Ui(13), MIST)?;
        }
        let health = self.health(now);
        self.bar_rect = FRect::new(0., 0., 0., 0.);
        if self.ring.shown() {
            self.ringed(c, p, w, now, health)?;
        } else if self.more {
            let detail = panel::detail(rtt, self.frames.2 as f32, self.rate);
            let fade = if self.more_at < 0. { 1. } else { ease(now - self.more_at) };
            self.panel(c, p, (w, h), host, &detail, health, fade)?;
        }
        if self.dictating == Some(true) && !self.open() {
            // The newest words matter most, so a long caption loses its start.
            let mut text = self.caption.as_str();
            let most = (w - 180.).clamp(120., 520.);
            while p.measure(text, Font::Semi(14))?.0 > most
                && let Some((_, rest)) = text.split_once(' ')
            {
                text = rest;
            }
            note(c, p, w, h - 52., text, MIST, true)?;
        }
        Ok(())
    }
}

/// 0 to 1 in 0.16 s, fast first.
fn ease(t: f64) -> f32 {
    let t = (t / 0.16).clamp(0., 1.) as f32;
    1. - (1. - t) * (1. - t)
}

/// A spot as drawn: its name now, its icon and ink.
struct Face {
    title: String,
    icon: &'static str,
    ink: Color,
    /// Written in the icon's key cap.
    cap: String,
    /// Its letter on a keyboard, in brackets after its name; a controller has none.
    key: Option<&'static str>,
}
impl Face {
    fn name(&self) -> String {
        panel::keyed(&self.title, self.key)
    }
}

impl Hud {
    fn face(&self, id: &str) -> Face {
        let plain = |title: String, icon| Face { title, icon, ink: MIST, cap: String::new(), key: None };
        if let Some(s) = self.bar.shortcut(id) {
            let mut f = plain(s.title(!self.host.0), shortcut_icon(&s.icon));
            if s.icon == "key" {
                f.cap = s.keys.last().map_or(String::new(), |&u| shortcut::cap_name(u));
            }
            return f;
        }
        let Some(spot) = panel::spots(panel::device()).into_iter().find(|s| s.id == id) else { return plain(String::new(), "") };
        let on = match id {
            "dictate" => self.dictating == Some(true),
            "lockMouse" => self.relative,
            "fullScreen" => self.full,
            _ => false,
        };
        let title = spot.then.filter(|_| on).or(spot.mac.filter(|_| self.host.0)).unwrap_or(spot.title);
        let mut f = plain(laminar_live::texts::said(title), spot.icon);
        f.key = spot.key.filter(|_| !self.pad);
        if id == "dictate" {
            f.ink = if on { CORAL } else { MIST };
        }
        f
    }

    /// The ring in the bar's glass: the same band, icons and logo, bent.
    fn ringed(&mut self, c: &mut WindowCanvas, p: &mut Painter, w: f32, now: f64, health: u8) -> Result<()> {
        let r = self.ring;
        let k = r.scale;
        let n = usize::from(r.count).min(self.spots.len());
        // It comes in from its edge with the thumb.
        let (fade, away) = if r.whole {
            (ease(now - self.opened_at), 0.)
        } else {
            ((r.out * 2.5).min(1.), if r.left { -190. } else { 190. } * k * (1. - r.out).powi(2))
        };
        let (x, y) = (r.x + away, r.y);
        let (inner, outer) = (ring::INNER * k, ring::OUTER * k);
        self.bar_rect = FRect::new(x - outer, y - outer, 2. * outer, 2. * outer);
        let shape = [n as u32, u32::from(r.whole) + 2 * u32::from(r.left), (k * 1000.) as u32];
        let name = |what: u32, i: u32| [shape[0], shape[1], shape[2], what, i];
        // The glass, or flat where the picture can't be read.
        let ends = (!r.whole).then(|| {
            let (first, step) = ring::spot(n, false, 0);
            let round = (outer - inner) / (outer + inner);
            let (a, b) = ((first - step / 2.).to_radians() + round.asin(), (first + step * (n as f32 - 0.5)).to_radians() - round.asin());
            if r.left { (a, b) } else { (-b, -a) }
        });
        let band = || {
            if r.whole {
                let circle = |r: f32| (0..180).map(|i| (r * (i as f32 * 2f32).to_radians().cos(), r * (i as f32 * 2f32).to_radians().sin())).collect();
                vec![circle(inner), circle(outer)]
            } else {
                vec![r.band()]
            }
        };
        p.shape(c, name(0, 0), band, (x, y + 1.5), Color::RGBA(0, 0, 0, (40. * fade) as u8))?;
        let flat = std::env::var_os("LAMINAR_FLAT_GLASS").is_some();
        let whole = self.bar_rect;
        if flat || !p.frosted(c, whole, Cut::Ring(inner, outer, ends), fade)? {
            p.shape(c, name(0, 0), band, (x, y), Color::RGBA(36, 38, 42, (218. * fade) as u8))?;
        }
        let white = |a: f32| Color::RGBA(255, 255, 255, (255. * a * fade).round() as u8);
        let lit = usize::try_from(r.lit).ok().filter(|&i| i < n);
        // The hairlines beside the lit wedge go, as its own edge shows there.
        for (i, (a, b)) in r.borders().into_iter().enumerate() {
            if lit.is_some_and(|l| i == l || (i + 1) % n == l && (r.whole || l > 0)) {
                continue;
            }
            let line = || {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let half = k.max(1.) / 2. / dx.hypot(dy);
                let (ox, oy) = (-dy * half, dx * half);
                vec![vec![(a.0 + ox, a.1 + oy), (b.0 + ox, b.1 + oy), (b.0 - ox, b.1 - oy), (a.0 - ox, a.1 - oy)]]
            };
            p.shape(c, name(1, i as u32), line, (x, y), white(0.13))?;
        }
        if let Some(l) = lit {
            p.shape(c, name(2, l as u32), || vec![r.wedge(l)], (x, y), white(0.2))?;
        }
        let faces: Vec<Face> = self.spots.iter().take(n).map(|id| self.face(id)).collect();
        for (i, (id, f)) in self.spots.iter().zip(&faces).enumerate() {
            let (ix, iy) = r.icon(i);
            let (cx, cy, size) = (x + ix, y + iy, 22. * k);
            if id == STAYS {
                let state = match health {
                    2 => State::Streaming,
                    1 => State::Adapting,
                    _ => State::Lost,
                };
                let high = 17. * k;
                p.mark(c, cx - high * 2. / 3., cy - high / 2., high, state)?;
                // A coral dot while an app there has the microphone open.
                if self.mic == Some(true) {
                    let (dx, dy, dr) = (cx + high * 0.62, cy - high * 0.62, (high * 0.2).max(3.5));
                    p.circle(c, dx, dy, dr + 1., Color::RGBA(0, 0, 0, (140. * fade) as u8))?;
                    p.circle(c, dx, dy, dr, alpha(CORAL, fade))?;
                }
                continue;
            }
            let ink = Color::RGBA(f.ink.r, f.ink.g, f.ink.b, (f.ink.a as f32 * fade) as u8);
            p.icon(c, f.icon, cx, cy, size, ink)?;
            if !f.cap.is_empty() {
                let font = Font::Semi((size * if f.cap.chars().count() > 1 { 0.3 } else { 0.45 }).round().max(6.) as u16);
                let (tw, th) = p.measure(&f.cap, font)?;
                p.text(c, &f.cap, cx - tw / 2., cy - th / 2., font, ink)?;
            }
        }
        // The middle closes, and says so once letting go there would.
        if r.closes {
            p.shape(c, name(3, 0), || vec![round(20. * k)], (x, y), Color::RGBA(0, 0, 0, (140. * fade) as u8))?;
            p.icon(c, "xmark", x, y, 17. * k, alpha(MIST, if lit.is_none() { 1. } else { 0.8 } * fade))?;
        }
        // Under the thumb only the lit spot has its name, above the ring where
        // no hand is. A waiting ring has all of them.
        let size = 13. * k.clamp(1., 1.3);
        let high = (size * 1.95).round();
        if r.phase == ring::Phase::Waiting {
            let font = Font::Ui(size.round() as u16);
            let mut wide = vec![];
            for f in &faces {
                wide.push(p.measure(&f.name(), font)?.0.ceil() + 20.);
            }
            self.names.clear();
            for (i, ((lx, ly), f)) in r.names(&wide, high, w).into_iter().zip(&faces).enumerate() {
                self.names.push(FRect::new(x + lx - wide[i] / 2., y + ly - high / 2., wide[i], high));
                label(c, p, &f.name(), font, (x + lx, y + ly), (wide[i], high), lit == Some(i), fade)?;
            }
        } else if let Some(f) = lit.map(|l| &faces[l]) {
            let font = Font::Ui((size + 3.).round() as u16);
            let wide = p.measure(&f.name(), font)?.0.ceil() + 28.;
            let lx = x.min(w - wide / 2. - 8.).max(wide / 2. + 8.);
            label(c, p, &f.name(), font, (lx, y - outer - 12. - (high + 8.) / 2.), (wide, high + 8.), false, 1.)?;
        }
        Ok(())
    }

    /// More's rows, as every viewer lists them (clients/icons/icons.json
    /// "panel"): those this viewer has and can do now. First the ring's spots
    /// that the person took off; what is on the ring is not here.
    fn rows(&self) -> Vec<Row> {
        let address = super::shell::CURRENT.lock().map(|a| a.clone()).unwrap_or_default();
        let set = super::shell::settings();
        let short = super::shell::short(&address);
        let screens = super::shell::options(&set, &address, &short, 0);
        let offered = super::shell::CURRENT_SCREENS.load(std::sync::atomic::Ordering::Relaxed) && screens.0.len() > 1;
        let beside = super::shell::further().iter().filter(|m| m.1).count();
        let on_ring = self.menu(ring::MOST_WHOLE);
        let can = |id: &str| match id {
            _ if on_ring.iter().any(|s| s == id) => false,
            "ctrlCommand" => self.mac_keys.is_some(),
            "screen" => offered,
            _ => true,
        };
        let spare = self
            .offered()
            .into_iter()
            .filter(|s| can(s.id) && does(s.id).is_none())
            .map(|s| Row { does: Do::Spot(s.id), title: self.face(s.id).title, value: String::new(), letter: s.key.unwrap_or_default().into() });
        spare
            .chain(panel::rows(panel::device(), can).into_iter().filter_map(|i| {
                let does = does(&i.id)?;
                let on = match does {
                    Do::Key(Key::R) => self.relative,
                    Do::Key(Key::F) => self.full,
                    Do::Key(Key::M) => self.mac_keys == Some(true),
                    Do::Key(Key::S) => self.sound,
                    Do::Key(Key::T) => self.switched() == Some(true),
                    _ => false,
                };
                let value = match does {
                    Do::Key(Key::B) => super::shell::limit_name(super::shell::limit(&set, &address)),
                    Do::Key(Key::V) => {
                        let here = screens.0.iter().find(|o| o.1 == screens.1).map(|o| o.2.clone()).unwrap_or_default();
                        if beside > 0 { format!("{here} +{beside}") } else { here }
                    }
                    // On or Off only: no line of explanation.
                    Do::Key(Key::S | Key::T) => (if on { tr!("On") } else { tr!("Off") }).into(),
                    _ => String::new(),
                };
                let title = laminar_live::texts::said(i.then.as_ref().filter(|_| on).unwrap_or(&i.title));
                Some(Row { does, title, value, letter: i.key.clone().unwrap_or_default() })
            }))
            .collect()
    }

    /// Bandwidth or Screen chosen in More: its choices, in place of the rows. Screen's
    /// end with the monitors that another window can show.
    fn open_sub(&mut self, key: Key) {
        let what = u8::from(key == Key::B);
        let address = super::shell::CURRENT.lock().map(|a| a.clone()).unwrap_or_default();
        let short: String = super::shell::short(&address);
        let (mut list, now) = super::shell::options(&super::shell::settings(), &address, &short, what);
        if what == 0 {
            list.extend(super::shell::further().into_iter().zip(BESIDE..).map(|((m, _), v)| (m.name, v, String::new(), String::new())));
        }
        let focus = list.iter().position(|o| o.1 == now).unwrap_or(0);
        self.sub = Some((what, list, focus));
    }

    /// A short notice over the picture.
    pub fn say(&mut self, s: String) {
        self.toast = s;
        self.toast_until = self.t_now + 3.;
    }

    /// The editor's list: the ring's spots in order, then what could be on it.
    fn editable(&self) -> (Vec<String>, usize) {
        let mut all = self.menu(ring::MOST_WHOLE);
        let on = all.len();
        let rest = self.offered().into_iter().map(|s| s.id.to_owned()).chain(self.bar.shortcuts.iter().map(|s| s.id.clone()));
        let rest: Vec<String> = rest.filter(|id| !all.contains(id)).collect();
        all.extend(rest);
        (all, on)
    }
    /// The person changed the menu: remember it.
    fn kept(&self) {
        if let Err(e) = super::shell::change(|set| { set.bars.insert(self.of.clone(), self.bar.clone()); }) {
            eprintln!("the menu was not kept: {e:#}");
        }
    }
    /// The keys just pressed, as a new shortcut on the menu.
    fn add_shortcut(&mut self, keys: Vec<u16>) {
        let id = (1..).map(|n| format!("s{n}")).find(|id| self.bar.shortcut(id).is_none()).unwrap_or_default();
        self.bar.shortcuts.push(Shortcut { id: id.clone(), name: String::new(), keys, icon: "key".into() });
        let spots = self.menu(ring::MOST_WHOLE);
        if spots.len() < ring::MOST_WHOLE {
            self.bar.switch(&id, &spots);
        }
        self.kept();
    }
    fn drop_shortcut(&mut self, i: usize) {
        let (all, _) = self.editable();
        let spots = self.menu(ring::MOST_WHOLE);
        if let Some(id) = all.get(i) {
            if spots.contains(id) {
                self.bar.switch(id, &spots);
            }
            self.bar.shortcuts.retain(|s| s.id != *id);
            self.kept();
        }
    }

    fn focus(&self) -> usize {
        match (&self.sub, &self.edit) {
            (Some(s), _) => s.2,
            (_, Some(e)) => e.focus,
            _ => self.row.min(self.rows().len().saturating_sub(1)),
        }
    }
    /// Row `i` of what stands in More's place, clicked or chosen.
    fn choose_row(&mut self, i: usize) -> Action {
        if let Some((what, list, _)) = &self.sub {
            let Some(v) = list.get(i).map(|o| o.1) else { return Action::Consumed };
            let (what, v) = chosen_in(*what, v);
            self.close();
            return Action::Choose(what, v);
        }
        if self.edit.is_some() {
            let (all, on) = self.editable();
            let Some(id) = all.get(i) else {
                self.edit = Some(Edit { focus: i, recording: Some(vec![]) });
                return Action::Consumed;
            };
            if i >= on && on >= ring::MOST_WHOLE {
                self.say(tr!("The menu is full. Remove a spot to add another.").into());
            } else {
                self.bar.switch(id, &all[..on]);
                self.kept();
            }
            return Action::Consumed;
        }
        match self.rows().into_iter().nth(i).map(|r| r.does) {
            Some(Do::Key(key @ (Key::B | Key::V))) => {
                self.row = i;
                self.open_sub(key);
                Action::Consumed
            }
            Some(Do::Edit) => {
                self.row = i;
                self.edit = Some(Edit::default());
                Action::Consumed
            }
            Some(Do::Key(key)) => {
                self.close();
                Action::Command(key)
            }
            Some(Do::Spot(id)) => {
                self.close();
                self.take(id)
            }
            None => Action::Consumed,
        }
    }
    /// An arrow key or the D-pad. In a list up and down walk; right opens a row
    /// that has choices and left goes back; in the editor they move a spot.
    fn walk(&mut self, (across, down): (i32, i32)) -> Action {
        if self.ring.shown() {
            self.ring.arrow(across, down, self.t_now);
            return Action::Consumed;
        }
        let to = |at: usize, n: usize| (at.min(n.max(1) - 1) as i32 + down).rem_euclid(n.max(1) as i32) as usize;
        if let Some((_, list, focus)) = &mut self.sub {
            *focus = to(*focus, list.len());
            return if across < 0 { self.back() } else { Action::Consumed };
        }
        if self.edit.is_some() {
            let (all, on) = self.editable();
            let count = all.len() + usize::from(!super::deck());
            let e = self.edit.as_mut().unwrap();
            e.focus = to(e.focus, count);
            if across != 0 && e.focus < on {
                let next = (e.focus as i32 + across).clamp(0, on as i32 - 1) as usize;
                self.bar.shift(&all[e.focus], across, &all[..on]);
                e.focus = next;
                self.kept();
            }
            return Action::Consumed;
        }
        let rows = self.rows();
        let row = to(self.row, rows.len());
        if down != 0 {
            self.row = row;
        }
        match across {
            1 if rows.get(row).is_some_and(Row::list) => self.choose_row(row),
            -1 => self.back(),
            _ => Action::Consumed,
        }
    }
    /// A press on the controller while the menu is open: the D-pad's or
    /// stick's step (right and down count up), A, B.
    pub fn pad_press(&mut self, now: f64, step: (i32, i32), a: bool, b: bool) -> Action {
        self.t_now = now;
        if step == (0, 0) && !a && !b {
            return Action::None;
        }
        self.pressed_at = now;
        if b {
            self.back()
        } else if step != (0, 0) {
            self.walk(step)
        } else if self.ring.shown() {
            // Nothing lit yet: stay.
            if self.ring.lit < 0 {
                return Action::Consumed;
            }
            let step = self.ring.choose();
            self.told(step)
        } else {
            self.choose_row(self.focus())
        }
    }

    /// More, where the ring was, on every viewer the same: the computer and its
    /// numbers under it, the rows, the shortcuts. In a bar's units: its
    /// corner outside, rows `inset` in and rounded at the corner less that,
    /// key caps as far in from their row's edge again. A mouse lights the row
    /// under it; a controller has one focus.
    #[allow(clippy::too_many_arguments)]
    fn panel(&mut self, c: &mut WindowCanvas, p: &mut Painter, (w, h): (f32, f32), host: &str, detail: &str, health: u8, fade: f32) -> Result<()> {
        let mut hits = vec![];
        let sh = Shape::of(self.ring.scale * 40.);
        let (outer, inset, rh) = (sh.outer(), sh.inset(), sh.row());
        let round = outer - inset;
        let pad = self.pad;
        let focused = pad || self.keyed;
        let rows = self.rows();
        let dim = alpha(MIST, 0.62);
        // A list of choices has its row's name over it, which goes back.
        let mut back = None;
        let mut chosen = vec![];
        // Under a choice, or once above those it holds for: what it does.
        let (mut says, mut heads) = (vec![], vec![]);
        // The editor's own shortcuts can go for good.
        let mut own = vec![];
        let (lines, focus) = if let Some(edit) = &self.edit {
            back = Some(format!("‹  {}", tr!("Edit quick menu")));
            let (all, on) = self.editable();
            let mut lines: Vec<(String, String, Color)> = vec![];
            for (i, id) in all.iter().enumerate() {
                let keys = self.bar.shortcut(id).filter(|s| !s.name.trim().is_empty()).map_or(String::new(), |s| shortcut::spell(&s.keys, !self.host.0));
                lines.push((self.face(id).title, keys, MIST));
                chosen.push(i < on);
                own.push(self.bar.shortcut(id).is_some());
            }
            if !super::deck() {
                let words = if edit.recording.is_some() { tr!("Press shortcut keys") } else { tr!("New shortcut") };
                lines.push((words.into(), String::new(), if edit.recording.is_some() { FLOW } else { MIST }));
            }
            (lines, edit.focus)
        } else if let Some((what, list, f)) = &self.sub {
            let address = super::shell::CURRENT.lock().map(|a| a.clone()).unwrap_or_default();
            let short = super::shell::short(&address);
            let now = super::shell::options(&super::shell::settings(), &address, &short, *what).1;
            back = Some(format!("‹  {}", [tr!("Screen"), tr!("Bandwidth")][*what as usize]));
            let beside = super::shell::further();
            chosen = list
                .iter()
                .map(|o| o.1.checked_sub(BESIDE).map_or(o.1 == now, |i| beside.get(i as usize).is_some_and(|m| m.1)))
                .collect();
            heads.extend(super::shell::shared_line(list));
            let first = heads.first().map_or(usize::MAX, |s: &(usize, String)| s.0);
            heads.extend(list.iter().position(|o| o.1 == BESIDE).map(|at| (at, panel::also())));
            says = list.iter().enumerate().map(|(i, o)| if i < first { o.3.clone() } else { String::new() }).collect();
            let lines: Vec<(String, String, Color)> =
                list.iter().map(|o| (o.0.clone(), String::new(), MIST)).collect();
            (lines, *f)
        } else {
            let lines = rows
                .iter()
                .map(|r| {
                    // Only a list to choose from has the mark, not a switch's On or Off.
                    let value = if r.list() { format!("{}  ›", r.value).trim_start().to_owned() } else { r.value.clone() };
                    (panel::keyed(&r.title, Some(&r.letter).filter(|_| !pad).map(|l| l.as_str())), value, if r.does == Do::Key(Key::Q) { CORAL } else { MIST })
                })
                .collect();
            (lines, self.row.min(rows.len().saturating_sub(1)))
        };
        let note_ink = if health == 2 { dim } else { state_ink(health) };
        let cap = (rh - 2. * (rh * 0.2).round()).round();
        let q = (rh - cap) / 2.;
        let size = (rh * 0.46).round() as u16;
        let (font, small) = (Font::Ui(size), Font::Ui(size.saturating_sub(2)));
        let pw = (sh.d * 7.4).round();
        let rule = (inset / 2.).round();
        // The header on every viewer: the computer, its numbers under it. The name has the whole line.
        let head = (rh * 1.5).round();
        let tiny = Font::Ui(size.saturating_sub(3));
        let step = (p.measure("Ag", tiny)?.1).round();
        let room = pw - 2. * inset - 2. * round;
        let mut wrapped = vec![];
        for line in &says {
            wrapped.push(if line.is_empty() { vec![] } else { wrap(p, line, tiny, room, 3)? });
        }
        let under = |i: usize| wrapped.get(i).map_or(0., |l: &Vec<String>| if l.is_empty() { 0. } else { l.len() as f32 * step });
        let above = step + 2. * q;
        let tall = lines.len() as f32 * rh + (0..lines.len()).map(under).sum::<f32>() + above * heads.len() as f32;
        let ph = 2. * inset + head + 2. * (2. * rule + 1.) + tall + if back.is_some() { rh } else { 0. } + rh;
        // Round the ring's middle, whole on the screen.
        let m = FRect::new(within(self.ring.x, pw, w), within(self.ring.y, ph, h), pw, ph);
        self.bar_rect = m;
        bubble(c, p, m, outer, fade)?;
        let (x0, x1) = (m.x + inset, m.x + m.w - inset);
        let centred = |p: &mut Painter, s: &str, f: Font, top: f32| -> Result<(f32, f32)> {
            let (tw, th) = p.measure(s, f)?;
            Ok((tw, top + (rh - th) / 2.))
        };
        // The computer and its numbers on one line: the numbers on the right,
        // the name shortened into what is left.
        let mut y = m.y + inset;
        let title = super::shell::fit(p, host, Font::Semi(size), x1 - x0 - 2. * round)?;
        let (_, th) = p.measure(&title, Font::Semi(size))?;
        let (_, nh) = p.measure(detail, small)?;
        let top = y + ((head - th - nh - 2.) / 2.).round();
        p.text(c, &title, x0 + round, top, Font::Semi(size), alpha(MIST, fade))?;
        p.text(c, detail, x0 + round, top + th + 2., small, alpha(note_ink, fade))?;
        y += head + rule;
        p.rrect(c, FRect::new(x0 + round, y, x1 - x0 - 2. * round, 1.), 0., alpha(MIST, 0.12 * fade))?;
        y += 1. + rule;
        let hover = self.hover;
        let over = |r: &FRect| hover.is_some_and(|(hx, hy)| hx >= r.x && hx < r.x + r.w && hy >= r.y && hy < r.y + r.h);
        if let Some(name) = &back {
            let row = FRect::new(x0, y, x1 - x0, rh);
            if !pad && over(&row) {
                p.rrect(c, row, round, alpha(MIST, 0.10 * fade))?;
            }
            let (_, ly) = centred(p, name, Font::Semi(size), y)?;
            p.text(c, name, row.x + round, ly, Font::Semi(size), alpha(MIST, fade))?;
            hits.push((row, BACK));
            y += rh;
        }
        for (i, (label, value, ink)) in lines.iter().enumerate() {
            if let Some((_, line)) = heads.iter().find(|s| s.0 == i) {
                p.text(c, line, x0 + round, y + 1.5 * q, tiny, alpha(dim, fade))?;
                y += above;
            }
            let row = FRect::new(x0, y, x1 - x0, rh + under(i));
            let id = MORE + i as u8;
            let pressed = matches!(self.press, Some(Press { hit: Some(h), .. }) if h == id);
            let a = if pressed { 0.18 } else if !pad && over(&row) { 0.10 } else { 0. };
            if a > 0. {
                p.rrect(c, row, round, alpha(MIST, a * fade))?;
            }
            let (_, ly) = centred(p, label, font, y)?;
            p.text(c, label, row.x + round, ly, font, alpha(*ink, fade))?;
            let mut right = x1 - round;
            if own.get(i) == Some(&true) && !pad {
                let cross = FRect::new(x1 - rh, y, rh, rh);
                p.icon(c, "xmark", cross.x + rh / 2., y + rh / 2., rh * 0.42, alpha(MIST, if over(&cross) { 1. } else { 0.5 } * fade))?;
                hits.push((cross, DROP + i as u8));
            }
            if own.iter().any(|&o| o) && !pad {
                right -= rh * 0.7;
            }
            if !value.is_empty() {
                let (vw, vy) = centred(p, value, small, y)?;
                let vx = if own.is_empty() { right } else { right - rh * 0.8 };
                p.text(c, value, vx - vw, vy, small, alpha(MIST, 0.6 * fade))?;
            }
            if chosen.get(i) == Some(&true) {
                p.tick(c, right - rh * 0.4, y + rh / 2., rh * 0.4, alpha(FLOW, fade))?;
            }
            // Keys and the controller move focus; a mouse lights the row under it.
            if focused && i == focus {
                p.ring(c, FRect::new(row.x - 3., row.y - 3., row.w + 6., row.h + 6.), round + 3., 3., alpha(MIST, 0.18))?;
                p.ring(c, row, round, 2.5, MIST)?;
            }
            for (at, line) in wrapped.get(i).into_iter().flatten().enumerate() {
                p.text(c, line, row.x + round, y + rh - q + at as f32 * step, tiny, alpha(dim, fade))?;
            }
            hits.push((row, id));
            y += row.h;
        }
        y += rule;
        p.rrect(c, FRect::new(x0 + round, y, x1 - x0 - 2. * round, 1.), 0., alpha(MIST, 0.12 * fade))?;
        y += 1. + rule;
        // The shortcuts, from the left: every viewer's in the same place.
        let mut lx = x0 + round;
        // Words of another language may need smaller letters.
        let (mut all, room) = (panel::footer(pad), x1 - x0 - 2. * round);
        all.retain(|(letter, _)| letter != "D" || self.dictating.is_some());
        let mut small = small;
        let mut part = 1.;
        for less in 3..7 {
            let (mut fixed, mut words) = (14. * (all.len() as f32 - 1.), 0.);
            for (letter, label) in &all {
                fixed += (p.measure(letter, Font::Semi((cap * 0.62).round() as u16))?.0 + cap * 0.5).max(cap) + 6.;
                words += p.measure(label, small)?.0;
            }
            if fixed + words <= room {
                break;
            }
            match less {
                6 => part = ((room - fixed) / words).max(0.), // Then cut off.
                _ => small = Font::Ui(size.saturating_sub(less).max(8)),
            }
        }
        for (letter, label) in all {
            let there = match &*letter {
                "T" => self.mic.is_some(),
                _ => true,
            };
            let ink = if there { dim } else { alpha(MIST, 0.3) };
            let cw = key_cap_in(c, p, lx, y + q, cap, round - q, &letter)?;
            let most = p.measure(&label, small)?.0 * part;
            let label = super::shell::fit(p, &label, small, most)?;
            let (lw, ly) = centred(p, &label, small, y)?;
            p.text(c, &label, lx + cw + 6., ly, small, alpha(ink, fade))?;
            lx += cw + 6. + lw + 14.;
        }
        hits.push((m, 9));
        self.hits = hits;
        Ok(())
    }

    /// The mark, by the rule every client shares: 2 well, 1 rough, 0 when
    /// nothing arrives.
    fn health(&self, now: f64) -> u8 {
        if self.stalled(now) { 0 } else { self.felt }
    }
}

/// Where something `long` starts so that its middle is at `at`, 12 from both
/// ends of a screen of `room` where it fits.
fn within(at: f32, long: f32, room: f32) -> f32 {
    (at - long / 2.).min(room - long - 12.).max(12f32.min((room - long) / 2.)).round()
}
fn round(r: f32) -> Vec<(f32, f32)> {
    (0..90).map(|i| (i as f32 * 4f32).to_radians()).map(|a| (r * a.cos(), r * a.sin())).collect()
}
impl Hud {
    /// A step of the ring at (x, y); a spot's name beside it counts as the spot.
    fn aimed(&mut self, x: f32, y: f32, step: impl FnOnce(&mut Ring, f32, f32) -> Step) -> Step {
        let r = &mut self.ring;
        let named = if r.phase == ring::Phase::Waiting && (x - r.x).hypot(y - r.y) > ring::OUTER * r.scale { self.names.iter().take(r.count as usize).position(|n| x >= n.x && x < n.x + n.w && y >= n.y && y < n.y + n.h) } else { None };
        let (x, y) = named.map_or((x, y), |i| (r.x + r.icon(i).0, r.y + r.icon(i).1));
        step(r, x, y)
    }
}

/// A name beside the ring, its middle at (x, y).
#[allow(clippy::too_many_arguments)]
fn label(c: &mut WindowCanvas, p: &mut Painter, text: &str, font: Font, (x, y): (f32, f32), (w, h): (f32, f32), lit: bool, fade: f32) -> Result<()> {
    let r = FRect::new((x - w / 2.).round(), (y - h / 2.).round(), w, h);
    let (tw, th) = p.measure(text, font)?;
    let pill = |less: f32| {
        let (a, b) = (h / 2. - less, w / 2. - h / 2.);
        move || vec![round(a).into_iter().map(|(x, y)| (x + b.copysign(x), y)).collect()]
    };
    let (middle, name) = ((r.x + w / 2., r.y + h / 2.), |less: u32| [w as u32, h as u32, 0, 9, less]);
    if !lit {
        p.shape(c, name(0), pill(0.), middle, alpha(MIST, 0.14 * fade))?;
    }
    let ink = if lit { alpha(MIST, fade) } else { Color::RGBA(26, 26, 26, (209. * fade) as u8) };
    p.shape(c, name(1), pill(0.5), middle, ink)?;
    p.text(c, text, r.x + (w - tw) / 2., r.y + (h - th) / 2., font, alpha(if lit { ABYSS } else { MIST }, fade))?;
    Ok(())
}

/// Glass with a corner of `radius`.
pub fn bubble(c: &mut WindowCanvas, p: &mut Painter, r: FRect, radius: f32, fade: f32) -> Result<()> {
    let shade = Color::RGBA(0, 0, 0, (40. * fade) as u8);
    p.rrect(c, FRect::new(r.x, r.y + 1.5, r.w, r.h), radius, shade)?;
    if std::env::var_os("LAMINAR_FLAT_GLASS").is_none() && p.frosted(c, r, Cut::Corner(radius), fade)? {
        return Ok(());
    }
    p.card(c, r, radius, Color::RGBA(36, 38, 42, (218. * fade) as u8), alpha(MIST, 0.17 * fade))
}

/// The bar's proportions, shared by every viewer (clients/icons/icons.json):
/// all in units of the button circle `d`.
pub struct Shape {
    /// The button circle.
    pub d: f32,
    /// Round the circles and at both ends.
    pub pad: f32,
}
impl Shape {
    fn ratios() -> &'static serde_json::Value {
        static BAR: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        BAR.get_or_init(|| {
            serde_json::from_str::<serde_json::Value>(include_str!("../../icons/icons.json")).map(|v| v["bar"].clone()).unwrap_or_default()
        })
    }
    fn of(d: f32) -> Self {
        let r = |k: &str, or: f64| Self::ratios()[k].as_f64().unwrap_or(or) as f32;
        Shape { d, pad: (d * r("pad", 0.1)).round() }
    }
    /// A keyboard-and-mouse screen `w` x `h` points; the Deck and controllers
    /// get a phone strip's size in hand (40 pt is about 52 Deck pixels).
    pub fn for_screen(w: f32, h: f32, pad: bool) -> Self {
        let r = |k: &str, or: f64| Self::ratios()[k].as_f64().unwrap_or(or) as f32;
        if pad {
            return Self::of(r("deck", 40.));
        }
        Self::of((w.min(h) * r("desktop_short", 0.032)).round().clamp(r("desktop_min", 32.), r("desktop_max", 44.)))
    }
    /// The band's thickness.
    pub fn thick(&self) -> f32 {
        self.d + 2. * self.pad
    }
    /// The corner of everything that sits beside the bar (More): the bar's own.
    pub fn outer(&self) -> f32 {
        self.thick() / 2.
    }
    /// A panel's padding; its rows' corner is outer minus this.
    pub fn inset(&self) -> f32 {
        2. * self.pad
    }
    /// A panel row: as tall as the circle less the padding, so rounded
    /// at outer minus inset all round.
    pub fn row(&self) -> f32 {
        self.d - 2. * self.pad
    }
}

/// Hits from here on are rows of More, and from there on their crosses.
const MORE: u8 = 100;
const DROP: u8 = 180;
/// "‹ Screen" over its choices.
const BACK: u8 = 99;
/// In Screen's list, from here on: a monitor for another window, by its place in `further`.
const BESIDE: u32 = 1 << 16;
/// What a row of a list stands for.
fn chosen_in(what: u8, value: u32) -> (u8, u32) {
    value.checked_sub(BESIDE).map_or((what, value), |at| (super::shell::MONITORS, at))
}

fn state_ink(health: u8) -> Color {
    if health == 1 { AMBER } else { CORAL }
}

/// Where the live-mic dot sits (top right), with room to click it.
fn mic_dot(w: f32) -> FRect {
    FRect::new(w - 16. - 24., 16., 24., 24.)
}

/// A letter in a cap `h` tall, its top-left at (x, y); `round` is its corner
/// (the row's corner less the space round the cap). Returns its width.
fn key_cap_in(c: &mut WindowCanvas, p: &mut Painter, x: f32, y: f32, h: f32, round: f32, letter: &str) -> Result<f32> {
    let f = Font::Semi((h * 0.62).round() as u16);
    let (lw, lh) = p.measure(letter, f)?;
    let r = FRect::new(x, y, (lw + h * 0.5).max(h), h);
    p.rrect(c, r, round.min(h / 2.), alpha(MIST, 0.16))?;
    p.text(c, letter, r.x + (r.w - lw) / 2., r.y + (r.h - lh) / 2., f, MIST)?;
    Ok(r.w)
}




/// The microphone is live: shown over the picture, menu open or not.
pub fn live_mic(c: &mut WindowCanvas, p: &Painter, x: f32, y: f32) -> Result<()> {
    p.circle(c, x, y, 11., OVERLAY_STRONG)?;
    p.circle(c, x, y, 10., CORAL)?;
    p.rrect(c, FRect::new(x - 2.5, y - 6.5, 5., 8.), 2.5, MIST)?;
    p.rrect(c, FRect::new(x - 0.75, y + 2., 1.5, 3.5), 0.5, MIST)?;
    p.rrect(c, FRect::new(x - 3.5, y + 5., 7., 1.5), 0.5, MIST)
}

pub fn administrator(app: &str) -> String {
    tr!("Administrator control: {app}", app = app)
}

/// A small rounded label in the corner or a toast, in the same glass.
pub fn note(c: &mut WindowCanvas, p: &mut Painter, w: f32, y: f32, text: &str, ink: Color, center: bool) -> Result<()> {
    let (tw, _) = p.measure(text, Font::Semi(14))?;
    let r = FRect::new(if center { (w - tw - 32.) / 2. } else { 16. }, y, tw + 32., 36.);
    p.card(c, r, 18., Color::RGBA(22, 30, 48, 228), alpha(MIST, 0.18))?;
    p.text(c, text, r.x + 16., r.y + 9., Font::Semi(14), ink)?;
    Ok(())
}

pub fn dim(c: &mut WindowCanvas, p: &Painter, w: f32, h: f32) -> Result<()> {
    c.set_blend_mode(BlendMode::Blend);
    c.set_draw_color(Color::RGBA(0, 0, 0, 115));
    c.fill_rect(FRect::new(0., 0., w * p.k, h * p.k))?;
    Ok(())
}

pub fn chip(c: &mut WindowCanvas, p: &mut Painter, w: f32, h: f32, host: &str, secs: f64, cause: &str) -> Result<()> {
    let (text, more) = if cause == laminar_live::ASKING {
        (tr!("{name} is asking for permission", name = host), Some(tr!("Someone needs to respond at {name}.", name = host)))
    } else {
        (tr!("Reconnecting to {host}… {seconds} s", host = host, seconds = secs.max(0.) as u64), None)
    };
    let text = super::shell::fit(p, &text, Font::Semi(14), w - 80.)?;
    let more = more.map(|line| super::shell::fit(p, &line, Font::Ui(13), w - 80.)).transpose()?;
    let (tw, _) = p.measure(&text, Font::Semi(14))?;
    let (wide, tall) = match &more {
        Some(line) => (tw.max(p.measure(line, Font::Ui(13))?.0), 58.),
        None => (tw, 44.),
    };
    let r = FRect::new((w - wide - 64.) / 2., (h - tall) / 2., wide + 64., tall);
    p.rrect(c, r, 18., OVERLAY_STRONG)?;
    p.mark(c, r.x + 16., h / 2. - 8., 16., State::Reconnecting)?;
    p.text(c, &text, r.x + 46., r.y + if more.is_some() { 9. } else { 13. }, Font::Semi(14), MIST)?;
    if let Some(line) = more {
        p.text(c, &line, r.x + 46., r.y + 30., Font::Ui(13), HAZE)?;
    }
    Ok(())
}

/// When the Lost sheet replaces the chip: after REDIAL_FOR_MS of dialing
/// again once a stream ran, as on every viewer; 5 s before any did (the
/// host was never reached, so say so sooner).
pub fn lost_after(streamed: bool) -> std::time::Duration {
    if streamed {
        std::time::Duration::from_millis(laminar_live::REDIAL_FOR_MS.into())
    } else {
        std::time::Duration::from_secs(5)
    }
}

/// Greedy word wrap to `width`, at most `lines` lines.
pub fn wrap(p: &mut Painter, text: &str, f: Font, width: f32, lines: usize) -> Result<Vec<String>> {
    let mut out: Vec<String> = vec![];
    let mut line = String::new();
    for word in text.split(' ') {
        let next = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
        if !line.is_empty() && p.measure(&next, f)?.0 > width {
            out.push(std::mem::replace(&mut line, word.to_owned()));
        } else {
            line = next;
        }
    }
    out.push(line);
    out.truncate(lines);
    Ok(out)
}

/// The Lost sheet. Returns the button rects (Reconnect, Back).
#[allow(clippy::too_many_arguments)]
pub fn lost(
    c: &mut WindowCanvas,
    p: &mut Painter,
    w: f32,
    h: f32,
    host: &str,
    address: &str,
    cause: &str,
    // False before any stream ran: the host was never reached.
    streamed: bool,
    offer: Option<super::locked::Offer>,
) -> Result<(FRect, FRect)> {
    let taken = cause == laminar_live::TAKEN_OVER;
    let disconnected = cause == laminar_live::DISCONNECTED;
    let removed = forgotten(cause);
    let in_use = busy(cause) && !taken;
    let mac = offer == Some(super::locked::Offer::SignIn);
    let unlock = offer == Some(super::locked::Offer::Unlock);
    let asking = cause == laminar_live::ASKING;
    let title = if asking {
        tr!("{name} is asking for permission", name = host)
    } else if mac {
        tr!("No one is signed in to {name}", name = host)
    } else if unlock {
        tr!("{name} is locked", name = host)
    } else if taken {
        tr!("Another device took over").to_owned()
    } else if disconnected {
        tr!("{host} ended the session", host = host)
    } else if removed {
        tr!("Removed from {host}", host = host)
    } else if in_use {
        tr!("{host} is in use", host = host)
    } else if streamed {
        tr!("Lost connection to {host}", host = host)
    } else {
        tr!("Can’t reach {host}", host = host)
    };
    // The same words as the Mac and iPhone viewers' Lost sheet.
    let (cause, more): (String, &str) = if offer == Some(super::locked::Offer::Changed) {
        (super::locked::changed(host), "")
    } else if asking {
        (if unlock { String::new() } else { tr!("Someone needs to respond at {name}.", name = host) }, "")
    } else if mac {
        (tr!("Sign in from here to continue.").to_owned(), "")
    } else if unlock {
        (tr!("No one is signed in. Sign in from here to continue.").to_owned(), "")
    } else if taken {
        (tr!("Reconnect to use {host} here again.", host = host), "")
    } else if disconnected {
        (tr!("Reconnect to start a new session.").into(), "")
    } else if removed {
        (tr!("Pair again to connect.").into(), "")
    } else if in_use {
        (tr!("Another device is using this computer. Take over to control it here.").into(), "")
    } else if streamed {
        (
            laminar_live::viewer::lost_text(host),
            "",
        )
    } else if laminar_live::viewer::unreachable(cause, address).is_some() {
        // The title already says it can't be reached, by the computer's name.
        (laminar_live::viewer::advice(address).into(), tr!("Retrying in the background…"))
    } else {
        (laminar_live::texts::said(cause).chars().take(200).collect(), tr!("Retrying in the background…"))
    };
    // The card grows with its words, so the buttons always sit below them.
    let lines = if cause.is_empty() { vec![] } else { wrap(p, &cause, Font::Ui(13), 460. - 48., 5)? };
    let words = lines.len() as f32 * 19. + if more.is_empty() { 0. } else { 22. };
    // A computer can have a long name.
    let mut titles = wrap(p, &title, Font::Semi(20), 460. - 48., 3)?;
    for t in &mut titles {
        *t = super::shell::fit(p, t, Font::Semi(20), 460. - 48.)?;
    }
    let head = 76. + titles.len() as f32 * 26.;
    // Without words the buttons follow the title.
    let least = if cause.is_empty() && more.is_empty() { 0. } else { 300. };
    let tall = (head + words + 28. + 84. + 28.).max(least);
    let sheet = FRect::new((w - 460.) / 2., (h - tall) / 2., 460., tall);
    p.card(c, sheet, 20., OVERLAY_STRONG, alpha(MIST, 0.16))?;
    p.mark(c, sheet.x + 24., sheet.y + 26., 24., State::Lost)?;
    for (i, t) in titles.iter().enumerate() {
        p.text(c, t, sheet.x + 24., sheet.y + 64. + i as f32 * 26., Font::Semi(20), MIST)?;
    }
    let mut y = sheet.y + head;
    for line in lines {
        p.text(c, &line, sheet.x + 24., y, Font::Ui(13), HAZE)?;
        y += 19.;
    }
    if !more.is_empty() {
        p.text(c, more, sheet.x + 24., y + 3., Font::Ui(13), HAZE)?;
    }
    let buttons = sheet.y + sheet.h - 28. - 84.;
    let again = FRect::new(sheet.x + 24., buttons, sheet.w - 48., 36.);
    let label = if asking && unlock {
        tr!("Answer here")
    } else if mac {
        tr!("Sign in")
    } else if unlock {
        tr!("Unlock here")
    } else if in_use {
        tr!("Take over")
    } else if removed {
        tr!("Pair again")
    } else {
        tr!("Reconnect")
    };
    super::shell::button(p, c, again, label, super::shell::Btn::Primary)?;
    let back = FRect::new(sheet.x + 24., buttons + 48., sheet.w - 48., 36.);
    super::shell::button(p, c, back, tr!("Back to computers"), super::shell::Btn::Secondary)?;
    Ok((again, back))
}

/// The host ended the session on purpose and the viewer must not dial again
/// by itself: another device took over, Disconnect, or this device removed.
pub fn ended(cause: &str) -> bool {
    [laminar_live::TAKEN_OVER, laminar_live::DISCONNECTED].contains(&cause) || forgotten(cause)
}

/// The computer doesn't know this device: removed there during a session,
/// or unknown when it dialled. Pairing again is offered, never started.
pub fn forgotten(cause: &str) -> bool {
    cause == laminar_live::REMOVED || cause.ends_with(laminar_live::FORGOTTEN)
}

/// Another viewer has the host: offer Take over instead of retrying.
pub fn busy(cause: &str) -> bool {
    cause.ends_with(laminar_live::BUSY)
}

#[cfg(test)]
mod busy_tests {
    use super::{Action, Do, Key, STAYS};
    use crate::input::{Input, Switch};
    use sdl3::{event::{Event, WindowEvent}, keyboard::{Mod as M, Scancode as S}};
    fn hud() -> super::Hud {
        let mut hud = super::Hud::new();
        (hud.bar, hud.mic, hud.dictating, hud.host) = (Default::default(), Some(false), Some(false), (true, false));
        hud
    }
    const ROOM: (f32, f32) = (1280., 720.);
    fn key(scan: S, keymod: M, down: bool) -> Event {
        let keycode = Key::from_scancode(scan, keymod, true);
        let (timestamp, window_id, which, raw, scancode, repeat) = (0, 1, 0, 0, Some(scan), false);
        if down {
            Event::KeyDown { timestamp, window_id, which, raw, keycode, scancode, keymod, repeat }
        } else {
            Event::KeyUp { timestamp, window_id, which, raw, keycode, scancode, keymod, repeat }
        }
    }
    fn focus(win_event: WindowEvent) -> Event {
        Event::Window { timestamp: 0, window_id: 1, win_event }
    }
    #[test]
    fn the_desktops_keys_leave_the_ring_alone() {
        let mut h = hud();
        h.call(None, ROOM, false, 1.);
        let lit = h.ring.lit;
        for (scan, mods) in [
            (S::LAlt, M::LALTMOD), (S::Tab, M::LALTMOD), (S::LShift, M::LALTMOD | M::LSHIFTMOD),
            (S::Tab, M::LALTMOD | M::LSHIFTMOD), (S::Escape, M::LALTMOD), (S::Space, M::LALTMOD),
            (S::LGui, M::LGUIMOD), (S::Q, M::LGUIMOD), (S::Up, M::LGUIMOD), (S::Return, M::LGUIMOD),
        ] {
            assert!(matches!(h.event(&key(scan, mods, true), 1., ROOM.0, ROOM.1), Action::Consumed));
            assert!(h.round() && !h.grab_keys() && h.ring.lit == lit && !h.keyed);
        }
        assert!(matches!(h.event(&key(S::F, M::NOMOD, true), 1., ROOM.0, ROOM.1), Action::Command(Key::F)));
        h.call(None, ROOM, false, 2.);
        assert!(!h.open() && h.grab_keys());
    }
    #[test]
    fn menu_letters_still_work_with_shift_or_ctrl() {
        for mods in [M::LSHIFTMOD, M::LCTRLMOD] {
            let mut h = hud();
            h.call(None, ROOM, false, 1.);
            for scan in [S::F, S::Q, S::S, S::R, S::D, S::M, S::V] {
                let local = match scan {
                    S::V => cfg!(windows),
                    _ => true,
                };
                let action = h.event(&key(scan, mods, true), 1., ROOM.0, ROOM.1);
                assert_eq!(matches!(action, Action::Command(_)), local);
                if !h.open() {
                    h.call(None, ROOM, false, 1.);
                }
            }
        }
    }
    #[test]
    fn shortcuts_leave_the_ring_and_more_whole() {
        for more in [false, true] {
            for (prefix, scan) in [
                (vec![], S::T),
                (vec![(S::LShift, M::LSHIFTMOD)], S::T),
                (vec![(S::LShift, M::LSHIFTMOD)], S::H),
                (vec![(S::RShift, M::RSHIFTMOD)], S::_1),
                (vec![(S::LCtrl, M::LCTRLMOD)], S::C),
                (vec![(S::LAlt, M::LALTMOD)], S::F),
                (vec![(S::LAlt, M::LALTMOD)], S::F4),
                (vec![(S::RAlt, M::RALTMOD)], S::Q),
                (vec![(S::LCtrl, M::LCTRLMOD), (S::RAlt, M::RALTMOD)], S::Q),
            ] {
                let mut h = hud();
                h.call(None, ROOM, false, 1.);
                if more {
                    h.open_more(None);
                }
                let mut input = Input::new();
                input.physical = true;
                let mut mods = M::NOMOD;
                for &(s, bit) in &prefix {
                    mods |= bit;
                    assert!(matches!(h.event(&key(s, mods, true), 1., ROOM.0, ROOM.1), Action::Consumed));
                    assert!(h.open() && !h.grab_keys());
                }
                let down = key(scan, mods, true);
                let Action::GiveBack(mut events) = h.event(&down, 1., ROOM.0, ROOM.1) else { panic!() };
                assert!(!h.open() && h.grab_keys());
                events.push(key(scan, mods, false));
                for &(s, bit) in prefix.iter().rev() {
                    mods.remove(bit);
                    events.push(key(s, mods, false));
                }
                let got: Vec<_> = events.into_iter().flat_map(|e| input.actions(Some(e), 1.)).map(|a| (a.kind, a.key)).collect();
                let keys = prefix.iter().map(|p| p.0 as u16).chain([scan as u16]);
                let want: Vec<_> = keys.clone().map(|k| (11, k)).chain(keys.rev().map(|k| (12, k))).collect();
                assert_eq!(got, want);
                assert!(input.release().is_empty());
            }
        }
    }
    #[test]
    fn alt_gr_text_still_arrives_once() {
        let mut h = hud();
        h.call(None, ROOM, false, 1.);
        let mut input = Input::new();
        let mods = M::LCTRLMOD | M::RALTMOD;
        let Action::GiveBack(mut events) = h.event(&key(S::Q, mods, true), 1., ROOM.0, ROOM.1) else { panic!() };
        events.push(Event::TextInput { timestamp: 0, window_id: 1, text: "@".into() });
        let typed: Vec<_> = events.into_iter().flat_map(|e| input.actions(Some(e), 1.)).map(|a| (a.kind, a.key)).collect();
        assert_eq!(typed, [(4, b'@' as u16)]);
    }
    #[test]
    fn leaving_closes_each_page_even_while_recording() {
        for page in ["ring", "more", "bandwidth", "edit", "record"] {
            let mut h = hud();
            h.call(None, ROOM, false, 1.);
            if page != "ring" {
                h.open_more(Some(if page == "record" { "edit" } else { page }));
            }
            if page == "record" {
                h.choose_row(h.editable().0.len());
            }
            assert!(h.open());
            assert_eq!(h.grab_keys(), page == "record");
            assert!(matches!(h.event(&focus(WindowEvent::FocusLost), 1., ROOM.0, ROOM.1), Action::None));
            assert!(!h.open() && h.sub.is_none() && h.edit.is_none());
        }
    }
    #[test]
    fn recording_takes_alt_tab() {
        let mut h = hud();
        h.open_more(Some("edit"));
        h.choose_row(h.editable().0.len());
        for scan in [S::LAlt, S::Tab] {
            assert!(h.grab_keys());
            assert!(matches!(h.event(&key(scan, M::LALTMOD, true), 1., ROOM.0, ROOM.1), Action::Consumed));
        }
        assert_eq!(h.bar.shortcuts[0].keys, [226, 43]);
        assert!(h.open() && !h.grab_keys());
    }
    #[test]
    fn coming_back_held_keys_stay_here_until_up() {
        let mut input = Input::new();
        input.physical = true;
        let mut switch = Switch::new();
        let mut send = |mut e, now| {
            if switch.keeps(&mut e, now, None) { vec![] } else { input.actions(e, 1.) }
        };
        let mut tab_repeat = key(S::Tab, M::NOMOD, true);
        if let Event::KeyDown { repeat, .. } = &mut tab_repeat {
            *repeat = true;
        }
        for e in [
            Some(focus(WindowEvent::FocusLost)), Some(focus(WindowEvent::FocusGained)),
            Some(key(S::LAlt, M::LALTMOD, true)), None, Some(key(S::Tab, M::LALTMOD, true)),
            Some(key(S::LAlt, M::NOMOD, false)), Some(tab_repeat), Some(key(S::Tab, M::NOMOD, false)),
            Some(focus(WindowEvent::FocusLost)), Some(focus(WindowEvent::FocusGained)),
            Some(key(S::RGui, M::RGUIMOD, true)), Some(key(S::RGui, M::NOMOD, false)),
        ] {
            assert!(send(e, 1.).is_empty());
        }
        assert_eq!(send(Some(key(S::LAlt, M::LALTMOD, true)), 1.11)[0].key, 226);
        let tab = send(Some(key(S::Tab, M::LALTMOD, true)), 1.12)[0];
        assert_eq!((tab.kind, tab.key, tab.modifiers), (11, 43, 2));
        assert_eq!(input.release().iter().map(|a| (a.kind, a.key)).collect::<Vec<_>>(), [(12, 43), (12, 226)]);
    }
    #[test]
    fn windows_can_report_a_held_tab_as_a_fresh_press() {
        let mut switch = Switch::new();
        let gained = || Some(focus(WindowEvent::FocusGained));
        let tab = |down| Some(key(S::Tab, M::NOMOD, down));
        let held = Some((M::LALTMOD, true));
        assert!(!switch.keeps(&mut gained(), 1., held));
        assert!(!switch.keeps(&mut None, 1., held));
        assert!(switch.keeps(&mut Some(key(S::LAlt, M::LALTMOD, true)), 1., None));
        assert!(switch.keeps(&mut Some(key(S::LAlt, M::NOMOD, false)), 1., None));
        assert!(switch.keeps(&mut tab(true), 1.2, None));
        assert!(switch.keeps(&mut tab(false), 1.3, None));
        assert!(!switch.keeps(&mut tab(true), 1.4, None));
        // No repeat before release: SDL won't report either up.
        switch.keeps(&mut gained(), 2., held);
        switch.keeps(&mut None, 2., Some((M::NOMOD, false)));
        assert!(!switch.keeps(&mut Some(key(S::LAlt, M::LALTMOD, true)), 2.01, None));
        assert!(!switch.keeps(&mut tab(true), 2.02, None));
    }
    #[test]
    fn linux_return_window_spans_batches_and_only_takes_switch_keys() {
        let mut switch = Switch::new();
        switch.keeps(&mut Some(focus(WindowEvent::FocusGained)), 1., None);
        for (scan, bit) in [(S::LShift, M::LSHIFTMOD), (S::RCtrl, M::RCTRLMOD)] {
            assert!(!switch.keeps(&mut Some(key(scan, bit, true)), 1., None));
            assert!(!switch.keeps(&mut Some(key(scan, M::NOMOD, false)), 1., None));
        }
        switch.keeps(&mut None, 1.01, None);
        for (scan, bit) in [(S::Tab, M::NOMOD), (S::RAlt, M::RALTMOD), (S::LGui, M::LGUIMOD)] {
            let mut press = |now, down| switch.keeps(&mut Some(key(scan, bit, down)), now, None);
            assert!(press(1.04, true));
            assert!(press(1.3, true));
            assert!(press(1.31, false));
            assert!(!press(1.32, true));
        }
    }
    fn mouse(kind: u8, x: f32, y: f32) -> sdl3::event::Event {
        use sdl3::{event::Event::*, mouse::{MouseButton::Left, MouseState}};
        let (timestamp, window_id, which, clicks) = (0, 1, 0, 1);
        match kind {
            0 => MouseButtonDown { timestamp, window_id, which, mouse_btn: Left, clicks, x, y },
            1 => MouseButtonUp { timestamp, window_id, which, mouse_btn: Left, clicks, x, y },
            _ => MouseMotion { timestamp, window_id, which, mousestate: MouseState::from_sdl_state(0), x, y, xrel: 0., yrel: 0. },
        }
    }
    fn click(hud: &mut super::Hud, x: f32, y: f32) -> Action {
        assert!(matches!(hud.event(&mouse(0, x, y), 1., ROOM.0, ROOM.1), Action::Consumed));
        hud.event(&mouse(1, x, y), 1., ROOM.0, ROOM.1)
    }
    fn spot(hud: &super::Hud, id: &str) -> (f32, f32) {
        let i = hud.spots.iter().position(|s| s == id).unwrap();
        let (x, y) = hud.ring.icon(i);
        (hud.ring.x + x, hud.ring.y + y)
    }
    // Nothing is on the picture until it is asked for, and a click there is
    // the computer's. A click on a spot does it; the middle and outside close.
    #[test]
    fn a_click_takes_a_spot_and_anywhere_else_closes() {
        let mut hud = hud();
        assert!(!hud.open() && matches!(hud.event(&mouse(0, 640., 360.), 1., ROOM.0, ROOM.1), Action::None));
        hud.call(Some((640., 360.)), ROOM, false, 1.);
        let (x, y) = spot(&hud, "windows");
        assert!(matches!(click(&mut hud, x, y), Action::Shortcut(k) if k == [224, 82]));
        assert!(!hud.open());
        for at in [(640., 360.), (100., 100.)] {
            hud.call(Some((640., 360.)), ROOM, false, 1.);
            assert!(matches!(click(&mut hud, at.0, at.1), Action::Consumed) && !hud.open());
        }
        // Laminar opens More there; what is on the ring isn't in it.
        hud.call(Some((640., 360.)), ROOM, false, 1.);
        let (x, y) = spot(&hud, STAYS);
        click(&mut hud, x, y);
        assert!(hud.more);
        let rows: Vec<Do> = hud.rows().into_iter().map(|r| r.does).collect();
        assert!(!rows.contains(&Do::Spot("dictate")) && rows.last() == Some(&Do::Key(Key::Q)));
        // Asked for again, it goes.
        hud.call(None, ROOM, false, 1.);
        assert!(!hud.open());
    }
    // A name has its letter after it where there is a keyboard, and says what
    // the spot does now.
    #[test]
    fn names_have_their_letter_and_the_state_of_now() {
        let mut hud = hud();
        assert_eq!(hud.face("fullScreen").name(), "Full screen (F)");
        (hud.full, hud.relative, hud.dictating) = (true, true, Some(true));
        assert_eq!(["fullScreen", "lockMouse", "dictate", "windows"].map(|id| hud.face(id).name()), ["Exit full screen (F)", "Release mouse (R)", "Stop dictation (D)", "Switch windows"]);
        hud.pad = true;
        assert_eq!(hud.face("dictate").name(), "Stop dictation");
        // What does nothing on a computer isn't there.
        assert!(hud.menu(8).contains(&"dictate".into()));
        (hud.dictating, hud.host) = (None, (false, false));
        assert!(!hud.menu(8).iter().any(|s| ["dictate", "windows", "search"].contains(&s.as_str())));
    }
    // A controller: the D-pad and the stick light a spot, A takes it, B goes
    // back a step, and a while without a press closes it.
    #[test]
    fn a_controller_walks_the_ring_and_more() {
        let mut hud = hud();
        hud.call(None, ROOM, true, 1.);
        assert!(matches!(hud.pad_press(1., (0, 0), true, false), Action::Consumed) && hud.open(), "nothing lit: stay");
        assert!(hud.stick(0., -1., 1.1) && !hud.stick(0., 0., 1.2), "let go, the stick keeps what is lit");
        assert!(matches!(hud.pad_press(1.3, (0, 0), true, false), Action::Shortcut(_)) && !hud.open());
        hud.call(None, ROOM, true, 2.);
        let i = hud.spots.iter().position(|s| s == STAYS).unwrap();
        hud.light(i);
        hud.pad_press(2., (0, 0), true, false);
        assert!(hud.more);
        assert_eq!(hud.focus(), hud.rows().len() - 1);
        hud.pad_press(3., (0, 1), false, false);
        assert_eq!(hud.focus(), 0);
        hud.pad_press(3., (0, -1), false, false);
        assert_eq!(hud.focus(), hud.rows().len() - 1);
        assert!(matches!(hud.pad_press(3., (0, 0), true, false), Action::Command(Key::Q)));
        hud.call(None, ROOM, true, 4.);
        hud.open_more(None);
        hud.row = hud.rows().iter().position(|r| r.does == Do::Key(Key::S)).unwrap();
        hud.pad_press(4., (1, 0), false, false);
        assert!(hud.more && hud.sub.is_none(), "right opens only a row with choices");
        hud.row = hud.rows().iter().position(|r| r.does == Do::Key(Key::B)).unwrap();
        hud.pad_press(4., (1, 0), false, false);
        assert!(hud.sub.is_some());
        hud.pad_press(4., (-1, 0), false, false);
        assert!(hud.more && hud.sub.is_none());
        assert!(!hud.idle(11.9) && hud.idle(12.1));
        hud.pad_press(5., (0, 0), false, true);
        assert!(!hud.open());
        // A back button held, pointed and let go takes the spot at once.
        hud.call(None, ROOM, true, 6.);
        hud.stick(0., -1., 6.1);
        assert!(matches!(hud.let_go(6.2), Action::None) && hud.open());
        assert!(matches!(hud.let_go(6.4), Action::Shortcut(_)) && !hud.open());
    }
    #[test]
    fn end_stays_last_as_rows_change() {
        let mut h = hud();
        h.open_more(None);
        let n = h.rows().len();
        h.mac_keys = Some(false);
        assert_eq!(h.rows().len(), n + 1);
        assert_eq!(h.focus(), n);
        h.mac_keys = None;
        assert_eq!(h.focus(), n - 1);
    }

    #[test]
    fn lists_and_editor_wrap() {
        let mut h = hud();
        for page in ["bandwidth", "screen", "edit"] {
            h.open_more(Some(page));
            let n = if let Some((_, list, at)) = &mut h.sub {
                *at = 0;
                list.len()
            } else {
                h.editable().0.len() + usize::from(!crate::deck())
            };
            h.walk((0, -1));
            assert_eq!(h.focus(), n - 1, "{page}");
            h.walk((0, 1));
            assert_eq!(h.focus(), 0, "{page}");
        }
    }

    #[test]
    fn first_key_in_more() {
        let mut h = hud();
        h.open_more(None);
        let end = h.rows().len() - 1;
        for (key, mods, at) in [(Key::Up, M::NOMOD, end), (Key::Down, M::NOMOD, 0), (Key::Tab, M::LSHIFTMOD, end), (Key::Tab, M::NOMOD, 0)] {
            h.keyed = false;
            h.row = 1;
            h.key(key, None, mods, false);
            assert!(h.keyed);
            assert_eq!(h.focus(), at);
        }
    }

    #[test]
    fn a_click_after_an_arrow_leaves_nothing_lit() {
        let mut h = hud();
        h.call(None, ROOM, false, 1.);
        h.key(Key::Down, None, M::NOMOD, false);
        let (x, y) = spot(&h, STAYS);
        click(&mut h, x, y);
        assert!(h.more && !h.keyed);
        assert!(matches!(h.key(Key::Return, None, M::NOMOD, false), Action::Consumed));
        assert!(h.more);
    }

    #[test]
    fn a_finger_also_clears_keyboard_focus() {
        let mut h = hud();
        h.call(None, ROOM, false, 1.);
        h.key(Key::Down, None, M::NOMOD, false);
        let down = Event::FingerDown { timestamp: 0, touch_id: 1, finger_id: 1, x: 0.5, y: 0.6, dx: 0., dy: 0., pressure: 1., window_id: 1 };
        h.event(&down, 1., ROOM.0, ROOM.1);
        assert!(!h.keyed);
    }

    #[test]
    fn back_after_a_click_lights_the_row_that_opened_the_list() {
        for action in [Do::Key(Key::B), Do::Edit] {
            let mut h = hud();
            h.open_more(None);
            let i = h.rows().iter().position(|r| r.does == action).unwrap();
            h.choose_row(i);
            h.key(Key::Down, None, M::NOMOD, false);
            h.key(Key::Escape, None, M::NOMOD, false);
            assert!(h.keyed);
            assert_eq!(h.focus(), i);
        }
    }

    #[test]
    fn back_from_the_editor_finds_its_row_again() {
        let mut h = hud();
        h.call(None, ROOM, false, 1.);
        h.key(Key::Down, None, M::NOMOD, false);
        h.key(Key::Return, None, M::NOMOD, false);
        h.bar.menu = Some(vec![]);
        for menu in [None, Some(vec![])] {
            h.key(Key::Up, None, M::NOMOD, false);
            h.key(Key::Return, None, M::NOMOD, false);
            assert!(h.edit.is_some());
            h.bar.menu = menu;
            h.key(Key::Escape, None, M::NOMOD, false);
            assert_eq!(h.rows()[h.focus()].does, Do::Edit);
            h.key(Key::Down, None, M::NOMOD, false);
        }
    }

    #[test]
    fn holding_a_key_cannot_end_a_session() {
        for key in [Key::Return, Key::KpEnter, Key::Space] {
            let mut h = hud();
            h.call(None, ROOM, false, 1.);
            h.key(Key::Down, None, M::NOMOD, false);
            h.key(key, None, M::NOMOD, true);
            assert!(h.round());
            h.key(key, None, M::NOMOD, false);
            assert!(h.more && h.keyed);
            assert!(matches!(h.key(key, None, M::NOMOD, true), Action::Consumed));
            assert!(h.more);
            assert!(matches!(h.key(key, None, M::NOMOD, false), Action::Command(Key::Q)));
        }
    }

    // The person's own shortcut goes in before Laminar and sends its keys.
    #[test]
    fn a_shortcut_takes_its_place() {
        let mut hud = hud();
        let sky = super::Shortcut { id: "s1".into(), name: "Speaker".into(), keys: vec![227, 44], icon: "voice".into() };
        hud.bar.shortcuts.push(sky);
        hud.bar.shown = Some(vec!["dictate".into(), "s1".into()]);
        hud.call(Some((640., 360.)), ROOM, false, 1.);
        let at = |id: &str| hud.spots.iter().position(|s| s == id).unwrap();
        assert_eq!(at("s1") + 1, at(STAYS));
        let (x, y) = spot(&hud, "s1");
        assert!(matches!(click(&mut hud, x, y), Action::Shortcut(k) if k == [227, 44]));
        assert_eq!(super::shortcut_icon("voice"), "sc.voice");
        assert_eq!(super::shortcut_icon("nonsense"), "sc.command");
    }
    // More stays whole on the screen wherever the ring was.
    #[test]
    fn more_stays_on_the_screen() {
        for (at, long, room) in [(5., 300., 1280.), (1275., 300., 1280.), (640., 300., 1280.), (300., 790., 800.)] {
            let x = super::within(at, long, room);
            assert!(x >= 5. && x + long <= room - 5., "{at} {long} {room}: {x}");
        }
    }
    #[test]
    fn the_mark_turns_yellow_then_red_by_the_shared_rule() {
        let mut hud = super::Hud::new();
        hud.link(1., (9., 1, 2));
        assert_eq!(hud.health(1.1), 2);
        hud.link(1.2, (9., 2, 1));
        assert_eq!((hud.health(1.3), hud.state(1.3)), (1, super::State::Adapting));
        // Nothing arrives.
        assert_eq!(hud.health(4.), 0);
    }
    #[test]
    fn a_busy_host_offers_take_over() {
        assert!(super::busy(laminar_live::BUSY));
        assert!(super::busy(&format!("connect: {}", laminar_live::BUSY)));
        assert!(!super::busy(laminar_live::TAKEN_OVER));
    }
    #[test]
    fn a_host_that_ended_on_purpose_is_not_redialled() {
        assert!(super::ended(laminar_live::TAKEN_OVER));
        assert!(super::ended(laminar_live::DISCONNECTED));
        assert!(super::ended(laminar_live::REMOVED));
        assert!(super::ended(&format!("connect: {}", laminar_live::FORGOTTEN)));
        assert!(super::forgotten(laminar_live::FORGOTTEN));
        // Restarting dials again at once; a dropped link keeps trying.
        assert!(!super::ended(laminar_live::RESTARTING));
        assert!(!super::ended(laminar_live::ASKING));
        assert!(!super::ended("UDP consent expired"));
    }
    #[test]
    fn no_answer_reads_in_plain_words() {
        let tail = laminar_live::viewer::unreachable("connection timed out", "100.64.0.23:49811").unwrap();
        assert!(tail.starts_with("Can’t reach 100.64.0.23. Turn on Tailscale on this device"), "{tail}");
        let lan = laminar_live::viewer::unreachable("No connection could be made (os error 10061)", "192.168.1.24:49790").unwrap();
        assert!(lan.contains("Laminar is sharing on this network"), "{lan}");
        assert!(laminar_live::viewer::unreachable(laminar_live::BUSY, "192.168.1.24:49790").is_none());
    }
}

#[cfg(test)]
mod panel_tests {
    use super::*;
    /// Windows, Linux and the Deck show every row icons.json gives them, in
    /// its order, so More can't drift from the other viewers'.
    #[test]
    fn rows_as_everywhere() {
        for device in ["windows", "linux", "deck"] {
            let want: Vec<&str> = panel::items().iter().filter(|i| i.on.iter().any(|d| d == device)).map(|i| i.id.as_str()).collect();
            let have: Vec<&str> = panel::rows(device, |_| true).into_iter().filter(|i| does(&i.id).is_some()).map(|i| i.id.as_str()).collect();
            assert_eq!(have, want, "{device}");
        }
    }
}
