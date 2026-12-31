//! The computer list and stream windows. On the Deck one window does both.
#![cfg_attr(windows, windows_subsystem = "windows")]
#[macro_use]
extern crate laminar_live;
mod base;
mod bridge;
mod cursor;
mod past;
mod sessions;
#[cfg(any(not(target_vendor = "apple"), test))]
mod coverage;
#[cfg(not(any(windows, target_vendor = "apple")))]
mod decode;
mod flowmark;
mod front;
#[cfg(not(target_vendor = "apple"))]
mod gpu;
/// Present, counting it where the display's own count is read back.
fn present(c: &mut sdl3::render::WindowCanvas) -> bool {
    ui::light(false); // Each of the app's own pages says it again.
    if let Some(out) = OVER.get() {
        let _ = c.read_pixels(None).and_then(|s| s.save_bmp(out));
    }
    #[cfg(not(target_vendor = "apple"))]
    return gpu::present(c);
    #[cfg(target_vendor = "apple")]
    c.present()
}
mod hud;
mod input;
mod locked;
mod mic;
mod options;
mod panel;
mod placement;
mod reader;
mod share;
mod shell;
mod stream;
mod storage;
mod streams;
#[cfg(target_os = "linux")]
mod activation;
#[cfg(target_os = "linux")]
mod instance;
#[cfg(any(target_os = "linux", all(unix, test)))]
mod trackpad;
#[cfg(any(windows, target_os = "linux", test))]
mod turns;
mod ui;
#[cfg(windows)]
mod windows;

use anyhow::{Result, ensure};
use laminar_live::viewer::Viewer;
use sdl3::{
    event::{Event, WindowEvent},
    keyboard::Keycode as Key,
    render::FRect,
    render::WindowCanvas,
};
use std::{
    cell::RefCell,
    ffi::{CStr, c_char},
    fs,
    io::ErrorKind,
    time::Duration,
};

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
struct Computer {
    address: String,
    name: String,
    saved: Vec<u8>,
}

/// The code to type on the computer.
struct Code {
    digits: String,
    until: std::time::Instant,
    /// The one before it was typed wrong.
    again: bool,
    /// The commands for SSH show, and the one just copied.
    ssh: bool,
    copied: Option<usize>,
    /// Cancel, Pair over SSH, then Copy for each command, where they were drawn.
    buttons: Vec<FRect>,
}

// The window can change size while an automatic dial is in flight.
type Connection = (laminar_live::viewer::Dialed, Vec<u8>, [u32; 3]);

struct App {
    sdl: sdl3::Sdl,
    #[cfg(target_os = "linux")]
    activation: Option<activation::Display>,
    #[cfg(target_os = "linux")]
    owner: Option<instance::Owner>,
    canvas: WindowCanvas,
    events: sdl3::EventPump,
    parent: front::Parent,
    streams: streams::List,
    share: share::Share,
    pads: input::Pads,
    /// While a computer is shown.
    #[cfg(target_os = "linux")]
    trackpad: Option<trackpad::Trackpad>,
    #[cfg(target_os = "linux")]
    news: input::News,
    /// While streaming: a dial again beside a silent or stuck session (the
    /// core's viewer::Redial, the same rule on every viewer), and a session
    /// it connected, which the next pass streams instead.
    redial: Option<laminar_live::viewer::Redial<Connection>>,
    switch: Option<std::sync::mpsc::Receiver<Result<Connection>>>,
    quit: bool,
    /// Files dropped on the window, and whether the host got the click.
    dropped: (Vec<std::path::PathBuf>, bool),
    /// The click that goes before them, last event first.
    drop_click: Vec<Event>,
    placement: Option<placement::Memory>,
    /// Ctrl as Command on Mac hosts, once chosen (`input::mac_keys`).
    keys: Keys,
    v1_host: String,
    /// The address being dialled, for plain words when it can't be reached.
    v1_address: String,
    v1_system: locked::System,
    v1_toasted: bool,
    /// A line to show when the next stream starts.
    v1_notice: Option<String>,
    /// When the link went quiet.
    v1_since: Option<std::time::Instant>,
    /// The buttons and action on the last frame, across waits and dials.
    v1_sheet: Option<LostSheet>,
    /// The computer didn't answer and was sent the packet that wakes it.
    v1_waking: bool,
    /// Whether a computer that is lost only waits for someone to sign in.
    v1_look: Option<locked::Look>,
    /// Someone signed in from here: its host starts within this time.
    v1_signed: Option<std::time::Instant>,
    /// Pair again was pressed on a forgotten computer's Lost sheet: the list
    /// opens its pairing screen.
    v1_pair_again: bool,
    /// Pairing words are on screen while the connect runs.
    /// The code this device shows while it pairs.
    v1_code: Option<Code>,
    /// The person left the code: Some(true) to type the computer's own.
    v1_left: bool,
    /// The last picture before a stall: pixels, width, height, pitch, format.
    frozen: Option<(Vec<u8>, u32, u32, u32, sdl3::pixels::PixelFormat)>,
    /// Open only while the microphone is on or dictating.
    mic: Option<mic::Mic>,
    /// The microphone goes to the host's apps. Survives a resize or reconnect,
    /// off when the session ends. Kept for a computer that says when its apps
    /// listen: there the microphone is open only while one does.
    voice: bool,
}

/// The picture `over_shot` makes, saved as it is presented.
static OVER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// --ui-over=NAME: what stands over the picture, or in place of it, while a
/// session starts, is in trouble or has ended.
fn over_shot(app: &mut App, what: &str, out: &str) -> Result<()> {
    let _ = OVER.set(out.into());
    (app.v1_host, app.v1_address) = ("Workshop".into(), "workshop.local:49761".into()); // English
    let first = ["wait", "waking", "unreachable", "code", "code-again", "code-ssh"].contains(&what);
    if !first
        && let Ok(bg) = std::env::var("LAMINAR_BAR_BG")
        && let Ok(s) = sdl3::surface::Surface::load_bmp(bg)
        && let Ok(s) = s.convert_format(sdl3::pixels::PixelFormat::ARGB8888)
    {
        app.frozen = Some((s.with_lock(<[u8]>::to_vec), s.width(), s.height(), s.pitch(), sdl3::pixels::PixelFormat::ARGB8888));
    }
    app.v1_waking = what == "waking";
    let ago = if ["lost", "unreachable"].contains(&what) { 90 } else { 3 };
    app.v1_since = std::time::Instant::now().checked_sub(Duration::from_secs(ago));
    let cause = match what {
        "taken" => laminar_live::TAKEN_OVER,
        "ended" => laminar_live::DISCONNECTED,
        "asking" | "asking-here" => laminar_live::ASKING,
        "removed" => laminar_live::REMOVED,
        "busy" => laminar_live::BUSY,
        _ => "timed out",
    };
    if let Some(kind) = what.strip_prefix("code") {
        let until = std::time::Instant::now() + Duration::from_secs(178);
        app.v1_code = Some(Code { digits: "4827".into(), until, again: kind == "-again", ssh: kind == "-ssh", copied: None, buttons: vec![] });
        return app.v1_show_code();
    }
    if ["taken", "ended", "removed", "busy", "away", "asking-here", "mac-away", "mac-changed"].contains(&what) {
        let away = match what {
            "away" | "asking-here" => Some(locked::Offer::Unlock),
            "mac-away" => Some(locked::Offer::SignIn),
            "mac-changed" => Some(locked::Offer::Changed),
            _ => None,
        };
        let creator = app.canvas.texture_creator();
        let mut p = ui::Painter::new(&creator, ui_scale(app.canvas.window()));
        let (w, h) = app.v1_frame(&mut p)?;
        hud::lost(&mut app.canvas, &mut p, w, h, &app.v1_host, &app.v1_address, cause, true, away)?;
        ensure!(present(&mut app.canvas), "SDL present failed");
        return Ok(());
    }
    app.v1_connecting(!first, cause)
}

