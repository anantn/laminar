//! The socket that obtained a mapping must also send checks and receive
//! packets for that base. Keep the source address through setup retries.
#[cfg(test)]
pub use crate::nat::UdpSocket;
use crate::{
    clock,
    pair::{allowed, mapped},
    reader::Reader,
};
use anyhow::Result;
use laminar_net::{Peer, Route};
#[cfg(not(test))]
pub use std::net::UdpSocket;
use std::{
    io::{self, ErrorKind},
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

pub const STRICT: &str = "can't reach: both networks are strict";
pub const UNREACHABLE: &str = "can't reach: no direct UDP path";
pub fn path((local, remote): Route) -> &'static str {
    if !allowed(remote.ip()) || !allowed(local.ip()) {
        "internet, direct"
    } else if matches!(remote.ip(), IpAddr::V4(a) if a.octets()[0] == 100) {
        "tailnet"
    } else {
        "direct LAN"
    }
}

// A different port on the same server tests port-dependent mapping. It
// doesn't prove how inbound packets are filtered, so still try every path.
pub fn discover(socket: &UdpSocket, addr: SocketAddr) -> Option<SocketAddr> {
    if !addr.is_ipv4() {
        return None;
    }
    let mut req = rand::random::<[u8; 20]>();
    req[..8].copy_from_slice(&[0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42]);
    let until = Instant::now() + Duration::from_millis(450);
    socket.send_to(&req, addr).ok()?;
    let mut data = [0; 1024];
    loop {
        socket.set_read_timeout(Some(until.checked_duration_since(Instant::now())?)).ok()?;
        let (n, source) = socket.recv_from(&mut data).ok()?;
        if source == addr
            && let Some(a) = mapped(&data[..n], &req)
            && a.port() != 0
        {
            return Some(a);
        }
    }
}

// Separate adapters even when their OS names do not reveal the medium.
// Hosts can additionally report a changed interface through live_path_changed.
pub fn interface((local, _): Route) -> String {
    let Some(i) =
        if_addrs::get_if_addrs().unwrap_or_default().into_iter().find(|i| i.ip() == local.ip())
    else {
        return "unknown".into();
    };
    let name = i.name.to_ascii_lowercase();
    let medium = if i.is_loopback() {
        "lo"
    } else if i.is_p2p {
        "tun"
    } else if name.starts_with("wl") || name.contains("wi-fi") {
        "wifi"
    } else if name.starts_with("ww") || name.contains("cellular") {
        "cell"
    } else if name.starts_with("eth") || name.contains("ethernet") {
        "wired"
    } else {
        "if"
    };
    format!("{medium}{}", i.index.unwrap_or(0))
}

fn base_route(ip: IpAddr) -> SocketAddr {
    (ip, 0).into()
}

