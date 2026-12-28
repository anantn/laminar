//! The clipboard and files, both ways, for every host and viewer. See
//! docs/clipboard.md. A `Clip` is one side's clipboard: the platform tells it
//! what was copied here and asks it for what was copied there, from any
//! thread. The session moves its messages in `Live::clip_step`.
//!
//! Text goes over at once. An image or files are only announced, and cross
//! when somebody pastes them.
use super::{clock, pipe, uptime};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, File},
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak},
    time::Duration,
};

/// Each message is its kind, a number and the rest.
const OFFER: u8 = 1; // offer, JSON of Offer
const TEXT: u8 = 2; // offer, the next part of its text
const WANT: u8 = 3; // transfer, JSON of Want
const DATA: u8 = 4; // transfer, bytes
const MORE: u8 = 5; // transfer, u32: how many more bytes may come
const END: u8 = 6; // from who sends it: transfer, why it failed, or nothing if complete
const STOP: u8 = 7; // from who gets it: transfer. Each side has numbers of its own.
const DRAG: u8 = 8; // viewer: its question what is dragged there. Files come as an OFFER with that number.

/// Longer text isn't shared.
const TEXT_LIMIT: usize = 4 << 20;
/// KDE's mark for passwords, "secret". GTK 4 offers it, but closes it without a word.
#[cfg(target_os = "linux")]
fn secret(mark: &[u8]) -> bool {
    mark.is_empty() || mark.starts_with(b"secret")
}
/// A larger image isn't shared.
const IMAGE_LIMIT: usize = 64 << 20;
/// What may be on its way or unread for one transfer.
const WINDOW: usize = 1 << 20;
/// Of a transfer in one message.
const PART: usize = 16 << 10;
const TRANSFERS: usize = 8;
const ENTRIES: usize = 100_000;
/// How many names an offer carries, as control waits behind it.
const NAMES: usize = 10;
/// A paste whose link brings nothing for this long fails, rather than hold
/// the program that pastes.
const STALL: Duration = Duration::from_secs(15);
/// A text that comes back within this many ns made a round through another
/// session. Later, somebody copied it again. A long one gets the time it
/// takes at 1 Mb/s on top, up to a minute.
const ROUND: u64 = 3_000_000_000;
fn round(text: usize) -> u64 {
    ROUND + (text as u64 * 8_000).min(60_000_000_000)
}
/// The host pastes what was dropped within this many ns of the drop, or not
/// at all: later the person is somewhere else.
const DROPPED: u64 = 5_000_000_000;
/// ... and this many ns after the last click: the window that was clicked takes
/// a while to get the keyboard, and until then the files would go to another.
const FOCUS: u64 = 300_000_000;
/// The host keeps its paste keys, and all that comes after them, for this many
/// ns while it fetches what they paste. Firefox waits half a second for a
/// clipboard, and Edge stands still until it has it.
const AHEAD: u64 = 3_000_000_000;
/// Files of more bytes than this are fetched only by the program that asks.
const AHEAD_MOST: u64 = 64 << 20;
/// The pointer that leaves the picture may be ahead of the drag that a program on
/// the host begins for it: look this often, for this many ns.
const LOOK: u64 = 20_000_000;
const DRAGGING: u64 = 500_000_000;
/// More than this many files and folders at once can't be dragged out.
const DRAGGED: usize = 1000;
/// ... nor if their names take more bytes than this: a message has a limit.
const DRAG_NAMES: usize = 128 << 10;
/// How often the pasteboard of drags has changed, and with `true` its files.
pub(crate) type Drags = fn(bool) -> (isize, Vec<PathBuf>);

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
struct Offer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image: Option<usize>,
    /// The first names of what was copied, without what is in the folders.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    files: Vec<String>,
    /// How many there are.
    #[serde(default, skip_serializing_if = "is_none")]
    count: usize,
    /// These are being dragged: the answer to this question. All names then, a
    /// folder's with a / at the end. No clipboard gets them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drag: Option<u32>,
}
fn is_none(n: &usize) -> bool {
    *n == 0
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
enum What {
    Image,
    /// JSON of the entries.
    List,
    /// The files, one after the other in the order of the list.
    Files,
}
#[derive(Serialize, Deserialize)]
struct Want {
    offer: u32,
    what: What,
    from: u64,
    length: u64,
}
/// A file or folder, with its path below the place it is pasted to. `/`
/// separates folders, and every part is a safe name on all systems.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folder: bool,
    /// Seconds since 1970, or 0.
    #[serde(default)]
    pub modified: u64,
}

/// What was copied on this side.
#[derive(Default)]
pub struct Copied {
    pub text: Option<String>,
    /// PNG.
    pub image: Option<Vec<u8>>,
    pub files: Vec<PathBuf>,
}
/// Another viewer window owns the promise. Opening it may wait for that
/// window, so only feed calls this, with neither clipboard locked.
struct Relay {
    peer: Option<u64>,
    offer: Offer,
    read: Box<dyn Fn(&Want, Weak<()>) -> Result<Box<dyn Read>> + Send + Sync>,
}
struct Mine {
    id: u32,
    text: Option<Arc<[u8]>>,
    image: Option<Arc<[u8]>>,
    files: Vec<PathBuf>,
    relay: Option<Relay>,
    /// Dropped or pasted into this session, and for no other.
    paste: bool,
    /// Only a web page can read the files: page.rs. Their list is known then.
    page: bool,
    list: OnceLock<Vec<(PathBuf, Entry)>>,
}
/// What was copied on the other side.
#[derive(Clone, Debug, PartialEq)]
pub struct Theirs {
    pub id: u32,
    pub text: Option<String>,
    /// The size of a PNG, to fetch with `Clip::image`.
    pub image: Option<usize>,
    /// The first names, to fetch with `Clip::list` and `Clip::files` or `Clip::save`.
    pub files: Vec<String>,
    /// How many there are.
    pub count: usize,
    /// Which session it came in: another one has the same numbers.
    session: u32,
}
impl Theirs {
    fn promise(&self) -> Offer {
        Offer {
            image: self.image.filter(|n| self.count == 0 && (1..=IMAGE_LIMIT).contains(n)),
            files: self.files.iter().take(NAMES).map(|n| clean(n)).collect(),
            count: self.count,
            ..Default::default()
        }
    }

