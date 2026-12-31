//! A paired device lets a new one in (docs/pairing.md, part 2).
//!
//! The new device shows a QR code ([Invite]) with a one-time key. A paired
//! phone reads it ([Vouch]), its owner taps Allow, and the phone asks each of
//! its computers (`G`, [verify]) to admit the new device's certificate, signed
//! with the certificate each computer knows the phone by. It brings the
//! answers back, and the new device has ordinary pairings.
use super::*;
use aes_gcm::{AeadInOut, Aes256Gcm, KeyInit};
use p256::{
    ecdsa::{
        Signature, SigningKey, VerifyingKey,
        signature::{Signer, Verifier},
    },
    pkcs8::DecodePrivateKey,
};
use serde::de::DeserializeOwned;
use std::{
    net::{Ipv4Addr, TcpListener},
    sync::{Arc, Mutex, MutexGuard, atomic::AtomicBool},
};

/// How long a QR code works.
pub const LIFE: Duration = Duration::from_secs(300);
/// Addresses in a QR code, and phones the device talks to at once.
const ADDRESSES: usize = 8;
const TALKS: usize = 4;
/// A host checks this many from one address at once.
const PER_ADDRESS: usize = 2;
/// A host's answer when it checks others: ask again. Not pair.rs's UNKNOWN.
const LATER: [u8; 33] = [b'*'; 33];
const _: () = assert!(LATER[0] != UNKNOWN[0]);
pub const OLD_HOST: &str = crate::listed!("Couldn’t pair. Laminar on the computer may need an update.");
pub const SILENT: &str = crate::listed!("The computer didn’t respond.");
pub const CROWDED: &str = crate::listed!("This computer is busy with other devices. Try again.");
pub const THERE: &str = crate::listed!("This device is already paired with that computer.");

// Both the computer's answer to the phone and the phone's report to
// the new device can come from a version with the previous English keys.
fn refusal(why: &str) -> &str {
    match why {
        "This computer has as many paired devices as it allows. Remove one in Laminar there first." => FULL, // English
        "This computer doesn’t know this device any more. Pair again to connect." => FORGOTTEN, // English
        "This computer isn’t taking new devices now. Turn on Let new devices pair in Laminar there." => ASK_OFF, // English
        "This computer couldn’t save the new device." => ASK_UNSAVED, // English
        "This computer needs a newer Laminar for that." => OLD_HOST, // English
        "This computer didn’t answer." => SILENT, // English
        other => other,
    }
}

pub const NOT_QR: &str = crate::listed!("That isn’t a Laminar pairing code.");
pub const NO_DEVICE: &str = crate::listed!("Can’t reach the new device. Make sure both devices are on the same network, then scan its code again.");
pub const GONE: &str = crate::listed!("That code is no longer valid. Scan the new one.");

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sealed messages both ways after one exchange, numbered in each direction.
struct Channel {
    tcp: TcpStream,
    cipher: Aes256Gcm,
    host: bool,
    sent: u64,
    got: u64,
}
impl Channel {
    fn new(tcp: TcpStream, key: &[u8], host: bool) -> Result<Self> {
        let mut own = [0; 32];
        hkdf::Hkdf::<Sha256>::new(None, key)
            .expand(b"laminar/vouch/1", &mut own)
            .map_err(|_| anyhow!("vouch key"))?;
        Ok(Self { tcp, cipher: Aes256Gcm::new(&own.into()), host, sent: 0, got: 0 })
    }
    fn nonce(host: bool, n: u64) -> [u8; 12] {
        let mut nonce = [host as u8; 12];
        nonce[4..].copy_from_slice(&n.to_be_bytes());
        nonce
    }
    fn send(&mut self, msg: &impl Serialize) -> Result<()> {
        let mut bytes = serde_json::to_vec(msg)?;
        ensure!(bytes.len() + 16 <= MAX_RECORD, "oversized message");
        self.cipher
            .encrypt_in_place(&Self::nonce(self.host, self.sent).into(), b"", &mut bytes)
            .map_err(|_| anyhow!("seal"))?;
        self.sent += 1;
        self.tcp.write_all(&[&(bytes.len() as u32).to_be_bytes()[..], &bytes].concat())?;
        Ok(())
    }
    fn read<T: DeserializeOwned>(&mut self, deadline: Instant) -> Result<T> {
        let mut len = [0; 4];
        receive(&mut self.tcp, &mut len, deadline)?;
        let n = u32::from_be_bytes(len) as usize;
        ensure!((16..=MAX_RECORD).contains(&n), "invalid message length");
        let mut buf = vec![0; n];
        receive(&mut self.tcp, &mut buf, deadline)?;
        self.cipher
            .decrypt_in_place(&Self::nonce(!self.host, self.got).into(), b"", &mut buf)
            .map_err(|_| anyhow::Error::new(WrongCode))?;
        self.got += 1;
        Ok(serde_json::from_slice(&buf)?)
    }
    /// Waits for the next message to begin, up to `until`, while `go` says so.
    fn wait(&self, until: Instant, go: impl Fn() -> bool) -> bool {
        let _ = self.tcp.set_read_timeout(Some(Duration::from_millis(200)));
        loop {
            match self.tcp.peek(&mut [0]) {
                Ok(n) => return n > 0,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => return false,
            }
            if !go() || Instant::now() >= until {
                return false;
            }
        }
    }
}