pub struct Media {
    sockets: Vec<(SocketAddr, UdpSocket)>,
    next: usize,
    // Owns reads of the selected socket, the first in the list.
    reader: Option<Reader>,
    /// Datagrams a transient send error dropped on the selected path, for
    /// the viewer's log. Connectivity checks on other bases that have no
    /// route to the peer fail every session (four at the start, then a
    /// retry at 1, 3, 6, 9, 12 and 15 s) and aren't counted: no media or
    /// input goes that way.
    pub dropped: std::cell::Cell<u64>,
}
impl Media {
    pub fn new(base: SocketAddr, udp: UdpSocket) -> Self {
        Self { sockets: vec![(base, udp)], next: 0, reader: None, dropped: Default::default() }
    }
    pub fn gather(&mut self, peer: &mut Peer, internet: bool) {
        let base = self.sockets[0].0.ip();
        // Local fixtures must neither advertise interfaces nor probe the LAN.
        if base.is_loopback() {
            return;
        }
        // A private session over the tailnet also offers this machine's
        // plain LAN addresses, ranked first. When both machines share a LAN
        // the direct pair avoids the tunnel's encryption and its small
        // rings, which drop large picture bursts. Otherwise the tailnet
        // pair still connects.
        let lan_only = !internet;
        if lan_only && path((base_route(base), base_route(base))) != "tailnet" {
            return;
        }
        let mut ips: Vec<_> = if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .filter(|i| i.is_oper_up() && !i.is_loopback() && !i.is_link_local())
            .map(|i| i.ip())
            .filter(|ip| {
                *ip != base
                    && (!lan_only || matches!(ip, IpAddr::V4(a) if a.is_private()))
                    && match ip {
                        IpAddr::V4(a) => !a.is_unspecified() && !a.is_multicast(),
                        IpAddr::V6(a) => a.segments()[0] >> 13 == 1,
                    }
            })
            .collect();
        ips.sort_by_key(|ip| (!allowed(*ip), *ip));
        ips.dedup();
        for v6 in [false, true] {
            for ip in ips.iter().filter(|ip| ip.is_ipv6() == v6).take(3) {
                if let Ok(s) = UdpSocket::bind((*ip, 0))
                    && s.set_nonblocking(true).is_ok()
                    && let Ok(a) = s.local_addr()
                    && peer.add_host(a).is_ok()
                {
                    self.sockets.push((a, s));
                }
            }
        }
    }
    // Keep the other ICE bases available for connectivity checks.
    pub fn select(&mut self, (local, _): Route) {
        self.reader = None;
        if let Some(index) = self.sockets.iter().position(|(a, _)| *a == local) {
            self.sockets.swap(0, index);
        }
        self.next = 0;
    }
    // A synchronous decoder can span an entire burst. Leave room for
    // several video frames plus feedback and audio on the selected socket.
    pub fn receive_buffer(&self) {
        #[cfg(unix)]
        use std::os::fd::AsRawFd;
        #[cfg(windows)]
        use {std::os::windows::io::AsRawSocket, windows_sys::Win32::Networking::WinSock};
        let bytes: libc::c_int = 512 * 1024;
        for (_, s) in &self.sockets {
            // Best effort. Keep the OS default if the request is refused.
            unsafe {
                #[cfg(unix)]
                libc::setsockopt(
                    s.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_RCVBUF,
                    std::ptr::from_ref(&bytes).cast(),
                    size_of_val(&bytes) as _,
                );
                #[cfg(windows)]
                WinSock::setsockopt(
                    s.as_raw_socket() as _,
                    WinSock::SOL_SOCKET,
                    WinSock::SO_RCVBUF,
                    std::ptr::from_ref(&bytes).cast(),
                    size_of_val(&bytes) as _,
                );
            }
        }
    }
    pub fn sender(&self) -> io::Result<std::net::UdpSocket> {
        self.sockets.first().ok_or(ErrorKind::NotConnected)?.1.try_clone()
    }
    /// Returns the bytes sent, or 0 when a transient error dropped the datagram.
    /// UDP is lossy anyway: a dead path ends the session by consent expiry.
    pub fn send(&self, (local, dest): Route, data: &[u8]) -> Result<usize> {
        let Some((_, socket)) = self.sockets.iter().find(|(a, _)| *a == local) else {
            anyhow::bail!("unknown ICE base")
        };
        #[cfg(test)]
        if GAP.get() || lost() {
            return Ok(data.len());
        }
        #[cfg(test)]
        if DELAY_US.get() > 0
            && let Ok(clone) = socket.try_clone()
        {
            let due = std::time::Instant::now() + std::time::Duration::from_micros(DELAY_US.get());
            QUEUE.with_borrow_mut(|q| q.push((due, clone, dest, data.to_vec())));
            return Ok(data.len());
        }
        let sent = socket.send_to(data, dest);
        if let Err(e) = &sent
            && !transient(e)
            && self.sockets.first().is_some_and(|(a, _)| *a == local)
        {
            return Err(sent.unwrap_err().into());
        }
        if sent.is_err() && self.sockets.first().is_some_and(|(a, _)| *a == local) {
            self.dropped.set(self.dropped.get() + 1);
        }
        Ok(sent.unwrap_or(0))
    }
    #[cfg(all(target_vendor = "apple", not(test)))]
    pub fn read_fd(&self) -> i32 {
        use std::os::fd::AsRawFd;
        if let Some(reader) = &self.reader {
            return reader.read_fd();
        }
        match self.sockets.as_slice() {
            [(_, socket), ..] => unsafe { libc::dup(socket.as_raw_fd()) },
            _ => -1,
        }
    }
    /// The reader's descriptor, or -1 without a reader.
    #[cfg(unix)]
    pub fn waiting(&self) -> i32 {
        self.reader.as_ref().map_or(-1, Reader::waiting)
    }
    /// Read the selected socket on its own thread from now on.
    pub fn start_reader(&mut self, host: bool) -> io::Result<()> {
        self.reader = None;
        self.reader = Some(Reader::start(self.sender()?, host)?);
        Ok(())
    }
    /// One datagram as (arrival, bytes, local, source).
    pub fn receive(
        &mut self,
        data: &mut [u8],
    ) -> io::Result<(u64, usize, SocketAddr, SocketAddr)> {
        #[cfg(test)]
        delayed();
        if let Some(d) = self.reader.as_ref().and_then(Reader::next) {
            let n = d.bytes.len();
            data[..n].copy_from_slice(&d.bytes);
            return Ok((d.at, n, self.sockets[0].0, d.from));
        }
        for _ in 0..self.sockets.len() {
            let i = self.next;
            self.next = (self.next + 1) % self.sockets.len();
            if i == 0 && self.reader.is_some() {
                continue;
            }
            let (local, s) = &self.sockets[i];
            if let Ok((n, from)) = s.recv_from(data) {
                return Ok((clock(), n, *local, from));
            }
        }
        Err(ErrorKind::WouldBlock.into())
    }
}

