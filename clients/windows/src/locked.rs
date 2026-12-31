//! A Mac or Linux login screen or a Windows PC's locked screens, over a connection
//! of their own (core/live/src/locked.rs).
use super::{
    hud,
    ui::{ABYSS, FLOW, Font, HAZE, MIST, Painter, SURFACE, State, alpha},
};
use anyhow::{Context, Result, ensure};
use laminar_live::locked::{self as core, LockedEnd as End, LockedWhat as What};
use sdl3::{
    event::Event,
    gamepad::Button as B,
    keyboard::{Keycode as Key, Mod},
    mouse::MouseButton,
    pixels::{Color, PixelFormat},
    render::{FRect, Texture, TextureCreator, WindowCanvas},
    video::WindowContext,
};
use std::{
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, SyncSender, channel, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    Greeter,
    Windows,
    Other,
}
impl System {
    pub fn of(mac: bool, windows: bool) -> Self {
        if mac { Self::Greeter } else if windows { Self::Windows } else { Self::Other }
    }
    pub fn with_login(self, saved: &[u8]) -> Self {
        if self == Self::Other && core::greeter_only(saved) { Self::Greeter } else { self }
    }
    pub fn sign_in(self) -> bool {
        matches!(self, Self::Greeter | Self::Windows)
    }
    // Mac and Linux lock screens stay with the ordinary host.
    pub fn in_session(self) -> bool {
        self == Self::Windows
    }
}

/// Kinds of screen (`kind` of LockedWhat::Begin).
pub const PROMPT: i32 = 1;
/// F15: it does nothing in a program, should the PC have been unlocked just now.
pub const NO_KEY: u16 = 106;
const LOCK: i32 = 2;
const SIGN_IN: i32 = 3;
const KEYBOARD: i32 = 4;

/// An address without its port, as this connection has its own.
fn bare(address: &str) -> &str {
    if let Some(inner) = address.strip_prefix('[') {
        return inner.split(']').next().unwrap_or(inner);
    }
    match address.split_once(':') {
        Some((host, port)) if !port.contains(':') => host,
        _ => address,
    }
}

enum Access {
    Paired(core::LoginCredential),
    Changed,
    Off,
}
impl Access {
    fn mac(saved: &[u8]) -> Self {
        match core::mac_login(saved) {
            Ok(Some(pc)) => Self::Paired(pc),
            Ok(None) => Self::Off,
            Err(_) => Self::Changed,
        }
    }
    fn load(address: &str, system: System, pairing: Option<&[u8]>, prompt: bool) -> Self {
        if system.sign_in() {
            let Ok(list) = super::computers_path().and_then(|path| super::load(&path)) else { return Self::Off };
            let Some(c) = list.iter().find(|c| c.address == address) else { return Self::Off };
            if pairing.is_some_and(|saved| saved != c.saved) { return Self::Off }
            if prompt {
                return match core::prompts(&c.saved) {
                    Ok(Some(Some(key))) => Self::Paired(key),
                    Err(_) => Self::Changed,
                    _ => Self::Off,
                };
            }
            return Self::mac(&c.saved);
        }
        Self::Off
    }
}

