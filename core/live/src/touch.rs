//! Fingers, pan and zoom for viewers without UIKit. The phone app's gestures
//! and view transform do the work. This applies their effects, as
//! `TouchInput.swift` does there.
use super::{
    Action, Live,
    client::{Modifiers, live_modifiers},
    live_input,
};
use crate::{gestures::*, viewport::*};
#[cfg(test)]
use anyhow::Context;
use anyhow::{Result, ensure};

/// What a person should feel or see of a gesture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Feel {
    /// A click landed. The left button's is shown, not felt.
    Tap,
    /// A button went down for a drag, until `Release`.
    Hold,
    Release,
    /// Held long enough: moving now drags.
    Ready,
    /// The picture is back at its whole size.
    Snap,
    /// Three fingers tapped: show or hide the on-screen keyboard. 9, as
    /// Android's own pulses use 5 (a move with a button down).
    Keyboard = 9,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pulse {
    pub feel: Feel,
    pub button: u16,
    /// Where the pointer is, in the picture.
    pub at: XY,
}

/// Where a gesture's input goes: a session, or a list the caller sends on.
pub trait Sink {
    fn controlling(&self) -> bool;
    /// The desktop in the host pointer's units.
    fn size(&self) -> (u32, u32);
    fn touch_scale(&self) -> u32;
    fn input(&mut self, a: &mut Action) -> i32;
}
/// Finger steps are in points. Only scale them when the pointer counts pixels.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_touch_scale(l: &Live) -> u32 {
    if (l.remote_windows || l.negotiated.has(super::PixelSteps))
        && !l.timing.game_holds_mouse
        && l.timing.desktop_size.is_some_and(|(w, _)| w == l.w)
    {
        l.display_scale.max(1)
    } else {
        1
    }
}
impl Sink for Live {
    fn controlling(&self) -> bool {
        self.timing.controlling
    }
    fn size(&self) -> (u32, u32) {
        self.timing.desktop_size.unwrap_or((self.w, self.h))
    }
    fn touch_scale(&self) -> u32 {
        live_touch_scale(self)
    }
    fn input(&mut self, a: &mut Action) -> i32 {
        live_input(self, a)
    }
}
/// The actions a gesture made, for a viewer that sends them on another
/// thread (the iPhone app: gestures on the main thread, the session on its
/// worker).
#[derive(Default)]
pub struct Queue {
    pub width: u32,
    pub height: u32,
    pub touch_scale: u32,
    pub controlling: bool,
    pub actions: Vec<Action>,
}
impl Sink for Queue {
    fn controlling(&self) -> bool {
        self.controlling
    }
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    fn touch_scale(&self) -> u32 {
        self.touch_scale.max(1)
    }
    fn input(&mut self, a: &mut Action) -> i32 {
        self.actions.push(*a);
        1
    }
}

