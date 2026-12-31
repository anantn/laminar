use super::{App, Key, cursor::{self, Place, Shape}, input::Input};
use anyhow::{Result, ensure};
use laminar_live::{Sample, viewer::Viewer, viewport::*};
use sdl3::{
    audio::{AudioFormat, AudioSpec, AudioStream},
    event::Event,
    keyboard::Mod as M,
    pixels::{Color, PixelFormat},
    render::{BlendMode, FRect},
    video::FullscreenType,
};
use std::time::{Duration, Instant};

// Tab goes as a physical key or, on older computers, a character.
fn explain_switch(a: laminar_live::Action, relative: bool, cursor: Shape) -> bool {
    !relative && cursor != Shape::Held && a.modifiers & 7 == 2 && matches!((a.kind, a.key), (11, 43) | (4, 9))
}

#[test]
fn the_switch_hint_stays_out_of_games() {
    for (kind, key) in [(11, 43), (4, 9)] {
        let tab = laminar_live::Action { kind, key, modifiers: 2, ..Default::default() };
        assert!(explain_switch(tab, false, Shape::Visible));
        assert!(!explain_switch(tab, true, Shape::Visible));
        assert!(!explain_switch(tab, false, Shape::Held));
    }
}

// A fresh push steps in a list. The push that chose More belongs to the ring.
fn menu_step(new: u32, (x, y): (f32, f32), was: &mut (i32, i32), ring: bool) -> (i32, i32) {
    use super::input::{PAD_DOWN, PAD_LEFT, PAD_RIGHT, PAD_UP};
    let sign = |v: f32| i32::from(v > 0.5) - i32::from(v < -0.5);
    let lean = if x.abs() > y.abs() { (sign(x), 0) } else { (0, sign(-y)) };
    let push = if ring || lean == *was { (0, 0) } else { lean };
    *was = lean;
    let button = |b: u32| i32::from(new & b != 0);
    ((button(PAD_RIGHT) - button(PAD_LEFT) + push.0).signum(), (button(PAD_DOWN) - button(PAD_UP) + push.1).signum())
}

#[test]
fn one_step_per_push() {
    let mut was = (0, 0);
    let mut push = |y, ring| menu_step(0, (0., y), &mut was, ring);
    assert_eq!(push(-1., true), (0, 0));
    assert_eq!(push(-1., false), (0, 0));
    assert_eq!(push(0., false), (0, 0));
    assert_eq!(push(-1., false), (0, 1));
    assert_eq!(push(-1., false), (0, 0));
    assert_eq!(push(1., false), (0, -1));
}

/// The bytes of sound to keep waiting: 20 ms, or twice what the device takes at a time,
/// as it can come twice between two passes. With less it plays a hole each time. On 23 Dec
/// 2026 the Deck took 21.3 ms at a time from our 20. Headphones can change it at any moment.
/// `ahead` is what the core asks for in ms: more while pictures hold the loop up.
fn ready(a: &AudioStream, ahead: u32) -> i32 {
    let (mut spec, mut takes) = (AudioSpec::default().into(), 0);
    // Not through AudioDevice, which closes the device when it's dropped.
    let known = a.device_id().is_some_and(|id| unsafe { sdl3::sys::audio::SDL_GetAudioDeviceFormat(id.id(), &mut spec, &mut takes) });
    let frames = if known { 2 * takes * 48000 / spec.freq.max(1) } else { 0 };
    frames.clamp(48 * ahead as i32, 9600) * 8
}