pub fn changed(name: &str) -> String {
    tr!("{name} looks like a different computer. Remove it here and pair again.", name = name)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Offer { Unlock, SignIn, Changed }

/// A login window can answer before the ordinary host starts.
pub struct Look {
    link: Arc<core::Locked>,
    again: SyncSender<()>,
    found: Receiver<Offer>,
    offer: Option<Offer>,
}
impl Look {
    fn start(address: &str, system: System, saved: &[u8], prompt: bool) -> Option<Self> {
        if !system.sign_in() {
            return None;
        }
        let (link, address) = (Arc::new(core::Locked::default()), address.to_owned());
        let saved = saved.to_vec();
        let (again, turns) = sync_channel(0);
        let (tell, found) = channel();
        let mine = link.clone();
        thread::spawn(move || {
            // A cancelled socket can still be opening when another try starts.
            static LOOKING: Mutex<()> = Mutex::new(());
            let load = || Access::load(&address, system, Some(&saved), prompt);
            while Arc::strong_count(&mine) > 1 {
                let looking = LOOKING.lock().unwrap();
                let offer = match load() {
                    Access::Off => return,
                    Access::Changed => Some(Offer::Changed),
                    Access::Paired(pc) => {
                        (mine.answers(&pc, bare(&address)) && matches!(load(), Access::Paired(now) if now == pc))
                            .then_some(if system == System::Greeter { Offer::SignIn } else { Offer::Unlock })
                    }
                };
                drop(looking);
                if let Some(offer) = offer {
                    let _ = tell.send(offer);
                    return;
                }
                if turns.recv().is_err() { return }
            }
        });
        Some(Look { link, again, found, offer: None })
    }
    /// Once per redial. A look still going takes no new turn and never holds up a dial.
    pub fn turn(look: &mut Option<Self>, host: &super::Computer, system: System, cause: &str, signed: bool) {
        // The login window can still answer while the desktop starts.
        // A PC's host that is back in a moment runs in someone's session, and its door answers
        // all the time: that doesn't mean nobody is signed in.
        let back = system == System::Windows && cause == laminar_live::RESTARTING;
        if hud::ended(cause) || hud::busy(cause) || back || signed {
            *look = None;
        } else if let Some(l) = look {
            if l.poll().is_none() {
                let _ = l.again.try_send(());
            }
        } else {
            *look = Self::start(&host.address, system, &host.saved, cause == laminar_live::ASKING);
        }
    }
    fn poll(&mut self) -> Option<Offer> {
        self.offer = self.offer.or_else(|| self.found.try_recv().ok());
        self.offer
    }
    /// While it reconnects, only the greeter's: a PC's door answers all the time, so it says
    /// nothing about a connection that broke off for a moment.
    pub fn shown(&mut self, reconnecting: bool) -> Option<Offer> {
        if reconnecting {
            self.offer.filter(|o| *o == Offer::SignIn)
        } else {
            self.poll()
        }
    }
}
impl Drop for Look {
    fn drop(&mut self) {
        core::live_locked_stop(&self.link);
    }
}

enum Heard {
    Begin { kind: i32, size: (u32, u32), layout: String },
    Picture(u32, Vec<u8>),
    Ready,
    Gone,
    Nothing(i32),
    Over(End),
}
/// The parts of a picture, put together as they come (RGB).
struct Whole {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}
impl Whole {
    fn put(&mut self, x: usize, y: usize, jpeg: &[u8]) {
        let mut decoder = jpeg_decoder::Decoder::new(jpeg);
        let (Ok(part), Some(info)) = (decoder.decode(), decoder.info()) else { return };
        let (w, h) = (info.width as usize, info.height as usize);
        // The core has checked that it fits; a wrong one must not end us.
        if info.pixel_format != jpeg_decoder::PixelFormat::RGB24 || x + w > self.w || y + h > self.h || part.len() < w * h * 3 {
            return;
        }
        for row in 0..h {
            let to = ((y + row) * self.w + x) * 3;
            self.rgb[to..to + w * 3].copy_from_slice(&part[row * w * 3..][..w * 3]);
        }
    }
}
fn run(link: &core::Locked, address: &str, pc: &str, tell: &Sender<Heard>) -> End {
    let mut whole = Whole { w: 0, h: 0, rgb: vec![] };
    link.open(pc, bare(address), &mut |show, _| {
        match show.what {
            What::Begin => {
                let (w, h) = (show.width as usize, show.height as usize);
                whole = Whole { w, h, rgb: vec![0; w * h * 3] };
                let _ = tell.send(Heard::Begin { kind: show.kind, size: (w as u32, h as u32), layout: String::from_utf8_lossy(show.bytes()).into_owned() });
            }
            What::Part => {
                whole.put(show.x as usize, show.y as usize, show.bytes());
                if show.last != 0 {
                    let _ = tell.send(Heard::Picture(show.picture, whole.rgb.clone()));
                }
            }
            What::Ready => drop(tell.send(Heard::Ready)),
            What::Gone => drop(tell.send(Heard::Gone)),
            What::Nothing => drop(tell.send(Heard::Nothing(show.kind))),
            _ => {}
        }
        0
    })
}

/// What was typed. Overwritten when it goes.
#[derive(Default)]
struct Secret(String);
impl Secret {
    fn wipe(&mut self) {
        // SAFETY: zeroes are UTF-8.
        unsafe { self.0.as_bytes_mut() }.iter_mut().for_each(|b| unsafe { std::ptr::write_volatile(b, 0) });
        self.0.clear();
    }
    fn add(&mut self, text: &str) {
        if self.0.len() + text.len() <= 400 {
            // Never moved, so that no copy stays behind.
            self.0.reserve_exact(400 - self.0.len());
            self.0.extend(text.chars().filter(|c| !c.is_control()));
        }
    }
}
impl Drop for Secret {
    fn drop(&mut self) {
        self.wipe();
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Close,
    Mark,
    Field,
    Key(usize),
    Send,
    Open,
    Take,
    Dismiss,
}

// The Deck's row and the physical keys send the same live_locked_key numbers.
const KEYS: [(Key, u8); 9] = [
    (Key::Escape, 4), (Key::Tab, 2), (Key::Left, 7), (Key::Up, 9), (Key::Down, 10),
    (Key::Right, 8), (Key::Backspace, 5), (Key::Delete, 6), (Key::Return, 1),
];

fn pad(focus: &mut Hit, button: B, kind: i32, ready: bool) -> Option<Hit> {
    use Hit::*;
    if button == B::East { return Some(Close) }
    if !ready || kind <= PROMPT { return None }
    let last = KEYS.len() - 1;
    *focus = match (button, *focus) {
        (B::South, hit) => return Some(hit),
        (B::Start, _) => return Some(Send),
        (B::DPadLeft, Key(i)) => Key(i.saturating_sub(1)),
        (B::DPadRight, Key(i)) => Key((i + 1).min(last)),
        (B::DPadLeft, Send) => Field,
        (B::DPadRight, Field) => Send,
        (B::DPadUp, Field) if kind == KEYBOARD => Key(0),
        (B::DPadUp, Send) | (B::DPadDown, Close) if kind == KEYBOARD => Key(last),
        (B::DPadUp, _) => Close,
        (B::DPadDown, Key(i)) if i == last => Send,
        (B::DPadDown, Key(_) | Close) => Field,
        _ => *focus,
    };
    None
}

/// When a page with a password closed, or the last key after that. Not in the
/// page, as the session that follows a sign-in has another one.
static CLOSED: Mutex<Option<Instant>> = Mutex::new(None);
/// Whether a key pressed now is the rest of a password: until the fingers have
/// stopped for a second.
fn rest(now: Instant) -> bool {
    let mut closed = CLOSED.lock().unwrap();
    let rest = closed.is_some_and(|last| now.saturating_duration_since(last) < Duration::from_secs(1));
    *closed = rest.then_some(now);
    rest
}

#[derive(Default)]
struct PicturePress {
    left: bool,
    right: bool,
    control: Option<Hit>,
}
impl PicturePress {
    fn down(&mut self, button: MouseButton, inside: bool) {
        match button {
            MouseButton::Left => self.left = inside,
            MouseButton::Right => self.right = inside,
            _ => {}
        }
    }
    fn up(&mut self, button: MouseButton) -> bool {
        match button {
            MouseButton::Left => std::mem::take(&mut self.left),
            MouseButton::Right => std::mem::take(&mut self.right),
            _ => false,
        }
    }
}

#[test]
fn a_picture_press_belongs_to_one_button_and_screen() {
    let mut press = PicturePress::default();
    for button in [MouseButton::Left, MouseButton::Right] {
        press.down(button, false);
        assert!(!press.up(button));
        press.down(button, true);
        press = PicturePress::default();
        assert!(!press.up(button));
        press.down(button, true);
        assert!(!press.up(if button == MouseButton::Left { MouseButton::Right } else { MouseButton::Left }));
        assert!(press.up(button));
        assert!(!press.up(button));
    }
}

/// A wait can offer a prompt, but only two reports from one session can end it.
#[derive(Default)]
struct Prompt {
    reported: bool,
    refused: bool,
}
impl Prompt {
    fn report(&mut self, screen: Option<u32>) -> bool {
        let was = std::mem::replace(&mut self.reported, screen == Some(2));
        if was && matches!(screen, Some(0 | 1)) { self.refused = false; }
        was && screen == Some(0)
    }
    fn pairing_changed(&mut self) {
        self.refused = false;
    }
}

#[test]
fn a_prompt_belongs_to_its_own_connection() {
    let mut p = Prompt::default();
    for report in [Some(2), None, None, Some(0), Some(2), Some(2)] {
        assert!(!p.report(report));
    }
    assert!(p.report(Some(0)));
    p.refused = true;
    for report in [None, Some(0), Some(2), None, Some(2)] {
        assert!(!p.report(report));
        assert!(p.refused);
    }
    assert!(p.report(Some(0)));
    assert!(!p.refused);
    p.refused = true;
    p.pairing_changed();
    assert!(!p.refused);
}

/// The connection to one PC's locked screens, and its page.
pub struct Locked<'a> {
    creator: &'a TextureCreator<WindowContext>,
    address: String,
    pub name: String,
    system: System,
    allowed: bool,
    prompting: bool,
    prompt: Prompt,
    /// Since when the session says that the desktop is there. A new one begins without knowing.
    desktop: Option<Instant>,
    paired: bool,
    link: Option<(Arc<core::Locked>, Receiver<Heard>)>,
    /// Its page covers the picture.
    pub open: bool,
    seated: bool,
    kind: i32,
    /// The last screen was a prompt.
    asked: bool,
    size: (u32, u32),
    picture: Option<(u32, Texture<'a>)>,
    /// Drawn, but not on the screen yet.
    drawn: Option<u32>,
    seen: bool,
    ready: bool,
    buttons: PicturePress,
    again: bool,
    cleared: bool,
    says: String,
    layout: String,
    password: Secret,
    hidden: bool,
    admin_since: Option<f64>,
    admin: bool,
    pub desk: bool,
    missing: bool,
    // A prompt and administrator windows share a connection. Sign-in never does.
    controlling: bool,
    window: Option<Option<String>>,
    /// What the host says: 0, 1 locked, 2 a permission prompt.
    is: u32,
    hits: Vec<(Hit, FRect)>,
    focus: Hit,
    shown: FRect,
    prompt_top: f32,
    #[cfg(windows)]
    actions: Option<super::windows::PromptActions>,
    wheel: f32,
    /// While it waits for the first picture, the mark moves.
    moved: Instant,
    /// Windows shows the desktop again, or the person has signed in.
    pub done: bool,
    /// When a key was pressed there last, see `clock`.
    pressed: Option<Instant>,
    /// The lock screen went and the PC is still locked: its clock is back.
    back: bool,
    /// When the PC let us in, for `poll`.
    since: Instant,
}
impl<'a> Locked<'a> {
    pub fn new(creator: &'a TextureCreator<WindowContext>, address: &str, name: &str, system: System) -> Self {
        // Connecting takes a while, and the fingers may not have stopped since.
        if let Some(last) = CLOSED.lock().unwrap().as_mut().filter(|last| last.elapsed() < Duration::from_secs(60)) {
            *last = Instant::now();
        }
        Locked {
            creator,
            address: address.into(),
            name: name.into(),
            system,
            paired: system.in_session() && matches!(Access::load(address, system, None, false), Access::Paired(_)),
            allowed: system.in_session() && matches!(Access::load(address, system, None, true), Access::Paired(_)),
            prompting: false,
            prompt: Prompt::default(),
            desktop: None,
            link: None,
            open: false,
            seated: false,
            kind: 0,
            asked: false,
            size: (0, 0),
            picture: None,
            drawn: None,
            seen: false,
            ready: false,
            buttons: PicturePress::default(),
            again: false,
            cleared: false,
            says: String::new(),
            layout: String::new(),
            password: Secret::default(),
            hidden: false,
            admin_since: None,
            admin: false,
            desk: false,
            missing: false,
            controlling: false,
            window: None,
            is: 0,
            hits: vec![],
            focus: Hit::Field,
            prompt_top: 0.,
            #[cfg(windows)]
            actions: None,
            shown: FRect::new(0., 0., 0., 0.),
            wheel: 0.,
            moved: Instant::now(),
            done: false,
            pressed: None,
            back: false,
            since: Instant::now(),
        }
    }
    /// Whether to press a key there now. After locking, Windows first shows its
    /// clock, on the ordinary desktop, where the service sees nothing. A key takes
    /// it away, and then the password is there.
    pub fn clock(&mut self) -> bool {
        let due = self.pressed.is_none_or(|at| at.elapsed() > Duration::from_secs(3));
        let press = due && self.open && self.seated && self.kind == 0 && self.is == 1;
        if press {
            self.pressed = Some(Instant::now());
        }
        press
    }
    pub fn refused(&self) -> bool { self.prompt.refused }
    /// A page carried over from the stream already reached the PC. There
    /// was no need for a separate look while it was open.
    pub fn offered(&self) -> bool { self.prompting && self.allowed && !self.refused() }
    pub fn answering(&self) -> bool { self.open && (self.prompting || self.kind == PROMPT) }
    /// The creator lives for the whole dial loop. Only an open prompt keeps its link and textures.
    pub fn handover(&mut self, name: &str, system: System) {
        self.prompt.report(None);
        self.desktop = None;
        self.leave_windows();
        if self.answering() { return }
        let mut next = Self::new(self.creator, &self.address, name, system);
        next.desk = self.desk;
        if self.refused() {
            next.prompt.refused = true;
            next.says = std::mem::take(&mut self.says);
        }
        *self = next;
    }
    /// A prompt can precede the session's first picture. Only that session takes over its connection.
    pub fn first_picture(&mut self, name: &str, system: System, here: bool) {
        if !(here && self.controlling && self.allowed) { return self.handover(name, system); }
        self.prompt.report(None);
        self.desktop = None;
        self.paired = matches!(Access::load(&self.address, self.system, None, false), Access::Paired(_));
    }
    /// An open prompt can be answered without control of the desktop, but its
    /// connection no longer waits for a window.
    pub fn leave_windows(&mut self) {
        if !self.controlling { return }
        if self.answering() { self.controlling = false; } else { self.stop(); }
    }
    pub fn verified(&mut self) {
        if self.refused() { self.says.clear(); }
        self.prompt.pairing_changed();
        self.paired = matches!(Access::load(&self.address, self.system, None, false), Access::Paired(_));
        self.allowed = matches!(Access::load(&self.address, self.system, None, true), Access::Paired(_));
    }

    pub fn show(&mut self) {
        self.start(false);
    }
    fn start(&mut self, take: bool) {
        let prompt = take || self.is == 2;
        if prompt && self.refused() { return }
        self.prompting = prompt;
        let access = Access::load(&self.address, self.system, None, prompt);
        if self.link.is_some() && (!matches!(access, Access::Paired(_)) || self.controlling != (prompt && self.desk)) {
            self.stop();
        }
        if !self.open {
            self.asked = self.kind == PROMPT;
        }
        (self.open, self.done, self.since) = (!take, false, Instant::now());
        self.says.clear();
        if let Some((link, _)) = &self.link {
            if take { core::live_locked_tap(link); }
            return;
        }
        if matches!(access, Access::Changed) {
            self.shut();
            self.says = changed(&self.name);
            return;
        }
        self.controlling = prompt && self.desk;
        self.seated = false;
        let (link, address) = (Arc::new(core::Locked::default()), self.address.clone());
        if take { core::live_locked_tap(&link); }
        let (tell, heard) = channel();
        let mine = link.clone();
        thread::spawn(move || {
            let end = match access {
                Access::Paired(pc) => run(&mine, &address, &pc, &tell),
                _ => End::Refused,
            };
            let _ = tell.send(Heard::Over(end));
        });
        self.link = Some((link, heard));
    }
    fn shut(&mut self) {
        self.hits.clear();
        #[cfg(windows)]
        {
            self.actions = None;
        }
        // Only the sign-in page has a local password field.
        if std::mem::take(&mut self.open) && !self.asked {
            *CLOSED.lock().unwrap() = Some(Instant::now());
        }
    }
    /// The page closed in the middle of a password: this key isn't for the session.
    pub fn keeps(&self, e: &Event) -> bool {
        !self.open && matches!(e, Event::KeyDown { .. } | Event::TextInput { .. }) && rest(Instant::now())
    }
    pub fn stop(&mut self) {
        if let Some((link, _)) = self.link.take() {
            core::live_locked_stop(&link);
        }
        self.shut();
        self.clear();
        self.seated = false;
        self.controlling = false;
    }
    fn clear(&mut self) {
        self.hits.clear();
        self.buttons = PicturePress::default();
        (self.kind, self.picture, self.drawn) = (0, None, None);
        (self.seen, self.ready, self.again, self.cleared, self.back) = (false, false, false, false, false);
        self.password.wipe();
    }
    fn act(&self, what: impl FnOnce(&core::Locked) -> i32) -> i32 {
        self.link.as_ref().map_or(0, |(link, _)| what(link))
    }

    /// The page goes, as Windows shows its desktop.
    fn leave(&mut self) {
        self.stop();
        self.done = true;
    }
    /// Takes in what came since the last time: whether to draw again.
    /// `session`: what the open session says of the PC, 0 its desktop, 1 locked,
    /// 2 it asks for permission. None without a session.
    pub fn poll(&mut self, session: Option<u32>) -> bool {
        self.poll_screen(session, false)
    }
    /// A refusal of a dial isn't a session report.
    pub fn poll_prompt(&mut self) -> bool {
        self.poll_screen(None, true)
    }
    fn poll_screen(&mut self, session: Option<u32>, prompt: bool) -> bool {
        let is = session.unwrap_or(if prompt { 2 } else { 0 });
        let mut fresh = self.open && self.picture.is_none() && self.moved.elapsed() > Duration::from_millis(33);
        if fresh {
            self.moved = Instant::now();
        }
        // Updating the keeper can close the prompt link before Gone arrives.
        let refused = self.refused();
        if self.prompt.report(session) && self.answering() && !self.controlling { self.leave(); }
        if refused && !self.refused() { self.says.clear(); }
        self.desktop = (session == Some(0)).then(|| self.desktop.unwrap_or_else(Instant::now));
        let desktop = self.desktop.is_some_and(|t| t.elapsed() > Duration::from_secs(1));
        // The prompt went before this session began.
        if desktop && self.refused() {
            self.prompt.refused = false;
            self.says.clear();
            fresh = true;
        }
        if self.is != is {
            if self.controlling && is == 1 || !self.controlling && is != 0 && self.open && !self.answering() { self.stop(); }
            (self.is, self.hidden, fresh) = (is, false, true);
            if is == 0 && !self.answering() && !self.refused() {
                self.says.clear();
            }
        }
        while let Some(Ok(heard)) = self.link.as_ref().map(|(_, heard)| heard.try_recv()) {
            fresh = true;
            match heard {
                Heard::Ready => (self.seated, self.since) = (true, Instant::now()),
                Heard::Begin { kind, size, layout } => {
                    if self.controlling && kind == PROMPT { self.open = true; }
                    self.layout = layout;
                    // What was typed for the screen before could go to another one.
                    // The lock screen is the same one after its clock.
                    if !self.back || kind != LOCK {
                        self.password.wipe();
                    }
                    (self.back, self.asked) = (false, kind == PROMPT);
                    #[cfg(windows)]
                    {
                        self.actions = None;
                    }
                    self.says.clear();
                    self.buttons = PicturePress::default();
                    self.wheel = 0.;
                    self.hits.clear();
                    self.focus = Hit::Field;
                    self.again = self.seen && kind == PROMPT;
                    (self.kind, self.size, self.picture, self.drawn, self.ready) = (kind, size, None, None, false);
                }
                Heard::Picture(number, rgb) => {
                    let (w, h) = self.size;
                    let mut texture = self.creator.create_texture_static(PixelFormat::RGB24, w, h);
                    if let Ok(t) = &mut texture
                        && t.update(None, &rgb, w as usize * 3).is_ok()
                    {
                        if self.kind == PROMPT {
                            self.prompt_top = prompt_top(&rgb, w, h);
                        }
                        self.picture = texture.ok().map(|t| (number, t));
                    }
                }
                // Windows goes back to its clock when nobody types for half a minute.
                Heard::Gone if self.open && self.is == 1 && self.kind == LOCK => {
                    let typed = std::mem::take(&mut self.password.0);
                    self.clear();
                    (self.password.0, self.back) = (typed, true);
                }
                Heard::Gone if self.controlling => {
                    self.shut();
                    self.clear();
                    self.says.clear();
                }
                Heard::Gone => self.leave(),
                Heard::Nothing(_) if self.controlling && !self.open => {}
                Heard::Nothing(3) => {
                    self.password.wipe();
                    self.shut();
                    self.back = false;
                    self.says = format!("{}\n{}", tr!("{name} can’t show this screen", name = self.name), tr!("Someone needs to respond at {name}.", name = self.name));
                }
                Heard::Nothing(4) => self.says = tr!("This keyboard can’t type that text.").into(),
                Heard::Nothing(5) => self.says = tr!("Caps Lock is on.").into(),
                Heard::Nothing(2) => self.says = tr!("{name} didn’t accept that", name = self.name),
                Heard::Nothing(1) if self.kind == PROMPT => self.says = tr!("Nothing was pressed").into(),
                Heard::Nothing(_) => {}
                Heard::Over(end) => self.over(end),
            }
        }
        // With the desktop back there is nothing to wait for. Nor when nobody has a
        // session, and there is no screen to sign in on either.
        if self.open && self.seated && self.kind == 0
            && session.map_or(self.since.elapsed() > Duration::from_secs(6), |is| is == 0
                // A prompt can still be on its way to its page.
                && (!self.prompting || self.desktop.is_some_and(|t| t.elapsed() > Duration::from_secs(6)))) {
            self.leave();
            fresh = true;
        }
        if self.kind != 0 && !self.ready && self.seen && self.act(|l| core::live_locked_ready(l)) == 1 {
            (self.ready, fresh) = (true, true);
            // The clock lies over the password. A click beside everything takes it away.
            if self.system == System::Windows && self.kind != PROMPT && !self.cleared {
                self.cleared = true;
                let (x, y) = (self.size.0 / 5, self.size.1 * 2 / 5);
                self.act(|l| core::live_locked_click(l, x as u16, y as u16, 0, 0));
            }
        }
        #[cfg(windows)]
        if self.open
            && self.kind == PROMPT
            && self.ready
            && let Some(yes) = self.actions.as_ref().and_then(|a| a.take())
        {
            self.says.clear();
            self.act(|l| core::live_locked_answer(l, yes.into()));
            fresh = true;
        }
        fresh
    }
    fn over(&mut self, end: End) {
        let (shown, signing_in, name) = (self.open, matches!(self.kind, SIGN_IN | KEYBOARD), self.name.clone());
        // The notice then says how to allow this device again.
        if self.controlling && !shown && matches!(end, End::Refused) { self.allowed = false; }
        self.link = None;
        self.controlling = false;
        self.shut();
        self.clear();
        self.seated = false;
        if !shown {
            return;
        }
        self.says = match end {
            End::Unreachable => format!("{}\n{}", tr!("Can’t reach {name}", name = name), tr!("It may be off or on another network.")),
            End::Refused if self.prompting => {
                self.prompt.refused = true;
                format!("{}\n{}", tr!("This PC is no longer allowed"),
                    tr!("On {name}, choose “Allow administrator access” under Paired devices.", name = name))
            }
            End::Refused => format!("{}\n{}", tr!("This PC is no longer allowed"),
                tr!("Turn on “Sign in remotely” on {name}, then connect once.", name = name)),
            End::Busy => tr!("Another device is using this screen").into(),
            // The login window can disappear with its connection.
            End::Lost if signing_in => {
                self.done = true;
                return;
            }
            End::Lost => tr!("Lost connection to {name}", name = name).into(),
            _ => return,
        };
    }

    fn send(&mut self) {
        if !self.ready || self.password.0.is_empty() {
            return;
        }
        self.says.clear();
        let mut text = std::mem::take(&mut self.password.0).into_bytes();
        text.push(0);
        // SAFETY: it ends in a zero, and no control character is ever added to it.
        let sent = self.act(|l| unsafe { core::live_locked_type(l, text.as_ptr().cast(), 1) });
        text.iter_mut().for_each(|b| unsafe { std::ptr::write_volatile(b, 0) });
        if sent < 0 {
            self.says = tr!("Can’t type this password remotely").into();
        }
    }
    fn press(&mut self, hit: Hit) {
        match hit {
            Hit::Close => self.stop(),
            Hit::Mark => {}
            Hit::Field => {
                if self.open && self.ready && self.kind > PROMPT { super::steam_keyboard(); }
            }
            Hit::Key(i) => {
                if self.open && self.ready && self.kind == KEYBOARD {
                    self.act(|l| core::live_locked_key(l, KEYS[i].1));
                }
            }
            Hit::Send => self.send(),
            Hit::Open => self.show(),
            Hit::Take => self.start(true),
            Hit::Dismiss if !self.says.is_empty() => self.says.clear(),
            Hit::Dismiss => self.hidden = true,
        }
    }
    /// The picture's own pixels under a point of the window.
    fn spot(&self, x: f32, y: f32) -> Option<(u16, u16)> {
        if self.kind == KEYBOARD { return None }
        let r = self.shown;
        (self.ready && self.picture.is_some() && x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h)
            .then(|| (((x - r.x) / r.w * self.size.0 as f32) as u16, ((y - r.y) / r.h * self.size.1 as f32) as u16))
    }
    pub fn background(e: &Event) -> bool {
        matches!(e, Event::AppDidEnterBackground { .. }
            | Event::Window { win_event: sdl3::event::WindowEvent::Hidden | sdl3::event::WindowEvent::Minimized, .. })
    }
    /// `k`: event units a point. True: it was for the page or the notice.
    pub fn event(&mut self, e: &Event, k: f32) -> bool {
        if Self::background(e) {
            self.leave_windows();
            return false;
        }
        let hit = |hits: &[(Hit, FRect)], x: f32, y: f32| {
            hits.iter().find(|(_, r)| super::cursor::inside(*r, (x, y))).map(|h| h.0)
        };
        if !self.open {
            // The press that is taken here never reaches the PC, nor does its end.
            let (x, y, up) = match *e {
                Event::MouseButtonDown { x, y, .. } => (x, y, false),
                Event::MouseButtonUp { x, y, .. } => (x, y, true),
                _ => return false,
            };
            let here = hit(&self.hits, x / k, y / k);
            if !up {
                self.buttons.control = here;
                return here.is_some();
            }
            let Some(began) = self.buttons.control.take() else { return false };
            if here == Some(began) { self.press(began); }
            return true;
        }
        match e {
            Event::GamepadButtonDown { button, .. } if super::deck() => {
                if let Some(hit) = pad(&mut self.focus, *button, self.kind, self.ready) {
                    self.press(hit);
                }
            }
            Event::MouseButtonDown { x, y, mouse_btn, .. } => {
                let (x, y) = (x / k, y / k);
                let control = hit(&self.hits, x, y);
                if *mouse_btn == MouseButton::Left { self.buttons.control = control; }
                self.buttons.down(*mouse_btn, self.ready && control.is_none() && self.spot(x, y).is_some());
            }
            Event::MouseButtonUp { x, y, mouse_btn, clicks, .. } => {
                let began = self.buttons.up(*mouse_btn);
                let control = if *mouse_btn == MouseButton::Left { self.buttons.control.take() } else { None };
                let (x, y) = (x / k, y / k);
                match (hit(&self.hits, x, y), self.spot(x, y)) {
                    (Some(hit), _) if control == Some(hit) => {
                        self.focus = hit;
                        self.press(hit);
                    }
                    (None, Some((x, y))) if began => {
                        let right = *mouse_btn == MouseButton::Right;
                        let sent = self.act(|l| core::live_locked_click(l, x, y, right.into(), (*clicks == 2).into()));
                        if sent == 1 && self.kind == PROMPT {
                            self.says.clear();
                        }
                    }
                    _ => {}
                }
            }
            Event::MouseWheel { y, mouse_x, mouse_y, .. } => {
                if !self.ready { return true }
                self.wheel += *y;
                let steps = self.wheel.trunc();
                self.wheel -= steps;
                if let (Some((x, y)), true) = (self.spot(mouse_x / k, mouse_y / k), steps != 0.) {
                    self.act(|l| core::live_locked_turn(l, x, y, steps as i8));
                }
            }
            Event::TextInput { text, .. } if self.kind > PROMPT => self.password.add(text),
            // The Deck also maps buttons to desktop keys. The page took the buttons.
            Event::KeyDown { which: super::input::PAD_KEYS, .. } if super::deck() => {}
            Event::KeyDown { keycode: Some(key), keymod, .. } => match key {
                _ if self.kind == KEYBOARD && self.ready && self.password.0.is_empty() && *key != Key::V => {
                    let key = if *key == Key::KpEnter { Key::Return } else { *key };
                    if let Some(i) = KEYS.iter().position(|&(k, _)| k == key) { self.press(Hit::Key(i)); }
                }
                Key::Escape => self.stop(),
                // No key answers a prompt: a Return meant for something else
                // must not say Yes.
                _ if self.kind <= PROMPT => {}
                Key::Return | Key::KpEnter => self.send(),
                Key::Backspace => drop(self.password.0.pop()),
                Key::V if keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD) => {
                    // From a password manager.
                    if let Ok(text) = sdl3::init().and_then(|s| s.video()).and_then(|v| v.clipboard().clipboard_text()) {
                        self.password.add(&text);
                    }
                }
                _ => {}
            },
            // SDL also gives a tap as a mouse press. Keep its raw gesture out of the stream.
            Event::FingerDown { .. } | Event::FingerMotion { .. } | Event::FingerUp { .. }
            | Event::KeyDown { .. } | Event::KeyUp { .. } | Event::TextInput { .. } | Event::MouseMotion { .. } => {}
            _ => return false,
        }
        true
    }

    pub fn over_notice(&self, p: (f32, f32)) -> bool {
        self.hits.iter().any(|(_, r)| super::cursor::inside(*r, p))
    }

    pub fn attach(&self, live: &mut laminar_live::Live) -> Result<()> {
        let link = self.link.as_ref().filter(|_| self.controlling).map(|(l, _)| l.as_ref());
        ensure!(core::live_locked_control(live, link) >= 0, "input failed");
        Ok(())
    }

    pub fn admin_front(&mut self, on: bool, now: f64, program: &mut Option<String>) -> bool {
        let window = self.link.as_ref().and_then(|(l, _)| l.window());
        // Ready can precede the first Begin. Give it the same second.
        let missing = self.controlling && self.seated && window.is_none()
            && self.since.elapsed() >= Duration::from_secs(1);
        let changed = self.window != window || self.missing != missing;
        if changed {
            self.missing = missing;
            *program = window.clone().flatten();
            self.window = window;
        }
        let show = if program.is_none() && (on || self.window.is_some()) {
            now - *self.admin_since.get_or_insert(now) >= 1.
        } else {
            self.admin_since = None;
            false
        };
        if self.admin == show && !changed { return false; }
        self.admin = show;
        if !self.open && self.is == 0 {
            self.hidden = false;
            self.hits.clear();
        }
        true
    }

    pub fn message(&mut self, c: &mut WindowCanvas, p: &mut Painter, room: (f32, f32)) -> Result<()> {
        if self.says.is_empty() {
            self.hits.clear();
            return Ok(());
        }
        self.notice(c, p, room, FRect::new(0., 0., 0., 0.))
    }
    /// The notice over the picture. `bar` is where the bar is, empty if closed.
    pub fn notice(&mut self, c: &mut WindowCanvas, p: &mut Painter, (w, h): (f32, f32), bar: FRect) -> Result<()> {
        self.hits.clear();
        let mut low = 16.;
        let (text, action) = if !self.says.is_empty() {
            (self.says.clone(), None)
        } else if self.is != 0 && !self.hidden {
            notice_words(&self.name, self.is, if self.is == 1 { self.paired } else { self.allowed && !self.refused() })
        } else if self.admin && !self.hidden {
            low = 64.; // the taskbar stays free
            admin_words(&self.name, self.desk && !self.missing, self.allowed)
        } else {
            return Ok(());
        };
        let (first, more) = text.split_once('\n').unwrap_or((&text, ""));
        let (f, small, strong) = (Font::Semi(14), Font::Ui(13), Font::Semi(14));
        let act = match action {
            Some(a) => p.measure(a, strong)?.0 + 30.,
            None => 0.,
        };
        let gap = if act > 0. { 14. } else { 0. };
        let room = (w - 94. - act - gap).max(80.);
        let title = hud::wrap(p, first, f, room, usize::MAX)?;
        let mut lines = Vec::new();
        for line in more.lines() { lines.extend(hud::wrap(p, line, small, room, usize::MAX)?); }
        let mut words = 0f32;
        for line in &title { words = words.max(p.measure(line, f)?.0); }
        for line in &lines { words = words.max(p.measure(line, small)?.0); }
        let tall = (18. + 21. * title.len() as f32 + 19. * lines.len() as f32).max(48.);
        let wide = 18. + words + gap + act + 6. + 28. + 10.;
        let mut r = FRect::new((w - wide) / 2., h - low - tall, wide, tall);
        // In a narrow window it moves up above the bar.
        if bar.w > 0. && r.x + r.w > bar.x - 8. && r.x < bar.x + bar.w && r.y + r.h > bar.y {
            r.y = bar.y - 10. - tall;
        }
        hud::bubble(c, p, r, 24., 1.)?;
        let mid = r.y + tall / 2.;
        let mut y = if tall == 48. { mid - p.measure(first, f)?.1 / 2. } else { r.y + 9. };
        for line in title {
            p.text(c, &line, r.x + 18., y, f, MIST)?;
            y += 21.;
        }
        for line in lines {
            p.text(c, &line, r.x + 18., y, small, HAZE)?;
            y += 19.;
        }
        if let Some(a) = action {
            let b = FRect::new(r.x + 18. + words + gap, mid - 16., act, 32.);
            p.rrect(c, b, 16., FLOW)?;
            let th = p.measure(a, strong)?.1;
            p.center_text(c, a, b.x + b.w / 2., mid - th / 2., strong, ABYSS)?;
            self.hits.push((if self.is == 0 { Hit::Take } else { Hit::Open }, b));
        }
        let x = FRect::new(r.x + r.w - 38., mid - 16., 28., 32.);
        p.icon(c, "xmark", x.x + 14., mid, 14., HAZE)?;
        self.hits.push((Hit::Dismiss, x));
        Ok(())
    }

    /// The prompt overlays the stream. Only sign-in needs a footer.
    pub fn draw(&mut self, c: &mut WindowCanvas, p: &mut Painter, (w, h): (f32, f32)) -> Result<()> {
        self.hits.clear();
        let asks = self.kind == PROMPT;
        c.set_draw_color(if asks { Color::RGB(0, 0, 0) } else { ABYSS });
        c.clear();
        const TOP: f32 = 60.;
        const FOOT: f32 = 68.;
        let deck = super::deck();
        let keys = deck && self.kind == KEYBOARD;
        let title = match self.kind {
            0 => tr!("Waiting for {name}…", name = self.name).into(),
            PROMPT => tr!("{name}’s real permission prompt", name = self.name),
            _ => tr!("{name}’s real sign-in screen", name = self.name),
        };
        let layout;
        let more = match (&*self.says, self.again && !self.ready) {
            (_, true) => tr!("Check the prompt again before you answer."),
            ("", _) if self.kind == KEYBOARD => {
                layout = tr!("Keyboard layout · {name}", name = self.layout);
                &*layout
            }
            (says, _) => says,
        };
        let (top, foot) = if asks {
            // Keep the picture still when the second line goes away.
            let (pw, ph) = self.size;
            (prompt_inset(w, h, pw as f32, ph as f32, self.prompt_top), 0.)
        } else {
            // Reserve the row while waiting so the picture stays still.
            (TOP, if keys { FOOT + 44. } else { FOOT })
        };
        let room = (w, (h - top - foot).max(1.));
        if let Some((number, texture)) = &self.picture {
            let (pw, ph) = (self.size.0 as f32, self.size.1 as f32);
            let fit = (room.0 / pw).min(room.1 / ph);
            let r = FRect::new((w - pw * fit) / 2., top + (room.1 - ph * fit) / 2., pw * fit, ph * fit);
            let k = p.k;
            c.copy(texture, None, FRect::new((r.x * k).round(), (r.y * k).round(), (r.w * k).round(), (r.h * k).round()))?;
            if asks && !self.ready {
                p.rrect(c, r, 0., Color::RGBA(0, 0, 0, 128))?;
            }
            (self.shown, self.drawn) = (r, Some(*number));
        } else {
            p.mark(c, w / 2. - 14., top + room.1 / 2. - 10., 20., State::Reconnecting)?;
        }
        if asks {
            let (f, small) = (Font::Semi(14), Font::Ui(13));
            let title = super::shell::fit(p, &title, f, w - 104.)?;
            let more = super::shell::fit(p, more, small, w - 104.)?;
            let (tw, th) = p.measure(&title, f)?;
            let (wide, high) = if more.is_empty() { (tw, 40.) } else { (tw.max(p.measure(&more, small)?.0), 54.) };
            let r = FRect::new((w - wide - 84.) / 2., 10., wide + 84., high);
            let mid = r.y + high / 2.;
            // Consent and password prompts look the same on the wire.
            let strip = FRect::new(0., 0., w, 72.);
            p.rrect(c, strip, 0., Color::RGB(0, 0, 0))?;
            hud::bubble(c, p, r, high / 2., 1.)?;
            p.icon(c, "shield", r.x + 23., mid, 19., FLOW)?;
            p.text(c, &title, r.x + 42., mid - if more.is_empty() { th / 2. } else { th + 1. }, f, MIST)?;
            if !more.is_empty() {
                p.text(c, &more, r.x + 42., mid + 1., small, HAZE)?;
            }
            let x = r.x + r.w - 21.;
            p.icon(c, "xmark", x, mid, 14., HAZE)?;
            self.hits.push((Hit::Close, FRect::new(x - 18., mid - 18., 36., 36.)));
            self.hits.push((Hit::Mark, strip));
            #[cfg(windows)]
            if self.ready && self.actions.is_none() {
                self.actions = Some(super::windows::PromptActions::new(c.window()));
            }
            return Ok(());
        }
        p.icon(c, "shield", 32., TOP / 2., 24., FLOW)?;
        let title = super::shell::fit(p, &title, Font::Semi(15), w - 108.)?;
        let tall = p.measure(&title, Font::Semi(15))?.1;
        let y = if more.is_empty() { (TOP - tall) / 2. } else { TOP / 2. - tall - 0.5 };
        p.text(c, &title, 54., y, Font::Semi(15), MIST)?;
        if !more.is_empty() {
            p.text(c, more, 54., TOP / 2. + 1.5, Font::Ui(13), HAZE)?;
        }
        p.icon(c, "xmark", w - 32., TOP / 2., 16., HAZE)?;
        self.hits.push((Hit::Close, FRect::new(w - 50., TOP / 2. - 18., 36., 36.)));

        let y = h - FOOT + 14.;
        if keys && self.ready {
            let labels = [tr!("Esc"), tr!("Tab"), "←", "↑", "↓", "→", "⌫", "⌦", ""];
            let step = 48_f32.min((w - 32.) / KEYS.len() as f32);
            for (i, label) in labels.into_iter().enumerate() {
                let x = (w - step * KEYS.len() as f32) / 2. + step * i as f32;
                let r = FRect::new(x + 2., y - 44., step - 4., 36.);
                super::shell::button(p, c, r, label, super::shell::Btn::Secondary)?;
                // The Deck's fonts lack ↵.
                if KEYS[i].0 == Key::Return { p.icon(c, "return", r.x + r.w / 2., r.y + 18., 20., MIST)?; }
                self.hits.push((Hit::Key(i), r));
            }
        }
        if self.kind != 0 {
            let bw = 360_f32.min(w - 40.);
            let b = FRect::new((w - bw) / 2., y, bw, 40.);
            p.rrect(c, b, 8., SURFACE)?;
            if !deck || self.focus == Hit::Field { p.ring(c, b, 8., 2., FLOW)?; }
            let count = self.password.0.chars().count().min(((bw - 74.) / 9.) as usize);
            if count == 0 {
                let hint = if self.kind == KEYBOARD { tr!("Username or password").to_string() } else { tr!("Password for {name}", name = self.name) };
                let hint = super::shell::fit(p, &hint, Font::Ui(14), bw - 68.)?;
                let th = p.measure(&hint, Font::Ui(14))?.1;
                p.text(c, &hint, b.x + 18., b.y + (40. - th) / 2., Font::Ui(14), HAZE)?;
            }
            for i in 0..count {
                p.circle(c, b.x + 20. + i as f32 * 9., b.y + 20., 2.6, MIST)?;
            }
            p.rrect(c, FRect::new(b.x + 15. + count as f32 * 9., b.y + 11., 1.5, 18.), 0.5, FLOW)?;
            let ink = if count > 0 && self.ready { 1. } else { 0.5 };
            p.circle(c, b.x + bw - 22., b.y + 20., 14., alpha(FLOW, ink))?;
            p.icon(c, "arrow.up", b.x + bw - 22., b.y + 20., 16., ABYSS)?;
            if self.ready {
                if deck { self.hits.push((Hit::Field, FRect::new(b.x, b.y, bw - 40., 40.))); }
                self.hits.push((Hit::Send, FRect::new(b.x + bw - 40., b.y, 40., 40.)));
            }
        }
        if deck && self.focus != Hit::Field && let Some((_, r)) = self.hits.iter().find(|(hit, _)| *hit == self.focus) {
            p.ring(c, *r, 8., 2., FLOW)?;
        }
        Ok(())
    }
    /// What was drawn is on the screen now: from here on answers can count.
    pub fn presented(&mut self) {
        if let Some(number) = self.drawn.take()
            && self.open
        {
            self.seen = true;
            self.act(|l| {
                core::live_locked_shown(l, number);
                1
            });
        }
    }

    /// For the pictures of `bar_shot`.
    pub fn example(&mut self, what: &str, picture: Option<String>) -> Result<()> {
        self.name = "Office PC".into();
        if matches!(what, "admin" | "take" | "denied") {
            self.desk = what != "admin";
            self.allowed = what == "take";
            self.admin = true;
            return Ok(());
        }
        self.paired = true;
        self.allowed = what != "asks-there";
        self.is = if matches!(what, "asks" | "asks-there") { 2 } else { 1 };
        if what == "says" {
            self.says = "Office PC can’t show this screen\nSomeone needs to respond at Office PC.".into(); // English
        }
        let Some(picture) = picture else { return Ok(()) };
        let mut jpeg = jpeg_decoder::Decoder::new(std::fs::File::open(picture)?);
        let (rgb, info) = (jpeg.decode()?, jpeg.info().context("JPEG")?);
        let (w, h) = (info.width as u32, info.height as u32);
        ensure!(rgb.len() == (w * h * 3) as usize, "RGB");
        let mut texture = self.creator.create_texture_static(PixelFormat::RGB24, w, h)?;
        texture.update(None, &rgb, w as usize * 3)?;
        (self.picture, self.size, self.open) = (Some((1, texture)), (w, h), true);
        (self.kind, self.ready, self.again) = (match what { "signin" => 2, "linux" => KEYBOARD, _ => PROMPT }, !matches!(what, "again" | "waiting"), what == "again");
        self.prompt_top = prompt_top(&rgb, w, h);
        if what == "linux" { self.layout = "us".into(); }  // English
        if what == "signin" {
            self.password.add("abcdefghij");
        }
        Ok(())
    }
}
impl Drop for Locked<'_> {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Windows centres its dialog. Look for the first flat strip across the
/// middle with a distinct upper edge. If uncertain, leave the whole mark clear.
fn prompt_top(rgb: &[u8], w: u32, h: u32) -> f32 {
    let w = w as usize;
    let pixel = |x: usize, y: usize| &rgb[(y * w + x) * 3..][..3];
    let near = |a: &[u8], b: &[u8]| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 10);
    for y in 4..h as usize / 2 {
        let color = pixel(w / 2, y);
        if (0..=8).all(|i| {
            let x = w / 2 + i * w / 64 - w / 16;
            near(color, pixel(x, y)) && !near(color, pixel(x, y - 4))
        }) {
            // A window in the dimmed desktop can have such an edge too.
            let edge = |left| {
                (w / 16..w / 2).find(|&d| !near(color, pixel(if left { w / 2 - d } else { w / 2 + d }, y)))
            };
            if let (Some(left), Some(right)) = (edge(true), edge(false))
                && left.abs_diff(right) <= w / 50
            {
                return (y - 4) as f32;
            }
        }
    }
    0.
}