const GRANT: (&[u8], &[u8]) = (b"laminar/grant/1/device", b"laminar/grant/1/host");
const INVITE: (&[u8], &[u8]) = (b"laminar/invite/1/phone", b"laminar/invite/1/device");
/// Begins what the phone signs. The same key signs DTLS handshakes, whose
/// signed bytes can begin with 64 random ones, so this is longer than that.
const STATEMENT: &[u8] = b"Laminar pairing 1: the device that signs this lets one new device use one computer.";
const _: () = assert!(STATEMENT.len() >= 64);

/// Everything the signature covers: this one exchange, so it can't be used
/// again, the computer, so it can't be used at another, and both devices.
fn statement(halves: [&[u8]; 2], host_pin: &str, by: u64, pin: &str, name: &str) -> Vec<u8> {
    let mut all = STATEMENT.to_vec();
    for part in [halves[0], halves[1], host_pin.as_bytes(), &by.to_be_bytes(), pin.as_bytes(), name.as_bytes()] {
        all.extend((part.len() as u32).to_be_bytes());
        all.extend(part);
    }
    all
}
/// The P-256 key in a certificate: its SubjectPublicKeyInfo always begins
/// with the same 26 bytes.
fn public_key(cert: &[u8]) -> Result<VerifyingKey> {
    const HEAD: [u8; 26] = [
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48,
        0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ];
    let mut at = (0..cert.len()).filter(|i| cert[*i..].starts_with(&HEAD));
    let (Some(i), None) = (at.next(), at.next()) else { anyhow::bail!("unusable certificate") };
    let point = cert.get(i + HEAD.len()..i + HEAD.len() + 65).context("short certificate")?;
    VerifyingKey::from_sec1_bytes(point).map_err(|_| anyhow!("unusable certificate key"))
}

#[derive(Serialize, Deserialize)]
struct Voucher {
    cert: Vec<u8>,
    sig: Vec<u8>,
    /// The new device's.
    pin: String,
    name: String,
}
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Granted {
    id: u64,
    secret: Vec<u8>,
    name: String,
    addresses: Vec<String>,
    /// Why not, or empty.
    why: String,
}

/// Host: the new devices let in since the start, by the fingerprint in their QR code. Each
/// code has its own, so a second request for one that is off the list again is an old one:
/// whoever removed the device doesn't get it back. Whichever program removed it.
static LET_IN: Mutex<std::collections::BTreeSet<String>> = Mutex::new(std::collections::BTreeSet::new());

thread_local! {
    /// Why this thread's live_add_viewer refused, by the list on file. For the phone.
    pub(crate) static REFUSED: std::cell::Cell<Option<String>> = const { std::cell::Cell::new(None) };
}