/// Connects over one LAN pair, 4 ms each way, losing the packet numbered
/// `lose`: the time until both ends have control, and the packets sent.
#[cfg(test)]
fn connect_losing(lose: usize) -> Result<(u64, usize)> {
    use crate::Timing;
    use laminar_net::identity;
    let mut now = Instant::now();
    // Both ends speak the post-quantum keys, as sessions do: the host is made
    // with them, the viewer chooses them when it accepts (docs/post-quantum.md).
    let make = |n: u8, keys| -> Result<_> {
        let p = Peer::live(now, format!("192.168.1.{n}:49905").parse()?, None, identity()?, keys)?;
        Ok((p, Timing::default()))
    };
    let mut ends = [make(1, laminar_net::Keys::Hybrid)?, make(2, laminar_net::Keys::Hybrid)?];
    let offer = ends[0].0.offer()?;
    let answer = ends[1].0.answer(&offer)?;
    ends[0].0.accept(&answer, laminar_net::Keys::Hybrid)?;
    ends[0].0.pin(&answer)?;
    ends[1].0.pin(&offer)?;
    let (mut wire, mut sent) = (std::collections::VecDeque::new(), 0);
    for tick in 0..8000 {
        let ns = tick * 1_000_000;
        for (host, (p, t)) in [false, true].into_iter().zip(&mut ends) {
            let batch = p.poll(now)?.udp;
            let mut out = vec![];
            // As `Live::flush` does.
            for (route, bytes) in batch {
                if !p.media_ready() && matches!(bytes.first(), Some(0 | 20..=63)) {
                    t.setup_packet(ns, route, &bytes, host)?;
                    continue;
                }
                if p.media_ready() {
                    t.repeat_first(ns, route, &bytes);
                }
                out.push((route, bytes));
            }
            while t.setup.front().is_some_and(|v| v.0 <= ns) {
                let (_, route, bytes) = t.setup.pop_front().unwrap();
                out.push((route, bytes));
            }
            for (route, bytes) in out {
                sent += 1;
                if sent != lose {
                    wire.push_back((tick + 4, !host, route, bytes));
                }
            }
        }
        while wire.front().is_some_and(|w| w.0 <= tick) {
            let (_, host, (from, to), bytes) = wire.pop_front().unwrap();
            ends[usize::from(host)].0.receive_on(now, to, from, &bytes)?;
        }
        if ends.iter().all(|e| e.0.ready()) {
            return Ok((tick, sent));
        }
        now += Duration::from_millis(1);
    }
    anyhow::bail!("no control in 8 s without packet {lose}")
}

