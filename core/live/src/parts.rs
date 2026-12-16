//! A person's bandwidth limit, shared by all the streams that one viewer gets from here
//! (beside.rs): each says what it uses, and the first host gives each its part. A window
//! that stands still needs little, and the film beside it gets the rest.
const MS: u64 = 1_000_000;
const EACH: u64 = 50 * MS;
/// For so long a stream counts with the most it used. A page that is scrolled in bursts
/// doesn't make the film beside it change its quality each time.
const STAYS: u64 = 2_000 * MS;

/// Each stream's part, for what each uses. One that uses little may still take its even
/// part at any time, so the first picture after a click is as good as ever. Once that is
/// more than one picture, the others have less, at once.
pub fn share(limit: u32, uses: &[u32]) -> Vec<u32> {
    let n = uses.len() as u32;
    let even = limit / n.max(1);
    // Always kept for it: a sixth of the limit with four of them, a fifth with fewer.
    let least = (limit / if n < 4 { 5 } else { 6 }).max(1_000_000).min(even);
    let needs: Vec<_> = uses.iter().map(|u| u.saturating_add(u / 4).max(least)).collect();
    // Who needs more than there is gets as much as the others who do.
    let (mut left, mut most) = (limit, limit);
    let mut sorted = needs.clone();
    sorted.sort_unstable();
    for (i, need) in sorted.iter().enumerate() {
        most = left / (n - i as u32);
        if *need > most {
            break;
        }
        left -= need;
        most = limit;
    }
    let taken: u32 = needs.iter().map(|need| need.min(&most)).sum();
    needs.iter().map(|need| even.max(limit - (taken - need.min(&most)))).collect()
}

/// One session's side of it, on a host.
#[derive(Default)]
pub struct Part {
    /// What it keeps to, 0 without a limit.
    pub now: u32,
    said: Option<u32>,
    until: u64,
    at: u64,
    /// All it had sent, the newest first.
    sent: [u64; 21],
}
impl Part {
    /// `sent` is all the bytes since the session began. What it uses, if that changed.
    pub fn uses(&mut self, t: u64, limit: u32, sent: u64) -> Option<u32> {
        if t < self.at + EACH {
            return None;
        }
        self.at = t;
        self.sent.rotate_right(1);
        self.sent[0] = sent;
        let bits = |steps: usize| (sent - self.sent[steps]) * 8;
        // One page that changes is no reason to take anything from the others. From then
        // on, what it uses just now.
        let second = bits(20);
        let uses = if second > u64::from(limit / 10) { second.max(bits(4) * 5) } else { second };
        // In steps, so that small changes don't go round.
        let step = u64::from(limit / 40).max(1);
        let uses = uses.div_ceil(step).saturating_mul(step).min(limit.into()) as u32;
        let said = self.said.unwrap_or(0);
        if uses >= said {
            self.until = t + STAYS;
        }
        if self.said.is_some() && (uses == said || uses < said && t < self.until) {
            return None;
        }
        self.said = Some(uses);
        self.until = t + STAYS;
        self.said
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const M: u32 = 1_000_000;

    #[test]
    fn a_still_window_leaves_the_rest_to_the_others() {
        assert_eq!(share(20 * M, &[9 * M]), [20 * M]);
        assert_eq!(share(20 * M, &[9 * M, 0]), [16 * M, 10 * M]);
        assert_eq!(share(20 * M, &[9 * M, 5 * M]), [13_750_000, 10 * M]);
        assert_eq!(share(20 * M, &[15 * M, 10 * M]), [10 * M; 2], "both want more");
        assert_eq!(share(24 * M, &[20 * M, 0, 20 * M]), [9_600_000, 8 * M, 9_600_000]);
        assert_eq!(share(24 * M, &[20 * M, 0, 0, 0]), [12 * M, 6 * M, 6 * M, 6 * M]);
        assert_eq!(share(2 * M, &[2 * M, 0]), [M; 2], "a small limit is even");
        assert_eq!(share(2 * M, &[2 * M, 0, 0, 0]), [M / 2; 4]);
        assert_eq!(share(u32::MAX - 1, &[u32::MAX; 2]), [u32::MAX / 2; 2]);
    }
    /// What a stream says that sends `each(ms)` bits every 50 ms.
    fn says(each: impl Fn(u64) -> u32) -> Vec<(u64, u32)> {
        let (mut p, mut sent, mut all) = (Part::default(), 0, vec![]);
        for ms in (1000..8000).step_by(50) {
            sent += u64::from(each(ms)) / 8;
            all.extend(p.uses(ms * MS, 20 * M, sent).map(|uses| (ms, uses)));
        }
        all
    }
    #[test]
    fn what_a_stream_says() {
        assert_eq!(says(|_| 0), [(1000, 0)]);
        let click = says(|ms| if ms % 4000 == 0 { 1_500_000 } else { 0 });
        assert!(click.iter().all(|c| c.1 <= 2 * M), "one page: {click:?}");
        // It scrolls for a second, with a short stop, at 10 Mb/s.
        let scroll = says(|ms| if (3000..3400).contains(&ms) || (3600..4000).contains(&ms) { 500_000 } else { 0 });
        let most = scroll.iter().find(|s| s.1 >= 10 * M).unwrap();
        assert!(most.0 <= 3250, "at once: {scroll:?}");
        let less = scroll.iter().find(|s| s.0 > most.0 && s.1 < 10 * M).unwrap();
        assert!(less.0 >= 5900, "given back later: {scroll:?}");
        assert_eq!(scroll.last().unwrap().1, 0);
    }
}
