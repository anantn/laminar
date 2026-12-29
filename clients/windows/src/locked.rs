//! A Mac's login window or a Windows PC's locked screens, over a connection
//! of their own (core/live/src/locked.rs). Only entries made with a code use
//! Windows Hello.
use super::{
    hud,
    shell::short_name,
    ui::{ABYSS, FLOW, Font, HAZE, MIST, Painter, SURFACE, State, alpha},
};
use anyhow::{Context, Result, ensure};
use laminar_live::locked::{self as core, LockedEnd as End, LockedShow, LockedWhat as What};
use sdl3::{
    event::Event,
    keyboard::{Keycode as Key, Mod},
    mouse::MouseButton,
    pixels::{Color, PixelFormat},
    render::{FRect, Texture, TextureCreator, WindowCanvas},
    video::WindowContext,
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, SyncSender, channel, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    Mac,
    Windows,
    Other,
}
impl System {
    pub fn of(mac: bool, windows: bool) -> Self {
        if mac { Self::Mac } else if windows { Self::Windows } else { Self::Other }
    }
    pub fn sign_in(self) -> bool {
        matches!(self, Self::Mac | Self::Windows)
    }
    // The ordinary Mac host shows its own lock screen.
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

/// Windows Hello: a key in the PC's security chip, used only after a face, a
/// finger or the PIN.
#[cfg(windows)]
mod hello {
    use anyhow::{Result, ensure};
    use windows::{
        Security::{
            Credentials::{KeyCredentialCreationOption, KeyCredentialManager, KeyCredentialStatus},
            Cryptography::{Core::CryptographicPublicKeyBlobType, CryptographicBuffer},
        },
        Storage::Streams::IBuffer,
        core::{Array, HSTRING},
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow};

    pub fn possible() -> bool {
        KeyCredentialManager::IsSupportedAsync().and_then(|a| a.join()).unwrap_or(false)
    }
    fn bytes(buffer: &IBuffer) -> Result<Vec<u8>> {
        let mut out = Array::new();
        CryptographicBuffer::CopyToByteArray(buffer, &mut out)?;
        Ok(out.to_vec())
    }
    /// For a program without a XAML window Windows opens its question behind
    /// the others. We are in front, so we may bring it there.
    fn in_front<T>(ask: impl FnOnce() -> T) -> T {
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                let class: Vec<u16> = "Credential Dialog Xaml Host\0".encode_utf16().collect();
                for _ in 0..100 {
                    let window = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
                    if !window.is_null() {
                        unsafe { SetForegroundWindow(window) };
                        return;
                    }
                    if done.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            });
            let got = ask();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            got
        })
    }
    /// A new key, and its public half (SubjectPublicKeyInfo).
    pub fn make(name: &str) -> Result<Vec<u8>> {
        let got = in_front(|| {
            KeyCredentialManager::RequestCreateAsync(&HSTRING::from(name), KeyCredentialCreationOption::ReplaceExisting)?.join()
        })?;
        ensure!(got.Status()? == KeyCredentialStatus::Success, "Windows Hello: {}", got.Status()?.0);
        bytes(&got.Credential()?.RetrievePublicKeyWithBlobType(CryptographicPublicKeyBlobType::X509SubjectPublicKeyInfo)?)
    }
    pub fn sign(name: &str, said: &[u8]) -> Result<Vec<u8>> {
        let key = KeyCredentialManager::OpenAsync(&HSTRING::from(name))?.join()?;
        ensure!(key.Status()? == KeyCredentialStatus::Success, "Windows Hello: {}", key.Status()?.0);
        let said = CryptographicBuffer::CreateFromByteArray(said)?;
        let got = in_front(|| key.Credential()?.RequestSignAsync(&said)?.join())?;
        ensure!(got.Status()? == KeyCredentialStatus::Success, "Windows Hello: {}", got.Status()?.0);
        bytes(&got.Result()?)
    }
    pub fn forget(name: &str) {
        let _ = KeyCredentialManager::DeleteAsync(&HSTRING::from(name)).and_then(|a| a.join());
    }
}
#[cfg(not(windows))]
mod hello {
    use anyhow::{Result, bail};
    pub fn possible() -> bool {
        false
    }
    pub fn make(_: &str) -> Result<Vec<u8>> {
        bail!("no Windows Hello")
    }
    pub fn sign(_: &str, _: &[u8]) -> Result<Vec<u8>> {
        bail!("no Windows Hello")
    }
    pub fn forget(_: &str) {}
}
pub use hello::possible;