fn bar_shot(app: &mut App, out: &str) -> Result<()> {
    if let Some(what) = std::env::args().find_map(|a| a.strip_prefix("--ui-over=").map(str::to_owned)) {
        return over_shot(app, &what, out);
    }
    let bg = std::env::var("LAMINAR_BAR_BG").ok();
    let creator = app.canvas.texture_creator();
    let picture = bg
        .and_then(|b| sdl3::surface::Surface::load_bmp(b).ok())
        .and_then(|s| creator.create_texture_from_surface(&s).ok());
    let mut p = ui::Painter::new(&creator, ui_scale(app.canvas.window()));
    let mut hud = hud::Hud::new();
    // The computer every viewer's pictures show.
    *shell::CURRENT.lock().unwrap() = "workshop:49761".into();
    shell::called("workshop:49761", "Workshop"); // English
    // --ui-mic-none: that computer has no use for one.
    hud.mic = (!std::env::args().any(|a| a == "--ui-mic-none")).then(|| std::env::args().any(|a| a == "--ui-mic-on"));
    hud.mic_waits = std::env::args().any(|a| a == "--ui-mic-waits");
    // --ui-dictate=loading: the computer isn't ready to listen yet.
    let dictate = std::env::args().find_map(|a| a.strip_prefix("--ui-dictate=").map(str::to_owned));
    hud.dictating = dictate.as_deref().map(|v| v != "off");
    if dictate.as_deref() == Some("loading") {
        hud.caption = tr!("Getting ready…").into();
    }
    // As a Windows PC, or one of the other two.
    let mac = std::env::args().any(|a| a == "--ui-mac");
    hud.there(&shell::bar_of(&shell::settings(), "workshop:49761"), (mac, !mac && !std::env::args().any(|a| a == "--ui-linux")));
    hud.toast_until = if std::env::args().any(|a| a == "--ui-toast") { 9. } else { 0. };
    let (pw, ph) = app.canvas.output_size()?;
    let (w, h) = (pw as f32 / p.k, ph as f32 / p.k);
    // --ui-stream=WxH: a picture of that shape, fitted as the stream fits it,
    // instead of filling the window.
    let place = std::env::args().find_map(|a| {
        let (sw, sh) = a.strip_prefix("--ui-stream=")?.split_once('x')?;
        let (sw, sh): (f32, f32) = (sw.parse().ok()?, sh.parse().ok()?);
        let k = (pw as f32 / sw).min(ph as f32 / sh);
        let (dw, dh) = (sw * k, sh * k);
        Some(sdl3::render::FRect::new((pw as f32 - dw) / 2., (ph as f32 - dh) / 2., dw, dh))
    });
    for i in 1..=60 {
        hud.frame(i as f64 / 60.);
    }
    // --ui-ring=X,Y: the menu there, or in the middle; --ui-lit=N.
    if !std::env::args().any(|a| a == "--ui-closed") {
        let at = std::env::args().find_map(|a| {
            let (x, y) = a.strip_prefix("--ui-ring=")?.split_once(',')?;
            Some((x.parse().ok()?, y.parse().ok()?))
        });
        hud.call(at, (w, h), std::env::args().any(|a| a == "--ui-pad"), 0.);
        if let Some(i) = std::env::args().find_map(|a| a.strip_prefix("--ui-lit=")?.parse().ok()) {
            hud.light(i);
        }
    }
    // --ui-hover=X,Y: the pointer there.
    for a in std::env::args() {
        if let Some((x, y)) = a.strip_prefix("--ui-hover=").and_then(|xy| xy.split_once(',')) {
            let (x, y) = (x.parse().unwrap_or(0.), y.parse().unwrap_or(0.));
            let e = sdl3::event::Event::MouseMotion {
                timestamp: 0, window_id: 0, which: 0, mousestate: sdl3::mouse::MouseState::from_sdl_state(0),
                x: x * p.k, y: y * p.k, xrel: 0., yrel: 0.,
            };
            hud.event(&e, p.k, w, h);
        }
    }
    // As in a session that shows one of the example computer's monitors.
    let set = shell::settings();
    if let Some((address, all)) = set.monitors.iter().next() {
        let shown = shell::monitor(&set, address);
        shell::can_show(&all.iter().filter(|m| m.id != shown).cloned().collect::<Vec<_>>());
        shell::pretend(std::env::args().filter_map(|a| a.strip_prefix("--ui-open=")?.parse().ok()).next().unwrap_or(0));
    }
    // --ui-locked=asks|locked|says|prompt|again|signin|linux, and the PC's own
    // screen as a JPEG for the last three.
    let mut locked = locked::Locked::new(&creator, "gamepc:49761", "gamepc", locked::System::Windows);
    if std::env::args().any(|a| a == "--ui-admin") {
        locked.example("admin", None)?;
    } else if let Some(what) = std::env::args().find_map(|a| a.strip_prefix("--ui-locked=").map(str::to_owned)) {
        if what == "controlling" {
            hud.administrator = Some("Task Manager".into()); // English
        } else {
            locked.example(&what, std::env::args().find_map(|a| a.strip_prefix("--ui-locked-picture=").map(str::to_owned)))?;
        }
    }
    for pass in 0..3 {
        let now = 1.0 + 1.5 * pass as f64;
        app.canvas.set_draw_color(sdl3::pixels::Color::RGB(0, 0, 0));
        app.canvas.clear();
        if let Some(t) = &picture {
            app.canvas.copy(t, None, place)?;
        } else if let Some(r) = place {
            app.canvas.set_draw_color(sdl3::pixels::Color::RGB(58, 64, 78));
            app.canvas.fill_rect(r)?;
        }
        // LAMINAR_BAR_RTT: the delay the link goes to after a good start,
        // and the mark with it.
        let rtt = std::env::var("LAMINAR_BAR_RTT").ok().filter(|_| pass > 0).and_then(|r| r.parse().ok()).unwrap_or(9.);
        hud.link(now, (rtt, 1 + pass as u64, if rtt > 200. { 0 } else { 2 - u8::from(rtt > 100.) }));
        // The same example as every viewer's pictures; --ui-widest: the
        // widest numbers, beside a long name.
        let widest = std::env::args().find_map(|a| a.strip_prefix("--ui-widest=").map(str::to_owned));
        hud.example(if widest.is_some() { (100.0, 120) } else { (3.1, 0) });
        let rtt = if widest.is_some() { 125. } else { rtt };
        // --ui-note=WORDS: the small line of a locked or view-only computer.
        if let Some(words) = std::env::args().find_map(|a| a.strip_prefix("--ui-note=").map(str::to_owned)) {
            hud::note(&mut app.canvas, &mut p, w, 16., &words, ui::MIST, false)?;
        }
        hud.draw(&mut app.canvas, &mut p, now, widest.as_deref().unwrap_or("Workshop"), rtt)?; // English
        // --ui-say=WORDS: a short notice over the picture.
        if let Some(words) = std::env::args().find_map(|a| a.strip_prefix("--ui-say=").map(str::to_owned)) {
            hud.say(words);
        }
        // --ui-copying=WORDS: a file on its way.
        if let Some(words) = std::env::args().find_map(|a| a.strip_prefix("--ui-copying=").map(str::to_owned)) {
            hud.copying = Some(words);
        }
        if locked.open {
            locked.draw(&mut app.canvas, &mut p, (w, h))?;
        } else {
            locked.notice(&mut app.canvas, &mut p, (w, h), hud.bar_rect)?;
        }
        if pass == 0 && std::env::args().any(|a| a == "--ui-more") {
            hud.open_more(std::env::args().find_map(|a| a.strip_prefix("--ui-list=").map(str::to_owned)).as_deref());
        }
    }
    eprintln!("frosted glass: {} us", p.frost_us);
    app.canvas.read_pixels(None)?.save_bmp(out)?;
    Ok(())
}

impl App {
    /// The window hears no motion during a drag. The host gets the files after
    /// this click, and pastes them there.
    fn click_where_dropped(&mut self) {
        let (mut x, mut y) = (0., 0.);
        unsafe { sdl3::sys::mouse::SDL_GetGlobalMouseState(&mut x, &mut y) };
        let (left, top) = self.canvas.window().position();
        let (x, y, window_id) = (x - left as f32, y - top as f32, self.canvas.window().id());
        let (timestamp, which, clicks, mouse_btn) = (0, 0, 1, sdl3::mouse::MouseButton::Left);
        let down = Event::MouseButtonDown { timestamp, window_id, which, mouse_btn, clicks, x, y };
        let up = Event::MouseButtonUp { timestamp, window_id, which, mouse_btn, clicks, x, y };
        // Not through SDL's queue: what is put there now can come after a poll
        // that finds nothing, and then the files would go before the click.
        self.drop_click = vec![up, down];
    }
    fn event(&mut self) -> Option<Event> {
        #[cfg(target_os = "linux")]
        if instance::stopping() {
            self.quit = true;
            return None;
        }
        self.commands();
        self.remember(false);
        if let Some(click) = self.drop_click.pop() {
            return Some(click);
        }
        #[cfg(not(target_os = "linux"))]
        let event = self.events.poll_event()?;
        #[cfg(target_os = "linux")]
        if !self.news.reading && !self.news.any() {
            return None;
        }
        #[cfg(target_os = "linux")]
        let event = match self.events.poll_event() {
            Some(event) => {
                self.news.reading = true;
                match (&event, &mut self.trackpad) {
                    (Event::MouseMotion { .. }, Some(t)) => t.other(false),
                    (Event::MouseButtonDown { .. }, Some(t)) => t.other(true),
                    (Event::MouseWheel { .. }, Some(t)) => t.other_wheel(),
                    (Event::KeyDown { which, .. }, Some(t)) if *which != input::PAD_KEYS => t.other_key(),
                    _ => {}
                }
                event
            }
            None => {
                self.news.reading = false;
                let (m, (w, h)) = (self.events.mouse_state(), self.canvas.window().size());
                let pad = self.trackpad.as_mut()?;
                let event = pad.poll((m.x(), m.y()), (w as f32, h as f32), self.pads.first());
                self.pads.5 = pad.taken();
                self.pads.6 = pad.stick();
                self.pads.4 = [pad.owns_stick(), pad.owns_triggers(), pad.owns_dpad()];
                self.news.reading = event.is_some();
                return event;
            }
        };
        match event {
            Event::Quit { .. } | Event::Window { win_event: WindowEvent::CloseRequested, .. } => {
                self.quit = true
            }
            Event::Window { win_event: WindowEvent::Moved(..) | WindowEvent::Resized(..)
                | WindowEvent::DisplayChanged(_) | WindowEvent::Restored | WindowEvent::Maximized
                | WindowEvent::EnterFullscreen | WindowEvent::LeaveFullscreen, .. } => self.moved(false),
            Event::Display { .. } => self.screens_changed(),
            Event::Window { win_event: WindowEvent::Shown, .. } => self.placed(),
            Event::Window { win_event: WindowEvent::FocusGained, .. } => self.parent.focused(),
            Event::DropBegin { .. } => self.dropped = Default::default(),
            Event::DropFile { ref filename, .. } => self.dropped.0.push(filename.into()),
            Event::GamepadAdded { which, .. } => self.pads.add(which),
            Event::GamepadRemoved { .. } => self.pads.prune(),
            _ => {}
        }
        Some(event)
    }
}

// CORE1 asks synchronously on the SDL thread, while the connection borrows no UI state.
/// Where the connecting thread sends the code for the window to show: event 5, until event 0.
static WORDS: std::sync::Mutex<Option<std::sync::mpsc::Sender<(i32, String)>>> = std::sync::Mutex::new(None);
/// Called on the connecting thread.
extern "C" fn compare(event: i32, words: *const c_char, seconds: u32) -> i32 {
    if !matches!(event, 0 | 5) {
        return (event != 2).into(); // no connect here has words to compare
    }
    let words = if words.is_null() { "".into() } else { unsafe { CStr::from_ptr(words) }.to_string_lossy() };
    match event {
        5 => {
            let ssh = panel::over_ssh(&words);
            emit(serde_json::json!({"event": "code", "code": words, "seconds": seconds,
                "ssh": {"title": ssh.title, "note": ssh.note, "commands": ssh.commands}}));
        }
        _ => {}
    }
    let sent = WORDS.lock().ok().and_then(|w| w.as_ref().map(|tx| tx.send((event, words.into_owned())).is_ok()));
    i32::from(sent == Some(true))
}

fn save(path: &std::path::Path, hosts: &[Computer]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    #[cfg(windows)]
    {
        use std::io::Write;
        file.write_all(&windows::vault(&serde_json::to_vec(hosts)?, true)?)?;
    }
    #[cfg(not(windows))]
    serde_json::to_writer(&mut file, &hosts)?;
    file.persist(path)?;
    Ok(())
}

/// `--session=ADDRESS`: the computer list runs one stream per process and reads
/// JSON lines from stdout to follow it. Elsewhere this is silent.
pub(crate) fn session() -> Option<String> {
    std::env::args().find_map(|s| s.strip_prefix("--session=").map(str::to_owned))
}
/// `--beside=MONITOR`, with --session: one more monitor of the computer that another window
/// of this viewer streams from. It has a picture, a mouse and a keyboard, and ends with that one.
fn beside() -> Option<String> {
    std::env::args().find_map(|s| s.strip_prefix("--beside=").map(str::to_owned))
}
// A list hint can be stale by the time this process loads its pairing.
// Try it only with that pairing. On failure retry the saved address with
// the original credentials. Neither the hint nor its name goes to disk.
fn with_nearby<T>(
    address: &str, saved: &mut Vec<u8>, hint: Option<&str>,
    mut dial: impl FnMut(&str, &mut Vec<u8>) -> Result<T>,
) -> Result<T> {
    if let Some((id, other)) = hint.and_then(|s| s.split_once(' '))
        && laminar_live::viewer::discovery(saved).ok().as_deref() == Some(id)
    {
        let mut paired = saved.clone();
        // Its refusal isn't shown: before the pairing's key is proven, anyone can say "removed".
        if let Ok(result) = dial(other, &mut paired) {
            *saved = paired;
            return Ok(result);
        }
    }
    dial(address, saved)
}

