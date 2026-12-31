//! The local link between the Laminar app and its sharing engine.
//!
//! The engine (the signed host process) serves newline JSON on a Unix socket
//! in a folder only this user can enter; the app dials it. Every line from the
//! engine is a [`Status`]; every line from the app is a [`Command`]. Only the
//! logged-in user's own processes may connect: the folder is 0700, the socket
//! 0600, and both ends check the other's uid with the kernel (`getpeereid`).
//! Windows uses the same messages over a named pipe (see hosts/windows).
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::ffi::{CStr, CString, c_char, c_void};
use std::io::{BufRead, BufReader};
#[cfg(unix)]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How long an app may take to accept a status before it is dropped. It
/// dials again when it is back.
const SLOW: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Login {
    /// Windows device ids waiting for a login or person key.
    pub pending: Vec<String>,
    /// Device id to its sign-in key.
    pub keys: std::collections::BTreeMap<String, String>,
    /// From login sync to the host only. Resolve against the live IDs at publication.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) approved: Vec<String>,
}

impl Login {
    fn none(&self) -> bool {
        self.pending.is_empty() && self.keys.is_empty()
    }
}

/// What the engine says about sharing. Sent on connect and on every change.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Status {
    /// off, ready, connecting, streaming, unreachable.
    pub state: String,
    /// The computer's name as viewers see it.
    pub name: String,
    /// The device streaming now, and whether it is in control (not view only).
    pub viewer: Option<String>,
    pub controlling: bool,
    /// Only a hint for Update. The Windows service checks each prompt itself.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub can_answer: bool,
    /// Mac login window. Even without a viewer, can paired devices control this Mac?
    /// None: a host from before 0.16 that still runs after an app update doesn't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login_possible: Option<bool>,
    /// While switched on, devices that still need to connect once.
    pub login_pending: Vec<String>,
    /// The same on a Windows PC, with the devices that need an administrator's
    /// Allow before they can answer its permission prompts.
    #[serde(skip_serializing_if = "Login::none")]
    pub login_status: Login,
    /// "1440p · 60 fps · 3.1 Mb/s" while streaming.
    pub stats: String,
    /// New devices that show a code and wait for it to be typed here
    /// (`type_code`), oldest first. Added by the core, not by the host.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requests: Vec<crate::ask::Request>,
    /// Seconds before a code is taken again, after wrong ones.
    #[serde(skip_serializing_if = "crate::is_zero32")]
    pub request_wait: u32,
    /// The last code typed here: its request's id (0: none yet), and whether
    /// it was right.
    #[serde(skip_serializing_if = "crate::is_zero32")]
    pub tried: u32,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tried_right: bool,
    /// The code matched, also when the pairing couldn't be saved.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tried_matched: bool,
    /// It was, but the pairing couldn't be saved: for a minute, or until a device
    /// asks again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tried_unsaved: bool,
    /// Code request and newly paired device waiting for Windows’ question.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowing: Option<Approval>,
    /// Devices that a paired one let in, until someone here says `seen`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub news: Vec<crate::gate::News>,
    pub allow_pairing: bool,
    pub audio: bool,
    /// A host started without sound, whose switch would do nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_audio: bool,
    /// The desktop granted screen sharing without full mouse and keyboard access.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub watch_only: bool,
    pub devices: Vec<Device>,
    /// What sharing needs from this computer, in the order it is asked for.
    pub steps: Vec<Step>,
    /// Where viewers can reach this computer now, what they type to add it.
    pub addresses: Vec<Address>,
    /// Why nobody can yet, when `addresses` is empty: `tailscale` (chosen
    /// alone, and not running), `network` (none), `public` (only networks
    /// Windows marks Public), `address` (the fixed one isn't this
    /// computer's now), `local` (set to this computer alone), `starting`
    /// (a network is there, about to be listened on). Also said while there
    /// are addresses: `public` (this network was chosen, and is skipped) and
    /// `address` (the kept one is gone, Tailscale's stands in for it).
    pub waiting: String,
    /// The web client's page (page.rs). Missing while it is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<Page>,
    /// Optional dictation (docs/dictation.md): its model, off by default.
    pub dictation: Dictation,
}

impl Status {
    pub(crate) fn from_host(json: &str) -> Result<Self> {
        let mut status: Self = serde_json::from_str(json)?;
        let approved = std::mem::take(&mut status.login_status.approved);
        let mut online = status.devices.iter().filter(|d| d.live).peekable();
        status.can_answer = status.state == "streaming" && status.viewer.is_some()
            && status.controlling && status.login_possible == Some(true) && online.peek().is_some()
            && online.all(|d| approved.contains(&d.id));
        Ok(status)
    }
}

/// Where the page is, for browsers on other computers.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Page {
    /// Switched on, whether or not anyone can open it yet.
    pub on: bool,
    pub port: u16,
    /// What to open, such as `https://studio.example.ts.net:8790`. Empty
    /// while `why` says what is missing.
    pub url: String,
    /// Why there is no address: `tailscale` (not running, or the
    /// host doesn't listen on it), `missing` (its command wasn't found),
    /// `https` (off for this tailnet; `link` leads to the switch, if known),
    /// `account` (this computer belongs to a tag, not to a person), `port`
    /// (something else is served there), `permission` (this user may not
    /// change what Tailscale serves), `build` (this build has no page) or
    /// `failed`.
    pub why: String,
    /// The same in plain words, with the command to run where one helps.
    pub say: String,
    pub link: String,
}

/// One way to reach this computer. Both texts work as they are in "Add a
/// computer": the port is there only when it isn't the usual one.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Address {
    /// `tailscale` or `network`.
    pub via: String,
    /// Empty unless it was looked up and leads to `address`.
    pub name: String,
    pub address: String,
}

/// Dictation as dictation_setup reports it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Dictation {
    /// off, downloading, ready, failed.
    pub state: String,
    /// Bytes of the model here, and in all.
    pub have: u64,
    pub total: u64,
    /// Why it failed, for the person.
    pub why: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Unix seconds of the last session, if known.
    pub last_seen: Option<u64>,
    pub live: bool,
    /// The devices that go with it when it is removed: those it let in.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
}

