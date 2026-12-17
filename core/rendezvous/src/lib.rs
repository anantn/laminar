//! One-use signalling slots. A routing capability admits callers to a slot,
//! never to a Laminar session. The service sees only its verification key.
use anyhow::{Context, Result, ensure};
use base64ct::{Base64UrlUnpadded as B64, Encoding};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const HELLO: Duration = Duration::from_secs(4);
const DOMAIN: &[u8] = b"laminar/core/rendezvous/1";
const HOST: u8 = 1;
const VIEW: u8 = 2;
const PING: u8 = 3;
const READY: u8 = 4;
const STATUS: u8 = 5;

pub fn host_id(fingerprint: &[u8]) -> String {
    let digest = Sha256::new()
        .chain_update(DOMAIN)
        .chain_update(fingerprint)
        .finalize();
    B64::encode_string(&digest[..16])
}

fn key(id: &str) -> Result<SigningKey> {
    ensure!(id.len() == 22, "expected 22-character host ID");
    let bytes = B64::decode_vec(id).map_err(|_| anyhow::anyhow!("invalid host ID"))?;
    ensure!(bytes.len() == 16);
    Ok(SigningKey::from_bytes(
        &Sha256::new()
            .chain_update(DOMAIN)
            .chain_update(bytes)
            .finalize()
            .into(),
    ))
}
fn challenge(role: u8, nonce: &[u8; 32]) -> Vec<u8> {
    [DOMAIN, &[role], nonce].concat()
}
fn read(s: &mut TcpStream, mut bytes: &mut [u8], until: Instant) -> Result<()> {
    while !bytes.is_empty() {
        s.set_read_timeout(Some(
            until
                .checked_duration_since(Instant::now())
                .context("rendezvous timeout")?,
        ))?;
        let n = s.read(bytes)?;
        ensure!(n != 0, "rendezvous closed or host unavailable");
        bytes = &mut bytes[n..];
    }
    Ok(())
}

fn authenticate(addr: SocketAddr, role: u8, id: &str) -> Result<TcpStream> {
    let key = key(id)?;
    let mut s = TcpStream::connect_timeout(&addr, HELLO)?;
    s.set_nodelay(true)?;
    s.set_write_timeout(Some(HELLO))?;
    let mut nonce = [0; 32];
    read(&mut s, &mut nonce, Instant::now() + HELLO)?;
    let sig = key.sign(&challenge(role, &nonce));
    s.write_all(&[&[role][..], key.verifying_key().as_bytes(), &sig.to_bytes()].concat())?;
    Ok(s)
}

/// Query a slot without consuming it or initiating a pairing exchange.
/// An older server closes the socket without answering this role.
pub fn waiting(addr: SocketAddr, id: &str) -> Result<Option<bool>> {
    let mut s = authenticate(addr, STATUS, id)?;
    let mut reply = [0];
    if read(&mut s, &mut reply, Instant::now() + HELLO).is_err() {
        return Ok(None);
    }
    Ok(match reply[0] {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    })
}

/// Host registration remains outbound until claimed. Keep the code's original
/// deadline across heartbeats and let the caller refresh on expiry.
pub fn connect(
    addr: SocketAddr,
    host: bool,
    id: &str,
    expiry: Option<Instant>,
) -> Result<TcpStream> {
    let mut s = authenticate(addr, if host { HOST } else { VIEW }, id)?;
    for _ in 0..=90 {
        let mut event = [0];
        let until = Instant::now() + Duration::from_secs(if host { 16 } else { 6 });
        read(&mut s, &mut event, expiry.map_or(until, |e| e.min(until)))?;
        if event == [READY] {
            return Ok(s);
        }
        ensure!(host && event == [PING], "invalid rendezvous reply");
        s.write_all(&event)?;
    }
    anyhow::bail!("renew registration")
}

// Bound even the rate limiter's own storage under source address churn.
#[derive(Default)]
struct Rates {
    start: Option<Instant>,
    count: usize,
    hits: HashMap<IpAddr, usize>,
}
impl Rates {
    fn admit(&mut self, ip: IpAddr, max: usize, per_ip: usize) -> bool {
        if self
            .start
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
        {
            self.start = Some(Instant::now());
            self.count = 0;
            self.hits.clear();
        }
        if self.count >= max {
            return false;
        }
        let hits = self.hits.entry(ip).or_default();
        if *hits >= per_ip {
            return false;
        }
        *hits += 1;
        self.count += 1;
        true
    }
}

struct Slot {
    source: IpAddr,
    viewer: mpsc::SyncSender<TcpStream>,
}
type Slots = Mutex<HashMap<[u8; 32], Slot>>;

