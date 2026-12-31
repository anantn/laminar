#[cfg(not(target_family = "wasm"))]
use crate::pair::vouch::{Invite, Vouch};
use super::*;
pub(super) fn status(f: impl FnOnce() -> Result<i32>) -> i32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            eprintln!("link: {e:#}");
            -1
        }
        Err(_) => -1,
    }
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn live_new(host: i32) -> *mut Live {
    Box::into_raw(Box::new(Live::new(host != 0)))
}
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_free(p: *mut Live) {
    #[allow(unused_mut)]
    let mut l = unsafe { Box::from_raw(p) };
    #[cfg(target_os = "macos")]
    if let Some(clip) = &l.clip {
        clip::mac::free(clip);
    }
    #[cfg(not(target_family = "wasm"))]
    l.finish_saving(std::time::Duration::from_secs(2));
    drop(l);
}
/// Keep session logs (1) or not (0), from the next session on. Returns the
/// setting now in force, so -1 only reads it.
#[unsafe(no_mangle)]
pub extern "C" fn live_logs(on: i32) -> i32 {
    if on >= 0 {
        crate::set_logs(on != 0);
    }
    i32::from(crate::logs())
}
/// The host's video encoder, for the session logs: its kind and, where the
/// host knows it, the card, such as "NVENC NVIDIA GeForce RTX 5090",
/// "D3D12 AMD Radeon(TM) Graphics" or "VA-API Intel iHD". Call it whenever
/// an encoder is made. A Mac host needs not: it is VideoToolbox.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_encoder(name: *const c_char) {
    if name.is_null() {
        return;
    }
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    crate::seconds::set_encoder(&name);
}
/// Host: its only encoder makes H.264: the processor, as no graphics card here
/// encodes, or a graphics chip without HEVC. Call it before the first session.
/// A screen larger than 4K then moves at half its size, as H.264 encoders take
/// no more.
#[unsafe(no_mangle)]
pub extern "C" fn live_processor() {
    crate::PROCESSOR.store(true, std::sync::atomic::Ordering::Relaxed);
}
/// Viewer: the app's main thread ran `ns` late, as the app measures it (a
/// job posted to the main thread and when it ran). For the session logs;
/// call it from the session's owner, at most once a frame.
#[unsafe(no_mangle)]
pub extern "C" fn live_main_late(l: &mut Live, ns: u64) {
    l.frames.main_late(clock(), ns);
}
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_reports(l: &mut Live, path: *const c_char) -> i32 {
    status(|| {
        let dir: std::path::PathBuf = unsafe { CStr::from_ptr(path) }.to_str()?.into();
        crate::logs::folder(&dir);
        laminar_laminar::diag::folder(crate::logs().then_some(dir.as_path()));
        l.reports.dir = Some(dir);
        Ok(1)
    })
}
/// Viewer: keep outgoing frame rows and their journal here. Defaults to
/// the live_reports folder. Does not change session logs or history.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_rows(l: &mut Live, path: *const c_char) -> i32 {
    status(|| {
        l.reports.rows = Some(unsafe { CStr::from_ptr(path) }.to_str()?.into());
        Ok(1)
    })
}
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_drain(l: &mut Live) -> i32 {
    status(|| {
        if !l.host && l.ready() {
            l.dictate(false)?; // the person pressed End: no more is heard
        }
        if let Some(q) = &mut l.reports.outbox {
            if !q.draining {
                let now = clock();
                q.seal(l.timing.bytes)?;
                if !l.timing.upload_ready(now) {
                    q.defer_until(now + 1_200_000_000);
                }
            }
            return Ok(i32::from(!q.done()));
        }
        Ok(0)
    })
}
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_close(l: &mut Live) {
    // Also if it was removed when no step followed, as while a display opens.
    #[cfg(not(target_family = "wasm"))]
    if l.host && live_viewer_removed(l) {
        (l.ended, l.left) = (Some(Ended::Removed), 1);
    }
    // Below, this waits until the viewer has heard why. Another device's request would then
    // call the host, which may close on its main thread or with its list locked.
    l.timing.closing = l.host;
    #[cfg(not(target_family = "wasm"))]
    locked::live_locked_control(l, None);
    if let Some(mut q) = l.reports.outbox.take()
        && let Err(e) = q.seal(l.timing.bytes)
    {
        eprintln!("report close: {e:#}");
    }
    if let Some(inbox) = l.reports.inbox.take()
        && let Err(e) = inbox.close()
    {
        eprintln!("report close: {e:#}");
    }
    // A viewer closed just after it connected (a redial that arrives after
    // End): wait up to a second for the control channel, so the host hears
    // Leave and puts its display back now, not after KEEP_MS. A host that
    // refuses at once waits too, so the viewer hears why.
    if (!l.host || l.ended.is_some()) && !l.abandon && l.link.is_some() && !l.ready() {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while !l.ready() && std::time::Instant::now() < until && l.transport().is_ok() {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    if l.ready() && !l.abandon {
        if !l.host {
            let _ = l.dictate(false); // the last word's sound goes ahead of Leave
        }
        let msg = match l.ended {
            _ if !l.host && l.timing.reconfigure => Message::Reconfigure,
            _ if !l.host && l.timing.away => Message::Away,
            Some(why) if l.host => Message::Ended(why),
            _ => Message::Leave,
        };
        let leave = matches!(msg, Message::Leave);
        #[cfg(test)]
        let lose = PROOF_LOSE.get() && !l.host;
        #[cfg(not(test))]
        let lose = false;
        if !lose {
            let _ = l.control(msg);
        }
        let _ = l.flush();
        // Keep the link going until the viewer confirms the reason, half a second
        // at most. A browser's channel opens a moment after the host's.
        if l.host && l.ended.is_some() {
            let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
            while std::time::Instant::now() < until
                && l.link.as_mut().is_some_and(|k| !k.peer.control_idle())
                && l.transport().is_ok()
            {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        // Until the host confirms, when the person ends a session that still
        // works: 2 s, or ten round trips on a slow link, at most 3 s. The
        // apps take the stream off the screen first.
        if leave {
            l.await_leave((10 * l.timing.rtt).clamp(2000 * 1_000_000, 3000 * 1_000_000));
        }
    }
    if l.host {
        if l.link.is_some() {
            crate::beside::left(l.left == 1 || l.ended.is_some_and(|e| e != Ended::Restarting));
        }
        l.ended = None;
    }
    l.leaving = None;
    if let Some(clip) = &l.clip {
        clip.open(l.session, false, l.host);
    }
    l.pipe = Default::default();
    l.down.clear();
    l.held = Default::default();
    l.timing.pacer.take();
    l.timing.sprite = None;
    l.timing.waiting_sprite = None;
    // Sound is kept only while its phrase is recognized, and the model for a session.
    l.dictation.reset();
    // The decision rows' sender first, so the frame writer can finish.
    l.reports.log = None;
    l.frames = Default::default();
    l.link = None;
    #[cfg(target_os = "macos")]
    if let Some(rec) = l.recorder.take()
        && let Err(e) = rec.finish(clock())
    {
        eprintln!("trace: {e}");
    }
    if let Some(tap) = l.tap.take()
        && let Err(e) = tap.finish()
    {
        eprintln!("quality: {e}");
    }
    l.audio = None;
}
/// Synchronous UI events hide (0), show (1), compare (2, return 1 to approve), lockout (3), host ID (4).
/// 5: on a host, the new devices that wait for the code they show (live_desk_list's
/// text, `[]` once none does); return 0 if pairing is switched off. On a viewer that
/// connects with the code "new", the code to show, until event 0.
/// 6: on a host, a paired device lets a new one in, `{"name":"…","by":"…",…}`. `by` is
/// empty for one that paired with a code during a session. It comes on a thread of its own,
/// one at a time, and may take long: the session goes on, and may have ended by then.
/// Return 1 once it is saved (live_add_viewer), or 0 if pairing is switched off
/// or `by` may only watch (but see live_added_by_code),
/// or -1 if it couldn't be saved. Without a 1 the new device isn't paired.
/// Automatic approval for explicit tests only.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_pairing(l: &mut Live, prompt: gate::Prompt, automatic: i32) {
    l.gate.ui = gate::Ui { prompt, automatic: automatic != 0 };
}
/// Viewer. Start or poll the background check. Save settings only on true.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub extern "C" fn live_login_verified(live: &mut crate::Live, settings: &mut crate::Settings) -> bool {
    crate::locked::verified(live).is_some_and(|bytes| settings.store(&bytes).is_ok())
}

/// The last successful open added credentials that must be persisted.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_new_pairing(l: &Live) -> bool {
    // Or a device paired during the last session, added to these Settings
    // by this open: the host saves them now as after any pairing.
    l.link.as_ref().is_some_and(|link| link.pairing || link.login_changed) || l.adopted
}
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios", windows))]
fn set_clipboard(l: &mut Live, clip: Option<clip::Clip>) -> i32 {
    #[cfg(target_os = "macos")]
    if let Some(old) = &l.clip {
        clip::mac::free(old);
    }
    l.clip = clip;
    l.clip.is_some().into()
}
/// Share this computer's clipboard, text, images and files, in every session
/// of `l` whose viewer has control, until the process ends. `display` is an
/// X11 name (with a colon), the Wayland host's WAYLAND_DISPLAY, or a Mac's
/// pasteboard. Null for the usual one. Returns 1, 0 in a
/// test (LAMINAR_TRIAL is set), or negative if it can't.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios", windows))]
#[unsafe(no_mangle)]
unsafe extern "C" fn live_clipboard(l: &mut Live, display: *const c_char) -> i32 {
    status(|| {
        let display = (!display.is_null()).then(|| unsafe { CStr::from_ptr(display) }.to_str());
        Ok(set_clipboard(l, clip::shared(display.transpose()?)?))
    })
}
/// Mac viewer: like live_clipboard, for one window. Before live_open.
/// Use the same number for a redial, or zero for the shared clipboard.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_clipboard_window(l: &mut Live, window: u32) -> i32 {
    status(|| {
        anyhow::ensure!(!l.host, "only a viewer has a clipboard window");
        Ok(set_clipboard(l, clip::mac::window(window)?))
    })
}
/// Mac viewer: the last stream window in front, even in another app.
/// Until called, the first window. Any thread.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_clipboard_front(window: u32) {
    clip::mac::front(window);
}
/// Viewer: the person pasted this into the session: text, or null, and a PNG
/// image of `n` bytes, or none. The host pastes it where it last typed or
/// clicked. With neither they may not be read: `live_newer` is false until
/// something else is copied. Any thread.
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
unsafe extern "C" fn live_paste(text: *const c_char, image: *const u8, n: usize) {
    let text = (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned());
    let image = (n > 0).then(|| unsafe { std::slice::from_raw_parts(image, n) }.to_vec());
    if let Ok(Some(clip)) = clip::shared(None) {
        let none = text.is_none() && image.is_none();
        if none || clip.paste(clip::Copied { text, image, files: vec![] }) {
            clip::ios::seen();
        }
    }
}
/// Viewer: what `live_paste` gave is still on its way to the host. Any thread.
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
extern "C" fn live_pasting() -> bool {
    clip::shared(None).ok().flatten().is_some_and(|c| c.pasting())
}
/// Viewer: text or an image was copied here after the host last had the newest
/// copy, its own or this one's. Reads neither, so iOS asks nothing. Any thread.
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
extern "C" fn live_newer() -> bool {
    clip::ios::newer()
}
/// Viewer: the person dropped files on the picture, where the host was just
/// clicked. The host pastes them there.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_drop(l: &Live, paths: *const *const c_char, n: usize) {
    use std::os::unix::ffi::OsStrExt;
    let path = |p: &*const c_char| std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(*p) }.to_bytes()).into();
    let files = unsafe { std::slice::from_raw_parts(paths, n) }.iter().map(path).collect();
    if let Some(clip) = l.clip.as_ref().filter(|_| l.timing.controlling) {
        clip.paste(clip::Copied { files, ..Default::default() });
    }
}
/// Files that are dragged out of the picture, on their way to a program here.
#[cfg(target_os = "macos")]
pub struct Dragged(clip::Clip, clip::Theirs);
/// Viewer: this side can go on with a drag. Before live_open.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "C" fn live_can_drag(l: &Live) {
    if let Some(clip) = &l.clip {
        clip.can_drag();
    }
}
/// Viewer: the pointer left the picture with the left button down: ask what is
/// dragged there. Returns 0 if the host can't tell.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "C" fn live_drag_out(l: &Live) -> i32 {
    let can = l.timing.controlling && l.negotiated.has(caps::Capability::DragOut);
    let clip = l.clip.as_ref().filter(|_| can);
    clip.inspect(|c| c.drag_out()).is_some().into()
}
/// Viewer: the answer, once, or null if none came yet. The host has ended its drag
/// then. `each` gets every name, and whether it is a folder. For live_drag_free.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "C" fn live_dragged(l: &Live, ctx: *mut std::ffi::c_void, each: extern "C" fn(*mut std::ffi::c_void, *const c_char, bool)) -> *mut Dragged {
    let Some((clip, theirs)) = l.clip.as_ref().and_then(|c| Some((c, c.dragged()?))) else {
        return std::ptr::null_mut();
    };
    for name in &theirs.files {
        let short = std::ffi::CString::new(name.trim_end_matches('/')).unwrap_or_default();
        each(ctx, short.as_ptr(), name.ends_with('/'));
    }
    Box::into_raw(Box::new(Dragged(clip.clone(), theirs)))
}
/// Fetch all of them into this folder, in the order of their names, or none. Waits
/// for it, so not on the session's thread. Returns how many, or negative.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
unsafe extern "C" fn live_drag_save(d: &Dragged, folder: *const c_char) -> i32 {
    status(|| {
        let folder = std::path::Path::new(unsafe { CStr::from_ptr(folder) }.to_str()?);
        Ok(d.0.save(&d.1, folder, |_, _| true)?.len() as i32)
    })
}
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
unsafe extern "C" fn live_drag_free(d: *mut Dragged) {
    if !d.is_null() {
        drop(unsafe { Box::from_raw(d) });
    }
}
/// Viewer: the person chose these files here, for this session. The host
/// pastes them where it last typed or clicked. Any thread. False if there is
/// no session: they are never kept for the next, which may be another computer's.
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
unsafe extern "C" fn live_files(paths: *const *const c_char, n: usize) -> bool {
    let path = |p: &*const c_char| unsafe { CStr::from_ptr(*p) }.to_string_lossy().into_owned().into();
    let files = unsafe { std::slice::from_raw_parts(paths, n) }.iter().map(path).collect();
    n > 0 && clip::shared(None).ok().flatten().is_some_and(|c| c.paste(clip::Copied { files, ..Default::default() }))
}
/// Viewer: files that were copied on the host and can be saved here. Gives
/// the offer's number, or 0, and what it is in `out`, which needs 256 bytes.
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
unsafe extern "C" fn live_offered(l: &Live, out: *mut c_char) -> u32 {
    let theirs = l.clip.as_ref().and_then(|c| c.waiting());
    unsafe { say(theirs.as_ref().map(|t| t.says(&named(l))).unwrap_or_default(), out) };
    theirs.map_or(0, |t| t.id)
}
/// Viewer: save the offer `id` in `folder`, all of it or nothing. Waits for it, so
/// not on the session's thread. Negative if it didn't all arrive, or if something
/// else was copied since.
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
unsafe extern "C" fn live_save_files(id: u32, folder: *const c_char) -> i32 {
    status(|| {
        let folder = std::path::Path::new(unsafe { CStr::from_ptr(folder) }.to_str()?);
        let clip = clip::shared(None)?.context("no clipboard")?;
        let theirs = clip.chosen(id)?;
        std::fs::create_dir_all(folder)?;
        Ok(clip.save(&theirs, folder, |_, _| true)?.len() as i32)
    })
}
fn named(l: &Live) -> String {
    let host = l.computer.to_string_lossy();
    if host.is_empty() { "the computer".into() } else { host.into() }
}
/// `out` has 256 bytes.
unsafe fn say(text: String, out: *mut c_char) {
    let n = text.floor_char_boundary(255);
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), n);
        *out.add(n) = 0;
    }
}
/// Viewer: what to show about files and images on their way, "" when nothing
/// is or it takes no time. `out` needs 256 bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn live_copying(l: &Live, out: *mut c_char) {
    unsafe { say(l.clip.as_ref().and_then(|c| c.copying(&named(l))).unwrap_or_default(), out) }
}
/// Viewer: the person stopped them.
#[unsafe(no_mangle)]
extern "C" fn live_copying_stop(l: &Live) {
    if let Some(clip) = &l.clip {
        clip.cancel();
    }
}
/// Call on the session thread on an OS interface change.
#[unsafe(no_mangle)]
extern "C" fn live_path_changed(l: &mut Live) {
    if l.host
        && let Some(route) = l.timing.selected
    {
        l.timing.interface = ice::interface(route);
        l.timing.ice_rtt.clear();
        l.timing.checks.clear();
        l.tx.path_changed(0);
        l.pipe.moved();
    }
}
/// After host close, persist the updated settings only if this returns 1.
#[unsafe(no_mangle)]
extern "C" fn live_save_rate(l: &Live, s: &mut Settings) -> i32 {
    status(|| {
        let Some(pin) = &l.timing.rate_pin else { return Ok(0) };
        let Some((rate, rtt)) = l.tx.stable_rate() else { return Ok(0) };
        // Use the current settings, never a snapshot from before a revocation.
        let mut vault: pair::Vault = serde_json::from_slice(s.credentials()?)?;
        let Some(rates) = vault.rates(pin) else { return Ok(0) };
        rates.save(&l.timing.interface, l.timing.relay, rtt, pair::unix_time(), rate);
        s.store(&vault.bytes()?)?;
        Ok(1)
    })
}
/// Host: the new devices that show a code and wait for it to be typed here.
/// Take it once, before the first live_open; it stays valid while `l` lives,
/// and its functions may be called from any thread.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_desk(l: &Live) -> *const crate::ask::Desk {
    &l.gate.asks.desk
}
/// Those devices as JSON, `[{"id":1,"name":"…","address":"…","via":"tailscale"
/// or "network","seconds":170,"again":false}]`. Returns its bytes without the
/// closing 0, and writes nothing unless all of it fits in `room` bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_desk_list(d: &crate::ask::Desk, out: *mut c_char, room: usize) -> usize {
    unsafe { write_text(&serde_json::to_string(&d.list()).unwrap_or_default(), out, room) }
}
/// Seconds before a code is taken again, after wrong ones.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_desk_wait(d: &crate::ask::Desk) -> u32 {
    d.wait()
}
/// Whether the last typed code was right and the pairing couldn't be saved: for a
/// minute, or until a device asks again.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_desk_unsaved(d: &crate::ask::Desk) -> bool {
    d.unsaved()
}
/// A person typed these four digits for the device `id` (0: the only one).
/// 1 if they are tried now, 0 if not: that device has gone, or it is too soon.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_desk_type(d: &crate::ask::Desk, id: u32, code: *const c_char) -> i32 {
    let code = unsafe { CStr::from_ptr(code) }.to_string_lossy();
    i32::from(d.type_code(id, &code))
}
/// Say no to that device.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_desk_decline(d: &crate::ask::Desk, id: u32) {
    d.decline(id);
}
/// The devices that a paired one let in, `[{"name":"…","by":"…","at":unix}]`,
/// until live_desk_seen. As live_desk_list.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_desk_news(d: &crate::ask::Desk, out: *mut c_char, room: usize) -> usize {
    unsafe { write_text(&serde_json::to_string(&d.news()).unwrap_or_default(), out, room) }
}
/// A person at this computer saw them.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_desk_seen(d: &crate::ask::Desk) {
    d.seen();
}
/// Writes `text` and a 0 if all of it fits in `room` bytes. Its length.
pub(super) unsafe fn write_text(text: &str, out: *mut c_char, room: usize) -> usize {
    if !out.is_null() && text.len() < room {
        unsafe {
            out.copy_from_nonoverlapping(text.as_ptr().cast(), text.len());
            out.add(text.len()).write(0);
        }
    }
    text.len()
}
/// New device: listens on this device's private addresses for a paired phone
/// that reads the QR code, for five minutes. `name` is what the phone shows.
/// Null without a network. Close it when the code leaves the screen.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_invite(name: *const c_char) -> *mut Invite {
    match Invite::new(&unsafe { CStr::from_ptr(name) }.to_string_lossy()) {
        Ok(invite) => Box::into_raw(Box::new(invite)),
        Err(e) => {
            eprintln!("QR code: {e:#}");
            std::ptr::null_mut()
        }
    }
}
/// The QR code's squares, row by row, 1 for dark: `out` gets side x side
/// bytes. Returns the side, or 0 if `room` is too small (41 x 41 is enough).
/// Leave four squares free around it, and draw dark on white.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_invite_squares(i: &Invite, out: *mut u8, room: usize) -> i32 {
    let Ok((side, dark)) = i.squares() else { return 0 };
    if out.is_null() || dark.len() > room {
        return 0;
    }
    let dark: Vec<u8> = dark.into_iter().map(u8::from).collect();
    unsafe { out.copy_from_nonoverlapping(dark.as_ptr(), dark.len()) };
    side as i32
}
/// What the QR code says, for tests. As live_desk_list.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_invite_text(i: &Invite, out: *mut c_char, room: usize) -> usize {
    unsafe { write_text(&i.text(), out, room) }
}
/// A few times a second. 0: waiting. 1: a phone reads it, `out` has its name.
/// 2: done, `out` has `{"by":"Sam's Duo","added":[{"name":"studio",
/// "addresses":["192.168.1.20"],"saved":"…"}],"failed":[{"name":"server",
/// "why":"…"}]}`; `saved` in base64 is what live_open would have saved in
/// Settings. 3: over, make a new one. Negative: `room` is too small, by its
/// size the bytes needed (64 kB is always enough).
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_invite_poll(i: &Invite, out: *mut c_char, room: usize) -> i32 {
    let (state, text) = i.poll();
    if unsafe { write_text(&text, out, room) } >= room {
        return -(text.len() as i32 + 1);
    }
    state
}
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_invite_close(i: *mut Invite) {
    if !i.is_null() {
        drop(unsafe { Box::from_raw(i) });
    }
}
/// Paired device: the new one whose QR code says `text`. `name` is this
/// device's. Null if it can't be, and why in `out` (200 bytes are enough).
/// Up to a few seconds, not for the thread that draws. Only for a code that a
/// person read with this app's own camera page: never for a link.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_vouch(
    text: *const c_char,
    name: *const c_char,
    out: *mut c_char,
    room: usize,
) -> *mut Vouch {
    let (text, name) = unsafe { (CStr::from_ptr(text), CStr::from_ptr(name)) };
    match Vouch::open(&text.to_string_lossy(), &name.to_string_lossy()) {
        Ok(vouch) => {
            unsafe { write_text(&vouch.name, out, room) };
            Box::into_raw(Box::new(vouch))
        }
        Err(e) => {
            unsafe { write_text(&crate::texts::said(&e.to_string()), out, room) };
            std::ptr::null_mut()
        }
    }
}
/// The person tapped Allow: lets the new device into the computer that `s` is
/// this device's pairing with, at `address`. 1, or 0 and why in `out`. Up to
/// ten seconds; several may run at once, on threads of their own.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_vouch_add(
    v: &Vouch,
    s: &Settings,
    address: *const c_char,
    name: *const c_char,
    out: *mut c_char,
    room: usize,
) -> i32 {
    let (address, name) = unsafe { (CStr::from_ptr(address), CStr::from_ptr(name)) };
    let added = s
        .credentials()
        .and_then(|saved| v.add(saved, &address.to_string_lossy(), &name.to_string_lossy()));
    if let Err(e) = &added {
        unsafe { write_text(&crate::texts::said(&e.to_string()), out, room) };
    }
    added.is_ok().into()
}
/// After every live_vouch_add returned: gives the new device its pairings. 0
/// if it has gone.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_vouch_finish(v: &Vouch) -> i32 {
    v.finish().into()
}
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_vouch_close(v: *mut Vouch) {
    if !v.is_null() {
        drop(unsafe { Box::from_raw(v) });
    }
}
/// Viewer: the person gave up on a connect that shows a code (live_open with
/// the code "new"). Any thread. The host's card goes too.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_stop_asking() {
    pair::STOPS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}