/// One thing sharing needs: a permission, a driver, the virtual microphone.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Step {
    /// screen, control, network, display, firewall, mic…
    pub id: String,
    pub title: String,
    pub done: bool,
    pub optional: bool,
    /// Allowed, but only for the apps the person chose: that has to go first.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub limited: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Approval {
    pub id: u32,
    pub device: String,
}

/// What the app asks of the engine.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    AllowPairing { on: bool },
    Audio { on: bool },
    /// The four digits a new device shows. `id` is its request's, or 0 for the
    /// only one waiting.
    TypeCode {
        #[serde(default)]
        id: u32,
        code: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow: bool,
    },
    /// Only releases the wait. The elevated helper alone grants access.
    AllowDone { id: u32, device: String },
    /// Say no to a new device.
    Decline { id: u32 },
    /// Someone saw the devices in `news`.
    Seen,
    /// Forget a paired device; it must pair again. The devices it let in go
    /// too, unless `only`.
    Remove {
        id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        only: bool,
    },
    /// Let the current viewer control this computer, or only watch.
    Control { on: bool },
    Disconnect,
    /// Approve or refuse the words a pairing viewer shows.
    Compare { approved: bool },
    /// Stop sharing: the engine exits.
    Stop,
    /// Set up an optional step (`mic`), or check it again after the app set
    /// it up with administrator rights. On a Mac also `screen` and `control`:
    /// ask macOS for that permission now.
    Install { id: String },
    /// dictation_setup's action: 1 turn on (downloads the model), 2 turn
    /// off and keep it, 3 turn off and remove it.
    Dictation { action: i32 },
}

/// The default socket: ~/Library/Application Support/Laminar/share.sock on a
/// Mac. LAMINAR_SHARE_SOCK picks another one (test profiles).
pub fn default_path() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("LAMINAR_SHARE_SOCK") {
        return Ok(p.into());
    }
    #[cfg(windows)]
    return Ok(format!(r"\\.\pipe\laminar-share-{}", win::user_sid()?).into());
    #[cfg(not(windows))]
    {
        let home = std::env::var_os("HOME").context("HOME unset")?;
        // Beside the pairings: the folder is private on both.
        let dir = if cfg!(target_os = "linux") { ".laminar" } else { "Library/Application Support/Laminar" };
        Ok(Path::new(&home).join(dir).join("share.sock"))
    }
}

/// The latest status, and the apps that follow it. Posting never waits for
/// an app: the host's main loop posts, and with it the picture. Each app is
/// written to on a thread of its own, always the latest status, and one that
/// hangs is dropped after [SLOW].
struct Board<A> {
    post: Mutex<Post>,
    changed: Condvar,
    apps: Mutex<Vec<Arc<A>>>,
    /// What the host last said, where it listens (reach.rs), and its page.
    said: Mutex<Said>,
}
#[derive(Default)]
struct Said(Status, Option<(Vec<Address>, String)>, Option<Page>, Option<crate::ask::Desk>);
#[derive(Default)]
struct Post {
    line: String,
    count: u64,
    closed: bool,
}
/// One connected app: a Unix socket, or a pipe on Windows.
trait App: Send + Sync + 'static {
    /// Sends it all, or fails within about [SLOW].
    fn send(&self, b: &[u8]) -> std::io::Result<()>;
    /// Ends the connection, also for a read that is waiting.
    fn hang_up(&self);
}

