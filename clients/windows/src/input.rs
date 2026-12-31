use laminar_live::{
    Action,
    gestures::{GestureState, TouchPoint},
    viewer::*,
    viewport::*,
};
use sdl3::{
    event::{Event, Event::*, WindowEvent},
    gamepad::{Axis::*, Button::*, Gamepad},
    joystick::JoystickId,
    keyboard::{Keycode as Key, Mod, Scancode},
    mouse::MouseButton,
    sys::touch::*,
};

/// Controllers, whether the host sees them (`2`: muted while the viewer's
/// command bar is open), the buttons held at the last `pressed` call, and whether
/// the right stick, the triggers and the D-pad belong to the Deck's trackpads.
/// `6` is the right stick itself for that time. `7` drops feedback queued without focus.
pub struct Pads(sdl3::GamepadSubsystem, [Option<Gamepad>; 4], pub bool, u32, pub [bool; 3], pub u32, pub (i16, i16, bool), bool);
/// `which` of the key presses that the Deck's own buttons make.
pub const PAD_KEYS: u32 = 0xDEC;
impl Pads {
    pub fn new(system: sdl3::GamepadSubsystem) -> Self {
        Self(system, Default::default(), false, 0, [false; 3], 0, (0, 0, false), false)
    }
    pub fn poll(&mut self, viewer: &mut Viewer, focused: bool, now: f64, next: &mut f64) {
        if !focused {
            self.7 = !super::deck();
        } else if now >= *next {
            *next = now + 0.007;
            viewer.controllers(self);
            self.7 = false;
        }
    }
    /// Buttons held on any controller, as `Pad::buttons` bits.
    fn held(&self) -> u32 {
        self.1.iter().flatten().fold(0, |m, p| m | sample(p).buttons)
    }
    /// The left stick of the first controller that leans, -1..1 each way.
    pub fn stick(&self) -> (f32, f32) {
        self.1
            .iter()
            .flatten()
            .map(sample)
            .map(|p| (p.lx as f32 / 32767., p.ly as f32 / 32767.))
            .find(|(x, y)| x.abs() > 0.5 || y.abs() > 0.5)
            .unwrap_or_default()
    }
    /// Buttons pressed since the last call and buttons held now (`PAD_*` bits).
    pub fn pressed(&mut self) -> (u32, u32) {
        let held = self.held();
        let new = held & !self.3;
        self.3 = held;
        (new, held)
    }
    /// The first controller, before anything here takes a part of it.
    #[cfg(any(windows, target_os = "linux"))]
    pub fn first(&self) -> Pad {
        self.1.iter().flatten().next().map(sample).unwrap_or_default()
    }
    pub fn prune(&mut self) {
        for slot in &mut self.1 {
            if slot.as_ref().is_some_and(|p| !p.connected()) {
                *slot = None;
            }
        }
    }
    pub fn add(&mut self, id: JoystickId) {
        if !self.1.iter().flatten().any(|p| p.id().ok() == Some(id))
            && let Some(slot) = self.1.iter_mut().find(|p| p.is_none())
        {
            *slot = self.0.open(id).ok();
            use sdl3::{gamepad::GamepadType::*, sensor::SensorType::*};
            if let Some(p) = slot.as_ref().filter(|p| matches!(p.r#type(), PS4 | PS5)) {
                for sensor in [Accelerometer, Gyroscope] {
                    let _ = p.sensor_set_enabled(sensor, true);
                }
            }
        }
    }
    /// Any controller connected (the shell then shows controller hints).
    pub fn any(&self) -> bool {
        self.1.iter().any(Option::is_some)
    }
}

/// `Pad::buttons` bits, in `sample`'s order.
pub const PAD_A: u32 = 1;
pub const PAD_B: u32 = 1 << 1;
const PAD_RIGHT_STICK: u32 = 1 << 7;
pub const PAD_DPAD: u32 = 0xF << 8;
pub const PAD_UP: u32 = 1 << 8;
pub const PAD_DOWN: u32 = 1 << 9;
pub const PAD_LEFT: u32 = 1 << 10;
pub const PAD_RIGHT: u32 = 1 << 11;
pub const PAD_MENU: u32 = 1 << 12;
pub const PAD_VIEW: u32 = 1 << 13;
/// No button: the left stick, among those that are keys.
pub const PAD_STICK: u32 = 1 << 31;

fn sample(p: &Gamepad) -> Pad {
    use sdl3::{gamepad::GamepadType as T, sensor::SensorType::*};
    let trigger = |a| (p.axis(a).max(0) as u16 >> 7) as u8;
    // In the order of Pad::buttons. The touchpad's fingers stay the pointer.
    let buttons = [
        South,
        East,
        West,
        North,
        LeftShoulder,
        RightShoulder,
        LeftStick,
        RightStick,
        DPadUp,
        DPadDown,
        DPadLeft,
        DPadRight,
        Start,
        Back,
        Guide,
        Misc1,
        LeftPaddle1,
        LeftPaddle2,
        RightPaddle1,
        RightPaddle2,
        Touchpad,
    ];
    let motion = |sensor, full: f32| {
        let mut v = [0.; 3];
        let _ = p.sensor_enabled(sensor).then(|| p.sensor_get_data(sensor, &mut v));
        v.map(|x| (x / full * 32768.) as i16)
    };
    Pad {
        caps: if unsafe { p.has_rumble() } { 7 } else { 3 },
        kind: match p.r#type() {
            T::Xbox360 | T::XboxOne => 1,
            T::PS5 => 2,
            T::PS4 => 4,
            _ => 0,
        },
        buttons: buttons
            .iter()
            .enumerate()
            .fold(0, |mask, (i, &b)| mask | (u32::from(p.button(b)) << i)),
        lx: p.axis(LeftX),
        ly: p.axis(LeftY).saturating_neg(),
        rx: p.axis(RightX),
        ry: p.axis(RightY).saturating_neg(),
        lt: trigger(TriggerLeft),
        rt: trigger(TriggerRight),
        accel: motion(Accelerometer, 4. * 9.80665),
        gyro: motion(Gyroscope, 2000f32.to_radians()),
        ..Default::default()
    }
}

