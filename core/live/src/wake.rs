//! Waking a computer that sleeps. A host tells its paired viewers the addresses
//! of its network cards (`Hello::wake`), and they keep them with the pairing. When
//! a person connects and nothing answers, the viewer sends the usual wake packet
//! to its own network, and asks the other computers it is paired with to send it
//! on theirs. So it works from another network too, and from an iPhone, which
//! may not send to a whole network.
use crate::listen::{lan_ip, physical};
use crate::pair::Vault;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::time::Duration;

/// How long to keep dialing a computer that was woken: a PC that slept answers in
/// a few seconds, one that has to start from its disk in half a minute.
/// cbindgen:ignore
pub const PATIENCE: Duration = Duration::from_secs(60);
const CARDS: usize = 4;
/// A sleeping card can miss one.
const AGAIN: [Duration; 3] = [Duration::ZERO, Duration::from_secs(2), Duration::from_secs(8)];

type Card = [u8; 6];
fn read(text: &str) -> Option<Card> {
    let mut parts = text.split(':');
    let mut card = [0; 6];
    for byte in &mut card {
        let part = parts.next().filter(|p| p.len() == 2)?;
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    // Not a group's address, and not an empty one.
    (parts.next().is_none() && card[0] & 1 == 0 && card != [0; 6]).then_some(card)
}
fn text(card: Card) -> String {
    card.map(|b| format!("{b:02x}")).join(":")
}
/// Only what is an address, from the other end.
pub fn accept(cards: &[String]) -> Vec<String> {
    cards.iter().filter_map(|c| read(c)).take(CARDS).map(text).collect()
}

/// This computer's own network cards on a private network.
pub fn cards() -> Vec<String> {
    let mut all: Vec<_> = networks()
        .into_iter()
        .filter(|n| physical(&n.name, n.index))
        .filter_map(|n| card(&n.name, n.index).and_then(|c| read(&c)).map(text))
        .collect();
    all.dedup();
    all.truncate(CARDS);
    all
}
#[cfg(target_os = "linux")]
fn card(name: &str, _: Option<u32>) -> Option<String> {
    let at = std::path::Path::new("/sys/class/net").join(name).join("address");
    Some(std::fs::read_to_string(at).ok()?.trim().to_owned())
}
#[cfg(target_os = "macos")]
fn card(name: &str, _: Option<u32>) -> Option<String> {
    let mut list = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return None;
    }
    let (mut at, mut found) = (list, None);
    while let Some(i) = unsafe { at.as_ref() } {
        at = i.ifa_next;
        let Some(address) = (unsafe { i.ifa_addr.as_ref() }) else { continue };
        if i32::from(address.sa_family) != libc::AF_LINK
            || unsafe { std::ffi::CStr::from_ptr(i.ifa_name) }.to_bytes() != name.as_bytes()
        {
            continue;
        }
        let link = i.ifa_addr.cast::<libc::sockaddr_dl>();
        let (skip, size) = unsafe { ((*link).sdl_nlen as usize, (*link).sdl_alen as usize) };
        if size == 6 {
            // The name comes first, and a long one goes past the struct's own array.
            let data = unsafe { std::ptr::addr_of!((*link).sdl_data).cast::<u8>().add(skip) };
            found = Some(text(unsafe { data.cast::<Card>().read_unaligned() }));
        }
        break;
    }
    unsafe { libc::freeifaddrs(list) };
    found
}
#[cfg(windows)]
fn card(_: &str, index: Option<u32>) -> Option<String> {
    let row = crate::listen::row(index?)?;
    (row.PhysicalAddressLength == 6).then(|| text(std::array::from_fn(|i| row.PhysicalAddress[i])))
}
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn card(_: &str, _: Option<u32>) -> Option<String> {
    None
}

struct Network {
    name: String,
    index: Option<u32>,
    ip: Ipv4Addr,
    everyone: Ipv4Addr,
}
fn networks() -> Vec<Network> {
    let all = if_addrs::get_if_addrs().unwrap_or_default();
    all.into_iter()
        .filter(|i| i.is_oper_up() && !i.is_loopback() && !i.is_p2p)
        .filter_map(|i| match &i.addr {
            if_addrs::IfAddr::V4(v4) if lan_ip(v4.ip) => {
                let everyone = Ipv4Addr::from(u32::from(v4.ip) | !u32::from(v4.netmask));
                Some(Network { ip: v4.ip, everyone, name: i.name, index: i.index })
            }
            _ => None,
        })
        .collect()
}