impl<A: App> Board<A>
where
    for<'a> &'a A: std::io::Read,
{
    fn new() -> Arc<Self> {
        Arc::new(Self { post: Mutex::default(), changed: Condvar::new(), apps: Mutex::default(), said: Mutex::default() })
    }
    fn publish(&self, status: &Status) -> Result<()> {
        let mut said = self.said.lock().unwrap();
        said.0 = status.clone();
        self.put(&said)
    }
    fn reach(&self, addresses: Vec<Address>, waiting: String) -> Result<()> {
        let mut said = self.said.lock().unwrap();
        said.1 = Some((addresses, waiting));
        // Nothing to add it to before the host's first status.
        if said.0 == Status::default() { Ok(()) } else { self.put(&said) }
    }
    #[cfg(any(unix, windows))]
    fn desk(self: &Arc<Self>, desk: crate::ask::Desk) -> Result<()> {
        self.said.lock().unwrap().3 = Some(desk.clone());
        // Status goes out when the list changes, not each second it counts down.
        let board = Arc::downgrade(self);
        std::thread::Builder::new().name("share-requests".into()).spawn(move || {
            let mut last = (0, 0, false);
            loop {
                std::thread::sleep(Duration::from_millis(200));
                let Some(board) = board.upgrade() else { return };
                if board.post.lock().unwrap().closed {
                    return;
                }
                desk.allowing(std::time::Instant::now());
                let now = (desk.version(), u32::from(desk.wait() > 0), desk.unsaved());
                if now != last {
                    last = now;
                    let said = board.said.lock().unwrap();
                    if said.0 != Status::default() {
                        let _ = board.put(&said);
                    }
                }
            }
        })?;
        Ok(())
    }
    /// Commands the core answers itself, for every host alike.
    #[cfg(any(unix, windows))]
    fn own(&self, command: &Command) -> bool {
        let Some(desk) = self.said.lock().unwrap().3.clone() else { return false };
        match command {
            Command::TypeCode { id, code, allow } => {
                if !desk.answer(*id, code, *allow) {
                    desk.untried(*id);
                }
            }
            Command::AllowDone { id, device } => desk.answered(*id, device),
            Command::Decline { id } => desk.decline(*id),
            Command::Seen => desk.seen(),
            _ => return false,
        }
        true
    }
    #[cfg(any(unix, windows))]
    fn page(&self, page: Page) -> Result<()> {
        let mut said = self.said.lock().unwrap();
        said.2 = Some(page);
        if said.0 == Status::default() { Ok(()) } else { self.put(&said) }
    }
    fn put(&self, said: &Said) -> Result<()> {
        let mut status = said.0.clone();
        if said.2.is_some() {
            status.page = said.2.clone();
        }
        if let Some(desk) = &said.3 {
            (status.requests, status.request_wait, status.news) = (desk.list(), desk.wait(), desk.news());
            (status.tried, status.tried_right, status.tried_matched) = desk.outcome().unwrap_or_default();
            status.tried_unsaved = desk.unsaved();
            status.allowing = desk.allowing(std::time::Instant::now())
                .map(|(id, viewer)| Approval { id, device: format!("{viewer:016x}") });
        }
        if let Some((addresses, waiting)) = &said.1 {
            (status.addresses, status.waiting) = (addresses.clone(), waiting.clone());
        }
        let mut line = serde_json::to_string(&status)?;
        line.push('\n');
        let mut post = self.post.lock().unwrap();
        if post.line != line {
            post.line = line;
            post.count += 1;
            self.changed.notify_all();
        }
        Ok(())
    }
    /// Sends `app` the latest status and each change, and gives its commands
    /// to `on_command`, until either end goes.
    fn attend(self: &Arc<Self>, app: A, on_command: Arc<impl Fn(Command) + Send + Sync + 'static>) {
        // It starts with the devices that wait now: `--pair CODE` may come
        // within a moment of the code.
        let said = self.said.lock().unwrap();
        if said.0 != Status::default() {
            let _ = self.put(&said);
        }
        drop(said);
        let app = Arc::new(app);
        self.apps.lock().unwrap().push(app.clone());
        let gone = Arc::new(AtomicBool::new(false));
        let (board, to, left) = (self.clone(), app.clone(), gone.clone());
        std::thread::spawn(move || {
            let mut sent = 0;
            while let Some(line) = board.next(&mut sent, &left) {
                if let Err(e) = to.send(line.as_bytes()) {
                    if !left.load(Ordering::SeqCst) {
                        eprintln!("share: dropped an app that stopped reading: {e}");
                    }
                    break;
                }
            }
            to.hang_up();
            board.apps.lock().unwrap().retain(|a| !Arc::ptr_eq(a, &to));
        });
        let board = self.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(&*app).lines() {
                let Ok(line) = line else { break };
                match serde_json::from_str::<Command>(&line) {
                    #[cfg(any(unix, windows))]
                    Ok(c) if board.own(&c) => {}
                    Ok(c) => on_command(c),
                    Err(e) => eprintln!("share: bad command: {e}"),
                }
            }
            let _post = board.post.lock().unwrap();
            gone.store(true, Ordering::SeqCst);
            board.changed.notify_all();
        });
    }
    /// Waits for a status newer than `sent`. None once the app or the engine goes.
    fn next(&self, sent: &mut u64, gone: &AtomicBool) -> Option<String> {
        let mut post = self.post.lock().unwrap();
        while post.count == *sent && !post.closed && !gone.load(Ordering::SeqCst) {
            post = self.changed.wait(post).unwrap();
        }
        *sent = post.count;
        (!post.closed && !gone.load(Ordering::SeqCst)).then(|| post.line.clone())
    }
    fn close(&self) {
        self.post.lock().unwrap().closed = true;
        self.changed.notify_all();
        for app in self.apps.lock().unwrap().iter() {
            app.hang_up();
        }
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};

    fn me() -> u32 {
        unsafe { libc::geteuid() }
    }

    /// The uid of the process at the other end, from the kernel.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn peer(s: &UnixStream) -> Result<u32> {
        let mut c = libc::ucred { pid: 0, uid: 0, gid: 0 };
        let mut size = std::mem::size_of_val(&c) as libc::socklen_t;
        let ok = unsafe {
            let (at, len) = ((&raw mut c).cast(), &raw mut size);
            libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, at, len)
        };
        ensure!(ok == 0, "SO_PEERCRED: {}", std::io::Error::last_os_error());
        Ok(c.uid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn peer(s: &UnixStream) -> Result<u32> {
        let (mut uid, mut gid) = (0, 0);
        ensure!(
            unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) } == 0,
            "getpeereid: {}",
            std::io::Error::last_os_error()
        );
        Ok(uid)
    }

    /// Only this user. Root is refused too: nothing here needs it.
    pub fn trusted(uid: u32) -> bool {
        uid == me()
    }

    /// The folder must be ours and closed to everyone else.
    pub fn private_dir(dir: &Path) -> Result<()> {
        if !dir.exists() {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        let meta = std::fs::symlink_metadata(dir)?;
        ensure!(meta.is_dir(), "{} is not a folder", dir.display());
        ensure!(meta.uid() == me(), "{} belongs to someone else", dir.display());
        if meta.mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    pub fn listen(path: &Path) -> Result<UnixListener> {
        private_dir(path.parent().context("socket path has no folder")?)?;
        // A socket left by an engine that died is replaced; a live one is not.
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            ensure!(meta.file_type().is_socket_like(), "{} is not a socket", path.display());
            if UnixStream::connect(path).is_ok() {
                bail!("sharing is already running");
            }
            std::fs::remove_file(path)?;
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    pub fn dial(path: &Path) -> Result<UnixStream> {
        let meta = std::fs::symlink_metadata(path)?;
        ensure!(meta.uid() == me(), "the sharing socket belongs to someone else");
        let stream = UnixStream::connect(path)?;
        stream.set_write_timeout(Some(SLOW))?;
        ensure!(trusted(peer(&stream)?), "the sharing engine runs as someone else");
        Ok(stream)
    }

    trait SocketLike {
        fn is_socket_like(&self) -> bool;
    }
    impl SocketLike for std::fs::FileType {
        fn is_socket_like(&self) -> bool {
            use std::os::unix::fs::FileTypeExt;
            self.is_socket()
        }
    }
}
#[cfg(unix)]
pub use unix::{peer, trusted};

/// Windows: a named pipe only this user can open (its DACL names just the
/// user's SID), refusing remote clients. The pipe is overlapped so a pending
/// read never blocks a status write on the same handle.
#[cfg(windows)]
pub(crate) mod win {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::Authorization::*;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::IO::*;
    use windows_sys::Win32::System::Pipes::*;
    use windows_sys::Win32::System::Threading::*;

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain([0]).collect()
    }

    /// The logged-in user's SID, e.g. S-1-5-21-…-1001.
    pub fn user_sid() -> Result<String> {
        unsafe {
            let mut token = std::ptr::null_mut();
            ensure!(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0, "OpenProcessToken");
            let mut buf = vec![0u8; 256];
            let mut n = 0;
            let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n);
            CloseHandle(token);
            ensure!(ok != 0, "GetTokenInformation");
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut text = std::ptr::null_mut();
            ensure!(ConvertSidToStringSidW(user.User.Sid, &mut text) != 0, "ConvertSidToStringSidW");
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            Ok(sid)
        }
    }

    /// Generic all to this user only; nothing inherited from the default DACL.
    pub fn sddl() -> Result<String> {
        Ok(format!("D:P(A;;GA;;;{})", user_sid()?))
    }

    pub struct Pipe {
        pub handle: HANDLE,
        pub write_timeout: Duration,
    }
    unsafe impl Send for Pipe {}
    unsafe impl Sync for Pipe {}
    impl Drop for Pipe {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.handle) };
        }
    }
    impl Pipe {
        fn io(&self, read: bool, buf: *mut u8, len: usize, again: Option<&dyn Fn() -> bool>) -> std::io::Result<usize> {
            unsafe {
                let event = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
                let mut ov: OVERLAPPED = std::mem::zeroed();
                ov.hEvent = event;
                let mut n = 0;
                let ok = if read {
                    ReadFile(self.handle, buf, len as u32, &mut n, &mut ov)
                } else {
                    WriteFile(self.handle, buf, len as u32, &mut n, &mut ov)
                };
                let r = if ok != 0 || GetLastError() == ERROR_IO_PENDING {
                    let wait = || WaitForSingleObject(event, self.write_timeout.as_millis() as u32);
                    let mut status = if read { WAIT_OBJECT_0 } else { wait() };
                    while status == WAIT_TIMEOUT && let Some(keep) = again {
                        // The kernel still has pointers into this stack and the caller's buffer.
                        if !std::panic::catch_unwind(std::panic::AssertUnwindSafe(keep)).unwrap_or(false) {
                            break;
                        }
                        status = wait();
                    }
                    if status != WAIT_OBJECT_0 {
                        CancelIoEx(self.handle, &ov);
                    }
                    // Cancellation can race completion. Always reap the original write.
                    let ok = GetOverlappedResult(self.handle, &ov, &mut n, 1);
                    if status != WAIT_OBJECT_0 && again.is_some() {
                        Err(std::io::ErrorKind::BrokenPipe.into())
                    } else if ok != 0 {
                        Ok(n as usize)
                    } else {
                        Err(std::io::Error::last_os_error())
                    }
                } else {
                    Err(std::io::Error::last_os_error())
                };
                CloseHandle(event);
                r
            }
        }
        pub fn write_all(&self, mut b: &[u8], again: Option<&dyn Fn() -> bool>) -> std::io::Result<()> {
            while !b.is_empty() {
                let n = self.io(false, b.as_ptr() as *mut u8, b.len(), again)?;
                if n == 0 {
                    return Err(std::io::ErrorKind::BrokenPipe.into());
                }
                b = &b[n..];
            }
            Ok(())
        }
    }
    impl App for Pipe {
        fn send(&self, b: &[u8]) -> std::io::Result<()> {
            self.write_all(b, None)
        }
        fn hang_up(&self) {
            unsafe { DisconnectNamedPipe(self.handle) };
        }
    }
    impl std::io::Read for &Pipe {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.io(true, buf.as_mut_ptr(), buf.len(), None) {
                Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
                r => r,
            }
        }
    }

    fn create(name: &[u16], sa: &SECURITY_ATTRIBUTES, first: bool) -> Result<Pipe> {
        let flags = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
        let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let h = unsafe { CreateNamedPipeW(name.as_ptr(), flags, mode, PIPE_UNLIMITED_INSTANCES, 65536, 65536, 0, sa) };
        if h == INVALID_HANDLE_VALUE {
            let e = std::io::Error::last_os_error();
            if first && e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
                bail!("sharing is already running");
            }
            bail!("CreateNamedPipeW: {e}");
        }
        Ok(Pipe { handle: h, write_timeout: SLOW })
    }

    pub(crate) fn connect(p: &Pipe) -> bool {
        unsafe {
            let event = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.hEvent = event;
            let ok = ConnectNamedPipe(p.handle, &mut ov) != 0
                || match GetLastError() {
                    ERROR_PIPE_CONNECTED => true,
                    ERROR_IO_PENDING => {
                        let mut n = 0;
                        GetOverlappedResult(p.handle, &ov, &mut n, 1) != 0
                    }
                    _ => false,
                };
            CloseHandle(event);
            ok
        }
    }

    struct Sd(PSECURITY_DESCRIPTOR);
    impl Drop for Sd {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0) };
        }
    }
    unsafe impl Send for Sd {}
    impl Sd {
        fn attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.0,
                bInheritHandle: 0,
            }
        }
    }

    pub struct Server {
        board: Arc<Board<Pipe>>,
        stop: Arc<AtomicBool>,
        name: PathBuf,
    }

    pub(crate) struct Listener {
        name: Vec<u16>,
        sd: Sd,
        first: Option<Pipe>,
    }
    impl Listener {
        pub(crate) fn bind(path: &Path) -> Result<Self> {
            let name = wide(path.as_os_str());
            let mut sd = std::ptr::null_mut();
            let text = wide(OsStr::new(&sddl()?));
            ensure!(
                unsafe {
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(
                        text.as_ptr(),
                        SDDL_REVISION_1,
                        &mut sd,
                        std::ptr::null_mut(),
                    )
                } != 0,
                "security descriptor: {}",
                std::io::Error::last_os_error()
            );
            let sd = Sd(sd);
            let first = Some(create(&name, &sd.attributes(), true)?);
            Ok(Self { name, sd, first })
        }
        pub(crate) fn next(&mut self) -> Result<Pipe> {
            self.first.take().map_or_else(|| create(&self.name, &self.sd.attributes(), false), Ok)
        }
    }

    impl Server {
        pub fn open(path: &Path, on_command: impl Fn(Command) + Send + Sync + 'static) -> Result<Self> {
            let mut listener = Listener::bind(path)?;
            let board = Board::new();
            let stop = Arc::new(AtomicBool::new(false));
            let on_command = Arc::new(on_command);
            let (b2, s2) = (board.clone(), stop.clone());
            std::thread::Builder::new().name("share".into()).spawn(move || {
                loop {
                    let pipe = match listener.next() {
                        Ok(p) => p,
                        Err(e) => {
                            eprintln!("share: {e:#}");
                            break;
                        }
                    };
                    let ok = connect(&pipe);
                    if s2.load(Ordering::SeqCst) {
                        break;
                    }
                    if !ok {
                        continue;
                    }
                    b2.attend(pipe, on_command.clone());
                }
            })?;
            Ok(Self { board, stop, name: path.into() })
        }

        pub fn publish(&self, status: &Status) -> Result<()> {
            self.board.publish(status)
        }

        /// Follow where `at` listens, and tell the apps.
        pub fn page(&self, at: crate::reach::At, name: String, port: u16) -> Result<()> {
            let board = Arc::downgrade(&self.board);
            crate::page::follow(at.bound, name, port, move |page| {
                board.upgrade().is_some_and(|b| b.page(page).is_ok() && !b.post.lock().unwrap().closed)
            })
        }
        /// Tell the apps of new devices that wait for their code, and take it.
        pub fn desk(&self, desk: crate::ask::Desk) -> Result<()> {
            self.board.desk(desk)
        }
        pub fn follow(&self, at: crate::reach::At) -> Result<()> {
            let board = Arc::downgrade(&self.board);
            crate::reach::follow(at, move |addresses, waiting| {
                board.upgrade().is_some_and(|b| b.reach(addresses, waiting).is_ok() && !b.post.lock().unwrap().closed)
            })
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.board.close();
            // Wake the listener so it sees `stop`.
            let _ = std::fs::OpenOptions::new().read(true).write(true).open(&self.name);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::Write;
        use std::sync::mpsc;

        #[test]
        fn pipe_round_trip_and_only_this_user() {
            let name = format!(r"\\.\pipe\laminar-share-test-{}", std::process::id());
            let (tx, rx) = mpsc::channel();
            let server = Server::open(Path::new(&name), move |c| tx.send(c).unwrap()).unwrap();
            let mut status = Status { state: "ready".into(), name: "desk".into(), ..Default::default() };
            server.publish(&status).unwrap();
            let mut f = std::fs::OpenOptions::new().read(true).write(true).open(&name).unwrap();
            let mut reader = BufReader::new(f.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(serde_json::from_str::<Status>(&line).unwrap(), status);
            f.write_all(b"{\"cmd\":\"disconnect\"}\n").unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), Command::Disconnect);
            status.state = "streaming".into();
            server.publish(&status).unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            assert_eq!(serde_json::from_str::<Status>(&line).unwrap(), status);
            // A second engine can't take the name.
            assert!(Server::open(Path::new(&name), |_| {}).is_err());
            // The pipe's DACL holds one entry: this user.
            let want = sddl().unwrap();
            assert!(want.starts_with("D:P(A;;GA;;;S-1-5-") && want.matches('(').count() == 1, "{want}");
            unsafe {
                use std::os::windows::io::AsRawHandle;
                let mut sd = std::ptr::null_mut();
                let r = GetSecurityInfo(
                    f.as_raw_handle() as HANDLE,
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut sd,
                );
                assert_eq!(r, 0);
                let mut text = std::ptr::null_mut();
                assert!(
                    ConvertSecurityDescriptorToStringSecurityDescriptorW(
                        sd,
                        SDDL_REVISION_1,
                        DACL_SECURITY_INFORMATION,
                        &mut text,
                        std::ptr::null_mut()
                    ) != 0
                );
                let len = (0..).take_while(|&i| *text.add(i) != 0).count();
                let got = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
                LocalFree(text.cast());
                LocalFree(sd);
                // GA is stored as its expansion (FA for a pipe).
                assert!(got.starts_with("D:P(A;;") && got.ends_with(&format!(";;;{})", user_sid().unwrap())) && got.matches('(').count() == 1, "pipe DACL {got}");
            }
            drop(server);
        }

        /// An app that stops reading never holds up the host's main loop,
        /// and is dropped.
        #[test]
        fn a_hung_app_holds_nothing_up() {
            let name = format!(r"\\.\pipe\laminar-share-hung-{}", std::process::id());
            let server = Server::open(Path::new(&name), |_| {}).unwrap();
            let hung = std::fs::OpenOptions::new().read(true).write(true).open(&name).unwrap();
            let until = std::time::Instant::now() + SLOW * 5;
            while server.board.apps.lock().unwrap().is_empty() {
                assert!(std::time::Instant::now() < until);
                std::thread::sleep(Duration::from_millis(5));
            }
            let (mut n, mut slowest) = (0, Duration::ZERO);
            while !server.board.apps.lock().unwrap().is_empty() {
                assert!(std::time::Instant::now() < until, "still held after {n}");
                n += 1;
                let status = Status { stats: format!("{n} {}", "x".repeat(4000)), ..Default::default() };
                let t = std::time::Instant::now();
                server.publish(&status).unwrap();
                slowest = slowest.max(t.elapsed());
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(slowest < SLOW / 4, "publishing took {slowest:?}");
            drop(hung);
        }
    }
}
#[cfg(windows)]
pub use win::Server;