fn prompt_inset(w: f32, h: f32, pw: f32, ph: f32, top: f32) -> f32 {
    let gap = h / 2. - (ph / 2. - top) * (w / pw).min(h / ph);
    if gap >= 72. { 0. } else { 72. }
}

#[test]
fn the_mark_only_moves_a_picture_that_needs_room() {
    // A second, off-centre window in the dimmed desktop above the title.
    let mut rgb = vec![0; 128 * 80 * 3];
    for y in 8..72 {
        let (a, b, value) = if y < 20 { (4, 90, 80) } else { (40, 88, 40) };
        rgb[(128 * y + a) * 3..(128 * y + b) * 3].fill(value);
    }
    assert_eq!(prompt_top(&rgb, 128, 80), 16.);
    assert_eq!(prompt_inset(1280., 800., 1280., 800., 190.), 0.);
    assert_eq!(prompt_inset(640., 240., 1280., 800., 190.), 72.);
    assert_eq!(prompt_inset(400., 800., 1280., 800., 0.), 0.);
}

fn admin_words(name: &str, desk: bool, allowed: bool) -> (String, Option<&'static str>) {
    let title = tr!("A window on {name} is running as administrator", name = name);
    if !desk {
        let more = tr!("Laminar can’t control it. Click another window or the taskbar.");
        (format!("{title}\n{more}"), None)
    } else if allowed {
        (title, Some(tr!("Take control")))
    } else {
        let more = tr!("This device can’t control it. Click another window or the taskbar.");
        let allow = tr!("On {name}, choose “Allow administrator access” under Paired devices.", name = name);
        (format!("{title}\n{more}\n{allow}"), None)
    }
}