fn serve_one(mut s: TcpStream, slots: &Slots) -> Result<()> {
    s.set_nodelay(true)?;
    s.set_write_timeout(Some(HELLO))?;
    let nonce = rand::random::<[u8; 32]>();
    s.write_all(&nonce)?;
    let mut header = [0; 97];
    read(&mut s, &mut header, Instant::now() + HELLO)?;
    let role = header[0];
    ensure!(matches!(role, HOST | VIEW | STATUS));
    let id = header[1..33].try_into()?;
    let verifier = VerifyingKey::from_bytes(&id)?;
    verifier.verify_strict(
        &challenge(role, &nonce),
        &ed25519_dalek::Signature::from_slice(&header[33..])?,
    )?;
    if role == STATUS {
        let waiting = slots.lock().unwrap().contains_key(&id);
        s.write_all(&[u8::from(waiting)])?;
        return Ok(());
    }
    if role == VIEW {
        let map = slots.lock().unwrap();
        let slot = map.get(&id).context("unavailable")?;
        slot.viewer
            .try_send(s)
            .map_err(|_| anyhow::anyhow!("busy"))?;
        return Ok(());
    }
    let (tx, rx) = mpsc::sync_channel(1);
    {
        let mut map = slots.lock().unwrap();
        ensure!(
            map.len() < 64 && !map.contains_key(&id),
            "full or duplicate"
        );
        let source = s.peer_addr()?.ip();
        ensure!(
            map.values().filter(|v| v.source == source).count() < 8,
            "per-IP slot limit"
        );
        map.insert(id, Slot { source, viewer: tx });
    }
    let viewer = wait(&mut s, rx);
    {
        let mut map = slots.lock().unwrap();
        map.remove(&id);
    }
    forward(s, viewer?)
}

fn wait(host: &mut TcpStream, rx: mpsc::Receiver<TcpStream>) -> Result<TcpStream> {
    for _ in 0..90 {
        host.write_all(&[PING])?;
        let mut pong = [0];
        read(host, &mut pong, Instant::now() + HELLO)?;
        ensure!(pong == [PING]);
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(viewer) => return Ok(viewer),
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::bail!("renew registration")
}

fn record(from: &mut TcpStream, to: &mut TcpStream, until: Instant) -> Result<()> {
    let mut len = [0; 4];
    read(from, &mut len, until)?;
    let n = u32::from_be_bytes(len) as usize;
    ensure!((16..=65536).contains(&n));
    let mut body = vec![0; n];
    read(from, &mut body, until)?;
    let until = Instant::now() + HELLO;
    for mut part in [len.as_slice(), body.as_slice()] {
        while !part.is_empty() {
            to.set_write_timeout(Some(
                until
                    .checked_duration_since(Instant::now())
                    .context("forward timeout")?,
            ))?;
            let n = to.write(part)?;
            ensure!(n != 0);
            part = &part[n..];
        }
    }
    Ok(())
}
fn forward(mut host: TcpStream, mut viewer: TcpStream) -> Result<()> {
    viewer.write_all(&[READY])?;
    host.write_all(&[READY])?;
    let until = Instant::now() + HELLO;
    let mut msg = [0; 33];
    // The viewer sends first, including on legacy connections. Forward
    // only the bounded pairing selector before the two SPAKE messages.
    read(&mut viewer, &mut msg[..1], until)?;
    let prefix = match msg[0] {
        b'P' => 1,
        b'V' => 9,
        _ => 0,
    };
    if prefix > 0 {
        read(&mut viewer, &mut msg[1..prefix], until)?;
        host.write_all(&msg[..prefix])?;
    }
    read(&mut viewer, &mut msg[usize::from(prefix == 0)..], until)?;
    host.write_all(&msg)?;
    read(&mut host, &mut msg, until)?;
    viewer.write_all(&msg)?;
    record(&mut viewer, &mut host, until)?;
    record(
        &mut host,
        &mut viewer,
        Instant::now() + Duration::from_secs(70),
    )
}

pub fn serve(listener: TcpListener) -> Result<()> {
    let slots = Arc::new(Slots::default());
    let mut rates = Rates::default();
    loop {
        let (s, source) = listener.accept()?;
        if Arc::strong_count(&slots) > 128 || !rates.admit(source.ip(), 256, 32) {
            continue;
        }
        let slots = slots.clone();
        let _ = thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || {
                let _ = serve_one(s, &slots);
            });
    }
}

