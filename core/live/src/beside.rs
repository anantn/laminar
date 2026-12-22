//! Several monitors at once: each further one is a stream of its own, from this same
//! program started once more beside the running host. That second host serves the one
//! viewer the first one streams to, and lets nobody else in. It gets the pairing
//! through a pipe, keeps nothing on file, and ends when the pipe does, so also when
//! the first host crashes.
use crate::pair::Vault;
use crate::parts;
use crate::{Live, Settings};
use anyhow::{Context, Result, bail, ensure};
use std::ffi::{CStr, c_char};
use std::io::{BufRead, BufReader, Write};
use std::net::IpAddr;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const MOST: usize = 3;
/// How long a second host may take to listen. Asking for an encoder is most of it.
const START: Duration = Duration::from_secs(6);
/// A second host waits this long for its viewer, also after a lost link.
pub(crate) const WAIT: Duration = Duration::from_secs(20);
/// The first one's link was lost: its viewer gets this long to come back.
const RETURN: Duration = Duration::from_secs(30);

type OnFile = extern "C" fn(s: &mut Settings) -> bool;
/// The host's arguments for a further monitor, once it said it can do that, and its
/// pairings on file.
static HOST: OnceLock<(Vec<String>, Option<OnFile>)> = OnceLock::new();
/// This process's part of a person's limit (parts.rs), 0 if it was told none.
static PART: AtomicU32 = AtomicU32::new(0);
/// In a second host: where it says what it needs.
static FIRST: OnceLock<Line> = OnceLock::new();
static ALL: Mutex<All> = Mutex::new(All { viewer: 0, until: None, others: vec![], watched: false, limit: 0, own: None, count: 0 });

