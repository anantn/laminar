//! The Mac's clipboard, for the host and the viewer, on a thread of its own.
//! macOS tells nobody when something is copied, so it is asked four times a
//! second. An image and files are promises: they cross when a program pastes.
use super::{Clip, Copied, IMAGE_LIMIT, News, Relay, TEXT_LIMIT, Theirs};
use anyhow::{Context, Result};
use objc2::{
    AnyThread, ClassType, DefinedClass, define_class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::{
    path::PathBuf,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

const OFTEN: Duration = Duration::from_millis(250);

/// What a program pastes, once somebody asked for it.
enum Coming<T> {
    Unasked,
    Waiting,
    Here(T),
}
struct Pasted {
    clip: Clip,
    theirs: Theirs,
    image: Arc<Mutex<Coming<Arc<[u8]>>>>,
    files: Mutex<Coming<(Vec<PathBuf>, tempfile::TempDir)>>,
}
impl Pasted {
    fn relay(&self) -> Relay {
        let (clip, image) = (Arc::downgrade(&self.clip.0), self.image.clone());
        let mut t = self.theirs.clone();
        t.text = None;
        Relay {
            peer: self.clip.state().peer,
            offer: t.promise(),
            read: Box::new(move |want, active| {
                if want.what == super::What::Image
                    && let Coming::Here(bytes) = &*image.lock().unwrap_or_else(|e| e.into_inner())
                {
                    return Ok(Box::new(std::io::Cursor::new(bytes.clone())));
                }
                let clip = Clip(clip.upgrade().context(super::ENDED)?);
                Ok(Box::new(clip.onward(&t, want, move || active.strong_count() == 0)?))
            }),
        }
    }
}
/// macOS asks on the main thread, whichever wrote the promise, and the program
/// that pastes waits for as long as it takes. So a thread fetches, and this one
/// goes on with its windows and its session meanwhile.
fn wait<T: Send + 'static, R>(
    pasted: &Arc<Pasted>,
    what: fn(&Pasted) -> &Mutex<Coming<T>>,
    fetch: fn(&Pasted) -> Result<T>,
    give: impl Fn(&T) -> R,
) -> Option<R> {
    let mut asked = false;
    loop {
        match &mut *what(pasted).lock().unwrap_or_else(|e| e.into_inner()) {
            Coming::Here(t) => return Some(give(t)),
            Coming::Waiting => asked = true,
            // It failed: the next paste may try again.
            Coming::Unasked if asked => return None,
            coming => {
                *coming = Coming::Waiting;
                let pasted = pasted.clone();
                std::thread::spawn(move || {
                    let got = std::panic::catch_unwind(|| fetch(&pasted)).ok().and_then(Result::ok);
                    *what(&pasted).lock().unwrap_or_else(|e| e.into_inner()) = got.map_or(Coming::Unasked, Coming::Here);
                });
            }
        }
        let soon = NSDate::dateWithTimeIntervalSinceNow(0.01);
        if !NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &soon) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
fn image(p: &Pasted) -> Result<Arc<[u8]>> {
    p.clip.image(&p.theirs).map(Into::into)
}
fn files(p: &Pasted) -> Result<(Vec<PathBuf>, tempfile::TempDir)> {
    let folder = tempfile::Builder::new().prefix("laminar-paste-").tempdir()?;
    Ok((p.clip.save(&p.theirs, folder.path(), |_, _| true)?, folder))
}
/// One item of the clipboard: a file, or all that isn't one.
struct Promise(Arc<Pasted>, usize);
define_class!(
    #[unsafe(super(NSObject))]
    #[name = "LaminarPromise"]
    #[ivars = Promise]
    struct Provider;
    unsafe impl NSObjectProtocol for Provider {}
    unsafe impl NSPasteboardItemDataProvider for Provider {
        #[unsafe(method(pasteboard:item:provideDataForType:))]
        fn provide(&self, _: Option<&NSPasteboard>, item: &NSPasteboardItem, kind: &NSPasteboardType) {
            let Promise(pasted, i) = self.ivars();
            // Whoever pastes gets nothing if the link is gone.
            if kind == unsafe { NSPasteboardTypePNG } {
                if let Some(image) = wait(pasted, |p| &p.image, image, |i| NSData::with_bytes(i)) {
                    item.setData_forType(&image, kind);
                }
            } else if let Some(Some(path)) = wait(pasted, |p| &p.files, files, |(all, _)| all.get(*i).cloned())
                && let Some(url) = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy())).absoluteString()
            {
                item.setString_forType(&url, kind);
            }
        }
    }
);

