//! The Android viewer. One thread owns the session, the decoder and the
//! stream's window. Kotlin draws everything else and talks through the few
//! functions at the end.
#![cfg(target_os = "android")]
use anyhow::{Context, Result, anyhow, bail, ensure};
use laminar_live::{
    Action, DEFAULT_SCREEN, Sample,
    clip::{Copied, News},
    gestures::TouchPoint,
    locked::{self, Locked, live_locked_control},
    monitors::{self, Monitor},
    ring::{self, Ring, Step},
    touch::{Pulse, Touch},
    tr,
    viewer::{self, Controllers, Dialed, Feel, Movie, Pad, Redial, VideoDecoder, Viewer},
    viewport::{XY, live_follow, live_resize, live_scale, live_view_reset},
    vouch::{self, Vouch},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    cell::Cell,
    collections::VecDeque,
    ffi::{CStr, CString, c_char, c_void},
    fs,
    io::Write,
    path::{Path, PathBuf},
    ptr::null,
    rc::Rc,
    sync::{
        Arc, Condvar, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc,
    },
    time::Duration,
};
#[path = "../../windows/src/coverage.rs"]
mod coverage;
#[path = "../../windows/src/flowmark.rs"]
mod flowmark;
#[path = "../../windows/src/past.rs"]
mod past;
mod retry;

unsafe extern "C" {
    fn plane_new() -> *mut c_void;
    fn plane_free(d: *mut c_void);
    fn plane_window(d: *mut c_void, window: *mut c_void) -> bool;
    fn plane_rest(d: *mut c_void);
    fn plane_size(d: *mut c_void, w: &mut i32, h: &mut i32);
    fn plane_movie(d: *mut c_void, unit: *const u8, n: i32, dims: *const u32, sparse: bool)
    -> bool;
    fn plane_rect(d: *mut c_void, x: i32, y: i32, w: i32, h: i32, pixels: *const u8);
    fn plane_pixels(d: *mut c_void, sprite: bool, w: i32, h: i32, pixels: *const u8);
    fn plane_show(
        d: *mut c_void,
        canvas: bool,
        movie: bool,
        area: *const f32,
        exact: bool,
        pointer: *const f32,
    ) -> bool;
    fn sound_play(pcm: *const f32, frames: i32, ahead: i32) -> i32;
    fn sound_kept() -> i32;
    fn sound_stop();
    fn sound_hear(pcm: *mut f32, frames: i32) -> i32;
    fn sound_deaf();
    fn android_load(vm: *mut c_void) -> i32;
}
#[unsafe(no_mangle)]
extern "C" fn JNI_OnLoad(vm: *mut c_void, _: *mut c_void) -> i32 {
    unsafe { android_load(vm) }
}

struct Plane(*mut c_void, Cell<bool>);
impl Drop for Plane {
    fn drop(&mut self) {
        unsafe { plane_free(self.0) }
    }
}
/// The viewer and the stream share the plane on the session's thread.
struct Decoder(Rc<Plane>, bool);
impl VideoDecoder for Decoder {
    fn gpu(&self) -> bool {
        true
    }
    fn av1(&self) -> bool {
        self.1
    }
    fn decode(&mut self, _: usize, _: usize, _: &[u8], _: &mut [u8]) -> bool {
        false
    }
    fn movie(&mut self, f: Movie<'_>) -> bool {
        let ([w, h], [cw, ch], [x, y, rw, rh]) = (f.canvas, f.coded, f.destination);
        let dims = [w, h, cw, ch, x, y, rw, rh];
        let Some(tiles) = coverage::Tiles::new(w, h, f.selected) else {
            return false;
        };
        if dims.iter().any(|&n| n > 3840)
            || x + rw > w
            || y + rh > h
            || f.unit.len() > i32::MAX as usize
            || f.patches
                .iter()
                .any(|(r, data)| r.x + r.w > w || r.y + r.h > h || data.len() != r.w * r.h * 4)
        {
            return false;
        }
        let (d, sparse) = (self.0.0, !tiles.full());
        unsafe {
            if !plane_movie(
                d,
                f.unit.as_ptr(),
                f.unit.len() as _,
                dims.map(|n| n as u32).as_ptr(),
                sparse,
            ) {
                return false;
            }
            for (r, data) in f.patches {
                plane_rect(d, r.x as _, r.y as _, r.w as _, r.h as _, data.as_ptr());
            }
            if sparse {
                tiles.spans(|x, y, w, h| plane_rect(d, x as _, y as _, w as _, h as _, null()));
            }
        }
        true
    }
}

