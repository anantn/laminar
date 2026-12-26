//! USB HID usage page 7 is the portable key space. Only the revision-5
//! boundary uses Apple virtual keys. Tables start at usage 4 (A).
use super::Action;
#[rustfmt::skip]
const MAC:&[u8]=&[
  0,11,8,2,14,3,5,4,34,38,40,37,46,45,31,35,12,15,1,17,32,9,13,7,16,6,
  18,19,20,21,23,22,26,28,25,29,36,53,51,48,49,27,24,33,30,42,255,41,39,50,43,47,44,255,
  122,120,99,118,96,97,98,100,101,109,103,111,255,255,255,255,115,116,117,119,121,124,123,125,126,
];
fn mac(usage: u16) -> u16 {
    if usage == 227 { 55 } else { MAC[usage as usize - 4] as u16 }
}
/// The USB usage of an Apple key as kind 9 carries it (Esc, Tab, arrows,
/// F-keys, Home, End, page keys, forward delete, and 55 for Command).
pub fn virtual_usage(key: u16) -> Option<u16> {
    let ok = matches!(key, 48 | 53 | 55 | 96..=101 | 103 | 109 | 111 | 115..=126);
    let usage = if key == 55 { Some(227) } else { MAC.iter().position(|&k| u16::from(k) == key).map(|i| i as u16 + 4) };
    usage.filter(|_| ok)
}
/// The keys a viewer holds down on the host, by USB usage. Every key that a
/// person can hold goes this way, from a keyboard or a button on a screen: down
/// when it is pressed and up when it is let go, as games look at what is down.
/// Text is for what no key of the host makes (`as_key`).
#[derive(Default)]
pub struct Holds {
    down: Vec<u16>,
    /// A key and a modifier that went down only for it.
    lent: Vec<(u16, u16)>,
}
impl Holds {
    pub fn down(&self) -> &[u16] {
        &self.down
    }
    /// The modifiers among them: Command 1, Option 2, Control 4, Shift 8.
    pub fn modifiers(&self) -> u16 {
        self.down.iter().fold(0, |all, &key| all | modifier_bit(key))
    }
    /// A key goes down, again if it repeats, or up. None if it wasn't down.
    pub fn set(&mut self, key: u16, down: bool, modifiers: u16) -> Option<Action> {
        if !down && !self.down.contains(&key) {
            return None;
        }
        self.down.retain(|&k| k != key);
        if down {
            self.down.push(key);
        }
        Some(Action { kind: if down { 11 } else { 12 }, key, modifiers, ..Default::default() })
    }
    /// The same with the modifiers that are down then.
    pub fn put(&mut self, key: u16, down: bool) -> Option<Action> {
        self.set(key, down, 0).map(|a| Action { modifiers: self.modifiers(), ..a })
    }
    /// The same with modifiers tapped on the screen before. They are held around it
    /// as keys of their own: Windows and Linux look only at those.
    pub fn lend(&mut self, key: u16, down: bool, latched: u16) -> Vec<Action> {
        let mut out = vec![];
        if down {
            for (bit, modifier) in [(4, 224), (8, 225), (2, 226), (1, 227)] {
                let there = self.modifiers() & bit != 0;
                let lent = self.lent.iter().any(|l| l.1 == modifier);
                if latched & bit == 0 || modifier_bit(key) == bit || there && !lent {
                    continue;
                }
                if !there {
                    out.extend(self.put(modifier, true));
                }
                if !self.lent.contains(&(key, modifier)) {
                    self.lent.push((key, modifier));
                }
            }
        }
        out.extend(self.put(key, down));
        if !down {
            let (back, keep): (Vec<_>, _) = std::mem::take(&mut self.lent).into_iter().partition(|l| l.0 == key);
            self.lent = keep;
            for (_, modifier) in back.into_iter().rev() {
                if !self.lent.iter().any(|l| l.1 == modifier) {
                    out.extend(self.put(modifier, false));
                }
            }
        }
        out
    }
    /// All go up, the last first.
    pub fn release(&mut self) -> Vec<Action> {
        self.lent.clear();
        let mut out = vec![];
        while let Some(key) = self.down.pop() {
            out.push(Action { kind: 12, key, modifiers: self.modifiers(), ..Default::default() });
        }
        out
    }
}
/// A modifier usage's bit in an action's modifiers, as the Mac host reads them,
/// 0 for any other key.
pub fn modifier_bit(usage: u16) -> u16 {
    match usage {
        227 | 231 => 1,
        226 | 230 => 2,
        224 | 228 => 4,
        225 | 229 => 8,
        _ => 0,
    }
}
/// Whether a keyboard's key goes as a key, held on the host. Else it goes as
/// its text, as no key there would make that: é, another layout's letters, a
/// capital through Caps Lock. `typed` is the character it makes here, or 0. While
/// a game has the mouse nobody writes, so there every key is a key.
pub fn as_key(usage: u16, typed: u32, modifiers: u16, playing: bool) -> bool {
    const US: &[u8] = b"aAbBcCdDeEfFgGhHiIjJkKlLmMnNoOpPqQrRsStTuUvVwWxXyYzZ1!2@3#4$5%6^7&8*9(0)";
    const REST: &[u8] = b"  -_=+[{]}\\|";
    const LAST: &[u8] = b";:'\"`~,<.>/?";
    let shift = usize::from(modifiers & 8 != 0);
    let us = match usage {
        4..=39 => US[(usage as usize - 4) * 2 + shift],
        44..=49 => REST[(usage as usize - 44) * 2 + shift],
        51..=56 => LAST[(usage as usize - 51) * 2 + shift],
        _ => return true,
    };
    playing || modifiers & 5 != 0 || typed == u32::from(us)
}
/// Desktop physical keys use USB page 7, including side-specific modifiers.
pub fn physical_key(usage: u16) -> Option<u16> {
    Some(match usage {
        4..=82 if mac(usage) != 255 => mac(usage),
        50 => 42,
        57 => 57,
        70 => 105,
        71 => 107,
        72 => 113,
        73 => 114,
        83..=100 => [71, 75, 67, 78, 69, 76, 83, 84, 85, 86, 87, 88, 89, 91, 92, 82, 65, 10]
            [usage as usize - 83],
        103..=111 => [81, 105, 107, 113, 106, 64, 79, 80, 90][usage as usize - 103],
        224..=231 => [59, 56, 58, 55, 62, 60, 61, 54][usage as usize - 224],
        _ => return None,
    })
}
/// Revision 5 sends navigation and function keys as Apple virtual keys.
pub fn special_key(usage: u16) -> Option<u16> {
    matches!(usage, 58..=69 | 74..=82).then(|| mac(usage))
}
/// A HID usage as a Windows set 1 scan code (0xE0 in the high byte when
/// extended), or 0. Where the key is, not what it types.
pub fn windows_scan(usage: u16) -> u16 {
    const E: u16 = 0xE000;
    match usage {
        4..=29 => [
            0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31,
            0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
        ][usage as usize - 4],
        30..=39 => usage - 30 + 0x02,
        40..=57 => [
            0x1C, 0x01, 0x0E, 0x0F, 0x39, 0x0C, 0x0D, 0x1A, 0x1B, 0x2B, 0x2B, 0x27, 0x28, 0x29,
            0x33, 0x34, 0x35, 0x3A,
        ][usage as usize - 40],
        58..=67 => usage - 58 + 0x3B,
        68 => 0x57,
        69 => 0x58,
        70 => E | 0x37,
        71 => 0x46,
        73..=82 => [
            E | 0x52, E | 0x47, E | 0x49, E | 0x53, E | 0x4F, E | 0x51, E | 0x4D, E | 0x4B,
            E | 0x50, E | 0x48,
        ][usage as usize - 73],
        83..=100 => [
            0x45, E | 0x35, 0x37, 0x4A, 0x4E, E | 0x1C, 0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47,
            0x48, 0x49, 0x52, 0x53, 0x56,
        ][usage as usize - 83],
        101 => E | 0x5D,
        103 => 0x59,
        104..=111 => usage - 104 + 0x64,
        224..=231 => [0x1D, 0x2A, 0x38, E | 0x5B, E | 0x1D, 0x36, E | 0x38, E | 0x5C]
            [usage as usize - 224],
        _ => 0,
    }
}
/// The HID usage sent for a physical key. With `swap` (a Mac host), the left Ctrl is
/// Command and the Windows keys are Control.
pub fn mapped_key(key: u16, swap: bool) -> u16 {
    match (swap, key) {
        (true, 224) => 227, // left Ctrl: Command
        (true, 227) => 224, // left Windows: Control
        (true, 231) => 228, // right Windows: Control
        _ => key,
    }
}
/// The HID usage of a Linux or Android key code. These are the set 1 codes up
/// to 88, so `windows_scan` has the rest of the table.
pub fn linux_key(code: u16) -> Option<u16> {
    const E: u16 = 0xE000;
    let scan = match code {
        1..=88 => code,
        96..=111 => [
            E | 0x1C, E | 0x1D, E | 0x35, E | 0x37, E | 0x38, 0, E | 0x47, E | 0x48, E | 0x49,
            E | 0x4B, E | 0x4D, E | 0x4F, E | 0x50, E | 0x51, E | 0x52, E | 0x53,
        ][code as usize - 96],
        119 => return Some(72),
        125..=127 => code - 125 + (E | 0x5B),
        183..=190 => code - 183 + 0x64,
        _ => 0,
    };
    // A key no host knows stays with the phone, such as Menu.
    let known = |u: &u16| windows_scan(*u) == scan && physical_key(*u).is_some();
    (4..=231).find(|u| scan != 0 && known(u))
}
#[test]
fn linux_keys() {
    // Esc, 1, A, Enter, left Ctrl, Space, F1, F12, right Ctrl, Up, Delete, left Meta.
    let codes = [1, 2, 30, 28, 29, 57, 59, 88, 97, 103, 111, 125].map(linux_key);
    let keys = [41, 30, 4, 40, 224, 44, 58, 69, 228, 82, 76, 227].map(Some);
    assert_eq!(codes, keys);
    // Volume, power and Back stay with the phone.
    assert_eq!([0, 101, 114, 116, 158].map(linux_key), [None; 5]);
}
/// Against the kernel's own table, usage by usage.
#[test]
fn linux_keys_match_the_kernel() {
    let kernel: Vec<u16> = [
        30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17,
        45, 21, 44,
    ]
    .into_iter()
    .chain(2..=11)
    .chain([28, 1, 14, 15, 57, 12, 13, 26, 27, 43, 43, 39, 40, 41, 51, 52, 53, 58])
    .chain(59..=68)
    .chain([
        87, 88, 99, 70, 119, 110, 102, 104, 111, 107, 109, 106, 105, 108, 103, 69, 98, 55, 74, 78,
        96,
    ])
    .chain([79, 80, 81, 75, 76, 77, 71, 72, 73, 82, 83, 86])
    .collect();
    assert_eq!(kernel.len(), 97);
    for (i, code) in kernel.into_iter().enumerate() {
        let usage = i as u16 + 4;
        if !matches!(usage, 50) {
            assert_eq!(linux_key(code), Some(usage), "code {code}");
        }
    }
    for (i, code) in [29, 42, 56, 125, 97, 54, 100, 126].into_iter().enumerate() {
        assert_eq!(linux_key(code), Some(224 + i as u16));
    }
    for (i, code) in (183..=190).enumerate() {
        assert_eq!(linux_key(code), Some(104 + i as u16));
    }
}
fn windows(usage: u16) -> u16 {
    match usage {
        4..=29 => usage + 61,
        30..=38 => usage + 19,
        39 => 48,
        40..=56 => [13, 27, 8, 9, 32, 189, 187, 219, 221, 220, 0, 186, 222, 192, 188, 190, 191]
            [usage as usize - 40],
        58..=69 => usage + 54,
        74..=82 => [36, 33, 46, 35, 34, 39, 37, 40, 38][usage as usize - 74],
        227 => 91,
        _ => 0,
    }
}
fn usage(key: u16, mods: &mut u16) -> Option<u16> {
    match key {
        8 => return Some(42),
        9 => return Some(43),
        13 => return Some(40),
        27 => return Some(41),
        _ => {}
    }
    if *mods == 0 {
        return None;
    }
    let c = u8::try_from(key).ok()?;
    // One byte for every HID usage. NULs denote gaps and control keys.
    const PLAIN: &[u8] = b"abcdefghijklmnopqrstuvwxyz1234567890\0\0\0\0 -=[]\\\0;'\x60,./";
    const SHIFT: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()\0\0\0\0\0_+{}|\0:\x22~<>?";
    if c == 0 {
        return None;
    }
    PLAIN
        .iter()
        .position(|&v| v == c)
        .or_else(|| {
            let i = SHIFT.iter().position(|&v| v == c)?;
            *mods |= 8;
            Some(i)
        })
        .map(|i| i as u16 + 4)
}

