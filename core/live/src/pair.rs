//! A fresh PAKE for each signalling connection. Never send the code, the
//! persistent secret, or a testable password digest. Each direction encrypts
//! exactly one authenticated record under the fresh exchange key.
use crate::caps::{Capability::*, Caps};
use crate::monitors::Monitor;
#[cfg(not(target_family = "wasm"))]
use crate::ice::discover;
use crate::{
    gate::Ui,
    ice::{Media, UdpSocket},
};
use anyhow::{Context, Result, anyhow, ensure};
use laminar_code::Half;
use laminar_net::{DtlsCert, Peer};
#[cfg(not(target_family = "wasm"))]
use laminar_net::Keys as DtlsKeys;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Vault {
    cert: Vec<u8>,
    key: Vec<u8>,
    // Keep the active pin at the original location for legacy vaults and
    // the Windows per-viewer display GUID. Only hosts have other entries.
    #[serde(flatten)]
    pub current: Contact,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    others: Vec<Contact>,
    /// Viewer: the computer's network cards, to wake it with (wake.rs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wake: Vec<String>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Contact {
    pub pin: String,
    secret: Vec<u8>,
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    pub(crate) id: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) login_key: String,
    #[cfg(not(target_family = "wasm"))]
    #[serde(default, skip_serializing_if = "laminar_locked::person::Offer::pending")]
    pub(crate) person: laminar_locked::person::Offer,
    #[cfg(not(target_family = "wasm"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) login: Option<crate::locked::ViewerLogin>,
    // Host-only wire bytes/s. Missing on legacy contacts and viewer vaults.
    #[serde(default, skip_serializing_if = "Rates::empty")]
    pub rates: Rates,
    /// Host: which paired device let this one in, 0 if a person typed a code.
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    by: u64,
}
impl Contact {
    /// A phone can pair another device before its first connection. Otherwise
    /// a missing login key alone can't distinguish an old device from a page.
    #[cfg(any(windows, test))]
    pub(crate) fn needs_login(&self) -> bool {
        self.by != 0 || self.legacy()
    }
    /// Paired before per-viewer ids: dials with a bare SPAKE ('A'), which
    /// a busy host never treats as a takeover.
    pub fn legacy(&self) -> bool {
        self.id == 0
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Rates(Vec<(String, u64, u64)>);

impl Rates {
    fn empty(&self) -> bool {
        self.0.is_empty()
    }

    fn key(interface: &str, relay: bool, rtt: u64) -> String {
        let bucket = match rtt / 1_000_000 {
            0..=10 => 0,
            11..=40 => 1,
            41..=100 => 2,
            _ => 3,
        };
        format!("{interface}/{}/{bucket}", u8::from(relay))
    }

    pub fn lookup(&self, interface: &str, relay: bool, rtt: u64, now: u64) -> u64 {
        if rtt == 0 {
            return 0;
        }
        let key = Self::key(interface, relay, rtt);
        self.0
            .iter()
            .find(|(k, at, _)| *k == key && now.checked_sub(*at).is_some_and(|age| age < 3 * 86400))
            .map_or(0, |v| v.2)
    }

    pub fn save(&mut self, interface: &str, relay: bool, rtt: u64, now: u64, rate: u64) {
        let key = Self::key(interface, relay, rtt);
        self.0.retain(|(k, _, _)| *k != key);
        self.0.insert(0, (key, now, rate));
        self.0.truncate(4);
    }
}
pub fn unix_time() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
}
/// As many as surely fit in [MOST].
const MAX_VIEWERS: usize = 16;
/// The room for the pairings in Settings, in bytes. Hosts up to 0.13 don't
/// start with a longer list, so a larger one needs another way to keep it.
pub(crate) const MOST: usize = 8192;
/// The viewers this process has removed, in order. A host that waits has a list
/// of its own and takes them off that.
pub(crate) static GONE: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
pub const UNAVAILABLE: &str = crate::listed!("The computer is busy or can’t be reached. End any other session on it and try again.");
pub const FULL: &str = crate::listed!("The computer has reached its limit of paired devices. Remove one in Laminar there first.");
pub const BUSY: &str = crate::listed!("The computer is in use. End the other session first.");
/// The host has no pairing with this viewer's id (removed while away, or
/// never saved). Offer to pair again; never forget the saved pairing for it.
pub const FORGOTTEN: &str = crate::listed!("The computer doesn’t recognize this device. Pair again to connect.");
/// The host's whole answer to a viewer id it doesn't know: always these
/// bytes, nothing about the host.
const UNKNOWN: [u8; 33] = [b'~'; 33];
/// Host: tell a viewer whose id isn't paired here, then fail.
/// Reads the rest of its first message (its SPAKE, 33 bytes) first: closing
/// with bytes unread resets the connection, and Windows can then drop the
/// answer. Then shuts down sending, as refuse() does.
fn unknown(tcp: &mut TcpStream, deadline: Instant) -> anyhow::Error {
    let _ = receive(tcp, &mut [0; 33], deadline);
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(1)));
    let _ = tcp.write_all(&UNKNOWN);
    let _ = tcp.shutdown(std::net::Shutdown::Write);
    anyhow!(NOT_LISTED)
}
const NOT_LISTED: &str = "unknown viewer";
const VERSION: &str = "incompatible viewer or host";
const CHANGED: &str = "peer fingerprint changed";
/// Why a device wasn't let in, as a word for attempts.events and a sentence for
/// laminar.log. Only words of our own: an error's text can quote what the device sent.
pub(crate) fn because(e: &anyhow::Error) -> (&'static str, &'static str) {
    use std::io::ErrorKind::*;
    let text = e.to_string();
    match (text.as_str(), e.downcast_ref::<std::io::Error>().map(|e| e.kind())) {
        (NOT_LISTED, _) => ("unpaired", "it isn't on the list"),
        (CHANGED, _) => ("wrong-key", "the key didn't match"),
        _ if e.is::<WrongCode>() => ("wrong-key", "the key didn't match"),
        (VERSION | UPDATE_FOR_AWAY | PAGE_AWAY, _) => ("version", "its version doesn't fit"),
        ("pairing timeout", _) | (_, Some(TimedOut | WouldBlock)) => ("timeout", "it took too long"),
        ("pairing EOF", _) | (_, Some(ConnectionReset | ConnectionAborted | BrokenPipe)) => {
            ("broken-off", "the connection broke off")
        }
        ("invalid exchange" | "invalid hello length", _) => ("unreadable", "its message couldn't be read"),
        _ if e.is::<serde_json::Error>() => ("unreadable", "its message couldn't be read"),
        _ => ("other", "something else"),
    }
}
/// Host: the line for laminar.log, after the answer has gone out. The id is what was
/// sent, and anybody can send a listed one: "the key didn't match" doesn't say that it
/// was that device.
fn turned_away(id: Option<u64>, e: &anyhow::Error) {
    static LINES: std::sync::Mutex<Few> = std::sync::Mutex::new(Few { last: Vec::new(), left: 0 });
    let Some(id) = id else { return };
    let why = because(e).1;
    #[cfg(test)]
    tests::SAID.lock().unwrap().push((id, why));
    let line = LINES.lock().unwrap_or_else(|e| e.into_inner()).line(id, why, Instant::now());
    if let Some(line) = line {
        laminar_laminar::diag::line(&line);
    }
}
/// At most ten lines a minute for all devices together, since a sender can make up a
/// new id each time, and one a minute for the same id and reason.
struct Few {
    last: Vec<(Instant, u64, &'static str)>,
    left: u32,
}
impl Few {
    fn line(&mut self, id: u64, why: &'static str, now: Instant) -> Option<String> {
        self.last.retain(|l| now.duration_since(l.0) < Duration::from_secs(60));
        if self.last.len() >= 10 || self.last.iter().any(|l| (l.1, l.2) == (id, why)) {
            self.left = self.left.saturating_add(1);
            return None;
        }
        self.last.push((now, id, why));
        let left = match std::mem::take(&mut self.left) {
            0 => String::new(),
            n => format!(" ({n} before this left out)"),
        };
        Some(format!("Device {id:016x} not let in: {why}{left}"))
    }
}
/// A viewer that drops reconnects while the host still counts its old
/// session as live, and hears busy until that session has been silent 3 s
/// (then any paired dial replaces it). Only busy for longer than this means
/// another device has the host, and Take over is offered.
pub const BUSY_GRACE: std::time::Duration = std::time::Duration::from_secs(5);
pub const TAKEN_OVER: &str = crate::listed!("Another device took over this session.");
pub const DISCONNECTED: &str = crate::listed!("Someone ended this session on the computer.");
/// Its answer to a viewer that asks for one more monitor beside its picture.
pub const NO_FURTHER: &str = "the computer has no further picture";
pub const REMOVED: &str = crate::listed!("This device was removed from the computer.");
/// Not final: the host is restarting (an install), so dial again at once.
pub const RESTARTING: &str = crate::listed!("Laminar is restarting on the computer.");
/// Not final: Windows shows a permission prompt on the host, and no program
/// there may change displays until someone answers it. Dial again later.
pub const ASKING: &str = crate::listed!("The computer may be asking for permission. Someone there needs to respond.");
/// The host ended its session for this viewer's takeover: dial again.
pub const RETRY: &str = "host released its session";
pub const PEER_ENDED: &str = "peer ended session";
impl Vault {
    pub(super) fn new(id: DtlsCert) -> Self {
        Self { cert: id.certificate, key: id.private_key, current: Contact::default(), others: vec![], wake: vec![] }
    }
    #[cfg(target_os = "linux")]
    pub(super) fn same_host(&self, saved: &[u8]) -> Result<bool> {
        Ok(self.cert == serde_json::from_slice::<Self>(saved)?.cert)
    }
    /// What is saved. The oldest link speeds go when the pairings need their
    /// room: they only help the start of a session.
    pub fn bytes(&mut self) -> Result<Vec<u8>> {
        loop {
            let out = serde_json::to_vec(self)?;
            if out.len() <= MOST {
                return Ok(out);
            }
            let all = std::iter::once(&mut self.current).chain(&mut self.others);
            // Each contact's own oldest is its last.
            let rates = all.map(|c| &mut c.rates.0).filter(|r| !r.is_empty());
            if let Some(old) = rates.min_by_key(|r| r.last().map(|r| r.1)) {
                old.pop();
                continue;
            }
            // Keep every credential inside older apps' fixed-size storage.
            ensure!(self.contacts().any(|c| !c.login_key.is_empty()), FULL);
            // A full old vault may have no room for every chip. Keep the
            // login and mark that device pending. Never turn it into Bare.
            #[cfg(not(target_family = "wasm"))]
            if self.contacts().all(|c| c.name.len() <= 16)
                && let Some(c) = self.others.iter_mut().chain([&mut self.current]).find(|c| !c.person.pending())
            {
                c.person = Default::default();
                continue;
            }
            let longest = std::iter::once(&mut self.current).chain(&mut self.others)
                .max_by_key(|c| c.name.len()).context(FULL)?;
            longest.name.pop().context(FULL)?;
        }
    }
    pub fn rates(&mut self, pin: &str) -> Option<&mut Rates> {
        std::iter::once(&mut self.current)
            .chain(&mut self.others)
            .find(|contact| contact.pin == pin)
            .map(|contact| &mut contact.rates)
    }

