//! Where this computer's stream opens. The list and extra monitors never save it.
use super::{App, shell::{self, Settings}};
use anyhow::{Context, Result};
use sdl3::video::{Display, FullscreenType, Window, WindowFlags};
use std::time::{Duration, Instant};

pub(super) type Rect = (i32, i32, u32, u32);

/// The shared fields of Windows' window.json. Kept for older viewers.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
pub struct Old {
    window: Option<Rect>,
    monitor: (i32, i32),
    fullscreen: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Place {
    name: String,
    monitor: (i32, i32),
    window: Rect,
}

impl Place {
    pub(super) fn keep(&self, set: &mut Settings, address: &str, full: bool) {
        set.places.insert(address.into(), self.clone());
        set.full_screen.insert(address.into(), full);
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Screen {
    name: String,
    bounds: Rect,
}

impl Screen {
    fn place(&self, rect: Option<Rect>, monitor: (i32, i32), keep_offset: bool) -> Place {
        let (left, top, width, height) = self.bounds;
        let first = super::first_size();
        let (x, y, w, h) = rect.unwrap_or((0, 0, first.0, first.1));
        let (w, h) = (w.max(720).min(width), h.max(480).min(height));
        let (dx, dy) = (x.saturating_sub(monitor.0), y.saturating_sub(monitor.1));
        let fits = (0..=(width - w) as i32).contains(&dx) && (0..=(height - h) as i32).contains(&dy);
        let (dx, dy) = if keep_offset && rect.is_some() && fits {
            (dx, dy)
        } else {
            (((width - w) / 2) as i32, ((height - h) / 2) as i32)
        };
        Place { name: self.name.clone(), monitor: (left, top), window: (left + dx, top + dy, w, h) }
    }

    fn of(display: Display) -> Result<Self, sdl3::Error> {
        let b = display.get_bounds()?;
        Ok(Self {
            name: display.get_name().unwrap_or_default(),
            bounds: (b.x(), b.y(), b.width(), b.height()),
        })
    }
}

/// Primary first. SDL's display numbers last only until unplugged, and two
/// monitors of the same kind may have the same name.
fn choose(
    set: &Settings, address: &str, old: &Old, screens: &[Screen], requested: Option<usize>,
) -> Result<(usize, Place, bool)> {
    let saved = set.places.get(address);
    let name = saved.map_or("", |p| &p.name);
    let monitor = saved.map_or(old.monitor, |p| p.monitor);
    let rect = saved.map(|p| p.window).or(old.window);
    let at = |s: &Screen| (s.bounds.0, s.bounds.1) == monitor;
    let i = if let Some(n) = requested {
        let mut order: Vec<_> = (0..screens.len()).collect();
        order.sort_by_key(|&i| (screens[i].bounds.0, screens[i].bounds.1));
        *order.get(n.saturating_sub(1)).context("unknown monitor")?
    } else if rect.is_none() && !old.fullscreen && monitor == (0, 0) {
        0
    } else {
        let mut named = screens.iter().enumerate()
            .filter_map(|(i, s)| (!name.is_empty() && s.name == name).then_some(i));
        let unique = named.next().filter(|_| named.next().is_none());
        unique.or_else(|| screens.iter().position(at)).unwrap_or(0)
    };
    let screen = screens.get(i).context("no monitor")?;
    let same = at(screen) || !name.is_empty() && screen.name == name;
    let place = screen.place(rect, monitor, requested.is_none() && same);
    let full = set.full_screen.get(address).copied().unwrap_or(saved.is_none() && old.fullscreen);
    Ok((i, place, full))
}

fn hidden(window: &Window) -> bool {
    WindowFlags::from(window.window_flags()).contains(WindowFlags::HIDDEN)
}

/// An empty arrangement is a pre-update place whose monitor hasn't been seen yet.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Saved {
    screens: Vec<Screen>,
    place: Place,
    maximized: bool,
    full: bool,
}

fn arrangement(screens: &[Screen]) -> Vec<Screen> {
    let mut sorted = screens.to_vec();
    sorted.sort();
    sorted
}

impl Saved {
    fn matches(&self, screens: &[Screen]) -> bool {
        screens.iter().any(|s| {
            (s.bounds.0, s.bounds.1) == self.place.monitor
                && (self.place.name.is_empty() || s.name == self.place.name)
        })
    }

    // Full and maximised windows keep their *normal* rectangle in the file.
    fn fits(&self, actual: &Saved, rect: Rect, wayland: bool) -> bool {
        if self.full != actual.full || (!self.full && self.maximized != actual.maximized) { return false; }
        if (!wayland || self.full) && self.place.monitor != actual.place.monitor { return false; }
        let want = if self.full {
            let Some(screen) = self.screens.iter().find(|s| (s.bounds.0, s.bounds.1) == self.place.monitor) else { return false };
            screen.bounds
        } else if self.maximized {
            return true;
        } else {
            self.place.window
        };
        rect == want || wayland && (rect.2, rect.3) == (want.2, want.3)
    }