/// What is kept for a PC, by its address.
#[derive(serde::Serialize, serde::Deserialize)]
struct Kept {
    /// What it gave when it let this device in.
    pc: String,
    /// The name of its key in Windows Hello. A new one each time, so that
    /// setting it up again and giving up halfway leaves the old one working.
    hello: String,
}
fn path() -> Result<PathBuf> {
    #[cfg(windows)]
    return super::windows::file("locked", "dpapi");
    #[cfg(not(windows))]
    Ok(super::computers_path()?.with_file_name("locked.json"))
}
fn kept() -> BTreeMap<String, Kept> {
    #[cfg(windows)]
    let read = || Some(super::windows::vault(&std::fs::read(path().ok()?).ok()?, false).ok()?);
    #[cfg(not(windows))]
    let read = || std::fs::read(path().ok()?).ok();
    read().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}
fn keep(all: &BTreeMap<String, Kept>) -> Result<()> {
    let bytes = serde_json::to_vec(all)?;
    #[cfg(windows)]
    let bytes = super::windows::vault(&bytes, true)?;
    let path = path()?;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("folder")?)?;
    std::io::Write::write_all(&mut file, &bytes)?;
    file.persist(path)?;
    Ok(())
}
pub fn allowed(address: &str) -> bool {
    kept().contains_key(address)
}
pub fn forget(address: &str) -> Result<()> {
    let _lock = super::storage::lock(&path()?)?;
    let mut all = kept();
    if let Some(old) = all.remove(address) {
        keep(&all)?;
        hello::forget(&old.hello);
    }
    Ok(())
}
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

/// For the app (`bridge`): shows the digits through `code`, waits until they
/// are typed at the PC, and keeps what it gives.
pub fn join(address: &str, link: &core::Locked, mut code: impl FnMut(&str)) -> End {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_millis());
    let name = format!("Laminar {address} {now}");
    let Ok(public) = hello::make(&name) else { return End::Disagreed };
    let device = laminar_live::viewer::device_name();
    let got = link.join_with_rsa(bare(address), &device, public, &mut |show, out| match show.what {
        What::Code => {
            code(&String::from_utf8_lossy(show.bytes()));
            0
        }
        What::Sign => sign(&name, show, out),
        _ => 0,
    });
    let pc = match got {
        Ok(pc) => pc,
        Err(end) => {
            hello::forget(&name);
            return end;
        }
    };
    let Ok(_lock) = path().and_then(|p| super::storage::lock(&p)) else {
        hello::forget(&name);
        return End::Lost;
    };
    let mut all = kept();
    let old = all.insert(address.into(), Kept { pc, hello: name.clone() });
    if keep(&all).is_err() {
        hello::forget(&name);
        return End::Lost;
    }
    old.iter().for_each(|old| hello::forget(&old.hello));
    End::Joined
}
fn sign(name: &str, show: &LockedShow, out: &mut [u8]) -> usize {
    match hello::sign(name, show.bytes()) {
        Ok(signed) if signed.len() <= out.len() => {
            out[..signed.len()].copy_from_slice(&signed);
            signed.len()
        }
        _ => 0,
    }
}

enum Access {
    Paired(core::LoginCredential),
    Code(Kept),
    Changed,
    Off,
}
impl Access {
    fn mac(saved: &[u8], code: impl FnOnce() -> Option<Kept>) -> Self {
        match core::mac_login(saved) {
            Ok(Some(pc)) => Self::Paired(pc),
            Ok(None) => code().map_or(Self::Off, Self::Code),
            Err(_) => Self::Changed,
        }
    }
    fn load(address: &str, system: System, pairing: Option<&[u8]>, prompt: bool) -> Self {
        if system == System::Windows || cfg!(windows) && system == System::Mac {
            let Ok(list) = super::computers_path().and_then(|path| super::load(&path)) else { return Self::Off };
            let Some(c) = list.iter().find(|c| c.address == address) else { return Self::Off };
            if pairing.is_some_and(|saved| saved != c.saved) { return Self::Off }
            if prompt {
                return match core::prompts(&c.saved) {
                    Ok(Some(Some(key))) => Self::Paired(key),
                    Err(_) => Self::Changed,
                    _ => kept().remove(address).map_or(Self::Off, Self::Code),
                };
            }
            return Self::mac(&c.saved, || kept().remove(address));
        }
        Self::Off
    }
    fn keys(&self) -> Option<(&str, Option<&str>)> {
        match self {
            Self::Code(c) => Some((&c.pc, Some(&c.hello))),
            Self::Paired(pc) => Some((pc, None)),
            _ => None,
        }
    }
    fn row(&self) -> u8 {
        match self {
            Self::Code(_) => 2,
            Self::Off => 3,
            Self::Paired(_) => 4,
            Self::Changed => 5,
        }
    }
}

