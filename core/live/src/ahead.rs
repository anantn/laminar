//! How much sound an app keeps ready for its speakers. The loop that fetches
//! it also decodes pictures, and 20 ms run out while a picture takes longer.
//! On 23 Dec 2026 a film with small changes beside it held the Mac's loop up
//! for 24 to 45 ms, four times a second, and each time the sound broke off.
const MS: u64 = 1_000_000;
/// All an app keeps while its loop is quick.
const USUAL: u64 = 20 * MS;
/// More would let lips and voice drift apart.
const MOST: u64 = 80 * MS;
/// Two long passes within this time are more than an accident.
const AGAIN: u64 = 2000 * MS;
/// How long after the last long pass the extra stays, and each part of it after.
const KEPT: u64 = 30_000 * MS;
const PART: u64 = 10 * MS;

pub(super) struct Ahead {
    /// Kept ready now, and on the way to.
    now: u64,
    want: u64,
    last: u64,
    grown: u64,
    /// The last pass that ran the sound out: when, and how long it was.
    long: (u64, u64),
    until: u64,
    /// Pieces of 20 ms that came too late for the speakers, a shorter gap as one.
    pub missed: u64,
}
impl Default for Ahead {
    fn default() -> Self {
        Self { now: USUAL, want: USUAL, last: 0, grown: 0, long: (0, 0), until: 0, missed: 0 }
    }
}
impl Ahead {
    /// The app is about to fetch sound. `plays`: there is some, not silence.
    /// `kept`: the milliseconds the app had ready after the last pass, if that
    /// was more than asked, as some devices take a lot at a time.
    /// Returns the milliseconds to keep ready.
    pub fn pass(&mut self, t: u64, kept: u32, plays: bool) -> u32 {
        let gap = t.saturating_sub(std::mem::replace(&mut self.last, t));
        // The first pass, or the app was away.
        if gap == t || gap > 1000 * MS {
            return (self.now / MS) as u32;
        }
        let ready = self.now.max(u64::from(kept) * MS);
        if gap > ready {
            if plays {
                self.missed += (gap - ready).div_ceil(20 * MS);
            }
            let (at, before) = std::mem::replace(&mut self.long, (t, gap));
            if at > 0 && t - at < AGAIN {
                // Speakers take about 10 ms at a time.
                self.want = self.want.max((gap.max(before) + PART).next_multiple_of(PART)).min(MOST);
                self.until = t + KEPT;
            }
        } else if gap > USUAL && gap + 2 * PART > self.now {
            self.until = t + KEPT; // still needed
        }
        if t > self.until && self.want > USUAL {
            self.want -= PART;
            self.until = t + KEPT / 6;
        }
        // A little at a time: the playout has only so much in hand.
        if self.now > self.want {
            self.now = self.want;
        } else if self.now < self.want && t - self.grown > 100 * MS {
            self.now += PART;
            self.grown = t;
        }
        (self.now / MS) as u32
    }
    /// The app stops asking: the time until it asks again is no gap.
    pub fn pause(&mut self) {
        self.last = 0;
    }
    pub fn ms(&self) -> u32 {
        (self.now / MS) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Passes 5 ms apart for a while, one of `long` ms every `every` ms.
    fn play(a: &mut Ahead, from: u64, ms: u64, long: u64, every: u64) -> u64 {
        let (mut t, mut due) = (from, from + every * MS);
        while t < from + ms * MS {
            let held = long > 0 && t >= due;
            t += if held { long } else { 5 } * MS;
            due += if held { every * MS } else { 0 };
            a.pass(t, 0, true);
        }
        t
    }
    #[test]
    fn long_passes_that_repeat_raise_it_and_it_comes_back() {
        let mut a = Ahead::default();
        let t = play(&mut a, MS, 10_000, 0, 1000);
        assert_eq!((a.ms(), a.missed), (20, 0));
        // One long pass is an accident, and so is another much later.
        let t = play(&mut a, t, 5_500, 60, 5_000);
        let t = play(&mut a, t, 5_500, 60, 5_000);
        assert_eq!((a.ms(), a.missed), (20, 4));
        let t = play(&mut a, t, 3_000, 0, 1000);
        // A film with something small beside it.
        let t = play(&mut a, t, 2_000, 38, 267);
        let missed = a.missed;
        assert!(a.ms() == 50 && missed < 12, "{} ms, {missed}", a.ms());
        let t = play(&mut a, t, 60_000, 38, 267);
        assert_eq!((a.ms(), a.missed), (50, missed));
        // Never more than 80, whatever the loop does.
        let t = play(&mut a, t, 5_000, 300, 700);
        assert_eq!(a.ms(), 80);
        play(&mut a, t, 60_000, 0, 1000);
        assert_eq!(a.ms(), 20);
    }
    #[test]
    fn silence_and_an_app_that_was_away_miss_nothing() {
        let mut a = Ahead::default();
        for t in 1..20 {
            a.pass(t * 60 * MS, 0, false);
        }
        a.pass(90_000 * MS, 0, true);
        assert_eq!(a.missed, 0);
        // Sound off for a moment.
        a.pause();
        a.pass(90_900 * MS, 0, true);
        assert_eq!(a.missed, 0);
    }
    #[test]
    fn what_the_app_keeps_anyway_counts() {
        // The Deck's speakers take 21.3 ms at a time.
        let mut a = Ahead::default();
        for t in 1..500 {
            a.pass(t * 30 * MS, 43, true);
        }
        assert_eq!((a.ms(), a.missed), (20, 0));
    }
    #[test]
    fn a_loop_that_follows_the_screen_goes_back_to_the_usual() {
        let mut a = Ahead::default();
        let mut t = play(&mut a, MS, 2_000, 24, 300);
        assert_eq!(a.ms(), 40);
        for _ in 0..4000 {
            t += 17 * MS;
            a.pass(t, 0, true);
        }
        assert_eq!(a.ms(), 20);
    }
}
