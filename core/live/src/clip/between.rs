//! One viewer process per window. The extra clipboard format names a single
//! promise. The ordinary formats still have their mark against clipboard
//! histories. Never read those formats to pass a promise on: even the list of
//! file URLs would fetch everything, and might belong to a newer copy by then.
use super::*;
use std::{thread, time::Instant};

pub(super) const MOST: usize = 8192;
pub(super) const REQUEST: Duration = if cfg!(test) { Duration::from_millis(500) } else { STALL };
const STEP: Duration = Duration::from_millis(50);
#[cfg(target_os = "linux")]
pub(super) const FORMAT: &str = "application/x-laminar-copy";

impl Clip {
    pub(super) fn local(&self, (c, marker): (Copied, Vec<u8>), session: Option<u32>) {
        let relay = if marker.is_empty() || session.is_some() { None } else { receive(&marker) };
        let s = self.state();
        // A host may have started reading in an earlier session.
        if session.is_none_or(|id| s.open.is_some() && s.session == id) {
            Clip::offer_locked(s, c, false, None, relay);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Notice {
    owner: u64,
    copy: u128,
    peer: u64,
    offer: Offer,
}

pub(super) struct Published {
    pub bytes: Vec<u8>,
    copy: u128,
    clip: Clip,
    theirs: Theirs,
}
static CURRENT: Mutex<Weak<Published>> = Mutex::new(Weak::new());

pub(super) fn publish(clip: &Clip, t: &Theirs) -> Option<Arc<Published>> {
    let peer = clip.state().peer?; // Never on a host.
    let offer = t.promise();
    if offer.image.is_none() && offer.count == 0 {
        return None;
    }
    static OWNER: OnceLock<Option<u64>> = OnceLock::new();
    let owner = (*OWNER.get_or_init(|| {
        let id = rand::random();
        local::listen(id).ok().map(|_| id)
    }))?;
    let copy = rand::random();
    let mut bytes = serde_json::to_vec(&Notice { owner, copy, peer, offer }).ok()?;
    bytes.push(0); // GlobalSize can include padding on Windows.
    let p = Arc::new(Published { bytes, copy, clip: clip.clone(), theirs: t.clone() });
    *CURRENT.lock().unwrap() = Arc::downgrade(&p);
    Some(p)
}

fn receive(bytes: &[u8]) -> Option<Relay> {
    if bytes.len() > MOST {
        return None;
    }
    let json = &bytes[..bytes.iter().position(|b| *b == 0)?];
    let Notice { owner, copy, peer, mut offer } = serde_json::from_slice(json).ok()?;
    if offer.text.is_some()
        || offer.drag.is_some()
        || offer.count > ENTRIES
        || offer.image.is_some_and(|n| !(1..=IMAGE_LIMIT).contains(&n) || offer.count > 0)
    {
        return None;
    }
    offer.files = offer.files.iter().take(NAMES).map(|n| clean(n)).collect();
    Some(Relay {
        peer: Some(peer),
        offer,
        read: Box::new(move |want, active| {
            let stream = local::dial(owner).context(ENDED)?;
            let query = serde_json::to_vec(&(copy, want))?;
            send(&stream, &query, &|| false)?;
            Ok(Box::new(Parts { stream, active, left: 0 }))
        }),
    })
}

// One request per local connection. A zero length ends it successfully.
// Losing the connection, even just before the end, fails the paste.
fn send(stream: &local::Stream, bytes: &[u8], again: &dyn Fn() -> bool) -> io::Result<()> {
    local::write(stream, &(bytes.len() as u32).to_le_bytes(), again)?;
    local::write(stream, bytes, again)
}

fn take(mut stream: &local::Stream, active: Option<&Weak<()>>, mut bytes: &mut [u8]) -> io::Result<()> {
    let start = Instant::now();
    while !bytes.is_empty() {
        if active.is_some_and(|a| a.strong_count() == 0) {
            return Err(io::Error::other(CANCELLED));
        }
        // Only the request has a deadline. Get::read detects a stalled source.
        if active.is_none() && start.elapsed() >= REQUEST {
            return Err(io::Error::other(ENDED));
        }
        if local::ready(stream, true) {
            let n = stream.read(bytes)?;
            if n == 0 {
                return Err(io::Error::other(ENDED));
            }
            bytes = &mut bytes[n..];
        }
    }
    Ok(())
}
struct Parts {
    stream: local::Stream,
    active: Weak<()>,
    left: usize,
}
impl Read for Parts {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            let mut size = [0; 4];
            take(&self.stream, Some(&self.active), &mut size)?;
            self.left = u32::from_le_bytes(size) as usize;
            if self.left == u32::MAX as usize {
                return Err(io::Error::other(CANCELLED));
            }
        }
        let n = out.len().min(self.left);
        take(&self.stream, Some(&self.active), &mut out[..n])?;
        self.left -= n;
        Ok(n)
    }
}
fn serve(stream: local::Stream) -> Result<()> {
    let mut size = [0; 4];
    take(&stream, None, &mut size)?;
    let n = u32::from_le_bytes(size) as usize;
    ensure!(n <= 256, "bad request");
    let mut request = vec![0; n];
    take(&stream, None, &mut request)?;
    let (copy, want): (u128, Want) = serde_json::from_slice(&request)?;
    let p = CURRENT.lock().unwrap().upgrade().filter(|p| p.copy == copy).context(ENDED)?;
    ensure!(p.clip.state().given == Some(p.theirs.id), "{ENDED}");
    p.theirs.promise().size(&want)?;
    #[cfg(unix)]
    stream.set_write_timeout(Some(STEP))?;
    let stream = Arc::new(stream);
    let end = stream.clone();
    let mut from = p.clip.onward(&p.theirs, &want, move || local::ready(&end, false))?;
    let mut buf = vec![0; 64 << 10];
    loop {
        match from.read(&mut buf) {
            Ok(n) => {
                send(&stream, &buf[..n], &|| {
                    let s = p.clip.state();
                    // A successful END can arrive before the last bytes are read.
                    s.open.is_some()
                        && s.session == p.theirs.session
                        && s.getting.get(&from.id).is_some_and(|g| matches!(g.ended.as_deref(), None | Some("")))
                })?;
                if n == 0 {
                    return Ok(());
                }
            }
            Err(e) if e.to_string() == CANCELLED => {
                local::write(&stream, &u32::MAX.to_le_bytes(), &|| false)?;
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn accept(stream: local::Stream) {
    // Bound even connections that never send their request.
    static BUSY: std::sync::LazyLock<Arc<()>> = std::sync::LazyLock::new(Arc::default);
    if Arc::strong_count(&BUSY) > TRANSFERS {
        return;
    }
    let active = BUSY.clone();
    let _ = thread::Builder::new().name("clipboard-paste".into()).spawn(move || {
        let _ = serve(stream);
        drop(active);
    });
}

#[cfg(unix)]
mod local {
    use super::*;
    use std::os::fd::AsRawFd;
    pub use std::os::unix::net::UnixStream as Stream;
    #[cfg(target_os = "linux")]
    use std::os::unix::net::{SocketAddr, UnixListener};

    #[cfg(target_os = "linux")]
    fn name(id: u64) -> io::Result<SocketAddr> {
        use std::os::linux::net::SocketAddrExt;
        SocketAddr::from_abstract_name(format!("laminar-copy-{id:016x}"))
    }
    // Exercise the two processes' requests on the Mac with a private socket pair.
    #[cfg(target_os = "macos")]
    pub fn listen(_: u64) -> Result<()> {
        Ok(())
    }
    #[cfg(target_os = "macos")]
    pub fn dial(_: u64) -> Result<Stream> {
        let (a, b) = Stream::pair()?;
        accept(same_user(a)?);
        same_user(b)
    }
    fn same_user(stream: Stream) -> Result<Stream> {
        ensure!(crate::share::trusted(crate::share::peer(&stream)?), "another user");
        stream.set_write_timeout(Some(REQUEST))?;
        Ok(stream)
    }
    #[cfg(target_os = "linux")]
    pub fn listen(id: u64) -> Result<()> {
        let listener = UnixListener::bind_addr(&name(id)?)?;
        thread::Builder::new().name("clipboard-windows".into()).spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                if let Ok(stream) = same_user(stream) {
                    accept(stream);
                }
            }
        })?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    pub fn dial(id: u64) -> Result<Stream> {
        same_user(Stream::connect_addr(&name(id)?)?)
    }
    pub fn write(mut s: &Stream, mut bytes: &[u8], again: &dyn Fn() -> bool) -> io::Result<()> {
        use io::ErrorKind::*;
        while !bytes.is_empty() {
            match s.write(bytes) {
                Ok(0) => return Err(BrokenPipe.into()),
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == Interrupted => continue,
                Err(e) if matches!(e.kind(), WouldBlock | TimedOut) => {}
                Err(e) => return Err(e),
            }
            if !bytes.is_empty() && !again() {
                return Err(BrokenPipe.into());
            }
        }
        Ok(())
    }
    pub fn ready(stream: &Stream, wait: bool) -> bool {
        let mut fd = libc::pollfd { fd: stream.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut fd, 1, if wait { 50 } else { 0 }) > 0 }
    }
}

#[cfg(windows)]
mod local {
    use super::*;
    use crate::share::win::{Listener, Pipe, connect};
    use std::os::windows::{fs::OpenOptionsExt, io::IntoRawHandle};
    use windows_sys::Win32::{Storage::FileSystem::*, System::Pipes::PeekNamedPipe};

    pub type Stream = Pipe;
    fn name(id: u64) -> PathBuf {
        format!(r"\\.\pipe\laminar-copy-{id:016x}").into()
    }
    pub fn listen(id: u64) -> Result<()> {
        let mut listener = Listener::bind(&name(id))?;
        thread::Builder::new().name("clipboard-windows".into()).spawn(move || {
            loop {
                let Ok(mut pipe) = listener.next() else {
                    thread::sleep(STEP);
                    continue;
                };
                pipe.write_timeout = STEP;
                if connect(&pipe) {
                    accept(pipe);
                }
            }
        })?;
        Ok(())
    }
    pub fn dial(id: u64) -> Result<Stream> {
        use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
        let mut options = File::options();
        options
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS);
        let start = Instant::now();
        loop {
            match options.open(name(id)) {
                Ok(file) => return Ok(Pipe { handle: file.into_raw_handle(), write_timeout: REQUEST }),
                Err(e)
                    if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && start.elapsed() < Duration::from_millis(200) =>
                {
                    thread::sleep(Duration::from_millis(2))
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    pub fn write(s: &Stream, bytes: &[u8], again: &dyn Fn() -> bool) -> io::Result<()> {
        s.write_all(bytes, Some(&|| again() && !ready(s, false)))
    }
    pub fn ready(s: &Stream, wait: bool) -> bool {
        let mut n = 0;
        let null = std::ptr::null_mut();
        if unsafe { PeekNamedPipe(s.handle, null, 0, null.cast(), &mut n, null.cast()) } == 0 || n > 0 {
            return true;
        }
        if wait {
            thread::sleep(Duration::from_millis(1));
        }
        false
    }
}
