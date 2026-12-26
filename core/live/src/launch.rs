//! What a host can open when a person connects: Steam and the other game
//! launchers it has. It offers their names (`Hello::launchers`), and the viewer
//! sends an id back (`Hello::launch`). Only this table says what that runs.
//! It also offers the programs that are open there. One of those comes to the
//! front and fills the screen, and its window goes back when the viewer leaves.
use std::ffi::{CString, c_char};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

pub struct Launcher {
    pub id: &'static str,
    pub name: &'static str,
    /// Where it is. Windows: a registry key and value that hold its path, and
    /// the program beside that. Mac: the app. Linux: commands.
    find: &'static [&'static str],
    open: &'static [&'static str],
    /// Only for one that covers the whole screen and can be asked to go.
    close: &'static [&'static str],
}
const fn plain(id: &'static str, name: &'static str, find: &'static [&'static str]) -> Launcher {
    Launcher { id, name, find, open: &[], close: &[] }
}
const BIG: &[&str] = &["steam://open/bigpicture"];
const SMALL: &[&str] = &["steam://close/bigpicture"];
/// Its program, as a process.
const STEAM: &str = if cfg!(windows) {
    "steam.exe"
} else if cfg!(target_os = "macos") {
    "steam_osx"
} else {
    "steam"
};

#[cfg(any(windows, test))]
const XBOX: &str = "Microsoft.GamingApp_8wekyb3d8bbwe";
/// Without it the Xbox app installs it when it opens, and Windows asks for an
/// administrator on a screen that no viewer can answer.
#[cfg(any(windows, test))]
const XBOX_NEEDS: &str = "Microsoft.GamingServices_8wekyb3d8bbwe";
#[cfg(windows)]
const TABLE: &[Launcher] = &[
    Launcher { open: BIG, close: SMALL, ..plain("steam", "Steam Big Picture", &[r"steam\shell\open\command", ""]) },
    Launcher {
        open: &["--startfullscreen"],
        ..plain("playnite", "Playnite", &[r"playnite\shell\open\command", "", "Playnite.DesktopApp.exe"])
    },
    // Its console mode, unless it runs already.
    Launcher { open: &["--console"], ..plain("heroic", "Heroic", &[r"heroic\shell\open\command", ""]) },
    plain("epic", "Epic Games", &[r"com.epicgames.launcher\shell\open\command", ""]),
    plain("gog", "GOG Galaxy", &[r"goggalaxy\shell\open\command", ""]),
    plain("battlenet", "Battle.net", &[r"battlenet\shell\open\command", "", "Battle.net Launcher.exe"]),
    plain(
        "ubisoft",
        "Ubisoft Connect",
        &[
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Uplay",
            "InstallLocation",
            "UbisoftConnect.exe",
        ],
    ),
    plain("ea", "EA app", &[r"origin2\shell\open\command", ""]),
    plain("xbox", "Xbox", &[XBOX]),
];
#[cfg(target_os = "macos")]
const TABLE: &[Launcher] = &[
    Launcher { open: BIG, close: SMALL, ..plain("steam", "Steam Big Picture", &["Steam.app"]) },
    Launcher { open: &["--args", "--console"], ..plain("heroic", "Heroic", &["Heroic.app"]) },
    plain("epic", "Epic Games", &["Epic Games Launcher.app"]),
    plain("gog", "GOG Galaxy", &["GOG Galaxy.app"]),
    plain("battlenet", "Battle.net", &["Battle.net.app"]),
];
#[cfg(not(any(windows, target_os = "macos")))]
const TABLE: &[Launcher] = &[
    Launcher {
        open: BIG,
        close: SMALL,
        ..plain("steam", "Steam Big Picture", &["steam", "com.valvesoftware.Steam"])
    },
    Launcher {
        open: &["--console"],
        ..plain("heroic", "Heroic", &["heroic", "com.heroicgameslauncher.hgl"])
    },
    plain("lutris", "Lutris", &["lutris", "net.lutris.Lutris"]),
];

type Found = Vec<&'static Launcher>;
type Want = Option<&'static Launcher>;