#[cfg(unix)]
impl App for std::os::unix::net::UnixStream {
    fn send(&self, b: &[u8]) -> std::io::Result<()> {
        (&*self).write_all(b)
    }
    fn hang_up(&self) {
        let _ = self.shutdown(std::net::Shutdown::Both);
    }
}

#[cfg(unix)]
/// The engine's end. Holds the latest status and every connected app.
pub struct Server {
    board: Arc<Board<std::os::unix::net::UnixStream>>,
    path: PathBuf,
}

#[cfg(unix)]
impl Server {
    /// Serve at `path`; each command a trusted app sends goes to `on_command`.
    pub fn open(path: &Path, on_command: impl Fn(Command) + Send + Sync + 'static) -> Result<Self> {
        let listener = unix::listen(path)?;
        let board = Board::<std::os::unix::net::UnixStream>::new();
        let on_command = Arc::new(on_command);
        let b2 = board.clone();
        std::thread::Builder::new().name("share".into()).spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                match unix::peer(&stream) {
                    Ok(uid) if unix::trusted(uid) => {}
                    other => {
                        eprintln!("share: refused a connection from uid {other:?}");
                        continue;
                    }
                }
                if stream.set_write_timeout(Some(SLOW)).is_err() {
                    continue;
                }
                b2.attend(stream, on_command.clone());
            }
        })?;
        Ok(Self { board, path: path.into() })
    }

    pub fn publish(&self, status: &Status) -> Result<()> {
        self.board.publish(status)
    }

    /// Follow where `at` listens, and tell the apps.
    pub fn page(&self, at: crate::reach::At, name: String, port: u16) -> Result<()> {
        let board = Arc::downgrade(&self.board);
        crate::page::follow(at.bound, name, port, move |page| {
            board.upgrade().is_some_and(|b| b.page(page).is_ok() && !b.post.lock().unwrap().closed)
        })
    }
    /// Tell the apps of new devices that wait for their code, and take it.
    pub fn desk(&self, desk: crate::ask::Desk) -> Result<()> {
        self.board.desk(desk)
    }
    pub fn follow(&self, at: crate::reach::At) -> Result<()> {
        let board = Arc::downgrade(&self.board);
        crate::reach::follow(at, move |addresses, waiting| {
            board.upgrade().is_some_and(|b| b.reach(addresses, waiting).is_ok() && !b.post.lock().unwrap().closed)
        })
    }
}

