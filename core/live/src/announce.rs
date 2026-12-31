//! A Linux host's entry in the viewers' lists (DNS-SD over multicast DNS).
//!
//! Windows and macOS bring a service for this. Linux often has none, above
//! all in a container, so the host answers for itself. It shares the port
//! with whatever else is there (Avahi, a browser). It follows where the host
//! listens (listen.rs): only this network's own addresses are announced, each
//! on its own network, so nothing that isn't listened on is heard of.
//!
//! Every record lasts two minutes, and searching viewers ask again before
//! that. So a host that stops, however it does, leaves the lists by itself.
//! Two computers with one name on the same network aren't told apart.
use anyhow::{Result, ensure};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    os::fd::{AsRawFd, FromRawFd},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[path = "nearby.rs"]
pub mod nearby;

const SERVICE: &[&str] = &["_laminar", "_tcp", "local"];
const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const PORT: u16 = 5353;
const LIFE: u32 = 120;
const CHECK: Duration = Duration::from_secs(1);
/// One answer reaches everyone, so more often than this helps nobody.
const APART: Duration = Duration::from_millis(250);

const A: u16 = 1;
const PTR: u16 = 12;
const TXT: u16 = 16;
const SRV: u16 = 33;
const ANY: u16 = 255;
/// This record replaces what was heard before under its name and kind.
const ONLY: u16 = 0x8000;

