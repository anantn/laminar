//! The Steam Deck's trackpads as a mouse, whatever Steam Input makes of them:
//! the right one points and its press clicks, the left one scrolls and its press
//! right-clicks, as on the Deck's own desktop.
//!
//! Steam hides the Deck's controller from the programs it starts and gives them
//! an Xbox pad, which has no trackpads. The layout it falls back to for an app
//! it doesn't know turns them into a stick and a D-pad. So read the controller's
//! own reports, which Steam doesn't mind, and step aside when Steam's layout
//! already moves the mouse.
use super::input::{PAD_DPAD, PAD_KEYS, PAD_STICK};
use laminar_live::viewer::Pad;
use sdl3::{
    event::Event,
    keyboard::{Keycode, Mod, Scancode},
    mouse::{MouseButton, MouseState, MouseWheelDirection},
};
use std::{
    collections::VecDeque,
    fs::File,
    io::Read,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    sync::mpsc,
};

/// `which` of the events made here.
const ID: u32 = PAD_KEYS;
/// Window points for a swipe across the whole pad.
const WIDTH: f32 = 1000.;
const PRESS: u32 = 1 << 18;
const TOUCH: u32 = 1 << 20;
const STEAM: u32 = 1 << 13;
const STICK_PRESS: u32 = 1 << 26;
const LEFT_PRESS: u32 = 1 << 17;
const LEFT_TOUCH: u32 = 1 << 19;
/// How hard a thumb presses for a click, and how little ends it. The bits above
/// come only at about 18000, which is a hard press. Without one it reads 0.
const FORCE: (i16, i16) = (3000, 2000);
/// A press slides the thumb by up to 33 points, which would make a click a drag.
/// So from this pressure on the pointer stays, until the thumb is this many points
/// away or this many reports after the press, for a double click.
const STAY: (i16, f32, u8) = (500, 45., 75);
/// Wheel notches for a swipe across the whole pad.
const NOTCHES: f32 = 12.;

/// The other buttons as keys, most of them as on the Deck's own desktop. The
/// buttons are Steam's controller, in `Pad::buttons` bits: it rests while
/// Steam's menus or keyboard have the buttons. The grips are not on it.
const GRIPS: u32 = 16; // where a controller that has grips puts them
const STICK: u32 = 24;
const KEYS: [(u32, Scancode); 15] = [
    (0, Scancode::Return),
    (1, Scancode::Escape),
    (3, Scancode::Space),
    (4, Scancode::LCtrl),
    (5, Scancode::LAlt),
    (8, Scancode::Up),
    (9, Scancode::Down),
    (10, Scancode::Left),
    (11, Scancode::Right),
    (STICK, Scancode::Up),
    (STICK + 1, Scancode::Down),
    (STICK + 2, Scancode::Left),
    (STICK + 3, Scancode::Right),
    (GRIPS, Scancode::LShift),
    (GRIPS + 2, Scancode::LGui),
];
/// L5 and R5, the lower grips, open the quick menu.
const MENU: u32 = 1 << (GRIPS + 1) | 1 << (GRIPS + 3);
/// Reports to wait for a sign that Steam's layout made something of the grip.
const OURS: u32 = 10;
/// A held key repeats after this many reports, then after so many more.
const REPEAT: (u32, u32) = (110, 9);

/// A lower grip, on its way to being the menu's. Steam can have made it a
/// button, a key or a click for the game: then it isn't.
#[derive(Default)]
struct Back {
    held: u32,
    /// Reports since it went down, and the controller then.
    since: Option<(u32, u32)>,
    pressed: bool,
    out: VecDeque<bool>,
}
impl Back {
    fn report(&mut self, held: u32, pad: u32) {
        let new = held & !self.held != 0 && self.held == 0;
        self.held = held;
        if new {
            self.since = Some((0, pad));
        }
        if let Some((n, was)) = &mut self.since {
            *n += 1;
            if pad & !*was != 0 {
                self.since = None;
            } else if *n >= OURS {
                (self.since, self.pressed) = (None, true);
                self.out.push_back(true);
            }
        }
        if held == 0 && self.since.is_none() && std::mem::take(&mut self.pressed) {
            self.out.push_back(false);
        }
    }
}

#[derive(Default)]
struct Keys {
    /// Buttons of the last report, and those among them whose key is down or
    /// was: they are not the game's until let go.
    held: u32,
    ours: u32,
    down: u32,
    /// The key that repeats, and for how many reports it has been held.
    last: Option<(usize, u32)>,
    out: VecDeque<Event>,
}
impl Keys {
    fn report(&mut self, on: bool, held: u32) {
        let new = held & !self.held;
        self.held = held;
        self.ours &= held;
        let before = self.down;
        self.down = if on { self.down & held } else { 0 };
        for (i, &(bit, scan)) in KEYS.iter().enumerate() {
            let bit = 1 << bit;
            if on && new & bit != 0 {
                (self.down, self.ours) = (self.down | bit, self.ours | bit);
                if !matches!(scan, Scancode::LCtrl | Scancode::LAlt | Scancode::LShift | Scancode::LGui) {
                    self.last = Some((i, 0));
                }
                self.push(scan, true, false);
            } else if before & !self.down & bit != 0 {
                self.last = self.last.filter(|l| l.0 != i);
                self.push(scan, false, false);
            }
        }
        if let Some((i, n)) = &mut self.last {
            *n += 1;
            if *n >= REPEAT.0 && (*n - REPEAT.0) % REPEAT.1 == 0 {
                let scan = KEYS[*i].1;
                self.push(scan, true, true);
            }
        }
    }
    fn push(&mut self, scan: Scancode, down: bool, repeat: bool) {
        let mut keymod = Mod::NOMOD;
        for (bit, m) in [(4, Mod::LCTRLMOD), (5, Mod::LALTMOD), (GRIPS, Mod::LSHIFTMOD), (GRIPS + 2, Mod::LGUIMOD)] {
            if self.down & 1 << bit != 0 {
                keymod |= m;
            }
        }
        let (timestamp, window_id, which, raw) = (0, 0, PAD_KEYS, 0);
        let (keycode, scancode) = (Keycode::from_scancode(scan, keymod, false), Some(scan));
        self.out.push_back(if down {
            Event::KeyDown { timestamp, window_id, keycode, scancode, keymod, repeat, which, raw }
        } else {
            Event::KeyUp { timestamp, window_id, keycode, scancode, keymod, repeat, which, raw }
        });
    }
}

