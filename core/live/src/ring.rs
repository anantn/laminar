//! The quick menu: a ring of actions, on every viewer. On a phone it is the
//! part of a ring that faces away from the edge the thumb pulled it from; on
//! a desktop, the Deck and the TV it is a whole one. Where its spots lie, how
//! a thumb, a mouse, a stick or the arrow keys choose one and what letting go
//! means are all here, so that they are the same everywhere. The viewers draw
//! it (clients/icons/icons.json "ring") and do what was chosen.
//!
//! The rule: letting go does what is lit. A pull that never reached a spot
//! leaves the menu open for taps. After that, the center and everywhere
//! outside close it.
use std::f32::consts::{PI, TAU};

/// Lengths in points, for a bar whose button circle is 40 (`BarShape.d`);
/// they grow with it. The band is as thick as the bar.
pub const INNER: f32 = 52.;
pub const OUTER: f32 = 100.;
/// The room for a name beside a ring opened at the pointer: "Exit full screen (F)".
const NAME: f32 = 148.;
pub const ICON: f32 = 76.;
/// A spot of a pulled ring: as wide for any number of them up to seven, so
/// that adding one never moves the others. Eight share seven's room.
pub const STEP: f32 = 36.;
const ROOM: f32 = 7. * STEP;
/// How many fit.
pub const MOST_PULLED: usize = 8;
pub const MOST_WHOLE: usize = 8;
/// A pull starts this near the side edge.
pub const EDGE: f32 = 24.;
/// The middle lies this far in, and follows the thumb up to that far.
const HUB: f32 = 74.;
const HUB_MOST: f32 = 96.;
/// A spot lights from here, and stays lit until the thumb is back at that.
const ARM: f32 = 44.;
const DISARM: f32 = 34.;
/// Degrees past a border before the neighbour lights, and seconds in which a
/// thumb rolling off the glass changes nothing.
const HOLD_ON: f32 = 6.;
const ROLL: f64 = 0.045;

/// What a step brought.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Nothing = 0,
    /// It is out: a tick.
    Opened = 1,
    /// Another spot is lit, or none any more.
    Lit = 2,
    /// Let go: it waits for a tap.
    Waits = 3,
    /// Do what `lit` says; the menu is gone.
    Take = 4,
    /// The menu is gone.
    Closed = 5,
    /// This finger was never a pull: give it to the picture from its start.
    GiveBack = 6,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Closed = 0,
    /// A finger is down at the edge and may yet be something else.
    Perhaps = 1,
    /// Under the thumb.
    Pulled = 2,
    /// Open without a finger, or with one that taps.
    Waiting = 3,
}

/// The menu as a viewer draws it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ring {
    pub phase: Phase,
    /// All round, instead of facing away from an edge.
    pub whole: bool,
    /// Pulled from the left edge.
    pub left: bool,
    /// A spot was lit since it opened, or it waits: the center closes (and shows ✕).
    pub closes: bool,
    pub count: u8,
    /// The lit spot, or -1.
    pub lit: i8,
    /// Its middle.
    pub x: f32,
    pub y: f32,
    /// How far it is out, 0 to 1.
    pub out: f32,
    /// Points for one of its own (`d` / 40).
    pub scale: f32,
    was: i8,
    at: f64,
    from_x: f32,
    from_y: f32,
    last_y: f32,
    reach: f32,
    still: bool,
    free: bool,
    width: f32,
    top: f32,
    bottom: f32,
}

/// Degrees from straight up, clockwise, of a spot in the middle of its wedge,
/// and the wedge's width. For a pulled ring as if it came from the left edge.
/// The last one, Laminar, is at the bottom on every ring.
pub fn spot(count: usize, whole: bool, i: usize) -> (f32, f32) {
    if whole {
        let w = 360. / count.max(1) as f32;
        return ((180. + w * (i + 1) as f32) % 360., w);
    }
    if count as f32 * STEP > ROOM {
        let w = ROOM / count as f32;
        return (90. - ROOM / 2. + w * (i as f32 + 0.5), w);
    }
    // The middle one of an odd number points straight in; an even one has one
    // more above than below, where the hand is.
    (90. + STEP * (i as f32 - (count / 2) as f32), STEP)
}

fn on(r: f32, degrees: f32) -> (f32, f32) {
    let a = degrees * PI / 180.;
    (r * a.sin(), -r * a.cos())
}

