//! Deterministic serializer, finite FIFO and reverse path. No wall clock,
//! platform codec or synthesized delivery-rate inputs.
use super::*;

const MBIT: u64 = 125_000;
struct Link {
    c: Controller,
    now: u64,
    rate: u64,
    rtt: u64,
    seq: u32,
    free: u64,
    max_queue: u64,
    reverse: u64,
    burst: u32,
    seed: u32,
    bucket: bool,
    tokens: u64,
    last: u64,
    last_delivery: u64,
    longest_gap: u64,
}
impl Link {
    fn new(rate: u64, rtt: u64) -> Self {
        Self {
            c: Controller::default(),
            now: SECOND,
            rate,
            rtt: rtt * MS,
            seq: 0,
            free: 0,
            max_queue: 0,
            reverse: 0,
            burst: 0,
            seed: 47,
            bucket: false,
            tokens: 0,
            last: 0,
            last_delivery: 0,
            longest_gap: 0,
        }
    }
    fn known(rate: u64, rtt: u64) -> Self {
        let mut link = Self::new(rate, rtt);
        link.c.capacity = rate;
        link.c.verified = Some(link.now);
        link.c.probe_at = link.now + 2 * SECOND;
        link.c.stalls = 3;
        link
    }
    // A flight of useful packets, followed by an optionally compressed ACK.
    fn round(&mut self, packets: u32, sparse: bool) {
        let mut acks = Vec::new();
        for _ in 0..packets {
            self.now = self.now.max(self.c.due);
            let seq = self.seq;
            self.seq += 1;
            let p = self.c.send_data(self.now, MAX, sparse);
            // One reproducible randomly located burst per hundred.
            if seq % 100 == 0 {
                self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
            }
            let start = (self.seed >> 8) % (101 - self.burst);
            let mut lost = (start..start + self.burst).contains(&(seq % 100));
            let mut rx = self.now + self.rtt / 2;
            if self.bucket {
                let cost = PACKET * SECOND;
                self.tokens = (self.tokens + (self.now - self.last) * self.rate).min(3 * cost);
                if self.tokens >= cost {
                    self.tokens -= cost;
                } else {
                    lost = true;
                }
                self.last = self.now;
            } else {
                let queue = self.free.saturating_sub(self.now);
                if queue > 500 * MS {
                    lost = true;
                } else {
                    self.max_queue = self.max_queue.max(queue);
                    self.free = self.free.max(self.now) + (PACKET * SECOND).div_ceil(self.rate);
                    rx = self.free + self.rtt / 2;
                }
            }
            if !lost {
                if self.last_delivery != 0 {
                    self.longest_gap = self.longest_gap.max(rx - self.last_delivery);
                }
                self.last_delivery = rx;
            }
            acks.push((seq, p, rx, lost));
        }
        self.now = self.free.max(self.now) + self.rtt + self.reverse;
        self.c.feedback(self.rtt + self.reverse);
        for (seq, p, rx, lost) in acks {
            if !lost {
                self.c.arrival(self.now, seq, p, rx);
            }
            self.c.receipt(self.now, p, lost);
        }
    }
    fn near(&self, percent: u64) {
        assert!(
            self.c.capacity.abs_diff(self.rate) * 100 <= self.rate * percent,
            "capacity {} actual {} at {}",
            self.c.capacity,
            self.rate,
            self.now
        );
    }
}

#[test]
fn cold_start_and_coalescing() {
    for rtt in [14, 48, 200] {
        for speed in [2, 20, 100] {
            let mut l = Link::new(speed * MBIT, rtt);
            l.round(10, false);
            assert!(l.c.capacity.abs_diff(l.rate.min(COLD)) < 1000);
            for _ in 0..3 {
                l.round(10, false);
            }
            assert!(l.c.capacity >= l.rate.min(ENOUGH) * 95 / 100);
            assert!(l.max_queue < 150 * MS);
        }
    }
    let mut c = Controller::default();
    for i in 0..10 {
        let p = c.send_data(i * MS, MAX, false);
        c.arrival(SECOND, i as u32, p, 30 * MS);
    }
    assert_eq!(c.capacity, 0);
}

#[test]
fn stale_high_prior_buys_only_a_train() {
    let mut l = Link::new(50_000, 80);
    l.c.reset(0, 100 * MBIT);
    assert_eq!(l.c.pace(0), 70 * MBIT);
    assert_eq!(l.c.window(), 10);
    assert_eq!(l.c.capacity, 0);
    l.round(10, false);
    l.near(1);
    l.c.reset(10, 0);
    l.c.arrival(l.now, 0, Stamp::default(), 0);
    assert_eq!(l.c.next_seq, 10);
    assert_eq!(l.c.capacity, 0);
}

#[test]
fn wifi_power_save_and_idle_do_not_age_capacity() {
    for speed in [25, 30] {
        let mut l = Link::known(speed * MBIT, 4);
        l.burst = 8;
        for i in 0..300 {
            l.reverse = [40, 330, 0, 80][i % 4] * MS;
            l.now += 100 * MS;
            l.round(1, true);
            assert_eq!(l.c.capacity, l.rate);
        }
        for gap in [1, 2, 10, 60, 600] {
            l.now += gap * SECOND;
            assert!(l.c.stale(l.now));
            assert_eq!(l.c.capacity, l.rate);
        }
        l.reverse = 0;
        l.burst = 0;
        l.round(32, false);
        l.near(1);
    }
}

#[test]
fn flat_loss_uses_bounded_parity_and_preserves_capacity() {
    for (loss, seed) in [(3, 47), (3, 73), (8, 47), (8, 73), (20, 47)] {
        let mut l = Link::known(20 * MBIT, 20);
        l.seed = seed;
        l.burst = loss;
        for _ in 0..250 {
            l.round(24, false);
            assert_eq!(l.c.capacity, l.rate);
        }
        assert!(l.longest_gap < 2 * SECOND);
        let n = Controller::parity_span(u64::from(loss) * 10_000).unwrap();
        assert!(100 < 15 * n);
    }
}

#[test]
fn typing_then_scroll_and_switch() {
    for (rate, rtt) in [(100, 5), (50, 30)] {
        let mut l = Link::known(rate * MBIT, rtt);
        for _ in 0..300 {
            l.round(1, true);
            l.now += 100 * MS;
        }
        assert_eq!(l.c.capacity, l.rate);
        assert!(l.c.pace(l.now) >= l.rate * 8 / 10);
        let start = l.now;
        // 40 kB scroll then a roughly 300 kB switch.
        for packets in [36, 267] {
            l.round(packets, false);
        }
        assert!(l.now - start < 500 * MS);
        l.near(1);
    }
}

#[test]
fn window_drag_clean_loaded_rounds_never_lower_capacity() {
    for (speed, rtt) in [(100, 4), (20, 48)] {
        let mut l = Link::new(speed * MBIT, rtt);
        for i in 0..400 {
            let old = l.c.capacity;
            l.round(12 + i % 24, false);
            assert!(l.c.capacity >= old, "{old} -> {} i={i}", l.c.capacity);
            l.now += 16 * MS;
        }
        assert!(l.longest_gap < 100 * MS);
    }
}

#[test]
fn lan_cellular_and_back_with_and_without_signal() {
    for signalled in [false, true] {
        let mut l = Link::known(100 * MBIT, 4);
        l.round(20, false);
        l.rate = 2 * MBIT;
        l.rtt = 60 * MS;
        if signalled {
            l.c.reset(l.seq, 0);
        }
        let start = l.now;
        for _ in 0..3 {
            l.round(10, false);
        }
        l.near(2);
        assert!(l.now - start < SECOND && l.free < l.now);
        l.rate = 100 * MBIT;
        l.rtt = 4 * MS;
        if signalled {
            l.c.reset(l.seq, 100 * MBIT);
        } else {
            l.now += SECOND;
        }
        let start = l.now;
        for _ in 0..6 {
            l.round(10, false);
        }
        assert!(
            l.c.capacity >= 80 * MBIT && l.now - start < 500 * MS,
            "{} {} {signalled}",
            l.c.capacity,
            l.now - start
        );
    }
}

#[test]
fn stable_cellular_for_five_minutes() {
    for (rate, rtt) in [(2 * MBIT, 60), (50_000, 80), (50_000, 200)] {
        let mut l = Link::new(rate, rtt);
        l.round(10, false);
        while l.now < 301 * SECOND {
            l.reverse = u64::from(l.seq % 31) * MS;
            l.round(10, false);
            l.near(15);
        }
    }
}

#[test]
fn policer_and_deep_fifo() {
    for bucket in [true, false] {
        let mut l = Link::known(10 * MBIT, 20);
        l.rate = 5 * MBIT;
        l.bucket = bucket;
        while l.now < 3 * SECOND {
            l.round(if bucket { 64 } else { 16 }, false);
        }
        l.near(12);
        assert!(l.max_queue < 30 * MS);
    }
}

#[test]
fn reverse_jitter_ack_compression_and_busy_encoder() {
    let mut l = Link::known(20 * MBIT, 4);
    for rtt in [4, 80, 330, 8, 60, 4] {
        for i in 0..15 {
            l.reverse = (rtt - 4) * MS;
            l.now += i * MS;
            l.round(32, false);
            assert_eq!(l.c.capacity, l.rate);
        }
        assert_eq!(l.c.min_rtt, rtt * MS);
    }
}

/// Spares grow with the loss and with the time a repair takes. Next to a
/// computer at home there are none, nor for a viewer that can't use them.
#[test]
fn spares_follow_loss_and_distance() {
    let spares = |loss, rtt| {
        let mut c = Controller::default();
        c.lossy(loss, rtt * MS);
        c.spare_ppm()
    };
    assert_eq!(spares(24_000, 80), 184_320);
    assert_eq!((spares(0, 80), spares(200_000, 200)), (0, 200_000));
    assert!(spares(30_000, 2) < 6_000 && spares(5_000, 20) < 10_000);
    assert!(spares(10_000, 80) < spares(20_000, 80) && spares(20_000, 40) < spares(20_000, 80));
    // They come out of what a picture may take.
    let mut c = Controller { capacity: 10 * MBIT, ..Default::default() };
    let all = c.budget(30_000) * 33 / 32;
    c.lossy(30_000, 80 * MS);
    assert!(c.budget(30_000) * (1_000_000 + c.spare_ppm()) / 1_000_000 <= all);
    c.spares = false;
    assert_eq!(c.spare_ppm(), 0);
}

/// What goes missing in a row is no reason for spares, nor what a full queue loses.
#[test]
fn single_losses_ask_for_spares() {
    let count = |c: &mut Controller, lost: fn(u32) -> bool, full| (0..64 * 12).for_each(|n| c.flat.receipt(n, lost(n), full));
    let mut c = Controller::default();
    count(&mut c, |n| n % 32 == 9, 0);
    assert!((24_000..32_000).contains(&c.flat.ppm), "{}", c.flat.ppm);
    let before = c.flat.ppm;
    (0..64).for_each(|n| c.flat.receipt(n, n % 10 == 0, 1));
    assert_eq!(c.flat.ppm, before, "a full queue");
    // Four of a picture's packets that spares made up for, settled together.
    let mut c = Controller::default();
    for n in 0..64 * 12 {
        let lost = n % 128 >= 124;
        c.flat.receipt(if lost { n / 128 * 128 + n % 4 * 32 } else { n }, lost, 0);
    }
    assert!((24_000..36_000).contains(&c.flat.ppm), "{}", c.flat.ppm);
    let mut c = Controller::default();
    count(&mut c, |n| n % 384 < 30, 0);
    assert!(c.flat.ppm < 4_000, "{}", c.flat.ppm);
}

#[test]
fn user_limit_and_parity_share_the_wire_budget() {
    for capacity in [50_000, 2 * MBIT, 30 * MBIT, 100 * MBIT] {
        for cap in [0, 100_000, 5 * MBIT, 50 * MBIT] {
            let c = Controller {
                capacity,
                cap,
                ..Default::default()
            };
            for loss in [0, 9_999, 30_000, 80_000, 200_000] {
                let payload = c.budget(loss);
                let wire = payload * PACKET / (MAX as u64 - 13);
                let total = wire + Controller::parity_span(loss).map_or(0, |n| wire / n as u64);
                assert!(total <= capacity * 85 / 100 && (cap == 0 || total <= cap));
                assert_eq!(c.capacity, capacity);
            }
        }
    }
}

#[test]
fn one_way_growth_with_loss_drains_without_a_reverse_signal() {
    let mut l = Link::known(5 * MBIT, 20);
    l.burst = 3;
    l.round(10, false);
    l.rate = 4 * MBIT;
    for _ in 0..3 {
        l.free = l.now + l.max_queue + 12 * MS;
        l.round(10, false);
    }
    l.near(1);
    assert!(l.c.queued(l.now) || l.c.stalls == 3);
}

#[test]
fn idle_padding_once_no_canvas_credit() {
    use crate::{Costs, Endpoint, Rx, Tx};
    let mut tx = Tx::default();
    let mut rx = Rx::default();
    tx.controller = Link::known(20 * MBIT, 5).c;
    let c = &mut Costs::default();
    let mut b = [0; MAX];
    for i in 0..10 {
        let t = tx.next_wakeup(c);
        assert!(t >= 12 * SECOND);
        assert_eq!(tx.poll(t, &mut b, c), Ok(MAX));
        rx.packet(t + MS, &b, 0, c).unwrap();
        assert_eq!(tx.next, 0);
        assert_eq!(rx.next, 0);
        if i == 9 {
            let n = rx.poll(t + MS, &mut b, c).unwrap();
            tx.packet(t + 2 * MS, &b[..n], 0, c).unwrap();
        }
    }
    assert_eq!(tx.next_wakeup(c), NONE);
    assert_eq!(tx.controller.capacity, 30 * MBIT);
}