#[test]
fn administrator_notices() {
    let title = "A window on PC is running as administrator"; // English
    assert_eq!(admin_words("PC", true, true), (title.into(), Some("Take control"))); // English
    assert_eq!(admin_words("PC", true, false), (format!("{title}\nThis device can’t control it. Click another window or the taskbar.\nOn PC, choose “Allow administrator access” under Paired devices."), None)); // English
    for allowed in [true, false] {
        assert_eq!(admin_words("PC", false, allowed), (format!("{title}\nLaminar can’t control it. Click another window or the taskbar."), None)); // English
    }
}

fn notice_words(name: &str, is: u32, allowed: bool) -> (String, Option<&'static str>) {
    if is == 2 {
        let mut text = tr!("{name} is asking for permission", name = name);
        if !allowed {
            text.push('\n');
            text.push_str(&tr!("End the session to answer the prompt on {name}.", name = name));
        }
        (text, allowed.then_some(tr!("Answer here")))
    } else {
        (tr!("{name} is locked", name = name), allowed.then_some(tr!("Unlock here")))
    }
}

/// How long to go on dialling after someone signed in from here: the host
/// starts with their desktop.
pub fn signed_in(system: System) -> Instant {
    Instant::now() + Duration::from_secs(if system == System::Greeter { 90 } else { 60 })
}