/// A computer this phone has paired with, newest first in computers.json.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Computer {
    address: String,
    name: String,
    /// What the person calls it, if not that.
    nickname: String,
    saved: Vec<u8>,
    /// What its page in Kotlin sets. No screen chosen is the shared default.
    screen: Option<u32>,
    speakers: bool,
    /// Its sound doesn't play here. It does unless turned off.
    quiet: bool,
    /// Mb/s, 0 for automatic.
    limit: u32,
    /// The screens it offered when last connected, as bits, 0 for not known.
    screens: u32,
    /// Its own monitors then, and the id of the one to show, empty for the main one.
    monitors: Vec<Monitor>,
    monitor: String,
    /// The launchers it had then or when last asked, as id and name, and the id of the one to
    /// start in, empty for the desktop.
    launchers: Vec<(String, String)>,
    start: String,
    /// Up to four other addresses it has answered at, newest last. `address`
    /// stays the one it was paired at.
    worked: Vec<String>,
    /// A Mac, where a hardware keyboard's Ctrl is Command unless `control`.
    mac: bool,
    control: bool,
    /// Windows, whose lock screen this phone can be let into (Locked.kt).
    windows: bool,
    /// Its apps may open this microphone while they listen.
    microphone: bool,
}
impl Computer {
    fn greeter_only(&self) -> bool {
        self.mac || !self.windows && laminar_live::locked::greeter_only(&self.saved)
    }
    fn offered(&self) -> u32 {
        if self.screens & 7 == 0 { 7 } else { self.screens & 7 }
    }
    /// A choice it doesn't offer gives way to the default, or the first it does.
    /// One that offered only its own screen is asked for the choice all the same:
    /// it may have been updated since, and otherwise shows its own screen anyway.
    fn screen(&self) -> u32 {
        let saved = self.screen.unwrap_or(DEFAULT_SCREEN);
        if self.offered() == 2 {
            return saved;
        }
        let first = [saved, DEFAULT_SCREEN, 0, 1, 2];
        first.into_iter().find(|s| self.offered() & (1 << s) != 0).unwrap_or(DEFAULT_SCREEN)
    }
    fn title(&self) -> &str {
        [&self.nickname, &self.name, &self.address].into_iter().find(|s| !s.is_empty()).map_or("", |s| s)
    }
    /// The Screen choices (monitors::choices), and the one set. A long name is cut
    /// to 16 characters in More, as on every viewer.
    fn choices(&self, cut: bool) -> (Vec<monitors::Choice>, u32) {
        let mut name = self.title().to_owned();
        if cut && name.chars().count() > 16 {
            name = name.chars().take(15).chain(['…']).collect();
        }
        let now = monitors::now(self.screen(), &self.monitors, &self.monitor);
        (monitors::choices(self.offered(), &self.monitors, &name), now)
    }
    fn choose(&mut self, value: u32) {
        if let Some(id) = monitors::id(&self.monitors, value) {
            self.monitor = id.into();
        }
        self.screen = Some(if value < monitors::MONITOR { value } else { 1 });
    }
    /// The desktop too when the launcher chosen is gone there.
    fn start(&self) -> &str {
        self.launchers.iter().find(|l| l.0 == self.start).map_or("", |l| &l.0)
    }
}
fn load(dir: &Path) -> Vec<Computer> {
    fs::read(dir.join("computers.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
// Only the native caller receives the temporary credential. Never put it in a page's JSON.
#[unsafe(no_mangle)]
extern "C" fn android_login(dir: *const c_char, address: *const c_char, prompt: bool, out: *mut c_char, room: usize) -> i32 {
    let address = string(address);
    let Some(c) = load(Path::new(&string(dir))).into_iter().find(|c| c.address == address) else { return 0 };
    use laminar_live::locked::{live_locked_mac, live_locked_prompt};
    let get = if prompt { live_locked_prompt } else { live_locked_mac };
    unsafe { get(c.saved.as_ptr(), c.saved.len(), out, room) }
}

fn store(dir: &Path, list: &[Computer]) -> Result<()> {
    let new = dir.join("computers.new");
    let mut file = fs::File::create(&new)?;
    file.write_all(&serde_json::to_vec(list)?)?;
    file.sync_all()?; // or the new name may stand on an empty file after a crash
    Ok(fs::rename(new, dir.join("computers.json"))?)
}

/// What Kotlin shows: `connecting`, `words`, `streaming`, `reconnecting`,
/// `lost` or `ended`, and the six words, the computer's name or what failed.
#[derive(Serialize, Clone, Default)]
struct State {
    /// The computer's.
    address: String,
    phase: &'static str,
    text: String,
    /// A picture has been shown, so the stream stays on screen.
    streamed: bool,
    /// See `reason`.
    why: &'static str,
    /// The offer stays under the open page, including during a dial.
    offer: bool,
    #[serde(flatten)]
    prompt: retry::Prompt,
    /// Which try to reconnect may look for the login window, and which dial of it.
    seek: usize,
    turn: u32,
    /// Something to show once. Reading the state takes it.
    notice: String,
    /// Files and images on their way, and files copied there that can be
    /// saved here: their number and what they are.
    copying: String,
    waiting: Option<(u32, String)>,
    #[serde(flatten)]
    strip: Strip,
    desk: bool,
    /// Identifies the stream a Take control press belongs to.
    stream: usize,
}
/// What the strip and its panel show. Lengths are in dp.
#[derive(Serialize, Clone, Default)]
struct Strip {
    #[serde(skip)]
    picture: [f32; 4],
    zoomed: bool,
    /// It made a screen for this phone, and can bring a window there.
    here: bool,
    /// The computer takes what is copied or chosen here.
    copies: bool,
    direct: bool,
    /// Its sound doesn't play here.
    quiet: bool,
    mac: bool,
    greeter: bool,
    windows: bool,
    /// Whose menu it is, and the spots it has no keys for.
    menu: String,
    without: Vec<&'static str>,
    /// 1 locked, 2 a permission prompt is up.
    locked: u32,
    admin_front: bool,
    controlling: bool,
    admin_waiting: bool,
    administrator: String,
    /// The computer has a Laminar microphone, it is switched on, and it is
    /// open: on a computer that can tell, only while an app there listens.
    mic: [bool; 3],
    /// Dictating or not, if the computer offers it, and the words it heard
    /// and hasn't typed yet.
    dictating: Option<bool>,
    caption: String,
    modifiers: [u16; 2],
    rtt: u32,
    /// Pictures shown and Mb/s received in the last second, for More's header.
    fps: u32,
    mbps: f32,
    /// The bandwidth cap (Mb/s, 0 automatic), the screen shown and the
    /// choices offered, for More's rows.
    limit: u32,
    screen: u32,
    screens: Vec<monitors::Choice>,
    /// The rule every viewer shares: 2 well, 1 slowing, 0 in trouble.
    health: u8,
    height: u32,
}
type Shared = Arc<Mutex<State>>;
fn tell(state: &Mutex<State>, notice: impl Into<String>) {
    state.lock().unwrap().notice = notice.into();
}
fn say(state: &Mutex<State>, phase: &'static str, text: impl Into<String>) {
    let mut s = state.lock().unwrap();
    s.seek = 0;
    (s.phase, s.text, s.why) = (phase, text.into(), "");
}
enum Event {
    /// The stream's window, or none while the app is away, and its pixels
    /// to one unit of touch.
    Window(*mut c_void, f32),
    /// As `Touch::feed` takes them.
    Touch(i32, Vec<TouchPoint>, f64),
    Key(u16, bool),
    /// A key of a hardware keyboard, and `Touch::mouse`.
    Press(u16, bool),
    /// A key on the key row (an Apple key) goes down or up.
    Hold(u16, bool),
    /// A shortcut of the person's own: its keys pressed together.
    Combo(Vec<u16>),
    /// A spot of the quick menu that presses keys there (`ring::keys`).
    Spot(String),
    Mouse(TouchPoint, u16, XY, f64),
    Set(i32, i32),
    /// How much of the window's top the camera takes, and how much of its
    /// foot the keyboard covers.
    Covered(f32, f32),
    /// True after signing in from the login window.
    Again(bool),
    /// It answered for this try and this pairing.
    Login(usize, Vec<u8>),
    Control(usize, Option<Locked>),
    Stop,
}
// The window is a counted reference that moves to the session's thread.
unsafe impl Send for Event {}

#[derive(Deserialize)]
struct Request {
    dir: PathBuf,
    address: String,
    name: String,
    /// Where to try it, best first. What announces itself on a network can be
    /// an impostor, so the address it was paired at is always one of them.
    routes: Vec<String>,
    /// `NEW_CODE`: this phone shows one.
    code: String,
    /// What the computer calls this phone.
    device: String,
    person_key: Option<String>,
    /// The screen in pixels, and its pixels to a dp.
    width: f32,
    height: f32,
    density: f32,
    larger: bool,
    /// Its decoders take the desktop at 2x too, both ways up (`sharp` in Main.kt).
    sharp: bool,
    /// Pictures a second, 0 for automatic.
    rate: u32,
    logs: bool,
    av1: bool,
}
/// Why a stream stopped without failing.
enum End {
    /// The person ended it.
    Done,
    /// The app was left.
    Left,
    /// The phone was turned, so the desktop's shape changes.
    Turned,
    /// A dial beside the silent session connected, and takes over from it.
    Fresh(Box<Fresh>),
    /// Another screen (0) or bandwidth (1) was chosen in More: kept, and
    /// taken up by connecting again.
    Chose(u8, u32),
    /// The stream went silent, and the Mac's login window answers: nobody is
    /// signed in there. With the pairing that looked.
    SignedOut(Vec<u8>),
}
/// The next `State::seek`.
fn next_seek() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    NEXT.fetch_add(1, Relaxed)
}
/// A new session, its pairing, and the route it took.
type Fresh = (Dialed, Vec<u8>, usize);
/// What outlives one connection.
struct Held {
    plane: Rc<Plane>,
    touch: Touch,
    density: f32,
    top: f32,
    covered: f32,
    /// When the window went, as the app does when the person leaves it.
    gone: f64,
    /// When the computer was last heard, and what it had sent.
    heard: (f64, u64),
    larger: bool,
    sharp: bool,
    quiet: bool,
    /// Whose menu it is: started in Steam, a computer has another.
    menu: String,
    dictating: bool,
    /// The session owns this clone until it has detached it from Live.
    control: Option<Locked>,
    /// The microphone's switch for a computer that says when its apps listen.
    microphone: bool,
}
impl Held {
    /// Takes a change of the window or the keyboard, and returns the rest.
    fn take(&mut self, e: Event) -> Option<Event> {
        match e {
            Event::Window(window, density) => {
                self.plane.1.set(unsafe { plane_window(self.plane.0, window) });
                self.density = density;
                self.gone = uptime();
            }
            Event::Covered(top, height) => (self.top, self.covered) = (top, height),
            e => return Some(e),
        }
        self.fit();
        None
    }
    fn fit(&mut self) {
        let window = size(&self.plane);
        let units = XY { x: window.x / self.density, y: window.y / self.density };
        self.touch.resize(units, self.covered / self.density);
    }
    /// Where the whole of a picture this large starts: in the middle, as on
    /// every phone, and over the keyboard at the top, clear of the camera if
    /// there is room.
    fn place(&self, w: u32, h: u32) -> f32 {
        let window = size(&self.plane);
        let high = h as f32 * (window.x / w as f32).min(window.y / h as f32);
        let middle = (window.y - high) / 2.;
        if self.covered > 0. { self.top.min(middle) } else { middle }
    }
    /// The desktop to ask for, by the rule every viewer without a mouse shares.
    fn desktop(&self, window: XY) -> [u32; 3] {
        let [w, h, scale] = asked(window, self.density, self.larger);
        [w, h, if self.sharp { scale } else { 1 }]
    }
}
/// That desktop in points, with the scale to ask for beside them: a host that
/// draws at 2x doubles them, any other gives text that can be read at 1x.
fn asked(window: XY, density: f32, larger: bool) -> [u32; 3] {
    let [w, h, d] = [window.x, window.y, density].map(f64::from);
    let d = laminar_live::fit::desktop(w / d, h / d, d, larger);
    let [w, h] = [d.width, d.height].map(|v| v / d.scale / 8 * 8);
    // 2x adds nothing on a screen that has no more pixels than that.
    [w, h, if window.x > w as f32 { d.scale } else { 1 }]
}

/// Why a session is over, for the words on the Lost screen.
fn reason(cause: &str, streamed: bool) -> &'static str {
    match cause {
        laminar_live::TAKEN_OVER => "taken",
        laminar_live::DISCONNECTED => "ended",
        laminar_live::REMOVED => "removed",
        _ if cause.ends_with(laminar_live::FORGOTTEN) => "removed",
        _ if cause.ends_with(laminar_live::BUSY) => "busy",
        _ if streamed => "dropped",
        _ => "unreachable",
    }
}
fn session(r: Request, events: mpsc::Receiver<Event>, state: &Shared) -> Result<()> {
    let mut computers = load(&r.dir);
    let mut computer = computers
        .iter()
        .position(|c| c.address == r.address)
        .map_or(Computer { address: r.address.clone(), ..Default::default() }, |i| {
            computers.remove(i)
        });
    if !r.code.is_empty() {
        computer.saved.clear(); // A typed code pairs again.
    }
    // Known before connecting, so that a first connect is logged too.
    let logs = r.dir.join("logs");
    fs::create_dir_all(&logs)?;
    laminar_live::set_logs(r.logs);
    laminar_live::logs::folder(&logs);
    let handle = unsafe { plane_new() };
    ensure!(!handle.is_null(), "{}", tr!("This phone can’t draw the picture."));
    let plane = Rc::new(Plane(handle, Cell::new(false)));
    let touch = Touch::default();
    let (density, larger, sharp) = (r.density, r.larger, r.sharp);
    let mut held = Held {
        plane,
        touch,
        density,
        top: 0.,
        covered: 0.,
        gone: 0.,
        heard: (0., 0),
        larger,
        sharp,
        quiet: false,
        menu: String::new(),
        dictating: false,
        microphone: false,
        control: None,
    };
    let mut display = held.desktop(XY { x: r.width, y: r.height });
    // A person's own connect takes the session from another device. The
    // automatic ones after it do not.
    let (mut person, mut streamed, mut tries) = (true, false, 0);
    let (mut since, mut restarting) = (uptime(), f64::MIN);
    // It didn't answer the person's connect and was sent the packet that wakes it.
    let mut waking = false;
    let mut after_sign_in = false;
    // The route in use, the dials that failed since one worked, and why.
    let (mut route, mut failed, mut told) = (0, 0, String::new());
    let mut fresh = None;
    loop {
        let code = if computer.saved.is_empty() { &*r.code } else { "" };
        let (screen, start) = (computer.screen(), computer.start().to_owned());
        held.menu = format!("{}{}", computer.address, if start == ring::STEAM { " steam" } else { "" });
        let monitor = monitors::chosen(&computer.monitors, &computer.monitor).to_owned();
        let (routes, speakers, limit) = (r.routes.clone(), computer.speakers, computer.limit);
        let person_key = r.person_key.clone();
        let dial = move |at: usize, code: &str, saved: &mut Vec<u8>, person| {
            Viewer::dial(
                &routes[at % routes.len()],
                code,
                saved,
                Some(display),
                screen,
                speakers,
                limit * 1_000_000,
                Some(r.rate),
                person,
                &start,
                &monitor,
                compare,
                r.av1,
                #[cfg(target_os = "android")]
                person_key.clone(),
            )
        };
        let before = computer.saved.clone();
        let dialed = if let Some((dialed, saved, at)) = fresh.take() {
            (computer.saved, route) = (saved, at);
            Ok(dialed)
        } else {
            dial(route, code, &mut computer.saved, person)
        };
        if before != computer.saved { state.lock().unwrap().prompt.pairing_changed(); }
        let mut signed_out = false;
        let error = match dialed {
            Ok(dialed) => {
                let mut viewer = dialed.viewer(Box::new(Decoder(held.plane.clone(), r.av1)));
                computer.name = viewer.name().into();
                computer.screens = viewer.screens();
                computer.monitors = viewer.monitors().to_vec();
                computer.launchers = Viewer::startable(viewer.launchers().to_vec(), &computer.launchers, &computer.start);
                computer.mac = viewer.mac_host();
                computer.windows = viewer.windows_host();
                held.touch.mac_keys = computer.mac && !computer.control;
                let at = &r.routes[route % r.routes.len()];
                if *at != computer.address && !computer.worked.contains(at) {
                    computer.worked.push(at.clone());
                    let old = computer.worked.len().saturating_sub(4);
                    computer.worked.drain(..old);
                }
                let list = [&[computer.clone()], &computers[..]].concat();
                store(&r.dir, &list)?;
                viewer.log_frames(&logs);
                (person, streamed, failed, waking) = (false, true, 0, false);
                after_sign_in = false;
                told.clear();
                {
                    let mut s = state.lock().unwrap();
                    s.stream = next_seek();
                    s.prompt.new_session();
                    s.desk = locked::desk(&computer.saved);
                    s.strip = Strip::default();
                    // The stream needs its surface even under the wait sheet.
                    s.streamed = true;
                    (s.phase, s.why) = retry::connected(s.phase, s.why, false);
                    if s.why.is_empty() {
                        s.seek = 0;
                        s.text = computer.title().into();
                    }
                }
                // Silent for 15 s, it dials again beside this session, by every
                // route in turn, as every viewer does.
                let (saved, next) = (std::sync::Arc::new(std::sync::Mutex::new(computer.saved.clone())), AtomicUsize::new(route));
                let current = saved.clone();
                let mut redial = Redial::new(move || {
                    let (at, mut saved) = (next.fetch_add(1, Relaxed), saved.lock().unwrap().clone());
                    dial(at, "", &mut saved, false).map(|dialed| (dialed, saved, at))
                });
                held.quiet = computer.quiet;
                held.microphone = computer.microphone;
                let choices = (computer.limit, computer.choices(true));
                let greeter = computer.greeter_only();
                // More's Sound, remembered for this computer at once.
                let mut keep = |quiet, verified: Option<Vec<u8>>| {
                    if let Some(bytes) = verified {
                        if !load(&r.dir).iter().any(|c| c.address == computer.address && c.saved == computer.saved) {
                            return Ok(());
                        }
                        current.lock().unwrap().clone_from(&bytes);
                        if computer.saved != bytes { state.lock().unwrap().prompt.pairing_changed(); }
                        computer.saved = bytes;
                    }
                    let now = Computer { quiet, ..computer.clone() };
                    store(&r.dir, &[&[now], &computers[..]].concat())
                };
                let end = stream(
                    &mut viewer,
                    &mut held,
                    &mut display,
                    &events,
                    state,
                    &mut redial,
                    choices,
                    greeter,
                    &current,
                    &mut keep,
                );
                // Every return from stream, including errors and a fresh dial.
                if held.control.is_some() {
                    live_locked_control(viewer.live(), None);
                    held.control = None;
                }
                {
                    let mut s = state.lock().unwrap();
                    s.stream = 0;
                    s.prompt.leave_desk();
                }
                computer.quiet = held.quiet;
                unsafe {
                    sound_stop();
                    sound_deaf();
                    plane_rest(held.plane.0);
                }
                if computer.microphone != held.microphone {
                    computer.microphone = held.microphone;
                    store(&r.dir, &[&[computer.clone()], &computers[..]].concat())?;
                }
                restarting = f64::MIN;
                match end {
                    Ok(End::Done) => return Ok(()),
                    Ok(End::Turned) => continue,
                    Ok(End::Chose(what, value)) => {
                        if what == 1 {
                            computer.limit = value;
                        } else {
                            computer.choose(value);
                        }
                        store(&r.dir, &[&[computer.clone()], &computers[..]].concat())?;
                        say(state, "reconnecting", computer.title());
                        continue;
                    }
                    Ok(End::Fresh(session)) => {
                        fresh = Some(*session);
                        continue;
                    }
                    Ok(End::Left) if state.lock().unwrap().why == "asking" => Some(anyhow!(laminar_live::ASKING)),
                    Ok(End::Left) => None,
                    Ok(End::SignedOut(saved)) => {
                        signed_out = saved == computer.saved;
                        Some(anyhow!("no one is signed in there"))
                    }
                    // The host may have ended it for the dial on its way.
                    Err(e) => {
                        let cause = format!("{e:#}");
                        let dial = redial.take().filter(|_| {
                            cause != laminar_live::ASKING && reason(&cause, true) == "dropped"
                        });
                        fresh = dial.and_then(|dial| dial.recv().ok()?.ok());
                        if fresh.is_some() {
                            continue;
                        }
                        Some(e)
                    }
                }
            }
            // A pairing that failed is over.
            Err(e) if computer.saved.is_empty() => {
                bail!(viewer::unpaired(&format!("{e:#}"), &r.routes[0], &r.name))
            }
            Err(e) => {
                (route, failed) = (route + 1, failed + 1);
                Some(e)
            }
        };
        let mut cause = error.map_or(String::new(), |e| format!("{e:#}"));
        // Of one try of every route, the answer that says most counts.
        let says = |c: &str| ["removed", "busy"].iter().position(|w| *w == reason(c, false));
        if says(&told) > says(&cause) {
            cause = told;
        }
        let more = failed % r.routes.len() != 0;
        told = if more { cause.clone() } else { String::new() };
        let now = uptime();
        if cause == laminar_live::RESTARTING {
            restarting = now;
        }
        let quick = now - restarting < 30.;
        let asking = cause == laminar_live::ASKING;
        // A handshake followed by the same refusal is still the original
        // wait. A different result (even before a handshake) starts its own.
        let previous = state.lock().unwrap().why;
        if failed == 0 || previous == "asking" {
            (since, tries) = retry::ended(previous, asking, since, tries, now);
        }
        let why = reason(&cause, streamed);
        let after_greeter = after_sign_in && computer.greeter_only();
        if !after_greeter && person && !streamed && !waking && laminar_live::wake::silent(&cause) {
            waking = laminar_live::wake::start(&computer.saved, None);
            if waking {
                since = now;
                for by in computers.iter().filter(|c| !c.saved.is_empty()) {
                    laminar_live::wake::start(&computer.saved, Some((by.address.clone(), by.saved.clone())));
                }
            }
        }
        let patience = match why {
            // A Mac can take a full minute to start the ordinary host.
            "unreachable" | "dropped" if after_greeter => 90.,
            "unreachable" if waking => laminar_live::wake::PATIENCE.as_secs_f64(),
            "busy" => laminar_live::BUSY_GRACE.as_secs_f64(),
            _ if quick => 30.,
            "dropped" => f64::from(laminar_live::REDIAL_FOR_MS) / 1000.,
            "unreachable" => 5.,
            _ => 0.,
        };
        let mut lost = if asking {
            let mut s = state.lock().unwrap();
            s.offer |= s.prompt.answering;
            retry::prompt_sheet(s.offer || s.prompt.refused, now - since)
        } else {
            signed_out || now - since >= patience && !more
        };
        // Only at sign-in: a PC's door answers all the time, so it says nothing about a
        // connection that broke off for a moment.
        let seek = why == "dropped" && !asking && !after_sign_in && computer.greeter_only();
        let phase = match () {
            () if lost => "lost",
            () if streamed => "reconnecting",
            () if waking => "waking",
            () => "connecting",
        };
        {
            let mut s = state.lock().unwrap();
            if !asking {
                s.offer = false;
            }
            let shown = match () {
                () if signed_out => "signedOut",
                () if asking => "asking",
                () => why,
            };
            (s.phase, s.why, s.streamed) = (phase, shown, streamed);
            if asking && !lost {
                // Look during the pause, before the next dial.
                if s.seek == 0 {
                    s.seek = next_seek();
                }
                s.turn = tries;
            } else if lost || !seek {
                s.seek = 0;
            }
            // The first dial may never reach the stream that fills these in.
            s.desk = locked::desk(&computer.saved);
            s.strip.greeter = computer.greeter_only();
            (s.strip.mac, s.strip.windows) = (computer.mac, computer.windows);
            let title = computer.title();
            s.text = if title.is_empty() { &r.address } else { title }.into();
        }
        // Only the open prompt page pauses these retries, not its offer.
        let mut next = now + retry::delay(asking, more, quick || waking, after_greeter || why == "dropped", tries);
        tries += 1;
        loop {
            if asking && !lost && retry::prompt_sheet(false, uptime() - since) {
                lost = true;
                let mut s = state.lock().unwrap();
                (s.seek, s.phase) = (0, "lost");
            }
            let visible = held.plane.1.get() || !streamed;
            let ready = uptime() >= next && retry::ready(visible, lost, asking, state.lock().unwrap().prompt.answering);
            if ready && !seek {
                break;
            }
            // On a change of route there is no pause, but the login window may
            // already have answered during the dial.
            let wait = if ready { Duration::ZERO } else { Duration::from_millis(50) };
            let e = match events.recv_timeout(wait) {
                Ok(e) => e,
                Err(mpsc::RecvTimeoutError::Timeout) if ready => {
                    let mut s = state.lock().unwrap();
                    if s.seek == 0 {
                        s.seek = next_seek();
                    }
                    s.turn = tries;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Ok(()), // Another session took this one's place.
            };
            let was = held.plane.1.get();
            match held.take(e) {
                Some(Event::Stop) => return Ok(()),
                Some(Event::Login(seek, saved)) if seek != 0 && saved == computer.saved => {
                    let mut s = state.lock().unwrap();
                    if s.seek == seek {
                        (s.seek, s.phase, s.offer) = (0, "lost", asking);
                        if !asking { s.why = "signedOut"; }
                        lost = true;
                    }
                }
                Some(Event::Again(_)) if asking => next = uptime(),
                Some(Event::Again(signed_in)) => {
                    after_sign_in = signed_in;
                    (person, since, tries, failed, waking) = (true, uptime(), 0, 0, false);
                    let mut s = state.lock().unwrap();
                    s.seek = 0;
                    s.phase = if streamed { "reconnecting" } else { "connecting" };
                    break;
                }
                Some(Event::Set(0, on)) => held.touch.direct = on != 0,
                None if !asking && !was && held.plane.1.get() => since = uptime(),
                _ => {}
            }
        }
    }
}

/// Android's clock for touches, in seconds.
fn uptime() -> f64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
}

fn size(plane: &Plane) -> XY {
    let (mut across, mut down) = (0, 0);
    unsafe { plane_size(plane.0, &mut across, &mut down) }
    XY { x: across as f32, y: down as f32 }
}

fn stream(
    viewer: &mut Viewer,
    held: &mut Held,
    display: &mut [u32; 3],
    events: &mpsc::Receiver<Event>,
    state: &Shared,
    redial: &mut Redial<Fresh>,
    (limit, (screens, screen)): (u32, (Vec<monitors::Choice>, u32)),
    greeter: bool,
    current: &Mutex<Vec<u8>>,
    keep: &mut dyn FnMut(bool, Option<Vec<u8>>) -> Result<()>,
) -> Result<End> {
    let Touch { direct, mac_keys, .. } = held.touch;
    held.touch = Touch::default();
    (held.touch.direct, held.touch.mac_keys) = (direct, mac_keys);
    held.fit();
    if std::mem::take(&mut held.dictating) {
        tell(state, tr!("Dictation stopped: the connection ended"));
    }
    let mut caption = String::new();
    PHYSICAL.store(viewer.physical_keys(), Relaxed);
    let (w, h) = viewer.size();
    let mut base = vec![0; (w * h * 4) as usize];
    let mut unused = base.clone();
    let mut s = Sample::default();
    let (mut drawn, mut dirty, mut updated, mut at, mut sprite) = (false, false, false, None, None);
    let (mut tick, mut turned) = (-1., f64::MAX);
    // The phone moved to another network than this session's, as from Wi-Fi
    // to mobile.
    let mut moved = false;
    let (mut pcm, mut played) = ([0.; 960], 480);
    held.heard = (uptime(), 0);
    // Turned off later it plays silence, or it would come back late.
    let mut plays = !held.quiet;
    let (mut told, mut strip) = (0., Strip::default());
    // The microphone's switch, and whether an app there listens, if it can tell.
    let mut used = viewer.listening();
    let (mut mic, mut explained) = (used.is_some() && held.microphone, false);
    // Since when, the bytes then, and the pictures since: More's numbers.
    let (mut second, mut shown) = ((uptime(), 0u64), 0u32);
    let (mut fps, mut mbps) = (0, 0.);
    // When a silent Mac's login window is looked for again.
    let mut looked = 0.;
    // How far the picture is raised from the middle, in dp.
    let mut lift = 0.;
    let mut polled = 0.;
    let mut asking = state.lock().unwrap().why == "asking";
    let stream = state.lock().unwrap().stream;
    let mut desktop = None;
    loop {
        unsafe { libc::eventfd_read(*BELL, &mut 0) };
        for e in events.try_iter() {
            dirty = true;
            let Some(e) = held.take(e) else { continue };
            let touch = &mut held.touch;
            match e {
                Event::Touch(kind, mut points, time) => {
                    points.iter_mut().for_each(|p| p.y += lift);
                    pulse(touch.feed(viewer.live(), kind, &points, time)?, strip.picture);
                    tick = touch.next(time);
                }
                Event::Login(seek, saved) => {
                    let mut s = state.lock().unwrap();
                    if seek != 0 && s.seek == seek {
                        if !asking { return Ok(End::SignedOut(saved)); }
                        if saved == *current.lock().unwrap() {
                            (s.seek, s.phase, s.offer) = (0, "lost", true);
                        }
                    }
                }
                Event::Control(id, link) if id == stream => {
                    if link.is_none() || s.controlling != 0 && s.locked != 1 {
                        ensure!(live_locked_control(viewer.live(), link.as_ref()) >= 0, "input failed");
                        held.control = link;
                    }
                }
                Event::Key(key, special) => touch.key(viewer.live(), key, special)?,
                Event::Press(key, down) => touch.press(viewer.live(), key, down)?,
                Event::Combo(keys) => {
                    viewer.combo(&keys);
                }
                Event::Spot(id) => {
                    viewer.combo(ring::keys(&id, viewer.mac_host(), viewer.windows_host()));
                    if id == "search" {
                        touch.look_at_search();
                        dirty = true;
                    }
                }
                Event::Hold(key, down) => {
                    touch.hold(viewer.live(), key, down, PHYSICAL.load(Relaxed))?
                }
                Event::Mouse(mut p, buttons, turned, time) => {
                    p.y += lift;
                    touch.mouse(viewer.live(), p, buttons, turned, time)?;
                    tick = touch.next(time);
                }
                Event::Set(7, 0) => {
                    // The end of the last word may still wait here.
                    listen(viewer, mic && used != Some(false), held.dictating)?;
                    viewer.dictate(false)?;
                }
                // Spoken words need a focused field on an unlocked computer.
                Event::Set(7, _) if s.locked != 0 || s.controlling == 0 => {
                    tell(state, tr!("Can’t dictate to {name} right now.", name = viewer.name()));
                }
                Event::Set(7, _) => viewer.dictate(true)?,
                Event::Set(12, on) => {
                    held.quiet = on == 0;
                    plays |= !held.quiet;
                    keep(held.quiet, None)?;
                }
                Event::Set(11, _) => viewer.input(Action { kind: 10, ..Default::default() })?,
                Event::Set(what, value) => {
                    match what {
                        5 => touch.release(viewer.live())?,
                        0 => {
                            touch.direct = value != 0;
                            if let Some(p) = touch.pointer.filter(|_| !touch.direct) {
                                live_follow(&mut touch.view, p);
                            }
                        }
                        1 => live_view_reset(&mut touch.view),
                        2 => {
                            mic = value != 0 && viewer.microphone();
                            if used.is_some() {
                                held.microphone = mic;
                            }
                            if mic && used == Some(false) {
                                tell(state, tr!("Your microphone is shared only while an app on {name} uses it.", name = viewer.name()));
                            }
                        }
                        9 => return Ok(End::Chose(1, value.max(0) as u32)),
                        10 => return Ok(End::Chose(0, value.max(0) as u32)),
                        6 => moved = true,
                        _ => touch.modifier(value as u16, what == 4),
                    }
                    if what == 2 && !mic {
                        viewer.speak(&[])?;
                    }
                }
                Event::Stop => return Ok(End::Done),
                _ => {}
            }
        }
        let now = uptime();
        let plane = &held.plane;
        // Turning the phone takes the window for a moment only.
        if !plane.1.get() && held.gone > 0. && now - held.gone > 3. {
            return Ok(End::Left);
        }
        let new = if plane.1.get() { held.desktop(size(plane)) } else { *display };
        turned = if new == *display { f64::MAX } else { turned.min(now + 0.32) };
        if !asking && now >= turned {
            *display = new;
            viewer.resizing();
            return Ok(End::Turned);
        }
        let place = held.place(w, h);
        let (touch, density) = (&mut held.touch, held.density);
        if tick >= 0. && now >= tick {
            pulse(touch.feed(viewer.live(), 4, &[], now)?, strip.picture);
            (tick, dirty) = (touch.next(now), true);
        }
        // Sound tops up on every pass. A phone that can't play goes without.
        let ahead = viewer.sound_ahead(unsafe { sound_kept() } as u32 / 48) as i32 * 48;
        while plane.1.get() && plays {
            if played == 480 {
                viewer.audio(&mut pcm)?;
                if held.dictating || held.quiet {
                    pcm.fill(0.); // or the microphone hears the computer
                }
                played = 0;
            }
            let n = unsafe { sound_play(pcm[played * 2..].as_ptr(), (480 - played) as _, ahead) };
            if n <= 0 {
                break;
            }
            played += n as usize;
        }
        if now >= polled {
            polled = now + 0.007;
            viewer.controllers(&mut Pads);
        }
        viewer.mic_switch(mic);
        // An app there began or stopped listening: open or close at once. Not
        // while Laminar is away: Android 11 shows no sign of an open microphone.
        let listening = viewer.listening();
        if listening != used {
            (used, dirty) = (listening, true);
            if mic && used == Some(true) && !std::mem::replace(&mut explained, true) {
                tell(state, tr!("{name} is using your microphone.", name = viewer.name()));
            }
        }
        listen(viewer, mic && used != Some(false) && held.plane.1.get(), held.dictating)?;
        while let Some((heard, text)) = viewer.heard() {
            held.dictating = heard != 0;
            caption = match heard {
                0 if text.is_empty() => text,
                0 => {
                    tell(state, text);
                    String::new()
                }
                // While the computer loads the recognizer it keeps the sound.
                1 => tr!("Getting ready…").into(),
                _ if text.is_empty() => "Listening…".into(),
                _ => text,
            };
        }
        if now >= told {
            told = now + 0.05;
            let (rtt, bytes, felt) = viewer.link();
            if bytes != held.heard.1 {
                held.heard = (now, bytes);
            }
            // Silence says so at once. The same session goes on if it was short.
            let silent = now - held.heard.0;
            // One whose network the phone has left can't, so a new one starts
            // once the host would take it, at 3 s.
            let stranded = moved && viewer.silent_ms() >= 3_000;
            let heard = viewer::Heard { recovering: viewer.recovering() || stranded, ..viewer.redial_state() };
            if !asking && let Some(fresh) = redial.poll_heard(heard) {
                viewer.abandon(); // the new session replaces it: no Leave
                return Ok(End::Fresh(Box::new(fresh)));
            }
            if !asking {
                let mut s = state.lock().unwrap();
                s.phase = if silent > 2.5 { "reconnecting" } else { "streaming" };
                // When someone signs out, the greeter answers long
                // before this session is given up.
                if silent <= 2.5 || !greeter {
                    s.seek = 0;
                } else if now >= looked {
                    looked = now + 1.;
                    if s.seek == 0 {
                        s.seek = next_seek();
                    }
                    s.turn = s.turn.wrapping_add(1);
                }
            }
            if now - second.0 >= 1. {
                let span = now - second.0;
                fps = (f64::from(shown) / span).round() as u32;
                mbps = (bytes.saturating_sub(second.1) as f64 * 8. / span / 1e6) as f32;
                (second, shown) = ((now, bytes), 0);
            }
            let window = held.control.as_ref().and_then(Locked::window);
            strip = Strip {
                picture: strip.picture,
                zoomed: touch.view.zoom > 1.,
                here: viewer.windows_host()
                    && matches!(screen, 0 | 2)
                    && !viewer.screen_failed()
                    && s.controlling != 0,
                copies: s.takes_copies != 0,
                direct: touch.direct,
                quiet: held.quiet,
                mac: viewer.mac_host(),
                greeter,
                windows: viewer.windows_host(),
                menu: held.menu.clone(),
                without: ["windows", "search", "dictate"].into_iter().filter(|&id| if id == "dictate" { !viewer.dictation() } else { !ring::has(id, viewer.mac_host(), viewer.windows_host()) }).collect(),
                admin_front: s.admin_front != 0 && s.controlling != 0,
                controlling: s.controlling != 0,
                admin_waiting: window == Some(None),
                administrator: window.flatten().unwrap_or_default(),
                locked: if viewer.windows_host() { s.locked } else { 0 },
                mic: [viewer.microphone(), mic, mic && used != Some(false)],
                dictating: viewer.dictation().then_some(held.dictating),
                caption: caption.clone(),
                modifiers: touch.modifiers(),
                rtt: rtt.round() as u32,
                fps,
                mbps,
                limit,
                screen,
                screens: screens.clone(),
                health: if silent > 2.5 { 0 } else { felt },
                height: h,
            };
            let mut state = state.lock().unwrap();
            state.strip = strip.clone();
            // A prompt answered between sessions has no falling edge here.
            // As on the other viewers, give the new session time to report it.
            desktop = (drawn && s.locked == 0).then(|| desktop.unwrap_or(now));
            if desktop.is_some_and(|since| now - since > 1.) { state.prompt.refused = false; }
        }
        if let Some(bytes) = laminar_live::locked::verified(viewer.live()) {
            let _ = keep(held.quiet, Some(bytes));
        }
        if viewer.step()? {
            let previous = s.locked;
            let controlling = s.controlling != 0;
            if viewer.layers(&mut base, &mut unused, &mut s)? {
                if s.opaque_movie == 0 {
                    unsafe { plane_pixels(plane.0, false, w as _, h as _, base.as_ptr()) }
                }
                (drawn, dirty, updated) = (true, true, true);
                shown += 1;
            }
            let lost_control = controlling && s.controlling == 0;
            if lost_control || s.locked != previous {
                let mut state = state.lock().unwrap();
                state.prompt.report(previous, s.locked, lost_control);
                state.strip.locked = s.locked;
                state.strip.controlling = s.controlling != 0;
            }
            if held.control.is_some() && (s.locked == 1 || s.controlling == 0) {
                ensure!(live_locked_control(viewer.live(), None) >= 0, "input failed");
                held.control = None;
            }
            if let Some((shape, pixels)) = viewer.cursor() {
                unsafe {
                    plane_pixels(
                        plane.0,
                        true,
                        shape.width as _,
                        shape.height as _,
                        pixels.as_ptr(),
                    )
                }
                (sprite, dirty) = (Some(shape), true);
            }
            touch.follow(viewer.live());
        }
        dirty |= at != touch.pointer;
        at = touch.pointer;
        if !dirty || !drawn || !plane.1.get() {
            let touch = if tick >= 0. { tick } else { f64::MAX };
            let pads = if PADS.lock().unwrap().iter().any(Option::is_some) { polled } else { f64::MAX };
            // The second socket can change the bar on a still desktop.
            let until = if held.control.is_some() { told } else { f64::MAX };
            viewer.rest([*BELL, -1], Duration::from_secs_f64((touch.min(pads).min(until) - uptime()).clamp(0., 1.)));
            continue;
        }
        let window = size(plane);
        let view = &mut touch.view;
        live_resize(view, window.x * h as f32 / (window.y * w as f32));
        let scale = live_scale(*view);
        let size = [window.x * scale.x, window.y * scale.y];
        let exact = size == [w as f32, h as f32];
        let mut area = [
            window.x * 0.5 - view.focus.x * size[0],
            window.y * 0.5 - view.focus.y * size[1],
            size[0],
            size[1],
        ];
        let raise = (area[1] - place).max(0.);
        area[1] -= raise;
        lift = f64::from(raise / density);
        strip.picture = area.map(|v| v / density);
        if touch.held {
            felt([MOVED, 0., at.map_or(0., |p| p.x), at.map_or(0., |p| p.y)], strip.picture);
        }
        let pointer = sprite.zip(at).map(|(m, at)| {
            let k = size[0] / m.desktop_w as f32;
            [
                area[0] + at.x * size[0] - k * m.hot_x as f32,
                area[1] + at.y * size[1] - k * m.hot_y as f32,
                k * m.width as f32,
                k * m.height as f32,
            ]
        });
        let pointer = pointer.as_ref().map_or(null(), |p| p.as_ptr());
        let shown = unsafe {
            plane_show(
                plane.0,
                s.opaque_movie == 0,
                s.movie_width > 0,
                area.as_ptr(),
                exact,
                pointer,
            )
        };
        if shown && asking {
            let mut state = state.lock().unwrap();
            // Publish ownership with the first picture. The previous poll
            // may still say view only when a prompt precedes the session.
            state.strip.controlling = s.controlling != 0;
            if s.controlling == 0 || s.locked == 1 { state.prompt.leave_desk(); }
            state.strip.locked = s.locked;
            (state.phase, state.why) = retry::connected(state.phase, state.why, true);
            (state.seek, state.offer) = (0, false);
            asking = false;
        }
        if shown && updated {
            viewer.shown(s.generation, Viewer::now(), 0);
        }
        (dirty, updated) = (false, false);
    }
}

/// The phone's game controllers, as Pads.kt last saw them.
static PADS: Mutex<[Option<Pad>; 4]> = Mutex::new([None; 4]);
struct Pads;
impl Controllers for Pads {
    fn sample(&self, slot: usize) -> Option<Pad> {
        PADS.lock().unwrap()[slot]
    }
    fn rumble(&mut self, slot: usize, strength: u8, ms: u8) {
        PULSES.0.lock().unwrap().push_back([RUMBLE, slot as f32, strength.into(), ms.into()]);
        PULSES.1.notify_one();
    }
    fn feel(&mut self, slot: usize, feel: Feel) {
        // Android gives its one motor's strength, not each motor's.
        if let (1, &[ref motors @ .., ms]) = (feel.kind, &feel.data[..5]) {
            self.rumble(slot, *motors.iter().max().unwrap(), ms);
        }
    }
}

/// The phone's microphone, to the computer's apps, to its dictation, or both.
/// It is open only for them.
fn listen(viewer: &mut Viewer, mic: bool, dictating: bool) -> Result<()> {
    if !mic && !dictating {
        unsafe { sound_deaf() }
        return Ok(());
    }
    let mut voice = [0.; 480];
    while let n @ 1.. = unsafe { sound_hear(voice.as_mut_ptr(), 480) } {
        let voice = &voice[..n as usize];
        if mic {
            viewer.speak(voice)?;
        }
        if dictating {
            viewer.say(voice)?;
        }
    }
    Ok(())
}

/// Pulses for Kotlin: the `Feel` or `MOVED`, the button, and where in dp.
static PULSES: (Mutex<VecDeque<[f32; 4]>>, Condvar) = (Mutex::new(VecDeque::new()), Condvar::new());
/// The pointer moved with a button down.
const MOVED: f32 = 5.;
/// A controller, by its slot, for a strength up to 255 and some milliseconds.
const RUMBLE: f32 = 6.;
fn felt([feel, button, x, y]: [f32; 4], [left, top, w, h]: [f32; 4]) {
    PULSES.0.lock().unwrap().push_back([feel, button, left + x * w, top + y * h]);
    PULSES.1.notify_one();
}
fn pulse(all: Vec<Pulse>, picture: [f32; 4]) {
    for p in all {
        felt([p.feel as i32 as f32, p.button.into(), p.at.x, p.at.y], picture);
    }
}

/// The one session. A window can outlive it, so Kotlin holds no pointer to it.
static SESSION: Mutex<Option<(mpsc::Sender<Event>, Shared)>> = Mutex::new(None);
/// Rung for each event, so that a session at rest takes it at once.
static BELL: LazyLock<i32> = LazyLock::new(|| unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) });
fn send(e: Event) {
    if let Some((events, _)) = &*SESSION.lock().unwrap() {
        let _ = events.send(e);
        unsafe { libc::eventfd_write(*BELL, 1) };
    }
}
/// Clone under Kotlin's gate. No borrowed JNI pointer crosses the queue.
#[unsafe(no_mangle)]
extern "C" fn android_control(stream: usize, link: Option<&Locked>) {
    send(Event::Control(stream, link.cloned()));
}
/// Called on the session's thread while it pairs.
extern "C" fn compare(event: i32, words: *const c_char, _: u32) -> i32 {
    let session = SESSION.lock().unwrap();
    if event == 5 && let Some((_, state)) = &*session {
        say(state, "code", unsafe { CStr::from_ptr(words) }.to_string_lossy());
    }
    i32::from(event != 2 && (event != 5 || session.is_some()))
}
/// Java's UTF-8 has every half of an emoji as three bytes of its own, while
/// Android's runtime gives the usual four for both. This reads either.
fn string(s: *const c_char) -> String {
    let (mut b, mut units) = (unsafe { CStr::from_ptr(s) }.to_bytes(), vec![]);
    while let Some((&first, rest)) = b.split_first() {
        let more = match first { ..0x80 => 0, ..0xE0 => 1, ..0xF0 => 2, _ => 3 }.min(rest.len());
        let start = u32::from(first & [0x7F, 0x1F, 0x0F, 0x07][more]);
        let one = rest[..more].iter().fold(start, |u, b| u << 6 | u32::from(b & 0x3F));
        match u16::try_from(one) {
            Ok(unit) => units.push(unit),
            _ => units.extend(char::from_u32(one).unwrap_or('\u{FFFD}').encode_utf16(&mut [0; 2]).iter()),
        }
        b = &rest[more..];
    }
    String::from_utf16_lossy(&units)
}