/// Where to dial. For a further monitor that is a second host, which the first one starts
/// when asked, each time anew.
fn dial_at(address: &str, saved: &[u8]) -> Result<String> {
    match beside() {
        Some(monitor) => Ok(Viewer::beside(address, saved, &monitor)?.to_string()),
        None => Ok(address.to_owned()),
    }
}
/// One timestamped line in viewer.log (viewer-PROFILE.log with `--profile`),
/// beside the exe on Windows: why sessions start, end and reconnect, which
/// stderr alone loses. Kept under ~1 MB by starting over.
pub(crate) fn trace(line: &str) {
    use std::io::Write;
    let line = &scrub(line);
    eprintln!("{line}");
    #[cfg(windows)]
    let path = windows::file("viewer", "log");
    #[cfg(not(windows))]
    let path = sdl3::filesystem::get_pref_path("Laminar", "Desktop").map(|d| d.join("viewer.log")); // English
    let Ok(path) = path else { return };
    if fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = fs::rename(&path, path.with_extension("log.old"));
    }
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{ms} {}", line.replace('\n', " | "));
    }
}
/// The log never names a peer: any word that is an address becomes `ADDR`.
fn scrub(line: &str) -> String {
    let words = line.split(' ').map(|w| {
        let t = w.trim_matches(|c| matches!(c, ',' | ':' | ';' | '(' | ')' | '"' | '\'' | '[' | ']'));
        let bracketed = w.trim_matches(|c| matches!(c, ',' | ';' | '(' | ')' | '"' | '\''));
        let addr = |s: &str| s.parse::<std::net::SocketAddr>().is_ok() || s.parse::<std::net::IpAddr>().is_ok();
        if !t.is_empty() && (addr(t) || addr(bracketed.trim_end_matches(':'))) {
            "ADDR".to_string()
        } else {
            w.to_string()
        }
    });
    words.collect::<Vec<_>>().join(" ")
}
fn emit(event: serde_json::Value) {
    use std::io::Write;
    if session().is_some() {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{event}");
        let _ = out.flush();
    }
}
/// A per-launch override from the Windows app (`--NAME=0|1`), else the saved setting.
fn flag(name: &str, saved: bool) -> bool {
    let key = format!("--{name}=");
    std::env::args().find_map(|s| s.strip_prefix(&key).map(|v| v == "1")).unwrap_or(saved)
}
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Keys {
    #[serde(default)]
    mac_keys: Option<bool>,
    #[cfg_attr(windows, serde(flatten))]
    #[cfg_attr(not(windows), serde(skip))]
    old: placement::Old,
}
impl Keys {
    fn path() -> Result<std::path::PathBuf> {
        #[cfg(windows)]
        return windows::file("window", "json");
        #[cfg(not(windows))]
        Ok(sdl3::filesystem::get_pref_path("Laminar", "Desktop")?.join("keys.json")) // English
    }
    fn load() -> Result<Self> {
        let mut keys: Self = Self::path()
            .ok()
            .and_then(|p| fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let before = keys.mac_keys;
        if std::env::args().any(|s| s == "--ctrl-cmd") {
            keys.mac_keys = Some(true);
        }
        if std::env::args().any(|s| s == "--win-cmd") {
            keys.mac_keys = Some(false);
        }
        if cfg!(windows) && keys.mac_keys != before {
            keys.save()?;
        }
        Ok(keys)
    }
    fn save(&self) -> Result<()> {
        storage::change(&Self::path()?, |keys: &mut Self| keys.mac_keys = self.mac_keys)?;
        Ok(())
    }
}
fn computers_path() -> Result<std::path::PathBuf> {
    #[cfg(windows)]
    return windows::file("computers", "dpapi");
    #[cfg(not(windows))]
    Ok(sdl3::filesystem::get_pref_path("Laminar", "Desktop")?.join("computers.json")) // English
}
fn load(path: &std::path::Path) -> Result<Vec<Computer>> {
    Ok(match fs::read(path) {
        Ok(bytes) => {
            #[cfg(windows)]
            let bytes = windows::vault(&bytes, false)?;
            serde_json::from_slice(&bytes)?
        }
        Err(e) if e.kind() == ErrorKind::NotFound => vec![],
        Err(e) => return Err(e.into()),
    })
}
/// First in the list, and saved.
fn keep(host: &Computer, hosts: &mut Vec<Computer>, path: &std::path::Path) -> Result<()> {
    let side = beside().is_some();
    if side && !cfg!(windows) { return Ok(()); }
    keep_opened(host, hosts, path, side)
}

fn keep_opened(host: &Computer, hosts: &mut Vec<Computer>, path: &std::path::Path, side: bool) -> Result<()> {
    let before = hosts.iter().find(|h| h.address == host.address);
    if side && before.is_none_or(|c| c.saved == host.saved) { return Ok(()); }
    // A reconnect mustn't undo Remove or a newer pairing.
    let _lock = storage::lock(path)?;
    let mut all = load(path)?;
    if all.iter().find(|h| h.address == host.address).map(|h| &h.saved) == before.map(|h| &h.saved) {
        if side {
            // Another monitor shares the pairing, but never renames or moves the computer.
            if let Some(c) = all.iter_mut().find(|h| h.address == host.address) {
                c.saved.clone_from(&host.saved);
            }
        } else {
            all.retain(|c| c.address != host.address);
            all.insert(0, host.clone());
        }
        save(path, &all)?;
        *hosts = all;
    }
    Ok(())
}

/// An accepted dial normally ends the wait. After a refusal, only a
/// picture can do that, including for the first stream in this window.
fn stream_started(cause: &str, picture: bool, since: &mut Option<std::time::Instant>) -> bool {
    if !picture && cause == laminar_live::ASKING {
        return false;
    }
    *since = None;
    true
}

fn report_connected(host: &Computer) {
    emit(serde_json::json!({
        "event": "connected", "address": host.address, "name": host.name,
    }));
}

fn retry_delay(cause: &str, retry: u32, quick: bool, steady: bool, resized: Option<Duration>) -> Duration {
    if cause == laminar_live::ASKING {
        Duration::from_millis(laminar_live::REDIAL_ASKING_MS.into())
    } else if quick || resized.is_some_and(|age| age < laminar_live::BUSY_GRACE) {
        Duration::from_millis(250)
    } else if steady {
        Duration::from_millis(laminar_live::REDIAL_MS.into())
    } else {
        Duration::from_millis(250 << retry.min(5))
    }
}

fn dial_event(retry: u32) -> &'static str {
    if retry > 0 { "reconnecting" } else { "connecting" }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum LostPress { Back, Pair, SignIn, Reconnect }

#[derive(Clone, Copy)]
struct LostSheet {
    buttons: (FRect, FRect),
    main: LostPress,
}

// The same sheet and shortcuts between dials, during a dial, and until
// its first picture. Only an open page or a final reason stops the clock.
fn retry_due(elapsed: Duration, delay: Duration, taken: bool, open: bool) -> bool {
    !taken && !open && elapsed >= delay
}

fn wait_sheet(cause: &str, lost: bool, offer: Option<locked::Offer>) -> Option<(LostPress, Option<locked::Offer>)> {
    let offer = offer.filter(|o| cause != laminar_live::ASKING || *o == locked::Offer::Unlock || lost);
    (lost || offer.is_some()).then(|| (lost_main(cause, offer), offer))
}

fn lost_main(cause: &str, offer: Option<locked::Offer>) -> LostPress {
    if hud::forgotten(cause) {
        LostPress::Pair
    } else if matches!(offer, Some(locked::Offer::SignIn | locked::Offer::Unlock)) {
        LostPress::SignIn
    } else {
        LostPress::Reconnect
    }
}

// Between dials the shortcut works even before the sheet shows. A click
// always goes by the last frame, never the one about to be drawn.
fn lost_press(e: &Event, k: f32, sheet: Option<LostSheet>, shortcut: Option<LostPress>) -> Option<LostPress> {
    use sdl3::gamepad::Button as B;
    match *e {
        Event::KeyDown { keycode: Some(Key::Escape), .. }
        | Event::GamepadButtonDown { button: B::East, .. } => Some(LostPress::Back),
        Event::KeyDown { keycode: Some(Key::Return), .. }
        | Event::GamepadButtonDown { button: B::South | B::Start, .. } => sheet.map(|s| s.main).or(shortcut),
        Event::MouseButtonDown { x, y, .. } => {
            let LostSheet { buttons: (again, back), main } = sheet?;
            let point = (x / k, y / k);
            if cursor::inside(again, point) {
                Some(main)
            } else {
                cursor::inside(back, point).then_some(LostPress::Back)
            }
        }
        _ => None,
    }
}

fn connect(
    ui: &RefCell<App>,
    host: Computer,
    code: &str,
    hosts: &mut Vec<Computer>,
    path: &std::path::Path,
) -> Result<()> {
    ui.borrow_mut().v1_address = host.address.clone();
    ui.borrow_mut().v1_system = shell::settings().system(&host.address).with_login(&host.saved);
    let opening = ui.borrow_mut().place(Some(&host.address));
    // A direct launch also needs the window to show a placement error.
    if cfg!(windows) && session().is_none() && !screenshot() {
        let mut app = ui.borrow_mut();
        app.canvas.window_mut().show();
        app.canvas.window().sync();
        app.placed();
    }
    let result = dial(ui, host, code, hosts, path, opening?);
    let mut app = ui.borrow_mut();
    app.remember(true);
    app.v1_look = None;
    app.placement = None;
    result
}

fn dial(
    ui: &RefCell<App>,
    mut host: Computer,
    code: &str,
    hosts: &mut Vec<Computer>,
    path: &std::path::Path,
    opening: Option<placement::Opening>,
) -> Result<()> {
    let game_hz = std::env::args()
        .find_map(|s| s.strip_prefix("--game-hz=").map(str::parse::<u32>))
        .transpose()?;
    let mut retry = 0;
    let mut last = String::new();
    // The first attempt and a Reconnect press are a person's own connect,
    // which takes the session from another device. Automatic retries are not.
    let mut person = true;
    let mut sign_in = false;
    let mut connected = false;
    // The first picture can come several dials after the first connection.
    let mut streamed = false;
    let mut resized: Option<std::time::Instant> = None;
    // The host said it is restarting (an install): dial every 250 ms for a
    // while instead of backing off, so the picture is back in seconds.
    let mut restarting: Option<std::time::Instant> = None;
    // When a stream that ran was lost: dial every REDIAL_MS for REDIAL_FOR_MS,
    // the same on every viewer, then back off.
    let mut lost: Option<std::time::Instant> = None;
    ui.borrow_mut().v1_reconnect();
    ui.borrow_mut().v1_signed = None;
    let creator = ui.borrow().canvas.texture_creator();
    let mut page = {
        let app = ui.borrow();
        locked::Locked::new(&creator, &app.v1_address, &app.v1_host, app.v1_system)
    };
    'dial: loop {
        page.desk = laminar_live::locked::desk(&host.saved);
        let prompt = last == laminar_live::ASKING;
        // A dropped stream can also end for a reason other than ASKING.
        // Finish the page before following that reason. A session that is there already goes on under it.
        if !prompt && page.answering() && ui.borrow().switch.is_none() {
            let mut app = ui.borrow_mut();
            let mut painter = ui::Painter::new(&creator, ui_scale(app.canvas.window()));
            while page.open {
                if app.v1_prompt(&mut page, &mut painter, false)? == Some(LostPress::Back) || app.quit { return Ok(()) }
                std::thread::sleep(Duration::from_millis(16));
            }
        }
        // Before any stream the wait counts from the first try, so Can't
        // reach shows after about 5 s even while one attempt is slow.
        if !streamed {
            ui.borrow_mut().v1_since.get_or_insert_with(std::time::Instant::now);
        }
        let wait = sign_in || retry > 0 && ui.borrow().switch.is_none();
        if wait {
            let quick = restarting.is_some_and(|t| t.elapsed() < Duration::from_secs(30))
                || ui.borrow().v1_signed.is_some_and(|t| std::time::Instant::now() < t);
            let steady = lost.is_some_and(|t| t.elapsed() < Duration::from_millis(laminar_live::REDIAL_FOR_MS.into()));
            let delay = retry_delay(&last, retry, quick || ui.borrow().v1_waking, steady, resized.map(|t| t.elapsed()));
            if !ui.borrow_mut().v1_wait(delay, &last, streamed, &host, std::mem::take(&mut sign_in), prompt.then_some(&mut page))? {
                // The computer doesn't know this device: the list offers
                // pairing again (the saved pairing stays until that works).
                if hud::forgotten(&last) {
                    anyhow::bail!(laminar_live::FORGOTTEN);
                }
                return Ok(());
            }
            // Reconnect and signing in clear the count.
            // A person's own connect stays theirs until one succeeds.
            person |= ui.borrow().v1_since.is_none();
            // Nothing answered a person's own connect: it may sleep. The other
            // computers paired here wake it too, for one that is on its network.
            let mut app = ui.borrow_mut();
            if person && !connected && !app.v1_waking && !app.waiting_for_mac() && laminar_live::wake::silent(&last) {
                app.v1_waking = laminar_live::wake::start(&host.saved, None);
                if app.v1_waking {
                    for by in hosts.iter().filter(|h| h.address != host.address && !h.saved.is_empty()) {
                        laminar_live::wake::start(&host.saved, Some((by.address.clone(), by.saved.clone())));
                    }
                    trace("nothing answered: waking the computer");
                    emit(serde_json::json!({ "event": "waking" }));
                    app.v1_since = Some(std::time::Instant::now());
                }
            }
        }
        if last != laminar_live::ASKING {
            emit(serde_json::json!({"event": dial_event(retry), "cause": last}));
        }
        // After a wait, take events for its last frame before drawing the next.
        if !page.open && (!wait || ui.borrow().v1_since.is_none()) {
            ui.borrow_mut().v1_connecting(streamed, &last)?;
        }
        // A fixed picture size chosen for this computer, or the window's.
        let chosen = shell::size(&shell::settings(), &host.address);
        *shell::CURRENT.lock().unwrap() = host.address.clone();
        let mut display = if chosen > 0 {
            [chosen, shell::size_height(chosen), 1]
        } else {
            placement::display(ui.borrow().canvas.window(), opening.as_ref())?
        };
        #[cfg(windows)]
        let gpu = Some(gpu::Decoder::new(&ui.borrow().canvas)?);
        // Linux: the GPU plane unless `--cpu-video` (the earlier BGRA path).
        #[cfg(not(any(windows, target_vendor = "apple")))]
        let gpu = if std::env::args().any(|a| a == "--cpu-video") {
            None
        } else {
            gpu::Decoder::new(&ui.borrow().canvas).map_err(|e| eprintln!("GPU plane off: {e}")).ok()
        };
        // Connect on a thread of its own: the window keeps answering (no
        // "Not responding"), shows pairing words, and can be closed.
        let (address, code) = (host.address.clone(), if host.saved.is_empty() { code } else { "" }.to_string());
        let mut saved = host.saved.clone();
        let set = shell::settings();
        let game_hz = set.game_hz(game_hz);
        let screen = if beside().is_some() { 1 } else { shell::screen_choice(&set, &host.address) };
        let start_in = shell::start_in(&set, &host.address).to_owned();
        let monitor = beside().unwrap_or_else(|| shell::monitor(&set, &host.address).to_owned());
        let speakers = beside().is_some() || flag("host-speakers", set.host_speakers.contains(&host.address));
        let max_bps = std::env::args()
            .find_map(|s| s.strip_prefix("--max-mbps=").and_then(|v| v.parse::<u32>().ok()))
            .map_or_else(
                // Automatic (0) is automatic: the old presets no longer cap it.
                || shell::limit(&set, &host.address).saturating_mul(1_000_000),
                |m| m.saturating_mul(1_000_000),
            );
        #[cfg(windows)]
        let decoder: Box<dyn laminar_live::viewer::VideoDecoder> = Box::new(gpu.clone().unwrap());
        #[cfg(not(any(windows, target_vendor = "apple")))]
        let decoder: Box<dyn laminar_live::viewer::VideoDecoder> = match &gpu {
            Some(g) => Box::new(g.clone()),
            None => Box::<decode::Decoder>::default(),
        };
        #[cfg(not(target_vendor = "apple"))]
        let av1 = decoder.av1();
        #[cfg(target_vendor = "apple")]
        let av1 = false;
        // The redial for this stream: automatic dials with what this one used.
        let redial_to = address.clone();
        let shown = monitor.clone();
        let updated = std::sync::Arc::new(std::sync::Mutex::new(None::<Vec<u8>>));
        let verified = updated.clone();
        let make_redial = move |saved: Vec<u8>, display| {
            let verified = verified.clone();
            let (address, shown) = (redial_to.clone(), shown.clone());
            laminar_live::viewer::Redial::new(move || {
                let mut saved = verified.lock().unwrap().clone().unwrap_or_else(|| saved.clone());
                with_nearby(&address, &mut saved, std::env::var("LAMINAR_NEARBY").ok().as_deref(), |at, saved| {
                    Viewer::dial(&dial_at(at, saved)?, "", saved, Some(display), screen, speakers, max_bps, game_hz, false, "", &shown, compare, av1)
                }).map(|d| (d, saved, display))
            })
        };
        let (words, heard) = std::sync::mpsc::channel();
        *WORDS.lock().unwrap() = Some(words);
        // What a failed connect leaves: the pairing, if the computer let this device in first.
        let new = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        // A session the redial connected, or is about to: no new dial.
        let switched = ui.borrow_mut().switch.take();
        let switching = switched.is_some();
        let result = if let Some(result) = switched {
            result
        } else {
            let (done, result) = std::sync::mpsc::channel();
            let new = new.clone();
            std::thread::Builder::new().name("laminar-connect".into()).spawn(move || {
                let dialed = with_nearby(&address, &mut saved, std::env::var("LAMINAR_NEARBY").ok().as_deref(), |at, saved| {
                    Viewer::dial(&dial_at(at, saved)?, &code, saved, Some(display), screen, speakers, max_bps, game_hz, person, &start_in, &monitor, compare, av1)
                });
                if dialed.is_err() {
                    *new.lock().unwrap() = saved.clone();
                }
                let _ = done.send(dialed.map(|d| (d, saved, display)));
            })?;
            result
        };
        if switching {
            trace("session moved to a fresh dial after an outage");
        }
        let mut painter = ui::Painter::new(&creator, ui_scale(ui.borrow().canvas.window()));
        let attempt = loop {
            let received = result.recv_timeout(Duration::from_millis(50));
            let mut app = ui.borrow_mut();
            // A press on the sheet still counts if the dial just answered.
            let press = if prompt {
                app.v1_prompt(&mut page, &mut painter, true)?
            } else if received.is_err() || app.v1_sheet.is_some() {
                let k = ui_scale(app.canvas.window());
                app.v1_lost_events(k, None, None)
            } else {
                None
            };
            if app.quit || matches!(press, Some(LostPress::Back | LostPress::Pair | LostPress::SignIn)) {
                *WORDS.lock().unwrap() = None;
                // A late Dialed drops on the connecting thread and its Viewer sends Leave.
                // If it just arrived, don't wait for Leave on the window thread either.
                std::thread::spawn(move || drop((received, result)));
                if press == Some(LostPress::SignIn) && !app.quit {
                    sign_in = true;
                    continue 'dial;
                }
                laminar_live::viewer::stop_asking();
                return Ok(());
            }
            // This dial already has its flag. If it fails, the next is ours.
            if !prompt && press == Some(LostPress::Reconnect) {
                app.v1_reconnect();
                person = true;
            }
            match received {
                Ok(dialed) => break dialed,
                // The redial took too long.
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) if switching => continue 'dial,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break Err(anyhow::anyhow!("connect stopped")),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
            match heard.try_recv() {
                Ok((5, digits)) => {
                    app.v1_sheet = None;
                    let until = std::time::Instant::now() + Duration::from_secs(180);
                    let ssh = app.v1_code.as_ref().map_or_else(|| std::env::args().any(|a| a == "--ui-presses=x"), |c| c.ssh);
                    #[cfg(target_os = "linux")]
                    if std::env::var_os("LAMINAR_LIST").is_some() && std::env::var_os("LAMINAR_UI_SHOT").is_none() {
                        let title = app.v1_host.clone();
                        app.canvas.window().set_title(&title)?;
                        app.canvas.window_mut().show();
                    }
                    app.v1_code = Some(Code { digits, until, again: app.v1_code.is_some(), ssh, copied: None, buttons: vec![] });
                }
                Ok(_) => app.v1_code = None,
                Err(_) if app.v1_code.is_some() => app.v1_show_code()?,
                Err(_) if prompt || page.open => {}
                Err(_) => app.v1_connecting(streamed, &last)?,
            }
        };
        *WORDS.lock().unwrap() = None;
        ui.borrow_mut().v1_code = None;
        let attempt = attempt.map(|(dialed, saved, requested): Connection| {
            display = requested;
            if host.saved != saved { page.verified(); }
            host.saved = saved;
            // This very dial can be the one that heard of the PC's new service.
            page.desk = laminar_live::locked::desk(&host.saved);
            dialed.viewer(
                #[cfg(not(target_vendor = "apple"))]
                decoder,
            )
        });
        let new = std::mem::take(&mut *new.lock().unwrap());
        if attempt.is_err() && !new.is_empty() && new != host.saved {
            ui.borrow_mut().v1_look = None;
            host.saved = new;
            page.verified();
            keep(&host, hosts, path)?;
        }
        let mut viewer = match attempt {
            Ok(viewer) => {
                if !prompt { ui.borrow_mut().v1_sheet = None; }
                person = false;
                restarting = None;
                resized = None;
                // An old pairing may just have acquired or pinned a login key.
                ui.borrow_mut().redial = (!host.saved.is_empty()).then(|| make_redial(host.saved.clone(), display));
                viewer
            }
            // The computer said no: the first window's session is over, or the monitor is gone.
            Err(e) if beside().is_some() && e.to_string() == laminar_live::NO_FURTHER => {
                return if connected { Ok(()) } else { Err(e) };
            }
            // A paired host that restarts or is busy comes back: keep trying.
            Err(e) if !host.saved.is_empty() && !ui.borrow().quit => {
                trace(&format!("connect host: {e:#}"));
                last = format!("{e:#}");
                if prompt && last != laminar_live::ASKING {
                    ui.borrow_mut().v1_reconnect();
                    lost = Some(std::time::Instant::now());
                    retry = 1;
                } else {
                    retry = (retry + 1).min(5);
                }
                continue;
            }
            Err(e) => return Err(e),
        };
        host.name = viewer.name().into();
        let system = locked::System::of(viewer.mac_host(), viewer.windows_host());
        ui.borrow_mut().v1_system = system.with_login(&host.saved);
        if beside().is_none() {
            shell::heard(&host.address, system, viewer.screens(), viewer.launchers(), viewer.monitors());
        }
        // Also show in another window: not from one of those, nor on the Deck, which shows one.
        shell::can_show(if beside().is_some() || deck() { &[] } else { viewer.further() });
        // The bar's Screen entry: only with more than one choice offered.
        let set = shell::settings();
        let choices = shell::screen_values(&set, &host.address).len();
        shell::CURRENT_SCREENS.store(choices > 1 && beside().is_none(), std::sync::atomic::Ordering::Relaxed);
        if !std::env::args().any(|s| s.starts_with("--title=")) {
            ui.borrow_mut().v1_host = set.name(&host).to_owned();
        }
        // The host offers a display for this one but couldn't make it.
        if viewer.screen_failed() {
            let mut app = ui.borrow_mut();
            app.v1_notice = Some(if viewer.mac_host() {
                tr!("Couldn’t set up a display for this device. Showing the Mac’s screen.").into()
            } else {
                tr!("Couldn’t set up a display for this device. Showing {name}’s screen.", name = app.v1_host)
            });
        }
        keep(&host, hosts, path)?;
        // Both computer lists follow these events. A prompt can refuse
        // every successful handshake before a single picture arrives.
        let mut app = ui.borrow_mut();
        let asking = !stream_started(&last, false, &mut lost);
        if !asking {
            report_connected(&host);
            app.v1_look = None;
        }
        app.v1_signed = None;
        if session().is_some() {
            app.canvas.window().set_title(&app.v1_host)?;
        }
        if !connected {
            if session().is_some() && !screenshot() {
                app.canvas.window_mut().show();
                app.canvas.window().sync();
                app.placed();
            }
            app.remember(true);
        }
        if !asking && (!app.parent.managed() || !connected && app.canvas.window().subsystem().current_video_driver() != "wayland") {
            app.canvas.window_mut().raise();
        }
        let focused = app.canvas.window().has_input_focus();
        app.parent.connected(focused);
        if deck() && !asking {
            app.sdl.mouse().show_cursor(false);
        }
        connected = true;
        // The host answered. Even a resize before its first picture is no longer a wake.
        app.v1_waking = false;
        trace(&format!("session host {} started", viewer.report_id()));
        #[cfg(target_os = "linux")]
        if deck() {
            app.trackpad = trackpad::Trackpad::open();
        }
        // Only Mac and Linux greeters are checked beside a stream. The callback updates Windows pairings.
        let looks = host.clone();
        let mut picture = false;
        if !asking { page.handover(&app.v1_host, app.v1_system); }
        let result = app.stream(
            &mut viewer,
            &mut picture,
            &last,
            &mut page,
            &looks,
            #[cfg(not(target_vendor = "apple"))]
            gpu.as_ref(),
            #[cfg(windows)]
            display,
            |bytes| {
                *updated.lock().unwrap() = Some(bytes.clone());
                host.saved = bytes;
                let _ = keep_opened(&host, hosts, path, true);
                emit(serde_json::json!({"event":"login", "address":host.address}));
            },
        );
        if system.in_session() { let _ = app.canvas.window().set_title(&app.v1_host); }
        page.handover(&app.v1_host, app.v1_system);
        streamed |= picture;
        if picture { lost = None; }
        // Dictation ends with its connection, and nobody says any more
        // whether an app listens. That switch was a yes to waiting for one:
        // the next host may not be able to tell, and must not open it at once.
        // One that can tell gets it back from the settings.
        app.voice &= viewer.listening().is_none();
        if !app.voice || session().is_some() {
            app.mic = None;
        }
        // Ended (End, a resize): no redial outlives the stream. One still on
        // its way closes its session when it connects (Leave). After an
        // error it may be why the host ended this session, so it goes on.
        let redial = app.redial.take();
        if result.as_ref().is_err_and(|e| {
            let cause = format!("{e:#}");
            !hud::ended(&cause) && cause != laminar_live::ASKING
        }) {
            app.switch = redial.and_then(|r| r.take());
        }
        #[cfg(target_os = "linux")]
        {
            (app.trackpad, app.pads.4) = (None, [false; 3]);
        }
        if deck() {
            app.sdl.mouse().show_cursor(true);
        } else if app.sdl.mouse().relative_mouse_mode(app.canvas.window()) {
            app.sdl.mouse().set_relative_mouse_mode(app.canvas.window(), false);
        }
        app.canvas.window_mut().set_keyboard_grab(false);
        #[cfg(windows)]
        {
            if session().is_none() {
                app.canvas.window().set_title("Laminar")?;
            }
            if gpu.as_ref().is_some_and(|g| g.failed()) {
                trace("session host: D3D11 video decode or composition failed");
                anyhow::bail!("D3D11 video decode or composition failed");
            }
        }
        match result {
            Ok(false) => {
                trace("session host ended");
                // The person ended it: take the picture away now. Closing
                // (when `viewer` goes) waits for the host to confirm.
                app.canvas.set_draw_color(ui::ABYSS);
                app.canvas.clear();
                app.canvas.present();
                return Ok(());
            }
            Ok(true) => {
                // Dial at once, then frequently while the host closes the old session.
                retry = 0;
                last.clear();
                if app.switch.is_none() {
                    trace("session host resizes");
                    viewer.resizing();
                    resized = Some(std::time::Instant::now());
                }
            }
            // The window it stands beside has closed, or this one's computer ended both.
            Err(e) if beside().is_some() && hud::ended(&format!("{e:#}")) => return Ok(()),
            // A stream that ran ends only by the host going away: reconnect.
            Err(e) if !app.quit => {
                trace(&format!("stream host ended with an error, reconnecting: {e:#}"));
                let cause = format!("{e:#}");
                if cause == laminar_live::ASKING && (!asking || picture) {
                    // The Windows shell rebuilds its row on each event.
                    emit(serde_json::json!({"event": "reconnecting", "cause": cause}));
                    app.v1_since = Some(std::time::Instant::now());
                }
                if asking && !picture && cause != laminar_live::ASKING {
                    lost = None;
                    app.v1_reconnect();
                }
                last = cause;
                retry = 1;
                lost.get_or_insert_with(std::time::Instant::now);
                if last == laminar_live::RESTARTING {
                    restarting = Some(std::time::Instant::now());
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// What startup ignored, shown at the first session.
static IGNORED: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn main() -> Result<()> {
    // An unknown option (an old shortcut, a typo) is ignored and said so,
    // in the log and on screen. Test scripts pass --strict to refuse it.
    if let Some(bad) = options::unknown(std::env::args()) {
        if std::env::args().any(|a| a == "--strict") {
            anyhow::bail!("unknown option {bad}");
        }
        trace(&format!("ignored an unknown option: {bad}"));
        let _ = IGNORED.set(format!("Ignored the unknown option {bad}"));
    }
    // The person's language, before the first text shows.
    if let Some(file) = std::env::args().find_map(|a| a.strip_prefix("--texts=").map(str::to_owned)) {
        ensure!(laminar_live::texts::set(&std::fs::read_to_string(file)?), "that language can't be read");
    }
    if std::env::args().any(|a| a == "--bridge") {
        return bridge::run();
    }
    #[cfg(target_os = "linux")]
    if streams::desktop() && !screenshot() {
        instance::listen_for_stop()?;
    }
    // "Keep session logs" in Settings, before the first session.
    laminar_live::set_logs(!shell::settings().no_logs);
    // Known before the first connect, so that one is logged too.
    if let Ok(dir) = past::root() {
        laminar_live::logs::folder(&dir);
    }
    let result = run();
    if let Err(e) = &result {
        emit(serde_json::json!({"event": "ended", "error": format!("{e:#}")}));
    }
    result
}

/// Steam Deck: full screen, controller first, a larger UI (`--deck`, or Steam's own
/// SteamDeck=1 when launched from Game Mode).
pub fn deck() -> bool {
    static DECK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DECK.get_or_init(|| {
        std::env::args().any(|a| a == "--deck") || std::env::var("SteamDeck").is_ok_and(|v| v == "1")
    })
}

pub fn steam_keyboard() {
    #[cfg(target_os = "linux")]
    if deck() {
        let _ = std::process::Command::new("xdg-open")
            .arg("steam://open/keyboard")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

/// UI scale: the display's, or 1.5 on the Deck's 7-inch 1280×800 panel; `--ui-scale=K` overrides.
pub fn ui_scale(window: &sdl3::video::Window) -> f32 {
    if let Some(k) = std::env::args().find_map(|a| a.strip_prefix("--ui-scale=").and_then(|v| v.parse::<f32>().ok())) {
        return k.clamp(0.5, 4.);
    }
    if deck() { 1.5 } else { window.display_scale().max(1.) }
}

/// The window's size until this computer has one of its own.
fn first_size() -> (u32, u32) {
    std::env::args()
        .find_map(|a| a.strip_prefix("--ui-size=").and_then(|v| v.split_once('x')).and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))))
        .unwrap_or((1280, 720))
}

fn screenshot() -> bool {
    ["LAMINAR_UI_SHOT", "LAMINAR_WAIT_SHOT", "LAMINAR_BAR_SHOT"].iter().any(|v| std::env::var_os(v).is_some())
}

fn run() -> Result<()> {
    // Text is unpacked on threads that soon end, and glibc keeps memory for each: 850 MB
    // on a Deck while an article scrolled, 430 with one store for all, at the same speed.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn mallopt(what: i32, value: i32) -> i32;
        }
        const ARENA_MAX: i32 = -8;
        unsafe { mallopt(ARENA_MAX, 1) };
    }
    #[cfg(windows)]
    {
        sdl3::hint::set("SDL_RENDER_DIRECT3D_THREADSAFE", "1");
        // One taskbar button for the app and all its streams: the WinUI app sets the
        // same AppUserModelID, so Windows groups their windows together.
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn SetCurrentProcessExplicitAppUserModelID(id: *const u16) -> i32;
        }
        let id: Vec<u16> = "Laminar.App\0".encode_utf16().collect();
        unsafe { SetCurrentProcessExplicitAppUserModelID(id.as_ptr()) };
        // The window and taskbar icon come from the exe's own Laminar.ico (resource 1),
        // so each size matches the app's, small hinted frames included.
        sdl3::hint::set("SDL_WINDOWS_INTRESOURCE_ICON", "1");
        sdl3::hint::set("SDL_WINDOWS_INTRESOURCE_ICON_SMALL", "1");
        sdl3::hint::set("SDL_MOUSE_RELATIVE_SYSTEM_SCALE", "0");
        // The click that focuses the window also reaches the host.
        sdl3::hint::set("SDL_MOUSE_FOCUS_CLICKTHROUGH", "1");
    }
    // Otherwise SDL minimizes a full-screen window even with the keyboard grabbed.
    sdl3::hint::set("SDL_ALLOW_ALT_TAB_WHILE_GRABBED", "0");
    // Linux: OpenGL on EGL, so the movie plane can import VAAPI surfaces
    // (dma-bufs) without copying them through the CPU.
    #[cfg(not(any(windows, target_vendor = "apple")))]
    {
        sdl3::hint::set("SDL_VIDEO_FORCE_EGL", "1");
        sdl3::hint::set("SDL_RENDER_DRIVER", "opengl");
    }
    // Text input stays on for typing to the host, but on the Deck that alone
    // raised Steam's on-screen keyboard at every launch. The shell has its
    // own typing wheel; Steam + X still opens the keyboard when wanted.
    if deck() {
        sdl3::hint::set("SDL_ENABLE_SCREEN_KEYBOARD", "0");
    }
    #[cfg(target_os = "linux")]
    if !deck() {
        sdl3::hint::set("SDL_APP_ID", activation::ID);
    }
    let screenshot = screenshot();
    let mut launch = streams::Launch::new();
    #[cfg(target_os = "linux")]
    let owner = if streams::desktop() && !screenshot {
        let Some(owner) = instance::Owner::start(&launch)? else { return Ok(()) };
        Some(owner)
    } else { None };
    let sdl = sdl3::init()?;
    #[cfg_attr(any(windows, target_vendor = "apple"), expect(unused_mut))]
    let mut video = sdl.video()?;
    // --ui-size=WxH: the window's size in points, for pictures (1280x800 is the Deck).
    let (ww, wh) = first_size();
    let probe = cfg!(windows) && std::env::args().any(|a| a == "--probe-video");
    let shape = |video: &sdl3::VideoSubsystem| {
        let mut window = video.window("Laminar", ww, wh);
        // Without the last one Wayland would enlarge a small picture on a dense screen.
        window.resizable().position_centered().high_pixel_density();
        // A direct launch on Windows first places the window in connect.
        // The list's stream stays hidden until a session, question or failed dial.
        if session().is_some() || cfg!(windows) && !probe {
            window.hidden();
        }
        // Screenshots (LAMINAR_UI_SHOT, which also has the pairing code, LAMINAR_WAIT_SHOT) never show a window.
        if screenshot {
            window.hidden();
        }
        #[cfg(not(windows))]
        if deck() {
            window.fullscreen();
        }
        window
    };
    #[cfg(any(windows, target_vendor = "apple"))]
    let window = shape(&video);
    #[cfg(target_vendor = "apple")]
    let mut canvas = window.build()?.into_canvas();
    // NVIDIA's EGL refuses windows under Xwayland. There the desktop's own Wayland opens
    // one, else the usual way of X does. If neither works, SDL draws without the card.
    #[cfg(not(any(windows, target_vendor = "apple")))]
    let mut canvas = {
        let open = |video: &sdl3::VideoSubsystem, name: Option<&std::ffi::CStr>| -> Result<_> { Ok(sdl3::render::create_renderer(shape(video).build()?, name)?) };
        let mut made = open(&video, None);
        if let Err(e) = &made
            && video.current_video_driver() == "x11"
            && std::env::var_os("WAYLAND_DISPLAY").is_some()
        {
            eprintln!("No window through EGL on X: {e}");
            drop(video);
            sdl3::hint::set("SDL_VIDEO_DRIVER", "wayland,x11");
            video = sdl.video()?;
            made = open(&video, None);
        }
        made.or_else(|e| {
            eprintln!("No window through EGL: {e}");
            sdl3::hint::set("SDL_VIDEO_FORCE_EGL", "0");
            open(&video, None)
        })
        .or_else(|e| {
            eprintln!("No window with OpenGL: {e}");
            sdl3::hint::set("SDL_FRAMEBUFFER_ACCELERATION", "0");
            open(&video, Some(c"software"))
        })?
    };
    // Without a graphics card OpenGL costs more than decoding does, and SDL draws the same itself for less.
    #[cfg(not(any(windows, target_vendor = "apple")))]
    if gpu::slow_gl(&canvas) && video.current_video_driver() == "x11" && std::env::var_os("SDL_RENDER_DRIVER").is_none() {
        eprintln!("No graphics card: drawing without OpenGL");
        // Or SDL hands its finished picture to OpenGL again.
        sdl3::hint::set("SDL_FRAMEBUFFER_ACCELERATION", "0");
        canvas = sdl3::render::create_renderer(canvas.into_window(), Some(c"software"))?;
    }
    // Its clipboard is read through this window's connection there.
    #[cfg(target_os = "linux")]
    let _wayland = Wayland::of(canvas.window());
    #[cfg(windows)]
    let mut canvas = sdl3::render::create_renderer(window.build()?, Some(c"direct3d11"))?;
    #[cfg(windows)]
    // Present immediately by default: network receive shares this loop, and a
    // vsync'd present blocking a refresh per frame backs up packets during motion
    // (about 16 ms more latency and lower frame rates). --present=next waits
    // for the next refresh without a queue (no tearing); --vsync blocks;
    // --paced keeps vsync but presents just before each vblank.
    gpu::set_show(&canvas, gpu::Show::from_args().unwrap_or(gpu::Show::Tear));
    #[cfg(windows)]
    if probe {
        return gpu::probe(&mut canvas, &mut sdl.event_pump()?);
    }
    canvas.window_mut().set_minimum_size(540, 300)?;
    video.text_input().start(canvas.window());
    let mut app = RefCell::new(App {
        events: sdl.event_pump()?,
        parent: front::Parent::new(),
        streams: streams::List::default(),
        share: share::Share::new(),
        #[cfg(target_os = "linux")]
        owner,
        #[cfg(target_os = "linux")]
        activation: (!deck()).then(|| activation::Display::new(canvas.window())).flatten(),
        pads: input::Pads::new(sdl.gamepad()?),
        #[cfg(target_os = "linux")]
        trackpad: None,
        #[cfg(target_os = "linux")]
        news: input::News::new(),
        canvas,
        sdl,
        redial: None,
        switch: None,
        quit: false,
        dropped: Default::default(),
        drop_click: vec![],
        placement: None,
        keys: Keys::load()?,
        v1_host: String::new(),
        v1_address: String::new(),
        v1_system: locked::System::Other,
        v1_toasted: false,
        v1_notice: IGNORED.get().cloned(),
        v1_since: None,
        v1_sheet: None,
        v1_waking: false,
        v1_look: None,
        v1_signed: None,
        v1_pair_again: false,
        v1_code: None,
        v1_left: false,
        frozen: None,
        mic: None,
        voice: false,
    });
    // LAMINAR_BAR_SHOT=OUT.bmp LAMINAR_BAR_BG=picture.bmp: the stream's bar
    // over a still picture, for pictures of it without a host.
    if let Ok(out) = std::env::var("LAMINAR_BAR_SHOT") {
        return bar_shot(app.get_mut(), &out);
    }
    let path = computers_path()?;
    let mut hosts = load(&path)?;
    {
        #[cfg(not(windows))]
        {
            let icon = include_bytes!("../ui/Laminar-64.rgba");
            let mut pixels = icon.to_vec();
            if let Ok(surface) = sdl3::surface::Surface::from_data(
                &mut pixels,
                64,
                64,
                256,
                sdl3::pixels::PixelFormat::ABGR8888,
            ) {
                app.get_mut().canvas.window_mut().set_icon(surface);
            }
        }
        // At least 480 by 320 of the UI's own units, so large text sizes still fit.
        {
            let window = app.get_mut().canvas.window_mut();
            let k = ui_scale(window) / window.pixel_density().max(0.5);
            window.set_minimum_size((480. * k).max(720.) as u32, (320. * k).max(480.) as u32)?;
        }
        #[cfg(windows)]
        {
            windows::dark_caption(app.get_mut().canvas.window());
            if !screenshot && session().is_none() && launch.address(&hosts).is_none() {
                if std::env::args().any(|s| s == "--fullscreen" || s.starts_with("--monitor=")) {
                    app.get_mut().place(None)?;
                }
                app.get_mut().canvas.window_mut().show();
            }
        }
        loop {
            shell::run(&app, &mut hosts, &path, launch)?;
            let Some(next) = app.get_mut().closed_list() else { break };
            app.get_mut().streams.refresh(&mut hosts, &path, &mut 0)?;
            launch = next;
        }
    }
    Ok(())
}

/// The window's connection to a Wayland desktop, for the clipboard. SDL keeps
/// it open for `video` in `run`, which is declared before this and so closes
/// after it. The window itself may be gone by then.
#[cfg(target_os = "linux")]
struct Wayland;
#[cfg(target_os = "linux")]
impl Wayland {
    fn of(window: &sdl3::video::Window) -> Self {
        use sdl3::sys::{properties::SDL_GetPointerProperty, video::*};
        // Safe: SDL's video closes the display, and `drop` runs before.
        unsafe {
            let display = SDL_GetPointerProperty(
                SDL_GetWindowProperties(window.raw()),
                SDL_PROP_WINDOW_WAYLAND_DISPLAY_POINTER,
                std::ptr::null_mut(),
            );
            laminar_live::viewer::wayland(display);
        }
        Self
    }
}
#[cfg(target_os = "linux")]
impl Drop for Wayland {
    fn drop(&mut self) {
        if !unsafe { laminar_live::viewer::wayland(std::ptr::null_mut()) } {
            std::process::exit(0);
        }
    }
}

impl App {
    fn v1_frame(&mut self, p: &mut ui::Painter) -> Result<(f32, f32)> {
        self.v1_sheet = None;
        let (pw, ph) = self.canvas.output_size()?;
        let (w, h) = (pw as f32 / p.k, ph as f32 / p.k);
        self.canvas.set_draw_color(ui::ABYSS);
        self.canvas.clear();
        let creator = self.canvas.texture_creator();
        if let Some((data, fw, fh, pitch, format)) = &self.frozen
            && let Ok(mut t) = creator.create_texture_static(*format, *fw, *fh)
            && t.update(None, data, *pitch as usize).is_ok()
        {
            self.canvas.copy(&t, None, FRect::new(0., 0., pw as f32, ph as f32))?;
            hud::dim(&mut self.canvas, p, w, h)?;
        }
        Ok((w, h))
    }