#[test]
fn app_limited_trains_ignore_jitter_and_losses() {
    let mut c = Link::known(25 * MBIT, 4).c;
    for i in 0..10_000 {
        let at = SECOND + u64::from(i) * MS;
        let p = Stamp {
            pace: c.capacity,
            bytes: PACKET,
            sent: at,
            limited: i % 4 == 3,
            spare: false,
        };
        let jitter = u64::from(i * 7919 % 330) * MS;
        c.arrival(at + SECOND, i, p, at + jitter);
        if p.limited {
            c.receipt(at + SECOND, p, true);
        }
        assert_eq!(c.capacity, 25 * MBIT);
    }
}

#[test]
fn first_picture_validates_with_useful_full_packets() {
    use crate::{Costs, Endpoint, PACKED, Rx, Tx};
    for prior in [0, 100 * MBIT] {
        for rate in [50_000, 2 * MBIT, 20 * MBIT, 100 * MBIT] {
            let mut tx = Tx::default();
            tx.path_changed(prior);
            for seq in 0u32..12 {
                let mut fragment = vec![0; MAX];
                fragment[12] = PACKED;
                fragment[8..12].copy_from_slice(&seq.to_le_bytes());
                tx.queue.push_back(fragment);
            }
            let mut rx = Rx::default();
            let c = &mut Costs::default();
            let mut b = [0; MAX];
            let mut free = 0;
            for _ in 0..10 {
                let at = tx.next_wakeup(c);
                assert_eq!(tx.poll(at, &mut b, c), Ok(MAX));
                free = free.max(at) + (PACKET * SECOND).div_ceil(rate);
                rx.packet(free + 24 * MS, &b, 0, c).unwrap();
            }
            let n = rx.poll(free + 24 * MS, &mut b, c).unwrap();
            tx.packet(free + 48 * MS, &b[..n], 0, c).unwrap();
            assert_eq!((tx.base, tx.next, rx.next), (10, 10, 10));
            let expected = rate.min(if prior == 0 { COLD } else { 70 * MBIT });
            assert!(tx.controller.capacity.abs_diff(expected) < expected / 100);
        }
    }
}

#[test]
fn ack_extension_keeps_socket_timing_across_reports_and_duplicates() {
    use crate::{Costs, Endpoint, Rx, Tx};
    let mut tx = Tx::default();
    let mut rx = Rx::default();
    let c = &mut Costs::default();
    let mut b = [0; MAX];
    // Unfinished ordered body. Feedback carries media receipts but
    // cannot manufacture a generation or include socket scheduling lag.
    for seq in 0u32..11 {
        let mut fragment = vec![0; MAX];
        fragment[12] = crate::PACKED;
        fragment[8..12].copy_from_slice(&seq.to_le_bytes());
        tx.queue.push_back(fragment);
    }
    let mut reports = Vec::new();
    for seq in 0..10 {
        let due = tx.next_wakeup(c);
        assert_eq!(tx.poll(due, &mut b, c), Ok(MAX));
        let actual = 100 * MS + seq * MS;
        tx.released(due, actual);
        rx.packet(actual + 5 * MS, &b, 0, c).unwrap();
        if seq == 4 || seq == 9 {
            let n = rx.poll(actual + 8 * MS, &mut b, c).unwrap();
            reports.push(b[..n].to_vec());
        }
    }
    for report in reports {
        for _ in 0..2 {
            tx.packet(150 * MS, &report, 0, c).unwrap();
        }
    }
    assert_eq!(tx.controller.capacity, PACKET * 1000);
    assert_eq!((tx.base, tx.acked), (10, 0));
}

#[test]
fn loaded_loss_cuts_only_when_a_later_packet_is_late_too() {
    for (lost, standing) in [(false, true), (true, false), (true, true)] {
        let mut link = Link::known(30 * MBIT, 20);
        link.round(10, false);
        let start = link.now;
        let stamp = |n: u32| Stamp {
            sent: start + u64::from(n) * MS / 2,
            pace: 30 * MBIT,
            bytes: PACKET,
            limited: false,
            spare: false,
        };
        // Two packets take 18 ms each and the third is lost or not. The
        // fourth finds the queue still there, or finds that it was chance.
        for (n, late) in [(0, 18), (1, 36)] {
            let p = stamp(n);
            link.c
                .arrival(start + SECOND, link.seq + n, p, p.sent + (10 + late) * MS);
        }
        link.c.receipt(start + SECOND, stamp(2), lost);
        assert_eq!(link.c.capacity, 30 * MBIT);
        let p = stamp(3);
        let late = if standing { 54 } else { 0 };
        link.c
            .arrival(start + SECOND, link.seq + 3, p, p.sent + (10 + late) * MS);
        if lost && standing {
            link.rate = PACKET * 1000 / 18;
            link.near(5);
        } else {
            assert_eq!(link.c.capacity, 30 * MBIT);
        }
    }
}

#[test]
fn reordered_validation_uses_a_bounded_prior_then_counts_observed_bytes() {
    let mut c = Controller::default();
    let first = Stamp {
        sent: MS,
        bytes: PACKET,
        pace: COLD,
        limited: false,
        spare: false,
    };
    c.arrival(100 * MS, 1, first, 50 * MS);
    c.arrival(110 * MS, 0, Stamp { sent: 0, ..first }, 60 * MS);
    assert_eq!(c.capacity, 0);
    c.prior = 95_000;
    for seq in 0u32..8 {
        let stamp = Stamp {
            sent: u64::from(seq) * 14 * MS,
            bytes: PACKET,
            pace: 95_000,
            limited: false,
            spare: false,
        };
        c.progress(400 * MS, stamp, 100 * MS + u64::from(seq ^ 1) * 14 * MS);
    }
    assert_eq!(c.capacity, PACKET * SECOND / (14 * MS));
    assert!(c.reorder_wait() > 0);
}

#[test]
fn unconfirmed_validation_cannot_fund_a_large_first_picture() {
    let mut c = Controller::default();
    for _ in 0..10 {
        c.send_data(c.due, MAX, false);
    }
    assert_eq!(c.capacity, 0);
    assert!(c.picture_budget(0) < 110_000);
    assert_eq!(c.window(), 10);
}

#[test]
fn recovery_spends_three_packets_without_inflating_the_picture_budget() {
    let mut c = Controller::default();
    c.capacity = 8 * MBIT;
    c.drain(SECOND, 64_000, "test");
    let budget = c.budget(0);
    let mut t = c.probe_at;
    let mut stamps = Vec::new();
    for _ in 0..3 {
        let p = c.send_data(t, MAX, false);
        assert_eq!(p.pace, 8 * MBIT);
        stamps.push(p);
        t = c.due;
    }
    assert_eq!(c.pace(t), 48_000);
    assert_eq!(c.budget(0), budget);
    for (i, p) in stamps.into_iter().enumerate() {
        c.arrival(t + 20 * MS, i as u32, p, p.sent + 10 * MS);
    }
    assert_eq!(c.capacity, 8 * MBIT);
}

#[test]
fn delay_expires_clock_drift_and_ignores_two_rises() {
    let mut delay = Delay::default();
    for second in 0..600 {
        assert!(!delay.observe(second * SECOND, second as i128 * 50_000, 50_000));
        assert!(delay.queue < MS);
    }
    for n in 1..=3 {
        assert_eq!(
            delay.observe(
                600 * SECOND + n * MS,
                (30 + n * 12) as i128 * MS as i128,
                MS as i128
            ),
            n == 3
        );
    }
    assert!(!delay.observe(700 * SECOND, 300_000_000, 0));
    assert_eq!(delay.queue, 0);
}

#[test]
fn cut_drains_until_loaded_queue_clears() {
    let mut link = Link::known(10 * MBIT, 20);
    link.c.feedback(link.rtt);
    link.c.delay.observe(0, 10_000_000, 0);
    link.c.delay.observe(MS, 110_000_000, 100_000_000);
    link.c.drain(link.now, 5 * MBIT, "test");
    link.rate = 5 * MBIT;
    link.now += 110 * MS;
    link.free = link.now + 60 * MS;
    link.round(10, false);
    assert!(link.c.queued(link.now));
    assert_eq!(link.c.pace(link.now), link.rate * 3 / 4);
    link.round(10, false);
    assert!(!link.c.queued(link.now));
}

#[test]
fn probes_pay_back_without_cutting_capacity() {
    let mut link = Link::known(20 * MBIT, 5);
    link.now = link.c.probe_at;
    link.c.verified = Some(link.now);
    for _ in 0..10 {
        assert_eq!(link.c.send_data(link.now, MAX, false).pace, 25 * MBIT);
        link.now = link.c.due;
    }
    assert_eq!(link.c.pace(link.now), 15 * MBIT);
    assert_eq!(link.c.capacity, 20 * MBIT);
    assert_eq!(link.c.pace(link.c.compensate_until), 20 * MBIT);
}

#[test]
fn high_rate_history_and_loaded_samples_respect_only_the_user_cap() {
    let mut link = Link::new(500 * MBIT, 2);
    link.c.reset(0, 500 * MBIT);
    link.round(10, false);
    assert!(link.c.capacity >= 349 * MBIT);
    link.c.cap = 100 * MBIT;
    assert_eq!(link.c.budget(0), link.c.payload(100 * MBIT, 0).min(link.c.payload(link.c.capacity, 0)));
}

#[test]
fn a_limit_covers_sound_and_the_pointer_too() {
    let mut c = Controller { cap: 5 * MBIT, capacity: 50 * MBIT, ..Controller::default() };
    let (start, mut now, mut sent) = (SECOND, SECOND, 0);
    let mut sound = start;
    while now < start + SECOND {
        // Sound at 160 kb/s, a packet every 10 ms.
        while sound <= now {
            c.beside(sound, 200);
            sent += 200;
            sound += 10 * MS;
        }
        c.send_data(now, MAX, false);
        sent += MAX as u64 + OVERHEAD;
        now = c.due.max(now + 1);
    }
    // So much may go ahead, once.
    assert!(sent <= 5 * MBIT * (SECOND + ADVANCE) / SECOND + 3 * PACKET, "{sent}");
    assert!(sent > 5 * MBIT * 97 / 100, "{sent}");
}

#[test]
fn a_limit_does_not_keep_the_rate_below_it() {
    let after = |cap| {
        let mut link = Link::new(500 * MBIT, 2);
        link.c.cap = cap;
        for _ in 0..40 {
            link.round(12, false);
        }
        link.c.usable_capacity()
    };
    let free = after(0);
    assert!(free > 60 * MBIT);
    for cap in [50 * MBIT, 200 * MBIT] {
        assert!(after(cap) >= free.min(cap) * 9 / 10, "{} of {}", after(cap) / MBIT, free.min(cap) / MBIT);
    }
}

#[test]
fn peak_expires_only_after_ten_loaded_rounds() {
    let mut link = Link::known(50 * MBIT, 5);
    link.round(10, false);
    link.now += 30 * SECOND;
    link.round(1, true);
    link.rate = 45 * MBIT;
    for _ in 0..9 {
        link.round(10, false);
        assert_eq!(link.c.capacity, 50 * MBIT);
    }
    link.round(10, false);
    link.near(1);
}

#[test]
fn stale_dependencies_and_slow_progress_limit_new_pictures_only() {
    let mut link = Link::known(30 * MBIT, 20);
    link.rate = 64_000;
    // One long wait could be a pause. Two are a slow link.
    link.round(3, false);
    let limit = link.c.admission(link.now, None, 0).unwrap();
    assert!(limit <= 32_000);
    assert!(
        link.c
            .admission(link.now, Some(link.now - 200 * MS), 4 * PACKET)
            .unwrap()
            < limit
    );
    assert_eq!(link.c.capacity, 30 * MBIT);
    link.now += 3 * SECOND;
    assert!(link.c.admission(link.now, None, 0).is_none());
    assert!(
        link.c
            .admission(link.now, Some(link.now - 500 * MS), 10 * PACKET)
            .unwrap()
            < 48_000
    );
}

#[test]
fn one_wait_on_a_fast_link_does_not_limit_pictures() {
    // A radio that pauses for 25 ms makes that round trip look a tenth as
    // fast. Pictures were cut to 1.5 Mb/s for two seconds, blurring text.
    let mut link = Link::known(200 * MBIT, 5);
    link.rate = 20 * MBIT;
    link.round(16, false);
    assert_eq!(link.c.capacity, 200 * MBIT);
    assert!(link.c.recent.is_some());
    assert!(link.c.admission(link.now, None, 0).is_none());
}