/// Left, right, middle, and the two at a mouse's side: back and forward.
pub const MOUSE_BUTTONS: u16 = 5;
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct InputPolicy {
    /// The mouse buttons that are down, as bits. A game aims with one while
    /// it fires with another.
    buttons: u16,
    high: u16,
    mods: u16,
    alive: f64,
}
#[repr(C)]
#[derive(Default, Debug)]
pub struct Injection {
    hid: u16,
    mac_key: u16,
    win_key: u16,
    first: u16,
    second: u16,
    length: u16,
    modifiers: u16,
    /// Kinds 11 and 12 on Windows: the set 1 scan code, 0xE0xx when
    /// extended, so the host's own layout decides the character.
    win_scan: u16,
}
/// Use a tentative copy until dispatch succeeds. A buffered high surrogate
/// must be retained even when no event is emitted.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_translate(
    p: &mut InputPolicy,
    a: Action,
    now: f64,
    out: &mut Injection,
) -> bool {
    *out = Injection { modifiers: a.modifiers, ..Default::default() };
    if !a.valid() {
        return false;
    }
    let mut hid = None;
    match a.kind {
        1 | 8 => p.alive = now,
        2 | 5 => return p.buttons == 0,
        6 if p.buttons >> a.key & 1 == 0 => {
            p.buttons |= 1 << a.key;
            p.alive = now;
        }
        7 if p.buttons >> a.key & 1 != 0 => {
            p.buttons &= !(1 << a.key);
            p.alive = now;
        }
        6 | 7 => return false,
        11 | 12 => {
            out.hid = a.key;
            out.mac_key = physical_key(a.key).unwrap();
            out.win_scan = windows_scan(a.key);
        }
        9 => {
            p.high = 0;
            hid = if a.key == 55 {
                Some(227)
            } else {
                MAC.iter().position(|&k| k as u16 == a.key).map(|i| i as u16 + 4)
            };
            if hid.is_none() {
                return false;
            }
        }
        4 => {
            let high = std::mem::take(&mut p.high);
            match a.key {
                0xd800..=0xdbff => {
                    p.high = a.key;
                    p.mods = a.modifiers;
                    return false;
                }
                0xdc00..=0xdfff => {
                    if high == 0 {
                        return false;
                    }
                    out.modifiers |= p.mods;
                    out.first = high;
                    out.second = a.key;
                    out.length = 2;
                }
                c => {
                    hid = usage(c, &mut out.modifiers);
                    if hid.is_none() {
                        out.first = c;
                        out.length = 1;
                        // A Mac takes the text from the text, and a game the key from the key.
                        out.mac_key = usage(c, &mut 8).map_or(0, mac);
                    }
                }
            }
        }
        _ => {}
    }
    if let Some(k) = hid {
        out.hid = k;
        out.mac_key = mac(k);
        out.win_key = windows(k);
    }
    true
}
/// Independent timer on the OS injection queue, even if capture stalls. True:
/// the viewer went silent, and every button that was down goes up.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_drag_expired(p: &mut InputPolicy, now: f64) -> bool {
    if p.buttons != 0 && now - p.alive >= 2.0 {
        p.buttons = 0;
        true
    } else {
        false
    }
}

