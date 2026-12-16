//! The viewer decodes on the thread that runs the session, often for
//! 10-50 ms at a time. Read the media socket on its own thread, so arrival
//! times are the network's and a burst cannot overflow the socket buffer
//! during a decode. Late reads look exactly like a slower link.
//!
//! A host does the same for the encoder: a key's arrival is then the
//! network's, and the session thread takes it while a picture is coded
//! (engine beside.rs). The host's pacer sends on the same socket, so a host's
//! reader leaves it non-blocking and waits for it to become readable instead:
//! a full send buffer must still drop a packet, never stall a sender.
use super::clock;
use std::{
    io,
    net::{SocketAddr, UdpSocket},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{self, Receiver},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub struct Datagram {
    pub at: u64,
    pub from: SocketAddr,
    pub bytes: Vec<u8>,
}

pub struct Reader {
    queue: Receiver<Datagram>,
    socket: UdpSocket,
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    wake: Arc<Wake>,
    worker: Option<JoinHandle<()>>,
}

/// Readable while datagrams wait, for run loops that watch a descriptor.
#[cfg(unix)]
struct Wake {
    read: std::os::fd::OwnedFd,
    write: std::os::fd::OwnedFd,
    raised: AtomicBool,
}
#[cfg(unix)]
impl Wake {
    fn new() -> io::Result<Self> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let mut fds = [0; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let [read, write] = fds.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
        for fd in [&read, &write] {
            unsafe {
                libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK);
                libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
            }
        }
        Ok(Self { read, write, raised: false.into() })
    }
    fn raise(&self) {
        use std::os::fd::AsRawFd;
        if !self.raised.swap(true, SeqCst) {
            unsafe { libc::write(self.write.as_raw_fd(), [1u8].as_ptr().cast(), 1) };
        }
    }
    // Lower before draining the queue. A datagram queued afterwards
    // raises it again, so none can wait unannounced.
    fn lower(&self) {
        use std::os::fd::AsRawFd;
        if self.raised.load(SeqCst) {
            let mut b = [0u8; 8];
            unsafe { libc::read(self.read.as_raw_fd(), b.as_mut_ptr().cast(), b.len()) };
            self.raised.store(false, SeqCst);
        }
    }
}

impl Reader {
    pub fn start(socket: UdpSocket, host: bool) -> io::Result<Self> {
        // Bounds how long a stopped reader lingers, not the latency.
        socket.set_read_timeout(Some(Duration::from_millis(50)))?;
        socket.set_nonblocking(host)?;
        let (tx, queue) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        #[cfg(unix)]
        let wake = Arc::new(Wake::new()?);
        let (input, done) = (socket.try_clone()?, stop.clone());
        #[cfg(unix)]
        let signal = wake.clone();
        let worker = thread::Builder::new().name("laminar-reader".into()).spawn(move || {
            #[cfg(target_vendor = "apple")]
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0);
            }
            let mut buf = [0; 2048];
            while !done.load(SeqCst) {
                if host && !readable(&input, 50) {
                    continue;
                }
                match input.recv_from(&mut buf) {
                    #[cfg(test)]
                    Ok((_, from)) if crate::nat::lost(input.local_addr().ok(), from) => {}
                    Ok((n, from)) => {
                        let d = Datagram { at: clock(), from, bytes: buf[..n].to_vec() };
                        if tx.send(d).is_err() {
                            break;
                        }
                        #[cfg(unix)]
                        signal.raise();
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) => {}
                    #[cfg(windows)]
                    // A datagram that bounced (WSAECONNRESET) says nothing.
                    Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                    // UDP errors cannot revoke authenticated consent. Never spin.
                    Err(_) => thread::sleep(Duration::from_millis(1)),
                }
            }
        })?;
        Ok(Self {
            queue,
            socket,
            stop,
            #[cfg(unix)]
            wake,
            worker: Some(worker),
        })
    }
    pub fn next(&self) -> Option<Datagram> {
        if let Ok(d) = self.queue.try_recv() {
            return Some(d);
        }
        #[cfg(unix)]
        self.wake.lower();
        self.queue.try_recv().ok()
    }
    /// Whether the descriptor says datagrams wait (tests).
    #[cfg(unix)]
    #[doc(hidden)]
    pub fn raised(&self) -> bool {
        self.wake.raised.load(SeqCst)
    }
    /// Readable while datagrams wait. It lasts as long as this reader.
    #[cfg(unix)]
    pub fn waiting(&self) -> i32 {
        use std::os::fd::AsRawFd;
        self.wake.read.as_raw_fd()
    }
    #[cfg(all(target_vendor = "apple", not(test)))]
    pub fn read_fd(&self) -> i32 {
        use std::os::fd::AsRawFd;
        unsafe { libc::dup(self.wake.read.as_raw_fd()) }
    }
}
/// Whether the socket has a datagram within `ms` milliseconds.
fn readable(socket: &UdpSocket, ms: i32) -> bool {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let mut p = libc::pollfd { fd: socket.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut p, 1, ms) > 0 }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock;
        let mut p = WinSock::WSAPOLLFD {
            fd: socket.as_raw_socket() as _,
            events: WinSock::POLLRDNORM,
            revents: 0,
        };
        unsafe { WinSock::WSAPoll(&mut p, 1, ms) > 0 }
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let _ = self.socket.set_nonblocking(true);
    }
}