    /// The first connect shows the mark; a reconnect keeps the frozen picture.
    fn v1_connecting(&mut self, again: bool, cause: &str) -> Result<()> {
        let creator = self.canvas.texture_creator();
        let mut p = ui::Painter::new(&creator, ui_scale(self.canvas.window()));
        self.v1_paint(&mut p, again, cause, None)
    }

    fn v1_paint(&mut self, p: &mut ui::Painter, again: bool, cause: &str, page: Option<&mut locked::Locked>) -> Result<()> {
        let (w, h) = self.v1_frame(p)?;
        let host = self.v1_host.clone();
        let secs = self.v1_since.map_or(0., |t| t.elapsed().as_secs_f64());
        let asking = cause == laminar_live::ASKING;
        let lost = secs >= self.v1_patience(again || asking).as_secs_f64();
        let refused = page.as_ref().is_some_and(|page| page.refused());
        let offer = self.v1_look.as_mut().and_then(|l| l.shown(!asking && again && !lost))
            .or_else(|| page.as_ref().filter(|page| page.offered()).map(|_| locked::Offer::Unlock))
            .filter(|_| !refused);
        if let Some((main, offer)) = wait_sheet(cause, lost || refused, offer) {
            // Retrying behind the Lost sheet: keep it up while this attempt runs.
            let address = self.v1_address.clone();
            let buttons = hud::lost(&mut self.canvas, p, w, h, &host, &address, cause, again, offer)?;
            self.v1_sheet = Some(LostSheet { buttons, main });
        } else if again || asking {
            hud::chip(&mut self.canvas, p, w, h, &host, secs, cause)?;
        } else {
            p.t = 0.4;
            self.v1_connecting_mark(p, w, h, &host)?;
        }
        if let Some(page) = page { page.message(&mut self.canvas, p, (w, h))?; }
        ensure!(present(&mut self.canvas), "SDL present failed");
        Ok(())
    }

