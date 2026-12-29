//! Serve the page, and carry its signalling to the hosts it lists: this
//! computer when the host serves it, or those named on laminar-web's command
//! line. A page can't open TCP. Everything that crosses here is the sealed
//! exchange a native viewer would send, so this program learns no secrets,
//! and pictures, sound and input go straight between the page and the host.
use anyhow::{Context, Result, ensure};
use base64ct::{Base64, Encoding};
use sha1::{Digest, Sha1};
use std::{
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

const LIMIT: usize = 1 << 20;
const CONNECTIONS: usize = 32;
// The page keeps pairing credentials, so nothing foreign may run in or frame it.
const POLICY: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; \
    worker-src 'self'; style-src 'self'; img-src 'self' blob: data:; connect-src 'self'; \
    media-src 'self' blob:; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// The page's files, as built with this program. The viewer itself is missing
/// from a build made without clients/web/build.sh, and then nothing is served.
macro_rules! files {
    ($($name:literal: $kind:literal),*) => {
        &[$(($name, $kind, include_bytes!(concat!("../web/", $name)))),*]
    };
}
const FILES: &[(&str, &str, &[u8])] = files! {
    "index.html": "text/html; charset=utf-8", "style.css": "text/css",
    "main.js": "text/javascript", "worker.js": "text/javascript", "keys.js": "text/javascript",
    "system.js": "text/javascript", "book.js": "text/javascript", "sessions.js": "text/javascript",
    "panel.js": "text/javascript", "ring.js": "text/javascript", "edit.js": "text/javascript", "shortcuts.js": "text/javascript", "scicons.js": "text/javascript", "pads.js": "text/javascript", "voice.js": "text/javascript", "say.js": "text/javascript", "tap.js": "text/javascript",
    "mark.svg": "image/svg+xml",
    "app.webmanifest": "application/manifest+json", "icon-192.png": "image/png", "icon-512.png": "image/png"
};
const VIEWER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/laminar.wasm"));
/// Whether this build has the page.
pub fn built() -> bool {
    !VIEWER.is_empty()
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Site {
    /// The names this page answers to, each with its port.
    pub names: Vec<String>,
    /// Only these Tailscale accounts, if any are named.
    pub users: Vec<String>,
    /// Files from here instead of the built-in ones, while working on them.
    pub page: Option<PathBuf>,
    /// The computers it lists, by name, and where each host listens.
    pub hosts: Vec<(String, String)>,
}

struct Request {
    path: String,
    headers: Vec<(String, String)>,
}
impl Request {
    fn read(s: &mut TcpStream) -> Result<Self> {
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        let (mut head, from) = (Vec::new(), Instant::now());
        while !head.ends_with(b"\r\n\r\n") {
            ensure!(head.len() < 16384, "request too large");
            ensure!(from.elapsed() < Duration::from_secs(5), "request too slow");
            let mut b = [0];
            s.read_exact(&mut b)?;
            head.push(b[0]);
        }
        Self::parse(std::str::from_utf8(&head)?)
    }
    fn parse(head: &str) -> Result<Self> {
        let mut lines = head.split("\r\n");
        let mut first = lines.next().context("request")?.split(' ');
        ensure!(first.next() == Some("GET"), "only GET");
        let path = first
            .next()
            .context("path")?
            .split('?')
            .next()
            .unwrap()
            .to_owned();
        let headers = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_owned()))
            .collect();
        Ok(Self { path, headers })
    }
    fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map_or("", |(_, v)| v)
    }
}
impl Site {
    /// A foreign site must not reach this one through a name it controls,
    /// nor open a socket from its own page.
    fn trusted(&self, r: &Request, socket: bool) -> bool {
        let host = r.header("host");
        let origin = r.header("origin");
        let same = origin.split_once("://").is_some_and(|(_, o)| o == host);
        self.names.iter().any(|n| n == host) && (same || (!socket && origin.is_empty()))
    }
    /// Serve writes this header itself and drops one that a visitor sent.
    /// It is missing for a tagged device and for the public Funnel.
    fn welcome(&self, r: &Request) -> bool {
        let user = r.header("tailscale-user-login");
        self.users.is_empty() || self.users.iter().any(|u| u == user)
    }
    /// /host/N, or /host/N/PORT where that host shows one more monitor. The system
    /// gives it that port, so nothing below those is reached this way.
    fn address(&self, path: &str) -> Option<String> {
        let path = path.strip_prefix("/host/")?;
        let (n, port) = path.split_once('/').map_or((path, None), |(n, port)| (n, Some(port)));
        let address = &self.hosts.get(n.parse::<usize>().ok()?)?.1;
        let Some(port) = port else { return Some(address.clone()) };
        let port = port.parse::<u16>().ok().filter(|p| *p >= 32768)?;
        Some(format!("{}:{port}", address.rsplit_once(':')?.0))
    }
    fn serve(&self, mut s: TcpStream) -> Result<()> {
        let r = Request::read(&mut s)?;
        if !self.welcome(&r) {
            let why = b"This page is for another Tailscale account.";
            return reply(&mut s, "403 Forbidden", "text/plain", why);
        }
        let socket = r.header("upgrade").eq_ignore_ascii_case("websocket");
        if !self.trusted(&r, socket) {
            return reply(&mut s, "403 Forbidden", "text/plain", b"Unknown name");
        }
        if socket {
            let address = self.address(&r.path).context("unknown host")?;
            let further = r.path.matches('/').count() == 3;
            return bridge(s, r.header("sec-websocket-key"), &address, further);
        }
        if r.path == "/hosts" {
            // One name per line, in the order of their /host/ numbers.
            let names: Vec<_> = self.hosts.iter().map(|h| &h.0[..]).collect();
            return reply(
                &mut s,
                "200 OK",
                "text/plain; charset=utf-8",
                names.join("\n").as_bytes(),
            );
        }
        let file = match r.path.strip_prefix('/') {
            Some("") => "index.html",
            file => file.unwrap_or_default(),
        };
        let viewer = ("laminar.wasm", "application/wasm", VIEWER);
        let Some((file, kind, built)) = FILES.iter().chain([&viewer]).find(|f| f.0 == file) else {
            return reply(&mut s, "404 Not Found", "text/plain", b"Not found");
        };
        match &self.page {
            Some(from) => reply(
                &mut s,
                "200 OK",
                kind,
                &std::fs::read(from.join(file)).context(*file)?,
            ),
            None => reply(&mut s, "200 OK", kind, built),
        }
    }
}
/// One of the CONNECTIONS, given back however its thread ends.
struct Place(Arc<AtomicUsize>);
impl Place {
    fn take(open: &Arc<AtomicUsize>) -> Self {
        open.fetch_add(1, Relaxed);
        Self(open.clone())
    }
}
impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