pub struct Touch {
    gestures: GestureState,
    pub view: ViewTransform,
    window: XY,
    /// The picture follows the finger, rather than the pointer being moved.
    pub direct: bool,
    // This touch began outside the picture.
    rejected: bool,
    pub held: bool,
    pinch: Option<f32>,
    zoom: f32,
    // Where the pointer will be once the host has every move sent so far.
    pub pointer: Option<XY>,
    sent: u64,
    moved: u64,
    modifiers: Modifiers,
    // A hardware mouse and keyboard: the buttons (bits) and keys that are
    // down, what is left of a wheel's pixels, and when its scroll ends.
    buttons: u16,
    keys: super::input::Holds,
    /// The left Ctrl is Command and the Windows keys are Control.
    pub mac_keys: bool,
    wheel: XY,
    wheel_end: Option<f64>,
    // The last sign of life while a button is down.
    alive: f64,
    // How much of the window's foot a keyboard covers, and what to show above
    // it when that isn't the pointer's place.
    covered: f32,
    look: Option<XY>,
}
/// About where Spotlight, Windows' search and the like have their field, as a
/// share of the screen's height.
pub const LIVE_SEARCH_FIELD: f32 = 0.25;
impl Default for Touch {
    fn default() -> Self {
        Self {
            gestures: GestureState::default(),
            view: live_view(),
            window: XY { x: 1., y: 1. },
            direct: false,
            rejected: false,
            held: false,
            pinch: None,
            zoom: 2.,
            pointer: None,
            sent: 0,
            moved: 0,
            modifiers: Modifiers::default(),
            buttons: 0,
            keys: Default::default(),
            mac_keys: false,
            wheel: XY::default(),
            wheel_end: None,
            alive: 0.,
            covered: 0.,
            look: None,
        }
    }
}
impl Touch {
    fn unit(&self, p: TouchPoint) -> XY {
        XY { x: p.x as f32 / self.window.x, y: p.y as f32 / self.window.y }
    }
    /// Sends one action, numbered so that `follow` knows when it has landed.
    pub fn send(&mut self, l: &mut impl Sink, mut a: Action) -> Result<()> {
        if !l.controlling() {
            return Ok(());
        }
        self.sent += 1;
        a.input_seq = self.sent;
        if matches!(a.kind, 1 | 8) {
            self.moved = self.sent;
        }
        #[cfg(test)]
        SENT.with_borrow_mut(|s| s.push(a));
        ensure!(a.valid() && l.input(&mut a) >= 0, "input failed");
        Ok(())
    }
    /// A typed UTF-16 unit, or with `special` an Apple key (Esc, arrows).
    pub fn key(&mut self, l: &mut impl Sink, key: u16, special: bool) -> Result<()> {
        let kind = if special { 9 } else { 4 };
        let modifiers = self.modifiers.active;
        self.send(l, Action { kind, key, modifiers, ..Default::default() })?;
        live_modifiers(&mut self.modifiers, 0, false);
        Ok(())
    }
    /// A key on the key row goes down or up, with the modifiers latched for it.
    /// An older host gets it as a press when it goes down.
    pub fn hold(&mut self, l: &mut impl Sink, key: u16, down: bool, physical: bool) -> Result<()> {
        let Some(usage) = super::input::virtual_usage(key).filter(|_| physical) else {
            return if down { self.key(l, key, true) } else { Ok(()) };
        };
        self.lend(l, usage, down, self.modifiers.active)?;
        // A one-shot modifier lasts until the key is let go.
        if !down {
            live_modifiers(&mut self.modifiers, 0, false);
        }
        Ok(())
    }
    /// A key drawn on the screen, by its USB usage, with modifiers latched for it.
    pub fn lend(&mut self, l: &mut impl Sink, usage: u16, down: bool, latched: u16) -> Result<()> {
        for a in self.keys.lend(usage, down, latched) {
            self.send(l, a)?;
        }
        Ok(())
    }
    /// A key of a hardware keyboard, by its USB usage (`physical_key`).
    pub fn press(&mut self, l: &mut impl Sink, key: u16, down: bool) -> Result<()> {
        self.set_key(l, super::input::mapped_key(key, self.mac_keys), down)
    }
    fn set_key(&mut self, l: &mut impl Sink, key: u16, down: bool) -> Result<()> {
        self.keys.put(key, down).map_or(Ok(()), |a| self.send(l, a))
    }
    /// A hardware mouse: where it is, the buttons that are down (bits for
    /// left, right, middle, back and forward), and how far its wheel turned, right and up.
    pub fn mouse(
        &mut self,
        l: &mut impl Sink,
        p: TouchPoint,
        buttons: u16,
        turned: XY,
        time: f64,
    ) -> Result<()> {
        self.rejected = false;
        self.alive = time;
        self.position(l, p)?;
        let zero = TouchPoint::default();
        let changed = buttons ^ self.buttons;
        for key in (0..super::input::MOUSE_BUTTONS).filter(|key| changed >> key & 1 != 0) {
            let down = buttons >> key & 1 != 0;
            if !down || !self.rejected {
                self.buttons ^= 1 << key;
                self.act(l, if down { 6 } else { 7 }, zero, 0, 0, key)?;
            }
        }
        // As the desktop viewer: 40 pixels a notch, and left is positive.
        self.wheel.x -= turned.x * 40.;
        self.wheel.y += turned.y * 40.;
        let by = TouchPoint { x: self.wheel.x.trunc().into(), y: self.wheel.y.trunc().into() };
        if by != zero && !self.rejected {
            self.wheel.x = self.wheel.x.fract();
            self.wheel.y = self.wheel.y.fract();
            if self.wheel_end.is_none() {
                self.act(l, 3, zero, 1, 0, 0)?;
            }
            self.wheel_end = Some(time + 0.095);
            self.act(l, 3, by, 2, 0, 0)?;
        }
        Ok(())
    }
    /// Lets go of every key and button, as when the window loses the keyboard.
    pub fn release(&mut self, l: &mut impl Sink) -> Result<()> {
        for a in self.keys.release() {
            self.send(l, a)?;
        }
        self.release_buttons(l)
    }
    fn release_buttons(&mut self, l: &mut impl Sink) -> Result<()> {
        let down = std::mem::take(&mut self.buttons);
        for key in (0..super::input::MOUSE_BUTTONS).filter(|key| down >> key & 1 != 0) {
            self.act(l, 7, TouchPoint::default(), 0, 0, key)?;
        }
        Ok(())
    }
    /// Turns one modifier on for the next key or click, or off. Twice locks it.
    pub fn modifier(&mut self, bit: u16, twice: bool) {
        live_modifiers(&mut self.modifiers, bit, twice);
    }
    /// The one-shot and locked modifiers, as a viewer keeps them.
    pub fn set_modifiers(&mut self, m: Modifiers) {
        self.modifiers = m;
    }
    pub fn modifier_state(&self) -> Modifiers {
        self.modifiers
    }
    /// The panel touches come in, in their units, without moving the view.
    pub fn set_window(&mut self, window: XY) {
        self.window = XY { x: window.x.max(1.), y: window.y.max(1.) };
    }
    /// The modifiers that are on, and those of them that stay on.
    pub fn modifiers(&self) -> [u16; 2] {
        [self.modifiers.active, self.modifiers.locked]
    }
    fn act(
        &mut self,
        l: &mut impl Sink,
        kind: i32,
        p: TouchPoint,
        phase: i32,
        momentum: i32,
        key: u16,
    ) -> Result<()> {
        if !l.controlling() {
            return Ok(());
        }
        let (mut x, mut y) = (p.x.round() as i32, p.y.round() as i32);
        let to = match kind {
            8 => Some(XY { x: p.x as f32 / 65535., y: p.y as f32 / 65535. }),
            1 => {
                let scale = l.touch_scale() as i32;
                x = x.saturating_mul(scale);
                y = y.saturating_mul(scale);
                let old = self.pointer.unwrap_or(XY { x: 0.5, y: 0.5 });
                let (w, h) = l.size();
                let (w, h) = (w as f32 - 1., h as f32 - 1.);
                Some(XY { x: old.x + x as f32 / w, y: old.y + y as f32 / h })
            }
            _ => None,
        };
        if let Some(to) = to {
            self.look = None;
            self.pointer = Some(XY { x: to.x.clamp(0., 1.), y: to.y.clamp(0., 1.) });
        }
        let modifiers = self.modifiers.active | self.keys.modifiers();
        self.send(l, Action { kind, x, y, phase, momentum, key, modifiers, input_seq: 0 })
    }
    fn position(&mut self, l: &mut impl Sink, p: TouchPoint) -> Result<()> {
        if self.rejected {
            return Ok(());
        }
        let mut at = self.unit(p);
        if !live_touch(self.view, &mut at, self.window) {
            if !self.held && self.buttons == 0 {
                self.rejected = true;
                return Ok(());
            }
            at = XY { x: at.x.clamp(0., 1.), y: at.y.clamp(0., 1.) };
        }
        let end = |v: f32| f64::from(v) * 65535.;
        self.act(l, 8, TouchPoint { x: end(at.x), y: end(at.y) }, 0, 0, 0)
    }
    fn effect(&mut self, l: &mut impl Sink, e: GestureEffect) -> Result<Option<Feel>> {
        let zero = TouchPoint::default();
        let (zoomed, mut feel) = (self.view.zoom > 1., None);
        match e.kind {
            8 => self.position(l, e.point)?,
            7 if self.held => {
                self.held = false;
                self.act(l, 7, zero, 0, 0, e.button)?;
                live_modifiers(&mut self.modifiers, 0, false);
                feel = Some(Feel::Release);
            }
            9 => {
                self.pinch.get_or_insert(self.view.zoom);
                let anchor = live_remote(self.view, self.unit(e.from));
                let at = self.unit(e.point);
                live_pinch(&mut self.view, e.factor as f32, at, anchor);
            }
            10 if zoomed => {
                self.zoom = self.view.zoom;
                live_view_reset(&mut self.view);
            }
            10 => {
                self.view.zoom = self.zoom;
                live_pan(&mut self.view, self.pointer.unwrap_or(XY { x: 0.5, y: 0.5 }));
            }
            11 => feel = Some(Feel::Ready),
            _ if self.rejected => {}
            1 => {
                self.act(l, 1, e.point, 0, 0, 0)?;
                let moves = self.view.zoom > 1. || self.covered > 0.;
                if let Some(p) = self.pointer.filter(|_| moves && e.point != zero) {
                    live_follow(&mut self.view, p);
                }
            }
            2 => {
                let (kind, key) = if e.button == 1 { (5, 0) } else { (2, e.button) };
                self.act(l, kind, zero, 0, 0, key)?;
                live_modifiers(&mut self.modifiers, 0, false);
                feel = Some(Feel::Tap);
            }
            3 => self.act(l, 3, e.point, e.phase, e.momentum, 0)?,
            6 => {
                self.held = true;
                self.act(l, 6, zero, 0, 0, e.button)?;
                feel = Some(Feel::Hold);
            }
            _ => {}
        }
        if e.kind == 12 {
            return Ok(Some(Feel::Keyboard));
        }
        feel = feel.filter(|_| l.controlling());
        Ok(if zoomed && self.view.zoom == 1. { Some(Feel::Snap) } else { feel })
    }
    /// The window in the units touches come in, and how much of its foot an
    /// on-screen keyboard covers.
    pub fn resize(&mut self, window: XY, covered: f32) {
        let covered = if covered > 0. { covered + 28. } else { 0. };
        self.window = XY { x: window.x.max(1.), y: window.y.max(1.) };
        let focus = self.look.or(self.pointer).unwrap_or(XY { x: 0.5, y: 0.5 });
        live_focus_view(&mut self.view, focus.x, focus.y, covered, self.window.y);
        if std::mem::replace(&mut self.covered, covered) > 0. && covered <= 0. {
            self.look = None;
        }
    }
    /// The search that opens there now has its field about here, though no
    /// finger was on it: shown above the keyboard until the next touch.
    pub fn look_at_search(&mut self) {
        let field = XY { x: 0.5, y: LIVE_SEARCH_FIELD };
        self.look = Some(field);
        if self.covered > 0. {
            live_focus_view(&mut self.view, field.x, field.y, self.covered, self.window.y);
        } else if self.view.zoom > 1. {
            live_pan(&mut self.view, field);
        }
    }
    /// Kinds as in `live_gesture_feed`, times in seconds. Returns what to
    /// feel and show.
    pub fn feed(
        &mut self,
        l: &mut impl Sink,
        kind: i32,
        points: &[TouchPoint],
        time: f64,
    ) -> Result<Vec<Pulse>> {
        if self.wheel_end.is_some_and(|end| time >= end) {
            self.wheel_end = None;
            self.act(l, 3, TouchPoint::default(), 4, 0, 0)?;
        }
        // A cancel doesn't always say whether it was a mouse's.
        if kind == 3 {
            self.release_buttons(l)?;
        }
        // A host lets a button go after 2 s without a sign of life.
        if self.buttons != 0 && time >= self.alive + 0.5 {
            self.alive = time;
            self.act(l, 1, TouchPoint::default(), 0, 0, 0)?;
        }
        if kind == 0 && points.len() == 1 {
            self.rejected = false;
        }
        let effects = self.gestures.feed(kind, points, time, self.direct).to_vec();
        if matches!(kind, 2 | 3)
            && let Some(before) = self.pinch.take()
        {
            // Remember the last settled zoom, not the one just before 1x.
            let now = self.view.zoom;
            self.zoom = if now > 1. { now } else { before.max(self.zoom) };
        }
        let mut pulses = vec![];
        for e in effects {
            if let Some(feel) = self.effect(l, e)? {
                let at = self.pointer.unwrap_or(XY { x: 0.5, y: 0.5 });
                pulses.push(Pulse { feel, button: e.button, at });
            }
        }
        Ok(pulses)
    }
    /// When to feed the next tick (kind 4), or a negative number.
    pub fn next(&self, time: f64) -> f64 {
        let tick = live_gesture_tick(&self.gestures, time);
        let ticks = [
            Some(tick).filter(|t| *t >= 0.),
            self.wheel_end,
            (self.buttons != 0).then_some(self.alive + 0.5),
        ];
        ticks.into_iter().flatten().reduce(f64::min).unwrap_or(-1.)
    }
    /// Takes the host's pointer once it has seen every move made here.
    pub fn follow(&mut self, l: &Live) {
        if l.timing.input_ack >= self.moved {
            self.pointer = l.timing.pointer.map(|(x, y)| XY { x, y });
        }
    }
}

