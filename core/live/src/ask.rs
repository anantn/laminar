//! A new device asks to pair, showing a code of its own (docs/pairing.md).
//!
//! It dials with `R`, its half of the exchange made from that code, and its
//! name. The host answers one byte and shows a card. Only when a person types
//! four digits there does the host run its half, once, against the one device
//! they were typed for: nobody can guess at a host by dialing it, and a wrong
//! code never meets the same device twice, since it makes a new one.
//!
//! The waiting devices belong to the gate, so they outlast the host's going
//! from waiting to a session and back. [Desk] is what the host's own screens
//! (menu, the Laminar app, `--pair CODE`) see and use, from any thread.
use crate::{
    gate::{Gate, News, Opener},
    pair::Asked,
};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    net::{IpAddr, TcpStream},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// The code the new device shows.
pub use laminar_code::{DIGITS, code, valid};
/// How long a device waits for its code to be typed.
pub const LIFE: Duration = Duration::from_secs(180);
/// Devices waiting at once, and how many of them from the local network, so
/// that it can't crowd out Tailscale.
const WAITING: usize = 4;
const LOCAL: usize = 3;
/// Cards from one kind of network that nobody answered before the next has to
/// wait [QUIET], so a stranger can't keep making them appear.
const IGNORED: u32 = 5;
const QUIET: Duration = Duration::from_secs(600);
/// `R`, the exchange's 33 bytes, and the name's length.
pub const HEAD: usize = 35;
pub const NAME: usize = 120;

/// The host's one byte: the card is up, pairing is off or paused, list full.
pub const SHOWN: u8 = b'+';
pub const OFF: u8 = b'-';
pub const FULL: u8 = b'#';

/// A waiting device as the host's screens show it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Request {
    pub id: u32,
    /// What kind of device it says it is ("An iPhone"), never its own words.
    pub name: String,
    pub address: String,
    /// `tailscale` or `network`.
    pub via: String,
    pub seconds: u32,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub browser: bool,
    /// The code typed for this address just before was wrong: this is its
    /// new one.
    pub again: bool,
}

pub struct Ask {
    pub id: u32,
    pub stream: TcpStream,
    pub asked: Asked,
    /// What the card calls it.
    name: String,
    pub from: IpAddr,
    pub kind: Opener,
    pub until: Instant,
    again: bool,
}
impl Ask {
    /// Tells the device that the person said no.
    pub fn decline(mut self) {
        let _ = self.stream.set_nonblocking(false);
        let _ = self.stream.set_write_timeout(Some(Duration::from_secs(1)));
        let _ = self.stream.write_all(&[OFF; 33]);
        let _ = self.stream.shutdown(std::net::Shutdown::Write);
    }
}