impl Controllers for Pads {
    fn sample(&self, slot: usize) -> Option<Pad> {
        // Only the first one is the Deck's own, as in `first`.
        let deck = self.1[..slot].iter().all(Option::is_none);
        self.1[slot].as_ref().map(|p| {
            let mut pad = sample(p);
            if deck && self.4[1] {
                (pad.lt, pad.rt) = (0, 0);
            }
            // Buttons that are keys for now, and the stick with them.
            if deck {
                pad.buttons &= !self.5;
            }
            if deck && self.5 & PAD_STICK != 0 {
                (pad.lx, pad.ly) = (0, 0);
            }
            if deck && self.4[2] {
                pad.buttons &= !PAD_DPAD;
            }
            if deck && self.4[0] {
                // What Steam makes of the pad goes, what the thumb does with the stick stays.
                let (x, y, press) = self.6;
                pad.buttons = pad.buttons & !PAD_RIGHT_STICK | if press { PAD_RIGHT_STICK } else { 0 };
                (pad.rx, pad.ry) = (x, y);
            }
            if self.2 {
                // At rest while the command bar has the controller.
                pad = Pad { caps: pad.caps, kind: pad.kind, ..Default::default() };
            }
            pad
        })
    }
    fn rumble(&mut self, slot: usize, strength: u8, ms: u8) {
        if self.7 { return; }
        if let Some(p) = &mut self.1[slot] {
            let power = u16::from(strength) * 257;
            let _ = p.set_rumble(power, power, ms.into());
        }
    }
    fn feel(&mut self, slot: usize, feel: Feel) {
        if self.7 { return; }
        let Some(p) = &mut self.1[slot] else { return };
        let _ = match (feel.kind, &feel.data[..feel.length as usize]) {
            (1, &[low, high, left, right, ms]) => {
                let [low, high, left, right] = [low, high, left, right].map(|v| u16::from(v) * 257);
                let _ = p.set_rumble_triggers(left, right, ms.into());
                p.set_rumble(low, high, ms.into()).is_ok()
            }
            (3, &[r, g, b]) => p.set_led(r, g, b).is_ok(),
            (5, effects) if effects.len() == 22 => p.send_effect(&trigger_effects(effects)).is_ok(),
            _ => false,
        };
    }
}

/// SDL passes this on to a DualSense as its output report. Only the triggers
/// are marked as changed. Games send the left one first, the report has it last.
fn trigger_effects(both: &[u8]) -> [u8; 47] {
    let mut report = [0; 47];
    report[0] = 4 | 8;
    report[10..21].copy_from_slice(&both[11..]);
    report[21..32].copy_from_slice(&both[..11]);
    report
}

const MODIFIERS: [(Key, Scancode, Mod); 9] = [
    (Key::LCtrl, Scancode::LCtrl, Mod::LCTRLMOD),
    (Key::RCtrl, Scancode::RCtrl, Mod::RCTRLMOD),
    (Key::LShift, Scancode::LShift, Mod::LSHIFTMOD),
    (Key::RShift, Scancode::RShift, Mod::RSHIFTMOD),
    (Key::LAlt, Scancode::LAlt, Mod::LALTMOD),
    (Key::RAlt, Scancode::RAlt, Mod::RALTMOD),
    (Key::Mode, Scancode::Mode, Mod::MODEMOD),
    (Key::LGui, Scancode::LGui, Mod::LGUIMOD),
    (Key::RGui, Scancode::RGui, Mod::RGUIMOD),
];

pub fn desktop_modifier(m: Mod) -> bool {
    m.intersects(Mod::LALTMOD | Mod::RALTMOD | Mod::MODEMOD | Mod::LGUIMOD | Mod::RGUIMOD)
}

fn modifier(key: Option<Key>, scan: Option<Scancode>) -> Option<Mod> {
    MODIFIERS.iter().find_map(|&(k, s, bit)| (key == Some(k) || key.is_none() && scan == Some(s)).then_some(bit))
}

/// Wait for the next key to tell Alt+Tab from Alt+F.
pub enum MenuKey { Desktop, Menu, Host }
pub fn menu_key(e: &Event) -> MenuKey {
    use MenuKey::*;
    let KeyDown { keycode, scancode, keymod, .. } = *e else { return Menu };
    if modifier(keycode, scancode).is_some() || keymod.intersects(Mod::LGUIMOD | Mod::RGUIMOD) {
        return Desktop;
    }
    if !desktop_modifier(keymod) {
        return Menu;
    }
    if matches!(keycode, Some(Key::Tab | Key::Escape | Key::Space))
        || matches!(scancode, Some(Scancode::Tab | Scancode::Escape | Scancode::Space))
    {
        return Desktop;
    }
    Host
}

/// Physical keys need their own downs, including the Ctrl Windows can send before AltGr.
pub fn with_modifiers(e: &Event) -> Vec<Event> {
    let KeyDown { keymod, timestamp, window_id, which, .. } = *e else { unreachable!() };
    let mut keys = vec![];
    let mut held = Mod::NOMOD;
    for (key, scan, bit) in MODIFIERS {
        if keymod.contains(bit) {
            held |= bit;
            keys.push(KeyDown {
                timestamp, window_id, which, keycode: Some(key), scancode: Some(scan),
                keymod: held, repeat: false, raw: 0,
            });
        }
    }
    keys.push(e.clone());
    keys
}

/// Windows reports the held keys. Elsewhere SDL replays modifiers immediately
/// and a held Tab repeats within 40 ms, possibly in a later event batch.
pub struct Switch {
    until: f64,
    mods: Mod,
    tab: bool,
}
impl Switch {
    pub fn new() -> Self {
        Self { until: -1., mods: Mod::NOMOD, tab: false }
    }
    #[cfg(windows)]
    pub fn needs_keys(&self, event: &Option<Event>) -> bool {
        matches!(event, Some(Window { win_event: WindowEvent::FocusGained, .. }))
            || event.is_none() && (self.tab || !self.mods.is_empty())
    }
    pub fn keeps(&mut self, event: &mut Option<Event>, now: f64, held: Option<(Mod, bool)>) -> bool {
        let down = matches!(event, Some(KeyDown { .. }));
        match event {
            Some(Window { win_event: WindowEvent::FocusGained, .. }) => {
                self.until = if held.is_none() { now + 0.1 } else { -1. };
                (self.mods, self.tab) = held.unwrap_or((Mod::NOMOD, false));
            }
            Some(Window { win_event: WindowEvent::FocusLost, .. }) => *self = Self::new(),
            None => {
                // SDL drops an up if it never saw the down after the switch.
                if let Some((mods, tab)) = held {
                    self.mods &= mods;
                    self.tab &= tab;
                }
            }
            Some(KeyDown { keycode, scancode, keymod, .. } | KeyUp { keycode, scancode, keymod, .. }) => {
                let returning = down && now <= self.until;
                if (*keycode == Some(Key::Tab) || *scancode == Some(Scancode::Tab)) && (self.tab || returning) {
                    self.tab = down;
                    return true;
                }
                if let Some(bit) = modifier(*keycode, *scancode)
                    && (self.mods.contains(bit) || returning && desktop_modifier(bit))
                {
                    self.mods.set(bit, down);
                    return true;
                }
                keymod.remove(self.mods);
            }
            _ => {}
        }
        false
    }
}