    /// What a viewer shows beside its Save button.
    pub fn says(&self, host: &str) -> String {
        match (self.count, self.files.first()) {
            (1, Some(name)) => {
                // On one line on a phone, with the end that says what it is.
                let all: Vec<char> = name.chars().collect();
                let short = |n: &[char]| n.iter().collect::<String>();
                let name = match all.len() {
                    0..=28 => name.clone(),
                    n => format!("{}…{}", short(&all[..15]), short(&all[n - 12..])),
                };
                crate::tr!("{name} copied on {host}", name = name, host = host)
            }
            (n, _) => crate::count!(n, "1 file copied on {host}", "{n} files copied on {host}", host = host),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    Copied(Theirs),
    /// Somebody pastes the image or files that this side's clipboard promises.
    /// Fetch them, then say `ready`. Only for who said `fetches`.
    Wanted(Theirs),
    /// The link is gone, and with it an image or files not pasted yet. Take
    /// the promise of them off this side's clipboard.
    Gone,
}

/// Files and images on their way between the two sides, both ways together.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    /// Since the first of them began, in ms.
    pub ms: u64,
    /// They come to this side.
    pub here: bool,
}
impl Progress {
    /// How far they are, and how long they still take, on the viewer.
    fn says(&self, host: &str) -> String {
        let way = if self.here { "from" } else { "to" };
        let share = self.done as f64 / self.total.max(1) as f64;
        let left = match self.ms as f64 / 1000. * (1. - share) / share.max(1e-9) {
            // The first moments say little about the rest.
            _ if self.ms < 3000 || self.done == 0 => String::new(),
            s if s < 90. => format!(", {} s left", s.ceil()),
            s if s < 5400. => format!(", {} min left", (s / 60.).round()),
            s => format!(", {} h left", (s / 3600.).round()),
        };
        // Below 2 Mb/s: a slow link, where files wait for the picture (pipe.rs).
        let slow = self.here && self.ms > 3000 && self.done / 250 < self.ms;
        let why = if slow { ", slower to keep the video smooth" } else { "" };
        format!("Copying {way} {host}: {}%{left}{why}", (share * 100.) as u32)
    }
}
/// How far one transfer is. Lists aren't counted: they take no time.
#[derive(Default)]
struct Way {
    done: u64,
    total: u64,
    since: u64,
}

#[derive(Default)]
struct Sending {
    /// This side's own number. The other side's may come again, and in the
    /// next session from somebody else.
    mark: u32,
    /// Dropping this also interrupts a read waiting on the other session.
    relay: Option<Arc<()>>,
    queue: VecDeque<Vec<u8>>,
    queued: usize,
    credit: usize,
    ended: Option<String>,
    way: Way,
    /// What a page still has to read for it, and whether it is reading.
    asks: Option<(Ask, bool)>,
}
/// A page is to read this much from there of the files it offered, taken as one.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Ask {
    pub mark: u32,
    pub offer: u32,
    pub from: u64,
    pub length: u64,
}
#[derive(Default)]
struct Getting {
    queue: VecDeque<Vec<u8>>,
    /// Also cancellable while the other window waits for a list or an open-ended stream.
    relay: bool,
    /// How much of the first is read.
    read: usize,
    /// Read since the last MORE.
    taken: usize,
    credit: usize,
    ended: Option<String>,
    way: Way,
}
#[derive(Default)]
struct State {
    /// The session both sides may share a clipboard in. When a viewer dials
    /// again, the next one begins before the last is closed.
    open: Option<u64>,
    /// A hash of the paired computer's pin, stable across windows and redials.
    peer: Option<u64>,
    session: u32,
    /// What this session's other side was offered, and may ask for.
    offered: VecDeque<u32>,
    numbers: u32,
    out: VecDeque<Vec<u8>>,
    /// The latest first. A few older ones, for pastes that still go on.
    mine: VecDeque<Arc<Mine>>,
    /// The one that is still on this side's clipboard.
    copy: Option<u32>,
    /// Only the viewer in front announces automatic copies.
    front: bool,
    unsent: Option<u32>,
    /// A drop into a background window borrows unsent until it is acknowledged.
    after_paste: bool,
    /// The offer whose text is on its way, and how far.
    text: Option<(Arc<Mine>, usize)>,
    arriving: Option<(u32, Offer, Vec<u8>)>,
    theirs: Option<Theirs>,
    /// The text that was the last to go either way, hashed, and until when
    /// the same one is taken for it.
    passed: Option<(u64, u64)>,
    news: Option<News>,
    #[cfg(target_os = "macos")]
    board: Option<mac::Watch>,
    /// Viewer: the offer that the host is to paste, to be said after the
    /// click before it.
    press: Option<u32>,
    /// Viewer: until the host has all of that offer, and once it is sent, where
    /// it ends in the pipe.
    pasting: bool,
    ends: Option<u64>,
    /// Host: the offer it is to paste, and when it was told.
    due: Option<(u32, u64)>,
    /// The offer that is on this side's clipboard.
    given: Option<u32>,
    /// This side's clipboard can fetch before a program asks.
    fetches: bool,
    /// Host: the last offer that was fetched for a paste.
    ahead: Option<Ahead>,
    wanted: Option<Theirs>,
    sending: BTreeMap<u32, Sending>,
    turn: u32,
    getting: BTreeMap<u32, Getting>,
    /// Viewer: its last question what is dragged there, and the answer.
    ask: Option<u32>,
    dragged: Option<Theirs>,
    /// This side can go on with a drag in a program of its own.
    takes: bool,
    /// Host: how to see what is dragged, the change count when the viewer's left
    /// button went down, and the question, when it came and when last looked.
    drags: Option<Drags>,
    held: Option<isize>,
    asked: Option<(u32, u64, u64)>,
    /// The files are offered, and the drag here is to end.
    ending: bool,
}
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}
impl Default for Shared {
    fn default() -> Self {
        Self { state: Mutex::new(State { front: true, ..State::default() }), changed: Condvar::new() }
    }
}
#[derive(Clone, Default)]
pub struct Clip(Arc<Shared>);

fn message(kind: u8, id: u32, rest: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(5 + rest.len());
    m.push(kind);
    m.extend(id.to_le_bytes());
    m.extend(rest);
    m
}

fn hashed(text: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    h.write(text);
    h.finish()
}
/// What the host fetches before it presses the paste keys.
struct Ahead {
    id: u32,
    since: u64,
    /// The keys need not wait for it any longer.
    done: bool,
    /// The first keys that paste it are still to be pressed.
    keys: bool,
    /// Somebody stopped it: they paste nothing.
    stopped: bool,
}
/// What becomes of the host's next paste keys.
#[derive(Debug, PartialEq)]
enum Keys {
    Wait,
    Go,
    /// They waited for something else than what is on the clipboard now.
    Drop,
    /// Those behind them that paste as well.
    DropAll,
}

impl State {
    fn number(&mut self) -> u32 {
        self.numbers = self.numbers.wrapping_add(1);
        self.numbers
    }
    /// Somebody stopped what comes: what waits for it must not ask for it again.
    fn stop_keys(&mut self) {
        if let Some(a) = &mut self.ahead {
            a.stopped = a.keys;
        }
    }
    fn announce(&mut self) -> Result<()> {
        self.text = None;
        let unsent = self.unsent.take();
        let Some(m) = self.mine.iter().find(|m| Some(m.id) == unsent).cloned() else { return Ok(()) };
        let mut offer = if let Some(r) = &m.relay {
            if r.peer.is_some() && (self.peer.is_none() || r.peer == self.peer) {
                return Ok(());
            }
            r.offer.clone()
        } else {
            Offer {
                image: m.image.as_ref().map(|i| i.len()),
                files: m.files.iter().take(NAMES).map(|f| clean(&name(f))).collect(),
                count: m.files.len().min(ENTRIES),
                ..Default::default()
            }
        };
        offer.text = m.text.as_ref().map(|t| t.len());
        self.offered.push_front(m.id);
        self.offered.truncate(4);
        self.out.push_back(message(OFFER, m.id, &serde_json::to_vec(&offer)?));
        self.passed = m.text.as_ref().map(|t| (hashed(t), uptime() + round(t.len())));
        if m.text.is_some() {
            self.text = Some((m, 0));
        }
        Ok(())
    }
    fn close(&mut self) {
        self.open = None;
        (self.press, self.due, self.given) = (None, None, None);
        (self.ahead, self.wanted) = (None, None);
        (self.pasting, self.ends) = (false, None);
        self.after_paste = false;
        (self.ask, self.dragged, self.held, self.asked) = (None, None, None, None);
        self.ending = false;
        self.mine.retain(|m| !m.paste);
        self.out.clear();
        (self.text, self.arriving) = (None, None);
        self.sending.clear();
        self.offered.clear();
        for g in self.getting.values_mut() {
            g.ended.get_or_insert(ENDED.into());
        }
        if self.theirs.take().is_some_and(|t| t.image.is_some() || t.count > 0) {
            self.news = Some(News::Gone);
        }
    }
    fn forget_copy(&mut self, keep_drop: bool) {
        if !keep_drop || self.unsent == self.copy {
            self.unsent = None;
        }
        self.after_paste = false;
        self.copy = None;
    }
    fn news(&mut self, keep_drop: bool) -> Option<News> {
        let news = self.news.take();
        if matches!(news, Some(News::Copied(_))) {
            self.forget_copy(keep_drop || !self.front);
        }
        news
    }
    fn arrived(&mut self) {
        let Some((id, offer, text)) = self.arriving.take() else { return };
        if offer.drag.is_some() {
            if offer.drag == self.ask && (1..=DRAGGED).contains(&offer.count) && offer.files.len() == offer.count {
                // Only what it is called, and whether it is a folder.
                let one = |n: &String| clean(n.trim_end_matches('/')) + if n.ends_with('/') { "/" } else { "" };
                let files = offer.files.iter().map(one).collect();
                self.ask = None;
                self.dragged = Some(Theirs { id, text: None, image: None, files, count: offer.count, session: self.session });
            }
            return;
        }
        self.passed = offer.text.map(|n| (hashed(&text), uptime() + round(n)));
        let theirs = Theirs {
            id,
            text: offer.text.and_then(|_| String::from_utf8(text).ok()),
            image: offer.image,
            files: offer.files.iter().take(NAMES).map(|n| clean(n)).collect(),
            count: offer.count,
            session: self.session,
        };
        self.theirs = Some(theirs.clone());
        (self.news, self.wanted) = (Some(News::Copied(theirs)), None);
        #[cfg(target_os = "macos")]
        if let Some(board) = &mut self.board {
            board.copied();
        }
    }
}