/// A page being served. It ends when this is dropped; connections it already
/// has end by themselves.
pub struct Door {
    at: SocketAddr,
    shut: Arc<AtomicBool>,
}
impl Door {
    /// Serves `site` on `listener` until dropped.
    pub fn open(listener: TcpListener, site: Site) -> Result<Self> {
        let door = Self {
            at: listener.local_addr()?,
            shut: Arc::default(),
        };
        // Anyone who reaches this port directly could write the header.
        ensure!(
            site.users.is_empty() || door.at.ip().is_loopback(),
            "an account can be checked only behind Tailscale, on this computer's own address"
        );
        let (site, open, shut) = (
            Arc::new(site),
            Arc::new(AtomicUsize::new(0)),
            door.shut.clone(),
        );
        thread::Builder::new().name("page".into()).spawn(move || {
            for s in listener.incoming() {
                if shut.load(Relaxed) {
                    return;
                }
                let Ok(s) = s else {
                    // Out of files, for example. Don't spin.
                    thread::sleep(Duration::from_millis(100));
                    continue;
                };
                if open.load(Relaxed) >= CONNECTIONS {
                    continue;
                }
                let (site, place) = (site.clone(), Place::take(&open));
                let work = move || {
                    let _place = place;
                    if let Err(e) = site.serve(s) {
                        eprintln!("page: {e:#}");
                    }
                };
                // Without a thread the closure is dropped, and its place with it.
                let _ = thread::Builder::new().name("page".into()).spawn(work);
            }
        })?;
        Ok(door)
    }
    pub fn address(&self) -> SocketAddr {
        self.at
    }
}
impl Drop for Door {
    fn drop(&mut self) {
        self.shut.store(true, Relaxed);
        // Wakes the listener so it sees that.
        let _ = TcpStream::connect_timeout(&self.at, Duration::from_secs(1));
    }
}
fn reply(s: &mut TcpStream, status: &str, kind: &str, body: &[u8]) -> Result<()> {
    write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Cache-Control: no-cache\r\nX-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\nCross-Origin-Opener-Policy: same-origin\r\n\
         Cross-Origin-Embedder-Policy: require-corp\r\n\
         Content-Security-Policy: {POLICY}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    Ok(s.write_all(body)?)
}