/// No single lost packet may hold up a connection for long. The first one
/// after the handshake used to cost 3 s.
#[test]
fn one_lost_packet_hardly_delays_control() -> Result<()> {
    let (whole, packets) = connect_losing(0)?;
    let mut slow = vec![];
    for lose in 1..=packets {
        let ms = connect_losing(lose)?.0;
        if ms > whole + 250 {
            slow.push((lose, ms));
        }
    }
    assert!(slow.is_empty(), "{whole} ms with nothing lost; packet and time: {slow:?}");
    Ok(())
}

#[test]
fn prefer_private_paths_and_fall_back_to_ipv6() -> Result<()> {
    use crate::Timing;
    use laminar_net::identity;
    // Run both ICE agents with real SDP and synthetic delivery. Losing all
    // v4 checks must select the other socket, including on receive.
    // (base, extra host candidate, expected path). A tailnet base with a
    // shared LAN must nominate the LAN pair; IPv4 loss selects IPv6.
    for (prefix, extra, expected) in [
        ("192.168.1", "[2001:db8::{n}]:49906", "direct LAN"),
        ("100.64.1", "[2001:db8::{n}]:49906", "tailnet"),
        ("100.64.1", "192.168.7.{n}:49907", "direct LAN"),
        ("10.0.1", "[2001:db8::{n}]:49906", "internet, direct"),
    ] {
        let mut now = Instant::now();
        let make = |n: u8| -> Result<_> {
            let mut p = Peer::live(now, format!("{prefix}.{n}:49905").parse()?, None, identity()?, laminar_net::Keys::Hybrid)?;
            p.add_host(extra.replace("{n}", &format!("{n}")).parse()?)?;
            Ok((p, Timing { public_at: 200_000_000, ..Default::default() }))
        };
        let (mut a, mut b) = (make(1)?, make(2)?);
        let offer = a.0.offer()?;
        let answer = b.0.answer(&offer)?;
        a.0.accept(&answer, laminar_net::Keys::Hybrid)?;
        a.0.pin(&answer)?;
        b.0.pin(&offer)?;
        for tick in 0..3000 {
            for host in [false, true] {
                let ((p, t), (q, _)) = if host { (&mut b, &mut a) } else { (&mut a, &mut b) };
                let ns = tick * 1_000_000;
                for (route, bytes) in p.poll(now)?.udp {
                    t.setup_packet(ns, route, &bytes, host)?;
                }
                while t.setup.front().is_some_and(|v| v.0 <= ns) {
                    let (_, (from, to), bytes) = t.setup.pop_front().unwrap();
                    if to.is_ipv4() && expected == "internet, direct" {
                        continue;
                    }
                    q.receive_on(now, to, from, &bytes)?;
                }
            }
            if a.0.ready() && b.0.ready() {
                break;
            }
            now += Duration::from_millis(1);
        }
        for (peer, _) in [a, b] {
            assert!(peer.ready());
            assert_eq!(path(peer.nominated().unwrap()), expected);
        }
    }
    Ok(())
}

/// A UDP send error that drops one datagram but says nothing about the
/// session: a full socket or driver queue (WSAENOBUFS 10055 on Windows,
/// ENOBUFS elsewhere), a route that is briefly missing, an interface that
/// lost its address while its link was down (EADDRNOTAVAIL), or a firewall
/// that refused one datagram (EPERM on Linux).
pub fn transient(e: &io::Error) -> bool {
    #[cfg(windows)]
    const NO_BUFFERS: i32 = 10055;
    #[cfg(target_vendor = "apple")]
    const NO_BUFFERS: i32 = 55;
    #[cfg(not(any(windows, target_vendor = "apple")))]
    const NO_BUFFERS: i32 = 105;
    matches!(
        e.kind(),
        ErrorKind::WouldBlock
            | ErrorKind::OutOfMemory
            | ErrorKind::NetworkUnreachable
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkDown
            | ErrorKind::AddrNotAvailable
            | ErrorKind::PermissionDenied
    ) || e.raw_os_error() == Some(NO_BUFFERS)
}

#[cfg(test)]
mod transient_tests {
    #[test]
    fn full_queue_is_transient() {
        #[cfg(windows)]
        let code = 10055;
        #[cfg(target_vendor = "apple")]
        let code = 55;
        #[cfg(not(any(windows, target_vendor = "apple")))]
        let code = 105;
        assert!(super::transient(&std::io::Error::from_raw_os_error(code)));
        assert!(super::transient(&std::io::ErrorKind::WouldBlock.into()));
        assert!(!super::transient(&std::io::ErrorKind::InvalidInput.into()));
    }