fn entries(json: &[u8]) -> Result<Vec<Entry>> {
    checked(serde_json::from_slice(json)?)
}
fn checked(mut list: Vec<Entry>) -> Result<Vec<Entry>> {
    ensure!(list.len() <= ENTRIES, "too many files");
    let mut total = 0u64;
    for e in &mut list {
        e.path = e.path.split('/').map(clean).collect::<Vec<_>>().join("/");
        total = total.checked_add(e.size).context("size")?;
    }
    Ok(list)
}

impl Clip {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(crate) fn paired(&self, pin: &str) {
        self.state().peer = (!pin.is_empty()).then(|| hashed(pin.as_bytes()));
    }
    pub(crate) fn front(&self, front: bool) {
        self.state().front = front;
    }

    // For the platform.

    /// Something else is on this side's clipboard now. Give nothing for what
    /// must not be shared, such as a password: the other side then keeps
    /// what it has. Not for what `next` brought.
    pub fn copied(&self, c: Copied) {
        self.offer(c, false, None);
    }
    /// The viewer: put this on the host's clipboard and paste it there, where
    /// the person typed or clicked last. Only in the session that is open:
    /// false if there is none.
    pub fn paste(&self, c: Copied) -> bool {
        self.offer(c, true, None).is_some()
    }
    /// `page`: the files are a web page's, and this is their list.
    fn offer(&self, c: Copied, paste: bool, page: Option<Vec<Entry>>) -> Option<u32> {
        Self::offer_locked(self.state(), c, paste, page, None)
    }
    fn offer_locked(
        mut s: MutexGuard<'_, State>,
        c: Copied,
        paste: bool,
        page: Option<Vec<Entry>>,
        relay: Option<Relay>,
    ) -> Option<u32> {
        let relay = relay.filter(|r| r.offer.count > 0 || r.offer.image.is_some());
        // With files, text is only their names here and an image their icon.
        let alone = c.files.is_empty() && relay.as_ref().is_none_or(|r| r.offer.count == 0);
        let text = c.text.filter(|t| alone && !t.is_empty() && t.len() <= TEXT_LIMIT);
        let image = c.image.filter(|i| alone && !i.is_empty() && i.len() <= IMAGE_LIMIT);
        if !paste {
            // A drop still to be pasted here must not become this instead.
            (s.given, s.wanted) = (None, None);
        }
        // Two computers that control each other would pass a text round for
        // ever. What comes back at once is there already, or on its way.
        if let (Some(text), Some((hash, until))) = (&text, s.passed)
            && hash == hashed(text.as_bytes())
            && uptime() < until
            && relay.is_none()
            && !paste
        {
            // This text replaced whatever was waiting for the window to come forward.
            if !s.front {
                s.forget_copy(true);
            }
            return None;
        }
        if paste && s.open.is_none() {
            return None;
        }
        let keep_drop = !s.front && s.pasting && !paste;
        if paste {
            s.after_paste |= !s.front && s.unsent.is_some() && s.unsent == s.copy;
        } else {
            s.copy = None;
            s.after_paste = false;
        }
        // Nothing of an older copy stays here, but its files may still be read.
        let (copy, mut older) = (s.copy, 0);
        s.mine.retain(|m| {
            let files = !m.files.is_empty() || m.relay.as_ref().is_some_and(|r| r.offer.count > 0);
            older += usize::from(files);
            Some(m.id) == copy || keep_drop && m.paste || files && older <= 3
        });
        if !keep_drop {
            (s.unsent, s.text, s.press) = (None, None, None);
        }
        if relay.is_none() && text.is_none() && image.is_none() && c.files.is_empty() {
            // What is here now is private, so not even the last one is offered.
            s.mine.retain(|m| keep_drop && m.paste);
            return None;
        }
        let id = s.number();
        s.mine.push_front(Arc::new(Mine {
            id,
            text: text.map(|t| t.into_bytes().into()),
            image: image.map(Into::into),
            files: c.files,
            relay,
            paste,
            page: page.is_some(),
            list: page.map_or_else(OnceLock::new, |l| {
                l.into_iter().map(|e| (PathBuf::new(), e)).collect::<Vec<_>>().into()
            }),
        }));
        if keep_drop {
            s.after_paste = true;
        } else {
            s.unsent = Some(id);
        }
        *(if paste { &mut s.press } else { &mut s.copy }) = Some(id);
        if paste {
            (s.pasting, s.ends) = (true, None);
        }
        Some(id)
    }
    /// The viewer: what the host is to paste is still on its way there. Keys
    /// typed now could overtake it.
    pub fn pasting(&self) -> bool {
        self.state().pasting
    }
    /// What `next` brought is on this side's clipboard.
    pub fn given(&self, theirs: &Theirs) {
        let mut s = self.state();
        s.given = (s.open.is_some() && s.session == theirs.session).then_some(theirs.id);
    }
    /// The next change on the other side, waiting up to `wait` for one.
    pub fn next(&self, wait: Duration) -> Option<News> {
        let s = self.state();
        drop(self.0.changed.wait_timeout_while(s, wait, |s| s.news.is_none() && s.wanted.is_none()));
        // Gone again by now, it is as if none had come.
        if let Some(news) = self.news() {
            return Some(news);
        }
        self.state().wanted.take().map(News::Wanted)
    }
    /// This side's clipboard answers `News::Wanted`.
    pub(crate) fn fetches(&self) {
        self.state().fetches = true;
    }
    /// What was wanted is here, or won't come.
    pub(crate) fn ready(&self, id: u32) {
        if let Some(a) = self.state().ahead.as_mut().filter(|a| a.id == id) {
            a.done = true;
        }
    }
    /// The host's paste keys wait for what they paste. The first time asks for
    /// it. They belong to that one: somebody may copy a password at the host
    /// meanwhile. With `hurry` they go on, whether it is here or not.
    fn keys(&self, now: u64, hurry: bool) -> Keys {
        let mut s = self.state();
        let given = s.given;
        if let Some(a) = s.ahead.as_mut().filter(|a| a.keys) {
            if given != Some(a.id) || a.stopped {
                // What was copied at the host nobody at the viewer means, also
                // not by pressing twice. A newer offer the next keys may.
                let all = given.is_none_or(|g| g == a.id);
                // The next paste fetches it again.
                s.ahead = None;
                return if all { Keys::DropAll } else { Keys::Drop };
            }
            a.done |= hurry || now.saturating_sub(a.since) >= AHEAD;
            a.keys = !a.done;
            return if a.done { Keys::Go } else { Keys::Wait };
        }
        let theirs = s.theirs.as_ref().filter(|t| {
            s.fetches && s.given == Some(t.id) && s.session == t.session && (t.image.is_some() || t.count > 0)
        });
        let Some(theirs) = theirs.filter(|t| !hurry && s.ahead.as_ref().is_none_or(|a| a.id != t.id)).cloned() else {
            return Keys::Go;
        };
        s.ahead = Some(Ahead { id: theirs.id, since: now, done: false, keys: true, stopped: false });
        s.wanted = Some(theirs);
        drop(s);
        self.0.changed.notify_all();
        Keys::Wait
    }
    fn news(&self) -> Option<News> {
        self.state().news(false)
    }
    /// Files that were copied there last, for a viewer whose clipboard can't
    /// promise them: it offers to save them.
    pub fn waiting(&self) -> Option<Theirs> {
        let s = self.state();
        s.theirs.clone().filter(|t| t.count > 0 && s.copy.is_none())
    }
    /// The files the person saw offered, unless others were copied since.
    pub fn chosen(&self, id: u32) -> Result<Theirs> {
        self.waiting().filter(|t| t.id == id).context("Those files are no longer on the computer’s clipboard")
    }
    /// The image of an offer, as PNG. Waits for it, so not on a session's thread.
    pub fn image(&self, theirs: &Theirs) -> Result<Vec<u8>> {
        let size = theirs.image.context("no image")?;
        ensure!(size <= IMAGE_LIMIT, "image too large");
        let image = self.whole(theirs, What::Image, size, size)?;
        ensure!(image.len() == size, "the image ended early");
        Ok(image)
    }
    /// Everything in an offer's files and folders. Waits for it.
    pub fn list(&self, theirs: &Theirs) -> Result<Vec<Entry>> {
        let json = self.whole(theirs, What::List, IMAGE_LIMIT, 0)?;
        entries(&json)
    }
    /// The files' contents, one after the other in the list's order, from
    /// `from` on for `length` bytes.
    pub fn files(&self, theirs: &Theirs, from: u64, length: u64) -> Result<Get> {
        // Without an end it is Explorer that asks, which shows its own progress.
        let total = if length == u64::MAX { 0 } else { length };
        self.get(theirs, What::Files, from, length, total)
    }
    fn whole(&self, theirs: &Theirs, what: What, most: usize, total: usize) -> Result<Vec<u8>> {
        let mut out = vec![];
        self.get(theirs, what, 0, u64::MAX, total as u64)?.take(most as u64 + 1).read_to_end(&mut out)?;
        ensure!(out.len() <= most, "more than announced");
        Ok(out)
    }
    fn get(&self, theirs: &Theirs, what: What, from: u64, length: u64, total: u64) -> Result<Get> {
        let mut s = self.state();
        ensure!(s.open.is_some() && s.session == theirs.session, "{ENDED}");
        ensure!(s.getting.len() < TRANSFERS, "too many transfers");
        let id = s.number();
        let want = serde_json::to_vec(&Want { offer: theirs.id, what, from, length })?;
        s.out.push_back(message(WANT, id, &want));
        let way = Way { total, since: uptime(), done: 0 };
        s.getting.insert(id, Getting { credit: WINDOW, way, ..Default::default() });
        Ok(Get { clip: self.clone(), id, stopped: None })
    }
    /// Put the files into `folder`, under names that are free there. They
    /// appear when all of them are complete, or not at all. `progress` gets
    /// the bytes done and in all, and stops it by returning false.
    pub fn save(
        &self,
        theirs: &Theirs,
        folder: &Path,
        mut progress: impl FnMut(u64, u64) -> bool,
    ) -> Result<Vec<PathBuf>> {
        let list = self.list(theirs)?;
        let total = list.iter().map(|e| e.size).sum();
        ensure!(progress(0, total), "cancelled");
        let staging = Staging::new(folder)?;
        let mut from = self.files(theirs, 0, total)?;
        let (mut done, mut buffer) = (0, vec![0; 64 << 10]);
        for e in &list {
            let path = staging.files.join(&e.path);
            if e.folder {
                fs::create_dir(&path)?;
                continue;
            }
            let mut file = File::create_new(&path)?;
            let mut left = e.size;
            while left > 0 {
                let most = buffer.len().min(left.try_into().unwrap_or(usize::MAX));
                let n = from.read(&mut buffer[..most])?;
                ensure!(n > 0, "the files ended early");
                file.write_all(&buffer[..n])?;
                (left, done) = (left - n as u64, done + n as u64);
                ensure!(progress(done, total), "cancelled");
            }
            if e.modified > 0
                && let Some(at) = std::time::UNIX_EPOCH.checked_add(Duration::from_secs(e.modified))
            {
                let _ = file.set_modified(at);
            }
        }
        // A file that changed under way is only known at the end.
        ensure!(from.read(&mut buffer)? == 0, "more than announced");
        // Writing a child changes its folder's time.
        for e in list.iter().filter(|e| e.folder && e.modified > 0) {
            if let Some(at) = std::time::UNIX_EPOCH.checked_add(Duration::from_secs(e.modified)) {
                let _ = fs::set_times(staging.files.join(&e.path), fs::FileTimes::new().set_modified(at));
            }
        }
        list.iter()
            .filter(|e| !e.path.contains('/'))
            .map(|e| place(&staging.files.join(&e.path), folder, &e.path, e.folder))
            .collect()
    }

