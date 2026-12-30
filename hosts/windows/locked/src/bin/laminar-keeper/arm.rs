//! Default only. No keys to open records, no files, no window or message pump.
use crate::{input, screen};
use laminar_keeper::desk::{self, Order, SIZE};
use laminar_locked::{hand::Target, held::Held, keys, say::Input};
use std::{
    fs::File, io::{Read, Write}, os::windows::io::FromRawHandle,
    sync::mpsc, time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, POINT},
    UI::{HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

fn pid(w: HWND) -> u32 {
    let mut id = 0;
    unsafe { GetWindowThreadProcessId(w, Some(&mut id)) };
    id
}
fn front() -> u32 { pid(unsafe { GetForegroundWindow() }) }
fn over(p: POINT) -> u32 { pid(unsafe { GetAncestor(WindowFromPoint(p), GA_ROOT) }) }
fn cursor() -> Option<POINT> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok()?;
    Some(p)
}

pub fn run(from: &str, to: &str) -> i32 {
    let (Ok(from), Ok(to)) = (from.parse::<usize>(), to.parse::<usize>()) else { return 2 };
    // The keeper explicitly listed just these two handles.
    let (mut from, mut to) = unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_err() { return 3; }
        (File::from_raw_handle(from as _), File::from_raw_handle(to as _))
    };
    let (send, orders) = mpsc::sync_channel(0);
    std::thread::spawn(move || {
        let mut bytes = [0; SIZE];
        while from.read_exact(&mut bytes).is_ok() {
            if send.send(Order::read(&bytes)).is_err() { break; }
        }
    });
    let start = Instant::now();
    let now = || start.elapsed().as_millis() as u64;
    let mut arm = Arm::default();
    let mut last = None;
    let mut next = 0;
    let mut report = |a: u32, b: u32| to.write_all(&[a.to_le_bytes(), b.to_le_bytes()].concat()).is_ok();
    loop {
        let ms = now();
        let ups = arm.held.tick(ms);
        arm.release(ups);
        if ms >= next {
            next = ms + 15;
            let here = if screen::active("Default") { [front(), cursor().map_or(0, over)] } else {
                arm.end();
                [0, 0]
            };
            if last != Some(here) && !report(here[0], here[1]) { break; }
            last = Some(here);
        }
        match orders.recv_timeout(Duration::from_millis(next.saturating_sub(now()))) {
            Ok(Some(order)) => {
                let number = order.0;
                let sent = arm.act(order, now());
                if !report(u32::MAX, if sent { number } else { 0 }) { break; }
            }
            Ok(None) => arm.end(),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    arm.end();
    while !arm.owed.is_empty() {
        std::thread::sleep(Duration::from_millis(15));
        arm.flush();
    }
    0
}

#[derive(Default)]
struct Arm {
    number: u32,
    held: Held,
    owed: Vec<INPUT>,
    scrolling: bool,
    missed: bool,
    point: Option<(POINT, u64)>,
}

impl Arm {
    fn end(&mut self) {
        self.number = 0;
        self.point = None;
        self.scrolling = false;
        self.missed = false;
        let ups = self.held.end();
        self.release(ups);
    }
    fn release(&mut self, ups: Vec<Input>) {
        self.owed.extend(ups.iter().map(physical));
        self.flush();
    }
    fn flush(&mut self) {
        if !self.owed.is_empty() && screen::active("Default") {
            let n = unsafe { SendInput(&self.owed, size_of::<INPUT>() as i32) };
            self.owed.drain(..n as usize);
        }
    }
    fn act(&mut self, Order(number, target, input, edges): Order, now: u64) -> bool {
        if number != self.number { self.end(); self.number = number; }
        // A wait for a word can itself cross the three-second boundary.
        let ups = self.held.tick(now);
        self.release(ups);
        if desk::release(&input) || matches!(input, Input::Held(_)) {
            let ups = self.held.take(input, now);
            self.release(ups);
            return true;
        }
        if !self.owed.is_empty() { return false; }
        let (keeps, drag) = (self.held.keeps(now), self.held.dragging(now));
        let mut batch = vec![];
        let mut point = None;
        let mut mods = 0;
        match &input {
            Input::Physical { .. } => batch.push(physical(&input)),
            Input::Key { key: code, modifiers } => {
                mods = *modifiers;
                let Some(usage) = keys::virtual_usage((*code).into()) else { return false };
                tap(&mut batch, key(VIRTUAL_KEY(keys::windows(usage))));
            }
            Input::Text(text, modifiers) => {
                for unit in text.0.encode_utf16() {
                    let mut mask = u16::from(*modifiers);
                    let vk = keys::usage(unit, &mut mask).map(keys::windows)
                        .or_else(|| letter(unit, self.held.keys_down()));
                    let start = batch.len();
                    tap(&mut batch, match vk {
                        Some(v) => key(VIRTUAL_KEY(v)),
                        None => input::letter(unit, false),
                    });
                    wrap(&mut batch, start, mask as u8);
                }
            }
            Input::Held(_) => unreachable!(),
            _ => {
                // If a place in Over was refused, don't click at the
                // previous place, even if the same process is there.
                if matches!(input, Input::Place(..) | Input::Step(..)) { self.missed = true; }
                else if self.missed { return false; }
                // A following press can beat GetCursorPos to the new place.
                let old = self.point.filter(|(_, at)| drag || now < at + 50).map(|(p, _)| p).or_else(cursor);
                let Some([x, y]) = desk::place(&input, old.map(|p| [p.x, p.y]), edges) else { return false };
                let p = POINT { x, y };
                point = Some(p);
                let Some(motion) = motion(p, drag) else { return false };
                batch.push(motion);
                if let Input::Button { modifiers, .. } = input {
                    mods = modifiers;
                    batch.push(physical(&input));
                }
                if let Input::Wheel { x, y, phase, modifiers, .. } = input {
                    mods = modifiers;
                    let [vertical, horizontal] = desk::turn(&mut self.scrolling, phase, x, y);
                    if vertical != 0 { batch.push(mouse(MOUSEEVENTF_WHEEL, vertical as u32)); }
                    if horizontal != 0 { batch.push(mouse(MOUSEEVENTF_HWHEEL, horizontal as u32)); }
                }
            }
        }
        wrap(&mut batch, 0, mods);
        let under = if matches!(target, Target::Over(_)) { point.map_or(0, over) } else { 0 };
        if !desk::accepts(target, front(), under, keeps) || !screen::active("Default") { return false; }
        let n = unsafe { SendInput(&batch, size_of::<INPUT>() as i32) } as usize;
        if n != batch.len() {
            self.owed = unmatched(&batch[..n]);
            self.end();
            self.number = number;
            self.missed = point.is_some();
            return false;
        }
        if let Some(p) = point {
            self.missed = false;
            self.point = Some((p, now));
        }
        self.held.take(input, now);
        true
    }
}

// A short write may stop after the button and some modifier ups.
// A keyboard up can only match the last keyboard down, never a button.
fn unmatched(sent: &[INPUT]) -> Vec<INPUT> {
    let mut keys = vec![];
    let mut owed = vec![];
    for &e in sent {
        if e.r#type == INPUT_KEYBOARD {
            if unsafe { e.Anonymous.ki.dwFlags }.contains(KEYEVENTF_KEYUP) { keys.pop(); }
            else { keys.push(up(e)); }
        } else {
            let downs = MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_RIGHTDOWN | MOUSEEVENTF_MIDDLEDOWN | MOUSEEVENTF_XDOWN;
            if (unsafe { e.Anonymous.mi.dwFlags } & downs).0 != 0 { owed.push(up(e)); }
        }
    }
    owed.extend(keys.into_iter().rev());
    owed
}

