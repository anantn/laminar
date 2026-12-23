//! The clipboard of a Wayland desktop, for the Linux viewer. Only a program
//! whose window has the keyboard may read or set it there, so this uses the
//! viewer's own connection, beside SDL, with a queue and a thread of its own.
//! While another window has the keyboard, what the host copied waits.
//! Hyprland tells only a program's first data device what was copied, and that is
//! SDL's: there nothing goes to the host yet.
use super::{
    Clip, Copied, IMAGE_LIMIT, News, Theirs,
    x11::{PATIENCE, gnome, paths, place, uris},
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::VecDeque,
    ffi::c_void,
    fs::File,
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Write},
    os::fd::{AsFd, AsRawFd, OwnedFd},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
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

const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
const PNG: &str = "image/png";
const URIS: &str = "text/uri-list";
const GNOME: &str = "x-special/gnome-copied-files";
/// KDE's mark for passwords, see x11.rs.
const SECRET: &str = "x-kde-passwordManagerHint";

/// The viewer's connection, until `end`.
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

type Fetched = Arc<Mutex<Option<Vec<u8>>>>;
/// What the host copied, while it is this desktop's clipboard.
struct Given {
    source: WlDataSource,
    theirs: Theirs,
    /// Fetched when somebody pastes it, and once.
    image: Fetched,
    files: Fetched,
}
struct Board {
    clip: Clip,
    connection: Connection,
    manager: WlDataDeviceManager,
    device: WlDataDevice,
    keyboard: Option<WlKeyboard>,
    /// Of the last event that the keyboard brought, while it is here.
    serial: Option<u32>,
    news: Arc<Mutex<VecDeque<News>>>,
    given: Option<Given>,
    /// It comes onto the clipboard when the keyboard is back.
    waiting: Option<Theirs>,
    /// The offer that is the clipboard now, and what was in it.
    offer: Option<WlDataOffer>,
    last: Option<u64>,
    /// Says that an offer is this program's own. By chance, as programs in
    /// sandboxes can have the same process id.
    own: String,
}

/// Share the desktop's clipboard through `clip`, until `end`.
///
/// # Safety
/// `display` is the window's `wl_display`, which stays open until `end`.
pub unsafe fn watch(clip: Clip, display: *mut c_void) -> Result<()> {
    let connection = Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) });
    let (globals, mut queue) = registry_queue_init::<Board>(&connection)?;
    let q = queue.handle();
    let seat: WlSeat = globals.bind(&q, 1..=5, ())?;
    let manager: WlDataDeviceManager = globals.bind(&q, 1..=3, ())?;
    let device = manager.get_data_device(&seat, &q, ());
    let news = Arc::new(Mutex::new(VecDeque::new()));
    let mut board = Board {
        clip: clip.clone(),
        connection: connection.clone(),
        manager,
        device,
        keyboard: None,
        serial: None,
        news: news.clone(),
        given: None,
        waiting: None,
        offer: None,
        last: None,
        own: format!("application/x-laminar-{:016x}", rand::random::<u64>()),
    };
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
    drop(open);
    std::thread::Builder::new().name("clipboard-news".into()).spawn(move || {
        loop {
            let Some(n) = clip.next(std::time::Duration::from_secs(60)) else { continue };
            news.lock().unwrap().push_back(n);
            match &*OPEN.lock().unwrap() {
                Some(o) => o.wake(),
                None => return,
            }
        }
    })?;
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
    // What is copied here.

    fn copied(&mut self, offer: &WlDataOffer) {
        let kinds = kinds(offer);
        if kinds.contains(&self.own) {
            return;
        }
        // It closed, or never answered.
        let c = self.read_all(offer, &kinds).unwrap_or_default();
        let mut h = DefaultHasher::new();
        (&c.text, &c.image, &c.files).hash(&mut h);
        // The desktop also says it whenever the window gets the keyboard back.
        if self.last.replace(h.finish()) != Some(h.finish()) {
            self.waiting = None;
            self.clip.copied(c);
        }
    }
    fn read_all(&self, offer: &WlDataOffer, kinds: &[String]) -> Result<Copied> {
        let has = |k: &str| kinds.iter().any(|t| t == k);
        let until = Instant::now() + PATIENCE;
        let read = |k: &str, most| self.read(offer, k, most, until);
        let mut c = Copied::default();
        if has(SECRET) && super::secret(&read(SECRET, 64)?) {
            return Ok(c);
        }
        if has(URIS) {
            c.files = paths(&read(URIS, super::TEXT_LIMIT)?);
            if !c.files.is_empty() {
                return Ok(c);
            }
        }
        if has(PNG) {
            c.image = read(PNG, IMAGE_LIMIT).ok();
        }
        if let Some(kind) = TEXT.into_iter().find(|k| has(k)) {
            c.text = read(kind, super::TEXT_LIMIT).ok().and_then(|t| String::from_utf8(t).ok());
        }
        Ok(c)
    }
    fn read(&self, offer: &WlDataOffer, kind: &str, most: usize, until: Instant) -> Result<Vec<u8>> {
        let (from, to) = std::io::pipe()?;
        offer.receive(kind.into(), to.as_fd());
        self.connection.flush()?;
        drop(to);
        let mut from = File::from(OwnedFd::from(from));
        let (mut all, mut part) = (vec![], vec![0; 64 << 10]);
        loop {
            ensure!(Instant::now() < until && !ENDS.load(Ordering::Acquire), "no answer");
            let mut fd = libc::pollfd { fd: from.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut fd, 1, 50) } <= 0 {
                continue;
            }
            let n = from.read(&mut part)?;
            if n == 0 {
                return Ok(all);
            }
            all.extend(&part[..n]);
            ensure!(all.len() <= most, "too large");
        }
    }

    // What was copied there.

    fn woken(&mut self, q: &QueueHandle<Self>) {
        loop {
            let Some(news) = self.news.lock().unwrap().pop_front() else { break };
            match news {
                News::Copied(theirs) => {
                    self.waiting = Some(theirs);
                    self.offer_theirs(q);
                }
                News::Wanted(_) => {}
                // Text is here already, so it can stay.
                News::Gone => {
                    self.waiting = self.waiting.take().and_then(text_only);
                    let Some(g) = self.given.take() else { continue };
                    match text_only(g.theirs.clone()) {
                        Some(theirs) => self.given = Some(Given { theirs, ..g }),
                        None => {
                            if let Some(serial) = self.serial {
                                self.device.set_selection(None, serial);
                            }
                            g.source.destroy();
                        }
                    }
                }
            }
        }
    }
    fn offer_theirs(&mut self, q: &QueueHandle<Self>) {
        let Some(serial) = self.serial else { return };
        let Some(theirs) = self.waiting.take() else { return };
        let source = self.manager.create_data_source(q, ());
        let (image, files) = (theirs.image.is_some(), theirs.count > 0);
        let text = TEXT.iter().filter(|_| theirs.text.is_some());
        let rest = [(PNG, image), (URIS, files), (GNOME, files), (SECRET, image || files)];
        let rest = rest.iter().filter(|(_, has)| *has).map(|(k, _)| k);
        for kind in text.chain(rest) {
            source.offer((*kind).into());
        }
        source.offer(self.own.clone());
        self.device.set_selection(Some(&source), serial);
        self.clip.given(&theirs);
        self.given = Some(Given { source, theirs, image: Arc::default(), files: Arc::default() });
    }
    /// Somebody pastes it. On a thread of its own: images and files come from the host only now.
    fn paste(&self, source: &WlDataSource, kind: String, to: OwnedFd) {
        let Some(g) = self.given.as_ref().filter(|g| g.source == *source) else { return };
        let (clip, theirs) = (self.clip.clone(), g.theirs.clone());
        let (image, files) = (g.image.clone(), g.files.clone());
        let give = move || -> Result<()> {
            let once = |f: &Fetched, get: &dyn Fn() -> Result<Vec<u8>>| -> Result<Vec<u8>> {
                let mut f = f.lock().unwrap();
                if f.is_none() {
                    *f = Some(get()?);
                }
                Ok(f.clone().unwrap())
            };
            let data = match kind.as_str() {
                PNG => once(&image, &|| clip.image(&theirs))?,
                URIS | GNOME => {
                    let list = once(&files, &|| {
                        Ok(uris(&clip.save(&theirs, &super::folder(&place())?, |_, _| true)?))
                    })?;
                    if kind == GNOME { gnome(&list) } else { list }
                }
                // So that a clipboard history doesn't fetch what nobody pasted.
                SECRET => b"secret".to_vec(),
                k if TEXT.contains(&k) => theirs.text.context("no text")?.into_bytes(),
                _ => vec![],
            };
            Ok(File::from(to).write_all(&data)?)
        };
        let _ = std::thread::Builder::new().name("clipboard-paste".into()).spawn(give);
    }
}
/// What stays when the images and files of a copy can't be fetched any more.
fn text_only(t: Theirs) -> Option<Theirs> {
    t.text.is_some().then(|| Theirs { image: None, count: 0, ..t })
}
fn kinds(offer: &WlDataOffer) -> Vec<String> {
    offer.data::<Mutex<Vec<String>>>().map(|k| k.lock().unwrap().clone()).unwrap_or_default()
}