    /// Beside a silent stream: when someone signs out, the greeter answers long
    /// before the session is given up. An error then, and `v1_wait` offers the sign-in.
    fn login_window(&mut self, host: &Computer, stalled: bool, now: f64, looked: &mut f64) -> Result<()> {
        if !stalled || self.v1_system != locked::System::Greeter {
            self.v1_look = None;
        } else if now >= *looked {
            *looked = now + 1.;
            locked::Look::turn(&mut self.v1_look, host, self.v1_system, "", false);
            ensure!(self.v1_look.as_mut().and_then(|l| l.shown(true)).is_none(), "no one is signed in there");
        }
        Ok(())
    }

    fn waiting_for_mac(&self) -> bool {
        self.v1_system == locked::System::Greeter && self.v1_signed.is_some_and(|until| std::time::Instant::now() < until)
    }

    /// How long before Can't reach shows.
    fn v1_patience(&self, streamed: bool) -> Duration {
        if self.waiting_for_mac() {
            Duration::MAX
        } else if self.v1_waking && !streamed {
            laminar_live::wake::PATIENCE
        } else {
            hud::lost_after(streamed)
        }
    }

    fn v1_connecting_mark(&mut self, p: &mut ui::Painter, w: f32, h: f32, host: &str) -> Result<()> {
        p.mark(&mut self.canvas, w / 2. - 30., h / 2. - 70., 45., ui::State::Connecting)?;
        let title = if self.v1_waking { tr!("Waking {host}…", host = host) } else { tr!("Connecting to {host}…", host = host) };
        let title = shell::fit(p, &title, ui::Font::Semi(17), w - 48.)?;
        p.center_text(
            &mut self.canvas,
            &title,
            w / 2.,
            h / 2.,
            ui::Font::Semi(17),
            ui::MIST,
        )?;
        if self.v1_waking {
            let key = if deck() { "B" } else { "Esc" }; // English
            let line = tr!("This may take a minute. Press {key} to cancel.", key = key);
            p.center_text(&mut self.canvas, &line, w / 2., h / 2. + 30., ui::Font::Ui(13), ui::HAZE)?;
        }
        Ok(())
    }

