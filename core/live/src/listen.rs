//! The host's listening sockets: the address it was given (`--bind`), and
//! with `--lan` also each private address of this computer's own Ethernet
//! and Wi-Fi, on the same port. One gate, one vault and one session serve
//! them all, so more addresses never mean more pairing guesses.
//!
//! `--bind auto:PORT` (the Laminar app's sharing engine) listens on this
//! computer itself, and on Tailscale's address while Tailscale runs. Many
//! providers and hotspots hand out the same 100.64.0.0/10 addresses, so the
//! interface must be Tailscale's own ([tailscale]), never the address alone.
//!
//! The set follows the computer: it is checked every two seconds, so
//! Wi-Fi to Ethernet, sleep and a new DHCP lease need no restart. Virtual
//! bridges (Docker, WSL, Hyper-V, VMs) and VPN tunnels are left out even
//! when their addresses are private, and so is anything public.
//!
//! Connections are accepted on a thread of their own: under a flood of
//! connects, accept() waits on the kernel's lock for the listening socket
//! for milliseconds, too long for the streaming thread. That thread only
//! takes accepted connections from a queue, and never waits for it.
use crate::gate::Opener;
use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Asks the host whether it may listen on an interface (by OS index). The
/// Windows host answers by the network's Private or Public mark.
pub type Allow = extern "C" fn(index: u32) -> i32;

#[derive(Default)]
pub struct Listeners {
    main: Option<TcpListener>,
    pub lan: bool,
    /// Follow Tailscale's address too (`--bind auto:PORT`).
    pub tailnet: bool,
    /// The one address an earlier host was set to, kept by the app. While
    /// this computer has it, it stands in for Tailscale's. Once it is gone
    /// (moved, a new address) Tailscale's is followed instead, so nobody has
    /// to come to the computer to change a setting.
    pub kept: Option<Ipv4Addr>,
    pub allow: Option<Allow>,
    extra: Vec<(Ipv4Addr, TcpListener)>,
    checked: Option<Instant>,
    /// The addresses as last read by the watcher thread: reading them takes
    /// milliseconds (more the first time), too long for the streaming thread.
    seen: Option<Arc<Mutex<Option<Vec<Ipv4Addr>>>>>,
    /// Where it listens now, for the sharing page (reach.rs).
    bound: Arc<Mutex<Vec<SocketAddr>>>,
    /// Shared with the accepting thread while there is a main listener.
    shared: Option<Acceptor>,
    /// Accepted while idle, waiting for their first byte (session.rs).
    pub pending: Vec<(TcpStream, Instant, crate::gate::Opener, IpAddr)>,
}

const CHECK: Duration = Duration::from_secs(2);

impl Listeners {
    pub fn is_some(&self) -> bool {
        self.main.is_some()
    }
    pub fn clear(&mut self) {
        self.pending.clear();
        self.main = None;
        self.extra.clear();
        self.checked = None;
        self.publish();
    }
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.main.as_ref().and_then(|l| l.local_addr().ok())
    }
    #[cfg(test)]
    pub fn set(&mut self, listener: TcpListener) {
        self.clear();
        self.main = Some(listener);
        self.publish();
    }
    #[cfg(test)]
    pub fn take(&mut self) -> Option<TcpListener> {
        self.extra.clear();
        let main = self.main.take();
        self.publish();
        main
    }
    /// Binds `address` unless it is already the main listener.
    pub fn bind(&mut self, address: SocketAddr) -> io::Result<()> {
        if self.local_addr() != Some(address) {
            self.clear();
            self.main = Some(TcpListener::bind(address)?);
            self.publish();
        }
        Ok(())
    }
    /// The LAN and Tailscale addresses currently listened on, for logs and tests.
    pub fn lan_addresses(&self) -> Vec<Ipv4Addr> {
        self.extra.iter().map(|(ip, _)| *ip).collect()
    }
    /// Opens and closes those listeners to match this computer's addresses.
    pub fn refresh(&mut self, now: Instant) {
        if !self.lan && !self.tailnet && self.kept.is_none() {
            if !self.extra.is_empty() {
                self.extra.clear();
                self.publish();
            }
            return;
        }
        if self.checked.is_some_and(|t| now < t + CHECK) {
            return;
        }
        let Some(main) = self.local_addr() else { return };
        let seen = self.seen.get_or_insert_with(|| watch(self.lan, self.tailnet, self.kept, self.allow)).clone();
        // Never wait for the watcher: an unread or busy set is taken next call.
        let Some(mut want) = seen.try_lock().ok().and_then(|s| s.clone()) else { return };
        self.checked = Some(now);
        want.retain(|ip| IpAddr::V4(*ip) != main.ip());
        let before = self.lan_addresses();
        self.extra.retain(|(ip, _)| want.contains(ip));
        for ip in want {
            if self.extra.iter().any(|(have, _)| *have == ip) {
                continue;
            }
            // A port taken on one interface is tried again at the next check.
            if let Ok(l) = TcpListener::bind((ip, main.port()))
                && l.set_nonblocking(true).is_ok()
            {
                self.extra.push((ip, l));
            }
        }
        let after = self.lan_addresses();
        if before != after {
            self.publish();
            eprintln!("Also listening on: {after:?}");
        }
    }
    /// Follows where this listens, from any thread.
    pub fn bound(&self) -> Arc<Mutex<Vec<SocketAddr>>> {
        self.bound.clone()
    }
    pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
        if let Some(main) = &self.main {
            main.set_nonblocking(on)?;
        }
        Ok(())
    }
    /// Hands the accepting thread the current listeners, and waits (briefly)
    /// until it has let go of the ones it had, so the same address can be
    /// bound again at once. Connections already accepted stay queued unless
    /// nothing listens any more.
    fn publish(&mut self) {
        if let Ok(mut bound) = self.bound.lock() {
            let all = self.main.iter().chain(self.extra.iter().map(|(_, l)| l));
            *bound = all.filter_map(|l| l.local_addr().ok()).collect();
        }
        let all: Vec<TcpListener> = self
            .main
            .iter()
            .chain(self.extra.iter().map(|(_, l)| l))
            .filter_map(|l| l.try_clone().ok())
            .filter(|l| l.set_nonblocking(true).is_ok())
            .collect();
        if self.shared.is_none() {
            if all.is_empty() {
                return;
            }
            match Shared::start() {
                Ok(shared) => self.shared = Some(Acceptor(shared)),
                Err(e) => {
                    eprintln!("Listener: no accepting thread: {e}");
                    return;
                }
            }
        }
        let shared = self.shared.as_ref().unwrap();
        if self.main.is_none()
            && let Ok(mut q) = shared.queue.lock()
        {
            q.clear();
        }
        shared.hand(all);
    }
    /// The next accepted connection, oldest first, from any listener. Never
    /// waits: WouldBlock when there is none (or the queue is busy).
    pub fn accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
        let Some(shared) = &self.shared else { return Err(ErrorKind::NotConnected.into()) };
        let next = shared.queue.try_lock().ok().and_then(|mut q| q.pop_front());
        next.map(|(s, from, _)| (s, from)).ok_or_else(|| ErrorKind::WouldBlock.into())
    }
}