impl App {
    pub fn stream(
        &mut self,
        viewer: &mut Viewer,
        streamed: &mut bool,
        last: &str,
        locked: &mut super::locked::Locked,
        computer: &super::Computer,
        // The GPU movie plane; None (Linux `--cpu-video`) uses the BGRA texture path.
        #[cfg(not(target_vendor = "apple"))] gpu: Option<&super::gpu::Decoder>,
        #[cfg(windows)] requested: [u32; 3],
        mut save_login: impl FnMut(Vec<u8>),
    ) -> Result<bool> {
        let (w, h) = viewer.size();
        let mut base = super::base::Base::new(&self.canvas, (w * h * 4) as usize);
        // These zeros take no memory until something is written.
        let mut movie = vec![0; (w * h * 4) as usize];
        let creator = self.canvas.texture_creator();
        let texture = |w, h| creator.create_texture_streaming(PixelFormat::BGRA32, w, h);
        let sprite = |(w, h), mut pixels: Vec<u8>| -> Result<_> {
            cursor::straight(&mut pixels);
            let mut t = texture(w, h)?;
            t.set_blend_mode(BlendMode::Blend);
            t.update(None, &pixels, 4 * w as usize)?;
            Ok(((w, h), t))
        };
        let mut canvas = texture(w, h)?;
        #[cfg(not(target_vendor = "apple"))]
        let cpu_video = gpu.is_none();
        #[cfg(target_vendor = "apple")]
        let cpu_video = true;
        canvas.set_blend_mode(BlendMode::None);
        #[cfg(not(windows))]
        let mut video: Option<sdl3::render::Texture> = None;
        canvas.set_scale_mode(sdl3::render::ScaleMode::Nearest);
        let mut was_exact = true;
        // Scaled exact-over-video frames are composed here texel for texel,
        // then filtered once (see the draw below).
        #[cfg(not(target_vendor = "apple"))]
        let mut composite: Option<sdl3::render::Texture> = None;
        let deck = super::deck();
        let mut system = (!deck).then(|| cursor::System::new(self.sdl.mouse()));
        let mut shape = None;
        let mut cursor = None;
        let mut last_drawn = None;
        let mut host_cursor = Shape::Visible;
        #[cfg(any(windows, target_os = "linux"))]
        let mut auto_captured = false;
        // Input actions sent: absolute moves, relative moves, buttons, other.
        let mut sent = [0u64; 4];
        let mut pointer = (-1., -1.);
        let mut input = Input::new();
        let mut s = Sample::default();
        // UI v1: only the puck covers the picture.
        let mut hud = super::hud::Hud::new();
        let settings = super::shell::settings();
        let address = super::shell::CURRENT.lock().unwrap().clone();
        let menu_of = super::shell::bar_of(&settings, &address);
        let asking = last == laminar_live::ASKING;
        // A page from the session before stays in sight until this one has a picture.
        let mut waiting = asking || locked.answering();
        hud.sound = !settings.quiet.contains(&address);
        // A fixed picture size doesn't follow the window.
        #[cfg(windows)]
        let fixed = super::shell::size(&settings, &address) > 0;
        let mut explain_alt_tab = !deck && !settings.alt_tab_explained;
        if std::mem::replace(&mut self.v1_toasted, true) || settings.menu_opened {
            hud.toast_until = 0.;
        }
        #[cfg(target_os = "linux")]
        if self.trackpad.is_some() && hud.toast_until > 0. {
            hud.toast = tr!("L5 or R5: menu. Steam + X: keyboard. With trackpads, the left one scrolls and L2 right-clicks.").into();
            hud.toast_until = 7.;
        }
        // Something to say about this session (the host's display fallback).
        if let Some(notice) = self.v1_notice.take() {
            hud.toast = notice;
            hud.toast_until = 6.;
        }
        let mut painter =
            super::ui::Painter::new(&creator, super::ui_scale(self.canvas.window()));
        let mut looked = 0.;

        let (mut animated, mut lively) = (0., false);
        #[cfg(windows)]
        let mut next_tears = 0.;
        // With three buffers a present never waits for the last to flip.
        #[cfg(windows)]
        let buffers = super::gpu::buffers(&self.canvas);
        // Unless chosen, how pictures are shown follows the screen the
        // session opens on.
        #[cfg(windows)]
        if super::gpu::Show::from_args().is_none() {
            let hz = self.canvas.window().get_display().and_then(|d| d.get_mode()).map_or(0., |m| m.refresh_rate);
            let m = super::gpu::Show::default_for(hz);
            super::gpu::set_show(&self.canvas, m);
            super::trace(&format!("present: {} on a {hz:.0} Hz screen, {buffers} buffers", m.name()));
        }
        // A decoded picture not yet presented (paced or deferred), so its
        // present still counts as showing it.
        let mut held = false;
        // It is drawn on the next pass, which receives nothing before that.
        let mut decoding = false;
        // Something was received, and the next pass shows it.
        let mut received = false;
        // When pictures last came: while they flow, they carry the bar's animation.
        let mut last_picture = f64::NEG_INFINITY;
        #[cfg(windows)]
        let mut deferred_at: Option<f64> = None;
        #[cfg(any(windows, target_os = "linux"))]
        let mut turns = super::turns::Turns::new(
            self.canvas.window().get_display().and_then(|d| d.get_mode()).map_or(0., |m| m.refresh_rate),
        );
        #[cfg(windows)]
        super::gpu::turns(&self.canvas, false); // as the session before may have left it
        #[cfg(windows)]
        let mut next_track = 0.;
        if last != laminar_live::ASKING { self.frozen = None; }
        #[cfg(windows)]
        let mut resize = None;
        #[cfg(windows)]
        // The frame log (log_frames) holds these rows now, compressed. The
        // old per-frame CSV only on request: LAMINAR_FLIGHT=1.
        let mut flight = if laminar_live::logs() && std::env::var_os("LAMINAR_FLIGHT").is_some_and(|v| v == "1") {
            Some(super::windows::Flight::new(viewer.report_id(), w, h)?)
        } else {
            None
        };
        // Pictures given to the display and not yet seen: present count, generation.
        #[cfg(not(target_vendor = "apple"))]
        let mut unseen: std::collections::VecDeque<(u32, u32, f64)> = Default::default();
        #[cfg(windows)]
        viewer.log_frames(&super::windows::directory()?);
        #[cfg(target_os = "linux")]
        viewer.log_frames(&sdl3::filesystem::get_pref_path("Laminar", "Desktop")?); // English
        // Elsewhere, `--flight=PATH` writes one timing row per new picture (for measurements).
        #[cfg(not(windows))]
        let mut flight = std::env::args()
            .find_map(|a| a.strip_prefix("--flight=").map(std::fs::File::create))
            .transpose()?
            .map(std::io::LineWriter::new);
        let saved = self.keys.mac_keys;
        input.swap = super::input::mac_keys(viewer.mac_host(), saved);
        input.physical = viewer.physical_keys();
        if cfg!(windows) || super::session().is_some() {
            input.focused = self.canvas.window().has_input_focus();
        }
        #[cfg(windows)]
        self.canvas.window().set_title(&self.v1_host)?;
        let spec =
            AudioSpec { freq: Some(48000), channels: Some(2), format: Some(AudioFormat::F32LE) };
        // On Linux SDL takes 21 ms at a time unless told otherwise.
        #[cfg(not(windows))]
        sdl3::hint::set("SDL_AUDIO_DEVICE_SAMPLE_FRAMES", "512");
        let audio = self
            .sdl
            .audio()
            .and_then(|a| a.default_playback_device().open_device_stream(Some(&spec)))
            .and_then(|a| {
                a.resume()?;
                Ok(a)
            })
            .map_err(|e| eprintln!("Audio disabled: {e}"))
            .ok();
        // Milliseconds of sound ready after the last pass.
        let mut kept = 0;
        let mut used = Self::listening(viewer, input.focused);
        self.parent.changed = false;
        self.voice &= viewer.microphone();
        if used.is_some() {
            self.voice = super::shell::settings().microphone.contains(&self.v1_address);
        }
        let mut explained = false;
        // Without a microphone the session goes on all the same.
        let silent = self.listen(self.voice && used != Some(false)).err();
        self.voice &= silent.is_none();
        if let Some(m) = &self.mic {
            m.clear()?; // nothing said while reconnecting
        }
        self.show_mic(&mut hud, viewer.microphone(), used);
        let clip = laminar_live::viewer::clipboard();
        hud.dictating = viewer.dictation().then_some(false);
        // Only what changed is copied and uploaded. A flight log needs a hash of
        // the whole picture, which would cost as much again.
        let tiles = cfg!(any(windows, target_os = "linux")) && flight.is_none();
        if tiles {
            viewer.keep_base();
            if base.lent() {
                viewer.compare_base();
            }
        }
        #[cfg(target_os = "linux")]
        {
            self.news.on = base.lent();
        }
        let mut last_local = None;
        let start = Instant::now();
        let mut frames = 0;
        let mut presented = 0;
        let mut next_poll = 0.;
        // Once a second, log datagrams a full send queue dropped.
        let (mut drops_at, mut drops) = (1.0f64, 0u64);
        let mut toast = silent.map(|e| (0., tr!("Microphone unavailable: {why}", why = e)));
        // While a session runs, Alt-F4 is the computer's (to close its app),
        // as Cmd-Q and Cmd-W are on a Mac; End in the bar leaves.
        #[cfg(windows)]
        let _alt_f4 = {
            struct Restore;
            impl Drop for Restore {
                fn drop(&mut self) {
                    sdl3::hint::set("SDL_WINDOWS_CLOSE_ON_ALT_F4", "1");
                }
            }
            sdl3::hint::set("SDL_WINDOWS_CLOSE_ON_ALT_F4", "0");
            Restore
        };
        let mut stick_was = (0, 0);
        // What the menu asked for, from a controller or a click; a click's is
        // handled like its letter.
        let mut asked: Option<super::hud::Action> = None;
        let mut clicked: Option<Key> = None;
        // The locked mouse is free while the menu is open, and a pointer shows
        // where the computer has none.
        let (mut freed, mut bare) = (false, false);
        // Two quick Ctrl taps with nothing in between. Each tap still
        // reaches the host as a normal Ctrl press.
        let (mut ctrl_down, mut ctrl_last) = (-1.0f64, -1.0f64);
        let mut switch = super::input::Switch::new();
        // A key the menu took: its text and key-up stay here.
        let mut eaten: Option<Key> = None;
        let mut draw_prompt = 0.;
        'session: while !self.quit {
            let now = start.elapsed().as_secs_f64();
            if waiting && now >= draw_prompt {
                draw_prompt = now + 0.016;
                if self.v1_prompt(locked, &mut painter, asking)? == Some(super::LostPress::Back) || self.quit { return Ok(false) }
            }
            let (x, y) = self.canvas.window().size();
            #[cfg(windows)]
            if self.placement.as_ref().is_some_and(|m| m.defer_resize) {
                resize = None;
            } else if !waiting && !fixed && !self.canvas.window().is_minimized() && !viewer.mirrored() {
                let current = super::placement::display(self.canvas.window(), None)?;
                if current == requested {
                    resize = None;
                } else if let Some((last, at)) = resize
                    && last == current
                {
                    if now - at >= 0.35 {
                        for event in input.release() {
                            viewer.input(event)?;
                        }
                        return Ok(true);
                    }
                } else {
                    resize = Some((current, now));
                }
            }
            input.size = XY { x: x.max(1) as _, y: y.max(1) as _ };
            // The largest fit: at whole pixels when the window takes the
            // picture a whole number of times, otherwise scaled smoothly,
            // margins only where the shapes differ. Every viewer does this.
            let (ox, oy) = self.canvas.output_size()?;
            let out = XY { x: ox.max(1) as _, y: oy.max(1) as _ };
            let fit = (out.x / w as f32).min(out.y / h as f32);
            let largest = fit > 1. && fit.fract() != 0.;
            if largest {
                input.dirty |= live_resize(&mut input.view, out.x * h as f32 / (out.y * w as f32));
            }
            let exact = !largest
                && live_fit_exact(
                    &mut input.view,
                    out,
                    XY { x: w as _, y: h as _ },
                    &mut input.dirty,
                );
            if exact != was_exact {
                was_exact = exact;
                canvas.set_scale_mode(if exact {
                    sdl3::render::ScaleMode::Nearest
                } else {
                    sdl3::render::ScaleMode::Linear
                });
                input.dirty = true;
            }
            hud.at(now);
            let room = (out.x / painter.k, out.y / painter.k);
            // Controllers: View + Menu, and L5 or R5 on the Deck, open the menu
            // (the pad's two Ctrl taps). While it is open the host sees the
            // controller at rest.
            if !waiting && (super::deck() || self.parent.front && input.focused) {
                use super::input::{PAD_A, PAD_B, PAD_MENU, PAD_VIEW};
                let (new, held) = self.pads.pressed();
                const BOTH: u32 = PAD_VIEW | PAD_MENU;
                #[cfg(target_os = "linux")]
                let back = self.trackpad.as_mut().and_then(|t| t.back());
                #[cfg(not(target_os = "linux"))]
                let back: Option<bool> = None;
                if (new & BOTH != 0 && held & BOTH == BOTH || back == Some(true)) && !locked.open {
                    hud.call(None, room, true, now);
                    input.dirty = true;
                    // What is held now is let go in the menu, unheard there.
                    for event in input.release() {
                        viewer.input(event)?;
                    }
                } else if hud.open() && hud.pad {
                    let (sx, sy) = self.pads.stick();
                    if hud.round() {
                        input.dirty |= hud.stick(sx, -sy, now);
                    }
                    let step = menu_step(new, (sx, sy), &mut stick_was, hud.round());
                    let action = if back == Some(false) {
                        hud.let_go(now)
                    } else {
                        hud.pad_press(now, step, new & PAD_A != 0, new & PAD_B != 0)
                    };
                    if !matches!(action, super::hud::Action::None) {
                        input.dirty = true;
                        asked = Some(action);
                    }
                    if hud.idle(now) {
                        hud.close();
                        input.dirty = true;
                    }
                }
                if !hud.open() {
                    hud.pad = false;
                }
                // The press that closes the menu never reaches the game.
                self.pads.2 = deck && locked.open || hud.open() && hud.pad || self.pads.2 && held != 0;
            }
            for event in hud.rested(now) {
                for a in input.actions(Some(event), now) {
                    viewer.input(a)?;
                }
            }
            if freed != (hud.open() && input.relative) {
                freed = !freed;
                self.sdl.mouse().set_relative_mouse_mode(self.canvas.window(), input.relative && !freed);
                if freed && !hud.pad {
                    self.sdl.mouse().warp_mouse_in_window(self.canvas.window(), x as f32 / 2., y as f32 / 2.);
                }
            }
            if deck && bare != (hud.open() && !hud.pad && (input.relative || host_cursor != Shape::Visible)) {
                bare = !bare;
                self.sdl.mouse().show_cursor(bare || locked.open);
            }
            hud.full = self.canvas.window().fullscreen_state() != FullscreenType::Off;
            #[cfg(target_os = "linux")]
            self.news.find(self.canvas.window(), &self.pads);
            let mut fell = false;
            while !waiting {
                // What the controller chose comes first.
                let mut event = if asked.is_some() { None } else { self.event() };
                #[cfg(windows)]
                let held = (!deck && switch.needs_keys(&event)).then(super::windows::switch_keys);
                #[cfg(not(windows))]
                let held = None;
                if !deck && switch.keeps(&mut event, start.elapsed().as_secs_f64(), held) {
                    continue;
                }
                if matches!(event, Some(Event::DropComplete { .. })) && !self.dropped.0.is_empty() {
                    fell = true;
                    // A captured mouse isn't where the files fell.
                    if !input.relative {
                        self.click_where_dropped();
                    }
                }
                if event.as_ref().is_some_and(|e| locked.keeps(e)) {
                    continue;
                }
                if let Some(e) = event.as_ref().filter(|e| locked.open || !input.relative || super::locked::Locked::background(e))
                    && {
                        let was = locked.open;
                        let taken = locked.event(e, painter.k / self.canvas.window().pixel_density().max(0.1));
                        if taken { locked.attach(viewer.live())?; }
                        if locked.open && !was {
                            for event in input.release() {
                                viewer.input(event)?;
                            }
                            hud.close();
                        }
                        if deck && locked.open != was {
                            self.sdl.mouse().show_cursor(locked.open);
                        }
                        taken
                    }
                {
                    input.dirty = true;
                    continue;
                }
                let mut tapped = false;
                match &event {
                    // The Deck's bumper, held for a click or the wheel.
                    Some(Event::KeyDown { which: super::input::PAD_KEYS, .. } | Event::KeyUp { which: super::input::PAD_KEYS, .. }) => {}
                    Some(Event::Window { win_event: sdl3::event::WindowEvent::FocusLost, .. }) => {
                        (ctrl_down, ctrl_last, eaten) = (-1., -1., None);
                        input.dirty = true;
                    }
                    Some(Event::KeyDown { keycode: Some(Key::LCtrl | Key::RCtrl), repeat: false, keymod, .. }) => {
                        ctrl_down = if hud.open() && super::input::desktop_modifier(*keymod) { -1. } else { now };
                    }
                    Some(Event::KeyDown { keycode: Some(Key::LCtrl | Key::RCtrl), .. }) => {}
                    Some(Event::KeyUp { keycode: Some(Key::LCtrl | Key::RCtrl), .. }) => {
                        if ctrl_down >= 0. && now - ctrl_down < 0.3 {
                            tapped = ctrl_last >= 0. && now - ctrl_last < 0.3;
                            ctrl_last = if tapped { -1. } else { now };
                        } else {
                            ctrl_last = -1.;
                        }
                        ctrl_down = -1.;
                    }
                    Some(Event::KeyDown { .. } | Event::MouseButtonDown { .. }) => {
                        ctrl_down = -1.;
                        ctrl_last = -1.;
                    }
                    _ => {}
                }
                if tapped && input.focused {
                    // The Ctrl key-up still goes to the host first.
                    for a in input.actions(event, now) {
                        viewer.input(a)?;
                    }
                    let (mx, my) = {
                        let m = self.events.mouse_state();
                        (m.x() * out.x / x.max(1) as f32, m.y() * out.y / y.max(1) as f32)
                    };
                    #[cfg(target_os = "linux")]
                    let (mx, my) = self.trackpad.as_ref().and_then(|t| t.at).unwrap_or((mx, my));
                    let inside = self.sdl.mouse().focused_window_id() == Some(self.canvas.window().id());
                    let at = (inside && !input.relative).then_some((mx / painter.k, my / painter.k));
                    hud.call(at, room, false, now);
                    for event in input.release() {
                        viewer.input(event)?;
                    }
                    input.dirty = true;
                    continue;
                }
                {
                    let ek = painter.k / self.canvas.window().pixel_density().max(0.1);
                    let (ow, oh) = self.canvas.output_size()?;
                    use super::hud::Action;
                    let was_open = hud.open();
                    let action = match (asked.take(), &event) {
                        (Some(a), _) => a,
                        (None, Some(e)) => hud.event(e, ek, ow as f32 / painter.k, oh as f32 / painter.k),
                        _ => Action::None,
                    };
                    // The mic dot and a pull from the edge open it too.
                    if !was_open && hud.open() {
                        for a in input.release() {
                            viewer.input(a)?;
                        }
                    }
                    if !matches!(action, Action::None)
                        && let Some(Event::KeyDown { keycode: Some(key), .. }) = event
                    {
                        eaten = Some(key);
                    }
                    match action {
                        Action::Consumed => {
                            input.dirty = true;
                            continue;
                        }
                        Action::GiveBack(events) => {
                            eaten = None;
                            input.dirty = true;
                            for event in events {
                                for a in input.actions(Some(event), now) {
                                    viewer.input(a)?;
                                }
                            }
                            continue;
                        }
                        Action::StopCopy => {
                            clip.iter().for_each(|c| c.cancel());
                            input.dirty = true;
                            continue;
                        }
                        Action::Command(key) => clicked = Some(key),
                        Action::Shortcut(keys) => {
                            if !viewer.combo(&keys) {
                                hud.say(tr!("Couldn’t send those keys to {name}.", name = self.v1_host));
                            }
                            input.dirty = true;
                            continue;
                        }
                        Action::Choose(super::shell::MONITORS, at) => {
                            if let Err(e) = super::shell::turn_window(&super::shell::CURRENT.lock().unwrap(), at) {
                                eprintln!("another window: {e:#}");
                                hud.say("The window couldn\u{2019}t be opened".into());
                            }
                            input.dirty = true;
                            continue;
                        }
                        // Screen and bandwidth are set when connecting: keep
                        // the choice and connect again at once.
                        Action::Choose(what, value) => {
                            let address = super::shell::CURRENT.lock().unwrap().clone();
                            let _ = super::shell::change(|set| super::shell::choose(set, &address, what, value));
                            for event in input.release() {
                                viewer.input(event)?;
                            }
                            self.pads.2 = false;
                            return Ok(true);
                        }
                        Action::None => {}
                    }
                }
                // The computer's pointer rests while its mouse is the menu's.
                if freed && matches!(event, Some(Event::MouseMotion { .. } | Event::MouseWheel { .. })) {
                    continue;
                }
                if hud.open()
                    && matches!(event, Some(Event::KeyUp { .. } | Event::TextInput { .. }))
                {
                    continue;
                }
                if let Some(k) = eaten && clicked.is_none() {
                    match &event {
                        Some(Event::TextInput { .. }) => continue,
                        Some(Event::KeyUp { keycode: Some(up), .. }) if *up == k => {
                            eaten = None;
                            continue;
                        }
                        Some(Event::KeyDown { keycode: Some(down), repeat: true, .. }) if *down == k => continue,
                        Some(Event::KeyDown { .. }) => eaten = None,
                        _ => {}
                    }
                }
                // Escape ends dictation, and that press stays here.
                if hud.dictating == Some(true)
                    && !hud.open()
                    && clicked.is_none()
                    && let Some(Event::KeyDown { keycode: Some(Key::Escape), keymod, repeat: false, .. }) = &event
                    && !keymod.intersects(M::LCTRLMOD | M::RCTRLMOD | M::LSHIFTMOD | M::RSHIFTMOD | M::LALTMOD | M::RALTMOD | M::LGUIMOD | M::RGUIMOD)
                {
                    // The phrase being spoken is still typed, to the end of its last word.
                    if let Some(m) = &mut self.mic {
                        m.send(viewer, hud.mic == Some(true), true)?;
                    }
                    viewer.dictate(false)?;
                    eaten = Some(Key::Escape);
                    input.dirty = true;
                    continue;
                }
                if let Some(key) = clicked.take() {
                    hud.close();
                    input.dirty = true;
                    match key {
                        Key::R => {
                            #[cfg(any(windows, target_os = "linux"))]
                            {
                                auto_captured = false;
                            }
                            input.relative = !input.relative;
                            self.sdl
                                .mouse()
                                .set_relative_mouse_mode(self.canvas.window(), input.relative);
                            continue;
                        }
                        // Ctrl as Command, for Mac hosts only; remembered.
                        Key::M if viewer.mac_host() => {
                            for event in input.release() {
                                viewer.input(event)?;
                            }
                            input.swap = !input.swap;
                            self.keys.mac_keys = Some(input.swap);
                            self.keys.save()?;
                            continue;
                        }
                        Key::Q => break 'session,
                        // The microphone has no key of its own, only More's row.
                        Key::T if hud.mic.is_some() => {
                            let on = !self.voice;
                            let live = on && used != Some(false);
                            match self.listen(live || hud.dictating == Some(true)) {
                                Ok(()) => self.voice = on,
                                Err(e) => toast = Some((now, tr!("Microphone unavailable: {why}", why = e))),
                            }
                            if !self.voice {
                                viewer.speak(&[])?;
                            }
                            if used.is_some() {
                                super::shell::keep_microphone(&self.v1_address, self.voice);
                            }
                            self.show_mic(&mut hud, true, used);
                            if hud.mic_waits {
                                toast = Some((now, tr!("Your microphone is shared only while an app on {name} uses it.", name = self.v1_host)));
                            }
                            continue;
                        }
                        Key::D if hud.dictating == Some(true) => {
                            // The end of the last word may still wait here.
                            if let Some(m) = &mut self.mic {
                                m.send(viewer, hud.mic == Some(true), true)?;
                            }
                            viewer.dictate(false)?;
                            continue;
                        }
                        Key::D if hud.dictating.is_some() => {
                            // Spoken words need a focused field on an unlocked host.
                            if s.locked != 0 || s.controlling == 0 {
                                toast = Some((now, tr!("Can’t dictate to {name} right now.", name = self.v1_host)));
                            } else if let Err(e) = self.listen(true) {
                                toast = Some((now, tr!("Microphone unavailable: {why}", why = e)));
                            } else {
                                viewer.dictate(true)?;
                                hud.dictating = Some(true); // losing focus next still stops it
                            }
                            continue;
                        }
                        // How pictures reach the screen, in turn: to judge tearing by eye.
                        #[cfg(windows)]
                        Key::V => {
                            let m = super::gpu::show().following();
                            super::gpu::set_show(&self.canvas, m);
                            super::gpu::tear_counts();
                            super::trace(&format!("present: now {}", m.name()));
                            toast = Some((now, m.describe().into()));
                            continue;
                        }
                        // Sound here on or off, remembered for this computer.
                        Key::S => {
                            hud.sound = !hud.sound;
                            let address = super::shell::CURRENT.lock().unwrap().clone();
                            super::shell::flag(|s| &mut s.quiet, &address, !hud.sound);
                            toast = Some((now, (if hud.sound { tr!("Sound on") } else { tr!("Sound off") }).into()));
                            continue;
                        }
                        Key::F => {
                            // A move just before F may still be waiting to be saved.
                            self.remember(true);
                            let window = self.canvas.window_mut();
                            window
                                .set_fullscreen(window.fullscreen_state() == FullscreenType::Off)?;
                            window.sync();
                            self.moved(true);
                            self.placed();
                            continue;
                        }
                        // Dictate is always in the menu; a computer without it says so.
                        Key::D => {
                            toast = Some((now, tr!("Dictation isn’t available on {name}.", name = self.v1_host)));
                            continue;
                        }
                        _ => continue,
                    }
                }
                #[cfg(any(windows, target_os = "linux"))]
                if matches!(
                    event,
                    Some(Event::Window { win_event: super::WindowEvent::FocusLost, .. })
                ) {
                    input.relative = false;
                    auto_captured = false;
                    self.sdl.mouse().set_relative_mouse_mode(self.canvas.window(), false);
                    self.canvas.window_mut().set_keyboard_grab(false);
                }
                // Back while a game still holds the mouse: the host only says so once.
                #[cfg(any(windows, target_os = "linux"))]
                if host_cursor == Shape::Held
                    && !input.relative
                    && matches!(event, Some(Event::Window { win_event: super::WindowEvent::FocusGained, .. }))
                {
                    input.relative = true;
                    auto_captured = true;
                    self.sdl.mouse().set_relative_mouse_mode(self.canvas.window(), true);
                }
                // The driver started again: the picture on the card is gone, and on a
                // still screen the next one can take long.
                if tiles && matches!(event, Some(Event::RenderDeviceReset { .. } | Event::RenderTargetsReset { .. })) {
                    base.upload(&mut canvas, None)?;
                    input.dirty = true;
                }
                // Never type unseen.
                if hud.dictating == Some(true)
                    && matches!(event, Some(Event::Window { win_event: sdl3::event::WindowEvent::FocusLost, .. }))
                {
                    viewer.dictate(false)?;
                }
                let done = event.is_none();
                #[cfg(target_os = "linux")]
                if std::mem::take(&mut input.keyboard) {
                    super::steam_keyboard();
                }
                if done && fell {
                    let (files, clicked) = std::mem::take(&mut self.dropped);
                    let why = match (input.relative, clicked) {
                        (true, _) => tr!("Release the mouse to drop files").into(),
                        (_, false) => tr!("Drop files on the computer’s screen").into(),
                        _ if viewer.dropped(files) => String::new(),
                        _ => tr!("Can’t send files to {name} right now", name = self.v1_host),
                    };
                    if !why.is_empty() {
                        toast = Some((now, why));
                        input.dirty = true;
                    }
                }
                for a in input.actions(event, now) {
                    // A pointer-locked host reads absolute moves as huge jumps
                    // from its warp center: send only relative motion then.
                    if host_cursor == Shape::Held && matches!(a.kind, 8 | 9) {
                        continue;
                    }
                    // Beside the picture or on the bar there is no click, and
                    // the files go nowhere.
                    self.dropped.1 |= a.kind == 6 && !self.drop_click.is_empty();
                    sent[match a.kind {
                        8 | 9 => 0,
                        1 => 1,
                        5 | 6 | 7 => 2,
                        _ => 3,
                    }] += 1;
                    #[cfg(any(windows, target_os = "linux"))]
                    turns.touched(now);
                    viewer.input(a)?;
                    if explain_alt_tab && s.controlling != 0 && explain_switch(a, input.relative, host_cursor) {
                        explain_alt_tab = false;
                        let mut first = false;
                        let _ = super::shell::change(|set| first = !std::mem::replace(&mut set.alt_tab_explained, true));
                        if first {
                            hud.say(tr!("Alt+Tab goes to {name}. Press Ctrl twice first to switch apps on this device.", name = self.v1_host));
                            input.dirty = true;
                        }
                    }
                }
                if done {
                    break;
                }
            }
            if self.quit {
                break;
            }
            // Top up on every pass, also while a picture is decoded: a vsync'd present
            // blocks up to a refresh. Deeper bursts run ahead of the playout
            // clock's drift control.
            if let Some(a) = &audio {
                let ready = ready(a, viewer.sound_ahead(kept));
                kept = ready as u32 / 384;
                while a.queued_bytes()? < ready {
                    let mut pcm = [0.; 960];
                    viewer.audio(&mut pcm)?;
                    if hud.dictating == Some(true) || !hud.sound {
                        pcm.fill(0.); // or the microphone hears the host
                    }
                    a.put_data_f32(&pcm)?;
                }
            }
            // Until a picture is decoded nothing else goes on, but what the person
            // does goes out.
            #[cfg(target_os = "linux")]
            if gpu.is_some_and(|g| g.busy(Duration::from_micros(500))) {
                self.pads.poll(viewer, self.parent.front && input.focused, now, &mut next_poll);
                viewer.moves()?;
                continue;
            }
            // A picture decoded while a paced present waited is still this
            // present's: it is logged when it goes out (see `held`).
            let mut updated = std::mem::take(&mut held);
            // Unpacking a picture and handing it to the card take a few ms each, too.
            // What the person did meanwhile goes out before the next of these.
            let put_off = std::mem::take(&mut decoding);
            let again = std::mem::take(&mut received);
            if let Some(saved) = laminar_live::locked::verified(viewer.live()) {
                save_login(saved);
                locked.verified();
                input.dirty = true;
            }
            let stepped = again || (!put_off && viewer.step()?);
            // Nor is anything drawn while the card still reads the exact picture before: that
            // would be the new film under the old text.
            #[cfg(target_os = "linux")]
            if stepped && !base.back() {
                self.pads.poll(viewer, self.parent.front && input.focused, now, &mut next_poll);
                viewer.moves()?;
                (received, held) = (true, updated);
                continue;
            }
            #[cfg(target_os = "linux")]
            if stepped && !again && super::input::waiting(&mut self.news, &mut self.events) {
                (received, held) = (true, updated);
                continue;
            }
            // A silent or stuck session: the redial's new session replaces
            // it (the host keeps its display), streamed by the next pass.
            if !waiting && let Some(r) = self.redial.as_mut()
                && let Some(fresh) = r.poll_heard(viewer.redial_state())
            {
                viewer.abandon(); // the new session replaces it: no Leave
                let (done, result) = std::sync::mpsc::channel();
                let _ = done.send(Ok(fresh));
                self.switch = Some(result);
                return Ok(true);
            }
            if *streamed || last != laminar_live::ASKING {
                self.login_window(computer, hud.stalled(now), now, &mut looked)?;
            }
            viewer.mic_switch(self.voice && self.parent.front);
            // An app there began or stopped listening: open or close at once.
            let listening = Self::listening(viewer, input.focused);
            if locked.name != self.v1_host {
                locked.name.clone_from(&self.v1_host);
                self.title(&hud);
                input.dirty = true;
            }
            let changed = std::mem::take(&mut self.parent.changed);
            if listening != used || changed {
                if changed && !self.parent.front { locked.leave_windows(); }
                if changed && self.voice {
                    viewer.speak(&[])?; // discard any samples from before the handover
                }
                used = listening;
                if let Err(e) = self.listen(self.voice && used != Some(false) || hud.dictating == Some(true)) {
                    self.voice = false;
                    toast = Some((now, tr!("Microphone unavailable: {why}", why = e)));
                }
                self.show_mic(&mut hud, viewer.microphone(), used);
                input.dirty = true;
                if hud.mic == Some(true) && !std::mem::replace(&mut explained, true) {
                    toast = Some((now, tr!("{name} is using your microphone.", name = self.v1_host)));
                }
            }
            if let Some(m) = &mut self.mic {
                m.send(viewer, hud.mic == Some(true), hud.dictating == Some(true))?;
            }
            while let Some((state, text)) = viewer.heard() {
                input.dirty = true;
                hud.dictating = Some(state != 0);
                hud.caption = match state {
                    0 => {
                        self.listen(hud.mic == Some(true))?;
                        if !text.is_empty() {
                            toast = Some((now, text));
                        }
                        String::new()
                    }
                    // While the host loads the recognizer it keeps the sound.
                    1 => tr!("Getting ready…").into(),
                    _ if text.is_empty() => tr!("Listening…").into(),
                    _ => text,
                };
            }
            if now >= drops_at {
                drops_at = now + 1.;
                let total = viewer.send_drops();
                if total > drops {
                    super::trace(&format!(
                        "send queue dropped {} datagrams in the last second ({total} this session)",
                        total - drops
                    ));
                    drops = total;
                }
            }
            if stepped {
                self.pads.poll(viewer, self.parent.front && input.focused, now, &mut next_poll);
                let state = (s.locked, s.controlling);
                if let Some(pixels) = base.pixels()
                    && viewer.layers(pixels, &mut movie, &mut s)?
                {
                    hud.frame(now);
                    if s.opaque_movie == 0 {
                        if tiles {
                            let areas: Vec<_> = viewer.changed().into_iter().map(|a| a.map(|n| n as u32)).collect();
                            base.upload(&mut canvas, Some(&areas))?
                        } else {
                            base.upload(&mut canvas, None)?
                        }
                    }
                    updated = true;
                    #[cfg(not(target_vendor = "apple"))]
                    if gpu.is_some() {
                        canvas.set_blend_mode(if s.movie_width > 0 {
                            BlendMode::Blend
                        } else {
                            BlendMode::None
                        });
                    }
                    #[cfg(not(windows))]
                    if s.movie_width > 0 && cpu_video {
                        let (mw, mh) = (s.movie_width, s.movie_height);
                        if video.as_ref().is_none_or(|v| v.width() != mw || v.height() != mh) {
                            video = Some(texture(mw, mh)?);
                        }
                        let v = video.as_mut().unwrap();
                        v.set_blend_mode(if s.opaque_movie != 0 {
                            BlendMode::None
                        } else {
                            BlendMode::Blend
                        });
                        v.update(None, &movie, (4 * mw) as usize)?;
                    }
                    frames += 1;
                    input.dirty = true;
                }
                if let Some((mut meta, mut pixels)) = viewer.cursor() {
                    host_cursor = cursor::shape(meta, &pixels);
                    #[cfg(any(windows, target_os = "linux"))]
                    if host_cursor == Shape::Held && !input.relative && input.focused && !locked.open {
                        input.relative = true;
                        auto_captured = true;
                        self.sdl.mouse().set_relative_mouse_mode(self.canvas.window(), true);
                    } else if host_cursor != Shape::Held && std::mem::take(&mut auto_captured) {
                        input.relative = false;
                        self.sdl.mouse().set_relative_mouse_mode(self.canvas.window(), false);
                    }
                    if let Some(system) = &mut system {
                        if host_cursor == Shape::Visible {
                            cursor::edge(&mut meta, &mut pixels);
                        }
                        system.changed();
                        input.dirty |= last_drawn.is_some();
                        cursor = None;
                    } else {
                        cursor = Some(sprite((meta.width, meta.height), std::mem::take(&mut pixels))?);
                        input.dirty = true;
                    }
                    shape = Some((meta, pixels));
                }
                if state.1 != 0 && s.controlling == 0 { locked.leave_windows(); }
                input.dirty |= state != (s.locked, s.controlling);
                input.dirty |= deck && pointer != (s.pointer_x, s.pointer_y);
                pointer = (s.pointer_x, s.pointer_y);
            }
            if !waiting && self.v1_system.in_session() {
                let was = locked.open;
                input.dirty |= locked.poll(Some(s.locked));
                locked.attach(viewer.live())?;
                if locked.open && !was {
                    for event in input.release() { viewer.input(event)?; }
                    hud.close();
                }
                let on = s.admin_front != 0 && s.controlling != 0 && s.locked == 0;
                if locked.admin_front(on, now, &mut hud.administrator) {
                    self.title(&hud);
                    input.dirty = true;
                }
                if locked.clock() { viewer.combo(&[super::locked::NO_KEY]); }
                if deck && was != locked.open { self.sdl.mouse().show_cursor(locked.open); }
            }
            // Alt+Tab, the Windows key and the like go to the host. The Deck's Game Mode has none.
            if cfg!(windows) || !super::deck() {
                let window = self.canvas.window_mut();
                let grab = input.focused && s.controlling != 0 && frames > 0 && hud.grab_keys();
                if grab != window.keyboard_grab() {
                    window.set_keyboard_grab(grab);
                }
            }
            hud.link(now, viewer.link());
            let hover = self.sdl.mouse().focused_window_id() == Some(self.canvas.window().id());
            #[cfg(target_os = "linux")]
            let at = self.trackpad.as_mut().and_then(|t| {
                t.desktop = host_cursor == Shape::Visible && !input.relative;
                t.keys = t.desktop && viewer.physical_keys() && viewer.pad_idle() && !self.pads.2 && input.focused;
                t.at
            });
            #[cfg(not(target_os = "linux"))]
            let at = None;
            let (ww, wh) = self.canvas.window().size();
            let (sw, sh) = self.canvas.output_size()?;
            let scale = live_scale(input.view);
            let (dw, dh) = (sw as f32 * scale.x, sh as f32 * scale.y);
            let (left, top) = (
                sw as f32 * 0.5 - input.view.focus.x * dw,
                sh as f32 * 0.5 - input.view.focus.y * dh,
            );
            let area = FRect::new(left, top, dw, dh);
            let local = ((hover || at.is_some()) && (!input.relative || !deck && freed && hud.open())).then(|| {
                let m = self.events.mouse_state();
                let (x, y) = at.unwrap_or((m.x(), m.y()));
                (x * sw as f32 / ww.max(1) as f32, y * sh as f32 / wh.max(1) as f32)
            }).filter(|&p| deck || cursor::inside(FRect::new(0., 0., sw as f32, sh as f32), p));
            input.dirty |= (deck || hud.open()) && local != last_local;
            last_local = local;
            let host = (pointer.0 >= 0.).then_some((left + pointer.0 * dw, top + pointer.1 * dh));
            let place = if deck {
                local.or(host).map_or(Place::Hidden, Place::Draw)
            } else if frames == 0 || locked.open || hud.open() || hud.stalled(now) || local.is_some_and(|p| {
                let point = (p.0 / painter.k, p.1 / painter.k);
                !cursor::inside(area, p) || hud.over(point, sw as f32 / painter.k) || locked.over_notice(point)
            }) {
                Place::Arrow
            } else if let (Some(system), Some(shape)) = (&mut system, &shape) {
                cursor::place(host_cursor, s.controlling != 0, local, host, || {
                    system.wear(shape, dw, sw as f32 / ww.max(1) as f32)
                })
            } else {
                Place::Arrow
            };
            let drawn = place.drawn();
            // Who only watches sees the computer's pointer and their own arrow, as on the Mac.
            let own = if s.controlling == 0 { Place::Arrow } else { place };
            if !deck {
                input.dirty |= drawn != last_drawn;
            }
            {
                let copying = clip.as_ref().and_then(|c| c.copying(&self.v1_host));
                if copying != hud.copying {
                    hud.copying = copying;
                    input.dirty = true;
                }
                // What the bar shows moves; 30 Hz is plenty for it. With nothing
                // to show, 4 a second watch the link, but not right after a
                // picture: gamescope tells of one only at the next present.
                // While pictures come, their presents carry it: a present of its
                // own between them would take the refresh a picture needs.
                if updated {
                    last_picture = now;
                }
                let was = std::mem::replace(&mut lively, hud.lively(now) || toast.is_some());
                input.dirty |= was != lively;
                if now - animated >= if lively || now - last_picture < 0.5 { 1. / 30. } else { 0.25 } {
                    animated = now;
                    if now - last_picture > 0.1 {
                        input.dirty = true;
                    }
                }
                if hud.stalled(now) {
                    self.v1_since.get_or_insert_with(|| {
                        Instant::now() - Duration::from_secs_f64(now - hud.quiet_since)
                    });
                } else {
                    super::stream_started(last, *streamed, &mut self.v1_since);
                }
            }
            #[cfg(not(target_vendor = "apple"))]
            if !unseen.is_empty()
                && let Some((_, seen, ago)) = super::gpu::shown(&self.canvas)
            {
                // Only the present the statistics name has a time. One
                // before it was shown earlier, or replaced unseen (a flip
                // discard, or no vsync), so its time stays blank.
                while let Some(&(count, generation, _came)) = unseen.front()
                    && count <= seen
                {
                    if count == seen
                        && let Some(ago) = ago
                    {
                        viewer.shown(generation, 0, Viewer::now().saturating_sub(ago));
                        #[cfg(windows)]
                        {
                            let t = start.elapsed().as_secs_f64();
                            turns.seen(t, t - ago as f64 / 1e9 - _came);
                        }
                    }
                    unseen.pop_front();
                }
                #[cfg(any(windows, target_os = "linux"))]
                {
                    turns.told = true;
                }
            }
            #[cfg(windows)]
            if now >= next_tears {
                // Tears and how presents reached the screen, every 5 s.
                if next_tears > 0. {
                    let [n, outside, torn, composed, own, unknown, low, high] = super::gpu::tear_counts();
                    if n > 0 {
                        // In viewer.log: the window app has no stderr.
                        super::trace(&format!(
                            "present {}: {n} presents, {torn} torn (lines {low}-{high}), {outside} outside vblank, \
                             {composed} composed, {own} own plane, {unknown} unknown",
                            super::gpu::show().name()
                        ));
                    }
                    let [whole, two] = super::gpu::parts();
                    if two > 0 {
                        super::trace(&format!(
                            "pictures: {whole} whole, {two} in two parts"
                        ));
                    }
                }
                next_tears = now + 5.;
            }
            #[cfg(windows)]
            let paced_wait = super::gpu::show() == super::gpu::Show::Paced && {
                if now >= next_track {
                    next_track = now + 1.;
                    super::gpu::vblank_track(&self.canvas);
                }
                // Present within the last 2.5 ms before a vblank; otherwise
                // keep receiving. Unknown clock: present as before.
                super::gpu::vblank_next().is_some_and(|us| us > 2500)
            };
            // Next refresh: never present over one still waiting for its
            // vblank (that would block a refresh); the newest picture goes as
            // soon as it flips. A missing flip is not waited on past 25 ms.
            #[cfg(windows)]
            let paced_wait = paced_wait
                || (super::gpu::show() == super::gpu::Show::Next
                    && input.dirty
                    && buffers < 3
                    && super::gpu::pending(&self.canvas)
                    && now - *deferred_at.get_or_insert(now) < 0.025);
            #[cfg(windows)]
            if !paced_wait {
                deferred_at = None;
            }
            #[cfg(any(windows, target_os = "linux"))]
            let turn_wait = {
                let p = self.pads.first();
                let lean = [p.lx, p.ly, p.rx, p.ry].iter().any(|v| v.unsigned_abs() > 8000);
                let pressed = p.buttons != 0 || p.lt.max(p.rt) > 30 || p.touch.iter().any(|t| t[2] > 0);
                if input.relative || lean || pressed {
                    turns.touched(now);
                }
                let own = turns.wanted(now, s.movie_width > 0);
                #[cfg(windows)]
                let own = own && super::gpu::show() == super::gpu::Show::Next;
                if own != turns.on && (!own || unseen.is_empty()) && super::gpu::turns(&self.canvas, own) {
                    if own {
                        let mode = self.canvas.window().get_display().and_then(|d| d.get_mode());
                        turns.screen(mode.map_or(0., |m| m.refresh_rate));
                    }
                    turns.switch(own, now);
                }
                // Without turns a present on Windows replaces the one before it and doesn't wait.
                #[cfg(windows)]
                if updated {
                    turns.came(now, s.generation);
                }
                input.dirty && (cfg!(not(windows)) || turns.on) && turns.wait(now)
            };
            #[cfg(windows)]
            let paced_wait = paced_wait || turn_wait;
            #[cfg(target_os = "linux")]
            let paced_wait = turn_wait;
            #[cfg(target_os = "linux")]
            let undecoded = updated && !put_off && super::input::waiting(&mut self.news, &mut self.events)
                || gpu.is_some_and(|g| g.busy(Duration::ZERO));
            #[cfg(target_os = "linux")]
            let paced_wait = paced_wait || undecoded;
            #[cfg(target_os = "linux")]
            for (asked, done) in gpu.map(|g| g.times()).unwrap_or_default() {
                viewer.decoded(&mut s, asked, done);
            }
            // Else the old picture would be shown as this one, on a still screen for long.
            #[cfg(target_os = "linux")]
            ensure!(!gpu.is_some_and(|g| g.failed()), "a picture couldn't be decoded");
            #[cfg(not(any(windows, target_os = "linux")))]
            let paced_wait = false;
            if input.dirty && frames > 0 && !paced_wait {
                if waiting {
                    locked.first_picture(&self.v1_host, self.v1_system, s.controlling != 0);
                    locked.attach(viewer.live())?;
                    locked.poll(Some(s.locked));
                    if locked.open {
                        for event in input.release() { viewer.input(event)?; }
                        hud.close();
                    }
                    if deck { self.sdl.mouse().show_cursor(locked.open); }
                }
                let c = &mut self.canvas;
                c.set_draw_color(Color::BLACK);
                c.clear();
                // Exact pixels over video, scaled: filtering each layer on its
                // own would pull the zeroed canvas under video, and the plane
                // under a patch, into every patch edge (dark 64 px grid lines).
                // Compose both layers at native size first, then filter once.
                #[cfg(not(target_vendor = "apple"))]
                let layered = !cpu_video && s.movie_width > 0 && s.opaque_movie == 0 && !was_exact;
                #[cfg(target_vendor = "apple")]
                let layered = false;
                #[cfg(not(target_vendor = "apple"))]
                if layered && let Some(gpu) = gpu {
                    if composite.as_ref().is_none_or(|t| t.width() != w || t.height() != h) {
                        let mut t = creator.create_texture_target(PixelFormat::BGRA32, w, h)?;
                        t.set_blend_mode(BlendMode::None);
                        t.set_scale_mode(sdl3::render::ScaleMode::Linear);
                        composite = Some(t);
                    }
                    let t = composite.as_mut().unwrap();
                    let native = FRect::new(0., 0., w as f32, h as f32);
                    let mut drawn = Ok(());
                    c.with_texture_canvas(t, |tc| {
                        tc.set_draw_color(Color::BLACK);
                        tc.clear();
                        drawn = gpu.draw(native, false).and_then(|()| Ok(tc.copy(&canvas, None, native)?));
                    })
                    .map_err(|e| anyhow::anyhow!("composite: {e}"))?;
                    drawn?;
                    c.copy(t, None, area)?;
                }
                #[cfg(not(target_vendor = "apple"))]
                if s.movie_width > 0
                    && !layered
                    && let Some(gpu) = gpu
                {
                    gpu.draw(area, !was_exact)?;
                }
                if s.opaque_movie == 0 && !layered {
                    c.copy(&canvas, None, area)?
                }
                #[cfg(not(windows))]
                if s.movie_width > 0
                    && cpu_video
                    && let Some(v) = &video
                {
                    c.copy(v, None, area)?
                }
                if let (Some((m, pixels)), Some(point)) = (&shape, drawn) {
                    let (size, rect) = cursor::target(*m, point, dw, deck);
                    if cursor.as_ref().is_none_or(|(old, _)| *old != size) {
                        cursor = Some(sprite(size, cursor::resize(*m, pixels, size))?);
                    }
                    let (_, sprite) = cursor.as_ref().unwrap();
                    c.copy(sprite, None, rect)?;
                }
                if let Some((at, text)) = &toast {
                    if now - at < 3. {
                        let lw = sw as f32 / painter.k;
                        let y = if hud.administrator.is_some() { 60. } else { 24. };
                        super::hud::note(c, &mut painter, lw, y, text, super::ui::FLOW, true)?;
                        input.dirty = true;
                    } else {
                        toast = None;
                        input.dirty = true;
                    }
                }
                if s.controlling == 0 {
                    let lw = sw as f32 / painter.k;
                    super::hud::note(c, &mut painter, lw, 16., tr!("View only"), super::ui::MIST, false)?;
                }
                {
                    if !hud.stalled(now) {
                        self.frozen = None;
                    } else if self.frozen.is_none() {
                        // Keep the last picture for the Reconnecting screen.
                        let shot = c.read_pixels(None)?;
                        self.frozen = Some((
                            shot.with_lock(|px| px.to_vec()),
                            shot.width(),
                            shot.height(),
                            shot.pitch(),
                            shot.pixel_format(),
                        ));
                    }
                    hud.relative = input.relative;
                    hud.there(&menu_of, (viewer.mac_host(), viewer.windows_host()));
                    hud.mac_keys = viewer.mac_host().then_some(input.swap);
                    hud.draw(c, &mut painter, now, &self.v1_host, viewer.link().0)?;
                    let room = (sw as f32 / painter.k, sh as f32 / painter.k);
                    if locked.open {
                        locked.draw(c, &mut painter, room)?;
                    } else {
                        locked.notice(c, &mut painter, room, hud.bar_rect)?;
                    }
                }
                #[cfg(any(windows, target_os = "linux"))]
                let handed = Instant::now();
                ensure!(super::present(c), "SDL present failed");
                if let Some(system) = &system {
                    system.show(own);
                }
                last_drawn = drawn;
                locked.presented();
                #[cfg(any(windows, target_os = "linux"))]
                {
                    let end = start.elapsed().as_secs_f64();
                    turns.presented(end - handed.elapsed().as_secs_f64(), end);
                }
                if updated {
                    viewer.shown(s.generation, Viewer::now(), 0);
                    #[cfg(not(target_vendor = "apple"))]
                    if let Some(count) = super::gpu::queued(c) {
                        if unseen.len() == 16 {
                            unseen.pop_front();
                        }
                        unseen.push_back((count, s.generation, turns.came_at));
                    }
                }
                if waiting {
                    waiting = false;
                    self.v1_reconnect();
                    if asking { super::report_connected(computer); }
                }
                *streamed = true;
                #[cfg(windows)]
                if updated && let Some(flight) = &mut flight {
                    // 48 kHz stereo f32: 384 bytes per ms.
                    let queued = audio.as_ref().map_or(0, |a| a.queued_bytes().unwrap_or(0));
                    flight.record(
                        &s,
                        gpu.map_or(0, |g| g.count()),
                        audio.is_some(),
                        viewer.audio_stats(),
                        queued as f32 / 384.,
                        sent,
                        input.relative,
                        host_cursor as u8,
                    )?;
                }
                #[cfg(not(windows))]
                if updated && let Some(f) = &mut flight {
                    use std::io::Write;
                    writeln!(f, "{}", Viewer::frame_row(&s))?;
                }
                #[cfg(target_os = "linux")]
                {
                    self.news.asked = None; // presenting may have read a key from the desktop, too
                }
                presented += 1;
                input.dirty = false;
            } else {
                if let Some(system) = &system && place.ready(last_drawn) {
                    system.show(own);
                }
                held = updated;
                #[cfg(target_os = "linux")]
                if undecoded {
                    decoding = true;
                    continue; // it waits for the decoder instead
                }
                std::thread::sleep(Duration::from_micros(500));
            }
        }
        for a in input.release() {
            viewer.input(a)?;
        }
        eprintln!(
            "Session: {frames} layer updates, {presented} presents in {:.2}s",
            start.elapsed().as_secs_f64()
        );
        Ok(false)
    }
}

