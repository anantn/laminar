use laminar_locked::say::{Key, Why};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Pause(Option<Instant>);
impl Pause {
    pub fn enter(&mut self, now: Instant) {
        self.0 = Some(now + Duration::from_secs(1));
    }
    pub fn drops(&self, now: Instant) -> bool {
        self.0.is_some_and(|until| now < until)
    }
}

pub struct Map(pub [[u32; 128]; 4]);
impl Map {
    fn place(&self, c: char) -> Option<(u32, u32)> {
        if c.is_control() {
            return None;
        }
        self.0
            .iter()
            .enumerate()
            .find_map(|(level, row)| row.iter().position(|&v| v == c as u32).map(|k| (k as u32, level as u32)))
    }

    pub fn check(&self, text: &str, caps: bool) -> Result<(), Why> {
        if caps {
            return Err(Why::CapsLock);
        }
        if !text.chars().all(|c| self.place(c).is_some()) {
            return Err(Why::Layout);
        }
        Ok(())
    }

    pub fn strokes<'a>(&'a self, text: &'a str) -> impl Iterator<Item = (u32, u32)> + 'a {
        text.chars().map(|c| self.place(c).expect("checked the whole text"))
    }
}

pub fn code(key: Key) -> Option<u32> {
    use Key::*;
    Some(match key {
        Enter => 28,
        Tab => 15,
        Escape => 1,
        Backspace => 14,
        Delete => 111,
        Left => 105,
        Right => 106,
        Up => 103,
        Down => 108,
        BackTab | Home | End => return None,
    })
}

#[cfg(target_os = "linux")]
pub fn layout() -> Option<(String, Map)> {
    use std::ffi::{CStr, CString, c_char};
    unsafe extern "C" {
        fn locale_property(name: *const c_char, value: *mut c_char) -> i32;
        fn keymap(
            layout: *const c_char,
            variant: *const c_char,
            model: *const c_char,
            options: *const c_char,
            map: *mut u32,
        ) -> i32;
    }
    let property = |name: &CStr| {
        let mut value = [0; 256];
        if unsafe { locale_property(name.as_ptr(), value.as_mut_ptr()) } < 0 {
            return None;
        }
        Some(unsafe { CStr::from_ptr(value.as_ptr()) }.to_str().ok()?.to_owned())
    };
    let settings = [c"X11Layout", c"X11Variant", c"X11Model", c"X11Options"].map(property);
    let [layout, variant, model, options] = if settings[0].as_ref().is_some_and(|s| !s.is_empty()) {
        let [a, b, c, d] = settings;
        [a?, b?, c?, d?]
    } else {
        let file = std::fs::read_to_string("/etc/default/keyboard").ok()?;
        ["XKBLAYOUT", "XKBVARIANT", "XKBMODEL", "XKBOPTIONS"].map(|name| {
            file.lines()
                .find_map(|line| {
                    let (key, value) = line.split_once('=')?;
                    (key.trim() == name).then(|| value.trim().trim_matches(['"', '\'']).to_owned())
                })
                .unwrap_or_default()
        })
    };
    let layout = layout.split(',').next()?;
    let variant = variant.split(',').next()?;
    let label = if variant.is_empty() { layout.into() } else { format!("{layout}+{variant}") };
    if layout.is_empty() || label.len() > 64 || !label.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-+".contains(&b))
    {
        return None;
    }
    let [a, b, c, d] = [layout, variant, &model, &options].map(CString::new);
    let mut map = Map([[0; 128]; 4]);
    if unsafe { keymap(a.ok()?.as_ptr(), b.ok()?.as_ptr(), c.ok()?.as_ptr(), d.ok()?.as_ptr(), map.0[0].as_mut_ptr()) }
        != 0
    {
        return None;
    }
    Some((label, map))
}
