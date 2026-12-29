//! The viewer's second connection for Windows protected screens and the Mac
//! login window. Either connection can end on its own. The rules are in
//! laminar_locked::view; here are the socket, the clock and the C interface.
use anyhow::{Result, anyhow, bail};
use base64ct::{Base64, Encoding};
use laminar_locked::{
    Bad,
    allow::{self, Asking, JOIN, Pc, RECORD},
    hand::PERSON,
    line::{Key, MOST, frame, unframe},
    person::{Kind, Person, SIGNATURE},
    say::{Text, typable},
    view::{Act, Show, View},
};
use p256::elliptic_curve::zeroize::{Zeroize, Zeroizing};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{CStr, c_char, c_void},
    io::{ErrorKind, Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// What live_locked_open and live_locked_join give back.
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LockedEnd {
    /// By live_locked_stop.
    Stopped = 0,
    /// Nothing answers there: off, another network, or not set up.
    Unreachable,
    /// The PC ended it at once: this device isn't on its list any more, or
    /// another person than the one who allowed it uses the PC now.
    Refused,
    /// It was fine, and then it ended, or the PC has said nothing for 15 seconds.
    Lost,
    /// No face or finger, or no key in this device any more.
    Disagreed,
    /// Another device has the place.
    Busy,
    /// Join: it worked.
    Joined,
    /// Join: other digits were typed at the PC.
    WrongCode,
    /// The person took longer than a minute to agree.
    Slow,
}
/// What is shown or asked, through the one callback.
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LockedWhat {
    /// Join: show these digits (`bytes`), to be typed at the PC.
    Code = 0,
    /// Let the security chip sign `bytes` (SHA-256 with P-256, or RSA with
    /// PKCS#1 v1.5), for which the person shows a face or a finger. Write the
    /// signature to `out` and return its length, or 0 if the person doesn't
    /// agree. It may take its time, up to a minute. live_locked_stop can't end
    /// this call: take the question for the face or finger away yourself.
    Sign,
    /// The PC has let this device in.
    Ready,
    /// `kind` 1 a permission prompt, 2 locked, 3 nobody is signed in; `width`
    /// and `height`. Everything of the screen before is over. Empty the
    /// password field: what was typed for the lock screen could go to a prompt
    /// that came in between.
    Begin,
    /// A JPEG (`bytes`) for `x`, `y`. When `last` is set and it is on the
    /// screen, call live_locked_shown with `picture`.
    Part,
    /// The ordinary desktop is back.
    Gone,
    /// The last input did nothing. `kind` 1: something new came before it, 2:
    /// Windows refused it. 3: the PC can't make a picture of what is there.
    Nothing,
}
#[repr(C)]
pub struct LockedShow {
    pub what: LockedWhat,
    pub kind: i32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub last: i32,
    pub picture: u32,
    bytes: *const u8,
    n: usize,
}
impl LockedShow {
    fn new(what: LockedWhat, bytes: &[u8]) -> LockedShow {
        let (bytes, n) = (bytes.as_ptr(), bytes.len());
        LockedShow { what, kind: 0, x: 0, y: 0, width: 0, height: 0, last: 0, picture: 0, bytes, n }
    }
    /// For the Rust viewers. It is only ever lent, for as long as the call takes.
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: from the slice given to `new`, which outlives the call.
        unsafe { std::slice::from_raw_parts(self.bytes, self.n) }
    }
}
/// Called on the thread that runs live_locked_open or live_locked_join.
pub type LockedCall = extern "C" fn(context: *mut c_void, show: &LockedShow, out: *mut u8, room: usize) -> usize;