#[test]
fn a_shortcut_reaches_a_mac_with_its_modifiers() {
    // Command Space from a shortcut: the Space is the Mac's key 49 with
    // Command's bit, which Desktop.swift turns into maskCommand.
    let space = crate::ffi::combo_actions(&[227, 44], &[])[1];
    let mut event = Injection::default();
    assert!(live_translate(&mut InputPolicy::default(), space, 0., &mut event));
    assert_eq!((event.mac_key, event.modifiers), (49, 1));
}

#[test]
fn key_and_drag_boundaries() {
    let mut policy = InputPolicy::default();
    let mut event = Injection::default();
    for key in 0..=127 {
        let a = Action { kind: 9, key, ..Default::default() };
        assert_eq!(live_translate(&mut policy, a, 0., &mut event), a.valid());
        if a.valid() {
            assert_eq!(event.mac_key, key);
            assert_ne!(event.win_key, 0);
        }
    }
    let text = |key, modifiers| Action { kind: 4, key, modifiers, ..Default::default() };
    assert!(!live_translate(&mut policy, text(0xd83d, 8), 0., &mut event));
    assert!(live_translate(&mut policy, text(0xde03, 0), 0., &mut event));
    assert_eq!((event.length, event.modifiers), (2, 8));
    assert!(!live_translate(&mut policy, text(0xde03, 0), 0., &mut event));
    // A letter is text, with the key of a US keyboard beside it. W is 13 there.
    assert!(live_translate(&mut policy, text(119, 0), 0., &mut event));
    assert_eq!((event.length, event.first, event.mac_key), (1, 119, 13));
    let action = |kind| Action { kind, ..Default::default() };
    assert!(live_translate(&mut policy, action(6), 0., &mut event));
    assert!(!live_translate(&mut policy, action(2), 1., &mut event));
    assert!(live_translate(&mut policy, action(1), 1.5, &mut event));
    assert!(!live_drag_expired(&mut policy, 3.499));
    assert!(live_drag_expired(&mut policy, 3.5));
    assert!(!live_translate(&mut policy, action(7), 4., &mut event));
}