/// Whether to read what everybody copied. A macOS that guards the clipboard
/// (27.3 says AlwaysAllow to all) lists a program in System Settings only once
/// its reading has put a question on the screen. So the first copy in a session
/// may raise it, and after that nothing is read until the person allows it, or
/// each copy would ask: `asked` counts even if macOS still says Default, as after
/// a question closed without an answer. `None`: never mind this copy, it came
/// before a session.
fn may_read(access: NSPasteboardAccessBehavior, session: bool, asked: bool) -> Option<bool> {
    match access {
        NSPasteboardAccessBehavior::AlwaysAllow => Some(true),
        NSPasteboardAccessBehavior::Default if !asked => session.then_some(true),
        _ => Some(false),
    }
}
#[test]
fn macos_asks_once_and_only_in_a_session() {
    use NSPasteboardAccessBehavior as A;
    let all = |session, asked| [A::Default, A::Ask, A::AlwaysAllow, A::AlwaysDeny].map(|a| may_read(a, session, asked));
    assert_eq!(all(false, false), [None, Some(false), Some(true), Some(false)]);
    assert_eq!(all(true, false), [Some(true), Some(false), Some(true), Some(false)]);
    for session in [false, true] {
        assert_eq!(all(session, true), [Some(false), Some(false), Some(true), Some(false)]);
    }
}

/// The pasteboard that every drag on this Mac uses. Its files are read only where
/// macOS allows it already: a question in the middle of a drag helps nobody.
fn drags(files: bool) -> (isize, Vec<PathBuf>) {
    autoreleasepool(|_| {
        let board = NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag });
        let may = || board.accessBehavior() == NSPasteboardAccessBehavior::AlwaysAllow;
        (board.changeCount(), if files && may() { files_on(&board) } else { vec![] })
    })
}
/// As addresses, which bring the right to read the files.
fn files_on(board: &NSPasteboard) -> Vec<PathBuf> {
    let only = NSDictionary::from_slices(
        &[unsafe { NSPasteboardURLReadingFileURLsOnlyKey }],
        &[NSNumber::new_bool(true).as_ref()],
    );
    let urls = unsafe { board.readObjectsForClasses_options(&NSArray::from_slice(&[NSURL::class()]), Some(&only)) };
    let urls = urls.iter().flat_map(|u| u.to_vec()).filter_map(|u| u.downcast::<NSURL>().ok());
    urls.filter_map(|u| u.filePathURL().and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()))).collect()
}

#[derive(Default)]
struct Windows {
    front: Option<u32>,
    // A fresh dial can be here before it has connected, or fail to connect.
    all: Vec<(u32, Clip)>,
    thread: Option<thread::Thread>,
}
impl Windows {
    fn current(&self) -> Option<&Clip> {
        let front = self.front?;
        self.all.iter()
            .filter(|(id, _)| *id == front)
            .filter_map(|(_, clip)| {
                let s = clip.state();
                s.open.is_some().then(|| (s.board.as_ref().unwrap().opened, clip))
            })
            .max_by_key(|(opened, _)| *opened)
            .map(|(_, clip)| clip)
    }
}
fn windows() -> std::sync::MutexGuard<'static, Windows> {
    static WINDOWS: LazyLock<Mutex<Windows>> = LazyLock::new(Default::default);
    WINDOWS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Order across sessions, even when two copies arrive before the thread wakes.
fn next() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
pub(super) struct Watch {
    thread: thread::Thread,
    window: u32,
    opened: u64,
    copied: u64,
    seen: Option<isize>,
}
impl Watch {
    pub(super) fn copied(&mut self) {
        self.copied = next();
        self.thread.unpark();
    }
    pub(super) fn open(&mut self, open: bool) {
        self.thread.unpark();
        if open {
            self.opened = next();
            self.seen = None;
        }
    }
}

