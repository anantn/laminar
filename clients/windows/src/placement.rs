//! Where this computer's stream opens. The list and extra monitors never save it.
use super::{App, shell::{self, Settings}};
use anyhow::{Context, Result};
use sdl3::video::{Display, FullscreenType, Window, WindowFlags};
use std::time::{Duration, Instant};

type Rect = (i32, i32, u32, u32);

/// The shared fields of Windows' window.json. Kept for older viewers.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
pub struct Old {
    window: Option<Rect>,
    monitor: (i32, i32),
    fullscreen: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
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

struct Screen {
    name: String,
    bounds: Rect,
}

impl Screen {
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
    let (left, top, width, height) = screen.bounds;
    let first = super::first_size();
    let (x, y, w, h) = rect.unwrap_or((0, 0, first.0, first.1));
    let (w, h) = (w.max(720).min(width), h.max(480).min(height));
    let (dx, dy) = (x.saturating_sub(monitor.0), y.saturating_sub(monitor.1));
    let same = at(screen) || !name.is_empty() && screen.name == name;
    let fits = (0..=(width - w) as i32).contains(&dx) && (0..=(height - h) as i32).contains(&dy);
    let (dx, dy) = if requested.is_none() && rect.is_some() && same && fits {
        (dx, dy)
    } else {
        (((width - w) / 2) as i32, ((height - h) / 2) as i32)
    };
    let place = Place { name: screen.name.clone(), monitor: (left, top), window: (left + dx, top + dy, w, h) };
    let full = set.full_screen.get(address).copied().unwrap_or(saved.is_none() && old.fullscreen);
    Ok((i, place, full))
}

fn hidden(window: &Window) -> bool {
    WindowFlags::from(window.window_flags()).contains(WindowFlags::HIDDEN)
}

pub struct Memory {
    place: Place,
    due: Option<Instant>,
}

impl App {
    pub fn place(&mut self, address: Option<&str>) -> Result<Option<Display>> {
        if super::deck() { return Ok(None); }
        let address = address.filter(|_| super::beside().is_none());
        let window = self.canvas.window_mut();
        let video = window.subsystem();
        let primary = video.get_primary_display()?;
        let mut displays = video.displays()?;
        displays.sort_by_key(|&d| d != primary);
        let screens = displays.iter().copied().map(Screen::of).collect::<Result<Vec<_>, _>>()?;
        let requested = std::env::args().find_map(|s| s.strip_prefix("--monitor=")?.parse().ok());
        let (i, place, full) = match address {
            Some(a) => choose(&shell::settings(), a, &self.keys.old, &screens, requested)?,
            None => choose(&Settings::default(), "", &Old::default(), &screens, requested)?,
        };
        let full = (full || std::env::args().any(|s| s == "--fullscreen"))
            && !std::env::args().any(|s| s == "--windowed");
        if window.fullscreen_state() != FullscreenType::Off {
            window.set_fullscreen(false)?;
            window.sync();
        }
        if window.is_maximized() {
            window.restore();
            window.sync();
        }
        let (x, y, w, h) = place.window;
        let wayland = window.subsystem().current_video_driver() == "wayland";
        // The list's minimum was set on the display where the process started.
        let (mw, mh) = window.minimum_size();
        window.set_minimum_size(mw.min(w), mh.min(h))?;
        window.set_size(w, h)?;
        if !wayland {
            window.set_position(x.into(), y.into());
        }
        window.sync();
        if full {
            window.set_fullscreen(true)?;
            if wayland {
                // Only a full screen request can name an output. The compositor decides.
                let at = sdl3::sys::video::SDL_WINDOWPOS_CENTERED_DISPLAY(displays[i].to_ll());
                window.set_position(at.into(), at.into());
            }
            window.sync();
        }
        self.placement = address.map(|_| Memory { place, due: None });
        Ok(full.then_some(displays[i]))
    }

    pub fn moved(&mut self) {
        if let Some(memory) = &mut self.placement {
            memory.due = Some(Instant::now() + Duration::from_millis(200));
        }
    }

    pub fn remember(&mut self, now: bool) {
        let Some(memory) = &mut self.placement else { return };
        if !now && memory.due.is_none_or(|t| Instant::now() < t) { return; }
        memory.due = None;
        let window = self.canvas.window();
        if hidden(window) || window.is_minimized() { return; }
        let Ok(screen) = window.get_display().and_then(Screen::of) else { return };
        let full = window.fullscreen_state() != FullscreenType::Off;
        let place = &mut memory.place;
        place.name = screen.name;
        place.monitor = (screen.bounds.0, screen.bounds.1);
        if !full && !window.is_maximized() {
            let (x, y) = window.position();
            let (w, h) = window.size();
            place.window = (x, y, w, h);
        }
        if let Err(e) = shell::change(|set| place.keep(set, &self.v1_address, full)) {
            super::trace(&format!("saving window: {e}"));
        }
    }
}

/// The list keeps its stream hidden until connected. SDL only enters full
/// screen on show, so use the chosen desktop mode while it is still hidden.
pub fn display(window: &Window, full: Option<Display>) -> Result<[u32; 3]> {
    let (w, h, scale) = if let Some(d) = full.filter(|_| hidden(window)) {
        let mode = d.get_mode()?;
        let pixels = |n| (n as f32 * mode.pixel_density).round() as u32;
        (pixels(mode.w), pixels(mode.h), mode.pixel_density * d.get_content_scale()?)
    } else {
        let (w, h) = window.size_in_pixels();
        (w, h, window.display_scale())
    };
    if cfg!(windows) {
        anyhow::ensure!(
            w.min(h) >= 120 && w.max(h) <= 3840 && w * h <= 3840 * 2160,
            "Resize to at most 3840 x 2160 pixels"
        );
        let scale = if scale >= 1.5 && (w | h) & 1 == 0 { 2 } else { 1 };
        Ok([w, h, scale])
    } else {
        Ok([w.clamp(120, 3840), h.clamp(120, 2160), 1])
    }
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
}