impl Ring {
    pub fn new(scale: f32) -> Self {
        Self { lit: -1, was: -1, scale, ..Default::default() }
    }
    pub fn shown(&self) -> bool {
        matches!(self.phase, Phase::Pulled | Phase::Waiting)
    }
    fn side(&self) -> f32 {
        if self.left || self.whole { 1. } else { -1. }
    }
    /// A finger down at `x`, `y` on a screen this wide. True when it may be a
    /// pull: keep it from the picture until a step says `GiveBack`.
    /// `top` and `bottom` bound where the ring may lie.
    pub fn down(&mut self, x: f32, y: f32, width: f32, top: f32, bottom: f32, count: usize) -> bool {
        if self.phase != Phase::Closed || count == 0 {
            return false;
        }
        let edge = EDGE * self.scale.min(1.25);
        let left = x < edge;
        if !left && x < width - edge {
            return false;
        }
        *self = Self { phase: Phase::Perhaps, left, count: count.min(MOST_PULLED) as u8, from_x: x, from_y: y, width, top, bottom, ..Self::new(self.scale) };
        self.reach = HUB * self.scale;
        self.last_y = y;
        self.settle(y);
        true
    }
    fn settle(&mut self, y: f32) {
        self.x = if self.left { self.reach } else { self.width - self.reach };
        let half = (OUTER + 34.) * self.scale;
        let (top, bottom) = (self.top + half, self.bottom - half);
        self.y = if top > bottom { (self.top + self.bottom) / 2. } else { y.clamp(top, bottom) };
    }
    /// The finger that pulls, or one that slides over a waiting ring.
    pub fn moved(&mut self, x: f32, y: f32, now: f64) -> Step {
        let k = self.scale;
        match self.phase {
            Phase::Closed => return Step::Nothing,
            Phase::Waiting => return self.over(x, y, now),
            _ => {}
        }
        let (dx, dy) = ((x - self.from_x) * self.side(), y - self.from_y);
        let mut step = Step::Nothing;
        if self.phase == Phase::Perhaps {
            if dy.abs() > 14. * k && dy.abs() > dx * 1.6 {
                self.phase = Phase::Closed;
                return Step::GiveBack;
            }
            if dx < 8. * k {
                return Step::Nothing;
            }
            self.phase = Phase::Pulled;
        }
        let full = self.out >= 1.;
        if !full {
            self.out = ((dx - 8. * k) / (30. * k)).clamp(0.05, 1.);
            self.last_y = y;
            self.settle(y);
            if self.out >= 1. {
                step = Step::Opened;
            }
        } else if !self.still {
            // Its middle stays under the thumb while that still pulls
            // straight in, and stands still from the first turn.
            let q = if self.left { x } else { self.width - x };
            if (y - self.last_y).abs() > 14. * k || q < self.reach - 7. * k {
                self.still = true;
            } else if q > self.reach {
                self.reach = q.min(HUB_MOST * k);
                self.x = if self.left { self.reach } else { self.width - self.reach };
            }
        }
        // Pulled near the top or bottom, the ring lies to one side of the
        // thumb; nothing lights until the thumb has steered.
        let r = (x - self.x).hypot(y - self.y);
        if self.out >= 1. && !self.free && (r < ARM * k || dx.hypot(dy) > 125. * k) {
            self.free = true;
        }
        if self.free {
            let lit = self.over(x, y, now);
            if step == Step::Nothing {
                step = lit;
            }
        }
        step
    }
    /// The finger lifted.
    pub fn up(&mut self, x: f32, y: f32, now: f64) -> Step {
        match self.phase {
            Phase::Closed => Step::Nothing,
            Phase::Perhaps => {
                self.phase = Phase::Closed;
                Step::GiveBack
            }
            Phase::Waiting => {
                self.point(x, y, now);
                self.choose()
            }
            Phase::Pulled => {
                // A thumb rolls as it lifts.
                if self.lit >= 0 && self.was >= 0 && now - self.at < ROLL {
                    self.lit = self.was;
                }
                if self.lit >= 0 || self.closes || self.out < 0.5 {
                    return self.choose();
                }
                self.out = 1.;
                self.closes = true;
                self.phase = Phase::Waiting;
                Step::Waits
            }
        }
    }
    /// Opens a whole ring with its middle there, kept on the screen.
    pub fn open(&mut self, x: f32, y: f32, width: f32, height: f32, count: usize) {
        // Its names stand beside it, so it keeps their room from the sides.
        let (half, beside) = ((OUTER + 34.) * self.scale, (OUTER + 8.) * self.scale + NAME * self.scale.clamp(1., 1.3));
        let keep = |v: f32, len: f32, half: f32| if len < 2. * half { len / 2. } else { v.clamp(half, len - half) };
        *self = Self {
            phase: Phase::Waiting,
            whole: true,
            count: count.min(MOST_WHOLE) as u8,
            x: keep(x, width, beside),
            y: keep(y, height, half),
            out: 1.,
            closes: true,
            ..Self::new(self.scale)
        };
    }
    /// Opens at a side edge without a pull (a tap on its handle, a screen reader).
    pub fn open_side(&mut self, left: bool, y: f32, width: f32, top: f32, bottom: f32, count: usize) {
        *self = Self { phase: Phase::Waiting, left, out: 1., closes: true, count: count.min(MOST_PULLED) as u8, width, top, bottom, ..Self::new(self.scale) };
        self.reach = HUB * self.scale;
        self.settle(y);
    }
    fn light(&mut self, k: i8, now: f64) -> Step {
        if k == self.lit {
            return Step::Nothing;
        }
        (self.was, self.lit, self.at) = (self.lit, k, now);
        self.closes |= k >= 0;
        Step::Lit
    }
    /// The spot in a direction, the lit one holding on a little.
    fn toward(&self, dx: f32, dy: f32, slack: f32) -> i8 {
        let (n, degrees) = (self.count as usize, (dx * self.side()).atan2(-dy) * 180. / PI);
        let off = |i: usize| {
            let (a, w) = spot(n, self.whole, i);
            (((degrees - a + 540.).rem_euclid(360.) - 180.).abs(), w / 2.)
        };
        if self.lit >= 0 {
            let (d, half) = off(self.lit as usize);
            if d < half + HOLD_ON {
                return self.lit;
            }
        }
        let best = (0..n).map(|i| (i, off(i))).min_by(|a, b| a.1.0.total_cmp(&b.1.0));
        match best {
            Some((i, (d, half))) if d <= half + slack => i as i8,
            _ => -1,
        }
    }
    /// A thumb on its way: any distance counts.
    fn over(&mut self, x: f32, y: f32, now: f64) -> Step {
        let (dx, dy) = (x - self.x, y - self.y);
        let near = if self.lit >= 0 { DISARM } else { ARM } * self.scale;
        let k = if dx.hypot(dy) < near { -1 } else { self.toward(dx, dy, 16.) };
        self.light(k, now)
    }
    /// A mouse over it, or a tap: only on the band, with a little to spare.
    pub fn point(&mut self, x: f32, y: f32, now: f64) -> Step {
        let (dx, dy) = (x - self.x, y - self.y);
        let r = dx.hypot(dy) / self.scale;
        let k = if !(INNER - 12. ..=OUTER + 14.).contains(&r) { -1 } else { self.toward(dx, dy, 4.) };
        self.light(k, now)
    }
    /// A stick or trackpad, -1 to 1, down positive. Let go, it keeps what is lit.
    pub fn stick(&mut self, x: f32, y: f32, now: f64) -> Step {
        if self.phase != Phase::Waiting || x.hypot(y) < 0.5 {
            return Step::Nothing;
        }
        let k = self.toward(x, y, 16.);
        self.light(k, now)
    }
    /// The next spot clockwise (1) or the other way (-1): arrow keys, Tab.
    pub fn turn(&mut self, by: i32, now: f64) -> Step {
        if !self.shown() || self.count == 0 {
            return Step::Nothing;
        }
        let n = self.count as i32;
        let k = if self.lit < 0 { if by > 0 { 0 } else { n - 1 } } else { (self.lit as i32 + by).rem_euclid(n) };
        self.light(k as i8, now)
    }
    /// An arrow key or the D-pad: to the neighbour that lies more that way, or
    /// from nothing to the spot there.
    pub fn arrow(&mut self, dx: i32, dy: i32, now: f64) -> Step {
        if self.phase != Phase::Waiting || self.count == 0 {
            return Step::Nothing;
        }
        if self.lit < 0 {
            let k = self.toward(dx as f32, dy as f32, 180.);
            return self.light(k, now);
        }
        let (n, at) = (self.count as i32, self.lit as i32);
        let far = |i: i32| {
            let (x, y) = self.icon(i as usize);
            x * dx as f32 + y * dy as f32
        };
        let to = [1, -1]
            .into_iter()
            .map(|by| if self.whole { (at + by).rem_euclid(n) } else { (at + by).clamp(0, n - 1) })
            .fold(at, |best, i| if far(i) > far(best) + self.scale { i } else { best });
        self.light(to as i8, now)
    }
    /// Takes what is lit, or closes.
    pub fn choose(&mut self) -> Step {
        if self.phase == Phase::Closed {
            return Step::Nothing;
        }
        self.phase = Phase::Closed;
        if self.lit >= 0 { Step::Take } else { Step::Closed }
    }
    pub fn close(&mut self) {
        self.phase = Phase::Closed;
        self.lit = -1;
    }
    /// Where spot `i`'s icon stands, from the ring's middle.
    pub fn icon(&self, i: usize) -> (f32, f32) {
        let (x, y) = on(ICON * self.scale, spot(self.count as usize, self.whole, i).0);
        (x * self.side(), y)
    }
    /// The middles of the names' boxes, `sizes` wide and `h` high, from the
    /// ring's middle: outside its rim, apart from each other, on the screen.
    pub fn names(&self, sizes: &[f32], h: f32, width: f32) -> Vec<(f32, f32)> {
        let k = self.scale;
        let mut out: Vec<(f32, f32)> = sizes
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let (dx, dy) = on(1., spot(self.count as usize, self.whole, i).0);
                let (x, y) = (dx * ((OUTER + 8.) * k + w / 2.) * self.side(), dy * ((OUTER + 8.) * k + h / 2.));
                let half = w / 2. + 6.;
                (x.clamp(half - self.x, (width - half - self.x).max(half - self.x)), y)
            })
            .collect();
        // The ones nearer the top and bottom make way, up or down.
        let mut order: Vec<usize> = (0..out.len()).collect();
        order.sort_by(|&a, &b| out[a].1.abs().total_cmp(&out[b].1.abs()));
        for n in 1..order.len() {
            let i = order[n];
            for _ in 0..order.len() {
                let Some(&j) = order[..n].iter().find(|&&j| {
                    (out[i].0 - out[j].0).abs() < (sizes[i] + sizes[j]) / 2. + 4. && (out[i].1 - out[j].1).abs() < h + 3.
                }) else { break };
                // A little to the side, where there is room, else further out.
                let (dx, apart) = (out[i].0 - out[j].0, (sizes[i] + sizes[j]) / 2. + 4.);
                let (to, half) = (out[j].0 + apart.copysign(dx), sizes[i] / 2. + 6.);
                if (to - out[i].0).abs() < 24. * k && to + self.x >= half && to + self.x <= width - half {
                    out[i].0 = to;
                    continue;
                }
                out[i].1 = if out[i].1 < 0. { out[j].1.min(out[i].1) - h - 4. } else { out[j].1.max(out[i].1) + h + 4. };
            }
        }
        out
    }
    /// The band's outline from the ring's middle; empty for a whole ring,
    /// which is the space between two circles.
    pub fn band(&self) -> Vec<(f32, f32)> {
        let n = self.count as usize;
        if self.whole || n == 0 {
            return vec![];
        }
        let round = (OUTER - INNER) / 2.;
        let ((a, w), (b, _)) = (spot(n, false, 0), spot(n, false, n - 1));
        let (a, b) = (a - w / 2., b + w / 2.);
        self.outline(INNER, OUTER, a, b, round, round)
    }
    /// The lit wedge's outline: `pad` in from the rims, as a button's circle
    /// is in the bar.
    pub fn wedge(&self, i: usize) -> Vec<(f32, f32)> {
        const PAD: f32 = 4.;
        let n = self.count as usize;
        if i >= n {
            return vec![];
        }
        let (a, w) = spot(n, self.whole, i);
        let (inner, outer) = (INNER + PAD, OUTER - PAD);
        // The same small space to the neighbours, in degrees at the icon.
        let gap = 2. / ICON * 180. / PI;
        let end = |last: bool| if !self.whole && i == if last { n - 1 } else { 0 } { ((OUTER - INNER) / 2. - PAD, PAD / ICON * 180. / PI) } else { (9., gap) };
        let ((c0, g0), (c1, g1)) = (end(false), end(true));
        self.outline(inner, outer, a - w / 2. + g0, a + w / 2. - g1, c0, c1)
    }
    /// The hairlines between neighbours: from, to.
    pub fn borders(&self) -> Vec<((f32, f32), (f32, f32))> {
        let n = self.count as usize;
        let lines = if self.whole { if n > 1 { n } else { 0 } } else { n.saturating_sub(1) };
        (0..lines)
            .map(|i| {
                let (a, w) = spot(n, self.whole, i);
                let p = |r: f32| {
                    let (x, y) = on(r * self.scale, a + w / 2.);
                    (x * self.side(), y)
                };
                (p(INNER + 10.), p(OUTER - 10.))
            })
            .collect()
    }
    /// A piece of a ring from `a` to `b` degrees, its corners rounded by `c0`
    /// at the first end and `c1` at the other.
    fn outline(&self, inner: f32, outer: f32, a: f32, b: f32, c0: f32, c1: f32) -> Vec<(f32, f32)> {
        let deg = |r: f32| r * 180. / PI;
        let mut p = vec![];
        let mut arc = |cx: f32, cy: f32, r: f32, from: f32, to: f32| {
            let steps = (((to - from).abs() / 360. * TAU * r / 2.).ceil() as usize).clamp(6, 160);
            p.extend((0..=steps).map(|s| {
                let (x, y) = on(r, from + (to - from) * s as f32 / steps as f32);
                (cx + x, cy + y)
            }));
        };
        // A corner's circle touches the end's straight line and one rim.
        let turn = |r: f32, c: f32| deg((c / r).clamp(-1., 1.).asin());
        let (o0, o1) = (a + turn(outer - c0, c0), b - turn(outer - c1, c1));
        let (i0, i1) = (a + turn(inner + c0, c0), b - turn(inner + c1, c1));
        let (x, y) = on(outer - c0, o0);
        arc(x, y, c0, a - 90., o0);
        arc(0., 0., outer, o0, o1);
        let (x, y) = on(outer - c1, o1);
        arc(x, y, c1, o1, b + 90.);
        let (x, y) = on(inner + c1, i1);
        arc(x, y, c1, b + 90., i1 + 180.);
        arc(0., 0., inner, i1, i0);
        let (x, y) = on(inner + c0, i0);
        arc(x, y, c0, i0 + 180., a + 270.);
        for q in &mut p {
            *q = (q.0 * self.scale * self.side(), q.1 * self.scale);
        }
        p
    }
}