/// Modifier bits for the host: Command 1, Option 2, Control 4, Shift 8.
/// With `swap` (a Mac host), the left Ctrl is Command and the Windows keys
/// are Control; the right Ctrl stays Control, for Ctrl+C in a terminal.
fn modifiers(m: Mod, swap: bool) -> u16 {
    use Mod as M;
    // AltGr text arrives composed through SDL_TextInput.
    if m.intersects(M::MODEMOD) || m.contains(M::RALTMOD | M::LCTRLMOD) {
        return 0;
    }
    let (command, control) = if swap {
        (M::LCTRLMOD, M::RCTRLMOD | M::LGUIMOD | M::RGUIMOD)
    } else {
        (M::LGUIMOD | M::RGUIMOD, M::LCTRLMOD | M::RCTRLMOD)
    };
    u16::from(m.intersects(command))
        | (u16::from(m.intersects(M::LALTMOD | M::RALTMOD)) << 1)
        | (u16::from(m.intersects(control)) << 2)
        | (u16::from(m.intersects(M::LSHIFTMOD | M::RSHIFTMOD)) << 3)
}

/// Whether Ctrl acts as Command: on a Mac host unless the person turned it
/// off there. Other hosts keep every key as it is.
pub fn mac_keys(mac_host: bool, saved: Option<bool>) -> bool {
    mac_host && saved.unwrap_or(true)
}

/// What a key makes with the modifiers that are down, 0 for no character.
fn makes(key: Scancode, mods: Mod) -> u32 {
    use sdl3::sys::{keyboard::*, keycode::*, scancode::*};
    unsafe { SDL_GetKeyFromScancode(SDL_Scancode(key as i32), SDL_Keymod(mods.bits()), false).0 }
}
/// Whether a key, a button or the mouse has told something that nobody has read yet.
#[cfg(target_os = "linux")]
pub fn waiting(news: &mut News, events: &mut sdl3::EventPump) -> bool {
    use sdl3::sys::events::*;
    if !news.any() {
        return false;
    }
    events.pump_events();
    unsafe { SDL_HasEvents(SDL_EVENT_KEY_DOWN.0, SDL_EVENT_MOUSE_WHEEL.0) }
}

