//! Desktop controls taken out of a viewer's controller reports.
use super::{
    Action, Live, clock,
    game::{Pad, SLOTS},
    input::Holds,
};
use std::collections::VecDeque;

const POINT_DEAD: f64 = 0.15;
const SCROLL_DEAD: f64 = 0.20;
const SECONDS_ACROSS: f64 = 1.2;
const HEIGHTS_PER_SECOND: f64 = 1.5;
const MAX_STEP_NS: u64 = 50_000_000;
const PRESS: u8 = 120;
const RELEASE: u8 = 60;
const REPEAT_DELAY: u64 = 440_000_000;
const REPEAT_INTERVAL: u64 = 36_000_000;

// Modifiers go down first and up last. Pad bit, USB usage.
const KEYS: [(u32, u16); 9] =
    [(4, 224), (5, 226), (0, 40), (1, 41), (3, 44), (8, 82), (9, 81), (10, 80), (11, 79)];
const KEYS_MASK: u32 = 0x0f3b;
const LT: u32 = 1 << 24;
const RT: u32 = 1 << 25;
const LEFT_CLICK: u32 = 1 << 20;
const RIGHT_CLICK: u32 = 1 << 21;
const LEFT: u32 = 1 << 22;
const RIGHT: u32 = 1 << 23;
const MOUSE: u32 = LEFT_CLICK | RIGHT_CLICK | LT | RT;
const STEAM_KIND: u8 = 3;
// Deck settings, in Pad units. The pressure scale on the controller is a guess.
const FORCE: (u16, u16) = (6000, 4000);
const STAY: (u16, f64, u64) = (1000, 45., 300_000_000);
const WIDTH: f64 = 1000. / 65536.;
const WHEEL: f64 = 12. * 40. / 65536.;
const STOP: f64 = 40.; // One notch per second.
const SLOP: f64 = 2000.;
const REACH: f64 = 3.;
// Actions carry whole pixels. Half a pixel each way would toggle at rest.
const STEP: f64 = 1.;
const PART: f64 = 0.08;
const SMOOTH_NS: f64 = 8_000_000.;
const REPORT_NS: u64 = 15_000_000;
const GAP: u64 = 100_000_000;
const LIMIT: i32 = 16384;
// Internal bits only, never taken from Pad.buttons.
const POINT: u32 = 1 << 30;
const SCROLL: u32 = 1 << 31;

#[derive(Default)]
struct Stick {
    fraction: [f64; 2],
}
impl Stick {
    fn step(&mut self, x: i16, y: i16, dead: f64, distance: f64) -> (bool, [i32; 2]) {
        let (x, y) = (f64::from(x), f64::from(y));
        let r = x.hypot(y);
        let push = (r / f64::from(i16::MAX)).min(1.);
        if push <= dead {
            self.fraction = [0.; 2];
            return (false, [0; 2]);
        }
        let scale = ((push - dead) / (1. - dead)).powi(2) * distance / r;
        let mut delta = [0; 2];
        for (i, v) in [x, -y].into_iter().enumerate() {
            let d = v * scale + self.fraction[i];
            self.fraction[i] = d - d.round();
            delta[i] = d.round() as i32;
        }
        (true, delta)
    }
}

type Place = (f64, f64);

#[derive(Default)]
struct Pointer {
    last: Option<(Place, u64)>,
    at: Place,
    given: Place,
    stay: Option<(Place, u64)>,
    pulled: bool,
}

impl Pointer {
    fn move_by(&mut self, [x, y, force]: [u16; 3], click: bool, now: u64) -> [i32; 2] {
        let p = (f64::from(x) * WIDTH, f64::from(y) * WIDTH);
        let pressing = click || force > STAY.0;
        self.pulled &= pressing;
        if pressing && !self.pulled {
            self.stay = Some((self.stay.map_or(p, |s| s.0), now + STAY.2));
        }
        let distance = |a: Place| (p.0 - a.0).hypot(p.1 - a.1);
        if let Some((from, until)) = self.stay {
            let away = distance(from) > STAY.1;
            self.pulled |= away && pressing;
            if away || now >= until {
                self.stay = None;
            }
        }
        let Some((last, time)) = self.last.filter(|_| self.stay.is_none()) else {
            self.last = Some((p, now));
            self.at = p;
            self.given = p;
            return [0; 2];
        };
        if p == last {
            return [0; 2];
        }
        self.last = Some((p, now));
        // At 66 Hz there are fewer readings to average. Give noise twice
        // the Deck's 4 ms per step, still following within three points.
        let dt = now.saturating_sub(time).min(REPORT_NS);
        let part = 1. - (1. - PART).powf(dt as f64 / SMOOTH_NS);
        let part = part.max(1. - REACH / distance(self.at).max(REACH));
        self.at.0 += (p.0 - self.at.0) * part;
        self.at.1 += (p.1 - self.at.1) * part;
        let d = (self.at.0 - self.given.0, self.at.1 - self.given.1);
        if d.0.abs().max(d.1.abs()) < STEP {
            return [0; 2];
        }
        let step = [d.0.round(), d.1.round()];
        self.given.0 += step[0];
        self.given.1 += step[1];
        [step[0] as i32, step[1] as i32]
    }
}