/// The keys for the computer's own window overview and search, as USB usages
/// (`Live::combo`): Mission Control and Spotlight, or Task View and Search.
/// None on Linux, where every desktop has its own. A spot without keys isn't on
/// the menu of that computer.
pub fn keys(id: &str, mac: bool, windows: bool) -> &'static [u16] {
    match (id, mac, windows) {
        ("windows", true, _) => &[224, 82],
        ("windows", _, true) => &[227, 43],
        ("search", true, _) => &[227, 44],
        ("search", _, true) => &[227, 22],
        ("return", ..) => &[40],
        ("escape", ..) => &[41],
        _ => &[],
    }
}

/// Whether a computer can have that spot.
pub fn has(id: &str, mac: bool, windows: bool) -> bool {
    !["windows", "search"].contains(&id) || !keys(id, mac, windows).is_empty()
}
/// The launcher (launch.rs) that has a menu of its own: nobody searches the
/// desktop or switches windows there.
pub const STEAM: &str = "steam";
/// The spots of a menu that nobody arranged, from those the viewer starts with.
pub fn first<'a>(spots: Vec<&'a str>, steam: bool) -> Vec<&'a str> {
    spots.into_iter().filter(|s| !steam || !["windows", "search"].contains(s)).collect()
}

/// For the Apple apps: the menu lives on their main thread.
mod c {
    use super::*;
    use std::ffi::{CStr, c_char};
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct RingPoint {
        pub x: f32,
        pub y: f32,
    }
    /// Writes up to `cap` points and returns how many it wrote.
    unsafe fn give(points: impl IntoIterator<Item = (f32, f32)>, out: *mut RingPoint, cap: usize) -> usize {
        let mut n = 0;
        for (x, y) in points.into_iter().take(cap) {
            unsafe { *out.add(n) = RingPoint { x, y } };
            n += 1;
        }
        n
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_new(scale: f32) -> Ring {
        Ring::new(scale)
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_down(r: &mut Ring, x: f32, y: f32, width: f32, top: f32, bottom: f32, count: usize) -> bool {
        r.down(x, y, width, top, bottom, count)
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_moved(r: &mut Ring, x: f32, y: f32, now: f64) -> Step {
        r.moved(x, y, now)
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_up(r: &mut Ring, x: f32, y: f32, now: f64) -> Step {
        r.up(x, y, now)
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_open(r: &mut Ring, x: f32, y: f32, width: f32, height: f32, count: usize) {
        r.open(x, y, width, height, count)
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_open_side(r: &mut Ring, left: bool, y: f32, width: f32, top: f32, bottom: f32, count: usize) {
        r.open_side(left, y, width, top, bottom, count)
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_point(r: &mut Ring, x: f32, y: f32, now: f64) -> Step {
        r.point(x, y, now)
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_stick(r: &mut Ring, x: f32, y: f32, now: f64) -> Step {
        r.stick(x, y, now)
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_turn(r: &mut Ring, by: i32, now: f64) -> Step {
        r.turn(by, now)
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_arrow(r: &mut Ring, dx: i32, dy: i32, now: f64) -> Step {
        r.arrow(dx, dy, now)
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_choose(r: &mut Ring) -> Step {
        r.choose()
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_close(r: &mut Ring) {
        r.close()
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn live_ring_icon(r: &Ring, i: usize) -> RingPoint {
        let (x, y) = r.icon(i);
        RingPoint { x, y }
    }
    /// The band (i < 0) or the lit wedge's outline.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn live_ring_outline(r: &Ring, i: i32, out: *mut RingPoint, cap: usize) -> usize {
        unsafe { give(if i < 0 { r.band() } else { r.wedge(i as usize) }, out, cap) }
    }
    /// Two points for each hairline.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn live_ring_borders(r: &Ring, out: *mut RingPoint, cap: usize) -> usize {
        unsafe { give(r.borders().into_iter().flat_map(|(a, b)| [a, b]), out, cap) }
    }
    /// The names' middles, for `count` boxes of these widths.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn live_ring_names(r: &Ring, sizes: *const f32, count: usize, h: f32, width: f32, out: *mut RingPoint) -> usize {
        // An empty list may come without an address.
        if count == 0 {
            return 0;
        }
        unsafe { give(r.names(std::slice::from_raw_parts(sizes, count), h, width), out, count) }
    }
    /// The keys behind a spot, up to `cap`; 0 when it isn't one of the computer's.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn live_ring_keys(id: *const c_char, mac: bool, windows: bool, out: *mut u16, cap: usize) -> usize {
        let k = keys(unsafe { CStr::from_ptr(id) }.to_str().unwrap_or(""), mac, windows);
        let n = k.len().min(cap);
        unsafe { std::ptr::copy_nonoverlapping(k.as_ptr(), out, n) };
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pull from the left edge at mid-height of a 900 x 600 screen.
    fn pulled(count: usize) -> Ring {
        let mut r = Ring::new(1.);
        assert!(r.down(6., 300., 900., 0., 600., count));
        for i in 1..=17 {
            r.moved(6. + i as f32 * 4., 300., i as f64 * 0.01);
        }
        assert_eq!((r.phase, r.lit, r.out), (Phase::Pulled, -1, 1.));
        r
    }

    #[test]
    fn a_ring_without_spots_has_no_wedges() {
        assert!(Ring::new(1.).wedge(0).is_empty());
        let r = pulled(6);
        assert!(!r.wedge(5).is_empty() && r.wedge(6).is_empty());
        let mut out = [];
        assert_eq!(unsafe { c::live_ring_names(&r, std::ptr::null(), 0, 20., 900., out.as_mut_ptr()) }, 0);
        assert_eq!(unsafe { c::live_ring_outline(&Ring::new(1.), 0, out.as_mut_ptr(), 0) }, 0);
    }

    #[test]
    fn letting_go_early_leaves_it_open_and_the_center_closes_after_a_spot() {
        let mut r = pulled(6);
        assert_eq!(r.up(74., 300., 1.), Step::Waits);
        // A tap on Search, straight in.
        assert_eq!(r.up(r.x + ICON, r.y, 2.), Step::Take);
        assert_eq!(r.lit, 3);
        let mut r = pulled(6);
        r.moved(180., 300., 1.);
        assert_eq!((r.lit, r.closes), (3, true));
        r.moved(r.x + 5., 300., 1.2);
        assert_eq!(r.up(r.x + 5., 300., 1.4), Step::Closed);
        // Waiting, the center and outside close.
        for at in [(0., 0.), (300., 0.), (-70., 0.)] {
            let mut r = pulled(6);
            r.up(74., 300., 1.);
            assert_eq!(r.up(r.x + at.0, r.y + at.1, 2.), Step::Closed, "{at:?}");
        }
    }

    #[test]
    fn every_spot_from_both_edges_at_any_distance() {
        for n in 1..=MOST_PULLED {
            for i in 0..n {
                for far in [60., 90., 170.] {
                    for left in [true, false] {
                        let mut r = Ring::new(1.);
                        let m = |x: f32| if left { x } else { 900. - x };
                        assert!(r.down(m(6.), 300., 900., 0., 600., n));
                        for s in 1..=17 {
                            r.moved(m(6. + s as f32 * 4.), 300., s as f64 * 0.01);
                        }
                        let (x, y) = r.icon(i);
                        for s in 1..=10 {
                            let q = far / ICON * s as f32 / 10.;
                            r.moved(r.x + x * q, r.y + y * q, 0.2 + s as f64 * 0.01);
                        }
                        assert_eq!(r.up(r.x + x * far / ICON, r.y + y * far / ICON, 1.), Step::Take);
                        assert_eq!(r.lit, i as i8, "{n} spots, {far} away, left {left}");
                    }
                }
            }
        }
    }

    #[test]
    fn what_is_no_pull_goes_back_to_the_picture() {
        let mut r = Ring::new(1.);
        assert!(!r.down(100., 300., 900., 0., 600., 6));
        assert!(r.down(6., 300., 900., 0., 600., 6));
        assert_eq!(r.moved(8., 330., 0.1), Step::GiveBack);
        assert!(r.down(895., 300., 900., 0., 600., 6));
        assert_eq!(r.up(894., 301., 0.1), Step::GiveBack);
        assert!(!r.shown());
    }

    #[test]
    fn a_rolling_thumb_changes_nothing_and_a_border_holds_on() {
        let mut r = pulled(6);
        let at = |r: &Ring, d: f32| {
            let (x, y) = on(80., d);
            (r.x + x, r.y + y)
        };
        let (x, y) = at(&r, 90.);
        r.moved(x, y, 1.);
        r.still = true;
        let (x, y) = at(&r, 90. + STEP / 2. + 4.);
        r.moved(x, y, 1.1);
        assert_eq!(r.lit, 3);
        let (x, y) = at(&r, 90. + STEP / 2. + 8.);
        r.moved(x, y, 1.2);
        assert_eq!(r.lit, 4);
        assert_eq!(r.up(x, y, 1.22), Step::Take);
        assert_eq!(r.lit, 3);
    }

    #[test]
    fn mouse_stick_and_keys_on_a_whole_ring() {
        let mut r = Ring::new(1.);
        r.open(20., 20., 900., 600., 6);
        assert_eq!((r.x, r.y), (OUTER + 8. + NAME, OUTER + 34.));
        for i in 0..6 {
            let (x, y) = r.icon(i);
            r.point(r.x + x, r.y + y, 0.);
            assert_eq!(r.lit, i as i8);
            r.stick(x / ICON, y / ICON, 0.);
            assert_eq!(r.lit, i as i8);
        }
        assert_eq!(r.stick(0.1, 0., 0.), Step::Nothing);
        assert_eq!(r.lit, 5);
        r.turn(1, 0.);
        assert_eq!(r.lit, 0);
        r.point(r.x, r.y, 0.);
        assert_eq!(r.choose(), Step::Closed);
    }

    #[test]
    fn adding_a_spot_moves_none_above_it_and_everything_stays_on_the_screen() {
        for n in [2, 4, 6] {
            for i in 0..n {
                assert_eq!(spot(n, false, i), spot(n + 1, false, i));
            }
        }
        for n in [7, 8] {
            let mut r = pulled(n);
            r.reach = HUB;
            r.settle(300.);
            assert!(r.band().iter().all(|p| r.x + p.0 > 4.));
        }
        for (n, whole) in [(6, false), (7, false), (8, false), (6, true), (8, true)] {
            let mut r = Ring::new(1.);
            if whole { r.open(450., 300., 900., 600., n) } else { r.open_side(true, 300., 900., 0., 600., n) }
            let w = vec![84.; n];
            let at = r.names(&w, 26., 900.);
            for i in 0..n {
                assert!(r.x + at[i].0 - 42. >= 5.9, "{n} {whole} {i}");
                for j in 0..i {
                    assert!((at[i].0 - at[j].0).abs() >= 84. || (at[i].1 - at[j].1).abs() >= 26., "{n} {whole}: {i} over {j} {at:?}");
                }
            }
        }
    }

    #[test]
    fn arrows_go_the_way_they_point() {
        let mut r = Ring::new(1.);
        r.open(450., 300., 900., 600., 6); // 2 on top, clockwise, 5 at the bottom
        let mut go = |dx, dy| {
            r.arrow(dx, dy, 1.);
            r.lit
        };
        assert_eq!([go(0, -1), go(0, -1), go(1, 0), go(0, 1), go(0, 1), go(0, 1)], [2, 2, 3, 4, 5, 5]);
        assert_eq!([go(-1, 0), go(0, -1), go(0, -1), go(1, 0)], [0, 1, 2, 3]);
        r.open_side(false, 300., 900., 0., 600., 6);
        r.arrow(-1, 0, 1.);
        assert_eq!(r.lit, 3);
        for _ in 0..9 {
            r.arrow(0, -1, 1.);
        }
        r.arrow(1, 0, 1.);
        assert_eq!(r.lit, 0);
    }

    #[test]
    fn the_last_spot_is_at_the_bottom() {
        for n in 1..=MOST_WHOLE {
            let (a, w) = spot(n, true, n - 1);
            assert!((a - 180.).abs() < 0.01 || (a + 180.).abs() < 0.01, "{a}");
            assert!(n == 1 || (0..n - 1).all(|i| (spot(n, true, i).0 - a).abs() > w - 0.01));
        }
        for left in [true, false] {
            let mut r = Ring::new(1.);
            r.open_side(left, 300., 900., 0., 600., 8);
            assert!((0..7).all(|i| r.icon(i).1 <= r.icon(7).1 || i == 6 && r.icon(i).1 - r.icon(7).1 < 5.));
        }
    }

    #[test]
    fn names_leave_a_ring_at_the_edge_free() {
        for (x, n) in [(0., 6), (900., 6), (60., 8), (450., 4)] {
            let mut r = Ring::new(1.);
            r.open(x, 590., 900., 600., n);
            for (at, w) in r.names(&vec![140.; n], 25., 900.).iter().zip(vec![140.; n]) {
                let near = ((at.0.abs() - w / 2.).max(0.)).hypot((at.1.abs() - 12.5).max(0.));
                assert!(near >= OUTER - 10., "{x} {n}: a name {near} from the middle"); // A corner that is round anyway.
            }
        }
    }

    #[test]
    fn a_wedge_stays_inside_the_band() {
        for whole in [false, true] {
            let mut r = Ring::new(1.);
            if whole { r.open(450., 300., 900., 600., 6) } else { r.open_side(true, 300., 900., 0., 600., 6) }
            for i in 0..6 {
                let (a, w) = spot(6, whole, i);
                for (x, y) in r.wedge(i) {
                    let d = x.hypot(y);
                    assert!(d > INNER + 3.9 && d < OUTER - 3.9);
                    let off = (x.atan2(-y) * 180. / PI - a + 540.).rem_euclid(360.) - 180.;
                    assert!(off.abs() <= w / 2.);
                }
            }
        }
    }

    #[test]
    fn the_computers_own_keys_are_known() {
        for id in ["windows", "search", "return", "escape"] {
            for (mac, windows) in [(true, false), (false, true)] {
                let k = keys(id, mac, windows);
                assert!(!k.is_empty() && k.iter().all(|&u| crate::input::physical_key(u).is_some()));
            }
        }
        assert!(keys("laminar", true, false).is_empty());
        // Every desktop on Linux has its own keys, and Steam needs neither.
        let all = ["escape", "windows", "search", "laminar"];
        assert_eq!(all.map(|id| has(id, false, false)), [true, false, false, true]);
        assert!(all.iter().all(|id| has(id, true, false) && has(id, false, true)));
        assert_eq!(first(all.to_vec(), true), ["escape", "laminar"]);
    }
}
