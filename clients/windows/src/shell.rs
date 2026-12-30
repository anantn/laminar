//! UI v1 screens: Computers, Pair and Settings (first cut).
use super::{locked::System, App, Computer, Key, connect, past, sessions, sessions::Sessions, storage, streams, ui::*};
use anyhow::Result;
use laminar_live::{
    monitors::{self, Choice, Monitor},
    viewer::Viewer,
};
use sdl3::{event::Event, render::FRect};
use std::{cell::RefCell, path::Path, time::Instant};

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub struct Settings {
    /// Computers to connect on their own screen instead of a separate display.
    #[serde(default)]
    pub host_screen: Vec<String>,
    /// Computers that turn their own monitors off for the session and show
    /// only the separate display (Windows hosts; others keep a separate display).
    #[serde(default)]
    pub viewer_only: Vec<String>,
    /// Computers someone set to a separate display beside their own monitors.
    /// Before this list, a separate display was simply the absence of a
    /// choice, so those computers move to the new default.
    #[serde(default)]
    pub separate: Vec<String>,
    /// The screen choices each computer offered when last connected
    /// (Viewer::screens: 1 separate display, 2 its own screen, 4 viewer only).
    #[serde(default)]
    pub screens: std::collections::BTreeMap<String, u32>,
    /// The launchers each computer could open when last asked or connected, as id and
    /// name, and the id of the one to start in (none: the desktop).
    #[serde(default)]
    pub launchers: std::collections::BTreeMap<String, Vec<(String, String)>>,
    #[serde(default)]
    pub start_in: std::collections::BTreeMap<String, String>,
    /// Each computer's own monitors when last connected, the main one first,
    /// and the id of the one to show (none: the main one).
    #[serde(default)]
    pub monitors: std::collections::BTreeMap<String, Vec<Monitor>>,
    #[serde(default)]
    pub monitor: std::collections::BTreeMap<String, String>,
    /// The Windows PCs among them, whose locked screens can be reached (`locked`).
    #[serde(default)]
    pub windows: Vec<String>,
    /// Macs can answer before anyone signs in.
    #[serde(default)]
    pub mac: Vec<String>,
    /// Computers whose speakers keep playing during a session (default: muted there).
    #[serde(default)]
    pub host_speakers: Vec<String>,
    /// "Keep session logs" turned off: no timing rows on either side.
    #[serde(default)]
    pub no_logs: bool,
    /// Computers whose sound is off here (More's Sound row).
    #[serde(default)]
    pub quiet: Vec<String>,
    /// Bandwidth caps in Mb/s, by computer address (none: Automatic).
    #[serde(default)]
    pub limits: Vec<(String, u32)>,
    /// Picture sizes by computer address, as a width (none: Match window).
    #[serde(default)]
    pub sizes: Vec<(String, u32)>,
    /// Whether each computer's session was last left full screen: the next
    /// connect starts the same way. Every setting is the last one used.
    #[serde(default)]
    pub full_screen: std::collections::BTreeMap<String, bool>,
    /// The viewer's monitor and window, beside the full screen choice above.
    #[serde(default)]
    pub places: std::collections::BTreeMap<String, super::placement::Place>,
    /// The quick menu as arranged here (Edit quick menu), its spots and the person's
    /// shortcuts, by `bar_of`'s name for the computer.
    #[serde(default)]
    pub bars: std::collections::BTreeMap<String, laminar_live::shortcut::Bar>,
    /// One for all, before each computer had its own. It was made for a Mac.
    #[serde(default)]
    pub bar: laminar_live::shortcut::Bar,
    /// The computers whose apps may open this microphone while they listen.
    #[serde(default)]
    pub microphone: Vec<String>,
    /// The menu was opened here once: the start of a session no longer says how.
    #[serde(default)]
    pub menu_opened: bool,
    /// The hint about switching apps on this computer has been shown once.
    #[serde(default)]
    pub alt_tab_explained: bool,
}

/// The menu was opened: from now on the start of a session doesn't say how.
pub fn opened_menu() {
    let _ = change(|set| set.menu_opened = true);
}

/// Keep the microphone's switch for a computer that says when its apps listen.
pub fn keep_microphone(address: &str, on: bool) {
    let _ = change(|set| {
        if set.microphone.iter().any(|a| a == address) != on {
            turn(set, address, "microphone", on);
        }
    });
}

/// The fixed picture sizes offered after Match window (the Mac's list).
pub const SIZES: [u32; 3] = [2560, 1920, 1280];

pub fn size_height(width: u32) -> u32 {
    match width {
        2560 => 1440,
        1920 => 1080,
        w => w * 5 / 8,
    }
}

/// A computer's picture width, 0 to match the window.
pub fn size(set: &Settings, address: &str) -> u32 {
    set.sizes.iter().find(|(a, _)| a == address).map_or(0, |l| l.1)
}

pub fn size_name(width: u32) -> String {
    if width == 0 { tr!("Match window").into() } else { format!("{width} × {}", size_height(width)) }
}

/// Keep one per-computer choice: 0 for screen, 1 bandwidth, 2 size.
pub fn choose(set: &mut Settings, address: &str, what: u8, value: u32) {
    match what {
        0 => {
            set.host_screen.retain(|a| a != address);
            set.viewer_only.retain(|a| a != address);
            set.separate.retain(|a| a != address);
            match value {
                0 => set.separate.push(address.into()),
                2 => set.viewer_only.push(address.into()),
                _ => set.host_screen.push(address.into()),
            }
            if let Some(id) = monitors::id(own_monitors(set, address), value).map(str::to_owned) {
                set.monitor.insert(address.into(), id);
            }
        }
        1 | 2 => {
            let list = if what == 1 { &mut set.limits } else { &mut set.sizes };
            list.retain(|(a, _)| a != address);
            if value > 0 {
                list.push((address.into(), value));
            }
        }
        3 => {
            let chosen = launchers(set, address).get((value as usize).wrapping_sub(1)).map(|l| l.0.clone());
            set.start_in.insert(address.into(), chosen.unwrap_or_default());
        }
        _ => {}
    }
}

/// For `Choose`: a monitor of `further`, for a window of its own.
pub const MONITORS: u8 = 4;
/// A per-computer choice's options, as on the Mac: 0 screen, 1 bandwidth, 2 size, 3 start in.
pub fn options(set: &Settings, address: &str, short: &str, what: u8) -> (Vec<Choice>, u32) {
    let plain = |(name, v)| (name, v, String::new(), String::new());
    match what {
        0 => (
            screens(set, address, short),
            screen_now(set, address),
        ),
        1 => (
            std::iter::once(0).chain(LIMITS).map(|m| plain((limit_name(m), m))).collect(),
            limit(set, address),
        ),
        3 => {
            let all = launchers(set, address);
            let names = std::iter::once(tr!("Desktop")).chain(all.iter().map(|l| &*l.1));
            let now = all.iter().position(|l| l.0 == start_in(set, address)).map_or(0, |i| i + 1);
            (names.zip(0..).map(|(name, i)| plain((name.to_owned(), i))).collect(), now as u32)
        }
        _ => (std::iter::once(0).chain(SIZES).map(|m| plain((size_name(m), m))).collect(), size(set, address)),
    }
}

/// One row of a computer's page.
pub struct Row {
    pub what: &'static str,
    /// "{name}" stands for the computer's.
    pub title: String,
    /// A small line, only when something is wrong.
    pub note: &'static str,
    pub kind: Kind,
}
pub enum Kind {
    Switch(bool),
    /// One of `options`.
    Pick(u8),
}

/// What a computer's page offers, in order: icons.json's "page". The page here and the
/// Windows app's (through the bridge) both show this list, so neither can lack a row.
/// `lacking` is `mic::lacking`.
pub fn rows(set: &Settings, address: &str, lacking: Option<&'static str>) -> Vec<Row> {
    let has = |list: &[String]| list.iter().any(|a| a == address);
    let row = |what, title: &str, kind| Row { what, title: title.into(), note: "", kind };
    let mut all = vec![
        row("mute", &tr!("Mute speakers on {name}", name = "{name}"), Kind::Switch(!has(&set.host_speakers))),
        Row { note: lacking.unwrap_or_default(), ..row("microphone", tr!("Use microphone"), Kind::Switch(has(&set.microphone))) },
        row("screen", tr!("Screen"), Kind::Pick(0)),
        row("start", tr!("Start in"), Kind::Pick(3)),
        row("resolution", tr!("Resolution"), Kind::Pick(2)),
        row("bandwidth", tr!("Bandwidth"), Kind::Pick(1)),
    ];
    // No row for a computer that offers one choice only.
    all.retain(|r| match r.kind {
        Kind::Pick(0) => screen_values(set, address).len() > 1,
        Kind::Pick(3) => !launchers(set, address).is_empty(),
        _ => true,
    });
    all
}

/// A row's switch, on or off.
pub fn turn(set: &mut Settings, address: &str, what: &str, on: bool) {
    let (list, on) = match what {
        "mute" => (&mut set.host_speakers, !on),
        "microphone" => (&mut set.microphone, on),
        _ => return,
    };
    list.retain(|a| a != address);
    if on {
        list.push(address.into());
    }
}

/// The line that several choices share (a computer's monitors), and the first of them:
/// it is drawn once, above that one.
pub fn shared_line(list: &[Choice]) -> Option<(usize, String)> {
    let at = list.windows(2).position(|two| !two[0].3.is_empty() && two[0].3 == two[1].3)?;
    Some((at, list[at].3.clone()))
}

/// The computer being streamed, for the panel's choices.
pub static CURRENT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// It has a Screen choice (Windows and Mac hosts, or not yet known).
pub static CURRENT_SCREENS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// The computer's monitors that another window can show, and the windows that do.
type Open = Vec<(String, std::process::Child)>;
static FURTHER: std::sync::Mutex<(Vec<Monitor>, Open)> = std::sync::Mutex::new((vec![], vec![]));
/// For the pictures: how many count as open.
static PRETEND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub fn pretend(open: usize) {
    PRETEND.store(open, std::sync::atomic::Ordering::Relaxed);
}
/// Each, and whether a window shows it now.
pub fn further() -> Vec<(Monitor, bool)> {
    let mut all = FURTHER.lock().unwrap();
    all.1.retain_mut(|(_, window)| matches!(window.try_wait(), Ok(None)));
    let pretend = PRETEND.load(std::sync::atomic::Ordering::Relaxed);
    let open = |i, m: &Monitor| i < pretend || all.1.iter().any(|(id, _)| *id == m.id);
    all.0.iter().enumerate().map(|(i, m)| (m.clone(), open(i, m))).collect()
}
pub fn can_show(monitors: &[Monitor]) {
    FURTHER.lock().unwrap().0 = monitors.to_vec();
}
/// Opens monitor `at` of `further` in a window of its own, or closes that window. It is
/// this program once more, and ends when this one's session does, as the computer ends
/// its stream.
pub fn turn_window(address: &str, at: u32) -> Result<()> {
    let Some((monitor, open)) = further().get(at as usize).cloned() else { return Ok(()) };
    let mut all = FURTHER.lock().unwrap();
    if open {
        for (_, window) in all.1.iter_mut().filter(|w| w.0 == monitor.id) {
            use std::io::Write;
            window.stdin.as_mut().map_or(Ok(()), |to| to.write_all(b"close\n"))?;
        }
        return Ok(());
    }
    let mut window = std::process::Command::new(std::env::current_exe()?);
    window.args([format!("--session={address}"), format!("--beside={}", monitor.id), "--windowed".into()]);
    window.args(std::env::args().filter(|a| ["--profile=", "--title=", "--texts="].iter().any(|o| a.starts_with(o))));
    window.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
    let mut child = window.spawn()?;
    let out = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader};
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str::<serde_json::Value>(&line) && event["event"] == "front" {
                super::emit(event);
            }
        }
    });
    all.1.push((monitor.id, child));
    Ok(())
}

/// The bandwidth caps offered, in Mb/s, after Automatic (the Mac's list).
pub const LIMITS: [u32; 6] = [50, 30, 20, 10, 5, 2];

/// A computer's bandwidth cap in Mb/s, 0 for Automatic.
pub fn limit(set: &Settings, address: &str) -> u32 {
    set.limits.iter().find(|(a, _)| a == address).map_or(0, |l| l.1)
}

pub fn limit_name(mbps: u32) -> String {
    if mbps == 0 { tr!("Automatic").into() } else { tr!("Up to {mbps} Mb/s", mbps = mbps) }
}