    // For the person.

    /// What is on its way, if anything is.
    pub fn progress(&self) -> Option<Progress> {
        let s = self.state();
        let here = s.getting.values().any(|g| g.way.total > 0 && g.ended.is_none());
        let ways = s.getting.values().filter(|g| g.ended.is_none()).map(|g| &g.way);
        let ways = ways.chain(s.sending.values().map(|t| &t.way)).filter(|w| w.total > 0);
        ways.fold(None, |all: Option<(u64, u64, u64)>, w| {
            let (done, total, since) = all.unwrap_or((0, 0, u64::MAX));
            Some((done + w.done.min(w.total), total.saturating_add(w.total), since.min(w.since)))
        })
        .map(|(done, total, since)| Progress {
            done,
            total,
            ms: uptime().saturating_sub(since) / 1_000_000,
            here,
        })
    }
    /// What the viewer shows about them, once they take longer than a second.
    pub fn copying(&self, host: &str) -> Option<String> {
        self.progress().filter(|p| p.ms > 1000).map(|p| p.says(host))
    }
    /// Stop all of it, both ways. A paste that waits for it fails, and
    /// leaves nothing. The clipboards keep what they offer.
    pub fn cancel(&self) {
        let mut s = self.state();
        for t in s.sending.values_mut().filter(|t| t.way.total > 0 || t.relay.is_some()) {
            // Its reader sees the new mark and ends.
            *t = Sending { ended: Some(CANCELLED.into()), ..Default::default() };
        }
        let mut stopped = vec![];
        for (id, g) in s.getting.iter_mut().filter(|(_, g)| (g.way.total > 0 || g.relay) && g.ended.is_none()) {
            (g.queue, g.read) = (VecDeque::new(), 0);
            g.ended = Some(CANCELLED.into());
            stopped.push(message(STOP, *id, b""));
        }
        s.out.extend(stopped);
        s.stop_keys();
        drop(s);
        self.0.changed.notify_all();
    }

    // Dragging files out.

