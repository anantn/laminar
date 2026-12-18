//! Where viewers can reach this computer, for its sharing page: only
//! addresses the host listens on now, and only names that lead there. When
//! there is none, why; and what was chosen but isn't used.
use crate::listen::{Allow, Listeners, lan_addresses, present, tailnet_addresses};
use crate::share::Address;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Ports nobody has to type: viewers try them by themselves (`viewer::find`).
/// A Windows PC's old one is shown, for viewers from before that.
const USUAL: [u16; 2] = [crate::viewer::PORT, crate::viewer::OLD_PORTS[0]];
const CHECK: Duration = Duration::from_secs(1);
/// Names are looked up again this often: Tailscale's DNS can come later.
const NAMES: Duration = Duration::from_secs(30);

/// A host's listeners and what it was asked to listen on.
pub struct At {
    pub bound: Arc<Mutex<Vec<SocketAddr>>>,
    tailnet: bool,
    lan: bool,
    kept: Option<Ipv4Addr>,
    allow: Option<Allow>,
}
impl At {
    pub fn of(l: &Listeners) -> Self {
        Self { bound: l.bound(), tailnet: l.tailnet, lan: l.lan, kept: l.kept, allow: l.allow }
    }
}

/// What a device types to reach this computer now, without names.
pub fn addresses(l: &Listeners) -> Vec<String> {
    let bound = l.bound().lock().map(|b| b.clone()).unwrap_or_default();
    describe(&reachable(&bound, &tailnet_addresses()), &[]).into_iter().map(|a| a.address).collect()
}

/// Reports the addresses and what it waits for at each change, on a thread
/// of its own, until `tell` says no.
pub fn follow(
    at: At,
    tell: impl Fn(Vec<Address>, String) -> bool + Send + 'static,
) -> anyhow::Result<()> {
    std::thread::Builder::new().name("share-reach".into()).spawn(move || {
        let mut last = None;
        let mut names: Vec<(SocketAddrV4, String)> = Vec::new();
        let mut looked: Option<Instant> = None;
        loop {
            let bound = at.bound.lock().map(|b| b.clone()).unwrap_or_default();
            let tailscale = tailnet_addresses();
            let open = reachable(&bound, &tailscale);
            let (some, all) = if at.lan {
                (!lan_addresses(at.allow).is_empty(), !lan_addresses(None).is_empty())
            } else {
                (false, false)
            };
            let why = match at.kept {
                Some(ip) if !present(ip) => "address",
                Some(_) if open.is_empty() => "starting",
                _ if !open.is_empty() => skipped(at.lan, some, all),
                _ => waiting(&bound, at.tailnet, at.lan, some, all),
            };
            let mut say = |names: &[(SocketAddrV4, String)]| {
                let now = (describe(&open, names), why.to_string());
                if last.as_ref() == Some(&now) {
                    return true;
                }
                last = Some(now.clone());
                tell(now.0, now.1)
            };
            // The addresses at once; a slow name server only delays names.
            names.retain(|(at, _)| open.iter().any(|(_, a)| a == at));
            if !say(&names) {
                return;
            }
            let new = open.iter().any(|(_, a)| !names.iter().any(|(at, _)| at == a));
            if !open.is_empty() && (new || looked.is_none_or(|t| t.elapsed() > NAMES)) {
                names = open.iter().map(|(via, a)| (*a, name(via, *a))).collect();
                looked = Some(Instant::now());
                if !say(&names) {
                    return;
                }
            }
            // Also notices the engine's end: `tell` runs only on a change.
            std::thread::sleep(CHECK);
            if Arc::strong_count(&at.bound) == 1 {
                return;
            }
        }
    })?;
    Ok(())
}

/// The addresses other computers can use: this network first, it is what
/// most people have.
fn reachable(bound: &[SocketAddr], tailscale: &[Ipv4Addr]) -> Vec<(&'static str, SocketAddrV4)> {
    let mut open: Vec<_> = bound
        .iter()
        .filter_map(|a| match a {
            SocketAddr::V4(a) if !a.ip().is_loopback() && !a.ip().is_unspecified() => {
                Some((if tailscale.contains(a.ip()) { "tailscale" } else { "network" }, *a))
            }
            _ => None,
        })
        .collect();
    open.sort();
    open.dedup();
    open
}