/// A short list chosen from with A (or a click), over the page.
struct Picker {
    title: String,
    options: Vec<(String, Hit)>,
    current: usize,
    /// Group headings, each before the option at that index (Start in:
    /// Game launchers, then Programs).
    heads: Vec<(usize, String)>,
    /// How far a list taller than the screen is scrolled; None until drawn,
    /// which brings the current choice into view.
    top: Option<f32>,
}

/// Start in's groups, the same on every viewer: Desktop, then the launchers,
/// then the programs open there (ids "app:…").
/// Headings only when there are programs; a list of launchers alone reads as
/// before.
pub fn start_in_heads(set: &Settings, address: &str) -> Vec<(usize, &'static str)> {
    let all = launchers(set, address);
    let Some(first_app) = all.iter().position(|l| l.0.starts_with("app:")) else { return vec![] };
    let mut heads = vec![];
    if first_app > 0 {
        heads.push((1, tr!("Game launchers")));
    }
    heads.push((first_app + 1, tr!("Apps")));
    heads
}

thread_local! {
    static PICKER: RefCell<Option<Picker>> = const { RefCell::new(None) };
    /// The controller's focus: the centre of the focused control, kept from
    /// frame to frame; None puts it on the page's first choice.
    static FOCUS: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
    /// The open picker's list area, top and bottom, for the controller's focus.
    static PICK_BODY: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
    /// The last frame's controls, for the controller.
    static HITS: RefCell<Vec<(FRect, Hit)>> = const { RefCell::new(Vec::new()) };
}

enum Screen {
    Computers,
    Address(String),
    /// No pairing came of the code this device showed, and why.
    Unpaired { address: String, error: String },
    /// A QR code for a phone that is already paired.
    Invite(Box<Invited>),
    Settings,
    /// The Computers view asking to confirm Remove.
    Forget,
    /// The selected computer's past and running sessions.
    Sessions(Box<Sessions>),
}

/// The QR code on screen, and what came of it.
struct Invited {
    /// Listens while it is here.
    invite: Option<laminar_live::vouch::Invite>,
    side: usize,
    dark: Vec<bool>,
    until: Instant,
    /// The phone that looks at it.
    phone: String,
    /// The end: what to say first, then the rest.
    said: Option<(String, Vec<String>)>,
}
impl Invited {
    fn new() -> Self {
        let mut all = Self { invite: None, side: 0, dark: vec![], until: Instant::now() + laminar_live::vouch::LIFE, phone: String::new(), said: None };
        match laminar_live::vouch::Invite::new(&laminar_live::viewer::device_name()).and_then(|i| Ok((i.squares()?, i))) {
            Ok(((side, dark), invite)) => (all.side, all.dark, all.invite) = (side, dark, Some(invite)),
            Err(e) => {
                eprintln!("QR code: {e:#}");
                all.said = Some((tr!("Couldn’t create a pairing code. Check this device’s network and try again.").into(), vec![]));
            }
        }
        all
    }
    /// Once a frame. The computers a phone added, to save.
    fn poll(&mut self) -> Option<laminar_live::viewer::Granted> {
        use laminar_live::vouch;
        let (state, text) = self.invite.as_ref()?.poll();
        match state {
            vouch::WAITING => self.phone.clear(),
            vouch::LOOKING => self.phone = text,
            vouch::DONE => {
                self.invite = None;
                return laminar_live::viewer::granted(&text);
            }
            _ => {
                self.invite = None;
                self.said = Some((tr!("That code has expired.").into(), vec![]));
            }
        }
        None
    }
}
/// Pick an address before locking the file. Replace any of this computer's addresses.
pub struct Pairing {
    addresses: Vec<String>,
    computer: Computer,
}
impl Pairing {
    pub fn new(c: laminar_live::viewer::GrantedHost) -> Option<Self> {
        let up = |a: &&String| Viewer::reachable(a) == 1;
        let address = c.addresses.iter().find(up).or(c.addresses.first())?.clone();
        Some(Self { addresses: c.addresses, computer: Computer { address, name: c.name, saved: c.saved } })
    }
    pub fn insert(self, hosts: &mut Vec<Computer>) -> String {
        hosts.retain(|h| !self.addresses.contains(&h.address));
        let name = self.computer.name.clone();
        hosts.insert(0, self.computer);
        name
    }
}
/// Saves what a phone added, and says so.
fn admit(all: laminar_live::viewer::Granted, hosts: &mut Vec<Computer>, path: &Path) -> Result<(String, Vec<String>)> {
    let mut names = vec![];
    for pairing in all.added.into_iter().filter_map(Pairing::new) {
        *hosts = storage::computers(path, |hosts| names.push(pairing.insert(hosts)))?;
    }
    let head = match &names[..] {
        [] => tr!("No computers were added").into(),
        [one] => tr!("{one} is ready", one = one),
        all => count!(all.len(), "1 computer is ready", "{n} computers are ready"),
    };
    let mut rest = vec![];
    if !names.is_empty() {
        rest.push(tr!("{device} added {names}.", device = all.by, names = names.join(", ")));
    }
    rest.extend(all.failed.iter().map(|(name, why)| format!("{name}: {why}")));
    Ok((head, rest))
}

#[derive(Clone)]
enum Hit {
    Status,
    Select(usize),
    Connect,
    Forget,
    PairNew,
    Settings,
    ForgetAsk,
    Screen(u32),
    /// A switch of `rows`, on or off.
    Turn(&'static str, bool),
    Logs,
    Cancel,
    AddressContinue,
    /// The computer doesn't know this device: open pairing for it.
    PairAgain,
    /// Show a new code for this address, or a new QR code.
    ShowCode(String),
    Invite,
    Quit,
    Sessions,
    Past(sessions::Tap),
    /// Open a picker: `options`' 0 Screen, 1 Bandwidth, 2 Resolution, 3 Start in.
    Pick(u8),
    Size(u32),
    Limit(u32),
    StartIn(u32),
    /// Close a picker without a change.
    Close,
}

fn settings_path() -> Result<std::path::PathBuf> {
    #[cfg(windows)]
    return super::windows::file("ui", "json");
    #[cfg(not(windows))]
    Ok(sdl3::filesystem::get_pref_path("Laminar", "Desktop")?.join("ui.json")) // English
}

/// The saved connect-time screen for a computer: 0 a separate display, 1 its
/// own screen, 2 the separate display alone; with none saved, the default
/// every viewer shares (laminar_live::DEFAULT_SCREEN).
/// A choice the computer doesn't offer gives way to the default, or else to
/// the first it offers. One that offered only its own screen is asked for the
/// choice all the same: it may have been updated since, and otherwise shows its
/// own screen anyway.
pub fn screen_choice(set: &Settings, address: &str) -> u32 {
    let saved = if set.host_screen.iter().any(|a| a == address) {
        1
    } else if set.viewer_only.iter().any(|a| a == address) {
        2
    } else if set.separate.iter().any(|a| a == address) {
        0
    } else {
        laminar_live::DEFAULT_SCREEN
    };
    let offered = offered_screens(set, address);
    if offered == 2 {
        return saved;
    }
    [saved, laminar_live::DEFAULT_SCREEN, 0, 1, 2].into_iter().find(|v| offered & (1 << v) != 0).unwrap_or(saved)
}
/// The screen choices a computer offers, as bits 1 << choice; all three
/// for one never connected or too old to say.
pub fn offered_screens(set: &Settings, address: &str) -> u32 {
    match set.screens.get(address).copied().unwrap_or(0) & 7 {
        0 => 7,
        bits => bits,
    }
}
/// The choices a computer offers, in the order drawn.
pub fn screen_values(set: &Settings, address: &str) -> Vec<u32> {
    screens(set, address, "").into_iter().map(|c| c.1).collect()
}
fn screens(set: &Settings, address: &str, short: &str) -> Vec<Choice> {
    monitors::choices(offered_screens(set, address), own_monitors(set, address), short)
}
fn own_monitors<'a>(set: &'a Settings, address: &str) -> &'a [Monitor] {
    set.monitors.get(address).map_or(&[], |m| m)
}
/// The monitor to show, empty for the main one, also when the one chosen is gone.
pub fn monitor<'a>(set: &'a Settings, address: &str) -> &'a str {
    monitors::chosen(own_monitors(set, address), set.monitor.get(address).map_or("", |id| id))
}
/// The one of `screen_values` a connect uses.
pub fn screen_now(set: &Settings, address: &str) -> u32 {
    monitors::now(screen_choice(set, address), own_monitors(set, address), monitor(set, address))
}
fn launchers<'a>(set: &'a Settings, address: &str) -> &'a [(String, String)] {
    set.launchers.get(address).map_or(&[], |l| l)
}
/// The launcher to start in, empty for the desktop, also when the computer no
/// longer has the one chosen.
pub fn start_in<'a>(set: &'a Settings, address: &str) -> &'a str {
    let chosen = set.start_in.get(address).map_or("", |id| id);
    launchers(set, address).iter().find(|l| l.0 == chosen).map_or("", |l| &l.0)
}
/// Whose menu it is: started in Steam, a computer has another.
pub fn bar_of(set: &Settings, address: &str) -> String {
    let steam = start_in(set, address) == laminar_live::ring::STEAM;
    format!("{address}{}", if steam { " steam" } else { "" })
}
/// What it can start in, with the program chosen here, open or not.
fn startable(set: &Settings, address: &str, offer: Vec<(String, String)>) -> Vec<(String, String)> {
    laminar_live::viewer::Viewer::startable(offer, launchers(set, address), set.start_in.get(address).map_or("", |id| id))
}
/// What a computer says it can start in and show now; whether that's news.
pub fn offered(set: &mut Settings, address: &str, offer: Vec<(String, String)>, own: Vec<Monitor>) -> bool {
    let offer = startable(set, address, offer);
    let news = launchers(set, address) != offer || own_monitors(set, address) != own;
    set.launchers.insert(address.into(), offer);
    set.monitors.insert(address.into(), own);
    news
}
impl Settings {
    pub fn system(&self, address: &str) -> System {
        System::of(self.mac.iter().any(|a| a == address), self.windows.iter().any(|a| a == address))
    }
    pub fn set_system(&mut self, address: &str, system: System) {
        self.mac.retain(|a| a != address);
        self.windows.retain(|a| a != address);
        match system {
            System::Greeter => self.mac.push(address.into()),
            System::Windows => self.windows.push(address.into()),
            System::Other => {}
        }
    }
}

pub fn forget_access(address: &str) {
    let _ = change(|set| set.set_system(address, System::Other));
}

/// Remember what a computer offered (after a connect).
pub fn heard(address: &str, system: System, bits: u32, offer: &[(String, String)], own: &[Monitor]) {
    let _ = change(|set| {
        if system != set.system(address) {
            set.set_system(address, system);
        }
        set.screens.insert(address.into(), bits);
        offered(set, address, offer.to_vec(), own.to_vec());
    });
}

pub fn change(edit: impl FnOnce(&mut Settings)) -> Result<Settings> {
    if cfg!(test) {
        let mut set = Settings::default();
        edit(&mut set);
        return Ok(set);
    }
    storage::change(&settings_path()?, edit)
}
/// Turns a per-computer flag on or off and keeps it.
pub fn flag(list: fn(&mut Settings) -> &mut Vec<String>, address: &str, on: bool) {
    let _ = change(|set| {
        let l = list(set);
        l.retain(|a| a != address);
        if on {
            l.push(address.into());
        }
    });
}