/// What the iPhone app hands its fingers and gets back (live_touch_feed).
#[repr(C)]
pub struct TouchIO {
    /// The picture's view, which the app also moves for the keyboard.
    pub view: ViewTransform,
    /// Where the pointer is predicted to be, in the picture; `has_pointer` 0 if unknown.
    pub pointer: XY,
    pub has_pointer: bool,
    pub direct: bool,
    /// A button is down for a drag (the ring shows).
    pub held: bool,
    pub modifiers: Modifiers,
    /// The zoom a two-finger double tap goes back to.
    pub last_zoom: f32,
    /// The panel touches come in, in its points.
    pub window: XY,
    /// The desktop in the host pointer's units.
    pub desktop_w: u32,
    pub desktop_h: u32,
    /// From live_touch_scale, with the latest sprite.
    pub touch_scale: u32,
    pub controlling: bool,
}
/// One thing to feel or see: `feel` 0 tap, 1 hold, 2 release, 3 ready, 4 snap,
/// 9 keyboard (show or hide it).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TouchPulse {
    pub feel: u8,
    pub button: u16,
    pub at: XY,
}
#[unsafe(no_mangle)]
pub extern "C" fn live_touch_new() -> *mut Touch {
    Box::into_raw(Box::default())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn live_touch_free(t: *mut Touch) {
    unsafe { drop(Box::from_raw(t)) }
}
/// Feeds one sample (kinds as `live_gesture_feed`, time in seconds) with
/// the state in `io`, which it updates. Writes up to `cap` actions to send,
/// in order, and up to `pulse_cap` pulses. Returns when to feed the next
/// tick (kind 4), or a negative number.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn live_touch_feed(
    t: &mut Touch,
    io: &mut TouchIO,
    kind: i32,
    points: *const TouchPoint,
    n: usize,
    time: f64,
    actions: *mut Action,
    cap: usize,
    sent: &mut usize,
    pulses: *mut TouchPulse,
    pulse_cap: usize,
    felt: &mut usize,
) -> f64 {
    let points = if n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(points, n) } };
    t.view = io.view;
    t.pointer = io.has_pointer.then_some(io.pointer);
    t.direct = io.direct;
    t.held = io.held;
    t.set_modifiers(io.modifiers);
    t.set_window(io.window);
    t.zoom = io.last_zoom;
    let mut q = Queue {
        width: io.desktop_w,
        height: io.desktop_h,
        touch_scale: io.touch_scale,
        controlling: io.controlling,
        ..Default::default()
    };
    let made = t.feed(&mut q, kind, points, time).unwrap_or_default();
    io.view = t.view;
    io.has_pointer = t.pointer.is_some();
    io.pointer = t.pointer.unwrap_or_default();
    io.held = t.held;
    io.modifiers = t.modifier_state();
    io.last_zoom = t.zoom;
    *sent = q.actions.len().min(cap);
    if *sent > 0 {
        unsafe { std::ptr::copy_nonoverlapping(q.actions.as_ptr(), actions, *sent) };
    }
    let made: Vec<TouchPulse> = made
        .iter()
        .map(|p| TouchPulse { feel: p.feel as u8, button: p.button, at: p.at })
        .collect();
    *felt = made.len().min(pulse_cap);
    if *felt > 0 {
        unsafe { std::ptr::copy_nonoverlapping(made.as_ptr(), pulses, *felt) };
    }
    t.next(time)
}

