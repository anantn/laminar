//! Points are local to the panel. Time is supplied by the touch/display clock.
use State::*;
const HOLD: f64 = 0.37;
// A second touch this soon after a tap drags. Duo logs show drags begun
// 38-162 ms after the tap. Slower ones, begun 321-546 ms after it near the
// tap, counted too until two separate taps were
// taken as a drag: now near touches drag only within 0.35 s, and later ones
// are ordinary touches (a hold still drags, a tap clicks).
const TAP_DRAG: f64 = 0.2;
const TAP_DRAG_NEAR: (f64, f64) = (0.35, 40.);
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct TouchPoint {
    pub x: f64,
    pub y: f64,
}
impl TouchPoint {
    fn length(self) -> f64 {
        self.x.hypot(self.y)
    }
    fn delta(self, p: Self) -> Self {
        Self { x: self.x - p.x, y: self.y - p.y }
    }
    fn scale(self, f: f64) -> Self {
        Self { x: self.x * f, y: self.y * f }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct GestureEffect {
    pub kind: i32,
    pub point: TouchPoint,
    pub from: TouchPoint,
    pub factor: f64,
    pub button: u16,
    pub phase: i32,
    pub momentum: i32,
}
#[derive(Default, PartialEq)]
enum State {
    #[default]
    Idle,
    Possible,
    Moving,
    Dragging(u16),
    Scrolling,
    Pinching,
    Ignored,
}
#[derive(Default)]
pub struct GestureState {
    state: State,
    direct: bool,
    count: usize,
    start: TouchPoint,
    last: TouchPoint,
    span: f64,
    began: f64,
    moved: f64,
    heartbeat: f64,
    armed: bool,
    tap_drag: bool,
    vertical: bool,
    taps: Option<(TouchPoint, f64, u8)>,
    right: Option<(TouchPoint, f64)>,
    velocity: TouchPoint,
    coasting: bool,
    output: Vec<GestureEffect>,
}
const ZERO: TouchPoint = TouchPoint { x: 0., y: 0. };
impl GestureState {
    fn emit(&mut self, kind: i32, point: TouchPoint, button: u16) {
        self.output.push(GestureEffect { kind, point, button, ..Default::default() });
    }
    fn absolute(&mut self, p: TouchPoint) {
        if self.direct {
            self.emit(8, p, 0)
        }
    }
    fn click(&mut self, b: u16, p: TouchPoint) {
        self.absolute(p);
        self.emit(2, ZERO, b)
    }
    fn flush(&mut self) {
        if let Some((p, _)) = self.right.take() {
            self.click(1, p)
        }
    }
    fn scroll(&mut self, point: TouchPoint, phase: i32, momentum: i32) {
        self.output.push(GestureEffect { kind: 3, point, phase, momentum, ..Default::default() })
    }
    fn brake(&mut self) {
        if self.coasting {
            self.scroll(ZERO, 0, 3);
            self.coasting = false
        }
    }
    fn finish(&mut self, t: f64, cancel: bool) {
        match self.state {
            Dragging(b) => self.emit(7, ZERO, b),
            Scrolling => {
                self.scroll(ZERO, 4, 0);
                if !cancel && t - self.moved < 0.09 && self.velocity.length() >= 1. {
                    self.coasting = true;
                    self.scroll(self.velocity, 0, 1);
                }
            }
            Possible if !cancel && self.count == 2 => {
                if self.right.is_some_and(|(p, time)| {
                    self.began - time <= 0.30 && p.delta(self.start).length() <= 24.
                }) {
                    self.right = None;
                    self.emit(10, ZERO, 0)
                } else {
                    self.flush();
                    self.right = Some((self.start, t))
                }
            }
            Possible if !cancel => {
                self.flush();
                if self.count == 3 {
                    // A quick tap shows or hides the keyboard;
                    // held, it middle-clicks.
                    if t - self.began < HOLD {
                        self.emit(12, ZERO, 0)
                    } else {
                        self.click(2, self.start)
                    }
                } else if self.armed || t - self.began >= HOLD {
                    self.click(1, self.start);
                    self.taps = None;
                } else {
                    let (p, _, n) = self
                        .taps
                        .filter(|&(p, time, n)| {
                            n < 3 && t - time <= 0.30 && p.delta(self.start).length() <= 24.
                        })
                        .unwrap_or((self.start, t, 0));
                    self.click(0, p);
                    self.taps = Some((p, t, n + 1))
                }
            }
            _ => {}
        }
        self.state = Idle;
        if cancel {
            self.taps = None;
            self.right = None;
            self.brake()
        }
    }
    fn tick(&mut self, t: f64) {
        // Tap, then touch and hold: press now so a selection can start
        // before the finger moves, as on a Mac trackpad.
        if self.state == Possible && self.tap_drag && t >= self.began + HOLD {
            self.absolute(self.start);
            self.emit(11, ZERO, 0);
            self.emit(6, ZERO, 0);
            self.heartbeat = t;
            self.state = Dragging(0);
        }
        if self.state == Possible && self.count <= 2 && !self.armed && t >= self.began + HOLD {
            self.armed = true;
            self.emit(11, ZERO, 0);
        }
        if matches!(self.state, Dragging(_)) && t >= self.heartbeat + 0.5 {
            self.heartbeat = t;
            self.emit(1, ZERO, 0)
        }
        if self.coasting {
            self.velocity = self.velocity.scale(0.95);
            if self.velocity.length() < 1. {
                self.brake()
            } else {
                self.scroll(self.velocity, 0, 2)
            }
        }
    }
    fn motion(&mut self, p: TouchPoint, distance: f64, t: f64) {
        let delta = p.delta(self.last);
        if self.state == Possible {
            let pinch = self.count == 2
                && (distance - self.span).abs() >= (self.span * 0.07).clamp(7., 14.);
            if !pinch && p.delta(self.start).length() <= 8. {
                return;
            }
            self.taps = None;
            self.flush();
            // Touch (direct) follows a touch screen Mac: one finger swipes
            // to scroll what's under it, touch and hold then move drags,
            // and two fingers belong to the view (pinch zooms, slide pans).
            let quick = t - self.began < HOLD && !self.armed;
            self.state = if pinch || (self.direct && self.count == 2) {
                Pinching
            } else if self.count == 3 {
                Ignored
            } else if (self.count == 2 || self.direct) && quick {
                self.vertical = delta.y.abs() >= delta.x.abs();
                self.absolute(self.start);
                self.scroll(ZERO, 1, 0);
                Scrolling
            } else if self.direct || self.tap_drag || t - self.began >= HOLD {
                let b = u16::from(self.count == 2);
                self.absolute(self.start);
                self.emit(6, ZERO, b);
                self.heartbeat = t;
                Dragging(b)
            } else {
                Moving
            }
        }
        match self.state {
            Moving | Dragging(_) if delta != ZERO => {
                if self.direct {
                    self.absolute(p)
                } else {
                    // Quantize endpoints, not samples. A series of subpixel
                    // moves must travel as far as one fast swipe.
                    let offset = |v: TouchPoint| {
                        let p = v.delta(self.start).scale(2.);
                        TouchPoint { x: p.x.round(), y: p.y.round() }
                    };
                    let pixels = offset(p).delta(offset(self.last));
                    if pixels != ZERO {
                        self.emit(1, pixels, 0)
                    }
                }
            }
            Pinching => {
                self.output.push(GestureEffect {
                    kind: 9,
                    point: p,
                    from: self.last,
                    factor: distance.max(1.) / self.span.max(1.),
                    ..Default::default()
                });
                self.span = distance;
            }
            Scrolling => {
                let mut d = delta;
                if self.vertical {
                    d.x = 0.
                } else {
                    d.y = 0.
                }
                if d != ZERO {
                    self.velocity = d.scale(1. / (120. * (t - self.moved)).max(1.));
                    self.scroll(d, 2, 0);
                    self.moved = t;
                }
            }
            _ => {}
        }
        self.last = p;
    }
    pub fn feed(
        &mut self,
        kind: i32,
        points: &[TouchPoint],
        t: f64,
        direct: bool,
    ) -> &[GestureEffect] {
        self.output.clear();
        if kind == 3 {
            self.finish(t, true);
            return &self.output;
        }
        if self.direct != direct {
            self.finish(t, true);
            self.direct = direct
        }
        if let Some((_, at)) = self.right
            && t >= at + 0.30
            && (self.state == Idle || self.began - at > 0.30 || t >= self.began + 0.30)
        {
            self.flush()
        }
        let n = points.len();
        let mut p = ZERO;
        for q in points {
            p.x += q.x;
            p.y += q.y
        }
        p = p.scale(1. / n.max(1) as f64);
        let distance = if n == 2 { points[0].delta(points[1]).length() } else { 0. };
        match kind {
            0 => {
                self.brake();
                if !matches!(self.state, Idle | Possible) || !(1..=3).contains(&n) {
                    self.finish(t, true);
                    self.state = Ignored;
                } else {
                    self.state = Possible;
                    self.count = n;
                    self.start = p;
                    self.last = p;
                    self.span = distance;
                    self.began = t;
                    self.moved = t;
                    self.armed = false;
                    if n > 1 {
                        self.taps = None
                    }
                    self.tap_drag = !direct
                        && n == 1
                        && self.taps.is_some_and(|(q, at, _)| {
                            t - at <= TAP_DRAG
                                || (t - at <= TAP_DRAG_NEAR.0
                                    && q.delta(p).length() <= TAP_DRAG_NEAR.1)
                        })
                }
            }
            1 if n == self.count && !matches!(self.state, Idle | Ignored) => {
                self.motion(p, distance, t)
            }
            2 => self.finish(t, false),
            4 => self.tick(t),
            5 => self.brake(),
            _ => {}
        }
        &self.output
    }
}
#[unsafe(no_mangle)]
extern "C" fn live_gestures() -> *mut GestureState {
    Box::into_raw(Box::default())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn live_gestures_free(g: *mut GestureState) {
    unsafe { drop(Box::from_raw(g)) }
}
/// Begin, move, end, cancel, tick, brake (0..5). Returned effects are
/// borrowed until the next feed. Kinds 9/10/11 mean pinch, fit and armed.
#[unsafe(no_mangle)]
unsafe extern "C" fn live_gesture_feed(
    g: &mut GestureState,
    kind: i32,
    p: *const TouchPoint,
    n: usize,
    t: f64,
    direct: bool,
    count: &mut usize,
) -> *const GestureEffect {
    let points = if n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(p, n) } };
    let effects = g.feed(kind, points, t, direct);
    *count = effects.len();
    effects.as_ptr()
}
#[unsafe(no_mangle)]
pub extern "C" fn live_gesture_tick(g: &GestureState, t: f64) -> f64 {
    if g.coasting {
        t + 1. / 120.
    } else if matches!(g.state, Dragging(_)) {
        g.heartbeat + 0.5
    } else if let Some((_, at)) = g.right {
        if g.state == Possible && g.began - at <= 0.30 { g.began + 0.30 } else { at + 0.30 }
    } else if g.state == Possible && (g.tap_drag || !g.armed) && g.count <= 2 {
        g.began + HOLD
    } else {
        -1.
    }
}

#[test]
fn touch_swipe_scrolls_and_two_fingers_move_the_view() {
    let mut g = GestureState::default();
    let p = TouchPoint { x: 100., y: 100. };
    let q = TouchPoint { x: 100., y: 160. };
    g.feed(0, &[p], 0., true);
    let kinds: Vec<_> = g.feed(1, &[q], 0.05, true).iter().map(|e| (e.kind, e.phase)).collect();
    assert_eq!(kinds, [(8, 0), (3, 1), (3, 2)]);
    assert_eq!(g.feed(2, &[], 0.1, true).iter().map(|e| e.kind).next(), Some(3));
    // Two fingers, no spread: the view moves, the computer gets nothing.
    let a = [TouchPoint { x: 80., y: 100. }, TouchPoint { x: 120., y: 100. }];
    let b = [TouchPoint { x: 80., y: 140. }, TouchPoint { x: 120., y: 140. }];
    g.feed(0, &a, 1., true);
    let e = g.feed(1, &b, 1.05, true);
    assert!(e.iter().all(|e| e.kind == 9), "{e:?}");
    g.feed(2, &[], 1.1, true);
    // Touch and hold, then move: drag.
    g.feed(0, &[p], 2., true);
    assert_eq!(g.feed(4, &[], 2.4, true)[0].kind, 11);
    assert!(g.feed(1, &[q], 2.5, true).iter().any(|e| e.kind == 6));
    assert!(g.feed(2, &[], 2.6, true).iter().any(|e| e.kind == 7));
}

#[test]
fn win6_precision_drag() {
    let mut g = GestureState::default();
    g.feed(0, &[ZERO], 0., false);
    let mut total = 0.;
    for i in 0..=100 {
        let p = TouchPoint { x: 10. + i as f64 * 0.1, y: 0. };
        for e in g.feed(1, &[p], 0.4 + i as f64 * 0.01, false) {
            total += e.point.x.round();
        }
    }
    assert_eq!(total, 40.);
    assert_eq!(g.feed(2, &[], 1.41, false)[0].kind, 7);
}

#[test]
fn win6_drag_and_selection_through_input_policy() {
    use crate::{Action, input::*};
    for direct in [false, true] {
        for steps in [1, 24] {
            let mut g = GestureState::default();
            let mut policy = InputPolicy::default();
            let mut held = false;
            let mut x = 450;
            let mut edges = Vec::new();
            let mut sample = |kind, t, dx| {
                assert!(!live_drag_expired(&mut policy, t));
                let p = TouchPoint { x: if direct { 450. + dx } else { dx / 2. }, y: 0. };
                for e in g.feed(kind, &[p], t, direct) {
                    let action = Action {
                        kind: e.kind,
                        key: e.button,
                        x: e.point.x.round() as i32,
                        ..Default::default()
                    };
                    assert!(live_translate(&mut policy, action, t, &mut Injection::default()));
                    match action.kind {
                        6 | 7 => {
                            held = action.kind == 6;
                            edges.push((held, x));
                        }
                        1 => {
                            assert!(held);
                            x += action.x
                        }
                        8 => x = action.x,
                        _ => panic!("unexpected gesture effect"),
                    }
                }
            };
            sample(0, 0., 0.);
            let mut t = 0.41;
            for i in 1..=steps {
                t += 0.017;
                sample(1, t, 400. * i as f64 / steps as f64);
                if i == steps / 2 {
                    for _ in 0..26 {
                        t += 0.1;
                        sample(4, t, 0.);
                    }
                }
            }
            sample(2, t, 0.);
            assert_eq!(edges, [(true, 450), (false, 850)]);
        }
    }
}

/// Replays the touches of five sessions on a folding iPhone (tests/gestures)
/// and checks what each touch that followed a tap became.
#[test]
fn duo_tap_drag_replay() {
    #[derive(Debug, PartialEq, Clone, Copy)]
    enum Outcome {
        Drag,
        Move,
        Click,
        Right,
    }
    use Outcome::*;
    let sessions: [(&str, &str, &[Outcome]); 5] = [
        (
            "duo-1",
            include_str!("../../../tests/gestures/duo-1.csv"),
            &[Move, Click, Drag, Drag, Click, Right, Move, Drag, Drag, Drag, Drag, Drag],
        ),
        (
            "duo-2",
            include_str!("../../../tests/gestures/duo-2.csv"),
            &[Click, Click, Move, Click, Click, Click],
        ),
        ("duo-3", include_str!("../../../tests/gestures/duo-3.csv"), &[Click, Move]),
        (
            "duo-4",
            include_str!("../../../tests/gestures/duo-4.csv"),
            &[Move, Click, Click],
        ),
        (
            "duo-5",
            include_str!("../../../tests/gestures/duo-5.csv"),
            &[Drag, Drag, Click],
        ),
    ];
    for (name, csv, expected) in sessions {
        let mut g = GestureState::default();
        let mut outcomes = Vec::new();
        // Whether the touch in progress followed a tap, and what it did.
        let mut current: Option<Option<Outcome>> = None;
        let mut tapped_at: Option<f64> = None;
        let mut held = false;
        let mut now = 0.;
        let run = |g: &mut GestureState,
                   kind,
                   points: &[TouchPoint],
                   t: f64,
                   current: &mut Option<Option<Outcome>>| {
            let effects = g.feed(kind, points, t, false).to_vec();
            for e in &effects {
                if let Some(o) = current.as_mut() {
                    match e.kind {
                        6 if e.button == 0 => *o = Some(Drag),
                        1 if o.is_none() && e.point != ZERO => *o = Some(Move),
                        2 if o.is_none() => *o = Some(if e.button == 1 { Right } else { Click }),
                        _ => {}
                    }
                }
            }
            effects
        };
        for line in csv.lines().skip(1) {
            let f: Vec<&str> = line.split(',').collect();
            let t = f[0].parse::<f64>().unwrap() / 1000.;
            let n: usize = f[3].parse().unwrap();
            let p = TouchPoint { x: f[4].parse().unwrap(), y: f[5].parse().unwrap() };
            // Only the first point is logged; spread the rest evenly.
            let points: Vec<_> =
                (0..n).map(|i| TouchPoint { x: p.x + 80. * i as f64, y: p.y }).collect();
            let kind = match f[2] {
                "begin" => 0,
                "move" => 1,
                "end" => 2,
                "cancel" => 3,
                "momentum" => 5,
                _ => continue, // ticks are regenerated below
            };
            // Fire the timer the app would have fired before this sample.
            loop {
                let due = live_gesture_tick(&g, now);
                if due < 0. || due > t {
                    break;
                }
                now = due.max(now);
                run(&mut g, 4, &[], now, &mut current);
            }
            now = now.max(t);
            if kind == 0 {
                current = None;
                if n == 1
                    && let Some(at) = tapped_at
                    && t - at < 0.7
                {
                    current = Some(None);
                }
                held = false;
            }
            let effects = run(&mut g, kind, &points, t, &mut current);
            held |= effects.iter().any(|e| e.kind == 6);
            if kind == 2 || kind == 3 {
                tapped_at = effects.iter().any(|e| e.kind == 2 && e.button == 0).then_some(t);
                if held {
                    assert!(
                        effects.iter().any(|e| e.kind == 7),
                        "{name}: drag not released at {t}"
                    );
                    held = false;
                }
                if let Some(o) = current.take() {
                    outcomes.push(o.unwrap_or(Click));
                }
            }
        }
        assert_eq!(outcomes, expected, "{name}");
    }
}

#[test]
fn three_fingers_tapped_toggle_the_keyboard_and_held_middle_click() {
    let three = [TouchPoint { x: 80., y: 100. }, TouchPoint { x: 120., y: 100. }, TouchPoint { x: 160., y: 100. }];
    let mut g = GestureState::default();
    g.feed(0, &three, 0., true);
    let kinds: Vec<_> = g.feed(2, &[], 0.1, true).iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [12], "a quick tap is the keyboard, nothing reaches the computer");
    let mut g = GestureState::default();
    g.feed(0, &three, 0., true);
    let held: Vec<_> = g.feed(2, &[], 1.0, true).iter().map(|e| e.kind).collect();
    assert!(!held.contains(&12) && !held.is_empty(), "held, it clicks: {held:?}");
}
