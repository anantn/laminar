//! The Mac's clipboard, for the host and the viewer, on a thread of its own.
//! macOS tells nobody when something is copied, so it is asked four times a
//! second. An image and files are promises: they cross when a program pastes.
use super::{Clip, Copied, IMAGE_LIMIT, News, TEXT_LIMIT, Theirs};
use anyhow::Result;
use objc2::{
    AnyThread, ClassType, DefinedClass, define_class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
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
    image: Mutex<Coming<Vec<u8>>>,
    files: Mutex<Coming<(Vec<PathBuf>, tempfile::TempDir)>>,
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
        match &mut *what(pasted).lock().unwrap() {
            Coming::Here(t) => return Some(give(t)),
            Coming::Waiting => asked = true,
            // It failed: the next paste may try again.
            Coming::Unasked if asked => return None,
            coming => {
                *coming = Coming::Waiting;
                let pasted = pasted.clone();
                std::thread::spawn(move || {
                    let got = fetch(&pasted);
                    *what(&pasted).lock().unwrap() = got.map_or(Coming::Unasked, Coming::Here);
                });
            }
        }
        let soon = NSDate::dateWithTimeIntervalSinceNow(0.01);
        if !NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &soon) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
fn image(p: &Pasted) -> Result<Vec<u8>> {
    p.clip.image(&p.theirs)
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

struct Board {
    clip: Clip,
    name: Option<String>,
    /// How often it had changed when last looked at.
    seen: isize,
    /// What this side gave, while it is still there.
    given: Option<Arc<Pasted>>,
    /// Read once when that could raise macOS's question.
    asked: bool,
}
/// Share a pasteboard through `clip` until the process ends: the one with this
/// name, or everybody's.
pub fn watch(clip: Clip, name: Option<&str>) -> Result<()> {
    clip.state().drags = Some(drags);
    let mut board = Board { clip, name: name.map(Into::into), seen: -1, given: None, asked: false };
    let (tell, told) = mpsc::channel();
    std::thread::Builder::new().name("clipboard".into()).spawn(move || {
        autoreleasepool(|_| board.look());
        let _ = tell.send(());
        loop {
            let news = board.clip.next(OFTEN);
            autoreleasepool(|_| {
                board.look();
                match news {
                    Some(News::Copied(theirs)) => board.give(theirs),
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
    fn board(&self) -> Retained<NSPasteboard> {
        match &self.name {
            Some(name) => NSPasteboard::pasteboardWithName(&NSString::from_str(name)),
            None => NSPasteboard::generalPasteboard(),
        }
    }

    // What is copied here.

    fn look(&mut self) {
        let board = self.board();
        if board.changeCount() == self.seen {
            return;
        }
        if self.name.is_none() {
            let access = board.accessBehavior();
            match may_read(access, self.clip.state().open.is_some(), self.asked) {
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
            self.clip.copied(copied);
        } else {
            self.seen = -1;
        }
    }
    fn read(&self, board: &NSPasteboard) -> Result<Copied> {
        let mut c = Copied::default();
        let types = board.types().map(|t| t.to_vec()).unwrap_or_default();
        let has = |name: &str| types.iter().any(|t| t.to_string() == name);
        // nspasteboard.org: passwords, and what an app puts there for a moment.
        if ["org.nspasteboard.ConcealedType", "org.nspasteboard.TransientType", "com.agilebits.onepassword"]
            .into_iter()
            .any(has)
        {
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
    fn put(&mut self, board: &NSPasteboard, items: &[Retained<ProtocolObject<dyn NSPasteboardWriting>>]) {
        if !board.writeObjects(&NSArray::from_retained_slice(items)) {
            eprintln!("clipboard: not taken"); // never what is on it
        }
        self.seen = board.changeCount();
    }
    fn give(&mut self, theirs: Theirs) {
        let board = self.clear();
        let (text, image, count) = (theirs.text.clone(), theirs.image, theirs.count);
        let pasted =
            Arc::new(Pasted { clip: self.clip.clone(), theirs, image: Mutex::new(Coming::Unasked), files: Mutex::new(Coming::Unasked) });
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
        self.put(&board, &items);
        self.clip.given(&pasted.theirs);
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
