//! Wayland clipboard. A host opens its own connection for data control, or
//! uses the desktop portal. A viewer can also use its window's connection
//! beside SDL, with a queue of its own, while the window has the keyboard.
mod portal;
use super::{
    between, Clip, Copied, IMAGE_LIMIT, News, Theirs,
    x11::{PATIENCE, gnome, paths, place, uris},
};
use anyhow::{Context, Result, ensure};
use std::{
    ffi::c_void,
    fs::File,
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Write},
    os::fd::{AsFd, AsRawFd, OwnedFd},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
    backend::Backend,
    event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_callback::WlCallback,
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::WlDataDeviceManager,
        wl_data_offer::{self, WlDataOffer},
        wl_data_source::{self, WlDataSource},
        wl_keyboard::{self, WlKeyboard},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
    },
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};

const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
const PNG: &str = "image/png";
const URIS: &str = "text/uri-list";
const GNOME: &str = "x-special/gnome-copied-files";
/// KDE's mark for passwords, see x11.rs.
const SECRET: &str = "x-kde-passwordManagerHint";

/// The Wayland connection, until `end`.
static OPEN: Mutex<Option<Open>> = Mutex::new(None);
/// `end` was called: nothing is waited for any more.
static ENDS: AtomicBool = AtomicBool::new(false);
struct Open {
    connection: Connection,
    queue: QueueHandle<Board>,
    thread: std::thread::JoinHandle<()>,
}
impl Open {
    /// The answer to this wakes the clipboard's thread.
    fn wake(&self) {
        self.connection.display().sync(&self.queue, ());
        let _ = self.connection.flush();
    }
}

/// What can be pasted here.
#[derive(Clone)]
enum Offer {
    Window(WlDataOffer),
    Managed(ExtDataControlOfferV1),
}
type Kinds = Mutex<Vec<String>>;
impl Offer {
    fn kinds(&self) -> Vec<String> {
        let kinds = match self {
            Self::Window(o) => o.data::<Kinds>(),
            Self::Managed(o) => o.data::<Kinds>(),
        };
        kinds.map(|k| k.lock().unwrap().clone()).unwrap_or_default()
    }
    fn receive(&self, kind: &str, to: &OwnedFd) {
        match self {
            Self::Window(o) => o.receive(kind.into(), to.as_fd()),
            Self::Managed(o) => o.receive(kind.into(), to.as_fd()),
        }
    }
    fn destroy(&self) {
        match self {
            Self::Window(o) => o.destroy(),
            Self::Managed(o) => o.destroy(),
        }
    }
}