/// Only answer the client's exact, empty IPv4 Binding request.
pub fn binding(request: &[u8], source: SocketAddr) -> Option<[u8; 32]> {
    let SocketAddr::V4(source) = source else {
        return None;
    };
    if request.len() != 20 || request[..8] != [0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42] {
        return None;
    }
    let mut b = [0; 32];
    b[..4].copy_from_slice(&[1, 1, 0, 12]);
    b[4..20].copy_from_slice(&request[4..]);
    b[20..26].copy_from_slice(&[0, 32, 0, 8, 0, 1]);
    b[26..28].copy_from_slice(&(source.port() ^ 0x2112).to_be_bytes());
    b[28..].copy_from_slice(&(u32::from(*source.ip()) ^ 0x2112a442).to_be_bytes());
    Some(b)
}
pub fn stun(socket: UdpSocket) -> Result<()> {
    let mut rates = Rates::default();
    let mut buf = [0; 2048];
    loop {
        let (n, source) = socket.recv_from(&mut buf)?;
        if let Some(reply) = binding(&buf[..n], source)
            && rates.admit(source.ip(), 1024, 48)
        {
            let _ = socket.send_to(&reply, source);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_is_bound_to_role_slot_and_nonce() -> Result<()> {
        let id = host_id(&[42; 32]);
        let signing = key(&id)?;
        let message = challenge(VIEW, &[1; 32]);
        let sig = signing.sign(&message);
        let check = signing.verifying_key();
        check.verify_strict(&message, &sig)?;
        for wrong in [challenge(HOST, &[1; 32]), challenge(VIEW, &[2; 32])] {
            assert!(check.verify_strict(&wrong, &sig).is_err());
        }
        assert!(
            key(&host_id(&[41; 32]))?
                .verifying_key()
                .verify_strict(&message, &sig)
                .is_err()
        );
        assert!(key("12345678").is_err());
        Ok(())
    }

    #[test]
    fn checking_presence_preserves_the_registration() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let id = host_id(&[23; 32]);
        let (viewer, rx) = mpsc::sync_channel(1);
        let slots = Slots::default();
        slots.lock().unwrap().insert(
            key(&id)?.verifying_key().to_bytes(),
            Slot {
                source: addr.ip(),
                viewer,
            },
        );
        thread::scope(|scope| -> Result<()> {
            let server = scope.spawn(|| -> Result<()> {
                for _ in 0..3 {
                    serve_one(listener.accept()?.0, &slots)?;
                }
                Ok(())
            });
            assert_eq!(waiting(addr, &id)?, Some(true));
            assert_eq!(waiting(addr, &host_id(&[24; 32]))?, Some(false));
            assert_eq!(waiting(addr, &id)?, Some(true));
            server.join().unwrap()
        })?;
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        Ok(())
    }

    #[test]
    fn bounded_sources_and_stun() -> Result<()> {
        let mut rates = Rates::default();
        for ip in 1..=4 {
            let addr = IpAddr::from([127, 0, 0, ip]);
            assert!(rates.admit(addr, 4, 1));
            assert!(!rates.admit(addr, 4, 1));
        }
        assert!(!rates.admit("127.0.0.5".parse()?, 4, 1));
        assert_eq!(rates.hits.len(), 4);
        let src = "127.0.0.1:49904".parse()?;
        let mut b = [0; 21];
        b[..8].copy_from_slice(&[0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42]);
        assert!(binding(&b[..20], src).is_some());
        assert!(binding(&b, src).is_none());
        b[1] = 2;
        assert!(binding(&b[..20], src).is_none());
        Ok(())
    }

    #[test]
    fn forward_exactly_one_record_each_way() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:49903")?;
        let mut host = TcpStream::connect(listener.local_addr()?)?;
        let mut viewer = TcpStream::connect(listener.local_addr()?)?;
        let a = listener.accept()?.0;
        let b = listener.accept()?.0;
        let worker = thread::spawn(|| forward(a, b));
        for (s, tag) in [(&mut host, 1), (&mut viewer, 2)] {
            s.set_read_timeout(Some(HELLO))?;
            s.write_all(&[tag; 33])?;
            s.write_all(&16u32.to_be_bytes())?;
            s.write_all(&[tag; 16])?;
        }
        worker.join().unwrap()?;
        for (s, tag) in [(&mut host, 2), (&mut viewer, 1)] {
            let mut got = vec![];
            s.read_to_end(&mut got)?;
            assert_eq!(
                got,
                [&[READY][..], &[tag; 33], &16u32.to_be_bytes(), &[tag; 16]].concat()
            );
        }
        Ok(())
    }
}