#[derive(Default)]
struct Open {
    list: Vec<(Request, Instant)>,
    typed: Option<(u32, String, bool)>,
    /// The request, authenticated viewer and deadline while Windows asks.
    allowing: Option<(u32, u64, Instant)>,
    declined: Vec<u32>,
    /// The last code tried here: whose, and whether it was right.
    tried: Option<(u32, bool)>,
    /// The code itself matched, also when the pairing couldn't be saved.
    matched: bool,
    /// It was right, but the host couldn't save the pairing. The screens say so
    /// until then, or until a device asks again.
    unsaved: Option<Instant>,
    /// No code is taken before this: the wait after wrong ones.
    wait: Option<Instant>,
    /// Devices let in by a paired one, until someone here says they saw it.
    news: Vec<News>,
    seen: bool,
    /// Counts changes, for whoever shows the list.
    version: u64,
}
/// The waiting devices and what was typed for them, from any thread.
#[derive(Default, Clone)]
pub struct Desk(Arc<Mutex<Open>>);
impl Desk {
    fn open(&self) -> std::sync::MutexGuard<'_, Open> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn list(&self) -> Vec<Request> {
        let now = Instant::now();
        let left = |until: Instant| until.saturating_duration_since(now).as_secs_f32().ceil() as u32;
        self.open().list.iter().map(|(r, until)| Request { seconds: left(*until), ..r.clone() }).collect()
    }
    /// Seconds until a code is taken again, after wrong ones.
    pub fn wait(&self) -> u32 {
        let wait = self.open().wait;
        wait.map_or(0, |t| t.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u32)
    }
    pub fn version(&self) -> u64 {
        self.open().version
    }
    /// A person typed `code` for the device `id`, or for the only one that
    /// waits when `id` is 0. False: not four digits, that device no longer
    /// waits, several wait and none was named, or it is too soon.
    pub fn type_code(&self, id: u32, code: &str) -> bool {
        self.answer(id, code, false)
    }
    pub(crate) fn answer(&self, id: u32, code: &str, allow: bool) -> bool {
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        if !valid(&code) || self.wait() > 0 {
            return false;
        }
        let mut open = self.open();
        let id = match (id, &open.list[..]) {
            (0, [(only, _)]) => only.id,
            (0, _) => return false,
            _ => id,
        };
        if open.typed.is_some() || !open.list.iter().any(|(r, _)| r.id == id) {
            return false;
        }
        open.typed = Some((id, code, allow));
        true
    }
    pub(crate) fn allowing(&self, now: Instant) -> Option<(u32, u64)> {
        let mut open = self.open();
        let (id, viewer, until) = open.allowing?;
        if now < until {
            return Some((id, viewer));
        }
        open.allowing = None;
        open.version += 1;
        None
    }
    pub(crate) fn answered(&self, id: u32, device: &str) {
        let mut open = self.open();
        if let Some((request, viewer, _)) = open.allowing
            && request == id && device == format!("{viewer:016x}")
        {
            open.allowing = None;
            open.version += 1;
        }
    }
    /// This code will never be tried. It doesn't count as a wrong one.
    pub(crate) fn untried(&self, id: u32) {
        let mut open = self.open();
        (open.tried, open.matched, open.unsaved) = (Some((id, false)), false, None);
        open.version += 1;
    }
    /// How the last typed code went: its request, and whether it was right.
    pub fn tried(&self) -> Option<(u32, bool)> {
        self.open().tried
    }
    /// The same, and whether the code itself matched. Unlike `unsaved`, that stays
    /// until the next one.
    pub(crate) fn outcome(&self) -> Option<(u32, bool, bool)> {
        let open = self.open();
        open.tried.map(|(id, right)| (id, right, open.matched))
    }
    /// Whether that code was right and the pairing couldn't be saved.
    pub fn unsaved(&self) -> bool {
        let mut open = self.open();
        let Some(until) = open.unsaved else { return false };
        if Instant::now() < until {
            return true;
        }
        open.unsaved = None;
        open.version += 1;
        false
    }
    /// Devices that a paired one let in, with nobody here to see it.
    pub fn news(&self) -> Vec<News> {
        self.open().news.clone()
    }
    /// A person at this computer saw that.
    pub fn seen(&self) {
        let mut open = self.open();
        (open.news, open.seen) = (vec![], true);
        open.version += 1;
    }
    /// Not now: the device is told, and its card goes.
    pub fn decline(&self, id: u32) {
        let mut open = self.open();
        // One that is gone would wait here for ever.
        if open.list.iter().any(|(r, _)| r.id == id) && !open.declined.contains(&id) {
            open.declined.push(id);
        }
    }
}

