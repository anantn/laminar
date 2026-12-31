//! UI v1 screens: Computers, Pair and Settings (first cut).
use super::{locked::System, App, Computer, Key, connect, past, reader, sessions, sessions::Sessions, share::Change, storage, streams, ui::*};
use anyhow::Result;
use laminar_live::{
    monitors::{self, Choice, Monitor},
    share::Command,
    viewer::Viewer,
};
use sdl3::{event::Event, render::FRect};
use std::{cell::RefCell, path::Path, time::Instant};

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub struct Settings {
    #[serde(default)]
    nicknames: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    last_connected: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    game_hz: u32,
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
    #[serde(default)]
    pub arrangements: std::collections::BTreeMap<String, Vec<super::placement::Saved>>,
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
    let mut window = std::process::Command::new(streams::program()?);
    window.args([format!("--session={address}"), format!("--beside={}", monitor.id), "--windowed".into()]);
    window.args(std::env::args().filter(|a| ["--profile=", "--title=", "--texts=", "--game-hz="].iter().any(|o| a.starts_with(o))));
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
    static KEYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The last press was a finger's or a controller's: the code gets a row of digits.
    static FINGER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Shift is held with the key.
    static BACKWARD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The controller's focus: the centre of the focused control, kept from
    /// frame to frame; None puts it on the page's first choice.
    static FOCUS: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
    /// The open picker's list area, top and bottom, for the controller's focus.
    static PICK_BODY: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
    /// First visible computer when the sidebar is full.
    static FIRST: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The last frame's controls, for the controller.
    static HITS: RefCell<Vec<(FRect, Hit)>> = const { RefCell::new(Vec::new()) };
}