#[derive(Default)]
struct Wheel {
    from: Option<Place>,
    /// Where the thumb last had gone far enough to say which way it goes.
    mark: Place,
    axis: Option<usize>,
    changed: u64,
    at: f64,
    recent: f64,
    speed: f64,
    given: i32,
}
impl Wheel {
    fn turn(&mut self, [x, y, _]: [u16; 3], now: u64) -> [i32; 2] {
        let p = (f64::from(x), f64::from(y));
        let Some(mut from) = self.from else {
            (self.from, self.mark) = (Some(p), p);
            self.changed = now;
            return [0; 2];
        };
        let gone = [(p.0 - self.mark.0).abs(), (p.1 - self.mark.1).abs()];
        let first = self.axis.is_none();
        if gone[0].hypot(gone[1]) > SLOP {
            let way = usize::from(gone[1] >= gone[0]);
            // A thumb slips aside as it lands, so the first guess isn't for good.
            if self.axis.is_some_and(|i| i != way && gone[way] > 2. * gone[i]) {
                from = self.mark;
                *self = Self { from: Some(from), changed: self.changed, ..Self::default() };
            }
            self.axis.get_or_insert(way);
            self.mark = p;
        }
        let d = [from.0 - p.0, from.1 - p.1];
        let Some(i) = self.axis else { return [0; 2] };
        let at = d[i] * WHEEL;
        // Only a changed position dates a report. Smooth over poll jitter.
        if at != self.at {
            let dt = now.saturating_sub(self.changed) as f64 * 1e-9;
            if dt > 0. {
                let part = 1. - (-dt / 0.026).exp();
                let speed = (at - self.at) / dt;
                self.recent += (speed - self.recent) * if first { 1. } else { part };
                self.speed += (self.recent - self.speed) * part;
            }
            self.changed = now;
            self.at = at;
        }
        self.step(i, at)
    }

    fn step(&mut self, i: usize, at: f64) -> [i32; 2] {
        let mut step = [0; 2];
        step[i] = at.round() as i32 - self.given;
        self.given += step[i];
        step
    }

    fn lift(&mut self, now: u64) -> Option<Self> {
        let mut w = std::mem::take(self);
        w.axis?;
        if w.speed.abs() <= STOP || now.saturating_sub(w.changed) > 2 * REPORT_NS {
            return None;
        }
        w.changed = now;
        Some(w)
    }

    fn glide(&mut self, now: u64) -> ([i32; 2], bool) {
        // Integrate from lift, keeping the fraction left by the swipe.
        let rate = 3_f64.ln() / 0.33;
        let t = now.saturating_sub(self.changed) as f64 * 1e-9;
        let end = (self.speed.abs() / STOP).ln() / rate;
        let distance = self.speed * (1. - (-rate * t.min(end)).exp()) / rate;
        (self.step(self.axis.unwrap(), self.at + distance), t >= end)
    }
}

#[derive(Default)]
struct Slot {
    held: u32,
    blocked: u32,
    last: Option<u64>,
    point: Stick,
    scroll: Stick,
    pointer: Pointer,
    wheel: Wheel,
}