pub fn settings() -> Settings {
    settings_path()
        .ok()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// A computer, as on every viewer: its icon with a green dot while it's ready.
fn device(p: &mut Painter, c: &mut sdl3::render::WindowCanvas, x: f32, y: f32, size: f32, under: sdl3::pixels::Color) -> Result<()> {
    // An icon is placed by its middle, a circle too.
    p.icon(c, "display", x + size / 2., y + size / 2., size, HAZE)?;
    let r = size * 0.17;
    p.circle(c, x + size - r, y + size * 0.78, r + 1.5, under)?;
    p.circle(c, x + size - r, y + size * 0.78, r, sdl3::pixels::Color::RGB(0x3F, 0xB2, 0x7F))
}

fn host_name(c: &Computer) -> String {
    if c.name.is_empty() { short_name(&c.address) } else { c.name.clone() }
}

// Sign-in is a status, including any Windows prompt note. Sessions is the last action.
fn finish_rows(rows: &mut Vec<(String, String, Hit)>, system: System, saved: &[u8], name: &str) -> String {
    let (value, note) = super::bridge::login(system, saved, name);
    rows.push((tr!("Sign in remotely").into(), value.into(), Hit::Status));
    rows.push((tr!("Sessions").into(), "\u{203a}".into(), Hit::Sessions));
    note
}

pub fn run(
    ui: &RefCell<App>,
    hosts: &mut Vec<Computer>,
    path: &Path,
    request: streams::Launch,
) -> Result<()> {
    let creator = ui.borrow().canvas.texture_creator();
    let k = super::ui_scale(ui.borrow().canvas.window());
    // Controller text entry: a wheel of characters, D-pad left/right, A types.
    let mut wheel = 0usize;
    let mut p = Painter::new(&creator, k);
    let start = Instant::now();
    let mut selected = 0usize;
    // For screenshots without input: --ui-screen=settings|address.
    let mut screen = match std::env::args().find_map(|a| a.strip_prefix("--ui-screen=").map(str::to_owned)).as_deref() {
        Some("settings") => Screen::Settings,
        Some("address") => Screen::Address(String::new()),
        Some("forget") => Screen::Forget,
        Some("unpaired") => Screen::Unpaired {
            address: "workshop:49761".into(),
            error: tr!("No one typed the code on the computer in time. Try again.").into(),
        },
        Some("invite") => Screen::Invite(Box::new(Invited::new())),
        Some("invited") => Screen::Invite(Box::new(Invited {
            said: Some(("2 computers are ready".into(), vec!["Sam’s iPhone added Workshop, Office PC.".into(), "Living room: Can’t reach this computer.".into()])), // English
            invite: None,
            ..Invited::new()
        })),
        _ => Screen::Computers,
    };
    // --ui-screen=sessions[,BUTTONS]: the first computer's, after pressing each
    // letter's button: a, b, x, y, u, d, l, r and < > for the shoulders.
    if let Some(presses) = std::env::args().find_map(|a| a.strip_prefix("--ui-screen=sessions").map(str::to_owned))
        && let Some(h) = hosts.first()
        && let Ok(p) = past::root().and_then(|root| past::Past::open(root, &h.saved))
    {
        use sdl3::gamepad::Button as B;
        let mut s = Sessions::new(host_name(h), p);
        for press in presses.chars() {
            let pressed = "abxyudlr<>".find(press).map(|i| {
                [B::South, B::East, B::West, B::North, B::DPadUp, B::DPadDown, B::DPadLeft, B::DPadRight, B::LeftShoulder, B::RightShoulder][i]
            });
            if let Some(b) = pressed {
                s.pad(b);
            }
        }
        screen = Screen::Sessions(Box::new(s));
    }
    let mut set = settings();
    let mut status = String::new();
    let mut hits: Vec<(FRect, Hit)> = vec![];
    let mut scroll = 0f32;
    let mut touch: Option<(f32, f32, bool)> = None;
    let mut tick = 0u32;
    // Start in's list for the selected computer, asked anew each minute and so also
    // after a session.
    let (told, offers) = std::sync::mpsc::channel::<(String, (Vec<(String, String)>, Vec<Monitor>))>();
    let mut asked: Option<(String, std::time::Instant)> = None;
    let mut leaning = [0i32; 2];
    let mut presses: std::collections::VecDeque<sdl3::gamepad::Button> = std::env::args()
        .find_map(|a| a.strip_prefix("--ui-presses=").map(str::to_owned))
        .unwrap_or_default()
        .chars()
        .filter_map(|ch| {
            use sdl3::gamepad::Button as B;
            "abxyudlr".find(ch).map(|i| [B::South, B::East, B::West, B::North, B::DPadUp, B::DPadDown, B::DPadLeft, B::DPadRight][i])
        })
        .collect();
    let desktop = streams::desktop();
    if !super::deck() && super::session().is_none()
        && let Some(screen) = std::env::args().find_map(|s| s.strip_prefix("--ui-screen=").map(str::to_owned))
        && std::env::var_os("LAMINAR_UI_SHOT").is_some()
    {
        ui.borrow_mut().streams.preview(hosts, &screen);
    }
    let mut launch = if desktop {
        ui.borrow_mut().launch(hosts, &mut selected, request);
        None
    } else {
        request.address(hosts).map(|address| (address, request.code))
    };
    loop {
        if desktop {
            #[cfg(target_os = "linux")]
            {
                let mut app = ui.borrow_mut();
                if let Some(display) = &mut app.activation { display.pump(); }
                if let Some(next) = app.reopen() {
                    app.launch(hosts, &mut selected, next);
                }
            }
            loop {
                let Some(change) = ui.borrow_mut().streams.poll() else { break };
                ui.borrow().streams.refresh(hosts, path, &mut selected)?;
                if PICKER.with_borrow(|p| p.is_none()) { set = settings(); }
                match change {
                    streams::Change::Refresh => {}
                    streams::Change::Pair(address) => {
                        ui.borrow_mut().open(hosts, &address, Some(laminar_live::NEW_CODE));
                        if let Some(i) = hosts.iter().position(|h| h.address == address) {
                            selected = i;
                        }
                        screen = Screen::Computers;
                    }
                    streams::Change::Failed(address, error) => screen = Screen::Unpaired { address, error },
                }
            }
        }
        if let Some((address, code)) = launch.take() {
            match hosts.iter().position(|h| h.address == address) {
                // A code for a saved computer pairs anew (it forgot this
                // device); the saved pairing is replaced only if that works.
                Some(_) if code.is_some() => {
                    status = pair(ui, hosts, path, &address, code.as_deref().unwrap_or_default())?;
                }
                Some(i) => {
                    selected = i;
                    status = run_connect(ui, hosts, path, i, "")?;
                    // Pair again on the Lost sheet: its pairing screen (the
                    // Windows app opens its own, told below).
                    if super::session().is_none() && std::mem::take(&mut ui.borrow_mut().v1_pair_again) {
                        status.clear();
                        screen = begin(ui, hosts, path, address.clone())?;
                    }
                }
                None => {
                    match code {
                        Some(code) => status = pair(ui, hosts, path, &address, &code)?,
                        None if super::session().is_some() => status = pair(ui, hosts, path, &address, laminar_live::NEW_CODE)?,
                        None => screen = begin(ui, hosts, path, address)?,
                    }
                }
            }
            // A session from the list streams once, then hands back.
            if super::session().is_some() {
                let error = if status.is_empty() { None } else { Some(status) };
                // Pair again pressed: the Windows app opens its code screen.
                let pair = std::mem::take(&mut ui.borrow_mut().v1_pair_again);
                super::emit(serde_json::json!({"event": "ended", "error": error, "pair": pair}));
                return Ok(());
            }
            set = settings();
        }
        if ui.borrow().quit {
            return Ok(());
        }
        if matches!(screen, Screen::Computers) && std::env::var_os("LAMINAR_UI_SHOT").is_none()
            && let Some(h) = hosts.get(selected).filter(|h| !h.saved.is_empty())
            && asked.as_ref().is_none_or(|(a, t)| *a != h.address || t.elapsed().as_secs() >= 60)
        {
            asked = Some((h.address.clone(), std::time::Instant::now()));
            let (told, address, saved) = (told.clone(), h.address.clone(), h.saved.clone());
            std::thread::spawn(move || {
                if let Some(offer) = laminar_live::viewer::Viewer::offer(&address, &saved) {
                    let _ = told.send((address, offer));
                }
            });
        }
        // An open list's choices are places in the one it was made from.
        if PICKER.with_borrow(|p| p.is_none())
            && let Ok((address, (offer, own))) = offers.try_recv()
        {
            set = change(|set| { offered(set, &address, offer, own); })?;
        }
        p.t = start.elapsed().as_secs_f32();
        if let Screen::Invite(i) = &mut screen
            && let Some(all) = i.poll()
        {
            i.said = Some(admit(all, hosts, path)?);
            selected = 0;
        }
        let mut act = None;
        {
            let mut a = ui.borrow_mut();
            while let Some(e) = a.event() {
                if desktop && matches!(e, Event::Window { win_event: sdl3::event::WindowEvent::FocusGained, .. })
                    && PICKER.with_borrow(|p| p.is_none())
                {
                    set = settings();
                }
                // Over a session's charts the pointer is theirs.
                if let Screen::Sessions(s) = &mut screen {
                    // Events arrive in window points; layout is logical pixels.
                    let ek = k / a.canvas.window().pixel_density().max(0.1);
                    let (pw, ph) = a.canvas.window().size_in_pixels();
                    let on = |x: f32, y: f32| Some((x * pw as f32 / k, y * ph as f32 / k));
                    let theirs = match e {
                        Event::MouseMotion { which, x, y, .. } if which != u32::MAX => {
                            s.hover(x / ek, y / ek);
                            true
                        }
                        Event::MouseButtonDown { which, x, y, clicks, .. } if which != u32::MAX => s.press(x / ek, y / ek, clicks),
                        Event::MouseButtonUp { which, .. } if which != u32::MAX => {
                            s.release();
                            true
                        }
                        Event::MouseWheel { x, y, mouse_x, mouse_y, .. } => {
                            s.wheel(mouse_x / ek, mouse_y / ek, x, y);
                            true
                        }
                        Event::FingerDown { finger_id, x, y, .. } | Event::FingerMotion { finger_id, x, y, .. } => s.finger(finger_id, on(x, y)),
                        Event::FingerUp { finger_id, .. } => s.finger(finger_id, None),
                        _ => false,
                    };
                    if theirs {
                        continue;
                    }
                }
                match e {
                    // A finger: a tap acts when it lifts, so a drag only scrolls.
                    Event::MouseButtonDown { which: u32::MAX, x, y, .. } => touch = Some((x, y, false)),
                    Event::FingerMotion { dy, .. } => {
                        let hl = a.canvas.window().size_in_pixels().1 as f32 / k;
                        scroll -= dy * hl;
                        if let Some(t) = &mut touch
                            && (dy * hl).abs() > 0.5
                        {
                            t.2 = true;
                        }
                    }
                    Event::MouseButtonUp { which: u32::MAX, .. } if touch.is_some_and(|t| t.2) => touch = None,
                    Event::MouseButtonDown { x, y, .. } | Event::MouseButtonUp { which: u32::MAX, x, y, .. } => {
                        touch = None;
                        // Events arrive in window points; layout is logical pixels.
                        let ek = k / a.canvas.window().pixel_density().max(0.1);
                        let (x, y) = (x / ek, y / ek);
                        act = hits.iter().find(|(r, _)| {
                            x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
                        });
                        let found = act.map(|(_, h)| h.clone());
                        act = None;
                        if let Some(h) = found {
                            drop(a);
                            match handle(ui, h, hosts, path, &mut screen, &mut selected, &mut set, &mut status)? {
                                Flow::Quit => return Ok(()),
                                Flow::Go => {}
                            }
                            a = ui.borrow_mut();
                        }
                    }
                    // Over an open picker the wheel scrolls its list.
                    Event::MouseWheel { y, .. } => {
                        if !PICKER.with_borrow_mut(|pk| pk.as_mut().map(|pk| pk.top = Some(pk.top.unwrap_or(0.) - y * 48.)).is_some()) {
                            scroll -= y * 48.
                        }
                    }
                    Event::KeyDown { keycode: Some(key), .. } => {
                        drop(a);
                        if let Flow::Quit =
                            key_down(ui, key, hosts, path, &mut screen, &mut selected, &mut set, &mut status)?
                        {
                            return Ok(());
                        }
                        a = ui.borrow_mut();
                    }
                    Event::TextInput { text, .. } => {
                        drop(a);
                        type_text(&text, &mut screen);
                        a = ui.borrow_mut();
                    }
                    // The left stick moves the focus like the D-pad, once per lean.
                    Event::GamepadAxisMotion { axis, value, .. }
                        if matches!(axis, sdl3::gamepad::Axis::LeftX | sdl3::gamepad::Axis::LeftY) =>
                    {
                        use sdl3::gamepad::{Axis, Button as B};
                        let i = usize::from(axis == Axis::LeftY);
                        let lean = if value < -20000 { -1 } else if value > 20000 { 1 } else if value.abs() < 8000 { 0 } else { leaning[i] };
                        if lean != leaning[i] {
                            leaning[i] = lean;
                            let b = match (i, lean) {
                                (0, -1) => Some(B::DPadLeft),
                                (0, 1) => Some(B::DPadRight),
                                (1, -1) => Some(B::DPadUp),
                                (1, 1) => Some(B::DPadDown),
                                _ => None,
                            };
                            if let Some(button) = b {
                                drop(a);
                                let flow = pad_down(
                                    ui, button, hosts, path, &mut screen, &mut selected, &mut set, &mut status, &mut wheel,
                                )?;
                                if let Flow::Quit = flow {
                                    return Ok(());
                                }
                                a = ui.borrow_mut();
                            }
                        }
                    }
                    Event::GamepadButtonDown { button, .. } => {
                        drop(a);
                        let flow = pad_down(
                            ui, button, hosts, path, &mut screen, &mut selected, &mut set, &mut status, &mut wheel,
                        )?;
                        if let Flow::Quit = flow {
                            return Ok(());
                        }
                        a = ui.borrow_mut();
                    }
                    _ => {}
                }
            }
            if a.quit {
                return Ok(());
            }
            let _ = act;
            hits.clear();
            if let Screen::Sessions(s) = &mut screen {
                s.tick();
            }
            let fake_pad = std::env::args().any(|a| a == "--ui-pad");
            let pad = (a.pads.any() || fake_pad).then_some(wheel);
            draw(&mut a, &mut p, hosts, selected, &screen, &set, &status, &mut scroll, &mut hits, pad)?;
            HITS.set(hits.clone());
        }
        // --ui-presses=ddra: controller presses for pictures, one every 10 frames.
        tick += 1;
        if tick % 10 == 0
            && let Some(b) = presses.pop_front()
        {
            if let Flow::Quit = pad_down(ui, b, hosts, path, &mut screen, &mut selected, &mut set, &mut status, &mut wheel)? {
                return Ok(());
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
}

enum Flow {
    Go,
    Quit,
}

thread_local! {
    /// D-pad focus below the computers: 0 none, 1 Pair, 2 Settings, 3 Quit.
    static EXTRA: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Characters a controller can type: digits first (addresses), then letters for names.
const WHEEL: &[u8] = b"0123456789.:abcdefghijklmnopqrstuvwxyz-";

/// Typed text from the keyboard (including Steam's on-screen one) or the controller wheel.
fn type_text(text: &str, screen: &mut Screen) {
    if let Screen::Address(v) = screen {
        v.extend(text.chars().filter(char::is_ascii_graphic).take(60 - v.len()));
    }
}

/// Controller-first navigation (Steam Deck): D-pad moves, A acts, B goes back,
/// X pairs a new computer, Y opens settings. View+Menu opens the stream menu.
#[allow(clippy::too_many_arguments)]
fn pad_down(
    ui: &RefCell<App>,
    button: sdl3::gamepad::Button,
    hosts: &mut Vec<Computer>,
    path: &Path,
    screen: &mut Screen,
    selected: &mut usize,
    set: &mut Settings,
    status: &mut String,
    wheel: &mut usize,
) -> Result<Flow> {
    use sdl3::gamepad::Button as B;
    macro_rules! key {
        ($k:expr) => {
            key_down(ui, $k, hosts, path, screen, selected, set, status)
        };
    }
    if matches!(screen, Screen::Address(_)) {
        let n = WHEEL.len();
        *wheel %= n;
        match button {
            B::DPadLeft => *wheel = (*wheel + n - 1) % n,
            B::DPadRight => *wheel = (*wheel + 1) % n,
            B::DPadUp => *wheel = (*wheel + n - 10.min(n - 1)) % n,
            B::DPadDown => *wheel = (*wheel + 10.min(n - 1)) % n,
            B::South => {
                let ch = (WHEEL[*wheel] as char).to_string();
                type_text(&ch, screen);
            }
            B::West => return key!(Key::Backspace),
            B::Start => return key!(Key::Return),
            B::North => {
                return handle(ui, Hit::Invite, hosts, path, screen, selected, set, status);
            }
            B::East => *screen = Screen::Computers,
            _ => {}
        }
        return Ok(Flow::Go);
    }
    // Everywhere else: one focus that the D-pad moves, A chooses, B goes back.
    if !matches!(screen, Screen::Sessions(_)) {
        let hits = HITS.with_borrow(|h| h.clone());
        let centre = |r: &FRect| (r.x + r.w / 2., r.y + r.h / 2.);
        let focused = FOCUS.get().and_then(|(fx, fy)| {
            hits.iter().filter(|h| !matches!(h.1, Hit::Close)).min_by(|a, b| {
                let d = |r: &FRect| {
                    let (x, y) = centre(r);
                    (x - fx).powi(2) + (y - fy).powi(2)
                };
                d(&a.0).total_cmp(&d(&b.0))
            })
        });
        let dir = match button {
            B::DPadUp => Some((0., -1.)),
            B::DPadDown => Some((0., 1.)),
            B::DPadLeft => Some((-1., 0.)),
            B::DPadRight => Some((1., 0.)),
            _ => None,
        };
        if let (Some((dx, dy)), Some((from, _))) = (dir, focused) {
            let (fx, fy) = centre(from);
            // The nearest control that way; straight ahead counts most.
            let next = hits
                .iter()
                .filter(|h| !matches!(h.1, Hit::Close))
                .filter_map(|h| {
                    let (x, y) = centre(&h.0);
                    let (ax, ay) = (x - fx, y - fy);
                    let along = ax * dx + ay * dy;
                    let across = (ax * dy - ay * dx).abs();
                    (along > 1.).then_some((along + 2. * across, centre(&h.0)))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, c)) = next {
                FOCUS.set(Some(c));
            }
            return Ok(Flow::Go);
        }
        match button {
            B::South | B::Start => {
                if let Some((_, hit)) = focused {
                    let hit = hit.clone();
                    let page = std::mem::discriminant(&*screen);
                    let flow = handle(ui, hit, hosts, path, screen, selected, set, status)?;
                    if std::mem::discriminant(&*screen) != page {
                        FOCUS.set(None);
                    }
                    return Ok(flow);
                }
                return Ok(Flow::Go);
            }
            B::East => {
                if PICKER.with_borrow(|p| p.is_some()) {
                    PICKER.set(None);
                } else if !matches!(screen, Screen::Computers) {
                    *screen = Screen::Computers;
                    FOCUS.set(None);
                }
                return Ok(Flow::Go);
            }
            _ => {}
        }
    }
    if let Screen::Sessions(s) = screen {
        if button == B::North && s.listing() {
            return handle(ui, Hit::Logs, hosts, path, screen, selected, set, status);
        }
        if s.pad(button) {
            *screen = Screen::Computers;
        }
        return Ok(Flow::Go);
    }
    if matches!(screen, Screen::Computers) && button == B::Back {
        return handle(ui, Hit::Sessions, hosts, path, screen, selected, set, status);
    }
    // The sidebar is one list for the D-pad: computers, then Pair a
    // computer, Settings and (on the Deck) Quit.
    if matches!(screen, Screen::Computers) && !hosts.is_empty() {
        let extra = EXTRA.get();
        let last = if super::deck() { 3 } else { 2 };
        match button {
            B::DPadDown if extra > 0 || *selected + 1 >= hosts.len() => {
                EXTRA.set((extra + 1).min(last));
                return Ok(Flow::Go);
            }
            B::DPadUp if extra > 0 => {
                EXTRA.set(extra - 1);
                return Ok(Flow::Go);
            }
            B::South | B::Start if extra > 0 => {
                EXTRA.set(0);
                match extra {
                    1 => return handle(ui, Hit::PairNew, hosts, path, screen, selected, set, status),
                    2 => *screen = Screen::Settings,
                    _ => return Ok(Flow::Quit),
                }
                return Ok(Flow::Go);
            }
            _ => {}
        }
    }
    if !matches!(screen, Screen::Computers) {
        EXTRA.set(0);
    }
    // Left and right step through the selected computer's Screen choice, in
    // the order drawn (Exclusive, Extended, its own monitors); the
    // shoulder buttons switch its Sound.
    if matches!(screen, Screen::Computers) && EXTRA.get() == 0 && let Some(h) = hosts.get(*selected) {
        let now = screen_now(set, &h.address);
        let values = screen_values(set, &h.address);
        let at = values.iter().position(|&v| v == now).unwrap_or(0);
        let step = match button {
            B::DPadLeft => Some(values[at.saturating_sub(1)]),
            B::DPadRight => Some(values[(at + 1).min(values.len() - 1)]),
            _ => None,
        };
        if let Some(v) = step {
            return handle(ui, Hit::Screen(v), hosts, path, screen, selected, set, status);
        }
        if matches!(button, B::LeftShoulder | B::RightShoulder) {
            let on = set.host_speakers.contains(&h.address);
            return handle(ui, Hit::Turn("mute", on), hosts, path, screen, selected, set, status);
        }
    }
    match (&*screen, button) {
        (Screen::Settings | Screen::Forget, B::East | B::South) => *screen = Screen::Computers,
        (_, B::DPadUp) => return key!(Key::Up),
        (_, B::DPadDown) => return key!(Key::Down),
        (Screen::Computers, B::South | B::Start) if !hosts.is_empty() => return key!(Key::Return),
        (Screen::Computers, B::South | B::Start) | (_, B::West) => {
            *wheel = 0;
            return handle(ui, Hit::PairNew, hosts, path, screen, selected, set, status);
        }
        (_, B::North) => *screen = Screen::Settings,
        (Screen::Computers, B::East) if super::deck() && hosts.is_empty() => return Ok(Flow::Quit),
        _ => {}
    }
    Ok(Flow::Go)
}

/// One controller hint: a round badge with the button's letter, then what it does.
/// Row height in grouped lists (big enough to aim at with a thumb on the Deck).
const ROW: f32 = 44.;

/// An on/off switch, 40 x 24.
fn switch(p: &mut Painter, c: &mut sdl3::render::WindowCanvas, x: f32, y: f32, on: bool) -> Result<()> {
    p.rrect(c, FRect::new(x, y, 40., 24.), 12., if on { sdl3::pixels::Color::RGB(0x0B, 0x8C, 0x99) } else { RAISED })?;
    p.circle(c, if on { x + 28. } else { x + 12. }, y + 12., 9., MIST)
}

fn hint(p: &mut Painter, c: &mut sdl3::render::WindowCanvas, x: f32, y: f32, badge: &str, label: &str) -> Result<f32> {
    let (bw, _) = p.measure(badge, Font::Semi(12))?;
    let r = FRect::new(x, y, (bw + 12.).max(22.), 22.);
    p.rrect(c, r, 11., RAISED)?;
    p.center_text(c, badge, r.x + r.w / 2., y + 3., Font::Semi(12), MIST)?;
    p.text(c, label, r.x + r.w + 8., y + 3., Font::Ui(13), HAZE)?;
    let (lw, _) = p.measure(label, Font::Ui(13))?;
    Ok(r.x + r.w + 8. + lw + 18.)
}

/// Pairs with a code this device shows. The page to go on with.
fn begin(ui: &RefCell<App>, hosts: &mut Vec<Computer>, path: &Path, address: String) -> Result<Screen> {
    if streams::desktop() {
        ui.borrow_mut().open(hosts, &address, Some(laminar_live::NEW_CODE));
        return Ok(Screen::Computers);
    }
    ui.borrow_mut().v1_left = false;
    let error = pair(ui, hosts, path, &address, laminar_live::NEW_CODE)?;
    Ok(if error.is_empty() || std::mem::take(&mut ui.borrow_mut().v1_left) {
        Screen::Computers
    } else {
        Screen::Unpaired { address, error }
    })
}

/// Returns an empty string on success, otherwise what to check.
fn pair(
    ui: &RefCell<App>,
    hosts: &mut Vec<Computer>,
    path: &Path,
    address: &str,
    code: &str,
) -> Result<String> {
    let c = Computer { address: address.into(), ..Default::default() };
    ui.borrow_mut().v1_host = short(address);
    keep_microphone(address, false); // this may be another computer than the last one there
    let result = connect(ui, c, code, hosts, path);
    ui.borrow_mut().mic = None;
    ui.borrow_mut().voice = false;
    ui.borrow_mut().switch = None; // never for the next computer
    if ui.borrow().v1_left { return Ok(String::new()); }
    Ok(match result {
        Ok(()) => String::new(),
        Err(e) => {
            eprintln!("pair: {e:#}");
            laminar_live::viewer::unpaired(&format!("{e:#}"), address, &short(address))
        }
    })
}

fn run_connect(
    ui: &RefCell<App>,
    hosts: &mut Vec<Computer>,
    path: &Path,
    i: usize,
    _code: &str,
) -> Result<String> {
    let c = &hosts[i];
    let host = Computer { address: c.address.clone(), saved: c.saved.clone(), ..Default::default() };
    ui.borrow_mut().v1_pair_again = false;
    ui.borrow_mut().v1_host = short(&c.address);
    let result = connect(ui, host, "", hosts, path);
    ui.borrow_mut().mic = None;
    ui.borrow_mut().voice = false;
    ui.borrow_mut().switch = None; // never for the next computer
    Ok(match result {
        Ok(()) => String::new(),
        Err(e) => {
            eprintln!("{e:#}");
            let text = format!("{e:#}");
            if super::hud::forgotten(&text) { laminar_live::FORGOTTEN.to_owned() } else { e.to_string() }
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn handle(
    ui: &RefCell<App>,
    h: Hit,
    hosts: &mut Vec<Computer>,
    path: &Path,
    screen: &mut Screen,
    selected: &mut usize,
    set: &mut Settings,
    status: &mut String,
) -> Result<Flow> {
    let connected = matches!(h, Hit::Connect | Hit::PairAgain | Hit::AddressContinue | Hit::ShowCode(_));
    if !matches!(h, Hit::Pick(_)) {
        PICKER.set(None);
    }
    match h {
        Hit::Pick(what) => {
            let Some(host) = hosts.get(*selected) else { return Ok(Flow::Go) };
            let short = trim(&host_name(host), 16);
            let picker = match what {
                0..=3 => {
                    let (list, now) = options(set, &host.address, &short, what);
                    let hit = |v| match what {
                        0 => Hit::Screen(v),
                        1 => Hit::Limit(v),
                        3 => Hit::StartIn(v),
                        _ => Hit::Size(v),
                    };
                    let heads: Vec<_> = match what {
                        3 => start_in_heads(set, &host.address).into_iter().map(|(i, t)| (i, t.to_owned())).collect(),
                        _ => vec![],
                    };
                    let current = list.iter().position(|o| o.1 == now).unwrap_or(0);
                    Picker {
                        title: [tr!("Screen"), tr!("Bandwidth"), tr!("Resolution"), tr!("Start in")][what as usize].into(),
                        current,
                        options: list
                            .into_iter()
                            .map(|o| (o.0, hit(o.1)))
                            .collect(),
                        heads,
                        top: None,
                    }
                }
                _ => return Ok(Flow::Go),
            };
            FOCUS.set(None);
            PICKER.set(Some(picker));
        }
        Hit::Close => {}
        Hit::Limit(m) => {
            if let Some(h) = hosts.get(*selected) {
                *set = change(|set| choose(set, &h.address, 1, m))?;
            }
        }
        Hit::StartIn(v) => {
            if let Some(h) = hosts.get(*selected) {
                *set = change(|set| choose(set, &h.address, 3, v))?;
            }
        }
        Hit::Size(m) => {
            if let Some(h) = hosts.get(*selected) {
                *set = change(|set| choose(set, &h.address, 2, m))?;
            }
        }
        Hit::Select(i) => {
            *selected = i;
            *screen = Screen::Computers;
        }
        Hit::Connect if *selected < hosts.len() => {
            let address = hosts[*selected].address.clone();
            if streams::desktop() {
                status.clear();
                ui.borrow_mut().open(hosts, &address, None);
                return Ok(Flow::Go);
            }
            *status = run_connect(ui, hosts, path, *selected, "")?;
            *selected = 0;
            // Pair again on the Lost sheet: straight to its pairing screen.
            if std::mem::take(&mut ui.borrow_mut().v1_pair_again) {
                status.clear();
                *screen = begin(ui, hosts, path, address)?;
            }
        }
        Hit::Connect => {}
        Hit::PairAgain if *selected < hosts.len() => {
            status.clear();
            *screen = begin(ui, hosts, path, hosts[*selected].address.clone())?;
            *selected = (*selected).min(hosts.len().max(1) - 1);
        }
        Hit::PairAgain => {}
        Hit::Forget if *selected < hosts.len() => {
            let gone = hosts.remove(*selected);
            keep_microphone(&gone.address, false);
            forget_access(&gone.address);
            *hosts = storage::computers(path, |all| all.retain(|h| h.address != gone.address))?;
            *selected = 0;
            *screen = Screen::Computers;
        }
        Hit::Forget => {}
        Hit::PairNew => *screen = Screen::Address(String::new()),
        Hit::Settings => *screen = Screen::Settings,
        Hit::Logs => {
            *set = change(|set| set.no_logs = !set.no_logs)?;
            laminar_live::set_logs(!set.no_logs);
        }
        Hit::ForgetAsk => *screen = Screen::Forget,
        Hit::Screen(v) => {
            if let Some(h) = hosts.get(*selected) {
                *set = change(|set| choose(set, &h.address, 0, v))?;
            }
        }
        Hit::Turn(what, on) => {
            if let Some(h) = hosts.get(*selected) {
                *set = change(|set| turn(set, &h.address, what, on))?;
            }
        }
        Hit::Cancel => *screen = Screen::Computers,
        Hit::AddressContinue => {
            if let Screen::Address(a) = screen
                && !a.is_empty()
            {
                if streams::desktop() {
                    ui.borrow().streams.find(a.clone());
                    *screen = Screen::Computers;
                    return Ok(Flow::Go);
                }
                let address = laminar_live::viewer::find(a);
                *screen = begin(ui, hosts, path, address)?;
                *selected = 0;
            }
        }
        Hit::ShowCode(address) => {
            *screen = begin(ui, hosts, path, address)?;
            *selected = 0;
        }
        Hit::Invite => *screen = Screen::Invite(Box::new(Invited::new())),
        Hit::Quit => return Ok(Flow::Quit),
        Hit::Status => {}
        Hit::Sessions => {
            if let Some(h) = hosts.get(*selected) {
                match past::root().and_then(|root| past::Past::open(root, &h.saved)) {
                    Ok(p) => *screen = Screen::Sessions(Box::new(Sessions::new(host_name(h), p))),
                    Err(e) => *status = format!("{e:#}"),
                }
            }
        }
        Hit::Past(sessions::Tap::Logs) => {
            return handle(ui, Hit::Logs, hosts, path, screen, selected, set, status);
        }
        Hit::Past(tap) => {
            if let Screen::Sessions(s) = screen
                && s.tap(tap)
            {
                *screen = Screen::Computers;
            }
        }
    }
    // On the Deck the session ran here and may have learned the host's system.
    if connected && !streams::desktop() { *set = settings(); }
    Ok(Flow::Go)
}

#[allow(clippy::too_many_arguments)]
fn key_down(
    ui: &RefCell<App>,
    key: Key,
    hosts: &mut Vec<Computer>,
    path: &Path,
    screen: &mut Screen,
    selected: &mut usize,
    set: &mut Settings,
    status: &mut String,
) -> Result<Flow> {
    match (&mut *screen, key) {
        (Screen::Sessions(s), key) => {
            if s.key(key) {
                *screen = Screen::Computers;
            }
        }
        (Screen::Computers, Key::Escape) => return Ok(Flow::Quit),
        (_, Key::Escape) => *screen = Screen::Computers,
        (Screen::Computers, Key::Up) => *selected = selected.saturating_sub(1),
        (Screen::Computers, Key::Down) => *selected = (*selected + 1).min(hosts.len().max(1) - 1),
        (Screen::Computers, Key::Return) => {
            return handle(ui, Hit::Connect, hosts, path, screen, selected, set, status);
        }
        (Screen::Address(v), Key::Backspace) => {
            v.pop();
        }
        (Screen::Address(_), Key::Return) => {
            return handle(ui, Hit::AddressContinue, hosts, path, screen, selected, set, status);
        }
        _ => {}
    }
    Ok(Flow::Go)
}

thread_local! {
    /// The page last drawn and how tall it was, for clamping the scroll.
    static PAGE: std::cell::Cell<(u8, f32)> = const { std::cell::Cell::new((255, 0.)) };
}

fn page_id(screen: &Screen, empty: bool) -> u8 {
    match screen {
        Screen::Computers | Screen::Forget if empty => 0,
        Screen::Computers | Screen::Forget => 1,
        Screen::Address(_) => 2,
        Screen::Settings => 4,
        Screen::Sessions(_) => 5,
        Screen::Unpaired { .. } => 6,
        Screen::Invite(_) => 7,
    }
}

/// How much of the window a page may fill: the controller's typing wheel
/// and hints take the foot of the text pages.
fn page_room(screen: &Screen, pad: bool, h: f32) -> f32 {
    match screen {
        Screen::Address(_) if pad => h - 150.,
        _ => h,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw(
    a: &mut App,
    p: &mut Painter,
    hosts: &[Computer],
    selected: usize,
    screen: &Screen,
    set: &Settings,
    status: &str,
    scroll: &mut f32,
    hits: &mut Vec<(FRect, Hit)>,
    pad: Option<usize>,
) -> Result<()> {
    let (pw, ph) = a.canvas.output_size()?;
    let (w, h) = (pw as f32 / p.k, ph as f32 / p.k);
    let c = &mut a.canvas;
    c.set_draw_color(ABYSS);
    c.clear();
    // --ui-marks: a specimen of every mark state at three sizes, for screenshots.
    if std::env::args().any(|a| a == "--ui-marks") {
        let states = [
            State::Ready,
            State::Connecting,
            State::Streaming,
            State::Adapting,
            State::Reconnecting,
            State::Lost,
            State::Asleep,
        ];
        for (i, s) in states.into_iter().enumerate() {
            let x = 24. + i as f32 * 150.;
            p.text(c, s.word(), x, 20., Font::Semi(13), s.word_color())?;
            let mut y = 50.;
            for size in [60., 36., 18., 12.] {
                p.mark(c, x, y, size, s)?;
                y += size + 24.;
            }
        }
        p.circle(c, 48., 264., 24., OVERLAY)?;
        p.mark(c, 36., 255., 18., State::Streaming)?;
        super::hud::live_mic(c, p, 64., 280.)?;
        anyhow::ensure!(super::present(c), "SDL present failed");
        return Ok(());
    }
    // On a handheld, sessions take the whole screen.
    // The sidebar narrows in a small window or at a large text size.
    let side = if hosts.is_empty() || (matches!(screen, Screen::Sessions(_)) && (super::deck() || pad.is_some())) { 0. } else { (w * 0.36).clamp(150., 240.) };
    let pane_x = side;
    let pane_w = w - side;
    // Content column: at most 640 wide, centred in the pane.
    let cw = (pane_w - 64.).clamp((pane_w - 24.).min(280.), 640.);
    let cx = pane_x + (pane_w - cw) / 2.;
    // A page taller than the window scrolls (wheel, finger, or the focus
    // moving off the edge). The page is drawn shifted by the scroll; the
    // sidebar and hints are drawn after, unshifted.
    let id = page_id(screen, hosts.is_empty());
    let room = page_room(screen, pad.is_some(), h);
    let (last_id, last_bottom) = PAGE.get();
    if id != last_id {
        *scroll = 0.;
    }
    let scrolls = !matches!(screen, Screen::Sessions(_)) && !(hosts.is_empty() && matches!(screen, Screen::Computers | Screen::Forget));
    *scroll = if scrolls { scroll.clamp(0., (last_bottom - room).max(0.)) } else { 0. };
    let off = scroll.round();
    let first_hit = hits.len();
    let shift = (off * p.k).round() as i32;
    if shift > 0 {
        c.set_viewport(sdl3::rect::Rect::new(0, -shift, pw, ph + shift as u32));
    }
    match screen {
        Screen::Computers | Screen::Forget if hosts.is_empty() => {
            let top = (h - 210.) / 2. - h * 0.08;
            let mid = w / 2.;
            p.mark(c, mid - 32., top, 48., State::Ready)?;
            p.center_text(c, tr!("No computers yet"), mid, top + 68., Font::Semi(28), MIST)?;
            p.center_text(c, tr!("Open Laminar on a computer, then add it here by its address."), mid, top + 110., Font::Ui(14), HAZE)?;
            let r = FRect::new(mid - 100., top + 150., 200., 36.);
            button(p, c, r, tr!("Add computer"), Btn::Primary)?;
            hits.push((r, Hit::PairNew));
            let r = FRect::new(mid - 100., top + 198., 200., 36.);
            button(p, c, r, tr!("Pair with your phone"), Btn::Secondary)?;
            hits.push((r, Hit::Invite));
            let r = FRect::new(16., h - 52., 100., 36.);
            button(p, c, r, tr!("Settings"), Btn::Text)?;
            hits.push((r, Hit::Settings));
        }
        Screen::Computers | Screen::Forget => {
            let host = &hosts[selected.min(hosts.len() - 1)];
            let name = host_name(host);
            let confirm = matches!(screen, Screen::Forget);
            let total = 48. + 16. + 38. + 22. + 24. + 36. + 24. + 6. * 36. + 24. + 16.;
            let mut y = ((h - total) / 2. - h * 0.1).max(32.);
            // The computer's own icon: the mark shows once, not on every page.
            device(p, c, cx, y, 48., SURFACE)?;
            y += 64.;
            p.text(c, &trim(&name, 40), cx, y, Font::Semi(28), MIST)?;
            y += 40.;
            let live = a.streams.state(&host.address);
            let status = a.streams.errors.get(&host.address).map_or(status, String::as_str);
            if let Some(state) = live {
                p.text(c, state.word(), cx, y, Font::Ui(14), HAZE)?;
            }
            y += 42.;
            let r = FRect::new(cx, y, cw.min(200.), 36.);
            // Forgotten by the computer: offer pairing (a person's press
            // opens it); the saved pairing stays until a new one works.
            if super::hud::forgotten(status) {
                button(p, c, r, tr!("Pair again"), Btn::Primary)?;
                hits.push((r, Hit::PairAgain));
            } else {
                button(p, c, r, live.map_or(tr!("Connect"), streams::State::button), Btn::Primary)?;
                hits.push((r, Hit::Connect));
            }
            if !status.is_empty() {
                p.text(c, &trim(&laminar_live::texts::said(status), 80), cx + 216., y + 10., Font::Ui(12), HAZE)?;
            }
            if pad.is_none() && status.is_empty() && cw > 440. {
                p.text(c, tr!("Press Ctrl twice for the menu"), cx + 216., y + 10., Font::Ui(12), HAZE)?;
            }
            y += 60.;
            // One grouped list, the same rows and words as every viewer, then
            // Sessions and Remove.
            let short = trim(&name, 16);
            let mut rows: Vec<(String, String, Hit)> = rows(set, &host.address, lacking(&a.sdl))
                .into_iter()
                .map(|r| match r.kind {
                    Kind::Switch(on) => (r.title.replace("{name}", &short), r.note.to_owned(), Hit::Turn(r.what, !on)),
                    Kind::Pick(what) => {
                        let (all, now) = options(set, &host.address, &short, what);
                        let now = all.into_iter().find(|o| o.1 == now).map(|o| o.0).unwrap_or_default();
                        (r.title, format!("{now}  \u{203a}"), Hit::Pick(what))
                    }
                })
                .collect();
            let login = rows.len();
            let why = finish_rows(&mut rows, set.system(&host.address), &host.saved, &name);
            let note = if why.is_empty() { vec![] } else { super::hud::wrap(p, &why, Font::Ui(12), cw - 32., 4)? };
            let extra = note.len() as f32 * 18.;
            let list = FRect::new(cx, y, cw, rows.len() as f32 * ROW + extra);
            p.card(c, list, 12., SURFACE, LINE)?;
            for (i, (k, v, hit)) in rows.into_iter().enumerate() {
                let yy = list.y + i as f32 * ROW + if i > login { extra } else { 0. };
                if i == login {
                    for (n, line) in note.iter().enumerate() {
                        p.text(c, line, list.x + 16., yy + 34. + n as f32 * 18., Font::Ui(12), HAZE)?;
                    }
                }
                if i > 0 {
                    p.rrect(c, FRect::new(list.x + 16., yy, list.w - 32., 1.), 0., LINE)?;
                }
                let k = if matches!(hit, Hit::Turn(..)) { fit(p, &k, Font::Ui(14), list.w - 88.)? } else { k };
                p.text(c, &k, list.x + 16., yy + (ROW - 18.) / 2., Font::Ui(14), MIST)?;
                if let Hit::Turn(_, on) = hit {
                    // The switch shows what a click would undo.
                    switch(p, c, list.x + list.w - 16. - 40., yy + (ROW - 24.) / 2., !on)?;
                    let (kw, _) = p.measure(&k, Font::Ui(14))?;
                    let v = fit(p, &v, Font::Ui(12), list.w - 104. - kw)?;
                    let (tw, _) = p.measure(&v, Font::Ui(12))?;
                    p.text(c, &v, list.x + list.w - 72. - tw, yy + (ROW - 16.) / 2., Font::Ui(12), HAZE)?;
                } else {
                    let (kw, _) = p.measure(&k, Font::Ui(14))?;
                    let v = fit(p, &v, Font::Ui(14), list.w - 48. - kw)?;
                    let (tw, _) = p.measure(&v, Font::Ui(14))?;
                    p.text(c, &v, list.x + list.w - 16. - tw, yy + (ROW - 18.) / 2., Font::Ui(14), HAZE)?;
                }
                if !matches!(hit, Hit::Status) { hits.push((FRect::new(list.x + 2., yy + 2., list.w - 4., ROW - 4.), hit)); }
            }
            let yy = list.y + list.h + 12.;
            let mid = yy + (ROW - 18.) / 2.;
            if confirm {
                p.text(c, &tr!("Remove {name}?", name = trim(&name, 30)), list.x + 16., mid, Font::Ui(14), MIST)?;
                let (fw, _) = p.measure(tr!("Remove"), Font::Semi(14))?;
                let f = FRect::new(list.x + list.w - 16. - fw - 16., yy + 4., fw + 16., ROW - 8.);
                p.text(c, tr!("Remove"), f.x + 8., mid, Font::Semi(14), CORAL)?;
                hits.push((f, Hit::Forget));
                let (kw, _) = p.measure(tr!("Cancel"), Font::Ui(14))?;
                let k = FRect::new(f.x - kw - 24., yy + 4., kw + 16., ROW - 8.);
                p.text(c, tr!("Cancel"), k.x + 8., mid, Font::Ui(14), HAZE)?;
                hits.push((k, Hit::Select(selected)));
            } else {
                p.text(c, &tr!("Remove {name}…", name = trim(&name, 30)), list.x + 16., mid, Font::Ui(14), CORAL)?;
                hits.push((FRect::new(list.x + 2., yy + 2., list.w - 4., ROW - 4.), Hit::ForgetAsk));
            }
        }
        Screen::Sessions(s) => {
            let mut taps = vec![];
            // Above the controller's hints when they show.
            s.draw(c, p, side, w, if pad.is_some() { h - 52. } else { h - 12. }, pad.is_some(), &mut taps)?;
            hits.extend(taps.into_iter().map(|(r, t)| (r, Hit::Past(t))));
        }
        Screen::Address(v) => {
            let mid = pane_x + pane_w / 2.;
            let mut y = ((h - 230.) / 2. - h * 0.08).max(32.);
            p.center_text(c, tr!("Add computer"), mid, y, Font::Semi(28), MIST)?;
            y += 46.;
            let note = tr!("Laminar must be open on that computer.");
            for line in super::hud::wrap(p, note, Font::Ui(14), pane_w - 32., 2)? {
                p.center_text(c, &line, mid, y, Font::Ui(14), HAZE)?;
                y += 20.;
            }
            y += 20.;
            let fw = (pane_w - 32.).min(360.);
            let r = FRect::new(mid - fw / 2., y, fw, 40.);
            p.card(c, r, 8., RAISED, LINE)?;
            let shown = if v.is_empty() { tr!("my-pc.local or 192.168.1.20").into() } else { format!("{v}|") };
            p.text(c, &shown, r.x + 12., r.y + 10., Font::Mono(14), if v.is_empty() { HAZE } else { MIST })?;
            y += 50.;
            y += 10.;
            let r = FRect::new(mid - 128., y, 120., 36.);
            button(p, c, r, tr!("Cancel"), Btn::Secondary)?;
            hits.push((r, Hit::Cancel));
            let r = FRect::new(mid + 8., y, 120., 36.);
            button(p, c, r, tr!("Continue"), Btn::Primary)?;
            hits.push((r, Hit::AddressContinue));
            y += 52.;
            let label = if pad.is_some() { format!("Y: {}", tr!("Pair with your phone")) } else { tr!("Pair with your phone").into() };
            let (tw, _) = p.measure(&label, Font::Ui(14))?;
            p.center_text(c, &label, mid, y, Font::Ui(14), HAZE)?;
            hits.push((FRect::new(mid - tw / 2. - 8., y - 5., tw + 16., 28.), Hit::Invite));
        }
        Screen::Unpaired { address, error } => {
            let mid = pane_x + pane_w / 2.;
            let mut y = ((h - 240.) / 2. - h * 0.08).max(32.);
            p.center_text(c, &tr!("Pair with {name}", name = short(address)), mid, y, Font::Semi(28), MIST)?;
            y += 46.;
            for line in super::hud::wrap(p, error, Font::Ui(14), (pane_w - 32.).min(520.), 4)? {
                p.center_text(c, &line, mid, y, Font::Ui(14), CORAL)?;
                y += 20.;
            }
            y += 24.;
            for (label, kind, hit) in [
                (tr!("Show a new code"), Btn::Primary, Hit::ShowCode(address.clone())),
                (tr!("Cancel"), Btn::Secondary, Hit::Cancel),
            ] {
                let r = FRect::new(mid - 120., y, 240., 36.);
                button(p, c, r, label, kind)?;
                hits.push((r, hit));
                y += 46.;
            }
        }
        Screen::Invite(i) => {
            let mid = pane_x + pane_w / 2.;
            let step = ((h - 230.) / (i.side + 8) as f32).min(300. / (i.side + 8) as f32).max(2.);
            // Whole pixels, so every square is as wide as the next.
            let step = (step * p.k).floor() / p.k;
            let size = step * (i.side + 8) as f32;
            let mut y = ((h - size - 200.) / 2.).max(20.);
            p.center_text(c, tr!("Pair with your phone"), mid, y, Font::Semi(28), MIST)?;
            y += 44.;
            let note = match &i.said {
                Some((head, _)) => head.clone(),
                None if !i.phone.is_empty() => tr!("Now tap Allow on {phone}.", phone = i.phone),
                None => tr!("In Laminar on a paired phone, choose Scan a new device’s code.").into(),
            };
            for line in super::hud::wrap(p, &note, Font::Ui(14), (pane_w - 32.).min(560.), 3)? {
                p.center_text(c, &line, mid, y, Font::Ui(14), if i.said.is_some() { MIST } else { HAZE })?;
                y += 20.;
            }
            y += 12.;
            let done = i.said.is_some();
            if let Some((_, rest)) = &i.said {
                for text in rest {
                    for line in super::hud::wrap(p, text, Font::Ui(13), (pane_w - 32.).min(520.), 3)? {
                        p.center_text(c, &line, mid, y, Font::Ui(13), HAZE)?;
                        y += 18.;
                    }
                }
                y += 20.;
            } else {
                // Dark on white, with the quiet edge that scanners need.
                let snap = |v: f32| (v * p.k).round() / p.k;
                let (x0, y0) = (snap(mid - size / 2.), snap(y));
                c.set_draw_color(sdl3::pixels::Color::WHITE);
                c.fill_rect(FRect::new(x0 * p.k, y0 * p.k, size * p.k, size * p.k))?;
                c.set_draw_color(sdl3::pixels::Color::BLACK);
                for (n, _) in i.dark.iter().enumerate().filter(|(_, d)| **d) {
                    let (sx, sy) = (n % i.side + 4, n / i.side + 4);
                    c.fill_rect(FRect::new((x0 + sx as f32 * step) * p.k, (y0 + sy as f32 * step) * p.k, step * p.k, step * p.k))?;
                }
                y += size + 12.;
                let left = i.until.saturating_duration_since(Instant::now()).as_secs();
                p.center_text(c, &tr!("Code expires in {time}", time = format!("{}:{:02}", left / 60, left % 60)), mid, y, Font::Ui(13), HAZE)?;
                y += 28.;
            }
            let added = i.said.as_ref().is_some_and(|(_, rest)| !rest.is_empty());
            let r = FRect::new(mid - if done && !added { 128. } else { 60. }, y, 120., 36.);
            button(p, c, r, if added { tr!("Done") } else { tr!("Cancel") }, if added { Btn::Primary } else { Btn::Secondary })?;
            hits.push((r, Hit::Cancel));
            if done && !added {
                let r = FRect::new(mid + 8., y, 120., 36.);
                button(p, c, r, tr!("Try again"), Btn::Primary)?;
                hits.push((r, Hit::Invite));
            }
        }
        Screen::Settings => {
            // The same rows and words as the Mac viewer's Settings; each
            // computer's own choices are on its page.
            let mut y = 32.;
            if hosts.is_empty() {
                let r = FRect::new(16., 12., 80., 32.);
                button(p, c, r, &format!("‹ {}", tr!("Back")), Btn::Text)?;
                hits.push((r, Hit::Cancel));
                y += 24.;
            }
            p.text(c, tr!("Settings"), cx, y, Font::Semi(28), MIST)?;
            y += 56.;
            let about = tr!("Laminar {version} (build {build})", version = concat!(env!("CARGO_PKG_VERSION_MAJOR"), ".", env!("CARGO_PKG_VERSION_MINOR")), build = laminar_live::build());
            let rows: [(&str, String, Option<Hit>); 2] = [
                (tr!("Keep session logs"), String::new(), Some(Hit::Logs)),
                (tr!("About"), about, None),
            ];
            let r = FRect::new(cx, y, cw, rows.len() as f32 * ROW);
            p.card(c, r, 12., SURFACE, LINE)?;
            for (i, (k, v, hit)) in rows.into_iter().enumerate() {
                let yy = r.y + i as f32 * ROW;
                if i > 0 {
                    p.rrect(c, FRect::new(r.x + 16., yy, r.w - 32., 1.), 0., LINE)?;
                }
                p.text(c, k, r.x + 16., yy + (ROW - 18.) / 2., Font::Ui(14), MIST)?;
                if v.is_empty() {
                    switch(p, c, r.x + r.w - 16. - 40., yy + (ROW - 24.) / 2., !set.no_logs)?;
                } else {
                    let (kw, _) = p.measure(k, Font::Ui(14))?;
                    let v = fit(p, &v, Font::Ui(14), r.w - 48. - kw)?;
                    let (tw, _) = p.measure(&v, Font::Ui(14))?;
                    p.text(c, &v, r.x + r.w - 16. - tw, yy + (ROW - 18.) / 2., Font::Ui(14), HAZE)?;
                }
                if let Some(hit) = hit {
                    hits.push((FRect::new(r.x + 2., yy + 2., r.w - 4., ROW - 4.), hit));
                }
            }
            if set.no_logs {
                p.text(c, tr!("No logs will be kept for new sessions."), cx, r.y + r.h + 10., Font::Ui(12), HAZE)?;
            }
        }
    }
    if shift > 0 {
        c.set_viewport(None);
    }
    // The page's foot: its lowest control and the note under it.
    let bottom = hits[first_hit..].iter().map(|(r, _)| r.y + r.h).fold(0., f32::max) + 40.;
    PAGE.set((id, bottom));
    for hit in &mut hits[first_hit..] {
        hit.0.y -= off;
    }
    if off > 0. {
        // Rows scrolled up pass under a strip of page colour at the top.
        p.rrect(c, FRect::new(pane_x, 0., pane_w, 8.), 0., ABYSS)?;
    }
    // Controller: the typing wheel on text screens, and what each button does.
    if let Some(wheel) = pad {
        let base = h - 44.;
        // The hints sit on the page colour so scrolled rows pass under them.
        if matches!(screen, Screen::Sessions(_)) {
            p.rrect(c, FRect::new(pane_x, base - 14., pane_w, h - base + 14.), 0., ABYSS)?;
        }
        if matches!(screen, Screen::Address(_)) {
            let n = WHEEL.len();
            let (cell, mid) = (26., pane_x + pane_w / 2.);
            let x0 = mid - cell * n.min(20) as f32 / 2.;
            // Two rows of at most 20; the selected character is raised.
            for (i, &ch) in WHEEL[..n].iter().enumerate() {
                let r = FRect::new(x0 + (i % 20) as f32 * cell, base - 96. + (i / 20) as f32 * 32., cell - 4., 28.);
                if i == wheel % n {
                    p.rrect(c, r, 6., FLOW)?;
                }
                let ink = if i == wheel % n { ABYSS } else { MIST };
                p.center_text(c, &(ch as char).to_string(), r.x + r.w / 2., r.y + 5., Font::Mono(15), ink)?;
            }
            let mut x = pane_x + 24.;
            let menu = "Menu"; // English
            for (b, l) in [("Left/Right", tr!("Choose")), ("A", tr!("Type")), ("X", tr!("Delete")), (menu, tr!("Continue")), ("B", tr!("Back"))] {
                x = hint(p, c, x, base, b, l)?;
            }
        } else if let Screen::Sessions(sess) = screen {
            let mut x = pane_x + 24.;
            for (b, l) in sess.hints() {
                x = hint(p, c, x, base, b, l)?;
            }
        }
    }
    // Sidebar last, so a scrolled page never draws over it.
    if side > 0. {
        p.rrect(c, FRect::new(0., 0., side, h), 0., SURFACE)?;
        p.rrect(c, FRect::new(side - 1., 0., 1., h), 0., LINE)?;
        p.text(c, tr!("Computers"), 20., 24., Font::Semi(20), MIST)?;
        let mut y = 68.;
        for (i, host) in hosts.iter().enumerate() {
            let r = FRect::new(8., y, side - 16., 52.);
            if i == selected && EXTRA.get() == 0 && matches!(screen, Screen::Computers | Screen::Forget | Screen::Sessions(_)) {
                p.rrect(c, r, 8., RAISED)?;
            }
            device(p, c, 16., y + 14., 24., SURFACE)?;
            p.text(c, &trim(&host_name(host), ((side - 70.) / 8.) as usize), 56., y + 8., Font::Semi(14), MIST)?;
            let word = a.streams.state(&host.address).map(streams::State::word)
                .or_else(|| a.streams.errors.get(&host.address).map(|error| {
                    if super::hud::forgotten(error) { tr!("Pair again") } else { tr!("Couldn’t connect") }
                }));
            if let Some(word) = word {
                let word = fit(p, word, Font::Ui(12), side - 68.)?;
                p.text(c, &word, 56., y + 28., Font::Ui(12), HAZE)?;
            }
            hits.push((r, Hit::Select(i)));
            y += 56.;
        }
        let r = FRect::new(8., y + 4., side - 16., 36.);
        if matches!(screen, Screen::Address(_)) || EXTRA.get() == 1 {
            p.rrect(c, r, 8., RAISED)?;
        }
        // In the computers' columns: the mark where their icons are, the words where their names are.
        let mid = y + 4. + 18.;
        p.rrect(c, FRect::new(22., mid - 1., 12., 2.), 1., FLOW)?;
        p.rrect(c, FRect::new(27., mid - 6., 2., 12.), 1., FLOW)?;
        p.text(c, tr!("Add computer"), 56., y + 13., Font::Ui(14), MIST)?;
        hits.push((r, Hit::PairNew));
        let deck = super::deck();
        let y = if deck { h - 88. } else { h - 48. };
        let r = FRect::new(8., y, side - 16., 36.);
        if matches!(screen, Screen::Settings) || EXTRA.get() == 2 {
            p.rrect(c, r, 8., RAISED)?;
        }
        // Three sliders, in the icons' column.
        for (i, knob) in [(0., 9.), (1., 3.), (2., 7.)] {
            let ly = y + 11. + i * 6.;
            p.rrect(c, FRect::new(21., ly, 14., 1.5), 0.75, HAZE)?;
            p.rrect(c, FRect::new(21. + knob - 2., ly - 1.75, 5., 5.), 2.5, HAZE)?;
        }
        p.text(c, tr!("Settings"), 56., y + 9., Font::Ui(14), HAZE)?;
        hits.push((r, Hit::Settings));
        if deck {
            let r = FRect::new(8., h - 48., side - 16., 36.);
            if EXTRA.get() == 3 {
                p.rrect(c, r, 8., RAISED)?;
            }
            p.text(c, "Quit Laminar", 20., h - 39., Font::Ui(14), HAZE)?;
            hits.push((r, Hit::Quit));
        }
    }
    // A picker sits over everything; only its rows answer.
    PICKER.with_borrow_mut(|picker| -> Result<()> {
        let Some(pk) = picker else { return Ok(()) };
        hits.clear();
        p.rrect(c, FRect::new(0., 0., w, h), 0., sdl3::pixels::Color::RGBA(3, 8, 20, 170))?;
        // Rows and headings top to bottom; a list taller than the screen
        // scrolls inside the card, which never leaves the screen.
        const HEAD: f32 = 32.;
        const TOP: f32 = 56.;
        let mut rows = vec![]; // (y in the list, option or heading)
        let mut y = 0.;
        for i in 0..pk.options.len() {
            for (_, title) in pk.heads.iter().filter(|hd| hd.0 == i) {
                rows.push((y, Err(title)));
                y += HEAD;
            }
            rows.push((y, Ok(i)));
            y += ROW;
        }
        let tall = y;
        let pw = 460f32.min(w - 48.);
        let body = tall.min(h - 48. - TOP - 8.).max(ROW);
        let ph = TOP + body + 8.;
        let r = FRect::new(((w - pw) / 2.).round(), ((h - ph) / 2.).round(), pw, ph);
        let most = (tall - body).max(0.);
        let current_y = rows.iter().find(|row| row.1 == Ok(pk.current)).map_or(0., |row| row.0);
        let top = pk.top.unwrap_or(current_y - body / 2. + ROW / 2.).clamp(0., most);
        pk.top = Some(top);
        p.card(c, r, 16., SURFACE, LINE)?;
        p.text(c, &pk.title, r.x + 20., r.y + 18., Font::Semi(20), MIST)?;
        let (y0, y1) = (r.y + TOP, r.y + TOP + body);
        for &(ly, row) in &rows {
            let yy = y0 + ly - top;
            let height = if row.is_ok() { ROW } else { HEAD };
            let shown = yy >= y0 - 0.5 && yy + height <= y1 + 0.5;
            match row {
                Err(title) if shown => {
                    p.text(c, title, r.x + 20., yy + HEAD - 20., Font::Semi(12), HAZE)?;
                }
                Ok(i) => {
                    let (label, hit) = &pk.options[i];
                    if shown {
                        if !matches!(rows.iter().find(|r2| r2.0 + HEAD == ly), Some((_, Err(_)))) {
                            p.rrect(c, FRect::new(r.x + 16., yy, r.w - 32., 1.), 0., LINE)?;
                        }
                        p.text(c, label, r.x + 20., yy + (ROW - 18.) / 2., Font::Ui(14), MIST)?;
                        if i == pk.current {
                            p.circle(c, r.x + r.w - 30., yy + ROW / 2., 4., FLOW)?;
                        }
                    }
                    // A controller reaches rows out of view too: the focus
                    // then scrolls the list to them.
                    if shown || pad.is_some() {
                        hits.push((FRect::new(r.x + 6., yy + 2., r.w - 12., ROW - 4.), hit.clone()));
                    }
                }
                _ => {}
            }
        }
        // More above or below: a soft edge over the cut rows.
        if top > 0.5 {
            p.rrect(c, FRect::new(r.x + 1., y0, r.w - 2., 1.), 0., alpha(MIST, 0.25))?;
        }
        if top < most - 0.5 {
            p.rrect(c, FRect::new(r.x + 1., y1, r.w - 2., 1.), 0., alpha(MIST, 0.25))?;
            p.text(c, "\u{25be}", r.x + r.w / 2. - 4., y1 - 2., Font::Ui(12), HAZE)?;
        }
        PICK_BODY.set(Some((y0, y1)));
        // A click outside closes it.
        hits.push((FRect::new(0., 0., w, h), Hit::Close));
        Ok(())
    })?;
    // The controller's focus: a clear frame on one control, never lost.
    if pad.is_some() && !matches!(screen, Screen::Address(_) | Screen::Sessions(_)) {
        let targets: Vec<usize> = (0..hits.len()).filter(|&i| !matches!(hits[i].1, Hit::Close)).collect();
        let centre = |r: &FRect| (r.x + r.w / 2., r.y + r.h / 2.);
        let pick = match FOCUS.get() {
            Some((fx, fy)) => targets.iter().copied().min_by(|&a, &b| {
                let d = |i: usize| {
                    let (x, y) = centre(&hits[i].0);
                    (x - fx).powi(2) + (y - fy).powi(2)
                };
                d(a).total_cmp(&d(b))
            }),
            None => {
                let current = PICKER.with_borrow(|pk| pk.as_ref().map(|pk| pk.current));
                current.and_then(|c| targets.get(c).copied()).or_else(|| {
                    targets
                        .iter()
                        .copied()
                        .find(|&i| matches!(hits[i].1, Hit::Connect | Hit::PairAgain))
                        .or_else(|| targets.iter().copied().find(|&i| hits[i].0.x >= side))
                        .or(targets.first().copied())
                })
            }
        };
        if let Some(i) = pick {
            let mut r = hits[i].0;
            // Keep the focus on screen: scroll the page to it.
            let d = if r.x < side {
                0.
            } else if r.y < 12. {
                r.y - 12.
            } else if r.y + r.h > room - 12. {
                r.y + r.h - (room - 12.)
            } else {
                0.
            };
            // In a picker the list scrolls instead, on the next frame.
            if let Some((y0, y1)) = PICK_BODY.get().filter(|_| PICKER.with_borrow(|pk| pk.is_some())) {
                let d = if r.y < y0 { r.y - y0 - 2. } else if r.y + r.h > y1 { r.y + r.h - y1 + 2. } else { 0. };
                if d != 0. {
                    PICKER.with_borrow_mut(|pk| {
                        if let Some(pk) = pk {
                            pk.top = Some(pk.top.unwrap_or(0.) + d);
                        }
                    });
                }
            }
            if d != 0. && scrolls && PICKER.with_borrow(|pk| pk.is_none()) {
                *scroll += d;
                r.y -= d;
                for hit in hits.iter_mut().filter(|h| h.0.x >= side) {
                    hit.0.y -= d;
                }
            }
            FOCUS.set(Some(centre(&r)));
            let f = FRect::new(r.x - 3., r.y - 3., r.w + 6., r.h + 6.);
            p.ring(c, FRect::new(f.x - 3., f.y - 3., f.w + 6., f.h + 6.), 14., 3., alpha(MIST, 0.18))?;
            p.ring(c, f, 11., 2.5, MIST)?;
        }
        // What A and B do, small, in the corner, over the page colour.
        if off > 0. {
            p.rrect(c, FRect::new(side, 0., w - side, 56.), 0., ABYSS)?;
        }
        let mut x = w - 190.;
        for (b, l) in [("A", tr!("Choose")), ("B", tr!("Back"))] {
            x = hint(p, c, x, 20., b, l)?;
        }
    }
    // LAMINAR_UI_SHOT=PATH: save the 60th drawn frame as a BMP (screenshots on the Deck).
    static FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if let Ok(shot) = std::env::var("LAMINAR_UI_SHOT")
        && FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 60
        && let Ok(surface) = c.read_pixels(None)
    {
        let _ = surface.save_bmp(&shot);
    }
    anyhow::ensure!(super::present(c), "SDL present failed");
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Btn {
    Primary,
    Secondary,
    Text,
}

/// The three button styles, 36 tall on Windows.
pub fn button(p: &mut Painter, c: &mut sdl3::render::WindowCanvas, r: FRect, label: &str, kind: Btn) -> Result<()> {
    let (fill, ink) = match kind {
        Btn::Primary => (Some(MIST), ABYSS),
        Btn::Secondary => (Some(RAISED), MIST),
        Btn::Text => (None, HAZE),
    };
    if let Some(fill) = fill {
        p.rrect(c, r, 8., fill)?;
    }
    let font = |size| if kind == Btn::Text { Font::Ui(size) } else { Font::Semi(size) };
    // Another language can take more room than English: smaller letters, then an end cut off.
    let (mut f, room) = (font(14), r.w - 12.);
    for size in [13, 12, 11] {
        if p.measure(label, f)?.0 > room {
            f = font(size);
        }
    }
    let label = &fit(p, label, f, room)?;
    let (tw, th) = p.measure(label, f)?;
    p.text(c, label, r.x + (r.w - tw) / 2., r.y + (r.h - th) / 2., f, ink)?;
    Ok(())
}

/// `mic::lacking`, looked up again every few seconds while a page shows it.
fn lacking(sdl: &sdl3::Sdl) -> Option<&'static str> {
    thread_local!(static SEEN: std::cell::Cell<Option<(Instant, Option<&'static str>)>> = const { std::cell::Cell::new(None) });
    match SEEN.get() {
        Some((at, why)) if at.elapsed().as_secs() < 3 => why,
        _ => {
            let why = super::mic::lacking(Some(sdl));
            SEEN.set(Some((Instant::now(), why)));
            why
        }
    }
}

/// "studio.local:49761" → "studio"; addresses without a name stay as they are.
/// The computer's own name, as the list shows it: never its address where it
/// has a name ("Turns off studio’s monitors", not 100.64.0.12’s).
/// What a computer is called in words: its name, or its address only when it
/// has none. The Windows app passes the name it shows,
/// which may be a nickname kept on its side; otherwise the saved name. Read
/// again every few seconds, so a name learnt or changed since shows.
pub fn short(address: &str) -> String {
    use std::time::{Duration, Instant};
    // The Windows app names the computer of its stream (a nickname, maybe).
    if let Some(title) = std::env::args().find_map(|s| s.strip_prefix("--title=").map(str::to_owned)).filter(|t| !t.trim().is_empty()) {
        if super::session().as_deref() == Some(address) {
            return title;
        }
    }
    if let Some((_, n)) = NAMES_SET.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(a, _)| a == address) {
        return n.clone();
    }
    static NAMES: std::sync::Mutex<Vec<(String, String, Option<Instant>)>> = std::sync::Mutex::new(Vec::new());
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, n, when)) = names.iter().find(|(a, ..)| a == address) {
        if when.is_none_or(|t| t.elapsed() < Duration::from_secs(3)) {
            return n.clone();
        }
    }
    let saved = super::computers_path().ok().and_then(|p| super::load(&p).ok()).unwrap_or_default();
    let name = saved.iter().find(|c| c.address == address && !c.name.is_empty()).map_or_else(|| short_name(address), host_name);
    names.retain(|(a, ..)| a != address);
    names.push((address.into(), name.clone(), Some(Instant::now())));
    name
}
/// The name the Windows app shows for a computer; empty forgets it.
pub fn called(address: &str, name: &str) {
    let mut names = NAMES_SET.lock().unwrap_or_else(|e| e.into_inner());
    names.retain(|(a, _)| a != address);
    if !name.trim().is_empty() && name != address {
        names.push((address.into(), name.trim().into()));
    }
}
static NAMES_SET: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// The address without its port or ".local": only for a computer without a name.
pub fn short_name(address: &str) -> String {
    let host = address.rsplit_once(':').map_or(address, |(h, _)| h);
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        return host.into();
    }
    host.trim_end_matches(".local").into()
}

/// The text cut with an ellipsis to fit `max` wide.
pub fn fit(p: &mut Painter, s: &str, f: Font, max: f32) -> Result<String> {
    if p.measure(s, f)?.0 <= max {
        return Ok(s.into());
    }
    let mut n = s.chars().count();
    while n > 2 {
        n -= 1;
        let t = trim(s, n);
        if p.measure(&t, f)?.0 <= max {
            return Ok(t);
        }
    }
    Ok(trim(s, 2))
}

fn trim(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.into() } else { s.chars().take(n - 1).chain(['…']).collect() }
}

#[test]
fn sign_in_on_the_computers_page() {
    // A Linux computer is Other even before it has shared a login key.
    for system in [System::Greeter, System::Other, System::Windows] {
        let check = |saved: &[u8]| {
            let mut rows = vec![];
            let note = finish_rows(&mut rows, system, saved, "desk");
            let [(title, value, Hit::Status), (last, _, Hit::Sessions)] = &rows[..] else { panic!() };
            assert_eq!(title, "Sign in remotely"); // English
            assert_eq!(last, "Sessions"); // English
            assert_eq!((value.as_str(), note), super::bridge::login(system, saved, "desk"));
        };
        check(b"{}");
        let mut saved = serde_json::json!({
            "pin": "desk", "cert": [], "secret": [], "key": [],
            "login": {"mine": format!("{}==", "A".repeat(86)), "changed": false, "windows": system == System::Windows,
                "mac": {"key": "CQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", "port": 8795}}
        });
        for prompts in ["Off", "Bare", "Changed"] { // English
            saved["login"]["prompts"] = prompts.into();
            check(&serde_json::to_vec(&saved).unwrap());
        }
        saved["login"]["off"] = true.into();
        check(&serde_json::to_vec(&saved).unwrap());
        saved["login"]["changed"] = true.into();
        check(&serde_json::to_vec(&saved).unwrap());
    }
}

// A computer with no saved choice, or one saved as a separate display before
// the separate list existed, gets the shared default; a choice made since stays.
#[test]
fn screen_default_is_shared_and_choices_stay() {
    let old = Settings { host_screen: vec!["a".into()], viewer_only: vec!["b".into()], ..Default::default() };
    assert_eq!(screen_choice(&old, "a"), 1);
    assert_eq!(screen_choice(&old, "b"), 2);
    assert_eq!(screen_choice(&old, "c"), laminar_live::DEFAULT_SCREEN);
    assert_eq!(laminar_live::DEFAULT_SCREEN, 2);
    let mut new = old;
    new.separate.push("c".into());
    assert_eq!(screen_choice(&new, "c"), 0);
}

// Only what a computer offers is shown and used; an older computer (0) gets all.
// A Mac that offered its own screen alone is still asked for the choice, so the
// first connection after its update gets it.
#[test]
fn screen_choices_follow_what_the_computer_offers() {
    let mut set = Settings { viewer_only: vec!["mac".into()], ..Default::default() };
    assert_eq!(screen_values(&set, "mac"), [2, 0, 1]);
    assert_eq!(screen_choice(&set, "mac"), 2);
    set.screens.insert("mac".into(), 2);
    assert_eq!(screen_values(&set, "mac"), [1]);
    assert_eq!(screen_choice(&set, "mac"), 2);
    set.screens.insert("mac".into(), 3);
    assert_eq!(screen_choice(&set, "mac"), 0);
    assert_eq!(options(&set, "mac", "Mac", 0).0.len(), 2); // English
    set.screens.insert("pc".into(), 0);
    assert_eq!(screen_choice(&set, "pc"), laminar_live::DEFAULT_SCREEN);
}

#[test]
fn a_monitor_chosen_is_kept() {
    let m = |id: &str| Monitor { id: id.into(), name: id.to_uppercase(), ..Default::default() };
    let mut set = Settings { host_screen: vec!["pc".into()], ..Default::default() };
    set.monitors.insert("pc".into(), vec![m("a"), m("b")]);
    assert_eq!((screen_values(&set, "pc"), screen_now(&set, "pc")), (vec![2, 0, 16, 17], 16));
    set.monitor.insert("pc".into(), "b".into());
    assert_eq!((screen_now(&set, "pc"), monitor(&set, "pc")), (17, "b"));
    set.monitors.insert("pc".into(), vec![m("a")]);
    assert_eq!((screen_now(&set, "pc"), monitor(&set, "pc")), (1, ""));
}

#[test]
fn start_in_follows_what_the_computer_has() {
    let mut set = Settings::default();
    assert_eq!(options(&set, "pc", "PC", 3), (vec![("Desktop".into(), 0, String::new(), String::new())], 0)); // English
    let has = |ids: &[&str]| ids.iter().map(|i| (i.to_string(), i.to_uppercase())).collect::<Vec<_>>();
    set.launchers.insert("pc".into(), has(&["steam", "gog"]));
    assert_eq!(start_in(&set, "pc"), "");
    set.start_in.insert("pc".into(), "gog".into());
    assert_eq!(start_in(&set, "pc"), "gog");
    assert_eq!(options(&set, "pc", "PC", 3).1, 2);
    // Removed there: the desktop.
    set.launchers.insert("pc".into(), has(&["steam"]));
    assert_eq!((start_in(&set, "pc"), options(&set, "pc", "PC", 3).1), ("", 0));
    // A chosen program that is closed there now stays, any other goes.
    set.launchers.insert("pc".into(), has(&["steam", "app:a", "app:b"]));
    set.start_in.insert("pc".into(), "app:b".into());
    assert_eq!(startable(&set, "pc", has(&["steam", "app:c"])), has(&["steam", "app:c", "app:b"]));
    assert_eq!(startable(&set, "pc", has(&["app:b"])), has(&["app:b"]));
    set.start_in.insert("pc".into(), "steam".into());
    assert_eq!(startable(&set, "pc", has(&["app:c"])), has(&["app:c"]));
}
