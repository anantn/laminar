//! What was copied on the computer, on an iPhone's or iPad's pasteboard.
//! Writing it asks nobody. Reading it does, so what was copied here crosses
//! only when the person pastes: `live_copied`.
use super::{Clip, News, Theirs};
use anyhow::Result;
use objc2::{
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2_foundation::*;
use objc2_ui_kit::*;
use std::{ffi::CStr, sync::{Mutex, OnceLock}, time::Duration};

/// The session ends soon after the person leaves the app to paste, so a promise
/// is worth nothing here: an image up to this size comes at once, a larger one
/// doesn't, and files wait until the person saves them: `live_save_files`.
const IMAGE: usize = 16 << 20;

/// `name`: another pasteboard, for tests.
pub fn watch(clip: Clip, name: Option<&str>) -> Result<()> {
    let _ = NAME.set(name.map(str::to_owned));
    std::thread::Builder::new().name("clipboard".into()).spawn(move || {
        loop {
            if let Some(News::Copied(theirs)) = clip.next(Duration::from_secs(60)) {
                // The newest from now on, also what isn't put here.
                seen();
                autoreleasepool(|_| give(&clip, &theirs));
                seen();
            }
        }
    })?;
    Ok(())
}
static NAME: OnceLock<Option<String>> = OnceLock::new();
fn board() -> Option<Retained<UIPasteboard>> {
    match NAME.get()? {
        None => Some(UIPasteboard::generalPasteboard()),
        Some(name) => UIPasteboard::pasteboardWithName_create(&NSString::from_str(name), true),
    }
}
/// The computer of the session.
static COMPUTER: Mutex<String> = Mutex::new(String::new());
pub fn with(computer: &CStr) {
    let mut now = COMPUTER.lock().unwrap_or_else(|e| e.into_inner());
    if now.as_bytes() != computer.to_bytes() {
        *now = computer.to_string_lossy().into_owned();
    }
}
/// How often the pasteboard here had changed when that computer last had the
/// newest copy, kept for the next sessions: an old copy must not win in each.
fn count() -> Retained<NSString> {
    NSString::from_str(&format!("copies.{}", COMPUTER.lock().unwrap_or_else(|e| e.into_inner())))
}
/// The computer has the newest copy: its own, or what is here.
pub fn seen() {
    autoreleasepool(|_| {
        let Some(board) = board() else { return };
        let now = unsafe { board.changeCount() };
        NSUserDefaults::standardUserDefaults().setInteger_forKey(now, &count());
    });
}
/// Text or an image was copied here since. Reads neither, so nobody is asked.
pub fn newer() -> bool {
    autoreleasepool(|_| {
        let Some(board) = board() else { return false };
        // 0 stands for a computer that never had one.
        let known = NSUserDefaults::standardUserDefaults().integerForKey(&count());
        unsafe { board.changeCount() != known && (board.hasStrings() || board.hasImages()) }
    })
}
fn give(clip: &Clip, theirs: &Theirs) {
    let text = theirs.text.as_deref().map(NSString::from_str);
    let image = theirs.image.filter(|n| *n <= IMAGE).and_then(|_| clip.image(theirs).ok());
    let image = image.map(|i| NSData::with_bytes(&i));
    let (plain, png) = (NSString::from_str("public.utf8-plain-text"), NSString::from_str("public.png"));
    let (mut kinds, mut all) = (vec![], Vec::<&AnyObject>::new());
    if let Some(text) = &text {
        kinds.push(&*plain);
        all.push(text);
    }
    if let Some(image) = &image {
        kinds.push(&*png);
        all.push(image);
    }
    if all.is_empty() {
        return;
    }
    // Not for the owner's other devices: that would be a third party.
    let here = NSDictionary::from_slices(
        &[unsafe { UIPasteboardOptionLocalOnly }],
        &[NSNumber::new_bool(true).as_ref() as &AnyObject],
    );
    let items = NSArray::from_retained_slice(&[NSDictionary::from_slices(&kinds, &all)]);
    if let Some(board) = board() {
        unsafe { board.setItems_options(&items, &here) };
    }
}