impl Slot {
    // A touch and its press cross together, even if the press comes later.
    fn controls(&mut self, p: &mut Pad, desktop: bool, sticks: u32) {
        let mut active = p.buttons & KEYS_MASK | sticks;
        for (bit, value) in [(LT, p.lt), (RT, p.rt)] {
            if value >= RELEASE || p.buttons & bit != 0 {
                active |= bit;
            }
        }
        if p.kind == STEAM_KIND {
            for (i, touch, click) in [(0, LEFT, LEFT_CLICK), (1, RIGHT, RIGHT_CLICK)] {
                if p.buttons & (touch | click) != 0 {
                    active |= touch;
                    let force = if self.held & click == 0 { FORCE.0 } else { FORCE.1 };
                    if self.blocked & touch == 0
                        && (p.buttons & click != 0 || p.touch[i][2] > force)
                    {
                        active |= click;
                    }
                }
                if desktop || self.blocked & active & touch != 0 {
                    p.buttons &= !(touch | click);
                    p.touch[i] = [0; 3];
                }
            }
        }
        self.blocked &= active;
        let taken = if desktop { u32::MAX } else { self.blocked };
        p.buttons &= !(taken & (KEYS_MASK | LT | RT));
        if taken & POINT != 0 {
            (p.rx, p.ry) = (0, 0);
        }
        if taken & SCROLL != 0 {
            (p.lx, p.ly) = (0, 0);
        }
        for (bit, value) in [(LT, &mut p.lt), (RT, &mut p.rt)] {
            if *value < RELEASE || (*value <= PRESS && self.held & bit == 0) {
                active &= !bit;
            }
            if taken & bit != 0 {
                *value = 0;
            }
        }
        if self.held & RIGHT_CLICK != 0 && active & RIGHT_CLICK == 0 {
            self.pointer.pulled = false;
        }
        self.held = if desktop { active & !self.blocked } else { 0 };
    }

    fn report(
        &mut self,
        p: &mut Pad,
        desktop: bool,
        now: u64,
        size: (u32, u32),
    ) -> ([i32; 2], [i32; 2]) {
        if !desktop && self.blocked == 0 {
            return ([0; 2], [0; 2]);
        }
        let (w, h) = size;
        let elapsed = now.saturating_sub(self.last.replace(now).unwrap_or(now));
        if elapsed > GAP {
            self.pointer = Pointer::default();
            if self.wheel.axis.is_some() {
                self.blocked |= LEFT;
            }
            self.wheel = Wheel::default();
        }
        let dt = elapsed.min(MAX_STEP_NS) as f64 * 1e-9;
        let (point, mut motion) =
            self.point.step(p.rx, p.ry, POINT_DEAD, dt * f64::from(w) / SECONDS_ACROSS);
        // On the wire left and up are positive for a scroll.
        let (scroll, mut wheel) =
            self.scroll.step(p.lx, p.ly, SCROLL_DEAD, -dt * f64::from(h) * HEIGHTS_PER_SECOND);
        let raw = *p;
        self.controls(p, desktop, (u32::from(point) * POINT) | (u32::from(scroll) * SCROLL));
        if self.held & POINT == 0 {
            motion = [0; 2];
        }
        if self.held & SCROLL == 0 {
            wheel = [0; 2];
        }
        if self.held & RIGHT != 0 && raw.buttons & RIGHT != 0 {
            let d = self.pointer.move_by(raw.touch[1], self.held & RIGHT_CLICK != 0, now);
            for i in 0..2 {
                motion[i] += d[i];
            }
        } else {
            self.pointer = Pointer::default();
        }
        if self.held & LEFT != 0 && self.held & MOUSE == 0 {
            let d = self.wheel.turn(raw.touch[0], now);
            for i in 0..2 {
                wheel[i] += d[i];
            }
        } else if self.held & LEFT != 0 {
            if self.wheel.axis.is_some() && self.held & LEFT_CLICK == 0 {
                self.blocked |= LEFT;
            }
            self.wheel = Wheel::default();
        }
        (motion, wheel)
    }
}

#[derive(Default)]
pub(super) struct DeskPad {
    slots: [Slot; SLOTS],
    desktop: bool,
    keys: Holds,
    repeat: Option<(u16, u64)>,
    scrolling: bool,
    glide: Option<(u8, Wheel)>,
    out: VecDeque<Action>,
}