/// The accepting thread, which ends with this.
struct Acceptor(Arc<Shared>);
impl std::ops::Deref for Acceptor {
    type Target = Shared;
    fn deref(&self) -> &Shared {
        &self.0
    }
}
impl Drop for Acceptor {
    fn drop(&mut self) {
        self.hand(Vec::new());
        self.stopped.store(true, Ordering::SeqCst);
        self.wake();
    }
}

struct Shared {
    /// Accepted, not yet taken by accept().
    queue: Mutex<VecDeque<(TcpStream, SocketAddr, Opener)>>,
    /// Listeners handed over, with their generation; the thread takes them.
    next: Mutex<(u64, Option<Vec<TcpListener>>)>,
    /// The generation the thread holds.
    held: Mutex<u64>,
    released: std::sync::Condvar,
    stopped: AtomicBool,
    /// A datagram here ends the thread's wait at once.
    bell: std::net::UdpSocket,
    #[cfg(test)]
    turns: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    accepted: std::sync::atomic::AtomicUsize,
}
impl Shared {
    fn start() -> io::Result<Arc<Self>> {
        let bell = std::net::UdpSocket::bind("127.0.0.1:0")?;
        bell.set_nonblocking(true)?;
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            next: Mutex::default(),
            held: Mutex::default(),
            released: std::sync::Condvar::new(),
            stopped: AtomicBool::new(false),
            bell: bell.try_clone()?,
            #[cfg(test)]
            turns: Default::default(),
            #[cfg(test)]
            accepted: Default::default(),
        });
        let thread = shared.clone();
        std::thread::Builder::new().name("laminar-accept".into()).spawn(move || accepting(&thread, bell))?;
        Ok(shared)
    }
    fn wake(&self) {
        if let Ok(to) = self.bell.local_addr() {
            let _ = self.bell.send_to(&[0], to);
        }
    }
    /// Gives the thread `all`, and waits until it holds them (and so no
    /// longer the ones before), at most half a second.
    fn hand(&self, all: Vec<TcpListener>) {
        let generation = {
            let Ok(mut next) = self.next.lock() else { return };
            next.0 += 1;
            next.1 = Some(all);
            next.0
        };
        self.wake();
        let Ok(held) = self.held.lock() else { return };
        let _ = self.released.wait_timeout_while(held, Duration::from_millis(500), |h| *h < generation);
    }
}

/// Accepted connections kept for the streaming thread. Past this, the
/// oldest of the new one's kind gives way (see `evict`).
pub const QUEUE: usize = 64;
/// Accepts per listener before the others get a turn.
const TURN: usize = 4;