/// What becomes readable when a key or the mouse arrives from the desktop, else -1.
#[cfg(target_os = "linux")]
fn bell(window: &sdl3::video::Window) -> i32 {
    use sdl3::sys::{properties::*, video::*};
    use std::ffi::{CStr, c_char, c_int, c_void};
    unsafe extern "C" {
        fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    // From the library that SDL has loaded: this doesn't load one itself.
    const LOADED: c_int = 1 | 4;
    let of = |property, library: &CStr, function: &CStr| unsafe {
        let display = SDL_GetPointerProperty(SDL_GetWindowProperties(window.raw()), property, std::ptr::null_mut());
        let library = if display.is_null() { display } else { dlopen(library.as_ptr(), LOADED) };
        let function = if library.is_null() { library } else { dlsym(library, function.as_ptr()) };
        let function: Option<extern "C" fn(*mut c_void) -> c_int> = std::mem::transmute(function);
        function.map(|f| f(display))
    };
    of(SDL_PROP_WINDOW_WAYLAND_DISPLAY_POINTER, c"libwayland-client.so.0", c"wl_display_get_fd")
        .or_else(|| of(SDL_PROP_WINDOW_X11_DISPLAY_POINTER, c"libX11.so.6", c"XConnectionNumber"))
        .unwrap_or(-1)
}

/// Whether SDL has anything to read. Asking SDL itself takes six system calls, and a session
/// asks 1,500 times a second: on a Deck that was a third of the viewer's work. This is one call.
#[cfg(target_os = "linux")]
pub struct News {
    /// Off, SDL is asked each time.
    pub on: bool,
    /// The desktop and the controllers.
    from: Vec<[i32; 2]>,
    found: std::time::Instant,
    /// When SDL was asked last. None: ask it now.
    pub asked: Option<std::time::Instant>,
    /// Everything there is now is being read.
    pub reading: bool,
    /// A controller that SDL reads on a thread of its own rings nowhere.
    silent: bool,
}
#[cfg(target_os = "linux")]
impl News {
    pub fn new() -> Self {
        Self { on: false, from: Vec::new(), found: std::time::Instant::now(), asked: None, reading: false, silent: false }
    }
    /// Looks again where news come from: once a second, for a controller that was just plugged in.
    pub fn find(&mut self, window: &sdl3::video::Window, pads: &Pads) {
        if !self.on {
            return;
        }
        if !self.from.is_empty() && self.found.elapsed().as_secs() < 1 {
            return;
        }
        self.found = std::time::Instant::now();
        const READ: i32 = 1; // POLLIN, in the field for what to wait for
        let desktop = bell(window);
        self.from = std::fs::read_dir("/proc/self/fd").into_iter().flatten().flatten()
            .filter(|f| std::fs::read_link(f.path()).is_ok_and(|p| p.starts_with("/dev/input") || p.to_string_lossy().starts_with("/dev/hidraw")))
            .filter_map(|f| f.file_name().to_str()?.parse().ok())
            .chain([desktop])
            .map(|fd| [fd, READ])
            .collect();
        self.silent = desktop < 0 || pads.1.iter().flatten().any(|p| p.path().is_none_or(|p| !p.starts_with("/dev/")));
    }
    pub fn any(&mut self) -> bool {
        use sdl3::sys::events::*;
        unsafe extern "C" {
            fn poll(fds: *mut [i32; 2], n: std::ffi::c_ulong, ms: i32) -> i32;
        }
        // Whatever rings nowhere, such as an input method, waits 4 ms at most.
        let any = !self.on
            || self.silent
            || self.asked.is_none_or(|t| t.elapsed().as_millis() >= 4)
            || unsafe { SDL_HasEvents(SDL_EVENT_FIRST.0, SDL_EVENT_LAST.0) }
            || {
                self.from.iter_mut().for_each(|f| f[1] = 1);
                unsafe { poll(self.from.as_mut_ptr(), self.from.len() as _, 0) != 0 }
            };
        if any {
            self.asked = Some(std::time::Instant::now());
        }
        any
    }
}

pub struct Input {
    pub relative: bool,
    pub physical: bool,
    pub swap: bool,
    held: Vec<u16>,
    /// The event before was a key that goes over as itself: its text doesn't too.
    sent: bool,
    wheel_end: Option<f64>,
    remainder: [f32; 2],
    pub view: ViewTransform,
    pub size: XY,
    pub dirty: bool,
    /// Three fingers tapped since last asked: show the keyboard.
    pub keyboard: bool,
    pub focused: bool,
    gestures: GestureState,
    fingers: Vec<(u64, TouchPoint)>,
    direct: bool,
    /// Mouse buttons down (bits: left, right, middle, back, forward).
    drag: u16,
    mods: u16,
    tick: f64,
    heartbeat: f64,
    /// Captured-mouse sensitivity (--mouse-scale=), with sub-count remainders.
    scale: f32,
    carry: [f32; 2],
}
impl Input {
    pub fn new() -> Self {
        Self {
            relative: false,
            scale: std::env::args()
                .find_map(|a| a.strip_prefix("--mouse-scale=")?.parse().ok())
                .unwrap_or(1.),
            carry: [0.; 2],
            physical: false,
            swap: false,
            held: vec![],
            sent: false,
            wheel_end: None,
            remainder: [0.; 2],
            view: live_view(),
            size: XY::default(),
            dirty: true,
            keyboard: false,
            focused: true,
            gestures: GestureState::default(),
            fingers: vec![],
            direct: true,
            drag: 0,
            mods: 0,
            tick: 0.,
            heartbeat: 0.,
        }
    }
    /// Whether a key goes as itself, or as its text (input::as_key). On-screen keyboards
    /// on Linux put the characters they need on whichever keys.
    /// AltGr only makes text: the host would take it for Alt.
    fn as_key(&self, scan: Scancode, keymod: Mod) -> bool {
        let made = makes(scan, keymod);
        // A character on a key that has none, or another one, on every real keyboard.
        let odd = (32..0x110000).contains(&made)
            && made != 127
            && match scan as u16 {
                4..=39 | 44..=56 | 84..=99 | 103 => false,
                100 => !self.relative && made != '<' as u32 && made != '>' as u32,
                _ => true,
            };
        !odd && made != Key::Mode as u32 && as_key(scan as u16, made, modifiers(keymod, self.swap), self.relative)
    }
    fn absolute(&self, x: f32, y: f32) -> Option<Action> {
        let mut p = XY { x: x / self.size.x, y: y / self.size.y };
        live_touch(self.view, &mut p, self.size).then(|| Action {
            kind: 8,
            x: (p.x * 65535.).round() as _,
            y: (p.y * 65535.).round() as _,
            ..Default::default()
        })
    }
    fn mouse_position(&self, x: f32, y: f32) -> Option<Action> {
        // Mouse samples name pixels, unlike normalized touch locations.
        // Both endpoints of the host's [0, length - 1] interval are reachable.
        if live_scale(self.view) == (XY { x: 1., y: 1. }) {
            let axis =
                |v: f32, n: f32| (65535. * v / (n - 1.).max(1.)).round().clamp(0., 65535.) as i32;
            return Some(Action {
                kind: 8,
                x: axis(x, self.size.x),
                y: axis(y, self.size.y),
                modifiers: self.mods,
                ..Default::default()
            });
        }
        self.absolute(x, y)
    }
    fn gesture(&mut self, kind: i32, t: f64, out: &mut Vec<Action>) {
        let points: Vec<_> = self.fingers.iter().map(|f| f.1).collect();
        let unit = |p: TouchPoint| XY { x: p.x as f32 / self.size.x, y: p.y as f32 / self.size.y };
        for e in self.gestures.feed(kind, &points, t, self.direct).to_vec() {
            let p = e.point;
            match e.kind {
                9 => {
                    let anchor = live_remote(self.view, unit(e.from));
                    live_pinch(&mut self.view, e.factor as _, unit(p), anchor);
                    self.dirty = true;
                }
                10 => {
                    live_view_reset(&mut self.view);
                    self.dirty = true;
                }
                11 => {}
                // Three fingers tapped: the keyboard (the Deck's own).
                12 => self.keyboard = true,
                8 => {
                    if let Some(a) = self.absolute(p.x as _, p.y as _) {
                        out.push(a)
                    } else {
                        break;
                    }
                }
                _ => out.push(Action {
                    kind: e.kind,
                    key: e.button,
                    x: p.x.round() as _,
                    y: p.y.round() as _,
                    phase: e.phase,
                    momentum: e.momentum,
                    ..Default::default()
                }),
            }
        }
    }
    fn end_wheel(&mut self, out: &mut Vec<Action>) {
        if self.wheel_end.take().is_some() {
            out.push(Action { kind: 3, phase: 4, modifiers: self.mods, ..Default::default() });
        }
    }
    pub fn release(&mut self) -> Vec<Action> {
        let mut out = vec![];
        self.end_wheel(&mut out);
        let down = std::mem::take(&mut self.drag);
        for key in (0..5).filter(|k| down >> k & 1 != 0) {
            out.push(Action { kind: 7, key, ..Default::default() });
        }
        for key in self.held.drain(..).rev() {
            out.push(Action { kind: 12, key, ..Default::default() });
        }
        self.mods = 0;
        out
    }
    pub fn actions(&mut self, event: Option<sdl3::event::Event>, t: f64) -> Vec<Action> {
        let mut out = vec![];
        let mods = self.mods;
        let sent = std::mem::take(&mut self.sent);
        let action = |kind, key| Action { kind, key, modifiers: mods, ..Default::default() };
        if self.wheel_end.is_some_and(|end| t >= end) {
            self.end_wheel(&mut out);
        }
        let Some(e) = event else {
            if t >= self.tick {
                self.tick = t + 1. / 120.;
                self.gesture(4, t, &mut out);
            }
            if self.drag != 0 && t >= self.heartbeat {
                self.heartbeat = t + 0.5;
                out.push(Action { kind: 1, ..Default::default() });
            }
            return out;
        };
        match e {
            Window { win_event: WindowEvent::FocusLost, .. } => {
                out.extend(self.release());
                self.focused = false;
                self.fingers.clear();
                self.gesture(3, t, &mut out);
            }
            Window { win_event: WindowEvent::FocusGained, .. } => self.focused = true,
            Window { .. } => self.dirty = true,
            // The pointer and wheel follow the mouse into the
            // window before it takes focus, and the focusing click reaches
            // the host. Keys still need focus.
            _ if !self.focused
                && !matches!(
                    e,
                    MouseMotion { .. }
                        | MouseWheel { .. }
                        | MouseButtonDown { .. }
                        | MouseButtonUp { .. }
                ) => {}
            KeyDown { scancode: Some(scan), keymod, which, .. }
            | KeyUp { scancode: Some(scan), keymod, which, .. }
                if which == PAD_KEYS
                    || self.physical
                        && (self.held.contains(&mapped_key(scan as u16, self.swap))
                            || matches!(e, KeyDown { .. }) && (cfg!(windows) || self.as_key(scan, keymod))) =>
            {
                let down = matches!(e, KeyDown { .. });
                self.mods = modifiers(keymod, self.swap);
                let key = mapped_key(scan as u16, self.swap);
                if physical_key(key).is_none() {
                    return out;
                }
                self.sent = down;
                if down {
                    if !self.held.contains(&key) {
                        self.held.push(key);
                    }
                } else if let Some(i) = self.held.iter().position(|k| *k == key) {
                    self.held.remove(i);
                } else {
                    return out;
                }
                out.push(Action {
                    kind: if down { 11 } else { 12 },
                    key,
                    modifiers: self.mods,
                    ..Default::default()
                });
            }
            KeyUp { keymod, .. } => self.mods = modifiers(keymod, self.swap),
            KeyDown { keycode: Some(key), scancode, keymod, .. } => {
                self.mods = modifiers(keymod, self.swap);
                let (kind, key) = match key {
                    Key::Return | Key::Escape | Key::Backspace | Key::Tab => (4, key as u16),
                    _ if self.mods & 7 != 0 && (32..127).contains(&(key as u32)) => (4, key as u16),
                    _ => match scancode.and_then(|s| special_key(s as u16)) {
                        Some(k) => (9, k),
                        None => return out,
                    },
                };
                out.push(Action { kind, key, modifiers: self.mods, ..Default::default() });
            }
            // What no key sent: a language's own input method, an on-screen keyboard.
            TextInput { text, .. } if !sent && !(cfg!(windows) && self.physical) && self.mods & 7 == 0 => {
                out.extend(text.encode_utf16().map(|key| Action {
                    kind: 4,
                    key,
                    ..Default::default()
                }))
            }
            MouseMotion { which, xrel, yrel, .. }
                if self.relative && which != SDL_TOUCH_MOUSEID.0 =>
            {
                // Raw counts times the scale; keep fractions so slow moves still add up.
                let mut d = [0; 2];
                for (i, v) in [xrel, yrel].into_iter().enumerate() {
                    let total = self.carry[i] + v * self.scale;
                    let whole = total.trunc();
                    self.carry[i] = total - whole;
                    d[i] = whole.clamp(-16384., 16384.) as i32;
                }
                if d != [0, 0] {
                    out.push(Action { x: d[0], y: d[1], ..action(1, 0) });
                }
            }
            MouseMotion { which, x, y, .. } if which != SDL_TOUCH_MOUSEID.0 => {
                out.extend(self.mouse_position(x, y))
            }
            MouseButtonDown { which, x, y, mouse_btn, .. }
                if which != SDL_TOUCH_MOUSEID.0 =>
            {
                let position = self.mouse_position(x, y);
                if self.relative || position.is_some() {
                    let key = match mouse_btn {
                        MouseButton::Left => 0,
                        MouseButton::Right => 1,
                        MouseButton::Middle => 2,
                        MouseButton::X1 => 3,
                        MouseButton::X2 => 4,
                        _ => return out,
                    };
                    // Several can be down at once (aim with one, fire with another).
                    if self.drag >> key & 1 != 0 {
                        return out;
                    }
                    self.drag |= 1 << key;
                    self.heartbeat = t + 0.5;
                    if !self.relative {
                        out.extend(position);
                    }
                    out.push(action(6, key));
                }
            }
            MouseButtonUp { which, mouse_btn, .. } if which != SDL_TOUCH_MOUSEID.0 => {
                let key = match mouse_btn {
                    MouseButton::Left => 0,
                    MouseButton::Right => 1,
                    MouseButton::Middle => 2,
                    MouseButton::X1 => 3,
                    MouseButton::X2 => 4,
                    _ => return out,
                };
                // Only the button that went up, and only if it was sent down.
                if self.drag >> key & 1 != 0 {
                    self.drag &= !(1 << key);
                    out.push(action(7, key))
                }
            }
            MouseWheel { x, y, .. } => {
                let mut delta = [0; 2];
                // Left is positive on the wire, right in SDL.
                for (i, value) in [-x, y].into_iter().enumerate() {
                    let v = (self.remainder[i] + value * 40.).clamp(-8192., 8192.);
                    delta[i] = v.round() as i32;
                    self.remainder[i] = v - delta[i] as f32;
                }
                if delta != [0, 0] {
                    if self.wheel_end.is_none() {
                        out.push(Action { phase: 1, ..action(3, 0) });
                    }
                    self.wheel_end = Some(t + 0.095);
                    out.push(Action { phase: 2, x: delta[0], y: delta[1], ..action(3, 0) });
                }
            }
            FingerCanceled { .. } => {
                self.fingers.clear();
                self.gesture(3, t, &mut out)
            }
            FingerDown { finger_id: id, x, y, touch_id, .. }
            | FingerMotion { finger_id: id, x, y, touch_id, .. }
            | FingerUp { finger_id: id, x, y, touch_id, .. } => {
                if touch_id == SDL_MOUSE_TOUCHID.0 {
                    return out;
                }
                if self.fingers.is_empty() && matches!(e, FingerDown { .. }) {
                    self.direct = unsafe {
                        SDL_GetTouchDeviceType(SDL_TouchID(touch_id)) == SDL_TOUCH_DEVICE_DIRECT
                    };
                }
                let kind = match e {
                    FingerDown { .. } => 0,
                    FingerMotion { .. } => 1,
                    _ => 2,
                };
                self.finger(kind, id, x, y, t, &mut out)
            }
            GamepadTouchpadDown { finger, x, y, .. }
            | GamepadTouchpadMotion { finger, x, y, .. }
            | GamepadTouchpadUp { finger, x, y, .. } => {
                self.direct = false;
                let kind = match e {
                    GamepadTouchpadDown { .. } => 0,
                    GamepadTouchpadMotion { .. } => 1,
                    _ => 2,
                };
                self.finger(kind, finger as u64, x, y, t, &mut out)
            }
            _ => {}
        }
        out
    }
    fn finger(&mut self, kind: i32, id: u64, x: f32, y: f32, t: f64, out: &mut Vec<Action>) {
        let p = TouchPoint { x: (x * self.size.x) as _, y: (y * self.size.y) as _ };
        if kind == 0 {
            if self.direct && self.fingers.is_empty() && self.absolute(p.x as _, p.y as _).is_none()
            {
                return;
            }
            self.fingers.push((id, p));
        } else if let Some(v) = self.fingers.iter_mut().find(|f| f.0 == id) {
            v.1 = p
        } else {
            return;
        }
        self.gesture(kind, t, out);
        if kind == 2 {
            self.fingers.retain(|f| f.0 != id)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_touch_uses_render_transform_and_ignores_bars() {
        let mut i = Input::new();
        i.size = XY { x: 1280., y: 800. };
        live_resize(&mut i.view, 0.9);
        let mut a = vec![];
        i.finger(0, 1, 0.25, 0.01, 0., &mut a);
        i.finger(2, 1, 0.25, 0.01, 0.1, &mut a);
        assert!(a.is_empty());
        i.finger(0, 1, 0.25, 0.5, 1., &mut a);
        i.finger(2, 1, 0.25, 0.5, 1.1, &mut a);
        assert_eq!((a[0].kind, a[0].x, a[0].y, a[1].kind), (8, 16384, 32768, 2));
        i.finger(0, 1, 0.25, 0.5, 2., &mut a);
        i.finger(0, 2, 0.75, 0.5, 2., &mut a);
        i.finger(1, 2, 0.95, 0.5, 2.1, &mut a);
        assert!((i.view.zoom - 1.4).abs() < 0.001);
        assert_eq!(i.absolute(768., 400.).unwrap().x, 32768);
    }

    // Aim with the right, fire with the left, and the side buttons: each goes
    // down and up by itself, several at once, and the heartbeat lasts while any is down.
    #[test]
    fn several_mouse_buttons_and_the_side_buttons() {
        use sdl3::mouse::MouseButton::*;
        let mut i = Input::new();
        i.relative = true;
        let ev = |down: bool, mouse_btn| {
            let (timestamp, window_id, which, clicks, x, y) = (0, 1, 1, 1, 10., 10.);
            Some(if down {
                MouseButtonDown { timestamp, window_id, which, mouse_btn, clicks, x, y }
            } else {
                MouseButtonUp { timestamp, window_id, which, mouse_btn, clicks, x, y }
            })
        };
        let mut sent = vec![];
        for (t, (down, b)) in [(true, Right), (true, Left), (true, X1), (false, Left), (true, X2), (false, Right)]
            .into_iter()
            .enumerate()
        {
            sent.extend(i.actions(ev(down, b), t as f64 * 0.1).into_iter().map(|a| (a.kind, a.key)));
        }
        assert_eq!(sent, [(6, 1), (6, 0), (6, 3), (7, 0), (6, 4), (7, 1)]);
        // An up for a button that isn't down sends nothing.
        assert!(i.actions(ev(false, Left), 0.7).is_empty());
        assert_eq!(i.actions(None, 2.)[0].kind, 1, "heartbeat while the side buttons are down");
        let rest: Vec<_> = i.release().into_iter().map(|a| (a.kind, a.key)).collect();
        assert_eq!(rest, [(7, 3), (7, 4)]);
    }

    #[test]
    fn pad_drag_cancel_and_text() {
        let mut i = Input::new();
        i.size = XY { x: 1000., y: 500. };
        i.direct = false;
        let mut a = vec![];
        i.finger(0, 1, 0.25, 0.5, 0., &mut a);
        i.finger(1, 1, 0.5, 0.5, 0.1, &mut a);
        assert_eq!((a[0].kind, a[0].x), (1, 500));
        i.finger(2, 1, 0.5, 0.5, 0.2, &mut a);
        i.finger(0, 1, 0.25, 0.5, 1., &mut a);
        i.finger(1, 1, 0.5, 0.5, 1.5, &mut a);
        assert_eq!(a[1].kind, 6);
        let window = |win_event| Some(Window { timestamp: 0, window_id: 1, win_event });
        assert_eq!(i.actions(window(WindowEvent::FocusLost), 1.6)[0].kind, 7);
        i.actions(window(WindowEvent::FocusGained), 2.);
        let keys = i.actions(Some(TextInput { timestamp: 0, window_id: 1, text: "🦀".into() }), 2.);
        assert_eq!([keys[0].key, keys[1].key], [0xd83e, 0xdd80]);
        assert_eq!(special_key(82), Some(126));
        assert_eq!(modifiers(Mod::RCTRLMOD | Mod::LSHIFTMOD, false), 12);
    }

    #[test]
    fn mouse_addresses_every_ultrawide_pixel() {
        let mut input = Input::new();
        input.size = XY { x: 3440., y: 1440. };
        for x in 0..3440 {
            let p = input.mouse_position(x as f32, 1439.).unwrap();
            assert_eq!((p.x as f32 * 3439. / 65535.).round() as i32, x);
            assert_eq!(p.y, 65535);
        }
    }

    #[test]
    fn a_button_is_a_physical_key_beside_a_keyboard_that_types_text() {
        let mut i = Input::new();
        let mut press = |scan, which, down| {
            let (timestamp, window_id, raw, repeat) = (0, 0, 0, false);
            let (keycode, scancode, keymod) = (None, Some(scan), Mod::NOMOD);
            let e = if down {
                KeyDown { timestamp, window_id, keycode, scancode, keymod, repeat, which, raw }
            } else {
                KeyUp { timestamp, window_id, keycode, scancode, keymod, repeat, which, raw }
            };
            i.actions(Some(e), 0.).iter().map(|a| (a.kind, a.key)).collect::<Vec<_>>()
        };
        assert_eq!(press(Scancode::LCtrl, PAD_KEYS, true), [(11, 224)]);
        assert_eq!(press(Scancode::LCtrl, PAD_KEYS, false), [(12, 224)]);
        assert_eq!(press(Scancode::Space, PAD_KEYS, true), [(11, 44)]);
        assert!(press(Scancode::Space, 1, true).is_empty());
    }
    #[test]
    fn a_key_goes_over_as_itself_and_other_text_as_text() {
        let mut i = Input::new();
        i.physical = true;
        let key = |scancode, repeat| {
            let (keycode, scancode, keymod) = (None, Some(scancode), Mod::NOMOD);
            Some(KeyDown { timestamp: 0, window_id: 1, keycode, scancode, keymod, repeat, which: 0, raw: 0 })
        };
        let text = |t: &str| Some(TextInput { timestamp: 0, window_id: 1, text: t.into() });
        let mut go = |e| i.actions(e, 0.).iter().map(|a| (a.kind, a.key)).collect::<Vec<_>>();
        assert_eq!(go(key(Scancode::W, false)), [(11, 26)]);
        assert!(go(text("w")).is_empty());
        assert_eq!(go(key(Scancode::W, true)), [(11, 26)]);
        assert!(go(text("w")).is_empty());
        if !cfg!(windows) {
            go(None);
            assert_eq!(go(text("語")), [(4, '語' as u16)]);
        }
    }
    #[test]
    fn physical_chords_release_on_focus_loss() {
        let mut i = Input::new();
        i.physical = true;
        i.swap = true;
        let down = |scan| {
            Some(KeyDown {
                timestamp: 0,
                window_id: 1,
                which: 0,
                raw: 0,
                keycode: None,
                scancode: Some(scan),
                keymod: Mod::LCTRLMOD,
                repeat: false,
            })
        };
        let key = i.actions(down(Scancode::LCtrl), 0.);
        assert_eq!((key[0].kind, key[0].key, key[0].modifiers), (11, 227, 1));
        assert_eq!(i.actions(down(Scancode::C), 0.)[0].key, 6);
        assert!(
            i.actions(Some(TextInput { timestamp: 0, window_id: 1, text: "c".into() }), 0.)
                .is_empty()
        );
        let loss = Some(Window { timestamp: 0, window_id: 1, win_event: WindowEvent::FocusLost });
        let released = i.actions(loss, 0.);
        assert_eq!(
            released.iter().map(|a| (a.kind, a.key)).collect::<Vec<_>>(),
            [(12, 6), (12, 227)]
        );
        assert!(i.actions(down(Scancode::C), 0.).is_empty());
        assert_eq!(mapped_key(231, true), 228);
    }

    // On a Mac host the left Ctrl is Command and the Windows keys are
    // Control; the right Ctrl stays Control. Other hosts see every key as
    // it is, and a choice made on a Mac host wins there.
    #[test]
    fn ctrl_is_command_on_a_mac_host() {
        use Mod as M;
        assert!(mac_keys(true, None));
        assert!(!mac_keys(true, Some(false)));
        assert!(!mac_keys(false, None));
        assert!(!mac_keys(false, Some(true)));
        assert_eq!(modifiers(M::LCTRLMOD, true), 1);
        assert_eq!(modifiers(M::RCTRLMOD, true), 4);
        assert_eq!(modifiers(M::LGUIMOD, true), 4);
        assert_eq!(modifiers(M::LCTRLMOD | M::LALTMOD | M::LSHIFTMOD, true), 11);
        assert_eq!(modifiers(M::LCTRLMOD, false), 4);
        assert_eq!(modifiers(M::LGUIMOD, false), 1);
        assert_eq!([224, 227, 228, 231].map(|k| mapped_key(k, true)), [227, 224, 228, 228]);
        assert_eq!([224, 227, 228, 231].map(|k| mapped_key(k, false)), [224, 227, 228, 231]);
        // Ctrl+C as text: the left Ctrl sends Command+C.
        let mut i = Input::new();
        i.swap = true;
        let c = Some(KeyDown {
            timestamp: 0,
            window_id: 1,
            which: 0,
            raw: 0,
            keycode: Some(sdl3::keyboard::Keycode::C),
            scancode: Some(sdl3::keyboard::Scancode::C),
            keymod: M::LCTRLMOD,
            repeat: false,
        });
        assert_eq!(i.actions(c, 0.).iter().map(|a| (a.kind, a.modifiers)).collect::<Vec<_>>(), [(4, 1)]);
    }

    #[test]
    fn fractional_wheel_has_one_begin_and_end() {
        use sdl3::mouse::MouseWheelDirection;
        let mut i = Input::new();
        let mut out = vec![];
        for j in 0..10 {
            out.extend(i.actions(
                Some(MouseWheel {
                    timestamp: 0,
                    window_id: 0,
                    which: 0,
                    x: 0.01,
                    y: -0.02,
                    direction: MouseWheelDirection::Normal,
                    mouse_x: 0.,
                    mouse_y: 0.,
                    integer_x: 0,
                    integer_y: 0,
                }),
                j as f64 / 100.,
            ));
        }
        out.extend(i.actions(None, 0.2));
        assert_eq!(
            out.iter().filter(|a| a.phase != 2).map(|a| a.phase).collect::<Vec<_>>(),
            [1, 4]
        );
        // Right and down: both negative.
        assert_eq!(out.iter().map(|a| a.x).sum::<i32>(), -4);
        assert_eq!(out.iter().map(|a| a.y).sum::<i32>(), -8);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn virtual_controller_and_rumble() {
        use sdl3::sys::{gamepad::SDL_GetGamepadJoystick, joystick::*};
        use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
        static POWER: AtomicU16 = AtomicU16::new(0);
        unsafe extern "C" fn pulse(_: *mut std::ffi::c_void, low: u16, high: u16) -> bool {
            POWER.store(low.min(high), Relaxed);
            true
        }
        let sdl = sdl3::init().unwrap();
        let mut pads = Pads::new(sdl.gamepad().unwrap());
        let desc = SDL_VirtualJoystickDesc {
            r#type: SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16,
            naxes: 6,
            nbuttons: 15,
            Rumble: Some(pulse),
            ..SDL_VirtualJoystickDesc::new()
        };
        let id = unsafe { SDL_AttachVirtualJoystick(&desc) };
        assert_ne!(id.0, 0);
        pads.add(id.into());
        unsafe {
            let joy = SDL_GetGamepadJoystick(pads.1[0].as_ref().unwrap().raw());
            assert!(SDL_SetJoystickVirtualButton(joy, 0, true));
            assert!(SDL_SetJoystickVirtualAxis(joy, 1, i16::MIN));
            assert!(SDL_SetJoystickVirtualAxis(joy, 5, i16::MAX));
            SDL_UpdateJoysticks();
        }
        let p = pads.sample(0).unwrap();
        assert_eq!((p.caps, p.buttons, p.ly, p.rt), (7, 1, i16::MAX, 255));
        assert_eq!(pads.pressed(), (PAD_A, PAD_A));
        assert_eq!(pads.pressed(), (0, PAD_A), "holding A is not a second press");
        pads.7 = true;
        pads.rumble(0, 128, 60);
        assert_eq!(POWER.load(Relaxed), 0);
        pads.7 = false;
        pads.rumble(0, 128, 60);
        assert_eq!(POWER.load(Relaxed), 32896);
        // What the Deck's trackpads take is the first controller's, not another player's.
        let second = unsafe { SDL_AttachVirtualJoystick(&desc) };
        pads.add(second.into());
        unsafe {
            let joy = SDL_GetGamepadJoystick(pads.1[1].as_ref().unwrap().raw());
            assert!(SDL_SetJoystickVirtualButton(joy, 0, true));
            assert!(SDL_SetJoystickVirtualAxis(joy, 2, i16::MAX));
            assert!(SDL_SetJoystickVirtualAxis(joy, 5, i16::MAX));
            SDL_UpdateJoysticks();
        }
        (pads.4, pads.5, pads.6) = ([true; 3], PAD_A | PAD_STICK, (5000, 0, true));
        let p = pads.sample(0).unwrap();
        assert_eq!((p.buttons, p.ly, p.rx, p.rt), (PAD_RIGHT_STICK, 0, 5000, 0));
        let p = pads.sample(1).unwrap();
        assert_eq!((p.buttons, p.rx, p.rt), (PAD_A, i16::MAX, 255));
        (pads.4, pads.5) = ([false; 3], 0);
        assert!(unsafe { SDL_DetachVirtualJoystick(second) && SDL_DetachVirtualJoystick(id) });
        pads.prune();
        assert!(pads.sample(0).is_none());
        dual_sense(&mut pads);
    }

    /// Sony's numbers make SDL treat a virtual controller as a DualSense.
    #[cfg(target_os = "linux")]
    fn dual_sense(pads: &mut Pads) {
        use sdl3::sys::{gamepad::SDL_GetGamepadJoystick, joystick::*, sensor::*};
        use std::{ffi::c_void, sync::Mutex};
        static SENT: Mutex<Vec<u8>> = Mutex::new(Vec::new());
        unsafe extern "C" fn led(_: *mut c_void, r: u8, g: u8, b: u8) -> bool {
            *SENT.lock().unwrap() = vec![r, g, b];
            true
        }
        unsafe extern "C" fn effect(_: *mut c_void, data: *const c_void, size: i32) -> bool {
            *SENT.lock().unwrap() =
                unsafe { std::slice::from_raw_parts(data.cast(), size as usize) }.to_vec();
            true
        }
        let sensors = [SDL_SENSOR_ACCEL, SDL_SENSOR_GYRO]
            .map(|r#type| SDL_VirtualJoystickSensorDesc { r#type, rate: 250. });
        let desc = SDL_VirtualJoystickDesc {
            r#type: SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16,
            vendor_id: 0x054c,
            product_id: 0x0ce6,
            naxes: 6,
            nbuttons: 21,
            nsensors: 2,
            sensors: sensors.as_ptr(),
            SetLED: Some(led),
            SendEffect: Some(effect),
            ..SDL_VirtualJoystickDesc::new()
        };
        let id = unsafe { SDL_AttachVirtualJoystick(&desc) };
        pads.add(id.into());
        unsafe {
            let joy = SDL_GetGamepadJoystick(pads.1[0].as_ref().unwrap().raw());
            // One g up, and a quarter of the gyro's range around y.
            let (accel, gyro) = ([0f32, 9.80665, 0.], [0f32, 500f32.to_radians(), 0.]);
            for (kind, v) in [(SDL_SENSOR_ACCEL, accel), (SDL_SENSOR_GYRO, gyro)] {
                assert!(SDL_SendJoystickVirtualSensorData(joy, kind, 1, v.as_ptr(), 3));
            }
            for button in [16, 20] {
                assert!(SDL_SetJoystickVirtualButton(joy, button, true));
            }
            SDL_UpdateJoysticks();
        }
        let p = pads.sample(0).unwrap();
        assert_eq!((p.kind, p.accel, p.gyro[1] / 8), (2, [0, 8192, 0], 1024));
        assert_eq!(p.buttons, 1 << 18 | 1 << 20, "right paddle 1 and the touchpad's click");
        pads.7 = true;
        for (kind, length) in [(1, 5), (3, 3), (5, 22)] {
            pads.feel(0, Feel { index: 0, kind, length, data: [1; 24] });
        }
        assert!(SENT.lock().unwrap().is_empty());
        pads.7 = false;
        let mut feel = |kind, bytes: &[u8]| {
            let mut data = [0; 24];
            data[..bytes.len()].copy_from_slice(bytes);
            pads.feel(0, Feel { index: 0, kind, length: bytes.len() as u8, data });
            SENT.lock().unwrap().clone()
        };
        assert_eq!(feel(3, &[1, 2, 3]), [1, 2, 3]);
        let both: Vec<u8> = (1..=22).collect();
        let report = feel(5, &both);
        assert_eq!((report[0], report[10], report[21]), (12, 12, 1), "right trigger, then left");
        assert!(unsafe { SDL_DetachVirtualJoystick(id) });
        pads.prune();
    }
}