#[cfg(unix)]
impl Drop for Server {
    fn drop(&mut self) {
        self.board.close();
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(unix)]
/// The app's end.
pub struct Client {
    stream: std::os::unix::net::UnixStream,
}

#[cfg(unix)]
impl Client {
    /// Dial the engine; `on_status` gets every status line until it closes,
    /// then `None`.
    pub fn dial(path: &Path, on_status: impl Fn(Option<Status>) + Send + 'static) -> Result<Self> {
        let stream = unix::dial(path)?;
        let reader = stream.try_clone()?;
        std::thread::Builder::new().name("share-dial".into()).spawn(move || {
            for line in BufReader::new(reader).lines() {
                let Ok(line) = line else { break };
                match serde_json::from_str(&line) {
                    Ok(s) => on_status(Some(s)),
                    Err(e) => eprintln!("share: bad status: {e}"),
                }
            }
            on_status(None)
        })?;
        Ok(Self { stream })
    }
    pub fn send(&mut self, c: &Command) -> Result<()> {
        let mut line = serde_json::to_string(c)?;
        line.push('\n');
        Ok(self.stream.write_all(line.as_bytes())?)
    }
}

#[cfg(unix)]
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// Type the code a new device shows, for a computer without a screen
/// (`laminar-host --pair 1234`, over SSH). `id`: which device, when several
/// ask. The name of the one that is paired now.
#[cfg(any(unix, windows))]
pub fn type_code(path: &Path, id: u32, code: &str, wait: Duration) -> Result<String> {
    use std::io::Write as _;
    #[cfg(unix)]
    let (mut tx, rx) = {
        let s = unix::dial(path)?;
        s.set_read_timeout(Some(wait))?;
        (s.try_clone()?, s)
    };
    #[cfg(windows)]
    let (mut tx, rx) = {
        let f = std::fs::OpenOptions::new().read(true).write(true).open(path)
            .context("sharing isn't on")?;
        (f.try_clone()?, f)
    };
    let (done, result) = std::sync::mpsc::channel();
    let code = code.to_owned();
    std::thread::spawn(move || {
        let mut said = BufReader::new(rx).lines().filter_map(|l| serde_json::from_str::<Status>(&l.ok()?).ok());
        let mut run = || -> Result<String> {
            let first = said.next().context("sharing isn't on")?;
            anyhow::ensure!(!first.requests.is_empty(), "No device is asking. Pick this computer on the new device first.");
            let each = || first.requests.iter().map(|r| format!("\n  {}  {} at {}", r.id, r.name, r.address));
            anyhow::ensure!(
                id != 0 || first.requests.len() == 1,
                "{} devices are asking. Add the number of yours after the code:{}",
                first.requests.len(),
                each().collect::<String>()
            );
            let asks = first.requests.iter().find(|r| id == 0 || r.id == id);
            let asks = asks.with_context(|| format!("That device isn't asking:{}", each().collect::<String>()))?;
            anyhow::ensure!(first.request_wait == 0, "Too many wrong codes. Try again in {} s.", first.request_wait);
            let mut line = serde_json::to_string(&Command::TypeCode { id: asks.id, code, allow: false })?;
            line.push('\n');
            tx.write_all(line.as_bytes())?;
            let now = said.find(|s| s.tried == asks.id).context("no answer")?;
            anyhow::ensure!(now.tried_right || !now.tried_matched, "The code matched, but this computer couldn't save the pairing. Start again on that device.");
            anyhow::ensure!(now.tried_right, "That wasn't the code. The device shows a new one.");
            Ok(asks.name.clone())
        };
        let _ = done.send(run());
    });
    result.recv_timeout(wait).context("no answer")?
}

#[cfg(any(unix, windows))]
pub use c::*;
#[cfg(any(unix, windows))]
mod c {
    use super::*;
// C interface. Status and commands cross it as JSON text.
pub struct ShareServer(Server);
#[cfg(unix)]
pub struct ShareClient(Client);
struct Ctx(*mut c_void);
unsafe impl Send for Ctx {}
unsafe impl Sync for Ctx {}

fn path_arg(path: *const c_char) -> Result<PathBuf> {
    if path.is_null() || unsafe { *path } == 0 {
        return default_path();
    }
    Ok(unsafe { CStr::from_ptr(path) }.to_str()?.into())
}

/// Serve sharing status at `path` (NULL or "" for the default). `on_command`
/// gets each command as JSON, on a background thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_share_serve(
    path: *const c_char,
    ctx: *mut c_void,
    on_command: extern "C" fn(*mut c_void, *const c_char),
) -> *mut ShareServer {
    let ctx = Ctx(ctx);
    let open = || -> Result<Server> {
        Server::open(&path_arg(path)?, move |c| {
            let ctx = &ctx;
            if let Ok(text) = CString::new(serde_json::to_string(&c).unwrap_or_default()) {
                on_command(ctx.0, text.as_ptr());
            }
        })
    };
    match open() {
        Ok(s) => Box::into_raw(Box::new(ShareServer(s))),
        Err(e) => {
            eprintln!("share: {e:#}");
            std::ptr::null_mut()
        }
    }
}

/// Send a status (JSON) to every connected app. 1 when sent or unchanged.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_share_publish(s: &ShareServer, status: *const c_char) -> i32 {
    crate::ffi::status(|| {
        let status = Status::from_host(unsafe { CStr::from_ptr(status) }.to_str()?)?;
        s.0.publish(&status)?;
        Ok(1)
    })
}