/// Test hosts only: one code of this host's own on the next listen, as prompt
/// event 1. What people pair with is the code on the new device (ask.rs).
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_show_code(l: &mut Live) {
    l.gate.requested = l.host;
}
/// Linux starts every listener on a port with the same saved identity, even before pairing.
#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
pub extern "C" fn live_host_identity(s: &mut Settings) -> i32 {
    status(|| {
        ensure!(s.length == 0);
        s.store(&pair::Vault::new(laminar_net::identity()?).bytes()?)?;
        Ok(1)
    })
}
/// A recreated 0.15 list at the same path can belong to another host.
#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
pub extern "C" fn live_same_host(a: &Settings, b: &Settings) -> i32 {
    status(|| {
        let host: pair::Vault = serde_json::from_slice(a.credentials()?)?;
        Ok(host.same_host(b.credentials()?)? as i32)
    })
}
/// Update the 0.15 copy without publishing its stale list to running sessions.
#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
pub extern "C" fn live_remove_copy(s: &mut Settings, before: &Settings, after: &Settings) -> i32 {
    status(|| {
        let was: pair::Vault = serde_json::from_slice(before.credentials()?)?;
        if !was.same_host(s.credentials()?)? { return Ok(0); }
        let now: pair::Vault = serde_json::from_slice(after.credentials()?)?;
        let ids: Vec<_> = was.contacts().map(|c| c.id).filter(|id| !now.has(*id)).collect();
        let Some(saved) = pair::Vault::without(s.credentials()?, &ids)? else { return Ok(0) };
        s.store(&saved)?;
        Ok(1)
    })
}
/// Write viewer IDs and names only. Output must have room for 8192 bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_viewers(s: &Settings, out: *mut c_char) -> i32 {
    status(|| {
        let list = if s.length == 0 {
            String::new()
        } else {
            serde_json::from_slice::<pair::Vault>(s.credentials()?)?.list()
        };
        let bytes = std::ffi::CString::new(list)?;
        let n = bytes.as_bytes_with_nul().len();
        ensure!(n <= 8192 && !out.is_null());
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n) };
        Ok(1)
    })
}
/// The names of the devices that `id` let in, and those they did, one on each
/// line: live_remove_viewer removes them too. Room for 8192 bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_viewer_added(s: &Settings, id: *const c_char, out: *mut c_char) -> i32 {
    status(|| {
        let id = u64::from_str_radix(unsafe { CStr::from_ptr(id) }.to_str()?, 16)?;
        let vault: pair::Vault = serde_json::from_slice(s.credentials()?)?;
        let names: String = vault.added_by(id).iter().filter_map(|id| vault.name(*id)).map(|n| format!("{n}\n")).collect();
        let bytes = std::ffi::CString::new(names)?;
        let n = bytes.as_bytes_with_nul().len();
        ensure!(n <= 8192 && !out.is_null());
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n) };
        Ok(1)
    })
}
/// Host: the prompt's event 6 brought `added`. Load the pairings on file into
/// `s`, call this, and save them.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_add_viewer(s: &mut Settings, added: *const c_char) -> i32 {
    status(|| {
        let added: pair::vouch::Added = serde_json::from_str(unsafe { CStr::from_ptr(added) }.to_str()?)?;
        let saved = added.store(s.credentials()?).inspect_err(|e| pair::vouch::REFUSED.set(Some(e.to_string())))?;
        s.store(&saved)?;
        Ok(1)
    })
}
/// Host: whether `added` paired with a code that a person typed here, so no viewer let it in.
/// That pairs also where viewers may only watch.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_added_by_code(added: *const c_char) -> bool {
    let added = unsafe { CStr::from_ptr(added) }.to_str().ok();
    added.and_then(|a| serde_json::from_str::<pair::vouch::Added>(a).ok()).is_some_and(|a| a.by_code())
}
/// Persist the changed credentials on success, including after the last
/// removal. The devices it let in go too.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_remove_viewer(s: &mut Settings, id: *const c_char) -> i32 {
    remove_viewer(s, unsafe { CStr::from_ptr(id) }, false)
}
/// The same, but those stay.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_remove_viewer_only(s: &mut Settings, id: *const c_char) -> i32 {
    remove_viewer(s, unsafe { CStr::from_ptr(id) }, true)
}
thread_local! {
    /// Taken off a list on this thread, which isn't saved yet: the device, those that
    /// go with it, and the list without them.
    static REMOVING: std::cell::RefCell<Vec<(u64, Vec<u64>, pair::Vault)>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// Every removal goes through here: a person's in an app or a menu, and the command's.
fn remove_viewer(s: &mut Settings, id: &CStr, only: bool) -> i32 {
    status(|| {
        let mut vault: pair::Vault = serde_json::from_slice(s.credentials()?)?;
        let id = id.to_str()?;
        let gone = u64::from_str_radix(id, 16)?;
        let added = if !only { vault.added_by(gone) } else { vec![] };
        vault.remove(id)?;
        for id in &added {
            vault.remove(&format!("{id:016x}"))?;
        }
        s.store(&serde_json::to_vec(&vault)?)?;
        REMOVING.with_borrow_mut(|r| r.push((gone, added, vault)));
        Ok(1)
    })
}
/// Host, on the same thread after live_remove_viewer: whether the list without those
/// devices is on file now. That may be any thread, also during a session. Only then does a
/// host that waits turn them away, does a session of theirs end by itself, and does
/// laminar.log say that they are gone, by ID, as logs hold no names. False: they are
/// still paired.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_removed(saved: bool) {
    let removing = REMOVING.take();
    if !saved {
        return;
    }
    let how = if std::env::args().any(|a| a == "--remove-viewer") { "with --remove-viewer" } else { "in the app" };
    for (id, added, vault) in removing {
        laminar_laminar::diag::line(&format!("Device {id:016x} removed {how}"));
        for with in &added {
            laminar_laminar::diag::line(&format!("Device {with:016x} removed too, as that one let it in"));
        }
        let mut gone = pair::GONE.lock().unwrap();
        gone.push(id);
        gone.extend(added);
        drop(gone);
        crate::beside::kept(&vault);
    }
}
/// Windows host: this session belongs to the new device waiting for administrator permission.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_waiting_for_admin(l: &Live) -> bool {
    l.link.as_ref().is_some_and(|link| l.gate.asks.desk.allowing(std::time::Instant::now())
        .is_some_and(|(_, viewer)| viewer == link.viewer))
}
/// Host, after live_open: whether that open brought this device's pairing, so
/// nothing on file has it yet. `id` as live_viewers lists it.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_paired_now(l: &Live, id: *const c_char) -> bool {
    let id = unsafe { CStr::from_ptr(id) }.to_string_lossy();
    u64::from_str_radix(&id, 16).is_ok_and(|id| l.fresh.contains(&id))
}
/// Host, after live_open: `opened` is the list it came back with, `file` the
/// one saved now, which counts. `opened` becomes that list, with the devices this
/// open paired, and with the login key the connected one brought if it's still on
/// file. So saving it brings back nobody who was removed, and loses nobody who was
/// let in, however old the host's own copy is. The connected device is first.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_settle_pairings(l: &Live, opened: &mut Settings, file: &Settings) -> i32 {
    status(|| {
        // Nothing on file yet: the first pairing.
        if opened.length > 0 && file.length > 0 {
            let brought = l.link.as_ref().is_some_and(|link| link.login_changed);
            let settled = pair::Vault::settled(file.credentials()?, opened.credentials()?, &l.fresh, brought)?;
            opened.store(&settled)?;
        }
        Ok(1)
    })
}
/// Host, after every live_open that it goes on with, and after live_settle_pairings:
/// whether the list is on file now, or needn't be (live_new_pairing). Only then is a
/// typed code reported as right, here and to the device, which waits for it. False: close
/// this session, because the device that connected is new and nothing has it. One that
/// was paired before may stay.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_saved(l: &mut Live, saved: bool) -> bool {
    let Some(link) = &l.link else { return false };
    let (viewer, pairing) = (link.viewer, link.pairing);
    let stays = saved || !(pairing || l.fresh.contains(&viewer));
    if saved {
        l.busy_paired = None;
    }
    if stays {
        if l.trying_here() {
            l.gate.typed_right(viewer);
            // The device waits for this. If it is gone, it has to pair again.
            if let Err(e) = l.confirm() {
                eprintln!("A new device is on the list, but left before it heard so: {e:#}");
            }
        }
        return true;
    }
    if l.trying_here() {
        l.gate.typed_unsaved();
    }
    if pairing {
        l.ended = Some(Ended::Removed); // It has to pair again.
    }
    false
}
/// Host, on the session's thread: whether the connected viewer was removed on this computer
/// (live_removed, live_pairings). The session ends by itself then, and that viewer hears why.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_viewer_removed(l: &Live) -> bool {
    l.timing.viewer_removed || l.link.as_ref().is_some_and(|link| pair::GONE.lock().unwrap().contains(&link.viewer))
}
/// Host: the paired viewers changed during a session (a viewer removed).
/// Only viewers still paired may take over, and removing the session's own
/// viewer ends the session. Returns 0 when the session's own viewer is no
/// longer paired: right after live_open, close it instead of serving.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_pairings(l: &mut Live, s: &Settings) -> i32 {
    status(|| {
        let mut saved = s.credentials()?.to_vec();
        // A device paired while busy stays until the host has saved it.
        if let Some((pending, ids)) = &l.busy_paired {
            match pair::Vault::adopt(&saved, pending, ids) {
                Ok(merged) => saved = merged,
                // Never added: drop it rather than fail every check after.
                Err(e) => {
                    eprintln!("pairing made while busy dropped: {e:#}");
                    l.busy_paired = None;
                }
            }
        }
        let vault: pair::Vault = serde_json::from_slice(&saved)?;
        if let Some(link) = &l.link {
            let current: pair::Vault = serde_json::from_slice(&link.saved)?;
            l.timing.viewer_removed = !vault.has(current.viewer_id());
        }
        let removed = l.timing.viewer_removed;
        l.timing.pairings_vault = Some(vault);
        l.pairings = Some(saved);
        Ok(if removed { 0 } else { 1 })
    })
}
#[cfg(not(target_family = "wasm"))]
/// Whether Laminar answers there, for the choice among several open ports:
/// 1 a test host's code is open, 2 its list is full, 3 yes, 0 one from before
/// 0.10 in a session. A host of 0.10 or 0.11 may show its old code for it.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_knock(address: *const c_char) -> i32 {
    use std::io::{Read, Write};
    status(|| {
        let addr = unsafe { CStr::from_ptr(address) }
            .to_str()?
            .to_socket_addrs()?
            .find(|a| pair::allowed(a.ip()))
            .context("private address required")?;
        let mut tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
        tcp.set_read_timeout(Some(Duration::from_secs(4)))?;
        tcp.write_all(b"?")?;
        let mut tag = [0];
        Ok(match tcp.read(&mut tag) {
            Ok(1) if tag == *b"!" => 0,
            Ok(1) if tag == *b"#" => 2,
            Ok(1) if tag == *b"-" => 3,
            Ok(1) if tag == *b"+" => 1,
            _ => -1,
        })
    })
}
// Never advertise the rendezvous capability itself. The public identifier
// survives address changes and can be recovered from pre-discovery vaults.
#[cfg(not(target_family = "wasm"))]
pub(super) fn discovery_id(l: &mut Live, settings: &Settings) -> Result<String> {
    use sha2::{Digest, Sha256};
    let saved = settings.credentials()?;
    ensure!(l.host || !saved.is_empty());
    let route = pair::route_id(l.host, saved, &mut l.identity, "")?;
    let digest = Sha256::new().chain_update(b"laminar/discovery/1").chain_update(route).finalize();
    Ok(format!("{:x}", digest)[..32].to_owned())
}
#[cfg(not(target_family = "wasm"))]
/// Output must have room for 32 hex digits and NUL.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_discovery_id(
    l: &mut Live,
    settings: &Settings,
    out: *mut c_char,
) -> i32 {
    status(|| {
        let id = std::ffi::CString::new(discovery_id(l, settings)?)?;
        unsafe { std::ptr::copy_nonoverlapping(id.as_ptr(), out, 33) };
        Ok(1)
    })
}
/// Viewer: 1 if the saved pairing is from before per-viewer ids. Such a
/// viewer cannot take a session from another device (it has no sealed id
/// to prove), so it has to pair again; 0 otherwise, or with nothing saved.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_legacy(settings: &Settings) -> i32 {
    let legacy = || -> Result<bool> {
        let saved = settings.credentials()?;
        if saved.is_empty() {
            return Ok(false);
        }
        Ok(serde_json::from_slice::<pair::Vault>(saved)?.current.legacy())
    };
    legacy().map_or(0, i32::from)
}
/// What this computer or device is called: on a host for the viewers, on a
/// viewer for the host's pairing card and its list. Without it a viewer gives
/// its host name, which on phones and TVs says nothing.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_set_computer(l: &mut Live, name: *const c_char) -> i32 {
    status(|| {
        let name = unsafe { CStr::from_ptr(name) };
        ensure!(name.to_str()?.len() <= 255);
        if !l.host {
            l.gate.asks.name = name.to_str()?.to_owned();
            return Ok(1);
        }
        l.computer = name.to_owned();
        Ok(1)
    })
}
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_windows(l: &Live) -> i32 {
    l.remote_windows.into()
}