    #[cfg(not(target_family = "wasm"))]
    fn remember_login(&mut self, offer: &Hello, windows: bool) -> bool {
        let Some(key) = offer.login_key.as_ref().and_then(|v| v.as_str()).filter(|k| crate::locked::public(k).is_some())
            else { return false };
        let mut changed = self.current.login_key != key;
        self.current.login_key = key.into();
        if windows {
            let person = offer.person_key.clone().and_then(|v| serde_json::from_value::<laminar_locked::person::Offer>(v).ok())
                .filter(|p| p.person().is_ok()).unwrap_or_default();
            changed |= self.current.person != person;
            self.current.person = person;
        }
        changed
    }
    /// The selected contact's viewer id (on a viewer: its id on the host).
    pub fn viewer_id(&self) -> u64 {
        self.current.id
    }
    /// The same with that one viewer alone, for a host that serves nobody else.
    pub(crate) fn only(&self) -> Self {
        Vault { others: vec![], ..self.clone() }
    }
    /// Whether this viewer is still paired.
    pub fn has(&self, id: u64) -> bool {
        self.contacts().any(|c| c.id == id)
    }
    pub(crate) fn contacts(&self) -> impl Iterator<Item = &Contact> {
        std::iter::once(&self.current).filter(|c| !c.pin.is_empty()).chain(&self.others)
    }
    /// `saved` with the viewers `ids` from `pending` added, unless already
    /// there: pairings made while busy, kept across the host reloading its
    /// pairings from disk until it saves them.
    pub fn adopt(saved: &[u8], pending: &[u8], ids: &[u64]) -> Result<Vec<u8>> {
        let mut vault: Vault = serde_json::from_slice(saved)?;
        let mut from: Vault = serde_json::from_slice(pending)?;
        ensure!(from.cert == vault.cert, "another host's pairing");
        for &id in ids {
            if vault.has(id) {
                continue;
            }
            let contact = if from.current.id == id {
                std::mem::take(&mut from.current)
            } else {
                let i = from.others.iter().position(|c| c.id == id).context("pairing gone")?;
                from.others.swap_remove(i)
            };
            vault.add(contact)?;
        }
        vault.bytes()
    }
    /// The list on `file` after a connect that came back with `opened`: `fresh` are the
    /// devices it paired, and `brought` says that the connected one has a new login key
    /// (live_settle_pairings).
    pub fn settled(file: &[u8], opened: &[u8], fresh: &[u64], brought: bool) -> Result<Vec<u8>> {
        let mut vault: Vault = serde_json::from_slice(&Self::adopt(file, opened, fresh)?)?;
        let now = serde_json::from_slice::<Vault>(opened)?.current;
        if vault.select(now.id).is_ok() && vault.current.pin == now.pin {
            let kept = &mut vault.current;
            // The host's own copy may be older than the file in this too.
            if brought {
                kept.login_key = now.login_key;
                #[cfg(not(target_family = "wasm"))]
                {
                    kept.person = now.person;
                }
            }
            if kept.name.is_empty() {
                kept.name = now.name;
            }
        }
        vault.bytes()
    }
    /// `saved` without the viewers `ids`. None: it has none of them.
    #[cfg(not(target_family = "wasm"))]
    pub fn without(saved: &[u8], ids: &[u64]) -> Result<Option<Vec<u8>>> {
        if saved.is_empty() {
            return Ok(None);
        }
        let mut vault: Vault = serde_json::from_slice(saved)?;
        let mut had = false;
        for &id in ids {
            if vault.has(id) {
                vault.remove(&format!("{id:016x}"))?;
                had = true;
            }
        }
        Ok(if had { Some(serde_json::to_vec(&vault)?) } else { None })
    }
    pub fn full(saved: &[u8]) -> Result<bool> {
        Ok(!saved.is_empty()
            && serde_json::from_slice::<Self>(saved)?.contacts().count() >= MAX_VIEWERS)
    }
    fn select(&mut self, id: u64) -> Result<()> {
        if self.current.id != id || self.current.pin.is_empty() {
            let peer = self.others.iter_mut().find(|c| c.id == id).context("unknown viewer")?;
            std::mem::swap(&mut self.current, peer);
        }
        Ok(())
    }
    pub fn list(&self) -> String {
        self.contacts()
            .map(|c| {
                let name = if c.name.is_empty() { "Older device" } else { &c.name }; // English
                let by = self.contacts().find(|by| c.by != 0 && by.id == c.by);
                let by = by.map(|by| by.name.chars().take(20).collect::<String>());
                let by = by.map_or(String::new(), |by| format!(" (added by {})", by.trim()));
                format!("{:016x}  {name}{by}\n", c.id)
            })
            .collect()
    }
    pub fn name(&self, id: u64) -> Option<&str> {
        self.contacts().find(|c| c.id == id).map(|c| &c.name[..])
    }
    /// The devices `id` let in, and those they let in.
    pub fn added_by(&self, id: u64) -> Vec<u64> {
        let mut all = vec![id];
        let mut i = 0;
        while i < all.len() {
            let more: Vec<_> =
                self.contacts().filter(|c| c.by == all[i] && c.by != 0 && !all.contains(&c.id)).map(|c| c.id).collect();
            all.extend(more);
            i += 1;
        }
        all.split_off(1)
    }
    pub fn remove(&mut self, id: &str) -> Result<()> {
        ensure!(id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()), "expected viewer ID");
        let id = u64::from_str_radix(id, 16)?;
        if self.current.id == id && !self.current.pin.is_empty() {
            self.current = self.others.pop().unwrap_or_default();
        } else {
            // The current one stays first: a host takes that for who is connected.
            let i = self.others.iter().position(|c| c.id == id).context("unknown viewer")?;
            self.others.remove(i);
        }
        Ok(())
    }
    fn add(&mut self, peer: Contact) -> Result<()> {
        ensure!(self.contacts().count() < MAX_VIEWERS, "viewer list full");
        ensure!(!self.contacts().any(|c| c.id == peer.id || c.pin == peer.pin), "duplicate viewer");
        if !self.current.pin.is_empty() {
            self.others.push(std::mem::take(&mut self.current));
        }
        self.current = peer;
        Ok(())
    }
}
pub fn request(tcp: &TcpStream) -> Result<u8> {
    let mut tag = [0];
    tcp.set_read_timeout(Some(Duration::from_secs(3)))?;
    ensure!(tcp.peek(&mut tag)? == 1, "pairing EOF");
    Ok(tag[0])
}
pub(crate) use laminar_code::kind as card_name;
pub(crate) fn viewer_name(name: &str) -> String {
    let name: String =
        name.chars().filter(|c| c.is_alphanumeric() || " -_.".contains(*c)).take(40).collect();
    if name.trim().is_empty() { "Viewer".into() } else { name } // English
}
#[derive(Default, Serialize, Deserialize)]
pub struct Hello {
    // Read the optional fields separately. A bad offer cannot spoil a session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_key: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person_key: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompts: Option<serde_json::Value>,
    // A hint only. Keep it outside the strictly checked PC key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desk: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    pub viewer_id: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub computer: String,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub scale: u32,
    /// Viewer: the scale its screen would like, with width and height in
    /// points. A host that also has ScaledDesktop draws width x scale by
    /// height x scale at that scale; any other host ignores it. Absent from
    /// viewers before 22 December 2026.
    #[serde(default, skip_serializing_if = "crate::is_zero32")]
    pub prefer_scale: u32,
    #[serde(skip)]
    pub relay: bool,
    // Previous width/height describe the inventory. Only the answer
    // may override the requested drawable with fixed display pixels.
    pub mirror: Option<[u32; 2]>,
    #[serde(default)]
    pub pc_screen: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_phone: bool,
    #[serde(default)]
    pub phone_session: bool,
    // Local policy. The peer can request the primary, never specify its size.
    #[serde(skip)]
    pub primary_size: Option<[u32; 2]>,
    pub session: u64,
    pub revision: u8,
    #[serde(flatten)]
    pub caps: Caps,
    #[serde(default)]
    pub windows: bool,
    // Busy host: the code was right, but it couldn't save the device. An older
    // viewer finds no session in this answer and says that it couldn't pair.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsaved: bool,
    // Host: the screen choices that do something there, one bit for each value
    // of Settings::pc_screen. Absent from hosts before 22 December 2026.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screens: Option<u32>,
    // Host: a Mac, so desktop viewers can send Ctrl as Command.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mac: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strict: bool,
    #[serde(default)]
    pub game_hz: u32,
    #[serde(default)]
    pub max_bps: u32,
    // Viewer's connect-time choice; absent means mute the host's speakers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_speakers: bool,
    // Host: the launchers it can open, as id and name. Viewer, on a person's
    // own connect: the id of the one to open. Absent before 23 December 2026.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub launchers: Vec<(String, String)>,
    // Host: its own monitors, the main one first. Viewer, with pc_screen: the id of
    // the one to show. The answer names the one it got, or none for the main one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub monitors: Vec<Monitor>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub monitor: String,
    // Host: its network cards. Viewer, when it asks: those of another computer, for
    // this one to wake.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wake: Vec<String>,
    // Viewer, when it asks: one more of the host's monitors, as a stream beside the one
    // it has. Host: the port where that one waits (beside.rs).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub beside: String,
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    pub port: u64,
    // Host: it can show further monitors that way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub further: bool,
    // Viewer: this only asks for them (ask_offer). Sealed, unlike the first byte: no
    // other way in takes such a hello, so nobody can turn a question into a connect.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asks: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub launch: String,
    // Viewer advertises support, host assigns the start time in Unix microseconds.
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    pub reports: u64,
    #[serde(with = "inventory")]
    pub inventory: Vec<u8>,
    pub sdp: String,
    // Viewer: a person's own connect, which may take over a busy host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub takeover: bool,
    // Viewer: an automatic dial for a host that may have restarted, sent
    // after a short silence. A host with any session refuses it as busy,
    // however silent that session is. Only to hosts with fresh_dial.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fresh: bool,
    // Host: the session this viewer asked for is free now; dial again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retry: bool,
    // Host: proven, but another viewer keeps the session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub busy: bool,
    // Host, with busy: the code was right and the pairing is stored, though
    // another viewer keeps the session. `sdp` carries only the host's
    // fingerprint and `viewer_id` the new id; the viewer dials again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paired: bool,
}
// A full-size inventory can exceed the record limit as JSON integers.
pub(crate) mod inventory {
    use base64ct::{Base64, Encoding};
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&Base64::encode_string(bytes))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        Base64::decode_vec(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}
pub fn allowed(ip: IpAddr) -> bool {
    matches!(ip,IpAddr::V4(a) if a.is_private()||a.is_loopback()||a.octets()[0]==100 && (64..128).contains(&a.octets()[1]))
}

pub(crate) fn mapped(buf: &[u8], request: &[u8]) -> Option<SocketAddr> {
    if buf.get(..2)? != [1, 1] || buf.get(4..20)? != request.get(4..20)? {
        return None;
    }
    let mut rest = buf.get(20..20 + u16::from_be_bytes(buf[2..4].try_into().ok()?) as usize)?;
    while rest.len() >= 4 {
        let n = u16::from_be_bytes([rest[2], rest[3]]) as usize;
        let body = rest.get(4..4 + n)?;
        if rest[..2] == [0, 32] && n == 8 && body[1] == 1 {
            let port = u16::from_be_bytes([body[2], body[3]]) ^ 0x2112;
            let ip = u32::from_be_bytes(body[4..].try_into().ok()?) ^ 0x2112a442;
            return Some((std::net::Ipv4Addr::from(ip), port).into());
        }
        rest = rest.get(4 + n.next_multiple_of(4)..)?;
    }
    None
}
pub fn id_from_pin(pin: &str) -> Result<String> {
    let bytes = pin
        .strip_prefix("sha-256 ")
        .context("host pin")?
        .split(':')
        .map(|s| u8::from_str_radix(s, 16))
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(bytes.len() == 32);
    Ok(laminar_rendezvous::host_id(&bytes))
}
#[cfg(not(target_family = "wasm"))]
pub fn route_id(
    host: bool,
    saved: &[u8],
    identity: &mut Option<DtlsCert>,
    input: &str,
) -> Result<String> {
    if !saved.is_empty() {
        let vault: Vault = serde_json::from_slice(saved)?;
        return if host {
            Ok(laminar_rendezvous::host_id(&Sha256::digest(&vault.cert)))
        } else {
            id_from_pin(&vault.current.pin)
        };
    }
    if !host {
        return Ok(input.to_owned());
    }
    if identity.is_none() {
        *identity = Some(laminar_net::identity()?);
    }
    Ok(laminar_rendezvous::host_id(&Sha256::digest(&identity.as_ref().unwrap().certificate)))
}

/// The id under which the computer that pairing credentials are for announces
/// itself on its network, the same at any address. See `discovery_id`.
pub fn discovery(saved: &[u8]) -> Result<String> {
    ensure!(!saved.is_empty(), "not paired");
    let vault: Vault = serde_json::from_slice(saved)?;
    let route = id_from_pin(&vault.current.pin)?;
    let id = Sha256::new().chain_update(b"laminar/discovery/1").chain_update(route).finalize();
    Ok(format!("{id:x}")[..32].into())
}
/// A number for that computer. One way: it names neither the computer nor the
/// pairing.
pub fn peer(saved: &[u8]) -> Result<u64> {
    let hash = Sha256::digest(format!("laminar history {}", discovery(saved)?));
    Ok(u64::from_be_bytes(hash[..8].try_into()?))
}

pub struct Signal {
    pub stream: TcpStream,
    pub id: Option<String>,
    pub identity: Option<DtlsCert>,
    /// Host: this device showed the code (ask.rs), and this is its half of
    /// the exchange, already read.
    pub asked: Option<Asked>,
    /// Viewer: its name, for the host's card.
    pub name: String,
    /// Viewer: [STOPS] when the person's connect began.
    pub stops: u64,
}
impl From<TcpStream> for Signal {
    fn from(stream: TcpStream) -> Self {
        Self { stream, id: None, identity: None, asked: None, name: String::new(), stops: 0 }
    }
}
pub struct Pair {
    pub peer: Peer,
    pub media: Media,
    pub strict: bool,
    pub saved: Vec<u8>,
    pub pairing: bool,
    pub login_changed: bool,
    #[cfg(not(target_family = "wasm"))]
    pub(crate) proof: Option<crate::locked::Proof>,
    pub local_session: u64,
    /// On a host: which paired viewer this session is with.
    pub viewer: u64,
}
#[cfg(test)]
thread_local! {
    /// Set while a test's host runs a session step on this thread, which
    /// must never wait for a dial.
    pub static STEPPING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
// A peer sending a byte at a time must not renew the host's entire
// unauthenticated read budget. The viewer can still wait for a busy host.
fn receive(stream: &mut TcpStream, mut buf: &mut [u8], deadline: Instant) -> Result<()> {
    #[cfg(test)]
    assert!(!STEPPING.get(), "a dial was waited for on the session's own thread");
    while !buf.is_empty() {
        let left = deadline.checked_duration_since(Instant::now()).context("pairing timeout")?;
        stream.set_read_timeout(Some(left))?;
        let n = stream.read(buf)?;
        ensure!(n > 0, "pairing EOF");
        buf = &mut buf[n..];
    }
    Ok(())
}
/// The keys a session uses, from both sealed hellos. Post-quantum whenever
/// both ends can, on every path, so a session that moves from the tailnet to
/// the open internet is already covered. A device from before still connects
/// at home or over Tailscale, never through the rendezvous.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn keys(ours: Caps, theirs: Caps, internet: bool) -> Result<DtlsKeys> {
    if ours.common(theirs).has(PostQuantum) {
        return Ok(DtlsKeys::Hybrid);
    }
    ensure!(!internet, UPDATE_FOR_AWAY);
    Ok(DtlsKeys::Classical)
}
/// A web page speaks a browser's classical keys and never claims
/// `post_quantum`, so it connects at home or over Tailscale only.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn page_keys(host: Caps, page: Caps, internet: bool) -> Result<()> {
    ensure!(keys(host, page, internet)? == DtlsKeys::Classical && !internet, PAGE_AWAY);
    Ok(())
}
pub(crate) const PAGE_AWAY: &str = "the web page connects at home or over Tailscale only";
pub(crate) const UPDATE_FOR_AWAY: &str =
    "update Laminar on both devices to connect away from home";
