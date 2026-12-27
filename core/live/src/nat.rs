//! Loopback-only NAT fixture for the production signalling, ICE, DTLS and
//! channel drivers. Synthetic public addresses never reach the OS. Each NAT
//! binding owns an actual exterior UDP port, with filtering per binding.
use crate::{Live, Settings, ice};
use anyhow::Result;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ffi::{CStr, c_char},
    io::{self, ErrorKind},
    net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket as Socket},
    ops::Deref,
    sync::{
        Mutex,
        atomic::{AtomicU16, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
/// The fake server's port. Its second STUN port is the next one up.
static SERVICE: AtomicU16 = AtomicU16::new(0);
/// The logical address that owns each exterior port. The system picks the
/// ports, so tests in other worktrees can run at the same time.
static EXTERIOR: Mutex<BTreeMap<u16, u8>> = Mutex::new(BTreeMap::new());

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Independent,
    Address,
    Symmetric,
}
impl Kind {
    fn accepts(self, dst: SocketAddr, src: SocketAddr) -> bool {
        match self {
            Self::Independent => true,
            Self::Address => dst.ip() == src.ip(),
            Self::Symmetric => dst == src,
        }
    }
}
thread_local! { static NETWORK: Cell<Option<(Kind,u8)>> = const { Cell::new(None) }; }
struct Nat {
    kind: Kind,
    side: u8,
    bindings: RefCell<Vec<(SocketAddr, Socket)>>,
}
fn exterior(port: u16) -> Option<SocketAddr> {
    EXTERIOR.lock().unwrap().get(&port).map(|side| ([198, 51, 100, *side], port).into())
}
impl Nat {
    fn send(&self, bytes: &[u8], to: SocketAddr) -> io::Result<usize> {
        // There is no shared LAN. Only the fake server and exterior ports
        // are routable. STUN and the other NAT have distinct logical IPs.
        let service = SERVICE.load(Relaxed);
        if !(to.ip() == LOCAL && (service..=service + 1).contains(&to.port())
            || Some(to) == exterior(to.port()))
        {
            return Ok(bytes.len());
        }
        let mut bindings = self.bindings.borrow_mut();
        if let Some((_, s)) = bindings.iter().find(|(dst, _)| self.kind.accepts(*dst, to)) {
            return s.send_to(bytes, (LOCAL, to.port()));
        }
        let s = Socket::bind((LOCAL, 0))?;
        EXTERIOR.lock().unwrap().insert(s.local_addr()?.port(), self.side);
        s.set_nonblocking(true)?;
        let n = s.send_to(bytes, (LOCAL, to.port()))?;
        bindings.push((to, s));
        Ok(n)
    }
    fn recv(&self, buf: &mut [u8], blocking: bool) -> io::Result<(usize, SocketAddr)> {
        let start = Instant::now();
        loop {
            for (dst, s) in self.bindings.borrow().iter() {
                if let Ok((n, mut from)) = s.recv_from(buf) {
                    from = exterior(from.port()).unwrap_or(from);
                    if self.kind.accepts(*dst, from) {
                        return Ok((n, from));
                    }
                }
            }
            if !blocking || start.elapsed() >= Duration::from_millis(450) {
                return Err(ErrorKind::WouldBlock.into());
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
}

thread_local! {
    /// The outage group of sockets bound on this thread (see cut).
    pub(crate) static GROUP: Cell<Option<u32>> = const { Cell::new(None) };
}
static PORTS: Mutex<BTreeMap<u16, u32>> = Mutex::new(BTreeMap::new());
static CUT: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// Count a local port in this thread's outage group.
pub(crate) fn join(port: u16) {
    if let Some(g) = GROUP.get() {
        PORTS.lock().unwrap().insert(port, g);
    }
}
/// Take a port out of its outage group (a listener reachable again first).
pub(crate) fn leave(port: u16) {
    PORTS.lock().unwrap().remove(&port);
}
/// An outage for every socket of group `g`: datagrams to or from them are
/// lost and dials to its listeners time out, until cut(g, false).
pub(crate) fn cut(g: u32, on: bool) {
    let mut cut = CUT.lock().unwrap();
    cut.retain(|c| *c != g);
    if on {
        cut.push(g);
    }
}
pub(crate) fn is_cut(port: u16) -> bool {
    let g = PORTS.lock().unwrap().get(&port).copied();
    g.is_some_and(|g| CUT.lock().unwrap().contains(&g))
}
/// A poor link for a group: `loss` of sent datagrams dropped at random,
/// and at most `bps` bits a second, the rest dropped (a policer).
struct Impair {
    loss: f64,
    bps: u64,
    tokens: f64,
    at: Option<Instant>,
}
static IMPAIR: Mutex<BTreeMap<u32, Impair>> = Mutex::new(BTreeMap::new());
pub(crate) fn impair(g: u32, loss: f64, bps: u64) {
    IMPAIR.lock().unwrap().insert(g, Impair { loss, bps, tokens: 0., at: None });
}
/// A datagram of `len` bytes sent between these two is lost: an outage, or
/// the group's poor link.
pub(crate) fn dropped(local: Option<SocketAddr>, other: SocketAddr, len: usize) -> bool {
    if lost(local, other) {
        return true;
    }
    let ports = PORTS.lock().unwrap();
    let g = local.and_then(|l| ports.get(&l.port()).copied()).or_else(|| ports.get(&other.port()).copied());
    drop(ports);
    let Some(g) = g else { return false };
    let mut all = IMPAIR.lock().unwrap();
    let Some(i) = all.get_mut(&g) else { return false };
    if i.loss > 0. && rand::random::<f64>() < i.loss {
        return true;
    }
    if i.bps > 0 {
        let now = Instant::now();
        let burst = i.bps as f64 / 8. * 0.05; // 50 ms of bytes
        i.tokens = match i.at {
            Some(t) => (i.tokens + now.duration_since(t).as_secs_f64() * i.bps as f64 / 8.).min(burst),
            None => burst,
        };
        i.at = Some(now);
        if i.tokens < len as f64 {
            return true;
        }
        i.tokens -= len as f64;
    }
    false
}
/// A datagram between these two is lost to an outage.
pub(crate) fn lost(local: Option<SocketAddr>, other: SocketAddr) -> bool {
    is_cut(other.port()) || local.is_some_and(|l| is_cut(l.port()))
}

#[test]
fn a_port_from_an_outage_works_for_the_next_test() -> Result<()> {
    let group = 990_001;
    GROUP.set(Some(group));
    let old = UdpSocket::bind("127.0.0.1:0")?;
    let port = old.local_addr()?.port();
    cut(group, true);
    assert!(is_cut(port));
    drop(old);
    assert!(!is_cut(port));
    cut(group, false);
    Ok(())
}

#[path = "../../../tests/conform/linux.rs"]
mod conform;

pub struct UdpSocket {
    lan: Option<RefCell<Box<conform::Lan>>>,
    inner: Socket,
    nat: Option<Nat>,
    blocking: Cell<bool>,
}
impl Deref for UdpSocket {
    type Target = Socket;
    fn deref(&self) -> &Socket {
        &self.inner
    }
}
/// The system gives the port to another test soon, and that one isn't cut off.
impl Drop for UdpSocket {
    fn drop(&mut self) {
        if let Ok(a) = self.inner.local_addr() {
            leave(a.port());
        }
    }
}
impl UdpSocket {
    pub fn bind(addr: impl std::net::ToSocketAddrs) -> io::Result<Self> {
        let nat =
            NETWORK.get().map(|(kind, side)| Nat { kind, side, bindings: Default::default() });
        let lan = conform::PROFILE.take().map(RefCell::new);
        let inner = Socket::bind(addr)?;
        join(inner.local_addr()?.port());
        Ok(Self { inner, nat, lan, blocking: Cell::new(true) })
    }
    pub fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
        self.blocking.set(!enabled);
        self.inner.set_nonblocking(enabled)
    }
    pub fn send_to(&self, b: &[u8], to: SocketAddr) -> io::Result<usize> {
        if dropped(self.inner.local_addr().ok(), to, b.len()) {
            return Ok(b.len());
        }
        match &self.nat {
            None if let Some(lan) = &self.lan => lan.borrow_mut().send(&self.inner, b, to),
            None => self.inner.send_to(b, to),
            Some(nat) => nat.send(b, to),
        }
    }
    pub fn recv_from(&self, b: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        loop {
            let got = match &self.nat {
                None if let Some(lan) = &self.lan => lan.borrow_mut().recv(&self.inner, b),
                None => self.inner.recv_from(b),
                Some(nat) => nat.recv(b, self.blocking.get()),
            };
            match got {
                Ok((_, from)) if lost(self.inner.local_addr().ok(), from) => continue,
                other => return other,
            }
        }
    }
}

#[derive(Default)]
struct Panel {
    id: String,
    code: String,
    words: String,
    approved: bool,
    decline: bool,
}
static PANEL: Mutex<Panel> = Mutex::new(Panel {
    id: String::new(),
    code: String::new(),
    words: String::new(),
    approved: false,
    decline: false,
});
extern "C" fn prompt(event: i32, value: *const c_char, _: u32) -> i32 {
    let value = unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned();
    let mut p = PANEL.lock().unwrap();
    match event {
        4 => p.id = value,
        1 => p.code = value,
        2 if p.words.is_empty() => p.words = value,
        2 => {
            p.approved = !p.decline && value == p.words && value.split_whitespace().count() == 6;
            return i32::from(p.approved);
        }
        _ => (),
    }
    1
}

fn trial(saved: &mut [Settings; 2], kinds: Option<[Kind; 2]>) -> Result<([String; 2], Duration)> {
    let [host, viewer] = saved;
    let pairing = viewer.length == 0;
    thread::scope(|scope| {
        let run = |s: &mut Settings, host: bool| {
            let mut live = Live::new(host);
            live.gate.ui.prompt = Some(prompt);
            live.gate.requested = host && pairing;
            if host && !pairing {
                // Bound a missed registration in a failing test, too.
                live.gate.expires = Some(Instant::now() + Duration::from_secs(10));
            }
            NETWORK.set(kinds.map(|k| if host { (k[0], 1) } else { (k[1], 2) }));
            let (id, code) = if host || s.length != 0 {
                ("unused".to_owned(), String::new())
            } else {
                let panel = PANEL.lock().unwrap();
                (panel.id.clone(), panel.code.clone())
            };
            let result =
                live.connect(&id, &code, "", &format!("{LOCAL}:{}", SERVICE.load(Relaxed)), s);
            NETWORK.set(None);
            if result.is_ok() {
                assert!(live.link.as_ref().unwrap().peer.ready());
            }
            (live.path.to_owned(), result)
        };
        let server = scope.spawn(move || run(host, true));
        thread::sleep(Duration::from_millis(150));
        let start = Instant::now();
        let (b, rb) = run(viewer, false);
        let (a, ra) = server.join().unwrap();
        let elapsed = start.elapsed();
        if PANEL.lock().unwrap().decline || matches!(a.as_str(), ice::STRICT | ice::UNREACHABLE) {
            assert!(ra.is_err() && rb.is_err());
        } else {
            ra?;
            rb?;
        }
        Ok(([a, b], elapsed))
    })
}
#[test]
fn matrix() -> Result<()> {
    use Kind::*;
    // TCP on a free port, and UDP on that port and the next.
    let (listener, stun) = (0..100)
        .find_map(|_| {
            let tcp = TcpListener::bind((LOCAL, 0)).ok()?;
            let port = tcp.local_addr().ok()?.port();
            let udp = |p: Option<u16>| Socket::bind((LOCAL, p?)).ok();
            Some((tcp, [udp(Some(port))?, udp(port.checked_add(1))?]))
        })
        .expect("two free ports in a row");
    SERVICE.store(listener.local_addr()?.port(), Relaxed);
    thread::spawn(|| laminar_rendezvous::serve(listener));
    for socket in stun {
        thread::spawn(move || {
            let mut buf = [0; 64];
            while let Ok((n, src)) = socket.recv_from(&mut buf) {
                let addr = exterior(src.port()).unwrap_or(src);
                if let Some(reply) = laminar_rendezvous::binding(&buf[..n], addr) {
                    let _ = socket.send_to(&reply, src);
                }
            }
        });
    }
    let mut saved = [crate::tests::settings(320, 240), crate::tests::settings(320, 240)];
    PANEL.lock().unwrap().decline = true;
    trial(&mut saved, None)?;
    assert!(saved.iter().all(|s| s.length == 0));
    *PANEL.lock().unwrap() = Panel::default();
    let (paths, _) = trial(&mut saved, None)?;
    assert!(PANEL.lock().unwrap().approved && saved.iter().all(|s| s.length > 0));
    assert_eq!(paths, ["direct LAN"; 2]);
    let mut second = crate::tests::settings(320, 240);
    std::mem::swap(&mut second, &mut saved[1]);
    *PANEL.lock().unwrap() = Panel::default();
    trial(&mut saved, None)?;
    assert!(PANEL.lock().unwrap().approved);
    trial(&mut saved, None)?;
    std::mem::swap(&mut second, &mut saved[1]);
    let kinds = [Independent, Address, Symmetric];
    for host in kinds {
        for viewer in kinds {
            let (paths, elapsed) = trial(&mut saved, Some([host, viewer]))?;
            println!("NAT {host:?} {viewer:?} {:.1} ms {paths:?}", elapsed.as_secs_f64() * 1000.);
            let expected = match (host, viewer) {
                (Independent, _) | (_, Independent) => "internet, direct",
                (Symmetric, Symmetric) => ice::STRICT,
                _ => ice::UNREACHABLE,
            };
            assert_eq!(paths, [expected; 2]);
            assert!(elapsed < Duration::from_secs(10));
        }
    }
    Ok(())
}