#[test]
fn pictures_are_limited_until_packets_sent_together_are_on_time() {
    // Ten packets sent 250 us apart on a 40 Mb/s link, after ten on time.
    // `arrives` gives how late each one is.
    let run = |arrives: &dyn Fn(u64) -> u64| {
        let mut c = Link::known(40 * MBIT, 10).c;
        c.delay.observe(SECOND, 5 * MS as i128, 0);
        let (start, mut last) = (2 * SECOND, 0);
        for i in 0..10 {
            let sent = start + i * 250_000;
            let p = Stamp { sent, bytes: PACKET, pace: 40 * MBIT, limited: false, spare: false };
            let rx = (sent + 5 * MS + arrives(i)).max(last + 20_000);
            last = rx;
            c.arrival(rx + 5 * MS, i as u32, p, rx);
        }
        c
    };
    let limited = |c: &Controller| c.admission(2 * SECOND + 60 * MS, None, 0).is_some();
    let later = |c: &mut Controller, seq: u32, sent: u64, late: u64| {
        let p = Stamp { sent, bytes: 600, pace: 40 * MBIT, limited: true, spare: false };
        c.arrival(sent + 10 * MS + late, seq, p, sent + 5 * MS + late);
        limited(c)
    };
    // The radio holds everything from the second packet on for 15 ms, and
    // then delivers it at once.
    let c = run(&|i| if i == 0 { 0 } else { 15 * MS - (i - 1) * 250_000 });
    assert!(!limited(&c), "one long wait, then full speed: a pause");
    // A link of 2 Mb/s: each packet waits for the ones before it.
    let mut c = run(&|i| i * 5 * MS);
    assert!(limited(&c), "a queue");
    assert!(later(&mut c, 10, 2 * SECOND + 40 * MS, 12 * MS), "still late");
    // The queue is empty, and the link may still be slow: a second packet
    // sent right behind would wait for the first.
    assert!(later(&mut c, 11, 2 * SECOND + 80 * MS, 0), "one on time");
    assert!(later(&mut c, 12, 2 * SECOND + 80 * MS + 250_000, 4 * MS), "the next is late");
    assert!(later(&mut c, 13, 2 * SECOND + 120 * MS, 0), "one on time again");
    assert!(!later(&mut c, 14, 2 * SECOND + 120 * MS + 120_000, 0), "two together: a fast link");
    // A lost packet holds up the pictures after it, but not the link.
    let old = |c: &Controller, ms| {
        c.admission(2 * SECOND + ms * MS, Some(SECOND), 10 * PACKET).is_some()
    };
    assert!(!old(&c, 200), "later packets were on time");
    assert!(old(&c, 800), "nothing arrives any more");
}

#[test]
fn a_limit_on_pictures_rises_while_nothing_waits() {
    // Two packets a picture, as small as the limit makes them, each `late`.
    let run = |late: u64| {
        let mut c = Link::known(3 * MBIT, 10).c;
        c.delay.observe(SECOND, 5 * MS as i128, 0);
        c.recent = Some((SECOND, MBIT / 2));
        for i in 0..60 {
            let sent = SECOND + (i / 2) * 17 * MS + (i % 2) * 4 * MS;
            let p = Stamp { sent, bytes: if i % 2 == 0 { PACKET } else { 2_000 }, pace: 2 * MBIT, limited: true, spare: false };
            let rx = sent + 5 * MS + 3 * MS + late;
            c.arrival(rx + 5 * MS, i as u32, p, rx);
        }
        c.recent.map(|r| r.1)
    };
    // Half a second on.
    assert_eq!(run(0), Some(2 * MBIT));
    assert_eq!(run(20 * MS), Some(MBIT / 2), "all of them wait");
}

#[test]
fn a_test_that_failed_in_a_bad_moment_is_soon_repeated() {
    let mut c = Link::known(3 * MBIT, 10).c;
    (c.capacity, c.high_water, c.verified) = (MBIT, 100 * MBIT, Some(SECOND));
    c.padding(2 * SECOND);
    assert!(c.padding_at() > 20 * SECOND, "nothing ever waited: the link is as it was");
    c.waited = 3 * SECOND;
    assert_eq!(c.padding_at(), 3 * SECOND + 200 * MS);
    // On a link that stays slow each one waits twice as long as the last.
    let mut waits = Vec::new();
    for _ in 0..8 {
        let at = c.padding_at();
        c.padding(at);
        waits.push((c.padding_at() - at) / MS);
    }
    assert_eq!(waits, [400, 800, 1600, 3200, 6400, 12800, 25600, 51200]);
    // One that was never faster is left alone.
    c.high_water = 2 * MBIT;
    assert!(c.padding_at() > c.padded_at + 60 * SECOND);
}

#[test]
fn full_size_groups_validate_lan_without_increasing_average_probe_rate() {
    let mut link = Link::new(100 * MBIT, 2);
    for _ in 0..8 {
        link.round(12, false);
    }
    link.near(1);
    let mut c = Link::known(30 * MBIT, 2).c;
    let start = SECOND;
    c.due = start;
    for _ in 0..4 {
        c.send_data(c.due, MAX, false);
    }
    assert!(c.due - start >= 4 * PACKET * SECOND / ENOUGH);
}

#[test]
fn a_gap_is_not_reordering_but_an_overtaken_packet_is_for_a_while() {
    let mut c = Controller::default();
    let small = c.picture_budget(0);
    c.prefix(200 * MS, 0, 8 * PACKET);
    assert_eq!(c.picture_budget(0), small);
    c.prefix(10 * MS, 0, 8 * PACKET);
    assert!(c.picture_budget(0) > small && c.capacity <= COLD);
    assert_eq!(c.reorder, 0);
    let send = |c: &mut Controller, seq: u32, sent: u64, rx: u64| {
        let p = Stamp {
            sent: sent * MS,
            bytes: PACKET,
            pace: COLD,
            limited: false,
            spare: false,
        };
        c.arrival((rx + 1) * MS, seq, p, rx * MS);
    };
    // Packet 1 is lost.
    send(&mut c, 0, 20, 24);
    send(&mut c, 2, 22, 26);
    assert_eq!(c.reorder, 0);
    // Packet 3 takes 7 ms and packet 4, sent 1 ms later, takes 4.
    send(&mut c, 4, 24, 28);
    send(&mut c, 3, 23, 30);
    assert_eq!(c.reorder, 3 * MS);
    send(&mut c, 5, 2000, 2004);
    assert_eq!(c.reorder, 3 * MS);
    send(&mut c, 6, 2100, 2104);
    assert_eq!(c.reorder, 0);
}

#[test]
fn exact_text_goes_while_no_queue_builds() {
    // 25 Mb/s and 20 ms hold 64 kB. Until 22 Dec 2026 text lost its exact
    // pixels from there on, so moving code scored 96 of 100 at 20 Mb/s, 44 at 25.
    for mbps in [10, 20, 25, 35, 50, 100] {
        for rtt in [2, 5, 20, 40, 150] {
            let mut c = Link::known(mbps * MBIT, rtt).c;
            (c.rtt, c.min_rtt) = (rtt * MS, rtt * MS);
            let now = 9 * SECOND;
            let full = c.usable_capacity() * c.path() / SECOND;
            let text = |c: &Controller, late, bytes| {
                c.text_burst(now, Some(now - c.path() - late * MS), bytes)
            };
            let case = format!("{mbps} Mb/s, {rtt} ms");
            assert!(text(&c, 8, full + 40 * PACKET), "{case}");
            assert!(!text(&c, 0, full + 60 * PACKET), "{case}");
            // The link may have slowed down.
            assert!(text(&c, 12, 40 * PACKET), "{case}");
            assert!(!text(&c, 12, 60 * PACKET), "{case}");
            c.reorder = 20 * MS;
            assert!(!text(&c, 0, 0), "{case}");
        }
    }
}

/// Whole columns of integers recorded in sessions on a healthy 1 Gb/s LAN.
fn recorded(text: &str) -> Vec<Vec<u64>> {
    text.lines()
        .map(|l| l.split(' ').map(|v| v.parse().unwrap()).collect())
        .collect()
}
/// Rate before and after the cut (bytes/s), the last train's receive and
/// send spans, its lag (ns), and whether a short train came just before.
fn pauses() -> Vec<Vec<u64>> {
    recorded(include_str!("pauses.txt"))
}
struct Trains {
    c: Controller,
    now: u64,
    seq: u32,
}
impl Trains {
    fn known(rate: u64) -> Self {
        let c = Controller {
            capacity: rate,
            high_water: rate,
            min_rtt: MS,
            rtt: 2 * MS,
            samples: 9,
            rounds: 20,
            verified: Some(SECOND),
            probe_at: NONE,
            peaks: [rate; 10],
            ..Default::default()
        };
        let mut t = Self {
            c,
            now: 10 * SECOND,
            seq: 0,
        };
        for _ in 0..12 {
            t.send(4, 0, 80_000, 40_000);
        }
        t.known_again(rate);
        t
    }
    fn known_again(&mut self, rate: u64) {
        self.c.capacity = rate;
        self.c.peaks.fill(rate);
        self.c.cuts.clear();
    }
    /// The first datagram is `late`; the rest are read together,
    /// `stretch` later than the span they were sent over.
    fn send(&mut self, n: u64, late: u64, span: u64, stretch: u64) {
        let pace = self.c.usable_capacity();
        let start = self.now + 300_000 + late;
        let end = start + span + stretch;
        for i in 0..n {
            let sent = self.now + span * i / (n - 1);
            let p = Stamp {
                sent,
                bytes: PACKET,
                pace,
                limited: false,
                spare: false,
            };
            let rx = if i == 0 { start } else { end - (n - 1 - i) };
            self.c.arrival(end + MS, self.seq, p, rx);
            self.seq += 1;
        }
        self.now += span + MS;
    }
    fn pause(&mut self, v: &[u64]) {
        let [from, to, receive, send, lag, short] = v[..] else {
            unreachable!()
        };
        if short == 1 {
            self.send(4, 0, 80_000, 1_100_000);
            self.now += 11 * MS;
            self.known_again(from);
        }
        let n = ((to * receive + PACKET * SECOND / 2) / (PACKET * SECOND) + 1).max(4);
        let stretch = receive - send;
        self.send(n, lag.saturating_sub(stretch), send, stretch);
    }
    fn cut(&self) -> bool {
        self.c.cuts.iter().any(|x| x.cause != "peak-aged")
    }
}
#[test]
fn a_cut_for_a_pause_is_undone_by_what_was_on_its_way() {
    let mut cuts = 0;
    for v in pauses().into_iter().filter(|v| v[3] < 100_000) {
        for slow in [false, true] {
            let mut t = Trains::known(v[0]);
            t.pause(&v);
            t.send(4, v[4], 80_000, 40_000);
            if !t.cut() {
                continue;
            }
            cuts += 1;
            // As after a pause, or as if the link had really become slow.
            let (to, mut late) = (t.c.capacity, v[4]);
            for _ in 0..20 {
                late = if slow { late + 4 * PACKET * SECOND / to } else { late.saturating_sub(MS) };
                t.send(4, late, 80_000, 40_000);
            }
            assert_eq!(t.c.capacity >= v[0], !slow, "{} of {} Mb/s, {v:?}", t.c.capacity / MBIT, v[0] / MBIT);
        }
    }
    assert!(cuts >= 2, "{cuts}");
}
#[test]
fn a_recorded_pause_is_not_a_queue() {
    for v in pauses() {
        let mut t = Trains::known(v[0]);
        t.pause(&v);
        t.now += 11 * MS;
        t.send(4, 0, 80_000, 40_000);
        assert!(!t.cut(), "{v:?}: {:?}", t.c.cuts);
        // Had the packets behind it been as late, it would have been one, if
        // longer than the few milliseconds that a radio often waits. The longer
        // trains already show the lag falling.
        if v[3] < 100_000 {
            let mut t = Trains::known(v[0]);
            t.pause(&v);
            assert!(!t.cut());
            t.send(4, v[4], 80_000, 40_000);
            assert_eq!(t.cut(), t.c.delay.queue > PAUSE, "{v:?}");
        }
    }
}
#[test]
fn an_old_pause_does_not_judge_a_later_one() {
    for v in pauses() {
        let mut t = Trains::known(v[0]);
        t.pause(&v);
        t.now += SECOND;
        t.pause(&v);
        assert!(!t.cut(), "{v:?}: {:?}", t.c.cuts);
    }
}