/// Of waiting connections (kind, address, age), the one to drop so one of
/// `kind` from `ip` fits. Only the same kind gives way while any of it
/// waits, so the local network can't push out Tailscale. Of those, the
/// address with the most waiting (the newcomer counting for its own) loses
/// its oldest, so one busy address can't push out a lone viewer; with every
/// address even, the oldest goes, so silent sockets can't lock viewers out.
pub fn evict<T: Ord + Copy>(waiting: &[(Opener, IpAddr, T)], kind: Opener, ip: IpAddr) -> Option<usize> {
    let same = waiting.iter().any(|w| w.0 == kind);
    // (address, waiting, its oldest): few addresses under a flood, so short.
    let mut by: Vec<(IpAddr, usize, usize)> = Vec::new();
    for (i, w) in waiting.iter().enumerate().filter(|(_, w)| !same || w.0 == kind) {
        match by.iter_mut().find(|b| b.0 == w.1) {
            Some(b) => {
                b.1 += 1;
                if w.2 < waiting[b.2].2 {
                    b.2 = i;
                }
            }
            None => by.push((w.1, 1 + usize::from(w.1 == ip), i)),
        }
    }
    let oldest = by.iter().min_by_key(|b| waiting[b.2].2)?;
    let most = by.iter().max_by_key(|b| b.1)?;
    Some(if most.1 > oldest.1 { most.2 } else { oldest.2 })
}

/// The accepting thread: waits for any listener to be ready, accepts in
/// turns, and queues, until the listeners are dropped.
fn accepting(shared: &Shared, bell: std::net::UdpSocket) {
    let mut all: Vec<TcpListener> = Vec::new();
    loop {
        // New listeners first: the old copies close here, before anything
        // else is accepted on them.
        if let Ok(mut next) = shared.next.lock()
            && let Some(new) = next.1.take()
        {
            all = new;
            if let Ok(mut held) = shared.held.lock() {
                *held = next.0;
            }
            shared.released.notify_all();
        }
        if shared.stopped.load(Ordering::SeqCst) {
            return;
        }
        #[cfg(test)]
        shared.turns.fetch_add(1, Ordering::Relaxed);
        // Woken by a connection, by the bell, or every so often regardless.
        if !wait(&all, &bell, Duration::from_millis(250)) {
            std::thread::sleep(Duration::from_millis(50));
        }
        while bell.recv(&mut [0; 8]).is_ok() {}
        if shared.next.lock().is_ok_and(|n| n.1.is_some()) {
            continue;
        }
        let mut taken = vec![0; all.len()];
        let (mut more, mut failed) = (true, false);
        while more {
            more = false;
            for (l, n) in all.iter().zip(taken.iter_mut()) {
                if *n >= TURN {
                    continue;
                }
                let (s, from) = match l.accept() {
                    Ok(c) => c,
                    Err(e) => {
                        // One listener's error (a reset before accept, a
                        // full descriptor table) mustn't stop the others.
                        failed |= e.kind() != ErrorKind::WouldBlock;
                        *n = TURN;
                        continue;
                    }
                };
                *n += 1;
                more = true;
                let Ok(local) = s.local_addr() else { continue };
                let kind = Opener::of(from.ip(), local.ip());
                let Ok(mut q) = shared.queue.lock() else { return };
                if q.len() >= QUEUE
                    && let Some(i) = evict(&q.iter().enumerate().map(|(i, c)| (c.2, c.1.ip(), i)).collect::<Vec<_>>(), kind, from.ip())
                {
                    q.remove(i);
                }
                q.push_back((s, from, kind));
                #[cfg(test)]
                shared.accepted.fetch_add(1, Ordering::SeqCst);
            }
        }
        // A listener that stays ready but can't accept (out of file
        // descriptors) would otherwise wake this thread at once, forever.
        if failed {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Waits up to `limit` for a connection on any of `all`, or the bell.
/// False when the wait itself failed, so the caller sleeps instead.
#[cfg(unix)]
fn wait(all: &[TcpListener], bell: &std::net::UdpSocket, limit: Duration) -> bool {
    use std::os::fd::AsRawFd;
    let mut fds: Vec<libc::pollfd> = all
        .iter()
        .map(|l| l.as_raw_fd())
        .chain([bell.as_raw_fd()])
        .map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 })
        .collect();
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, limit.as_millis() as i32) >= 0 }
}
#[cfg(windows)]
fn wait(all: &[TcpListener], bell: &std::net::UdpSocket, limit: Duration) -> bool {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{POLLRDNORM, WSAPOLLFD, WSAPoll};
    let mut fds: Vec<WSAPOLLFD> = all
        .iter()
        .map(|l| l.as_raw_socket())
        .chain([bell.as_raw_socket()])
        .map(|fd| WSAPOLLFD { fd: fd as _, events: POLLRDNORM as _, revents: 0 })
        .collect();
    unsafe { WSAPoll(fds.as_mut_ptr(), fds.len() as _, limit.as_millis() as i32) >= 0 }
}