/// Host: a paired device proved itself and asks for a new one. Nothing is
/// stored until [Vouched::admit].
pub struct Vouched {
    channel: Channel,
    /// Which paired device asks.
    pub by: u64,
    pin: String,
    name: String,
    /// Its pairing when it asked, from an answer that got lost.
    there: Option<u64>,
    /// No other request with its code had begun a save.
    first: bool,
    contact: Option<Contact>,
}
/// Host: the whole check, off the session's thread. The first message's 42
/// bytes have arrived.
pub fn verify(mut tcp: TcpStream, saved: &[u8]) -> Result<Vouched> {
    let deadline = Instant::now() + Duration::from_secs(5);
    tcp.set_nonblocking(false)?;
    tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
    ensure!(allowed(tcp.peer_addr()?.ip()) && allowed(tcp.local_addr()?.ip()), "private addresses only");
    let mut vault: Vault = serde_json::from_slice(saved)?;
    let mut head = [0; 9];
    receive(&mut tcp, &mut head, deadline)?;
    ensure!(head[0] == b'G', "not a grant");
    let by = u64::from_be_bytes(head[1..].try_into()?);
    if by == 0 || vault.select(by).is_err() {
        return Err(unknown(&mut tcp, deadline));
    }
    ensure!(vault.current.secret.len() == 32, "invalid credential");
    let mut theirs = [0; 33];
    receive(&mut tcp, &mut theirs, deadline)?;
    let (state, mine) = laminar_code::begin(&vault.current.secret, true, GRANT.0, GRANT.1);
    tcp.write_all(&mine)?;
    let key = state.finish(&theirs).map_err(|_| anyhow!("invalid exchange"))?;
    let mut channel = Channel::new(tcp, &key, true)?;
    let v: Voucher = channel.read(deadline)?;
    ensure!(own_pin(&v.cert) == vault.current.pin, "peer fingerprint changed");
    let said = statement([&theirs, &mine], &own_pin(&vault.cert), by, &v.pin, &v.name);
    let sig = Signature::from_slice(&v.sig).map_err(|_| anyhow!("no signature"))?;
    public_key(&v.cert)?.verify(&said, &sig).map_err(|_| anyhow!("wrong signature"))?;
    ensure!(fingerprint(&format!("a=fingerprint:{}", v.pin))? == v.pin, "invalid fingerprint");
    ensure!(v.pin != vault.current.pin && v.pin != own_pin(&vault.cert), "not a new device");
    let there = vault.contacts().find(|c| c.pin == v.pin).map(|c| c.id);
    Ok(Vouched { channel, by, pin: v.pin, name: viewer_name(&v.name), there, first: false, contact: None })
}
/// What the host's prompt gets with event 6, to save with live_add_viewer.
#[derive(Serialize, Deserialize)]
pub struct Added {
    pub name: String,
    /// The name of the device that let it in, empty if a code did.
    pub by: String,
    contact: Contact,
    /// It takes the place of its own pairing, so that one has to be there still.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    again: bool,
}
impl Vouched {
    /// The new device in the current pairings, and what to ask the host with.
    pub fn admit(&mut self, saved: &[u8]) -> Result<(Vec<u8>, Added)> {
        let mut vault: Vault = serde_json::from_slice(saved)?;
        // It may have been removed while its signature was checked.
        let by = vault.contacts().find(|c| c.id == self.by).context(FORGOTTEN)?.name.clone();
        let there = vault.contacts().find(|c| c.pin == self.pin).map(|c| (c.id, c.by));
        // Or the new one was: then it isn't let in again by an old request.
        ensure!(there.is_some() || self.there.is_none() && !locked(&LET_IN).contains(&self.pin), GONE);
        let id = match there {
            // The same phone again, whose first answer got lost.
            Some((id, by)) if by == self.by => {
                vault.remove(&format!("{id:016x}"))?;
                id
            }
            Some(_) => anyhow::bail!(THERE),
            None => rand::random::<u64>().max(1),
        };
        ensure!(vault.contacts().count() < MAX_VIEWERS, FULL);
        let contact = || Contact {
            pin: self.pin.clone(),
            id,
            name: self.name.clone(),
            by: self.by,
            ..Default::default()
        };
        let secret = rand::random::<[u8; 32]>().to_vec();
        vault.add(Contact { secret: secret.clone(), ..contact() })?;
        self.contact = Some(Contact { secret: secret.clone(), ..contact() });
        let saved = vault.bytes()?;
        Ok((saved, Added { name: self.name.clone(), by, contact: Contact { secret, ..contact() }, again: there.is_some() }))
    }
    /// Its save begins.
    pub(crate) fn lets_in(&mut self) {
        self.first = locked(&LET_IN).insert(self.pin.clone());
    }
    /// The save failed, so the same code may be used again. Not if an earlier request with it
    /// was saved: this one can have failed because the device was removed since.
    pub(crate) fn let_nobody_in(&self) {
        if self.first { locked(&LET_IN).remove(&self.pin); }
    }
    /// Tells the phone. `why` not, or empty once the pairing is saved.
    pub fn answer(mut self, why: &str, name: &str, addresses: Vec<String>) -> Result<()> {
        let mut said = Granted { why: why.into(), name: name.into(), ..Default::default() };
        if why.is_empty() {
            let c = self.contact.take().context("not admitted")?;
            (said.id, said.secret, said.addresses) = (c.id, c.secret, addresses);
        }
        self.channel.tcp.set_write_timeout(Some(Duration::from_millis(500)))?;
        self.channel.send(&said)
    }
}
impl Added {
    /// The device `id` that has just paired with a code, out of `saved`.
    pub fn coded(saved: &[u8], id: u64) -> Result<Self> {
        let mut vault: Vault = serde_json::from_slice(saved)?;
        let i = vault.others.iter().position(|c| c.id == id);
        let contact = i.map_or_else(|| std::mem::take(&mut vault.current), |i| vault.others.swap_remove(i));
        ensure!(contact.id == id, "pairing gone");
        Ok(Self { name: contact.name.clone(), by: String::new(), contact, again: false })
    }
    pub(crate) fn id(&self) -> u64 {
        self.contact.id
    }
    /// Its id says it, not the name: an old device can have none.
    pub fn by_code(&self) -> bool {
        self.contact.by == 0
    }
    /// Removed here a moment ago: it lets nobody in any more, or isn't let in again.
    fn welcome(&self, vault: &Vault) -> Result<()> {
        ensure!(self.contact.by == 0 || vault.has(self.contact.by), FORGOTTEN);
        ensure!(!self.again || vault.has(self.contact.id), GONE);
        ensure!(vault.has(self.contact.id) || vault.contacts().count() < MAX_VIEWERS, FULL);
        Ok(())
    }
    /// Into a host's saved pairings.
    pub fn store(self, saved: &[u8]) -> Result<Vec<u8>> {
        let vault: Vault = serde_json::from_slice(saved)?;
        self.welcome(&vault)?;
        if vault.has(self.contact.id) {
            laminar_laminar::diag::line(&format!("Device {:016x} paired again, its old pairing is gone", self.contact.id));
        }
        self.put(saved)
    }
    /// The same once it is on file, into the engine's list. Who let it in may be gone by now.
    pub(crate) fn put(self, saved: &[u8]) -> Result<Vec<u8>> {
        let mut vault: Vault = serde_json::from_slice(saved)?;
        if vault.has(self.contact.id) {
            vault.remove(&format!("{:016x}", self.contact.id))?;
        }
        vault.add(self.contact)?;
        vault.bytes()
    }
}