/// What was chosen but isn't used, while the computer can be reached
/// another way: this network, when the host may not use it.
fn skipped(lan: bool, some: bool, all: bool) -> &'static str {
    if lan && all && !some { "public" } else { "" }
}

/// Why nobody can reach this computer. `some`: a network the host may use is
/// there; `all`: any network is.
fn waiting(bound: &[SocketAddr], tailnet: bool, lan: bool, some: bool, all: bool) -> &'static str {
    match (tailnet, lan) {
        (_, true) if some => "starting", // the listener follows within seconds
        (_, true) if all => "public",
        (_, true) => "network",
        (true, false) => "tailscale",
        (false, false) if bound.is_empty() => "address",
        (false, false) => "local",
    }
}

fn describe(open: &[(&'static str, SocketAddrV4)], names: &[(SocketAddrV4, String)]) -> Vec<Address> {
    let port = |host: &str, at: &SocketAddrV4| match at.port() {
        p if USUAL.contains(&p) => host.to_string(),
        p => format!("{host}:{p}"),
    };
    open.iter()
        .map(|(via, at)| Address {
            via: via.to_string(),
            name: names
                .iter()
                .find(|(a, n)| a == at && !n.is_empty())
                .map(|(_, n)| port(n, at))
                .unwrap_or_default(),
            address: port(&at.ip().to_string(), at),
        })
        .collect()
}

/// A name that leads to `at`: Tailscale's own, or this computer's on the
/// local network. Empty when a look-up doesn't confirm it.
fn name(via: &str, at: SocketAddrV4) -> String {
    let name = if via == "tailscale" { reverse(*at.ip()) } else { local_name() };
    match name {
        Some(n) if leads(&n, at) => n,
        _ => String::new(),
    }
}
fn leads(name: &str, at: SocketAddrV4) -> bool {
    (name, at.port()).to_socket_addrs().is_ok_and(|mut all| all.any(|a| a == SocketAddr::V4(at)))
}
/// "studio.local", as this network's computers find it.
fn local_name() -> Option<String> {
    Some(format!("{}.local", first_label(&host_name()?)?))
}
fn first_label(host: &str) -> Option<String> {
    let label = host.trim().split('.').next()?;
    (!label.is_empty()).then(|| label.to_lowercase())
}

#[cfg(unix)]
fn host_name() -> Option<String> {
    let mut b = [0u8; 256];
    let ok = unsafe { libc::gethostname(b.as_mut_ptr().cast(), b.len() - 1) } == 0;
    text(ok, &b)
}
#[cfg(unix)]
fn reverse(ip: Ipv4Addr) -> Option<String> {
    let mut sa: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    sa.sin_family = libc::AF_INET as _;
    #[cfg(target_vendor = "apple")]
    {
        sa.sin_len = size_of::<libc::sockaddr_in>() as u8;
    }
    sa.sin_addr.s_addr = u32::from(ip).to_be();
    let mut b = [0u8; 1025];
    let ok = unsafe {
        libc::getnameinfo(
            (&raw const sa).cast(),
            size_of::<libc::sockaddr_in>() as _,
            b.as_mut_ptr().cast(),
            b.len() as _,
            std::ptr::null_mut(),
            0,
            libc::NI_NAMEREQD,
        )
    } == 0;
    text(ok, &b).map(|n| n.trim_end_matches('.').to_string())
}
#[cfg(windows)]
fn host_name() -> Option<String> {
    use windows_sys::Win32::Networking::WinSock::gethostname;
    started();
    let mut b = [0u8; 256];
    let ok = unsafe { gethostname(b.as_mut_ptr(), b.len() as i32) } == 0;
    text(ok, &b)
}
#[cfg(windows)]
fn reverse(ip: Ipv4Addr) -> Option<String> {
    use windows_sys::Win32::Networking::WinSock::{AF_INET, NI_NAMEREQD, SOCKADDR_IN, getnameinfo};
    started();
    let mut sa: SOCKADDR_IN = unsafe { std::mem::zeroed() };
    sa.sin_family = AF_INET;
    sa.sin_addr.S_un.S_addr = u32::from(ip).to_be();
    let mut b = [0u8; 1025];
    let ok = unsafe {
        getnameinfo(
            (&raw const sa).cast(),
            size_of::<SOCKADDR_IN>() as i32,
            b.as_mut_ptr(),
            b.len() as u32,
            std::ptr::null_mut(),
            0,
            NI_NAMEREQD as i32,
        )
    } == 0;
    text(ok, &b).map(|n| n.trim_end_matches('.').to_string())
}
/// Winsock is up once the standard library has used a socket.
#[cfg(windows)]
fn started() {
    let _ = std::net::UdpSocket::bind("127.0.0.1:0");
}
fn text(ok: bool, b: &[u8]) -> Option<String> {
    let end = b.iter().position(|c| *c == 0)?;
    let s = ok.then(|| String::from_utf8_lossy(&b[..end]).into_owned())?;
    (!s.is_empty() && s.parse::<IpAddr>().is_err()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn only_what_others_can_reach_is_shown() {
        let bound = [at("127.0.0.1:49761"), at("100.64.0.12:49761"), at("192.168.1.20:49761")];
        let open = reachable(&bound, &["100.64.0.12".parse().unwrap()]);
        let named = [("192.168.1.20:49761".parse().unwrap(), "studio.local".to_string())];
        let shown = describe(&open, &named);
        assert_eq!(shown.len(), 2);
        assert_eq!((&*shown[0].via, &*shown[0].name, &*shown[0].address), ("network", "studio.local", "192.168.1.20"));
        assert_eq!((&*shown[1].via, &*shown[1].name, &*shown[1].address), ("tailscale", "", "100.64.0.12"));
        assert!(reachable(&bound[..1], &[]).is_empty());
        // So does the port of new hosts. Another has to be typed.
        let open = reachable(&[at("192.168.1.24:8789")], &[]);
        assert_eq!(&*describe(&open, &[])[0].address, "192.168.1.24");
        let open = reachable(&[at("192.168.1.24:49790")], &[]);
        let shown = describe(&open, &[(open[0].1, "desk.local".into())]);
        assert_eq!((&*shown[0].name, &*shown[0].address), ("desk.local:49790", "192.168.1.24:49790"));
    }

    #[test]
    fn says_what_it_waits_for() {
        let own = [at("127.0.0.1:49761")];
        assert_eq!(waiting(&own, true, false, false, false), "tailscale");
        assert_eq!(waiting(&own, true, true, false, false), "network");
        assert_eq!(waiting(&own, true, true, false, true), "public");
        assert_eq!(waiting(&own, true, true, true, true), "starting");
        assert_eq!(waiting(&[], false, false, false, false), "address");
        assert_eq!(waiting(&own, false, false, false, false), "local");
        // Reachable over Tailscale, but this network was chosen too.
        assert_eq!(skipped(true, false, true), "public");
        assert_eq!(skipped(true, true, true), "");
        assert_eq!(skipped(true, false, false), ""); // no network at all
        assert_eq!(skipped(false, false, true), "");
    }

    #[test]
    fn a_name_must_lead_to_the_address() {
        assert!(leads("localhost", "127.0.0.1:49761".parse().unwrap()));
        assert!(!leads("localhost", "192.0.2.1:49761".parse().unwrap()));
        assert_eq!(first_label("Studio.lan").as_deref(), Some("studio"));
        assert_eq!(first_label(""), None);
    }

    /// A real listener: its address shows, a closed one goes, and the thread ends.
    #[test]
    fn follows_the_listener() -> anyhow::Result<()> {
        let mut l = Listeners::default();
        l.tailnet = true;
        let (tx, rx) = std::sync::mpsc::channel();
        follow(At::of(&l), move |a, w| tx.send((a, w)).is_ok())?;
        let next = || rx.recv_timeout(Duration::from_secs(10));
        assert_eq!(next()?, (vec![], "tailscale".into()));
        // Without a network this computer has only itself; nothing to show.
        let Some(ip) = lan_addresses(None).into_iter().next() else { return Ok(()) };
        l.bind(SocketAddr::from((ip, 0)))?;
        let port = l.local_addr().unwrap().port();
        let (shown, why) = next()?;
        assert_eq!((shown[0].address.clone(), why), (format!("{ip}:{port}"), String::new()));
        l.clear();
        while next()?.1 != "tailscale" {} // its name may come first
        drop(l);
        let end = loop {
            if let Err(e) = next() {
                break e;
            }
        };
        assert_eq!(end, std::sync::mpsc::RecvTimeoutError::Disconnected);
        Ok(())
    }
}