/// Reads this computer's LAN addresses every [CHECK] on a thread of its
/// own, until the listeners are dropped.
fn watch(
    lan: bool,
    tailnet: bool,
    kept: Option<Ipv4Addr>,
    allow: Option<Allow>,
) -> Arc<Mutex<Option<Vec<Ipv4Addr>>>> {
    let seen = Arc::new(Mutex::new(None));
    let weak = Arc::downgrade(&seen);
    let _ = std::thread::Builder::new().name("lan-addresses".into()).spawn(move || {
        while let Some(seen) = weak.upgrade() {
            let mut ips = match kept {
                Some(ip) if present(ip) => vec![ip],
                Some(_) => tailnet_addresses(),
                None if tailnet => tailnet_addresses(),
                None => Vec::new(),
            };
            if lan {
                ips.extend(lan_addresses(allow));
                ips.sort();
                ips.dedup();
            }
            if let Ok(mut s) = seen.lock() {
                *s = Some(ips);
            }
            drop(seen);
            std::thread::sleep(CHECK);
        }
    });
    seen
}

/// Whether this computer has the address now.
pub fn present(ip: Ipv4Addr) -> bool {
    let all = if_addrs::get_if_addrs().unwrap_or_default();
    all.iter().any(|i| i.is_oper_up() && i.ip() == IpAddr::V4(ip))
}

pub(crate) fn lan_interface(i: &if_addrs::Interface) -> bool {
    i.is_oper_up() && !i.is_loopback() && !i.is_p2p && physical(&i.name, i.index)
}

/// Private IPv4 addresses on this computer's own Ethernet and Wi-Fi.
pub fn lan_addresses(allow: Option<Allow>) -> Vec<Ipv4Addr> {
    let mut ips: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(lan_interface)
        .filter_map(|i| match i.ip() {
            IpAddr::V4(ip) if lan_ip(ip) => {
                let allowed = match (allow, i.index) {
                    (Some(f), Some(index)) => f(index) != 0,
                    (Some(_), None) => false,
                    (None, _) => true,
                };
                allowed.then_some(ip)
            }
            _ => None,
        })
        .collect();
    ips.sort();
    ips.dedup();
    ips
}

/// This computer's Tailscale addresses (100.64.0.0/10), while it runs.
pub fn tailnet_addresses() -> Vec<Ipv4Addr> {
    let all: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i.is_oper_up())
        .map(|i| (i.name.clone(), i.index, i.ip()))
        .collect();
    tailnet_of(&all, tailscale)
}

type Interface = (String, Option<u32>, IpAddr);

fn tailnet_of(
    all: &[Interface],
    tailscale: impl Fn(&str, Option<u32>, &[IpAddr]) -> bool,
) -> Vec<Ipv4Addr> {
    let mut ips: Vec<_> = all
        .iter()
        .filter_map(|(name, index, ip)| match ip {
            IpAddr::V4(v) if shared_ip(*v) => {
                let own: Vec<_> = all.iter().filter(|i| i.0 == *name).map(|i| i.2).collect();
                tailscale(name, *index, &own).then_some(*v)
            }
            _ => None,
        })
        .collect();
    ips.sort();
    ips.dedup();
    ips
}

/// 100.64.0.0/10: Tailscale's, and any provider's behind its own NAT.
fn shared_ip(ip: Ipv4Addr) -> bool {
    ip.octets()[0] == 100 && ip.octets()[1] & 0xC0 == 64
}