type Checked = (IpAddr, Result<Vouched>);
/// Host: the checks under way. They run beside the session, at most a few.
#[derive(Default)]
pub struct Checks {
    done: Option<(std::sync::mpsc::Sender<Checked>, std::sync::mpsc::Receiver<Checked>)>,
    running: Vec<IpAddr>,
}
impl Checks {
    /// `tcp` has its whole first message waiting.
    pub fn begin(&mut self, mut tcp: TcpStream, saved: &[u8]) {
        let Ok(from) = tcp.peer_addr().map(|a| a.ip()) else { return };
        if self.running.len() >= TALKS || self.running.iter().filter(|a| **a == from).count() >= PER_ADDRESS {
            // Unread bytes would reset the connection and lose the answer.
            let _ = tcp.set_nonblocking(true);
            let _ = tcp.read(&mut [0; 42]);
            let _ = tcp.write(&LATER);
            let _ = tcp.shutdown(std::net::Shutdown::Write);
            return;
        }
        let (tx, _) = self.done.get_or_insert_with(std::sync::mpsc::channel);
        let (tx, saved) = (tx.clone(), saved.to_vec());
        self.running.push(from);
        std::thread::spawn(move || {
            // Also after a panic: its place must be free again.
            let done = std::panic::catch_unwind(|| verify(tcp, &saved));
            let _ = tx.send((from, done.unwrap_or_else(|_| Err(anyhow::anyhow!("the check stopped")))));
        });
    }
    /// The next one that passed.
    pub fn next(&mut self) -> Option<Vouched> {
        while let Ok((from, done)) = self.done.as_ref()?.1.try_recv() {
            if let Some(i) = self.running.iter().position(|a| *a == from) {
                self.running.swap_remove(i);
            }
            match done {
                Ok(v) => return Some(v),
                Err(e) => eprintln!("a device asked to add another: {e:#}"),
            }
        }
        None
    }
}