type Name = Vec<Vec<u8>>;
fn name(labels: &[&str]) -> Name {
    labels.iter().map(|l| l.as_bytes().to_vec()).collect()
}
fn same(a: &[Vec<u8>], b: &[Vec<u8>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

struct Entry {
    service: Name,
    instance: Name,
    target: Name,
    id: String,
    port: u16,
}
impl Entry {
    fn new(computer: &str, id: String, port: u16) -> Self {
        // A label has at most 63 bytes.
        let end = (0..=computer.len().min(63)).rev().find(|&i| computer.is_char_boundary(i)).unwrap_or(0);
        Self {
            service: name(SERVICE),
            instance: name(&[&computer[..end], "_laminar", "_tcp", "local"]),
            // Not the computer's own name: another responder may answer for that.
            target: name(&[&format!("laminar-{}", id.get(..16).unwrap_or(&id)), "local"]),
            id,
            port,
        }
    }
    fn asked(&self, q: &Question) -> bool {
        let of = |n: &Name, kinds: &[u16]| same(&q.name, n) && (q.kind == ANY || kinds.contains(&q.kind));
        of(&self.service, &[PTR]) || of(&self.instance, &[SRV, TXT]) || of(&self.target, &[A])
    }
    /// All four records, whichever was asked for: the rest is asked next.
    /// `to`: a question from a program that isn't a responder itself. It gets
    /// its number and question back, and records it won't keep.
    fn answer(&self, ip: Ipv4Addr, to: Option<(u16, &Question)>) -> Vec<u8> {
        let (life, only) = if to.is_some() { (10, 0) } else { (LIFE, ONLY) };
        let mut out = vec![];
        for n in [to.map_or(0, |t| t.0), 0x8400, to.is_some() as u16, 4, 0, 0] {
            out.extend(n.to_be_bytes());
        }
        if let Some((_, q)) = to {
            put(&mut out, &q.name);
            out.extend(q.kind.to_be_bytes());
            out.extend(1u16.to_be_bytes());
        }
        let mut record = |name: &Name, kind: u16, class: u16, data: &[u8]| {
            put(&mut out, name);
            out.extend(kind.to_be_bytes());
            out.extend((1 | class).to_be_bytes());
            out.extend(life.to_be_bytes());
            out.extend((data.len() as u16).to_be_bytes());
            out.extend(data);
        };
        let mut data = vec![];
        put(&mut data, &self.instance);
        record(&self.service, PTR, 0, &data);
        // No priority, no weight.
        let mut data = vec![0; 4];
        data.extend(self.port.to_be_bytes());
        put(&mut data, &self.target);
        record(&self.instance, SRV, only, &data);
        let text = format!("id={}", self.id);
        let mut data = vec![text.len() as u8];
        data.extend(text.as_bytes());
        record(&self.instance, TXT, only, &data);
        // Not `only`: cable and Wi-Fi may be on the same network.
        record(&self.target, A, 0, &ip.octets());
        out
    }
}
fn put(out: &mut Vec<u8>, name: &Name) {
    for label in name {
        out.push(label.len() as u8);
        out.extend(label);
    }
    out.push(0);
}

struct Question {
    name: Name,
    kind: u16,
}
fn word(packet: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(packet.get(at..at + 2)?.try_into().ok()?))
}
/// The questions in a packet, or none if it isn't a well-formed query.
fn questions(packet: &[u8]) -> Option<Vec<Question>> {
    // Neither an answer nor any other operation.
    if word(packet, 2)? & 0xf800 != 0 {
        return None;
    }
    let mut at = 12;
    (0..word(packet, 4)?)
        .map(|_| {
            let name = read(packet, &mut at)?;
            let kind = word(packet, at)?;
            word(packet, at + 2)?;
            at += 4;
            Some(Question { name, kind })
        })
        .collect()
}
fn read(packet: &[u8], at: &mut usize) -> Option<Name> {
    let mut jumps = 0;
    let (mut name, mut pos, mut jumped, mut total) = (vec![], *at, false, 0);
    loop {
        let n = *packet.get(pos)? as usize;
        match n >> 6 {
            0 => {
                pos += 1;
                if !jumped {
                    *at = pos + n;
                }
                if n == 0 {
                    return Some(name);
                }
                total += n + 1;
                if total > 255 {
                    return None;
                }
                name.push(packet.get(pos..pos + n)?.to_vec());
                pos += n;
            }
            // The rest of the name stands earlier in the packet. Only ever
            // earlier, so this ends.
            3 => {
                let to = (n & 0x3f) << 8 | *packet.get(pos + 1)? as usize;
                if !jumped {
                    *at = pos + 2;
                }
                jumps += 1;
                if to >= pos || jumps > 32 {
                    return None;
                }
                (pos, jumped) = (to, true);
            }
            _ => return None,
        }
    }
}

struct Heard {
    ip: Ipv4Addr,
    socket: UdpSocket,
    since: Instant,
    /// Said unasked so far.
    said: u32,
    last: Option<Instant>,
}
impl Heard {
    fn open(ip: Ipv4Addr) -> io::Result<Self> {
        Ok(Self { ip, socket: socket(ip)?, since: Instant::now(), said: 0, last: None })
    }
    fn say(&mut self, entry: &Entry) {
        if self.last.is_some_and(|t| t.elapsed() < APART) {
            return;
        }
        self.last = Some(Instant::now());
        // Lost ones are asked for again.
        let _ = self.socket.send_to(&entry.answer(self.ip, None), (GROUP, PORT));
    }
    fn hear(&mut self, entry: &Entry) {
        let mut packet = [0; 9000];
        // A few at a time, so that a flood can't keep the thread here.
        for _ in 0..64 {
            let Ok((n, from)) = self.socket.recv_from(&mut packet) else { return };
            let Some(all) = questions(&packet[..n]) else { continue };
            let Some(q) = all.iter().find(|q| entry.asked(q)) else { continue };
            if from.port() == PORT {
                self.say(entry);
            } else if matches!(from.ip(), IpAddr::V4(ip) if ip.is_private()) {
                let number = u16::from_be_bytes([packet[0], packet[1]]);
                let _ = self.socket.send_to(&entry.answer(self.ip, Some((number, q))), from);
            }
        }
    }
}
/// Hears the group on this address's network alone, and sends there.
fn socket(ip: Ipv4Addr) -> io::Result<UdpSocket> {
    let ok = |r: i32| if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r) };
    let socket = unsafe { UdpSocket::from_raw_fd(ok(libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0))?) };
    let fd = socket.as_raw_fd();
    let set = |level: i32, option: i32, value: &[u8]| {
        ok(unsafe { libc::setsockopt(fd, level, option, value.as_ptr().cast(), value.len() as u32) })
    };
    let yes = 1i32.to_ne_bytes();
    ok(unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) })?;
    set(libc::SOL_SOCKET, libc::SO_REUSEADDR, &yes)?;
    #[cfg(not(target_os = "linux"))]
    set(libc::SOL_SOCKET, libc::SO_REUSEPORT, &yes)?;
    // Without this, Linux hands over what other programs joined as well.
    #[cfg(target_os = "linux")]
    set(libc::IPPROTO_IP, libc::IP_MULTICAST_ALL, &0i32.to_ne_bytes())?;
    set(libc::IPPROTO_IP, libc::IP_MULTICAST_IF, &ip.octets())?;
    let mut at: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    at.sin_family = libc::AF_INET as _;
    at.sin_port = PORT.to_be();
    at.sin_addr.s_addr = u32::from(GROUP).to_be();
    ok(unsafe { libc::bind(fd, (&raw const at).cast(), size_of_val(&at) as u32) })?;
    socket.join_multicast_v4(&GROUP, &ip)?;
    socket.set_multicast_ttl_v4(255)?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