impl App {
    /// Whether an app on the host listens, if it can tell. Game Mode has no
    /// sign of its own for an open microphone: behind another app or a game
    /// nobody would see it, so there it opens only for the viewer in front.
    fn listening(viewer: &mut Viewer, front: bool) -> Option<bool> {
        viewer.listening().map(|on| on && (front || !super::deck()))
    }
    /// The bar's microphone: live, waiting for an app there, or off.
    fn show_mic(&mut self, hud: &mut super::hud::Hud, there: bool, used: Option<bool>) {
        let live = there && self.voice && self.parent.front && used != Some(false);
        let changed = live != (hud.mic == Some(true));
        hud.mic = there.then_some(live);
        if changed { self.title(hud); }
        hud.mic_waits = there && self.voice && !live;
    }
    // For the taskbar, when other windows hide the badge.
    fn title(&self, hud: &super::hud::Hud) {
        let mic = hud.mic == Some(true);
        let title = if mic { tr!("Microphone on: {name}", name = self.v1_host) } else { self.v1_host.clone() };
        let title = match &hud.administrator {
            Some(app) if mic => format!("{} · {title}", super::hud::administrator(app)),
            Some(app) => super::hud::administrator(app),
            None => title,
        };
        let _ = self.canvas.window().set_title(&title);
    }
    /// Open the microphone, or close it.
    fn listen(&mut self, on: bool) -> Result<()> {
        let on = on && self.parent.front;
        if on == self.mic.is_some() {
            return Ok(());
        }
        self.mic = if on { Some(super::mic::Mic::open(&self.sdl, None)?) } else { None };
        Ok(())
    }
}