    fn keep(&self, set: &mut Settings, address: &str, previous: &[Saved]) {
        let entries = set.arrangements.entry(address.into()).or_insert_with(|| previous.to_vec());
        entries.retain(|s| s.screens != self.screens && !(s.screens.is_empty() && s.matches(&self.screens)));
        entries.push(self.clone());
        entries.drain(..entries.len().saturating_sub(8));
        self.place.keep(set, address, self.full);
    }
}

pub struct Memory {
    entries: Vec<Saved>,
    current: Saved,
    launch: Option<Saved>,
    pending: Option<(Instant, Saved)>,
    settle: Option<Instant>,
    own_until: Option<Instant>,
    under_full_screen: Option<(Rect, bool)>,
    pub(super) defer_resize: bool,
}

impl Memory {
    fn open(set: &Settings, address: &str, old: &Old, screens: &[Screen], requested: Option<usize>) -> Result<(usize, Self)> {
        let mut entries = set.arrangements.get(address).cloned().unwrap_or_default();
        let sorted = arrangement(screens);
        let (i, place, full) = choose(set, address, old, screens, requested)?;
        if entries.is_empty() && (set.places.contains_key(address) || old.window.is_some() || full) {
            // Keep the old choice even if the first launch is on a borrowed display.
            let original = set.places.get(address).cloned().unwrap_or_else(|| Place {
                name: String::new(), monitor: old.monitor, window: old.window.unwrap_or(place.window),
            });
            let mut seed = Saved { place: original, full, ..Default::default() };
            if seed.matches(screens) {
                seed.screens = sorted.clone();
                seed.place = choose(set, address, old, screens, None)?.1;
            }
            entries.push(seed);
        }
        let mut memory = Self {
            entries, current: Saved { screens: sorted, place, full, maximized: false },
            launch: None, pending: None, settle: None, own_until: None, under_full_screen: None, defer_resize: false,
        };
        if requested.is_none() && let Some(target) = memory.target() {
            memory.current = target;
            let i = memory.index(screens)?;
            // Across two monitors it can be too wide to ask a computer for.
            let place = &memory.current.place;
            let fits = screens[i].place(Some(place.window), place.monitor, true);
            if fits != *place {
                memory.current.place = fits;
                memory.launch = Some(memory.current.clone());
            }
            return Ok((i, memory));
        }
        Ok((i, memory))
    }

    fn index(&self, screens: &[Screen]) -> Result<usize> {
        screens.iter().position(|s| (s.bounds.0, s.bounds.1) == self.current.place.monitor).context("monitor gone")
    }

    fn override_launch(&mut self, full: bool) {
        self.current.full = full;
        self.launch = Some(self.current.clone());
    }

    fn target(&self) -> Option<Saved> {
        self.launch.iter().chain(self.entries.iter().rev()).find(|s| s.screens == self.current.screens
            || s.screens.is_empty() && s.matches(&self.current.screens)).map(|s| Saved {
                screens: self.current.screens.clone(), ..s.clone()
            })
    }

    fn changed(&mut self, screens: &[Screen], notified: bool, now: Instant) {
        let sorted = arrangement(screens);
        if notified || sorted != self.current.screens {
            self.current.screens = sorted;
            // The host puts windows back 1–3 seconds after the last display change.
            self.settle = Some(now + Duration::from_secs(4));
            self.pending = None;
            self.defer_resize = self.target().is_some();
        }
    }

    fn placed(&mut self, now: Instant) {
        // SDL sync can return before the compositor sends the final configure.
        self.own_until = Some(now + Duration::from_millis(500));
    }

    fn exit(&mut self, window: &Saved, person: bool) -> Option<Saved> {
        if window.full || !self.current.full { return None; }
        // Until the first matching return, current still describes the window
        // underneath. A simultaneous move or maximise is a new choice.
        let (rect, maximized) = self.under_full_screen.take()
            .unwrap_or((self.current.place.window, self.current.maximized));
        if window.maximized != maximized || (!maximized && window.place.window != rect) { return None; }
        let mut target = if self.settle.is_some() {
            if !person { return None; }
            self.target()?
        } else {
            self.current.clone()
        };
        if window.place.monitor != target.place.monitor || (rect, maximized) == (target.place.window, target.maximized) {
            return None;
        }
        target.full = false;
        Some(target)
    }

    fn moved(&mut self, window: Saved, person: bool, now: Instant) -> bool {
        let exit = self.exit(&window, person);
        let repair = exit.is_some();
        let window = exit.unwrap_or(window);
        if person { self.defer_resize = false; }
        let different = window != self.current;
        self.current = window;
        if !person && (!different || self.settle.is_some() || self.own_until.is_some_and(|t| now < t)) { return repair; }
        // SetDisplayConfig on a PC has taken a second before Windows notified us.
        let delay = if cfg!(windows) { 1500 } else { 200 };
        let due = if person { now } else { now + Duration::from_millis(delay) };
        self.pending = Some((due, self.current.clone()));
        repair
    }

    // Flush only the last actual move. A connect, disconnect or shortcut
    // must never sample the fallback window and turn it into a preference.
    fn save(&mut self, now: Instant, flush: bool) -> Option<Saved> {
        let (due, _) = self.pending.as_ref()?;
        if !flush && now < *due { return None; }
        let (_, saved) = self.pending.take()?;
        if self.launch.as_ref().is_some_and(|s| s.screens == saved.screens) { self.launch = None; }
        Some(saved)
    }