/// Announces the host until it is gone, on a thread of its own.
fn follow(bound: Arc<Mutex<Vec<SocketAddr>>>, computer: String, id: String) -> Result<()> {
    std::thread::Builder::new().name("announce".into()).spawn(move || {
        let mut on: Vec<Heard> = vec![];
        let mut entry = Entry::new(&computer, id.clone(), 0);
        let mut failed = false;
        while Arc::strong_count(&bound) > 1 {
            let all = bound.lock().map(|b| b.clone()).unwrap_or_default();
            let want: Vec<_> = all
                .iter()
                .filter_map(|a| match a.ip() {
                    IpAddr::V4(ip) if ip.is_private() => Some((ip, a.port())),
                    _ => None,
                })
                .collect();
            if let Some((_, port)) = want.first() {
                entry.port = *port;
            }
            on.retain(|h| want.iter().any(|(ip, _)| *ip == h.ip));
            for (ip, _) in want {
                if on.iter().any(|h| h.ip == ip) {
                    continue;
                }
                match Heard::open(ip) {
                    Ok(h) => on.push(h),
                    Err(e) if !failed => {
                        failed = true;
                        eprintln!("Not in the viewers' lists on {ip}: {e}");
                    }
                    Err(_) => {}
                }
            }
            for h in &mut on {
                // At once, then twice more in case one is lost.
                if h.said < 3 && h.since.elapsed() >= Duration::from_secs([0, 1, 3][h.said as usize]) {
                    h.said += 1;
                    h.say(&entry);
                }
            }
            let mut fds: Vec<_> = on
                .iter()
                .map(|h| libc::pollfd { fd: h.socket.as_raw_fd(), events: libc::POLLIN, revents: 0 })
                .collect();
            let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, CHECK.as_millis() as i32) };
            if n > 0 {
                on.iter_mut().for_each(|h| h.hear(&entry));
                // Whatever still comes in waits this long.
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    })?;
    Ok(())
}

/// Linux host: be found in the viewers' lists on this computer's own networks,
/// wherever `l` listens there (live_listen_lan). Call once, after
/// live_set_computer.
#[unsafe(no_mangle)]
pub extern "C" fn live_announce(l: &mut crate::Live, settings: &crate::Settings) -> i32 {
    crate::ffi::status(|| {
        ensure!(l.host);
        let id = crate::ffi::discovery_id(l, settings)?;
        let computer = l.computer.to_string_lossy().into_owned();
        follow(l.listener.bound(), computer, id)?;
        Ok(1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> Entry {
        Entry::new("Büro", "00112233445566778899aabbccddeeff".into(), 49873)
    }
    fn query(ask: &[(&[&str], u16)]) -> Vec<u8> {
        let mut out = vec![0, 7, 0, 0, 0, ask.len() as u8, 0, 0, 0, 0, 0, 0];
        for (labels, kind) in ask {
            put(&mut out, &name(labels));
            out.extend(kind.to_be_bytes());
            out.extend([0, 1]);
        }
        out
    }
    fn heard(packet: &[u8]) -> bool {
        questions(packet).is_some_and(|all| all.iter().any(|q| entry().asked(q)))
    }

    #[test]
    fn answers_only_for_itself() {
        assert!(heard(&query(&[(&["_LAMINAR", "_tcp", "Local"], PTR)])));
        assert!(heard(&query(&[(&["printer", "local"], A), (&["Büro", "_laminar", "_tcp", "local"], SRV)])));
        assert!(heard(&query(&[(&["laminar-0011223344556677", "local"], ANY)])));
        assert!(!heard(&query(&[(&["_http", "_tcp", "local"], PTR)])));
        assert!(!heard(&query(&[(&["other", "_laminar", "_tcp", "local"], SRV)])));
        // Its own packets come back.
        assert!(questions(&entry().answer(Ipv4Addr::new(192, 168, 1, 9), None)).is_none());
    }

    #[test]
    fn a_shortened_name_and_broken_packets() {
        // The second question's name ends in the first one's.
        let mut packet = query(&[(&["_laminar", "_tcp", "local"], TXT)]);
        packet[5] = 2;
        packet.extend([5, b'B', 0xc3, 0xbc, b'r', b'o', 0xc0, 12, 0, 33, 0, 1]);
        assert!(heard(&packet));
        for n in 0..packet.len() {
            assert!(questions(&packet[..n]).is_none(), "{n}");
        }
        // A name that points at itself, and two that point at each other's labels.
        let head = [0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for tail in [&[0xc0, 12, 0, 12, 0, 1][..], &[1, b'a', 0xc0, 12, 0, 12, 0, 1], &[0x80, 0, 0, 12, 0, 1]] {
            assert!(questions(&[&head[..], tail].concat()).is_none());
        }
        for at in 0..packet.len() {
            for byte in [0, 1, 0x3f, 0x40, 0xc0, 0xff] {
                let mut p = packet.clone();
                p[at] = byte;
                let _ = questions(&p);
            }
        }
    }

    #[test]
    fn a_plain_program_gets_its_question_back() {
        let packet = query(&[(&["_laminar", "_tcp", "local"], PTR)]);
        let all = questions(&packet).unwrap();
        let out = entry().answer(Ipv4Addr::new(10, 0, 0, 2), Some((7, &all[0])));
        assert_eq!(out[..6], [0, 7, 0x84, 0, 0, 1]);
        assert_eq!(out[12..packet.len()], packet[12..]);
        assert!(out.ends_with(&[0, 1, 0, 1, 0, 0, 0, 10, 0, 4, 10, 0, 0, 2]));
    }

    #[test]
    fn a_long_name_ends_between_letters() {
        let e = Entry::new(&"ü".repeat(40), "00".repeat(16), 1);
        assert_eq!(e.instance[0].len(), 62);
    }
}