    /// While the code shows: Cancel (Escape, B), or the commands for SSH (X).
    fn v1_code_event(&mut self, e: &Event) {
        use sdl3::gamepad::Button as B;
        if self.v1_left {
            return;
        }
        let Some(code) = &mut self.v1_code else { return };
        let window = self.canvas.window();
        let ek = ui_scale(window) / window.pixel_density().max(0.1);
        let pressed = match *e {
            Event::KeyDown { keycode: Some(Key::Escape), .. } | Event::GamepadButtonDown { button: B::East, .. } => Some(0),
            Event::GamepadButtonDown { button: B::West, .. } => Some(1),
            Event::MouseButtonDown { x, y, .. } => {
                let (x, y) = (x / ek, y / ek);
                let hit = |r: &FRect| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h;
                code.buttons.iter().position(hit)
            }
            _ => None,
        };
        match pressed {
            Some(0) => {
                self.v1_left = true;
                laminar_live::viewer::stop_asking();
            }
            Some(1) => code.ssh = !code.ssh,
            Some(i) => {
                if let Some((_, run)) = panel::over_ssh(&code.digits).commands.get(i - 2)
                    && window.subsystem().clipboard().set_clipboard_text(run).is_ok()
                {
                    code.copied = Some(i - 2);
                }
            }
            None => {}
        }
    }
    /// The four digits to type on the computer.
    fn v1_show_code(&mut self) -> Result<()> {
        let creator = self.canvas.texture_creator();
        let mut p = ui::Painter::new(&creator, ui_scale(self.canvas.window()));
        let (w, h) = self.v1_frame(&mut p)?;
        let host = &self.v1_host;
        let Some(code) = &mut self.v1_code else { return Ok(()) };
        let c = &mut self.canvas;
        let mid = w / 2.;
        let mut y = ((h - if code.ssh { 460. } else { 300. }) / 2. - h * 0.04).max(24.);
        let title = shell::fit(&mut p, &tr!("Pair with {host}", host = host), ui::Font::Semi(28), w - 48.)?;
        p.center_text(c, &title, mid, y, ui::Font::Semi(28), ui::MIST)?;
        y += 46.;
        let (note, ink) = if code.again {
            (tr!("That code didn’t match. Type this new code.").to_owned(), ui::CORAL)
        } else {
            (tr!("Type this code in Laminar on {host}.", host = host), ui::HAZE)
        };
        for line in hud::wrap(&mut p, &note, ui::Font::Ui(14), w - 48., 3)? {
            let line = shell::fit(&mut p, &line, ui::Font::Ui(14), w - 48.)?;
            p.center_text(c, &line, mid, y, ui::Font::Ui(14), ink)?;
            y += 20.;
        }
        y += 20.;
        let (bw, bh, gap) = (64., 80., 12.);
        for (i, d) in code.digits.chars().enumerate() {
            let r = FRect::new(mid - (4. * bw + 3. * gap) / 2. + i as f32 * (bw + gap), y, bw, bh);
            p.card(c, r, 12., ui::RAISED, ui::LINE)?;
            p.center_text(c, &d.to_string(), r.x + bw / 2., r.y + 16., ui::Font::Mono(36), ui::MIST)?;
        }
        y += bh + 18.;
        let left = code.until.saturating_duration_since(std::time::Instant::now()).as_secs();
        p.center_text(c, &tr!("Code expires in {time}", time = format!("{}:{:02}", left / 60, left % 60)), mid, y, ui::Font::Ui(13), ui::HAZE)?;
        y += 34.;
        let ssh = panel::over_ssh(&code.digits);
        let mut copies = vec![];
        if code.ssh {
            let wide = (w - 48.).min(700.);
            let x = mid - wide / 2.;
            p.text(c, &ssh.note, x, y, ui::Font::Ui(13), ui::HAZE)?;
            y += 26.;
            for (i, (on, run)) in ssh.commands.iter().enumerate() {
                p.text(c, on, x, y + 6., ui::Font::Ui(13), ui::HAZE)?;
                let copy = FRect::new(x + wide - 72., y, 72., 28.);
                shell::button(&mut p, c, copy, if code.copied == Some(i) { tr!("Copied") } else { tr!("Copy") }, shell::Btn::Secondary)?;
                copies.push(copy);
                let lines = hud::wrap(&mut p, run, ui::Font::Mono(12), wide - 72. - 72. - 12., 3)?;
                for (n, line) in lines.iter().enumerate() {
                    p.text(c, line, x + 72., y + 7. + 17. * n as f32, ui::Font::Mono(12), ui::MIST)?;
                }
                y += 36. + 17. * (lines.len() - 1) as f32;
            }
            y += 12.;
        }
        let mut buttons = vec![FRect::new(mid - 148., y, 120., 36.), FRect::new(mid - 12., y, 160., 36.)];
        shell::button(&mut p, c, buttons[0], tr!("Cancel"), shell::Btn::Secondary)?;
        shell::button(&mut p, c, buttons[1], &ssh.title, shell::Btn::Secondary)?;
        buttons.extend(copies);
        code.buttons = buttons;
        if let Ok(shot) = std::env::var("LAMINAR_UI_SHOT")
            && let Ok(surface) = self.canvas.read_pixels(None)
        {
            let _ = surface.save_bmp(&shot);
        }
        ensure!(present(&mut self.canvas), "SDL present failed");
        Ok(())
    }

