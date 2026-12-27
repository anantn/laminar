//! The clipboard of an X11 display, for the Linux host and viewer. It has a
//! connection, a hidden window and threads of its own: a program that is slow
//! to give its clipboard never holds up a picture.
use super::{between, Clip, Copied, IMAGE_LIMIT, News, Theirs};
use anyhow::{Context, Result, ensure};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use x11rb::{
    CURRENT_TIME, NONE,
    connection::{Connection, RequestConnection as _},
    protocol::{
        Event,
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::*,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD, TARGETS, TIMESTAMP, INCR, UTF8_STRING,
        PLAIN: b"text/plain;charset=utf-8",
        PNG: b"image/png",
        URIS: b"text/uri-list",
        GNOME: b"x-special/gnome-copied-files",
        // KDE's mark for passwords, which other password managers set too.
        // Its clipboard history leaves such a copy alone.
        SECRET: b"x-kde-passwordManagerHint",
        COPY: b"application/x-laminar-copy",
        LAMINAR_CLIPBOARD, LAMINAR_NEWS,
    }
}
/// A program that doesn't give what it copied within this isn't asked again.
pub(super) const PATIENCE: Duration = Duration::from_secs(3);
/// More than this, or than the display takes at once, goes in parts. GTK 4 loses its
/// place in those, so a picture over this still doesn't paste there. One piece of 15 MB
/// held up the display, and with it the capture, for 28 ms.
const PART: usize = 4 << 20;

type Shared<T> = Arc<Mutex<T>>;
/// What to paste, once it is here.
enum Coming {
    Waiting,
    Here(Vec<u8>),
    Failed,
}
struct Theirs1 {
    promise: Option<Arc<between::Published>>,
    theirs: Theirs,
    image: Option<Shared<Coming>>,
    files: Option<Shared<Coming>>,
}
/// A paste that still gets its parts, one each time it took the last.
struct Parts {
    to: Window,
    property: Atom,
    kind: Atom,
    data: Vec<u8>,
    at: usize,
    since: Instant,
}
struct Board {
    clip: Clip,
    x: Arc<RustConnection>,
    window: Window,
    a: Atoms,
    news: Shared<VecDeque<News>>,
    /// Ours to give, while the selection is.
    have: Option<Theirs1>,
    /// Pastes that wait for an image or files to arrive.
    asked: Vec<(SelectionRequestEvent, Shared<Coming>)>,
    parts: Vec<Parts>,
    later: VecDeque<Event>,
}

/// Share this display's clipboard through `clip`, until the process ends or
/// the display closes.
pub fn watch(clip: Clip, display: Option<&str>) -> Result<()> {
    let (x, screen) = RustConnection::connect(display)?;
    let x = Arc::new(x);
    let root = x.setup().roots.get(screen).context("no screen")?.root;
    let a = Atoms::new(&x)?.reply()?;
    let window = x.generate_id()?;
    let events = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    x.create_window(0, window, root, -1, -1, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &events)?.check()?;
    x.xfixes_query_version(5, 0)?.reply()?;
    x.xfixes_select_selection_input(window, a.CLIPBOARD, SelectionEventMask::SET_SELECTION_OWNER)?
        .check()?;
    clip.fetches();
    let news = Shared::<VecDeque<News>>::default();
    std::thread::Builder::new().name("clipboard-news".into()).spawn({
        let (clip, x, news) = (clip.clone(), x.clone(), news.clone());
        move || {
            loop {
                if let Some(n) = clip.next(Duration::from_secs(60)) {
                    news.lock().unwrap().push_back(n);
                    if poke(&x, window, a).is_err() {
                        return;
                    }
                }
            }
        }
    })?;
    let mut board = Board {
        clip,
        x,
        window,
        a,
        news,
        have: None,
        asked: vec![],
        parts: vec![],
        later: VecDeque::new(),
    };
    std::thread::Builder::new().name("clipboard-x11".into()).spawn(move || {
        // What is there already belongs to this side.
        let first = board.owner().and_then(|o| if o == NONE { Ok(()) } else { board.copied() });
        if let Err(e) = first.and_then(|()| board.run()) {
            eprintln!("clipboard off: {e}");
        }
    })?;
    Ok(())
}
/// Wake the board's thread.
fn poke(x: &RustConnection, window: Window, a: Atoms) -> Result<()> {
    let e = ClientMessageEvent::new(32, window, a.LAMINAR_NEWS, [0u32; 5]);
    x.send_event(false, window, EventMask::NO_EVENT, e)?;
    Ok(x.flush()?)
}