    /// This side can start a drag of its own with files from the other.
    pub fn can_drag(&self) {
        self.state().takes = true;
    }
    pub(crate) fn drags(&self, host: bool) -> bool {
        let s = self.state();
        if host { s.drags.is_some() } else { s.takes }
    }
    /// Viewer: the pointer left the picture with the button down. Which files are
    /// dragged there? `dragged` has them if there are any. The host ends its drag then.
    pub fn drag_out(&self) {
        let mut s = self.state();
        if s.open.is_some() {
            let id = s.number();
            (s.ask, s.dragged) = (Some(id), None);
            s.out.push_back(message(DRAG, id, b""));
        }
    }
    /// The files, once. A folder's name ends with a /.
    pub fn dragged(&self) -> Option<Theirs> {
        self.state().dragged.take()
    }
    /// Host: the viewer's left button went down or up here. Esc ends a drag as a
    /// release does.
    pub(crate) fn button(&self, down: bool) {
        let drags = self.state().drags;
        self.state().held = drags.filter(|_| down).map(|d| d(false).0);
    }
    /// Host: looks for a drag if the viewer asked, and says once that the drag
    /// here is to end, as its files are offered. Only one that began while the
    /// viewer held the button: what was dragged before is not the viewer's to know.
    /// `down`: no release of the button waits to be injected either.
    fn drag(&self, now: u64, down: bool) -> bool {
        let mut s = self.state();
        if std::mem::take(&mut s.ending) {
            // Once for each drag. With the button up it has ended, and Esc would
            // go to a program.
            return s.held.take().is_some() && down;
        }
        let Some((ask, at, looked)) = s.asked else { return false };
        let (Some(drags), Some(held)) = (s.drags, s.held) else {
            s.asked = None;
            return false;
        };
        if now.saturating_sub(looked) < LOOK {
            return false;
        }
        s.asked = (now.saturating_sub(at) < DRAGGING).then_some((ask, at, now));
        let session = s.session;
        drop(s);
        if drags(false).0 != held {
            self.state().asked = None;
            // The program that drags may take its time to say what, and so may a
            // disk. The picture waits for neither.
            let clip = self.clone();
            std::thread::spawn(move || {
                let begun = uptime();
                while !clip.offer_drag(drags, ask, held, session) && uptime() - begun < DRAGGING {
                    std::thread::sleep(Duration::from_nanos(LOOK));
                }
            });
        }
        false
    }
    /// Whether that is settled: some programs say what they drag a moment later.
    fn offer_drag(&self, drags: Drags, ask: u32, held: isize, session: u32) -> bool {
        let mut files = drags(true).1;
        // The names that `walk` gives them, without the links it leaves out.
        let (mut taken, mut names) = (Default::default(), vec![]);
        files.retain(|f| {
            let Ok(about) = fs::symlink_metadata(f) else { return false };
            let good = about.is_file() || about.is_dir();
            if good {
                names.push(free(f, "", &mut taken) + if about.is_dir() { "/" } else { "" });
            }
            good
        });
        let offer = Offer { files: names, count: files.len().min(ENTRIES), drag: Some(ask), ..Default::default() };
        let mut s = self.state();
        if s.open.is_none() || s.session != session || s.held != Some(held) || files.len() > DRAGGED {
            return true;
        }
        let Some(offer) = serde_json::to_vec(&offer).ok().filter(|_| !files.is_empty()) else { return false };
        if offer.len() > DRAG_NAMES {
            return true;
        }
        let id = s.number();
        s.mine.push_front(Arc::new(Mine { id, text: None, image: None, files, relay: None, paste: true, page: false, list: OnceLock::new() }));
        s.offered.push_front(id);
        s.offered.truncate(4);
        let offered = s.offered.clone();
        s.mine.retain(|m| !m.paste || offered.contains(&m.id));
        s.out.push_back(message(OFFER, id, &offer));
        s.ending = true;
        true
    }

    // For the session.

    /// Whether the sides may share now. What was copied here before the
    /// session goes over when it begins, from the viewer only: a person
    /// arrives with their clipboard and doesn't expect the host's.
    pub(crate) fn open(&self, live: u64, open: bool, host: bool) {
        let mut s = self.state();
        if open == (s.open == Some(live)) {
            return;
        }
        if s.open.is_some() && (open || s.open == Some(live)) {
            s.close();
        }
        if open {
            s.open = Some(live);
            s.session = s.session.wrapping_add(1);
            s.unsent = s.copy.filter(|_| !host);
        }
        #[cfg(target_os = "macos")]
        if let Some(board) = &mut s.board {
            // A window gets the current pasteboard only when it is in front.
            board.open(open);
            if open {
                (s.copy, s.unsent, s.passed) = (None, None, None);
            }
        }
        drop(s);
        self.0.changed.notify_all();
    }
    /// The next message of at most about `most` bytes, if there is one.
    pub(crate) fn message(&self, most: usize) -> Result<Option<Vec<u8>>> {
        let mut s = self.state();
        if s.open.is_none() {
            return Ok(None);
        }
        // A drop or explicit paste belongs to this window even when it is behind.
        if s.unsent.is_some() && (s.front || s.unsent != s.copy) {
            s.announce()?;
        }
        if let Some(m) = s.out.pop_front() {
            return Ok(Some(m));
        }
        if let Some((m, at)) = s.text.take() {
            let text = m.text.as_ref().unwrap();
            let end = text.len().min(at + most);
            let part = message(TEXT, m.id, &text[at..end]);
            if end < text.len() {
                s.text = Some((m, end));
            }
            return Ok(Some(part));
        }
        // Transfers take turns.
        let turn = s.turn;
        let ready = |t: &Sending| t.queued > 0 && t.credit > 0 || t.queued == 0 && t.ended.is_some();
        let next = s.sending.range(turn + 1..).chain(s.sending.range(..=turn)).find(|(_, t)| ready(t));
        let Some(id) = next.map(|(id, _)| *id) else { return Ok(None) };
        s.turn = id;
        let t = s.sending.get_mut(&id).unwrap();
        let sent = if let Some(part) = t.queue.front_mut() {
            let n = part.len().min(most).min(t.credit);
            let sent = message(DATA, id, &part[..n]);
            part.drain(..n);
            if part.is_empty() {
                t.queue.pop_front();
            }
            t.queued -= n;
            t.credit -= n;
            t.way.done += n as u64;
            sent
        } else {
            let why = t.ended.take().unwrap();
            s.sending.remove(&id);
            message(END, id, why.as_bytes())
        };
        drop(s);
        self.0.changed.notify_all();
        Ok(Some(sent))
    }
    /// The viewer's person dropped or pasted the offer `id` where they clicked
    /// before: the message comes in line with clicks and keys.
    pub(crate) fn press(&self, id: u32) {
        self.state().due = Some((id, uptime()));
    }
    /// Whether the host is to press its paste keys now, once for each, with its
    /// last click so many ns ago.
    fn pressing(&self, now: u64, clicked: u64) -> bool {
        let mut s = self.state();
        let Some((id, at)) = s.due else { return false };
        let (ready, late) = (s.given == Some(id) && clicked >= FOCUS, now.saturating_sub(at) > DROPPED);
        if ready || late {
            s.due = None;
        }
        ready && !late
    }
    pub(crate) fn handle(&self, live: u64, m: &[u8]) -> Result<()> {
        let (head, rest) = m.split_first_chunk::<5>().context("short clipboard message")?;
        let id = u32::from_le_bytes(head[1..].try_into()?);
        let mut s = self.state();
        if s.open != Some(live) {
            return Ok(());
        }
        match head[0] {
            DRAG => s.asked = Some((id, uptime(), 0)),
            OFFER => {
                let offer: Offer = serde_json::from_slice(rest)?;
                ensure!(offer.text.is_none_or(|n| n <= TEXT_LIMIT), "text too long");
                // A Mac makes an item on its clipboard for each.
                ensure!(offer.count <= ENTRIES, "too many files");
                let empty = offer.text.is_none();
                s.arriving = Some((id, offer, vec![]));
                if empty {
                    s.arrived();
                }
            }
            TEXT => {
                if let Some((now, offer, text)) = &mut s.arriving
                    && *now == id
                {
                    text.extend(rest);
                    let (have, size) = (text.len(), offer.text.unwrap_or(0));
                    ensure!(have <= size, "more text than announced");
                    if have == size {
                        s.arrived();
                    }
                }
            }
            WANT => {
                let want: Want = serde_json::from_slice(rest)?;
                let offered = s.offered.contains(&want.offer);
                let mine = s.mine.iter().find(|m| offered && m.id == want.offer).cloned();
                let busy = s.sending.len() >= TRANSFERS || s.sending.contains_key(&id);
                let Some(mine) = mine.filter(|_| !busy) else {
                    let why: &[u8] = if busy { b"busy" } else { b"the clipboard there has changed" };
                    s.out.push_back(message(END, id, why));
                    return Ok(());
                };
                let mark = s.number();
                let mut t = Sending { mark, credit: WINDOW, ..Default::default() };
                if mine.page && want.what == What::Files {
                    let length = mine.size(&want)?;
                    t.way = Way { total: length, since: uptime(), done: 0 };
                    t.asks = Some((Ask { mark, offer: want.offer, from: want.from, length }, false));
                    t.ended = (length == 0).then(String::new);
                    s.sending.insert(id, t);
                    return Ok(());
                }
                if mine.relay.is_some() {
                    t.relay = Some(Arc::new(()));
                }
                s.sending.insert(id, t);
                if cfg!(target_family = "wasm") {
                    drop(s);
                    self.feed(id, mark, &mine, &want);
                    return Ok(());
                }
                let clip = self.clone();
                // Never read a disk on the session's thread.
                std::thread::Builder::new()
                    .name("clipboard".into())
                    .spawn(move || clip.feed(id, mark, &mine, &want))?;
            }
            // Nothing would read as the end.
            DATA if rest.is_empty() => {}
            DATA => {
                if let Some(g) = s.getting.get_mut(&id)
                    && g.ended.is_none()
                {
                    match g.credit.checked_sub(rest.len()) {
                        Some(left) => {
                            g.credit = left;
                            g.way.done += rest.len() as u64;
                            g.queue.push_back(rest.to_vec());
                        }
                        None => bail!("more than asked for"),
                    }
                }
            }
            MORE => {
                let n = u32::from_le_bytes(rest.try_into()?) as usize;
                if let Some(t) = s.sending.get_mut(&id) {
                    t.credit = (t.credit + n).min(WINDOW);
                }
            }
            STOP => {
                s.sending.remove(&id);
            }
            END => {
                if let Some(g) = s.getting.get_mut(&id) {
                    g.ended.get_or_insert(String::from_utf8_lossy(rest).into_owned());
                    if rest == CANCELLED.as_bytes() {
                        s.stop_keys();
                    }
                }
            }
            _ => {}
        }
        drop(s);
        self.0.changed.notify_all();
        Ok(())
    }
    /// Reads what a transfer sends, on a thread of its own, a little ahead.
    fn feed(&self, id: u32, mark: u32, mine: &Mine, want: &Want) {
        let result = (|| -> Result<()> {
            let total = mine.size(want)?;
            let active = {
                let mut s = self.state();
                let Some(t) = s.sending.get_mut(&id).filter(|t| t.mark == mark) else { return Ok(()) };
                t.way = Way { total, since: uptime(), done: 0 };
                t.relay.as_ref().map(Arc::downgrade)
            };
            let mut from = mine.read(want, active)?;
            let mut left = total;
            loop {
                let mut part = vec![0; 64 << 10];
                let n = from.read(&mut part)?;
                if want.what == What::Image {
                    left = left.checked_sub(n as u64).context("more than announced")?;
                    ensure!(n > 0 || left == 0, "the image ended early");
                }
                if n == 0 {
                    return Ok(());
                }
                part.truncate(n);
                let s = self.state();
                let mut s = self
                    .0
                    .changed
                    .wait_while(s, |s| {
                        // A page has no other thread, and all of it in memory.
                        !cfg!(target_family = "wasm")
                            && s.sending.get(&id).is_some_and(|t| t.mark == mark && t.queued >= WINDOW / 2)
                    })
                    .unwrap_or_else(|e| e.into_inner());
                // Gone: no longer wanted, or the session ended.
                let Some(t) = s.sending.get_mut(&id).filter(|t| t.mark == mark) else { return Ok(()) };
                t.queued += n;
                t.queue.push_back(part);
            }
        })();
        if let Some(t) = self.state().sending.get_mut(&id).filter(|t| t.mark == mark) {
            t.ended = Some(result.err().map_or(String::new(), |e| reason(&e)));
        }
    }
}
const ENDED: &str = "the session ended";
const CANCELLED: &str = "cancelled";
/// What went wrong, without the path: it is shown on the other computer.
fn reason(e: &anyhow::Error) -> String {
    match e.downcast_ref::<io::Error>() {
        Some(e) if e.get_ref().is_none() => e.kind().to_string(),
        _ => e.to_string(),
    }
}