struct All {
    /// Whom the first host streams to, 0 for nobody.
    viewer: u64,
    /// Its link was lost, and it is waited for until then.
    until: Option<Instant>,
    others: Vec<Other>,
    /// A thread runs `watch`.
    watched: bool,
    /// The person's, 0 for none, and what the first host's own stream uses, while it has one.
    limit: u32,
    own: Option<u32>,
    count: u64,
}
impl All {
    fn lock() -> MutexGuard<'static, All> {
        ALL.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn serves(&self, viewer: u64) -> bool {
        viewer != 0 && self.viewer == viewer && self.until.is_none_or(|t| Instant::now() < t)
    }
    /// The first host serves `viewer` now, 0 for nobody. The others of anybody else.
    fn change(&mut self, viewer: u64) -> Vec<Other> {
        (self.viewer, self.until, self.own) = (viewer, None, None);
        self.take(|o| o.viewer != viewer)
    }
    /// Those are done with. To be dropped without the lock, as they get time to go.
    fn take(&mut self, done: impl FnMut(&mut Other) -> bool) -> Vec<Other> {
        let gone = self.others.extract_if(.., done).collect();
        self.share();
        gone
    }
    /// Tells each stream its part of the limit, if that changed.
    fn share(&mut self) {
        if self.limit == 0 {
            return;
        }
        let uses: Vec<_> = self.own.into_iter().chain(self.others.iter().map(|o| o.uses)).collect();
        let mut parts = parts::share(self.limit, &uses).into_iter();
        if self.own.is_some() {
            PART.store(parts.next().unwrap(), SeqCst);
        }
        for (o, part) in self.others.iter_mut().zip(parts) {
            if std::mem::replace(&mut o.told, part) != part {
                o.to.say(part.to_string());
            }
        }
    }
}
struct Other {
    child: Child,
    to: Line,
    viewer: u64,
    monitor: String,
    number: u64,
    uses: u32,
    told: u32,
}
/// The newest line for another process. A thread writes it, so that one which doesn't read
/// holds up no picture. Closed once this is dropped.
struct Line(Arc<(Mutex<(Option<String>, bool)>, Condvar)>);
impl Line {
    fn new(mut to: impl Write + Send + 'static) -> Self {
        let line = Line(Arc::default());
        let shared = line.0.clone();
        std::thread::spawn(move || {
            loop {
                let mut next = shared.0.lock().unwrap();
                while next.0.is_none() && !next.1 {
                    next = shared.1.wait(next).unwrap();
                }
                let Some(text) = next.0.take() else { return };
                drop(next);
                if writeln!(to, "{text}").and_then(|_| to.flush()).is_err() {
                    return;
                }
            }
        });
        line
    }
    fn say(&self, text: String) {
        self.0.0.lock().unwrap().0 = Some(text);
        self.0.1.notify_one();
    }
}
impl Drop for Line {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().1 = true;
        self.0.1.notify_one();
    }
}
impl Drop for Other {
    fn drop(&mut self) {
        self.to = Line::new(std::io::sink());
        for _ in 0..40 {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Host, once, before its first session: it can share a further monitor while it runs.
/// `arguments`, one a line, start this program so that it serves one viewer with one
/// of the host's own monitors and changes nothing else (live_beside_serve). %at stands
/// for the address and port to listen on, %monitor for that monitor's id.
/// `on_file` loads the pairings as they are on file now, false if it can't. It is asked
/// on another thread, for a viewer whose link was lost: one that was removed meanwhile
/// loses its other windows too. Null if nobody but this process changes that file.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn live_beside(
    arguments: *const c_char,
    on_file: Option<extern "C" fn(s: &mut Settings) -> bool>,
) {
    let all = unsafe { CStr::from_ptr(arguments) }.to_string_lossy();
    let _ = HOST.set((all.lines().map(str::to_owned).collect(), on_file));
    outlive_pipes();
}
/// A line to a host that has just ended must not end this one, as in a Swift program it
/// would.
fn outlive_pipes() {
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
}

/// Whether this host can show further monitors.
pub(crate) fn can() -> bool {
    HOST.get().is_some()
}
/// What this process's stream may use of its viewer's `limit`.
pub(crate) fn part(limit: u32) -> u32 {
    if FIRST.get().is_none() && All::lock().others.is_empty() {
        return limit;
    }
    match PART.load(SeqCst) {
        0 => limit / 2,
        part => part.min(limit),
    }
}
/// What it uses of it.
pub(crate) fn uses(limit: u32, uses: u32) {
    if let Some(first) = FIRST.get() {
        return first.say(format!("{USES}{uses}"));
    }
    let mut all = All::lock();
    (all.limit, all.own) = (limit, Some(uses));
    all.share();
}
/// The first host streams to this viewer now.
pub(crate) fn here(viewer: u64) {
    if can() {
        end(All::lock().change(viewer));
    }
}
/// It no longer does. Without a word from the viewer the link may only be lost.
pub(crate) fn left(on_purpose: bool) {
    if on_purpose {
        here(0);
    } else if can() {
        let mut all = All::lock();
        all.until = Some(Instant::now() + RETURN);
        all.own = None;
        all.share();
    }
}
/// The host's list of viewers has changed to this one.
pub(crate) fn kept(vault: &Vault) {
    let mut all = All::lock();
    if all.viewer != 0 && !vault.has(all.viewer) {
        end(all.change(0));
    }
}
/// On a thread of its own: nothing here may hold up a session.
fn end(gone: Vec<Other>) {
    if !gone.is_empty() {
        std::thread::spawn(move || drop(gone));
    }
}
/// While there are others: takes note of those whose window is closed, and ends all once
/// their viewer is given up or was removed.
fn watch() {
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let lost = {
            let mut all = All::lock();
            end(all.take(|o| !matches!(o.child.try_wait(), Ok(None))));
            if all.others.is_empty() {
                all.watched = false;
                return;
            }
            all.until.map(|t| (all.viewer, t))
        };
        let Some((viewer, until)) = lost else { continue };
        if Instant::now() >= until || !paired(viewer) {
            let mut all = All::lock();
            if all.viewer == viewer && all.until == Some(until) {
                end(all.change(0));
            }
        }
    }
}
/// Whether it still is, on file. A list that can't be read lets nobody stay.
fn paired(viewer: u64) -> bool {
    let Some((_, Some(on_file))) = HOST.get() else { return true };
    let mut s = Box::new(Settings {
        width: 0,
        height: 0,
        scale: 0,
        relay: 0,
        mirror: 0,
        saved: [0; 8192],
        length: 0,
        pc_screen: 0,
        phone_session: 0,
    });
    on_file(&mut s) && s.credentials().is_ok_and(|c| serde_json::from_slice::<Vault>(c).is_ok_and(|v| v.has(viewer)))
}

/// Starts a host for `monitor`, for the viewer in `vault`, on the address it came in on.
/// The port it listens on.
pub(crate) fn open(vault: &Vault, monitor: &str, at: IpAddr) -> Result<u16> {
    let (arguments, _) = HOST.get().context("this host shares one monitor at a time")?;
    let viewer = vault.viewer_id();
    ensure!(crate::monitors::offer().iter().any(|m| m.id == monitor), "no such monitor");
    let number = {
        let mut all = All::lock();
        ensure!(all.serves(viewer), "only for the viewer it streams to");
        ensure!(all.others.iter().filter(|o| o.monitor != monitor).count() < MOST, "too many monitors");
        all.count += 1;
        all.count
    };
    let program = std::env::current_exe()?;
    let mut command = Command::new(&program);
    // No console window on the desktop that is being shown.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    let mut child = command
        .args(arguments.iter().map(|a| match a.as_str() {
            "%at" => std::net::SocketAddr::new(at, 0).to_string(),
            "%monitor" => monitor.into(),
            a => a.into(),
        }))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .with_context(|| format!("can't start {}; after an update this host has to start again first", program.display()))?;
    let out = child.stdout.take().context("pipe")?;
    let to = Line::new(child.stdin.take().context("pipe")?);
    to.say(serde_json::to_string(&vault.only())?);
    let other = Other { child, to, viewer, monitor: monitor.into(), number, uses: 0, told: 0 };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(uses) = line.strip_prefix(USES).and_then(|n| n.parse().ok()) {
                let mut all = All::lock();
                if let Some(o) = all.others.iter_mut().find(|o| o.number == number) {
                    o.uses = uses;
                    all.share();
                }
                continue;
            }
            match line.strip_prefix(LISTENS).and_then(|p| p.parse().ok()) {
                Some(port) => _ = tx.send(port),
                None => eprintln!("beside: {line}"),
            }
        }
    });
    // Without the lock, so that several can start at once.
    let port = rx.recv_timeout(START).context("the second host didn't start")?;
    let mut all = All::lock();
    ensure!(all.serves(viewer), "the viewer left");
    // The one that showed it until now. If its window is still there after a lost link,
    // that window goes on with the new one.
    let before = all.take(|o| o.monitor == monitor);
    before.iter().for_each(|o| o.to.say(REPLACED.into()));
    end(before);
    ensure!(all.others.len() < MOST, "too many monitors");
    all.others.push(other);
    all.share();
    if !std::mem::replace(&mut all.watched, true) {
        std::thread::spawn(watch);
    }
    Ok(port)
}