/// Serve the web client's page on `port` (0: the usual one) wherever `l`
/// listens, and tell the apps its address. Call once, after live_set_computer.
#[unsafe(no_mangle)]
pub extern "C" fn live_share_page(s: &ShareServer, l: &crate::Live, port: u16) -> i32 {
    crate::ffi::status(|| {
        s.0.page(crate::reach::At::of(&l.listener), l.computer.to_string_lossy().into_owned(), port)?;
        Ok(1)
    })
}

/// Tell the apps where viewers can reach this computer: where `l` listens,
/// as it changes. Also of new devices that wait for the code they show; the
/// apps' answers (`type_code`, `decline`) go to the core, not to `on_command`.
/// Call after live_listen_tailnet and live_listen_lan, whose `allow` this asks too.
#[unsafe(no_mangle)]
pub extern "C" fn live_share_follow(s: &ShareServer, l: &crate::Live) -> i32 {
    crate::ffi::status(|| {
        s.0.desk(l.gate.asks.desk.clone())?;
        s.0.follow(crate::reach::At::of(&l.listener))?;
        Ok(1)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_share_stop(s: *mut ShareServer) {
    if !s.is_null() {
        drop(unsafe { Box::from_raw(s) })
    }
}

/// Dial the engine. `on_status` gets each status as JSON, then NULL once the
/// engine has gone. NULL when no trusted engine is listening.
#[cfg(unix)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_share_dial(
    path: *const c_char,
    ctx: *mut c_void,
    on_status: extern "C" fn(*mut c_void, *const c_char),
) -> *mut ShareClient {
    let ctx = Ctx(ctx);
    let dial = || -> Result<Client> {
        Client::dial(&path_arg(path)?, move |s| {
            let ctx = &ctx;
            match s.and_then(|s| CString::new(serde_json::to_string(&s).ok()?).ok()) {
                Some(text) => on_status(ctx.0, text.as_ptr()),
                None => on_status(ctx.0, std::ptr::null()),
            }
        })
    };
    match dial() {
        Ok(c) => Box::into_raw(Box::new(ShareClient(c))),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Send a command (JSON). 1 when sent.
#[cfg(unix)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_share_send(c: &mut ShareClient, command: *const c_char) -> i32 {
    crate::ffi::status(|| {
        let command: Command = serde_json::from_str(unsafe { CStr::from_ptr(command) }.to_str()?)?;
        c.0.send(&command)?;
        Ok(1)
    })
}

/// Types `code` for the new device that shows it (`--pair CODE [NUMBER]`;
/// number 0: the only one that asks) and prints how it went. 1 once it is
/// paired. Waits up to 35 seconds for the result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_share_type_code(code: *const c_char, id: u32) -> i32 {
    let code = unsafe { CStr::from_ptr(code) }.to_string_lossy();
    if !crate::ask::valid(&code) {
        eprintln!("Enter the four digits the new device shows.");
        return 0;
    }
    match default_path().and_then(|p| type_code(&p, id, &code, Duration::from_secs(35))) {
        Ok(name) => {
            println!("{name} is paired.");
            1
        }
        Err(e) => {
            eprintln!("{e:#}");
            0
        }
    }
}

#[cfg(unix)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_share_hangup(c: *mut ShareClient) {
    if !c.is_null() {
        drop(unsafe { Box::from_raw(c) })
    }
}

}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::mpsc;

    fn temp(name: &str) -> PathBuf {
        // Short: macOS socket paths are limited to 104 bytes.
        let dir = PathBuf::from(format!("/tmp/lsh-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("s")
    }

    pub fn sample() -> Status {
        Status {
            state: "streaming".into(),
            name: "studio".into(),
            viewer: Some("Steam Deck".into()),
            controlling: true,
            login_possible: Some(true),
            login_pending: vec!["iPhone".into()],
            login_status: Login { pending: vec!["0000000000000033".into()], keys: [("000000000000002a".into(), "key".into())].into(), ..Default::default() },
            stats: "1280×800 · 60 fps · 11 ms".into(),
            allow_pairing: true,
            audio: true,
            devices: vec![
                Device { id: "000000000000002a".into(), name: "Steam Deck".into(), last_seen: None, live: true, added: vec![] },
                Device { id: "0000000000000033".into(), name: "iPhone".into(), last_seen: Some(1_797_800_000), live: false, added: vec![] },
            ],
            steps: vec![
                Step { id: "screen".into(), title: "Screen Recording".into(), done: true, optional: false, ..Default::default() },
                Step { id: "control".into(), title: "Accessibility".into(), done: true, optional: false, ..Default::default() },
                Step { id: "mic".into(), title: "Virtual microphone".into(), done: false, optional: true, ..Default::default() },
            ],
            addresses: vec![
                Address { via: "network".into(), name: "studio.local".into(), address: "192.168.1.20".into() },
                Address { via: "tailscale".into(), name: "studio.example.ts.net".into(), address: "100.64.0.12".into() },
            ],
            page: Some(Page {
                on: true,
                port: 8790,
                url: "https://studio.example.ts.net:8790".into(),
                ..Default::default()
            }),
            dictation: Dictation { state: "downloading".into(), have: 135_198_816, total: 540_795_264, why: String::new() },
            ..Default::default()
        }
    }

    #[test]
    fn watch_only_is_sent_only_when_true() {
        let old: Status = serde_json::from_str("{}").unwrap();
        assert!(!old.watch_only);
        assert!(serde_json::to_value(old).unwrap().get("watch_only").is_none());
        let st: Status = serde_json::from_str(r#"{"watch_only":true}"#).unwrap();
        assert!(st.watch_only);
        assert_eq!(serde_json::to_value(st).unwrap()["watch_only"], true);
    }

    #[test]
    fn status_and_commands_round_trip() {
        let path = temp("rt");
        let (tx, rx) = mpsc::channel();
        let server = Server::open(&path, move |c| tx.send(c).unwrap()).unwrap();
        server.publish(&sample()).unwrap();
        let (stx, srx) = mpsc::channel();
        let mut client = Client::dial(&path, move |s| stx.send(s).unwrap()).unwrap();
        // The current status arrives on connect, then each change.
        assert_eq!(srx.recv_timeout(Duration::from_secs(2)).unwrap(), Some(sample()));
        let mut next = sample();
        next.viewer = None;
        next.state = "ready".into();
        server.publish(&next).unwrap();
        assert_eq!(srx.recv_timeout(Duration::from_secs(2)).unwrap(), Some(next));
        for c in [Command::Remove { id: "0000000000000033".into(), only: false }, Command::Control { on: false }, Command::Install { id: "mic".into() }, Command::Dictation { action: 1 }, Command::Stop] {
            client.send(&c).unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), c);
        }
        drop(server);
        assert_eq!(srx.recv_timeout(Duration::from_secs(2)).unwrap(), None);
        assert!(!path.exists(), "the socket goes with the engine");
    }

    /// An app that stops reading never holds up the host's main loop, is
    /// dropped, and the others go on.
    #[test]
    fn a_hung_app_holds_nothing_up() {
        let path = temp("hung");
        let server = Server::open(&path, |_| {}).unwrap();
        let hung = std::os::unix::net::UnixStream::connect(&path).unwrap();
        let (tx, rx) = mpsc::channel();
        let _app = Client::dial(&path, move |s| drop(tx.send(s))).unwrap();
        let until = std::time::Instant::now() + SLOW * 5;
        while server.board.apps.lock().unwrap().len() != 2 {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut status = sample();
        let mut slowest = Duration::ZERO;
        let mut n = 0;
        // Well past what a socket holds, until the hung app is dropped.
        while server.board.apps.lock().unwrap().len() == 2 {
            assert!(std::time::Instant::now() < until, "still held after {n}");
            n += 1;
            status.stats = format!("{n} {}", "x".repeat(4000));
            let t = std::time::Instant::now();
            server.publish(&status).unwrap();
            slowest = slowest.max(t.elapsed());
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(slowest < SLOW / 4, "publishing took {slowest:?}");
        // The app that reads still gets the latest.
        status.stats = "last".into();
        server.publish(&status).unwrap();
        let last = std::iter::from_fn(|| rx.recv_timeout(SLOW).ok().flatten()).find(|s| s.stats == "last");
        assert!(last.is_some());
        drop(hung);
    }

    /// An app that quits is let go of without waiting for the next status,
    /// and the host outlives it (SIGPIPE ends a Swift program).
    #[test]
    fn an_app_that_quits_is_forgotten() {
        let path = temp("quit");
        let server = Server::open(&path, |_| {}).unwrap();
        server.publish(&sample()).unwrap();
        let apps = || server.board.apps.lock().unwrap().len();
        let wait = |n| {
            let until = std::time::Instant::now() + Duration::from_secs(5);
            while apps() != n {
                assert!(std::time::Instant::now() < until, "{} apps, not {n}", apps());
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let app = std::os::unix::net::UnixStream::connect(&path).unwrap();
        wait(1);
        #[cfg(target_vendor = "apple")]
        {
            use std::os::fd::AsRawFd;
            let (mut on, mut size) = (0i32, size_of::<i32>() as libc::socklen_t);
            let fd = server.board.apps.lock().unwrap()[0].as_raw_fd();
            let ok = unsafe {
                libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_NOSIGPIPE, (&raw mut on).cast(), &raw mut size)
            };
            assert!(ok == 0 && on != 0);
        }
        drop(app);
        wait(0);
    }

    #[test]
    fn only_this_user() {
        let path = temp("perm");
        let _server = Server::open(&path, |_| {}).unwrap();
        let dir = path.parent().unwrap();
        assert_eq!(std::fs::metadata(dir).unwrap().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        // The kernel reports our own uid for our own connection, and nobody
        // else's (another user, root) is trusted.
        let s = std::os::unix::net::UnixStream::connect(&path).unwrap();
        assert!(trusted(peer(&s).unwrap()));
        let me = unsafe { libc::geteuid() };
        assert!(!trusted(me + 1) && (me == 0 || !trusted(0)));
    }

    #[test]
    fn opens_a_loose_folder_up_and_refuses_a_second_engine() {
        let path = temp("loose");
        let dir = path.parent().unwrap();
        std::fs::create_dir_all(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        let server = Server::open(&path, |_| {}).unwrap();
        assert_eq!(std::fs::metadata(dir).unwrap().mode() & 0o777, 0o700);
        assert!(Server::open(&path, |_| {}).is_err(), "one engine at a time");
        // A socket left by a dead engine is replaced.
        std::mem::forget(server);
        let stale = temp("stale");
        let l = std::os::unix::net::UnixListener::bind({
            std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
            &stale
        })
        .unwrap();
        drop(l);
        assert!(Server::open(&stale, |_| {}).is_ok());
    }

    #[test]
    fn refuses_a_regular_file() {
        let path = temp("file");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"x").unwrap();
        assert!(Server::open(&path, |_| {}).is_err());
    }

    /// After an app update, the sharing part from before still runs for a while.
    /// What it doesn't say has to reach the app's page as not said.
    #[test]
    fn older_host() {
        let path = temp("older");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let host = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let _app = Client::dial(&path, move |s| drop(tx.send(s.map(|s| serde_json::to_value(s).unwrap())))).unwrap();
        let mut host = host.accept().unwrap().0;
        for (said, passed) in [("", None), (r#","login_possible":false"#, Some(false)), (r#","login_possible":true"#, Some(true))] {
            writeln!(host, r#"{{"state":"ready","name":"studio"{said}}}"#).unwrap();
            let status = rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
            assert_eq!(status["state"], "ready");
            assert_eq!(status.get("login_possible").map(|p| p.as_bool().unwrap()), passed);
        }
    }

    /// The fixture the Swift and C# apps decode, so all three agree on names.
    #[test]
    fn fixture_matches() {
        let text = serde_json::to_string_pretty(&sample()).unwrap() + "\n";
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("include/share-status.json");
        if std::env::var_os("UPDATE_FIXTURES").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "UPDATE_FIXTURES=1 to rewrite");
    }
}