    fn v1_reconnect(&mut self) {
        self.v1_since = None;
        self.v1_sheet = None;
        self.v1_look = None;
        self.v1_waking = false;
    }

    /// Without a page here, Sign in leaves the dial and opens one in v1_wait.
    fn v1_lost_events(&mut self, k: f32, mut wait: Option<&mut locked::Locked>, shortcut: Option<LostPress>) -> Option<LostPress> {
        while let Some(e) = self.event() {
            if self.v1_code.is_some() {
                self.v1_code_event(&e);
                continue;
            }
            let ek = k / self.canvas.window().pixel_density().max(0.1);
            if let Some(page) = &mut wait && page.event(&e, ek) {
                continue;
            }
            let Some(press) = lost_press(&e, ek, self.v1_sheet, shortcut) else { continue };
            match press {
                LostPress::Back | LostPress::Reconnect => {}
                LostPress::Pair => self.v1_pair_again = true,
                LostPress::SignIn => {
                    if let Some(page) = &mut wait {
                        page.show();
                        continue;
                    }
                }
            }
            return Some(press);
        }
        None
    }

    /// Keep the same locked connection while the outstanding dial answers.
    fn v1_prompt(&mut self, page: &mut locked::Locked, p: &mut ui::Painter, asking: bool) -> Result<Option<LostPress>> {
        page.poll_prompt();
        // Even with the page closed, the connection waiting after Yes
        // needs to hear that the app went into the background.
        let shortcut = (page.open || self.v1_sheet.is_some()).then_some(LostPress::Reconnect);
        let press = self.v1_lost_events(p.k, Some(page), shortcut);
        if page.open {
            page.name.clone_from(&self.v1_host);
            let (w, h) = self.canvas.output_size()?;
            self.v1_sheet = None;
            page.draw(&mut self.canvas, p, (w as f32 / p.k, h as f32 / p.k))?;
            ensure!(present(&mut self.canvas), "SDL present failed");
            page.presented();
        } else if asking {
            self.v1_paint(p, true, laminar_live::ASKING, Some(page))?;
        }
        Ok(press)
    }