#[test]
fn several_buttons_go_down_and_up_in_any_order() {
    let mut policy = InputPolicy::default();
    let mut event = Injection::default();
    let mut send = |kind, key, now| {
        live_translate(&mut policy, Action { kind, key, ..Default::default() }, now, &mut event)
    };
    // Aim with the right button, fire three times with the left.
    assert!(send(6, 1, 0.));
    for _ in 0..3 {
        assert!(send(6, 0, 1.) && !send(6, 0, 1.) && send(7, 0, 1.) && !send(7, 0, 1.));
    }
    // The two at the side too, and up in another order than down.
    assert!(send(6, 3, 1.) && send(6, 4, 1.) && send(6, 2, 1.));
    assert!(!send(6, 5, 1.) && !send(2, 0, 1.));
    assert!(send(7, 1, 1.) && send(7, 4, 1.) && send(7, 3, 2.));
    // Silence lets go of what is left.
    assert!(!live_drag_expired(&mut policy, 3.9) && live_drag_expired(&mut policy, 4.));
    assert!(!live_drag_expired(&mut policy, 9.) && policy.buttons == 0);
}

// Every key a viewer can send as a physical key has a Windows scan code,
// and a few well-known ones are where they should be.
#[test]
fn every_physical_key_has_a_windows_scan_code() {
    for usage in 0..=255 {
        if physical_key(usage).is_some() {
            // Pause sends three bytes; the host leaves it out.
            assert!(usage == 72 || windows_scan(usage) != 0, "usage {usage}");
        }
    }
    assert_eq!(windows_scan(4), 0x1E); // A
    assert_eq!(windows_scan(29), 0x2C); // Z
    assert_eq!(windows_scan(39), 0x0B); // 0
    assert_eq!(windows_scan(44), 0x39); // space
    assert_eq!(windows_scan(80), 0xE04B); // left arrow
    assert_eq!(windows_scan(227), 0xE05B); // left Windows
    assert_eq!(windows_scan(69), 0x58); // F12
}