#[test]
fn fingers_move_click_scroll_and_zoom() -> Result<()> {
    super::SIM_TIME.set(1);
    let mut l = Live { w: 1001, h: 501, ..Default::default() };
    l.timing.controlling = true;
    let mut t = Touch::default();
    t.resize(XY { x: 800., y: 400. }, 0.);
    let p = |x: f64, y: f64| TouchPoint { x, y };
    // A slide moves the pointer from where it was, and the host has not seen it yet.
    t.feed(&mut l, 0, &[p(100., 100.)], 0.)?;
    t.feed(&mut l, 1, &[p(140., 100.)], 0.05)?;
    t.feed(&mut l, 2, &[], 0.1)?;
    let moved = t.pointer.unwrap();
    assert!(moved.x > 0.5 && moved.y == 0.5);
    l.timing.pointer = Some((0.1, 0.1));
    t.follow(&l);
    assert!(t.pointer.unwrap() == moved);
    l.timing.input_ack = t.moved;
    t.follow(&l);
    assert!(t.pointer.unwrap() == XY { x: 0.1, y: 0.1 });
    // A tap clicks once. A pinch zooms, and stays when the fingers lift.
    t.feed(&mut l, 0, &[p(100., 100.)], 2.)?;
    let at = t.pointer.unwrap();
    assert_eq!(t.feed(&mut l, 2, &[], 2.05)?, [Pulse { feel: Feel::Tap, button: 0, at }]);
    // Two fingers held, then moved, drag with the right button until they lift.
    let feels = |p: Vec<Pulse>| p.iter().map(|p| (p.feel, p.button)).collect::<Vec<_>>();
    t.feed(&mut l, 0, &[p(100., 100.), p(160., 100.)], 3.)?;
    assert_eq!(feels(t.feed(&mut l, 4, &[], 3.6)?), [(Feel::Ready, 0)]);
    let moved = t.feed(&mut l, 1, &[p(140., 100.), p(200., 100.)], 3.7)?;
    assert_eq!(feels(moved), [(Feel::Hold, 1)]);
    assert_eq!(feels(t.feed(&mut l, 2, &[], 3.8)?), [(Feel::Release, 1)]);
    t.feed(&mut l, 0, &[p(300., 200.), p(500., 200.)], 4.)?;
    t.feed(&mut l, 1, &[p(200., 200.), p(600., 200.)], 4.1)?;
    t.feed(&mut l, 1, &[p(150., 200.), p(650., 200.)], 4.2)?;
    t.feed(&mut l, 2, &[], 4.3)?;
    assert!(t.view.zoom > 1.);
    // Pinched back to the whole picture, it snaps once.
    t.feed(&mut l, 0, &[p(100., 200.), p(700., 200.)], 5.)?;
    let mut back = t.feed(&mut l, 1, &[p(300., 200.), p(500., 200.)], 5.1)?;
    back.extend(t.feed(&mut l, 1, &[p(380., 200.), p(420., 200.)], 5.2)?);
    assert_eq!(feels(back), [(Feel::Snap, 0)]);
    t.feed(&mut l, 2, &[], 5.3)?;
    // A modifier lasts for one key, unless it was tapped twice.
    t.modifier(1, false);
    t.modifier(8, false);
    t.modifier(8, true);
    assert_eq!(t.modifiers(), [9, 8]);
    t.key(&mut l, 97, false)?;
    assert_eq!(t.modifiers(), [8, 8]);
    // A mouse goes where it points, holds what is pressed, and its wheel's
    // scroll ends by itself. Outside the picture only a drag goes on.
    let none = XY::default();
    t.view = live_view();
    t.mouse(&mut l, p(200., 100.), 0, none, 6.)?;
    assert!(t.pointer.unwrap().x < 0.26 && t.buttons == 0);
    t.mouse(&mut l, p(200., 100.), 2, none, 6.1)?;
    t.mouse(&mut l, p(900., 100.), 2, none, 6.2)?;
    assert!(t.pointer.unwrap().x == 1. && t.buttons == 2);
    t.mouse(&mut l, p(900., 100.), 0, none, 6.3)?;
    t.mouse(&mut l, p(900., 100.), 0, XY { x: 0., y: 1. }, 6.3)?;
    assert!(t.buttons == 0 && t.wheel_end.is_none());
    t.mouse(&mut l, p(200., 100.), 0, XY { x: 0., y: 1. }, 6.4)?;
    assert_eq!(t.next(6.4), 6.4 + 0.095);
    t.feed(&mut l, 4, &[], 6.5)?;
    assert!(t.wheel_end.is_none() && t.next(6.5) < 0.);
    // Keys stay down until they are let go, all at once if need be.
    for (key, down) in [(224, true), (6, true), (6, false), (7, true), (9, false)] {
        t.press(&mut l, key, down)?;
    }
    assert_eq!(t.keys.down(), [224, 7]);
    t.release(&mut l)?;
    assert!(t.keys.down().is_empty());
    // On a Mac host the left Ctrl is Command, also when it is let go.
    t.mac_keys = true;
    t.press(&mut l, 224, true)?;
    assert_eq!(t.keys.down(), [227]);
    t.press(&mut l, 224, false)?;
    assert!(t.keys.down().is_empty());
    // Without control nothing is sent, not even a prediction.
    l.timing.controlling = false;
    let (sent, at) = (t.sent, t.pointer);
    t.feed(&mut l, 0, &[p(100., 100.)], 7.)?;
    t.feed(&mut l, 1, &[p(200., 100.)], 7.05)?;
    t.key(&mut l, 97, false)?;
    assert!(t.sent == sent && t.pointer == at);
    Ok(())
}