    fn restore(&mut self, now: Instant) -> Option<Saved> {
        if now < self.settle? { return None; }
        self.settle = None;
        self.defer_resize = false;
        let target = self.target()?;
        // A matching full screen stays up. Changing the target, even more than
        // once, doesn't change the window the compositor will expose on exit.
        if self.current.full && target.full {
            self.under_full_screen.get_or_insert((self.current.place.window, self.current.maximized));
        }
        self.current = target.clone();
        Some(target)
    }
}

fn displays(window: &Window) -> Result<(Vec<Display>, Vec<Screen>)> {
    let video = window.subsystem();
    let primary = video.get_primary_display()?;
    let mut displays = video.displays()?;
    displays.sort_by_key(|&d| d != primary);
    let screens = displays.iter().copied().map(Screen::of).collect::<Result<_, _>>()?;
    Ok((displays, screens))
}

// Only a full screen request can name an output on Wayland. The compositor decides.
fn hint_output(window: &mut Window, display: Display) {
    let at = sdl3::sys::video::SDL_WINDOWPOS_CENTERED_DISPLAY(display.to_ll());
    window.set_position(at.into(), at.into());
}

fn apply(window: &mut Window, display: Display, saved: &Saved) -> Result<()> {
    if window.fullscreen_state() != FullscreenType::Off {
        window.set_fullscreen(false)?;
        window.sync();
    }
    if window.is_maximized() {
        window.restore();
        window.sync();
    }
    let (x, y, w, h) = saved.place.window;
    let wayland = window.subsystem().current_video_driver() == "wayland";
    // The list's minimum was set on the display where the process started.
    let (mw, mh) = window.minimum_size();
    window.set_minimum_size(mw.min(w), mh.min(h))?;
    window.set_size(w, h)?;
    if !wayland {
        window.set_position(x.into(), y.into());
    }
    window.sync();
    if saved.maximized {
        window.maximize();
        window.sync();
    }
    if saved.full {
        window.set_fullscreen(true)?;
        if wayland { hint_output(window, display); }
        window.sync();
    }
    Ok(())
}

impl Memory {
    // Wayland first reports SDL's provisional position, then (0, 0).
    // Neither is a move. Preserve the normal window's offset instead.
    fn wayland_window(&self, w: u32, h: u32) -> Rect {
        // Combining the target's offset with the old size would look like a move.
        if let Some((rect, false)) = self.under_full_screen && (w, h) == (rect.2, rect.3) {
            return rect;
        }
        let (x, y, ..) = self.current.place.window;
        (x, y, w, h)
    }

    fn read(&self, window: &Window) -> Option<(Saved, Rect)> {
        if hidden(window) || window.is_minimized() { return None; }
        #[cfg(windows)]
        let (screen, rect, maximized) = {
            let (bounds, rect, maximized) = super::windows::geometry(window)?;
            (self.current.screens.iter().find(|s| s.bounds == bounds)?, rect, maximized)
        };
        #[cfg(not(windows))]
        let (screen, rect, maximized) = {
            let (x, y) = window.position();
            let (w, h) = window.size();
            (window.get_display().and_then(Screen::of).ok()?, (x, y, w, h), window.is_maximized())
        };
        let mut state = self.current.clone();
        state.full = window.fullscreen_state() != FullscreenType::Off;
        if !state.full { state.maximized = maximized; }
        let place = &mut state.place;
        if state.full || state.maximized {
            if place.monitor != (screen.bounds.0, screen.bounds.1) {
                *place = screen.place(Some(place.window), place.monitor, true);
            } else {
                place.name = screen.name.clone();
            }
        } else {
            place.name = screen.name.clone();
            place.monitor = (screen.bounds.0, screen.bounds.1);
            place.window = if window.subsystem().current_video_driver() == "wayland" {
                self.wayland_window(rect.2, rect.3)
            } else { rect };
        }
        Some((state, rect))
    }
}

pub struct Opening {
    display: Display,
    full: bool,
}

impl App {
    pub fn place(&mut self, address: Option<&str>) -> Result<Option<Opening>> {
        if super::deck() { return Ok(None); }
        let address = address.filter(|_| super::beside().is_none());
        let window = self.canvas.window_mut();
        let (displays, screens) = displays(window)?;
        let requested = std::env::args().find_map(|s| s.strip_prefix("--monitor=")?.parse().ok());
        let (i, mut memory) = match address {
            Some(a) => Memory::open(&shell::settings(), a, &self.keys.old, &screens, requested)?,
            None => Memory::open(&Settings::default(), "", &Old::default(), &screens, requested)?,
        };
        let windowed = std::env::args().any(|s| s == "--windowed");
        let fullscreen = std::env::args().any(|s| s == "--fullscreen");
        if requested.is_some() || windowed || fullscreen {
            memory.override_launch(!windowed && (fullscreen || memory.current.full));
        }
        let full = memory.current.full;
        apply(window, displays[i], &memory.current)?;
        let opening = (full || memory.current.maximized).then_some(Opening { display: displays[i], full });
        self.placement = address.map(|_| memory);
        self.placed();
        Ok(opening)
    }

    // Accept the window manager's actual result, including a fallback on show,
    // before consuming the events produced by our own requests.
    pub fn placed(&mut self) {
        if let Some(memory) = &mut self.placement {
            memory.placed(Instant::now());
            if let Some((state, _)) = memory.read(self.canvas.window()) { memory.current = state; }
        }
    }