/// Whether an interface is Tailscale's own: a tunnel with an address from
/// Tailscale's own IPv6 range, which other VPNs' tunnels don't have. A tailnet
/// with IPv6 switched off gives none. Then a Mac's tunnel is known by the
/// route to Tailscale's DNS address, and Linux's by its name, which only root
/// can give.
#[cfg(unix)]
fn tailscale(name: &str, _index: Option<u32>, own: &[IpAddr]) -> bool {
    let tunnel = if cfg!(target_vendor = "apple") { "utun" } else { "tailscale" };
    if !name.starts_with(tunnel) {
        return false;
    }
    if own.iter().any(|ip| matches!(ip, IpAddr::V6(v) if v.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0])) {
        return true;
    }
    #[cfg(target_vendor = "apple")]
    return _index.is_some() && dns_route(&routes()) == _index;
    #[cfg(not(target_vendor = "apple"))]
    return name == "tailscale0";
}
/// This Mac's IPv4 routes, as the system lists them. Empty if it won't say.
#[cfg(target_vendor = "apple")]
fn routes() -> Vec<u8> {
    let mut what = [libc::CTL_NET, libc::PF_ROUTE, 0, libc::AF_INET, libc::NET_RT_DUMP, 0];
    let mut read = |to: *mut libc::c_void, size: &mut usize| unsafe {
        libc::sysctl(what.as_mut_ptr(), 6, to, size, std::ptr::null_mut(), 0) == 0
    };
    let mut size = 0;
    if !read(std::ptr::null_mut(), &mut size) {
        return Vec::new();
    }
    size += 4096; // routes added in between
    let mut all = vec![0; size];
    if !read(all.as_mut_ptr().cast(), &mut size) {
        return Vec::new();
    }
    all.truncate(size);
    all
}
/// The interface that Tailscale's DNS address, 100.100.100.100, has a route of
/// its own to. Tailscale sets that route on every tailnet. A wider route that
/// happens to cover the address, or an entry the system made from one while
/// something used it, doesn't count.
/// Read from Tailscale's source and seen on a tailnet with IPv6 on, never yet
/// on one without: if such a Mac isn't recognised, look here first
/// (`netstat -rn -f inet` lists the routes).
/// The route message header from <net/route.h>. The libc crate has it for
/// macOS only, and the iPhone's system lays it out the same.
#[cfg(target_vendor = "apple")]
#[repr(C)]
#[derive(Clone, Copy)]
struct RouteHeader {
    rtm_msglen: u16,
    rtm_version: u8,
    rtm_type: u8,
    rtm_index: u16,
    rtm_flags: i32,
    rtm_addrs: i32,
    rtm_pid: i32,
    rtm_seq: i32,
    rtm_errno: i32,
    rtm_use: i32,
    rtm_inits: u32,
    rtm_rmx: [u32; 14],
}
#[cfg(target_vendor = "apple")]
fn dns_route(mut all: &[u8]) -> Option<u32> {
    const HEADER: usize = size_of::<RouteHeader>();
    const CLONED: i32 = 0x20000; // RTF_WASCLONED
    let address = |a: &[u8]| a.get(4..8).map(|b| [b[0], b[1], b[2], b[3]]);
    while all.len() >= HEADER {
        // SAFETY: that many bytes are there, and any bytes are a valid header.
        let h: RouteHeader = unsafe { std::ptr::read_unaligned(all.as_ptr().cast()) };
        let one = all.get(HEADER..h.rtm_msglen as usize)?;
        all = &all[h.rtm_msglen as usize..];
        // Destination, gateway and netmask, each only if its bit is set.
        let mut at = 0;
        let mut part = |bit: i32| {
            if h.rtm_addrs & bit == 0 {
                return None;
            }
            let length = *one.get(at)? as usize;
            let a = one.get(at..at + length);
            at += length.max(1).next_multiple_of(4);
            a
        };
        let to = part(1).and_then(address);
        part(2);
        // A route to a single address may come without a mask.
        let single = h.rtm_addrs & 4 == 0 || part(4).and_then(address) == Some([255; 4]);
        if to == Some([100; 4]) && single && h.rtm_flags & CLONED == 0 {
            return Some(h.rtm_index as u32);
        }
    }
    None
}
/// On Windows the adapter's description, which its driver sets ("Tailscale
/// Tunnel"); a user can't rename it, unlike the connection.
#[cfg(windows)]
fn tailscale(_: &str, index: Option<u32>, _: &[IpAddr]) -> bool {
    index.and_then(row).is_some_and(|row| {
        let end = row.Description.iter().position(|c| *c == 0).unwrap_or(row.Description.len());
        tailscale_adapter(
            &String::from_utf16_lossy(&row.Description[..end]),
            row.InterfaceAndOperStatusFlags._bitfield & 1 != 0,
        )
    })
}
#[cfg(any(windows, test))]
fn tailscale_adapter(description: &str, hardware: bool) -> bool {
    !hardware && (description == "Tailscale Tunnel" || description.starts_with("Tailscale Tunnel #"))
}
#[cfg(windows)]
pub(crate) fn row(index: u32) -> Option<windows_sys::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetIfEntry2, MIB_IF_ROW2};
    let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
    row.InterfaceIndex = index;
    (unsafe { GetIfEntry2(&mut row) } == 0).then_some(row)
}

/// RFC 1918 only: never public, loopback, link-local or the tailnet's
/// 100.64/10 (the main listener already covers a tailnet address).
pub fn lan_ip(ip: Ipv4Addr) -> bool {
    ip.is_private()
}

