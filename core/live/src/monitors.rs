//! The host's own monitors. It tells a paired viewer about them
//! (`Hello::monitors`), and a viewer that asks for the host's own screen can
//! name the one it wants (`Hello::monitor`).
use serde::{Deserialize, Serialize};
use std::ffi::c_char;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Monitor {
    /// Stays the same for this monitor after a restart, as far as the system allows.
    pub id: String,
    pub name: String,
    /// Where it lies on the host's desktop, and its size, in pixels.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}
/// Writes the monitors, the main one first, each as id, name, x, y, width and
/// height with tabs between and a line end. Returns the length. Displays made for
/// a viewer are left out, and during a session the others are given as they were
/// before it. Called from any thread, one call at a time.
pub type ListMonitors = extern "C" fn(*mut c_char, usize) -> usize;
static LIST: OnceLock<ListMonitors> = OnceLock::new();
/// Host, once, before its first session: it can share any of its monitors.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn live_monitors(list: ListMonitors) {
    let _ = LIST.set(list);
}
pub(crate) fn offer() -> Vec<Monitor> {
    static LISTING: Mutex<()> = Mutex::new(());
    let Some(list) = LIST.get() else { return vec![] };
    let mut text = vec![0u8; 4096];
    let n = {
        let _one = LISTING.lock().unwrap();
        list(text.as_mut_ptr().cast(), text.len()).min(text.len())
    };
    accept(read(&String::from_utf8_lossy(&text[..n])))
}
fn read(text: &str) -> Vec<Monitor> {
    let line = |l: &str| {
        let mut f = l.split('\t');
        Some(Monitor {
            id: f.next()?.into(),
            name: f.next()?.into(),
            x: f.next()?.parse().ok()?,
            y: f.next()?.parse().ok()?,
            width: f.next()?.parse().ok()?,
            height: f.next()?.parse().ok()?,
        })
    };
    text.lines().filter_map(line).collect()
}
/// What a menu can show. Both sides cut the list with it.
pub(crate) fn accept(all: Vec<Monitor>) -> Vec<Monitor> {
    let cut = |s: &str, n| s.chars().filter(|c| !c.is_control()).take(n).collect::<String>();
    all.into_iter()
        .map(|m| Monitor { id: cut(&m.id, 32), name: cut(m.name.trim(), 40), ..m })
        .filter(|m| !m.id.is_empty())
        .take(8)
        .collect()
}

/// Viewer: those a session can carry, with a name for each that says which one it is. Two of a kind
/// also say where they stand, seen from the main one. At most 24 characters, which is
/// what fits beside "Screen" in More.
pub(crate) fn named(all: Vec<Monitor>) -> Vec<Monitor> {
    let mut all = accept(all);
    for m in &mut all {
        if m.name.is_empty() {
            m.name = crate::tr!("Monitor").into();
        }
        m.name = fit(&m.name, "");
    }
    let Some(main) = all.first().cloned() else { return all };
    let place = |m: &Monitor| {
        let end = |at: i32, size: u32| at.saturating_add(size as i32);
        if m.id == main.id {
            crate::tr!("main")
        } else if end(m.x, m.width) <= main.x {
            crate::tr!("left")
        } else if m.x >= end(main.x, main.width) {
            crate::tr!("right")
        } else if m.y < main.y {
            crate::tr!("above")
        } else {
            crate::tr!("below")
        }
    };
    let twins = |names: &[String], i: usize| names.iter().filter(|n| **n == names[i]).count() > 1;
    let names: Vec<_> = all.iter().map(|m| m.name.clone()).collect();
    for (i, m) in all.iter_mut().enumerate().filter(|(i, _)| twins(&names, *i)) {
        m.name = fit(&names[i], &format!(", {}", place(m)));
    }
    let names: Vec<_> = all.iter().map(|m| m.name.clone()).collect();
    for (i, m) in all.iter_mut().enumerate().filter(|(i, _)| twins(&names, *i)) {
        m.name = fit(&names[i], &format!(" {}", i + 1));
    }
    all.retain(|m| crate::pair::fits(m.width, m.height));
    all
}

/// The name with what comes after it, cut to 24 characters.
fn fit(name: &str, end: &str) -> String {
    let room = 24 - end.chars().count().min(20);
    if name.chars().count() <= room {
        return format!("{name}{end}");
    }
    let cut: String = name.chars().take(room - 1).collect();
    format!("{}…{end}", cut.trim_end())
}