pub(crate) fn front(window: u32) {
    let mut windows = windows();
    windows.front = Some(window);
    if let Some(thread) = &windows.thread {
        thread.unpark();
    }
}

#[cfg(test)]
pub(super) static TEST_BOARD: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub(crate) fn window(window: u32) -> Result<Option<Clip>> {
    if window == 0 {
        return super::shared(None);
    }
    let clip = Clip::default();
    #[cfg(test)]
    let name = TEST_BOARD.get().map(String::as_str);
    #[cfg(not(test))]
    let name = None;
    if name.is_none() && (cfg!(test) || std::env::var_os("LAMINAR_TRIAL").is_some()) {
        if std::env::var("LAMINAR_CLIPBOARD").as_deref() != Ok("none") {
            return Ok(None);
        }
        return Ok(Some(clip));
    }
    join(clip.clone(), window, name)?;
    Ok(Some(clip))
}

pub(crate) fn free(clip: &Clip) {
    if clip.state().board.is_none() {
        return;
    }
    let mut windows = windows();
    let Some(i) = windows.all.iter().position(|(_, c)| Arc::ptr_eq(&clip.0, &c.0)) else { return };
    // Still in front if it was: a redial can free the old Live before it makes the new one.
    windows.all.swap_remove(i);
    let live = clip.state().open;
    if let Some(live) = live {
        clip.open(live, false, false);
    }
}

fn join(clip: Clip, window: u32, name: Option<&str>) -> Result<()> {
    let mut all = windows();
    let mut ready = None;
    if let Some(thread) = &all.thread {
        thread.unpark();
    } else {
        let mut board = Board::new(name);
        let (tell, told) = mpsc::channel();
        ready = Some(told);
        let task = thread::Builder::new().name("clipboard".into()).spawn(move || {
            autoreleasepool(|_| {
                // Don't ask permission for a copy made before the first session.
                if board.name.is_none() {
                    let pasteboard = board.board();
                    if pasteboard.accessBehavior() == NSPasteboardAccessBehavior::Default {
                        board.seen = pasteboard.changeCount();
                    }
                }
            });
            let _ = tell.send(());
            loop {
                // A failed read or write for one window must not stop the others.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| autoreleasepool(|_| board.step())));
                thread::park_timeout(OFTEN);
            }
        })?;
        all.thread = Some(task.thread().clone());
    }
    let thread = all.thread.clone().unwrap();
    clip.state().board = Some(Watch { thread, window, opened: 0, copied: 0, seen: None });
    all.front.get_or_insert(window);
    all.all.push((window, clip));
    drop(all);
    if let Some(told) = ready {
        told.recv()?;
    }
    Ok(())
}

struct Board {
    name: Option<String>,
    /// How often it had changed when last looked at.
    seen: isize,
    /// What this side gave, while it is still there.
    given: Option<Arc<Pasted>>,
    /// Read once when that could raise macOS's question.
    asked: bool,
    /// A window's text outlives its session, without keeping the Clip alive.
    from: Option<(u32, Option<String>)>,
    latest: u64,
}
/// Share a pasteboard through `clip` until the process ends: the one with this
/// name, or everybody's.
pub fn watch(clip: Clip, name: Option<&str>) -> Result<()> {
    clip.state().drags = Some(drags);
    let mut board = Board::new(name);
    let (tell, told) = mpsc::channel();
    std::thread::Builder::new().name("clipboard".into()).spawn(move || {
        autoreleasepool(|_| board.look(&clip));
        let _ = tell.send(());
        loop {
            let news = clip.next(OFTEN);
            autoreleasepool(|_| {
                board.look(&clip);
                match news {
                    Some(News::Copied(theirs)) => board.give(&clip, 0, theirs),
                    Some(News::Gone) => board.gone(),
                    Some(News::Wanted(_)) => {}
                    None => {}
                }
            });
        }
    })?;
    Ok(told.recv()?)
}
impl Board {
    fn new(name: Option<&str>) -> Self {
        Self { name: name.map(Into::into), seen: -1, given: None, asked: false, from: None, latest: 0 }
    }
    fn board(&self) -> Retained<NSPasteboard> {
        match &self.name {
            Some(name) => NSPasteboard::pasteboardWithName(&NSString::from_str(name)),
            None => NSPasteboard::generalPasteboard(),
        }
    }