/// What a QR code says.
#[derive(Debug, PartialEq, Clone)]
struct Card {
    key: [u8; 16],
    /// SHA-256 of the new device's certificate.
    pin: [u8; 32],
    port: u16,
    at: Vec<Ipv4Addr>,
}
/// Capitals, digits and ':' only, which a QR code packs tightest.
const MARK: &str = "LAMINAR:";
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
impl Card {
    fn text(&self) -> String {
        let mut b = vec![1];
        b.extend(self.key);
        b.extend(self.pin);
        b.extend(self.port.to_be_bytes());
        self.at.iter().for_each(|a| b.extend(a.octets()));
        let mut text = MARK.to_owned();
        for five in b.chunks(5) {
            let mut all = [0; 8];
            all[3..3 + five.len()].copy_from_slice(five);
            let n = u64::from_be_bytes(all);
            let chars = (five.len() * 8).div_ceil(5);
            text.extend((0..chars).map(|i| ALPHABET[(n >> (35 - 5 * i)) as usize & 31] as char));
        }
        text
    }
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim().strip_prefix(MARK).filter(|t| t.len() < 200)?;
        let (mut b, mut n, mut bits) = (vec![], 0u32, 0);
        for c in text.bytes() {
            n = n << 5 | ALPHABET.iter().position(|a| *a == c)? as u32;
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                b.push((n >> bits) as u8);
                n &= (1 << bits) - 1;
            }
        }
        // Version 1. Only addresses a phone may dial, or a picture could
        // point it anywhere.
        let ([1], rest) = b.split_at_checked(1)? else { return None };
        let (key, rest) = rest.split_at_checked(16)?;
        let (pin, rest) = rest.split_at_checked(32)?;
        let (port, rest) = rest.split_at_checked(2)?;
        let at: Vec<_> = rest.as_chunks::<4>().0.iter().map(|a| Ipv4Addr::from(*a)).collect();
        let port = u16::from_be_bytes(port.try_into().ok()?);
        (rest.len() % 4 == 0 && port != 0 && (1..=ADDRESSES).contains(&at.len()) && at.iter().all(|a| allowed((*a).into())))
            .then(|| Self { key: key.try_into().unwrap(), pin: pin.try_into().unwrap(), port, at })
    }
    fn password(&self) -> Vec<u8> {
        [&self.key[..], &self.pin].concat()
    }
    fn pin(&self) -> String {
        let hex: Vec<String> = self.pin.iter().map(|b| format!("{b:02X}")).collect();
        format!("sha-256 {}", hex.join(":"))
    }
}

#[derive(Serialize, Deserialize)]
struct Named {
    name: String,
}
#[derive(Serialize, Deserialize, Clone)]
struct Computer {
    name: String,
    addresses: Vec<String>,
    pin: String,
    id: u64,
    secret: Vec<u8>,
}
#[derive(Serialize, Deserialize, Clone)]
struct Failed {
    name: String,
    why: String,
}
#[derive(Serialize, Deserialize, Clone, Default)]
struct Results {
    added: Vec<Computer>,
    failed: Vec<Failed>,
}