/// When a packet sent now arrives, at a fixed 0.3 ms from the bottleneck.
fn line(rate: impl Fn(u64) -> u64) -> impl FnMut(u64) -> u64 {
    let mut free = 0u64;
    move |now| {
        free = free.max(now) + (PACKET * SECOND).div_ceil(rate(now));
        free + 300_000
    }
}
/// A shaper that lets a burst through at 1 Gb/s.
fn shaper(rate: u64, burst: u64) -> impl FnMut(u64) -> u64 {
    let mut port = line(|_| 1000 * MBIT);
    let mut paid = 0u64;
    move |now| {
        paid = paid.max(now) + PACKET * SECOND / rate;
        port(now.max(paid.saturating_sub(burst * SECOND / rate)))
    }
}
/// The receiver pauses about every `every` ns, as long as a recorded one did.
/// A pause ends with everything it held arriving at once.
fn pausing(mut link: impl FnMut(u64) -> u64, every: u64) -> impl FnMut(u64) -> u64 {
    let held: Vec<u64> = pauses().iter().map(|v| v[2]).collect();
    let (mut pause, mut next, mut seed) = ((0, 0), SECOND + every, 47u32);
    let mut last = 0;
    move |now| {
        let mut rx = link(now);
        while rx > next {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            pause = (next, next + held[(seed >> 8) as usize % held.len()]);
            next += every / 2 + u64::from(seed >> 4) % every;
        }
        if (pause.0..pause.1).contains(&rx) {
            rx = pause.1;
        }
        last = rx.max(last + 3_000);
        last
    }
}
/// Recorded picture sizes and times through a link. `after` sees the time and
/// the estimate after each picture. Returns the cuts and the longest any
/// packet took to arrive.
fn replay(
    mut c: Controller,
    rtt: u64,
    mut link: impl FnMut(u64) -> u64,
    mut after: impl FnMut(u64, u64),
) -> (usize, u64) {
    (c.probe_at, c.min_rtt, c.rtt) = (0, rtt, rtt);
    // After everything the controller has already seen.
    let start = c.round_after + SECOND;
    let (mut now, mut seq, mut acked, mut cuts, mut slowest) = (0u64, 0u32, 0u32, 0, 0);
    let mut wire = std::collections::VecDeque::<(u32, Stamp, u64)>::new();
    for v in recorded(include_str!("pictures.txt")) {
        let at = start + v[0] * 1000;
        if now > at + 100 * MS {
            continue;
        }
        now = now.max(at);
        let mut left = v[1].min(c.budget(0) / 30).max(PACKET) as i64;
        loop {
            while let Some(&(s, p, rx)) = wire.front().filter(|w| w.2 + rtt - 300_000 <= now) {
                wire.pop_front();
                let ack = rx + rtt - 300_000;
                c.feedback(ack - p.sent);
                c.arrival(ack, s, p, rx);
                c.receipt(ack, p, false);
                acked = s + 1;
            }
            cuts += c.cuts.drain(..).filter(|x| x.cause != "peak-aged").count();
            if left <= 0 {
                break;
            }
            let ack = wire.front().map_or(NONE, |w| w.2 + rtt - 300_000);
            if seq - acked >= c.window() {
                now = ack;
            } else if c.due > now {
                now = c.due.min(ack);
            } else {
                let p = c.send_data(now, MAX, left <= MAX as i64);
                let rx = link(now);
                slowest = slowest.max(rx - now);
                wire.push_back((seq, p, rx));
                seq += 1;
                left -= MAX as i64;
            }
        }
        after(now, c.usable_capacity());
    }
    (cuts, slowest)
}
#[test]
fn a_link_that_reorders_can_still_be_seen_to_slow_down() {
    let mut t = Trains::known(90 * MBIT);
    (t.c.reorder, t.c.reordered) = (5 * MS, t.now);
    // Up to 8 ms late in no order: shuffling.
    for late in [0, 8, 3, 6, 1, 7, 2, 8, 0, 5] {
        t.send(4, late * MS, 80_000, 1_600_000);
        t.now += 30 * MS;
    }
    assert!(t.c.cuts.is_empty() && t.c.capacity == 90 * MBIT);
    // Later every time: a queue.
    for late in 0..20 {
        t.send(4, late * 4 * MS, 80_000, 1_600_000);
        t.now += 30 * MS;
    }
    assert!(t.c.reorder > 0 && t.c.capacity < 45 * MBIT);
}
#[test]
fn recorded_pauses_do_not_slow_a_fast_link() {
    for start in [90, 290] {
        for every in [250, 1000, 4000] {
            let c = Trains::known(start * MBIT).c;
            let link = pausing(line(|_| 1000 * MBIT), every * MS);
            let (cuts, _) = replay(c, MS, link, |_, _| {});
            assert_eq!(cuts, 0, "a pause every {every} ms at {start} Mb/s");
        }
    }
}
/// Windows, while any sound plays there: now and then it hands packets over ten at
/// a time, 15 ms apart, and after `long` all the rest at once.
fn tens(mut link: impl FnMut(u64) -> u64, at: u64, every: u64, long: u64) -> impl FnMut(u64) -> u64 {
    let (mut next, mut count) = (at, 0);
    move |now| {
        let rx = link(now);
        if rx >= next + long {
            (next, count) = (next + every, 0);
        }
        if rx < next {
            return rx;
        }
        count += 1;
        rx.max(next + (count / 10 * 15 * MS).min(long))
    }
}
/// How long the estimate stays below a quarter of what it was, after `at`.
fn low(rate: u64, link: impl FnMut(u64) -> u64, at: u64) -> (u64, usize) {
    let (mut before, mut last, mut low) = (0, at, 0);
    let (cuts, _) = replay(Trains::known(rate).c, MS, link, |now, estimate| {
        if now < at {
            before = estimate;
        } else {
            low += if estimate * 4 < before { now - last } else { 0 };
            last = now;
        }
    });
    (low, cuts)
}
#[test]
fn a_queue_that_is_gone_at_once_was_no_slow_link() {
    let (mut all, mut deep) = (Vec::new(), 0);
    for start in [90, 290, 500] {
        for k in 0..12 {
            for long in [90, 150, 200] {
                let at = 14 * SECOND + k * 1007 * MS;
                let (low, cuts) = low(start * MBIT, tens(line(|_| 1000 * MBIT), at, NONE / 2, long * MS), at);
                deep += usize::from(cuts > 0);
                all.push((low / MS, start, k, long));
            }
        }
    }
    all.sort();
    assert!(deep > all.len() / 2, "the test shows nothing: {deep} cuts");
    // Where only a few small pictures waited, they prove too little.
    let most = all[all.len() * 95 / 100];
    assert!(most.0 < 200, "low for {} ms: {most:?}", most.0);
}
/// A radio that sends nothing for 20 to 60 ms about every `every` ns. What
/// waited then leaves at its usual rate, so a queue stands for a while.
fn radio(rate: impl Fn(u64) -> u64, every: u64) -> impl FnMut(u64) -> u64 {
    let (mut free, mut next, mut seed) = (0u64, SECOND + every, 47u32);
    move |now| {
        free = free.max(now);
        while free >= next {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            free = free.max(next + 20 * MS + u64::from(seed >> 8) % (40 * MS));
            next += every / 2 + u64::from(seed >> 4) % every;
        }
        free += (PACKET * SECOND).div_ceil(rate(now));
        free + 300_000
    }
}
#[test]
fn a_pause_inside_a_train_is_not_its_rate() {
    for speed in [12, 25, 40] {
        for every in [250, 500, 1000, 2000] {
            let c = Trains::known(speed * MBIT).c;
            let link = radio(|_| speed * MBIT, every * MS);
            let mut lowest = NONE;
            replay(c, 10 * MS, link, |_, estimate| lowest = lowest.min(estimate));
            assert!(
                lowest * 3 > speed * MBIT,
                "{} kb/s of {speed} Mb/s, a pause every {every} ms",
                lowest / 125
            );
        }
    }
}
#[test]
fn a_drop_on_a_radio_that_pauses_is_still_found() {
    for (start, slow) in [(25, 10), (25, 5), (40, 5)] {
        let mut all: Vec<_> = (0..40)
            .map(|k| {
                let t = (14 + k) * SECOND + k * 7 * MS;
                let rate = move |n| if n > t { slow * MBIT } else { start * MBIT };
                let (mut found, mut standing) = (20 * SECOND, 0);
                let mut link = radio(rate, SECOND);
                let timed = |now| {
                    let rx = link(now);
                    if (t + 2500 * MS..t + 5 * SECOND).contains(&now) {
                        standing = standing.max(rx - now);
                    }
                    rx
                };
                let c = Trains::known(start * MBIT).c;
                replay(c, 10 * MS, timed, |now, estimate| {
                    if now > t && estimate <= slow * MBIT * 5 / 4 {
                        found = found.min(now - t);
                    }
                });
                // The drop may fall inside a train. A cut to the rate of all
                // of it was too high, and left 387 ms standing for 4 s.
                assert!(standing < 150 * MS, "{start} to {slow}, {k}: {} ms", standing / MS);
                found / MS
            })
            .collect();
        all.sort();
        assert!(all[20] < 400, "{start} to {slow} Mb/s: {} ms", all[20]);
    }
}
#[test]
fn a_real_drop_is_still_found() {
    // Half the drops, wherever they fall in the recording.
    for start in [90, 290] {
        for slow in [40, 20, 8] {
            let mut all: Vec<_> = (0..40)
                .map(|k| {
                    let t = (14 + k) * SECOND + k * 7 * MS;
                    let rate = move |n| if n > t { slow * MBIT } else { 1000 * MBIT };
                    let mut found = NONE;
                    let c = Trains::known(start * MBIT).c;
                    replay(c, MS, pausing(line(rate), 4 * SECOND), |now, estimate| {
                        if now > t && estimate <= slow * MBIT * 11 / 10 {
                            found = found.min(now - t);
                        }
                    });
                    found
                })
                .collect();
            all.sort();
            assert!(
                all[20] < 300 * MS,
                "{start} to {slow} Mb/s: {} ms",
                all[20] / MS
            );
        }
    }
}
#[test]
fn a_growing_queue_is_not_a_longer_route() {
    for rtt in [1, 5, 20, 40] {
        let c = Trains::known(15 * MBIT).c;
        let (_, slowest) = replay(c, rtt * MS, shaper(20 * MBIT, 64_000), |_, _| {});
        assert!(slowest < 250 * MS, "{} ms at {rtt} ms", slowest / MS);
    }
}
#[test]
fn a_longer_route_is_not_a_queue() {
    // Nothing queues, but every packet takes longer from `t` on.
    // Less than the drain's threshold recovers like any cut, in two seconds.
    for extra in [25, 60] {
        for k in 0..20 {
            let t = (14 + k) * SECOND + k * 7 * MS;
            let mut near = pausing(line(|_| 1000 * MBIT), SECOND);
            let link = move |n| near(n) + if n > t { extra * MS } else { 0 };
            let (mut low, mut longest) = (NONE, 0);
            replay(Trains::known(90 * MBIT).c, MS, link, |now, estimate| {
                if estimate >= 60 * MBIT {
                    low = NONE;
                } else {
                    low = low.min(now);
                    longest = longest.max(now - low);
                }
            });
            assert!(longest < SECOND, "{} ms, +{extra} at {t}", longest / MS);
        }
    }
}
#[test]
fn a_queue_that_grows_while_draining_is_not_a_longer_route() {
    for wait in [60, 150, 400] {
        for k in 0..20 {
            let t = (14 + k) * SECOND + k * 7 * MS;
            let rate = move |n| match n {
                n if n <= t => 1000 * MBIT,
                n if n <= t + wait * MS => 20 * MBIT,
                _ => 5 * MBIT,
            };
            let mut settled = NONE;
            let link = pausing(line(rate), 4 * SECOND);
            replay(Trains::known(90 * MBIT).c, MS, link, |now, estimate| {
                if now < t + 2 * SECOND {
                    settled = estimate;
                }
            });
            assert!(settled < 7 * MBIT, "{} Mb/s, {wait} at {t}", settled / MBIT);
        }
    }
}
#[test]
fn quick_trains_open_a_fast_link_a_step_at_a_time() {
    let mut opened = NONE;
    let c = Trains::known(30 * MBIT).c;
    let start = c.round_after + SECOND;
    let (cuts, _) = replay(c, MS, line(|_| 1000 * MBIT), |now, estimate| {
        if estimate >= 120 * MBIT {
            opened = opened.min(now - start);
        }
    });
    assert!(
        opened < 200 * MS && cuts == 0,
        "{} ms, {cuts} cuts",
        opened / MS
    );
    // A shaper passes the same quick trains until its burst is spent.
    for burst in [16_000, 64_000, 256_000] {
        for rtt in [1, 5, 20, 40] {
            let c = Trains::known(15 * MBIT).c;
            let (_, slowest) = replay(c, rtt * MS, shaper(20 * MBIT, burst), |_, _| {});
            assert!(
                slowest < 250 * MS,
                "{} ms, {burst} at {rtt} ms",
                slowest / MS
            );
        }
    }
}
/// Sixty small pictures a second, each fully acknowledged before the next.
fn small_pictures(c: &mut Controller, rate: u64, packets: u32, count: u32) {
    let (mut now, mut free) = (100 * SECOND, 0);
    let mut seq = c.next_seq;
    for _ in 0..count {
        let start = now;
        let mut wire = Vec::new();
        for i in 1..=packets {
            now = now.max(c.due);
            let p = c.send_data(now, MAX, i == packets);
            free = now.max(free) + (PACKET * SECOND).div_ceil(rate);
            wire.push((p, free + 3 * MS));
        }
        now = now.max(free) + 6 * MS;
        for (p, rx) in wire {
            c.arrival(now, seq, p, rx);
            seq += 1;
        }
        c.feedback(6 * MS);
        now = now.max(start + SECOND / 60);
    }
}
#[test]
fn a_start_of_single_packets_keeps_its_first_rate() {
    let mut c = Controller::default();
    small_pictures(&mut c, 1000 * MBIT, 1, 12);
    assert_eq!(c.usable_capacity(), COLD);
    // Nobody confirms these ten.
    let mut c = Controller::default();
    for i in 0..10 {
        c.send_data(i * MS, MAX, true);
    }
    assert!(c.usable_capacity() < COLD / 10);
}
#[test]
fn three_packet_pictures_find_a_fast_link() {
    for reorder in [0, 6 * MS] {
        for low in [0, 70_000, 500_000] {
            let mut c = Controller {
                capacity: low,
                reorder,
                verified: (low > 0).then_some(99 * SECOND),
                ..Default::default()
            };
            small_pictures(&mut c, 1000 * MBIT, 3, 30);
            assert!(c.capacity >= 15 * MBIT, "{low} {reorder} {}", c.capacity);
            // The same pictures do not outrun a slow one.
            let mut c = Controller {
                capacity: low.min(70_000),
                reorder,
                verified: (low > 0).then_some(99 * SECOND),
                ..Default::default()
            };
            small_pictures(&mut c, MBIT, 3, 30);
            assert!(c.capacity <= MBIT * 5 / 4, "{low} {reorder} {}", c.capacity);
        }
    }
}
#[test]
fn slow_trains_without_a_queue_can_go_on() {
    let mut t = Trains::known(30 * MBIT);
    for _ in 0..900 {
        // Too little delay to be a queue, so nothing is cut.
        t.c.capacity = 30 * MBIT;
        t.send(4, 0, 80_000, 1_500_000);
        t.now += 3 * MS;
    }
    assert_eq!(t.c.shortage, u8::MAX);
}