/// 1 if the host is a Mac (hosts that say so).
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_mac(l: &Live) -> i32 {
    l.remote_mac.into()
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn live_computer(l: &Live) -> *const c_char {
    l.computer.as_ptr()
}
// Reserve the actual listener before publishing. Explicit loopback, tailnet
// and outbound rendezvous routes stay out of local discovery.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_lan_port(l: &mut Live, address: *const c_char) -> i32 {
    status(|| {
        ensure!(l.host && !l.listener.is_some());
        let addr =
            unsafe { CStr::from_ptr(address) }.to_str()?.parse::<std::net::SocketAddrV4>()?;
        // With --lan a tailnet host is also found on this network: the LAN
        // listeners open here, before the advertisement goes out.
        // Automatic (`--bind auto:PORT`) starts on this computer alone. So
        // does a kept address, and that one decides instead.
        let own = l.listener.kept.unwrap_or(*addr.ip());
        let lan = l.listener.lan
            && pair::allowed(own.into())
            && (l.listener.tailnet || !own.is_loopback());
        if !(own.is_private() || lan) || addr.port() == 0 {
            return Ok(0);
        }
        l.listener.bind(addr.into())?;
        l.listener.refresh(std::time::Instant::now());
        Ok(i32::from(addr.port()))
    })
}
/// Host: `--bind auto:PORT`. Also listen on Tailscale's address while
/// Tailscale runs, following it as it comes and goes. The host itself gives
/// 127.0.0.1:PORT as its address. Call before live_lan_port and live_open.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_listen_tailnet(l: &mut Live, on: i32) -> i32 {
    status(|| {
        ensure!(l.host);
        l.listener.tailnet = on != 0;
        Ok(1)
    })
}
/// Host: the one IPv4 address an earlier host was set to. Listen there while
/// this computer has it, and on Tailscale's once it is gone. The host itself
/// gives 127.0.0.1:PORT as its address. Call before live_lan_port and live_open.
/// Fails for a public address: the host must stop then.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_listen_kept(l: &mut Live, ip: *const c_char) -> i32 {
    status(|| {
        ensure!(l.host && !ip.is_null());
        let ip: std::net::Ipv4Addr = unsafe { CStr::from_ptr(ip) }.to_str()?.parse()?;
        ensure!(pair::allowed(ip.into()), "not a private or Tailscale address");
        l.listener.kept = Some(ip);
        Ok(1)
    })
}
/// Host: also listen on this computer's own Ethernet and Wi-Fi addresses
/// (private ones only), on the --bind port, following address changes.
/// `allow`, if given, is asked per interface index; the Windows host uses it
/// to skip networks marked Public. Call before live_lan_port and live_open.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_listen_lan(
    l: &mut Live,
    on: i32,
    allow: Option<extern "C" fn(u32) -> i32>,
) -> i32 {
    status(|| {
        ensure!(l.host);
        l.listener.lan = on != 0;
        l.listener.allow = allow;
        Ok(1)
    })
}
/// Host: this computer's own Ethernet and Wi-Fi addresses that --lan
/// listens on now (`allow` as for live_listen_lan), comma-separated, so a
/// host announces itself only where it listens. Returns the count, or -1 if
/// `out` is too small.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_lan_addresses(
    allow: Option<extern "C" fn(u32) -> i32>,
    out: *mut c_char,
    size: usize,
) -> i32 {
    let ips = crate::listen::lan_addresses(allow);
    let text = ips.iter().map(|ip| ip.to_string()).collect::<Vec<_>>().join(",");
    if out.is_null() || text.len() + 1 > size {
        return -1;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast::<u8>(), text.len());
        *out.add(text.len()) = 0;
    }
    ips.len() as i32
}
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_reachable(address: *const c_char) -> i32 {
    let Some(addrs) =
        unsafe { CStr::from_ptr(address) }.to_str().ok().and_then(|a| a.to_socket_addrs().ok())
    else {
        return 0;
    };
    i32::from(
        addrs
            .filter(|a| pair::allowed(a.ip()))
            .take(4)
            .any(|a| TcpStream::connect_timeout(&a, Duration::from_millis(900)).is_ok()),
    )
}
/// Viewer: the address to dial for what someone typed. Without a port this
/// tries those a host may have, for a few seconds at most: not on the main thread.
/// Returns its length, or -1 when `out` is too small.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_find(typed: *const c_char, out: *mut c_char, size: usize) -> i32 {
    status(|| {
        let found = std::ffi::CString::new(crate::viewer::find(unsafe { CStr::from_ptr(typed) }.to_str()?))?;
        let bytes = found.as_bytes_with_nul();
        ensure!(!out.is_null() && bytes.len() <= size);
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr().cast(), out, bytes.len()) };
        Ok(bytes.len() as i32 - 1)
    })
}
pub(super) fn rendezvous_addr(name: &str) -> Result<std::net::SocketAddr> {
    let mut addrs = name.to_socket_addrs()?;
    let first = addrs.next().context("rendezvous address")?;
    Ok(if first.is_ipv4() { first } else { addrs.find(|a| a.is_ipv4()).unwrap_or(first) })
}
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_waiting(
    address: *const c_char,
    input: *const c_char,
    settings: &Settings,
) -> i32 {
    let query = || -> Result<i32> {
        let saved = settings.credentials()?;
        let id =
            pair::route_id(false, saved, &mut None, unsafe { CStr::from_ptr(input) }.to_str()?)?;
        let addr = rendezvous_addr(unsafe { CStr::from_ptr(address) }.to_str()?)?;
        Ok(laminar_rendezvous::waiting(addr, &id)?.map_or(-1, i32::from))
    };
    query().unwrap_or(0)
}
/// Host: the next live_close ends the session on purpose: 2 Disconnect,
/// 3 the viewer was removed, 4 the host is restarting (viewers dial again
/// at once), 5 a permission prompt is up on the host (viewers dial again
/// later). Viewer: -1 reads why the last session ended (0 unknown, 2 to 5
/// as above, 6 this device has no HEVC decoder). Takeover is read from live_path.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_end(l: &mut Live, reason: i32) -> i32 {
    if l.host && reason >= 0 {
        l.ended = match reason {
            2 if crate::beside::replaced() => Some(Ended::Restarting),
            2 => Some(Ended::Disconnected),
            3 => Some(Ended::Removed),
            4 => Some(Ended::Restarting),
            5 => Some(Ended::Asking),
            _ => None,
        };
    }
    l.ended.map_or(0, Ended::code)
}
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_path(l: &Live) -> *const c_char {
    match l.path {
        pair::BUSY => c"The computer is in use. End the other session first.", // English
        pair::TAKEN_OVER => c"Another device took over this session.", // English
        pair::DISCONNECTED => c"Someone ended this session on the computer.", // English
        pair::REMOVED => c"This device was removed from the computer.", // English
        pair::RESTARTING => c"Laminar is restarting on the computer.", // English
        pair::ASKING => c"The computer may be asking for permission. Someone there needs to respond.", // English
        "no HEVC decoder" => c"no HEVC decoder",
        pair::FULL => c"The computer has reached its limit of paired devices. Remove one in Laminar there first.", // English
        pair::ASK_OLD => c"Couldn’t pair. Laminar on the computer may need an update.", // English
        pair::ASK_OFF => c"The computer isn’t accepting new devices. Turn on Let new devices pair in Laminar there.", // English
        pair::FORGOTTEN => c"The computer doesn’t recognize this device. Pair again to connect.", // English
        pair::ASK_UNSAVED => c"The computer couldn’t save the pairing. Try again.", // English
        pair::ASK_LATE => c"No one typed the code on the computer in time. Try again.", // English
        pair::ASK_DECLINED => c"Someone at the computer declined.", // English
        pair::ASK_STOPPED => c"Pairing stopped.", // English
        pair::ASK_WRONG => c"The codes didn’t match. If you typed them correctly, someone may be intercepting the connection.", // English
        pair::UNAVAILABLE => c"The computer is busy or can’t be reached. End any other session on it and try again.", // English
        ice::STRICT => c"can't reach: both networks are strict",
        ice::UNREACHABLE => c"can't reach: no direct UDP path",
        "direct LAN" => c"direct LAN",
        "tailnet" => c"tailnet",
        "internet, direct" => c"internet, direct",
        _ => c"",
    }
    .as_ptr()
}
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_open(
    l: &mut Live,
    addr: *const c_char,
    code: *const c_char,
    stun: *const c_char,
    rendezvous: *const c_char,
    s: &mut Settings,
) -> i32 {
    status(|| unsafe {
        l.connect(
            CStr::from_ptr(addr).to_str()?,
            CStr::from_ptr(code).to_str()?,
            CStr::from_ptr(stun).to_str()?,
            CStr::from_ptr(rendezvous).to_str()?,
            s,
        )?;
        Ok(1)
    })
}
/// Viewer: whether the next connect is a person's own, which takes the
/// session from another viewer (1), or an automatic reconnect that waits
/// while the host is busy (0, the default). -1 only reads it.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_takeover(l: &mut Live, on: i32) -> i32 {
    if on >= 0 {
        l.takeover = on != 0;
    }
    i32::from(l.takeover)
}
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_reconfigure(l: &mut Live) -> i32 {
    if !l.host {
        l.timing.reconfigure = l.timing.own_size;
    }
    i32::from(l.timing.reconfigure)
}
/// Viewer: the app was put away, not disconnected. The next live_close says so,
/// and the host treats it as a lost link: its display waits for a return.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_away(l: &mut Live) {
    #[cfg(not(target_family = "wasm"))]
    locked::live_locked_control(l, None);
    l.timing.away = !l.host;
}