/// Phone: a new device whose QR code it read.
pub struct Vouch {
    channel: Mutex<Channel>,
    pin: String,
    /// As the new device calls itself.
    pub name: String,
    results: Mutex<Results>,
}
impl Vouch {
    /// Finds the device the QR code belongs to. Up to a few seconds.
    pub fn open(text: &str, mine: &str) -> Result<Self> {
        Self::reach(Card::parse(text).context(NOT_QR)?, mine)
    }
    /// For tests with everything on one computer: a QR code never holds this
    /// address, and dialling its real ones may make macOS ask for permission.
    #[doc(hidden)]
    pub fn open_at(text: &str, mine: &str, at: Ipv4Addr) -> Result<Self> {
        Self::reach(Card { at: vec![at], ..Card::parse(text).context(NOT_QR)? }, mine)
    }
    fn reach(card: Card, mine: &str) -> Result<Self> {
        let (tx, rx) = std::sync::mpsc::channel();
        for ip in card.at.clone() {
            let (tx, card, mine) = (tx.clone(), card.clone(), viewer_name(mine));
            std::thread::spawn(move || {
                let _ = tx.send(Self::dial((ip, card.port).into(), &card, &mine));
            });
        }
        drop(tx);
        let mut why = anyhow!(NO_DEVICE);
        for found in rx {
            match found {
                Ok(vouch) => return Ok(vouch),
                // It answered, but knows this key no more.
                Err(e) if e.downcast_ref::<WrongCode>().is_some() => why = anyhow!(GONE),
                Err(_) => {}
            }
        }
        Err(why)
    }
    fn dial(at: SocketAddr, card: &Card, mine: &str) -> Result<Self> {
        let mut tcp = TcpStream::connect_timeout(&at, Duration::from_secs(4))?;
        tcp.set_nodelay(true)?;
        tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let (state, half) = laminar_code::begin(&card.password(), false, INVITE.0, INVITE.1);
        tcp.write_all(&[b"Q", &half[..]].concat())?;
        let mut theirs = [0; 33];
        receive(&mut tcp, &mut theirs, deadline)?;
        let key = state.finish(&theirs).map_err(|_| anyhow!("invalid exchange"))?;
        let mut channel = Channel::new(tcp, &key, false)?;
        // The device speaks first, so nothing about this phone goes to
        // whoever else has that address.
        let device: Named = channel.read(deadline)?;
        channel.send(&Named { name: mine.into() })?;
        Ok(Self {
            channel: Mutex::new(channel),
            pin: card.pin(),
            name: viewer_name(&device.name),
            results: Mutex::default(),
        })
    }
    /// The person tapped Allow: asks one computer to let the device in, with
    /// this phone's own pairing there. Several at once may run.
    pub fn add(&self, saved: &[u8], address: &str, name: &str) -> Result<()> {
        let asked = self.ask_host(saved, address, name);
        let mut results = locked(&self.results);
        match &asked {
            Ok(computer) => results.added.push(computer.clone()),
            Err(e) => results.failed.push(Failed { name: name.into(), why: e.to_string() }),
        }
        asked.map(|_| ())
    }
    fn ask_host(&self, saved: &[u8], address: &str, name: &str) -> Result<Computer> {
        let vault: Vault = serde_json::from_slice(saved).context(FORGOTTEN)?;
        let by = vault.current.id;
        ensure!(by != 0 && !vault.key.is_empty(), crate::listed!("Pair with this computer again first."));
        let mut tcp = crate::viewer::find(address)
            .to_socket_addrs()
            .ok()
            .and_then(|mut all| all.find(|a| allowed(a.ip())))
            .and_then(|a| TcpStream::connect_timeout(&a, Duration::from_secs(4)).ok())
            .context("Can’t reach this computer.")?;
        tcp.set_nodelay(true)?;
        tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let (state, mine) = laminar_code::begin(&vault.current.secret, false, GRANT.0, GRANT.1);
        tcp.write_all(&[b"G", &by.to_be_bytes()[..], &mine].concat())?;
        let mut theirs = [0; 33];
        // One from before this closes, or says that it is busy.
        receive(&mut tcp, &mut theirs, deadline)
            .map_err(|_| anyhow!(if Instant::now() < deadline { OLD_HOST } else { SILENT }))?;
        ensure!(theirs != UNKNOWN, FORGOTTEN);
        ensure!(theirs != LATER, CROWDED);
        ensure!(theirs[0] != b'!', OLD_HOST);
        let key = state.finish(&theirs).map_err(|_| anyhow!(OLD_HOST))?;
        let mut channel = Channel::new(tcp, &key, false)?;
        let said = statement([&mine, &theirs], &vault.current.pin, by, &self.pin, &self.name);
        let key = SigningKey::from_pkcs8_der(&vault.key).map_err(|_| anyhow!("unusable key"))?;
        let sig: Signature = key.sign(&said);
        let sig = sig.to_bytes().to_vec();
        channel.send(&Voucher { cert: vault.cert, sig, pin: self.pin.clone(), name: self.name.clone() })?;
        let granted: Granted = channel.read(deadline).context(SILENT)?;
        ensure!(granted.why.is_empty(), "{}", refusal(&granted.why));
        ensure!(granted.id != 0 && granted.secret.len() == 32, "invalid answer");
        // Where the phone reaches it may be the only way that works.
        let mut addresses = granted.addresses;
        if !addresses.iter().any(|a| a == address) {
            addresses.push(address.into());
        }
        Ok(Computer {
            name: if name.is_empty() { granted.name } else { name.into() },
            addresses,
            pin: vault.current.pin,
            id: granted.id,
            secret: granted.secret,
        })
    }
    /// Gives the device its pairings. False if it has gone.
    pub fn finish(&self) -> bool {
        let results = locked(&self.results).clone();
        let mut channel = locked(&self.channel);
        let deadline = Instant::now() + Duration::from_secs(8);
        channel.send(&results).and_then(|()| channel.read::<Named>(deadline)).is_ok()
    }
}