pub struct Trackpad {
    device: Option<File>,
    packet: u32,
    last: Option<(i16, i16)>,
    steady: Steady,
    /// The button held by the pad or a trigger.
    down: Option<MouseButton>,
    /// Mouse motions from Steam and distance on the pad during this touch.
    others: u32,
    moved: f32,
    /// Steam's layout moves the mouse itself. Until the first touch has shown
    /// it, events wait for this many reports so nothing moves twice.
    steam: Option<bool>,
    waited: u32,
    /// The triggers click: the host shows a pointer.
    pub desktop: bool,
    /// The right stick itself, up is positive, and whether it is pressed.
    stick: (i16, i16, bool),
    idle: u32,
    /// Where the pointer is, until another mouse moves it.
    pub at: Option<(f32, f32)>,
    out: VecDeque<Event>,
    scroll: Scroll,
    /// A thumb is on the left pad and the host shows a pointer.
    left: bool,
    /// The left pad and the right one are pressed.
    pressed: [bool; 2],
    /// The pointer stays: where the thumb began to press, and for how many reports more.
    stay: Option<((f32, f32), u8)>,
    /// This press has pulled it away, to drag.
    pulled: bool,
    /// The buttons are keys: a pointer shows and nothing there reads a controller.
    pub keys: bool,
    key: Keys,
    back: Back,
}

/// Where the thumb is, without the pad's noise: at rest every report is about a
/// point off, 250 times a second, each another way (measured on a Deck,
/// 2026-12-26). So the pointer goes a small part of the way to each report,
/// which evens the noise out and still arrives after the smallest move. It
/// never stays further behind than the noise reaches: 3 ms at 1000 points a second.
#[derive(Default)]
struct Steady {
    at: (f32, f32),
    /// The last place given out.
    given: (f32, f32),
}
impl Steady {
    const PART: f32 = 0.08;
    /// In points, as is the smallest move worth giving out.
    const REACH: f32 = 3.;
    const STEP: f32 = 0.5;
    fn land(&mut self, p: (f32, f32)) {
        (self.at, self.given) = (p, p);
    }
    /// How far the pointer goes for this report, if at all.
    fn moved(&mut self, p: (f32, f32)) -> Option<(f32, f32)> {
        let away = (p.0 - self.at.0, p.1 - self.at.1);
        let part = Self::PART.max(1. - Self::REACH / away.0.hypot(away.1).max(Self::REACH));
        self.at = (self.at.0 + away.0 * part, self.at.1 + away.1 * part);
        let d = (self.at.0 - self.given.0, self.at.1 - self.given.1);
        (d.0.hypot(d.1) >= Self::STEP).then(|| {
            self.given = self.at;
            d
        })
    }
}

/// The left pad as a wheel, by swipes. As on the Deck's own, down is down.
#[derive(Default)]
struct Scroll {
    last: Option<(i16, i16)>,
    /// Where the thumb last had gone far enough to say which way it goes.
    from: (i16, i16),
    sideways: Option<bool>,
    /// Notches per report, kept up for a while after the thumb lifts.
    speed: f32,
    /// Notches right and up that nobody has seen.
    out: (f32, f32),
    /// Part of a notch towards the next tick, which goes to the motor's thread.
    part: f32,
    tick: Option<mpsc::SyncSender<()>>,
    /// Steam's layout scrolls itself.
    steam: bool,
}
impl Scroll {
    fn report(&mut self, touch: Option<(i16, i16)>, stop: bool) {
        if stop {
            (self.last, self.speed, self.out) = (None, 0., (0., 0.));
        } else if let Some(p) = touch {
            let Some(l) = self.last.replace(p) else {
                (self.from, self.sideways, self.speed) = (p, None, 0.);
                return;
            };
            let far = |a: (i16, i16)| (f32::from(p.0) - f32::from(a.0), f32::from(p.1) - f32::from(a.1));
            let (x, y) = far(self.from);
            if x.hypot(y) > 2000. {
                let (sideways, most, least) = (x.abs() > y.abs(), x.abs().max(y.abs()), x.abs().min(y.abs()));
                // A thumb can slip aside as it lands, so the first guess isn't for good.
                if self.sideways.is_some_and(|s| s != sideways) && most > 2. * least {
                    (self.sideways, self.speed) = (None, 0.);
                }
                self.sideways.get_or_insert(sideways);
                self.from = p;
            }
            if let Some(sideways) = self.sideways {
                let d = far(l);
                let d = if sideways { d.0 } else { d.1 } * NOTCHES / 65536.;
                self.speed = self.speed * 0.8 + d * 0.2;
                self.turn(d);
            }
        } else {
            // 250 a second: it slows to a third in 0.33 s.
            self.last = None;
            self.turn(self.speed);
            self.speed = if self.speed.abs() > 0.004 { self.speed * 0.988 } else { 0. };
        }
    }
    fn turn(&mut self, d: f32) {
        *if self.sideways == Some(true) { &mut self.out.0 } else { &mut self.out.1 } += d;
        self.part += d;
        if self.part.abs() >= 1. {
            self.part = self.part.fract();
            if let Some(t) = &self.tick {
                let _ = t.try_send(());
            }
        }
    }
}