/// What the host's own code does with other programs' windows. Called from any
/// thread, one call at a time, but `list` can come during another.
pub type ListApps = extern "C" fn(*mut c_char, usize) -> usize;
pub type ShowApp = extern "C" fn(*const c_char, u32) -> bool;
pub type AppBack = extern "C" fn();
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Apps {
    /// Writes the open programs, the one in front first, each as its path, a
    /// tab, its name and a line end. Returns the length.
    pub list: ListApps,
    /// Brings this program's front window forward and has it fill the main
    /// screen. Waits up to so many milliseconds for a window. False: it has none.
    pub show: ShowApp,
    /// The same after the screen changed its size, but only while that program
    /// is still in front.
    pub again: ShowApp,
    /// Puts the window that `show` changed back, unless someone has since.
    pub back: AppBack,
}
static APPS: OnceLock<Apps> = OnceLock::new();
type Hooks = fn() -> Option<&'static Apps>;
/// Host, once, before its first session: it can show one program (see Apps).
#[unsafe(no_mangle)]
extern "C" fn live_apps(apps: Apps) {
    let _ = APPS.set(apps);
    thread(|| {
        self::apps(|| APPS.get()); // the first time reads each program's name, so not in a hello
    });
}
/// Every program seen open since the host started. The viewer's list is from
/// its last connect, so one may have been closed since: then it is opened.
static SEEN: Mutex<Vec<&'static Launcher>> = Mutex::new(Vec::new());
/// The programs to offer: open ones first, then those seen before.
fn apps(hooks: Hooks) -> Found {
    let Some(apps) = hooks() else { return vec![] };
    let mut text = vec![0u8; 16384];
    // A viewer that asks has a thread of its own. The host's code gets one call at a time.
    static LISTING: Mutex<()> = Mutex::new(());
    let n = {
        let _one = LISTING.lock().unwrap();
        (apps.list)(text.as_mut_ptr().cast(), text.len()).min(text.len())
    };
    let text = String::from_utf8_lossy(&text[..n]);
    let mut seen = SEEN.lock().unwrap();
    let mut all = Found::new();
    for (path, name) in text.lines().filter_map(|l| l.split_once('\t')) {
        let id = app_id(path);
        let l = seen.iter().find(|l| l.id == id).copied().unwrap_or_else(|| {
            // One small entry for each program, kept as long as the host runs.
            let leak = |s: String| -> &'static str { s.leak() };
            let find: &'static [&'static str] = vec![leak(path.into())].leak();
            let l: &'static Launcher = Box::leak(Box::new(plain(leak(id), leak(name.into()), find)));
            seen.push(l);
            l
        });
        if !all.iter().any(|a| a.id == l.id) {
            all.push(l);
        }
    }
    all.extend(seen.iter().filter(|l| all.iter().all(|a| a.id != l.id)).copied().collect::<Found>());
    all
}
/// Never the path itself, which can hold a person's name.
fn app_id(path: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(path.as_bytes());
    format!("app:{:016x}", u64::from_be_bytes(hash[..8].try_into().unwrap()))
}
impl Launcher {
    fn app(&self) -> bool {
        self.id.starts_with("app:")
    }
}
fn offer(found: &Mutex<Found>, hooks: Hooks) -> Vec<(String, String)> {
    let mut all = found.lock().unwrap().clone();
    all.extend(apps(hooks));
    // Cut here too: a hello has a largest size, and a program's name none.
    accept(&all.iter().map(|l| (l.id.into(), l.name.into())).collect::<Vec<_>>())
}
/// How many a viewer takes (`accept`).
const OFFERED: usize = 16;
enum Job {
    /// Close what is open, unless it is this.
    Close(Want),
    Open(&'static Launcher),
    /// The session goes on, perhaps with a screen of another size.
    Again,
    /// Steam's Big Picture on and off, unless a viewer has it open or it isn't free when its turn comes.
    #[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
    Redraw(&'static Launcher, Box<dyn Fn() -> bool + Send>, Box<dyn Fn(bool) -> bool + Send>, Sender<bool>),
}
/// Opens one, or closes it (true). Whether it did.
type Run = dyn Fn(&'static Launcher, bool) -> bool + Send + Sync;
pub struct Launch {
    /// What this computer has, looked up on a thread of its own: a sleeping
    /// disk can take seconds.
    found: Arc<Mutex<Found>>,
    look: fn() -> Found,
    run: Arc<Run>,
    want: Want,
    again: bool,
    apps: Hooks,
    kept: Arc<Mutex<Kept>>,
}
/// What outlives a session. The Linux host makes a new `Live` for each.
#[derive(Default)]
struct Kept {
    /// To `work`, from the first launcher on.
    jobs: Option<Sender<Job>>,
    /// The host's name for the last session, 0 once its viewer left on purpose.
    session: u64,
}
static KEPT: LazyLock<Arc<Mutex<Kept>>> = LazyLock::new(Arc::default);
impl Default for Launch {
    fn default() -> Self {
        let look = || TABLE.iter().filter(|l| find(l).is_some()).collect();
        Self { found: Arc::default(), look, run: Arc::new(run), want: None, again: false, apps: || APPS.get(), kept: KEPT.clone() }
    }
}
impl Kept {
    fn worker(&mut self, run: Arc<Run>, apps: Hooks) -> &Sender<Job> {
        self.jobs.get_or_insert_with(|| {
            let (to, jobs) = channel();
            thread(move || work(jobs, &*run, apps));
            to
        })
    }
}
/// Host: has Steam draw its window at the desktop's scale, which it looks at when Big
/// Picture closes: so that opens and closes. `seen` waits until it is there (1) or gone
/// (0), and says whether that came. Returns once that is over: 1, or 0 for not now,
/// because Steam doesn't run, a game does (one of Steam's, or any for Windows, however
/// its window is), or a viewer has Big Picture open.
#[cfg(not(any(windows, target_os = "macos")))]
#[unsafe(no_mangle)]
extern "C" fn live_redraw_steam(seen: extern "C" fn(*mut std::ffi::c_void, i32) -> bool, context: *mut std::ffi::c_void) -> i32 {
    let Some(l) = TABLE.iter().find(|l| l.id == "steam") else { return 0 };
    let free = Box::new(|| running(STEAM) && !playing(l) && !running("wineserver"));
    let context = context as usize;
    let (done, over) = channel();
    let seen = Box::new(move |there| seen(context as *mut _, i32::from(there)));
    let _ = KEPT.lock().unwrap().worker(Arc::new(run), || APPS.get()).send(Job::Redraw(l, free, seen, done));
    i32::from(over.recv() == Ok(true))
}
impl Launch {
    pub fn look(&self) {
        let (found, look, hooks) = (self.found.clone(), self.look, self.apps);
        thread(move || {
            apps(hooks); // those opened since
            let now = look();
            *found.lock().unwrap() = now;
        });
    }
    pub fn offer(&self) -> Vec<(String, String)> {
        offer(&self.found, self.apps)
    }
    /// Answers a paired viewer that asks before it connects (pair::ask_offer), on a
    /// thread of its own and only a few at once, apart from the session and the
    /// checks of those who want it. `open`: this host takes input, so it opens
    /// something.
    pub fn answer(&self, tcp: std::net::TcpStream, saved: &[u8], open: bool) {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static RUNNING: AtomicUsize = AtomicUsize::new(0);
        struct One;
        impl Drop for One {
            fn drop(&mut self) {
                RUNNING.fetch_sub(1, SeqCst);
            }
        }
        let one = One;
        if RUNNING.fetch_add(1, SeqCst) >= 4 {
            return;
        }
        let (found, hooks, saved) = (self.found.clone(), self.apps, saved.to_vec());
        thread(move || {
            let _one = one;
            let _ = tcp.set_nonblocking(false);
            let _ = crate::pair::tell_offer(tcp, &saved, || {
                (if open { offer(&found, hooks) } else { vec![] }, crate::monitors::offer())
            });
        });
    }
    /// A viewer connected, and named the session it had before (0 for none).
    /// Only a person's own connect opens anything, and not in a session that
    /// goes on. After a deliberate end it doesn't, though viewers may still name
    /// it. Such a connect also closes what an earlier session opened, unless it
    /// asks for the same. What any other finds open stays this session's to close.
    pub fn asked(&mut self, person: bool, before: u64, session: u64, id: &str) {
        (self.want, self.again) = (None, false);
        let last = std::mem::replace(&mut self.kept.lock().unwrap().session, session);
        if person && (before == 0 || before != last) {
            let known = |all: &Mutex<Found>| all.lock().unwrap().iter().find(|l| l.id == id).copied();
            self.want = known(&self.found).or_else(|| known(&SEEN));
            self.tell(Job::Close(self.want));
        } else {
            self.again = true;
        }
    }
    #[cfg(test)]
    pub fn wanted(&self) -> &str {
        self.want.map_or("", |l| l.id)
    }
    /// The screen the viewer sees is up.
    pub fn start(&mut self) {
        if std::mem::take(&mut self.again) {
            self.tell(Job::Again);
        }
        let Some(l) = self.want.take() else { return };
        self.kept.lock().unwrap().worker(self.run.clone(), self.apps);
        self.tell(Job::Open(l));
    }
    /// The viewer left on purpose.
    pub fn left(&mut self) {
        (self.want, self.again) = (None, false);
        self.kept.lock().unwrap().session = 0;
        self.tell(Job::Close(None));
    }
    fn tell(&self, job: Job) {
        if let Some(jobs) = &self.kept.lock().unwrap().jobs {
            let _ = jobs.send(job);
        }
    }
}
/// Closes what is open and not wanted, then opens what is. One at a time, so
/// that a viewer who leaves early still closes what was only opening.
fn work(jobs: Receiver<Job>, run: &Run, apps: Hooks) {
    let mut opened: Want = None;
    for job in jobs {
        let want = match job {
            Job::Close(want) => want,
            Job::Open(l) => Some(l),
            Job::Redraw(l, free, seen, done) => {
                let mut drawn = opened.is_none_or(|o| o.id != l.id) && free() && run(l, false);
                if drawn {
                    drawn = seen(true);
                    // It can be late, and then miss the first. If a game has started, or it never came, it goes when the viewer does.
                    if !run(l, true) || !drawn || !seen(false) && !run(l, true) {
                        opened = opened.or(Some(l));
                    }
                }
                let _ = done.send(drawn);
                continue;
            }
            Job::Again => {
                if let (Some(l), Some(apps)) = (opened.filter(|l| l.app()), apps()) {
                    (apps.again)(path(l).as_ptr(), 0);
                }
                continue;
            }
        };
        if let Some(old) = opened
            && want.is_none_or(|l| l.id != old.id)
            && run(old, true)
        {
            opened = None;
            if want.is_some() && !old.app() {
                std::thread::sleep(std::time::Duration::from_secs(2)); // it takes a moment to go
            }
        }
        if let Job::Open(l) = job
            && run(l, false)
            && (l.app() || !l.close.is_empty())
        {
            opened = Some(l);
        }
    }
}
/// A program's own, as the host's code wants it.
fn path(app: &Launcher) -> CString {
    CString::new(app.find[0]).unwrap_or_default()
}
fn thread(f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name("laminar-launch".into()).spawn(f) {
        eprintln!("launch: {e}");
    }
}
/// Viewer: what a host offered, cut to what a menu can show.
pub fn accept(offer: &[(String, String)]) -> Vec<(String, String)> {
    let cut = |s: &str, n| s.chars().filter(|c| !c.is_control()).take(n).collect::<String>();
    offer
        .iter()
        .take(OFFERED)
        .map(|(id, name)| (cut(id, 32), cut(name, 40)))
        .filter(|(id, name)| !id.is_empty() && !name.trim().is_empty())
        .collect()
}

fn run(l: &'static Launcher, close: bool) -> bool {
    if l.app() {
        return APPS.get().is_some_and(|apps| show(l, close, apps));
    }
    let args = if close { l.close } else { l.open };
    act(l, close, || running(STEAM), || playing(l), || find(l).is_some_and(|path| start(path, args)))
}
/// A program that was open. The person asked for this very one, so a game that
/// runs is no reason to refuse.
fn show(l: &Launcher, close: bool, apps: &Apps) -> bool {
    if close {
        (apps.back)();
        eprintln!("back {}", l.id);
        return true;
    }
    // GNOME only lets the program itself bring its window forward. GTK
    // supplies the activation token and honours DBusActivatable.
    #[cfg(target_os = "linux")]
    if let Some(id) = l.find[0].strip_prefix("desktop:") {
        return start("gtk-launch".into(), &["--", id]);
    }
    let path = path(l);
    let file = PathBuf::from(l.find[0]); // gone after an update, or inside a sandbox
    let ok = (apps.show)(path.as_ptr(), 0)
        || file.exists() && start(file, &[]) && (apps.show)(path.as_ptr(), 15_000);
    eprintln!("show {}: {}", l.id, if ok { "ok" } else { "no window" });
    ok
}
/// Whether it did. Only Steam can be closed, and only while it runs: asking
/// one that someone has quit since would start it again.
fn act(
    l: &Launcher,
    close: bool,
    running: impl Fn() -> bool,
    playing: impl Fn() -> bool,
    start: impl FnOnce() -> bool,
) -> bool {
    let what = if close { "close" } else { "open" };
    if close && !running() {
        eprintln!("{what} {}: it doesn't run", l.id);
        return true;
    }
    // Never in front of a game, and never take Steam from under one. On a Mac
    // and Linux that is any game from Steam: one from elsewhere looks like any
    // other program there, and the launcher opens over it.
    if playing() {
        eprintln!("{what} {}: a game is running", l.id);
        return false;
    }
    let ok = start();
    eprintln!("{what} {}: {}", l.id, if ok { "ok" } else { "failed" });
    ok
}

#[cfg(target_os = "macos")]
fn find(l: &Launcher) -> Option<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    [PathBuf::from("/Applications"), home.join("Applications")]
        .into_iter()
        .map(|dir| dir.join(l.find[0]))
        .find(|p| p.is_dir())
}
#[cfg(target_os = "macos")]
fn start(app: PathBuf, args: &[&str]) -> bool {
    let mut open = std::process::Command::new("/usr/bin/open");
    open.arg("-a").arg(app).args(args).status().is_ok_and(|s| s.success())
}
#[cfg(target_os = "macos")]
fn running(name: &str) -> bool {
    let user = unsafe { libc::getuid() }.to_string();
    let mut look = std::process::Command::new("/usr/bin/pgrep");
    look.args(["-xqU", &user, name]).status().is_ok_and(|s| s.success())
}
/// A game from Steam. Its library there says nothing about a running one.
#[cfg(target_os = "macos")]
fn playing(_: &Launcher) -> bool {
    let mut look = std::process::Command::new("/usr/bin/pgrep");
    look.args(["-qf", "/steamapps/common/"]).status().is_ok_and(|s| s.success())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn find(l: &Launcher) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.push("/var/lib/flatpak/exports/bin".into());
    dirs.push(std::env::home_dir().unwrap_or_default().join(".local/share/flatpak/exports/bin"));
    l.find.iter().flat_map(|name| dirs.iter().map(move |d| d.join(name))).find(|p| p.is_file())
}
/// In a session of its own, and without the host's sockets and devices.
#[cfg(not(any(windows, target_os = "macos")))]
fn start(path: PathBuf, args: &[&str]) -> bool {
    command(path, args).status().is_ok_and(|s| s.success())
}
#[cfg(not(any(windows, target_os = "macos")))]
fn command(path: PathBuf, args: &[&str]) -> std::process::Command {
    use std::process::Stdio;
    let mut c = std::process::Command::new("setsid");
    c.arg("--fork").arg(path).args(args);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.env_remove("PULSE_SOURCE"); // the host's sound to send, no game's microphone
    c.env_remove("LAMINAR_WAYLAND_BESIDE");
    #[cfg(target_os = "linux")]
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut c, || {
            libc::syscall(libc::SYS_close_range, 3, libc::c_uint::MAX, libc::CLOSE_RANGE_CLOEXEC);
            Ok(())
        });
    }
    c
}
#[cfg(target_os = "linux")]
#[test]
fn programs_do_not_inherit_the_wayland_portal() {
    let cmd = command("game".into(), &[]);
    assert!(cmd.get_envs().any(|(key, value)| key == "LAMINAR_WAYLAND_BESIDE" && value.is_none()));
}
/// Whether a process has such a command line. One that has ended has none.
#[cfg(not(any(windows, target_os = "macos")))]
fn any_process(is: impl Fn(&[&[u8]]) -> bool) -> bool {
    std::fs::read_dir("/proc").into_iter().flatten().flatten().any(|p| {
        std::fs::read(p.path().join("cmdline"))
            .is_ok_and(|line| is(&line.split(|b| *b == 0).collect::<Vec<_>>()))
    })
}
/// The program, or the script of that name that starts it.
#[cfg(not(any(windows, target_os = "macos")))]
fn running(name: &str) -> bool {
    let file = |arg: Option<&&[u8]>| {
        let arg = String::from_utf8_lossy(arg.copied().unwrap_or_default()).into_owned();
        arg.rsplit('/').next().unwrap_or_default().trim_end_matches(".sh").to_owned()
    };
    any_process(|args| {
        let first = file(args.first());
        first == name || (matches!(&*first, "sh" | "bash" | "dash") && file(args.get(1)) == name)
    })
}
/// Steam starts every game as `reaper SteamLaunch AppId=N -- ...`.
#[cfg(not(any(windows, target_os = "macos")))]
fn playing(_: &Launcher) -> bool {
    any_process(|args| args.contains(&&b"SteamLaunch"[..]))
}