#[cfg(test)]
thread_local!(static SENT: std::cell::RefCell<Vec<Action>> = const { std::cell::RefCell::new(vec![]) });
#[cfg(test)]
fn hardware() -> (Live, Touch) {
    super::SIM_TIME.set(1);
    let mut l = Live { w: 1001, h: 501, ..Default::default() };
    l.timing.controlling = true;
    let mut t = Touch::default();
    t.resize(XY { x: 800., y: 400. }, 0.);
    SENT.take();
    (l, t)
}
/// A key that can't be sent would end the session.
#[test]
fn every_key_can_be_sent() -> Result<()> {
    let (mut l, mut t) = hardware();
    for (mac, code) in [false, true].into_iter().flat_map(|mac| (0..=767).map(move |c| (mac, c))) {
        t.mac_keys = mac;
        if let Some(key) = super::input::linux_key(code) {
            t.press(&mut l, key, true).with_context(|| format!("code {code}"))?;
            t.press(&mut l, key, false)?;
        }
    }
    // The Menu key, which no host knows, stays with the phone.
    assert_eq!(super::input::linux_key(127), None);
    Ok(())
}
#[test]
fn a_still_mouse_button_stays_held() -> Result<()> {
    let (mut l, mut t) = hardware();
    let p = TouchPoint { x: 200., y: 100. };
    t.mouse(&mut l, p, 1, XY::default(), 10.)?;
    let mut policy = super::input::InputPolicy::default();
    let mut out = super::input::Injection::default();
    for step in 0..500 {
        let now = 10. + f64::from(step) * 0.01;
        for a in SENT.take() {
            super::input::live_translate(&mut policy, a, now, &mut out);
        }
        assert!(!super::input::live_drag_expired(&mut policy, now), "let go at {now}");
        if (0. ..=now).contains(&t.next(now)) {
            t.feed(&mut l, 4, &[], now)?;
        }
    }
    t.mouse(&mut l, p, 0, XY::default(), 15.)?;
    assert!(t.next(15.) < 0.);
    Ok(())
}
/// A Mac host takes Shift from the click itself.
#[test]
fn clicks_and_scrolls_carry_the_held_keys() -> Result<()> {
    let (mut l, mut t) = hardware();
    let p = TouchPoint { x: 200., y: 100. };
    t.press(&mut l, 225, true)?;
    t.mouse(&mut l, p, 1, XY::default(), 1.)?;
    t.mouse(&mut l, p, 0, XY { x: 0., y: 1. }, 1.1)?;
    let sent = SENT.take();
    let got: Vec<_> = sent.iter().filter(|a| matches!(a.kind, 3 | 6 | 7)).collect();
    assert!(got.len() == 4 && got.iter().all(|a| a.modifiers == 8), "{got:?}");
    Ok(())
}
/// The keyboard and mouse are unplugged, or the connection has a gap.
#[test]
fn nothing_stays_down() -> Result<()> {
    let (mut l, mut t) = hardware();
    for key in [225, 4] {
        t.press(&mut l, key, true)?;
    }
    t.mouse(&mut l, TouchPoint { x: 200., y: 100. }, 1, XY::default(), 1.)?;
    SENT.take();
    t.release(&mut l)?;
    let sent: Vec<_> = SENT.take().iter().map(|a| (a.kind, a.key, a.modifiers)).collect();
    assert_eq!(sent, [(12, 4, 8), (12, 225, 0), (7, 0, 0)]);
    // A cancel lets go of the mouse only.
    t.press(&mut l, 225, true)?;
    t.mouse(&mut l, TouchPoint { x: 200., y: 100. }, 4, XY::default(), 1.)?;
    SENT.take();
    t.feed(&mut l, 3, &[], 1.1)?;
    assert_eq!(SENT.take().iter().map(|a| (a.kind, a.key)).collect::<Vec<_>>(), [(7, 2)]);
    t.release(&mut l)?;
    SENT.take();
    // The late key up from the phone does nothing.
    t.press(&mut l, 4, false)?;
    assert!(SENT.take().is_empty() && t.next(1.) < 0.);
    Ok(())
}