/// How long a press stays down at least. A game looks once per picture at what
/// is down, so it never sees a click or a key that is up again at once. 50 ms
/// is a picture and a half at 30 a second.
pub const PRESS: u64 = 50_000_000;
/// A game that looks 60 times a second sees what lasts this long.
const LOOK: u64 = 17_000_000;
/// The longest that a press waits for the last one of the same key.
const MOST: u64 = 100_000_000;
/// To a host, never from a viewer: the key it typed last goes up.
pub const TYPED: i32 = 13;
/// So far may the pointer go while a click's button is still down. Windows
/// takes 4 points for a drag, others more.
const SLIDE: i32 = 3;
/// A button, a key or a letter.
type What = (u8, u16);
fn pressed(a: Action) -> Option<What> {
    match a.kind {
        2 | 6 => Some((0, a.key)),
        5 => Some((0, 1)),
        11 => Some((1, a.key)),
        4 | 9 => Some((2, a.key)),
        _ => None,
    }
}
fn released(a: Action) -> Option<What> {
    match a.kind {
        7 => Some((0, a.key)),
        12 => Some((1, a.key)),
        TYPED => Some((2, a.key)),
        _ => None,
    }
}
/// Host: gives every click a length, and a press whose release comes too soon
/// after it (a quick tap, or both in one packet). Only releases wait, and never
/// past a press or a scroll that comes after them.
/// The same key again that soon has to be seen up in between,
/// or two presses are one: it waits for that, and all after it to keep the order.
#[derive(Default)]
pub struct Presses {
    /// The keys and buttons that are down, and since when.
    down: Vec<(bool, u16, u64)>,
    /// Where a viewer that names positions had the pointer last. It says so again
    /// before every press.
    place: Option<(i32, i32)>,
    /// Releases that wait, and until when.
    late: Vec<(Action, u64)>,
    /// How far the pointer went since the last button was to be let go.
    slid: (i32, i32),
    /// What was let go only now though the viewer did so before, and when.
    freed: Vec<(What, u64)>,
    /// What waits, and since when.
    queue: std::collections::VecDeque<(Action, u64)>,
}
impl Presses {
    /// What to inject now that `a` has come, in order.
    pub fn feed(&mut self, a: Action, now: u64) -> Vec<Action> {
        self.queue.push_back((a, now));
        self.run(now)
    }
    fn run(&mut self, now: u64) -> Vec<Action> {
        let mut out = vec![];
        while let Some(&(a, since)) = self.queue.front() {
            // After many at once, as when Wi-Fi paused, being on time counts more.
            if now < since + MOST && self.again(a, now, &mut out) {
                break;
            }
            self.queue.pop_front();
            out.append(&mut self.pass(a, now));
        }
        out
    }
    /// Whether `a` presses what has to be down or up for a moment longer, or takes
    /// the pointer away from a click that nobody can have seen yet.
    fn again(&mut self, a: Action, now: u64, out: &mut Vec<Action>) -> bool {
        // A letter that repeats 30 times a second must not fall behind.
        let least = if matches!(a.kind, 4 | 9) { LOOK / 2 } else { LOOK };
        let soon = |until: u64| now + PRESS < until + least;
        if a.kind == 8 {
            return self.place != Some((a.x, a.y)) && self.late.iter().any(|(l, until)| l.kind == 7 && soon(*until));
        }
        let Some(what) = pressed(a) else { return false };
        if let Some(i) = self.late.iter().position(|(late, _)| released(*late) == Some(what)) {
            if soon(self.late[i].1) {
                return true;
            }
            out.push(self.late.remove(i).0);
            self.freed.push((what, now));
        }
        self.freed.retain(|f| now < f.1 + LOOK);
        self.freed.iter().any(|f| f.0 == what)
    }
    /// Remembers what of `out` was let go now, though its time wasn't up.
    fn free(&mut self, out: &[Action], now: u64) {
        self.freed.extend(out.iter().filter_map(|a| Some((released(*a)?, now))));
    }
    fn pass(&mut self, a: Action, now: u64) -> Vec<Action> {
        let mut out = vec![];
        match a.kind {
            // A viewer that only says that it's still there.
            1 if (a.x, a.y) == (0, 0) => {}
            // Moved while a click's button is down, it would drag. A hand that
            // aims while it taps moves all the time, by less than a drag needs.
            8 if self.place == Some((a.x, a.y)) => {}
            1 | 8 => {
                self.slid = (self.slid.0.saturating_add(a.x), self.slid.1.saturating_add(a.y));
                if a.kind == 8 || self.slid.0.abs().max(self.slid.1.abs()) > SLIDE {
                    self.late.retain(|(late, _)| late.kind != 7 || (out.push(*late), false).1);
                }
            }
            7 | 12 => {}
            _ => out.extend(self.late.drain(..).map(|(late, _)| late)),
        }
        self.free(&out, now);
        match a.kind {
            8 => self.place = Some((a.x, a.y)),
            1 => self.place = None,
            _ => {}
        }
        let key = matches!(a.kind, 11 | 12);
        match a.kind {
            // With another button down the host refuses a click.
            2 | 5 if !self.down.iter().any(|(key, ..)| !key) => {
                let a = Action { key: if a.kind == 5 { 1 } else { a.key }, ..a };
                out.push(Action { kind: 6, ..a });
                self.late.push((Action { kind: 7, ..a }, now + PRESS));
                self.slid = (0, 0);
            }
            // A letter from a phone's keyboard. The host keeps it down until TYPED.
            4 | 9 => {
                out.push(a);
                self.late.push((Action { kind: TYPED, key: a.key, ..Default::default() }, now + PRESS));
            }
            6 | 11 => {
                if !self.down.iter().any(|d| (d.0, d.1) == (key, a.key)) {
                    self.down.push((key, a.key, now));
                }
                out.push(a);
            }
            7 | 12 => {
                let at = self.down.iter().position(|d| (d.0, d.1) == (key, a.key));
                match at.map(|i| self.down.swap_remove(i).2 + PRESS) {
                    Some(until) if until > now => {
                        self.late.push((a, until));
                        self.slid = (0, 0);
                    }
                    // Both can come late and together, or the hand was that quick.
                    _ => {
                        self.free(&[a], now);
                        out.push(a);
                    }
                }
            }
            _ => out.push(a),
        }
        out
    }
    /// The releases that have waited long enough, and what waited for one.
    pub fn due(&mut self, now: u64) -> Vec<Action> {
        let mut out = vec![];
        self.late.retain(|(a, until)| *until > now || (out.push(*a), false).1);
        self.free(&out, now);
        out.append(&mut self.run(now));
        out
    }
    /// All that still waits: the session is over.
    pub fn rest(&mut self, now: u64) -> Vec<Action> {
        let mut out = vec![];
        while let Some((a, _)) = self.queue.pop_front() {
            if let Some(what) = pressed(a) {
                self.late.retain(|(late, _)| released(*late) != Some(what) || (out.push(*late), false).1);
            }
            out.append(&mut self.pass(a, now));
        }
        out.extend(self.late.drain(..).map(|(late, _)| late));
        out
    }
}