enum Screen {
    Computers,
    Address(String),
    Rename { address: String, name: String },
    /// No pairing came of the code this device showed, and why.
    Unpaired { address: String, error: String },
    /// A QR code for a phone that is already paired.
    Invite(Box<Invited>),
    Share,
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
pub(super) enum Hit {
    Status,
    Select(usize),
    Connect,
    Forget,
    PairNew,
    Settings,
    ForgetAsk,
    Rename,
    Save,
    FrameRate,
    Rate(u32),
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
    Share,
    Sharing(bool),
    Change(Change),
    Login(bool, String),
    Open(String),
    Copy(String),
    Host(Command),
    Code(u32),
    Field(&'static str, String),
    Digit(char),
    Pair(u32),
    Remove(String),
    Quit,
    Sessions,
    Past(sessions::Tap),
    /// Open a picker: `options`' 0 Screen, 1 Bandwidth, 2 Resolution, 3 Start in, 4 Share on.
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
    let _ = change(|set| {
        set.set_system(address, System::Other);
        set.nicknames.remove(address);
        set.last_connected.remove(address);
        set.arrangements.remove(address);
        set.places.remove(address);
        set.full_screen.remove(address);
    });
}

/// Remember what a computer offered (after a connect).
pub fn heard(address: &str, system: System, bits: u32, offer: &[(String, String)], own: &[Monitor]) {
    let _ = change(|set| {
        if system != set.system(address) {
            set.set_system(address, system);
        }
        if std::env::var_os("LAMINAR_TRIAL").is_none() && let Ok(now) = std::time::UNIX_EPOCH.elapsed() {
            set.last_connected.insert(address.into(), now.as_secs());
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
fn device(p: &mut Painter, c: &mut sdl3::render::WindowCanvas, x: f32, y: f32, size: f32, state: &streams::State) -> Result<()> {
    // An icon is placed by its middle, a circle too.
    let ink = if *state == streams::State::Unreachable { alpha(HAZE, 0.5) } else { HAZE };
    p.icon(c, "display", x + size / 2., y + size / 2., size, ink)?;
    if !matches!(state, streams::State::Ready(_) | streams::State::Streaming) { return Ok(()); }
    let r = size * 0.17;
    p.circle(c, x + size - r, y + size * 0.78, r + 1.5, SURFACE)?;
    p.circle(c, x + size - r, y + size * 0.78, r, sdl3::pixels::Color::RGB(0x3F, 0xB2, 0x7F))
}

fn own_name(c: &Computer) -> &str {
    if c.name.is_empty() { &c.address } else { &c.name }
}

impl Settings {
    pub fn game_hz(&self, option: Option<u32>) -> Option<u32> {
        option.or_else(|| matches!(self.game_hz, 60 | 120).then_some(self.game_hz))
    }

    pub fn name<'a>(&'a self, c: &'a Computer) -> &'a str {
        self.nicknames.get(&c.address).filter(|n| !n.is_empty()).map_or_else(|| own_name(c), String::as_str)
    }

    fn rename(&mut self, address: &str, name: &str) {
        let name = name.trim();
        if name.is_empty() { self.nicknames.remove(address); }
        else { self.nicknames.insert(address.into(), name.into()); }
    }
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
    let mut set = settings();
    // For screenshots without input: --ui-screen=settings|address.
    let example = std::env::args().find_map(|a| a.strip_prefix("--ui-screen=").map(str::to_owned));
    let preview = super::screenshot() || example.is_some();
    let mut screen = match example.as_deref() {
        Some("settings" | "settings-update" | "frame-rate") => Screen::Settings,
        Some("rename") if !hosts.is_empty() => rename(&set, &hosts[0]),
        Some("address") => Screen::Address(String::new()),
        Some("forget") => Screen::Forget,
        Some("unpaired") => Screen::Unpaired {
            address: "workshop:49761".into(),
            error: tr!("No one typed the code on the computer in time. Try again.").into(),
        },
        Some(name) if name.starts_with("share-") && ui.borrow().share.desktop => Screen::Share,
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
        let mut s = Sessions::new(set.name(h).into(), p);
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
    let mut status = String::new();
    if example.as_deref() == Some("frame-rate") {
        handle(ui, Hit::FrameRate, hosts, path, &mut screen, &mut selected, &mut set, &mut status)?;
    }
    if matches!(screen, Screen::Share) && std::env::args().any(|a| a == "--ui-screen=share-remove") {
        handle(ui, Hit::Remove("1".into()), hosts, path, &mut screen, &mut selected, &mut set, &mut status)?;
    }
    if matches!(screen, Screen::Share) && std::env::args().any(|a| a == "--ui-screen=share-networks") {
        handle(ui, Hit::Pick(4), hosts, path, &mut screen, &mut selected, &mut set, &mut status)?;
    }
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
    let mut reader = reader::Reader::default();
    #[cfg(target_os = "linux")]
    if desktop && !preview { reader.attach(ui.borrow().canvas.window()); }
    // Scoped to this window, including when streams outlive a closed list.
    #[cfg(target_os = "linux")]
    let search = (desktop && !preview).then(laminar_live::viewer::Search::start).and_then(Result::ok);
    #[cfg(target_os = "linux")]
    let mut next_search = Instant::now();
    let mut probed: Option<Instant> = None;
    if preview {
        set.last_connected.clear();
        if example.as_deref() == Some("nearby") {
            ui.borrow_mut().streams.nearby(hosts, &mut selected, vec![laminar_live::viewer::Nearby {
                id: "ab".repeat(16), name: "Living room".into(), address: "192.168.1.15:8789".into(), // English
            }]);
            selected = hosts.len() - 1;
        }
        ui.borrow_mut().streams.preview(hosts, example.as_deref().unwrap_or_default());
    }
    let mut this_computer = request.this_computer;
    let mut used = Instant::now();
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
                    this_computer |= next.this_computer;
                    app.launch(hosts, &mut selected, next);
                }
            }
            loop {
                let Some(change) = ui.borrow_mut().streams.poll() else { break };
                ui.borrow_mut().streams.refresh(hosts, path, &mut selected)?;
                if PICKER.with_borrow(|p| p.is_none()) { set = settings(); }
                match change {
                    streams::Change::Refresh => {}
                    streams::Change::Pair(address) => {
                        ui.borrow_mut().open(hosts, &address, Some(laminar_live::NEW_CODE), None);
                        if let Some(i) = hosts.iter().position(|h| h.address == address) {
                            selected = i;
                        }
                        screen = Screen::Computers;
                    }
                    streams::Change::Failed(address, error) => screen = Screen::Unpaired { address, error },
                }
            }
            if std::mem::take(&mut this_computer) {
                PICKER.set(None);
                FOCUS.set(None);
                hits.clear();
                scroll = 0.;
                screen = Screen::Share;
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
        if matches!(screen, Screen::Computers) && !preview
            && let Some(h) = hosts.get(selected).filter(|h| !h.saved.is_empty())
            && matches!(ui.borrow().streams.state(&h.address), streams::State::Ready(_))
            && asked.as_ref().is_none_or(|(a, t)| *a != h.address || t.elapsed().as_secs() >= 60)
        {
            asked = Some((h.address.clone(), std::time::Instant::now()));
            let (told, address, saved) = (told.clone(), h.address.clone(), h.saved.clone());
            let at = ui.borrow().streams.destination(&address).to_owned();
            std::thread::spawn(move || {
                if let Some(offer) = laminar_live::viewer::Viewer::offer(&at, &saved) {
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
            ui.borrow_mut().streams.append(hosts);
            selected = ui.borrow().streams.first(hosts);
        }
        for (action, i) in reader.actions() {
            let Some((r, hit)) = hits.get(i) else { continue };
            if action == accesskit::Action::Focus {
                FOCUS.set(Some((r.x + r.w / 2., r.y + r.h / 2.)));
                KEYS.set(true);
            } else {
                KEYS.set(false);
                if let Flow::Quit = handle(ui, hit.clone(), hosts, path, &mut screen, &mut selected, &mut set, &mut status)? {
                    return Ok(());
                }
            }
        }
        let mut act = None;
        {
            let mut a = ui.borrow_mut();
            a.share.poll(matches!(screen, Screen::Share));
            while let Some(e) = a.event() {
                used = Instant::now();
                #[cfg(target_os = "linux")]
                if let Event::Window { win_event, .. } = e {
                    use sdl3::event::WindowEvent::*;
                    let w = a.canvas.window();
                    match win_event {
                        FocusGained | FocusLost => reader.window(w, win_event == FocusGained),
                        Moved(..) | Resized(..) | DisplayChanged(_) => reader.window(w, w.has_input_focus()),
                        _ => {}
                    }
                }
                if matches!(e, Event::Window { win_event: sdl3::event::WindowEvent::FocusGained, .. }) {
                    probed = None;
                    if desktop && !preview && PICKER.with_borrow(|p| p.is_none()) { set = settings(); }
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
                if let Event::MouseButtonDown { which, .. } = e { FINGER.set(which == u32::MAX); }
                match e {
                    // A finger: a tap acts when it lifts, so a drag only scrolls.
                    Event::MouseButtonDown { which: u32::MAX, x, y, .. } => touch = Some((x, y, false)),
                    Event::FingerMotion { dy, .. } => {
                        KEYS.set(false);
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
                        KEYS.set(false);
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
                    Event::MouseWheel { y, mouse_x, .. } => {
                        KEYS.set(false);
                        let x = mouse_x * a.canvas.window().pixel_density() / k;
                        if let Some((r, _)) = hits.iter().rev().find(|(_, hit)| matches!(hit, Hit::Select(_)))
                            && x < r.x + r.w && y != 0.
                        {
                            FIRST.set(FIRST.get().saturating_add_signed(if y > 0. { -1 } else { 1 }));
                        } else if !PICKER.with_borrow_mut(|pk| pk.as_mut().map(|pk| pk.top = Some(pk.top.unwrap_or(0.) - y * 48.)).is_some()) {
                            scroll -= y * 48.
                        }
                    }
                    Event::KeyDown { keycode: Some(key), keymod, repeat, .. } => {
                        use sdl3::keyboard::Mod as M;
                        let ctrl = keymod.intersects(M::LCTRLMOD | M::RCTRLMOD) && !keymod.intersects(M::LALTMOD | M::RALTMOD | M::MODEMOD);
                        let shift = keymod.intersects(M::LSHIFTMOD | M::RSHIFTMOD);
                        if (ctrl && key == Key::V || shift && key == Key::Insert) && wheel_for(&screen).is_some() {
                            if !repeat && let Ok(text) = a.canvas.window().subsystem().clipboard().clipboard_text() {
                                paste(&text, &mut screen);
                            }
                            continue;
                        }
                        if ctrl && key == Key::N && !repeat && wheel_for(&screen).is_none()
                            && !matches!(screen, Screen::Forget)
                            && !matches!(&screen, Screen::Sessions(s) if s.asking())
                            && !(matches!(screen, Screen::Share) && (a.share.code.is_some() || PICKER.with_borrow(|p| p.is_some())))
                        {
                            PICKER.set(None);
                            screen = Screen::Address(String::new());
                            continue;
                        }
                        drop(a);
                        BACKWARD.set(shift);
                        if let Flow::Quit =
                            key_down(ui, key, hosts, path, &mut screen, &mut selected, &mut set, &mut status)?
                        {
                            return Ok(());
                        }
                        a = ui.borrow_mut();
                    }
                    Event::TextInput { text, .. } => {
                        if matches!(screen, Screen::Share) {
                            if PICKER.with_borrow(|pk| pk.is_some()) { continue; }
                            if text.starts_with(|c: char| c.is_ascii_digit()) { a.share.begin(); }
                            if let Some((_, code)) = &mut a.share.code {
                                KEYS.set(false);
                                code.extend(text.chars().filter(char::is_ascii_digit).take(4 - code.len()));
                            }
                        } else { type_text(&text, &mut screen); }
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
                        FINGER.set(true);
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
            #[cfg(target_os = "linux")]
            if let Some(search) = &search && Instant::now() >= next_search {
                a.streams.nearby(hosts, &mut selected, search.snapshot());
                next_search = Instant::now() + std::time::Duration::from_millis(500);
            }
            if !preview && !hosts.is_empty() && !a.canvas.window().is_minimized() && sidebar(&screen, pad.is_some()) {
                let due = probed.is_none_or(|t| t.elapsed().as_secs() >= 5);
                if due { probed = Some(Instant::now()); }
                a.streams.probe(hosts, due);
            }
            draw(&mut a, &mut p, hosts, selected, &screen, &set, &status, &mut scroll, &mut hits, pad, &mut reader)?;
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
        // A second without anything: wait for the next event, and look for news four times a second.
        if desktop && !preview && used.elapsed().as_secs() > 0 && !matches!(screen, Screen::Sessions(_)) && !ui.borrow().pads.any() {
            // Without a place for the event, it stays in the queue.
            unsafe { sdl3::sys::events::SDL_WaitEventTimeout(std::ptr::null_mut(), 250) };
        } else {
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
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
fn wheel_for(screen: &Screen) -> Option<&'static [u8]> {
    match screen {
        Screen::Address(_) => Some(b"0123456789.:abcdefghijklmnopqrstuvwxyz-"),
        Screen::Rename { .. } => Some(b"abcdefghijklmnopqrstuvwxyz 0123456789-.:"),
        _ => None,
    }
}

fn paste(text: &str, screen: &mut Screen) {
    type_text(text.trim().split(['\r', '\n', '\u{2028}', '\u{2029}']).next().unwrap_or_default().trim(), screen);
}

/// Typed text from the keyboard (including Steam's on-screen one) or the controller wheel.
fn type_text(text: &str, screen: &mut Screen) {
    match screen {
        Screen::Address(v) => v.extend(text.chars().filter(char::is_ascii_graphic).take(60 - v.len())),
        Screen::Rename { name, .. } => {
            let left = 60usize.saturating_sub(name.chars().count());
            name.extend(text.chars().filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}')).take(left));
        }
        _ => {}
    }
}

// When there's no next control, only a picker's vertical walk goes round.
// Its hits include off-screen choices in list order.
fn pad_wrap(hits: &[(FRect, Hit)], dy: f32, picker: bool) -> Option<FRect> {
    if !picker || dy == 0. { return None; }
    let mut rows = hits.iter().filter(|(_, h)| !matches!(h, Hit::Close));
    let (r, _) = if dy < 0. { rows.next_back() } else { rows.next() }?;
    Some(*r)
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
    if let Some(chars) = wheel_for(screen) {
        let n = chars.len();
        *wheel %= n;
        match button {
            B::DPadLeft => *wheel = (*wheel + n - 1) % n,
            B::DPadRight => *wheel = (*wheel + 1) % n,
            B::DPadUp => *wheel = (*wheel + n - 10.min(n - 1)) % n,
            B::DPadDown => *wheel = (*wheel + 10.min(n - 1)) % n,
            B::South => {
                let ch = (chars[*wheel] as char).to_string();
                type_text(&ch, screen);
            }
            B::West => return key!(Key::Backspace),
            B::Start => return key!(Key::Return),
            B::North if matches!(screen, Screen::Address(_)) => {
                return handle(ui, Hit::Invite, hosts, path, screen, selected, set, status);
            }
            B::East => *screen = Screen::Computers,
            _ => {}
        }
        return Ok(Flow::Go);
    }
    // Everywhere else: one focus that the D-pad moves, A chooses, B goes back.
    if matches!(screen, Screen::Share) && matches!(button, B::DPadUp | B::DPadDown) {
        return key!(if button == B::DPadUp { Key::Up } else { Key::Down });
    }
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
        if let Some((_, Hit::Select(i))) = focused
            && let Some((_, Hit::Select(last))) = hits.iter().rev().find(|(_, h)| matches!(h, Hit::Select(_)))
        {
            if button == B::DPadDown && i == last && *i + 1 < hosts.len() {
                FIRST.set(FIRST.get() + 1);
                return Ok(Flow::Go);
            }
            if button == B::DPadUp && *i == FIRST.get() && *i > 0 {
                FIRST.set(*i - 1);
                return Ok(Flow::Go);
            }
        }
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
            } else if let Some(r) = pad_wrap(&hits, dy, PICKER.with_borrow(|pk| pk.is_some())) {
                FOCUS.set(Some(centre(&r)));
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
    if matches!(screen, Screen::Computers) && *selected < hosts.len() {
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
    if matches!(screen, Screen::Computers) && EXTRA.get() == 0 && let Some(h) = hosts.get(*selected)
        && !ui.borrow().streams.discovered(h) {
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
        (Screen::Computers, B::South | B::Start) if *selected < hosts.len() => return key!(Key::Return),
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
    reader::switch(FRect::new(x, y, 40., 24.), on);
    p.rrect(c, FRect::new(x, y, 40., 24.), 12., if on { sdl3::pixels::Color::RGB(0x0B, 0x8C, 0x99) } else { RAISED })?;
    p.circle(c, if on { x + 28. } else { x + 12. }, y + 12., 9., if on { sdl3::pixels::Color::WHITE } else { MIST })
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
        ui.borrow_mut().open(hosts, &address, Some(laminar_live::NEW_CODE), None);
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
            // The first session went on from here, until this device was removed there.
            if super::hud::forgotten(&format!("{e:#}")) { return Ok(tr!("Removed from {host}", host = short(address))); }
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
            let picker = match what {
                0..=3 => {
                    let Some(host) = hosts.get(*selected) else { return Ok(Flow::Go) };
                    let short = trim(set.name(host), 16);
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
                4 => {
                    let Some(c) = ui.borrow().share.choices else { return Ok(Flow::Go) };
                    Picker {
                        title: tr!("Share on").into(), current: usize::from(c.lan),
                        options: [false, true].map(|lan| (network(lan).into(), Hit::Change(Change::Networks(lan)))).into(),
                        heads: vec![], top: None,
                    }
                }
                _ => return Ok(Flow::Go),
            };
            FOCUS.set(None);
            PICKER.set(Some(picker));
        }
        Hit::FrameRate => {
            FOCUS.set(None);
            PICKER.set(Some(Picker {
                title: tr!("Frame rate").into(),
                current: rate_index(set.game_hz),
                options: rates().into_iter().map(|(label, hz)| (label.into(), Hit::Rate(hz))).collect(),
                heads: vec![], top: None,
            }));
        }
        Hit::Rate(hz) => {
            *set = change(|set| set.game_hz = hz)?;
            FOCUS.set(None);
        }
        Hit::Rename => {
            if let Some(host) = hosts.get(*selected) { *screen = rename(set, host); }
        }
        Hit::Save => {
            if let Screen::Rename { address, name } = screen {
                *set = change(|set| set.rename(address, name))?;
                renamed(address);
                ui.borrow().streams.renamed(address);
                *screen = Screen::Computers;
            }
        }
        Hit::Close | Hit::Field(..) => {}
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
            status.clear();
            *selected = i;
            *screen = Screen::Computers;
        }
        Hit::Connect if *selected < hosts.len() => {
            let address = hosts[*selected].address.clone();
            if ui.borrow().streams.discovered(&hosts[*selected]) {
                *screen = begin(ui, hosts, path, address.clone())?;
                *selected = hosts.iter().position(|h| h.address == address).unwrap_or(0);
                return Ok(Flow::Go);
            }
            if streams::desktop() {
                status.clear();
                ui.borrow_mut().open(hosts, &address, None, None);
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
            renamed(&gone.address);
            *set = settings();
            *hosts = storage::computers(path, |all| all.retain(|h| h.address != gone.address))?;
            ui.borrow_mut().streams.append(hosts);
            *selected = ui.borrow().streams.first(hosts);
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
        Hit::Share => *screen = Screen::Share,
        Hit::Sharing(on) => ui.borrow_mut().share.turn(on),
        Hit::Change(what) => {
            let mut a = ui.borrow_mut();
            if let Change::Login(on) = what && let Some(viewer) = a.share.status.as_ref().and_then(|st| st.viewer.as_ref()) {
                FOCUS.set(None);
                PICKER.set(Some(Picker {
                    title: tr!("This disconnects {viewer}.", viewer = trim(viewer, 20)),
                    options: vec![(tr!("Cancel").into(), Hit::Share), (tr!("Disconnect and continue").into(), Hit::Login(on, viewer.clone()))],
                    current: 0, heads: vec![], top: None,
                }));
            } else {
                a.share.change(what);
            }
        }
        Hit::Login(on, viewer) => {
            let mut a = ui.borrow_mut();
            if a.share.status.as_ref().and_then(|st| st.viewer.as_ref()) == Some(&viewer) {
                a.share.change(Change::Login(on));
            }
        }
        Hit::Open(url) => {
            if super::streams::desktop() && !super::screenshot() {
                std::thread::spawn(move || {
                    let _ = std::process::Command::new("xdg-open").arg(url).output();
                });
            }
        }
        Hit::Copy(address) => {
            let mut a = ui.borrow_mut();
            if a.canvas.window().subsystem().clipboard().set_clipboard_text(&address).is_ok() {
                a.share.copied = Some((address, Instant::now()));
            }
        }
        Hit::Host(cmd) => ui.borrow().share.send(cmd),
        Hit::Code(id) => {
            KEYS.set(false);
            let mut a = ui.borrow_mut();
            if a.share.code.as_ref().is_none_or(|c| c.0 != id) {
                a.share.code = Some((id, String::new()));
            }
        }
        Hit::Digit(d) => {
            if let Some((_, code)) = &mut ui.borrow_mut().share.code {
                if d == '⌫' { code.pop(); }
                else if code.len() < 4 { code.push(d); }
            }
        }
        Hit::Pair(id) => ui.borrow_mut().share.pair(id),
        Hit::Remove(id) => {
            if let Some(device) = ui.borrow().share.status.as_ref().and_then(|st| st.devices.iter().find(|d| d.id == id)) {
                let mut options = vec![(tr!("Cancel").into(), Hit::Share)];
                let remove = |only| Hit::Host(Command::Remove { id: id.clone(), only });
                if device.added.is_empty() {
                    options.push((tr!("Remove").into(), remove(false)));
                } else {
                    options.push((tr!("Only {name}", name = device.name), remove(true)));
                    options.push((tr!("Remove all").into(), remove(false)));
                }
                FOCUS.set(None);
                PICKER.set(Some(Picker {
                    title: tr!("Remove {name}?", name = trim(&device.name, 26)),
                    options, current: 0, heads: vec![], top: None,
                }));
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
            if let Some(h) = hosts.get(*selected).filter(|h| !ui.borrow().streams.discovered(h)) {
                match past::root().and_then(|root| past::Past::open(root, &h.saved)) {
                    Ok(p) => *screen = Screen::Sessions(Box::new(Sessions::new(set.name(h).into(), p))),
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
    if !matches!(screen, Screen::Sessions(_)) {
        let picker = PICKER.with_borrow(|pk| pk.is_some());
        if key == Key::Escape && picker {
            PICKER.set(None);
            FOCUS.set(None);
            return Ok(Flow::Go);
        }
        if !picker && matches!(screen, Screen::Share) {
            let editing = ui.borrow().share.code.as_ref().map(|c| c.0);
            if let Some(id) = editing {
                match key {
                    Key::Backspace => return handle(ui, Hit::Digit('⌫'), hosts, path, screen, selected, set, status),
                    Key::Return | Key::KpEnter if !KEYS.get() => return handle(ui, Hit::Pair(id), hosts, path, screen, selected, set, status),
                    Key::Escape => { ui.borrow_mut().share.code = None; return Ok(Flow::Go); }
                    _ => {}
                }
            }
        }
        let arrows = picker || matches!(screen, Screen::Share | Screen::Invite(_)) || *selected >= hosts.len() || KEYS.get();
        if key == Key::Tab || arrows && matches!(key, Key::Up | Key::Down | Key::Left | Key::Right) {
            HITS.with_borrow(|hits| {
                let targets: Vec<_> = hits.iter().filter(|(_, h)| !matches!(h, Hit::Close)).collect();
                let n = targets.len();
                if n == 0 { return; }
                let back = matches!(key, Key::Left | Key::Up) || key == Key::Tab && BACKWARD.get();
                let at = FOCUS.get().and_then(|(x, y)| targets.iter().position(|(r, _)| {
                    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
                }));
                let i = at.map_or(0, |i| (i + if back { n - 1 } else { 1 }) % n);
                let r = targets[i].0;
                FOCUS.set(Some((r.x + r.w / 2., r.y + r.h / 2.)));
                KEYS.set(true);
            });
            return Ok(Flow::Go);
        }
        if KEYS.get() && matches!(key, Key::Return | Key::KpEnter | Key::Space)
            && let Some((x, y)) = FOCUS.get()
            && let Some(hit) = HITS.with_borrow(|hits| hits.iter().find(|(r, _)| {
                x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
            }).map(|(_, h)| h.clone()))
        {
            return handle(ui, hit, hosts, path, screen, selected, set, status);
        }
    }
    match (&mut *screen, key) {
        (Screen::Sessions(s), key) => {
            if s.key(key) {
                *screen = Screen::Computers;
            }
        }
        (Screen::Computers, Key::Escape) => return Ok(Flow::Quit),
        (_, Key::Escape) => *screen = Screen::Computers,
        (Screen::Computers, Key::Up | Key::Down) => {
            status.clear();
            *selected = if key == Key::Up { selected.saturating_sub(1) } else { (*selected + 1).min(hosts.len().saturating_sub(1)) };
            let count = HITS.with_borrow(|hits| hits.iter().filter(|(_, h)| matches!(h, Hit::Select(i) if *i < hosts.len())).count());
            FIRST.set(FIRST.get().clamp((*selected + 1).saturating_sub(count.max(1)), *selected));
        }
        (Screen::Computers, Key::Return) => {
            return handle(ui, Hit::Connect, hosts, path, screen, selected, set, status);
        }
        (Screen::Rename { name: v, .. } | Screen::Address(v), Key::Backspace) => {
            v.pop();
        }
        (Screen::Rename { .. }, Key::Return | Key::KpEnter) => {
            return handle(ui, Hit::Save, hosts, path, screen, selected, set, status);
        }
        (Screen::Address(_), Key::Return | Key::KpEnter) => {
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

fn rename(set: &Settings, host: &Computer) -> Screen {
    Screen::Rename { address: host.address.clone(), name: set.nicknames.get(&host.address).cloned().unwrap_or_default() }
}

fn rates() -> [(&'static str, u32); 3] {
    [(tr!("Automatic"), 0), (tr!("60 fps"), 60), (tr!("120 fps"), 120)]
}

fn rate_index(hz: u32) -> usize {
    rates().iter().position(|r| r.1 == hz).unwrap_or(0)
}

fn page_id(screen: &Screen, empty: bool) -> u8 {
    match screen {
        Screen::Computers | Screen::Forget if empty => 0,
        Screen::Computers | Screen::Forget => 1,
        Screen::Address(_) => 2,
        Screen::Rename { .. } => 3,
        Screen::Settings => 4,
        Screen::Sessions(_) => 5,
        Screen::Unpaired { .. } => 6,
        Screen::Invite(_) => 7,
        Screen::Share => 8,
    }
}

fn sidebar(screen: &Screen, pad: bool) -> bool {
    !matches!(screen, Screen::Sessions(_)) || !(super::deck() || pad)
}

/// How much of the window a page may fill: the controller's typing wheel
/// and hints take the foot of the text pages.
fn page_room(screen: &Screen, pad: bool, h: f32) -> f32 {
    match screen {
        Screen::Address(_) | Screen::Rename { .. } if pad => h - 150.,
        _ => h,
    }
}

fn field(p: &mut Painter, c: &mut sdl3::render::WindowCanvas, r: FRect, text: &str, hint: &str, font: Font) -> Result<()> {
    p.card(c, r, 8., RAISED, LINE)?;
    let width = r.w - 24.;
    let (shown, ink) = if text.is_empty() {
        (fit(p, hint, font, width)?, HAZE)
    } else {
        let mut shown = format!("{text}|");
        while shown.len() > 1 && p.measure(&shown, font)?.0 > width { shown.remove(0); }
        (shown, MIST)
    };
    p.text(c, &shown, r.x + 12., r.y + 10., font, ink)?;
    Ok(())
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
    reader: &mut reader::Reader,
) -> Result<()> {
    let (pw, ph) = a.canvas.output_size()?;
    let (w, h) = (pw as f32 / p.k, ph as f32 / p.k);
    let c = &mut a.canvas;
    use sdl3::video::SystemTheme;
    light(!super::deck() && (std::env::args().any(|a| a == "--ui-light")
        || !super::screenshot() && matches!(sdl3::VideoSubsystem::get_system_theme(), SystemTheme::Light)));
    c.set_draw_color(themed(ABYSS));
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
    reader.begin();
    // On a handheld, sessions take the whole screen.
    // On a desktop the sidebar is there without a computer too, as on the Mac and Windows.
    // The sidebar narrows in a small window or at a large text size.
    let side = if hosts.is_empty() && !a.share.desktop || !sidebar(screen, pad.is_some()) { 0. } else { (w * 0.36).clamp(150., 240.) };
    let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs());
    let seen = |host: &Computer| set.last_connected.get(&host.address).map(|&t| now.saturating_sub(t));
    let pane_x = side;
    let pane_w = w - side;
    // Content column: at most 640 wide, centred in the pane.
    let cw = (pane_w - 64.).clamp((pane_w - 24.).min(280.), 640.);
    let cx = pane_x + (pane_w - cw) / 2.;
    // A page taller than the window scrolls (wheel, finger, or the focus
    // moving off the edge). The page is drawn shifted by the scroll; the
    // sidebar and hints are drawn after, unshifted.
    // Nothing saved and no computer found here chosen: the first page.
    let none = selected >= hosts.len();
    let id = page_id(screen, none);
    let room = page_room(screen, pad.is_some(), h);
    let (last_id, last_bottom) = PAGE.get();
    if id != last_id {
        FOCUS.set(None);
        if matches!(screen, Screen::Address(_) | Screen::Rename { .. } | Screen::Computers) { KEYS.set(false); }
        *scroll = 0.;
    }
    let scrolls = !matches!(screen, Screen::Sessions(_) | Screen::Rename { .. }) && !(none && matches!(screen, Screen::Computers | Screen::Forget));
    *scroll = if scrolls { scroll.clamp(0., (last_bottom - room).max(0.)) } else { 0. };
    let off = scroll.round();
    let first_hit = hits.len();
    let mut foot = 0.;
    let shift = (off * p.k).round() as i32;
    if shift > 0 {
        c.set_viewport(sdl3::rect::Rect::new(0, -shift, pw, ph + shift as u32));
    }
    match screen {
        Screen::Computers | Screen::Forget | Screen::Rename { .. } if none && a.share.desktop && !a.share.on() => {
            let mid = pane_x + pane_w / 2.;
            // In a narrow window the choices are below each other, in a low one without the mark.
            let narrow = pane_w < 460.;
            let (width, high) = if narrow { (pane_w - 32., 84.) } else { (((pane_w - 60.) / 2.).min(264.), 116.) };
            let all = 52. + if narrow { 2. * high + 8. } else { high } + 48.;
            let mark = if h < all + 78. { 0. } else { 62. };
            let mut y = ((h - all - mark) / 2. - h * 0.06).max(8.);
            if mark > 0. { p.mark(c, mid - 32., y, 48., State::Ready)?; }
            y += mark;
            let font = Font::Semi(if narrow { 20 } else { 26 });
            let title = fit(p, tr!("What would you like to do?"), font, pane_w - 32.)?;
            p.center_text(c, &title, mid, y, font, MIST)?;
            y += 52.;
            for (i, (title, line, hit)) in [
                (tr!("Use another computer"), tr!("See and use it from here. Laminar must be open on that computer."), Hit::PairNew),
                (tr!("Share this computer"), tr!("See and use it from your other devices."), Hit::Share),
            ].into_iter().enumerate() {
                let i = i as f32;
                let r = if narrow { FRect::new(pane_x + 16., y + i * (high + 8.), width, high) }
                    else { FRect::new(mid - width - 6. + i * (width + 12.), y, width, high) };
                p.card(c, r, 12., SURFACE, LINE)?;
                let title = fit(p, title, Font::Semi(16), width - 32.)?;
                let pad = if narrow { 10. } else { 16. };
                p.text(c, &title, r.x + 16., r.y + pad, Font::Semi(16), MIST)?;
                for (n, line) in super::hud::wrap(p, line, Font::Ui(14), width - 32., if narrow { 2 } else { 3 })?.iter().enumerate() {
                    p.text(c, line, r.x + 16., r.y + pad + if narrow { 24. } else { 30. } + n as f32 * 19., Font::Ui(14), HAZE)?;
                }
                hits.push((r, hit));
            }
            let r = FRect::new(mid - 100., y + all - 52. - 36., 200., 36.);
            button(p, c, r, tr!("Pair with your phone"), Btn::Text)?;
            hits.push((r, Hit::Invite));
        }
        Screen::Computers | Screen::Forget | Screen::Rename { .. } if none => {
            let mut top = (h - 210.) / 2. - h * 0.08;
            let mid = pane_x + pane_w / 2.;
            p.mark(c, mid - 32., top, 48., State::Ready)?;
            p.center_text(c, tr!("No computers yet"), mid, top + 68., Font::Semi(28), MIST)?;
            let how = if a.share.desktop { tr!("Open Laminar on a computer on this network, or add one by its address.") } else { tr!("Open Laminar on a computer, then add it here by its address.") };
            for (i, line) in super::hud::wrap(p, how, Font::Ui(14), pane_w - 32., 3)?.iter().enumerate() {
                if i > 0 { top += 19.; }
                p.center_text(c, line, mid, top + 110., Font::Ui(14), HAZE)?;
            }
            let r = FRect::new(mid - 100., top + 150., 200., 36.);
            button(p, c, r, tr!("Add computer"), Btn::Primary)?;
            hits.push((r, Hit::PairNew));
            let r = FRect::new(mid - 100., top + 198., 200., 36.);
            button(p, c, r, tr!("Pair with your phone"), Btn::Secondary)?;
            hits.push((r, Hit::Invite));
            if side == 0. {
                let r = FRect::new(16., h - 52., 100., 36.);
                button(p, c, r, tr!("Settings"), Btn::Text)?;
                hits.push((r, Hit::Settings));
            }
        }
        Screen::Computers if hosts.get(selected).is_some_and(|h| a.streams.discovered(h)) => {
            let host = &hosts[selected];
            let y = (h / 2. - 128.).max(24.);
            device(p, c, cx, y, 48., a.streams.state(&host.address))?;
            let title = fit(p, &host.name, Font::Semi(28), cw)?;
            p.text(c, &title, cx, y + 64., Font::Semi(28), MIST)?;
            p.text(c, tr!("Not paired"), cx, y + 106., Font::Ui(14), HAZE)?;
            let r = FRect::new(cx, y + 144., cw.min(200.), 36.);
            button(p, c, r, tr!("Pair…"), Btn::Primary)?;
            hits.push((r, Hit::Connect));
        }
        Screen::Computers | Screen::Forget | Screen::Rename { .. } => {
            let host = &hosts[selected.min(hosts.len() - 1)];
            let name = set.name(host);
            let confirm = matches!(screen, Screen::Forget);
            let total = 48. + 16. + 38. + 22. + 24. + 36. + 24. + 6. * 36. + 24. + 16.;
            let mut y = ((h - total) / 2. - h * 0.1).max(if pad.is_some() { 60. } else { 32. });
            // The computer's own icon: the mark shows once, not on every page.
            let state = a.streams.state(&host.address);
            device(p, c, cx, y, 48., state)?;
            let width = (p.measure(tr!("Rename…"), Font::Ui(14))?.0 + 24.).min(cw - 64.);
            let r = FRect::new(cx + cw - width, y + 6., width, 36.);
            button(p, c, r, tr!("Rename…"), Btn::Text)?;
            hits.push((r, Hit::Rename));
            y += 64.;
            let title = fit(p, name, Font::Semi(28), cw)?;
            p.text(c, &title, cx, y, Font::Semi(28), MIST)?;
            y += 40.;
            let status = a.streams.errors.get(&host.address).map_or(status, String::as_str);
            let word = fit(p, &state.word(seen(host)), Font::Ui(14), cw)?;
            p.text(c, &word, cx, y, Font::Ui(14), HAZE)?;
            reader::live();
            y += 42.;
            let r = FRect::new(cx, y, cw.min(200.), 36.);
            // Forgotten by the computer: offer pairing (a person's press
            // opens it); the saved pairing stays until a new one works.
            if super::hud::forgotten(status) {
                button(p, c, r, tr!("Pair again"), Btn::Primary)?;
                hits.push((r, Hit::PairAgain));
            } else {
                button(p, c, r, state.button(), Btn::Primary)?;
                hits.push((r, Hit::Connect));
            }
            if !status.is_empty() {
                let text = laminar_live::texts::said(status);
                if p.measure(&text, Font::Ui(12))?.0 <= cw - 216. {
                    p.text(c, &text, cx + 216., y + 10., Font::Ui(12), HAZE)?;
                    reader::live();
                } else {
                    for line in super::hud::wrap(p, &text, Font::Ui(12), cw, 4)? {
                        let line = fit(p, &line, Font::Ui(12), cw)?;
                        p.text(c, &line, cx, y + 42., Font::Ui(12), HAZE)?;
                        reader::live();
                        y += 18.;
                    }
                }
            } else if pad.is_none() && cw > 440. {
                let hint = fit(p, tr!("Press Ctrl twice for the menu"), Font::Ui(12), cw - 216.)?;
                p.text(c, &hint, cx + 216., y + 10., Font::Ui(12), HAZE)?;
            }
            y += 60.;
            // One grouped list, the same rows and words as every viewer, then
            // Sessions and Remove.
            let short = trim(name, 16);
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
            let why = finish_rows(&mut rows, set.system(&host.address), &host.saved, name);
            let note = if why.is_empty() { vec![] } else { super::hud::wrap(p, &why, Font::Ui(12), cw - 32., 4)? };
            let extra = note.len() as f32 * 18.;
            let list = FRect::new(cx, y, cw, rows.len() as f32 * ROW + extra);
            p.card(c, list, 12., SURFACE, LINE)?;
            for (i, (k, v, hit)) in rows.into_iter().enumerate() {
                let yy = list.y + i as f32 * ROW + if i > login { extra } else { 0. };
                if i == login {
                    for (n, line) in note.iter().enumerate() {
                        let line = fit(p, line, Font::Ui(12), cw - 32.)?;
                        p.text(c, &line, list.x + 16., yy + 34. + n as f32 * 18., Font::Ui(12), HAZE)?;
                    }
                }
                if i > 0 {
                    p.rrect(c, FRect::new(list.x + 16., yy, list.w - 32., 1.), 0., LINE)?;
                }
                let k = fit(p, &k, Font::Ui(14), list.w - 88.)?;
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
                let question = fit(p, &tr!("Remove {name}?", name = name), Font::Ui(14), cw - 32.)?;
                p.text(c, &question, list.x + 16., mid, Font::Ui(14), MIST)?;
                let yy = yy + 32.;
                let mid = mid + 32.;
                let (fw, _) = p.measure(tr!("Remove"), Font::Semi(14))?;
                let f = FRect::new(list.x + list.w - 16. - fw - 16., yy + 4., fw + 16., ROW - 8.);
                p.text(c, tr!("Remove"), f.x + 8., mid, Font::Semi(14), CORAL)?;
                hits.push((f, Hit::Forget));
                let (kw, _) = p.measure(tr!("Cancel"), Font::Ui(14))?;
                let k = FRect::new(f.x - kw - 24., yy + 4., kw + 16., ROW - 8.);
                p.text(c, tr!("Cancel"), k.x + 8., mid, Font::Ui(14), HAZE)?;
                hits.push((k, Hit::Select(selected)));
            } else {
                let label = fit(p, &tr!("Remove {name}…", name = name), Font::Ui(14), cw - 32.)?;
                p.text(c, &label, list.x + 16., mid, Font::Ui(14), CORAL)?;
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
            let mut y = ((room - 230.) / 2. - room * 0.08).max(12.);
            let title = fit(p, tr!("Add computer"), Font::Semi(28), pane_w - 32.)?;
            p.center_text(c, &title, mid, y, Font::Semi(28), MIST)?;
            y += 46.;
            if room >= 250. {
                let note = tr!("Laminar must be open on that computer.");
                for line in super::hud::wrap(p, note, Font::Ui(14), pane_w - 32., 2)? {
                    let line = fit(p, &line, Font::Ui(14), pane_w - 32.)?;
                    p.center_text(c, &line, mid, y, Font::Ui(14), HAZE)?;
                    y += 20.;
                }
                y += 20.;
            }
            let fw = (pane_w - 32.).min(360.);
            let r = FRect::new(mid - fw / 2., y, fw, 40.);
            field(p, c, r, v, tr!("my-pc.local or 192.168.1.20"), Font::Mono(14))?;
            reader::field(hits, r, tr!("Address"), v);
            y += if room < 250. { 46. } else { 60. };
            let r = FRect::new(mid - 128., y, 120., 36.);
            button(p, c, r, tr!("Cancel"), Btn::Secondary)?;
            hits.push((r, Hit::Cancel));
            let r = FRect::new(mid + 8., y, 120., 36.);
            button(p, c, r, tr!("Continue"), Btn::Primary)?;
            hits.push((r, Hit::AddressContinue));
            y += if room < 250. { 42. } else { 52. };
            let label = if pad.is_some() { format!("Y: {}", tr!("Pair with your phone")) } else { tr!("Pair with your phone").into() };
            let label = fit(p, &label, Font::Ui(14), pane_w - 32.)?;
            let (tw, _) = p.measure(&label, Font::Ui(14))?;
            p.center_text(c, &label, mid, y, Font::Ui(14), HAZE)?;
            hits.push((FRect::new(mid - tw / 2. - 8., y - 5., tw + 16., 28.), Hit::Invite));
        }
        Screen::Unpaired { address, error } => {
            let mid = pane_x + pane_w / 2.;
            let mut y = ((h - 240.) / 2. - h * 0.08).max(32.);
            let title = fit(p, &tr!("Pair with {name}", name = a.streams.called(address).map_or_else(|| short(address), str::to_owned)), Font::Semi(28), pane_w - 32.)?;
            p.center_text(c, &title, mid, y, Font::Semi(28), MIST)?;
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
        Screen::Share | Screen::Settings => {
            // The same rows and words as the Mac viewer's Settings; each
            // computer's own choices are on its page.
            let mut y = 32.;
            if side == 0. {
                let r = FRect::new(16., 12., 80., 32.);
                button(p, c, r, &format!("‹ {}", tr!("Back")), Btn::Text)?;
                hits.push((r, Hit::Cancel));
                y += 24.;
            }
            if pad.is_some() { y = 64.; }
            if matches!(screen, Screen::Share) {
                let before = hits.len();
                foot = sharing_page(p, c, &a.share, cx, y, cw, hits)?;
                if a.share.restarting.is_some() { hits.truncate(before); }
            } else {
                let title = fit(p, tr!("Settings"), Font::Semi(28), cw)?;
                p.text(c, &title, cx, y, Font::Semi(28), MIST)?;
                y += 56.;
                let about = tr!("Laminar {version} (build {build})", version = concat!(env!("CARGO_PKG_VERSION_MAJOR"), ".", env!("CARGO_PKG_VERSION_MINOR")), build = laminar_live::build());
                let rate = rates()[rate_index(set.game_hz)].0;
                let mut rows = vec![
                    (tr!("Frame rate"), None, Setting::Text(rate, Some(Hit::FrameRate))),
                    (tr!("Keep session logs"), None, Setting::Switch(!set.no_logs, Some(Hit::Logs))),
                    (tr!("About"), None, Setting::Text(&about, None)),
                ];
                let available;
                if let Some(version) = &a.share.update {
                    available = tr!("Laminar {version} is available", version = version);
                    let open = Hit::Open("https://github.com/anantn/laminar/releases/latest".into());
                    rows.push((&available, None, Setting::Button(tr!("Update"), Some(open))));
                }
                y = group(p, c, cx, y, cw, rows, hits)?;
                if set.no_logs {
                    let line = fit(p, tr!("No logs will be kept for new sessions."), Font::Ui(12), cw)?;
                    p.text(c, &line, cx, y + 10., Font::Ui(12), HAZE)?;
                }
            }
        }
    }
    if shift > 0 {
        c.set_viewport(None);
        reader::scroll(0., off);
    }
    // The page's foot: its lowest control and the note under it.
    let bottom = hits[first_hit..].iter().map(|(r, _)| r.y + r.h).fold(foot, f32::max) + 40.;
    PAGE.set((id, bottom));
    for hit in &mut hits[first_hit..] {
        hit.0.y -= off;
    }
    if off > 0. {
        // Rows scrolled up pass under a strip of page colour at the top.
        p.rrect(c, FRect::new(pane_x, 0., pane_w, 8.), 0., ABYSS)?;
    }
    // Sidebar last, so a scrolled page never draws over it.
    if side > 0. {
        p.rrect(c, FRect::new(0., 0., side, h), 0., SURFACE)?;
        p.rrect(c, FRect::new(side - 1., 0., 1., h), 0., LINE)?;
        let title = fit(p, tr!("Computers"), Font::Semi(20), side - 32.)?;
        p.text(c, &title, 20., 24., Font::Semi(20), MIST)?;
        // Without a saved computer, this leads back to the first page.
        if a.streams.first(hosts) == hosts.len() { hits.push((FRect::new(8., 16., side - 16., 40.), Hit::Select(hosts.len()))); }
        // Leave the footer clear in a short desktop window.
        let footer = if a.share.desktop { 104. } else if super::deck() { 88. } else { 48. };
        let compact = 112. + footer + hosts.len() as f32 * 56. > h;
        let stride = if compact { 40. } else { 56. };
        let mut y = if compact { 48. } else { 68. };
        let count = ((h - y - footer - 44.) / stride).max(1.) as usize;
        let first = FIRST.get().min(hosts.len().saturating_sub(count));
        FIRST.set(first);
        for (i, host) in hosts.iter().enumerate().skip(first).take(count) {
            let r = FRect::new(8., y, side - 16., stride - 4.);
            if i == selected && EXTRA.get() == 0 && matches!(screen, Screen::Computers | Screen::Forget | Screen::Rename { .. } | Screen::Sessions(_)) {
                p.rrect(c, r, 8., RAISED)?;
            }
            let state = a.streams.state(&host.address);
            device(p, c, 16., y + r.h / 2. - 12., 24., state)?;
            let found = a.streams.discovered(host);
            let title = fit(p, if found { &host.name } else { set.name(host) }, Font::Semi(14), side - 68.)?;
            p.text(c, &title, 56., y + if compact { 1. } else { 8. }, Font::Semi(14), MIST)?;
            let word = if found { tr!("Not paired").into() } else { state.word(seen(host)) };
            let word = fit(p, &word, Font::Ui(12), side - 68.)?;
            p.text(c, &word, 56., y + if compact { 19. } else { 28. }, Font::Ui(12), HAZE)?;
            hits.push((r, Hit::Select(i)));
            y += stride;
        }
        let r = FRect::new(8., y + 4., side - 16., 36.);
        if matches!(screen, Screen::Address(_)) || EXTRA.get() == 1 {
            p.rrect(c, r, 8., RAISED)?;
        }
        // In the computers' columns: the mark where their icons are, the words where their names are.
        let mid = y + 4. + 18.;
        p.rrect(c, FRect::new(22., mid - 1., 12., 2.), 1., FLOW)?;
        p.rrect(c, FRect::new(27., mid - 6., 2., 12.), 1., FLOW)?;
        let add = fit(p, tr!("Add computer"), Font::Ui(14), side - 68.)?;
        p.text(c, &add, 56., y + 13., Font::Ui(14), MIST)?;
        hits.push((r, Hit::PairNew));
        let deck = super::deck();
        let y = if deck { h - 88. } else { h - 48. };
        if a.share.desktop {
            let r = FRect::new(8., y - 56., side - 16., 52.);
            if matches!(screen, Screen::Share) { p.rrect(c, r, 8., RAISED)?; }
            p.icon(c, "display", 28., r.y + 26., 24., if a.share.on() { FLOW } else { HAZE })?;
            let title = fit(p, tr!("This computer"), Font::Semi(14), side - 68.)?;
            let state = fit(p, &a.share.summary(), Font::Ui(12), side - 68.)?;
            p.text(c, &title, 56., r.y + 8., Font::Semi(14), MIST)?;
            p.text(c, &state, 56., r.y + 28., Font::Ui(12), if a.share.status.is_some() { FLOW } else { HAZE })?;
            reader::live();
            hits.push((r, Hit::Share));
        }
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
        let settings = fit(p, tr!("Settings"), Font::Ui(14), side - 68.)?;
        p.text(c, &settings, 56., y + 9., Font::Ui(14), HAZE)?;
        hits.push((r, Hit::Settings));
        if deck {
            let r = FRect::new(8., h - 48., side - 16., 36.);
            if EXTRA.get() == 3 {
                p.rrect(c, r, 8., RAISED)?;
            }
            let quit = fit(p, tr!("Quit Laminar"), Font::Ui(14), side - 32.)?;
            p.text(c, &quit, 20., h - 39., Font::Ui(14), HAZE)?;
            hits.push((r, Hit::Quit));
        }
    }
    if let Screen::Rename { address, name } = screen {
        hits.clear();
        reader::clear();
        p.rrect(c, FRect::new(0., 0., w, h), 0., sdl3::pixels::Color::RGBA(3, 8, 20, 170))?;
        let width = (w - 48.).min(460.);
        let r = FRect::new((w - width) / 2., ((room - 182.) / 2.).max(0.), width, 182.);
        p.card(c, r, 16., SURFACE, LINE)?;
        let title = fit(p, tr!("Rename computer"), Font::Semi(20), width - 40.)?;
        p.text(c, &title, r.x + 20., r.y + 14., Font::Semi(20), MIST)?;
        let label = fit(p, tr!("Name"), Font::Ui(14), width - 40.)?;
        p.text(c, &label, r.x + 20., r.y + 48., Font::Ui(14), HAZE)?;
        let hint = hosts.iter().find(|h| h.address == *address).map_or(address.as_str(), own_name);
        let input = FRect::new(r.x + 20., r.y + 70., width - 40., 40.);
        field(p, c, input, name, hint, Font::Ui(14))?;
        reader::field(hits, input, tr!("Name"), name);
        for (x, label, kind, hit) in [(20., tr!("Save"), Btn::Primary, Hit::Save), (width / 2. + 6., tr!("Cancel"), Btn::Secondary, Hit::Cancel)] {
            let b = FRect::new(r.x + x, r.y + 126., width / 2. - 26., 36.);
            button(p, c, b, label, kind)?;
            hits.push((b, hit));
        }
    }
    // Controller: the typing wheel on text screens, and what each button does.
    if let Some(wheel) = pad {
        let base = h - 44.;
        // The hints sit on the page colour so scrolled rows pass under them.
        if matches!(screen, Screen::Sessions(_)) {
            p.rrect(c, FRect::new(pane_x, base - 14., pane_w, h - base + 14.), 0., ABYSS)?;
        }
        if let Some(chars) = wheel_for(screen) {
            let rename = matches!(screen, Screen::Rename { .. });
            let left = if rename { 0. } else { pane_x };
            let width = w - left;
            if !rename {
                p.rrect(c, FRect::new(left, base - 102., width, 146.), 0., ABYSS)?;
            }
            let n = chars.len();
            let (cell, mid) = (((width - 16.) / 20.).min(26.), left + width / 2.);
            let x0 = mid - cell * n.min(20) as f32 / 2.;
            // Two rows of at most 20; the selected character is raised.
            for (i, &ch) in chars.iter().enumerate() {
                let r = FRect::new(x0 + (i % 20) as f32 * cell, base - 96. + (i / 20) as f32 * 32., cell - 4., 28.);
                if i == wheel % n {
                    p.rrect(c, r, 6., FLOW)?;
                }
                let ink = if i == wheel % n { ABYSS } else { MIST };
                if ch == b' ' {
                    p.rrect(c, FRect::new(r.x + 4., r.y + 19., r.w - 8., 2.), 1., ink)?;
                } else {
                    p.center_text(c, &(ch as char).to_string(), r.x + r.w / 2., r.y + 5., Font::Mono(15), ink)?;
                }
            }
            let menu = "Menu"; // English
            let enter = if rename { tr!("Save") } else { tr!("Continue") };
            let mut x = left + 12.;
            for (b, l) in [("A", tr!("Type")), ("X", tr!("Delete")), (menu, enter), ("B", tr!("Back"))] {
                let label = fit(p, l, Font::Ui(13), (width - 48.) / 4. - 48.)?;
                x = hint(p, c, x, base, b, &label)?;
            }
        } else if let Screen::Sessions(sess) = screen {
            let mut x = pane_x + 24.;
            for (b, l) in sess.hints() {
                x = hint(p, c, x, base, b, l)?;
            }
        }
    }
    // A picker sits over everything; only its rows answer.
    PICKER.with_borrow_mut(|picker| -> Result<()> {
        let Some(pk) = picker else { return Ok(()) };
        hits.clear();
        reader::clear();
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
        let title = fit(p, &pk.title, Font::Semi(20), pw - 40.)?;
        p.text(c, &title, r.x + 20., r.y + 18., Font::Semi(20), MIST)?;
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
                        let label = fit(p, label, Font::Ui(14), pw - 64.)?;
                        p.text(c, &label, r.x + 20., yy + (ROW - 18.) / 2., Font::Ui(14), MIST)?;
                        if i == pk.current {
                            p.circle(c, r.x + r.w - 30., yy + ROW / 2., 4., FLOW)?;
                        }
                    }
                    // A controller reaches rows out of view too: the focus
                    // then scrolls the list to them.
                    if shown || pad.is_some() {
                        let target = FRect::new(r.x + 6., yy + 2., r.w - 12., ROW - 4.);
                        if !shown { reader::text(target, label, Font::Ui(14)); }
                        hits.push((target, hit.clone()));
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
    let mut focused = None;
    // The controller's focus: a clear frame on one control, never lost.
    if (KEYS.get() || pad.is_some() && wheel_for(screen).is_none()) && !matches!(screen, Screen::Sessions(_)) {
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
            focused = Some(i);
            let mut r = hits[i].0;
            // Keep the focus on screen: scroll the page to it.
            let top = if pad.is_some() && matches!(screen, Screen::Share | Screen::Computers | Screen::Forget) && r.y + off >= 64. { 64. } else { 12. };
            let d = if r.x < side {
                0.
            } else if r.h > room - top - 12. {
                r.y + (r.h - room + top - 12.) / 2.
            } else if r.y < top {
                r.y - top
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
                reader::scroll(side, d);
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
    }
    if pad.is_some() && !matches!(screen, Screen::Address(_) | Screen::Rename { .. } | Screen::Sessions(_)) && PICKER.with_borrow(|pk| pk.is_none()) {
        // What A and B do, small, in the corner, over the page colour.
        if off > 0. {
            p.rrect(c, FRect::new(side, 0., w - side, 56.), 0., ABYSS)?;
        }
        let room = (pane_w - 16.) / 2. - 48.;
        let choose = fit(p, tr!("Choose"), Font::Ui(13), room)?;
        let back = fit(p, tr!("Back"), Font::Ui(13), room)?;
        let width = 96. + p.measure(&choose, Font::Ui(13))?.0 + p.measure(&back, Font::Ui(13))?.0;
        let x = hint(p, c, w - width.max(190.), 20., "A", &choose)?;
        hint(p, c, x, 20., "B", &back)?;
    }
    reader.finish(hits, focused, FRect::new(0., 0., w, h), p.k);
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

enum Setting<'a> {
    Text(&'a str, Option<Hit>),
    Head(bool, Option<Hit>),
    Switch(bool, Option<Hit>),
    Button(&'a str, Option<Hit>),
    Device(&'a laminar_live::share::Device),
    Dictation { on: bool, remove: bool, licence: bool },
}

fn group(
    p: &mut Painter, c: &mut sdl3::render::WindowCanvas, x: f32, y: f32, w: f32,
    rows: Vec<(&str, Option<String>, Setting)>, hits: &mut Vec<(FRect, Hit)>,
) -> Result<f32> {
    use Setting::*;
    let right = x + w - 16.;
    let mut layout = vec![];
    let mut yy = y;
    for (title, note, setting) in rows {
        let head = matches!(setting, Head(..));
        let (font, step) = if head { (Font::Semi(20), 28.) } else { (Font::Ui(14), 20.) };
        let left = x + if matches!(setting, Device(d) if d.live) { 30. } else { 16. };
        let width = match setting {
            Text(value, ref hit) => (p.measure(value, font)?.0 + if hit.is_some() { 24. } else { 0. }).min((w - 48. - p.measure(title, font)?.0).max(w * 0.48)),
            Button(label, _) => (p.measure(label, Font::Semi(14))?.0 + 24.).min(w * 0.45),
            Device(_) => p.measure(tr!("Remove"), font)?.0.min(w * 0.4),
            Dictation { remove: true, .. } => 40. + (p.measure(tr!("Remove"), font)?.0 + 16.).min(w * 0.3),
            _ => 40.,
        };
        let room = right - width - 16. - left;
        let titles = if matches!(setting, Device(_) | Text(..)) { vec![title.to_owned()] }
            else { super::hud::wrap(p, title, font, room, usize::MAX)? };
        let notes = if let Some(note) = note { super::hud::wrap(p, &note, Font::Ui(13), room, usize::MAX)? } else { vec![] };
        let text = titles.len() as f32 * step + notes.len() as f32 * 18.;
        let h = (text + if head { 24. } else { 16. }).max(ROW);
        layout.push((setting, FRect::new(left, yy, room, h), titles, notes, font, step));
        yy += h;
    }
    p.card(c, FRect::new(x, y, w, yy - y), 12., SURFACE, LINE)?;
    for (setting, r, titles, notes, font, step) in layout {
        if r.y > y { p.rrect(c, FRect::new(x + 16., r.y, w - 32., 1.), 0., LINE)?; }
        let mid = r.y + r.h / 2.;
        let mut top = mid - (titles.len() as f32 * step + notes.len() as f32 * 18.) / 2.;
        if matches!(setting, Device(d) if d.live) { p.circle(c, x + 20., top + 10., 4., FLOW)?; }
        for line in titles {
            let line = fit(p, &line, font, r.w)?;
            p.text(c, &line, r.x, top, font, MIST)?;
            top += step;
        }
        let licence = matches!(setting, Dictation { licence: true, .. });
        if licence {
            hits.push((FRect::new(r.x - 4., top, r.w + 8., r.y + r.h - top - 2.), Hit::Open(super::share::LICENCE.into())));
        }
        for line in notes {
            let line = fit(p, &line, Font::Ui(13), r.w)?;
            p.text(c, &line, r.x, top, Font::Ui(13), if licence { FLOW } else { HAZE })?;
            if matches!(setting, Head(..)) { reader::live(); }
            top += 18.;
        }
        let width = right - r.x - r.w - 16.;
        let mut target = FRect::new(x + 2., r.y + 2., w - 4., r.h - 4.);
        let hit = match setting {
            Head(on, hit) | Switch(on, hit) => {
                switch(p, c, right - 40., mid - 12., on)?;
                hit
            }
            Dictation { on, remove, .. } => {
                if remove {
                    let b = FRect::new(right - width - 8., mid - 20., width - 40., 40.);
                    let label = fit(p, tr!("Remove"), font, b.w - 8.)?;
                    p.text(c, &label, b.x, mid - 9., font, CORAL)?;
                    hits.push((b, Hit::Host(Command::Dictation { action: 3 })));
                }
                switch(p, c, right - 40., mid - 12., on)?;
                target = FRect::new(right - 48., mid - 20., 60., 40.);
                Some(Hit::Host(Command::Dictation { action: if on { 2 } else { 1 } }))
            }
            Text(value, hit) => {
                let icon = if hit.is_some() { 24. } else { 0. };
                let text = fit(p, value, font, width - icon)?;
                let tw = p.measure(&text, font)?.0;
                p.text(c, &text, right - icon - tw, mid - 9., font, HAZE)?;
                if matches!(hit, Some(Hit::Pick(_) | Hit::FrameRate)) { p.text(c, "›", right - 10., mid - 10., Font::Semi(16), HAZE)?; }
                else if hit.is_some() { p.icon(c, "sc.copy", right - 8., mid, 16., HAZE)?; }
                hit
            }
            Button(label, hit) => {
                let b = FRect::new(right - width, mid - 15., width, 30.);
                button(p, c, b, label, Btn::Secondary)?;
                if matches!(hit, Some(Hit::Host(Command::Disconnect))) { target = FRect::new(b.x - 4., mid - 20., width + 8., 40.); }
                if hit.is_none() { p.rrect(c, b, 8., alpha(SURFACE, 0.55))?; }
                hit
            }
            Device(d) => {
                let label = fit(p, tr!("Remove"), font, width)?;
                let tw = p.measure(&label, font)?.0;
                p.text(c, &label, right - tw, mid - 9., font, CORAL)?;
                Some(Hit::Remove(d.id.clone()))
            }
        };
        if let Some(hit) = hit {
            if target.x > x + 2. { reader::row(hits.len(), FRect::new(x, r.y, w, r.h)); }
            hits.push((target, hit));
        }
    }
    Ok(yy)
}

fn heading(p: &mut Painter, c: &mut sdl3::render::WindowCanvas, title: &str, x: f32, y: f32, w: f32) -> Result<f32> {
    let title = fit(p, title, Font::Semi(16), w)?;
    p.text(c, &title, x, y + 8., Font::Semi(16), MIST)?;
    Ok(y + 40.)
}

fn network(lan: bool) -> &'static str {
    if lan { tr!("Tailscale and local networks") } else { tr!("Tailscale only") }
}

fn networks(lan: bool, tailscale: bool) -> (&'static str, Option<String>, Setting<'static>) {
    let choice = if tailscale || !lan { Setting::Text(network(lan), Some(Hit::Pick(4))) }
        else { Setting::Text(tr!("Local networks"), None) };
    (tr!("Share on"), Some(tr!("Only paired devices can connect.").into()), choice)
}

fn watch_only(busy: bool) -> (&'static str, Option<String>, Setting<'static>) {
    let note = tr!("Press Allow control, then turn on “Allow Remote Interaction”.");
    let ask = Setting::Button(tr!("Allow control"), (!busy).then_some(Hit::Change(Change::Ask)));
    (tr!("Devices can only watch"), Some(note.into()), ask)
}

fn sharing_page<'a>(
    p: &mut Painter, c: &mut sdl3::render::WindowCanvas, share: &'a super::share::Share,
    x: f32, mut y: f32, w: f32, hits: &mut Vec<(FRect, Hit)>,
) -> Result<f32> {
    use Setting::*;
    use super::hud::wrap;
    let mid = x + w / 2.;
    if !share.full {
        let title = fit(p, tr!("This computer"), Font::Semi(28), w)?;
        p.text(c, &title, x, y, Font::Semi(28), MIST)?;
        y += 56.;
        for (text, font, ink) in [
            (tr!("This version of Laminar can’t share this computer"), Font::Semi(17), MIST),
            (tr!("Install the full package to use it from your other devices."), Font::Ui(14), HAZE),
        ] {
            for line in wrap(p, text, font, w, usize::MAX)? {
                let line = fit(p, &line, font, w)?;
                p.text(c, &line, x, y, font, ink)?;
                y += 24.;
            }
            y += 8.;
        }
        let r = FRect::new(x, y + 8., 180., 36.);
        button(p, c, r, tr!("Get the package"), Btn::Primary)?;
        hits.push((r, Hit::Open("https://laminardesktop.org".into())));
        return Ok(r.y + r.h);
    }
    let toggle = (!share.busy()).then(|| Hit::Sharing(!share.on()));
    y = group(p, c, x, y, w, vec![(tr!("Share this computer"), Some(share.line()), Head(share.on(), toggle))], hits)? + 14.;
    use super::share::Quiet;
    let note = match &share.quiet {
        _ if !share.error.is_empty() => share.error,
        _ if !share.on() => "",
        Quiet::Asking => tr!("Your desktop is asking for permission to share the screen. Allow it in the prompt."),
        Quiet::Refused => tr!("Sharing the screen was declined. To be asked again, turn sharing off and on."),
        Quiet::Failed(why) => why,
        Quiet::Starting if share.status.as_ref().is_some_and(super::share::first) =>
            tr!("Open Laminar on another device, choose this computer, and type its 4-digit code here."),
        Quiet::Starting | Quiet::Tailscale => "",
    };
    if !note.is_empty() {
        for line in wrap(p, note, Font::Ui(14), w, usize::MAX)? {
            let line = fit(p, &line, Font::Ui(14), w)?;
            p.text(c, &line, x, y, Font::Ui(14), if share.error.is_empty() { HAZE } else { CORAL })?;
            reader::live();
            y += 20.;
        }
        y += 10.;
    }
    let Some(st) = share.status.as_ref().or_else(|| share.restarting.as_ref().map(|(_, st)| st)) else {
        if share.tailscale_wait() {
            y = group(p, c, x, y, w, vec![networks(false, false)], hits)?;
        } else if !share.on() && share.choices.is_some_and(|c| c.login == Some(true)) {
            let hit = (!share.busy()).then_some(Hit::Change(Change::Login(false)));
            let row = (tr!("Sign in remotely"), Some(tr!("Still on while sharing is off.").into()), Switch(share.login() == Some(true), hit));
            y = group(p, c, x, y, w, vec![row], hits)?;
        }
        return Ok(y);
    };
    if st.watch_only {
        y = group(p, c, x, y, w, vec![watch_only(share.busy())], hits)? + 14.;
    }
    let newer = super::share::settles(st);
    if let Some(viewer) = &st.viewer {
        let title = if st.controlling { tr!("{viewer} is in control", viewer = viewer) }
            else { tr!("{viewer} is watching", viewer = viewer) };
        let disconnect = Button(tr!("Disconnect"), Some(Hit::Host(Command::Disconnect)));
        y = group(p, c, x, y, w, vec![(&title, None, disconnect)], hits)? + 14.;
    }
    if !st.news.is_empty() {
        let mut lines = vec![];
        for n in &st.news {
            let text = tr!("{by} paired {name} with this computer.", by = n.by, name = n.name);
            lines.extend(wrap(p, &text, Font::Ui(14), w - 32., usize::MAX)?);
        }
        let note = tr!("If you didn’t allow this, remove the device under Paired devices.");
        let notes = wrap(p, note, Font::Ui(13), w - 32., usize::MAX)?;
        let h = 76. + lines.len() as f32 * 20. + notes.len() as f32 * 18.;
        p.card(c, FRect::new(x, y, w, h), 12., SURFACE, LINE)?;
        y += 12.;
        for (lines, font, ink, step) in [(lines, Font::Ui(14), MIST, 20.), (notes, Font::Ui(13), HAZE, 18.)] {
            for line in lines {
                let line = fit(p, &line, font, w - 32.)?;
                p.center_text(c, &line, mid, y, font, ink)?;
                y += step;
            }
            y += 6.;
        }
        let ok = FRect::new(mid - 48., y, 96., 36.);
        button(p, c, ok, tr!("OK"), Btn::Secondary)?;
        hits.push((ok, Hit::Host(Command::Seen)));
        y += 66.;
    }
    if st.tried_unsaved {
        let text = tr!("The code matched, but this computer couldn’t save the pairing. Start again on that device.");
        let lines = wrap(p, text, Font::Ui(14), w - 32., usize::MAX)?;
        let h = 24. + lines.len() as f32 * 20.;
        p.card(c, FRect::new(x, y, w, h), 12., SURFACE, LINE)?;
        for (i, line) in lines.iter().enumerate() {
            p.center_text(c, line, mid, y + 12. + i as f32 * 20., Font::Ui(14), CORAL)?;
        }
        reader::live();
        y += h + 14.;
    }
    let fingers = FINGER.get() || super::deck();
    for request in st.requests.iter().filter(|_| !newer || st.allow_pairing) {
        let id = request.id;
        let code = share.code.as_ref().filter(|c| c.0 == id).map(|c| c.1.as_str());
        let title = tr!("{device} wants to use this computer", device = laminar_live::texts::said(&request.name));
        let note = if request.again { tr!("That code didn’t match. Type the new code shown on that device.") }
            else { tr!("Type the 4-digit code on its screen.") };
        let lines = super::hud::wrap(p, note, Font::Ui(14), w - 32., 3)?;
        let field = FRect::new(mid - 66., y + 48. + lines.len() as f32 * 19., 132., 40.);
        let keys = if code.is_none() || !fingers { 0. } else if w < 450. { 88. } else { 44. };
        let controls = field.y + 52. + keys;
        p.card(c, FRect::new(x, y, w, controls - y + 80.), 12., SURFACE, LINE)?;
        let title = fit(p, &title, Font::Semi(16), w - 24.)?;
        p.center_text(c, &title, mid, y + 12., Font::Semi(16), MIST)?;
        reader::live();
        for (i, line) in lines.iter().enumerate() {
            p.center_text(c, line, mid, y + 36. + i as f32 * 19., Font::Ui(14), HAZE)?;
        }
        p.card(c, field, 8., RAISED, if code.is_some() { FLOW } else { LINE })?;
        let digits = code.map_or_else(|| "0000".into(), |s| format!("{s}|"));
        p.center_text(c, &digits, mid, field.y + 5., Font::Mono(24), if code.is_some() { MIST } else { HAZE })?;
        hits.push((field, Hit::Code(id)));
        if code.is_some() && fingers {
            let cols = if w < 450. { 6 } else { 11 };
            let cell = ((w - 16.) / cols as f32).min(46.);
            for (i, d) in "1234567890⌫".chars().enumerate() {
                let x = mid + ((i % cols) as f32 - cols as f32 / 2.) * cell;
                let r = FRect::new(x + 2., field.y + 50. + (i / cols) as f32 * 44., cell - 4., 36.);
                button(p, c, r, &d.to_string(), Btn::Secondary)?;
                hits.push((r, Hit::Digit(d)));
            }
        }
        let no = FRect::new(mid - 120., controls, 112., 36.);
        button(p, c, no, tr!("Decline"), Btn::Secondary)?;
        hits.push((no, Hit::Host(Command::Decline { id })));
        let yes = FRect::new(mid + 8., controls, 112., 36.);
        let wait = u64::from(st.request_wait).saturating_sub(share.received.elapsed().as_secs());
        let label = if wait > 0 { tr!("Wait {seconds} s", seconds = wait) } else { tr!("Pair").into() };
        let ready = st.request_wait == 0 && code.is_some_and(|s| s.len() == 4);
        button(p, c, yes, &label, if ready { Btn::Primary } else { Btn::Text })?;
        if ready { hits.push((yes, Hit::Pair(id))); }
        let via = if request.via == "tailscale" { tr!("Tailscale") } else { tr!("Local network") };
        p.center_text(c, &format!("{} · {via}", request.address), mid, controls + 48., Font::Ui(12), HAZE)?;
        y = controls + 94.;
    }
    let copy = |address: &'a String| {
        let copied = share.copied.as_ref().is_some_and(|(s, t)| s == address && t.elapsed().as_secs() < 2);
        Text(if copied { tr!("Copied") } else { address }, Some(Hit::Copy(address.clone())))
    };
    let mut rows = vec![];
    for a in &st.addresses {
        for address in [&a.name, &a.address].into_iter().filter(|s| !s.is_empty()) {
            let title = if a.via == "tailscale" { tr!("Over Tailscale") } else { tr!("Address") };
            rows.push((title, None, copy(address)));
        }
    }
    if let Some(c) = share.choices {
        rows.push(networks(c.lan, st.addresses.iter().any(|a| a.via == "tailscale")));
    }
    if newer {
        rows.push((tr!("Let new devices pair"), None, Switch(st.allow_pairing, Some(Hit::Host(Command::AllowPairing { on: !st.allow_pairing })))));
    }
    if let Some(c) = share.choices {
        let page = st.page.as_ref().filter(|p| p.on);
        let on = c.browser || page.is_some();
        let note = page.and_then(super::share::browser_note);
        let change = (!share.busy()).then_some(Hit::Change(Change::Browser(!on)));
        rows.push((tr!("Use from a browser"), note, Switch(on, change)));
        if let Some(page) = page {
            if !page.url.is_empty() {
                rows.push((tr!("Web address"), None, copy(&page.url)));
            } else if super::share::browser_link(page) {
                rows.push(("", None, Button(tr!("Open Tailscale settings"), Some(Hit::Open(page.link.clone())))));
            }
        }
    }
    if !rows.is_empty() { y = group(p, c, x, y, w, rows, hits)? + 14.; }
    let modern = !st.dictation.state.is_empty();
    if modern {
        y = heading(p, c, tr!("This computer"), x, y, w)?;
        let d = &st.dictation;
        let on = matches!(d.state.as_str(), "downloading" | "ready");
        let licence = d.state == "off" && (d.total == 0 || d.have < d.total);
        let mut note = super::share::dictation_note(d);
        if licence { note = note.replace(['[', ']'], ""); }
        let mut rows = vec![
            (tr!("Share sound"), None, Switch(st.audio, Some(Hit::Host(Command::Audio { on: !st.audio })))),
            (tr!("Dictation from other devices"), Some(note), Dictation { on, remove: !on && d.have > 0, licence }),
        ];
        if st.no_audio { rows.remove(0); }
        if let Some(on) = share.login() && st.login_possible == Some(true) {
            let hit = (!share.busy()).then_some(Hit::Change(Change::Login(!on)));
            rows.insert(0, (tr!("Sign in remotely"), Some(tr!("Sign in from paired devices when no one is signed in.").into()), Switch(on, hit)));
        }
        y = group(p, c, x, y, w, rows, hits)? + 14.;
    }
    if st.devices.is_empty() { return Ok(y); }
    y = heading(p, c, tr!("Paired devices"), x, y, w)?;
    let devices = st.devices.iter().map(|d| {
        (d.name.as_str(), modern.then(|| share.seen(d)), Device(d))
    }).collect();
    group(p, c, x, y, w, devices, hits)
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
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, n, when)) = names.iter().find(|(a, ..)| a == address) {
        if when.is_none_or(|t| t.elapsed() < Duration::from_secs(3)) {
            return n.clone();
        }
    }
    let saved = super::computers_path().ok().and_then(|p| super::load(&p).ok()).unwrap_or_default();
    let name = saved.iter().find(|c| c.address == address)
        .map_or_else(|| short_name(address), |c| settings().name(c).to_owned());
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
static NAMES: std::sync::Mutex<Vec<(String, String, Option<Instant>)>> = std::sync::Mutex::new(Vec::new());

pub fn renamed(address: &str) {
    use std::io::Write;
    for (_, child) in &mut FURTHER.lock().unwrap().1 {
        if let Some(pipe) = &mut child.stdin { let _ = pipe.write_all(b"rename\n"); }
    }
    NAMES.lock().unwrap_or_else(|e| e.into_inner()).retain(|(a, ..)| a != address);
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
    if p.measure("…", f)?.0 > max { return Ok(String::new()); }
    let (mut low, mut high) = (1, s.chars().count());
    while low + 1 < high {
        let mid = (low + high) / 2;
        if p.measure(&trim(s, mid), f)?.0 <= max { low = mid; } else { high = mid; }
    }
    Ok(if low == 1 { "…".into() } else { trim(s, low) })
}

fn trim(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.into() } else { s.chars().take(n - 1).chain(['…']).collect() }
}

#[test]
fn allow_control_is_disabled_while_busy() {
    let (title, _, button) = watch_only(false);
    assert_eq!(title, "Devices can only watch"); // English
    assert!(matches!(button, Setting::Button("Allow control", Some(Hit::Change(Change::Ask))))); // English
    assert!(matches!(watch_only(true).2, Setting::Button(_, None)));
}

#[test]
fn share_on_keeps_a_way_out_while_waiting() {
    use Setting::Text;
    assert!(matches!(networks(true, false).2, Text("Local networks", None))); // English
    assert!(matches!(networks(true, true).2, Text("Tailscale and local networks", Some(Hit::Pick(4))))); // English
    assert!(matches!(networks(false, false).2, Text("Tailscale only", Some(Hit::Pick(4))))); // English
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pickers_wrap_vertically_even_with_choices_off_screen() {
        let hits = [
            (FRect::new(0., 10., 100., 40.), Hit::Rate(30)),
            (FRect::new(0., 1010., 100., 40.), Hit::Rate(120)),
            (FRect::new(0., 0., 1280., 800.), Hit::Close),
        ];
        assert_eq!(pad_wrap(&hits, -1., true).unwrap().y, 1010.);
        assert_eq!(pad_wrap(&hits, 1., true).unwrap().y, 10.);
        assert!(pad_wrap(&hits, 0., true).is_none());
        assert!(pad_wrap(&hits, -1., false).is_none());
    }

    #[test]
    fn frame_rate_defaults_to_automatic_and_the_command_line_wins() {
        let mut set = Settings::default();
        assert_eq!(set.game_hz(None), None);
        for (hz, option) in [(60, 120), (120, 60)] {
            set.game_hz = hz;
            assert_eq!(rates()[rate_index(hz)].1, hz);
            assert_eq!(set.game_hz(None), Some(hz));
            assert_eq!(set.game_hz(Some(option)), Some(option));
            assert_eq!(set.game_hz(Some(0)), Some(0));
        }
    }

    #[test]
    fn a_nickname_is_local_and_empty_restores_the_current_name() {
        let mut set: Settings = serde_json::from_str("{}").unwrap();
        let mut host = Computer { address: "desk:49761".into(), ..Default::default() };
        assert_eq!(set.name(&host), host.address);
        host.name = "Desk".into();
        set.rename(&host.address, "  Alan’s desk  ");
        let mut set: Settings = serde_json::from_slice(&serde_json::to_vec(&set).unwrap()).unwrap();
        assert_eq!(set.name(&host), "Alan’s desk");
        assert_eq!(host.name, "Desk");
        host.name = "Office".into();
        set.rename(&host.address, "  ");
        assert_eq!(set.name(&host), "Office");
        assert!(set.nicknames.is_empty());
    }

    #[test]
    fn paste_keeps_one_line_and_the_fields_own_characters() {
        let mut address = Screen::Address(String::new());
        paste(" \n [::1] :49\t761é  \rignored", &mut address);
        assert!(matches!(&address, Screen::Address(a) if a == "[::1]:49761"));
        paste(&"x".repeat(100), &mut address);
        assert!(matches!(address, Screen::Address(a) if a.len() == 60));
        let mut screen = rename(&Settings::default(), &Computer::default());
        paste("  Café \t南  \r\nsecond line", &mut screen);
        type_text(" 2", &mut screen);
        assert!(matches!(&screen, Screen::Rename { name, .. } if name == "Café 南 2"));
        paste(&"南".repeat(70), &mut screen);
        assert!(matches!(screen, Screen::Rename { name, .. } if name.chars().count() == 60));
    }
}