#[test]
fn the_window_lasts_through_held_receipts() {
    // 40 Mb/s, 8 ms round trip. The viewer's clock differs by an hour.
    let window = |held: u64| {
        let mut c = Controller {
            capacity: 5_000_000,
            min_rtt: 8 * MS,
            ..Default::default()
        };
        let mut now = 5 * SECOND;
        let mut receipts = |n: u32, held: u64| {
            for i in 0..n {
                // Power saving holds every tenth receipt.
                let back = 4 * MS + if i % 10 == 9 { held } else { 0 };
                now += 10 * MS;
                c.returned(now, now - back + 3600 * SECOND);
            }
            c.window()
        };
        (receipts(400, held), receipts(211, 0))
    };
    let flight = |ms: u64| (5_000_000 * ms * MS / SECOND).div_ceil(PACKET) as u32;
    let usual = flight(23);
    // Jitter fits already. A hold opens the window for as long as they happen.
    assert_eq!(window(0), (usual, usual));
    assert_eq!(window(12 * MS), (usual, usual));
    assert_eq!(window(80 * MS), (flight(88), usual));
    // Nothing a receipt says opens it further than this.
    assert_eq!(window(SECOND), (flight(128), usual));
}
#[test]
fn noisy_arrivals_do_not_hold_a_fast_link_just_below_the_probe_limit() {
    // A probe is measured a little below its pace. While probes stopped at
    // ENOUGH the estimate settled just under it, where growth takes over.
    let passes = |start, link: &mut dyn FnMut(u64) -> u64| {
        let c = Trains::known(start * MBIT).c;
        let begin = c.round_after + SECOND;
        let mut at = NONE;
        replay(c, 6 * MS, link, |now, estimate| {
            if estimate >= ENOUGH * 11 / 10 {
                at = at.min(now - begin);
            }
        });
        at
    };
    for start in [16, 24, 26, 28] {
        let (mut link, mut seq) = (line(|_| 60 * MBIT), 0);
        let took = passes(start, &mut |now| {
            seq += 1;
            link(now) + seq * 7919 % 31 * 1000
        });
        assert!(took < SECOND, "{start} on 60 Mb/s: {} ms", took / MS);
        for seed in 1..=20u32 {
            let (mut link, mut noise, mut last) = (line(|_| 1000 * MBIT), seed * 7919, 0);
            let took = passes(start, &mut |now| {
                noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                last = (link(now) + u64::from(noise >> 8) % MS).max(last + 3_000);
                last
            });
            assert!(took < SECOND, "{start} on 1 Gb/s, {seed}: {} ms", took / MS);
        }
    }
}

/// Small pictures `gap` apart through a link, after the rate was set too low
/// at 2 s: padding packets sent, when the rate reached half the opening guess,
/// the rate at the end, the longest time without a new picture, and the longest
/// a packet waited on the link.
fn small_changes(
    rate: u64,
    link: u64,
    rtt: u64,
    gap: u64,
    seconds: u64,
) -> (u32, Option<u64>, u64, u64, u64) {
    use crate::{Costs, Endpoint, Receiver, Rx, Sender, Tx};
    let c = &mut Costs::default();
    let screen = crate::Stream {
        width: 256,
        height: 256,
        surface_id: 1,
    };
    let (mut tx, mut rx) = (Tx::create(&[], c).unwrap(), Rx::create(screen, c).unwrap());
    let mut pixels = vec![0u8; 256 * 256 * 4];
    let mut shown = pixels.clone();
    let (mut b, mut free, mut picture, mut seed) = ([0; MAX], 0u64, SECOND, 7u32);
    let mut wire = std::collections::VecDeque::<(u64, Vec<u8>)>::new();
    let mut back = std::collections::VecDeque::<(u64, Vec<u8>)>::new();
    let (mut pads, mut reached, mut slowest, mut known) = (0, None, 0, false);
    let (mut shown_at, mut waited, mut generation) = (0, 0, 0);
    let mut now = SECOND;
    while now < seconds * SECOND {
        if now >= picture {
            let y = (picture / gap % 200) as usize;
            for p in &mut pixels[y * 1024..][..1024] {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *p = (seed >> 24) as u8;
            }
            let all = crate::Rect {
                x: 0,
                y: 0,
                width: 256,
                height: 256,
            };
            let info = crate::Frame {
                width: 256,
                height: 256,
                stride: 1024,
                format: crate::BGRA8,
                colour: crate::SRGB,
                capture_ns: now,
                cursor: crate::Cursor::default(),
            };
            let frame = crate::Capture {
                info: &info,
                pixels: &pixels,
                dirty: &[all],
            };
            tx.frame(now, frame, c).unwrap();
            picture += gap;
        }
        while wire.front().is_some_and(|w| w.0 <= now) {
            let (at, p) = wire.pop_front().unwrap();
            rx.packet(at, &p, 0, c).unwrap();
        }
        if rx.changed {
            rx.present(now, &mut shown, 1024, c).unwrap();
        }
        while let Ok(n @ 1..) = rx.poll(now, &mut b, c) {
            back.push_back((now + rtt / 2, b[..n].to_vec()));
        }
        while back.front().is_some_and(|w| w.0 <= now) {
            let (at, p) = back.pop_front().unwrap();
            tx.packet(at, &p, 0, c).unwrap();
        }
        if known && reached.is_none() && tx.controller.capacity >= COLD / 2 {
            reached = Some((now - 2 * SECOND) / MS);
        }
        if rx.canvas.generation != generation {
            if known {
                slowest = slowest.max(now - shown_at);
            }
            (generation, shown_at) = (rx.canvas.generation, now);
        }
        if !known && now > 2 * SECOND {
            known = true;
            tx.controller.capacity = rate;
            tx.controller.verified = (rate > 0).then_some(now);
            tx.controller.prior = 10 * PACKET * 10;
            tx.controller.rounds = 0;
        }
        while tx.next_wakeup(c) <= now {
            let before = tx.padding.id * 10 + tx.padding.count;
            let n = tx.poll(now, &mut b, c).unwrap();
            if n == 0 {
                break;
            }
            pads +=
                u32::from(tx.padding.id * 10 + tx.padding.count != before && tx.padding.count > 0);
            waited = waited.max((free.max(now) - now) * u64::from(known));
            free = free.max(now) + (n as u64 + OVERHEAD) * SECOND / link;
            wire.push_back((free + rtt / 2, b[..n].to_vec()));
        }
        now += MS / 4;
    }
    assert!(rx.canvas.generation > 5, "the stream stopped");
    (
        pads,
        reached,
        tx.controller.capacity,
        slowest / MS,
        waited / MS,
    )
}

// Only here does a sender without a host get a video encoder. Without one every
// change goes out as exact tiles, which no real session does.
#[cfg(target_os = "macos")]
#[test]
fn small_pictures_leave_a_rate_that_is_too_low() {
    for gap in [SECOND / 60, SECOND / 24, SECOND / 10] {
        for low in [102_479, 0] {
            let (_, reached, rate, slowest, _) = small_changes(low, 1000 * MBIT, 5 * MS, gap, 4);
            assert!(
                reached.is_some_and(|ms| ms < 500),
                "{gap} {low} {reached:?} {rate}"
            );
            assert!(slowest <= gap / MS + 20, "{gap} {low} {slowest}");
        }
    }
}

#[test]
fn padding_leaves_a_slow_link_alone() {
    // A link that really is as slow as the rate says: one train to begin with,
    // then two in half a minute, no higher rate, and no queue longer than one train makes.
    for gap in [SECOND / 60, SECOND / 24, SECOND / 10] {
        let (pads, _, rate, _, waited) = small_changes(102_479, 102_479, 20 * MS, gap, 30);
        assert!(pads <= 30, "{pads}");
        assert!(rate < 110_000, "{rate}");
        assert!(waited < 10 * PACKET * 1000 / 102_479, "{waited}");
    }
}

/// The first 1.5 s of twelve sessions from a busy or quiet host to a handheld,
/// put through the controller. Each starts with its name and the rate that the
/// host settled on then, bytes/s. `p` is a picture: capture, first and last send,
/// packets, bytes, first and last arrival. `a` is an answer. Times are in us.
#[test]
fn recorded_starts() {
    for session in include_str!("starts.txt").split_inclusive('\n').fold(
        Vec::<Vec<&str>>::new(),
        |mut all, l| {
            if !l.starts_with("p ") && !l.starts_with("a ") {
                all.push(vec![]);
            }
            all.last_mut().unwrap().push(l.trim());
            all
        },
    ) {
        let (name, logged) = session[0].split_once(' ').unwrap();
        let logged: u64 = logged.parse().unwrap();
        let mut c = Controller::default();
        let mut waiting = Vec::<(u32, Stamp, u64)>::new();
        let (mut seq, mut now) = (0, 0);
        for l in &session[1..] {
            let v: Vec<u64> = l[2..]
                .split(' ')
                .map(|v| v.parse::<u64>().unwrap() * 1000)
                .collect();
            if l.starts_with("a ") {
                now = v[0];
                let seen: Vec<_> = waiting
                    .extract_if(.., |w| w.2 + MS / 5 < now && w.1.sent < now)
                    .collect();
                let Some(rx) = seen.iter().map(|w| w.2).max() else {
                    continue;
                };
                for w in &seen {
                    c.arrival(now, w.0, w.1, w.2);
                }
                c.returned(now, rx);
                c.feedback(now - seen.last().unwrap().1.sent);
                for w in &seen {
                    c.progress(now, w.1, rx);
                    c.receipt(now, w.1, false);
                }
                continue;
            }
            let (count, bytes) = (v[3] / 1000, v[4] / 1000);
            let full = (bytes / count).min(MAX as u64);
            for i in 0..count {
                let at = |a: u64, b: u64| a + b.saturating_sub(a) * i / (count - 1).max(1);
                let n = if i + 1 == count {
                    (bytes - full * i).min(MAX as u64)
                } else {
                    full
                };
                let p = c.send_data(at(v[1], v[2]), n as usize, i + 1 == count);
                if v[5] > 0 {
                    waiting.push((seq, p, at(v[5], v[6])));
                }
                seq += 1;
            }
        }
        let rate = c.usable_capacity();
        println!(
            "{name}: {:.2} Mb/s, recorded {:.2}, rounds {}, padding {:?}",
            rate as f64 * 8e-6,
            logged as f64 * 8e-6,
            c.rounds,
            c.padding_at() <= now
        );
        // The host settled near 1 Mb/s here, on links that were fast. That was
        // the fault: a guess that a busy computer had lowered.
        if ["load-1", "load-2", "load-4", "load-5", "load-6", "load-8", "load-9"].contains(&name) {
            assert!(rate >= MBIT * 8, "{name} starts slowly again: {rate}");
            continue;
        }
        assert!(rate.abs_diff(logged) * 4 < logged, "{name} {rate} {logged}");
        // Whichever way it got there, a low rate is tested at once.
        assert!(rate > COLD / 8 || c.padding_at() <= now, "{name}");
    }
}

/// A start on a fast link while the host's computer is busy: its loop, its
/// sending thread and the viewer's reads all wake late now and then.
/// The rate measured after a second, with pictures of only a packet or two.
/// With `lost`, no answer to the first test arrives, and it gets longer.
#[cfg(target_os = "macos")]
fn busy_start(seed: u32, prior: u64, lost: bool) -> u64 {
    use crate::{Costs, Endpoint, Receiver, Rx, Sender, Tx};
    let c = &mut Costs::default();
    let screen = crate::Stream {
        width: 256,
        height: 256,
        surface_id: 1,
    };
    let (mut tx, mut rx) = (Tx::create(&[], c).unwrap(), Rx::create(screen, c).unwrap());
    let mut pixels = vec![0u8; 256 * 256 * 4];
    let mut shown = pixels.clone();
    let mut b = [0; MAX];
    let mut rng = seed.wrapping_mul(2654435761) | 1;
    let mut random = move || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        f64::from(rng) / f64::from(u32::MAX)
    };
    // Usually prompt, one time in ten up to 20 ms late.
    let mut late = move || {
        let r = random();
        if r >= 0.1 {
            (r * 0.3 * MS as f64) as u64
        } else {
            (random() * 20. * MS as f64) as u64
        }
    };
    let (mut pacer, mut wire, mut back) = (
        std::collections::VecDeque::<(u64, Vec<u8>)>::new(),
        std::collections::VecDeque::<(u64, Vec<u8>)>::new(),
        std::collections::VecDeque::<(u64, Vec<u8>)>::new(),
    );
    let (mut host_at, mut pacer_at, mut viewer_at) = (0, 0, 0);
    let (mut picture, mut line, mut noise) = (SECOND, 0, 7u32);
    tx.controller.prior = prior;
    let mut now = SECOND;
    let end = if lost { 5 * SECOND / 2 } else { SECOND };
    while now < SECOND + end {
        if now >= viewer_at {
            viewer_at = now + late();
            while wire.front().is_some_and(|w| w.0 <= now) {
                let p = wire.pop_front().unwrap().1;
                rx.packet(now, &p, 0, c).unwrap();
            }
            if rx.changed {
                rx.present(now, &mut shown, 1024, c).unwrap();
            }
            while let Ok(n @ 1..) = rx.poll(now, &mut b, c) {
                let answer = b[4..8] == crate::PADDING_ACK.to_le_bytes();
                if !(lost && answer && now < 3 * SECOND / 2) {
                    back.push_back((now + 2 * MS, b[..n].to_vec()));
                }
            }
        }
        if now >= host_at {
            host_at = now + late();
            if now >= picture {
                for p in &mut pixels[line * 1024..][..1024] {
                    noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                    *p = (noise >> 24) as u8;
                }
                line = (line + 1) % 200;
                let all = crate::Rect {
                    x: 0,
                    y: 0,
                    width: 256,
                    height: 256,
                };
                let info = crate::Frame {
                    width: 256,
                    height: 256,
                    stride: 1024,
                    format: crate::BGRA8,
                    colour: crate::SRGB,
                    capture_ns: now,
                    cursor: crate::Cursor::default(),
                };
                tx.frame(
                    now,
                    crate::Capture {
                        info: &info,
                        pixels: &pixels,
                        dirty: &[all],
                    },
                    c,
                )
                .unwrap();
                picture += SECOND
                    / if tx.controller.usable_capacity() < 200_000 {
                        24
                    } else {
                        60
                    };
            }
            while back.front().is_some_and(|w| w.0 <= now) {
                let p = back.pop_front().unwrap().1;
                tx.packet(now, &p, 0, c).unwrap();
            }
            for _ in 0..64 {
                let (due, n) = tx.poll_desktop(now, true, &mut b, c).unwrap();
                if n == 0 && tx.next_wakeup(c) > now {
                    break;
                }
                if n > 0 {
                    pacer.push_back((due, b[..n].to_vec()));
                }
            }
        }
        if now >= pacer_at && pacer.front().is_some_and(|p| p.0 <= now) {
            while pacer.front().is_some_and(|p| p.0 <= now) {
                let (due, p) = pacer.pop_front().unwrap();
                tx.released(due, now);
                wire.push_back((now + 2 * MS, p));
            }
            pacer_at = now + late();
        }
        let next = |q: &std::collections::VecDeque<(u64, Vec<u8>)>, at: u64| {
            q.front().map_or(NONE, |p| p.0.max(at))
        };
        now = next(&pacer, pacer_at)
            .min(next(&wire, viewer_at))
            .min(host_at)
            .clamp(now + MS / 20, now + MS);
    }
    tx.controller.capacity
}