impl DeskPad {
    fn sample(&mut self, p: &mut Pad, desktop: bool, now: u64, size: (u32, u32)) {
        let before = self.held();
        if desktop != self.desktop {
            self.desktop = desktop;
            for s in &mut self.slots {
                let blocked = if desktop { u32::MAX } else { s.held | s.blocked };
                *s = Slot { blocked, ..Default::default() };
            }
        }
        let s = &mut self.slots[p.index as usize];
        if p.caps == 0 {
            *p = Pad { index: p.index, ..Default::default() };
            *s = Slot::default();
        }
        let previous = s.held;
        let gap = s.last.is_some_and(|last| now.saturating_sub(last) > GAP);
        let ([x, y], mut wheel) = s.report(p, desktop, now, size);
        let touch = s.held & !previous & (LEFT | RIGHT) != 0;
        if previous & LEFT != 0
            && s.held & LEFT == 0
            && let Some(w) = s.wheel.lift(now)
        {
            self.glide = Some((p.index, w));
        }
        let held = self.held();
        if let Some((index, w)) = &mut self.glide {
            if !desktop
                || touch
                || held & (MOUSE | SCROLL) != 0
                || (*index == p.index && (p.kind != STEAM_KIND || gap))
            {
                self.glide = None;
                self.end_scroll();
            } else if *index == p.index {
                let done;
                (wheel, done) = w.glide(now);
                if done {
                    self.glide = None;
                }
            }
        }
        self.buttons(before, held, now);
        if (x, y) != (0, 0) {
            self.push(Action { kind: 1, x, y, ..Default::default() });
        }
        let [dx, dy] = wheel;
        if (dx, dy) != (0, 0) {
            if !self.scrolling {
                self.push(Action { kind: 3, phase: 1, ..Default::default() });
                self.scrolling = true;
            }
            self.push(Action { kind: 3, phase: 2, x: dx, y: dy, ..Default::default() });
        }
        if self.glide.is_none()
            && held & SCROLL == 0
            && self.slots.iter().all(|s| s.wheel.axis.is_none())
        {
            self.end_scroll();
        }
    }

    fn end_scroll(&mut self) {
        if self.scrolling {
            self.push(Action { kind: 3, phase: 4, ..Default::default() });
            self.scrolling = false;
        }
    }

    fn held(&self) -> u32 {
        self.slots.iter().fold(0, |all, s| all | s.held)
    }
    fn push(&mut self, a: Action) {
        self.out.push_back(Action {
            x: a.x.clamp(-LIMIT, LIMIT),
            y: a.y.clamp(-LIMIT, LIMIT),
            modifiers: self.keys.modifiers(),
            ..a
        });
    }
    fn buttons(&mut self, before: u32, held: u32, now: u64) {
        for (bit, key) in KEYS.into_iter().rev() {
            if before & !held & (1 << bit) != 0 {
                self.out.extend(self.keys.put(key, false));
                self.repeat = self.repeat.filter(|r| r.0 != key);
            }
        }
        for (bit, key) in KEYS {
            if held & !before & (1 << bit) != 0 {
                self.out.extend(self.keys.put(key, true));
                if (79..=82).contains(&key) {
                    self.repeat = Some((key, now + REPEAT_DELAY));
                }
            }
        }
        if let Some((key, at)) = self.repeat
            && now >= at
        {
            self.out.extend(self.keys.put(key, true));
            self.repeat = Some((key, now + REPEAT_INTERVAL));
        }
        for (bit, key) in [(RT | RIGHT_CLICK, 0), (LT | LEFT_CLICK, 1)] {
            if (before & bit == 0) != (held & bit == 0) {
                let kind = if held & bit != 0 { 6 } else { 7 };
                self.push(Action { kind, key, ..Default::default() });
            }
        }
    }
}

/// Viewer, before live_pad: take desktop controls out of this slot's raw state.
/// While paused pass only index, caps and kind. Resume with held controls blocked.
/// Poll empty slots too. Send the returned actions in order. Space for 16 covers
/// one sample. A null output or a short buffer leaves the rest for the next call.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_pad_desk(
    l: *mut Live,
    p: *mut Pad,
    out: *mut Action,
    max: u32,
    paused: bool,
) -> i32 {
    let (Some(l), Some(p)) = (unsafe { l.as_mut() }, unsafe { p.as_mut() }) else { return 0 };
    if l.host || p.index as usize >= SLOTS {
        return 0;
    }
    let desktop =
        !paused && l.timing.pad_idle && l.timing.controlling && super::ffi::live_physical_keys(l);
    let size = l.timing.desktop_size.unwrap_or((l.w, l.h));
    let desk = &mut l.timing.deskpad;
    desk.sample(p, desktop, clock(), size);
    if out.is_null() {
        return 0;
    }
    let n = desk.out.len().min(max as usize).min(i32::MAX as usize);
    for (i, a) in desk.out.drain(..n).enumerate() {
        unsafe { out.add(i).write(a) }
    }
    n as i32
}

#[cfg(test)]
mod tests;