fn accept(key: &str) -> String {
    let digest = Sha1::digest([key.as_bytes(), b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"].concat());
    Base64::encode_string(&digest)
}
/// The next message's bytes, or None when the page closed.
fn message(s: &mut impl Read) -> Result<Option<Vec<u8>>> {
    let mut h = [0; 2];
    if s.read_exact(&mut h).is_err() || h[0] & 15 == 8 {
        return Ok(None);
    }
    ensure!(
        h[0] == 0x82 && h[1] & 128 != 0,
        "expected one masked binary frame"
    );
    let mut n = u64::from(h[1] & 127);
    if n > 125 {
        let mut b = [0; 8];
        s.read_exact(&mut b[if n == 126 { 6 } else { 0 }..])?;
        n = u64::from_be_bytes(b);
    }
    ensure!(n <= LIMIT as u64, "message too large");
    let (mut mask, mut data) = ([0; 4], vec![0; n as usize]);
    s.read_exact(&mut mask)?;
    s.read_exact(&mut data)?;
    data.iter_mut()
        .zip(mask.iter().cycle())
        .for_each(|(b, m)| *b ^= m);
    Ok(Some(data))
}
fn frame(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x82];
    if data.len() < 126 {
        out.push(data.len() as u8);
    } else {
        out.push(126);
        out.extend((data.len() as u16).to_be_bytes());
    }
    out.extend(data);
    out
}
/// Longer than the three minutes that a code counts down on the page.
const PAIRING: Duration = Duration::from_secs(200);
/// What a paired viewer says first, and the host's answer to it, as bytes.
const CALL: usize = 42;
const ANSWER: usize = 33;
// Only the host serving its own page can recognise the bridge before the code
// is typed. Match both ends of this connection, never a name or an IP alone.
static BRIDGES: std::sync::Mutex<Vec<(SocketAddr, SocketAddr)>> = std::sync::Mutex::new(Vec::new());
pub fn from_page(stream: &TcpStream) -> bool {
    let (Ok(peer), Ok(local)) = (stream.peer_addr(), stream.local_addr()) else { return false };
    BRIDGES.lock().unwrap().contains(&(peer, local))
}

/// `further`: at a port the page named, where something else may listen that trusts this
/// computer. So nothing goes there but one viewer's call, until a host has answered it.
fn bridge(mut page: TcpStream, key: &str, address: &str, further: bool) -> Result<()> {
    ensure!(key.len() == 24, "websocket key");
    let mut host = address
        .to_socket_addrs()?
        .find_map(|a| TcpStream::connect_timeout(&a, Duration::from_secs(3)).ok())
        .with_context(|| format!("can't reach {address}"))?;
    host.set_nodelay(true)?;
    page.set_nodelay(true)?;
    write!(
        page,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {}\r\n\r\n",
        accept(key)
    )?;
    page.set_read_timeout(Some(PAIRING))?;
    host.set_read_timeout(Some(PAIRING))?;
    let mut total = 0;
    if further {
        let call = message(&mut page)?.unwrap_or_default();
        ensure!(call.len() == CALL && matches!(call[0], b'V' | b'T'), "not a viewer's call");
        host.write_all(&call)?;
        let mut answer = [0; ANSWER];
        host.set_read_timeout(Some(Duration::from_secs(10)))?;
        host.read_exact(&mut answer).context("no host there")?;
        host.set_read_timeout(Some(PAIRING))?;
        page.write_all(&frame(&answer))?;
        total = CALL;
    }
    let (mut from, mut to) = (host.try_clone()?, page.try_clone()?);
    let back = thread::spawn(move || {
        let (mut buf, mut total) = ([0; 16384], 0);
        while let Ok(n @ 1..) = from.read(&mut buf) {
            total += n;
            if total > LIMIT || to.write_all(&frame(&buf[..n])).is_err() {
                break;
            }
        }
        let _ = to.write_all(&[0x88, 0]);
        let _ = to.shutdown(Shutdown::Both);
    });
    let connection = (host.local_addr()?, host.peer_addr()?);
    BRIDGES.lock().unwrap().push(connection);
    while let Ok(Some(data)) = message(&mut page) {
        total += data.len();
        if total > LIMIT || host.write_all(&data).is_err() {
            break;
        }
    }
    BRIDGES.lock().unwrap().retain(|c| *c != connection);
    let _ = host.shutdown(Shutdown::Both);
    let _ = back.join();
    Ok(())
}

#[test]
fn only_our_own_page_reaches_a_host() -> Result<()> {
    let site = Site {
        names: vec!["localhost:8790".into()],
        users: vec![],
        page: None,
        hosts: vec![("a".into(), "a.example:8778".into()), ("b".into(), "[::1]:8778".into())],
    };
    let at = |path| site.address(path).unwrap_or_default();
    assert_eq!(at("/host/0"), "a.example:8778");
    assert_eq!(at("/host/1/50123"), "[::1]:50123");
    for path in ["/host/2", "/host/0/22", "/host/0/65536", "/host/0/50123/x", "/host/", "/hosts"] {
        assert_eq!(at(path), "", "{path}");
    }
    let ask = |host: &str, origin: &str| {
        Request::parse(&format!(
            "GET /host/0?x HTTP/1.1\r\nHost: {host}\r\n{origin}\r\n\r\n"
        ))
    };
    let page = ask("localhost:8790", "Origin: http://localhost:8790")?;
    assert_eq!(page.path, "/host/0");
    assert!(site.trusted(&page, true));
    // Another site, a name that points here, and a tool without an origin.
    assert!(!site.trusted(
        &ask("localhost:8790", "Origin: https://evil.example")?,
        true
    ));
    assert!(!site.trusted(&ask("evil.example", "Origin: http://evil.example")?, true));
    assert!(!site.trusted(&ask("localhost:8790", "")?, true));
    assert!(site.trusted(&ask("localhost:8790", "")?, false));
    assert!(!site.trusted(&ask("evil.example", "")?, false));
    assert!(Request::parse("POST / HTTP/1.1\r\n\r\n").is_err());
    Ok(())
}
#[test]
fn only_the_connection_from_the_embedded_page_is_known_before_pairing() -> Result<()> {
    let host = TcpListener::bind("127.0.0.1:0")?;
    let at = host.local_addr()?.to_string();
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut page = TcpStream::connect(listener.local_addr()?)?;
    let (s, _) = listener.accept()?;
    let door = thread::spawn(move || bridge(s, "dGhlIHNhbXBsZSBub25jZQ==", &at, false));
    page.write_all(&[0x82, 129, 0, 0, 0, 0, b'R'])?;
    let mut via = host.accept()?.0;
    via.set_read_timeout(Some(Duration::from_secs(2)))?;
    via.read_exact(&mut [0])?;
    assert!(from_page(&via));
    let _native = TcpStream::connect(host.local_addr()?)?;
    assert!(!from_page(&host.accept()?.0));
    drop(page);
    door.join().unwrap()?;
    assert!(!from_page(&via));
    Ok(())
}

/// A page that names a port gets nothing through to a program that isn't a host.
#[test]
fn a_named_port_takes_only_a_viewers_call() -> Result<()> {
    let masked = |data: &[u8]| {
        let mut f = vec![0x82, 128 | data.len() as u8, 0, 0, 0, 0];
        f.extend(data);
        f
    };
    // What the program at that port says once it was called, what the page sends, and what
    // of it arrives there. The page hears `heard` bytes.
    let run = |says: &'static [u8], sends: &[&[u8]]| -> Result<(Vec<u8>, usize)> {
        let other = TcpListener::bind("127.0.0.1:0")?;
        let at = other.local_addr()?.to_string();
        let got = thread::spawn(move || -> Result<Vec<u8>> {
            let (mut s, _) = other.accept()?;
            // macOS refuses this on a connection that is already closed.
            let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
            let (mut all, mut b, mut said) = (vec![], [0; 256], false);
            while let Ok(n @ 1..) = s.read(&mut b) {
                all.extend(&b[..n]);
                if !std::mem::replace(&mut said, true) {
                    s.write_all(says)?;
                }
            }
            Ok(all)
        });
        let l = TcpListener::bind("127.0.0.1:0")?;
        let mut page = TcpStream::connect(l.local_addr()?)?;
        page.set_read_timeout(Some(Duration::from_secs(2)))?;
        let (s, _) = l.accept()?;
        let door = thread::spawn(move || bridge(s, "dGhlIHNhbXBsZSBub25jZQ==", &at, true));
        for data in sends {
            let _ = page.write_all(&masked(data));
        }
        let got = got.join().unwrap()?;
        let _ = door.join().unwrap();
        let mut heard = Vec::new();
        let _ = page.read_to_end(&mut heard);
        let head = heard.windows(4).position(|w| w == b"\r\n\r\n").context("no socket")? + 4;
        Ok((got, heard.len() - head))
    };
    let call = [&b"V"[..], &[7; 41]].concat();
    for wrong in [&b"GET / HTTP/1.1\r\n\r\n"[..], &b"GET /remove?everything=1 HTTP/1.1\r\nAB: c\r\n"[..42], &call[..41], b""] {
        assert_eq!(run(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n", &[wrong, b"more"])?, (vec![], 0));
    }
    // The call alone, when what listens there doesn't answer as a host does.
    assert_eq!(run(b"SSH-2.0-OpenSSH\r\n", &[&call, b"more"])?, (call.clone(), 0));
    // A host: all goes through. Two frames of 33 and 1 bytes come back, and the end.
    let (got, heard) = run(&[9; 34], &[&call, b"more"])?;
    assert_eq!((got, heard >= 35), ([&call[..], b"more"].concat(), true));
    Ok(())
}
#[test]
fn only_the_named_account_is_answered() -> Result<()> {
    let mut site = Site {
        names: vec![],
        users: vec!["me@example".into()],
        page: None,
        hosts: Vec::new(),
    };
    let ask = |line: &str| Request::parse(&format!("GET /hosts HTTP/1.1\r\n{line}\r\n\r\n"));
    assert!(site.welcome(&ask("Tailscale-User-Login: me@example")?));
    for other in [
        "Tailscale-User-Login: you@example",
        "Tailscale-User-Login:",
        "Host: a",
    ] {
        assert!(!site.welcome(&ask(other)?), "{other}");
    }
    site.users.clear();
    assert!(site.welcome(&ask("Host: a")?));
    Ok(())
}
#[test]
fn websocket_frames() -> Result<()> {
    // RFC 6455, section 1.3.
    assert_eq!(
        accept("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
    for n in [0usize, 125, 126, 16384] {
        let data: Vec<u8> = (0..n).map(|i| i as u8).collect();
        let mut sent = frame(&data);
        // A page masks the same frame.
        sent[1] |= 128;
        let at = sent.len() - n;
        sent.splice(at..at, [1, 2, 3, 4]);
        sent[at + 4..]
            .iter_mut()
            .enumerate()
            .for_each(|(i, b)| *b ^= [1, 2, 3, 4][i % 4]);
        assert_eq!(message(&mut &sent[..])?, Some(data));
    }
    assert!(message(&mut &[0x82, 1, 0][..]).is_err());
    assert!(message(&mut &[0x82, 255, 1, 0, 0, 0, 0, 0, 0, 0][..]).is_err());
    assert_eq!(message(&mut &[0x88, 128][..])?, None);
    Ok(())
}
#[test]
fn a_door_serves_until_it_is_dropped() -> Result<()> {
    let ask = |at: SocketAddr, path: &str| -> Result<String> {
        let mut s = TcpStream::connect(at)?;
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        write!(s, "GET {path} HTTP/1.1\r\nHost: {at}\r\n\r\n")?;
        let mut all = Vec::new();
        s.read_to_end(&mut all)?;
        Ok(String::from_utf8_lossy(&all).into_owned())
    };
    let l = TcpListener::bind("127.0.0.1:0")?;
    let at = l.local_addr()?;
    let site = Site {
        names: vec![at.to_string()],
        hosts: vec![("Desk".into(), "127.0.0.1:9".into())],
        ..Site::default()
    };
    let door = Door::open(l, site)?;
    assert_eq!(door.address(), at);
    assert!(ask(at, "/")?.contains("<title>Laminar</title>"));
    assert!(ask(at, "/hosts")?.ends_with("\r\n\r\nDesk"));
    // Odd paths are refused, and more of them than there are places cost none.
    for path in ["/../Cargo.toml", "", "é"]
        .iter()
        .cycle()
        .take(3 * CONNECTIONS)
    {
        assert!(ask(at, path)?.starts_with("HTTP/1.1 404"), "{path}");
    }
    drop(door);
    let end = Instant::now() + Duration::from_secs(5);
    while TcpListener::bind(at).is_err() {
        ensure!(Instant::now() < end, "still listening");
        thread::sleep(Duration::from_millis(10));
    }
    // No account can be checked where others reach the port directly.
    let all = TcpListener::bind("0.0.0.0:0")?;
    let site = Site {
        users: vec!["me@example".into()],
        ..Site::default()
    };
    assert!(Door::open(all, site).is_err());
    Ok(())
}