pub(super) fn display_id(pin: &str, w: u32, h: u32, hz: u32) -> [u8; 16] {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"Laminar SudoVDA v1"); // English
    hash.update(pin.as_bytes());
    for n in [w, h, hz] {
        hash.update(n.to_le_bytes());
    }
    let mut id: [u8; 16] = hash.finalize()[..16].try_into().unwrap();
    // UUIDv8 in Windows GUID memory order.
    id[7] = 0x80 | (id[7] & 15);
    id[8] = 0x80 | (id[8] & 63);
    id
}

/// Output must have room for 16 bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_display_id(s: &Settings, hz: u32, out: *mut u8) -> i32 {
    status(|| {
        let vault: pair::Vault = serde_json::from_slice(s.credentials()?)?;
        ensure!(!vault.current.pin.is_empty());
        ensure!(!out.is_null());
        unsafe {
            out.copy_from_nonoverlapping(
                display_id(&vault.current.pin, s.width, s.height, hz).as_ptr(),
                16,
            )
        };
        Ok(1)
    })
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn live_listening(l: &Live) -> i32 {
    i32::from(l.listener.is_some())
}
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_outbound(l: &Live) -> u64 {
    l.timing.outbound
}
/// 0 negotiating, 1 ready, 2 ready with imminent pacing deadline, 3 host: handle input and step again.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_step(l: &mut Live) -> i32 {
    status(|| {
        let r = l.step();
        if let Err(e) = &r {
            l.timing.failed = true;
            l.left = left(e);
            if l.host {
                eprintln!("viewer left: {}", end_reason(e));
                if l.left == 1 && !l.gate.alone {
                    l.launch.left();
                }
            }
            l.frames.ended(clock(), e);
            l.reports.note(clock(), &format!("end-{}", end_reason(e)));
        }
        r
    })
}
/// Host: how a session ended, for what to do with its display. 1 the
/// viewer left on purpose or was removed here, 2 another viewer is taking over, 3 the viewer is
/// resizing, 0 the link was lost, or a phone put its app away (or anything else).
pub(crate) fn left(e: &anyhow::Error) -> i32 {
    match e.to_string().as_str() {
        pair::PEER_ENDED | "viewer removed" => 1,
        "another device took over" | "silent peer replaced by a new dial" => 2,
        "viewer resizing" => 3,
        _ => 0,
    }
}
/// The screen choices that do something on the host, one bit for each value of
/// Settings.pc_screen: 1 a separate display, 2 its own screen, 4 viewer only.
/// Host: 1 to 7 sets them, before live_open. Viewer: -1 reads what the host
/// said, 0 if it is too old to say. Then offer all three.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_screens(l: &mut Live, choices: i32) -> i32 {
    if l.host && (1..8).contains(&choices) {
        l.screens = choices as u32;
    }
    l.screens as i32
}
/// Viewer, before live_open: the id of the launcher to open on a person's own
/// connect, from live_launchers. Empty, the default, for the plain desktop.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_start_in(l: &mut Live, id: *const c_char) {
    l.start_in = unsafe { CStr::from_ptr(id) }.to_string_lossy().into_owned();
}
/// Viewer, before live_open: the id of the host's monitor to show with
/// Settings.pc_screen 1, from live_monitor_list. Empty, the default, for the main one.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_show_monitor(l: &mut Live, id: *const c_char) {
    l.monitor = unsafe { CStr::from_ptr(id) }.to_string_lossy().into_owned();
}
/// Both, once live_open has returned: the id of the monitor this session shows, in
/// `out`, which needs 256 bytes. Empty: the main one, or a separate display.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_showing(l: &Live, out: *mut c_char) {
    unsafe { say(l.showing.clone(), out) }
}
/// Viewer: the host's own monitors, the main one first, as JSON: [{"id":"..",
/// "name":"Dell","x":0,"y":0,"width":3440,"height":1440}, ...]. Returns the count,
/// or -1 if `out` is too small; 4096 is always enough. 0 if the host is too old to say.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_monitor_list(l: &Live, out: *mut c_char, size: usize) -> i32 {
    unsafe { list(&l.monitors, out, size) }
}
/// Viewer: those of live_monitor_list that a further window can show beside this one's
/// picture (live_beside_at), in the same form.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_further(l: &Live, out: *mut c_char, size: usize) -> i32 {
    unsafe { list(&l.further, out, size) }
}
/// Viewer: one more monitor, by its id, of the computer that another session of this device
/// streams from at `address`: the address to live_open it at, with Settings.pc_screen 1 and
/// live_show_monitor. It takes a few seconds, as a second host starts there, and is asked
/// anew for every connect. That stream has no sound, clipboard or files, and ends with
/// the first one. Returns the length, 0 if the computer has no such picture for this device
/// (any more), -1 if it couldn't be asked.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_beside_at(
    address: *const c_char,
    settings: &Settings,
    monitor: *const c_char,
    out: *mut c_char,
    size: usize,
) -> i32 {
    status(|| {
        let text = |s| unsafe { CStr::from_ptr(s) }.to_str();
        let at = match crate::viewer::Viewer::beside(text(address)?, settings.credentials()?, text(monitor)?) {
            Err(e) if e.to_string() == crate::NO_FURTHER => return Ok(0),
            at => at?,
        };
        let at = std::ffi::CString::new(at.to_string())?;
        let bytes = at.as_bytes_with_nul();
        ensure!(!out.is_null() && bytes.len() <= size);
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr().cast(), out, bytes.len()) };
        Ok(bytes.len() as i32 - 1)
    })
}
/// Viewer: the launchers the host has, as JSON: [["steam","Steam Big
/// Picture"], ...]. Returns the count, or -1 if `out` is too small; 4096 is
/// always enough.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_launchers(l: &Live, out: *mut c_char, size: usize) -> i32 {
    unsafe { list(&l.launchers, out, size) }
}
unsafe fn list<T: serde::Serialize>(all: &[T], out: *mut c_char, size: usize) -> i32 {
    let text = serde_json::to_string(all).unwrap_or_default();
    if out.is_null() || text.len() + 1 > size {
        return -1;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast::<u8>(), text.len());
        *out.add(text.len()) = 0;
    }
    all.len() as i32
}
/// Viewer: the same list as it is now, asked of a paired computer without
/// connecting. It ends no session and starts none. Takes up to 5 s, so not on the
/// main thread. -1: no answer, also from a host that is too old, so what it had
/// at the last connect still stands. `monitors` gets what live_monitor_list gives
/// after a connect, [] from a host that is too old to say. It has `size` bytes too.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_offer(
    address: *const c_char,
    settings: &Settings,
    out: *mut c_char,
    monitors: *mut c_char,
    size: usize,
) -> i32 {
    status(|| {
        let offer = crate::viewer::Viewer::offer(
            unsafe { CStr::from_ptr(address) }.to_str()?,
            settings.credentials()?,
        );
        let Some(offer) = offer else { return Ok(-1) };
        ensure!(unsafe { list(&offer.1, monitors, size) } >= 0);
        Ok(unsafe { list(&offer.0, out, size) })
    })
}
/// Viewer: after a person's connect that nothing answered, wakes the computer in
/// `settings`: from this device, or with `address` and `by` through another computer
/// paired with here, so call it once for each. Returns at once. 1: it can be woken, so keep dialing for a
/// minute. 0: something answered, or it never said how.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_wake(
    l: &Live,
    settings: &Settings,
    address: *const c_char,
    by: Option<&Settings>,
) -> i32 {
    status(|| {
        if !l.silent {
            return Ok(0);
        }
        let by = match by {
            Some(by) => Some((unsafe { CStr::from_ptr(address) }.to_str()?.to_owned(), by.credentials()?.to_vec())),
            None => None,
        };
        Ok(crate::wake::start(settings.credentials()?, by).into())
    })
}
/// Viewer: 1 if the host offers a display at the viewer's size, but couldn't
/// set it up this time and shows its own screen instead. Never 1 when the
/// viewer asked for the host's own screen, or for a host too old to say.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_screen_failed(l: &Live) -> i32 {
    l.screen_failed.into()
}
/// Host: how the last session ended (see `left`). A host keeps its display
/// a while after 0, so a short reconnect moves nothing, and through 2 and 3.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_left(l: &Live) -> i32 {
    // Removed here, and a host asks before it closes.
    #[cfg(not(target_family = "wasm"))]
    if l.host && live_viewer_removed(l) {
        return 1;
    }
    l.left
}
/// Why a session ended. Known reasons by name, an I/O error by kind,
/// anything else as `other`: an error's text can carry an address.
pub(super) fn end_reason(e: &anyhow::Error) -> String {
    const KNOWN: [&str; 8] = [
        "viewer never arrived",
        "UDP consent expired", // English
        "peer ended session",
        "viewer resizing",
        "viewer away",
        "silent peer replaced by a new dial",
        "control backlog",
        "setup backlog",
    ];
    let text = e.to_string();
    let why = match (KNOWN.iter().find(|k| text == **k), e.downcast_ref::<std::io::Error>()) {
        (Some(k), _) => k.to_string(),
        (None, Some(io)) => format!("io {:?}", io.kind()),
        _ => "other".into(),
    };
    why.replace(' ', "-")
}
/// Host trouble that explains a bad second: 1 an encoder restarted, 2 capture
/// stopped, 3 the host lost its network link, 4 the link is back. Call it on
/// the session thread, never from inside live_frame.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_event(l: &mut Live, kind: i32) {
    let what = match kind {
        1 => "encoder-restart",
        2 => "capture-stopped",
        3 => "link-down",
        4 => "link-up",
        _ => return,
    };
    laminar_laminar::diag::line(&format!("event {what}"));
    l.frames.event(clock(), what);
    l.reports.note(clock(), what);
}
/// When the display drew the picture captured at capture, for the session log. A
/// long gap between captures is the program's if this is late too, and ours if not.
/// 0 if the display never said, and a timer found the picture. `looks` is how many
/// copies of the screen it took to find it.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_drawn(l: &mut Live, capture: u64, drawn: u64, looks: u32) {
    l.reports.drawn(clock(), capture, drawn, looks);
}
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_controlling(l: &mut Live, enabled: i32) -> i32 {
    status(|| {
        ensure!(l.host);
        l.control(Message::Controlling(enabled != 0))?;
        l.timing.controlling = enabled != 0;
        if enabled == 0 {
            l.dictation.desk.cancel(dictate::LOST_CONTROL);
        }
        Ok(1)
    })
}
/// `asking`: what it is, if it is locked, or None from a host that can't tell.
pub(super) fn live_locked(l: &mut Live, locked: bool, asking: Option<bool>) -> i32 {
    status(|| {
        ensure!(l.host);
        if l.negotiated.has(caps::Capability::AdminFront)
            && let Some(probe) = l.adapter.admin_front
        {
            let on = !locked && !asking.unwrap_or(false) && probe();
            if l.timing.admin_front != Some(on) {
                l.control(Message::AdminFront(on))?;
                l.timing.admin_front = Some(on);
            }
        }
        if let Some(asking) = asking
            && locked
            && l.timing.asking != asking
            && l.negotiated.has(caps::Capability::Asking)
        {
            l.control(Message::Asking(asking))?;
            l.timing.asking = asking;
        }
        if locked {
            l.dictation.desk.lose_place();
        }
        if l.timing.locked != locked {
            l.control(Message::Locked(locked))?;
            l.timing.locked = locked;
            if locked {
                l.dictation.desk.cancel(crate::listed!("Dictation stopped: the computer is locked"));
            }
        }
        Ok(1)
    })
}
pub(super) fn live_playing(l: &mut Live, playing: bool) -> i32 {
    status(|| {
        ensure!(l.host);
        if l.negotiated.has(caps::Capability::Playing) && l.timing.pad_idle == playing {
            l.control(Message::Playing(playing))?;
            l.timing.pad_idle = !playing;
        }
        Ok(1)
    })
}
/// Viewer: a key on the phone's key row (an Apple key, as kind 9 carries
/// it) goes down or up, with the modifiers latched for it (Holds::lend). An older
/// host gets it as a press when it goes down. The result is live_input's, or 0
/// when nothing was sent.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_key_hold(l: &mut Live, key: u16, down: bool, modifiers: u16) -> i32 {
    match super::input::virtual_usage(key).filter(|_| live_physical_keys(l)) {
        Some(usage) => live_key_lend(l, usage, down, modifiers),
        None if down => {
            let modifiers = if key == 55 { 0 } else { modifiers };
            live_input(l, &mut Action { kind: 9, key, modifiers, ..Default::default() })
        }
        None => 0,
    }
}
/// Viewer: a key drawn on the screen, by its USB usage, goes down or up with
/// the modifiers latched for it. 1 when sent, 0 when the host can't take it.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_key_lend(l: &mut Live, usage: u16, down: bool, modifiers: u16) -> i32 {
    if !live_physical_keys(l) || super::input::physical_key(usage).is_none() {
        return 0;
    }
    let all = l.held.lend(usage, down, modifiers);
    all.into_iter().fold(0, |sent, mut a| match live_input(l, &mut a) {
        failed if failed < 0 || sent < 0 => failed.min(sent),
        now => now,
    })
}
/// Viewer: whether a keyboard's key (USB usage) that makes `typed` here goes to
/// the host as a key, or else as that text (input::as_key).
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_as_key(usage: u16, typed: u32, modifiers: u16, playing: bool) -> bool {
    super::input::as_key(usage, typed, modifiers, playing)
}
/// The USB usage of a Mac's virtual key code, or 0.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_mac_usage(key: u16) -> u16 {
    (4..=231u16).find(|&u| super::input::physical_key(u) == Some(key)).unwrap_or(0)
}
/// Viewer: whether the host holds keys down and up (kinds 11 and 12).
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_physical_keys(l: &Live) -> bool {
    l.negotiated.has(caps::Capability::PhysicalKeys)
}
/// Viewer: a key of a Mac's own keyboard (its virtual key code, modifiers
/// included) goes down or up, held on the host for as long as it is held
/// here; another down while held is the key repeating. 1 when sent, 0
/// when the host can't take physical keys (the caller types text instead)
/// or the key has no usage, so nothing was sent.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_mac_key(l: &mut Live, key: u16, down: bool, modifiers: u16) -> i32 {
    if !l.negotiated.has(caps::Capability::PhysicalKeys) {
        return 0;
    }
    live_hid_key(l, live_mac_usage(key), down, modifiers)
}
/// Viewer: a hardware keyboard key by its USB usage (as iPadOS and
/// Android report them) goes down or up, held on the host as here; see
/// live_mac_key.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_hid_key(l: &mut Live, usage: u16, down: bool, modifiers: u16) -> i32 {
    if !l.negotiated.has(caps::Capability::PhysicalKeys) || super::input::physical_key(usage).is_none() {
        return 0;
    }
    let Some(mut a) = l.held.set(usage, down, modifiers) else { return 0 };
    live_input(l, &mut a).max(0).min(1)
}
/// Viewer: a key combination from a button of the person's own (USB
/// usages, modifiers first, as Command Space is [227, 44]): each goes down in
/// turn and up in reverse, as a hand would press them. Keys already held stay
/// held. 1 when sent, 0 when the host can't take held keys or a usage is
/// unknown, so nothing was sent.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_combo(l: &mut Live, keys: *const u16, n: usize) -> i32 {
    if keys.is_null() {
        return 0;
    }
    l.combo(unsafe { std::slice::from_raw_parts(keys, n) }) as i32
}
impl Live {
    /// A shortcut's keys, as USB usages with the modifiers first, pressed
    /// together on the host: each one down in order, then up in reverse.
    /// Keys already held stay as they are. False when nothing was sent: the
    /// host can't take keys, or one of them is unknown. Every viewer's
    /// shortcuts come here (live_combo, Viewer::combo).
    pub(crate) fn combo(&mut self, keys: &[u16]) -> bool {
        if keys.is_empty() || keys.len() > 8 || !self.negotiated.has(caps::Capability::PhysicalKeys) {
            return false;
        }
        if keys.iter().any(|&u| super::input::physical_key(u).is_none()) {
            return false;
        }
        for mut a in combo_actions(keys, self.held.down()) {
            if live_input(self, &mut a) < 0 {
                return false;
            }
        }
        true
    }
}
/// What a shortcut sends: each key not already held goes down in turn, then
/// up in reverse, every one carrying the modifiers down at that moment
/// (those the person holds counted in), so a Mac host sees Command Space and
/// not a plain space.
pub(crate) fn combo_actions(keys: &[u16], held: &[u16]) -> Vec<Action> {
    use super::input::modifier_bit;
    let mut down = held.iter().fold(0, |m, &u| m | modifier_bit(u));
    let fresh: Vec<u16> = keys.iter().copied().filter(|u| !held.contains(u)).collect();
    let mut out = Vec::new();
    for &key in &fresh {
        down |= modifier_bit(key);
        out.push(Action { kind: 11, key, modifiers: down, ..Default::default() });
    }
    for &key in fresh.iter().rev() {
        // A modifier's own up already goes without its bit, unless the
        // person still holds one like it.
        if !held.iter().any(|&h| modifier_bit(h) & modifier_bit(key) != 0) {
            down &= !modifier_bit(key);
        }
        out.push(Action { kind: 12, key, modifiers: down, ..Default::default() });
    }
    out
}
/// Viewer: lets go of every key on the row that is still down, as when the
/// app leaves the screen. How many were let go.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_keys_up(l: &mut Live) -> i32 {
    let mut sent = 0;
    for mut a in l.held.release() {
        sent += live_input(l, &mut a).max(0);
    }
    sent
}
/// Client sends, host dequeues. Report only successful dispatch.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_input(l: &mut Live, a: &mut Action) -> i32 {
    status(|| {
        if !l.host {
            if a.kind == 10 && !(l.timing.phone_session && l.timing.controlling) {
                return Ok(0);
            }
            let function =
                a.kind == 9 && matches!(a.key, 96..=101 | 103 | 109 | 111 | 118 | 120 | 122);
            if function && !l.negotiated.has(ExtendedInput) {
                return Ok(0);
            }
            // An older host would end the session over one of these.
            if matches!(a.kind, 2 | 6 | 7) && a.key > 2 && !l.negotiated.has(caps::Capability::MouseButtons) {
                return Ok(0);
            }
            let t = clock();
            l.reports.quiet_until = t + 150_000_000;
            l.frames.input(t, a);
            // Only ordinary input gets an epoch, repeats or a pending pointer ack.
            #[cfg(not(target_family = "wasm"))]
            if l.route(Some(*a))? { return Ok(1); }
            l.send_input(*a)?;
            if matches!(a.kind, 1 | 8) {
                l.timing.pending_input = l.timing.pending_input.max(a.input_seq);
            }
            l.flush()?;
            let done = clock();
            l.frames.input_delay(done, done.saturating_sub(t));
            return Ok(1);
        }
        if !l.ready() {
            return Ok(0);
        }
        // The host reports an applied motion synchronously before asking
        // for another action. A rejected event must never be acknowledged
        // by a later OS sample or by an unrelated button.
        l.timing.pending_input = 0;
        let Some(action) = l.next_input() else {
            l.timing.key_arrival = 0;
            return Ok(0);
        };

        if matches!(action.kind, 1 | 8) && action.input_seq > l.timing.input_ack {
            // Publish the acknowledgement atomically with the applied coordinates.
            l.timing.pending_input = action.input_seq;
        }
        let now = clock();
        if !matches!(action.kind, 1 | 8) && l.timing.key_arrival != 0 {
            l.timing.key_waited = now.saturating_sub(l.timing.key_arrival);
            l.frames.key_wait(now, l.timing.key_waited);
            // Later keys came in the same burst or after it: worst case kept.
            if l.inputs.iter().all(|a| matches!(a.kind, 1 | 8)) {
                l.timing.key_arrival = 0;
            }
        }
        l.frames.input(now, &action);
        *a = action;
        Ok(1)
    })
}
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_quality(l: &mut Live, path: *const c_char) -> i32 {
    status(|| {
        ensure!(l.tap.is_none() && (l.w, l.h) == (1920, 1080));
        l.tap = Some(quality::Tap::start(unsafe { CStr::from_ptr(path) }.to_str()?)?);
        Ok(1)
    })
}
/// Input contains height rows, each stride bytes long.
/// Returns 2 if the picture differs from the one before, else 1.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_frame(
    l: &mut Live,
    p: *const u8,
    stride: usize,
    t: u64,
    scene: u32,
) -> i32 {
    status(|| {
        ensure!(stride >= l.w as usize * 4 && l.host && l.w > 0);
        l.tx.lent(); // nothing promises that these pixels stay
        let (before, waiting) = (l.latest.id, l.waiting_capture);
        l.frame(unsafe { slice::from_raw_parts(p, stride * l.h as usize) }, stride, t, scene, None)?;
        Ok(1 + i32::from(l.latest.id != before && !waiting))
    })
}
/// live_frame from a host that has compared the picture with the one it captured
/// at since. map has one entry for each 64-pixel square, row by row, nonzero where
/// any pixel differs. Laminar compares for itself if since is 0 or was not sent.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_frame_mapped(
    l: &mut Live,
    p: *const u8,
    stride: usize,
    t: u64,
    since: u64,
    map: *const u32,
) -> i32 {
    status(|| {
        l.tx.lent(); // nothing promises that these pixels stay
        unsafe { mapped(l, p, stride, t, since, map) }
    })
}
/// live_frame_mapped without a copy: p stays as it is until the next call has
/// returned, or live_settle.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_frame_lent(
    l: &mut Live,
    p: *const u8,
    stride: usize,
    t: u64,
    since: u64,
    map: *const u32,
) -> i32 {
    status(|| {
        unsafe { l.tx.lend_next() };
        let done = unsafe { mapped(l, p, stride, t, since, map) };
        l.tx.lent();
        done
    })
}
unsafe fn mapped(l: &mut Live, p: *const u8, stride: usize, t: u64, since: u64, map: *const u32) -> Result<i32> {
    ensure!(stride >= l.w as usize * 4 && l.host && l.w > 0);
    let squares = l.w.div_ceil(64) as usize * l.h.div_ceil(64) as usize;
    let map = unsafe { slice::from_raw_parts(map, squares) };
    let pixels = unsafe { slice::from_raw_parts(p, stride * l.h as usize) };
    l.frame(pixels, stride, t, 0, Some((since, map)))?;
    Ok(1)
}
/// Copies what is still read of a lent picture, before its memory goes.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_settle(l: &mut Live) {
    l.tx.keep_lent();
}
/// Separate width*height*4 byte buffers, BGRA8 base and packed movie prefix.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_layers(
    l: &mut Live,
    base: *mut u8,
    video: *mut u8,
    s: &mut Sample,
) -> i32 {
    let n = l.w as usize * l.h as usize * 4;
    status(|| unsafe {
        l.layers(slice::from_raw_parts_mut(base, n), slice::from_raw_parts_mut(video, n), s)
    })
}