#[test]
fn who_can_answer() {
    assert_eq!(notice_words("PC", 2, false), ("PC is asking for permission\nEnd the session to answer the prompt on PC.".into(), None)); // English
    assert_eq!(notice_words("PC", 2, true), ("PC is asking for permission".into(), Some("Answer here"))); // English
    assert_eq!(notice_words("PC", 1, false), ("PC is locked".into(), None)); // English
    assert_eq!(notice_words("PC", 1, true), ("PC is locked".into(), Some("Unlock here"))); // English
}
#[test]
fn an_address_without_its_port() {
    for (from, to) in [("gamepc:49761", "gamepc"), ("gamepc", "gamepc"), ("[fe80::1]:49761", "fe80::1"), ("fe80::1", "fe80::1"), ("10.0.0.2:1", "10.0.0.2")] {
        assert_eq!(bare(from), to);
    }
}
#[test]
fn the_rest_of_a_password_stays_here() {
    let t = Instant::now();
    let ms = |n| t + Duration::from_millis(n);
    assert!(!rest(t));
    *CLOSED.lock().unwrap() = Some(t);
    // Every key asks twice: it goes down, and it is text.
    for n in (100..3000).step_by(400) {
        assert!(rest(ms(n)) && rest(ms(n)), "key at {n}");
    }
    assert!(!rest(ms(3950)), "after a pause");
    assert!(!rest(ms(3960)));
}
#[test]
fn a_password_is_wiped() {
    let mut s = Secret::default();
    s.add("ab\n\u{7}cé");
    assert_eq!(s.0, "abcé");
    let at = s.0.as_ptr();
    s.add(&"x".repeat(396));
    assert_eq!(s.0, "abcé", "too long is left out whole");
    s.add("d");
    assert_eq!(s.0.as_ptr(), at, "it never moves");
    s.wipe();
    assert!(s.0.is_empty());
}