impl Offer {
    fn size(&self, want: &Want) -> Result<u64> {
        match want.what {
            What::Image => Ok((self.image.context("no image")? as u64).saturating_sub(want.from).min(want.length)),
            What::List if self.count > 0 => Ok(0),
            What::Files if self.count > 0 => Ok(if want.length == u64::MAX { 0 } else { want.length }),
            _ => bail!("no files"),
        }
    }
}
impl Clip {
    fn onward(&self, t: &Theirs, want: &Want, stopped: impl Fn() -> bool + Send + Sync + 'static) -> Result<Get> {
        let mut from = match want.what {
            What::Files => self.files(t, want.from, want.length)?,
            What::List => self.get(t, What::List, 0, u64::MAX, 0)?,
            What::Image => self.get(t, What::Image, 0, u64::MAX, t.image.context("no image")? as u64)?,
        };
        self.state().getting.get_mut(&from.id).unwrap().relay = true;
        from.stopped = Some(Box::new(stopped));
        Ok(from)
    }
}

impl Mine {
    fn read(&self, want: &Want, active: Option<Weak<()>>) -> Result<Box<dyn Read>> {
        let mut all: Box<dyn Read> = match (&self.relay, want.what) {
            (Some(r), what) => {
                let from = (r.read)(want, active.context(CANCELLED)?)?;
                match what {
                    What::Files => return Ok(from),
                    // Stream even a slow picture. Its size is checked in feed.
                    What::Image => Box::new(from.take(r.offer.image.context("no image")? as u64 + 1)),
                    What::List => {
                        // Clean every name before giving even a range of the list.
                        let mut bytes = vec![];
                        from.take(IMAGE_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
                        ensure!(bytes.len() <= IMAGE_LIMIT, "list too large");
                        let json = serde_json::to_vec(&entries(&bytes)?)?;
                        ensure!(json.len() <= IMAGE_LIMIT, "list too large");
                        Box::new(Cursor::new(json))
                    }
                }
            }
            (None, What::Image) => Box::new(Cursor::new(self.image.clone().context("no image")?)),
            (None, What::List) => {
                let entries: Vec<_> = self.list()?.iter().map(|(_, e)| e).collect();
                Box::new(Cursor::new(serde_json::to_vec(&entries)?))
            }
            (None, What::Files) => {
                let (mut skip, mut parts) = (want.from, VecDeque::new());
                for (path, e) in self.list()?.iter().filter(|(_, e)| e.size > 0) {
                    if skip < e.size {
                        parts.push_back((path.clone(), skip, e.size));
                    }
                    skip = skip.saturating_sub(e.size);
                }
                return Ok(Box::new(Joined { parts, now: None }.take(want.length)));
            }
        };
        io::copy(&mut (&mut all).take(want.from), &mut io::sink())?;
        Ok(Box::new(all.take(want.length)))
    }
    /// How much `read` gives, 0 for a list.
    fn size(&self, want: &Want) -> Result<u64> {
        if let Some(r) = &self.relay {
            return r.offer.size(want);
        }
        let all = match want.what {
            What::Image => self.image.as_ref().map_or(0, |i| i.len() as u64),
            What::List => 0,
            What::Files => self.list()?.iter().map(|(_, e)| e.size).sum(),
        };
        Ok(all.saturating_sub(want.from).min(want.length))
    }
    /// Read when the other side first pastes, not when somebody copies.
    fn list(&self) -> Result<&Vec<(PathBuf, Entry)>> {
        if self.list.get().is_none() {
            let mut list = vec![];
            let mut names = std::collections::BTreeSet::new();
            for f in &self.files {
                walk(f, "", &mut list, &mut names)?;
            }
            let _ = self.list.set(list);
        }
        Ok(self.list.get().unwrap())
    }
}
/// What this is called on the other side, unlike all before it.
fn free(path: &Path, below: &str, names: &mut std::collections::BTreeSet<String>) -> String {
    let clean = clean(&name(path));
    let mut all = (1..).map(|n| format!("{below}{}", numbered(&clean, n)));
    all.find(|p| names.insert(p.to_lowercase())).unwrap()
}
/// Links and devices are left out: a link may lead anywhere.
fn walk(
    path: &Path,
    below: &str,
    list: &mut Vec<(PathBuf, Entry)>,
    names: &mut std::collections::BTreeSet<String>,
) -> Result<()> {
    let about = fs::symlink_metadata(path)?;
    if !about.is_file() && !about.is_dir() {
        return Ok(());
    }
    ensure!(list.len() < ENTRIES, "more than {ENTRIES} files");
    // Two names that are the same on another system must not meet there.
    let place = free(path, below, names);
    let modified = about.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let entry = Entry {
        path: place.clone(),
        size: if about.is_dir() { 0 } else { about.len() },
        folder: about.is_dir(),
        modified: modified.map_or(0, |t| t.as_secs()),
    };
    list.push((path.to_owned(), entry));
    if about.is_dir() {
        let mut inside: Vec<_> = fs::read_dir(path)?.collect::<io::Result<_>>()?;
        inside.sort_by_key(|e| e.file_name());
        for e in inside {
            walk(&e.path(), &format!("{place}/"), list, names)?;
        }
    }
    Ok(())
}
/// Files one after the other, each exactly as long as it was listed.
struct Joined {
    parts: VecDeque<(PathBuf, u64, u64)>,
    now: Option<(File, u64)>,
}
impl Read for Joined {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            if let Some((file, left)) = &mut self.now {
                if *left > 0 {
                    let n = file.take(*left).read(out)?;
                    if n == 0 && !out.is_empty() {
                        return Err(io::Error::other("a file changed while it was copied"));
                    }
                    *left -= n as u64;
                    return Ok(n);
                }
                self.now = None;
            }
            let Some((path, from, size)) = self.parts.pop_front() else { return Ok(0) };
            let mut file = File::open(path)?;
            file.seek(SeekFrom::Start(from))?;
            self.now = Some((file, size - from));
        }
    }
}