fn packet(card: Card) -> Vec<u8> {
    [&[0xff; 6][..], &card.repeat(16)].concat()
}
/// Sends the packet once to every private network this device is on. How many of
/// those took it.
pub fn call(cards: &[String]) -> usize {
    let networks = networks();
    let to = networks.iter().map(|n| (n.ip, n.everyone));
    send(to, 9, cards)
}
fn send(networks: impl Iterator<Item = (Ipv4Addr, Ipv4Addr)>, port: u16, cards: &[String]) -> usize {
    let packets: Vec<_> = cards.iter().filter_map(|c| read(c)).take(CARDS).map(packet).collect();
    networks
        .filter(|(ip, everyone)| {
            let Ok(socket) = UdpSocket::bind((IpAddr::V4(*ip), 0)) else { return false };
            let _ = socket.set_broadcast(true);
            packets.iter().filter(|p| socket.send_to(p, (*everyone, port)).is_ok()).count() > 0
        })
        .count()
}

/// Whether nothing answered, as when a computer sleeps. One that refuses is awake.
pub fn silent(cause: &str) -> bool {
    let cause = cause.to_ascii_lowercase();
    ["timed out", "unreachable", "no route", "host is down", "lookup", "os error 10060", "os error 10065", "os error 10051", "os error 11001"]
        .iter()
        .any(|s| cause.contains(s))
}

/// Viewer: wakes the computer this pairing is with, from here, or through another one
/// by its address and pairing. Returns at once: whether it ever said how.
pub fn start(saved: &[u8], through: Option<(String, Vec<u8>)>) -> bool {
    let cards = serde_json::from_slice::<Vault>(saved).map(|v| accept(&v.wake)).unwrap_or_default();
    if cards.is_empty() {
        return false;
    }
    std::thread::spawn(move || {
        again(|| match &through {
            Some((address, saved)) => _ = ask(address, saved, &cards),
            None => _ = call(&cards),
        })
    });
    true
}
fn again(once: impl Fn()) {
    let began = std::time::Instant::now();
    for at in AGAIN {
        std::thread::sleep(at.saturating_sub(began.elapsed()));
        once();
    }
}
fn ask(address: &str, saved: &[u8], cards: &[String]) -> anyhow::Result<()> {
    use std::net::ToSocketAddrs;
    let to = address.to_socket_addrs()?.find(|a| crate::pair::allowed(a.ip()));
    let tcp = std::net::TcpStream::connect_timeout(&to.ok_or(std::io::Error::from(std::io::ErrorKind::NotFound))?, Duration::from_secs(2))?;
    crate::pair::ask_wake(tcp, saved, cards)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_cards_address_is_taken() {
        let of = |all: &[&str]| accept(&all.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(of(&["A4:bb:6d:00:01:02"]), ["a4:bb:6d:00:01:02"]);
        let bad = ["", "a4:bb:6d:00:01", "a4:bb:6d:00:01:02:03", "a4bb6d000102", "ff:ff:ff:ff:ff:ff", "00:00:00:00:00:00", "+4:bb:6d:00:01:02:"];
        assert!(of(&bad).is_empty());
        assert_eq!(of(&["a4:bb:6d:00:01:02"; 9]).len(), CARDS);
        // This computer's own are of that kind.
        assert_eq!(accept(&cards()), cards());
    }
    #[test]
    fn the_packet_arrives() {
        let there = UdpSocket::bind("127.0.0.1:0").unwrap();
        there.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let here = Ipv4Addr::LOCALHOST;
        let port = there.local_addr().unwrap().port();
        assert_eq!(send([(here, here)].into_iter(), port, &["a4:bb:6d:00:01:02".into()]), 1);
        let mut got = [0; 200];
        assert_eq!(there.recv(&mut got).unwrap(), 102);
        assert_eq!(got[..6], [0xff; 6]);
        assert!(got[6..102].chunks(6).all(|c| c == [0xa4, 0xbb, 0x6d, 0, 1, 2]));
    }
    #[test]
    fn a_computer_that_refuses_is_awake() {
        assert!(silent("connection timed out") && silent("No route to host (os error 65)"));
        assert!(!silent("Connection refused (os error 61)") && !silent(crate::BUSY));
    }
}