impl Board {
    fn run(&mut self) -> Result<()> {
        loop {
            let e = match self.later.pop_front() {
                Some(e) => e,
                None => self.x.wait_for_event()?,
            };
            match e {
                Event::XfixesSelectionNotify(e) if e.owner != self.window && e.owner != NONE => {
                    self.have = None;
                    self.copied()?;
                }
                Event::ClientMessage(e) if e.type_ == self.a.LAMINAR_NEWS => self.woken()?,
                Event::SelectionRequest(e) => self.asked(e)?,
                Event::SelectionClear(_) => self.have = None,
                Event::PropertyNotify(e) if e.state == Property::DELETE => self.part(e)?,
                // A program that closed before it had its paste.
                Event::Error(_) => {}
                _ => {}
            }
            self.parts.retain(|p| p.since.elapsed() < super::STALL);
            self.x.flush()?;
        }
    }
    fn owner(&self) -> Result<Window> {
        Ok(self.x.get_selection_owner(self.a.CLIPBOARD)?.reply()?.owner)
    }

    // What is copied here.

    fn copied(&mut self) -> Result<()> {
        let copied = match self.read_all() {
            Ok(c) => c,
            Err(e) if e.is::<x11rb::errors::ConnectionError>() => return Err(e),
            Err(_) => Default::default(), // it closed, or never answered
        };
        self.clip.local(copied, None);
        Ok(())
    }
    fn read_all(&mut self) -> Result<(Copied, Vec<u8>)> {
        let targets: Vec<Atom> = self
            .read(self.a.TARGETS, 1 << 16)?
            .chunks_exact(4)
            .map(|c| u32::from_ne_bytes(c.try_into().unwrap()))
            .collect();
        let has = |t: Atom| targets.contains(&t);
        let mut c = Copied::default();
        if has(self.a.COPY) {
            ensure!(has(self.a.SECRET) && self.read(self.a.SECRET, 64)? == b"secret", "unmarked promise");
            return Ok((c, self.read(self.a.COPY, between::MOST)?));
        }
        if has(self.a.SECRET) && super::secret(&self.read(self.a.SECRET, 64)?) {
            return Ok((c, vec![]));
        }
        if has(self.a.URIS) {
            c.files = paths(&self.read(self.a.URIS, super::TEXT_LIMIT)?);
            if !c.files.is_empty() {
                return Ok((c, vec![]));
            }
        }
        if has(self.a.PNG) {
            c.image = self.read(self.a.PNG, IMAGE_LIMIT).ok();
        }
        if let Some(kind) = [self.a.UTF8_STRING, self.a.PLAIN].into_iter().find(|t| has(*t)) {
            c.text = self.read(kind, super::TEXT_LIMIT).ok().and_then(|t| String::from_utf8(t).ok());
        }
        Ok((c, vec![]))
    }
    fn read(&mut self, kind: Atom, most: usize) -> Result<Vec<u8>> {
        let (window, property) = (self.window, self.a.LAMINAR_CLIPBOARD);
        self.x.delete_property(window, property)?;
        self.x.convert_selection(window, self.a.CLIPBOARD, kind, property, CURRENT_TIME)?;
        let answer = self.wait(|e| match e {
            Event::SelectionNotify(e) if e.requestor == window && e.target == kind => Some(e.property),
            _ => None,
        })?;
        ensure!(answer == property, "not given");
        let whole = self.x.get_property(true, window, property, AtomEnum::ANY, 0, most as u32 / 4 + 1)?.reply()?;
        ensure!(whole.bytes_after == 0, "too large");
        if whole.type_ != self.a.INCR {
            return Ok(whole.value);
        }
        // In parts: deleting one asks for the next, and an empty one ends it.
        let mut all = vec![];
        loop {
            self.wait(|e| match e {
                Event::PropertyNotify(e) if e.atom == property && e.state == Property::NEW_VALUE => Some(()),
                _ => None,
            })?;
            let part = self.x.get_property(true, window, property, AtomEnum::ANY, 0, u32::MAX / 4)?.reply()?;
            if part.value.is_empty() {
                return Ok(all);
            }
            all.extend(part.value);
            ensure!(all.len() <= most, "too large");
        }
    }
    /// The next event that `is` the right one. Others keep their turn.
    fn wait<T>(&mut self, is: impl Fn(&Event) -> Option<T>) -> Result<T> {
        self.x.flush()?;
        let begun = Instant::now();
        loop {
            while let Some(e) = self.x.poll_for_event()? {
                if let Some(t) = is(&e) {
                    return Ok(t);
                }
                self.later.push_back(e);
            }
            ensure!(begun.elapsed() < PATIENCE, "no answer");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    // What was copied there.

    fn woken(&mut self) -> Result<()> {
        loop {
            let Some(news) = self.news.lock().unwrap().pop_front() else { break };
            match news {
                News::Copied(theirs) => {
                    self.own(self.window)?;
                    self.clip.given(&theirs);
                    let promise = between::publish(&self.clip, &theirs);
                    self.have = Some(Theirs1 { promise, theirs, image: None, files: None });
                }
                News::Wanted(theirs) => {
                    let same = self.have.as_ref().is_some_and(|h| h.theirs.id == theirs.id);
                    let kind = if theirs.count > 0 { self.a.URIS } else { self.a.PNG };
                    if !same || self.fetch(kind, super::AHEAD_MOST)?.is_none_or(|c| !matches!(*c.lock().unwrap(), Coming::Waiting)) {
                        self.clip.ready(theirs.id);
                    }
                }
                // Text is here already, so it can stay.
                News::Gone => match &mut self.have {
                    Some(h) if h.theirs.text.is_some() => (h.theirs.image, h.theirs.count, h.promise) = (None, 0, None),
                    Some(_) => {
                        self.have = None;
                        self.own(NONE)?;
                    }
                    None => {}
                },
            }
        }
        let asked = std::mem::take(&mut self.asked);
        for (e, coming) in asked {
            self.give(e, coming)?;
        }
        Ok(())
    }
    fn own(&self, window: Window) -> Result<()> {
        Ok(self.x.set_selection_owner(window, self.a.CLIPBOARD, CURRENT_TIME)?.check()?)
    }
    fn asked(&mut self, e: SelectionRequestEvent) -> Result<()> {
        let a = self.a;
        let Some(have) = &mut self.have else { return self.answer(e, None) };
        let t = &have.theirs;
        let (image, files) = (t.image.is_some(), t.count > 0);
        if e.target == a.TARGETS {
            let mut all = vec![a.TARGETS];
            if t.text.is_some() {
                all.extend([a.UTF8_STRING, a.PLAIN]);
            }
            if image {
                all.push(a.PNG);
            }
            if files {
                all.extend([a.URIS, a.GNOME]);
            }
            if image || files {
                all.push(a.SECRET);
            }
            if have.promise.is_some() {
                all.push(a.COPY);
            }
            let bytes = all.iter().flat_map(|t| t.to_ne_bytes()).collect();
            return self.answer(e, Some((AtomEnum::ATOM.into(), bytes)));
        }
        if e.target == a.COPY && let Some(p) = &have.promise {
            let bytes = p.bytes.clone();
            return self.answer(e, Some((a.COPY, bytes)));
        }
        if e.target == a.SECRET && (image || files) {
            // So that a clipboard history doesn't fetch what nobody pasted,
            // and another session here doesn't pass it on, round and round.
            return self.answer(e, Some((a.SECRET, b"secret".to_vec())));
        }
        if let Some(text) = t.text.as_ref().filter(|_| [a.UTF8_STRING, a.PLAIN].contains(&e.target)) {
            let text = text.clone().into_bytes();
            return self.answer(e, Some((e.target, text)));
        }
        match self.fetch(e.target, u64::MAX)? {
            Some(coming) => self.give(e, coming),
            None => self.answer(e, None),
        }
    }
    /// The image or the files of what was copied there, on their way or here
    /// already. None if that isn't offered. Files of more than `most` bytes together
    /// fail, and the next who asks tries again.
    fn fetch(&mut self, target: Atom, most: u64) -> Result<Option<Shared<Coming>>> {
        let a = self.a;
        let Some(have) = &mut self.have else { return Ok(None) };
        let t = &have.theirs;
        let (clip, x, window, id) = (self.clip.clone(), self.x.clone(), self.window, t.id);
        let fetch = move |coming: &Shared<Coming>, get: Box<dyn FnOnce(&Clip) -> Result<Vec<u8>> + Send>| {
            let coming = coming.clone();
            std::thread::Builder::new().name("clipboard-paste".into()).spawn(move || {
                let got = get(&clip).map_or(Coming::Failed, Coming::Here);
                *coming.lock().unwrap() = got;
                clip.ready(id);
                let _ = poke(&x, window, a);
            })
        };
        Ok(if target == a.PNG && t.image.is_some() {
            if have.image.as_ref().is_none_or(failed) {
                let (coming, t) = (Arc::new(Mutex::new(Coming::Waiting)), t.clone());
                fetch(&coming, Box::new(move |clip| clip.image(&t)))?;
                have.image = Some(coming);
            }
            have.image.clone()
        } else if [a.URIS, a.GNOME].contains(&target) && t.count > 0 {
            if have.files.as_ref().is_none_or(failed) {
                let (coming, t) = (Arc::new(Mutex::new(Coming::Waiting)), t.clone());
                let get = move |clip: &Clip| {
                    ensure!(most == u64::MAX || clip.list(&t)?.iter().map(|e| e.size).sum::<u64>() <= most, "too large");
                    Ok(uris(&clip.save(&t, &super::folder(&place())?, |_, _| true)?))
                };
                fetch(&coming, Box::new(get))?;
                have.files = Some(coming);
            }
            have.files.clone()
        } else {
            None
        })
    }
    fn give(&mut self, e: SelectionRequestEvent, coming: Shared<Coming>) -> Result<()> {
        let got = match &*coming.lock().unwrap() {
            Coming::Waiting => None,
            Coming::Here(b) if e.target == self.a.GNOME => {
                Some(Some(gnome(b)))
            }
            Coming::Here(b) => Some(Some(b.clone())),
            Coming::Failed => Some(None),
        };
        match got {
            None => self.asked.push((e, coming)),
            Some(b) => self.answer(e, b.map(|b| (e.target, b)))?,
        }
        Ok(())
    }
    /// Give a paste what it asked for, or nothing.
    fn answer(&mut self, e: SelectionRequestEvent, given: Option<(Atom, Vec<u8>)>) -> Result<()> {
        let property = if e.property == NONE { e.target } else { e.property };
        let told = given.is_some();
        match given {
            Some((kind, data)) if data.len() > self.part_size() => {
                let events = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
                self.x.change_window_attributes(e.requestor, &events)?;
                let size = (data.len() as u32).to_ne_bytes();
                self.x.change_property(PropMode::REPLACE, e.requestor, property, self.a.INCR, 32, 1, &size)?;
                self.parts.push(Parts { to: e.requestor, property, kind, data, at: 0, since: Instant::now() });
            }
            Some((kind, data)) if kind == u32::from(AtomEnum::ATOM) => {
                let n = data.len() as u32 / 4;
                self.x.change_property(PropMode::REPLACE, e.requestor, property, kind, 32, n, &data)?;
            }
            Some((kind, data)) => {
                self.x.change_property8(PropMode::REPLACE, e.requestor, property, kind, &data)?;
            }
            None => {}
        }
        let done = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: e.time,
            requestor: e.requestor,
            selection: e.selection,
            target: e.target,
            property: if told { property } else { NONE },
        };
        self.x.send_event(false, e.requestor, EventMask::NO_EVENT, done)?;
        Ok(())
    }
    fn part_size(&self) -> usize {
        PART.min(self.x.maximum_request_bytes() - 1024)
    }
    fn part(&mut self, e: PropertyNotifyEvent) -> Result<()> {
        let Some(i) = self.parts.iter().position(|p| p.to == e.window && p.property == e.atom) else {
            return Ok(());
        };
        let most = self.part_size();
        let p = &mut self.parts[i];
        let end = p.data.len().min(p.at + most);
        self.x.change_property8(PropMode::REPLACE, p.to, p.property, p.kind, &p.data[p.at..end])?;
        if p.at == end {
            self.parts.remove(i);
        } else {
            (p.at, p.since) = (end, Instant::now());
        }
        Ok(())
    }
}
fn failed(c: &Shared<Coming>) -> bool {
    matches!(*c.lock().unwrap(), Coming::Failed)
}
/// The same list of files as GNOME's file manager takes it.
pub(super) fn gnome(uris: &[u8]) -> Vec<u8> {
    [b"copy\n", String::from_utf8_lossy(uris).trim_end().replace("\r\n", "\n").as_bytes()].concat()
}
/// Where files wait to be pasted: on disk, in the person's own folder.
pub(super) fn place() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let cache = cache.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")));
    cache.unwrap_or_else(std::env::temp_dir).join("laminar")
}
pub(super) fn uris(paths: &[PathBuf]) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::new();
    for p in paths {
        out += "file://";
        for b in p.as_os_str().as_bytes() {
            match b {
                b'/' | b'.' | b'-' | b'_' | b'~' => out.push(*b as char),
                b if b.is_ascii_alphanumeric() => out.push(*b as char),
                b => out += &format!("%{b:02X}"),
            }
        }
        out += "\r\n";
    }
    out.into_bytes()
}
pub(super) fn paths(uris: &[u8]) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    String::from_utf8_lossy(uris)
        .lines()
        .filter_map(|l| l.trim().strip_prefix("file://"))
        // Another computer's name can stand before the path; none is ours.
        .map(|l| l.strip_prefix("localhost").unwrap_or(l))
        .filter(|l| l.starts_with('/'))
        .map(|l| {
            let (mut out, b) = (vec![], l.as_bytes());
            let mut i = 0;
            while i < b.len() {
                let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten();
                let byte = hex.and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
                out.push(byte.unwrap_or(b[i]));
                i += if byte.is_some() { 3 } else { 1 };
            }
            PathBuf::from(std::ffi::OsString::from_vec(out))
        })
        .collect()
}

#[test]
fn names_survive_as_addresses() {
    let all = [PathBuf::from("/home/me/Grüße 100%.txt"), PathBuf::from("/a/b c#?.png")];
    assert_eq!(paths(&uris(&all)), all);
    assert_eq!(paths(b"# a note\r\nhttps://example.com/\r\nfile://localhost/x%2\n"), [PathBuf::from("/x%2")]);
}