pub(crate) fn public(text: &str) -> Option<[u8; 32]> {
    if text.len() != 44 { return None; }
    let key = Base64::decode_vec(text).ok()?.try_into().ok()?;
    laminar_locked::line::sound(&key).then_some(key)
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginOffer {
    key: String,
    port: u16,
}
impl LoginOffer {
    pub(crate) fn public(&self) -> Option<[u8; 32]> {
        if self.port != 8795 { return None; }
        public(&self.key)
    }

    pub(crate) fn checked(value: &serde_json::Value) -> Option<Self> {
        let mac: Self = serde_json::from_value(value.clone()).ok()?;
        mac.public()?;
        Some(mac)
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub(crate) enum Prompts { Off, Bare, Sign, Changed }

/// Viewer: offer a public P-256 key. Null: this device can't have one, as it has no chip or
/// no screen lock. Never called on a phone or a Mac means pending, never Bare.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_person_key(live: &mut crate::Live, bytes: *const u8, n: usize) {
    live.person_key = if bytes.is_null() { Some(String::new()) } else if n == 0 || n > laminar_locked::person::PUBLIC { None }
        else { Some(Base64::encode_string(unsafe { std::slice::from_raw_parts(bytes, n) })) };
}

/// For the example newcomer: a key in a file in place of a security chip.
#[cfg(feature = "chip-test")]
pub static CHIP: std::sync::OnceLock<String> = std::sync::OnceLock::new();

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ViewerLogin {
    mine: String,
    #[serde(rename = "mac")] // Keep the original pairing format.
    pinned: Option<LoginOffer>,
    changed: bool,
    #[serde(default)]
    windows: bool,
    #[serde(default)]
    off: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) prompts: Option<Prompts>,
}
impl Drop for ViewerLogin {
    fn drop(&mut self) { self.mine.zeroize(); }
}
impl Default for ViewerLogin {
    fn default() -> Self {
        Self { mine: Base64::encode_string(&Key::new().save()[..]), pinned: None, changed: false, windows: false, off: false, prompts: None }
    }
}
impl ViewerLogin {
    pub(crate) fn public(&self) -> Result<String> {
        Ok(Base64::encode_string(&load(&self.mine)?.public))
    }
    pub(crate) fn pin(&mut self, offer: Option<&serde_json::Value>) {
        if self.windows { self.changed = true; return; }
        let Some(mac) = offer.and_then(LoginOffer::checked) else { return };
        match &self.pinned {
            Some(old) if old != &mac => self.changed = true,
            Some(_) => {}
            None => self.pinned = Some(mac),
        }
    }

    pub(crate) fn windows(&mut self, offer: Option<&serde_json::Value>, ip: Option<std::net::IpAddr>) -> Option<Proof> {
        if !self.windows && self.pinned.is_some() { self.changed = true; }
        self.windows = true;
        let candidate = offer.and_then(LoginOffer::checked);
        self.off = candidate.is_none();
        let candidate = candidate?;
        if let Some(old) = &self.pinned {
            self.changed |= old != &candidate;
        }
        if self.changed || self.pinned.is_some() { return None; }
        let std::net::IpAddr::V4(ip) = ip?.to_canonical() else { return None };
        Some(Proof::Start((ip, candidate.port).into(), candidate))
    }
}

// The candidate never goes into saved bytes. Start only on the first viewer poll.
pub(crate) enum Proof {
    Start(std::net::SocketAddr, LoginOffer),
    Waiting(std::thread::JoinHandle<Option<LoginOffer>>),
}

fn prove(at: std::net::SocketAddr, offer: LoginOffer, key: Key) -> Option<LoginOffer> {
    let public = offer.public()?;
    // The host has to settle the pairing and the hand has to reread the file.
    for ms in [0, 500, 1100, 2100] {
        std::thread::sleep(Duration::from_millis(ms));
        let timeout = Duration::from_secs(2);
        let Ok(stream) = TcpStream::connect_timeout(&at, timeout) else { continue };
        let mut wire = Wire { stream, got: vec![] };
        let (dial, first) = laminar_locked::line::Dial::new(&key, &public).ok()?;
        wire.stream.set_write_timeout(Some(timeout)).ok()?;
        if wire.stream.write_all(&frame(&first)).is_err() { continue; }
        let until = Instant::now() + timeout;
        while Instant::now() < until {
            match wire.next(until.saturating_duration_since(Instant::now()), first.len()) {
                Ok(Some(reply)) => {
                    dial.finish(&reply).ok()?;
                    // Never request a seat just to check the key.
                    return Some(offer);
                }
                Ok(None) => {}
                Err(_) => break,
            }
        }
    }
    None
}

/// Poll on the ordinary session thread. Only the live pairing can take the result.
pub fn verified(live: &mut crate::Live) -> Option<Vec<u8>> {
    let link = live.link.as_mut()?;
    let candidate = match link.proof.take()? {
        Proof::Start(at, offer) => {
            let vault: crate::pair::Vault = serde_json::from_slice(&link.saved).ok()?;
            let key = load(&vault.current.login.as_ref()?.mine).ok()?;
            let task = std::thread::Builder::new().spawn(move || prove(at, offer, key)).ok()?;
            link.proof = Some(Proof::Waiting(task));
            return None;
        }
        Proof::Waiting(task) if task.is_finished() => task.join().ok()??,
        waiting => { link.proof = Some(waiting); return None; }
    };
    let mut vault: crate::pair::Vault = serde_json::from_slice(&link.saved).ok()?;
    let login = vault.current.login.as_mut()?;
    if !login.windows || login.off || login.changed || login.pinned.is_some() { return None; }
    login.pinned = Some(candidate);
    link.saved = vault.bytes().ok()?;
    Some(link.saved.clone())
}

/// Only a pairing made at a login switch can skip the signature.
/// A credential kept after entering a code always has the original shape.
#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Kept {
    Code { key: String, pc: Pc },
    Prompt { prompt_key: String, pc: Pc, sign: bool },
    Login { login_key: String, pc: Pc, #[serde(default)] windows: bool },
}

impl Kept {
    fn parts(&self) -> (&str, &Pc) {
        match self {
            Self::Code { key, pc } | Self::Login { login_key: key, pc, .. } | Self::Prompt { prompt_key: key, pc, .. } => (key, pc),
        }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        match self {
            Self::Code { key, .. } => key.zeroize(),
            Self::Prompt { prompt_key, .. } => prompt_key.zeroize(),
            Self::Login { login_key, .. } => login_key.zeroize(),
        }
    }
}

pub type LoginCredential = Zeroizing<String>;

/// Ok(None) if unavailable, Err if the pinned login key changed.
pub fn mac_login(saved: &[u8]) -> Result<Option<LoginCredential>> {
    let Ok(vault) = serde_json::from_slice::<crate::pair::Vault>(saved) else { return Ok(None) };
    credential(vault.current, false)
}

/// None for an older PC, Some(None) when the switch gives no prompt access.
pub fn prompts(saved: &[u8]) -> Result<Option<Option<LoginCredential>>> {
    let Ok(vault) = serde_json::from_slice::<crate::pair::Vault>(saved) else { return Ok(None) };
    if vault.current.login.as_ref().is_none_or(|l| !l.windows || l.prompts.is_none()) { return Ok(None); }
    credential(vault.current, true).map(Some)
}

fn credential(contact: crate::pair::Contact, prompt: bool) -> Result<Option<LoginCredential>> {
    if contact.pin.is_empty() { return Ok(None); }
    let Some(mut login) = contact.login else { return Ok(None) };
    if login.changed { bail!("Login key changed"); }
    if login.off { return Ok(None); }
    let Some(mac) = &login.pinned else { return Ok(None) };
    let Some(key) = mac.public() else { return Ok(None) };
    if load(&login.mine).is_err() { return Ok(None); }
    let pc = Pc { key, port: mac.port, name: String::new() };
    let mine = std::mem::take(&mut login.mine);
    let kept = if prompt {
        let sign = match login.prompts {
            Some(Prompts::Sign) => true,
            Some(Prompts::Bare) => false,
            Some(Prompts::Changed) => bail!("Person key changed"),
            _ => return Ok(None),
        };
        Kept::Prompt { prompt_key: mine, pc, sign }
    } else {
        Kept::Login { login_key: mine, pc, windows: login.windows }
    };
    Ok(Some(Zeroizing::new(serde_json::to_string(&kept)?)))
}

pub struct Locked {
    start: Instant,
    /// Stopped? And what to shut then. Never held for long, so that stop never waits.
    stop: Mutex<(bool, Option<TcpStream>)>,
    /// Records leave in the order they were sealed in, so both happen under this lock.
    talk: Mutex<Option<(View, TcpStream)>>,
}
/// A record of ours is about 530 bytes. If there is no room for one, the PC
/// has stopped reading, and whoever waits for us may be the thread that draws.
/// It counts for each write: a PC that takes a few bytes at a time could hold us
/// for longer, but only the one that let this device in gets that far.
const WRITE: Duration = Duration::from_millis(500);
type End<T = LockedEnd> = std::result::Result<T, LockedEnd>;
impl Default for Locked {
    fn default() -> Self {
        Locked { start: Instant::now(), stop: Mutex::default(), talk: Mutex::default() }
    }
}
impl Locked {
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    fn stopped(&self) -> bool {
        self.stop.lock().unwrap().0
    }
    fn stop(&self) {
        let mut stop = self.stop.lock().unwrap();
        stop.0 = true;
        if let Some(stream) = stop.1.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
    fn talk(&self) -> MutexGuard<'_, Option<(View, TcpStream)>> {
        self.talk.lock().unwrap()
    }
    fn dial(&self, host: &str, port: u16) -> End<Wire> {
        let to = (host, port).to_socket_addrs().map_err(|_| LockedEnd::Unreachable)?;
        for to in to {
            if self.stopped() {
                return Err(LockedEnd::Stopped);
            }
            let Ok(stream) = TcpStream::connect_timeout(&to, Duration::from_secs(4)) else { continue };
            let set = stream.set_nodelay(true).and(stream.set_write_timeout(Some(WRITE)));
            let (Ok(()), Ok(ours)) = (set, stream.try_clone()) else { continue };
            let mut stop = self.stop.lock().unwrap();
            if stop.0 {
                return Err(LockedEnd::Stopped);
            }
            stop.1 = Some(ours);
            return Ok(Wire { stream, got: vec![] });
        }
        Err(LockedEnd::Unreachable)
    }
    /// After an error it is over: half a record may be on the way.
    fn say(&self, what: impl FnOnce(&mut View, u64) -> laminar_locked::Result<Option<Vec<u8>>>) -> Result<bool> {
        let mut talk = self.talk();
        let Some((view, stream)) = &mut *talk else { bail!("over") };
        let said = match what(view, self.now()) {
            Ok(None) => return Ok(false),
            Ok(Some(record)) => stream.write_all(&frame(&record)).map_err(Into::into),
            Err(Bad) => Err(anyhow!("over")),
        };
        if said.is_err() {
            view.end();
            let _ = stream.shutdown(Shutdown::Both);
            *talk = None;
        }
        said.map(|()| true)
    }
    /// Gives up the socket.
    fn close(&self, end: LockedEnd) -> LockedEnd {
        *self.talk() = None;
        let mut stop = self.stop.lock().unwrap();
        stop.1 = None;
        if stop.0 { LockedEnd::Stopped } else { end }
    }

    /// Until it is over. The person has agreed to nothing yet.
    pub fn open(&self, kept: &str, host: &str, call: &mut dyn FnMut(&LockedShow, &mut [u8]) -> usize) -> LockedEnd {
        let end = self.run(kept, host, call).unwrap_or_else(|end| end);
        self.close(end)
    }
    fn run(&self, kept: &str, host: &str, call: &mut dyn FnMut(&LockedShow, &mut [u8]) -> usize) -> End {
        let kept: Kept = serde_json::from_str(kept).map_err(|_| LockedEnd::Refused)?;
        let (key, pc) = kept.parts();
        let key = load(key).map_err(|_| LockedEnd::Refused)?;
        let mut wire = self.dial(host, pc.port)?;
        let now = self.now();
        let (view, first) = match &kept {
            Kept::Code { .. } => View::new(&key, &pc.key, now),
            Kept::Login { windows: true, .. } => View::paired(&key, &pc.key, now),
            Kept::Login { .. } => View::login(&key, &pc.key, now),
            Kept::Prompt { sign, .. } => View::prompt(&key, &pc.key, now, *sign),
        }.map_err(|_| LockedEnd::Refused)?;
        wire.stream.write_all(&frame(&first)).map_err(|_| LockedEnd::Refused)?;
        *self.talk() = Some((view, wire.stream.try_clone().map_err(|_| LockedEnd::Lost)?));
        let mut end = LockedEnd::Refused;
        loop {
            let Some(record) = wire.next(Duration::from_secs(1), MOST).map_err(|_| end)? else {
                self.say(View::tick).map_err(|_| end)?;
                continue;
            };
            let mut show = None;
            self.say(|view, now| {
                let (send, it) = view.hear(&record, now)?;
                show = it;
                Ok(send)
            })
            .map_err(|_| end)?;
            // A busy screen must not keep us from saying that we are here. Someone
            // else having the place is the last word, though.
            if !matches!(show, Some(Show::Busy)) {
                self.say(View::tick).map_err(|_| end)?;
            }
            match show {
                None => {}
                Some(Show::Agree(said)) => {
                    let signed = sign(&said, call)?;
                    self.say(|view, now| view.agreed(signed, now).map(Some)).map_err(|_| end)?;
                }
                Some(Show::Busy) => return Ok(LockedEnd::Busy),
                Some(Show::Ready) => {
                    end = LockedEnd::Lost;
                    call(&LockedShow::new(LockedWhat::Ready, &[]), &mut []);
                }
                Some(Show::Begin { kind, width, height }) => {
                    let (width, height) = (width.into(), height.into());
                    let begin = LockedShow::new(LockedWhat::Begin, &[]);
                    call(&LockedShow { kind: kind as i32, width, height, ..begin }, &mut []);
                }
                Some(Show::Part { picture, x, y, last, jpeg }) => {
                    let part = LockedShow::new(LockedWhat::Part, &jpeg);
                    call(&LockedShow { picture, x: x.into(), y: y.into(), last: last.into(), ..part }, &mut []);
                }
                Some(Show::Gone) => drop(call(&LockedShow::new(LockedWhat::Gone, &[]), &mut [])),
                Some(Show::Nothing(why)) => {
                    let nothing = LockedShow::new(LockedWhat::Nothing, &[]);
                    call(&LockedShow { kind: why as i32, ..nothing }, &mut []);
                }
            }
        }
    }

    /// A single non-character key, once the screen is ready.
    pub fn press(&self, key: laminar_locked::say::Key) -> bool {
        act(self, Act::Press(key)) == 1
    }

    /// live_locked_join with a key for RSA, as Windows Hello has.
    pub fn join_with_rsa(&self, host: &str, name: &str, public: Vec<u8>, call: &mut dyn FnMut(&LockedShow, &mut [u8]) -> usize) -> End<String> {
        self.join((host, JOIN), name, Person { kind: Kind::Rsa, public }, call)
    }
    /// Whether the PC's service answers there. Asks nobody for a face or finger.
    pub fn answers(&self, kept: &str, host: &str) -> bool {
        let there = serde_json::from_str::<Kept>(kept).is_ok_and(|k| {
            let (key, pc) = k.parts();
            load(key).is_ok() && self.dial(host, pc.port).is_ok()
        });
        self.close(LockedEnd::Lost);
        there
    }

    fn join(&self, at: (&str, u16), name: &str, person: Person, call: &mut dyn FnMut(&LockedShow, &mut [u8]) -> usize) -> End<String> {
        let joined = self.let_in(at, name, person, call);
        let end = self.close(LockedEnd::Joined);
        // The PC has written this device down: kept, stopped or not.
        joined.map_err(|why| if end == LockedEnd::Stopped { end } else { why })
    }
    /// Shows a code, waits up to 5 minutes until the PC's window is open, and
    /// gives what has to be kept.
    fn let_in(
        &self,
        (host, port): (&str, u16),
        name: &str,
        person: Person,
        call: &mut dyn FnMut(&LockedShow, &mut [u8]) -> usize,
    ) -> End<String> {
        let (key, code) = (Key::new(), laminar_code::code());
        // A key the PC wouldn't take is noticed before anyone types something.
        person.sound().map_err(|_| LockedEnd::Disagreed)?;
        let (asking, first) = Asking::new(&code, &allow::name(name)).map_err(|_| LockedEnd::Refused)?;
        call(&LockedShow::new(LockedWhat::Code, code.as_bytes()), &mut []);
        let until = Instant::now() + Duration::from_secs(300);
        let mut wire = loop {
            match self.dial(host, port) {
                Err(LockedEnd::Unreachable) if Instant::now() < until && !self.stopped() => {
                    std::thread::sleep(Duration::from_secs(1))
                }
                it => break it?,
            }
        };
        // `closed` is what it means when the PC ends it here.
        let mut next = |record: &[u8], secs: u64, closed: LockedEnd| {
            wire.stream.write_all(&frame(record)).map_err(|_| LockedEnd::Lost)?;
            let until = Instant::now() + Duration::from_secs(secs);
            loop {
                match wire.next(Duration::from_secs(1), RECORD) {
                    Ok(Some(record)) => return Ok(record),
                    Ok(None) if Instant::now() < until => {}
                    Err(e) if e.is::<Closed>() => return Err(closed),
                    _ => return Err(LockedEnd::Lost),
                }
            }
        };
        let typed = asking.typed(&next(&first, 300, LockedEnd::Lost)?).map_err(|_| LockedEnd::Lost)?;
        let signed = sign(&typed.to_sign(), call)?;
        let (waiting, sealed) = typed.keys(&key, person, signed).map_err(|_| LockedEnd::Lost)?;
        // The PC ends it without a word when it can't open this.
        let done = next(&sealed, 30, LockedEnd::WrongCode)?;
        let pc = waiting.done(&done).map_err(|_| LockedEnd::WrongCode)?;
        let kept = Kept::Code { key: Base64::encode_string(&key.save()[..]), pc };
        serde_json::to_string(&kept).map_err(|_| LockedEnd::Lost)
    }
}
fn load(key: &str) -> Result<Key> {
    let bytes = Zeroizing::new(Base64::decode_vec(key).map_err(|_| anyhow!("a key"))?);
    Key::load(&bytes).map_err(|_| anyhow!("a key"))
}
/// The PC waits for a person only so long, and then ends it without a word.
fn sign(said: &[u8], call: &mut dyn FnMut(&LockedShow, &mut [u8]) -> usize) -> End<Vec<u8>> {
    let (mut out, start) = ([0; SIGNATURE], Instant::now());
    match call(&LockedShow::new(LockedWhat::Sign, said), &mut out) {
        1.. if start.elapsed() > Duration::from_millis(PERSON - 1000) => Err(LockedEnd::Slow),
        n @ 1..=SIGNATURE => Ok(out[..n].to_vec()),
        _ => Err(LockedEnd::Disagreed),
    }
}

/// The other side ended it.
#[derive(Debug)]
struct Closed;
impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("closed")
    }
}
impl std::error::Error for Closed {}
struct Wire {
    stream: TcpStream,
    got: Vec<u8>,
}
impl Wire {
    /// None: nothing whole came in that time.
    fn next(&mut self, most: Duration, longest: usize) -> Result<Option<Vec<u8>>> {
        if let Some(record) = unframe(&mut self.got, longest).map_err(|Bad| anyhow!("too long"))? {
            return Ok(Some(record));
        }
        let mut buf = vec![0; 1 << 16];
        self.stream.set_read_timeout(Some(most))?;
        match self.stream.read(&mut buf) {
            Ok(0) => bail!(Closed),
            Ok(n) => self.got.extend(&buf[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
            // Windows says the second.
            Err(e) if matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted) => bail!(Closed),
            Err(e) => return Err(e.into()),
        }
        unframe(&mut self.got, longest).map_err(|Bad| anyhow!("too long"))
    }
}

/// One connection to a PC's locked screens. Free it after the thread that runs
/// it has returned.
#[unsafe(no_mangle)]
pub extern "C" fn live_locked_new() -> *mut Locked {
    Box::into_raw(Box::default())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_locked_free(l: *mut Locked) {
    if !l.is_null() {
        drop(unsafe { Box::from_raw(l) });
    }
}
/// Any thread, and never waits. The one that runs it returns soon, unless it is
/// in the callback.
#[unsafe(no_mangle)]
pub extern "C" fn live_locked_stop(l: &Locked) {
    l.stop();
}
/// Viewer. Persist Settings.saved[0..length] whenever live_new_pairing says so.
/// Pass those saved bytes for one computer and a 1024-byte temporary buffer.
/// 1 writes a NUL-terminated secret for live_locked_open (pc.port as before).
/// No Sign callback for this secret. Wipe it after use. No extra storage needed.
/// 0 means unavailable. -1 means the login key changed. Refuse all login attempts
/// until unpaired and paired again. -2 means the buffer is too small.
/// Credentials from live_locked_join still require Sign. Never change their format.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_locked_mac(saved: *const u8, length: usize, out: *mut c_char, room: usize) -> i32 {
    unsafe { write_credential(saved, length, out, room, false) }
}
/// Windows permission prompts. 1 as for live_locked_mac, with a possible Sign
/// callback. 0 older PC, -3 off, -1 changed PC or person key, -2 short buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_locked_prompt(saved: *const u8, length: usize, out: *mut c_char, room: usize) -> i32 {
    unsafe { write_credential(saved, length, out, room, true) }
}
unsafe fn write_credential(saved: *const u8, length: usize, out: *mut c_char, room: usize, prompt: bool) -> i32 {
    if out.is_null() || room == 0 { return -2; }
    unsafe { *out = 0 };
    if saved.is_null() || length > crate::pair::MOST { return 0; }
    let saved = unsafe { std::slice::from_raw_parts(saved, length) };
    let result = if prompt {
        match prompts(saved) {
            Ok(None) => return 0,
            Ok(Some(None)) => return -3,
            Ok(Some(pc)) => Ok(pc),
            Err(e) => Err(e),
        }
    } else { mac_login(saved) };
    match result {
        Err(_) => -1,
        Ok(None) => 0,
        Ok(Some(text)) => {
            if text.len() >= room { return -2; }
            unsafe {
                std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), text.len());
                *out.add(text.len()) = 0;
            }
            1
        }
    }
}
/// Runs until it is over, on a thread of its own. Returns why it ended.
/// Pass kept from live_locked_join or live_locked_mac and a host without a port.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_locked_open(
    l: &Locked,
    kept: *const c_char,
    host: *const c_char,
    call: LockedCall,
    context: *mut c_void,
) -> LockedEnd {
    let (kept, host) = unsafe { (CStr::from_ptr(kept), CStr::from_ptr(host)) };
    let mut call = |show: &LockedShow, out: &mut [u8]| call(context, show, out.as_mut_ptr(), out.len());
    l.open(&kept.to_string_lossy(), &host.to_string_lossy(), &mut call)
}
/// Lets this device into the PC at `host`, for its locked screens. On a thread
/// of its own, as long as the person needs. `rsa` 0: the chip's public key is
/// for P-256. `public` is that key as SubjectPublicKeyInfo (DER). With
/// LockedEnd_Joined `out` has what to keep, as a string: a secret (2 kB is enough).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_locked_join(
    l: &Locked,
    host: *const c_char,
    name: *const c_char,
    rsa: i32,
    public: *const u8,
    n: usize,
    call: LockedCall,
    context: *mut c_void,
    out: *mut c_char,
    room: usize,
) -> LockedEnd {
    let (host, name) = unsafe { (CStr::from_ptr(host), CStr::from_ptr(name)) };
    let public = unsafe { std::slice::from_raw_parts(public, n) }.to_vec();
    let person = Person { kind: if rsa == 0 { Kind::P256 } else { Kind::Rsa }, public };
    let mut call = |show: &LockedShow, out: &mut [u8]| call(context, show, out.as_mut_ptr(), out.len());
    match l.join((&host.to_string_lossy(), JOIN), &name.to_string_lossy(), person, &mut call) {
        Ok(kept) if unsafe { crate::ffi::write_text(&kept, out, room) } < room => LockedEnd::Joined,
        Ok(_) => LockedEnd::Lost,
        Err(end) => end,
    }
}
/// This picture is on the screen now.
#[unsafe(no_mangle)]
pub extern "C" fn live_locked_shown(l: &Locked, picture: u32) {
    let _ = l.say(|view, now| view.shown(picture, now));
}
/// 1 when an answer or an input counts: something is on the screen, and has
/// been for half a second.
#[unsafe(no_mangle)]
pub extern "C" fn live_locked_ready(l: &Locked) -> i32 {
    l.talk().as_ref().is_some_and(|(view, _)| view.ready(l.now())).into()
}
/// Yes (1) or No (0) for a permission prompt. These all give 1 if it was sent,
/// 0 if there is nothing to answer, or not for half a second yet.
#[unsafe(no_mangle)]
pub extern "C" fn live_locked_answer(l: &Locked, yes: i32) -> i32 {
    act(l, Act::Answer(yes != 0))
}
/// Characters, and then Enter if `enter`: one press, or a password whole. -1 if
/// it can never be sent: over 400 bytes, or with a character that is a key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_locked_type(l: &Locked, text: *const c_char, enter: i32) -> i32 {
    let Ok(text) = unsafe { CStr::from_ptr(text) }.to_str() else { return -1 };
    if !typable(text) {
        return -1;
    }
    act(l, Act::Type(Text(text.into()), enter != 0))
}
/// In the picture's pixels.
#[unsafe(no_mangle)]
pub extern "C" fn live_locked_click(l: &Locked, x: u16, y: u16, right: i32, twice: i32) -> i32 {
    act(l, Act::Click { x, y, right: right != 0, twice: twice != 0 })
}
/// Wheel steps, up is positive.
#[unsafe(no_mangle)]
pub extern "C" fn live_locked_turn(l: &Locked, x: u16, y: u16, steps: i8) -> i32 {
    act(l, Act::Turn { x, y, steps })
}
fn act(l: &Locked, act: Act) -> i32 {
    l.say(|view, now| view.act(act, now)).unwrap_or(false).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use laminar_locked::{
        allow::{List, Request},
        hand::{Do, Hand},
        say::{Ask, Kind as Up},
        stage::Rect,
    };
    use p256::{
        ecdsa::{Signature, SigningKey, signature::Signer},
        pkcs8::EncodePublicKey,
    };
    use std::net::TcpListener;

    /// Not one that could be opened, but it says 640x400 where a JPEG does.
    const PICTURE: [u8; 23] =
        [0xff, 0xd8, 0xff, 0xc0, 0, 9, 8, 1, 144, 2, 128, 1, 0, 0xff, 0xda, 0, 2, 5, 0xff, 0, 6, 0xff, 0xd9];
    fn chip() -> (SigningKey, Person) {
        let chip = SigningKey::from_slice(&[7; 32]).unwrap();
        let public = chip.verifying_key().to_public_key_der().unwrap().as_bytes().to_vec();
        (chip, Person { kind: Kind::P256, public })
    }
    fn signed(chip: &SigningKey, show: &LockedShow, out: &mut [u8]) -> usize {
        let said = unsafe { std::slice::from_raw_parts(show.bytes, show.n) };
        let signature: Signature = chip.sign(said);
        let der = signature.to_der();
        out[..der.as_bytes().len()].copy_from_slice(der.as_bytes());
        der.as_bytes().len()
    }
    fn locked() -> Locked {
        Locked { start: Instant::now(), stop: Mutex::default(), talk: Mutex::default() }
    }
    fn accept(listener: &TcpListener) -> Wire {
        Wire { stream: listener.accept().unwrap().0, got: vec![] }
    }
    fn must(wire: &mut Wire) -> Vec<u8> {
        wire.next(Duration::from_secs(5), MOST).unwrap().expect("something")
    }

    /// The PC's window: gives its list and key, or None after a wrong code.
    fn window(listener: &TcpListener, port: u16, code: impl Fn() -> String) -> Option<(Key, List)> {
        let mut wire = accept(listener);
        let request = Request::read(&must(&mut wire)).unwrap();
        assert_eq!(request.name, "Test phone");
        let (answered, half) = request.typed(&code()).unwrap();
        wire.stream.write_all(&frame(&half)).unwrap();
        let joined = answered.keys(&must(&mut wire)).ok()?;
        let (key, mut list) = (Key::new(), List::default());
        list.add(&joined, "S-1").unwrap();
        let pc = Pc { key: key.public, name: "desk".into(), port };
        wire.stream.write_all(&frame(&joined.done(&pc).unwrap())).unwrap();
        Some((key, list))
    }
    /// Joins, with the code as typed there. The kept string, and the PC's side.
    fn joined(port: u16, typed: fn(String) -> String) -> (End<String>, Option<(Key, List)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap().port();
        let (send, code) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let pc = s.spawn(move || window(&listener, port, || typed(code.recv().unwrap())));
            let (chip, person) = chip();
            let kept = locked().join(("127.0.0.1", at), "Test phone", person, &mut |show, out| match show.what {
                LockedWhat::Code => {
                    let digits = unsafe { std::slice::from_raw_parts(show.bytes, show.n) };
                    send.send(String::from_utf8(digits.to_vec()).unwrap()).unwrap();
                    0
                }
                _ => signed(&chip, show, out),
            });
            (kept, pc.join().unwrap())
        })
    }

    #[test]
    fn a_pinned_mac_is_ready_or_busy_without_asking_for_a_signature() {
        use laminar_locked::{line, say::Tell};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mac = Key::new();
        let mut mine = ViewerLogin::default();
        let key = public(&mine.public().unwrap()).unwrap();
        let offer = serde_json::json!({"key": Base64::encode_string(&mac.public), "port": 8795});
        mine.pin(Some(&offer));
        let saved = serde_json::to_vec(&serde_json::json!({
            "cert":[], "key":[], "pin":"Mac", "secret":[], "login":mine,
        })).unwrap();
        let mut out = [1i8; 8];
        assert_eq!(unsafe { live_locked_mac(saved.as_ptr(), saved.len(), out.as_mut_ptr(), out.len()) }, -2);
        assert_eq!(out[0], 0);
        let mut out = [0i8; 1024];
        assert_eq!(unsafe { live_locked_mac(saved.as_ptr(), saved.len(), out.as_mut_ptr(), out.len()) }, 1);
        // The test owns only its ephemeral port.
        let mut kept: Kept = serde_json::from_slice(unsafe { CStr::from_ptr(out.as_ptr()) }.to_bytes()).unwrap();
        let Kept::Login { pc, .. } = &mut kept else { panic!() };
        pc.port = listener.local_addr().unwrap().port();
        let kept = serde_json::to_string(&kept).unwrap();
        let peer = std::thread::spawn(move || {
            for says in [Tell::Ready, Tell::Busy] {
                let mut wire = accept(&listener);
                let (_, answer, mut line, _) = line::answer(&must(&mut wire), &mac, &[key]).unwrap();
                wire.stream.write_all(&frame(&answer)).unwrap();
                assert_eq!(Ask::read(&line.open(&must(&mut wire)).unwrap()), Ok(Ask::Here));
                wire.stream.write_all(&frame(&line.seal(&says.write().unwrap()).unwrap())).unwrap();
            }
        });
        for ends in [(LockedEnd::Lost, vec![LockedWhat::Ready]), (LockedEnd::Busy, vec![])] {
            let mut seen = vec![];
            let end = locked().open(&kept, "127.0.0.1", &mut |show, _| {
                seen.push(show.what);
                0
            });
            assert_eq!((end, seen), ends);
        }
        peer.join().unwrap();
    }

    #[test]
    fn it_joins_sees_a_prompt_and_answers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (kept, pc) = joined(listener.local_addr().unwrap().port(), |code| code);
        let (kept, (key, list)) = (kept.unwrap(), pc.unwrap());
        // A PC with a prompt up, until it is answered.
        let pc = std::thread::spawn(move || {
            let mut hand = Hand::new(key, list.here(Some("S-1")));
            let mut wire = accept(&listener);
            let (start, size) = (Instant::now(), (640, 400));
            hand.opened(1, 0);
            hand.look(Some((Up::Prompt, 9)), size, true, 0);
            loop {
                let now = start.elapsed().as_millis() as u64;
                let record = wire.next(Duration::from_millis(20), MOST).unwrap();
                let mut done = record.map_or(vec![], |record| hand.came(1, &record, now));
                done.extend(hand.look(Some((Up::Prompt, 9)), size, false, now));
                if let Some(screen) = hand.wants() {
                    done.extend(hand.paint(screen, vec![(Rect(0, 0, 640, 400), PICTURE.to_vec())]));
                }
                for what in done {
                    match what {
                        Do::Send(_, record) => wire.stream.write_all(&frame(&record)).unwrap(),
                        Do::Input(ask) => {
                            for what in hand.look(None, size, true, now) {
                                let Do::Send(_, record) = what else { panic!() };
                                wire.stream.write_all(&frame(&record)).unwrap();
                            }
                            return ask;
                        }
                        _ => {}
                    }
                }
            }
        });
        let (l, (chip, _)) = (locked(), chip());
        let mut seen = vec![];
        let end = std::thread::scope(|s| {
            s.spawn(|| {
                while act(&l, Act::Answer(true)) == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            l.open(&kept, "127.0.0.1", &mut |show, out| {
                if show.what == LockedWhat::Part && show.last == 1 {
                    assert_eq!(show.n, PICTURE.len());
                    live_locked_shown(&l, show.picture);
                }
                if seen.last() != Some(&show.what) {
                    seen.push(show.what);
                }
                if show.what == LockedWhat::Sign { signed(&chip, show, out) } else { 0 }
            })
        });
        assert!(matches!(pc.join().unwrap(), Ask::Answer(_, true)));
        use LockedWhat::*;
        assert_eq!((end, &seen[..]), (LockedEnd::Lost, &[Sign, Ready, Begin, Part, Gone][..]));
    }

    #[test]
    fn a_wrong_code_a_no_and_a_stop_end_it() {
        let wrong = |code: String| if code == "1234" { "4321".into() } else { "1234".into() };
        let (kept, pc) = joined(1, wrong);
        assert_eq!((kept, pc.is_none()), (Err(LockedEnd::WrongCode), true));

        // A key that no PC takes: nobody has to type a code first.
        let bad = Person { kind: Kind::P256, public: vec![1; 91] };
        assert_eq!(locked().join(("127.0.0.1", 1), "x", bad, &mut |_, _| panic!()), Err(LockedEnd::Disagreed));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (kept, pc) = joined(port, |code| code);
        let (kept, (key, list)) = (kept.unwrap(), pc.unwrap());
        let mut hand = Hand::new(key, list.here(Some("S-1")));
        let pc = std::thread::spawn(move || {
            for conn in 1..=3 {
                let mut wire = accept(&listener);
                hand.opened(conn, 0);
                for what in hand.came(conn, &must(&mut wire), 0) {
                    let Do::Send(_, record) = what else { panic!() };
                    wire.stream.write_all(&frame(&record)).unwrap();
                }
                while conn < 3 && wire.next(Duration::from_secs(1), MOST).is_ok() {}
            }
        });
        let end = locked().open(&kept, "127.0.0.1", &mut |_, _| 0);
        assert_eq!(end, LockedEnd::Disagreed);
        let l = locked();
        let end = l.open(&kept, "127.0.0.1", &mut |_, _| {
            l.stop();
            70
        });
        assert_eq!(end, LockedEnd::Stopped);
        assert_eq!(l.open(&kept, "127.0.0.1", &mut |_, _| 0), LockedEnd::Stopped);
        // It closes after the first answer, as for a device off the list.
        let (chip, _) = chip();
        let end = locked().open(&kept, "127.0.0.1", &mut |show, out| signed(&chip, show, out));
        assert_eq!(end, LockedEnd::Refused);
        pc.join().unwrap();
        assert_eq!(locked().open(&kept, "127.0.0.1", &mut |_, _| 0), LockedEnd::Unreachable);
        assert_eq!(locked().open("{}", "127.0.0.1", &mut |_, _| 0), LockedEnd::Refused);
    }

    #[test]
    fn a_pc_that_stops_reading_ends_it_soon_and_stop_never_waits() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        stream.set_write_timeout(Some(WRITE)).unwrap();
        let _silent = accept(&listener);
        let (view, _) = View::new(&Key::new(), &Key::new().public, 0).unwrap();
        let l = locked();
        l.stop.lock().unwrap().1 = Some(stream.try_clone().unwrap());
        *l.talk() = Some((view, stream));
        std::thread::scope(|s| {
            let said = s.spawn(|| {
                let start = Instant::now();
                while l.say(|_, _| Ok(Some(vec![0; 60_000]))).is_ok() {
                    assert!(start.elapsed() < Duration::from_secs(20));
                }
            });
            // While it writes and waits.
            std::thread::sleep(Duration::from_millis(200));
            let start = Instant::now();
            assert!(!l.stopped());
            l.stop();
            assert!(start.elapsed() < Duration::from_millis(100));
            said.join().unwrap();
        });
        // Over for good: nothing is written behind half a record.
        assert!(l.talk().is_none() && l.say(View::tick).is_err());
    }
}