#[cfg(target_os = "macos")]
#[test]
fn a_busy_computer_soon_finds_a_fast_link() {
    // The usual opening guess, and one lowered by a late first answer.
    for prior in [COLD, 10 * PACKET * 10] {
        for lost in [false, true] {
            let mut rates: Vec<_> = (1..=20).map(|seed| busy_start(seed, prior, lost)).collect();
            rates.sort();
            assert!(rates[0] > 0 && rates[4] > 3 * MBIT, "{prior} {lost} {rates:?}");
        }
    }
}

/// A Wi-Fi pause cut the rate to under 1 Mb/s, and most of a large picture was
/// lost with it. The link is back at 100 Mb/s, but there is nothing to send
/// except repairs, and those can't show that the rate is too low.
#[test]
fn a_rate_cut_during_a_large_loss_comes_back() {
    use crate::{Costs, Endpoint, Receiver, Rx, Sender, Tx};
    use std::collections::VecDeque;
    let c = &mut Costs::default();
    let screen = crate::Stream { width: 1024, height: 1024, surface_id: 1 };
    let (mut tx, mut rx) = (Tx::create(&[], c).unwrap(), Rx::create(screen, c).unwrap());
    let mut seed = 7u32;
    let mut show = |tx: &mut Tx, now, c: &mut Costs| {
        let pixels: Vec<u8> = (0..1024 * 1024 * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
            .collect();
        let info = crate::Frame {
            width: 1024,
            height: 1024,
            stride: 4096,
            format: crate::BGRA8,
            colour: crate::SRGB,
            capture_ns: now,
            cursor: crate::Cursor::default(),
        };
        let all = crate::Rect { x: 0, y: 0, width: 1024, height: 1024 };
        tx.frame(now, crate::Capture { info: &info, pixels: &pixels, dirty: &[all] }, c).unwrap();
    };
    let mut b = [0; MAX];
    let (mut wire, mut back) = (VecDeque::<(u64, Vec<u8>)>::new(), VecDeque::<(u64, Vec<u8>)>::new());
    let (mut now, mut free, mut sent, mut lossy, mut cut) = (SECOND, 0, 0, false, None);
    show(&mut tx, now, c);
    let back_up = loop {
        while wire.front().is_some_and(|w| w.0 <= now) {
            let (at, p) = wire.pop_front().unwrap();
            rx.packet(at, &p, 0, c).unwrap();
        }
        while let Ok(n @ 1..) = rx.poll(now, &mut b, c) {
            back.push_back((now + 5 * MS, b[..n].to_vec()));
        }
        while back.front().is_some_and(|w| w.0 <= now) {
            let (at, p) = back.pop_front().unwrap();
            tx.packet(at, &p, 0, c).unwrap();
        }
        if !lossy && now >= 4 * SECOND {
            lossy = true;
            sent = 0;
            // The pause is in the round trip too, so the window is large.
            tx.controller.capacity = 100 * MBIT;
            tx.controller.min_rtt = 250 * MS;
            show(&mut tx, now, c);
        }
        while tx.next_wakeup(c) <= now {
            let n = tx.poll(now, &mut b, c).unwrap();
            if n == 0 {
                break;
            }
            sent += 1;
            // Of the large picture one packet in ten arrives.
            if lossy && cut.is_none() && sent % 10 != 0 {
                continue;
            }
            free = free.max(now) + (n as u64 + OVERHEAD) * SECOND / (100 * MBIT);
            wire.push_back((free + 5 * MS, b[..n].to_vec()));
        }
        // The sender may have cut the rate itself by then, from what arrived.
        if lossy && cut.is_none() && (tx.flight.len() >= 400 || tx.controller.capacity < 10 * MBIT) {
            cut = Some(now);
            tx.controller.capacity = 60_000;
        }
        if let Some(cut) = cut {
            if tx.controller.capacity >= COLD {
                break Some((now - cut) / MS);
            }
            if now > cut + 5 * SECOND {
                break None;
            }
        }
        assert!(now < 20 * SECOND, "{lossy} {} {}", tx.flight.len(), tx.queue.len());
        now += MS / 4;
    };
    eprintln!("16 Mb/s again after {back_up:?} ms");
    assert!(back_up.is_some_and(|ms| ms < 1000), "{back_up:?} {}", tx.controller.capacity);
}

/// Text of about 150 kB that changes right after a key press: how long it takes
/// to send, in ms, and the most packets under way, on a link of `rate` that has
/// been measured. The receipts come back every 4 ms, 3 ms after the packets.
fn text_after_a_key(rate: u64) -> (u64, usize) {
    use crate::{Costs, Endpoint, Receiver, Rx, Sender, Tx};
    use std::collections::VecDeque;
    let c = &mut Costs::default();
    let screen = crate::Stream { width: 1024, height: 1024, surface_id: 1 };
    let (mut tx, mut rx) = (Tx::create(&[], c).unwrap(), Rx::create(screen, c).unwrap());
    let mut seed = 7u32;
    let mut pixels = vec![0u8; 1024 * 1024 * 4];
    let mut b = [0; MAX];
    let (mut wire, mut back) = (VecDeque::<(u64, Vec<u8>)>::new(), VecDeque::<(u64, Vec<u8>)>::new());
    let (mut now, mut free, mut most) = (SECOND, 0, 0);
    let mut key = None;
    loop {
        if now == SECOND || now == 4 * SECOND {
            if now > SECOND {
                key = Some(now);
                tx.controller.capacity = rate;
                tx.keyboard_input(now);
                // Twelve squares of noise.
                for (y, row) in pixels.chunks_exact_mut(4096).enumerate() {
                    if y < 128 {
                        for p in &mut row[..6 * 64 * 4] {
                            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                            *p = (seed >> 24) as u8;
                        }
                    }
                }
            }
            let info = crate::Frame {
                width: 1024,
                height: 1024,
                stride: 4096,
                format: crate::BGRA8,
                colour: crate::SRGB,
                capture_ns: now,
                cursor: crate::Cursor::default(),
            };
            let all = crate::Rect { x: 0, y: 0, width: 1024, height: 1024 };
            tx.frame(now, crate::Capture { info: &info, pixels: &pixels, dirty: &[all] }, c).unwrap();
        }
        while wire.front().is_some_and(|w| w.0 <= now) {
            let (at, p) = wire.pop_front().unwrap();
            rx.packet(at, &p, 0, c).unwrap();
        }
        if now % (4 * MS) == 0 {
            while let Ok(n @ 1..) = rx.poll(now, &mut b, c) {
                back.push_back((now + 3 * MS / 2, b[..n].to_vec()));
            }
        }
        while back.front().is_some_and(|w| w.0 <= now) {
            let (at, p) = back.pop_front().unwrap();
            tx.packet(at, &p, 0, c).unwrap();
        }
        while tx.next_wakeup(c) <= now {
            let n = tx.poll(now, &mut b, c).unwrap();
            if n == 0 {
                break;
            }
            free = free.max(now) + (n as u64 + OVERHEAD) * SECOND / rate;
            wire.push_back((free + 3 * MS / 2, b[..n].to_vec()));
        }
        if let Some(key) = key {
            most = most.max(tx.flight.len());
            if now > key + MS && tx.queue.is_empty() || now > key + 2 * SECOND {
                return ((now - key) / MS, most);
            }
        }
        now += MS / 20;
    }
}

#[test]
fn text_after_a_key_uses_a_fast_link() {
    let (fast, _) = text_after_a_key(280 * MBIT);
    let (slow, most) = text_after_a_key(5 * MBIT);
    eprintln!("{fast} ms at 280 Mb/s; {slow} ms and {most} packets at 5 Mb/s");
    assert!(fast < 25, "{fast}");
    // The next key still finds a short queue on a slow one.
    assert!(most <= 12, "{most}");
}

/// Wi-Fi sends nothing for 200 ms. What waited then arrives at the usual
/// rate, less a few packets, and the next one is late too. In home Wi-Fi
/// pattern 635 this cut a 104 Mb/s estimate to 5.
#[test]
fn a_pause_and_a_loss_do_not_set_a_rate() {
    for lost in [1, 5, 20] {
        let mut link = Link::known(30 * MBIT, 20);
        link.round(10, false);
        let start = link.now;
        let stamp = |n: u32| Stamp {
            sent: start + u64::from(n) * MS / 2,
            pace: 30 * MBIT,
            bytes: PACKET,
            limited: false,
            spare: false,
        };
        for n in 0..60 {
            let p = stamp(n);
            let late = if n < 5 { 0 } else { 200 };
            link.c.arrival(start + SECOND, link.seq + n, p, p.sent + (10 + late) * MS);
        }
        for n in 0..60 {
            link.c.receipt(start + SECOND, stamp(n), n >= 60 - lost);
        }
        for n in 60..70 {
            let p = stamp(n);
            link.c.arrival(start + SECOND, link.seq + n, p, p.sent + 210 * MS);
        }
        assert!(link.c.capacity > 20 * MBIT, "{lost} lost: {} kb/s", link.c.capacity / 125);
    }
}

/// Measured on a phone: 37 Mb/s, and a radio that holds
/// packets for 20 to 35 ms, half a second at a time.
#[test]
fn a_wandering_delay_on_a_long_way_round_is_no_queue() {
    // How long the way there and the way back take, in turn.
    let run = |held: u64| {
        let mut t = Trains::known(37 * MBIT);
        for n in 0..40 {
            let wait = if n < 10 { 0 } else { held };
            t.send(12, wait * MS, 3 * MS, 0);
            let rx = t.now + wait * MS;
            t.c.returned(rx + wait * MS, rx);
            t.c.feedback((3 + 2 * wait) * MS);
        }
        t.c
    };
    assert!(run(0).text_burst(0, None, 4 * PACKET));
    let c = run(15);
    assert!(c.min_rtt > 30 * MS);
    assert!(c.text_burst(0, None, 4 * PACKET), "path {} ns", c.path());
    // Its own bytes under way are a queue.
    assert!(!c.text_burst(SECOND, Some(0), 60 * PACKET));
}

/// Packets sent `gap` apart that take these times to arrive after the one
/// before, on a link known to carry 36 Mb/s. The limit for the next picture.
fn limited(gap: u64, waits: &[u64]) -> Option<usize> {
    let mut t = Trains::known(36 * MBIT);
    let mut rx = t.now + 300_000;
    for (n, wait) in waits.iter().enumerate() {
        let sent = t.now + n as u64 * gap;
        rx = (rx + wait).max(sent + 300_000);
        let p = Stamp { sent, bytes: PACKET, pace: 36 * MBIT, limited: false, spare: false };
        t.c.arrival(rx + MS, t.seq + n as u32, p, rx);
    }
    t.c.admission(rx + MS, None, 0)
}

#[test]
fn one_pause_does_not_limit_pictures() {
    let us = 1_000;
    // As recorded: 54 ms, then the next packet at once.
    assert_eq!(limited(30 * us, &[0, 53_700 * us, 90 * us]), None);
    assert_eq!(limited(30 * us, &[0, 53_700 * us]), None);
    assert_eq!(limited(300 * us, &[0, 300 * us, 30 * MS, 300 * us, 300 * us]), None);
    // A link that slowed down makes every packet wait, and two show it.
    for mbps in [1, 2, 4] {
        let wait = PACKET * SECOND / (mbps * MBIT);
        assert!(limited(300 * us, &[0, wait, wait, wait]).is_some(), "{mbps} Mb/s");
    }
    assert!(limited(300 * us, &[0, 12 * MS, 12 * MS]).is_some());
    // Also after a pause.
    assert!(limited(300 * us, &[0, 40 * MS, 6 * MS, 6 * MS]).is_some());
}

// The sender's thread wakes every 8 ms on a busy computer: what came due goes
// out at once, and a picture's last packet goes with the next wake.
fn busy(link: u64) -> Controller {
    let mut c = Controller::default();
    let (mut now, mut seq, mut free) = (SECOND, 0, 0);
    for _ in 0..300 {
        let bytes = if c.capacity == 0 { 7_000 } else { c.usable_capacity() / 60 };
        let packets = (bytes / PACKET).max(5);
        let (mut due, mut sent) = (now, Vec::new());
        for i in 0..packets {
            due = due.max(c.due);
            let mut p = c.send_data(due, MAX, i + 1 == packets);
            p.sent = due.next_multiple_of(8 * MS) + i * 5_000;
            free = free.max(p.sent) + PACKET * SECOND / link;
            sent.push((seq, p, free + MS / 2));
            seq += 1;
        }
        now = (free.max(due) + MS).next_multiple_of(8 * MS);
        c.feedback(8 * MS);
        for (seq, p, rx) in sent {
            c.arrival(now, seq, p, rx);
            c.receipt(now, p, false);
        }
        now += 8 * MS;
    }
    c
}

#[test]
fn a_busy_sender_still_finds_a_fast_link() {
    let c = busy(1000 * MBIT);
    assert!(c.capacity > 2 * ENOUGH, "{} Mb/s", c.capacity / MBIT);
}

#[test]
fn a_busy_sender_does_not_overrun_a_slow_link() {
    for mbit in [1, 3, 8, 20] {
        let c = busy(mbit * MBIT);
        assert!(c.usable_capacity() <= mbit * MBIT * 3 / 2, "{mbit}: {} Mb/s", c.usable_capacity() / MBIT);
    }
}

#[test]
fn a_slow_first_answer_does_not_make_a_fast_link_slow() {
    let mut c = Controller::default();
    let (mut now, mut seq) = (SECOND, 0);
    let mut waiting = Vec::new();
    for picture in 0..600 {
        // The first picture is five packets. Later ones are easy to code: one
        // or two, too few to measure anything with.
        let packets = if picture == 0 { 5 } else { 1 + picture % 2 };
        let mut due = now;
        for i in 0..packets {
            due = due.max(c.due);
            let p = c.send_data(due, MAX, i + 1 == packets);
            // The viewer starts up for 130 ms, then reads all that came.
            let rx = (due + MS).max(SECOND + 130 * MS + u64::from(seq) * 5_000);
            waiting.push((seq, p, rx));
            seq += 1;
        }
        now += SECOND / 60;
        if picture >= 8 {
            c.feedback(5 * MS);
            for (seq, p, rx) in waiting.extract_if(.., |w| w.2 < now) {
                c.arrival(now, seq, p, rx);
                c.receipt(now, p, false);
                c.progress(now, p, rx);
            }
        }
    }
    assert!(c.usable_capacity() >= COLD / 2, "{} Mb/s", c.usable_capacity() * 8 / 1_000_000);
}

#[test]
fn one_group_read_together_does_not_raise_the_rate() {
    // Four packets take 813 us at 37 Mb/s. Now and then the viewer reads them
    // together and stamps them 122 us apart.
    let mut t = Trains::known(37 * MBIT);
    for n in 0..300 {
        let stretch = if n % 30 >= 28 { 32_000 } else { 723_000 };
        t.send(4, 0, 90_000, stretch);
        t.c.feedback(2 * MS);
        assert!(t.c.capacity < 40 * MBIT, "group {n}: {} Mb/s", t.c.capacity / MBIT);
    }
    // A link that got faster shows it in every group.
    for _ in 0..12 {
        t.send(4, 0, 90_000, 32_000);
        t.c.feedback(2 * MS);
    }
    assert!(t.c.capacity > 150 * MBIT, "{} Mb/s", t.c.capacity / MBIT);
}

#[test]
fn a_radios_group_is_not_the_links_rate() {
    // A radio of 21 Mb/s sent what waited every 3 ms at ten times that. Four
    // packets fit in one such group, and the estimate went to 218 Mb/s.
    let mut t = Trains::known(37 * MBIT);
    for n in 0..300 {
        t.send(4, n * 7 % 3 * MS, 90_000, 32_000);
        t.c.feedback(2 * MS);
        if n < 12 {
            t.known_again(37 * MBIT);
        }
        assert!(t.c.capacity < 40 * MBIT, "group {n}: {} Mb/s", t.c.capacity / MBIT);
    }
    // It only says how far a test over several pictures may look.
    assert!(t.c.goal() > 150 * MBIT);
}

/// Pictures of `packets` packets, 60 a second, over a link of `rate` to a radio
/// that hands on what it has every `every` ns. The rate after each second.
fn bunched(cap: u64, from: u64, rate: u64, packets: u32, every: u64, seconds: u64) -> Vec<u64> {
    let mut c = Controller {
        cap,
        capacity: from,
        // It was at the limit, and was cut.
        high_water: cap,
        verified: Some(99 * SECOND),
        ..Controller::default()
    };
    let (mut now, mut free, mut last, mut rates) = (100 * SECOND, 0u64, 0u64, Vec::new());
    let (mut seq, mut noise) = (c.next_seq, 47u32);
    for n in 1..=seconds * 60 {
        let start = now;
        let mut wire = Vec::new();
        // A quiet second first, as after a connect.
        let packets = if n <= 60 { 2 } else { packets };
        for i in 1..=packets {
            now = now.max(c.due);
            let p = c.send_data(now, MAX, i == packets);
            free = now.max(free) + (PACKET * SECOND).div_ceil(rate);
            last = (free.next_multiple_of(every)).max(last) + 40_000;
            wire.push((p, last));
        }
        now = now.max(last) + 3 * MS;
        for (p, rx) in wire {
            c.arrival(now, seq, p, rx);
            seq += 1;
        }
        c.feedback(now - start);
        now = now.max(start + 15 * MS + u64::from(noise >> 8) % (3 * MS));
        if n % 60 == 0 {
            rates.push(c.usable_capacity());
        }
    }
    rates
}
#[test]
fn pictures_that_arrive_in_bunches_find_the_limit() {
    // Of all packet counts and bunches, the mean of the rates they end with.
    let mean = |link| {
        let mut sum = 0;
        let mut least = NONE;
        for packets in [4, 6, 9, 14] {
            for every in [3 * MS, 5 * MS, 8 * MS, 11 * MS] {
                let rate = bunched(10 * MBIT, 5 * MBIT, link, packets, every, 9)[8];
                (sum, least) = (sum + rate, least.min(rate));
            }
        }
        (sum / 16, least)
    };
    // It was 6.7 Mb/s, with some at 2.7.
    let ((fast, _), (slow, least)) = (mean(300 * MBIT), mean(5 * MBIT));
    assert!(fast > 8 * MBIT, "{} kb/s", fast / 125);
    // Pictures take 85% of it, so 6% over is no queue. It was 4.9 Mb/s, but
    // with some at 2.7 and others at 6.
    assert!(slow < 5300 * 125 && least >= 5 * MBIT, "{} kb/s, {}", slow / 125, least / 125);
}

/// A Steam Deck on Wi-Fi reads what came every 3.15 ms. A train of four that ends
/// with the first packet of a read then always measures 4.7 Mb/s.
fn deck(cap: u64, from: u64, hold: u64, stalls: u8, seed: u32) -> Vec<u64> {
    let mut c = Controller { cap, capacity: from, high_water: from * 100 / 58, verified: Some(100 * SECOND), stalls, cooldown: 4 * SECOND, probe_at: 102 * SECOND, min_rtt: 3 * MS, rtt: 15 * MS, rounds: 20, peaks: [from; 10], ..Controller::default() };
    let (mut now, mut last, mut noise) = (100 * SECOND, 0u64, seed);
    let mut seq = c.next_seq;
    let mut random = move |n: u64| {
        noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
        u64::from(noise >> 8) % n
    };
    let mut out = vec![];
    for n in 1..=900u64 {
        let start = now;
        let packets = [6, 6, 2, 6, 7][n as usize % 5] * if cap == 0 { 3 } else { cap / (10 * MBIT) };
        let mut wire = Vec::new();
        for i in 1..=packets {
            now = now.max(c.due) + random(60_000);
            let p = c.send_data(now, MAX, i == packets);
            last = (now + 300_000 + random(hold + 1)).next_multiple_of(3_150_000).max(last) + 5_000;
            wire.push((p, last));
        }
        now = now.max(last) + 6 * MS;
        for (p, rx) in wire {
            c.arrival(now, seq, p, rx);
            seq += 1;
        }
        c.feedback(now - start);
        now = now.max(start + SECOND / 60 + random(MS));
        if n % 60 == 0 {
            out.push(c.usable_capacity() * 10 / MBIT);
        }
    }
    out
}
#[test]
fn a_deck_on_wifi_comes_back_to_the_limit() {
    let mut slow = vec![];
    for cap in [10 * MBIT, 20 * MBIT] {
        for hold in [0, MS, 2 * MS, 3 * MS] {
            for seed in 1..=8 {
                let rates = deck(cap, cap * 58 / 100, hold, 3, seed);
                let back = rates.iter().position(|r| r * MBIT >= cap * 9);
                if back.is_none_or(|n| n > 6) {
                    slow.push((cap / MBIT, hold / MS, seed, rates));
                }
            }
        }
    }
    // 28 before a gain started the next test at once.
    assert!(slow.len() <= 14, "{} of 64: {slow:?}", slow.len());
}

/// Ten seconds of pictures through a link that lets `burst` bytes through at
/// once. `load` is a percentage of its `rate` for each second. Returns the
/// longest that a packet took and the estimate at the end.
fn allowance(known: u64, rate: u64, burst: u64, load: impl Fn(u64) -> u64) -> (u64, u64) {
    let mut link = shaper(rate, burst);
    let mut c = Trains::known(known).c;
    (c.probe_at, c.min_rtt, c.rtt) = (0, 5 * MS, 5 * MS);
    let start = c.round_after + SECOND;
    let (mut now, mut seq, mut worst) = (start, c.next_seq, 0);
    let mut wire = std::collections::VecDeque::<(u32, Stamp, u64)>::new();
    let mut usual = vec![];
    for n in 0..600u64 {
        now = now.max(start + n * SECOND / 60);
        usual.push(c.usable_capacity());
        let bytes = (rate * load(n) / 100).min(c.budget(0)) / 60;
        let packets = bytes.div_ceil(MAX as u64).max(1);
        for i in 1..=packets {
            now = now.max(c.due);
            while let Some(&(s, p, rx)) = wire.front().filter(|w| w.2 + 4 * MS <= now) {
                wire.pop_front();
                c.feedback(rx + 4 * MS - p.sent);
                c.arrival(rx + 4 * MS, s, p, rx);
                c.receipt(rx + 4 * MS, p, false);
            }
            let p = c.send_data(now, MAX, i == packets);
            let rx = link(now);
            if n >= 60 {
                worst = worst.max(rx - now);
            }
            wire.push_back((seq, p, rx));
            seq += 1;
        }
    }
    // Each look for a faster link gets it wrong for a moment, so not the last one alone.
    let usual = &mut usual[300..];
    usual.sort_unstable();
    (worst, usual[150])
}
#[test]
fn a_burst_allowance_does_not_hide_a_slower_link() {
    let mut waits = vec![];
    for known in [10 * MBIT, 20 * MBIT, 30 * MBIT] {
        for share in [50, 65, 75] {
            for burst in [12_000, 24_000, 48_000] {
                let rate = known * share / 100;
                let (_, estimate) = allowance(known, rate, burst, |_| 120);
                assert!(estimate < rate * 21 / 20, "{} of {} kb/s", estimate / 125, rate / 125);
                // Light load passes at once and proves nothing about heavy load.
                for light in [40, 70] {
                    let load = |n| if n % 200 > 150 { 400 } else { light };
                    waits.push(allowance(known, rate, burst, load).0 / MS);
                }
            }
        }
    }
    // It was 207 ms, and 280 with every proof believed.
    let mean = waits.iter().sum::<u64>() / waits.len() as u64;
    assert!(mean < 230, "{mean} ms: {waits:?}");
}


/// The Deck on 23 Dec 2026: a pause of the radio took the rate from 78 to 4 Mb/s,
/// where it stayed for 3 s.
#[test]
fn the_first_look_after_a_deep_cut_comes_soon() {
    let mut c = Trains::known(80 * MBIT).c;
    let mut wait = |after: u64, to: u64| {
        let now = 100 * SECOND + after;
        c.capacity = 80 * MBIT;
        c.drain(now, to, "delay");
        c.probe_at - c.drain_until
    };
    assert_eq!(wait(0, 40 * MBIT), 2 * SECOND);
    assert_eq!(wait(SECOND, 4 * MBIT), 500 * MS);
    // A link that lets short bursts through and nothing more fails again.
    assert_eq!(wait(3 * SECOND, 4 * MBIT), 2 * SECOND);
    assert_eq!(wait(14 * SECOND, 4 * MBIT), 500 * MS);
}

/// Home Wi-Fi on 22 Dec 2026: the radio hands a group of four on in two bursts
/// about 2.3 ms apart, once, or again 5 to 15 ms later. `slow`: 13 Mb/s from
/// 10 s on. Returns the lowest rate, and when it fell below 16 Mb/s.
fn split_groups(twice: bool, every: u64, rtt: u64, mbit: u64, slow: bool, seed: u32) -> (u64, u64) {
    let from = 100 * SECOND;
    let known = 75 * MBIT / 2;
    let mut c = Trains::known(known).c;
    (c.cap, c.min_rtt, c.rtt, c.verified, c.probe_at) = (known, rtt, rtt + MS, Some(from), from);
    let mut noise = seed;
    let mut random = move |n: u64| {
        noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
        u64::from(noise >> 8) % n
    };
    let (mut now, mut free, mut last, mut seq, mut pair) = (from, 0, 0, c.next_seq, false);
    let mut event = from + every;
    let mut wire = std::collections::VecDeque::<(u64, u32, Stamp, u64)>::new();
    let (mut lowest, mut found) = (NONE, NONE);
    let slows = from + if slow { 10 * SECOND } else { NONE / 2 };
    for n in 0..3600 {
        now = now.max(from + n * SECOND / 60 + random(2 * MS));
        // Small pictures, and one of 40 kB a second.
        let packets = if n % 60 == 30 { 34 } else { 1 + random(2 * mbit * MBIT / 60 / MAX as u64) };
        let mut first = 0;
        for i in 0..packets {
            now = now.max(c.due);
            while wire.front().is_some_and(|w| w.0 <= now) {
                let (at, seq, p, rx) = wire.pop_front().unwrap();
                c.feedback(at - p.sent);
                c.arrival(at, seq, p, rx);
                c.receipt(at, p, false);
            }
            now = now.max(c.due);
            let p = c.send_data(now, MAX, i + 1 == packets);
            let rate = if now >= slows { 13 } else { 300 };
            free = free.max(now) + (PACKET * SECOND).div_ceil(rate * MBIT);
            if i % 4 == 0 {
                first = 0;
                if now > event && packets >= i + 4 {
                    first = 1 + random(3);
                    pair = twice && !pair;
                    event = now + if pair { 5 * MS + random(10 * MS) } else { every / 2 + random(every) };
                }
            }
            let held = if first > 0 && i % 4 >= first { 2_100_000 + random(500_000) } else { 0 };
            last = (free + 300_000 + random(100_000) + held).max(last + 5_000);
            let back = (last + rtt - 300_000 + random(rtt / 4)).max(wire.back().map_or(0, |w| w.0));
            wire.push_back((back, seq, p, last));
            seq += 1;
        }
        lowest = lowest.min(c.usable_capacity());
        if now >= slows && c.usable_capacity() < 16 * MBIT {
            found = found.min(now - slows);
        }
    }
    (lowest, found)
}
#[test]
fn a_radio_that_splits_a_group_is_no_slower_link() {
    for twice in [false, true] {
        for every in [1, 2, 5] {
            for rtt in [4, 10, 20] {
                for seed in 0..8 {
                    let (lowest, _) = split_groups(twice, every * SECOND, rtt * MS, 5, false, 47 + seed * 977);
                    assert!(lowest >= 30 * MBIT, "{} Mb/s, {twice} {every} s {rtt} ms", lowest / MBIT);
                }
            }
        }
    }
    // One that is slower is found as before.
    for rtt in [4, 10, 20] {
        let mut all: Vec<_> =
            (0..16).map(|k| split_groups(true, 5 * SECOND, rtt * MS, 5, true, 47 + k * 977).1).collect();
        all.sort();
        assert!(all[8] < 100 * MS && all[15] < 300 * MS, "{} {} ms", all[8] / MS, all[15] / MS);
    }
}

/// A Steam Deck that reads every 3.2 ms, on Wi-Fi that carries `link`, with a
/// limit of `cap`. Pictures fill the budget. The estimate after each second,
/// and the longest that a packet waited in the last ten of 20 s.
fn limited_deck(cap: u64, link: impl Fn(u64) -> u64, from: u64, seed: u32) -> (Vec<u64>, u64) {
    let start = 100 * SECOND;
    let mut c = Trains::known(from).c;
    (c.cap, c.min_rtt, c.rtt, c.verified, c.probe_at) = (cap, 3 * MS, 12 * MS, Some(start), start);
    let mut noise = seed;
    let mut random = move |n: u64| {
        noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
        u64::from(noise >> 8) % n
    };
    let (mut now, mut free, mut read, mut seq) = (start, 0, 0, c.next_seq);
    let mut wire = std::collections::VecDeque::<(u64, u32, Stamp, u64)>::new();
    let (mut rates, mut waited) = (vec![], 0);
    for n in 0..1200 {
        now = now.max(start + n * SECOND / 60 + random(2 * MS));
        let packets = (c.budget(0) / 60 * (60 + random(40)) / 100 / MAX as u64).max(1);
        for i in 0..packets {
            loop {
                now = now.max(c.due);
                if wire.front().is_none_or(|w| w.0 > now) {
                    break;
                }
                let w = wire.pop_front().unwrap();
                c.feedback(w.0 - w.2.sent);
                c.arrival(w.0, w.1, w.2, w.3);
                c.receipt(w.0, w.2, false);
            }
            let p = c.send_data(now, MAX, i + 1 == packets);
            free = free.max(now) + PACKET * SECOND / link(now - start);
            let rx = (free + random(3 * MS)).next_multiple_of(3_270_000).max(read) + 4_000;
            read = rx;
            if n >= 600 {
                waited = waited.max(free - now);
            }
            wire.push_back(((rx + 3 * MS).max(wire.back().map_or(0, |w| w.0)), seq, p, rx));
            seq += 1;
        }
        if n % 60 == 59 {
            rates.push(c.link() / MBIT);
        }
    }
    (rates, waited)
}
#[test]
fn a_deck_on_wifi_uses_a_limit_above_30_mbits() {
    // In the later ones the queue was gone before a cut to too low a rate
    // expected it, and the cut was taken back though the link had slowed.
    for seed in (1..=12).chain([47, 106, 135, 154, 287, 501]) {
        let (rates, _) = limited_deck(50 * MBIT, |_| 200 * MBIT, 25 * MBIT, seed);
        assert!(rates[4] >= 45 && rates[10..].iter().all(|r| *r >= 50), "{seed}: {rates:?}");
        // One that carries less than the limit is not taken for a faster one.
        let (rates, waited) = limited_deck(50 * MBIT, |_| 35 * MBIT, 25 * MBIT, seed);
        assert!(rates[5..].iter().all(|r| *r < 45) && waited < 60 * MS, "{seed}: {rates:?}, {} ms", waited / MS);
        // One that gets slower is found, from however far above.
        for (slow, most) in [(20, 150), (8, 500)] {
            let falls = |t| if t > 10 * SECOND { slow * MBIT } else { 200 * MBIT };
            let (rates, waited) = limited_deck(50 * MBIT, falls, 25 * MBIT, seed);
            assert!(waited < most * MS, "{seed}, to {slow}: {rates:?}, {} ms", waited / MS);
        }
    }
}
/// How long pictures take from ready to all there, in us: the middle one, the
/// slowest of 20, then the mean estimate, the cuts, and the longest that
/// anything waited in the link's queue.
fn picture_times(
    mut c: Controller,
    (fps, bytes): (u64, u64),
    rtt: u64,
    mut link: impl FnMut(u64) -> u64,
    seconds: u64,
    seed: u32,
    fit: bool,
) -> [u64; 7] {
    let mut noise = seed;
    let mut random = move |n: u64| {
        noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
        u64::from(noise >> 8) % n
    };
    let start = c.round_after + SECOND;
    (c.probe_at, c.min_rtt, c.rtt) = (0, rtt, rtt);
    (c.there, c.delay) = Default::default();
    let (mut now, mut seq, mut acked) = (start, c.next_seq, c.next_seq);
    let mut wire = std::collections::VecDeque::<(u32, Stamp, u64)>::new();
    let (mut times, mut rates, mut worst, mut cuts, mut stamp, mut sent) = (vec![], vec![], 0, 0, 0, 0);
    let (mut gone, mut lost) = (std::collections::VecDeque::new(), 0);
    for n in 0..seconds * fps {
        let ready = start + n * SECOND / fps;
        // The next picture is only made when the last one has left.
        if now > ready + SECOND / fps {
            continue;
        }
        now = now.max(ready);
        let ready = now;
        // Pictures differ: half to one and a half of the mean, one in 30 is three times it.
        let size = if random(30) == 0 { bytes * 3 } else { bytes / 2 + random(bytes) };
        let size = if fit { size.min(c.budget(0) / fps) } else { size };
        // The budget is another matter: every version sends the same.
        let packets = size.div_ceil(MAX as u64).max(1);
        let (mut i, mut last) = (0, 0);
        while i < packets {
            while let Some(&(s, p, rx)) = wire.front().filter(|w| w.2 + rtt / 2 <= now) {
                wire.pop_front();
                let ack = rx + rtt / 2;
                if gone.front() == Some(&s) {
                    gone.pop_front();
                    c.receipt(ack, p, true);
                } else {
                    c.feedback(ack - p.sent);
                    c.arrival(ack, s, p, rx);
                    c.receipt(ack, p, false);
                }
                acked = s + 1;
            }
            cuts += c.cuts.drain(..).filter(|x| x.cause != "peak-aged").count() as u64;
            let ack = wire.front().map_or(NONE, |w| w.2 + rtt / 2);
            if seq - acked >= c.window() {
                now = ack;
            } else if c.due > now {
                now = c.due.min(ack);
            } else {
                // The thread wakes a little late and the send takes a while.
                now += 2_000 + random(40_000);
                i += 1;
                let p = c.send_data(now, MAX, i == packets);
                let there = link(now);
                if there == NONE {
                    gone.push_back(seq);
                    lost += 1;
                } else {
                    last = there + rtt / 2;
                }
                worst = worst.max(last.saturating_sub(now + rtt / 2));
                // The viewer stamps what it reads, several at once when busy.
                stamp = last.max(stamp + 1_000).max(now) + random(20_000);
                wire.push_back((seq, p, stamp));
                seq += 1;
            }
        }
        if n >= seconds * fps / 5 {
            sent += size;
            times.push(last - ready);
            rates.push(c.link() * 8 / 1_000_000);
        }
    }
    times.sort_unstable();
    [
        times[times.len() / 2] / 1000,
        times[times.len() * 95 / 100] / 1000,
        rates.iter().sum::<u64>() / rates.len() as u64,
        cuts,
        worst / 1000,
        sent * 8 / (seconds * 4 / 5) / 1_000_000,
        lost,
    ]
}
/// A link with a queue of 400 ms, that loses what doesn't fit, a delay that
/// wanders by up to `jitter`, and a radio that hands on every `every` ns.
fn hard(rate: impl Fn(u64) -> u64, jitter: u64, every: u64) -> impl FnMut(u64) -> u64 {
    let (mut free, mut last, mut noise) = (0u64, 0u64, 91u32);
    move |now| {
        if free > now + 400 * MS {
            return NONE;
        }
        free = free.max(now) + (PACKET * SECOND).div_ceil(rate(now));
        noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
        last = (free + 300_000 + u64::from(noise >> 8) % (jitter + 1)).next_multiple_of(every).max(last);
        last
    }
}

/// The estimate stood a little above what the radio carried. No picture grew
/// late enough to show it, and 50 to 500 ms waited in the queue for good.
#[test]
fn a_radio_a_little_slower_than_the_estimate_keeps_no_queue() {
    for rate in [18, 20, 22] {
        let mut waits: Vec<_> = (0..20)
            .map(|seed| {
                let c = Controller { cap: 50 * MBIT, ..Trains::known(48 * MBIT).c };
                let link = hard(|_| rate * MBIT, 0, 3_300_000);
                picture_times(c, (60, 60_000), 4 * MS, link, 20, 7 + seed * 331, true)[0] / 1000
            })
            .collect();
        waits.sort();
        assert!(waits[18] < 40, "{rate} Mb/s: {waits:?} ms");
    }
}

/// Somebody walks away from the access point while a film runs. Its pictures are too small
/// to leave a queue, and the next game began at the speed from before.
#[test]
fn a_film_shows_that_the_link_became_slower() {
    let rate = |link: u64, jitter: u64, every: u64, seed: u32| {
        let link = hard(move |_| link * MBIT, jitter, every);
        picture_times(Trains::known(34 * MBIT).c, (60, 16_000), 16 * MS, link, 10, seed, false)[2]
    };
    for seed in 0..10 {
        for (jitter, every) in [(5 * MS, 1), (2 * MS, MS), (0, 3_300_000)] {
            let slow = rate(20, jitter, every, 5 + seed * 77);
            assert!(slow < 27, "{slow} Mb/s on 20, {jitter} {every} {seed}");
            let fast = rate(100, jitter, every, 5 + seed * 77);
            assert!(fast >= 33, "{fast} Mb/s on 100, {jitter} {every} {seed}");
        }
    }
}

/// A packet is lost while the ones around it are this late, on a path where some
/// were 30 ms late before. `alone`: only the one before it.
fn overflowed(late: u64, alone: bool) -> bool {
    let mut c = Link::known(2_000_000, 20 * MS).c;
    let (start, first) = (c.round_after + SECOND, c.next_seq);
    for n in 0..60 {
        let sent = start + u64::from(n) * 2 * MS;
        let late = if n < 5 { 0 } else if n < 10 { 30 * MS } else if n < if alone { 49 } else { 40 } { 0 } else { late };
        if n != 50 {
            let packet = Stamp { sent, bytes: PACKET, pace: 2_000_000, ..Default::default() };
            c.arrival(sent + 20 * MS + late, first + n, packet, sent + 10 * MS + late);
        }
    }
    assert!(!c.overflowed(first + 51), "repaired");
    c.overflowed(first + 50)
}

#[test]
fn only_a_loss_among_late_packets_is_a_full_queue() {
    assert!(!overflowed(0, false));
    assert!(!overflowed(8 * MS, false));
    assert!(overflowed(28 * MS, false));
    // Single ones are that late where the time on the way varies. On a lossy
    // link without a queue that held up pictures for 87% of the time they stood.
    assert!(!overflowed(28 * MS, true));
}

/// A desktop where somebody clicks now and then: each answer was sent at 30 Mb/s for
/// minutes, on a link of a gigabit.
#[test]
fn answers_to_clicks_find_a_fast_link() {
    let after = |link: u64, gap: u64| {
        let link = link * MBIT;
        let mut c = Controller::default();
        let (mut now, mut seq, mut free) = (SECOND, 0, 0);
        for _ in 0..12 {
            let mut sent = Vec::new();
            for i in 0..40 {
                let at = now.max(c.due);
                now = at;
                let p = c.send_data(at, MAX, i == 39);
                free = free.max(at) + PACKET * SECOND / link;
                // As a radio hands them over: some at once.
                sent.push((seq, p, (free + MS / 2).next_multiple_of(MS)));
                seq += 1;
            }
            now = free + 4 * MS;
            c.feedback(2 * MS);
            for (seq, p, rx) in sent {
                c.arrival(now, seq, p, rx);
                c.receipt(now, p, false);
            }
            now += gap;
        }
        c.capacity / MBIT
    };
    assert!(after(1000, 500 * MS) > 80);
    // A slower link isn't taken for a much faster one.
    assert!(after(40, 500 * MS) < 50);
    // Pictures in motion look no further than before.
    assert!(after(1000, 10 * MS) < 40);
}