pub fn mac_row(address: &str) -> u8 {
    Access::load(address, System::Mac, None, false).row()
}

pub fn prompt_row(address: &str) -> Option<u8> {
    let list = super::computers_path().and_then(|path| super::load(&path)).ok()?;
    let c = list.iter().find(|c| c.address == address)?;
    match core::prompts(&c.saved) {
        Ok(Some(Some(_))) => Some(4),
        Ok(Some(None)) => Some(if allowed(address) { 2 } else { 3 }),
        Ok(None) => None,
        Err(_) => Some(5),
    }
}

pub fn pc_row(address: &str) -> u8 {
    match Access::load(address, System::Windows, None, false) {
        Access::Paired(_) => 4,
        Access::Changed => 5,
        _ => 3,
    }
}

pub fn changed(name: &str) -> String {
    tr!("{name} looks like a different computer. Remove it here and pair again to sign in remotely.", name = name)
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
        if !system.sign_in() || !cfg!(windows) && system != System::Windows {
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
                    access => access.keys().and_then(|(pc, _)| {
                        (mine.answers(pc, bare(&address)) && access.keys() == load().keys())
                            .then_some(if system == System::Mac { Offer::SignIn } else { Offer::Unlock })
                    }),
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
        if hud::ended(cause) || hud::busy(cause) || signed {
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
    /// While it reconnects, only a Mac's: a PC's door answers all the time, so it says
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
    Begin { kind: i32, size: (u32, u32) },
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
fn run(link: &core::Locked, address: &str, pc: &str, hello: Option<&str>, tell: &Sender<Heard>) -> End {
    let mut whole = Whole { w: 0, h: 0, rgb: vec![] };
    link.open(pc, bare(address), &mut |show, out| {
        match show.what {
            What::Sign => return hello.map_or(0, |name| sign(name, show, out)),
            What::Begin => {
                let (w, h) = (show.width as usize, show.height as usize);
                whole = Whole { w, h, rgb: vec![0; w * h * 3] };
                let _ = tell.send(Heard::Begin { kind: show.kind, size: (w as u32, h as u32) });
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
            What::Code => {}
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
    Send,
    Open,
    Dismiss,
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

/// The connection to one PC's locked screens, and its page.
pub struct Locked<'a> {
    creator: &'a TextureCreator<WindowContext>,
    address: String,
    name: String,
    system: System,
    allowed: bool,
    paired: bool,
    using_pair: bool,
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
    password: Secret,
    hidden: bool,
    admin_since: Option<f64>,
    admin: bool,
    /// What the host says: 0, 1 locked, 2 a permission prompt.
    is: u32,
    hits: Vec<(Hit, FRect)>,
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
            name: short_name(name),
            system,
            paired: system.in_session() && pc_row(address) == 4,
            using_pair: false,
            allowed: system.in_session() && prompt_row(address).map_or_else(|| possible() && allowed(address), |row| matches!(row, 2 | 4)),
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
            password: Secret::default(),
            hidden: false,
            admin_since: None,
            admin: false,
            is: 0,
            hits: vec![],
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
    pub fn verified(&mut self) {
        self.paired = pc_row(&self.address) == 4;
        if let Some(row) = prompt_row(&self.address) { self.allowed = matches!(row, 2 | 4); }
    }

    pub fn show(&mut self) {
        let prompt = self.is == 2;
        let access = Access::load(&self.address, self.system, None, prompt);
        let paired = matches!(access, Access::Paired(_));
        if self.using_pair != paired { self.stop(); }
        self.using_pair = paired;
        if !self.open {
            self.asked = self.kind == PROMPT;
        }
        (self.open, self.done, self.since) = (true, false, Instant::now());
        self.says.clear();
        if self.link.is_some() {
            return;
        }
        if matches!(access, Access::Changed) {
            self.shut();
            self.says = changed(&self.name);
            return;
        }
        let (link, address) = (Arc::new(core::Locked::default()), self.address.clone());
        let (tell, heard) = channel();
        let mine = link.clone();
        thread::spawn(move || {
            let end = match access.keys() {
                Some((pc, hello)) => run(&mine, &address, pc, hello, &tell),
                None => End::Refused,
            };
            let _ = tell.send(Heard::Over(end));
        });
        self.link = Some((link, heard));
    }
    fn shut(&mut self) {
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
    /// The page goes. The place at the PC stays for the prompts that follow.
    fn close(&mut self) {
        self.shut();
        self.password.wipe();
        if self.using_pair || self.system == System::Mac || !self.seated {
            self.stop();
        }
    }
    fn stop(&mut self) {
        if let Some((link, _)) = self.link.take() {
            core::live_locked_stop(&link);
        }
        self.shut();
        self.clear();
        self.seated = false;
    }
    fn clear(&mut self) {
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
        if self.using_pair { self.stop(); }
        self.shut();
        self.clear();
        self.done = true;
    }
    /// Takes in what came since the last time: whether to draw again.
    /// `session`: what the open session says of the PC, 0 its desktop, 1 locked,
    /// 2 it asks for permission. None without a session.
    pub fn poll(&mut self, session: Option<u32>) -> bool {
        let is = session.unwrap_or(0);
        let mut fresh = self.open && self.picture.is_none() && self.moved.elapsed() > Duration::from_millis(33);
        if fresh {
            self.moved = Instant::now();
        }
        if self.is != is {
            if is != 0 && self.using_pair && self.open { self.close(); }
            (self.is, self.hidden, fresh) = (is, false, true);
            if is == 0 {
                self.says.clear();
            }
        }
        while let Some(Ok(heard)) = self.link.as_ref().map(|(_, heard)| heard.try_recv()) {
            fresh = true;
            match heard {
                Heard::Ready => (self.seated, self.since) = (true, Instant::now()),
                Heard::Begin { kind, size } => {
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
                Heard::Gone => self.leave(),
                Heard::Nothing(3) => {
                    self.password.wipe();
                    self.shut();
                    self.back = false;
                    self.says = format!("{}\n{}", tr!("{name} can’t show this screen", name = self.name), tr!("Someone needs to respond at {name}.", name = self.name));
                }
                Heard::Nothing(2) => self.says = tr!("{name} didn’t accept that", name = self.name),
                Heard::Nothing(1) if self.kind == PROMPT => self.says = tr!("Nothing was pressed").into(),
                Heard::Nothing(_) => {}
                Heard::Over(end) => self.over(end),
            }
        }
        // With the desktop back there is nothing to wait for. Nor when nobody has a
        // session, and there is no screen to sign in on either.
        if self.open && self.seated && self.kind == 0 && session.map_or(self.since.elapsed() > Duration::from_secs(6), |is| is == 0) {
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
        let (shown, signing_in, name) = (self.open, self.kind == SIGN_IN, self.name.clone());
        self.link = None;
        self.shut();
        self.clear();
        self.seated = false;
        if !shown {
            return;
        }
        self.says = match end {
            End::Unreachable => format!("{}\n{}", tr!("Can’t reach {name}", name = name), tr!("It may be off or on another network.")),
            End::Refused if self.using_pair || self.system == System::Mac => format!("{}\n{}", tr!("This PC is no longer allowed"),
                tr!("Turn on “Sign in remotely” in Laminar on {name}.", name = name)),
            End::Refused => format!("{}\n{}", tr!("This PC is no longer allowed"), tr!("Set it up again here.")),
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
            Hit::Close => self.close(),
            Hit::Mark => {}
            Hit::Send => self.send(),
            Hit::Open => self.show(),
            Hit::Dismiss if !self.says.is_empty() => self.says.clear(),
            Hit::Dismiss => self.hidden = true,
        }
    }
    /// The picture's own pixels under a point of the window.
    fn spot(&self, x: f32, y: f32) -> Option<(u16, u16)> {
        let r = self.shown;
        (self.picture.is_some() && x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h)
            .then(|| (((x - r.x) / r.w * self.size.0 as f32) as u16, ((y - r.y) / r.h * self.size.1 as f32) as u16))
    }
    /// `k`: event units a point. True: it was for the page or the notice.
    pub fn event(&mut self, e: &Event, k: f32) -> bool {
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
            let Some(hit) = hit(&self.hits, x / k, y / k) else { return false };
            if up {
                self.press(hit);
            }
            return true;
        }
        match e {
            Event::MouseButtonDown { x, y, mouse_btn, .. } => {
                let (x, y) = (x / k, y / k);
                self.buttons.down(*mouse_btn, self.ready && hit(&self.hits, x, y).is_none() && self.spot(x, y).is_some());
            }
            Event::MouseButtonUp { x, y, mouse_btn, clicks, .. } => {
                let began = self.buttons.up(*mouse_btn);
                let (x, y) = (x / k, y / k);
                match (hit(&self.hits, x, y), self.spot(x, y)) {
                    (Some(hit), _) if *mouse_btn == MouseButton::Left => self.press(hit),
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
                self.wheel += *y;
                let steps = self.wheel.trunc();
                self.wheel -= steps;
                if let (Some((x, y)), true) = (self.spot(mouse_x / k, mouse_y / k), steps != 0.) {
                    self.act(|l| core::live_locked_turn(l, x, y, steps as i8));
                }
            }
            Event::TextInput { text, .. } if self.kind > PROMPT => self.password.add(text),
            Event::KeyDown { keycode: Some(key), keymod, .. } => match key {
                Key::Escape => self.close(),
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
            Event::KeyUp { .. } | Event::TextInput { .. } | Event::MouseMotion { .. } => {}
            _ => return false,
        }
        true
    }

    pub fn over_notice(&self, p: (f32, f32)) -> bool {
        self.hits.iter().any(|(_, r)| super::cursor::inside(*r, p))
    }

    /// Time on the ordinary desktop, independent of the lock screen's state.
    pub fn admin_front(&mut self, on: bool, now: f64) -> bool {
        let show = if on {
            now - *self.admin_since.get_or_insert(now) >= 1.
        } else {
            self.admin_since = None;
            false
        };
        if self.admin == show {
            return false;
        }
        self.admin = show;
        self.hidden = false;
        true
    }

    /// The notice over the picture. `bar` is where the bar is, empty if closed.
    pub fn notice(&mut self, c: &mut WindowCanvas, p: &mut Painter, (w, h): (f32, f32), bar: FRect) -> Result<()> {
        self.hits.clear();
        let mut low = 16.;
        let (text, action) = if !self.says.is_empty() {
            (self.says.clone(), None)
        } else if self.is != 0 && !self.hidden {
            notice_words(&self.name, self.is, self.allowed || self.paired && self.is == 1)
        } else if self.admin && !self.hidden {
            let title = tr!("A window on {name} is running as administrator", name = self.name);
            let more = tr!("Laminar can’t control it. Click another window or the taskbar.");
            low = 64.; // the taskbar stays free
            (format!("{title}\n{more}"), None)
        } else {
            return Ok(());
        };
        let (first, more) = text.split_once('\n').unwrap_or((&text, ""));
        let (f, small, strong) = (Font::Semi(14), Font::Ui(13), Font::Semi(14));
        let words = p.measure(first, f)?.0.max(if more.is_empty() { 0. } else { p.measure(more, small)?.0 });
        let act = match action {
            Some(a) => p.measure(a, strong)?.0 + 30.,
            None => 0.,
        };
        let (tall, gap) = (if more.is_empty() { 48. } else { 58. }, if act > 0. { 14. } else { 0. });
        let wide = 18. + words + gap + act + 6. + 28. + 10.;
        let mut r = FRect::new((w - wide) / 2., h - low - tall, wide, tall);
        // In a narrow window it moves up above the bar.
        if bar.w > 0. && r.x + r.w > bar.x - 8. && r.x < bar.x + bar.w && r.y + r.h > bar.y {
            r.y = bar.y - 10. - tall;
        }
        hud::bubble(c, p, r, 24., 1.)?;
        let mid = r.y + tall / 2.;
        if more.is_empty() {
            let th = p.measure(first, f)?.1;
            p.text(c, first, r.x + 18., mid - th / 2., f, MIST)?;
        } else {
            p.text(c, first, r.x + 18., mid - 20., f, MIST)?;
            p.text(c, more, r.x + 18., mid + 1., small, HAZE)?;
        }
        if let Some(a) = action {
            let b = FRect::new(r.x + 18. + words + gap, mid - 16., act, 32.);
            p.rrect(c, b, 16., FLOW)?;
            let th = p.measure(a, strong)?.1;
            p.center_text(c, a, b.x + b.w / 2., mid - th / 2., strong, ABYSS)?;
            self.hits.push((Hit::Open, b));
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
        let title = match self.kind {
            0 => tr!("Waiting for {name}…", name = self.name).into(),
            PROMPT => tr!("{name}’s real permission prompt", name = self.name),
            _ => tr!("{name}’s real sign-in screen", name = self.name),
        };
        let more = match (&*self.says, self.again && !self.ready) {
            (_, true) => tr!("Check the prompt again before you answer."),
            (says, _) => says,
        };
        let (top, foot) = if asks {
            // Keep the picture still when the second line goes away.
            let (pw, ph) = self.size;
            (prompt_inset(w, h, pw as f32, ph as f32, self.prompt_top), 0.)
        } else {
            (TOP, FOOT)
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
        let tall = p.measure(&title, Font::Semi(15))?.1;
        let y = if more.is_empty() { (TOP - tall) / 2. } else { TOP / 2. - tall - 0.5 };
        p.text(c, &title, 54., y, Font::Semi(15), MIST)?;
        if !more.is_empty() {
            p.text(c, more, 54., TOP / 2. + 1.5, Font::Ui(13), HAZE)?;
        }
        p.icon(c, "xmark", w - 32., TOP / 2., 16., HAZE)?;
        self.hits.push((Hit::Close, FRect::new(w - 50., TOP / 2. - 18., 36., 36.)));

        let y = h - FOOT + 14.;
        if self.kind != 0 {
            let bw = 360_f32.min(w - 40.);
            let b = FRect::new((w - bw) / 2., y, bw, 40.);
            p.rrect(c, b, 8., SURFACE)?;
            p.ring(c, b, 8., 2., FLOW)?;
            let count = self.password.0.chars().count().min(((bw - 74.) / 9.) as usize);
            if count == 0 {
                let hint = tr!("Password for {name}", name = self.name);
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
            self.hits.push((Hit::Send, FRect::new(b.x + bw - 40., b.y, 40., 40.)));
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
        if what == "admin" {
            self.admin = true;
            return Ok(());
        }
        // The headless sheet can also draw the notice for a device let in by Windows.
        self.allowed = what == "asks-here" || cfg!(windows) && what != "asks-there";
        self.is = if matches!(what, "asks" | "asks-here" | "asks-there") { 2 } else { 1 };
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
        (self.kind, self.ready, self.again) = (if what == "signin" { 2 } else { PROMPT }, !matches!(what, "again" | "waiting"), what == "again");
        self.prompt_top = prompt_top(&rgb, w, h);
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
    Instant::now() + Duration::from_secs(if system == System::Mac { 90 } else { 60 })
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
    let turn = |look: &mut Option<Look>| Look::turn(look, &host, System::Mac, "timeout", false);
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
        Look::turn(&mut look, &host, System::Mac, cause, cause == "signed");
        assert!(look.is_none());
    }
}

#[test]
fn mac_sign_in_chooses_one_credential() {
    let code = || Some(Kept { pc: "old".into(), hello: "sign".into() });
    assert_eq!(Access::mac(b"{}", || None).row(), 3);
    let old = Access::mac(b"{}", code);
    assert_eq!(old.row(), 2);
    assert_eq!(old.keys(), Some(("old", Some("sign"))));
    let mut saved = serde_json::json!({
        "pin": "mac", "cert": [], "secret": [], "key": [],
        "login": { "mine": "", "mac": null, "changed": true }
    });
    let blocked = Access::mac(&serde_json::to_vec(&saved).unwrap(), || panic!());
    assert_eq!(blocked.row(), 5);
    assert!(blocked.keys().is_none());
    saved["login"]["changed"] = false.into();
    assert_eq!(Access::mac(&serde_json::to_vec(&saved).unwrap(), code).row(), 2);
    saved["login"]["mine"] = format!("{}==", "A".repeat(86)).into();
    saved["login"]["mac"] = serde_json::json!({
        "key": "CQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", "port": 8795
    });
    let paired = Access::mac(&serde_json::to_vec(&saved).unwrap(), || panic!());
    assert_eq!(paired.row(), 4);
    assert!(matches!(paired.keys(), Some((_, None))));
}