/// A choice: its name, its value, the short name for More's row, and the line that
/// says what it does. One line shared by several monitors is drawn once, above them.
pub type Choice = (String, u32, String, String);
/// Every viewer's Screen choices, in the words of clients/icons/icons.json "screen" and
/// in the order all of them use: `offered` as in `live_screens`, 0 for a computer that
/// hasn't said. The values are `Settings::pc_screen`'s, and one with several monitors has
/// each of them, as MONITOR and its place in the list, for "its own screen".
pub fn choices(offered: u32, monitors: &[Monitor], computer: &str) -> Vec<Choice> {
    let names: Vec<_> = monitors.iter().map(|m| &*m.name).collect();
    by_name(offered, &names, computer)
}
fn by_name(offered: u32, monitors: &[&str], computer: &str) -> Vec<Choice> {
    static WORDS: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| {
        let mut all: serde_json::Value =
            serde_json::from_str(include_str!("../../../clients/icons/icons.json")).unwrap_or_default();
        serde_json::Value::take(&mut all["panel"]["screen"])
    });
    let offered = if offered & 7 == 0 { 7 } else { offered };
    let say = |id: &str, value| {
        let part = |i: usize| crate::texts::said(WORDS[id][i].as_str().unwrap_or_default()).replace("{name}", computer);
        (part(0), value, part(1), part(2))
    };
    // A Linux host has no display to add: its own screen takes the viewer's size.
    let mut all = vec![say("exclusive", 2), say(if offered & 5 == 1 { "resized" } else { "extended" }, 0)];
    let own = say("own", 1);
    if monitors.len() > 1 {
        all.extend(monitors.iter().zip(MONITOR..).map(|(m, v)| (m.to_string(), v, m.to_string(), own.3.clone())));
    } else {
        all.push(own);
    }
    all.retain(|c| offered & (1 << if c.1 < MONITOR { c.1 } else { 1 }) != 0);
    all
}
/// Viewer: the monitors that another window can show beside this session's picture.
/// Those that are off are none of them.
pub(crate) fn further(host: &crate::pair::Hello, monitors: &[Monitor]) -> Vec<Monitor> {
    // Without a display of the viewer's alone, another one is no addition: the computer's
    // only screen has the viewer's size (Linux).
    let (own, screens) = (!host.phone_session, host.screens.unwrap_or(0));
    if !host.further || !own && (host.only_phone || screens & 5 != 5) {
        return vec![];
    }
    let shown = if !own { None } else { monitors.iter().find(|m| m.id == host.monitor).or(monitors.first()) };
    monitors.iter().filter(|m| Some(*m) != shown).cloned().collect()
}
#[test]
fn a_further_monitor_is_one_that_shows_a_picture_elsewhere() {
    let all = ["a", "b", "c"].map(|id| Monitor { id: id.into(), ..Default::default() });
    let host = |can, phone_session, only_phone, screens, monitor: &str| {
        let monitor = monitor.into();
        let hello = crate::pair::Hello { further: can, phone_session, only_phone, screens: Some(screens), monitor, ..Default::default() };
        further(&hello, &all).iter().map(|m| m.id.clone()).collect::<String>()
    };
    assert_eq!(host(true, false, false, 7, ""), "bc");
    assert_eq!(host(true, false, false, 2, "b"), "ac");
    assert_eq!(host(false, false, false, 7, "b"), "", "a host from before this");
    assert_eq!(host(true, true, false, 7, ""), "abc", "a display of its own, the others on");
    assert_eq!(host(true, true, true, 7, ""), "", "they are off");
    assert_eq!(host(true, true, false, 3, ""), "", "its only screen has the viewer's size");
}