impl Dispatch<WlDataDevice, ()> for Board {
    fn event(b: &mut Self, _: &WlDataDevice, e: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // What is dragged over the window is SDL's. Its offers aren't
        // destroyed here: some desktops would end the drag.
        if let wl_data_device::Event::Selection { id } = e {
            if let Some(old) = std::mem::replace(&mut b.offer, id.clone()) {
                old.destroy();
            }
            if let Some(offer) = id {
                b.copied(&offer);
            }
        }
    }
    event_created_child!(Board, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Mutex::default()),
    ]);
}
impl Dispatch<WlDataOffer, Mutex<Vec<String>>> for Board {
    fn event(
        _: &mut Self,
        _: &WlDataOffer,
        e: wl_data_offer::Event,
        kinds: &Mutex<Vec<String>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = e {
            kinds.lock().unwrap().push(mime_type);
        }
    }
}
impl Dispatch<WlDataSource, ()> for Board {
    fn event(b: &mut Self, s: &WlDataSource, e: wl_data_source::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wl_data_source::Event::Send { mime_type, fd } => b.paste(s, mime_type, fd),
            // Something else was copied. The same as before it is new again.
            wl_data_source::Event::Cancelled => {
                if b.given.as_ref().is_some_and(|g| g.source == *s) {
                    (b.given, b.last) = (None, None);
                }
                s.destroy();
            }
            _ => {}
        }
    }
}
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
        let wl_seat::Event::Capabilities { capabilities: WEnum::Value(has) } = e else { return };
        if !has.contains(wl_seat::Capability::Keyboard) {
            (b.keyboard, b.serial) = (None, None);
        } else if b.keyboard.is_none() {
            b.keyboard = Some(seat.get_keyboard(q, ()));
        }
    }
}
impl Dispatch<WlCallback, ()> for Board {
    fn event(
        b: &mut Self,
        _: &WlCallback,
        _: <WlCallback as Proxy>::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        b.woken(q);
    }
}
impl Dispatch<WlRegistry, GlobalListContents> for Board {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
wayland_client::delegate_noop!(Board: ignore WlDataDeviceManager);