/// A tick under the left thumb for each message. The call waits for the
/// controller, so it has a thread.
fn ticks(device: &File) -> Option<mpsc::SyncSender<()>> {
    unsafe extern "C" {
        fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
    }
    let device = device.try_clone().ok()?;
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        // HIDIOCSFEATURE: ID_TRIGGER_HAPTIC_PULSE, 8 bytes, left, 400 us, no pause, once.
        let mut pulse = [0u8; 65];
        pulse[1..9].copy_from_slice(&[0x8F, 8, 1, 0x90, 1, 0, 0, 1]);
        for () in receive {
            unsafe { ioctl(device.as_raw_fd(), 0xC041_4806, pulse.as_mut_ptr()) };
        }
    });
    Some(send)
}

impl Trackpad {
    pub fn open() -> Option<Self> {
        let path = std::env::args().find_map(|a| a.strip_prefix("--trackpad=").map(Into::into)).or_else(|| {
            std::fs::read_dir("/sys/class/hidraw").ok()?.flatten().find_map(|d| {
                let about = std::fs::read_to_string(d.path().join("device/uevent")).ok()?;
                let deck = about.contains(":000028DE:00001205") && about.contains("/input2");
                deck.then(|| std::path::Path::new("/dev").join(d.file_name()))
            })
        })?;
        const NONBLOCK: i32 = 0o4000;
        let open = |write| File::options().read(true).write(write).custom_flags(NONBLOCK).open(&path);
        match open(true).or_else(|_| open(false)) {
            Ok(f) => {
                let tick = ticks(&f);
                Some(Self { scroll: Scroll { tick, ..Default::default() }, ..Self::new(Some(f)) })
            }
            Err(e) => {
                crate::trace(&format!("trackpad: {e}"));
                None
            }
        }
    }
    fn new(device: Option<File>) -> Self {
        Self {
            device,
            packet: 0,
            last: None,
            steady: Steady::default(),
            down: None,
            others: 0,
            moved: 0.,
            steam: None,
            waited: 0,
            desktop: false,
            stick: (0, 0, false),
            idle: u32::MAX,
            at: None,
            out: VecDeque::new(),
            scroll: Scroll::default(),
            left: false,
            pressed: [false; 2],
            stay: None,
            pulled: false,
            keys: false,
            key: Keys::default(),
            back: Back::default(),
        }
    }
    /// The right stick itself, for the time that `owns_stick`: the player's thumb
    /// or palm can touch the pad beside it, and a game must not lose it then.
    pub fn stick(&self) -> (i16, i16, bool) {
        let (x, y, press) = self.stick;
        // Raw, it doesn't rest quite in the middle.
        if f32::from(x).hypot(f32::from(y)) < 3300. { (0, 0, press) } else { self.stick }
    }
    /// The stick Steam may be making of this touch is not the player's.
    pub fn owns_stick(&self) -> bool {
        self.last.is_some() && self.steam != Some(true)
    }
    /// The triggers are mouse buttons for now: the pointer is in use.
    pub fn owns_triggers(&self) -> bool {
        self.desktop && self.idle < 250
    }
    /// The D-pad Steam may be making of the left pad is not the player's.
    pub fn owns_dpad(&self) -> bool {
        self.left && self.steam != Some(true)
    }
    /// The buttons that are keys, or were when they went down.
    pub fn taken(&self) -> u32 {
        let ours = KEYS.iter().filter(|k| self.keys || self.key.ours & 1 << k.0 != 0).fold(0, |m, k| m | 1 << k.0);
        ours & ((1 << STICK) - 1) | if ours >> STICK != 0 { PAD_STICK } else { 0 }
    }
    /// L5 or R5 went down (true) or up, when Steam makes nothing of it.
    pub fn back(&mut self) -> Option<bool> {
        self.back.out.pop_front()
    }
    /// A key came that isn't from here: Steam's, perhaps from a grip.
    pub fn other_key(&mut self) {
        self.back.since = None;
    }
    /// Another wheel turned: under the thumb it is Steam's.
    pub fn other_wheel(&mut self) {
        self.scroll.steam |= self.left;
    }
    /// Another mouse moved, or clicked.
    pub fn other(&mut self, click: bool) {
        if click {
            self.back.since = None;
        }
        self.at = None;
        if self.last.is_some() || self.steam.is_none() && !self.out.is_empty() {
            // One motion can come from the window system. A swipe makes many.
            self.others += if click { 3 } else { 1 };
            if self.others >= 3 && self.steam != Some(true) {
                self.steam = Some(true);
                self.out.retain(|e| matches!(e, Event::MouseButtonUp { .. }));
            }
        }
    }
    /// The next event. `mouse` is where the pointer is now, `size` the window's
    /// and `pad` the controller that Steam makes of this one.
    pub fn poll(&mut self, mouse: (f32, f32), size: (f32, f32), pad: Pad) -> Option<Event> {
        let mut report = [0; 64];
        while let Some(64) = self.device.as_mut().and_then(|d| d.read(&mut report).ok()) {
            self.report(&report, mouse, size, pad);
        }
        let (x, y) = std::mem::take(&mut self.scroll.out);
        if (x, y) != (0., 0.) {
            let direction = MouseWheelDirection::Normal;
            return Some(Event::MouseWheel {
                timestamp: 0,
                window_id: 0,
                which: ID,
                x,
                y,
                direction,
                mouse_x: mouse.0,
                mouse_y: mouse.1,
                integer_x: 0,
                integer_y: 0,
            });
        }
        if let Some(e) = self.key.out.pop_front() {
            return Some(e);
        }
        self.steam?;
        self.out.pop_front()
    }
    fn report(&mut self, r: &[u8; 64], mouse: (f32, f32), size: (f32, f32), pad: Pad) {
        // Version 1, a Deck's state.
        if r[..3] != [1, 0, 9] {
            return;
        }
        let word = |i: usize| u32::from_le_bytes(r[i..i + 4].try_into().unwrap());
        let axis = |i: usize| i16::from_le_bytes([r[i], r[i + 1]]);
        let (packet, buttons, p) = (word(4), word(8), (axis(20), axis(22)));
        // 250 a second. After a longer pause this is another touch.
        if packet.wrapping_sub(self.packet) > 25 {
            (self.last, self.scroll.last, self.scroll.speed) = (None, None, 0.);
        }
        self.packet = packet;
        self.stick = (axis(52), axis(54), buttons & STICK_PRESS != 0);
        // Steam + trackpad is Steam's own mouse.
        let touch = buttons & TOUCH != 0 && buttons & STEAM == 0;
        if touch && self.last.is_none() {
            (self.others, self.moved) = (0, 0.);
        }
        if !touch && self.last.is_some() && self.moved > 50. && self.steam.is_some() {
            self.steam = Some(self.others >= 3);
        }
        self.idle = if touch { 0 } else { self.idle.saturating_add(1) };
        if touch {
            let at = (f32::from(p.0) * WIDTH / 65536., f32::from(p.1) * -WIDTH / 65536.);
            if self.last.is_none() {
                self.stay = None;
                self.steady.land(at);
            }
            if self.stays(at, self.desktop && axis(58) > STAY.0) {
                self.steady.land(at);
            } else if let Some(d) = self.steady.moved(at) {
                self.moved += d.0.hypot(d.1);
                if self.steam != Some(true) {
                    self.motion(d, mouse, size);
                }
            }
        }
        self.last = touch.then_some(p);
        self.left = self.desktop && buttons & LEFT_TOUCH != 0 && buttons & STEAM == 0;
        for (i, (on, bit, at)) in [(self.left, LEFT_PRESS, 56), (touch, PRESS, 58)].into_iter().enumerate() {
            let enough = if self.pressed[i] { FORCE.1 } else { FORCE.0 };
            self.pressed[i] = on && (buttons & bit != 0 || axis(at) > enough);
        }
        let [press, click] = self.pressed;
        // A press jogs the thumb, and a click ends the momentum.
        let stop = !self.desktop || self.scroll.steam || press || self.down.is_some();
        self.scroll.report(self.left.then_some((axis(16), axis(18))), stop);
        // With the Steam button they are Steam's own shortcuts.
        let steam = buttons & STEAM != 0;
        let mut held = u32::from(pad.buttons);
        if self.owns_dpad() {
            held &= !u32::from(PAD_DPAD);
        }
        for (i, v) in [pad.ly, pad.ly.saturating_neg(), pad.lx.saturating_neg(), pad.lx].into_iter().enumerate() {
            // It lets go nearer the middle than it presses.
            let bit = STICK + i as u32;
            held |= u32::from(v > if self.key.held >> bit & 1 != 0 { 45 << 8 } else { 70 << 8 }) << bit;
        }
        for (i, down) in [word(12) >> 9, buttons >> 15, word(12) >> 10, buttons >> 16].into_iter().enumerate() {
            held |= (down & 1) << (GRIPS + i as u32);
        }
        let pulls = u32::from(pad.lt > 120) << 30 | u32::from(pad.rt > 120) << 31;
        self.back.report(if steam { 0 } else { held & MENU }, u32::from(pad.buttons) | pulls);
        self.key.report(self.keys && !steam, held);
        // A held trigger lets go lower than it presses.
        let pulled = |i: usize, b| {
            self.owns_triggers() && [pad.lt, pad.rt][i] > if self.down == Some(b) { 60 } else { 120 }
        };
        let down = if click && self.steam != Some(true) {
            Some(MouseButton::Left)
        } else if pulled(1, MouseButton::Left) {
            Some(MouseButton::Left)
        } else if pulled(0, MouseButton::Right) {
            Some(MouseButton::Right)
        } else if press && self.steam != Some(true) {
            Some(MouseButton::Right)
        } else {
            None
        };
        if down.is_some() {
            self.idle = 0; // A drag can outlast the touch.
        }
        if down != self.down {
            let (x, y) = self.at.unwrap_or(mouse);
            let (timestamp, window_id, which, clicks) = (0, 0, ID, 1);
            if let Some(mouse_btn) = self.down {
                self.out.push_back(Event::MouseButtonUp { timestamp, window_id, which, mouse_btn, clicks, x, y });
            }
            if let Some(mouse_btn) = down {
                self.out.push_back(Event::MouseButtonDown { timestamp, window_id, which, mouse_btn, clicks, x, y });
            }
            self.down = down;
        }
        if self.steam.is_none() && !self.out.is_empty() {
            self.waited += 1;
            // 40 ms without a sign of Steam's mouse, 100 with a doubtful one.
            if self.waited >= if self.others == 0 { 10 } else { 25 } {
                self.steam = Some(false);
            }
        }
    }
    /// Whether the pointer stays where it is, with the thumb `at` this place.
    fn stays(&mut self, at: (f32, f32), presses: bool) -> bool {
        self.pulled &= presses;
        if presses && !self.pulled {
            let from = self.stay.map_or(at, |s| s.0);
            self.stay = Some((from, STAY.2));
        }
        if let Some((from, left)) = self.stay {
            let away = (at.0 - from.0).hypot(at.1 - from.1) > STAY.1;
            self.pulled |= away && presses;
            self.stay = (!away && left > 0).then(|| (from, left - 1));
        }
        self.stay.is_some()
    }
    fn motion(&mut self, d: (f32, f32), mouse: (f32, f32), size: (f32, f32)) {
        let from = self.at.unwrap_or(mouse);
        let to = (
            (from.0 + d.0).clamp(0., (size.0 - 1.).max(0.)),
            (from.1 + d.1).clamp(0., (size.1 - 1.).max(0.)),
        );
        self.at = Some(to);
        // One event for everything read together.
        if let Some(Event::MouseMotion { x, y, xrel, yrel, .. }) = self.out.back_mut() {
            (*x, *y, *xrel, *yrel) = (to.0, to.1, *xrel + d.0, *yrel + d.1);
            return;
        }
        self.out.push_back(Event::MouseMotion {
            timestamp: 0,
            window_id: 0,
            which: ID,
            mousestate: MouseState::from_sdl_state(u32::from(self.down.is_some())),
            x: to.0,
            y: to.1,
            xrel: d.0,
            yrel: d.1,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const AT: (f32, f32) = (640., 400.);
    struct Deck(Trackpad, u32, Pad, (i16, i16), [i16; 2]);
    impl Deck {
        fn new(steam: Option<bool>) -> Self {
            Self(Trackpad { steam, ..Trackpad::new(None) }, 0, Pad::default(), (0, 0), [0; 2])
        }
        /// Reports of a thumb on the left pad going from the middle to `x`, `y`
        /// in 25 reports, then `after` more without it. The wheel's turns.
        fn wheel(&mut self, x: i16, y: i16, after: u32) -> (f32, f32) {
            let mut e = vec![];
            for i in 0..=25 {
                self.3 = (x / 25 * i, y / 25 * i);
                e.extend(self.send(LEFT_TOUCH, 0, 0));
            }
            (0..after).for_each(|_| e.extend(self.send(0, 0, 0)));
            e.iter().fold((0., 0.), |s, e| match e {
                Event::MouseWheel { x, y, .. } => (s.0 + x, s.1 + y),
                _ => s,
            })
        }
        fn send(&mut self, buttons: u32, x: i16, y: i16) -> Vec<Event> {
            self.1 += 1;
            let mut r = [0; 64];
            r[..4].copy_from_slice(&[1, 0, 9, 60]);
            r[4..8].copy_from_slice(&self.1.to_le_bytes());
            r[8..12].copy_from_slice(&buttons.to_le_bytes());
            r[16..18].copy_from_slice(&self.3.0.to_le_bytes());
            r[18..20].copy_from_slice(&self.3.1.to_le_bytes());
            r[20..22].copy_from_slice(&x.to_le_bytes());
            r[22..24].copy_from_slice(&y.to_le_bytes());
            r[56..58].copy_from_slice(&self.4[0].to_le_bytes());
            r[58..60].copy_from_slice(&self.4[1].to_le_bytes());
            self.0.report(&r, AT, (1280., 800.), self.2);
            std::iter::from_fn(|| self.0.poll(AT, (1280., 800.), self.2)).collect()
        }
        /// Distance moved. Steam's mouse is two reports behind.
        fn swipe(&mut self, steam: bool) -> f32 {
            let mut e = self.send(TOUCH, 0, 0);
            for i in 1..=30 {
                e.extend(self.send(TOUCH, i * 500, 0));
                if steam && i > 2 {
                    self.0.other(false);
                }
            }
            e.extend(self.send(0, 0, 0));
            e.iter().map(|e| if let Event::MouseMotion { xrel, .. } = e { *xrel } else { 0. }).sum()
        }
    }
    /// The pad's noise as measured: a point off in x and y, each report anew.
    fn noise(seed: &mut u32) -> f32 {
        let mut one = || {
            *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (*seed >> 16) as f32 / 65536. - 0.5
        };
        // The sum of twelve has a deviation of one.
        (0..12).map(|_| one()).sum()
    }
    /// Where the pointer is after each report, for a thumb that is at `path`.
    fn follow(path: impl Fn(usize) -> f32, reports: usize) -> Vec<(f32, f32)> {
        let (mut s, mut seed, mut at) = (Steady::default(), 1, (0., 0.));
        s.land((0., 0.));
        (0..reports)
            .map(|i| {
                if let Some(d) = s.moved((path(i) + noise(&mut seed), noise(&mut seed))) {
                    at = (at.0 + d.0, at.1 + d.1);
                }
                at
            })
            .collect()
    }
    // A finger at rest on the Deck's pad made the cursor jiggle.
    #[test]
    fn a_resting_thumb_leaves_the_pointer_alone_and_a_small_move_arrives() {
        let rest = follow(|_| 0., 5000);
        let mut length = 0.;
        for w in rest.windows(2).skip(250) {
            length += (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        }
        // Points a second, 340 before. It wanders less than two points from the thumb.
        assert!(length / 19. < 15., "{}", length / 19.);
        assert!(rest[250..].iter().all(|p| p.0.hypot(p.1) < 2.));
        // Two points in a tenth of a second get there, and so does the way back.
        for far in [2., 5., 50.] {
            let there = follow(|i| far * ((i as f32 - 250.) / 25.).clamp(0., 1.) * f32::from(i < 1000), 2000);
            let mean = |r: std::ops::Range<usize>| r.clone().map(|i| there[i].0).sum::<f32>() / r.len() as f32;
            assert!((mean(400..1000) - far).abs() < 0.3 && mean(1200..2000).abs() < 0.3, "{far}: {} {}", mean(400..1000), mean(1200..2000));
            // Within 100 ms of the thumb it is nearly there.
            assert!(mean(300..310) > far - 1., "{far}: {}", mean(300..310));
        }
        // A swipe is never more than the noise behind.
        let fast = follow(|i| i as f32 * 4., 200);
        assert!((50..200).all(|i| i as f32 * 4. - fast[i].0 < 7.));
    }
    // A touch of the pad took the right stick away.
    #[test]
    fn a_touch_of_the_pad_leaves_the_right_stick() {
        let mut p = Trackpad::new(None);
        let mut r = [0; 64];
        r[..4].copy_from_slice(&[1, 0, 9, 60]);
        r[4] = 1;
        r[8..12].copy_from_slice(&(TOUCH | STICK_PRESS).to_le_bytes());
        r[52..54].copy_from_slice(&20000i16.to_le_bytes());
        r[54..56].copy_from_slice(&(-9000i16).to_le_bytes());
        p.report(&r, AT, (1280., 800.), Pad::default());
        assert!(p.owns_stick() && p.stick() == (20000, -9000, true));
        r[52..54].copy_from_slice(&900i16.to_le_bytes());
        r[54..56].copy_from_slice(&(-700i16).to_le_bytes());
        r[8..12].copy_from_slice(&TOUCH.to_le_bytes());
        p.report(&r, AT, (1280., 800.), Pad::default());
        assert_eq!(p.stick(), (0, 0, false));
    }
    #[test]
    fn a_swipe_moves_the_pointer_and_a_press_clicks_there() {
        let mut p = Deck::new(Some(false));
        assert!(p.send(TOUCH, 0, 0).is_empty() && p.0.owns_stick());
        // Up on the pad is up on the screen.
        let e = p.send(TOUCH, 6554, 3277);
        assert!(matches!(e[..], [Event::MouseMotion { x, y, xrel, yrel, .. }]
            if (x - 740.).abs() < 3. && (y - 350.).abs() < 3. && xrel > 97. && yrel < -48.));
        assert!(matches!(p.send(TOUCH | PRESS, 6554, 3277)[..],
            [Event::MouseButtonDown { x, mouse_btn: MouseButton::Left, .. }] if (x - 740.).abs() < 3.));
        // Lifting the thumb lets go, and the next touch starts where it lands.
        assert!(matches!(p.send(0, 0, 0)[..], [Event::MouseButtonUp { .. }]));
        assert!(!p.0.owns_stick() && p.send(TOUCH, -20000, 0).is_empty());
        assert!(p.0.at.is_some_and(|a| (a.0 - 740.).abs() < 3.));
        // So does one after a pause in reading.
        p.1 += 100;
        assert!(p.send(TOUCH, 20000, 0).is_empty());
    }
    // A light press did nothing: the pad's own bit wants a hard one.
    #[test]
    fn pressing_a_pad_clicks_by_its_pressure_alone() {
        use MouseButton::{Left, Right};
        for (i, touch, button) in [(0, LEFT_TOUCH, Right), (1, TOUCH, Left)] {
            let mut p = Deck::new(Some(false));
            p.0.desktop = true;
            let mut at = |force| {
                p.4[i] = force;
                p.send(touch, 0, 0)
            };
            assert!(at(0).is_empty() && at(FORCE.0).is_empty());
            assert!(matches!(at(FORCE.0 + 1)[..], [Event::MouseButtonDown { mouse_btn, .. }] if mouse_btn == button));
            // A thumb that eases off a little holds it, for a drag.
            assert!(at(FORCE.1 + 1).is_empty());
            assert!(matches!(at(FORCE.1)[..], [Event::MouseButtonUp { mouse_btn, .. }] if mouse_btn == button));
            // So does lifting it, whatever the pressure still says.
            assert_eq!(at(FORCE.0 + 1).len(), 1);
            assert!(matches!(p.send(0, 0, 0)[..], [Event::MouseButtonUp { .. }]));
        }
    }
    // The pointer slid with the thumb, so what was meant as a click dragged.
    #[test]
    fn a_press_keeps_the_pointer_still_until_the_thumb_pulls() {
        let point = |i: i16| i * 66; // one point of the pointer
        let mut p = Deck::new(Some(false));
        p.0.desktop = true;
        p.send(TOUCH, 0, 0);
        for click in 0..2 {
            p.4[1] = 20000;
            let mut e: Vec<_> = (0..=30).flat_map(|i| p.send(TOUCH, point(i), 0)).collect();
            p.4[1] = 0;
            e.extend((0..40).flat_map(|i| p.send(TOUCH, point(30 - i % 30), 0)));
            assert!(matches!(e[..], [Event::MouseButtonDown { x: a, .. }, Event::MouseButtonUp { x: b, .. }] if a == b), "{click}: {e:?}");
        }
        // Soon the thumb points again, from there.
        assert!((0..40).all(|_| p.send(TOUCH, 0, 0).is_empty()));
        assert!(matches!(p.send(TOUCH, point(20), 0)[..], [Event::MouseMotion { xrel, .. }] if xrel > 5. && xrel < 21.));
        // Pulled away while it presses, it drags. The first points are left out.
        p.4[1] = 20000;
        let e: Vec<_> = (20..=100).flat_map(|i| p.send(TOUCH, point(i), 0)).collect();
        assert!(matches!(e[0], Event::MouseButtonDown { .. }));
        let far: f32 = e[1..].iter().map(|e| if let Event::MouseMotion { xrel, .. } = e { *xrel } else { panic!("{e:?}") }).sum();
        assert!(far > 25. && far < 36., "{far}");
        // In a game the thumb aims while it fires.
        p.send(0, 0, 0);
        p.0.desktop = false;
        p.send(TOUCH, 0, 0);
        assert!((1..=30).flat_map(|i| p.send(TOUCH, point(i), 0)).any(|e| matches!(e, Event::MouseMotion { .. })));
    }
    #[test]
    fn nothing_moves_twice_when_steam_moves_the_mouse() {
        let mut p = Deck::new(None);
        assert_eq!(p.swipe(true), 0.);
        assert_eq!(p.swipe(true), 0.);
        // Another layout: one swipe to learn it.
        assert_eq!(p.swipe(false), 0.);
        assert!((p.swipe(false) - 228.9).abs() < 3.1);
        // Without Steam the first swipe is late but whole, and so is a click.
        assert!((Deck::new(None).swipe(false) - 228.9).abs() < 3.1);
        let mut p = Deck::new(None);
        p.send(TOUCH | PRESS, 0, 0);
        let e: Vec<_> = (0..12).flat_map(|_| p.send(0, 0, 0)).collect();
        assert!(matches!(e[..], [Event::MouseButtonDown { .. }, Event::MouseButtonUp { .. }]));
        // Steam's click tells too, and its own button makes its own mouse.
        let mut p = Deck::new(None);
        p.send(TOUCH | PRESS, 0, 0);
        p.0.other(true);
        assert!((0..12).all(|_| !p.send(TOUCH | PRESS, 0, 0).iter().any(|e| matches!(e, Event::MouseButtonDown { .. }))));
        // A thumb that only rests says nothing about it.
        let (mut p, mut seed) = (Deck::new(Some(true)), 1);
        for _ in 0..500 {
            p.send(TOUCH, (noise(&mut seed) * 65.) as i16, (noise(&mut seed) * 65.) as i16);
        }
        p.send(0, 0, 0);
        assert_eq!(p.0.steam, Some(true));
        let mut p = Deck::new(Some(false));
        p.send(TOUCH | STEAM, 0, 0);
        assert!(p.send(TOUCH | STEAM, 9000, 0).is_empty() && !p.0.owns_stick());
    }
    #[test]
    fn triggers_click_on_a_desktop_while_the_pad_is_in_use() {
        for steam in [false, true] {
            let mut p = Deck::new(Some(steam));
            (p.2.lt, p.2.rt) = (255, 0);
            assert!(p.send(0, 0, 0).is_empty() && p.send(TOUCH, 0, 0).is_empty(), "a game's");
            p.0.desktop = true;
            assert!(matches!(p.send(TOUCH, 0, 0)[..], [Event::MouseButtonDown { mouse_btn: MouseButton::Right, .. }]));
            (p.2.lt, p.2.rt) = (0, 255);
            assert!(matches!(p.send(TOUCH, 0, 0)[..], [
                Event::MouseButtonUp { mouse_btn: MouseButton::Right, .. },
                Event::MouseButtonDown { mouse_btn: MouseButton::Left, .. }
            ]));
            (p.2.lt, p.2.rt) = (0, 0);
            assert_eq!(p.send(0, 0, 0).len(), 1);
            for _ in 0..250 {
                p.send(0, 0, 0);
            }
            (p.2.lt, p.2.rt) = (0, 255);
            assert!(p.send(0, 0, 0).is_empty() && !p.0.owns_triggers());
        }
    }
    #[test]
    fn the_buttons_are_keys_only_where_no_program_reads_a_controller() {
        let mut p = Deck::new(Some(false));
        let send = |p: &mut Deck, buttons: u32, raw: u32| -> Vec<(Scancode, bool)> {
            p.2.buttons = buttons;
            let e = p.send(raw, 0, 0);
            e.iter()
                .map(|e| match e {
                    Event::KeyDown { scancode: Some(k), .. } => (*k, true),
                    Event::KeyUp { scancode: Some(k), .. } => (*k, false),
                    e => panic!("{e:?}"),
                })
                .collect()
        };
        let (a, x, l1, up) = (1 << 0, 1 << 2, 1 << 4, 1 << 8);
        // A pointer alone is not enough.
        p.0.desktop = true;
        assert!(send(&mut p, a, 0).is_empty() && p.0.taken() == 0);
        // The button was the game's when it went down, and stays that.
        p.0.keys = true;
        assert!(send(&mut p, a, 0).is_empty() && send(&mut p, 0, 0).is_empty());
        assert_eq!(p.0.taken(), 0x5_0F3B | PAD_STICK);
        assert_eq!(send(&mut p, a | x, 0), [(Scancode::Return, true)]);
        assert_eq!(send(&mut p, 0, 0), [(Scancode::Return, false)]);
        // Steam's keyboard has the buttons: only the Deck's own reports show them.
        assert!(send(&mut p, 0, 1 << 7).is_empty());
        // L5 is the menu's, in a game too.
        for keys in [true, false] {
            p.0.keys = keys;
            assert!((0..OURS).all(|_| p.0.back().is_none() && send(&mut p, 0, 1 << 15).is_empty()));
            assert_eq!(p.0.back(), Some(true));
            send(&mut p, 0, 0);
            assert_eq!((p.0.back(), p.0.back()), (Some(false), None));
        }
        // But not when Steam's layout made a button of it, or a key.
        for key in [false, true] {
            send(&mut p, 0, 1 << 15);
            if key {
                p.0.other_key();
            }
            for _ in 0..20 {
                send(&mut p, if key { 0 } else { x }, 1 << 15);
            }
            send(&mut p, 0, 0);
            assert_eq!(p.0.back(), None);
        }
        p.0.keys = true;
        p.2.ly = 60 << 8; // not far enough
        assert!(send(&mut p, 0, 0).is_empty());
        p.2.ly = 100 << 8;
        assert_eq!(send(&mut p, 0, 0), [(Scancode::Up, true)]);
        p.2.ly = 50 << 8;
        assert!(send(&mut p, 0, 0).is_empty());
        p.2.ly = 0;
        assert_eq!(send(&mut p, 0, 0), [(Scancode::Up, false)]);
        assert_eq!(send(&mut p, l1, 0), [(Scancode::LCtrl, true)]);
        assert_eq!(send(&mut p, l1 | up, 0), [(Scancode::Up, true)]);
        // A game opens the controller: both keys go up, and neither button
        // reaches it until pressed again.
        p.0.keys = false;
        assert_eq!(send(&mut p, l1 | up, 0), [(Scancode::LCtrl, false), (Scancode::Up, false)]);
        assert_eq!(p.0.taken(), l1 | up);
        assert!((0..300).all(|_| send(&mut p, l1 | up, 0).is_empty()));
        assert!(send(&mut p, 0, 0).is_empty() && p.0.taken() == 0);
        assert!(send(&mut p, a, 0).is_empty() && p.0.taken() == 0);
        send(&mut p, 0, 0);
        // An arrow repeats, Ctrl does not, and Steam's shortcuts are Steam's.
        p.0.keys = true;
        assert_eq!((0..200).flat_map(|_| send(&mut p, up, 0)).count(), 1 + 11);
        assert_eq!(send(&mut p, up, STEAM), [(Scancode::Up, false)]);
        send(&mut p, 0, 0);
        assert_eq!((0..200).flat_map(|_| send(&mut p, l1, 0)).count(), 1);
        // The D-pad that Steam makes of the left pad is not one.
        send(&mut p, 0, 0);
        assert!(send(&mut p, up, LEFT_TOUCH).is_empty());
    }
    #[test]
    fn a_thumb_that_lands_sideways_still_scrolls_down() {
        let turns = |places: &[(i16, i16)]| {
            let mut d = Deck::new(Some(false));
            d.0.desktop = true;
            let mut e = vec![];
            for p in places.windows(2) {
                for i in 0..10 {
                    let on = |a: i16, b: i16| (i32::from(a) + (i32::from(b) - i32::from(a)) * i / 10) as i16;
                    d.3 = (on(p[0].0, p[1].0), on(p[0].1, p[1].1));
                    e.extend(d.send(LEFT_TOUCH, 0, 0));
                }
            }
            e.iter().fold((0f32, 0f32), |s, e| match e {
                Event::MouseWheel { x, y, .. } => (s.0 + x.abs(), s.1 + y.abs()),
                _ => s,
            })
        };
        // The slip is one of a 2026 Steam Controller, whose pads are like these.
        let (x, y) = turns(&[(3410, -17126), (5668, -17064), (3582, -30000)]);
        assert!(x < 0.2 && y > 1.8, "{x} {y}");
        let (x, y) = turns(&[(0, 0), (0, -9000), (14000, -9300)]);
        assert!(x > 1.8 && y < 1.8, "{x} {y}");
        assert_eq!(turns(&[(0, 0), (11000, -16500)]).0, 0.);
    }
    #[test]
    fn the_left_pad_scrolls_and_right_clicks_on_a_desktop() {
        for steam in [None, Some(false)] {
            let mut p = Deck::new(steam);
            assert_eq!(p.wheel(0, -16000, 50), (0., 0.), "a game's");
            assert!(!p.0.owns_dpad());
            p.0.desktop = true;
            // Down is down and goes on for a while, but not for ever.
            let still = p.wheel(0, -16000, 0);
            assert!(still.0 == 0. && (-3. ..-2.3).contains(&still.1), "{still:?}");
            assert!(p.0.owns_dpad());
            assert!((0..1000).any(|_| p.send(0, 0, 0).is_empty() && p.0.scroll.speed == 0.));
            assert!(!p.0.owns_dpad());
            let flick = p.wheel(0, -16000, 1000);
            assert!((-14. ..-8.).contains(&flick.1), "{flick:?}");
            // One direction at a time, and a resting thumb is none.
            let across = p.wheel(16000, 3000, 0);
            assert!(across.0 > 2.3 && across.1 == 0., "{across:?}");
            assert!((0..1000).any(|_| p.send(0, 0, 0).is_empty() && p.0.scroll.speed == 0.));
            assert_eq!(p.wheel(900, -900, 50), (0., 0.));
        }
        // A press is a click there, and stops the page.
        let mut p = Deck::new(Some(false));
        p.0.desktop = true;
        p.wheel(0, -16000, 3);
        assert!(matches!(p.send(LEFT_TOUCH | LEFT_PRESS, 0, 0)[..], [Event::MouseButtonDown { mouse_btn: MouseButton::Right, .. }]));
        assert!(p.0.owns_dpad());
        assert!(matches!(p.send(0, 0, 0)[..], [Event::MouseButtonUp { .. }]));
        assert!((0..50).all(|_| p.send(0, 0, 0).is_empty()));
        // A layout that scrolls keeps the pad.
        p.wheel(0, -16000, 0);
        p.0.other_wheel();
        assert_eq!(p.wheel(0, -16000, 50), (0., 0.));
    }
}