    pub fn moved(&mut self, person: bool) {
        let Some(memory) = &mut self.placement else { return };
        let window = self.canvas.window_mut();
        let Ok((displays, screens)) = displays(window) else { return };
        let now = Instant::now();
        memory.changed(&screens, false, now);
        #[cfg(target_os = "linux")]
        let person = person || memory.settle.is_some() && window.subsystem().current_video_driver() == "x11"
            && unsafe { sdl3::sys::mouse::SDL_GetGlobalMouseState(std::ptr::null_mut(), std::ptr::null_mut()) }
                & sdl3::sys::mouse::SDL_BUTTON_LMASK != 0;
        if let Some((state, _)) = memory.read(window) && memory.moved(state, person, now) {
            if let Err(e) = memory.index(&screens).and_then(|i| apply(window, displays[i], &memory.current)) {
                super::trace(&format!("leaving full screen: {e}"));
            }
            self.placed();
        }
    }

    pub fn screens_changed(&mut self) {
        let Some(memory) = &mut self.placement else { return };
        if let Ok((_, screens)) = displays(self.canvas.window()) {
            memory.changed(&screens, true, Instant::now());
        }
    }

    pub fn remember(&mut self, flush: bool) {
        #[cfg(windows)]
        {
            if super::windows::DISPLAY_CHANGED.take() { self.screens_changed(); }
            if super::windows::DRAGGED.take() { self.moved(true); }
        }
        let Some(memory) = &mut self.placement else { return };
        let now = Instant::now();
        let due = memory.pending.as_ref().is_some_and(|(t, _)| flush || now >= *t);
        if !due && memory.settle.is_none_or(|t| now < t) { return; }
        let window = self.canvas.window_mut();
        let Ok((displays, screens)) = displays(window) else { return };
        memory.changed(&screens, false, now);
        #[cfg(windows)]
        if !displays.iter().zip(&screens).all(|(d, s)| super::windows::still_here(*d, s.bounds)) {
            memory.changed(&screens, true, now);
            return;
        }
        let address = &self.v1_address;
        if let Some(saved) = memory.save(now, flush) {
            match shell::change(|set| saved.keep(set, address, &memory.entries)) {
                Ok(mut set) => memory.entries = set.arrangements.remove(address).unwrap_or_default(),
                Err(e) => super::trace(&format!("saving window: {e}")),
            }
        }
        if hidden(window) || window.is_minimized() { return; }
        if let Some(target) = memory.restore(now) {
            let wayland = window.subsystem().current_video_driver() == "wayland";
            if let Some((actual, rect)) = memory.read(window) {
                if target.fits(&actual, rect, wayland) { return; }
                if wayland && target.full && actual.full {
                    if let Ok(i) = memory.index(&screens) {
                        hint_output(window, displays[i]);
                        memory.placed(now);
                    }
                    return;
                }
            }
            memory.under_full_screen = None;
            if let Err(e) = memory.index(&screens).and_then(|i| apply(window, displays[i], &target)) {
                super::trace(&format!("restoring window: {e}"));
            }
            self.placed();
        }
    }
}

/// The list keeps its stream hidden until connected. SDL postpones full
/// screen and maximise until show, so dial for the intended client area.
pub fn display(window: &Window, opening: Option<&Opening>) -> Result<[u32; 3]> {
    let opening = opening.filter(|_| hidden(window));
    let (w, h, scale) = if let Some(&Opening { display: d, full }) = opening {
        let mode = d.get_mode()?;
        let pixels = |n| (n as f32 * mode.pixel_density).round() as u32;
        let (w, h) = if full {
            (mode.w, mode.h)
        } else {
            let room = d.get_usable_bounds()?;
            // The resize border lies outside the work area when maximised.
            let (top, _, bottom, _) = window.border_size().unwrap_or_default();
            let title = u32::from(top.saturating_sub(bottom));
            (room.width() as i32, room.height().saturating_sub(title) as i32)
        };
        (pixels(w), pixels(h), mode.pixel_density * d.get_content_scale()?)
    } else {
        let (w, h) = window.size_in_pixels();
        (w, h, window.display_scale())
    };
    if cfg!(windows) {
        let normal = opening.filter(|o| !o.full).map(|_| window.size_in_pixels());
        windows_display((w, h, scale), normal)
    } else {
        Ok([w.clamp(120, 3840), h.clamp(120, 2160), 1])
    }
}

fn windows_display((w, h, scale): (u32, u32, f32), normal: Option<(u32, u32)>) -> Result<[u32; 3]> {
    // A mirror can stay maximised even when its work area is too large to request.
    let (w, h) = std::iter::once((w, h)).chain(normal)
        .find(|&(w, h)| w.min(h) >= 120 && w.max(h) <= 3840 && w * h <= 3840 * 2160)
        .context("Resize to at most 3840 x 2160 pixels")?;
    let scale = if scale >= 1.5 && (w | h) & 1 == 0 { 2 } else { 1 };
    Ok([w, h, scale])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screens() -> [Screen; 2] {
        [
            Screen { name: "right".into(), bounds: (0, 0, 1920, 1080) },
            Screen { name: "left".into(), bounds: (-1600, 0, 1600, 900) },
        ]
    }

    #[test]
    fn each_computer_opens_as_it_was_left() -> Result<()> {
        let screens = screens();
        let old: Old = serde_json::from_str(r#"{"window":[50,60,900,500],"monitor":[0,0],"fullscreen":true,"mac_keys":false}"#)?;
        let set: Settings = serde_json::from_str(r#"{"full_screen":{"b":false}}"#)?;
        let (_, a, full) = choose(&set, "a", &old, &screens, Some(1))?;
        assert_eq!(a.window, (-1250, 200, 900, 500));
        assert!(full);
        let (_, b, full) = choose(&set, "b", &old, &screens, None)?;
        assert_eq!(b.window, (50, 60, 900, 500));
        assert!(!full);
        for order in [[("a", &a, true), ("b", &b, false)], [("b", &b, false), ("a", &a, true)]] {
            let mut set = Settings::default();
            for (address, place, full) in order {
                place.keep(&mut set, address, full);
            }
            set = serde_json::from_slice(&serde_json::to_vec(&set)?)?;
            for (address, place, full) in order {
                let (_, opened, state) = choose(&set, address, &Old::default(), &screens, None)?;
                assert_eq!((&opened, state), (place, full));
            }
        }
        Ok(())
    }

    #[test]
    fn moved_missing_and_identical_monitors() -> Result<()> {
        let mut screens = screens();
        let mut set = Settings::default();
        let place = Place { name: "left".into(), monitor: (-1600, 0), window: (-1500, 30, 1000, 700) };
        place.keep(&mut set, "a", false);
        let open = |screens: &[Screen]| choose(&set, "a", &Old::default(), screens, None).unwrap().1;
        screens.swap(0, 1);
        assert_eq!(choose(&set, "new", &Old::default(), &screens, None)?.0, 0);
        screens.swap(0, 1);
        screens[1].bounds.0 = 1920;
        assert_eq!(open(&screens).window, (2020, 30, 1000, 700));
        assert_eq!(open(&screens[..1]).window, (460, 190, 1000, 700));
        screens[1].bounds.0 = -1600;
        screens[0].name = "left".into();
        assert_eq!(open(&screens), place);
        screens[0].name.clear();
        screens[1].name.clear();
        assert_eq!(open(&screens).window, place.window);
        Ok(())
    }

    #[test]
    fn off_screen_is_centred_and_too_large_is_clamped() -> Result<()> {
        let screens = screens();
        let mut old = Old { window: Some((1700, 10, 1200, 600)), ..Default::default() };
        let set = Settings::default();
        assert_eq!(choose(&set, "a", &old, &screens, None)?.1.window, (360, 240, 1200, 600));
        old.window = Some((5, 5, 4000, 3000));
        assert_eq!(choose(&set, "a", &old, &screens, Some(1))?.1.window, screens[1].bounds);
        assert!(choose(&set, "a", &old, &screens, Some(3)).is_err());
        Ok(())
    }

    #[test]
    fn a_window_across_two_monitors_opens_on_one() {
        let mut set = legacy();
        let mut wide = open(&set, &three()).current;
        wide.full = false;
        wide.place.window = (-1900, 40, 4096, 900);
        wide.keep(&mut set, "studio", &[]);
        let mut memory = open(&set, &three());
        assert_eq!(memory.current.place.window, (-1920, 90, 1920, 900));
        // It stays so when a monitor changes and comes back, and the wide place stays saved.
        let now = Instant::now();
        memory.changed(&three()[..1], true, now);
        memory.changed(&three(), true, now);
        assert_eq!(memory.restore(now + Duration::from_secs(4)).unwrap().place.window, (-1920, 90, 1920, 900));
        assert_eq!(memory.save(now + Duration::from_secs(9), true), None);
        assert_eq!(memory.entries, [wide.clone()]);
        // One that fits stays where it was left.
        wide.place.window = (-1810, 55, 1200, 800);
        wide.keep(&mut set, "studio", &[]);
        assert_eq!(open(&set, &three()).current, wide);
    }

    fn three() -> Vec<Screen> {
        vec![
            Screen { name: "Dell AW3418DW".into(), bounds: (0, 0, 3440, 1440) },
            Screen { name: "ASUS VE278".into(), bounds: (-1920, 0, 1920, 1080) },
            Screen { name: "ASUS VE278".into(), bounds: (3440, 0, 1920, 1080) },
        ]
    }

    fn legacy() -> Settings {
        serde_json::from_str(r#"{"places":{"studio":{"name":"ASUS VE278","monitor":[-1920,0],"window":[-1810,55,1200,800]}},"full_screen":{"studio":true}}"#).unwrap()
    }

    fn open(set: &Settings, screens: &[Screen]) -> Memory {
        Memory::open(set, "studio", &Old::default(), screens, None).unwrap().1
    }

    fn tick(memory: &mut Memory, set: &mut Settings, sec: Instant, flush: bool) {
        if let Some(saved) = memory.save(sec, flush) {
            saved.keep(set, "studio", &memory.entries);
            memory.entries = set.arrangements["studio"].clone();
        }
    }

    #[test]
    fn a_full_screen_move_to_a_narrower_monitor_keeps_the_window_on_it() {
        let screens = three();
        let mut set = Settings::default();
        let place = Place { name: screens[0].name.clone(), monitor: (0, 0), window: (2200, 100, 1000, 700) };
        let place = screens[1].place(Some(place.window), place.monitor, true);
        let saved = Saved { screens: arrangement(&screens), place, full: true, maximized: false };
        saved.keep(&mut set, "studio", &[]);
        let reopened = open(&set, &screens);
        assert_eq!(reopened.index(&screens).unwrap(), 1);
        assert_eq!(reopened.current.place.window, (-1460, 190, 1000, 700));
    }

    #[test]
    fn leaving_a_matching_full_screen_restores_the_returned_arrangements_window() {
        let mut set = legacy();
        let now = Instant::now();
        let mut memory = open(&set, &three());
        let mut home = memory.current.clone();
        home.maximized = true;
        memory.entries = vec![home.clone()];
        let mut other = home.clone();
        other.maximized = false;
        other.place.window = (-1600, 120, 900, 640);
        memory.current = other.clone();
        memory.changed(&three(), true, now);
        let later = now + Duration::from_secs(5);
        let target = memory.restore(later).unwrap();
        assert!(target.fits(&other, three()[1].bounds, false));
        other.full = false;
        assert!(memory.moved(other, true, later));
        tick(&mut memory, &mut set, later, true);
        home.full = false;
        assert_eq!(open(&set, &three()).current, home);
    }

    fn full_screens() -> (Settings, Saved, Saved) {
        let screens = screens();
        let mut set = Settings::default();
        let mut a = open(&set, &screens).current;
        a.full = true;
        a.place.window = (220, 120, 850, 550);
        let mut b = a.clone();
        b.screens = arrangement(&screens[..1]);
        b.place.window = (70, 60, 800, 500);
        a.keep(&mut set, "studio", &[]);
        b.keep(&mut set, "studio", &[]);
        (set, a, b)
    }

    #[test]
    fn another_display_change_keeps_the_window_under_full_screen() {
        for maximized in [false, true] {
            let (mut set, mut a, mut b) = full_screens();
            b.maximized = maximized;
            b.keep(&mut set, "studio", &[]);
            let mut memory = open(&set, &b.screens);
            let start = Instant::now();
            let at = |s| start + Duration::from_secs(s);
            memory.changed(&a.screens, true, start);
            assert_eq!(memory.restore(at(5)), Some(a.clone()));
            memory.changed(&b.screens, true, at(6));
            memory.changed(&a.screens, true, at(7));
            assert_eq!(memory.restore(at(12)), Some(a.clone()));
            b.screens = a.screens.clone();
            b.full = false;
            memory.moved(b, true, at(13));
            tick(&mut memory, &mut set, at(13), true);
            a.full = false;
            assert_eq!(open(&set, &a.screens).current, a);
        }
    }

    #[test]
    fn only_a_person_changes_the_window_for_this_arrangement() {
        fn visit(order: &mut [char], i: usize) {
            if i < order.len() {
                for j in i..order.len() {
                    order.swap(i, j);
                    visit(order, i + 1);
                    order.swap(i, j);
                }
                return;
            }
            for (start, wayland) in [(0, false), (1, false), (0, true), (1, true)] {
                let (mut set, a, b) = full_screens();
                let mut want = [a, b];
                let mut here = start;
                // Keep the compositor's window independent of the viewer's target.
                let mut actual = want[here].clone();
                let mut memory = open(&set, &actual.screens);
                let mut now = Instant::now();
                for &event in order.iter() {
                    match event {
                        'A' | 'B' => {
                            here = usize::from(event == 'B');
                            actual.screens = want[here].screens.clone();
                            memory.changed(&actual.screens, true, now);
                        }
                        'T' => {
                            now += Duration::from_secs(5);
                            if let Some(target) = memory.restore(now) && !(actual.full && target.full) {
                                actual = target;
                            }
                        }
                        // A move can also bring a full-screen window out in one batch.
                        'M' | 'E' if event == 'M' || actual.full => {
                            actual.full = false;
                            want[here].full = false;
                            if event == 'M' {
                                actual.place.window = (95, 80, 900, 600);
                                want[here].place.window = actual.place.window;
                            } else if wayland {
                                let (_, _, w, h) = actual.place.window;
                                actual.place.window = memory.wayland_window(w, h);
                            }
                            if memory.moved(actual.clone(), true, now) { actual = memory.current.clone(); }
                        }
                        _ => {}
                    }
                    tick(&mut memory, &mut set, now, true);
                    for expected in &want {
                        assert_eq!(&open(&set, &expected.screens).current, expected,
                            "start {start}, wayland {wayland}, {order:?} after {event}");
                    }
                }
            }
        }
        visit(&mut ['A', 'B', 'T', 'E', 'M'], 0);
    }

    #[test]
    fn oversized_maximized_prediction_uses_the_normal_opening_size() {
        let normal = Some((1200, 800));
        assert_eq!(windows_display((5120, 1400, 1.), normal).unwrap(), [1200, 800, 1]);
        assert_eq!(windows_display((1920, 1040, 1.), normal).unwrap(), [1920, 1040, 1]);
        assert!(windows_display((5120, 1400, 1.), None).is_err());
        assert!(windows_display((5120, 1400, 1.), Some((4096, 800))).is_err());
    }

    #[test]
    fn leaving_full_screen_keeps_a_new_window_manager_choice() {
        for displaced in [false, true] {
            for maximize in [true, false] {
                let mut set = legacy();
                let now = Instant::now();
                let mut memory = open(&set, &three());
                if displaced { memory.current.place.window = (-1600, 120, 900, 640); }
                memory.changed(&three(), true, now);
                let later = now + Duration::from_secs(5);
                let mut exit = memory.restore(later).unwrap();
                exit.full = false;
                exit.maximized = maximize;
                if !maximize { exit.place.window = (-1750, 75, 1000, 720); }
                assert!(!memory.moved(exit.clone(), false, later));
                tick(&mut memory, &mut set, later, true);
                assert_eq!(open(&set, &three()).current, exit);
            }
        }
    }

    #[test]
    fn only_a_known_return_defers_the_resize_dial() {
        let now = Instant::now();
        let mut memory = open(&legacy(), &three());
        memory.changed(&three()[..1], false, now);
        assert!(!memory.defer_resize);
        memory.changed(&three(), false, now);
        let mut state = memory.current.clone();
        state.full = false;
        memory.moved(state.clone(), false, now);
        assert!(memory.defer_resize);
        memory.moved(state, true, now);
        assert!(!memory.defer_resize);
        memory.changed(&three(), true, now);
        memory.restore(now + Duration::from_secs(4));
        assert!(!memory.defer_resize);
    }

    #[test]
    fn wayland_full_screen_on_the_other_asus_needs_an_output_hint() {
        let home = open(&legacy(), &three()).current;
        let mut other = home.clone();
        other.place.monitor = (3440, 0);
        assert!(!home.fits(&other, (0, 0, 1920, 1080), true));
        assert!(home.fits(&home, (0, 0, 1920, 1080), true));
    }

    #[test]
    fn launch_choices_last_for_this_session_only() {
        let mut set = legacy();
        let screens = three();
        let now = Instant::now();
        for monitor in [None, Some(3)] {
            let (_, mut memory) = Memory::open(&set, "studio", &Old::default(), &screens, monitor).unwrap();
            memory.override_launch(false); // --windowed
            let launch = memory.current.clone();
            memory.changed(&screens, true, now);
            assert_eq!(memory.restore(now + Duration::from_secs(4)), Some(launch.clone()));
            memory.changed(&screens[..1], false, now);
            memory.changed(&screens, false, now);
            assert_eq!(memory.restore(now + Duration::from_secs(4)), Some(launch));
            tick(&mut memory, &mut set, now, true);
            assert!(set.arrangements.is_empty());
            assert!(open(&set, &screens).current.full);
            let mut moved = memory.current.clone();
            moved.place.window.1 += 20;
            memory.moved(moved.clone(), true, now);
            tick(&mut memory, &mut set, now, true);
            assert_eq!(memory.target(), Some(moved));
            set = legacy();
        }
    }

    #[test]
    fn closes_while_displaced() {
        let mut set = legacy();
        let mut memory = open(&set, &three());
        let start = Instant::now(); // 09:23:00
        for (sec, w, h) in [(11, 1536, 2048), (13, 2560, 1600), (24, 2560, 1600)] {
            let screens = [Screen { name: "Virtual".into(), bounds: (0, 0, w, h) }];
            let now = start + Duration::from_secs(sec);
            memory.changed(&screens, false, now);
            memory.moved(open(&set, &screens).current, false, now);
            assert!(memory.restore(now).is_none());
            tick(&mut memory, &mut set, now + Duration::from_millis(250), sec == 24);
        }
        let reopened = open(&set, &three()); // 09:23:37
        assert_eq!((reopened.index(&three()).unwrap(), reopened.current.full), (1, true));
        assert_eq!(set.places, legacy().places);
        assert_eq!(set.full_screen, legacy().full_screen);
    }

    #[test]
    fn host_put_back_and_our_own_events_are_not_choices() {
        let mut set = legacy();
        let mut memory = open(&set, &three());
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let same = memory.current.clone();
        memory.changed(&three()[..1], false, at(11));
        let mut fallback = open(&set, &three()[..1]).current;
        fallback.full = false;
        memory.moved(fallback.clone(), false, at(12));
        assert!(memory.restore(at(16)).is_none());
        tick(&mut memory, &mut set, at(24), true);
        memory.changed(&three(), false, at(37));
        fallback.screens = arrangement(&three());
        memory.moved(fallback, false, at(40));
        assert!(memory.restore(at(40)).is_none());
        assert_eq!(memory.restore(at(41)), Some(same.clone()));
        memory.moved(same, false, at(42));
        tick(&mut memory, &mut set, at(43), true);
        assert!(set.arrangements.is_empty());
    }

    #[test]
    fn move_on_fallback_preserves_the_missing_monitor_even_on_first_launch() {
        let mut set = legacy();
        let other = &three()[..1];
        let original = open(&set, &three()).current;
        let mut memory = open(&set, other);
        let now = Instant::now();
        tick(&mut memory, &mut set, now, true);
        assert_eq!(set.places, legacy().places);
        let mut moved = memory.current.clone();
        moved.place.window = (100, 50, 850, 700);
        moved.full = false;
        moved.maximized = true;
        memory.moved(moved.clone(), true, now);
        tick(&mut memory, &mut set, now, true);
        let set = serde_json::from_slice(&serde_json::to_vec(&set).unwrap()).unwrap();
        assert_eq!(open(&set, other).current, moved);
        let mut reversed = three();
        reversed.reverse();
        assert_eq!(open(&set, &reversed).current, original);
        memory.changed(&reversed, false, now);
        assert_eq!(memory.restore(now + Duration::from_secs(4)), Some(original));
    }

    #[test]
    fn close_flushes_the_move_but_never_samples_the_window_again() {
        let mut set = Settings::default();
        let mut memory = open(&set, &three());
        let now = Instant::now();
        let mut moved = memory.current.clone();
        moved.place.window = (40, 80, 900, 650);
        memory.moved(moved.clone(), false, now);
        tick(&mut memory, &mut set, now, false);
        assert!(set.places.is_empty());
        memory.placed(now);
        memory.moved(Saved { full: true, ..moved.clone() }, false, now);
        tick(&mut memory, &mut set, now, true);
        assert_eq!(open(&set, &three()).current, moved);
    }

    #[test]
    fn full_screen_can_move_between_identical_monitors() {
        let mut set = legacy();
        let mut memory = open(&set, &three());
        let now = Instant::now();
        let mut right = memory.current.clone();
        right.place.monitor = (3440, 0);
        right.place.window.0 = 3550;
        memory.moved(right.clone(), false, now);
        tick(&mut memory, &mut set, now + Duration::from_secs(2), false);
        assert_eq!(open(&set, &three()).current, right);
        assert_eq!(set.places["studio"].monitor, (3440, 0));
    }

    #[test]
    fn manager_can_enter_and_leave_full_screen() {
        let mut set = Settings::default();
        let mut memory = open(&set, &three());
        for full in [true, false] {
            let now = Instant::now();
            let mut next = memory.current.clone();
            next.full = full;
            memory.moved(next.clone(), false, now);
            tick(&mut memory, &mut set, now, true);
            assert_eq!(set.full_screen["studio"], full);
            assert_eq!(open(&set, &three()).current, next);
        }
    }

    #[test]
    fn late_configures_after_show_apply_or_toggle_are_not_choices() {
        let mut memory = open(&legacy(), &three());
        let now = Instant::now();
        let full = memory.current.clone();
        let mut normal = full.clone();
        normal.full = false;
        memory.placed(now);
        memory.moved(normal.clone(), false, now + Duration::from_millis(100));
        memory.moved(full.clone(), false, now + Duration::from_millis(300));
        assert!(memory.save(now + Duration::from_secs(2), true).is_none());
        let later = now + Duration::from_secs(3);
        memory.moved(normal.clone(), true, later);
        memory.placed(later);
        memory.moved(full, false, later + Duration::from_millis(150));
        assert_eq!(memory.save(later + Duration::from_millis(180), true), Some(normal));
    }

    #[test]
    fn do_not_refit_a_window_already_put_back_by_the_host() {
        let mut target = open(&legacy(), &three()).current;
        assert!(target.fits(&target, three()[1].bounds, false));
        // Even if SDL's flag was never cleared, the client area must cover that display.
        assert!(!target.fits(&target, (-1920, 0, 790, 545), false));
        assert!(!target.fits(&target, three()[2].bounds, false));
        target.full = false;
        assert!(target.fits(&target, target.place.window, false));
        assert!(!target.fits(&target, (0, 0, 1200, 800), false));
        assert!(target.fits(&target, (0, 0, 1200, 800), true));
        target.maximized = true;
        assert!(target.fits(&target, (-1920, 31, 1920, 1009), false));
        let mut wrong = target.clone();
        wrong.place.monitor = (3440, 0);
        assert!(!target.fits(&wrong, (3440, 31, 1920, 1009), false));
    }

    #[test]
    fn displacement_before_display_message_cannot_flush_on_close() {
        let now = Instant::now();
        for ms in [50, 1050] {
            let mut memory = open(&legacy(), &three());
            let mut displaced = memory.current.clone();
            displaced.place.monitor = (0, 0);
            memory.moved(displaced, false, now);
            let close = now + Duration::from_millis(ms);
            // Windows no longer has SDL's monitor handles, even before SDL updates.
            memory.changed(&three(), true, close);
            assert!(memory.save(close, true).is_none());
        }
    }

    #[test]
    fn drag_during_settling_wins_and_history_is_bounded() {
        let mut set = legacy();
        let mut memory = open(&set, &three());
        let now = Instant::now();
        let mut screens = three();
        for i in 1..=10 {
            screens[0].bounds.2 += 1;
            memory.changed(&screens, false, now);
            let mut state = open(&set, &screens).current;
            state.place.window.1 = i;
            state.full = false;
            memory.moved(state.clone(), true, now);
            tick(&mut memory, &mut set, now, true);
            assert_eq!(memory.restore(now + Duration::from_secs(5)), Some(state));
        }
        assert_eq!(set.arrangements["studio"].len(), 8);
        assert_eq!(set.arrangements["studio"][0].place.window.1, 3);
    }
}