#[cfg(test)]
impl TouchIO {
    fn phone(l: &Live, t: &Touch) -> Self {
        let (desktop_w, desktop_h) = l.timing.desktop_size.unwrap_or((l.w, l.h));
        Self {
            view: t.view,
            pointer: XY::default(),
            has_pointer: false,
            direct: t.direct,
            held: false,
            modifiers: Modifiers::default(),
            last_zoom: 2.,
            window: t.window,
            desktop_w,
            desktop_h,
            touch_scale: live_touch_scale(l),
            controlling: true,
        }
    }

    fn feed(&mut self, t: &mut Touch, kind: i32, points: &[TouchPoint], time: f64) -> Vec<Action> {
        let mut out = [Action::default(); 64];
        let mut felt = [TouchPulse::default(); 16];
        let (mut sent, mut n) = (0, 0);
        unsafe {
            live_touch_feed(t, self, kind, points.as_ptr(), points.len(), time,
                out.as_mut_ptr(), 64, &mut sent, felt.as_mut_ptr(), 16, &mut n);
        }
        out[..sent].to_vec()
    }
}

#[test]
fn pointer_steps_and_prediction_use_the_same_units() -> Result<()> {
    super::SIM_TIME.set(1);
    let points = (1280, 800);
    let pixels = (2560, 1600);
    for (name, windows, pixel_steps, dense, mirror, desktop, held, step) in [
        ("Mac 2x", false, false, true, None, Some(points), false, 20),
        ("Mac 1x", false, false, false, None, Some(points), false, 20),
        ("Windows 2x", true, false, true, None, Some(pixels), false, 40),
        ("X11 2x", false, true, true, None, Some(pixels), false, 40),
        ("older X11 or Wayland 2x", false, false, true, None, Some(pixels), false, 20),
        ("own monitor", true, false, true, Some([2560, 1600]), Some(pixels), false, 20),
        ("Retina monitor", false, false, true, Some([2560, 1600]), Some(points), false, 20),
        ("held", true, false, true, None, Some(pixels), true, 20),
        ("before the sprite", true, false, true, None, None, false, 20),
    ] {
        let mut l = Live { desktop_scale: 2, ..Default::default() };
        let mut host = Live::new(true);
        if dense {
            host.desktop_scale = 2;
        }
        if pixel_steps {
            super::caps::live_pixel_steps(&mut host);
        }
        let caps = host.capabilities(false, false);
        let hello = super::Hello { caps, windows, mirror, ..Default::default() };
        l.configure(&mut super::tests::settings(1280, 800), 0, l.capabilities(false, false), &hello)?;
        l.timing.controlling = true;
        let (w, h) = desktop.unwrap_or(pixels);
        let sprite = |l: &mut Live, held| -> Result<()> {
            let side = if held { 1 } else { 2 };
            let s = super::Sprite {
                width: side, height: side, hot_x: 0, hot_y: 0, desktop_w: w, desktop_h: h,
            };
            l.handle(s.message(&vec![0; (side * side * 4) as usize], l.sprite_limit())?)?;
            l.timing.sprite.take();
            Ok(())
        };
        if desktop.is_some() {
            sprite(&mut l, held)?;
        }
        let (mut live, mut phone) = (Touch::default(), Touch::default());
        live.resize(XY { x: 800., y: 400. }, 0.);
        let mut io = TouchIO::phone(&l, &live);
        let start = [TouchPoint { x: 100., y: 100. }];
        live.feed(&mut l, 0, &start, 0.)?;
        io.feed(&mut phone, 0, &start, 0.);
        let mut at = XY { x: 0.5, y: 0.5 };
        // A game takes and releases the mouse during the same swipe.
        for (i, dx) in [step, 20, step].into_iter().enumerate() {
            if i > 0 && desktop.is_some() {
                sprite(&mut l, held || i == 1)?;
                io.touch_scale = live_touch_scale(&l);
            }
            let n = (i + 1) as f64;
            let p = [TouchPoint { x: 100. + 10. * n, y: 100. - 5. * n }];
            SENT.take();
            live.feed(&mut l, 1, &p, n * 0.02)?;
            let sent = SENT.take();
            let queued = io.feed(&mut phone, 1, &p, n * 0.02);
            for actions in [sent, queued] {
                assert_eq!(actions.len(), 1, "{name}");
                let a = actions[0];
                assert_eq!((a.kind, a.x, a.y), (1, dx, -dx / 2), "{name}");
            }
            at.x += dx as f32 / (w - 1) as f32;
            at.y -= (dx / 2) as f32 / (h - 1) as f32;
            assert_eq!(live.pointer, Some(at), "{name}");
            assert_eq!(io.has_pointer.then_some(io.pointer), Some(at), "{name}");
        }
    }
    Ok(())
}

