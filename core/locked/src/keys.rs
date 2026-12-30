//! Key tables shared by the ordinary host and the Windows arm.
#[rustfmt::skip]
const MAC:&[u8]=&[
  0,11,8,2,14,3,5,4,34,38,40,37,46,45,31,35,12,15,1,17,32,9,13,7,16,6,
  18,19,20,21,23,22,26,28,25,29,36,53,51,48,49,27,24,33,30,42,255,41,39,50,43,47,44,255,
  122,120,99,118,96,97,98,100,101,109,103,111,255,255,255,255,115,116,117,119,121,124,123,125,126,
];
pub fn mac(usage: u16) -> u16 {
    if usage == 227 { 55 } else { MAC[usage as usize - 4] as u16 }
}
/// The USB usage of an Apple key as kind 9 carries it (Esc, Tab, arrows,
/// F-keys, Home, End, page keys, forward delete, and 55 for Command).
pub fn virtual_usage(key: u16) -> Option<u16> {
    let ok = matches!(key, 48 | 53 | 55 | 96..=101 | 103 | 109 | 111 | 115..=126);
    let usage = if key == 55 { Some(227) } else { MAC.iter().position(|&k| u16::from(k) == key).map(|i| i as u16 + 4) };
    usage.filter(|_| ok)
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
pub fn windows(usage: u16) -> u16 {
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
pub fn usage(key: u16, mods: &mut u16) -> Option<u16> {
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