/// New device: a QR code on its screen, and the wait for a phone to read it.
pub struct Invite {
    card: Card,
    shared: Arc<Shared>,
}
#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    /// A phone with the right key has the only seat.
    seat: AtomicBool,
    talks: AtomicU64,
    state: Mutex<(i32, String)>,
}
/// As live_invite_poll returns them.
pub const WAITING: i32 = 0;
pub const LOOKING: i32 = 1;
pub const DONE: i32 = 2;
pub const OVER: i32 = 3;
/// The addresses that go into the QR code. The phone tries them all at once, so
/// only which ones fit counts: this device's network cards, Tailscale, then the
/// rest. A computer with containers has many of those, mostly in 172.16/12.
fn best(all: impl Iterator<Item = (bool, Ipv4Addr)>) -> Vec<Ipv4Addr> {
    let rank = |card: bool, a: Ipv4Addr| match a.octets() {
        _ if card => 0,
        [100, ..] => 1,
        [172, ..] => 3,
        _ => 2,
    };
    let mut at: Vec<_> =
        all.filter(|(_, a)| allowed((*a).into()) && !a.is_loopback()).map(|(card, a)| (rank(card, a), a)).collect();
    at.sort();
    at.dedup_by_key(|(_, a)| *a);
    at.truncate(ADDRESSES);
    at.into_iter().map(|(_, a)| a).collect()
}
impl Invite {
    pub fn new(name: &str) -> Result<Self> {
        let all = if_addrs::get_if_addrs()?.into_iter().filter_map(|i| match i.ip() {
            IpAddr::V4(a) => Some((crate::listen::physical(&i.name, i.index), a)),
            _ => None,
        });
        Self::at(name, best(all))
    }
    fn at(name: &str, at: Vec<Ipv4Addr>) -> Result<Self> {
        ensure!(!at.is_empty(), crate::listed!("Connect this device to a network, then try again."));
        let id = laminar_net::identity()?;
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        listener.set_nonblocking(true)?;
        let card = Card {
            key: rand::random(),
            pin: Sha256::digest(&id.certificate).into(),
            port: listener.local_addr()?.port(),
            at,
        };
        let shared = Arc::<Shared>::default();
        let (to, card2, name) = (shared.clone(), card.clone(), viewer_name(name));
        std::thread::Builder::new().name("invite".into()).spawn(move || {
            let until = Instant::now() + LIFE;
            let id = Arc::new(id);
            while !to.stop.load(Ordering::SeqCst) {
                if Instant::now() >= until && !to.seat.load(Ordering::SeqCst) {
                    *locked(&to.state) = (OVER, String::new());
                    return;
                }
                let Ok((tcp, from)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                };
                let local = tcp.local_addr().is_ok_and(|a| allowed(a.ip()));
                if !local || !allowed(from.ip()) || to.talks.load(Ordering::SeqCst) >= TALKS as u64 {
                    continue;
                }
                to.talks.fetch_add(1, Ordering::SeqCst);
                let (to, card, name, id) = (to.clone(), card2.clone(), name.clone(), id.clone());
                std::thread::spawn(move || {
                    let _ = to.talk(tcp, &card, &name, &id, until);
                    to.talks.fetch_sub(1, Ordering::SeqCst);
                });
            }
        })?;
        Ok(Self { card, shared })
    }
    /// What the QR code says.
    pub fn text(&self) -> String {
        self.card.text()
    }
    /// The QR code: its side in squares, and each square, true for dark.
    pub fn squares(&self) -> Result<(usize, Vec<bool>)> {
        let code = qrcodegen::QrCode::encode_text(&self.text(), qrcodegen::QrCodeEcc::Medium)?;
        let n = code.size();
        Ok((n as usize, (0..n * n).map(|i| code.get_module(i % n, i / n)).collect()))
    }
    pub fn poll(&self) -> (i32, String) {
        locked(&self.shared.state).clone()
    }
}
impl Drop for Invite {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }
}
impl Shared {
    /// One connection. Only a phone with the key from the QR code gets the
    /// seat; one that leaves without a result frees it.
    fn talk(&self, mut tcp: TcpStream, card: &Card, name: &str, id: &DtlsCert, until: Instant) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        tcp.set_nonblocking(false)?;
        tcp.set_nodelay(true)?;
        tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
        let mut first = [0; 34];
        receive(&mut tcp, &mut first, deadline)?;
        ensure!(first[0] == b'Q', "not a phone");
        let (state, mine) = laminar_code::begin(&card.password(), true, INVITE.0, INVITE.1);
        tcp.write_all(&mine)?;
        let key = state.finish(&first[1..]).map_err(|_| anyhow!("invalid exchange"))?;
        let mut channel = Channel::new(tcp, &key, true)?;
        channel.send(&Named { name: name.into() })?;
        let phone: Named = channel.read(deadline)?;
        ensure!(!self.seat.swap(true, Ordering::SeqCst), "another phone is first");
        let by = viewer_name(&phone.name);
        *locked(&self.state) = (LOOKING, by.clone());
        let done = self.results(&mut channel, &by, id, until);
        match &done {
            // The seat stays taken: a QR code is good for one phone.
            Ok(text) => {
                *locked(&self.state) = (DONE, text.clone());
                self.stop.store(true, Ordering::SeqCst);
                let _ = channel.send(&Named { name: name.into() });
            }
            Err(_) => {
                *locked(&self.state) = (WAITING, String::new());
                self.seat.store(false, Ordering::SeqCst);
            }
        }
        done.map(|_| ())
    }
    fn results(&self, channel: &mut Channel, by: &str, id: &DtlsCert, until: Instant) -> Result<String> {
        let go = || !self.stop.load(Ordering::SeqCst);
        ensure!(channel.wait(until, go), "the phone left");
        let got: Results = channel.read(Instant::now() + Duration::from_secs(5))?;
        ensure!(go(), "closed");
        let mut added = vec![];
        for c in got.added.into_iter().take(64) {
            ensure!(fingerprint(&format!("a=fingerprint:{}", c.pin))? == c.pin, "invalid fingerprint");
            ensure!(c.id != 0 && c.secret.len() == 32, "invalid pairing");
            let plain = |a: &String| {
                (1..=253).contains(&a.len()) && a.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
            };
            let vault = Vault {
                cert: id.certificate.clone(),
                key: id.private_key.clone(),
                current: Contact { pin: c.pin, secret: c.secret, id: c.id, ..Default::default() },
                others: vec![],
                wake: vec![],
            };
            use base64ct::{Base64, Encoding};
            added.push(serde_json::json!({
                "name": viewer_name(&c.name),
                "addresses": c.addresses.into_iter().filter(plain).take(ADDRESSES).collect::<Vec<_>>(),
                "saved": Base64::encode_string(&serde_json::to_vec(&vault)?),
            }));
        }
        let short = |s: String| s.chars().filter(|c| !c.is_control()).take(200).collect::<String>();
        let failed: Vec<_> = got
            .failed
            .into_iter()
            .take(64)
            .map(|f| Failed { name: viewer_name(&f.name), why: short(crate::texts::said(refusal(&f.why))) })
            .collect();
        Ok(serde_json::json!({ "by": by, "added": added, "failed": failed }).to_string())
    }
}

#[test]
fn old_pairing_refusals_use_the_current_keys() {
    assert_eq!(refusal("This computer couldn’t save the new device."), ASK_UNSAVED); // English
    assert_eq!(refusal("This computer didn’t answer."), SILENT); // English
    assert_eq!(refusal(FULL), FULL);
    assert_eq!(refusal(""), "");
}

#[cfg(test)]
#[path = "../../../tests/conform/vouching.rs"]
mod conform;