/// Reads one transfer. Waits for its bytes, and stops the other side when
/// it is dropped early.
pub struct Get {
    clip: Clip,
    id: u32,
    stopped: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}
impl Read for Get {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let begun = std::time::Instant::now();
        let mut s = loop {
            if self.stopped.as_ref().is_some_and(|stop| stop()) {
                return Err(io::Error::other(CANCELLED));
            }
            let s = self.clip.state();
            let left = STALL.saturating_sub(begun.elapsed());
            let wait = if self.stopped.is_some() { left.min(Duration::from_millis(50)) } else { left };
            let (s, result) = self.clip.0.changed.wait_timeout_while(s, wait, |s| {
                s.getting.get(&self.id).is_some_and(|g| g.queue.is_empty() && g.ended.is_none())
            }).unwrap_or_else(|e| e.into_inner());
            if !result.timed_out() {
                break s;
            }
            if begun.elapsed() >= STALL {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "the other computer stopped answering"));
            }
        };
        let g = s.getting.get_mut(&self.id).ok_or_else(|| io::Error::other(ENDED))?;
        let mut n = 0;
        while n < out.len()
            && let Some(part) = g.queue.front()
        {
            let some = (part.len() - g.read).min(out.len() - n);
            out[n..n + some].copy_from_slice(&part[g.read..g.read + some]);
            n += some;
            g.read += some;
            if g.read == part.len() {
                g.queue.pop_front();
                g.read = 0;
            }
        }
        if n == 0 {
            return match g.ended.as_deref() {
                Some("") | None => Ok(0),
                Some(why) => Err(io::Error::other(why.to_owned())),
            };
        }
        g.taken += n;
        if g.taken >= WINDOW / 4 && g.ended.is_none() {
            let more = std::mem::take(&mut g.taken);
            g.credit += more;
            s.out.push_back(message(MORE, self.id, &(more as u32).to_le_bytes()));
        }
        Ok(n)
    }
}
impl Drop for Get {
    fn drop(&mut self) {
        let mut s = self.clip.state();
        if s.getting.remove(&self.id).is_some_and(|g| g.ended.is_none()) && s.open.is_some() {
            s.out.push_back(message(STOP, self.id, b""));
        }
    }
}

impl super::Live {
    /// What is copied on one side goes to the other: both can, and the viewer controls the host.
    pub(super) fn takes_copies(&self) -> bool {
        self.clip.is_some() && self.negotiated.has(super::Clipboard) && self.timing.controlling
    }
    /// A game has the controllers here, or something took the mouse for itself
    /// just now: only then a viewer sends how far it moved.
    fn plays(&self) -> bool {
        let t = &self.timing;
        self.negotiated.has(super::Playing) && !t.pad_idle
            || t.mouse_taken_at != 0 && super::clock().saturating_sub(t.mouse_taken_at) < 2_000_000_000
    }
    /// The host's next key, click or move. All stay in their order: what comes
    /// after a paste waits with it.
    pub(super) fn next_input(&mut self) -> Option<super::Action> {
        while let Some(next) = self.inputs.front()
            && next.pastes(self.with)
            && self.takes_copies()
            && let Some(clip) = &self.clip
        {
            // A session that ends types what is left at once, a game may use the
            // same keys for something else, and a full queue ends the session.
            let ends = self.leaving.is_some() || self.reports.inbox.as_ref().is_some_and(|q| q.draining);
            match clip.keys(uptime(), ends || self.plays() || self.inputs.len() >= 128) {
                Keys::Go => break,
                Keys::Wait => {
                    // That is no delay of the host's.
                    self.timing.key_arrival = 0;
                    return None;
                }
                Keys::Drop => drop(self.inputs.pop_front()),
                Keys::DropAll => {
                    let mut with = self.with;
                    self.inputs.retain(|a| {
                        let pastes = a.pastes(with);
                        a.holds(&mut with);
                        !pastes
                    });
                }
            }
        }
        let next = self.inputs.pop_front()?;
        next.holds(&mut self.with);
        Some(next)
    }
    /// Move what the clipboard has to say, at the lowest priority: last in
    /// each step, and only into room that nothing else uses.
    pub(super) fn clip_step(&mut self, now: u64) -> Result<()> {
        let Some(clip) = self.clip.clone() else { return Ok(()) };
        let open = self.takes_copies();
        clip.open(self.session, open, self.host);
        #[cfg(target_os = "ios")]
        ios::with(&self.computer);
        if !open {
            return Ok(());
        }
        let press = clip.state().press.take();
        if let Some(id) = press.filter(|_| !self.host) {
            self.control(super::Message::Paste(id))?;
        }
        if self.host && clip.pressing(uptime(), clock().saturating_sub(self.timing.clicked_at)) {
            self.enqueue_input(super::Action { kind: 4, key: b'v'.into(), modifiers: super::PASTES, ..Default::default() })?;
        }
        if self.host && clip.drag(uptime(), self.timing.buttons & 1 != 0) {
            // Esc ends a drag and puts nothing anywhere.
            self.enqueue_input(super::Action { kind: 4, key: 27, ..Default::default() })?;
        }
        let mut sent = false;
        self.pipe.behind(self.tx.ahead(now));
        while let Some(packet) = self.pipe.send(now, || clip.message(PART))? {
            self.send_packet(&packet, now, false)?;
            sent = true;
        }
        let mut s = clip.state();
        if s.pasting && s.ends.is_none() && s.unsent.is_none() && s.out.is_empty() && s.text.is_none() {
            s.ends = Some(self.pipe.put);
        }
        if s.ends.is_some_and(|ends| self.pipe.there >= ends) {
            (s.pasting, s.ends) = (false, None);
            if std::mem::take(&mut s.after_paste) {
                s.unsent = s.copy;
            }
        }
        drop(s);
        // At once, so that none takes a picture's place in the pacer.
        if sent { self.flush() } else { Ok(()) }
    }
    pub(super) fn clip_packet(&mut self, b: &[u8], now: u64) {
        let Some(clip) = self.clip.clone().filter(|_| self.negotiated.has(super::Clipboard)) else {
            return;
        };
        // When it was read, not when a decode let this loop reach it: a wait
        // here would look like a queue on the link. But one that the last round
        // left lying waits in a queue here, and the pictures behind it do too.
        let now = if self.timing.read_at != 0 { self.timing.read_at.max(self.timing.round) } else { now };
        // What the viewer had copied before can be here ahead of the step after
        // control began: on Windows the encoder starts in between.
        clip.open(self.session, self.timing.controlling, self.host);
        let done = match b.strip_prefix(pipe::DATA) {
            Some(b) => self.pipe.data(now, b).and_then(|all| all.iter().try_for_each(|m| clip.handle(self.session, m))),
            None => self.pipe.seen(now, &b[pipe::SEEN.len()..]),
        };
        if let Err(e) = done {
            self.clip_failed(&e);
        }
    }
    /// The session goes on without it.
    pub(super) fn clip_failed(&mut self, e: &anyhow::Error) {
        eprintln!("clipboard off for this session: {}", reason(e));
        self.negotiated.remove(super::Clipboard);
        if let Some(clip) = &self.clip {
            clip.open(self.session, false, self.host);
        }
    }
}
// Names and places.