    // What is copied here.

    fn look(&mut self, clip: &Clip) {
        let board = self.board();
        if board.changeCount() == self.seen {
            return;
        }
        if self.name.is_none() {
            let access = board.accessBehavior();
            match may_read(access, clip.state().open.is_some(), self.asked) {
                // This thread, and no other, waits here for the person's answer.
                Some(true) => self.asked |= access == NSPasteboardAccessBehavior::Default,
                Some(false) => return,
                None => {
                    self.seen = board.changeCount();
                    return;
                }
            }
        }
        self.seen = board.changeCount();
        self.given = None;
        let copied = self.read(&board).unwrap_or_default();
        // Another program's copy may have come in between.
        if board.changeCount() == self.seen {
            clip.copied(copied);
        } else {
            self.seen = -1;
        }
    }

    fn step(&mut self) {
        let mut latest = None;
        let front = {
            let windows = windows();
            for (id, clip) in &windows.all {
                let mut s = clip.state();
                let at = s.board.as_ref().unwrap().copied;
                if let Some(News::Copied(t)) = s.news(true)
                    && at > self.latest && s.open.is_some() && t.session == s.session
                {
                    self.latest = at;
                    latest = Some((clip.clone(), *id, t));
                }
            }
            windows.current().cloned()
        };
        if let Some((clip, id, theirs)) = latest {
            self.give(&clip, id, theirs);
        } else if let Some(p) = &self.given {
            let gone = {
                let s = p.clip.state();
                s.open.is_none() || s.session != p.theirs.session
            };
            if gone {
                self.gone();
            }
        }
        if let Some(clip) = front {
            self.look_window(&clip);
        }
    }