/// A read belongs to this offer alone. In particular a late answer to a
/// password check must never let us read a newer offer without its mark.
enum Job {
    News(News),
    Read(u64, Option<u32>, &'static str, mpsc::Sender<OwnedFd>),
    Copied(u64, Option<u32>, (Copied, Vec<u8>), u64),
    Done(u32, bool),
}
#[derive(Clone)]
struct Post {
    send: mpsc::Sender<Job>,
    portal: bool,
}
impl Post {
    fn post(&self, job: Job) -> bool {
        if self.send.send(job).is_err() {
            return false;
        }
        if !self.portal
            && let Some(open) = &*OPEN.lock().unwrap()
        {
            open.wake();
        }
        true
    }
}
struct Share {
    clip: Clip,
    host: bool,
    post: Post,
    jobs: mpsc::Receiver<Job>,
    change: u64,
    last: Option<u64>,
    given: Option<Arc<Given>>,
}
impl Share {
    fn new(clip: Clip, host: bool, portal: bool) -> Result<Self> {
        let (send, jobs) = mpsc::channel();
        let post = Post { send, portal };
        if host {
            clip.fetches();
        }
        let share = Self {
            clip: clip.clone(),
            host,
            post: post.clone(),
            jobs,
            change: 0,
            last: None,
            given: None,
        };
        std::thread::Builder::new().name("clipboard-news".into()).spawn(move || {
            loop {
                if let Some(n) = clip.next(Duration::from_secs(1)) {
                    if !post.post(Job::News(n)) {
                        break;
                    }
                } else if Arc::strong_count(&clip.0) == 1 {
                    break;
                }
            }
        })?;
        Ok(share)
    }
    fn session(&self) -> Option<u32> {
        let s = self.clip.state();
        s.open.map(|_| s.session)
    }
    fn selected(&mut self, kinds: Vec<String>) {
        self.change += 1;
        let session = if self.host {
            let mut s = self.clip.state();
            if s.open.is_none() {
                return;
            }
            // Drop any paste keys waiting for the previous owner now,
            // even if the new owner never answers.
            (s.given, s.wanted) = (None, None);
            Some(s.session)
        } else {
            None
        };
        let (change, post) = (self.change, self.post.clone());
        let _ = std::thread::Builder::new().name("clipboard-read".into()).spawn(move || {
            let c = read_all(&kinds, |kind| {
                let (tx, rx) = mpsc::channel();
                ensure!(post.post(Job::Read(change, session, kind, tx)), "closed");
                Ok(rx.recv_timeout(PATIENCE)?)
            })
            .unwrap_or_default();
            let mut h = DefaultHasher::new();
            (&c.0.text, &c.0.image, &c.0.files, &c.1).hash(&mut h);
            post.post(Job::Copied(change, session, c, h.finish()));
        });
    }
    fn copied(&mut self, change: u64, session: Option<u32>, c: (Copied, Vec<u8>), hash: u64) -> bool {
        // A window also hears the same offer whenever the keyboard comes back.
        if self.change != change || !self.host && self.last.replace(hash) == Some(hash) {
            return false;
        }
        self.clip.local(c, session);
        true
    }
    fn give(&mut self, t: Theirs) -> Arc<Given> {
        self.change += 1;
        self.last = None;
        let g = Arc::new(Given {
            clip: self.clip.clone(),
            promise: between::publish(&self.clip, &t),
            theirs: t,
            image: Mutex::default(),
            files: Mutex::default(),
        });
        self.given = Some(g.clone());
        g
    }
    fn wanted(&self, t: Theirs) {
        if let Some(g) = &self.given
            && g.theirs.id == t.id
        {
            let g = g.clone();
            if std::thread::Builder::new()
                .name("clipboard-fetch".into())
                .spawn(move || {
                    let _ = g.data(if t.count > 0 { URIS } else { PNG }, super::AHEAD_MOST);
                    g.clip.ready(t.id);
                })
                .is_ok()
            {
                return;
            }
        }
        self.clip.ready(t.id);
    }
}

fn read_all(kinds: &[String], mut request: impl FnMut(&'static str) -> Result<OwnedFd>) -> Result<(Copied, Vec<u8>)> {
    let has = |k: &str| kinds.iter().any(|t| t == k);
    let mut read = |kind, most| -> Result<Vec<u8>> {
        let mut from = File::from(request(kind)?);
        let (mut all, mut part) = (vec![], vec![0; 64 << 10]);
        loop {
            wait(&from, libc::POLLIN)?;
            let n = from.read(&mut part)?;
            if n == 0 {
                return Ok(all);
            }
            ensure!(all.len() + n <= most, "too large");
            all.extend(&part[..n]);
        }
    };
    let mut c = Copied::default();
    if has(between::FORMAT) {
        ensure!(has(SECRET) && read(SECRET, 64)? == b"secret", "unmarked promise");
        return Ok((c, read(between::FORMAT, between::MOST)?));
    }
    if has(SECRET) && super::secret(&read(SECRET, 64)?) {
        return Ok((c, vec![]));
    }
    if has(URIS) || has(GNOME) {
        c.files = paths(&read(if has(URIS) { URIS } else { GNOME }, super::TEXT_LIMIT)?);
        if !c.files.is_empty() {
            return Ok((c, vec![]));
        }
    }
    if has(PNG) {
        c.image = read(PNG, IMAGE_LIMIT).ok();
    }
    if let Some(kind) = TEXT.into_iter().find(|k| has(k)) {
        c.text = read(kind, super::TEXT_LIMIT).ok().and_then(|t| String::from_utf8(t).ok());
    }
    Ok((c, vec![]))
}
fn wait(file: &File, events: i16) -> Result<()> {
    let mut fd = libc::pollfd { fd: file.as_raw_fd(), events, revents: 0 };
    let begun = Instant::now();
    while begun.elapsed() < PATIENCE && !ENDS.load(Ordering::Acquire) {
        if unsafe { libc::poll(&mut fd, 1, 50) } > 0 {
            return Ok(());
        }
    }
    anyhow::bail!("no answer")
}

/// The same promise to a file manager, a clipboard history and the paste keys.
struct Given {
    promise: Option<Arc<between::Published>>,
    clip: Clip,
    theirs: Theirs,
    image: Mutex<Option<Arc<[u8]>>>,
    files: Mutex<Option<Arc<[u8]>>>,
}
impl Given {
    fn kinds(&self) -> Vec<&'static str> {
        let t = &self.theirs;
        let mut kinds = vec![];
        if t.text.is_some() {
            kinds.extend(TEXT);
        }
        if t.image.is_some() {
            kinds.push(PNG);
        }
        if t.count > 0 {
            kinds.extend([URIS, GNOME]);
        }
        if t.image.is_some() || t.count > 0 {
            kinds.push(SECRET);
        }
        if self.promise.is_some() {
            kinds.push(between::FORMAT);
        }
        kinds
    }
    fn data(&self, kind: &str, most: u64) -> Result<Arc<[u8]>> {
        let (clip, t) = (&self.clip, &self.theirs);
        let once = |f: &Mutex<Option<Arc<[u8]>>>,
                    get: &dyn Fn() -> Result<Vec<u8>>|
         -> Result<Arc<[u8]>> {
            let mut f = f.lock().unwrap();
            if f.is_none() {
                *f = Some(get()?.into());
            }
            Ok(f.clone().unwrap())
        };
        Ok(match kind {
            PNG if t.image.is_some() => once(&self.image, &|| clip.image(t))?,
            URIS | GNOME if t.count > 0 => {
                let list = once(&self.files, &|| {
                    Ok(uris(&clip.save(t, &super::folder(&place())?, |_, total| total <= most)?))
                })?;
                if kind == GNOME { gnome(&list).into() } else { list }
            }
            between::FORMAT => self.promise.as_ref().context("no promise")?.bytes.as_slice().into(),
            SECRET => b"secret".as_slice().into(),
            k if TEXT.contains(&k) => t.text.as_ref().context("no text")?.as_bytes().into(),
            _ => Arc::default(),
        })
    }
    fn paste(self: &Arc<Self>, kind: String, to: OwnedFd, done: impl FnOnce(bool) + Send + 'static) {
        let g = self.clone();
        let _ = std::thread::Builder::new().name("clipboard-paste".into()).spawn(move || {
            let give = move || -> Result<()> {
                let mut to = File::from(to);
                let data = g.data(&kind, u64::MAX)?;
                for part in data.chunks(4096) {
                    wait(&to, libc::POLLOUT)?;
                    to.write_all(part)?;
                }
                Ok(())
            };
            done(give().is_ok());
        });
    }
}

enum Device {
    Window(WlDataDeviceManager, WlDataDevice),
    Managed(ExtDataControlManagerV1, ExtDataControlDeviceV1),
}
struct Board {
    share: Share,
    device: Device,
    keyboard: Option<WlKeyboard>,
    serial: Option<u32>,
    waiting: Option<Theirs>,
    offer: Option<Offer>,
    own: String,
}

pub fn host(clip: Clip) -> Result<()> {
    start(clip, Connection::connect_to_env()?, true)
}
/// # Safety
/// The viewer keeps its window's display open until `end`.
pub unsafe fn watch(clip: Clip, display: *mut c_void) -> Result<()> {
    start(
        clip,
        Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) }),
        false,
    )
}
fn start(clip: Clip, connection: Connection, host: bool) -> Result<()> {
    let (globals, mut queue) = registry_queue_init::<Board>(&connection)?;
    let q = queue.handle();
    let seat: WlSeat = globals.bind(&q, 1..=5, ())?;
    let device = match globals.bind::<ExtDataControlManagerV1, _, _>(&q, 1..=1, ()) {
        Ok(m) => Device::Managed(m.clone(), m.get_data_device(&seat, &q, ())),
        Err(_) if !host => {
            let m: WlDataDeviceManager = globals.bind(&q, 1..=3, ())?;
            Device::Window(m.clone(), m.get_data_device(&seat, &q, ()))
        }
        Err(e) => return Err(e.into()),
    };
    let mut board = Board {
        share: Share::new(clip, host, false)?,
        device,
        keyboard: None,
        serial: None,
        waiting: None,
        offer: None,
        own: format!("application/x-laminar-{:016x}", rand::random::<u64>()),
    };
    if host {
        queue.roundtrip(&mut board)?;
    }
    let mut open = OPEN.lock().unwrap();
    let thread = std::thread::Builder::new().name("clipboard".into()).spawn(move || {
        while OPEN.lock().unwrap().is_some() {
            if let Err(e) = queue.blocking_dispatch(&mut board) {
                eprintln!("clipboard off: {e}");
                return;
            }
        }
    })?;
    *open = Some(Open { connection, queue: q, thread });
    Ok(())
}
/// Before the window's connection closes. False if the desktop doesn't answer:
/// the thread still uses the connection then, so it may not be closed.
pub fn end() -> bool {
    ENDS.store(true, Ordering::Release);
    let mut open = OPEN.lock().unwrap();
    let Some(o) = open.take() else { return true };
    o.wake();
    drop(open);
    let begun = Instant::now();
    while !o.thread.is_finished() && begun.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(Duration::from_millis(1));
    }
    o.thread.is_finished()
}
impl Board {
    fn selected(&mut self, offer: Option<Offer>) {
        if let Some(old) = std::mem::replace(&mut self.offer, offer) {
            old.destroy();
        }
        let Some(offer) = &self.offer else {
            self.share.change += 1;
            return;
        };
        let kinds = offer.kinds();
        if !kinds.contains(&self.own) {
            self.share.selected(kinds);
        }
    }
    fn woken(&mut self, q: &QueueHandle<Self>) {
        while let Ok(job) = self.share.jobs.try_recv() {
            match job {
                Job::Read(change, session, kind, tx) => {
                    if self.share.change == change
                        && (!self.share.host || self.share.session() == session)
                        && let Some(o) = &self.offer
                        && let Ok((from, to)) = std::io::pipe()
                    {
                        o.receive(kind, &to.into());
                        let _ = tx.send(from.into());
                    }
                }
                Job::Copied(change, session, c, hash) => {
                    if self.share.copied(change, session, c, hash) {
                        self.waiting = None;
                    }
                }
                Job::News(News::Copied(t)) => {
                    self.waiting = Some(t);
                    self.offer_theirs(q);
                }
                Job::News(News::Wanted(t)) => self.share.wanted(t),
                Job::News(News::Gone) => {
                    // Text is here already. A window may still be waiting for the keyboard.
                    if self.share.given.as_ref().is_some_and(|g| g.theirs.text.is_none()) {
                        self.share.given = None;
                        match &self.device {
                            Device::Managed(_, d) => d.set_selection(None),
                            Device::Window(_, d) => {
                                if let Some(serial) = self.serial {
                                    d.set_selection(None, serial)
                                }
                            }
                        }
                    }
                }
                Job::Done(..) => unreachable!(),
            }
        }
    }
    fn offer_theirs(&mut self, q: &QueueHandle<Self>) {
        if matches!(self.device, Device::Window(..)) && self.serial.is_none() {
            return;
        }
        let Some(mut t) = self.waiting.take() else { return };
        if self.share.session() != Some(t.session) {
            if t.text.is_none() {
                return;
            }
            (t.image, t.count) = (None, 0);
        }
        let g = self.share.give(t);
        let kinds = g.kinds().into_iter().chain([self.own.as_str()]);
        match &self.device {
            Device::Managed(m, d) => {
                let s = m.create_data_source(q, g.clone());
                for kind in kinds {
                    s.offer(kind.into());
                }
                d.set_selection(Some(&s));
            }
            Device::Window(m, d) => {
                let s = m.create_data_source(q, g.clone());
                for kind in kinds {
                    s.offer(kind.into());
                }
                d.set_selection(Some(&s), self.serial.unwrap());
            }
        }
        self.share.clip.given(&g.theirs);
    }
}
impl Dispatch<WlDataDevice, ()> for Board {
    fn event(b: &mut Self, _: &WlDataDevice, e: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // What is dragged over the window is SDL's. Its offers aren't
        // destroyed here: some desktops would end the drag.
        if let wl_data_device::Event::Selection { id } = e {
            b.selected(id.map(Offer::Window));
        }
    }
    event_created_child!(Board, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Mutex::default()),
    ]);
}
impl Dispatch<WlDataOffer, Kinds> for Board {
    fn event(_: &mut Self, _: &WlDataOffer, e: wl_data_offer::Event, kinds: &Kinds, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_data_offer::Event::Offer { mime_type } = e {
            kinds.lock().unwrap().push(mime_type);
        }
    }
}
impl Dispatch<ExtDataControlDeviceV1, ()> for Board {
    fn event(b: &mut Self, device: &ExtDataControlDeviceV1, e: ext_data_control_device_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            ext_data_control_device_v1::Event::Selection { id } => {
                b.selected(id.map(Offer::Managed))
            }
            // What a middle click pastes stays here.
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                offer.destroy()
            }
            ext_data_control_device_v1::Event::Finished => {
                device.destroy();
                b.selected(None);
            }
            _ => {}
        }
    }
    event_created_child!(Board, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, Mutex::default()),
    ]);
}
impl Dispatch<ExtDataControlOfferV1, Kinds> for Board {
    fn event(_: &mut Self, _: &ExtDataControlOfferV1, e: ext_data_control_offer_v1::Event, kinds: &Kinds, _: &Connection, _: &QueueHandle<Self>) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = e {
            kinds.lock().unwrap().push(mime_type);
        }
    }
}