#[derive(Default)]
pub struct Asks {
    waiting: Vec<Ask>,
    pub desk: Desk,
    /// Viewer: [crate::pair::STOPS] when its connect began.
    pub stops: u64,
    /// Viewer: what it calls itself (live_set_computer).
    pub name: String,
    last: u32,
    /// The request whose code is being tried.
    trying: Option<(u32, bool)>,
    /// The news from before a restart is on the desk.
    read: bool,
    /// The address whose code was wrong last, and when.
    missed: Option<(IpAddr, Instant)>,
    /// Cards nobody answered, for the local network and Tailscale.
    ignored: [(u32, Option<Instant>); 2],
}
impl Asks {
    fn ignore(&mut self, kind: Opener, now: Instant) {
        let (n, since) = &mut self.ignored[usize::from(kind == Opener::Tailnet)];
        *n += 1;
        *since = Some(now);
    }
    fn quiet(&self, kind: Opener, now: Instant) -> bool {
        let (n, since) = self.ignored[usize::from(kind == Opener::Tailnet)];
        n >= IGNORED && since.is_some_and(|t| now < t + QUIET)
    }
    /// Someone at the host answered, so cards aren't a nuisance.
    fn answered(&mut self) {
        self.ignored = Default::default();
    }
    fn full(&self, kind: Opener) -> bool {
        let of = self.waiting.iter().filter(|a| a.kind == kind).count();
        self.waiting.len() >= WAITING || (kind != Opener::Tailnet && of >= LOCAL)
    }
    fn publish(&self) {
        let list = self.waiting.iter().map(|a| {
            let via = if a.kind == Opener::Tailnet { "tailscale" } else { "network" };
            let request = Request {
                id: a.id,
                name: a.name.clone(),
                address: a.from.to_string(),
                via: via.into(),
                #[cfg(not(target_family = "wasm"))]
                browser: laminar_web::from_page(&a.stream),
                #[cfg(target_family = "wasm")]
                browser: false,
                again: a.again,
                seconds: 0,
            };
            (request, a.until)
        });
        let mut open = self.desk.open();
        open.list = list.collect();
        open.version += 1;
    }
}

/// How many bytes a whole first message has, once its head is there.
pub fn whole(first: &[u8]) -> usize {
    first.get(HEAD - 1).map_or(HEAD, |n| HEAD + (*n as usize).min(NAME))
}