#[test]
fn a_login_answer_counts_on_the_next_redial_only_for_that_try() {
    let host = super::Computer::default();
    let pending = || {
        let (tell, found) = channel();
        let (again, turns) = sync_channel(0);
        let look = Look { link: Arc::default(), again, found, offer: None };
        (Some(look), tell, turns)
    };
    let (mut look, tell, _busy) = pending();
    let turn = |look: &mut Option<Look>| Look::turn(look, &host, System::Greeter, "timeout", false);
    turn(&mut look); // The last look is still going.
    tell.send(Offer::SignIn).unwrap();
    assert!(look.as_mut().unwrap().shown(true).is_none());
    turn(&mut look);
    for reconnecting in [true, false, true] {
        assert!(look.as_mut().unwrap().shown(reconnecting) == Some(Offer::SignIn));
    }
    for offer in [Offer::Changed, Offer::Unlock] {
        let (mut look, tell, _) = pending();
        tell.send(offer).unwrap();
        turn(&mut look);
        assert!(look.as_mut().unwrap().shown(true).is_none());
        assert!(look.as_mut().unwrap().shown(false) == Some(offer));
    }
    for cause in [laminar_live::TAKEN_OVER, laminar_live::REMOVED, laminar_live::DISCONNECTED, laminar_live::BUSY, "signed"] {
        let (mut look, tell, _) = pending();
        tell.send(Offer::SignIn).unwrap();
        Look::turn(&mut look, &host, System::Greeter, cause, cause == "signed");
        assert!(look.is_none());
    }
    for (system, gone) in [(System::Windows, true), (System::Greeter, false)] {
        let (mut look, _tell, _turns) = pending();
        Look::turn(&mut look, &host, system, laminar_live::RESTARTING, false);
        assert!(look.is_none() == gone);
    }
}