/// Milliseconds since the peer's last sign of life (after a session ends, for
/// how long a host should still keep the display: KEEP_MS minus this).
#[unsafe(no_mangle)]
pub extern "C" fn live_silent_ms(l: &Live) -> u64 {
    clock().saturating_sub(l.consent) / 1_000_000
}
/// A viewer should dial again: the host silent for HOST_SILENT_MS, or the
/// session just back from a long outage or with control stuck. A viewer
/// that can't dial beside its session (viewer::Redial does) calls
/// live_abandon, closes and dials again; the host takes that dial and
/// keeps its display.
#[unsafe(no_mangle)]
pub extern "C" fn live_redial_due(l: &Live) -> i32 {
    i32::from(!l.host && (live_silent_ms(l) >= u64::from(crate::HOST_SILENT_MS) || l.recovering()))
}
/// A viewer may dial fresh only beside this session (Hello::fresh): the
/// host offered fresh_dial and has sent no packet for FRESH_DIAL_MS, but a
/// redial is not due yet. Dial on a new Live with live_fresh, and keep
/// stepping this one: a host that restarted takes it, one with a session
/// refuses it. Only then replace this session (live_abandon).
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub extern "C" fn live_fresh_due(l: &Live) -> i32 {
    let h = crate::viewer::Heard::of(l);
    i32::from(!l.host && h.fresh && h.quiet_ms >= u64::from(crate::FRESH_DIAL_MS) && live_redial_due(l) == 0)
}
/// This viewer's next dial is fresh only (see live_fresh_due).
#[unsafe(no_mangle)]
pub extern "C" fn live_fresh(l: &mut Live, on: i32) {
    l.fresh_only = on != 0;
}
/// Close without Leave (see live_redial_due).
#[unsafe(no_mangle)]
pub extern "C" fn live_abandon(l: &mut Live) {
    l.abandon = true;
}
/// Viewer apps: a new connect is starting, so a close still waiting for
/// its host to confirm Leave (live_close) stops waiting. Any thread.
#[unsafe(no_mangle)]
pub extern "C" fn live_hurry() {
    crate::session::HURRY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}