    /// Reconnecting chip (Connecting before any stream ran), then
    /// the Lost sheet, which stays up through the retries behind it until
    /// Reconnect or Back. Returns false to go back to the computers; true to
    /// try again (now or after `delay`).
    fn v1_wait(&mut self, delay: Duration, cause: &str, streamed: bool, computer: &Computer,
               mut sign_in: bool, prompt: Option<&mut locked::Locked>) -> Result<bool> {
        let creator = self.canvas.texture_creator();
        let k = ui_scale(self.canvas.window());
        let mut p = ui::Painter::new(&creator, k);
        let since = *self.v1_since.get_or_insert_with(std::time::Instant::now);
        let start = std::time::Instant::now();
        // Another device took over: offer Reconnect and wait for the person,
        // or two viewers would take the session from each other forever.
        // A busy host likewise: retrying would never get in, and taking
        // over is the person's choice.
        // Disconnect or removal on the host is final too: say so and wait.
        let taken = hud::ended(cause)
            || (hud::busy(cause) && since.elapsed() >= laminar_live::BUSY_GRACE);
        let patience = self.v1_patience(streamed);
        let lost = |since: std::time::Instant| taken || since.elapsed() >= patience;
        let address = self.v1_address.clone();
        let signed = self.v1_signed.is_some_and(|until| start < until);
        if !prompt.as_ref().is_some_and(|page| page.open || page.refused()) {
            locked::Look::turn(&mut self.v1_look, computer, self.v1_system, cause, signed);
        }
        if let Some(page) = prompt {
            while !retry_due(start.elapsed(), delay, false, page.open) {
                let press = self.v1_prompt(page, &mut p, true)?;
                if self.quit || press == Some(LostPress::Back) { return Ok(false) }
                if press == Some(LostPress::Reconnect) { break }
                std::thread::sleep(Duration::from_millis(if page.open { 16 } else { 33 }));
            }
            return Ok(true);
        }
        let mut page = locked::Locked::new(&creator, &address, &self.v1_host, self.v1_system);
        let mut shown = false;
        while sign_in || !retry_due(start.elapsed(), delay, taken, page.open) {
            let offer = self.v1_look.as_mut().and_then(|l| l.shown(streamed && !lost(since)));
            let main = lost_main(cause, offer);
            page.poll(None);
            if sign_in {
                page.show();
                sign_in = false;
            }
            if page.done {
                self.v1_reconnect();
                self.v1_signed = Some(locked::signed_in(self.v1_system));
                if self.v1_system == locked::System::Greeter {
                    emit(serde_json::json!({"event": "signed-in"}));
                }
                return Ok(true);
            }
            if let Some(press) = self.v1_lost_events(k, Some(&mut page), Some(main)) {
                if press == LostPress::Reconnect { self.v1_reconnect(); }
                return Ok(press == LostPress::Reconnect);
            }
            if self.quit {
                return Ok(false);
            }
            let host = self.v1_host.clone();
            page.name.clone_from(&host);
            p.t = since.elapsed().as_secs_f32();
            let (w, h) = self.v1_frame(&mut p)?;
            if page.open {
                page.draw(&mut self.canvas, &mut p, (w, h))?;
                ensure!(present(&mut self.canvas), "SDL present failed");
                page.presented();
                std::thread::sleep(Duration::from_millis(16));
                continue;
            }
            if !lost(since) && offer.is_none() {
                if streamed {
                    hud::chip(&mut self.canvas, &mut p, w, h, &host, since.elapsed().as_secs_f64(), cause)?;
                } else {
                    self.v1_connecting_mark(&mut p, w, h, &host)?;
                }
            } else {
                if !shown && !streamed && session().is_some() && std::env::var_os("LAMINAR_WAIT_SHOT").is_none() {
                    self.canvas.window().set_title(&host)?;
                    self.canvas.window_mut().show();
                    shown = true;
                }
                let buttons = hud::lost(&mut self.canvas, &mut p, w, h, &host, &address, cause, streamed, offer)?;
                self.v1_sheet = Some(LostSheet { buttons, main });
            }
            page.notice(&mut self.canvas, &mut p, (w, h), FRect::new(0., 0., 0., 0.))?;
            // LAMINAR_WAIT_SHOT=PREFIX: save PREFIX-wait.bmp and PREFIX-lost.bmp once each (Deck screenshots).
            if let Ok(prefix) = std::env::var("LAMINAR_WAIT_SHOT") {
                let name = format!("{prefix}-{}.bmp", if self.v1_sheet.is_some() { "lost" } else { "wait" });
                if !std::path::Path::new(&name).exists()
                    && let Ok(surface) = self.canvas.read_pixels(None)
                {
                    let _ = surface.save_bmp(&name);
                }
                // LAMINAR_WAIT_PRESS=1 (with the shot): press the sheet's
                // primary button once the Lost sheet is saved.
                if self.v1_sheet.is_some() && std::env::var_os("LAMINAR_WAIT_PRESS").is_some() {
                    if main == LostPress::Pair {
                        self.v1_pair_again = true;
                        return Ok(false);
                    }
                    self.v1_reconnect();
                    return Ok(true);
                }
            }
            ensure!(present(&mut self.canvas), "SDL present failed");
            std::thread::sleep(Duration::from_millis(33));
        }
        Ok(true)
    }
}

#[test]
fn another_window_saves_the_pairing_without_moving_or_renaming_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("computers.json");
    let old = Computer { address: "two".into(), name: "desk".into(), saved: vec![1] };
    let mut hosts = vec![Computer { address: "one".into(), ..Default::default() }, old.clone()];
    save(&path, &hosts)?;
    let mut stale = hosts.clone();
    let next = Computer { saved: vec![2], name: String::new(), ..old.clone() };
    keep_opened(&next, &mut hosts, &path, true)?;
    assert_eq!(hosts[1].saved, [2]);
    assert_eq!(load(&path)?[1].name, "desk");
    keep_opened(&Computer { saved: vec![3], ..old.clone() }, &mut stale, &path, true)?;
    assert_eq!(load(&path)?[1].saved, [2]);
    save(&path, &[])?;
    keep_opened(&old, &mut hosts, &path, true)?;
    assert!(load(&path)?.is_empty());
    Ok(())
}

#[test]
fn the_log_never_names_a_peer() {
    assert_eq!(scrub("connect 100.64.0.12:49873: timed out"), "connect ADDR timed out");
    assert_eq!(scrub("to [fd7a:115c::1]:9, (os error 10055)"), "to ADDR (os error 10055)");
    assert_eq!(scrub("session host 1797900000000001 started"), "session host 1797900000000001 started");
}

#[test]
fn a_press_goes_to_the_lost_sheet_that_was_drawn() {
    use LostPress::*;
    use locked::Offer;
    use sdl3::gamepad::Button as B;
    let click = |y| Event::MouseButtonDown {
        timestamp: 0, window_id: 1, which: 0, mouse_btn: sdl3::mouse::MouseButton::Left, clicks: 1, x: 60., y,
    };
    let pad = |button| Event::GamepadButtonDown { timestamp: 0, which: 1.into(), button };
    let enter = Event::KeyDown {
        timestamp: 0, window_id: 1, which: 0, raw: 0, keycode: Some(Key::Return),
        scancode: None, keymod: sdl3::keyboard::Mod::empty(), repeat: false,
    };
    let buttons = (FRect::new(20., 10., 30., 10.), FRect::new(20., 30., 30., 10.));
    for (cause, offer, action) in [
        ("", Some(Offer::Unlock), SignIn),
        ("", Some(Offer::SignIn), SignIn),
        ("", Some(Offer::Changed), Reconnect),
        (laminar_live::BUSY, None, Reconnect),
        (laminar_live::REMOVED, None, Pair),
        (laminar_live::FORGOTTEN, None, Pair),
        ("timed out", None, Reconnect),
    ] {
        let sheet = Some(LostSheet { buttons, main: lost_main(cause, offer) });
        for e in [&click(30.), &enter, &pad(B::South), &pad(B::Start)] {
            assert_eq!(lost_press(e, 2., sheet, None), Some(action));
            assert_eq!(lost_press(e, 2., None, None), None);
        }
        assert_eq!(lost_press(&click(70.), 2., sheet, None), Some(Back));
        assert_eq!(lost_press(&click(50.), 2., sheet, None), None);
    }
    // While waiting, shortcuts work on the chip but a click can't hit the next sheet.
    assert_eq!(lost_press(&click(30.), 2., None, Some(SignIn)), None);
    assert_eq!(lost_press(&enter, 2., None, Some(Reconnect)), Some(Reconnect));
    assert_eq!(lost_press(&pad(B::East), 2., None, None), Some(Back));
}

#[test]
fn resize_retries_stay_short_while_the_host_is_busy() {
    for retry in 1..=5 {
        let age = Duration::from_millis(900 * u64::from(retry));
        assert_eq!(retry_delay("", retry, false, false, Some(age)), Duration::from_millis(250));
    }
    assert_eq!(retry_delay("", 5, false, false, Some(laminar_live::BUSY_GRACE)), Duration::from_secs(8));
    assert_eq!(retry_delay("", 1, false, false, None), Duration::from_millis(500));
}

#[test]
fn the_first_dial_and_a_resize_start_with_connecting() {
    assert_eq!(dial_event(0), "connecting");
    assert_eq!(dial_event(1), "reconnecting");
}

#[test]
fn a_handshake_does_not_clear_a_permission_prompt() {
    let first = std::time::Instant::now();
    let mut since = None;
    let cause = laminar_live::ASKING;
    for now in [first, first + Duration::from_secs(3)] {
        since.get_or_insert(now);
        let delay = retry_delay(cause, 1, false, true, None);
        let connected = stream_started(cause, false, &mut since);
        assert_eq!((connected, since, delay), (false, Some(first), Duration::from_secs(2)));
    }
    let delay = retry_delay(cause, 1, false, false, None);
    let enter = Event::GamepadButtonDown { timestamp: 0, which: 1.into(), button: sdl3::gamepad::Button::South };
    for (offer, lost) in [(Some(locked::Offer::Unlock), false), (None, true)] {
        let (main, _) = wait_sheet(cause, lost, offer).unwrap();
        let sheet = LostSheet { main, buttons: (FRect::new(0., 0., 1., 1.), FRect::new(1., 0., 1., 1.)) };
        assert!(!retry_due(delay / 2, delay, false, false));
        assert!(retry_due(delay, delay, false, false), "prompt retries even behind {main:?}");
        assert!(!stream_started(cause, false, &mut since));
        let press = lost_press(&enter, 1., Some(sheet), None);
        assert_eq!(press, Some(if lost { LostPress::Reconnect } else { LostPress::SignIn }));
        if !lost {
            assert!(!retry_due(delay, delay, false, true));
            assert!(retry_due(delay, delay, false, false));
        }
        assert_eq!(since, Some(first));
    }
    assert!(wait_sheet(cause, false, None).is_none());
    assert!(stream_started(cause, true, &mut since));
    assert!(since.is_none());
    assert!(stream_started(laminar_live::RESTARTING, false, &mut since));
}
