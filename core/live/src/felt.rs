//! How a session feels to the person at the viewer right now, for the mark in
//! its bar. Sessions judges the same three things afterwards (`judge` in
//! history.rs). The network by itself doesn't count: a lost packet that came
//! again in time, or a slow round trip under a still picture, is nothing
//! anyone notices.
use std::collections::VecDeque;

const MS: u64 = 1_000_000;
const SECOND: u64 = 1000 * MS;
/// A picture this late is a stutter people see (`STUTTER` in history.rs).
pub(crate) const STUTTER: u64 = 250 * MS;
/// Longer than this and nothing was being shown at all: a window that was
/// hidden, or a silence the bar has already told as red.
const AWAY: u64 = 2500 * MS;
/// A picture this late counts toward a choppy second, and this much of a
/// second spent waiting for late pictures makes one. 30 a second by choice, of
/// a screen captured at 240, isn't late.
const LATE: u64 = 30 * MS;
const CHOPPY: u64 = 500 * MS;
/// Captures at most this far apart are a screen that moves.
const MOVING: u64 = 50 * MS;
/// The delay has to stay high this many seconds to count.
const SLOW: u32 = 3;
/// Filled-in pieces of sound (20 ms each) in a second that make it break up.
/// Every sound that stops has one or two.
const BROKEN: u64 = 5;
/// How long the mark stays yellow after the last thing felt.
const HOLD: u64 = 2 * SECOND;

const SETTLES: u64 = 3 * SECOND;

struct Picture {
    generation: u32,
    /// The host's captures, counted: a jump means it had newer ones between.
    id: u64,
    capture: u64,
    offset: i64,
    /// When the display took it.
    taken: u64,
}

#[derive(Default)]
pub struct Felt {
    /// Pictures decoded and not yet shown.
    open: VecDeque<Picture>,
    /// The display says when it showed a picture.
    told: bool,
    /// The first picture. How a session settles in its first seconds says
    /// nothing about how it does.
    first: u64,
    /// The last new picture: which capture, its time, when it was shown.
    last: Option<(u64, u64, u64)>,
    /// It came right after the one before.
    moved: bool,
    /// The second being filled: its start, its delays, its time overdue.
    start: u64,
    delays: Vec<u64>,
    overdue: u64,
    /// The typical delay of each second of the last minute with new pictures.
    usual: VecDeque<u64>,
    slow: u32,
    choppy: u32,
    /// Pieces of sound filled in so far, and at the start of this second.
    filled: (u64, u64, u64),
    until: u64,
}

fn middle(all: impl Iterator<Item = u64>) -> Option<u64> {
    let mut all: Vec<_> = all.collect();
    all.sort_unstable();
    all.get(all.len() / 2).copied()
}