/// The screen choice for a computer with none saved: see DEFAULT_SCREEN.
#[unsafe(no_mangle)]
pub extern "C" fn live_default_screen() -> u32 {
    crate::DEFAULT_SCREEN
}
/// A detail line from the host app (display steps, encoder details): to the
/// capped log beside the session logs, not the console. See diag.rs.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_note(text: *const c_char) {
    if text.is_null() {
        return;
    }
    laminar_laminar::diag::line(&unsafe { CStr::from_ptr(text) }.to_string_lossy());
}
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_injected(l: &mut Live) {
    l.input_time = clock();
    l.timing.input_at = l.input_time;
    let line = format!("dispatch,{},{}", l.input_time, l.latest.scene);
    laminar_laminar::diag::ledger(&line);
    l.reports.event(&line);
}

/// Premultiplied BGRA. Host provides width*height*4 bytes, at most SPRITE_SOURCE
/// each way, viewer reserves SPRITE_SIDE*SPRITE_SIDE*4.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_sprite(l: &mut Live, s: &mut Sprite, pixels: *mut u8) -> i32 {
    status(|| {
        if l.host {
            let raw = unsafe { slice::from_raw_parts(pixels, s.length(SPRITE_SOURCE)?) };
            let same = |(old, p): &(Sprite, Vec<u8>)| old == s && p == raw;
            let t = &mut l.timing;
            if t.waiting_sprite.as_ref().is_some_and(same) {
                return Ok(0);
            }
            // Back to the shape the viewer already has: cancel the one still here.
            if t.sprite.as_ref().is_some_and(same) {
                return Ok(i32::from(t.waiting_sprite.take().is_some()));
            }
            t.waiting_sprite = Some((*s, raw.to_vec()));
            l.send_sprite()?;
        } else if let Some((meta, raw)) = l.timing.sprite.take() {
            *s = meta;
            unsafe { std::ptr::copy_nonoverlapping(raw.as_ptr(), pixels, raw.len()) };
        } else {
            return Ok(0);
        }
        Ok(1)
    })
}