#[test]
fn the_deck_reaches_every_key_and_the_field_send_and_close() {
    use B::*;
    let mut focus = Hit::Field;
    for (kind, ready) in [(0, false), (PROMPT, true), (KEYBOARD, false)] {
        for button in [DPadUp, South, Start] {
            assert_eq!(pad(&mut focus, button, kind, ready), None);
        }
        assert_eq!(pad(&mut focus, East, kind, ready), Some(Hit::Close));
    }
    let mut press = |b| pad(&mut focus, b, KEYBOARD, true);
    assert_eq!(press(South), Some(Hit::Field));
    press(DPadUp);
    for (i, number) in [4, 2, 7, 9, 10, 8, 5, 6, 1].into_iter().enumerate() {
        assert_eq!(press(South), Some(Hit::Key(i)));
        assert_eq!(KEYS[i].1, number);
        press(DPadRight);
    }
    press(DPadDown);
    assert_eq!(press(South), Some(Hit::Send));
    press(DPadLeft);
    assert_eq!(press(South), Some(Hit::Field));
    press(DPadUp);
    press(DPadUp);
    assert_eq!(press(South), Some(Hit::Close));
    for kind in [LOCK, SIGN_IN] {
        let mut focus = Hit::Field;
        pad(&mut focus, DPadRight, kind, true);
        assert_eq!(pad(&mut focus, South, kind, true), Some(Hit::Send));
        pad(&mut focus, DPadUp, kind, true);
        assert_eq!(focus, Hit::Close);
    }
}