fn name(path: &Path) -> String {
    path.file_name().map_or("file".into(), |n| n.to_string_lossy().into_owned())
}
/// One part of a path that is a plain name on every system: it can't lead to
/// another folder, a device or a stream of another file.
fn clean(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c })
        .collect();
    while out.len() > 200 {
        out.pop();
    }
    let kept = out.trim_end_matches(['.', ' ']).len();
    out.truncate(kept);
    let stem = out.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |p: &str| {
        stem.strip_prefix(p).is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    };
    let device = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str());
    if out.is_empty() || device || numbered("COM") || numbered("LPT") {
        out.insert(0, '_');
    }
    out
}
/// "a.txt", then "a 2.txt".
fn numbered(name: &str, n: usize) -> String {
    match name.rsplit_once('.') {
        _ if n == 1 => name.into(),
        Some((stem, end)) if !stem.is_empty() => format!("{stem} {n}.{end}"),
        _ => format!("{name} {n}"),
    }
}
/// The folders of what was pasted last. A browser may still send files from the
/// one before when somebody pastes the next, so that one stays too.
#[cfg(any(windows, target_os = "linux"))]
static FOLDERS: Mutex<Vec<tempfile::TempDir>> = Mutex::new(vec![]);
/// A new folder in `place` for files on their way to a program that can only
/// take files that exist.
#[cfg(any(windows, target_os = "linux"))]
fn folder(place: &Path) -> Result<PathBuf> {
    const PASTE: &str = "laminar-paste-";
    fs::create_dir_all(place)?;
    // What a program that was stopped left here. Nobody pastes it after a week.
    for old in fs::read_dir(place)?.flatten() {
        if old.file_name().to_string_lossy().starts_with(PASTE)
            && let Ok(at) = old.metadata().and_then(|m| m.modified())
            && at.elapsed().is_ok_and(|e| e.as_secs() > 7 * 24 * 3600)
        {
            let _ = fs::remove_dir_all(old.path());
        }
    }
    let new = tempfile::Builder::new().prefix(PASTE).tempdir_in(place)?;
    let path = new.path().to_owned();
    let mut all = FOLDERS.lock().unwrap();
    all.push(new);
    let old = all.len().saturating_sub(2);
    all.drain(..old);
    Ok(path)
}
/// Where files wait until all are complete: a hidden folder beside their
/// place. It goes with this value, and one left by a crash with the next.
struct Staging {
    top: PathBuf,
    files: PathBuf,
    lock: Option<File>,
}
const STAGING: &str = ".laminar-";
impl Staging {
    fn new(folder: &Path) -> Result<Self> {
        for old in fs::read_dir(folder)?.flatten() {
            if Self::ours(&old)
                && let Ok(lock) = File::open(old.path().join("lock"))
                && lock.try_lock().is_ok()
            {
                drop(lock);
                let _ = fs::remove_dir_all(old.path());
            }
        }
        let top = folder.join(format!("{STAGING}{:016x}", rand::random::<u64>()));
        fs::create_dir(&top)?;
        let mut staging = Self { files: top.join("files"), top, lock: None };
        // Locked before it has its name: another save must not take this for an old one.
        let new = staging.top.join("new");
        let lock = File::create_new(&new)?;
        lock.lock()?;
        fs::rename(&new, staging.top.join("lock"))?;
        staging.lock = Some(lock);
        fs::create_dir(&staging.files)?;
        Ok(staging)
    }
    /// Whether a save made this folder: by its whole name, and by what is in
    /// it. A person's own folder may start with the same letters.
    fn ours(old: &fs::DirEntry) -> bool {
        let name = old.file_name();
        let digits = name.to_str().and_then(|n| n.strip_prefix(STAGING));
        digits.is_some_and(|d| d.len() == 16 && d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            && old.file_type().is_ok_and(|t| t.is_dir())
            && fs::read_dir(old.path()).is_ok_and(|mut all| {
                all.all(|e| e.is_ok_and(|e| ["lock", "files"].iter().any(|n| e.file_name() == *n)))
            })
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        self.lock = None;
        let _ = fs::remove_dir_all(&self.top);
    }
}
/// Move a complete file or folder to the first free name. The name is taken
/// first, with something empty, so that nothing is ever overwritten.
fn place(from: &Path, folder: &Path, name: &str, directory: bool) -> Result<PathBuf> {
    for n in 1..10_000 {
        let to = folder.join(numbered(name, n));
        let taken = if directory { fs::create_dir(&to) } else { File::create_new(&to).map(drop) };
        match taken {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            r => r?,
        }
        if directory && cfg!(windows) {
            fs::remove_dir(&to)?;
        }
        if let Err(e) = fs::rename(from, &to) {
            let _ = if directory { fs::remove_dir(&to) } else { fs::remove_file(&to) };
            return Err(e.into());
        }
        return Ok(to);
    }
    Err(anyhow!("no free name"))
}

#[cfg(any(target_family = "wasm", test))]
pub(crate) mod page;
#[cfg(any(target_os = "linux", windows, all(target_os = "macos", test)))]
mod between;
#[cfg(target_os = "linux")]
pub(crate) mod wayland;
#[cfg(target_os = "linux")]
mod x11;
#[cfg(target_os = "ios")]
pub(crate) mod ios;
#[cfg(target_os = "macos")]
pub(crate) mod mac;
#[cfg(windows)]
mod windows;

/// The Wayland connection of the viewer's window, if it has one.
#[cfg(target_os = "linux")]
pub(crate) static WAYLAND: std::sync::atomic::AtomicPtr<std::ffi::c_void> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// This computer's clipboard, one for the process. `display` is an X11 or Wayland one,
/// or the environment's, or a Mac's or iPhone's pasteboard by name. None in a test: its
/// sessions must neither read nor change the clipboard of whoever uses the
/// computer. With LAMINAR_CLIPBOARD=none a test gets one that is nobody's.
#[cfg(not(any(target_family = "wasm", target_os = "tvos")))]
pub(crate) fn shared(display: Option<&str>) -> Result<Option<Clip>> {
    static CLIP: Mutex<Option<Clip>> = Mutex::new(None);
    let _ = display; // the others have one clipboard, Android's app does its part itself
    // A pasteboard of the test's own is nobody's either.
    let named = cfg!(target_vendor = "apple") && display.is_some();
    let trial = !named && (cfg!(test) || std::env::var_os("LAMINAR_TRIAL").is_some());
    if trial && std::env::var("LAMINAR_CLIPBOARD").as_deref() != Ok("none") {
        return Ok(None);
    }
    let mut clip = CLIP.lock().unwrap_or_else(|e| e.into_inner());
    if trial && clip.is_none() {
        // To try dropping files: they go through, but no clipboard is opened.
        let new = Clip::default();
        *clip = Some(new.clone());
        std::thread::spawn(move || {
            loop {
                if let Some(News::Copied(theirs)) = new.next(Duration::from_secs(1)) {
                    new.given(&theirs);
                }
            }
        });
    }
    if clip.is_none() {
        let new = Clip::default();
        #[cfg(target_os = "linux")]
        match WAYLAND.swap(std::ptr::null_mut(), std::sync::atomic::Ordering::AcqRel) {
            at if at.is_null() && display.is_some_and(|d| !d.contains(':')) => {
                wayland::host(new.clone())?
            }
            at if at.is_null() => x11::watch(new.clone(), display)?,
            // Safe: the viewer says when it closes (`viewer::wayland`).
            at => {
                if let Err(e) = unsafe { wayland::watch(new.clone(), at) } {
                    eprintln!("no clipboard through Wayland: {e:#}");
                    x11::watch(new.clone(), display)?;
                }
            }
        }
        #[cfg(target_os = "macos")]
        mac::watch(new.clone(), display)?;
        #[cfg(windows)]
        windows::watch(new.clone())?;
        #[cfg(target_os = "ios")]
        ios::watch(new.clone(), display)?;
        *clip = Some(new);
    }
    Ok(clip.clone())
}

#[cfg(test)]
mod tests;