const LISTENS: &str = "beside listens on ";
const USES: &str = "beside uses ";
const REPLACED: &str = "another one shows it";
/// In a second host: another one has taken its place, so its end isn't its window's.
static OVER: AtomicBool = AtomicBool::new(false);
pub(crate) fn replaced() -> bool {
    OVER.load(SeqCst)
}
/// The second host has its port.
pub(crate) fn listens(port: u16) {
    println!("{LISTENS}{port}");
    // From now on only what it uses goes through that pipe: it breaks when the first host
    // crashes, and a program that can't print doesn't get to telling its viewer that this
    // is the end.
    if FIRST.get().is_some() {
        return;
    }
    #[cfg(unix)]
    let first = std::os::fd::AsFd::as_fd(&std::io::stdout()).try_clone_to_owned();
    #[cfg(windows)]
    let first = std::os::windows::io::AsHandle::as_handle(&std::io::stdout()).try_clone_to_owned();
    if let Ok(first) = first {
        let _ = FIRST.set(Line::new(std::fs::File::from(first)));
    }
    #[cfg(unix)]
    unsafe {
        libc::dup2(2, 1);
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
        SetStdHandle(STD_OUTPUT_HANDLE, GetStdHandle(STD_ERROR_HANDLE));
    }
}
/// The second host, before its first live_open: takes the pairing that the first one
/// hands over into `s`, and from then on lets in that viewer alone. `end` runs on a thread
/// of its own once the first one is done with it. live_open gives up, with nothing left
/// to listen on, when nobody comes for 20 s. -1: it wasn't started by a host.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn live_beside_serve(l: &mut Live, s: &mut Settings, end: extern "C" fn()) -> i32 {
    let mut take = || -> Result<()> {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        let vault: Vault = serde_json::from_str(&line)?;
        if vault.viewer_id() == 0 {
            bail!("no viewer");
        }
        s.store(line.trim_end().as_bytes())
    };
    if let Err(e) = take() {
        eprintln!("beside: {e:#}");
        return -1;
    }
    l.gate.alone = true;
    outlive_pipes();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if let Ok(part) = line.parse() {
                PART.store(part, SeqCst);
            } else if line == REPLACED {
                OVER.store(true, SeqCst);
            }
        }
        end()
    });
    1
}