#[cfg(not(windows))]
#[test]
fn the_linux_page_uses_only_the_current_pairing_and_screen() -> Result<()> {
    // Give SDL a private computer list, no display and no real controller.
    let Ok(home) = std::env::var("LAMINAR_TEST_LOGIN") else {
        let dir = tempfile::tempdir()?;
        for deck in ["0", "1"] {
            let status = std::process::Command::new(std::env::current_exe()?)
                .arg("locked::the_linux_page_uses_only_the_current_pairing_and_screen")
                .env("LAMINAR_TEST_LOGIN", dir.path()).env("HOME", dir.path())
                .env("CFFIXED_USER_HOME", dir.path()).env("XDG_DATA_HOME", dir.path())
                .env("SDL_VIDEODRIVER", "dummy").env("SDL_RENDER_DRIVER", "software")
                .env("SteamDeck", deck).status()?;
            assert!(status.success(), "{status}");
        }
        return Ok(());
    };
    let path = super::computers_path()?;
    assert!(path.parent().unwrap().canonicalize()?.starts_with(std::fs::canonicalize(home)?));
    let system = System::Greeter;
    let address = "test.invalid";
    let save = |login: &serde_json::Value| -> Result<Vec<u8>> {
        let saved = serde_json::to_vec(&serde_json::json!({
            "pin": "linux", "cert": [], "key": [], "secret": [], "login": login
        }))?;
        super::save(&path, &[super::Computer { address: address.into(), saved: saved.clone(), ..Default::default() }])?;
        Ok(saved)
    };
    let mut login = serde_json::json!({"mine": format!("{}==", "A".repeat(86)), "changed": false,
        "mac": {"key": "CQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", "port": 8795}});
    let saved = save(&login)?;
    assert!(matches!(Access::load(address, system, Some(&saved), false), Access::Paired(_)));
    assert!(matches!(Access::load(address, system, Some(b"stale"), false), Access::Off));
    assert!(matches!(Access::load(address, System::Windows, None, true), Access::Off));

    // Windows can withdraw prompt approval without revoking sign-in.
    let mut pc = login.clone();
    pc["windows"] = true.into();
    pc["prompts"] = "Bare".into(); // English
    let approved = save(&pc)?;
    let prompt = || Access::load(address, System::Windows, None, true);
    assert!(matches!(prompt(), Access::Paired(_)));
    pc["prompts"] = "Off".into(); // English
    save(&pc)?;
    assert!(matches!(prompt(), Access::Off));
    assert!(matches!(Access::load(address, System::Windows, Some(&approved), true), Access::Off));
    pc["prompts"] = "Changed".into(); // English
    save(&pc)?;
    assert!(matches!(prompt(), Access::Changed));
    assert!(matches!(Access::load(address, System::Windows, None, false), Access::Paired(_)));

    login["off"] = true.into();
    save(&login)?;
    assert!(matches!(Access::load(address, system, None, false), Access::Off));
    login["changed"] = true.into();
    let changed = save(&login)?;
    let look = Look::start(address, system, &changed, false).unwrap();
    assert!(look.found.recv_timeout(Duration::from_secs(2)) == Ok(Offer::Changed));
    assert!(Look::start(address, System::Other, &changed, false).is_none());

    let sdl = sdl3::init()?;
    let mut c = sdl.video()?.window("test", 800, 500).hidden().build()?.into_canvas();
    let creator = c.texture_creator();
    let mut p = Painter::new(&creator, 1.);
    let mut admin = Locked::new(&creator, address, "desk", System::Windows);
    let mut program = None;
    (admin.desk, admin.allowed) = (true, true);
    assert!(!admin.admin_front(true, 1., &mut program));
    assert!(admin.admin_front(true, 2., &mut program));
    let mut take = |page: &mut Locked| -> Result<bool> {
        page.notice(&mut c, &mut p, (480., 500.), FRect::new(0., 0., 0., 0.))?;
        Ok(page.hits.iter().any(|(h, _)| *h == Hit::Take))
    };
    assert!(take(&mut admin)?);
    admin.allowed = false;
    assert!(!take(&mut admin)?);
    admin.allowed = true;
    // A seated hand which serves no window. A later prompt uses that seat.
    let (tell, heard) = channel();
    admin.link = Some((Arc::default(), heard));
    (admin.seated, admin.controlling) = (true, true);
    admin.since = Instant::now() - Duration::from_secs(2);
    assert!(admin.admin_front(true, 3., &mut program));
    assert!(!take(&mut admin)?);
    tell.send(Heard::Begin { kind: PROMPT, size: (640, 400), layout: String::new() }).unwrap();
    assert!(admin.poll(Some(2)) && admin.open);
    tell.send(Heard::Gone).unwrap();
    assert!(admin.poll(Some(0)) && !admin.open && admin.link.is_some());
    tell.send(Heard::Over(End::Lost)).unwrap();
    assert!(admin.poll(Some(0)) && admin.link.is_none());
    assert!(admin.admin_front(true, 4., &mut program));
    assert!(take(&mut admin)?);
    let mut page = Locked::new(&creator, address, "desk", system);
    page.show();
    assert!(!page.open && page.says.contains("different computer")); // English
    page.open = true;
    let text = Event::TextInput { timestamp: 0, window_id: 1, text: "a".into() };
    for (kind, ready) in [(KEYBOARD, false), (SIGN_IN, true), (KEYBOARD, true)] {
        page.kind = kind;
        page.ready = ready;
        page.draw(&mut c, &mut p, (800., 500.))?;
        let keys = page.hits.iter().filter(|(h, _)| matches!(h, Hit::Key(_))).count();
        assert_eq!(keys, if super::deck() && ready && kind == KEYBOARD { 9 } else { 0 });
        assert!(page.event(&text, 1.));
        assert_eq!(page.password.0.len(), 1); // Shown at once, sent only when ready.
        page.send();
        assert_eq!(page.password.0.len(), usize::from(!ready));
        page.password.add("a");
        if keys > 0 {
            let r = page.hits.iter().find(|(hit, _)| *hit == Hit::Key(1)).unwrap().1;
            let (x, y, mouse_btn) = (r.x + 10., r.y + 10., MouseButton::Left);
            let up = Event::MouseButtonUp { timestamp: 0, window_id: 1, which: 0, mouse_btn, clicks: 1, x, y };
            page.event(&up, 1.);
            assert_eq!(page.focus, Hit::Field);
            page.event(&Event::MouseButtonDown { timestamp: 0, window_id: 1, which: 0, mouse_btn, clicks: 1, x, y }, 1.);
            page.event(&up, 1.);
            assert_eq!(page.focus, Hit::Key(1));
            assert_eq!(page.password.0.len(), 1);
        }
        page.clear();
        assert!(page.password.0.is_empty() && page.hits.is_empty());
    }
    page.over(End::Refused);
    assert!(page.says.contains("no longer allowed") && page.says.contains("Sign in remotely")); // English
    // The service can stop on either side of the ordinary desktop report.
    for desktop_first in [false, true] {
        (page.is, page.open, page.seated, page.kind, page.ready) = (2, true, true, PROMPT, true);
        page.poll(Some(2));
        if desktop_first { page.poll(Some(0)); }
        page.over(End::Lost);
        if !desktop_first { page.poll(Some(0)); }
        assert!(!page.open && !page.ready && page.says.is_empty());
    }
    Ok(())
}
