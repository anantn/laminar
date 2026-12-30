//! Whole presses and whole clicks, each in one call, so nothing stays held
//! down. Check again for each submission, including recovery after a short write.
use laminar_locked::say::{Ask, Key, Spot};
use windows::Win32::{
    Foundation::RECT,
    System::Threading::{GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY, THREAD_PRIORITY_TIME_CRITICAL},
    UI::{
        Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
            KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
            MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT,
            MapVirtualKeyW, SendInput, VIRTUAL_KEY, VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN,
            VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP,
        },
        WindowsAndMessaging::{GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN},
    },
};

/// Does it, on the display that lies there on the PC's desktop. False: Windows
/// didn't take it. `awake`: the window it is for takes its input at once. Windows gives a click
/// that a busy window hasn't taken yet to another that has come up over it in the meantime.
pub fn act(ask: &Ask, at: RECT, awake: impl Fn() -> bool, safe: impl Fn() -> bool) -> bool {
    let mut all = Vec::new();
    match ask {
        Ask::Press(_, key) => press(*key, &mut all),
        Ask::Type(_, text, enter) => {
            for unit in text.0.encode_utf16() {
                all.extend([letter(unit, false), letter(unit, true)]);
            }
            if *enter {
                press(Key::Enter, &mut all);
            }
        }
        // A prompt starts on No, and Yes is left of it.
        Ask::Answer(_, true) => {
            press(Key::Left, &mut all);
            press(Key::Enter, &mut all);
        }
        Ask::Answer(_, false) => press(Key::Escape, &mut all),
        Ask::Click { at: spot, right, twice, .. } => {
            let (down, up) =
                if *right { (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP) } else { (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP) };
            all.push(mouse(at, spot, MOUSEEVENTF_MOVE, 0));
            for _ in 0..1 + *twice as u8 {
                all.extend([mouse(at, spot, down, 0), mouse(at, spot, up, 0)]);
            }
        }
        Ask::Turn { at: spot, steps, .. } => {
            all.extend([mouse(at, spot, MOUSEEVENTF_MOVE, 0), mouse(at, spot, MOUSEEVENTF_WHEEL, *steps as i32 * 120)]);
        }
        Ask::Paired | Ask::Here | Ask::Still | Ask::Agreed(_) | Ask::Drawn(_) => return true,
    }
    // On a busy PC another thread could take the processor between the look and the
    // press, for long enough that a prompt is there in the meantime.
    let _now = Urgent::new();
    // Safety: a list of plain records.
    if !awake() || !safe() { return false; }
    let taken = unsafe { SendInput(&all, size_of::<INPUT>() as i32) } as usize;
    if !safe() { return false; }
    if taken < all.len() && taken > 0 {
        // Broken off in the middle: whatever went down comes up again.
        let ups: Vec<_> = all.into_iter().skip(taken).filter(up).collect();
        // Safety: the same.
        if !safe() { return false; }
        unsafe { SendInput(&ups, size_of::<INPUT>() as i32) };
        let _ = safe();
        return false;
    }
    taken > 0 || all.is_empty()
}
struct Urgent(THREAD_PRIORITY);
impl Urgent {
    fn new() -> Self {
        // Safety: it only changes this thread, until the value is dropped.
        unsafe {
            let before = GetThreadPriority(GetCurrentThread());
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
            Urgent(THREAD_PRIORITY(before))
        }
    }
}
impl Drop for Urgent {
    fn drop(&mut self) {
        // Safety: the same.
        unsafe { let _ = SetThreadPriority(GetCurrentThread(), self.0); }
    }
}
fn up(what: &INPUT) -> bool {
    // Safety: the type says which of the two it is.
    unsafe {
        match what.r#type {
            INPUT_KEYBOARD => what.Anonymous.ki.dwFlags.contains(KEYEVENTF_KEYUP),
            _ => what.Anonymous.mi.dwFlags.0 & (MOUSEEVENTF_LEFTUP | MOUSEEVENTF_RIGHTUP).0 != 0,
        }
    }
}
pub fn key(code: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: code, wScan: scan, dwFlags: flags, ..Default::default() } } }
}
pub fn letter(unit: u16, up: bool) -> INPUT {
    key(VIRTUAL_KEY(0), unit, if up { KEYEVENTF_UNICODE | KEYEVENTF_KEYUP } else { KEYEVENTF_UNICODE })
}
fn press(what: Key, to: &mut Vec<INPUT>) {
    let (code, extended) = match what {
        Key::Enter => (VK_RETURN, false),
        Key::Tab | Key::BackTab => (VK_TAB, false),
        Key::Escape => (VK_ESCAPE, false),
        Key::Backspace => (VK_BACK, false),
        Key::Delete => (VK_DELETE, true),
        Key::Left => (VK_LEFT, true),
        Key::Right => (VK_RIGHT, true),
        Key::Up => (VK_UP, true),
        Key::Down => (VK_DOWN, true),
        Key::Home => (VK_HOME, true),
        Key::End => (VK_END, true),
    };
    let one = |code: VIRTUAL_KEY, extended: bool, up: bool| {
        // Safety: it only looks up a number.
        let scan = unsafe { MapVirtualKeyW(code.0 as u32, MAPVK_VK_TO_VSC) } as u16;
        let more = if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
        key(code, scan, if up { more | KEYEVENTF_KEYUP } else { more })
    };
    let shift = what == Key::BackTab;
    to.extend(shift.then(|| one(VK_SHIFT, false, false)));
    to.extend([one(code, extended, false), one(code, extended, true)]);
    to.extend(shift.then(|| one(VK_SHIFT, false, true)));
}
/// Windows counts from 0 to 65535 over all displays together.
fn mouse(display: RECT, spot: &Spot, what: MOUSE_EVENT_FLAGS, data: i32) -> INPUT {
    // Safety: they only read numbers.
    let [left, top, wide, high] =
        [SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN].map(|n| unsafe { GetSystemMetrics(n) });
    // The middle of that pixel, and never one of another display.
    let part = |at: i32, from: i32, size: i32| (((at - from) as i64 * 65536 + 32768) / size.max(1) as i64) as i32;
    let x = (display.left + spot.x as i32).min(display.right - 1);
    let y = (display.top + spot.y as i32).min(display.bottom - 1);
    let mi = MOUSEINPUT {
        dx: part(x, left, wide),
        dy: part(y, top, high),
        mouseData: data as u32,
        dwFlags: what | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE,
        ..Default::default()
    };
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }
}