fn begin(password: &[u8], host: bool) -> (Half, Vec<u8>) {
    laminar_code::begin(password, host, b"laminar/1/client", b"laminar/1/host")
}
/// The same for a code the device shows. Its own identities keep the two ways
/// apart, and hold the name the host's card shows, as it came, so that nobody
/// in between can change it unseen.
fn begin_asked(code: &str, host: bool, name: &[u8]) -> (Half, Vec<u8>) {
    laminar_code::begin(code.as_bytes(), host, &[b"laminar/ask/1/device/", name].concat(), b"laminar/ask/1/host")
}
fn exchange(
    stream: &mut TcpStream,
    password: &[u8],
    prefix: &[u8],
    host: bool,
    deadline: Instant,
) -> Result<Keys> {
    let (state, mut msg) = begin(password, host);
    stream.write_all(&[prefix, &msg].concat())?;
    receive(stream, &mut msg, deadline)?;
    if !host {
        refused(&msg)?;
    }
    let key = state.finish(&msg).map_err(|_| anyhow!("invalid exchange"))?;
    derive(&key, host)
}
/// What a device that shows a code sent when it asked.
#[derive(Clone)]
pub struct Asked {
    /// Its half of the exchange.
    pub msg: Vec<u8>,
    /// Its name, as it came.
    pub name: Vec<u8>,
}
/// Host: the exchange with a device that showed the code. Its half came with
/// its request, before anyone typed anything here.
pub(crate) fn answer(stream: &mut TcpStream, code: &str, asked: &Asked) -> Result<Keys> {
    ensure!(crate::ask::valid(code), "enter four digits");
    let (state, msg) = begin_asked(code, true, &asked.name);
    stream.write_all(&msg)?;
    let key = state.finish(&asked.msg).map_err(|_| anyhow!("invalid exchange"))?;
    derive(&key, true)
}
/// Viewer: ask to pair with a code this device shows. Waits until a person
/// typed it on the host, or [STOPS] is no longer `stops`.
pub(crate) fn ask_in(stream: &mut TcpStream, code: &str, name: &str, stops: u64) -> Result<Keys> {
    let name = viewer_name(name);
    let mut end = name.len().min(crate::ask::NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    let name = &name.as_bytes()[..end];
    let (state, msg) = begin_asked(code, false, name);
    let first = [b"R", &msg[..], &[end as u8], name].concat();
    stream.write_all(&first)?;
    let mut told = [0];
    // A host from before this closes, or says it is busy: it needs its own code.
    receive(stream, &mut told, Instant::now() + Duration::from_secs(5)).map_err(|_| anyhow!(ASK_OLD))?;
    match told[0] {
        crate::ask::SHOWN => {}
        crate::ask::OFF => anyhow::bail!(ASK_OFF),
        crate::ask::FULL => anyhow::bail!(FULL),
        _ => anyhow::bail!(ASK_OLD),
    }
    let until = Instant::now() + crate::ask::LIFE + Duration::from_secs(5);
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    loop {
        ensure!(STOPS.load(Ordering::SeqCst) == stops, ASK_STOPPED);
        ensure!(Instant::now() < until, ASK_LATE);
        match stream.peek(&mut told) {
            Ok(1) => break,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            _ => anyhow::bail!(ASK_LATE),
        }
    }
    let mut msg = [0; 33];
    receive(stream, &mut msg, Instant::now() + Duration::from_secs(3)).map_err(|_| anyhow!(ASK_LATE))?;
    ensure!(msg[0] != crate::ask::OFF, ASK_DECLINED);
    // From here this code has met its one answer. Whatever fails, it is used up.
    let key = state.finish(&msg).map_err(|_| Mistyped)?;
    derive(&key, false)
}
/// Changes when the person at the new device gives up (live_stop_asking).
pub static STOPS: AtomicU64 = AtomicU64::new(0);
/// The host can't take a code from this device: it shows one of its own.
pub const ASK_OLD: &str = crate::listed!("Couldn’t pair. Laminar on the computer may need an update.");
pub const ASK_OFF: &str = crate::listed!("The computer isn’t accepting new devices. Turn on Let new devices pair in Laminar there.");
pub const ASK_UNSAVED: &str = crate::listed!("The computer couldn’t save the pairing. Try again.");
pub const ASK_LATE: &str = crate::listed!("No one typed the code on the computer in time. Try again.");
pub const ASK_DECLINED: &str = crate::listed!("Someone at the computer declined.");
pub const ASK_STOPPED: &str = crate::listed!("Pairing stopped.");
/// After [ASK_TRIES] codes that failed, one after the other.
pub const ASK_WRONG: &str = crate::listed!("The codes didn’t match. If you typed them correctly, someone may be intercepting the connection.");
/// How asking can end without a pairing.
pub(crate) const ASK_ENDS: [&str; 7] = [ASK_OLD, ASK_OFF, ASK_UNSAVED, ASK_LATE, ASK_DECLINED, ASK_STOPPED, ASK_WRONG];
/// Codes a device tries before it gives up. Each meets one answer only.
pub const ASK_TRIES: u32 = 3;
/// Viewer: the host didn't accept what this code sealed.
#[derive(Debug)]
pub struct Mistyped;
impl std::fmt::Display for Mistyped {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the code didn't match")
    }
}
impl std::error::Error for Mistyped {}
/// What a host says instead of its half of the exchange.
fn refused(msg: &[u8]) -> Result<()> {
    ensure!(msg.first() != Some(&b'!'), BUSY);
    ensure!(msg.first() != Some(&b'#'), FULL);
    ensure!(msg != UNKNOWN, FORGOTTEN);
    Ok(())
}
const MAX_RECORD: usize = 64 * 1024;
pub(crate) struct Keys {
    pub(crate) secret: Vec<u8>,
    tx: Record,
    rx: Record,
}
/// One sealed hello, out or in: each record works once.
struct Record(laminar_code::Record);
fn derive(key: &[u8], host: bool) -> Result<Keys> {
    let laminar_code::Keys { secret, tx, rx } = laminar_code::derive(key, host);
    Ok(Keys { secret, tx: Record(tx), rx: Record(rx) })
}
impl Record {
    fn seal(self, msg: &Hello) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(msg)?;
        ensure!(bytes.len() + laminar_code::TAG <= MAX_RECORD, "oversized hello");
        Ok(self.0.seal(bytes))
    }
    fn send(self, stream: &mut TcpStream, msg: &Hello) -> Result<()> {
        let bytes = self.seal(msg)?;
        stream.write_all(&(bytes.len() as u32).to_be_bytes())?;
        stream.write_all(&bytes)?;
        Ok(())
    }
    fn read(self, stream: &mut TcpStream, deadline: Instant) -> Result<Hello> {
        let mut len = [0; 4];
        receive(stream, &mut len, deadline)?;
        let n = u32::from_be_bytes(len) as usize;
        ensure!((16..=MAX_RECORD).contains(&n), "invalid hello length");
        let mut buf = vec![0; n];
        receive(stream, &mut buf, deadline)?;
        self.decode(buf)
    }
    fn decode(self, buf: Vec<u8>) -> Result<Hello> {
        let buf = self.0.open(buf).map_err(|_| anyhow::Error::new(WrongCode))?;
        Ok(serde_json::from_slice(&buf)?)
    }
}

/// The viewer's offer did not open: the code it typed was wrong. Only this
/// counts as a guess against the host's daily cap (gate.rs), not declined
/// words or a dropped connection.
#[derive(Debug)]
pub struct WrongCode;
impl std::fmt::Display for WrongCode {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("authentication failed")
    }
}
impl std::error::Error for WrongCode {}

// Bind the comparison to this exchange too. A relayed offer and a
// substituted credential must not produce matching words.
fn words(secret: &[u8], fingerprint: &str) -> String {
    const WORDS: [&str; 64] = [
        "acorn", "apple", "arch", "atlas", "beach", "birch", "boat", "brick", "cabin", "cactus",
        "camel", "cedar", "chess", "cliff", "cloud", "coral", "daisy", "delta", "drum", "eagle",
        "earth", "elm", "fern", "flame", "fox", "frost", "garden", "glass", "grape", "hawk",
        "hill", "honey", "island", "jade", "kite", "lake", "leaf", "lemon", "lion", "maple",
        "moon", "moss", "ocean", "olive", "owl", "peach", "pearl", "pine", "quartz", "rain",
        "river", "rose", "sand", "shark", "snow", "star", "stone", "sun", "tiger", "torch",
        "train", "wave", "whale", "zebra",
    ];
    let mut digest = Sha256::new();
    digest.update(b"laminar/5/compare");
    digest.update(secret);
    digest.update(fingerprint);
    digest.finalize()[..6].iter().map(|b| WORDS[(b & 63) as usize]).collect::<Vec<_>>().join(" ")
}
/// What a page is called on the host that asks for its code.
#[cfg(any(target_family = "wasm", test))]
pub(crate) const PAGE: &str = "Browser"; // English
/// The viewer's half of `Pair::open` for a page, which can't block on a
/// socket and whose certificate stays in the browser.
#[cfg(any(target_family = "wasm", test))]
pub struct Dial {
    state: Option<Half>,
    rx: Option<Record>,
    vault: Vault,
    pub pairing: bool,
}
/// The host's answer to a page.
#[cfg(any(target_family = "wasm", test))]
pub enum Answer {
    /// Its hello, and the credentials to keep.
    Open(Box<Hello>, Vec<u8>),
    /// Dial again with these credentials, as a person's connect: the host
    /// freed its session, or stored this pairing while it was busy.
    Again(Vec<u8>),
}
#[cfg(any(target_family = "wasm", test))]
impl Dial {
    /// The first message, with its credential selector. A person's own
    /// connect may take over a busy host.
    pub fn start(saved: &[u8], code: &str, person: bool) -> Result<(Self, Vec<u8>)> {
        let pairing = saved.is_empty();
        let vault: Vault = if pairing {
            Vault { cert: vec![], key: vec![], current: Contact::default(), others: vec![], wake: vec![] }
        } else {
            serde_json::from_slice(saved)?
        };
        let mut first = Vec::new();
        let (state, msg) = if pairing && crate::ask::valid(code) {
            // Shown on the page and typed on the host. After it the host says
            // one byte (`asked`), and its 33 only once someone typed the code.
            let (state, msg) = begin_asked(code, false, PAGE.as_bytes());
            first.push(b'R');
            first.extend(msg);
            first.push(PAGE.len() as u8);
            first.extend(PAGE.as_bytes());
            return Ok((Self { state: Some(state), rx: None, vault, pairing }, first));
        } else if pairing {
            ensure!(
                code.len() == 8 && code.bytes().all(|x| x.is_ascii_digit()),
                "enter eight digits"
            );
            first.push(b'P');
            begin(code.as_bytes(), false)
        } else {
            ensure!(vault.current.secret.len() == 32, "invalid credential");
            first.push(if person { b'T' } else { b'V' });
            first.extend(vault.current.id.to_be_bytes());
            begin(&vault.current.secret, false)
        };
        first.extend(msg);
        Ok((Self { state: Some(state), rx: None, vault, pairing }, first))
    }
    /// A question for one more monitor instead, as ask_beside has it: this first
    /// message, `offer` with that monitor, `port`.
    pub fn beside(saved: &[u8]) -> Result<(Self, Vec<u8>)> {
        ensure!(!saved.is_empty(), "invalid credential");
        let (dial, mut first) = Self::start(saved, "", false)?;
        first[0] = b'L';
        Ok((dial, first))
    }
    /// Where that monitor waits, from the sealed answer without its length.
    pub fn port(&mut self, record: Vec<u8>) -> Result<u16> {
        ensure!((16..=MAX_RECORD).contains(&record.len()), "invalid hello length");
        port(&self.rx.take().context("duplicate read")?.decode(record)?)
    }
    /// The host's first byte after a code of the page's own: whether it asks
    /// for it there now.
    pub fn asked(said: u8) -> Result<()> {
        match said {
            crate::ask::SHOWN => Ok(()),
            crate::ask::OFF => anyhow::bail!(ASK_OFF),
            crate::ask::FULL => anyhow::bail!(FULL),
            _ => anyhow::bail!(ASK_OLD),
        }
    }
    /// The host's 33 bytes. Returns the sealed offer.
    pub fn offer(&mut self, msg: &[u8], hello: &Hello) -> Result<Vec<u8>> {
        refused(msg)?;
        let state = self.state.take().context("duplicate exchange")?;
        let key = state.finish(msg).map_err(|_| anyhow!("invalid exchange"))?;
        let Keys { secret, tx, rx } = derive(&key, false)?;
        if self.pairing {
            self.vault.current.secret = secret;
        }
        let sealed = tx.seal(hello)?;
        self.rx = Some(rx);
        Ok([&(sealed.len() as u32).to_be_bytes()[..], &sealed].concat())
    }
    /// The host's sealed answer without its length.
    pub fn answer(&mut self, record: Vec<u8>) -> Result<Answer> {
        ensure!((16..=MAX_RECORD).contains(&record.len()), "invalid hello length");
        let remote = self.rx.take().context("duplicate read")?.decode(record)?;
        ensure!(remote.revision == Hello::REVISION, "incompatible viewer or host");
        if remote.retry && !self.pairing {
            return Ok(Answer::Again(serde_json::to_vec(&self.vault)?));
        }
        ensure!(!remote.unsaved, ASK_UNSAVED);
        let paired = remote.paired && self.pairing;
        ensure!(paired || !remote.busy, BUSY);
        let pin = fingerprint(&remote.sdp)?;
        if self.pairing {
            self.vault.current.pin = pin;
            self.vault.current.id = remote.viewer_id;
        } else {
            ensure!(pin == self.vault.current.pin, "peer fingerprint changed");
        }
        let saved = serde_json::to_vec(&self.vault)?;
        Ok(if paired { Answer::Again(saved) } else { Answer::Open(Box::new(remote), saved) })
    }
}

/// A paired viewer that dialled a busy host, proven by the same exchange
/// and sealed hello as a normal connection, before any session state.
pub struct Takeover {
    tcp: TcpStream,
    // Taken by release; a dial dropped unreleased is told the host is busy.
    tx: Option<Record>,
    /// The viewer asked to take over (a person's own connect), sealed.
    pub requested: bool,
    /// Which paired viewer it proved to be.
    pub id: u64,
    /// Fresh only (Hello::fresh): never taken over a session.
    pub fresh: bool,
}
impl Takeover {
    /// Authenticate a dial that arrived during a session. None for a
    /// pairing request, an unknown viewer or a failed exchange: only a
    /// paired viewer can end the running session.
    pub fn verify(tcp: TcpStream, saved: &[u8]) -> Option<Self> {
        let mut from = None;
        Self::check(tcp, saved, &mut from).inspect_err(|e| turned_away(from, e)).ok()
    }
    /// `from`: the id it sent, once that has come.
    fn check(mut tcp: TcpStream, saved: &[u8], from: &mut Option<u64>) -> Result<Self> {
        // The first message has already arrived. A slow link still needs
        // time for the exchange both ways (600 ms each way has been seen).
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut vault: Vault = serde_json::from_slice(saved)?;
        let tag = request(&tcp)?;
        let mut prefix = [0; 9];
        match tag {
            b'V' | b'T' => {
                receive(&mut tcp, &mut prefix, deadline)?;
                *from = Some(u64::from_be_bytes(prefix[1..].try_into()?));
            }
            b'A' => *from = Some(0),
            _ => anyhow::bail!("not a connect"),
        }
        if vault.select(from.unwrap_or(0)).is_err() {
            return Err(unknown(&mut tcp, deadline));
        }
        ensure!(vault.current.secret.len() == 32, "invalid credential");
        tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
        let Keys { tx, rx, .. } = exchange(&mut tcp, &vault.current.secret, &[], true, deadline)?;
        let offer = rx.read(&mut tcp, deadline)?;
        ensure!(offer.revision == Hello::REVISION, VERSION);
        ensure!(!offer.asks, "a question, not a connect");
        Ok(Self {
            tcp,
            tx: Some(tx),
            requested: tag == b'T' && offer.takeover,
            id: vault.current.id,
            fresh: offer.fresh,
        })
    }
    /// Tell the viewer the session is free: it dials again at once.
    pub fn release(mut self) -> Result<()> {
        let hello = Hello { revision: Hello::REVISION, retry: true, ..Default::default() };
        self.tx.take().context("released")?.send(&mut self.tcp, &hello)
    }
}
impl Drop for Takeover {
    // A proven viewer that does not get the session (it lost a race, the
    // session recovered, or it was removed) hears busy, not a dropped line.
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let hello = Hello { revision: Hello::REVISION, busy: true, ..Default::default() };
            let _ = tx.send(&mut self.tcp, &hello);
        }
    }
}
/// What a computer can start in, and its own monitors.
pub type Offer = (Vec<(String, String)>, Vec<Monitor>);
/// Viewer: what the computer can start in now (`Hello::launchers`), asked without
/// connecting: `L`, the viewer's id, and the same exchange and sealed hellos as a
/// connect. It ends no session and starts none. A host from before 23 December 2026
/// hangs up.
pub fn ask_offer(tcp: TcpStream, saved: &[u8]) -> Result<Offer> {
    let hello = Hello { revision: Hello::REVISION, asks: true, ..Default::default() };
    let answer = ask(tcp, saved, b'L', &hello)?;
    Ok((answer.launchers, answer.monitors))
}
/// Viewer: this computer wakes another one on its network. One from before 24
/// December 2026 only answers the question above.
pub fn ask_wake(tcp: TcpStream, saved: &[u8], cards: &[String]) -> Result<()> {
    let hello = Hello { revision: Hello::REVISION, asks: true, wake: cards.to_vec(), ..Default::default() };
    ask(tcp, saved, b'L', &hello).map(|_| ())
}
/// Viewer: one more monitor of the host it streams from. The port where it waits.
pub fn ask_beside(tcp: TcpStream, saved: &[u8], monitor: &str) -> Result<u16> {
    let hello = Hello { revision: Hello::REVISION, asks: true, beside: monitor.into(), ..Default::default() };
    port(&ask(tcp, saved, b'L', &hello)?)
}
fn port(answer: &Hello) -> Result<u16> {
    ensure!(answer.revision == Hello::REVISION, "incompatible host");
    match u16::try_from(answer.port)? {
        0 => anyhow::bail!(crate::NO_FURTHER),
        port => Ok(port),
    }
}
pub(crate) fn ask(mut tcp: TcpStream, saved: &[u8], tag: u8, hello: &Hello) -> Result<Hello> {
    // A second host has to start before it has a port.
    let deadline = Instant::now() + Duration::from_secs(if hello.beside.is_empty() { 3 } else { 10 });
    tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
    tcp.set_nodelay(true)?;
    let vault: Vault = serde_json::from_slice(saved)?;
    ensure!(vault.current.id != 0 && vault.current.secret.len() == 32, "invalid credential");
    let prefix = [&[tag][..], &vault.current.id.to_be_bytes()].concat();
    let Keys { tx, rx, .. } = exchange(&mut tcp, &vault.current.secret, &prefix, false, deadline)?;
    tx.send(&mut tcp, hello)?;
    let hello = rx.read(&mut tcp, deadline)?;
    ensure!(hello.revision == Hello::REVISION, "incompatible host");
    Ok(hello)
}
/// Host: the answer, on a thread of its own. Only a paired viewer gets one, and the
/// list is made only once it has proven to be one. `busy`, so that nothing takes
/// this for the start of a session.
pub fn tell_offer(
    mut tcp: TcpStream,
    saved: &[u8],
    offer: impl FnOnce() -> Offer,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(3);
    tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
    tcp.set_nodelay(true)?;
    ensure!(
        allowed(tcp.peer_addr()?.ip()) && allowed(tcp.local_addr()?.ip()),
        "private addresses only"
    );
    let mut vault: Vault = serde_json::from_slice(saved)?;
    let mut prefix = [0; 9];
    receive(&mut tcp, &mut prefix, deadline)?;
    ensure!(prefix[0] == b'L', "not a question");
    if vault.select(u64::from_be_bytes(prefix[1..].try_into()?)).is_err() {
        return Err(unknown(&mut tcp, deadline));
    }
    ensure!(vault.current.secret.len() == 32, "invalid credential");
    let Keys { tx, rx, .. } = exchange(&mut tcp, &vault.current.secret, &[], true, deadline)?;
    let question = rx.read(&mut tcp, deadline)?;
    ensure!(question.revision == Hello::REVISION && question.asks, "not a question");
    let (launchers, monitors) = if !question.beside.is_empty() {
        Offer::default()
    } else if question.wake.is_empty() {
        offer()
    } else {
        let sent = crate::wake::call(&question.wake);
        eprintln!("asked to wake a computer: sent on {sent} networks");
        Offer::default()
    };
    // Starting the second host takes longer than an answer may otherwise.
    let port = if question.beside.is_empty() {
        0
    } else {
        crate::beside::open(&vault, &question.beside, tcp.local_addr()?.ip()).unwrap_or_else(|e| {
            eprintln!("a further monitor: {e:#}");
            0
        })
    };
    let hello = Hello {
        revision: Hello::REVISION,
        busy: true,
        launchers,
        monitors,
        port: port.into(),
        ..Default::default()
    };
    tx.send(&mut tcp, &hello)
}
/// Viewer: the host stored this pairing while another viewer kept the
/// session. The new vault; save it and dial again as a person's connect.
#[derive(Debug)]
pub struct PairedWhileBusy(pub Vec<u8>);
impl std::fmt::Display for PairedWhileBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("paired; another device is using the host")
    }
}
impl std::error::Error for PairedWhileBusy {}