#[cfg(test)]
#[test]
fn what_waits_at_the_end_of_a_session_is_still_typed() {
    let act = |kind, key| Action { kind, key, ..Default::default() };
    let mut p = Presses::default();
    let mut out = vec![];
    // The second l and all behind it wait when the link is lost.
    for a in "hello".chars().map(|c| act(4, c as u16)).chain([act(11, 40), act(12, 40)]) {
        out.append(&mut p.feed(a, 1_000_000));
    }
    let typed = |out: &[Action]| out.iter().filter(|a| a.kind == 4).map(|a| a.key as u8 as char).collect::<String>();
    assert_eq!(typed(&out), "hel");
    out.append(&mut p.rest(2_000_000));
    assert_eq!(typed(&out), "hello");
    // Nothing stays down, and the last key was down before it was let go.
    let n = out.len();
    assert_eq!([out[n - 2].kind, out[n - 1].kind], [11, 12]);
    assert_eq!(out.iter().filter(|a| a.kind == TYPED).count(), 5);
    assert!(p.rest(3_000_000).is_empty());
}

#[cfg(test)]
#[test]
fn a_press_is_down_long_enough_for_a_game_to_see() {
    const MS: u64 = 1_000_000;
    let act = |kind, key| Action { kind, key, ..Default::default() };
    // Runs what a viewer sends, at the ms it arrives, through a host's loop
    // that turns every 4 ms. Out come +1 and -1 for buttons, +k4 for keys, > for
    // a move, each with its ms.
    let run = |sent: &[(u64, Action)]| {
        let (mut p, mut sent, mut out) = (Presses::default(), sent.iter().peekable(), vec![]);
        for t in 0..1000 {
            let mut now = vec![];
            while let Some((_, a)) = sent.next_if(|s| s.0 <= t) {
                now.extend(p.feed(*a, t * MS));
            }
            if t % 4 == 0 {
                now.extend(p.due(t * MS));
            }
            out.extend(now.iter().map(|a| match a.kind {
                6 => format!("+{}@{t}", a.key),
                7 => format!("-{}@{t}", a.key),
                11 => format!("+k{}@{t}", a.key),
                12 => format!("-k{}@{t}", a.key),
                1 | 8 => format!(">@{t}"),
                4 => format!("+t{}@{t}", a.key),
                TYPED => format!("-t@{t}"),
                kind => format!("{kind}@{t}"),
            }));
        }
        out.join(" ")
    };
    let step = Action { x: 9, ..act(1, 0) };
    assert_eq!(run(&[(0, act(2, 0))]), "+0@0 -0@52");
    assert_eq!(run(&[(0, act(5, 0))]), "+1@0 -1@52");
    // A double click, and four more a second faster than a finger can.
    assert_eq!(run(&[(0, act(2, 0)), (120, act(2, 0))]), "+0@0 -0@52 +0@120 -0@172");
    assert_eq!(run(&[(0, act(2, 0)), (40, act(2, 0)), (80, act(2, 0))]), "+0@0 -0@40 +0@60 -0@80 +0@100 -0@152");
    // The same key again before the first was down for long. A game has to see both.
    let twice = |up, down| [(0, act(11, 26)), (up, act(12, 26)), (down, act(11, 26)), (down + 60, act(12, 26))];
    assert_eq!(run(&twice(30, 40)), "+k26@0 -k26@40 +k26@60 -k26@112");
    assert_eq!(run(&twice(30, 60)), "+k26@0 -k26@52 +k26@72 -k26@124");
    assert_eq!(run(&twice(60, 65)), "+k26@0 -k26@60 +k26@80 -k26@132");
    // The release was late, and came with the next press.
    assert_eq!(run(&twice(85, 85)), "+k26@0 -k26@85 +k26@104 -k26@156");
    assert_eq!(run(&twice(60, 80)), "+k26@0 -k26@60 +k26@80 -k26@140");
    // Both in one packet, and another key after them in its place.
    let burst = [(0, act(11, 26)), (0, act(12, 26)), (0, act(11, 26)), (0, act(12, 26)), (1, act(11, 4))];
    assert_eq!(run(&burst), "+k26@0 -k26@20 +k26@40 -k26@40 +k4@40");
    // Too many to give each its time: none is lost, and it doesn't fall behind.
    let many: Vec<_> = (0..40).flat_map(|i| [(i * 12, act(11, 26)), (i * 12 + 6, act(12, 26))]).collect();
    let seen = run(&many);
    assert_eq!((seen.matches("+k26").count(), seen.matches("-k26").count()), (40, 40));
    assert!(seen.rsplit('@').next().unwrap().parse::<u64>().unwrap() < 474 + 160, "{seen}");
    // A tap, then a drag at once: two presses, and the drag isn't held up.
    let drag = [(0, act(2, 0)), (30, act(6, 0)), (30, step), (90, step), (95, act(7, 0))];
    assert_eq!(run(&drag), "+0@0 -0@30 +0@48 >@48 >@90 -0@100");
    // A flick in one packet, with a move after it that must not drag.
    let flick = [(0, act(6, 0)), (0, step), (0, act(7, 0)), (20, step)];
    assert_eq!(run(&flick), "+0@0 >@0 -0@20 >@20");
    // Aiming during the tap, 120 moves a second: it stays down until they add up.
    let near = Action { x: 1, ..act(1, 0) };
    let aim: Vec<_> = [(0, act(2, 0))].into_iter().chain((1..=6).map(|i| (i * 8, near))).collect();
    assert_eq!(run(&aim), "+0@0 >@8 >@16 >@24 -0@32 >@32 >@40 >@48");
    // Still there, without a move: the click keeps its length.
    assert_eq!(run(&[(0, act(2, 0)), (20, act(1, 0))]), "+0@0 >@20 -0@52");
    // A real click of a mouse stays as it is. One that is too short doesn't.
    assert_eq!(run(&[(0, act(6, 0)), (70, act(7, 0))]), "+0@0 -0@70");
    assert_eq!(run(&[(0, act(6, 1)), (3, act(7, 1))]), "+1@0 -1@52");
    // Aim with one button, fire with the other, both let go on their own.
    let fire = [(0, act(6, 1)), (100, act(6, 0)), (105, act(7, 0)), (300, act(7, 1))];
    assert_eq!(run(&fire), "+1@0 +0@100 -0@152 -1@300");
    // Keys: down and up together, moving the mouse meanwhile, and Shift
    // that is let go before the next letter.
    assert_eq!(run(&[(0, act(11, 26)), (0, act(12, 26)), (20, step)]), "+k26@0 >@20 -k26@52");
    let shift = [(0, act(11, 225)), (1, act(11, 4)), (2, act(12, 4)), (3, act(12, 225)), (9, act(11, 5))];
    assert_eq!(run(&shift), "+k225@0 +k4@1 -k4@9 -k225@9 +k5@9");
    // Letters of a phone's keyboard, slowly and at once.
    assert_eq!(run(&[(0, act(4, 119)), (20, step), (100, act(4, 97))]), "+t119@0 >@20 -t@52 +t97@100 -t@152");
    assert_eq!(run(&[(0, act(4, 119)), (0, act(4, 97))]), "+t119@0 -t@0 +t97@0 -t@52");
    // The same letter twice at once or soon: a game sees both.
    assert_eq!(run(&[(0, act(4, 119)), (0, act(4, 119))]), "+t119@0 -t@12 +t119@32 -t@84");
    assert_eq!(run(&[(0, act(4, 119)), (40, act(4, 119))]), "+t119@0 -t@40 +t119@60 -t@112");
    // Held down in an app that repeats letters: it stays level with the hand.
    let held: Vec<_> = (0..28).map(|i| (i * 1000 / 30, act(4, 8))).collect();
    let seen = run(&held);
    let last = seen.rsplit("+t8@").next().unwrap().split(' ').next().unwrap().parse::<u64>().unwrap();
    assert!(seen.matches("+t8").count() == held.len() && last < held[27].0 + 25, "{seen}");
    // A mouse says where it is before every press. That is no move.
    let at = |x| Action { x, ..act(8, 0) };
    let mouse = |x, ms| [(ms, at(x)), (ms, act(6, 0)), (ms, act(7, 0))];
    assert_eq!(run(&[mouse(5, 0), mouse(5, 0)].concat()), ">@0 +0@0 >@0 -0@20 +0@40 -0@92");
    assert_eq!(run(&[mouse(5, 0), mouse(5, 40)].concat()), ">@0 +0@0 >@40 -0@40 +0@60 -0@112");
    // Two taps in two places at once: the first ends before the pointer goes on.
    assert_eq!(run(&[mouse(5, 0), mouse(9, 0)].concat()), ">@0 +0@0 -0@20 >@20 +0@40 -0@92");
    // With a button held a click goes to the host as it is, which refuses it.
    assert_eq!(run(&[(0, act(6, 1)), (100, act(2, 0)), (200, act(7, 1))]), "+1@0 2@100 -1@200");
}