impl Gate {
    /// A device's whole first message is waiting in `stream`. It is answered
    /// here, and kept if a card may show.
    pub fn ask(&mut self, mut stream: TcpStream, from: IpAddr, kind: Opener, full: bool, now: Instant) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        // On the session's thread: the callers make sure that all `whole`
        // bytes are there, so these reads don't wait.
        let mut head = [0; HEAD];
        let mut name = vec![];
        let read = stream.read_exact(&mut head).and_then(|()| {
            name = vec![0; whole(&head) - HEAD];
            stream.read_exact(&mut name)
        });
        // Only the exchange's own shape: an old host's reader checks no more.
        if read.is_err() || head[0] != b'R' || head[1] != b'A' {
            return;
        }
        // A device that dials again replaces itself.
        self.asks.waiting.retain(|a| a.from != from);
        let answer = if full {
            FULL
        } else if self.asks.full(kind) || self.asks.quiet(kind, now) {
            OFF
        } else {
            let again = self.asks.missed.is_some_and(|(ip, t)| ip == from && now < t + Duration::from_secs(60));
            self.asks.last = self.asks.last.wrapping_add(1).max(1);
            let ask = Ask {
                id: self.asks.last,
                stream,
                name: crate::pair::card_name(&String::from_utf8_lossy(&name)).into(),
                asked: Asked { msg: head[1..34].to_vec(), name },
                from,
                kind,
                until: now + LIFE,
                again,
            };
            self.asks.waiting.push(ask);
            // Over soon, but not before share.rs and the host's menu have seen it.
            let mut open = self.asks.desk.open();
            open.unsaved = open.unsaved.map(|until| until.min(now + Duration::from_secs(3)));
            drop(open);
            self.asks.publish();
            // Waits outlast a restart.
            let wait = self.ledger.typed_wait(crate::pair::unix_time());
            self.asks.desk.open().wait = (wait > 0).then(|| now + Duration::from_secs(wait));
            // The host decides: pairing may be switched off there, and a host
            // from before this has no card to show.
            let shown = self.ui.show(5, &self.requests(), LIFE.as_secs() as u32).is_ok();
            let ask = self.asks.waiting.last_mut().unwrap();
            let told = ask.stream.write_all(&[if shown { SHOWN } else { OFF }]);
            if !shown || told.is_err() || ask.stream.set_nonblocking(true).is_err() {
                self.asks.waiting.pop();
                self.asks.publish();
            }
            return;
        };
        self.asks.publish();
        let _ = stream.write_all(&[answer]);
    }
    fn requests(&self) -> String {
        serde_json::to_string(&self.asks.desk.list()).unwrap_or_default()
    }
    /// Call often: drops devices that left or ran out of time, tells those the
    /// person declined, and gives back the one a code was typed for.
    pub fn typed(&mut self, now: Instant) -> Option<(Ask, String)> {
        if !std::mem::replace(&mut self.asks.read, true) {
            let news = self.ledger.news();
            let mut open = self.asks.desk.open();
            open.version += u64::from(!news.is_empty());
            open.news = news;
        }
        if std::mem::take(&mut self.asks.desk.open().seen) {
            self.ledger.seen();
        }
        let (declined, typed) = {
            let mut open = self.asks.desk.open();
            (std::mem::take(&mut open.declined), open.typed.take())
        };
        let before = self.asks.waiting.len();
        let mut chosen = None;
        let mut i = 0;
        while i < self.asks.waiting.len() {
            let ask = &self.asks.waiting[i];
            if declined.contains(&ask.id) {
                self.asks.waiting.remove(i).decline();
                self.asks.answered();
                continue;
            }
            let open = matches!(ask.stream.peek(&mut [0]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
            if !open || now >= ask.until {
                let gone = self.asks.waiting.remove(i);
                self.asks.ignore(gone.kind, now);
                continue;
            }
            if let Some((id, code, allow)) = &typed
                && *id == ask.id
            {
                self.asks.trying = Some((*id, *allow));
                chosen = Some((self.asks.waiting.remove(i), code.clone()));
                self.asks.answered();
                continue;
            }
            i += 1;
        }
        if self.asks.waiting.len() != before {
            self.asks.publish();
            let _ = self.ui.show(5, &self.requests(), LIFE.as_secs() as u32);
        }
        if let Some((ask, _)) = &chosen {
            let _ = ask.stream.set_nonblocking(false);
            // It counts as wrong from here until it pairs: a device that saw
            // its guess fail only has to hang up, and this outlasts even a
            // crash.
            self.mistyped(ask.from, now);
        } else if let Some((id, ..)) = typed {
            self.asks.desk.untried(id); // Its device left before the code was taken.
        }
        chosen
    }
    /// One typed code used up. It counts against every device that asks, and
    /// after a few the next one has to wait.
    fn mistyped(&mut self, from: IpAddr, now: Instant) {
        self.asks.missed = Some((from, now));
        let wait = self.ledger.mistyped(crate::pair::unix_time());
        self.asks.desk.open().wait = (wait > 0).then(|| now + Duration::from_secs(wait));
    }
    pub(crate) fn trying_code(&self) -> bool {
        self.asks.trying.is_some()
    }
    /// The device proved nothing: the code was wrong, or it left.
    pub fn typed_wrong(&mut self) {
        self.tried(None, false);
    }
    /// The code was right, but the pairing isn't on file, so there is none. Or the device
    /// had given up by the time it was.
    pub(crate) fn typed_unsaved(&mut self) {
        if self.trying_code() {
            self.right();
            self.tried(None, true);
        }
    }
    fn tried(&mut self, viewer: Option<u64>, unsaved: bool) {
        let Some((id, allow)) = self.asks.trying.take() else { return };
        let mut open = self.asks.desk.open();
        open.tried = Some((id, viewer.is_some()));
        open.matched = viewer.is_some() || unsaved;
        open.unsaved = unsaved.then(|| Instant::now() + Duration::from_secs(60));
        if allow && let Some(viewer) = viewer {
            open.allowing = Some((id, viewer, Instant::now() + Duration::from_secs(60)));
        }
        open.version += 1;
    }
    /// A paired device let another in: shown here until someone saw it.
    pub fn let_in(&mut self, name: &str, by: &str) {
        self.ledger.tell(News { name: name.into(), by: by.into(), at: crate::pair::unix_time() });
        let news = self.ledger.news();
        let mut open = self.asks.desk.open();
        open.news = news;
        open.version += 1;
    }
    /// A device paired by a typed code.
    pub fn typed_right(&mut self, viewer: u64) {
        self.right();
        self.tried(Some(viewer), false);
    }
    fn right(&mut self) {
        self.asks.missed = None;
        self.asks.desk.open().wait = None;
        self.ledger.typed_right(crate::pair::unix_time());
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
#[path = "../../../tests/conform/asking.rs"]
mod conform;