/// The `a=fingerprint:` value of an SDP (or of a bare line): the pin.
fn fingerprint(sdp: &str) -> Result<String> {
    let mut found = sdp.lines().filter_map(|l| l.trim_end().strip_prefix("a=fingerprint:"));
    let text = found.next().context("missing fingerprint")?;
    ensure!(found.all(|other| other == text), "conflicting fingerprints");
    let hex = text.strip_prefix("sha-256 ").context("not sha-256")?;
    ensure!(
        hex.split(':').count() == 32
            && hex.split(':').all(|b| b.len() == 2 && b.bytes().all(|c| c.is_ascii_hexdigit())),
        "invalid fingerprint"
    );
    Ok(text.to_owned())
}

/// This end's own pin, as its SDP shows it: SHA-256 of the certificate.
fn own_pin(cert: &[u8]) -> String {
    let hex: Vec<String> = Sha256::digest(cert).iter().map(|b| format!("{b:02X}")).collect();
    format!("sha-256 {}", hex.join(":"))
}

/// Host: pair a new device while another viewer keeps the session. Only
/// while a code is open (the caller checks it and the guess limits). The
/// same exchange as pairing, but no media: the pairing is stored, the new
/// viewer hears `paired` and dials again, taking over as a person does.
/// A viewer that can't take this (no `pair_busy`) hears busy instead.
/// The new vault and viewer id, and its answer, which the session thread
/// sends only once it holds the pairing, so the new device's next dial
/// finds it.
pub struct BusyPaired {
    pub saved: Vec<u8>,
    pub id: u64,
    pub(crate) tcp: TcpStream,
    tx: Record,
    hello: Hello,
}
impl BusyPaired {
    pub fn answer(mut self, saved: bool) -> Result<()> {
        if !saved {
            self.hello = Hello { revision: Hello::REVISION, unsaved: true, ..Default::default() };
        }
        self.tcp.set_write_timeout(Some(Duration::from_millis(500)))?;
        self.tx.send(&mut self.tcp, &self.hello)
    }
}
pub fn pair_busy(
    mut tcp: TcpStream,
    code: &str,
    // Its half of the exchange, from a device that showed the code (ask.rs).
    asked: Option<&Asked>,
    saved: &[u8],
    expires: Instant,
) -> Result<BusyPaired> {
    let timeout = Duration::from_secs(if asked.is_some() { 30 } else { 3 });
    let deadline = (Instant::now() + timeout).min(expires);
    tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
    tcp.set_nodelay(true)?;
    ensure!(
        allowed(tcp.peer_addr()?.ip()) && allowed(tcp.local_addr()?.ip()),
        "private addresses only"
    );
    let mut vault: Vault = serde_json::from_slice(saved)?;
    let Keys { secret, tx, rx, .. } = if let Some(asked) = asked {
        answer(&mut tcp, code, asked)?
    } else {
        ensure!(code.len() == 8, "no code open");
        ensure!(request(&tcp)? == b'P', "not a pairing");
        receive(&mut tcp, &mut [0], deadline)?;
        exchange(&mut tcp, code.as_bytes(), &[], true, deadline)?
    };
    // A wrong code fails here, as WrongCode.
    let offer = rx.read(&mut tcp, deadline)?;
    ensure!(offer.revision == Hello::REVISION && !offer.asks, "incompatible viewer");
    let mut hello = Hello { revision: Hello::REVISION, busy: true, ..Default::default() };
    if !offer.caps.has(PairBusy) {
        tx.send(&mut tcp, &hello)?;
        anyhow::bail!(BUSY);
    }
    let pin = fingerprint(&offer.sdp)?;
    let id = rand::random::<u64>().max(1);
    vault.add(Contact {
        pin,
        secret,
        id,
        name: viewer_name(&offer.computer),
        rates: Rates::default(),
        by: 0,
        ..Default::default()
    })?;
    #[cfg(windows)]
    vault.remember_login(&offer, true);
    let stored = vault.bytes()?;
    ensure!(Instant::now() < expires, "pairing expired");
    hello.windows = cfg!(windows);
    hello.paired = true;
    hello.viewer_id = id;
    hello.sdp = format!("a=fingerprint:{}\r\n", own_pin(&vault.cert));
    Ok(BusyPaired { saved: stored, id, tcp, tx, hello })
}

#[cfg(not(target_family = "wasm"))]
#[path = "vouch.rs"]
pub mod vouch;

#[cfg(not(target_family = "wasm"))]
impl Pair {
    pub fn open(
        signal: impl Into<Signal>,
        host: bool,
        saved: &[u8],
        code: &str,
        stun: &str,
        hello: Hello,
        ui: (Ui, Option<Instant>),
    ) -> Result<(Self, Hello)> {
        let mut from = None;
        Self::opened(signal.into(), host, saved, code, stun, hello, ui, &mut from)
            .inspect_err(|e| turned_away(from, e))
    }
    /// `from`: on the host, the id that a device sent which says it is paired.
    #[allow(clippy::too_many_arguments)]
    fn opened(
        signal: Signal,
        host: bool,
        saved: &[u8],
        code: &str,
        stun: &str,
        mut hello: Hello,
        (ui, expiry): (Ui, Option<Instant>),
        from: &mut Option<u64>,
    ) -> Result<(Self, Hello)> {
        let Signal { stream: mut tcp, id: route, identity, asked, name, stops } = signal;
        let internet = route.is_some();
        hello.revision = Hello::REVISION;
        let timeout = Duration::from_secs(if host {
            3
        } else if saved.is_empty() {
            75
        } else {
            15
        });
        // Waiting for a sleeping device after typing its code keeps an idle host's accepting thread busy.
        let mut deadline = Instant::now() + if asked.is_some() { Duration::from_secs(30) } else { timeout };
        if let Some(t) = expiry {
            deadline = deadline.min(t);
        }
        tcp.set_write_timeout(Some(timeout))?;
        tcp.set_nodelay(true)?;
        ensure!(
            internet || (allowed(tcp.peer_addr()?.ip()) && allowed(tcp.local_addr()?.ip())),
            "private addresses only"
        );
        let mut vault = if saved.is_empty() {
            let id = match identity {
                Some(id) => id,
                None => laminar_net::identity()?,
            };
            Vault::new(id)
        } else {
            serde_json::from_slice(saved)?
        };
        // A bare SPAKE A is the original viewer. The clear selector is
        // routing only. Never try another password after a failed exchange.
        let previous = vault.current.id;
        let login = if host {
            None
        } else {
            let mine = vault.current.login.clone().unwrap_or_default();
            hello.login_key = Some(mine.public()?.into());
            Some(mine)
        };
        let mut legacy = false;
        let mut prefix = Vec::new();
        // This device shows a code, for someone to type on the host.
        let asking = !host && saved.is_empty() && code.len() == crate::ask::DIGITS;
        let pairing = if asked.is_some() {
            ensure!(host && expiry.is_some(), "not a pairing");
            true
        } else if host {
            match request(&tcp)? {
                b'P' => {
                    receive(&mut tcp, &mut [0], deadline)?;
                    true
                }
                b'V' | b'T' => {
                    let mut prefix = [0; 9];
                    receive(&mut tcp, &mut prefix, deadline)?;
                    let id = u64::from_be_bytes(prefix[1..].try_into()?);
                    *from = Some(id);
                    if vault.select(id).is_err() {
                        return Err(unknown(&mut tcp, deadline));
                    }
                    false
                }
                b'A' => {
                    legacy = true;
                    *from = (!saved.is_empty()).then_some(0);
                    if !saved.is_empty() && vault.select(0).is_err() {
                        return Err(unknown(&mut tcp, deadline));
                    }
                    saved.is_empty()
                }
                _ => anyhow::bail!("invalid pairing request"),
            }
        } else {
            if saved.is_empty() {
                prefix.push(b'P');
            } else if vault.current.id != 0 {
                prefix.push(if hello.takeover { b'T' } else { b'V' });
                prefix.extend(vault.current.id.to_be_bytes());
            }
            saved.is_empty()
        };
        // Resume belongs to one viewer. A switch invalidates the previous
        // canvas even when that viewer returns with a matching old session.
        if host && (pairing || previous != vault.current.id) {
            hello.session = rand::random();
            hello.inventory.clear();
        }
        let password = if asked.is_some() || asking {
            ensure!(crate::ask::valid(code), "enter four digits");
            // The host confirms words on a rendezvous, for its own code only.
            ensure!(route.is_none(), "this route needs the computer's own code");
            code.as_bytes()
        } else if pairing {
            ensure!(
                code.len() == 8 && code.bytes().all(|x| x.is_ascii_digit()),
                "enter eight digits"
            );
            if host {
                ensure!(expiry.is_some(), "no active code");
            }
            code.as_bytes()
        } else {
            ensure!(vault.current.secret.len() == 32, "invalid credential");
            &vault.current.secret
        };
        let Keys { secret, tx, rx, .. } = if let Some(asked) = &asked {
            answer(&mut tcp, code, asked)?
        } else if asking {
            let keys = ask_in(&mut tcp, code, &name, stops)?;
            deadline = Instant::now() + Duration::from_secs(20);
            keys
        } else {
            exchange(&mut tcp, password, &prefix, host, deadline)?
        };
        let (mut tx, mut rx) = (Some(tx), Some(rx));
        // Reject a bad offer before allocating media sockets or waiting on STUN.
        let offer = if host {
            let mut offer = rx.take().context("duplicate read")?.read(&mut tcp, deadline)?;
            ensure!(!offer.asks, "a question, not a connect");
            hello.negotiate(&mut offer)?;
            Some(offer)
        } else {
            None
        };
        let ip = tcp.local_addr()?.ip();
        let port = if hello.relay {
            ensure!(
                ip == std::net::Ipv4Addr::LOCALHOST
                    && tcp.peer_addr()?.ip() == ip
                    && stun.is_empty(),
                "relay tests require loopback without STUN"
            );
            let signal = if host { tcp.local_addr()? } else { tcp.peer_addr()? };
            let base = if signal.port() == 49861 { 49862 } else { 49762 };
            base + u16::from(!host)
        } else {
            0
        };
        let udp = UdpSocket::bind((ip, port))?;
        let server = if stun.is_empty() {
            internet.then_some(tcp.peer_addr()?)
        } else {
            stun.to_socket_addrs().ok().and_then(|mut a| a.find(SocketAddr::is_ipv4))
        };
        let mapped = server.filter(|_| ip.is_ipv4()).and_then(|a| discover(&udp, a));
        if internet
            && stun.is_empty()
            && let (Some(mut addr), Some(first)) = (server, mapped)
            && let Some(port) = addr.port().checked_add(1)
        {
            addr.set_port(port);
            hello.strict = discover(&udp, addr).is_some_and(|other| other != first);
        }
        udp.set_nonblocking(true)?;
        let page = offer.as_ref().is_some_and(|o| !o.sdp.contains("m=video"));
        let local = if hello.relay {
            (std::net::Ipv4Addr::LOCALHOST, port + 2).into()
        } else {
            udp.local_addr()?
        };
        let cert = DtlsCert { certificate: vault.cert.clone(), private_key: vault.key.clone() };
        let mut peer = if let Some(o) = offer.as_ref().filter(|_| page) {
            page_keys(hello.caps, o.caps, internet)?;
            Peer::browser(Instant::now(), local, mapped, cert)?
        } else {
            // The host is made with what both hellos agreed. The viewer, the
            // DTLS client, chooses when it accepts the host's sealed answer,
            // before its first DTLS packet (docs/post-quantum.md).
            let keys = match &offer {
                Some(o) => keys(hello.caps, o.caps, internet)?,
                None => DtlsKeys::Classical,
            };
            Peer::live(Instant::now(), local, mapped, cert, keys)?
        };
        let mut media = Media::new(peer.address(), udp);
        media.gather(&mut peer, internet);
        let remote = if let Some(offer) = offer {
            if !hello.keeps_tiles(&offer) {
                hello.inventory.clear();
            }
            // The selected drawable can change on every reconnect. Odd
            // surfaces use the padded half-size motion layer on both ends.
            if !offer.native_motion() {
                hello.caps.remove(NativeVideo)
            }
            hello.sdp = peer.answer(&offer.sdp)?;
            offer
        } else {
            hello.sdp = peer.offer()?;
            // The typed code is a SPAKE2 password: a wrong one fails the
            // exchange, and the fingerprints travel inside the hellos it
            // seals, so on a direct path the code alone proves both ends.
            // Words are shown only where the host confirms them: rendezvous.
            if pairing && route.is_some() {
                let fingerprint = hello
                    .sdp
                    .lines()
                    .find_map(|s| s.strip_prefix("a=fingerprint:"))
                    .context("local fingerprint")?;
                ui.compare(false, &words(&secret, fingerprint), None)?;
            }
            let sent = tx.take().context("duplicate seal")?.send(&mut tcp, &hello);
            if asking && sent.is_err() {
                return Err(Mistyped.into());
            }
            sent?;
            let response = rx
                .take()
                .context("duplicate read")?
                .read(&mut tcp, deadline);
            // A host that can't open the offer just closes.
            let response = if asking {
                response.map_err(|_| anyhow::Error::new(Mistyped))?
            } else {
                response.context("pair rejected")?
            };
            ensure!(!response.retry, RETRY);
            ensure!(!response.unsaved, ASK_UNSAVED);
            // A busy host stored this pairing: keep it, then dial again.
            if response.paired && pairing && route.is_none() {
                vault.current = Contact {
                    pin: fingerprint(&response.sdp)?,
                    secret: secret.clone(),
                    id: response.viewer_id,
                    ..Default::default()
                };
                if response.windows { vault.current.login = login; }
                return Err(anyhow::Error::new(PairedWhileBusy(serde_json::to_vec(&vault)?)));
            }
            ensure!(!response.busy, BUSY);
            peer.accept(&response.sdp, keys(hello.caps, response.caps, internet)?)?;
            response
        };
        // Only-this-screen is a request: a host that cannot turn its own
        // monitors dark still serves a separate display.
        if !host
            && hello.only_phone
            && !((remote.windows || remote.mac || remote.screens.is_some_and(|s| s & 4 != 0)) && remote.only_phone && remote.phone_session)
        {
            eprintln!("host keeps its own monitors on: separate display");
        }
        ensure!(remote.revision == hello.revision, VERSION);
        let pin = peer.pin(&remote.sdp)?;
        let routed = route.is_some();
        if !host && let Some(id) = route {
            ensure!(id_from_pin(&pin)? == id, "wrong rendezvous host");
        }
        if pairing {
            if host {
                if !legacy {
                    hello.viewer_id = rand::random::<u64>().max(1);
                }
                let comparison = words(&secret, &pin);
                vault.add(Contact {
                    pin,
                    secret,
                    id: hello.viewer_id,
                    name: viewer_name(&remote.computer),
                    rates: Rates::default(),
                    by: 0,
                    ..Default::default()
                })?;
                // On a direct path the typed code is the approval. Only a
                // rendezvous route asks the host to confirm the words.
                if routed {
                    ui.compare(true, &comparison, expiry)?;
                } else {
                    ensure!(expiry.is_some_and(|e| Instant::now() < e), "pairing expired");
                }
            } else {
                vault.current = Contact { pin, secret, id: remote.viewer_id, ..Default::default() };
            }
        } else {
            ensure!(pin == vault.current.pin, CHANGED);
            // A viewer paired before names were kept is listed by the name
            // it sends now, not as "Older device". A name it has stays.
            // Only while the list still fits: a longer one would refuse this viewer.
            if host && vault.current.name.is_empty() && !remote.computer.trim().is_empty() {
                vault.current.name = viewer_name(&remote.computer);
                if vault.bytes().is_err() {
                    vault.current.name.clear();
                }
            }
        }
        // Only the authenticated contact may change its own login credentials.
        let mut proof = None;
        let login_changed = if let Some(mut mine) = login {
            // A non-Windows offer is answered only at the graphical sign-in screen.
            let greeter = !remote.windows && (remote.mac || remote.login.is_some());
            if greeter || remote.windows && !remote.mac && (cfg!(any(windows, target_os = "android", target_os = "ios", target_os = "macos", target_os = "linux", target_os = "tvos"))) {
                if remote.windows {
                    let ip = (!internet).then(|| tcp.peer_addr().ok().map(|a| a.ip())).flatten();
                    proof = mine.windows(remote.login.as_ref(), ip);
                    mine.desk = remote.desk.as_ref().and_then(|v| v.as_bool()) == Some(true) && !cfg!(target_os = "tvos");
                    mine.prompts = remote.prompts.clone().and_then(|v| serde_json::from_value(v).ok());
                } else {
                    mine.pin(remote.login.as_ref());
                }
                let changed = vault.current.login.as_ref() != Some(&mine);
                vault.current.login = Some(mine);
                changed
            } else {
                false
            }
        } else if hello.windows || hello.login.is_some() {
            let changed = vault.remember_login(&remote, hello.windows);
            // Loopback tests supply their own reply and never consult an installed service.
            #[cfg(all(windows, not(test)))]
            if hello.windows {
                let status = crate::login::prompts(&vault.current, hello.login.is_some());
                hello.prompts = Some(serde_json::to_value(status)?);
            }
            changed
        } else {
            false
        };
        if !host && !remote.wake.is_empty() {
            vault.wake = crate::wake::accept(&remote.wake);
        }
        let saved = vault.bytes()?;
        let viewer = if host && pairing { hello.viewer_id } else { vault.viewer_id() };
        if host {
            tx.take().context("duplicate seal")?.send(&mut tcp, &hello)?;
        }

        Ok((
            Self {
                media,
                strict: hello.strict && remote.strict,
                peer,
                saved,
                pairing,
                login_changed,
                proof,
                local_session: hello.session,
                viewer,
            },
            remote,
        ))
    }
}