macro_rules! source {
    ($source:ty, $protocol:ident) => {
        impl Dispatch<$source, Arc<Given>> for Board {
            fn event(b: &mut Self, s: &$source, e: $protocol::Event, g: &Arc<Given>, _: &Connection, _: &QueueHandle<Self>) {
                let current = b.share.given.as_ref().is_some_and(|now| Arc::ptr_eq(g, now));
                match e {
                    $protocol::Event::Send { mime_type, fd }
                        if current && (TEXT.contains(&mime_type.as_str()) || b.share.session() == Some(g.theirs.session)) =>
                    {
                        g.paste(mime_type, fd, |_| {})
                    }
                    $protocol::Event::Cancelled => {
                        if current {
                            b.share.given = None;
                            b.share.last = None;
                        }
                        s.destroy();
                    }
                    _ => {}
                }
            }
        }
    };
}
source!(WlDataSource, wl_data_source);
source!(ExtDataControlSourceV1, ext_data_control_source_v1);
impl Dispatch<WlKeyboard, ()> for Board {
    fn event(b: &mut Self, _: &WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, q: &QueueHandle<Self>) {
        match e {
            wl_keyboard::Event::Enter { serial, .. } => {
                b.serial = Some(serial);
                b.offer_theirs(q);
            }
            wl_keyboard::Event::Key { serial, .. } => b.serial = Some(serial),
            wl_keyboard::Event::Leave { .. } => b.serial = None,
            _ => {}
        }
    }
}
impl Dispatch<WlSeat, ()> for Board {
    fn event(b: &mut Self, seat: &WlSeat, e: wl_seat::Event, _: &(), _: &Connection, q: &QueueHandle<Self>) {
        if matches!(b.device, Device::Managed(..)) {
            return;
        }
        let wl_seat::Event::Capabilities { capabilities: WEnum::Value(has) } = e else { return };
        if !has.contains(wl_seat::Capability::Keyboard) {
            (b.keyboard, b.serial) = (None, None);
        } else if b.keyboard.is_none() {
            b.keyboard = Some(seat.get_keyboard(q, ()));
        }
    }
}
impl Dispatch<WlCallback, ()> for Board {
    fn event(b: &mut Self, _: &WlCallback, _: <WlCallback as Proxy>::Event, _: &(), _: &Connection, q: &QueueHandle<Self>) {
        b.woken(q);
    }
}
impl Dispatch<WlRegistry, GlobalListContents> for Board {
    fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {
    }
}
wayland_client::delegate_noop!(Board: ignore WlDataDeviceManager);
wayland_client::delegate_noop!(Board: ignore ExtDataControlManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_contents_before_a_readable_password_mark() {
        for mark in [None, Some(&b""[..]), Some(b"secret")] {
            let (c, _) = read_all(&[PNG.into(), TEXT[0].into(), SECRET.into()], |kind| {
                assert_eq!(kind, SECRET);
                let (from, mut to) = std::io::pipe()?;
                to.write_all(mark.context("refused")?)?;
                Ok(from.into())
            })
            .unwrap_or_default();
            assert!(c.text.is_none() && c.image.is_none() && c.files.is_empty());
        }
    }

    #[test]
    fn a_stuck_owner_cannot_hold_up_the_next_or_cross_sessions() {
        let clip = Clip::default();
        let mut share = Share::new(clip.clone(), true, true).unwrap();
        let select = |s: &mut Share| s.selected(vec![TEXT[0].into()]);
        select(&mut share);
        assert_eq!(share.jobs.try_recv().err(), Some(mpsc::TryRecvError::Empty));
        clip.open(1, true, true);
        let give = |s: &mut Share| {
            select(s);
            let Ok(Job::Read(_, _, _, tx)) = s.jobs.recv_timeout(PATIENCE / 2) else {
                panic!("no read")
            };
            let (from, to) = std::io::pipe().unwrap();
            tx.send(from.into()).unwrap();
            to
        };
        let _stuck = give(&mut share);
        give(&mut share).write_all(b"later").unwrap();
        let Ok(Job::Copied(id, session, c, hash)) = share.jobs.recv_timeout(PATIENCE / 2) else {
            panic!("still waiting")
        };
        assert_eq!(c.0.text.as_deref(), Some("later"));
        clip.open(1, false, true);
        clip.open(2, true, true);
        share.copied(id, session, c, hash);
        assert!(clip.message(1024).unwrap().is_none());
    }
}