#[cfg(windows)]
fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.as_ref().encode_wide().chain([0]).collect()
}
#[cfg(windows)]
fn find(l: &Launcher) -> Option<PathBuf> {
    use windows_sys::Win32::Storage::Packaging::Appx::GetPackagesByPackageFamily;
    use windows_sys::Win32::System::Registry::*;
    if l.find[0] == XBOX {
        return xbox(|family| {
            let (mut count, mut size) = (0, 0);
            let (none, family) = (std::ptr::null_mut(), wide(family));
            unsafe { GetPackagesByPackageFamily(family.as_ptr(), &mut count, none, &mut size, none.cast()) };
            count > 0
        });
    }
    let (key, value) = (wide(l.find[0]), wide(l.find[1]));
    let text = [HKEY_CLASSES_ROOT, HKEY_LOCAL_MACHINE].into_iter().find_map(|root| {
        let mut buf = [0u16; 1024];
        let mut len = size_of_val(&buf) as u32;
        let (kind, to) = (std::ptr::null_mut(), buf.as_mut_ptr().cast());
        let ok = unsafe { RegGetValueW(root, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, kind, to, &mut len) };
        (ok == 0).then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
    })?;
    let path = program(&text);
    let path = match l.find.get(2) {
        Some(file) if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) => path.with_file_name(file),
        Some(file) => path.join(file),
        None => path,
    };
    // The key can outlive the program.
    (path.is_absolute() && path.is_file()).then_some(path)
}
#[cfg(any(windows, test))]
fn xbox(installed: impl Fn(&str) -> bool) -> Option<PathBuf> {
    [XBOX, XBOX_NEEDS].into_iter().all(installed).then(|| format!(r"shell:AppsFolder\{XBOX}!Microsoft.Xbox.App").into())
}
/// The program of a registered command: quoted, or up to its .exe.
#[cfg(any(windows, test))]
fn program(command: &str) -> PathBuf {
    let text = command.trim();
    match text.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or_default(),
        None => text.to_ascii_lowercase().find(".exe").map_or(text, |at| &text[..at + 4]),
    }
    .into()
}
/// As the desktop's own child, not the host's: what ends the host, its task or
/// its children would otherwise end the launcher too, and the game in it. The
/// child also gets the desktop's rights, never the host's.
#[cfg(windows)]
fn start(path: PathBuf, args: &[&str]) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, MOUSEEVENTF_MOVE, SendInput};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    // Explorer opens what has no arguments, like a click: it also knows the
    // names of store apps, and asks for the rights that some launchers need.
    let line = match args {
        [] => format!("explorer.exe \"{}\"", path.display()),
        _ => format!("\"{}\" {}", path.display(), args.join(" ")),
    };
    let mut line = wide(line);
    let dir = path.parent().filter(|d| d.is_absolute()).map(wide);
    let dir = dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr());
    let null = std::ptr::null_mut();
    unsafe {
        let mut id = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut id);
        let shell = OpenProcess(PROCESS_CREATE_PROCESS, 0, id);
        if shell.is_null() {
            return false; // nobody's desktop
        }
        // Windows lets a new window come to the front only for whoever had the
        // last input. A mouse move of nothing makes that this host, which then
        // lets anyone, until the next input: the launcher may run already.
        let mut still: INPUT = std::mem::zeroed();
        still.Anonymous.mi.dwFlags = MOUSEEVENTF_MOVE;
        SendInput(1, &still, size_of::<INPUT>() as i32);
        AllowSetForegroundWindow(ASFW_ANY);
        let mut size = 0;
        InitializeProcThreadAttributeList(null, 1, 0, &mut size);
        let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = list.as_mut_ptr().cast();
        let mut ok = InitializeProcThreadAttributeList(list, 1, 0, &mut size) != 0;
        if ok {
            let (what, from) = (PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize, (&raw const shell).cast());
            let mut info: STARTUPINFOEXW = std::mem::zeroed();
            info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            info.lpAttributeList = list;
            let mut made: PROCESS_INFORMATION = std::mem::zeroed();
            let (flags, info) = (EXTENDED_STARTUPINFO_PRESENT, (&raw const info).cast());
            let (app, own, env) = (std::ptr::null(), std::ptr::null(), std::ptr::null());
            let line = line.as_mut_ptr();
            ok = UpdateProcThreadAttribute(list, 0, what, from, size_of_val(&shell), null, std::ptr::null()) != 0
                && CreateProcessW(app, line, own, own, 0, flags, env, dir, info, &mut made) != 0;
            if ok {
                CloseHandle(made.hThread);
                CloseHandle(made.hProcess);
            }
            DeleteProcThreadAttributeList(list);
        }
        CloseHandle(shell);
        ok
    }
}
/// On this desktop, not another person's.
#[cfg(windows)]
fn running(name: &str) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let session = |id| {
        let mut session = 0;
        (unsafe { ProcessIdToSessionId(id, &mut session) } != 0).then_some(session)
    };
    let ours = session(std::process::id());
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if all == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut p: PROCESSENTRY32W = std::mem::zeroed();
        p.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let (mut more, mut found) = (Process32FirstW(all, &mut p), false);
        while more != 0 && !found {
            let file = p.szExeFile.split(|c| *c == 0).next().unwrap_or_default();
            found = String::from_utf16_lossy(file).eq_ignore_ascii_case(name) && session(p.th32ProcessID) == ours;
            more = Process32NextW(all, &mut p);
        }
        CloseHandle(all);
        found
    }
}
/// A game from Steam, or any that fills the screen. Big Picture fills it too,
/// and opening that again does no harm.
#[cfg(windows)]
fn playing(l: &Launcher) -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows_sys::Win32::UI::Shell::*;
    let (key, value) = (wide(r"Software\Valve\Steam"), wide("RunningAppID"));
    let (mut game, mut len, mut state) = (0u32, 4, 0);
    let (kind, to) = (std::ptr::null_mut(), (&raw mut game).cast());
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_DWORD, kind, to, &mut len);
        SHQueryUserNotificationState(&mut state);
    }
    game != 0 || state == QUNS_RUNNING_D3D_FULL_SCREEN || (state == QUNS_BUSY && l.close.is_empty())
}