thread_local! {
    /// While input goes in on this thread: where the platform says the pointer went.
    static POINTING: std::cell::Cell<Option<Option<(f32, f32)>>> = const { std::cell::Cell::new(None) };
}
/// Put an input in. The platform may call live_pointer from inside, while the caller still
/// uses the Live, so the place comes back from here and the Live isn't touched.
pub(super) fn pointing<T>(put: impl FnOnce() -> T) -> (T, Option<(f32, f32)>) {
    POINTING.set(Some(None));
    let done = put();
    (done, POINTING.take().flatten())
}
/// # Safety
/// `l` is a Live. It isn't used while an input goes in on this thread (`pointing`).
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_pointer(l: *mut Live, x: f32, y: f32) -> i32 {
    if POINTING.get().is_some() {
        POINTING.set(Some(Some((x, y))));
        return 1;
    }
    i32::from(unsafe { &mut *l }.pointer(x, y))
}
impl Live {
    /// Host: the pointer is here now. False: it already was.
    pub(super) fn pointer(&mut self, x: f32, y: f32) -> bool {
        let injected = self.timing.pending_input > self.timing.input_ack;
        if injected {
            self.timing.input_ack = self.timing.pending_input;
        } else if self.timing.pointer == Some((x, y)) {
            return false;
        }
        self.timing.pointer_seq += 1;
        self.timing.host_move = !injected;
        self.timing.pointer = Some((x, y));
        self.timing.focus = None;
        true
    }
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_record(l: &mut Live, path: *const c_char, scale: u32) -> i32 {
    status(|| {
        ensure!(l.host && l.link.is_some());
        l.recorder = Some(record::Recorder::start(
            unsafe { CStr::from_ptr(path) }.to_str()?,
            l.w,
            l.h,
            scale,
        )?);
        Ok(1)
    })
}
#[cfg(not(target_family = "wasm"))]
/// Viewer: log each picture's timing into directory `path`. Call once connected.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_frames(l: &mut Live, path: *const c_char) -> i32 {
    status(|| {
        let dir = unsafe { CStr::from_ptr(path) }.to_str()?;
        l.log_frames(std::path::Path::new(dir), l.reports.host_id);
        Ok(1)
    })
}
/// Viewer: when a picture was given to the display and when it was seen, 0 if unknown.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_shown(l: &mut Live, generation: u32, submitted: u64, shown: u64) {
    l.frames.shown(generation, submitted, shown);
}
/// One session of a computer: its connections with only short breaks between.
/// Times are wall-clock seconds, and `end` is the second after the last.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct HistorySession {
    pub id: u64,
    pub start: u32,
    pub end: u32,
    /// The first second still kept: later than `start` in a very long session.
    pub kept: u32,
    /// Seconds connected.
    pub seconds: u32,
    pub bytes: u64,
    pub connections: u32,
    /// Still running.
    pub live: bool,
    /// Never showed a picture.
    pub empty: bool,
    /// One of our own tests, not the owner's session.
    pub trial: bool,
}
/// The texts of the person's language, once, before the first screen, as JSON
/// from tools/texts.py. False if it can't be read, and then they are English.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_texts(json: *const c_char) -> bool {
    unsafe { CStr::from_ptr(json) }.to_str().is_ok_and(texts::set)
}
/// Read the sessions with one computer (`viewer::peer`) from the log
/// folder `dir`. Any thread may own a reader. It only reads files, and never
/// touches a Live.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_history_open(
    dir: *const c_char,
    peer: u64,
) -> *mut history::History {
    let Ok(dir) = unsafe { CStr::from_ptr(dir) }.to_str() else { return std::ptr::null_mut() };
    // A damaged file must not take the app down.
    std::panic::catch_unwind(|| history::History::open(std::path::Path::new(dir), peer))
        .map_or(std::ptr::null_mut(), |h| Box::into_raw(Box::new(h)))
}
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_history_close(h: *mut history::History) {
    if !h.is_null() {
        drop(unsafe { Box::from_raw(h) });
    }
}
/// Look again, then return how many sessions there are.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_history_refresh(h: &mut history::History) -> usize {
    // As in live_history_open. What was read so far still shows.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.refresh()));
    h.sessions().len()
}
/// Session `i`, oldest first. False past the last.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_history_session(
    h: &history::History,
    i: usize,
    out: &mut HistorySession,
) -> bool {
    let Some(s) = h.sessions().get(i) else { return false };
    *out = HistorySession {
        id: s.id,
        start: s.start,
        end: s.end,
        kept: s.kept(),
        seconds: s.seconds(),
        bytes: s.bytes(),
        connections: s.connections.len() as u32,
        live: s.live(),
        empty: s.empty(),
        trial: s.connections.iter().all(|c| c.trial),
    };
    true
}
/// What session `i` ran on and what changed, as JSON (`Session::about`).
/// Returns its bytes without the closing 0, or 0 past the last session. Writes
/// nothing unless all of it fits in `room` bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_history_about(
    h: &history::History,
    i: usize,
    out: *mut c_char,
    room: usize,
) -> usize {
    let Some(s) = h.sessions().get(i) else { return 0 };
    let text = s.about().to_string();
    if !out.is_null() && text.len() < room {
        unsafe {
            out.copy_from_nonoverlapping(text.as_ptr().cast(), text.len());
            out.add(text.len()).write(0);
        }
    }
    text.len()
}
/// How wall-clock seconds `from` to `to` of session `id` went, as JSON: a
/// `word` for all of it, its `colour` (as `health`, 3 for neither),
/// `health` as the mark in the bar, `timed` false if delay and stutters are unknown,
/// the `typical` delay in ms (0 unknown), `drops` (lost connections),
/// `stutters` (seconds with one), the longest `wait`, seconds of `slow` delay
/// and its highest `delay`, seconds of a bad `link`, and `rough`: the same for
/// each rough stretch, with `from` and `to`. Returns as `live_history_about`.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_history_verdict(
    h: &mut history::History,
    id: u64,
    from: f64,
    to: f64,
    out: *mut c_char,
    room: usize,
) -> usize {
    let text = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.verdict(id, from, to)));
    let Ok(Ok(text)) = text.map(|v| v.map(|v| v.json().to_string())) else { return 0 };
    if !out.is_null() && text.len() < room {
        unsafe {
            out.copy_from_nonoverlapping(text.as_ptr().cast(), text.len());
            out.add(text.len()).write(0);
        }
    }
    text.len()
}
/// Delete session `id` and everything logged about it. Fails for a running one.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_history_delete(h: &mut history::History, id: u64) -> i32 {
    status(|| {
        h.delete(id)?;
        Ok(1)
    })
}
/// Reduce wall-clock seconds `from` to `to` of session `id` to `n` columns.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_history_columns(
    h: &mut history::History,
    id: u64,
    from: f64,
    to: f64,
    out: *mut history::Column,
    n: usize,
) -> i32 {
    status(|| {
        ensure!(!out.is_null() && n <= 1 << 16, "columns");
        // Written before it is read: the caller's buffer may be uninitialized.
        unsafe { out.write_bytes(0, n) };
        h.columns(id, from, to, unsafe { slice::from_raw_parts_mut(out, n) })?;
        Ok(1)
    })
}
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_focus(l: &mut Live, x: f32, y: f32) -> i32 {
    status(|| {
        l.timing.focus = Some((x, y));
        l.control(Message::Focus(x, y))?;
        Ok(1)
    })
}
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_font(l: &mut Live, height: f32) {
    l.latest.x_height = height;
}