#[test]
fn removing_another_device_leaves_the_connected_one_first() -> Result<()> {
    let list = |vault: &Vault| vault.contacts().map(|c| c.id).collect::<Vec<_>>();
    let new = || {
        let mut vault = Vault { cert: vec![], key: vec![], current: Contact::default(), others: vec![], wake: vec![] };
        for id in 1..=4 {
            vault.add(Contact { id, pin: format!("{id}"), ..Default::default() }).unwrap();
        }
        vault
    };
    assert_eq!(list(&new()), [4, 1, 2, 3]);
    for (id, left) in [(1, [4, 2, 3]), (2, [4, 1, 3]), (3, [4, 1, 2]), (4, [3, 1, 2])] {
        let mut vault = new();
        vault.remove(&format!("{id:016x}"))?;
        assert_eq!(list(&vault), left);
        assert!(vault.list().starts_with(&format!("{:016x}", left[0])));
        assert!(vault.remove(&format!("{id:016x}")).is_err(), "removed twice");
    }
    Ok(())
}
#[test]
fn scope_and_mapping() {
    for ip in ["0.0.0.0", "100.128.0.1", "8.8.8.8", "::"] {
        assert!(!allowed(ip.parse().unwrap()))
    }
    for ip in ["127.0.0.1", "192.168.1.2", "100.100.1.2"] {
        assert!(allowed(ip.parse().unwrap()))
    }
    let mut b = vec![1, 1, 0, 12];
    b.resize(20, 0);
    b.extend([0, 32, 0, 8, 0, 1, 0x21, 0x13, 0x20, 0x10, 0xa7, 0x46]);
    assert_eq!(mapped(&b, &b).unwrap().to_string(), "1.2.3.4:1");
    assert_eq!(mapped(&b[..29], &b), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    // A Mac host says so; a host from before says nothing, which reads as
    // not a Mac, so its viewers keep every key as it is.
    #[test]
    fn a_mac_host_says_so() -> Result<()> {
        let mac = Hello { mac: true, ..Default::default() };
        assert!(serde_json::from_slice::<Hello>(&serde_json::to_vec(&mac)?)?.mac);
        let other = serde_json::to_value(Hello::default())?;
        assert!(other.get("mac").is_none());
        assert!(!serde_json::from_value::<Hello>(other)?.mac);
        Ok(())
    }
    use std::{net::TcpListener, thread};
    #[test]
    fn hello_length_rejected_before_body() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let mut sender = TcpStream::connect(listener.local_addr()?)?;
        let mut receiver = listener.accept()?.0;
        for n in [15, 65537, u32::MAX] {
            sender.write_all(&n.to_be_bytes())?;
            let error = derive(&[0; 32], true)?
                .rx
                .read(&mut receiver, Instant::now() + Duration::from_secs(1))
                .err()
                .unwrap();
            assert_eq!(error.to_string(), "invalid hello length");
        }
        let mut hello = Hello { inventory: vec![0xff; 32768], ..Default::default() };
        let len = serde_json::to_vec(&hello)?.len();
        hello.sdp = "x".repeat(MAX_RECORD - len - 16);
        derive(&[0; 32], false)?.tx.send(&mut sender, &hello)?;
        let received = derive(&[0; 32], true)?
            .rx
            .read(&mut receiver, Instant::now() + Duration::from_secs(1))?;
        assert_eq!(received.inventory, hello.inventory);
        hello.sdp.push('x');
        assert!(derive(&[0; 32], false)?.tx.send(&mut sender, &hello).is_err());
        Ok(())
    }

    #[test]
    fn login_fields_are_optional_in_both_directions() -> Result<()> {
        #[derive(Deserialize)]
        struct Before {
            revision: u8,
            #[serde(flatten)]
            caps: Caps,
        }
        let old = serde_json::to_value(Hello { revision: Hello::REVISION, ..Default::default() })?;
        assert!(old.get("login_key").is_none() && old.get("login").is_none());
        let hello: Hello = serde_json::from_value(old.clone())?;
        assert!(hello.login.is_none() && hello.login_key.is_none());
        assert!(hello.person_key.is_none() && hello.prompts.is_none());
        assert!(old.get("person_key").is_none() && old.get("prompts").is_none());
        let mut odd = old;
        odd["person_key"] = serde_json::json!({"P256":"bad"});
        odd["prompts"] = serde_json::json!("Off");
        odd["login"] = serde_json::json!({"key":true,"port":"bad"});
        odd["login_key"] = serde_json::json!([1,2]);
        let hello: Hello = serde_json::from_value(odd)?;
        assert!(hello.login.as_ref().and_then(crate::locked::LoginOffer::checked).is_none());
        assert!(hello.login_key.as_ref().unwrap().as_str().is_none());
        let before: Before = serde_json::from_slice(&serde_json::to_vec(&hello)?)?;
        assert_eq!(before.revision, Hello::REVISION);
        assert_eq!(before.caps, Caps::default());
        Ok(())
    }

    #[test]
    fn a_mac_key_change_stays_refused_until_a_new_pairing() -> Result<()> {
        use base64ct::{Base64, Encoding};
        use crate::locked::live_locked_mac;
        use laminar_locked::line::Key;
        use serde_json::{Value, json};
        let first = Base64::encode_string(&Key::new().public);
        let other = Base64::encode_string(&Key::new().public);
        let mac = |key: &str| Hello {
            mac: true, login: Some(json!({"key": key, "port":8795})), ..Default::default()
        };
        let get = |saved: &[u8], want| {
            let mut out = [0i8; 1024];
            let rc = unsafe { live_locked_mac(saved.as_ptr(), saved.len(), out.as_mut_ptr(), out.len()) };
            assert_eq!(rc, want);
            let text = unsafe { std::ffi::CStr::from_ptr(out.as_ptr()) }.to_str().unwrap();
            if want == 1 {
                serde_json::from_str::<Value>(text).unwrap()
            } else {
                assert!(text.is_empty());
                Value::Null
            }
        };
        let (a, b) = attempt(&[], &[], "12345678");
        let (a, b) = (a?, b?);
        get(&b, 0);
        assert!(serde_json::from_slice::<Value>(&a)?.get("login_key").is_none());
        let (a, b) = attempt_with(&a, &b, "", mac(&first));
        let (a, b) = (a?, b?);
        let kept = get(&b, 1);
        let key = Base64::decode_vec(kept["login_key"].as_str().unwrap()).unwrap();
        let host: Value = serde_json::from_slice(&a)?;
        assert_eq!(host["login_key"], Base64::encode_string(&key[..32]));
        assert_eq!(kept["pc"]["port"], 8795);
        #[derive(Deserialize)]
        struct Before { pin: String, secret: Vec<u8> }
        for bytes in [&a, &b] {
            let old: Before = serde_json::from_slice(bytes)?;
            assert!(!old.pin.is_empty() && old.secret.len() == 32);
        }
        let (a, b) = attempt_with(&a, &b, "", mac(&other));
        let (a, b) = (a?, b?);
        get(&b, -1);
        assert_eq!(serde_json::from_slice::<Value>(&b)?["login"]["mac"]["key"], first);
        let (a, b) = attempt_with(&a, &b, "", mac(&first));
        let (a, b) = (a?, b?);
        get(&b, -1);
        let (_, b) = attempt(&a, &b, "");
        get(&b?, -1);
        let (a, b) = attempt_with(&[], &[], "12345678", mac(&other));
        a?;
        let again = get(&b?, 1);
        assert_ne!(kept["login_key"], again["login_key"]);
        assert_ne!(kept["pc"]["key"], again["pc"]["key"]);
        Ok(())
    }

    fn attempt(host: &[u8], client: &[u8], code: &str) -> (Result<Vec<u8>>, Result<Vec<u8>>) {
        attempt_with(host, client, code, Hello::default())
    }
    fn attempt_with(host: &[u8], client: &[u8], code: &str, hello: Hello) -> (Result<Vec<u8>>, Result<Vec<u8>>) {
        let (a, b) = links(host, client, code, hello);
        (a.map(|l| l.saved), b.map(|l| l.saved))
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_pc_must_prove_its_first_offer_at_the_connected_address() -> Result<()> {
        use crate::locked::{Proof, mac_login, verified};
        use base64ct::{Base64, Encoding};
        use laminar_locked::line::{self, Key};
        let pc = Key::new();
        let hello = |key: &Key| Hello {
            windows: true,
            login: Some(serde_json::json!({"key": Base64::encode_string(&key.public), "port":8795})),
            ..Default::default()
        };
        let (a, b) = links(&[], &[], "12345678", hello(&pc));
        let (a, mut b) = (a?, b?);
        assert!(mac_login(&b.saved)?.is_none());
        let vault: Vault = serde_json::from_slice(&a.saved)?;
        let viewer = crate::locked::public(&vault.current.login_key).unwrap();
        let Some(Proof::Start(at, _)) = &mut b.proof else { panic!() };
        assert_eq!(*at, "127.0.0.1:8795".parse()?);
        let listener = TcpListener::bind("127.0.0.1:0")?;
        *at = listener.local_addr()?;
        let mut live = crate::Live::new(false);
        live.link = Some(b);
        assert!(verified(&mut live).is_none());
        let mut socket = listener.accept()?.0;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        let mut first = [0; line::SHAKE + 2];
        socket.read_exact(&mut first)?;
        let (_, answer, _, _) = line::answer(&first[2..], &pc, &[viewer]).unwrap();
        socket.write_all(&line::frame(&answer))?;
        assert_eq!(socket.read(&mut first)?, 0);
        let mut pinned = None;
        for _ in 0..200 {
            pinned = verified(&mut live);
            if pinned.is_some() { break; }
            thread::sleep(Duration::from_millis(5));
        }
        let saved = pinned.unwrap();
        assert!(mac_login(&saved)?.is_some());
        assert!(crate::locked::prompts(&saved)?.is_none());
        // An old pairing, a new service, then an older host again. Only
        // the current Hello can enable Desk, including on an unapproved device.
        let hinted = |status: &str| Hello { prompts: Some(status.into()), desk: Some(true.into()), ..hello(&pc) };
        assert!(!crate::locked::desk(&saved));
        let (_, denied) = attempt_with(&a.saved, &saved, "", hinted("Off"));
        let denied = denied?;
        assert!(crate::locked::desk(&denied) && crate::locked::prompts(&denied)?.unwrap().is_none());
        let (_, viewer) = attempt_with(&a.saved, &denied, "", hinted("Bare"));
        let saved = viewer?;
        let key = crate::locked::prompts(&saved)?.flatten().unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&key)?["desk"], true);
        assert!(!mac_login(&saved)?.unwrap().contains("desk"));
        for (status, available) in [("Off", false), ("Bare", true), ("Sign", true)] {
            let (_, viewer) = attempt_with(&a.saved, &saved, "", Hello { prompts: Some(status.into()), ..hello(&pc) });
            let viewer = viewer?;
            assert!(!crate::locked::desk(&viewer));
            let credential = crate::locked::prompts(&viewer)?.unwrap();
            assert_eq!(credential.is_some(), available);
            if let Some(key) = credential {
                let fields: serde_json::Value = serde_json::from_str(&key)?;
                assert_eq!(fields["sign"], status == "Sign");
                assert!(fields["prompt_key"].is_string());
                assert!(fields.get("desk").is_none());
            }
            assert!(mac_login(&viewer)?.is_some());
        }
        let (_, changed) = attempt_with(&a.saved, &saved, "", Hello { prompts: Some("Changed".into()), ..hello(&pc) });
        let changed = changed?;
        assert!(crate::locked::prompts(&changed).is_err());
        assert!(mac_login(&changed)?.is_some());
        let (_, off) = attempt_with(&a.saved, &saved, "", Hello { windows: true, ..Default::default() });
        let off = off?;
        assert!(mac_login(&off)?.is_none());
        let (_, changed) = attempt_with(&a.saved, &off, "", hello(&Key::new()));
        let changed = changed?;
        assert!(mac_login(&changed).is_err());
        let (_, back) = attempt_with(&a.saved, &changed, "", hello(&pc));
        assert!(mac_login(&back?).is_err());
        Ok(())
    }

    #[test]
    fn a_pc_keeps_login_keys_while_off_and_only_an_explicit_bare_means_no_chip() -> Result<()> {
        use laminar_locked::person::Offer;
        use base64ct::{Base64, Encoding};
        let (host, viewer) = attempt_with(&[], &[], "12345678", Hello { windows: true, ..Default::default() });
        let mut vault: Vault = serde_json::from_slice(&host?)?;
        let viewer = viewer?;
        assert!(crate::locked::mac_login(&viewer)?.is_none());
        assert!(crate::locked::prompts(&viewer)?.is_none());
        let key = vault.current.login_key.clone();
        assert!(crate::locked::public(&key).is_some());
        let mut offer = Hello { login_key: Some(key.into()), ..Default::default() };
        for (value, expected) in [
            (serde_json::json!("Bare"), Offer::Bare),
            (serde_json::json!({"P256":"bad"}), Offer::Pending),
            (serde_json::json!({"Rsa":"A".repeat(600)}), Offer::Pending),
            (serde_json::json!(null), Offer::Pending),
        ] {
            offer.person_key = Some(value);
            vault.remember_login(&offer, true);
            assert_eq!(vault.current.person, expected);
        }
        let person = Offer::Rsa(Base64::encode_string(include_bytes!("../../locked/tests/rsa.der")));
        offer.person_key = Some(serde_json::to_value(&person)?);
        assert!(vault.remember_login(&offer, true));
        assert_eq!(vault.current.person, person);
        for windows in [true, false] {
            let (host, client) = links_with_person(&[], &[], "12345678", Hello { windows, ..Default::default() },
                Some(serde_json::to_value(&person)?));
            let paired: Vault = serde_json::from_slice(&host?.saved)?;
            assert_eq!(paired.current.person, if windows { person.clone() } else { Offer::Pending });
            assert!(crate::locked::prompts(&client?.saved)?.is_none());
        }
        Ok(())
    }

    #[test]
    fn linux_login_is_pinned_without_a_mac_or_windows_flag() -> Result<()> {
        use base64ct::{Base64, Encoding};
        let offer = || Hello {
            login: Some(serde_json::json!({"key": Base64::encode_string(&laminar_locked::line::Key::new().public), "port":8795})),
            ..Default::default()
        };
        let (host,viewer) = attempt_with(&[],&[],"12345678",offer());
        let (host,viewer) = (host?,viewer?);
        assert!(crate::locked::greeter_only(&viewer));
        assert!(crate::locked::mac_login(&viewer)?.is_some());
        assert!(crate::locked::prompts(&viewer)?.is_none());
        let (host,viewer) = attempt_with(&host,&viewer,"",offer());
        host?;
        assert!(crate::locked::mac_login(&viewer?).is_err());
        Ok(())
    }

    #[test]
    fn exchanging_login_keys_only_saves_the_existing_pairing() -> Result<()> {
        use crate::{Live, live_new_pairing, live_paired_now};
        use base64ct::{Base64, Encoding};
        let (host, viewer) = attempt(&[], &[], "12345678");
        let key = Base64::encode_string(&laminar_locked::line::Key::new().public);
        let offer = serde_json::json!({"key": key, "port": 8795});
        let (a, b) = links(&host?, &viewer?, "", Hello { mac: true, login: Some(offer), ..Default::default() });
        for (host, link) in [(true, a?), (false, b?)] {
            assert!(link.login_changed && !link.pairing);
            let id = std::ffi::CString::new(format!("{:016x}", link.viewer))?;
            let mut live = Live::new(host);
            live.link = Some(link);
            let mut settings = crate::tests::settings(320, 240);
            live.store_open(&mut settings)?;
            assert_eq!(settings.credentials()?, live.link.as_ref().unwrap().saved);
            assert!(live_new_pairing(&live));
            assert!(!unsafe { live_paired_now(&live, id.as_ptr()) });
            assert!(live.gate.asks.desk.news().is_empty());
            // Onto a list with another key: the new one, and the saved one if it brought none.
            let mut new = serde_json::from_slice::<Vault>(settings.credentials()?)?;
            let (key, bytes) = (new.current.login_key.clone(), new.bytes()?);
            let mut other = serde_json::from_slice::<Vault>(&bytes)?;
            other.current.login_key = "other".into();
            let mut file = crate::tests::settings(320, 240);
            file.store(&other.bytes()?)?;
            for (brought, key) in [(true, key.as_str()), (false, "other")] {
                live.link.as_mut().unwrap().login_changed = brought;
                let mut opened = crate::tests::settings(320, 240);
                opened.store(&bytes)?;
                assert_eq!(unsafe { crate::live_settle_pairings(&live, &mut opened, &file) }, 1);
                assert_eq!(serde_json::from_slice::<Vault>(opened.credentials()?)?.current.login_key, key);
            }
        }
        Ok(())
    }

    /// What would go to laminar.log without the limit: (id, reason).
    pub(super) static SAID: std::sync::Mutex<Vec<(u64, &str)>> = std::sync::Mutex::new(vec![]);
    fn said(id: u64) -> Vec<&'static str> {
        let mut all = SAID.lock().unwrap();
        let (of, rest) = all.drain(..).partition(|l| l.0 == id);
        *all = rest;
        of.into_iter().map(|l: (u64, _)| l.1).collect()
    }
    /// A device that sends `hello` as it is, idle and during a session. The host's error when idle.
    fn paired_dial(host: &[u8], id: u64, secret: &[u8], hello: &[u8]) -> anyhow::Error {
        let once = |during: bool| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            thread::scope(|s| {
                s.spawn(move || {
                    let mut tcp = TcpStream::connect(addr).unwrap();
                    let first = [&b"V"[..], &id.to_be_bytes()].concat();
                    let Ok(keys) = exchange(&mut tcp, secret, &first, false, Instant::now() + Duration::from_secs(5)) else { return };
                    let sealed = keys.tx.0.seal(hello.to_vec());
                    let _ = tcp.write_all(&[&(sealed.len() as u32).to_be_bytes()[..], &sealed].concat());
                    let _ = tcp.read(&mut [0; 64]);
                });
                let tcp = listener.accept().unwrap().0;
                if during {
                    return Takeover::verify(tcp, host).map_or(Ok(()), |_| Err(anyhow!("let in"))).err();
                }
                Pair::open(tcp, true, host, "", "", Hello::default(), (Ui::default(), None)).err()
            })
        };
        assert!(once(true).is_none(), "let in during a session");
        once(false).expect("let in")
    }

    #[test]
    fn a_refused_device_gets_one_line_each_time_in_our_own_words() -> Result<()> {
        let (host, viewer) = attempt(&[], &[], "12345678");
        let (host, viewer) = (host?, viewer?);
        let mine: Vault = serde_json::from_slice(&viewer)?;
        let (id, secret) = (mine.viewer_id(), &mine.current.secret);
        assert!(attempt(&host, &viewer, "").0.is_ok());
        assert!(said(id).is_empty(), "it was let in");
        let word = |e: anyhow::Error| because(&e).0;
        // Not on the list any more. The device hears the same as before.
        let mut gone: Vault = serde_json::from_slice(&host)?;
        gone.remove(&format!("{id:016x}"))?;
        let gone = serde_json::to_vec(&gone)?;
        let (h, v) = attempt(&gone, &viewer, "");
        assert_eq!((word(h.unwrap_err()), v.unwrap_err().to_string().as_str()), ("unpaired", FORGOTTEN));
        assert_eq!(said(id), ["it isn't on the list"]);
        paired_dial(&gone, id, secret, b"");
        assert_eq!(said(id), ["it isn't on the list"; 2]);
        // Another key, by whoever sent this id.
        assert_eq!(word(paired_dial(&host, id, &[9; 32], b"{}")), "wrong-key");
        assert_eq!(said(id), ["the key didn't match"; 2]);
        // A line break and a made-up line in a field that is a number.
        let e = paired_dial(&host, id, secret, b"{\"revision\":\"\\n1 Session ended\"}");
        assert!(format!("{e:#}").contains("Session ended"), "the error does quote it: {e:#}");
        assert_eq!(said(id), ["its message couldn't be read"; 2]);
        // Another version.
        let own = |v: &Vault| DtlsCert { certificate: v.cert.clone(), private_key: v.key.clone() };
        let sdp = Peer::live(Instant::now(), "127.0.0.1:9".parse()?, None, own(&mine), DtlsKeys::Classical)?.offer()?;
        let hello = Hello { revision: Hello::REVISION + 1, width: 640, height: 480, sdp, ..Default::default() };
        assert_eq!(word(paired_dial(&host, id, secret, &serde_json::to_vec(&hello)?)), "version");
        assert_eq!(said(id), ["its version doesn't fit"; 2]);
        // The right key with another certificate: only a connect looks at it.
        let other = laminar_net::identity()?;
        let changed = Vault { cert: other.certificate, key: other.private_key, ..serde_json::from_slice(&viewer)? };
        assert_eq!(word(attempt(&host, &serde_json::to_vec(&changed)?, "").0.unwrap_err()), "wrong-key");
        assert_eq!(said(id), ["the key didn't match"]);
        Ok(())
    }

    #[test]
    fn a_flood_of_unknown_ids_gets_ten_lines_a_minute() {
        let (mut few, start) = (Few { last: vec![], left: 0 }, Instant::now());
        let at = |s| start + Duration::from_secs(s);
        assert_eq!((0..1000).filter_map(|id| few.line(id, "a", at(0))).count(), 10);
        assert_eq!(few.line(5000, "a", at(59)), None);
        assert_eq!(few.line(10, "a", at(60)).unwrap(), "Device 000000000000000a not let in: a (991 before this left out)");
        // One that tries again and again gets one line, and another device still gets its own.
        assert_eq!((0..50).filter_map(|_| few.line(10, "a", at(61))).count(), 0);
        assert_eq!(few.line(10, "b", at(61)).unwrap(), "Device 000000000000000a not let in: b (50 before this left out)");
        assert_eq!(few.line(11, "a", at(62)).unwrap(), "Device 000000000000000b not let in: a");
    }

    fn links(host: &[u8], client: &[u8], code: &str, hello: Hello) -> (Result<Pair>, Result<Pair>) {
        links_with_person(host, client, code, hello, None)
    }
    fn links_with_person(host: &[u8], client: &[u8], code: &str, hello: Hello, person_key: Option<serde_json::Value>) -> (Result<Pair>, Result<Pair>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::scope(|s| {
            let accept = s.spawn(move || {
                let tcp = listener.accept().unwrap().0;
                Pair::open(
                    tcp,
                    true,
                    host,
                    "12345678",
                    "",
                    hello,
                    (
                        Ui { automatic: true, ..Default::default() },
                        Some(Instant::now() + Duration::from_secs(120)),
                    ),
                )
                .map(|(l, _)| l)
            });
            let tcp = TcpStream::connect(addr).unwrap();
            let result = Pair::open(
                tcp,
                false,
                client,
                code,
                "",
                Hello { width: 640, height: 480, person_key, ..Default::default() },
                (Ui::default(), None),
            )
            .map(|(l, _)| l);
            (accept.join().unwrap(), result)
        })
    }
    #[test]
    fn rate_history_follows_the_authenticated_viewer_and_route() -> Result<()> {
        let (a, b) = attempt(&[], &[], "12345678");
        let (a, b) = (a?, b?);
        let mut vault: Vault = serde_json::from_slice(&a)?;
        let pin = vault.current.pin.clone();
        let rates = &mut vault.current.rates;
        assert!(rates.empty());
        rates.save("wifi", false, 5_000_000, 100, 3_000_000);
        rates.save("wifi", false, 60_000_000, 100, 900_000);
        rates.save("wifi", true, 5_000_000, 100, 100_000);
        let (host, _) = attempt(&serde_json::to_vec(&vault)?, &[], "12345678");
        let host: Vault = serde_json::from_slice(&host?)?;
        assert!(host.current.rates.empty());
        let (host, viewer) = attempt(&serde_json::to_vec(&host)?, &b, "");
        assert_eq!(viewer?, b);
        let mut host: Vault = serde_json::from_slice(&host?)?;
        assert_eq!(host.current.pin, pin);
        let rates = &mut host.current.rates;
        assert_eq!(rates.lookup("wifi", false, 6_000_000, 200), 3_000_000);
        assert_eq!(rates.lookup("wifi", false, 70_000_000, 200), 900_000);
        assert_eq!(rates.lookup("wifi", true, 5_000_000, 200), 100_000);
        assert_eq!(rates.lookup("ethernet", false, 6_000_000, 200), 0);
        assert_eq!(rates.lookup("wifi", false, 6_000_000, 300_000), 0);
        assert_eq!(rates.lookup("wifi", false, 0, 200), 0);
        host.remove(&format!("{:016x}", host.current.id))?;
        assert!(host.rates(&pin).is_none());
        Ok(())
    }

    /// A host from before 0.14 reads the longest list too: 8192 bytes, and
    /// 2048 for the names. It needs some room left for link speeds.
    #[test]
    fn a_full_list_fits_older_hosts() -> Result<()> {
        let (host, _) = attempt(&[], &[], "12345678");
        let mut vault: Vault = serde_json::from_slice(&host?)?;
        vault.remove(&format!("{:016x}", vault.current.id))?;
        for i in 0..MAX_VIEWERS as u64 {
            vault.add(Contact {
                pin: format!("sha-256 {}{i:02X}", "AB:".repeat(31)),
                secret: vec![255; 32],
                id: u64::MAX - i,
                name: "A".repeat(40),
                rates: Rates::default(),
                by: u64::MAX,
                ..Default::default()
            })?;
        }
        assert!(vault.add(Contact::default()).is_err());
        let bare = vault.bytes()?.len();
        assert!(bare <= MOST - 512, "{bare}");
        assert!(vault.list().len() < 2048);
        for i in 0..MAX_VIEWERS as u64 {
            for k in 0..4 {
                let rates = vault.rates(&format!("sha-256 {}{i:02X}", "AB:".repeat(31))).unwrap();
                rates.save(&format!("tailscale{k}"), false, 5_000_000, 1_798_000_000 + 4 * i + k, 123_456_789);
            }
        }
        assert!(serde_json::to_vec(&vault)?.len() > MOST);
        let kept: Vault = serde_json::from_slice(&vault.bytes()?)?;
        assert_eq!(kept.contacts().count(), MAX_VIEWERS);
        for device in std::iter::once(&mut vault.current).chain(&mut vault.others) {
            device.login_key = "A".repeat(44);
            device.name = "語".repeat(40);
        }
        let full: Vault = serde_json::from_slice(&vault.bytes()?)?;
        assert_eq!(full.contacts().count(), MAX_VIEWERS);
        assert!(full.contacts().all(|d| d.login_key.len() == 44 && !d.name.is_empty()));
        use laminar_locked::person::Offer;
        use base64ct::{Base64, Encoding};
        let chip = Offer::Rsa(Base64::encode_string(include_bytes!("../../locked/tests/rsa.der")));
        for device in std::iter::once(&mut vault.current).chain(&mut vault.others) {
            device.person = chip.clone();
        }
        let full: Vault = serde_json::from_slice(&vault.bytes()?)?;
        assert_eq!(full.contacts().count(), MAX_VIEWERS);
        assert!(full.contacts().all(|d| d.login_key.len() == 44 && !d.name.is_empty() && (d.person == chip || d.person.pending())));
        assert_eq!(full.current.person, chip);
        // The newest speed is still there, the oldest isn't.
        let times: Vec<_> = kept.contacts().flat_map(|c| &c.rates.0).map(|r| r.1).collect();
        assert!(times.contains(&(1_798_000_000 + 63)) && !times.contains(&1_798_000_000), "{times:?}");
        Ok(())
    }

    /// A page's half of the exchange, with str0m standing in for the browser.
    fn dial(host: &[u8], saved: &[u8], code: &str) -> (Result<Vec<u8>>, Result<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::scope(|s| {
            let accept = s.spawn(move || {
                let tcp = listener.accept().unwrap().0;
                let ui = Ui { automatic: true, ..Default::default() };
                let expiry = Some(Instant::now() + Duration::from_secs(120));
                Pair::open(tcp, true, host, "12345678", "", Hello::default(), (ui, expiry)).map(
                    |(l, _)| {
                        assert!(l.peer.is_browser());
                        l.saved
                    },
                )
            });
            let result = (|| {
                let mut tcp = TcpStream::connect(addr)?;
                let (mut dial, first) = Dial::start(saved, code, false)?;
                tcp.write_all(&first)?;
                let mut msg = [0; 33];
                tcp.read_exact(&mut msg)?;
                let mut page = Peer::new(Instant::now(), addr, None, laminar_net::identity()?)?;
                // Only audio lines, as a browser offers.
                let sdp = page.offer()?;
                let sound = &sdp[sdp.find("m=audio").unwrap()..sdp.find("m=application").unwrap()];
                let picture = sound
                    .replacen("a=mid:", "a=mid:x", 1)
                    .replacen(" 111\r\n", " 0 111\r\n", 1)
                    + "a=rtpmap:0 PCMU/8000\r\n";
                let sdp = [&sdp[..sdp.find("m=video").unwrap()], sound, &picture].concat();
                let mid = sound.split("a=mid:").nth(1).unwrap().split('\r').next().unwrap();
                let group = sdp.lines().find(|l| l.starts_with("a=group")).unwrap();
                let sdp = sdp.replace(group, &format!("a=group:BUNDLE {mid} x{mid}"));
                let hello = Hello {
                    revision: Hello::REVISION,
                    width: 640,
                    height: 480,
                    sdp,
                    ..Default::default()
                };
                let offer = dial.offer(&msg, &hello)?;
                assert!(dial.offer(&msg, &hello).is_err(), "an exchange key seals once");
                tcp.write_all(&offer)?;
                let mut len = [0; 4];
                tcp.read_exact(&mut len)?;
                let mut record = vec![0; u32::from_be_bytes(len) as usize];
                tcp.read_exact(&mut record)?;
                let Answer::Open(remote, vault) = dial.answer(record)? else {
                    anyhow::bail!("told to dial again")
                };
                ensure!(!remote.sdp.contains("m=video"), "video line for a page");
                Ok(vault)
            })();
            (accept.join().unwrap(), result)
        })
    }
    #[test]
    fn a_page_pairs_and_returns_like_a_native_viewer() -> Result<()> {
        let (a, b) = dial(&[], &[], "87654321");
        assert!(a.is_err() && b.is_err());
        let (a, b) = dial(&[], &[], "12345678");
        let (a, b) = (a?, b?);
        let host: Vault = serde_json::from_slice(&a)?;
        let mut page: Vault = serde_json::from_slice(&b)?;
        assert_eq!(host.current.secret, page.current.secret);
        assert!(page.current.id == host.current.id && page.cert.is_empty());
        // It returns under another host identity: refused by the page.
        page.current.pin.push('0');
        let (_, y) = dial(&a, &serde_json::to_vec(&page)?, "");
        assert!(y.is_err());
        for (reply, why) in [([b'!'; 33], BUSY), ([b'#'; 33], FULL), (UNKNOWN, FORGOTTEN)] {
            let (mut d, _) = Dial::start(&b, "", false)?;
            let e = d.offer(&reply, &Hello::default()).unwrap_err();
            assert_eq!(e.to_string(), why);
        }
        Ok(())
    }
    /// One dial by a page to a host that is busy, up to the host's answer.
    fn dial_busy(addr: SocketAddr, saved: &[u8], code: &str, person: bool) -> Result<Answer> {
        let mut tcp = TcpStream::connect(addr)?;
        let (mut dial, first) = Dial::start(saved, code, person)?;
        tcp.write_all(&first)?;
        let mut msg = [0; 33];
        tcp.read_exact(&mut msg)?;
        let mut hello = Hello { revision: Hello::REVISION, takeover: person, ..Default::default() };
        hello.caps.insert(PairBusy);
        hello.sdp = format!("a=fingerprint:{}\r\n", own_pin(b"page"));
        tcp.write_all(&dial.offer(&msg, &hello)?)?;
        let mut len = [0; 4];
        tcp.read_exact(&mut len)?;
        let mut record = vec![0; u32::from_be_bytes(len) as usize];
        tcp.read_exact(&mut record)?;
        dial.answer(record)
    }
    /// A person's click on a busy host ends its session, and the host then
    /// asks for another dial. A page that comes back by itself never does.
    #[test]
    fn a_page_takes_over_only_for_a_person() -> Result<()> {
        let (host, page) = attempt(&[], &[], "12345678");
        let (host, page) = (host?, page?);
        for person in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let addr = listener.local_addr()?;
            let host = host.clone();
            let accept = thread::spawn(move || {
                let taken = Takeover::verify(listener.accept().unwrap().0, &host).unwrap();
                assert_eq!(taken.requested, person);
                if taken.requested {
                    taken.release().unwrap();
                }
            });
            match dial_busy(addr, &page, "", person) {
                Ok(Answer::Again(saved)) => assert!(person && saved == page),
                Ok(_) => panic!("opened a busy host"),
                Err(e) => assert!(!person && e.to_string() == BUSY),
            }
            accept.join().unwrap();
        }
        Ok(())
    }
    /// A busy host keeps a new page's pairing, and the page's next dial with
    /// it takes over.
    #[test]
    fn a_page_pairs_with_a_busy_host() -> Result<()> {
        let (host, _) = attempt(&[], &[], "12345678");
        let host = host?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let accept = thread::spawn(move || {
            let expires = Instant::now() + Duration::from_secs(120);
            let tcp = listener.accept().unwrap().0;
            let paired = pair_busy(tcp, "24681357", None, &host, expires).unwrap();
            let saved = paired.saved.clone();
            paired.answer(true).unwrap();
            Takeover::verify(listener.accept().unwrap().0, &saved).unwrap().release().unwrap();
            saved
        });
        let Answer::Again(page) = dial_busy(addr, &[], "24681357", true)? else {
            panic!("opened a busy host")
        };
        assert!(matches!(dial_busy(addr, &page, "", true)?, Answer::Again(p) if p == page));
        let host: Vault = serde_json::from_slice(&accept.join().unwrap())?;
        let page: Vault = serde_json::from_slice(&page)?;
        assert!(host.has(page.viewer_id()) && page.current.pin == own_pin(&host.cert));
        Ok(())
    }

    #[test]
    fn a_wrong_code_reaches_the_host_as_a_wrong_code() {
        // Only this counts against the daily cap (gate.rs).
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = thread::scope(|s| {
            let accept = s.spawn(move || {
                let tcp = listener.accept().unwrap().0;
                let ui = Ui { prompt: None, automatic: true };
                let at = Some(Instant::now() + Duration::from_secs(120));
                Pair::open(tcp, true, &[], "12345678", "", Hello::default(), (ui, at)).map(|_| ())
            });
            let tcp = TcpStream::connect(addr).unwrap();
            let hello = Hello { width: 640, height: 480, ..Default::default() };
            let _ = Pair::open(tcp, false, &[], "87654321", "", hello, (Ui::default(), None));
            accept.join().unwrap()
        });
        assert!(host.unwrap_err().downcast_ref::<WrongCode>().is_some());
    }

    #[test]
    fn a_typed_code_on_a_direct_path_shows_no_words() {
        static SHOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        extern "C" fn prompt(event: i32, _: *const std::ffi::c_char, _: u32) -> i32 {
            if event == 2 {
                SHOWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            1
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let viewer = Ui { prompt: Some(prompt), automatic: false };
        let (host, client) = thread::scope(|s| {
            let accept = s.spawn(move || {
                let tcp = listener.accept().unwrap().0;
                let ui = Ui { prompt: Some(prompt), automatic: true };
                Pair::open(
                    tcp,
                    true,
                    &[],
                    "12345678",
                    "",
                    Hello::default(),
                    (ui, Some(Instant::now() + Duration::from_secs(120))),
                )
                .map(|_| ())
            });
            let tcp = TcpStream::connect(addr).unwrap();
            let client = Pair::open(
                tcp,
                false,
                &[],
                "12345678",
                "",
                Hello { width: 640, height: 480, ..Default::default() },
                (viewer, None),
            )
            .map(|_| ());
            (accept.join().unwrap(), client)
        });
        host.unwrap();
        client.unwrap();
        assert_eq!(
            SHOWN.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "words shown on a direct path"
        );
    }

    /// Rendezvous pairing still shows the same six words on both ends and
    /// needs the host's yes: a host that declines fails the pairing.
    #[test]
    fn a_routed_pairing_shows_words_and_needs_the_hosts_yes() {
        use std::sync::Mutex;
        static SEEN: Mutex<Vec<(bool, String)>> = Mutex::new(Vec::new());
        static APPROVE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1);
        fn record(host: bool, event: i32, text: *const std::ffi::c_char) {
            if event == 2 {
                let words =
                    unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy().into_owned();
                SEEN.lock().unwrap().push((host, words));
            }
        }
        extern "C" fn on_host(event: i32, text: *const std::ffi::c_char, _: u32) -> i32 {
            record(true, event, text);
            if event == 2 { APPROVE.load(std::sync::atomic::Ordering::SeqCst) } else { 1 }
        }
        extern "C" fn on_viewer(event: i32, text: *const std::ffi::c_char, _: u32) -> i32 {
            record(false, event, text);
            1
        }
        let run = || -> (Result<()>, Result<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let mut identity = None;
            let id = route_id(true, &[], &mut identity, "").unwrap();
            thread::scope(|s| {
                let host_id = id.clone();
                let accept = s.spawn(move || {
                    let stream = listener.accept().unwrap().0;
                    let ui = Ui { prompt: Some(on_host), automatic: false };
                    Pair::open(
                        Signal { stream, id: Some(host_id), identity, asked: None, name: String::new(), stops: 0 },
                        true,
                        &[],
                        "12345678",
                        "",
                        Hello { caps: post_quantum(), ..Default::default() },
                        (ui, Some(Instant::now() + Duration::from_secs(120))),
                    )
                    .map(|_| ())
                });
                let stream = TcpStream::connect(addr).unwrap();
                let ui = Ui { prompt: Some(on_viewer), automatic: false };
                let client = Pair::open(
                    Signal { stream, id: Some(id), identity: None, asked: None, name: String::new(), stops: 0 },
                    false,
                    &[],
                    "12345678",
                    "",
                    Hello { width: 640, height: 480, caps: post_quantum(), ..Default::default() },
                    (ui, None),
                )
                .map(|_| ());
                (accept.join().unwrap(), client)
            })
        };
        let (host, client) = run();
        host.unwrap();
        client.unwrap();
        let seen = std::mem::take(&mut *SEEN.lock().unwrap());
        let viewer: Vec<_> = seen.iter().filter(|(h, _)| !h).collect();
        let host: Vec<_> = seen.iter().filter(|(h, _)| *h).collect();
        assert_eq!((viewer.len(), host.len()), (1, 1), "{seen:?}");
        assert_eq!(viewer[0].1, host[0].1);
        assert_eq!(viewer[0].1.split(' ').count(), 6);
        APPROVE.store(0, std::sync::atomic::Ordering::SeqCst);
        let (host, _) = run();
        assert!(host.is_err(), "a declined comparison must fail the pairing");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn listeners_pairing_from_the_same_empty_list_keep_both_viewers() -> Result<()> {
        let mut settings = crate::tests::settings(320, 240);
        assert_eq!(crate::ffi::live_host_identity(&mut settings), 1);
        let initial = settings.credentials()?;
        let (a, first) = attempt(initial, &[], "12345678");
        let (b, second) = attempt(initial, &[], "12345678");
        let (a, b, first, second) = (a?, b?, first?, second?);
        let id = serde_json::from_slice::<Vault>(&b)?.viewer_id();
        let both = Vault::settled(&a, &b, &[id], false)?;
        assert_eq!(serde_json::from_slice::<Vault>(&both)?.cert, serde_json::from_slice::<Vault>(initial)?.cert);
        for viewer in [first, second] {
            let (host, connected) = attempt(&both, &viewer, "");
            host?;
            assert_eq!(connected?, viewer);
        }
        Ok(())
    }

    #[test]
    fn authenticated_then_pinned() -> Result<()> {
        let (a, b) = attempt(&[], &[], "87654321");
        assert!(a.is_err() && b.is_err());
        let (a, b) = attempt(&[], &[], "12345678");
        let (a, b) = (a?, b?);
        let (x, y) = attempt(&a, &b, "");
        assert_eq!(x?, a);
        assert_eq!(y?, b);
        let mut host: Vault = serde_json::from_slice(&a)?;
        host.current.pin.push('0');
        let (x, y) = attempt(&serde_json::to_vec(&host)?, &b, "");
        assert!(x.is_err() && y.is_err());
        let mut client: Vault = serde_json::from_slice(&b)?;
        client.current.pin.push('0');
        let (_, y) = attempt(&a, &serde_json::to_vec(&client)?, "");
        assert!(y.is_err());
        Ok(())
    }
}

/// Whether a session can carry a picture of this size.
pub(crate) fn fits(w: u32, h: u32) -> bool {
    Hello { width: w, height: h, ..Default::default() }.valid_size()
}
impl Hello {
    pub(super) const REVISION: u8 = 6;

    fn negotiate(&mut self, offer: &mut Self) -> Result<()> {
        if self.caps.has(GameMode) && offer.caps.has(GameMode) && matches!(offer.game_hz, 60 | 120)
        {
            self.game_hz = offer.game_hz;
        } else {
            offer.game_hz = 0;
        }
        self.choose_screen(offer)
    }
    /// Whether a resumed session's tile list still fits: same session and a
    /// different size than before. The offer is in points when both sides
    /// scale, so it's compared in pixels.
    fn keeps_tiles(&self, offer: &Self) -> bool {
        let both = self.caps.has(ScaledDesktop) && offer.caps.has(ScaledDesktop);
        let (width, height, _) = offer.scaled(both);
        self.session == offer.session && (self.width, self.height) != (width, height)
    }
    fn choose_screen(&mut self, offer: &mut Self) -> Result<()> {
        // An unsupported request may fall back to a separate display or a
        // mirror. Never turn off monitors unless both sides asked for it.
        if let Some(screens) = self.screens {
            offer.only_phone &= screens & 4 != 0;
            offer.pc_screen |= !offer.only_phone && screens & 3 == 2;
        }
        if let Some(size) = self.primary_size {
            self.mirror = offer.pc_screen.then_some(size);
            self.phone_session = !offer.pc_screen;
        }
        // The host has the last word on which monitor: the one asked for may be gone.
        self.monitor.clear();
        let asked = std::mem::take(&mut offer.monitor);
        if let Some([w, h]) = self.mirror {
            // For a main one too large for a session, the first that isn't.
            let mut all = self.monitors.iter().filter(|m| fits(m.width, m.height));
            let first = if fits(w, h) { None } else { all.clone().next() };
            if let Some(m) = all.find(|m| m.id == asked).or(first) {
                self.mirror = Some([m.width, m.height]);
                self.monitor.clone_from(&m.id);
                offer.monitor.clone_from(&m.id);
            }
        }
        self.only_phone = self.phone_session && offer.only_phone;
        offer.only_phone = self.only_phone;
        offer.phone_session = self.phone_session;
        offer.select_display(self.mirror)
    }
    pub fn select_display(&mut self, mirror: Option<[u32; 2]>) -> Result<()> {
        if let Some([w, h]) = mirror {
            self.width = w;
            self.height = h;
            self.scale = 1;
            // The host's own screen is drawn as it is, never scaled.
            self.prefer_scale = 0;
        }
        ensure!(self.valid_size(), "invalid dimensions");
        Ok(())
    }
    /// The desktop both sides settle on, from the viewer's offer: points
    /// times its preferred scale when both have ScaledDesktop and it fits,
    /// else the offer as it is. Each side works it out alone, the same way.
    pub fn scaled(&self, both: bool) -> (u32, u32, u32) {
        let s = self.prefer_scale;
        let big = Self {
            width: self.width.saturating_mul(s),
            height: self.height.saturating_mul(s),
            scale: s,
            ..Default::default()
        };
        // An offer that is dense already is in pixels: doubling it again would
        // make a 4x desktop.
        if both && s > 1 && self.scale <= 1 && big.valid_size() {
            (big.width, big.height, s)
        } else {
            (self.width, self.height, self.scale.max(1))
        }
    }
    pub fn native_motion(&self) -> bool {
        self.caps.has(NativeVideo) && (self.width | self.height) & 1 == 0
    }
    fn valid_size(&self) -> bool {
        self.width.min(self.height) >= 120
            && self.width.max(self.height) <= 3840
            && self.width * self.height <= 3840 * 2160
            && self.scale <= 3
    }
}
#[test]
fn motion_uses_the_selected_drawable() -> Result<()> {
    for (width, height, native) in [
        (1398, 2034, true),
        (2853, 2007, false),
        (1367, 2007, false),
        (2007, 1367, false),
        (2007, 2853, false),
        (1201, 800, false),
    ] {
        let mut offer = Hello { width, height, scale: 3, ..Default::default() };
        offer.caps.insert(NativeVideo);
        offer.select_display(None)?;
        assert_eq!(offer.native_motion(), native);
        assert_eq!((offer.width, offer.height, offer.scale), (width, height, 3));
        offer.select_display(Some([1920, 1080]))?;
        assert!(offer.native_motion());
        offer.caps.remove(NativeVideo);
        assert!(!offer.native_motion());
    }
    Ok(())
}

#[test]
fn phone_sizes_in_both_orientations() {
    let mut h = Hello { width: 1179, height: 2556, scale: 3, ..Default::default() };
    assert!(h.valid_size());
    std::mem::swap(&mut h.width, &mut h.height);
    assert!(h.valid_size());
    h.height = 3840;
    assert!(!h.valid_size());
    h.width = u32::MAX;
    assert!(!h.valid_size());
}

#[test]
fn only_host_selects_mirror_geometry() -> Result<()> {
    let mut offer = Hello {
        width: 2007,
        height: 2853,
        scale: 3,
        mirror: Some([320, 240]),
        ..Default::default()
    };
    offer.select_display(None)?;
    assert_eq!((offer.width, offer.height, offer.scale), (2007, 2853, 3));
    offer.select_display(Some([1920, 1080]))?;
    assert_eq!((offer.width, offer.height, offer.scale), (1920, 1080, 1));
    assert!(offer.select_display(Some([u32::MAX, 1080])).is_err());
    Ok(())
}

#[test]
fn old_hello_never_enables_region_or_av1_payloads() {
    let mut message = serde_json::to_value(Hello::default()).unwrap();
    let record = message.as_object_mut().unwrap();
    record.remove("receipts");
    record.remove("gamepad");
    record.remove("game_hz");
    record.remove("regions");
    record.remove("av1");
    record.remove("native_video");
    let peer: Hello = serde_json::from_value(message).unwrap();
    assert_eq!(peer.caps, Caps::default());
    assert_eq!(peer.game_hz, 0);
}

#[test]
fn a_host_that_shares_its_own_screen_does_so_whatever_is_asked() -> Result<()> {
    for asked in 0..3 {
        let mut host = Hello { mirror: Some([1920, 1080]), ..Default::default() };
        let mut offer = Hello {
            width: 3440,
            height: 1440,
            pc_screen: asked == 1,
            only_phone: asked == 2,
            ..Default::default()
        };
        host.choose_screen(&mut offer)?;
        assert!(!offer.phone_session && !offer.only_phone && !host.only_phone);
        assert_eq!([offer.width, offer.height], [1920, 1080]);
    }
    Ok(())
}

#[test]
fn windows_screen_choice() -> Result<()> {
    let mut host = Hello { primary_size: Some([2560, 1440]), ..Default::default() };
    for (pc_screen, only_phone) in [(false, false), (false, true), (true, true), (false, false)] {
        let mut offer = Hello {
            width: 1398,
            height: 2034,
            pc_screen,
            only_phone,
            mirror: Some([300, 300]),
            ..Default::default()
        };
        host.choose_screen(&mut offer)?;
        assert_eq!(offer.phone_session, !pc_screen);
        assert_eq!(offer.only_phone, !pc_screen && only_phone);
        assert_eq!(host.only_phone, offer.only_phone);
        assert_eq!(host.phone_session, !pc_screen);
        assert_eq!(host.mirror, pc_screen.then_some([2560, 1440]));
        assert_eq!(
            [offer.width, offer.height],
            if pc_screen { [2560, 1440] } else { [1398, 2034] }
        );
    }
    Ok(())
}

#[test]
fn no_display_beside_the_monitors_leaves_them_on() -> Result<()> {
    for (screens, only_phone, own) in [(6, false, true), (6, true, false), (7, false, false), (3, true, false), (2, true, true), (1, false, false)] {
        let mut host = Hello { primary_size: Some([2560, 1440]), screens: Some(screens), ..Default::default() };
        let mut offer = Hello { width: 1400, height: 900, only_phone, ..Default::default() };
        host.choose_screen(&mut offer)?;
        assert_eq!(offer.phone_session, !own, "{screens} {only_phone}");
        assert_eq!(host.only_phone, only_phone && screens & 4 != 0);
        assert_eq!([offer.width, offer.height], if own { [2560, 1440] } else { [1400, 900] });
    }
    Ok(())
}

#[test]
fn a_viewer_picks_one_of_the_hosts_monitors() -> Result<()> {
    let m = |id: &str, width, height| Monitor { id: id.into(), width, height, ..Default::default() };
    // A host that can also make a separate display, and one that only shares its own.
    for own in [None, Some([3440, 1440])] {
        for (pc_screen, asked, size, got) in [
            (true, "b", [1920, 1080], "b"),
            (true, "", [3440, 1440], ""),
            (true, "unplugged", [3440, 1440], ""),
            (false, "b", if own.is_some() { [1920, 1080] } else { [1398, 2034] }, if own.is_some() { "b" } else { "" }),
        ] {
            let mut host = Hello {
                primary_size: own.is_none().then_some([3440, 1440]),
                mirror: own,
                monitors: vec![m("a", 3440, 1440), m("b", 1920, 1080)],
                ..Default::default()
            };
            let mut offer =
                Hello { width: 1398, height: 2034, pc_screen, monitor: asked.into(), ..Default::default() };
            host.choose_screen(&mut offer)?;
            assert_eq!(([offer.width, offer.height], &*offer.monitor, &*host.monitor), (size, got, got), "{asked}");
        }
    }
    // The main one is too large for a session: the first that isn't.
    for (asked, got) in [("", "b"), ("a", "b"), ("c", "c")] {
        let mut host = Hello {
            primary_size: Some([5120, 1440]),
            monitors: vec![m("a", 5120, 1440), m("b", 1920, 1080), m("c", 1280, 720)],
            ..Default::default()
        };
        let mut offer = Hello { width: 1398, height: 2034, pc_screen: true, monitor: asked.into(), ..Default::default() };
        host.choose_screen(&mut offer)?;
        assert_eq!((&*offer.monitor, &*host.monitor), (got, got), "{asked}");
    }
    // A host or viewer from before reads as no monitors and no choice.
    let old = serde_json::to_value(Hello::default())?;
    assert!(old.get("monitors").is_none() && old.get("monitor").is_none());
    Ok(())
}

#[cfg(test)]
#[path = "../../../tests/conform/session.rs"]
mod conform;

#[test]
fn a_preferred_scale_needs_both_sides() -> Result<()> {
    // The Duo opened sideways offers 1152 x 768 points and would like 2x.
    let offer = Hello { width: 1152, height: 768, scale: 1, prefer_scale: 2, ..Default::default() };
    assert_eq!(offer.scaled(true), (2304, 1536, 2));
    // A host or viewer without ScaledDesktop: the points at 1x, as today.
    assert_eq!(offer.scaled(false), (1152, 768, 1));
    // Twice too big for the offer's limits: the points at 1x.
    let big = Hello { width: 2560, height: 1440, prefer_scale: 2, ..Default::default() };
    assert_eq!(big.scaled(true), (2560, 1440, 1));
    // A size already in a dense screen's pixels isn't doubled again.
    let dense = Hello { width: 1512, height: 982, scale: 2, prefer_scale: 2, ..Default::default() };
    assert_eq!(dense.scaled(true), (1512, 982, 2));
    // An old viewer's offer has no field and reads as no preference.
    let mut json = serde_json::to_value(Hello { width: 1152, height: 768, ..Default::default() })?;
    assert!(json.get("prefer_scale").is_none());
    let old: Hello = serde_json::from_value(json.clone())?;
    assert_eq!(old.scaled(true), (1152, 768, 1));
    // An old host reads a new offer: the field is one it doesn't know.
    json["prefer_scale"] = 2.into();
    let new: Hello = serde_json::from_value(json)?;
    assert_eq!(new.prefer_scale, 2);
    Ok(())
}

#[test]
fn a_mirrored_screen_is_never_scaled() -> Result<()> {
    // The viewer picks the host's own 1920 x 1080 screen while preferring 2x.
    let mut host = Hello { primary_size: Some([1920, 1080]), ..Default::default() };
    let mut offer =
        Hello { width: 1152, height: 768, prefer_scale: 2, pc_screen: true, ..Default::default() };
    host.choose_screen(&mut offer)?;
    // Both sides see the same 1920 x 1080 at 1x.
    assert_eq!(offer.scaled(true), (1920, 1080, 1));
    let mut viewer = Hello { width: 1152, height: 768, prefer_scale: 2, ..Default::default() };
    let (w, h, s) = viewer.scaled(true);
    viewer = Hello { width: w, height: h, scale: s, ..Default::default() };
    viewer.select_display(host.mirror)?;
    assert_eq!((viewer.width, viewer.height, viewer.scale), (1920, 1080, 1));
    Ok(())
}

#[test]
fn a_resumed_session_compares_sizes_in_pixels() {
    let mut caps = Caps::default();
    caps.insert(ScaledDesktop);
    // Last time 1152 x 768 at 1x; now the same 1152 x 768 points at 2x.
    let old = Hello { session: 7, width: 1152, height: 768, caps, ..Default::default() };
    let offer =
        Hello { session: 7, width: 1152, height: 768, prefer_scale: 2, caps, ..Default::default() };
    assert_eq!(offer.scaled(true), (2304, 1536, 2));
    assert!(old.keeps_tiles(&offer), "a 2x desktop is a new size; the tiles go with it");
    // The same pixels as before: nothing to say.
    let same = Hello { session: 7, width: 1152, height: 768, caps, ..Default::default() };
    assert!(!old.keeps_tiles(&same));
}

/// Hello capabilities of a device that speaks the post-quantum keys, as
/// every native one does: a routed pairing needs them on both ends.
#[cfg(test)]
fn post_quantum() -> Caps {
    let mut caps = Caps::default();
    caps.insert(PostQuantum);
    caps
}
#[cfg(not(target_family = "wasm"))]
#[test]
fn post_quantum_whenever_both_can_and_never_away_without() {
    let mut new = Caps::default();
    new.insert(PostQuantum);
    let old = Caps::default();
    for internet in [false, true] {
        assert_eq!(keys(new, new, internet).unwrap(), DtlsKeys::Hybrid);
    }
    // A device from before: at home or over Tailscale it still connects,
    // through the rendezvous never.
    assert_eq!(keys(new, old, false).unwrap(), DtlsKeys::Classical);
    assert_eq!(keys(old, new, false).unwrap(), DtlsKeys::Classical);
    assert!(keys(new, old, true).is_err());
    assert!(keys(old, new, true).is_err());
    // A web page: at home or over Tailscale, never through the rendezvous.
    let page = Caps::default();
    assert!(page_keys(new, page, false).is_ok());
    assert!(page_keys(new, page, true).is_err());
}