/// One that opens nothing, has all but Heroic, and notes what it was told to
/// open or close (true).
#[cfg(test)]
pub fn pretend() -> (Launch, Arc<Mutex<Vec<(&'static str, bool)>>>) {
    let log: Arc<Mutex<Vec<_>>> = Arc::default();
    let to = log.clone();
    let run = move |l: &'static Launcher, close| {
        to.lock().unwrap().push((l.id, close));
        true
    };
    let look: fn() -> Found = || TABLE.iter().filter(|l| l.id != "heroic").collect();
    (Launch { found: Arc::new(Mutex::new(look())), look, run: Arc::new(run), want: None, again: false, apps: || None, kept: Arc::default() }, log)
}

/// Never into a viewer's Big Picture, and what a game keeps open goes when a viewer leaves.
#[test]
fn steam_redraws_between_viewers_wishes() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    let (log, game) = (Arc::new(Mutex::new(vec![])), Arc::new(AtomicBool::new(false)));
    let (to, on) = (log.clone(), game.clone());
    let run = move |_: &'static Launcher, close: bool| {
        to.lock().unwrap().push(if close { "close" } else { "open" });
        !on.load(SeqCst)
    };
    let (jobs, queue) = channel();
    let worker = std::thread::spawn(move || work(queue, &run, || None));
    let steam = TABLE.iter().find(|l| l.id == "steam").unwrap();
    let redraw = |free: bool, comes: bool, late: bool, starts: bool| {
        let (seen, game, (done, over)) = (log.clone(), game.clone(), channel());
        let look = move |there: bool| {
            seen.lock().unwrap().push(if there { "there" } else { "gone" });
            game.store(starts, SeqCst);
            if there { comes } else { !late }
        };
        jobs.send(Job::Redraw(steam, Box::new(move || free), Box::new(look), done)).unwrap();
        (over.recv().unwrap(), std::mem::take(&mut *log.lock().unwrap()))
    };
    assert_eq!(redraw(true, true, false, false), (true, vec!["open", "there", "close", "gone"]));
    assert_eq!(redraw(true, true, true, false), (true, vec!["open", "there", "close", "gone", "close"]));
    jobs.send(Job::Open(steam)).unwrap();
    assert_eq!(redraw(true, true, false, false), (false, vec!["open"]));
    jobs.send(Job::Close(None)).unwrap();
    assert_eq!(redraw(true, true, false, true), (true, vec!["close", "open", "there", "close"]));
    game.store(false, SeqCst);
    assert_eq!(redraw(true, true, false, false), (false, vec![]));
    jobs.send(Job::Close(None)).unwrap();
    assert_eq!(redraw(true, true, false, false), (true, vec!["close", "open", "there", "close", "gone"]));
    // Steam has quit or a game has started while it waited for its turn.
    assert_eq!(redraw(false, true, false, false), (false, vec![]));
    // One that didn't come in time still goes when the viewer leaves.
    assert_eq!(redraw(true, false, false, false), (false, vec!["open", "there", "close"]));
    jobs.send(Job::Close(None)).unwrap();
    assert_eq!(redraw(true, true, false, false), (true, vec!["close", "open", "there", "close", "gone"]));
    drop(jobs);
    worker.join().unwrap();
}
#[test]
fn one_opens_after_another_closes() {
    let (host, log) = pretend();
    let plain = TABLE.iter().find(|l| l.close.is_empty() && l.id != "heroic").unwrap().id;
    let wait = |n: usize, expect: &[(&str, bool)]| {
        let start = std::time::Instant::now();
        while log.lock().unwrap().len() < n && start.elapsed().as_secs() < 9 {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(log.lock().unwrap().split_off(0), expect);
    };
    // Each session with a host of its own, as on Linux.
    let again = || Launch { found: host.found.clone(), look: host.look, run: host.run.clone(), want: None, again: false, apps: || None, kept: host.kept.clone() };
    let connect = |id: &str| {
        let mut l = again();
        l.asked(true, 0, 1, id);
        l.start();
        again().asked(false, 1, 1, id); // the link was lost, and is back
    };
    connect("");
    connect("steam");
    connect("steam");
    connect("");
    wait(3, &[("steam", false), ("steam", false), ("steam", true)]);
    connect("steam");
    connect(plain);
    connect("");
    // That stays: nothing asks it to go.
    wait(3, &[("steam", false), ("steam", true), (plain, false)]);
    // Gone before it was open.
    connect("steam");
    again().left();
    again().left();
    wait(2, &[("steam", false), ("steam", true)]);
}
#[test]
fn xbox_is_offered_only_with_what_it_needs() {
    assert!(xbox(|p| p == XBOX || p == XBOX_NEEDS).is_some());
    assert!(xbox(|p| p == XBOX).is_none());
    assert!(xbox(|p| p == XBOX_NEEDS).is_none());
}
#[test]
fn closing_never_starts_steam() {
    let steam = &TABLE[0];
    for (close, runs, game, starts, did) in [
        (true, true, false, true, true),
        (true, false, false, false, true), // someone quit it since
        (true, true, true, false, false),
        (false, false, false, true, true),
    ] {
        let mut started = false;
        let start = || {
            started = true;
            true
        };
        assert_eq!(act(steam, close, || runs, || game, start), did);
        assert_eq!(started, starts, "{close} {runs} {game}");
    }
}
/// Only a process that lives counts: not one that ended and wasn't waited for.
#[test]
fn a_program_runs_until_it_ends() {
    let exe = std::env::current_exe().unwrap();
    let name = format!("laminar-{}{}", std::process::id() % 100_000, std::env::consts::EXE_SUFFIX);
    let copy = exe.with_file_name(&name);
    std::fs::copy(&exe, &copy).unwrap();
    assert!(!running(&name));
    let mut child = std::process::Command::new(&copy);
    let child = child.args(["--ignored", "--exact", "launch::waits"]).stdout(std::process::Stdio::null()).spawn();
    let mut child = child.unwrap();
    let until = |expect| {
        let start = std::time::Instant::now();
        while running(&name) != expect && start.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        running(&name) == expect
    };
    let began = until(true);
    child.kill().unwrap();
    let ended = until(false);
    child.wait().unwrap();
    std::fs::remove_file(&copy).unwrap();
    assert!(began && ended, "{began} {ended}");
}
#[test]
#[ignore = "only for the test above"]
fn waits() {
    std::thread::sleep(std::time::Duration::from_secs(20));
}
#[test]
fn a_registered_command_names_its_program() {
    for (command, path) in [
        (r#""D:\Steam\steam.exe" -- "%1""#, r"D:\Steam\steam.exe"),
        (r#"C:\Program Files\EA Desktop\EALauncher.exe "%1""#, r"C:\Program Files\EA Desktop\EALauncher.exe"),
        (r"C:\Program Files (x86)\Ubisoft\", r"C:\Program Files (x86)\Ubisoft\"),
    ] {
        assert_eq!(program(command), PathBuf::from(path));
    }
}
#[test]
fn a_viewer_cuts_what_a_host_offers() {
    let long = accept(&vec![("i".repeat(99), format!("a\n{}", "é".repeat(99))); 99]);
    assert_eq!((long.len(), long[0].0.len(), long[0].1.chars().count()), (16, 32, 40));
    assert!(!long[0].1.contains('\n'));
    assert!(accept(&[(String::new(), "x".into()), ("x".into(), " ".into())]).is_empty());
    // Everything in the table fits, and each id is there once.
    let all: Vec<_> = TABLE.iter().map(|l| (l.id.to_owned(), l.name.to_owned())).collect();
    assert_eq!(accept(&all), all);
    assert_eq!(all.iter().map(|l| &l.0).collect::<std::collections::BTreeSet<_>>().len(), all.len());
}

/// A stand-in for the host's code: one program open, another closed since.
#[test]
fn an_open_program_is_shown_and_put_back() {
    static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn note(what: &str, path: *const c_char) {
        let path = unsafe { std::ffi::CStr::from_ptr(path) }.to_str().unwrap();
        LOG.lock().unwrap().push(format!("{what} {path}"));
    }
    extern "C" fn list(out: *mut c_char, size: usize) -> usize {
        let long = "n".repeat(9000);
        let text = format!("/no/Editor\tEditor\n/no/Editor\tEditor\nno tab\n/no/Web\tWeb Browser\n/no/Long\t{long}\n");
        assert!(size >= text.len());
        unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), text.len()) };
        text.len()
    }
    extern "C" fn show(path: *const c_char, _: u32) -> bool {
        note("show", path);
        true
    }
    extern "C" fn again(path: *const c_char, _: u32) -> bool {
        note("again", path);
        true
    }
    extern "C" fn back() {
        LOG.lock().unwrap().push("back".into());
    }
    static MINE: Apps = Apps { list, show, again, back };
    let host = Launch {
        found: Arc::default(),
        look: Vec::new,
        run: Arc::new(|l, close| super::launch::show(l, close, &MINE)),
        want: None,
        again: false,
        apps: || Some(&MINE),
        kept: Arc::default(),
    };
    let offer = host.offer();
    assert_eq!(offer.iter().map(|o| &*o.1).collect::<Vec<_>>(), ["Editor", "Web Browser", &"n".repeat(40)]);
    assert!(offer.iter().all(|o| !o.0.contains("no")));
    let session = |person, before, id: &str| {
        let kept = host.kept.clone();
        let run = host.run.clone();
        let mut l =
            Launch { found: Arc::default(), look: host.look, run, want: None, again: false, apps: host.apps, kept };
        l.asked(person, before, 1, id);
        l.start();
        l.start(); // at every picture
        l
    };
    let wait = |expect: &[&str]| {
        let start = std::time::Instant::now();
        while LOG.lock().unwrap().len() < expect.len() && start.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(LOG.lock().unwrap().split_off(0), expect);
    };
    session(true, 0, &offer[0].0);
    session(false, 1, ""); // turned, or the link was lost
    session(true, 0, &offer[1].0); // another viewer
    wait(&["show /no/Editor", "again /no/Editor", "back", "show /no/Web"]);
    session(true, 0, "app:0000000000000000").left(); // never offered
    wait(&["back"]);
    session(true, 0, &offer[0].0); // the link was lost, and a person picks it again
    session(true, 0, &offer[0].0).left();
    wait(&["show /no/Editor", "show /no/Editor", "back"]);
    session(false, 0, "").left();
    std::thread::sleep(std::time::Duration::from_millis(50));
    wait(&[]);
}