// Reference and projected lower-case x heights in device pixels. Allow only
// pixel rounding. Missing measurements cannot certify readable text.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_readable(height: f32, projection: f32, reference: f32) -> i32 {
    i32::from(
        height > 0.
            && projection > 0.
            && reference > 0.
            && (height * projection).round() >= reference.round(),
    )
}
#[cfg(target_vendor = "apple")]
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_metal(l: &mut Live) {
    l.rx.metal(l.tap.is_none());
    // `base` isn't looked at while `live_picture` covers all of it.
    l.lean = l.tap.is_none();
}
#[cfg(target_vendor = "apple")]
/// +1 retained CVPixelBuffer of the movie, or null when `live_layers` gave its
/// pixels. `base` lies over it and is clear where the movie shows. While
/// `opaque_movie` is set, `base` is old and not to be drawn.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_picture(l: &Live) -> *mut std::ffi::c_void {
    l.rx.picture()
}
#[cfg(all(target_vendor = "apple", not(test)))]
/// Caller closes the duplicate.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_read_fd(l: &Live) -> i32 {
    l.link.as_ref().filter(|link| link.peer.media_ready()).map_or(-1, |link| link.media.read_fd())
}
/// Viewer: how long the input about to go to live_input waited for the
/// session thread since the app had it, for the session file.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_input_waited(l: &mut Live, ns: u64) {
    l.frames.input_wait(clock(), ns);
}
#[cfg(unix)]
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_wait_ns(l: &Live) -> u64 {
    l.rx.next_wakeup(&mut Costs::default()).saturating_sub(clock()).min(5_000_000)
}

#[unsafe(no_mangle)]
extern "C" fn live_credentials(s: &mut Settings) -> *mut u8 {
    s.saved.as_mut_ptr()
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn live_max_bps(l: &mut Live, bps: u32) {
    l.max_bps = bps;
}

#[test]
fn an_end_names_its_reason_but_never_an_address() {
    assert_eq!(end_reason(&anyhow::anyhow!("UDP consent expired")), "UDP-consent-expired");
    assert_eq!(end_reason(&anyhow::anyhow!("connect 192.0.2.1:9: refused")), "other");
    let io = std::io::Error::from(std::io::ErrorKind::TimedOut);
    assert_eq!(end_reason(&io.into()), "io-TimedOut");
}

/// The desktop a viewer without a keyboard and mouse asks for (see fit.rs):
/// its picture area in points and its pixels per point in, the offer's
/// width and height in pixels and its pixels per point out.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_touch_desktop(
    width: f64, height: f64, device_scale: f64,
    out_width: &mut u32, out_height: &mut u32, out_scale: &mut u32,
) {
    let d = crate::fit::desktop(width, height, device_scale);
    (*out_width, *out_height, *out_scale) = (d.width, d.height, d.scale);
}

/// The desktop's scale. A viewer sets the scale its screen would like (2 on a
/// Retina phone) and offers its size in points; a host sets 2 when it draws
/// a virtual desktop at the offered scale (Settings.scale after it connects).
/// Both before opening. Pass -1 to read: 1 when the connected pair agreed on
/// a scaled desktop, so the host drew width x scale pixels.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_desktop_scale(l: &mut Live, scale: i32) -> i32 {
    if l.link.is_none() && (1..=3).contains(&scale) {
        l.desktop_scale = scale as u32;
    }
    i32::from(l.negotiated.has(crate::caps::Capability::ScaledDesktop))
}

#[cfg(test)]
thread_local! { pub(crate) static PROOF_LOSE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

#[cfg(test)]
mod combo_tests {
    use super::*;
    #[test]
    fn a_shortcut_sends_nothing_the_host_cannot_take() {
        let mut l = Live::new(false);
        // A host without held keys would see taps: nothing goes.
        assert!(!l.combo(&[227, 44]));
        l.negotiated.insert(caps::Capability::PhysicalKeys);
        assert!(!l.combo(&[]), "no keys");
        assert!(!l.combo(&[227, 0xFFFF]), "an unknown key");
        assert!(!l.combo(&[224, 225, 226, 227, 228, 229, 230, 231, 44]), "more than eight");
        assert!(l.held.down().is_empty());
    }
    #[test]
    fn a_shortcut_carries_its_modifiers() {
        let sent = |keys: &[u16], held: &[u16]| -> Vec<(i32, u16, u16)> {
            combo_actions(keys, held).iter().map(|a| (a.kind, a.key, a.modifiers)).collect()
        };
        // Command Space: Space goes down and up with Command's bit; Command's
        // own up goes without it.
        assert_eq!(sent(&[227, 44], &[]), [(11, 227, 1), (11, 44, 1), (12, 44, 1), (12, 227, 0)]);
        // Control Shift 4: both bits on the 4, taken off in reverse.
        assert_eq!(
            sent(&[224, 225, 33], &[]),
            [(11, 224, 4), (11, 225, 12), (11, 33, 12), (12, 33, 12), (12, 225, 4), (12, 224, 0)]
        );
        // Shift already held by the person: counted, not pressed again.
        assert_eq!(sent(&[227, 44], &[225]), [(11, 227, 9), (11, 44, 9), (12, 44, 9), (12, 227, 8)]);
    }
}