#[test]
fn dense_drag_keeps_small_steps_and_a_still_heartbeat() -> Result<()> {
    let mut q = Queue {
        width: 2560, height: 1600, touch_scale: 2, controlling: true, ..Default::default()
    };
    let mut t = Touch::default();
    t.feed(&mut q, 0, &[TouchPoint::default()], 0.)?;
    for i in 0..=100 {
        let x = 10. + f64::from(i) / 10.;
        t.feed(&mut q, 1, &[TouchPoint { x, y: 0. }], 0.4 + f64::from(i) / 1000.)?;
    }
    assert_eq!(q.actions[0].kind, 6);
    assert_eq!(q.actions.iter().map(|a| a.x).sum::<i32>(), 80);
    let at = t.pointer;
    t.feed(&mut q, 4, &[], 1.)?;
    let a = q.actions.last().unwrap();
    assert_eq!((a.kind, a.x, a.y), (1, 0, 0));
    assert_eq!(t.pointer, at);
    Ok(())
}

#[test]
fn the_phone_queue_sends_what_a_session_would() -> Result<()> {
    // The iPhone app feeds through live_touch_feed and sends the queue on its
    // worker; Android sends straight to the session. Same script, same input.
    super::SIM_TIME.set(1);
    let p = |x: f64, y: f64| TouchPoint { x, y };
    let script: Vec<(i32, Vec<TouchPoint>, f64)> = vec![
        (0, vec![p(100., 100.)], 0.),
        (1, vec![p(106., 100.)], 0.02),
        (2, vec![], 0.05),
        (0, vec![p(200., 120.)], 0.5),
        (4, vec![], 0.95),
        (1, vec![p(260., 140.)], 1.0),
        (2, vec![], 1.1),
        (0, vec![p(300., 200.), p(360., 200.)], 2.),
        (1, vec![p(280., 200.), p(380., 200.)], 2.1),
        (2, vec![], 2.2),
        (0, vec![p(300., 200.), p(360., 200.)], 3.),
        (2, vec![], 3.05),
    ];
    for direct in [true, false] {
        let mut l = Live { w: 1001, h: 501, ..Default::default() };
        l.timing.controlling = true;
        let mut a = Touch { direct, ..Default::default() };
        a.resize(XY { x: 800., y: 400. }, 0.);
        let mut io = TouchIO::phone(&l, &a);
        SENT.with_borrow_mut(Vec::clear);
        for (kind, points, time) in &script {
            a.feed(&mut l, *kind, points, *time)?;
        }
        let live: Vec<_> = SENT.with_borrow(|s| s.iter().map(|a| (a.kind, a.x, a.y, a.key)).collect());
        let mut b = Touch::default();
        let mut queued = vec![];
        for (kind, points, time) in &script {
            let out = io.feed(&mut b, *kind, points, *time);
            queued.extend(out.iter().map(|a| (a.kind, a.x, a.y, a.key)));
        }
        assert!(!live.is_empty());
        assert_eq!(live, queued, "direct {direct}");
        assert_eq!(io.view.zoom, a.view.zoom);
    }
    Ok(())
}