impl Felt {
    /// Whether something was felt just now: the mark is yellow. Red is the
    /// app's to say, which knows from its own clock that nothing arrives.
    pub fn rough(&self, now: u64) -> bool {
        now < self.until && now.saturating_sub(self.first) >= SETTLES
    }
    pub fn decoded(&mut self, generation: u32, id: u64, capture: u64, offset: i64) {
        if self.open.len() == 64 {
            self.open.pop_front();
        }
        self.open.push_back(Picture { generation, id, capture, offset, taken: 0 });
    }
    /// As `Frames::shown`: when the display took a picture and, on viewers that
    /// learn it, when it showed it.
    pub fn shown(&mut self, generation: u32, submitted: u64, shown: u64) {
        self.told |= shown != 0;
        let Some(p) = self.open.iter_mut().rev().find(|p| p.generation == generation) else { return };
        p.taken = p.taken.max(submitted);
        let Picture { id, capture, offset, taken, .. } = *p;
        // Never before the display took it: some systems say a time long past.
        let at = if self.told { shown.max(taken) } else { submitted };
        if self.told && shown == 0 || at == 0 || capture == 0 {
            return;
        }
        self.open.retain(|p| p.generation > generation);
        if self.first == 0 {
            self.first = at;
        }
        self.turn(at);
        // The same moment once more, only sharper: it's neither late nor a new picture.
        if self.last.is_some_and(|(_, c, _)| c == capture) {
            return;
        }
        self.delays.push((at as i64).saturating_add(offset).max(0) as u64);
        if let Some(d) = self.delays.last_mut() {
            *d = d.saturating_sub(capture);
        }
        if let Some((i, c, t)) = self.last.replace((id, capture, at)) {
            // Overdue: longer than the host's own gap between captures. Those
            // it left out were newer pictures that didn't come, if the screen
            // was moving, there and here. Else they had nothing new in them.
            let gap = capture.saturating_sub(c);
            let own = gap / id.saturating_sub(i).max(1);
            let moves = own <= MOVING;
            let own = if moves && self.moved { own } else { gap };
            self.moved = moves;
            let overdue = at.saturating_sub(t).saturating_sub(own);
            if (STUTTER..AWAY).contains(&overdue) {
                self.until = at + HOLD;
            }
            if (LATE..AWAY).contains(&overdue) {
                self.overdue += overdue;
            }
        }
    }
    /// Pieces of sound filled in since the sound began. A count that went back
    /// is a new one.
    pub fn sound(&mut self, now: u64, filled: u64) {
        let (at, was, last) = &mut self.filled;
        if now.saturating_sub(*at) >= SECOND || filled < *last {
            (*at, *was) = (now, filled.min(*last));
        }
        *last = filled;
        if filled - *was >= BROKEN {
            self.until = self.until.max(now + HOLD);
        }
    }
    /// Close the second before `at`, if it is over.
    fn turn(&mut self, at: u64) {
        let past = at.saturating_sub(self.start);
        if past < SECOND {
            return;
        }
        if let Some(delay) = middle(self.delays.drain(..)) {
            // High for this session: 40 ms over the usual, but 100 ms is never
            // called high and 200 ms always is.
            let usual = middle(self.usual.iter().copied()).filter(|_| self.usual.len() >= 10);
            let high = usual.map_or(200 * MS, |u| (u + 40 * MS).clamp(100 * MS, 200 * MS));
            self.slow = if delay > high { self.slow + 1 } else { 0 };
            self.choppy = if self.overdue >= CHOPPY { self.choppy + 1 } else { 0 };
            if self.usual.len() == 60 {
                self.usual.pop_front();
            }
            self.usual.push_back(delay);
            if self.slow >= SLOW || self.choppy >= 2 {
                self.until = self.until.max(self.start + SECOND + HOLD);
            }
        }
        self.overdue = 0;
        // A pause between: what came before says nothing about now.
        if past >= 2 * SECOND {
            (self.slow, self.choppy) = (0, 0);
            self.start = at;
        } else {
            self.start += SECOND;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TICK: u64 = 50 * MS / 3;

    /// Feeds pictures and says in which of its seconds the mark was yellow.
    struct Play {
        felt: Felt,
        n: u32,
        id: u64,
        yellow: Vec<u64>,
    }
    impl Play {
        fn new() -> Self {
            Self { felt: Felt::default(), n: 0, id: 0, yellow: vec![] }
        }
        /// A picture captured at `capture` that shows `delay` later.
        fn show(&mut self, capture: u64, delay: u64) {
            (self.n, self.id) = (self.n + 1, self.id + 1);
            // The other computer's clock is 5 s ahead.
            self.felt.decoded(self.n, self.id, capture + 5 * SECOND, 5 * SECOND as i64);
            self.felt.shown(self.n, capture + delay, 0);
            if self.felt.rough(capture + delay) {
                self.yellow.push((capture + delay) / SECOND);
                self.yellow.dedup();
            }
        }
        /// 60 captures a second for a while, `delay` by the time since `from`:
        /// none for one that isn't sent.
        fn run(mut self, from: u64, seconds: u64, delay: impl Fn(u64) -> Option<u64>) -> Self {
            for i in 0..seconds * 60 {
                if let Some(d) = delay(i * TICK) {
                    self.show(from * SECOND + i * TICK, d);
                } else {
                    self.id += 1;
                }
            }
            self
        }
    }

    #[test]
    fn smooth_stays_well() {
        assert!(Play::new().run(10, 60, |_| Some(20 * MS)).yellow.is_empty());
        // A picture lost now and then, as on Wi-Fi.
        let lost = |t: u64| (t / TICK % 40 != 7).then_some(30 * MS);
        assert!(Play::new().run(10, 60, lost).yellow.is_empty());
        // A phone network's delay, high but steady, and 100 to 140 ms of it.
        let far = |t: u64| Some((100 + t / SECOND % 3 * 20) * MS);
        assert!(Play::new().run(10, 60, far).yellow.is_empty());
        // Still for a minute, then a letter.
        let mut p = Play::new().run(10, 20, |_| Some(20 * MS));
        p.show(90 * SECOND, 20 * MS);
        assert!(p.yellow.is_empty());
    }
    /// A page that rests is sent again until it's sharp, up to half a second later.
    #[test]
    fn a_picture_that_gets_sharper_is_no_stutter() {
        let mut p = Play::new().run(10, 60, |_| Some(20 * MS));
        let (capture, id) = (70 * SECOND, p.id + 1);
        for delay in [20 * MS, 90 * MS, 400 * MS] {
            p.id = id - 1;
            p.show(capture, delay);
        }
        let p = p.run(71, 10, |_| Some(20 * MS));
        assert!(p.yellow.is_empty(), "{:?}", p.yellow);
    }
    #[test]
    fn a_stutter_shows_for_two_seconds() {
        // The host's captures went on, but none came.
        let gone = |t: u64| (!(5000 * MS..5300 * MS).contains(&t)).then_some(20 * MS);
        assert_eq!(Play::new().run(10, 30, gone).yellow, [15, 16, 17]);
        // The same gap with nothing captured in it is a pause.
        let mut p = Play::new().run(10, 5, |_| Some(20 * MS));
        p.show(15 * SECOND + 300 * MS, 20 * MS);
        assert!(p.yellow.is_empty());
        // Held up on the way and then all at once.
        let held = |t: u64| {
            Some(20 * MS + if (5000 * MS..5400 * MS).contains(&t) { 5400 * MS - t } else { 0 })
        };
        assert_eq!(Play::new().run(10, 30, held).yellow, [15, 16, 17]);
    }
    #[test]
    fn a_delay_that_stays_up_shows_and_goes() {
        let queue = |t: u64| Some(if (20 * SECOND..30 * SECOND).contains(&t) { 180 * MS } else { 30 * MS });
        let yellow = Play::new().run(10, 60, queue).yellow;
        assert_eq!((yellow[0], *yellow.last().unwrap()), (33, 42));
        // Always very late is yellow too.
        assert!(Play::new().run(10, 60, |_| Some(300 * MS)).yellow.len() > 50);
    }
    #[test]
    fn a_slide_show_shows() {
        // Every picture comes, but eight wait for the ninth, all along.
        let slides = |t: u64| Some(30 * MS + (8 - t / TICK % 9) * TICK);
        assert!(Play::new().run(10, 30, slides).yellow.len() > 20);
        // Only every fifth picture comes, 12 a second. Every other is a choice.
        let every = |n: u64| move |t: u64| (t / TICK % n == 0).then_some(30 * MS);
        assert!(Play::new().run(10, 30, every(5)).yellow.len() > 20);
        assert!(Play::new().run(10, 30, every(2)).yellow.is_empty());
    }
    #[test]
    fn sound_that_breaks_up_shows() {
        let mut f = Felt::default();
        // A sound that stops fills in one or two.
        for (t, n) in [(1, 0), (2, 2), (3, 2), (4, 4), (5, 4)] {
            f.sound(t * SECOND, n);
            assert!(!f.rough(t * SECOND));
        }
        f.sound(5 * SECOND + 400 * MS, 9);
        assert!(f.rough(6 * SECOND) && !f.rough(8 * SECOND));
        // A new sound counts from its own start.
        f.sound(9 * SECOND, 0);
        f.sound(9 * SECOND + 500 * MS, 3);
        assert!(!f.rough(9 * SECOND + 500 * MS));
    }
    /// The mark over recorded sessions: LAMINAR_FELT=dir/ID.viewer,…
    #[test]
    #[ignore = "needs recordings"]
    fn over_recorded_sessions() {
        for base in std::env::var("LAMINAR_FELT").unwrap().split(',') {
            let text = crate::frames::expand(std::path::Path::new(base)).unwrap_or_default();
            let (mut f, mut yellow, mut first, mut last) = (Felt::default(), vec![], 0, 0);
            // Stutters, slow seconds, choppy seconds.
            let mut why = [0; 3];
            for line in text.lines() {
                let c: Vec<_> = line.split(',').collect();
                let at = |i: usize| c.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                let Ok(g) = c[0].parse::<u32>() else { continue };
                if c.len() < 15 {
                    continue;
                }
                f.decoded(g, at(1), at(2), c[11].parse().unwrap_or(0));
                let before = f.until;
                f.shown(g, at(7), 0);
                if at(8) != 0 {
                    f.shown(g, 0, at(8));
                }
                last = at(8).max(at(7)).max(last);
                if f.until > before {
                    if std::env::var("LAMINAR_FELT_ROWS").is_ok() {
                        println!("{base} {} s {line}", (last - first) / SECOND);
                    }
                    why[if f.slow >= SLOW { 1 } else if f.choppy >= 2 { 2 } else { 0 }] += 1;
                }
                if first == 0 {
                    first = last;
                }
                if f.rough(last) {
                    yellow.push((last - first) / SECOND);
                    yellow.dedup();
                }
            }
            println!("{base} {} s, yellow in {} for {why:?}: {yellow:?}", (last - first) / SECOND, yellow.len());
        }
    }
}