/// Real Ethernet or Wi-Fi hardware, not a bridge, VM switch or tunnel.
#[cfg(target_os = "linux")]
pub(crate) fn physical(name: &str, _: Option<u32>) -> bool {
    // Hardware NICs have a bus device; docker0, veth*, br-*, virbr*,
    // tailscale0, wg*, and WSL's own bridges do not.
    let base = std::path::Path::new("/sys/class/net").join(name);
    base.join("device").exists() && !base.join("bridge").exists()
}
#[cfg(target_vendor = "apple")]
pub(crate) fn physical(name: &str, _: Option<u32>) -> bool {
    // en* are the built-in and USB/Thunderbolt Ethernet and Wi-Fi ports.
    // bridge*, vmenet*, utun*, awdl*, llw*, anpi* and ap* are not.
    name.starts_with("en") && name[2..].chars().all(|c| c.is_ascii_digit())
}
#[cfg(windows)]
pub(crate) fn physical(_: &str, index: Option<u32>) -> bool {
    let Some(row) = index.and_then(row) else { return false };
    // HardwareInterface excludes Hyper-V/WSL vEthernet, VPN and Tailscale
    // adapters; then only Ethernet (6) and Wi-Fi (71).
    let hardware = row.InterfaceAndOperStatusFlags._bitfield & 1 != 0;
    hardware && matches!(row.Type, 6 | 71)
}
#[cfg(not(any(target_os = "linux", target_vendor = "apple", windows)))]
pub(crate) fn physical(_: &str, _: Option<u32>) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_private_addresses_count() {
        assert!(lan_ip("192.168.1.20".parse().unwrap()));
        assert!(lan_ip("10.0.0.5".parse().unwrap()));
        assert!(lan_ip("172.20.1.1".parse().unwrap()));
        for ip in ["100.64.0.12", "8.8.8.8", "169.254.1.1", "127.0.0.1", "172.32.0.1"] {
            assert!(!lan_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    /// Ordinary Wi-Fi, a hotspot or another VPN with an address from
    /// Tailscale's range is not Tailscale.
    #[cfg(unix)]
    #[test]
    fn only_tailscales_own_tunnel_counts() {
        let tunnel = if cfg!(target_vendor = "apple") { "utun4" } else { "tailscale0" };
        let i = |name: &str, ip: &str| (name.to_string(), Some(1), ip.parse().unwrap());
        let own = "fd7a:115c:a1e0::1:2";
        let of = |all: &[Interface]| tailnet_of(all, tailscale);
        for wifi in ["en0", "eth0", "wlan0", "bridge100", "ppp0"] {
            assert!(of(&[i(wifi, "100.64.72.9")]).is_empty(), "{wifi}");
            assert!(of(&[i(wifi, "100.64.72.9"), i(wifi, own)]).is_empty(), "{wifi}");
        }
        // Another VPN's tunnel, also while Tailscale runs beside it.
        let other = if cfg!(target_vendor = "apple") { "utun9" } else { "tailscale1" };
        assert!(of(&[i(other, "100.64.72.9"), i(other, "fd00::1")]).is_empty());
        let all = [
            i("en0", "100.64.72.9"),
            i(other, "100.64.80.1"),
            i(tunnel, "100.64.0.12"),
            i(tunnel, own),
        ];
        assert_eq!(of(&all), ["100.64.0.12".parse::<Ipv4Addr>().unwrap()]);
        assert!(of(&[i(tunnel, "10.0.0.2"), i(tunnel, own)]).is_empty());
    }

    /// A tailnet with IPv6 switched off.
    #[cfg(all(unix, not(target_vendor = "apple")))]
    #[test]
    fn tailscales_tunnel_counts_without_ipv6() {
        assert!(tailscale("tailscale0", None, &[]));
        assert!(!tailscale("tailscale1", None, &[]) && !tailscale("wg0", None, &[]));
    }
    #[cfg(target_vendor = "apple")]
    #[test]
    fn tailscales_tunnel_counts_without_ipv6() {
        // One message as the system writes it: header, then the addresses.
        let route = |to: [u8; 4], mask: Option<&[u8]>, index: u16, flags: i32| {
            let mut h: RouteHeader = unsafe { std::mem::zeroed() };
            let mut rest = vec![16, 2, 0, 0, to[0], to[1], to[2], to[3], 0, 0, 0, 0, 0, 0, 0, 0];
            rest.extend([20, 18, index as u8, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            if let Some(m) = mask {
                rest.extend(m);
                rest.resize(rest.len().next_multiple_of(4), 0);
            }
            h.rtm_addrs = if mask.is_some() { 7 } else { 3 };
            (h.rtm_index, h.rtm_flags) = (index, flags);
            h.rtm_msglen = (size_of_val(&h) + rest.len()) as u16;
            let h = unsafe { std::slice::from_raw_parts((&raw const h).cast::<u8>(), size_of_val(&h)) };
            [h, &rest].concat()
        };
        let single = [8, 0, 0, 0, 255, 255, 255, 255];
        let other = route([0; 4], Some(&[0]), 12, 0);
        let wide = route([100, 64, 0, 0], Some(&[6, 0, 0, 0, 255, 192]), 30, 0);
        let own = route([100; 4], Some(&single), 22, 0);
        assert_eq!(dns_route(&[other.clone(), wide.clone(), own.clone()].concat()), Some(22));
        assert_eq!(dns_route(&route([100; 4], None, 22, 4)), Some(22));
        // Another VPN that routes the whole range, also while something asks
        // for that one address through it.
        let made = route([100; 4], None, 30, 0x20004);
        assert_eq!(dns_route(&[other, wide, made].concat()), None);
        assert_eq!(dns_route(&own[..own.len() - 1]), None);
        assert_eq!(dns_route(&[]), None);
        // This Mac, if Tailscale runs with IPv6 on: both ways find the same tunnel.
        for i in if_addrs::get_if_addrs().unwrap_or_default() {
            if matches!(i.ip(), IpAddr::V6(v) if v.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0]) && i.is_oper_up() {
                assert_eq!(dns_route(&routes()), i.index);
                assert!(tailscale(&i.name, i.index, &[]));
            }
        }
    }

    #[test]
    fn a_windows_adapter_is_known_by_its_driver() {
        assert!(tailscale_adapter("Tailscale Tunnel", false));
        assert!(tailscale_adapter("Tailscale Tunnel #2", false));
        assert!(!tailscale_adapter("Tailscale Tunnel", true));
        for other in ["Intel(R) Wi-Fi 7 BE200", "WireGuard Tunnel", "Tailscaled Wi-Fi", ""] {
            assert!(!tailscale_adapter(other, false), "{other}");
        }
    }

    /// What this computer has now: the same rule as the system's own list.
    #[test]
    fn tailnet_addresses_are_in_the_range() {
        assert!(tailnet_addresses().into_iter().all(shared_ip));
    }

    /// `--bind auto:PORT` without --lan: nothing but this computer itself
    /// and Tailscale.
    #[test]
    fn automatic_adds_only_tailscale() -> anyhow::Result<()> {
        let mut l = Listeners { tailnet: true, ..Default::default() };
        l.bind("127.0.0.1:0".parse()?)?;
        l.seen = Some(Arc::new(Mutex::new(Some(vec!["127.0.0.1".parse()?]))));
        l.refresh(Instant::now());
        assert!(l.lan_addresses().is_empty()); // the main listener's own
        l.clear();
        l.seen = None;
        l.bind("127.0.0.1:0".parse()?)?;
        let until = Instant::now() + Duration::from_secs(5);
        while l.checked.is_none() && Instant::now() < until {
            l.refresh(Instant::now());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(l.lan_addresses(), tailnet_addresses());
        let bound = l.bound();
        assert_eq!(bound.lock().unwrap().len(), 1 + tailnet_addresses().len());
        l.clear();
        assert!(bound.lock().unwrap().is_empty());
        Ok(())
    }

    /// An address kept from an earlier host: that one alone while this
    /// computer has it, Tailscale's once it is gone.
    #[test]
    fn a_kept_address_that_is_gone_gives_way_to_tailscale() -> anyhow::Result<()> {
        let listening = |kept: Ipv4Addr| -> anyhow::Result<Vec<Ipv4Addr>> {
            let mut l = Listeners { kept: Some(kept), ..Default::default() };
            l.bind("127.0.0.1:0".parse()?)?;
            let until = Instant::now() + Duration::from_secs(5);
            while l.checked.is_none() && Instant::now() < until {
                l.refresh(Instant::now());
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(l.lan_addresses())
        };
        assert_eq!(listening("192.0.2.1".parse()?)?, tailnet_addresses()); // nobody's
        for ip in lan_addresses(None).into_iter().chain(tailnet_addresses()) {
            assert_eq!(listening(ip)?, [ip]);
        }
        Ok(())
    }

    #[test]
    fn off_listens_on_the_given_address_only() -> anyhow::Result<()> {
        let mut l = Listeners::default();
        l.bind("127.0.0.1:0".parse()?)?;
        l.refresh(Instant::now());
        assert!(l.lan_addresses().is_empty());
        Ok(())
    }

    #[test]
    fn the_host_can_refuse_every_interface() -> anyhow::Result<()> {
        extern "C" fn never(_: u32) -> i32 {
            0
        }
        let mut l = Listeners { lan: true, allow: Some(never), ..Default::default() };
        l.bind("127.0.0.1:0".parse()?)?;
        l.refresh(Instant::now());
        assert!(l.lan_addresses().is_empty());
        Ok(())
    }

    /// On a machine with a real LAN address, --lan adds a listener there on
    /// the same port, and a connection to it arrives through accept().
    #[test]
    fn a_real_lan_address_is_listened_on() -> anyhow::Result<()> {
        let Some(ip) = lan_addresses(None).into_iter().next() else {
            eprintln!("no Ethernet or Wi-Fi address here; skipped");
            return Ok(());
        };
        let mut l = Listeners { lan: true, ..Default::default() };
        // The port is picked on loopback; under a full parallel run another
        // test's socket may already hold it on the LAN address. Then the LAN
        // listener waits for the next check, so try a fresh port instead.
        for _ in 0..5 {
            l.clear();
            l.bind("127.0.0.1:0".parse()?)?;
            l.set_nonblocking(true)?;
            // The watcher thread's first read can be slow on a loaded machine.
            let until = Instant::now() + Duration::from_secs(5);
            while !l.lan_addresses().contains(&ip) && Instant::now() < until {
                l.checked = None;
                l.refresh(Instant::now());
                std::thread::sleep(Duration::from_millis(20));
            }
            if l.lan_addresses().contains(&ip) {
                break;
            }
        }
        let port = l.local_addr().unwrap().port();
        assert!(l.lan_addresses().contains(&ip));
        let _c = TcpStream::connect((ip, port))?;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match l.accept() {
                Ok((s, _)) => {
                    assert_eq!(s.local_addr()?.ip(), IpAddr::V4(ip));
                    return Ok(());
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    #[test]
    fn a_flood_on_one_listener_keeps_no_one_out() -> anyhow::Result<()> {
        // More connections on one listener than the queue holds: the oldest
        // give way, and a viewer who dials last still gets through.
        let mut l = Listeners::default();
        l.bind("127.0.0.1:0".parse()?)?;
        let busy =
            TcpListener::bind("127.0.0.2:0").or_else(|_| TcpListener::bind("127.0.0.1:0"))?;
        let flood = busy.local_addr()?;
        l.extra.push((Ipv4Addr::new(127, 0, 0, 2), busy));
        l.publish();
        // Each step waits for the accepting thread, however late it runs.
        let accepted = |n| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while l.shared.as_ref().unwrap().accepted.load(Ordering::SeqCst) < n {
                assert!(Instant::now() < deadline, "{n} never accepted");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let _queued: Vec<_> = (0..QUEUE + 40).map(|_| TcpStream::connect(flood).unwrap()).collect();
        accepted(QUEUE + 40);
        let main = l.local_addr().unwrap();
        let _viewer = TcpStream::connect(main)?;
        accepted(QUEUE + 41);
        let (mut reached, mut taken) = (false, 0);
        while let Ok((s, _)) = l.accept() {
            taken += 1;
            reached |= s.local_addr()? == main;
        }
        assert!(reached, "the viewer got through");
        assert_eq!(taken, QUEUE);
        Ok(())
    }

    #[test]
    fn the_oldest_of_the_same_kind_gives_way() {
        use Opener::{Local, Tailnet};
        let ip = |n| IpAddr::from([10, 0, 0, n]);
        let waiting = [(Local, ip(1), 3), (Tailnet, ip(2), 1), (Local, ip(3), 2), (Tailnet, ip(4), 0)];
        assert_eq!(evict(&waiting, Local, ip(9)), Some(2));
        assert_eq!(evict(&waiting, Tailnet, ip(9)), Some(3));
        assert_eq!(evict(&[(Local, ip(1), 5), (Local, ip(2), 4)], Tailnet, ip(9)), Some(1));
        assert_eq!(evict::<u8>(&[], Local, ip(9)), None);
    }

    // A lone viewer's dial outlasts a flood from one other address, even
    // when it is the oldest waiting: the flooder's oldest goes instead.
    #[test]
    fn the_busiest_address_gives_way() {
        use Opener::Local;
        let ip = |n| IpAddr::from([10, 0, 0, n]);
        let mut waiting = vec![(Local, ip(1), 0)];
        waiting.extend((1..64).map(|t| (Local, ip(2), t)));
        assert_eq!(evict(&waiting, Local, ip(2)), Some(1));
        assert_eq!(evict(&waiting, Local, ip(3)), Some(1));
        // Even: the oldest.
        assert_eq!(evict(&[(Local, ip(1), 0), (Local, ip(2), 1)], Local, ip(3)), Some(0));
    }

    #[test]
    fn the_same_address_binds_again_at_once() -> anyhow::Result<()> {
        // A host back from rendezvous, or a LAN address that drops and
        // returns: the accepting thread has let go of the old socket.
        let mut l = Listeners::default();
        l.bind("127.0.0.1:0".parse()?)?;
        let addr = l.local_addr().unwrap();
        for _ in 0..20 {
            l.clear();
            l.bind(addr)?;
        }
        drop(l);
        Listeners::default().bind(addr)?;
        Ok(())
    }

    /// A listener that stays ready but can't accept (Linux: out of file
    /// descriptors, or shut down as here) must not keep the thread busy.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_listener_that_fails_does_not_spin() -> anyhow::Result<()> {
        use std::os::fd::AsRawFd;
        let mut l = Listeners::default();
        l.bind("127.0.0.1:0".parse()?)?;
        let fd = l.main.as_ref().unwrap().as_raw_fd();
        assert_eq!(unsafe { libc::shutdown(fd, libc::SHUT_RD) }, 0);
        let shared = l.shared.as_ref().unwrap().0.clone();
        let before = shared.turns.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(500));
        let turns = shared.turns.load(Ordering::Relaxed) - before;
        assert!(turns < 30, "{turns} turns in 500 ms");
        Ok(())
    }

    #[test]
    fn replaced_listeners_stop_accepting() -> anyhow::Result<()> {
        // A test or a rebind takes the socket away: the old thread must
        // not take the next connection into a queue nobody reads.
        let mut l = Listeners::default();
        l.bind("127.0.0.1:0".parse()?)?;
        let main = l.take().unwrap();
        let addr = main.local_addr()?;
        let _c = TcpStream::connect(addr)?;
        std::thread::sleep(Duration::from_millis(100));
        main.set_nonblocking(false)?;
        main.accept()?;
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn the_route_header_matches_the_system() {
    assert_eq!(size_of::<RouteHeader>(), size_of::<libc::rt_msghdr>());
    assert_eq!(std::mem::offset_of!(RouteHeader, rtm_flags), std::mem::offset_of!(libc::rt_msghdr, rtm_flags));
    assert_eq!(std::mem::offset_of!(RouteHeader, rtm_addrs), std::mem::offset_of!(libc::rt_msghdr, rtm_addrs));
}