#[cfg(test)]
#[test]
fn a_held_key_on_the_row_stays_down_until_the_finger_lifts() {
    // Every key the row sends maps to a physical key and back.
    for key in [48, 53, 55, 96, 97, 98, 99, 100, 101, 103, 109, 111, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126] {
        let usage = virtual_usage(key).unwrap_or_else(|| panic!("no usage for {key}"));
        assert_eq!(physical_key(usage), Some(key), "key {key}");
    }
    assert_eq!(virtual_usage(0), None);
    let mut holds = Holds::default();
    // Escape: down while the finger is on it, repeats while held, up once.
    let down = holds.set(41, true, 0).unwrap();
    assert_eq!((down.kind, down.key), (11, 41));
    assert_eq!(holds.set(41, true, 0).unwrap().kind, 11);
    assert_eq!(holds.down(), [41]);
    let up = holds.set(41, false, 0).unwrap();
    assert_eq!((up.kind, up.key), (12, 41));
    assert!(holds.down().is_empty() && holds.set(41, false, 0).is_none());
    for a in [down, up] {
        assert!(a.valid());
    }
}

#[test]
fn a_latched_modifier_is_held_around_its_key() {
    let say = |all: Vec<Action>| -> String {
        let one = |a: &Action| format!("{}{}/{}", if a.kind == 11 { '+' } else { '-' }, a.key, a.modifiers);
        all.iter().map(one).collect::<Vec<_>>().join(" ")
    };
    let mut h = Holds::default();
    // Alt and Tab, which repeats: Alt stays until Tab is let go.
    assert_eq!(say(h.lend(43, true, 2)), "+226/2 +43/2");
    assert_eq!(say(h.lend(43, true, 2)), "+43/2");
    assert_eq!(say(h.lend(43, false, 2)), "-43/2 -226/0");
    // Two at once, and none of them stays behind.
    assert_eq!(say(h.lend(80, true, 12)), "+224/4 +225/12 +80/12");
    assert_eq!(say(h.lend(80, false, 0)), "-80/12 -225/4 -224/0");
    // One that a keyboard holds isn't let go here, whichever side it is on.
    h.set(228, true, 4);
    assert_eq!(say(h.lend(80, true, 4)), "+80/4");
    assert_eq!(say(h.lend(80, false, 4)), "-80/4");
    assert_eq!(h.down(), [228]);
    // Two keys with the same one: it goes with the last of them.
    h.release();
    assert_eq!(say(h.lend(4, true, 8)), "+225/8 +4/8");
    assert_eq!(say(h.lend(5, true, 8)), "+5/8");
    assert_eq!(say(h.lend(4, false, 8)), "-4/8");
    assert_eq!(say(h.lend(5, false, 8)), "-5/8 -225/0");
    // Command by itself, and leaving the app in the middle.
    assert_eq!(say(h.lend(227, true, 1)), "+227/1");
    assert_eq!(say(h.lend(227, false, 1)), "-227/0");
    h.lend(43, true, 2);
    assert_eq!(say(h.release()), "-43/2 -226/0");
    assert!(h.down().is_empty() && h.lend(43, false, 2).is_empty());
}

#[test]
fn a_key_is_text_only_when_no_key_there_makes_it() {
    let key = |usage, typed: char, modifiers| as_key(usage, typed as u32, modifiers, false);
    assert!(key(26, 'w', 0) && key(26, 'W', 8) && key(44, ' ', 0) && key(30, '!', 8) && key(39, ')', 8));
    assert!(key(45, '_', 8) && key(49, '\\', 0) && key(49, '|', 8) && key(52, '"', 8) && key(56, '?', 8) && key(53, '`', 0));
    // Caps Lock, an accent, another layout, a dead key.
    assert!(!key(26, 'W', 0) && !key(8, 'é', 2) && !key(26, 'z', 0) && !key(8, '\0', 2));
    // Shortcuts, and keys that make no text.
    assert!(key(6, 'ç', 1) && key(6, '\u{3}', 4) && key(41, '\u{1b}', 0) && key(80, '\u{f702}', 0));
    // A game has the mouse.
    assert!(as_key(26, 'W' as u32, 0, true) && as_key(26, 'z' as u32, 0, true) && as_key(26, 0, 2, true));
}