/// Viewer: every viewer's Screen choices as JSON, `[[name, value, short name, line]]`.
/// `offered` as from live_screens, 0 when unknown; `monitors` the names from
/// live_monitor_list as a JSON list. Returns its length, or -1 when `out` is too small.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn live_screen_choices(
    offered: u32,
    monitors: *const c_char,
    computer: *const c_char,
    out: *mut c_char,
    size: usize,
) -> i32 {
    let text = |p| unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy();
    let names: Vec<String> = serde_json::from_str(&text(monitors)).unwrap_or_default();
    let names: Vec<_> = names.iter().map(|n| &**n).collect();
    let all = serde_json::to_vec(&by_name(offered, &names, &text(computer))).unwrap_or_default();
    if out.is_null() || all.len() >= size {
        return -1;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(all.as_ptr(), out.cast(), all.len());
        *out.add(all.len()) = 0;
    }
    all.len() as i32
}
/// cbindgen:ignore
pub const MONITOR: u32 = 16;
/// The monitor a choice stands for, if it is one.
pub fn id(monitors: &[Monitor], choice: u32) -> Option<&str> {
    monitors.get(choice.checked_sub(MONITOR)? as usize).map(|m| &*m.id)
}
/// The one chosen, or empty for the main one when it is gone.
pub fn chosen<'a>(monitors: &'a [Monitor], id: &str) -> &'a str {
    monitors.iter().find(|m| m.id == id).map_or("", |m| &m.id)
}
/// The one of `choices` that is set.
pub fn now(screen: u32, monitors: &[Monitor], id: &str) -> u32 {
    if screen != 1 || monitors.len() < 2 {
        return screen;
    }
    MONITOR + monitors.iter().position(|m| m.id == id).unwrap_or(0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_of_a_kind_say_where_they_stand() {
        let names = |text: &str| named(read(text)).into_iter().map(|m| m.name).collect::<Vec<_>>();
        let three = "f\tDell AW3418DW\t0\t0\t3440\t1440\n1\tASUS VE278\t-1920\t0\t1920\t1080\nd\tASUS VE278\t3440\t0\t1920\t1080\n";
        assert_eq!(names(three), ["Dell AW3418DW", "ASUS VE278, left", "ASUS VE278, right"]);
        let wide = "a\tSamsung Odyssey OLED G9 Ultrawide\t0\t0\t3440\t1440\n";
        assert_eq!(names(wide), ["Samsung Odyssey OLED G9…"]);
        let two = format!("{wide}{}", wide.replace("a\t", "b\t").replace("\t0\t0\t", "\t3440\t0\t"));
        assert_eq!(names(&two), ["Samsung Odyssey O…, main", "Samsung Odyssey…, right"]);
        assert_eq!(names("a\t\t0\t0\t1920\t1080\nb\t\t0\t-1080\t1920\t1080\n"), ["Monitor, main", "Monitor, above"]);
        // Two on the same side: by number.
        let row = "a\tTV\t0\t0\t1920\t1080\nb\tDell\t1920\t0\t1920\t1080\nc\tDell\t3840\t0\t1920\t1080\n";
        assert_eq!(names(row), ["TV", "Dell, right 2", "Dell, right 3"]);
        // One too large for a session can't be picked, but is still the main one.
        let large = "a\tDell\t0\t0\t5120\t1440\nb\tDell\t-1920\t0\t1920\t1080\n";
        assert_eq!(names(large), ["Dell, left"]);
        // From a host that isn't ours: no overflow.
        assert_eq!(names("a\tA\t2147483647\t0\t640\t480\nb\tA\t-2147483648\t0\t640\t480\n").len(), 2);
    }
    #[test]
    fn a_list_from_the_host_program() {
        let all = accept(read("a\tDell\t0\t0\t3440\t1440\nb\t\t-1920\t180\t1920\t1080\nbad line\nc\tWall\t0\t0\t7680\t4320\n"));
        assert_eq!(all.iter().map(|m| (&*m.id, &*m.name, m.x)).collect::<Vec<_>>(), [("a", "Dell", 0), ("b", "", -1920), ("c", "Wall", 0)]);
    }
}

#[test]
fn several_monitors_are_screen_choices_of_their_own() {
    let m = |id: &str| Monitor { id: id.into(), name: id.to_uppercase(), ..Default::default() };
    let (one, two) = ([m("a")], [m("a"), m("b")]);
    let values = |bits, all| choices(bits, all, "PC").into_iter().map(|c| c.1).collect::<Vec<_>>();
    assert_eq!((values(0, &[]), values(7, &one), values(0, &two)), (vec![2, 0, 1], vec![2, 0, 1], vec![2, 0, 16, 17]));
    assert_eq!((values(5, &two), values(2, &two), values(2, &one)), (vec![2, 0], vec![16, 17], vec![1]));
    let says = |bits, all| choices(bits, all, "PC").into_iter().map(|c| c.2).collect::<Vec<_>>();
    assert_eq!((says(7, &two), says(3, &one)), (vec!["Exclusive".into(), "Extended".into(), "A".to_owned(), "B".into()], vec!["Exclusive".into(), "PC’s screen".into()]));
    assert!(choices(7, &two, "PC").iter().all(|c| !c.0.is_empty() && !c.3.is_empty()));
    assert_eq!((now(1, &two, "b"), now(1, &two, "gone"), now(1, &one, "a"), now(2, &two, "b")), (17, 16, 1, 2));
    assert_eq!((id(&two, 17), id(&two, 18), id(&two, 1), chosen(&two, "b"), chosen(&two, "gone")), (Some("b"), None, None, "b", ""));
}