// Called from jni.c, all on Kotlin's main thread.
#[unsafe(no_mangle)]
extern "C" fn android_start(request: *const c_char) {
    let r: Request = serde_json::from_str(&string(request)).unwrap();
    let state = Shared::default();
    say(&state, "connecting", "");
    state.lock().unwrap().address = r.address.clone();
    let (events, inbox) = mpsc::channel();
    send(Event::Stop); // One that still runs, or it would go on beside this one.
    *SESSION.lock().unwrap() = Some((events, state.clone()));
    std::thread::spawn(move || {
        viewer::call_me(&r.device);
        let end = session(r, inbox, &state);
        let text = end.err().map_or(String::new(), |e| format!("{e:#}"));
        say(&state, "ended", laminar_live::texts::said(&text));
    });
}
#[unsafe(no_mangle)]
extern "C" fn android_window(window: *mut c_void, density: f32) {
    send(Event::Window(window, density));
}
#[unsafe(no_mangle)]
extern "C" fn android_touch(kind: i32, xy: *const f32, n: i32, time: f64) {
    let points = unsafe { std::slice::from_raw_parts(xy.cast::<[f32; 2]>(), n as usize) };
    let points = points.iter().map(|p| TouchPoint { x: p[0].into(), y: p[1].into() });
    send(Event::Touch(kind, points.collect(), time));
}
#[unsafe(no_mangle)]
extern "C" fn android_key(key: u16, special: bool) {
    send(Event::Key(key, special));
}
/// A key on the key row goes down or up: it stays down while the finger is on it.
#[unsafe(no_mangle)]
extern "C" fn android_hold(key: u16, down: bool) {
    send(Event::Hold(key, down));
}
/// The host takes keys rather than text.
static PHYSICAL: AtomicBool = AtomicBool::new(false);
/// A key by its Linux code. False for one that isn't for the computer.
#[unsafe(no_mangle)]
extern "C" fn android_press(code: u16, down: bool) -> bool {
    if !PHYSICAL.load(Relaxed) {
        return false; // It is typed instead.
    }
    let key = viewer::linux_key(code);
    key.map(|key| send(Event::Press(key, down))).is_some()
}
/// A shortcut's keys (USB usages, modifiers first) pressed together on the
/// computer. False when it takes text instead of keys, so nothing can go.
#[unsafe(no_mangle)]
extern "C" fn android_combo(keys: *const u16, n: i32) -> bool {
    if !PHYSICAL.load(Relaxed) || keys.is_null() || !(1..=8).contains(&n) {
        return false;
    }
    let keys = unsafe { std::slice::from_raw_parts(keys, n as usize) }.to_vec();
    send(Event::Combo(keys));
    true
}
/// The computer's own keys behind a spot of the quick menu; false as above.
#[unsafe(no_mangle)]
extern "C" fn android_spot(id: *const c_char) -> bool {
    let physical = PHYSICAL.load(Relaxed);
    if physical {
        send(Event::Spot(string(id)));
    }
    physical
}
/// The quick menu (core/live/src/ring.rs). `what` with its numbers in dp:
/// 0 new (scale), 1 a finger down (x, y, width, top, bottom, count), 2 it
/// moves (x, y), 3 it lifts (x, y), 4 a mouse there (x, y), 5 open (x, y,
/// width, height, count), 6 open at a side (left, y, width, top, bottom,
/// count), 7 an arrow key (right, down), 8 the next (1 or -1), 9 take, 10 close.
/// Into `out`: the step, the phase, whole, left, closes, count, lit, x, y,
/// out, scale, then each icon's place from the middle; how many there are.
/// 20 the band's outline, 21 a wedge's (its number), 22 the hairlines, 23 the
/// names' middles (height, width of the screen, their widths): points only.
#[unsafe(no_mangle)]
extern "C" fn android_ring(what: i32, a: *const f32, n: usize, out: *mut f32, cap: usize) -> usize {
    static RING: Mutex<Option<Ring>> = Mutex::new(None);
    let (mut all, now) = (RING.lock().unwrap(), uptime());
    let r = all.get_or_insert_with(|| Ring::new(1.));
    let given = if n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(a, n) } };
    let v = |i: usize| given.get(i).copied().unwrap_or(0.);
    let step = match what {
        0 => {
            *r = Ring::new(v(0));
            Step::Nothing
        }
        1 if r.down(v(0), v(1), v(2), v(3), v(4), v(5) as usize) => Step::Opened,
        2 => r.moved(v(0), v(1), now),
        3 => r.up(v(0), v(1), now),
        4 => r.point(v(0), v(1), now),
        5 => {
            r.open(v(0), v(1), v(2), v(3), v(4) as usize);
            Step::Opened
        }
        6 => {
            r.open_side(v(0) != 0., v(1), v(2), v(3), v(4), v(5) as usize);
            Step::Opened
        }
        7 => r.arrow(v(0) as i32, v(1) as i32, now),
        8 => r.turn(v(0) as i32, now),
        9 => r.choose(),
        10 => {
            r.close();
            Step::Nothing
        }
        _ => Step::Nothing,
    };
    let flat = |p: Vec<(f32, f32)>| p.into_iter().flat_map(|(x, y)| [x, y]).collect::<Vec<_>>();
    let told = match what {
        20 => flat(r.band()),
        21 => flat(r.wedge(v(0) as usize)),
        22 => flat(r.borders().into_iter().flat_map(|(a, b)| [a, b]).collect()),
        23 => flat(r.names(given.get(2..).unwrap_or(&[]), v(0), v(1))),
        _ => {
            let yes = |b: bool| f32::from(u8::from(b));
            let mut all = vec![step as u8 as f32, r.phase as u8 as f32, yes(r.whole), yes(r.left), yes(r.closes), r.count.into(), r.lit.into(), r.x, r.y, r.out, r.scale];
            all.extend(flat((0..r.count as usize).map(|i| r.icon(i)).collect()));
            all
        }
    };
    let n = told.len().min(cap);
    unsafe { std::ptr::copy_nonoverlapping(told.as_ptr(), out, n) };
    n
}
#[unsafe(no_mangle)]
extern "C" fn android_mouse(x: f32, y: f32, buttons: i32, across: f32, up: f32, time: f64) {
    let p = TouchPoint { x: x.into(), y: y.into() };
    send(Event::Mouse(p, buttons as u16 & 31, XY { x: across, y: up }, time));
}
/// Sticks are -1 to 1, right and down positive; triggers 0 to 1. No caps: gone.
#[unsafe(no_mangle)]
extern "C" fn android_pad(slot: i32, caps: i32, kind: i32, buttons: i32, axes: &[f32; 6]) {
    let axis = |v: f32| (v * 32767.) as i16;
    PADS.lock().unwrap()[slot as usize & 3] = (caps != 0).then(|| Pad {
        caps: caps as u8,
        kind: kind as u8,
        buttons: buttons as u32,
        lx: axis(axes[0]),
        ly: axis(-axes[1]),
        rx: axis(axes[2]),
        ry: axis(-axes[3]),
        lt: (axes[4] * 255.) as u8,
        rt: (axes[5] * 255.) as u8,
        ..Default::default()
    });
}
#[unsafe(no_mangle)]
extern "C" fn android_covered(top: f32, height: f32) {
    send(Event::Covered(top, height));
}
/// 0 the picture follows the finger, 1 fit, 2 the microphone, 3 a modifier,
/// 4 a modifier tapped twice, 5 lets go of every hardware key and button.
#[unsafe(no_mangle)]
extern "C" fn android_set(what: i32, value: i32) {
    // A press during Viewer::dial must take effect before the next wait.
    if what == 13 || what == 14 {
        if let Some((_, state)) = &*SESSION.lock().unwrap() {
            let mut s = state.lock().unwrap();
            let stream = s.stream;
            if what == 13 { s.prompt.page(value); } else { s.prompt.denied(stream, value); }
        }
        return;
    }
    send(Event::Set(what, value));
}
fn text(value: impl Serialize) -> *mut c_char {
    // Java's UTF-8 differs beyond two bytes, so nothing of the kind goes over.
    let mut all = String::new();
    for c in serde_json::to_string(&value).unwrap().chars() {
        if c.is_ascii() {
            all.push(c);
        } else {
            c.encode_utf16(&mut [0; 2]).iter().for_each(|u| all += &format!("\\u{u:04x}"));
        }
    }
    let all = CString::new(all).unwrap();
    unsafe { libc::strdup(all.as_ptr()) }
}
/// The four waves of the logo as points in 40 by 30, as JSON. jni.c frees it.
#[unsafe(no_mangle)]
extern "C" fn android_mark() -> *mut c_char {
    text(flowmark::WAVES)
}
/// The state as JSON. jni.c frees it.
#[unsafe(no_mangle)]
extern "C" fn android_state() -> *mut c_char {
    let now = SESSION.lock().unwrap().as_ref().map(|s| {
        let mut s = s.1.lock().unwrap();
        let now = s.clone();
        s.notice.clear();
        now
    });
    let mut now = now.unwrap_or_default();
    if now.phase == "streaming"
        && let Some(clip) = viewer::clipboard()
    {
        now.copying = clip.copying(&now.text).unwrap_or_default();
        now.waiting = clip.waiting().map(|t| (t.id, t.says(&now.text)));
    }
    text(now)
}
/// Waits up to a second for the next pulse, as JSON, or null. jni.c frees it.
#[unsafe(no_mangle)]
extern "C" fn android_pulse() -> *mut c_char {
    let all = PULSES.0.lock().unwrap();
    let wait = PULSES.1.wait_timeout_while(all, Duration::from_secs(1), |all| all.is_empty());
    text(wait.unwrap().0.pop_front())
}
#[unsafe(no_mangle)]
extern "C" fn android_again(signed_in: bool) {
    send(Event::Again(signed_in));
}
#[unsafe(no_mangle)]
extern "C" fn android_stop() {
    send(Event::Stop);
    viewer::stop_asking();
    *SESSION.lock().unwrap() = None;
}
/// The new device whose code was scanned last, and how many were.
static SCANNED: Mutex<(u32, Option<Arc<Vouch>>)> = Mutex::new((0, None));
/// Answers a question from a page, and may take a while: see `past::answer`,
/// and some of its own. jni.c frees the reply.
#[unsafe(no_mangle)]
extern "C" fn android_ask(request: *const c_char) -> *mut c_char {
    static PAST: Mutex<Option<(String, past::Past)>> = Mutex::new(None);
    let answer = || -> Result<serde_json::Value> {
        let mut r: serde_json::Value = serde_json::from_str(&string(request))?;
        // Kotlin's JSON has no unsigned numbers, so it holds a session's id as signed.
        let unsign = |id: &mut serde_json::Value| *id = json!(id.as_i64().unwrap_or(0) as u64);
        unsign(&mut r["id"]);
        r["ids"].as_array_mut().into_iter().flatten().for_each(unsign);
        let address = r["address"].as_str().unwrap_or_default();
        match r["op"].as_str() {
            // The pictures a session would have, for this screen both ways up.
            Some("desktop") => {
                let [w, h, density] = ["width", "height", "density"].map(|k| r[k].as_f64().unwrap_or(1.) as f32);
                let size = |x, y| asked(XY { x, y }, density, r["larger"].as_bool() == Some(true));
                let sizes = [size(w, h), size(h, w)].map(|[w, h, scale]| [w * scale, h * scale]);
                return Ok(json!({"sizes": sizes}));
            }
            // The person's language, for the app and for what the core says.
            Some("texts") => {
                return Ok(json!({}));
            }
            // The address to use for what someone typed.
            Some("find") => return Ok(json!({"address": viewer::find(address)})),
            Some("login-seen") => {
                let all = load(Path::new(r["dir"].as_str().unwrap_or_default()));
                if let Some(c) = all.into_iter().find(|c| c.address == address) {
                    send(Event::Login(r["seek"].as_u64().unwrap_or(0) as usize, c.saved));
                }
                return Ok(json!({}));
            }
            // How each paired computer announces itself: `Nearby` in Kotlin.
            Some("ids") => {
                let all = load(Path::new(r["dir"].as_str().unwrap_or_default()));
                let id = |c: &Computer| viewer::discovery(&c.saved).ok();
                return Ok(all.iter().map(|c| (c.address.clone(), json!(id(c)))).collect());
            }
            // Copied here: text, a PNG in a file, files, or nothing that may
            // be sent. With `to` the computer at that address also pastes it, if its
            // session is on: what was chosen for one never goes to another.
            Some("copied") => {
                let mut pasted = false;
                let now = SESSION.lock().unwrap().as_ref().map(|s| s.1.lock().unwrap().address.clone());
                if let Some(clip) = viewer::clipboard() {
                    let text = r["text"].as_str().map(Into::into);
                    let image = r["image"].as_str().map(fs::read).transpose()?;
                    let files = r["files"].as_array().into_iter().flatten();
                    let files = files.filter_map(|f| f.as_str()).map(Into::into).collect();
                    let these = Copied { text, image, files };
                    if let Some(to) = r["to"].as_str() {
                        pasted = now.as_deref() == Some(to) && clip.paste(these);
                    } else {
                        clip.copied(these);
                    }
                }
                return Ok(json!({"pasted": pasted}));
            }
            // The files copied there, into a folder of this app.
            Some("save") => {
                let clip = viewer::clipboard().context("no clipboard")?;
                let theirs = clip.chosen(r["id"].as_u64().unwrap_or(0) as u32)?;
                let dir = Path::new(r["dir"].as_str().context("folder")?);
                fs::create_dir_all(dir)?;
                return Ok(json!({"files": clip.save(&theirs, dir, |_, _| true)?}));
            }
            Some("cancel") => {
                if let Some(clip) = viewer::clipboard() {
                    clip.cancel();
                }
                return Ok(json!({}));
            }
            // Waits up to a second for text copied there, or an image, which
            // comes at once: the session ends soon after the app is left.
            Some("copy") => {
                let wait = Duration::from_secs(1);
                let Some(clip) = viewer::clipboard() else {
                    std::thread::sleep(wait);
                    return Ok(json!({}));
                };
                let Some(News::Copied(theirs)) = clip.next(wait) else { return Ok(json!({})) };
                let file = Path::new(r["dir"].as_str().unwrap_or_default()).join("copied.png");
                let image = theirs.image.filter(|n| *n <= 16 << 20);
                let image = image.and_then(|_| clip.image(&theirs).ok());
                let image = image.filter(|i| fs::write(&file, i).is_ok()).map(|_| &file);
                return Ok(match (image, theirs.text) {
                    (Some(image), _) => json!({"image": image}),
                    (_, Some(text)) => json!({"text": text}),
                    _ => json!({"none": true}),
                });
            }
            // What it can start in now. No `launchers`: no answer, or its Laminar
            // is too old for the question.
            Some("offer") => {
                let all = load(Path::new(r["dir"].as_str().unwrap_or_default()));
                let c = all.into_iter().find(|c| c.address == address).unwrap_or_default();
                let at = r["at"].as_str().unwrap_or(address);
                return Ok(match Viewer::offer(at, &c.saved) {
                    Some((offer, own)) => {
                        json!({"launchers": Viewer::startable(offer, &c.launchers, &c.start), "monitors": own})
                    }
                    None => json!({}),
                });
            }
            // Scan.kt: a new device's QR code, each computer it may use, and the end.
            Some("scan") => {
                let turn = {
                    let mut now = SCANNED.lock().unwrap();
                    *now = (now.0 + 1, None);
                    now.0
                };
                let text = r["text"].as_str().unwrap_or_default();
                let found = Vouch::open(text, r["device"].as_str().unwrap_or_default())?;
                let name = found.name.clone();
                // Unless the page was closed meanwhile.
                let mut now = SCANNED.lock().unwrap();
                if now.0 == turn {
                    now.1 = Some(found.into());
                }
                return Ok(json!({"device": name}));
            }
            Some("vouch") => {
                let c = load(Path::new(r["dir"].as_str().unwrap_or_default()));
                let c = c.into_iter().find(|c| c.address == address).with_context(|| tr!("Couldn’t read this device’s pairing. Reopen Laminar and try again."))?;
                let vouch = SCANNED.lock().unwrap().1.clone().context(vouch::GONE)?;
                vouch.add(&c.saved, r["at"].as_str().unwrap_or_default(), c.title())?;
                return Ok(json!({}));
            }
            Some("vouched") => {
                let vouch = SCANNED.lock().unwrap().1.take();
                return Ok(json!({"took": vouch.is_some_and(|v| v.finish())}));
            }
            Some("unscan") => {
                let mut now = SCANNED.lock().unwrap();
                *now = (now.0 + 1, None);
                return Ok(json!({}));
            }
            Some("reach") => return Ok(json!({"up": Viewer::reachable(address) == 1})),
            Some("screen") => {
                let dir = Path::new(r["dir"].as_str().unwrap_or_default());
                let c = load(dir).into_iter().find(|c| c.address == address).unwrap_or_default();
                let (offered, screen) = c.choices(false);
                return Ok(json!({"screen": screen, "offered": offered, "start": c.start()}));
            }
            _ => {}
        }
        let mut open = PAST.lock().unwrap();
        if open.as_ref().is_none_or(|p| p.0 != address) {
            let dir = Path::new(r["dir"].as_str().unwrap_or_default());
            let saved =
                load(dir).into_iter().find(|c| c.address == address).unwrap_or_default().saved;
            *open = Some((address.into(), past::Past::open(dir.join("logs"), &saved)?));
        }
        let mut reply = past::answer(&mut open.as_mut().unwrap().1, &r)?;
        for s in reply.get_mut("sessions").and_then(|s| s.as_array_mut()).into_iter().flatten() {
            s["id"] = json!(s["id"].as_u64().unwrap_or(0) as i64);
        }
        Ok(reply)
    };
    text(answer().unwrap_or_else(|e| json!({"error": laminar_live::texts::said(&format!("{e:#}"))})))
}
