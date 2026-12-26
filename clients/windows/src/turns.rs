//! While somebody only watches a film on Linux or Windows, each picture gets a refresh of
//! its own: two that arrive within one follow each other instead of the second
//! replacing the first. One waits at most, for one refresh. After any input
//! pictures go out at once, and so they do in a game that is being played.

/// Counted by the clock. When a picture has been shown, the Deck's compositor
/// may say so only once the next one has come.
pub struct Turns {
    /// Whether presents follow each other now.
    pub on: bool,
    /// The screen says when it has shown a picture, so it can keep the order.
    pub told: bool,
    refresh: f64,
    touched: f64,
    /// Until when the pictures handed over take the screen's refreshes.
    taken: f64,
    /// When the picture is seen whose present had to wait for the screen.
    full: f64,
    /// Until when that isn't awaited, as the present after it waited all the same.
    vain: f64,
    /// Since when every picture is seen more than a refresh after it could have been.
    /// With it, how many were so late, and how many a little less.
    behind: Option<(f64, u32, u32)>,
    late: bool,
    /// When the newest picture came.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub came_at: f64,
    /// The newest picture, and one that is left out if another comes before the time given.
    newest: u32,
    skip: Option<(u32, f64)>,
}

impl Turns {
    pub fn new(hz: f32) -> Self {
        let refresh = 1. / f64::from(if hz > 1. { hz } else { 60. });
        Self { on: false, told: false, refresh, touched: 0., taken: 0., full: 0., vain: 0., behind: None, late: false, came_at: 0., newest: 0, skip: None }
    }
    /// The screen the window is on now.
    pub fn screen(&mut self, hz: f32) {
        self.refresh = Self::new(hz).refresh;
    }
    /// The person pressed, moved or holds something.
    pub fn touched(&mut self, now: f64) {
        self.touched = now;
    }
    pub fn wanted(&self, now: f64, film: bool) -> bool {
        self.told && film && now - self.touched > 1.
    }
    /// Whether a picture has to wait now: another still waits for its refresh.
    /// A present right then would find no free buffer yet and stop the thread
    /// that also reads the network. At 1 every tenth picture was read 6 ms
    /// late on the Deck, at 0.7 4 ms, at 0.4 more pictures were lost.
    pub fn wait(&self, now: f64) -> bool {
        self.skip.is_some_and(|(picture, until)| picture == self.newest && now < until) || now < self.full || self.on && self.taken - now > 0.7 * self.refresh
    }
    /// Presents that go out at once take no turn: there may be more of them
    /// than refreshes.
    pub fn switch(&mut self, on: bool, now: f64) {
        self.on = on;
        self.taken = now;
        (self.behind, self.late, self.skip) = (None, false, None);
    }
    /// A picture was seen so long after it came. At 60 pictures a second on a
    /// 60 Hz screen two that once came close together left one waiting for good, and a film
    /// or a game ran a refresh late until its next pause. After a quarter of a second of
    /// that, one picture is left out. Not when hardly more than a refresh is lost: what
    /// comes just before a refresh would be back in the queue at once. A few such pictures
    /// among the others don't start it afresh: with every tenth of them a film stayed late.
    #[cfg(any(windows, test))]
    pub fn seen(&mut self, now: f64, after: f64) {
        let far = after >= 1.35 * self.refresh;
        if !self.on || after < self.refresh || !far && self.behind.is_none() {
            self.behind = None;
            return;
        }
        let (since, more, less) = self.behind.get_or_insert((now, 0, 0));
        *more += u32::from(far);
        *less += u32::from(!far);
        if *less * 4 > *more {
            self.behind = None;
        } else if far && now - *since > 0.25 {
            self.behind = None;
            self.late = true;
        }
    }
    /// The newest picture to show.
    #[cfg(any(windows, test))]
    pub fn came(&mut self, now: f64, picture: u32) {
        if picture != self.newest {
            (self.newest, self.came_at) = (picture, now);
            self.skip = std::mem::take(&mut self.late).then_some((picture, now + 1.5 * self.refresh));
        }
    }
    /// A present from `now` to `end`. If it had to wait, the screen has as many
    /// pictures as it takes. The next present would wait as well, and what comes
    /// meanwhile would queue behind it: at 60 pictures a second on a 60 Hz screen
    /// such a queue never empties, and the Deck showed films 60 to 140 ms late.
    /// So the next one goes out when this one is seen, and shows the newest.
    /// Only on a screen that says when a picture is seen: elsewhere a present may
    /// take that long by copying the picture, and nothing waits behind it.
    pub fn presented(&mut self, now: f64, end: f64) {
        self.taken = (self.taken.max(now) + self.refresh).min(now + 2. * self.refresh);
        if end - now > 0.5 * self.refresh {
            self.taken = end + self.refresh;
            if now - self.full < 0.5 * self.refresh {
                self.vain = end + 1.;
            } else if self.told && end > self.vain {
                self.full = self.taken;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// When each picture goes out, or never, if a newer one came while it waited.
    fn play(arrivals: &[f64]) -> Vec<(usize, f64)> {
        let mut t = Turns { on: true, ..Turns::new(60.) };
        let (mut out, mut next, mut now) = (vec![], 0, 0.);
        let mut waits = None;
        while next < arrivals.len() || waits.is_some() {
            while next < arrivals.len() && arrivals[next] <= now {
                waits = Some(next);
                next += 1;
            }
            if let Some(i) = waits
                && !t.wait(now)
            {
                t.presented(now, now);
                out.push((i, now));
                waits = None;
            }
            now += 0.0005;
        }
        out
    }

    #[test]
    fn two_pictures_within_a_refresh_both_go_out() {
        // 60 a second, every third one 12 ms late.
        let late = |i: usize| i as f64 / 60. + if i % 3 == 0 { 0.012 } else { 0. };
        let out = play(&(0..120).map(late).collect::<Vec<_>>());
        assert_eq!(out.len(), 120);
        assert!(out.iter().all(|&(i, at)| at - late(i) < 0.017), "{out:?}");
    }

    #[test]
    fn a_slower_film_never_waits() {
        let at = |i: usize| i as f64 / 30.;
        assert!(play(&(0..60).map(at).collect::<Vec<_>>()).iter().all(|&(i, out)| out - at(i) < 0.001));
    }

    #[test]
    fn a_backlog_shows_the_newest() {
        let out = play(&[0., 0.001, 0.002, 0.003, 0.004, 0.005]);
        assert_eq!(out.iter().map(|o| o.0).collect::<Vec<_>>(), [0, 5]);
    }

    #[test]
    fn presents_before_it_began_hold_nothing_back() {
        let mut t = Turns::new(60.);
        for i in 0..2000 {
            t.presented(f64::from(i) * 0.005, f64::from(i) * 0.005);
        }
        t.switch(true, 10.);
        assert!(!t.wait(10.));
        // Nor does a run of presents nobody held back.
        for _ in 0..100 {
            t.presented(10., 10.);
        }
        assert!(t.wait(10.) && !t.wait(10. + 1.4 / 60.));
    }

    /// A screen that takes one picture a refresh and lets one more wait. A picture
    /// is decoded only when the one before has been handed over or replaced, as in
    /// the viewer's loop. Returns how old each was when seen.
    fn ages(arrivals: &[f64], on: bool, gated: bool) -> Vec<f64> {
        let refresh = 1. / 60.;
        let mut t = Turns { on, told: true, ..Turns::new(60.) };
        // The refresh that shows the newest picture handed over.
        let (mut out, mut next, mut now, mut shows) = (vec![], 0, 0., 0f64);
        let mut waits = None;
        while next < arrivals.len() || waits.is_some() {
            if next < arrivals.len() && arrivals[next] <= now {
                waits = Some(next);
                next += 1;
            }
            if let Some(i) = waits
                && !(gated && t.wait(now))
            {
                // It returns once the one before is on the screen.
                let end = now.max(shows * refresh);
                shows = (shows + 1.).max((now / refresh).floor() + 1.);
                t.presented(now, end);
                out.push(shows * refresh - arrivals[i]);
                (waits, now) = (None, end);
            }
            now += 0.0005;
        }
        out
    }

    #[test]
    fn a_burst_leaves_no_queue() {
        // 60 a second, and after a pause of the link five at once.
        let burst: Vec<_> = (0..600).map(|i| (f64::from(i) / 60. + 0.002).max(if i >= 100 { 105. / 60. } else { 0. })).collect();
        let old = ages(&burst, true, false);
        assert!(old[400] > 0.08, "the queue this is about: {}", old[400]);
        for on in [true, false] {
            let new = ages(&burst, on, true);
            assert!(new[130..].iter().all(|&a| a < 0.036), "{on}: {:?}", &new[95..140]);
            // Only what came at once is skipped.
            assert!(new.len() > 590, "{on}: {}", new.len());
        }
    }

    #[test]
    fn a_screen_where_every_present_waits_keeps_its_rate() {
        let refresh = 1. / 60.;
        let mut t = Turns { told: true, ..Turns::new(60.) };
        let (mut now, mut n) = (5., 0);
        while now < 15. {
            if t.wait(now) {
                now += 0.0005;
            } else {
                t.presented(now, now + refresh);
                (now, n) = (now + refresh, n + 1);
            }
        }
        assert!(n > 580, "{n} of 600");
    }

    #[test]
    fn slow_presents_hold_nothing_back() {
        // Each copies the picture for 6 to 11 ms, about half a refresh.
        let mut t = Turns::new(60.);
        for i in 0..600 {
            let now = 5. + f64::from(i) / 60.;
            assert!(!t.wait(now), "picture {i}");
            t.presented(now, now + [0.006, 0.011, 0.009, 0.007][i as usize % 4]);
        }
    }

    /// Windows: a present returns at once and is seen at a refresh of its own, 3 ms after it
    /// at the earliest. How long after its arrival each picture is seen, if at all.
    fn windows(arrivals: &[f64], hz: f64) -> Vec<Option<f64>> {
        let refresh = 1. / hz;
        let mut t = Turns { on: true, told: true, ..Turns::new(hz as f32) };
        let mut out = vec![None; arrivals.len()];
        let (mut next, mut now, mut last, mut waits) = (0, 0., 0f64, None);
        let mut shows = std::collections::VecDeque::new();
        while next < arrivals.len() || waits.is_some() {
            while next < arrivals.len() && arrivals[next] <= now {
                waits = Some(next);
                next += 1;
                t.came(now, next as u32);
            }
            while let Some(&(at, came)) = shows.front()
                && at <= now
            {
                t.seen(now, at - came);
                shows.pop_front();
            }
            if let Some(i) = waits
                && !t.wait(now)
            {
                last = (last + 1.).max(((now + 0.003) / refresh).ceil());
                shows.push_back((last * refresh, t.came_at));
                out[i] = Some(last * refresh - arrivals[i]);
                t.presented(now, now);
                waits = None;
            }
            now += 0.0005;
        }
        out
    }

    #[test]
    fn two_close_pictures_do_not_leave_a_film_a_refresh_late() {
        for phase in 0..16 {
            // After a still page ten pictures come 11 ms apart, then 60 a second.
            let at = |i: usize| 1. + f64::from(phase) / 1000. + if i < 10 { i as f64 * 0.011 } else { 0.11 + (i - 10) as f64 / 60. };
            let out = windows(&(0..600).map(at).collect::<Vec<_>>(), 60.);
            assert!(out[60..].iter().flatten().all(|&a| a < 0.0235), "{phase}: {:?}", &out[60..90]);
            assert!(out[60..].iter().all(Option::is_some), "{phase}");
        }
    }

    #[test]
    fn a_picture_that_comes_a_little_later_now_and_then_leaves_no_film_late() {
        // 10 ms before each refresh, every tenth 5 ms before it.
        let at = |i: usize| 1. + if i < 10 { i as f64 * 0.011 } else { (i as f64 - 4.) / 60. - if i % 10 == 0 { 0.005 } else { 0.010 } };
        let out = windows(&(0..600).map(at).collect::<Vec<_>>(), 60.);
        assert!(out[60..].iter().flatten().all(|&a| a < 0.0235), "{:?}", &out[60..90]);
        assert!(out[60..].iter().all(Option::is_some));
    }

    #[test]
    fn hardly_a_picture_is_left_out_wherever_the_refresh_lies() {
        for hz in [59.94, 60.] {
            for phase in 0..17 {
                // Up to 2 ms early or late.
                let at = |i: usize| 1. + f64::from(phase) / 1000. + i as f64 / 60. + (i * i * 7919 % 41) as f64 / 10_000. - 0.002;
                let out = windows(&(0..1800).map(at).collect::<Vec<_>>(), hz);
                let lost = out.iter().filter(|a| a.is_none()).count();
                let late = out[60..].iter().flatten().filter(|&&a| a > 0.026).count();
                eprintln!("{hz} Hz, {phase} ms: {lost} of 1800 left out, {late} over 26 ms");
                assert!(lost <= 6 && late < 60, "{hz} Hz, {phase} ms: {lost} left out, {late} late");
            }
        }
    }

    #[test]
    fn a_key_ends_it() {
        let mut t = Turns::new(60.);
        t.told = true;
        assert!(t.wanted(5., true) && !t.wanted(5., false));
        t.touched(5.);
        assert!(!t.wanted(5.9, true) && t.wanted(6.1, true));
    }
}