fn wrap(batch: &mut Vec<INPUT>, start: usize, mods: u8) {
    for (bit, vk) in [VK_LWIN, VK_MENU, VK_CONTROL, VK_SHIFT].into_iter().enumerate().rev() {
        if mods & (1 << bit) != 0 && !pressed(vk) {
            batch.insert(start, key(vk));
            batch.push(up(key(vk)));
        }
    }
}
fn mouse(flags: MOUSE_EVENT_FLAGS, data: u32) -> INPUT {
    let mi = MOUSEINPUT { dwFlags: flags, mouseData: data, ..Default::default() };
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }
}
fn motion(p: POINT, drag: bool) -> Option<INPUT> {
    let metric = |which| unsafe { GetSystemMetrics(which) };
    let axis = |at: i32, origin, size| {
        let (pos, length) = (at - metric(origin), metric(size));
        if !(1..=65536).contains(&length) || !(0..length).contains(&pos) { return None; }
        Some(((i64::from(pos) * 65536 + 32768) / i64::from(length)) as i32)
    };
    let mut flags = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE;
    if drag { flags |= MOUSEEVENTF_MOVE_NOCOALESCE; }
    let mut e = mouse(flags, 0);
    e.Anonymous.mi.dx = axis(p.x, SM_XVIRTUALSCREEN, SM_CXVIRTUALSCREEN)?;
    e.Anonymous.mi.dy = axis(p.y, SM_YVIRTUALSCREEN, SM_CYVIRTUALSCREEN)?;
    Some(e)
}
fn physical(input: &Input) -> INPUT {
    match *input {
        Input::Physical { key, down, .. } => {
            let scan = keys::windows_scan(key.into());
            let mut flags = KEYEVENTF_SCANCODE;
            if scan > 255 { flags |= KEYEVENTF_EXTENDEDKEY; }
            if !down { flags |= KEYEVENTF_KEYUP; }
            input::key(VIRTUAL_KEY(0), scan & 255, flags)
        }
        Input::Button { button, down, .. } => {
            let flag = [MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XDOWN][button as usize];
            let e = mouse(flag, button.saturating_sub(2).into());
            if down { e } else { up(e) }
        }
        _ => unreachable!(),
    }
}
fn up(mut e: INPUT) -> INPUT {
    unsafe {
        if e.r#type == INPUT_KEYBOARD { e.Anonymous.ki.dwFlags |= KEYEVENTF_KEYUP; }
        else { e.Anonymous.mi.dwFlags.0 <<= 1; }
    }
    e
}
fn tap(batch: &mut Vec<INPUT>, e: INPUT) { batch.extend([e, up(e)]); }
fn key(vk: VIRTUAL_KEY) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(vk.0.into(), MAPVK_VK_TO_VSC) } as u16;
    let extended = (VK_PRIOR.0..=VK_DOWN.0).contains(&vk.0) || vk == VK_DELETE || vk == VK_LWIN;
    input::key(vk, scan, if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) })
}
fn pressed(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetAsyncKeyState(vk.0.into()) }) < 0 || vk == VK_LWIN && (unsafe { GetAsyncKeyState(VK_RWIN.0.into()) }) < 0
}
fn letter(unit: u16, held: bool) -> Option<u16> {
    if held || unit >= 128 || !(unit == 32 || (unit as u8).is_ascii_alphanumeric())
        || [VK_LWIN, VK_MENU, VK_CONTROL, VK_SHIFT].into_iter().any(pressed) { return None; }
    unsafe {
        let layout = GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None));
        // Chinese, Japanese, Korean and Vietnamese input methods.
        if matches!(layout.0 as usize & 0x3ff, 4 | 17 | 18 | 42) || GetKeyState(VK_CAPITAL.0.into()) & 1 != 0 { return None; }
        u16::try_from(VkKeyScanExW(unit, layout)).ok().filter(|&v| v < 256)
    }
}

#[test]
fn short_modified_click_still_releases_the_button() {
    let ctrl = physical(&Input::Physical { key: 228, down: true, modifiers: 0 });
    let shift = physical(&Input::Physical { key: 225, down: true, modifiers: 0 });
    let button = physical(&Input::Button { button: 4, down: true, modifiers: 0 });
    let owed = unmatched(&[ctrl, shift, mouse(MOUSEEVENTF_MOVE, 0), button, up(shift)]);
    assert_eq!(owed.len(), 2);
    unsafe {
        assert_eq!(owed[0].Anonymous.mi.dwFlags, MOUSEEVENTF_XUP);
        assert_eq!(owed[0].Anonymous.mi.mouseData, 2);
        assert_eq!(owed[1].Anonymous.ki.wScan, 0x1d);
        assert_eq!(owed[1].Anonymous.ki.dwFlags, KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);
    }
}