    /// A host's Ethernet went down for 4 s. Meanwhile every send failed with
    /// "Can't assign requested address" (os error 49): the pacer stopped
    /// ("media send", then "link: media pacer stopped") and Media::send ended
    /// the session, so the viewer saw consent expire 20 s after the link was
    /// back. A lost source address says nothing about the session:
    /// it must drop the datagram like an unreachable route, and consent
    /// expiry still ends a path that stays dead.
    #[test]
    fn host_link_down_for_four_seconds_keeps_the_session() {
        #[cfg(windows)]
        let code = 10049; // WSAEADDRNOTAVAIL
        #[cfg(target_vendor = "apple")]
        let code = 49;
        #[cfg(not(any(windows, target_vendor = "apple")))]
        let code = 99;
        let lost = std::io::Error::from_raw_os_error(code);
        assert_eq!(lost.kind(), std::io::ErrorKind::AddrNotAvailable);
        assert!(super::transient(&lost));
        // A Linux host saw os error 1 the same way.
        #[cfg(unix)]
        assert!(super::transient(&std::io::Error::from_raw_os_error(1)));
    }
}

// Test only, per thread so tests running alongside are untouched: drop
// every datagram this thread sends (a gap), or LOSS in a thousand at random.
#[cfg(test)]
thread_local! {
    pub(super) static GAP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static LOSS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    pub(super) static SEED: std::cell::Cell<u64> = const { std::cell::Cell::new(0x9E37_79B9_7F4A_7C15) };
    /// One-way delay added to every datagram this thread sends.
    pub(super) static DELAY_US: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    #[allow(clippy::type_complexity)]
    static QUEUE: std::cell::RefCell<Vec<(std::time::Instant, std::net::UdpSocket, SocketAddr, Vec<u8>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}
/// Test only: send the delayed datagrams that are due.
#[cfg(test)]
fn delayed() {
    let now = std::time::Instant::now();
    QUEUE.with_borrow_mut(|q| {
        q.retain(|(due, socket, dest, data)| {
            if *due > now {
                return true;
            }
            let _ = socket.send_to(data, dest);
            false
        })
    });
}
#[cfg(test)]
fn lost() -> bool {
    let loss = LOSS.get();
    if loss == 0 {
        return false;
    }
    let mut x = SEED.get();
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    SEED.set(x);
    (x % 1000) < loss as u64
}

/// Both ends with a LAN and a tailnet address, sending as `Live::flush` does.
/// `lost(ms, bytes, random, from_host)` is the LAN; the tailnet always works.
/// `forged` packets, without a key, come over the tailnet from the start.
/// Returns when `enough` pictures and receipts got through and their paths.
#[cfg(test)]
fn dial(
    seed: u64,
    forged: bool,
    enough: usize,
    lost: &dyn Fn(u64, &[u8], u64, bool) -> bool,
) -> Result<(u64, [&'static str; 2])> {
    dial_over(seed, forged, enough, [3, 3], lost)
}
/// The same with the ms a packet takes over the LAN and the tailnet.
#[cfg(test)]
fn dial_over(
    seed: u64,
    forged: bool,
    enough: usize,
    takes: [u64; 2],
    lost: &dyn Fn(u64, &[u8], u64, bool) -> bool,
) -> Result<(u64, [&'static str; 2])> {
    use laminar_net::identity;
    let mut now = Instant::now();
    let make = |n: u8, keys| -> Result<_> {
        let mut p = Peer::live(now, format!("100.64.1.{n}:49905").parse()?, None, identity()?, keys)?;
        p.add_host(format!("192.168.7.{n}:49907").parse()?)?;
        Ok((p, crate::Timing::default()))
    };
    let mut ends = [make(1, laminar_net::Keys::Hybrid)?, make(2, laminar_net::Keys::Hybrid)?];
    let offer = ends[0].0.offer()?;
    let answer = ends[1].0.answer(&offer)?;
    ends[0].0.accept(&answer, laminar_net::Keys::Hybrid)?;
    ends[0].0.pin(&answer)?;
    ends[1].0.pin(&offer)?;
    let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut wire = std::collections::VecDeque::<(u64, usize, Route, Vec<u8>)>::new();
    let (mut ready, mut heard) = ([None::<u64>; 2], [0; 2]);
    for ms in 0..20_000u64 {
        for i in 0..2 {
            let ns = ms * 1_000_000;
            let (p, t) = &mut ends[i];
            // Pictures and receipts, and a ping now and then.
            if ready[i].is_some_and(|at| ms % 1500 == at % 1500) {
                p.control(b"ping")?;
            }
            if ready[i].is_some_and(|at| ms % 20 == at % 20) {
                p.send(now, b"media", 0, false)?;
            }
            let batch = p.poll(now)?;
            heard[i] += batch.packets.len();
            t.copy_setup(ns, batch.copies);
            let probes: Vec<_> = batch.probes;
            let selected = p.nominated().filter(|_| p.media_ready());
            let mut out = vec![];
            for (route, bytes) in batch.udp {
                if !p.media_ready() && matches!(bytes.first(), Some(0 | 20..=63)) {
                    t.setup_packet(ns, route, &bytes, i == 1)?;
                    continue;
                }
                if p.media_ready() {
                    t.repeat_first(ns, route, &bytes);
                }
                out.push((route, bytes));
            }
            while t.setup.front().is_some_and(|v| v.0 <= ns) {
                let (_, route, bytes) = t.setup.pop_front().unwrap();
                out.push((route, bytes));
            }
            out.retain(|(route, b)| selected.is_none_or(|r| r == *route) || matches!(b[0], 0 | 1 | 20..=63));
            out.extend(probes);
            for (route, bytes) in out {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let lost = match (path((route.0, route.0)), path((route.1, route.1))) {
                    ("tailnet", "tailnet") => false,
                    ("direct LAN", "direct LAN") => lost(ms, &bytes, rng >> 20, i == 1),
                    _ => true,
                };
                if !lost {
                    let at = ms + takes[(path((route.0, route.0)) == "tailnet") as usize];
                    let place = wire.partition_point(|w| w.0 <= at);
                    wire.insert(place, (at, 1 - i, route, bytes));
                }
            }
        }
        now += Duration::from_millis(1);
        while wire.front().is_some_and(|w| w.0 <= ms + 1) {
            let (_, i, (from, to), bytes) = wire.pop_front().unwrap();
            ends[i].0.receive_on(now, to, from, &bytes)?;
        }
        if forged && ms % 10 == 0 {
            for first in [0x80, 0x17] {
                let mut junk = [0x5a; 60];
                junk[0] = first;
                for i in 0..2 {
                    let at = |n| format!("100.64.1.{n}:49905").parse();
                    ends[i].0.receive_on(now, at(i + 1)?, at(2 - i)?, &junk)?;
                }
            }
        }
        // Each side starts as soon as it can.
        for i in 0..2 {
            if ready[i].is_none() && ends[i].0.ready() {
                ready[i] = Some(ms);
            }
        }
        if heard.iter().all(|n| *n >= enough) {
            return Ok((ms, ends.map(|e| e.0.nominated().map_or("", path))));
        }
    }
    anyhow::bail!("not connected in 20 s")
}

/// Packets that nobody could decrypt don't choose the path, not even while the
/// good one is silent for a moment.
#[test]
fn forged_packets_never_move_a_session_off_a_good_lan() -> Result<()> {
    for quiet in [0, 400, 900] {
        for seed in 1..=if cfg!(debug_assertions) { 3 } else { 30 } {
            let (_, paths) = dial(seed, true, 100, &|ms, b, _, _| {
                b[0] > 1 && (1000..1000 + quiet).contains(&ms)
            })?;
            anyhow::ensure!(paths == ["direct LAN"; 2], "{quiet} ms, {seed}: {paths:?}");
        }
    }
    Ok(())
}

/// A LAN that passes checks and loses the rest, wholly or in part, must not
/// hold up a connection that the tailnet can carry. macOS does that while its
/// local network prompt is open.
#[test]
fn a_bad_lan_never_holds_up_a_connection_the_tailnet_can_carry() -> Result<()> {
    use anyhow::{Context, ensure};
    type Lan = Box<dyn Fn(u64, &[u8], u64, bool) -> bool>;
    const LAN: &str = "direct LAN";
    let mut cases: Vec<(String, u64, &str, Lan)> = vec![
        ("a good LAN".into(), 300, LAN, Box::new(|_, _, _, _| false)),
        (
            "checks only".into(),
            500,
            "tailnet",
            Box::new(|_, b, _, _| b[0] > 1),
        ),
        (
            "nothing but checks from the host".into(),
            500,
            "tailnet",
            Box::new(|_, b, _, h| h && b[0] > 1),
        ),
        (
            "nothing but checks from the viewer".into(),
            500,
            "tailnet",
            Box::new(|_, b, _, h| !h && b[0] > 1),
        ),
        (
            "nothing over 300 bytes".into(),
            500,
            "",
            Box::new(|_, b, _, _| b.len() > 300),
        ),
        (
            "nothing at all".into(),
            500,
            "tailnet",
            Box::new(|_, _, _, _| true),
        ),
        (
            "gone from 100 to 3000 ms".into(),
            2000,
            "",
            Box::new(|ms, _, _, _| (100..3000).contains(&ms)),
        ),
    ];
    // The last one connects first, and then has to notice.
    for (at, limit) in [(30, 1200), (50, 1200), (75, 1200), (100, 2000), (150, 5000)] {
        cases.push((
            format!("dead after {at} ms"),
            limit,
            "tailnet",
            Box::new(move |ms, _, _, _| ms >= at),
        ));
    }
    for p in [10, 20, 30, 50, 70, 90] {
        cases.push((
            format!("{p}% lost"),
            1200,
            "",
            Box::new(move |_, _, r, _| r % 100 < p),
        ));
    }
    for (name, limit, end, lan) in cases {
        for seed in 1..=if cfg!(debug_assertions) { 3 } else { 100 } {
            let (ms, paths) = dial(seed, false, 5, &*lan).with_context(|| format!("{name}, {seed}"))?;
            ensure!(ms <= limit, "{name}, {seed}: {ms} ms");
            ensure!(
                end.is_empty() || paths == [end; 2],
                "{name}, {seed}: on {paths:?}"
            );
        }
    }
    Ok(())
}

/// A LAN that works, but opens later than the tailnet, for both sides or only
/// for one side's own checks (that end then prefers the tailnet while the other
/// already sends over the LAN). Both ends are on the LAN soon.
#[test]
fn a_lan_that_opens_late_is_used() -> Result<()> {
    let mut wrong = vec![];
    for opens in (0..1200).step_by(if cfg!(debug_assertions) { 20 } else { 5 }) {
        for (seed, takes) in [(1, [1, 1]), (2, [1, 2]), (3, [3, 3]), (4, [2, 8])] {
            for who in [None, Some(true), Some(false)] {
                let (ms, paths) = dial_over(seed, false, 400, takes, &|ms, b, _, from_host| {
                    ms < opens && who.is_none_or(|w| w == from_host && b.starts_with(&[0, 1]))
                })?;
                if paths != ["direct LAN"; 2] {
                    wrong.push((opens, takes, who, ms, paths));
                }
            }
        }
    }
    anyhow::ensure!(wrong.is_empty(), "{}: {:?}", wrong.len(), &wrong[..wrong.len().min(12)]);
    Ok(())
}

/// A LAN that falls silent for 3 s in the middle of a session, with or without
/// its checks: the session goes on, and is on the LAN afterwards.
#[test]
fn a_session_goes_back_to_a_lan_that_returns() -> Result<()> {
    for seed in 1..=if cfg!(debug_assertions) { 3 } else { 30 } {
        for (from, checks) in [(1000, 0), (1007, 1), (1013, 1), (2000, 0)] {
            let (ms, paths) = dial(seed, false, 400, &|ms, b, _, _| (from..from + 3000).contains(&ms) && b[0] >= 2 - 2 * checks)?;
            anyhow::ensure!(paths == ["direct LAN"; 2] && ms < 12_000, "{seed}, {from}, {checks}: {ms} ms, {paths:?}");
        }
    }
    Ok(())
}