    fn look_window(&mut self, clip: &Clip) {
        let board = self.board();
        let count = board.changeCount();
        let (id, session) = {
            let s = clip.state();
            let watch = s.board.as_ref().unwrap();
            if watch.seen == Some(count) || s.pasting {
                return;
            }
            (watch.window, s.session)
        };
        let mut relay = None;
        let copied = if count == self.seen {
            // Never read back a promise: that would fetch the files.
            let Some((from, text)) = &self.from else { return };
            if id == *from {
                return;
            }
            relay = self.given.as_ref().map(|p| p.relay());
            if relay.is_none() && text.is_none() {
                return;
            }
            Copied { text: text.clone(), ..Default::default() }
        } else {
            self.given = None;
            self.from = None;
            if self.name.is_none() {
                let access = board.accessBehavior();
                let session = clip.state().open.is_some();
                match may_read(access, session, self.asked) {
                    Some(true) => self.asked |= access == NSPasteboardAccessBehavior::Default,
                    Some(false) => return,
                    None => {
                        clip.state().board.as_mut().unwrap().seen = Some(count);
                        return;
                    }
                }
            }
            let copied = self.read(&board).unwrap_or_default();
            // clearContents and writing the marked item can share a change count.
            if Self::private(&board) { Copied::default() } else { copied }
        };
        // A read may wait for another program, or for the person's answer.
        if board.changeCount() != count {
            return;
        }
        let windows = windows();
        if !windows.current().is_some_and(|c| Arc::ptr_eq(&c.0, &clip.0)) {
            return;
        }
        let mut s = clip.state();
        if s.open.is_none() || s.session != session || s.pasting || s.news.is_some() {
            return;
        }
        s.board.as_mut().unwrap().seen = Some(count);
        Clip::offer_locked(s, copied, false, None, relay);
    }
    fn private(board: &NSPasteboard) -> bool {
        let types = board.types().map(|t| t.to_vec()).unwrap_or_default();
        let has = |name: &str| types.iter().any(|t| t.to_string() == name);
        // nspasteboard.org: passwords, and what an app puts there for a moment.
        ["org.nspasteboard.ConcealedType", "org.nspasteboard.TransientType", "com.agilebits.onepassword"]
            .into_iter()
            .any(has)
    }
    fn read(&self, board: &NSPasteboard) -> Result<Copied> {
        let mut c = Copied::default();
        if Self::private(board) {
            return Ok(c);
        }
        let (png, tiff, text) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF, NSPasteboardTypeString) };
        c.files = files_on(board);
        if !c.files.is_empty() {
            return Ok(c);
        }
        c.text = board.stringForType(text).map(|t| t.to_string()).filter(|t| t.len() <= TEXT_LIMIT);
        if let Some(data) = board.dataForType(png) {
            c.image = Some(data.to_vec()).filter(|d| d.len() <= IMAGE_LIMIT);
        } else if let Some(data) = board.dataForType(tiff)
            && let Some(image) = NSBitmapImageRep::imageRepWithData(&data)
        {
            let none = NSDictionary::new();
            let data = unsafe { image.representationUsingType_properties(NSBitmapImageFileType::PNG, &none) };
            c.image = data.map(|d| d.to_vec()).filter(|d| d.len() <= IMAGE_LIMIT);
        }
        Ok(c)
    }

    // What was copied there.

    /// Empty it. Only for this Mac: what the other side copied is not for the
    /// owner's other devices, which would also fetch it at once.
    fn clear(&self) -> Retained<NSPasteboard> {
        let board = self.board();
        board.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
        board
    }
    fn put(&mut self, board: &NSPasteboard, items: &[Retained<ProtocolObject<dyn NSPasteboardWriting>>]) -> bool {
        let wrote = board.writeObjects(&NSArray::from_retained_slice(items));
        if !wrote {
            eprintln!("clipboard: not taken"); // never what is on it
        }
        self.seen = board.changeCount();
        wrote
    }
    fn give(&mut self, clip: &Clip, window: u32, theirs: Theirs) {
        let board = self.clear();
        let (text, image, count) = (theirs.text.clone(), theirs.image, theirs.count);
        let pasted =
            Arc::new(Pasted { clip: clip.clone(), theirs, image: Arc::new(Mutex::new(Coming::Unasked)), files: Mutex::new(Coming::Unasked) });
        let promise = |i: usize, kind: &NSPasteboardType| {
            let provider = Provider::alloc().set_ivars(Promise(pasted.clone(), i));
            let provider: Retained<Provider> = unsafe { msg_send![super(provider), init] };
            let item = NSPasteboardItem::new();
            item.setDataProvider_forTypes(ProtocolObject::from_ref(&*provider), &NSArray::from_slice(&[kind]));
            item
        };
        let mut items = vec![];
        for i in 0..count {
            items.push(promise(i, unsafe { NSPasteboardTypeFileURL }));
        }
        if count == 0 {
            let item = match image {
                Some(_) => promise(0, unsafe { NSPasteboardTypePNG }),
                None => NSPasteboardItem::new(),
            };
            if let Some(text) = &text {
                item.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
            }
            items.push(item);
        }
        if count > 0 || image.is_some() {
            // A clipboard history would fetch what nobody pasted.
            let mark = NSString::from_str("org.nspasteboard.TransientType");
            items[0].setData_forType(&NSData::new(), &mark);
        }
        let items: Vec<_> = items.into_iter().map(ProtocolObject::from_retained).collect();
        if !self.put(&board, &items) && window != 0 {
            self.given = None;
            self.from = None;
            return;
        }
        clip.given(&pasted.theirs);
        if window != 0 {
            self.from = Some((window, text));
            clip.state().board.as_mut().unwrap().seen = Some(self.seen);
        }
        self.given = (count > 0 || image.is_some()).then_some(pasted);
    }
    fn gone(&mut self) {
        let Some(pasted) = self.given.take() else { return };
        if self.board().changeCount() != self.seen {
            return;
        }
        let board = self.clear();
        if let Some(text) = &pasted.theirs.text {
            board.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
        }
        self.seen = board.changeCount();
    }
}

#[cfg(test)]
#[path = "mac_tests.rs"]
mod tests;
