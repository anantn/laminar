//! A game at 60 through the real sender and receiver, over a path whose delay
//! changes from packet to packet. Only the encoder and the decoder are made up.
use crate::api::{Capture, Costs, Cursor, Endpoint, Frame, MAX, Receiver, Rect, Result, Sender, Stream};
use crate::{Delivery, MS, Rx, SurfaceEncoder, Tx, VideoDecoder, VideoSettings};
use std::collections::BTreeMap;

struct Game;
impl SurfaceEncoder for Game {
    fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
        // 19 Mb/s at 26, and six steps finer are twice the size.
        let size = |qp: usize| 40_000. * 2f64.powf((26. - qp as f64) / 6.);
        let room = (s.bps / 8 / s.hz.max(1)) as f64;
        let coarsest = s.max_qp.min(51);
        let qp = (s.min_qp..coarsest).find(|&qp| size(qp) <= room).unwrap_or(coarsest);
        Ok((vec![0; size(qp) as usize], qp as u8))
    }
}
struct Eye;
impl VideoDecoder for Eye {
    fn av1(&self) -> bool {
        false
    }
    fn decode(&mut self, _: usize, _: usize, _: &[u8], _: &mut [u8]) -> bool {
        true
    }
}

/// Each packet takes `delay` and up to `jitter` more, each way, so later ones
/// pass earlier ones, and none is lost. Returns how many of every thousand
/// packets were sent again.
fn repairs(delay: u64, jitter: u64, mut seed: u64) -> u64 {
    let mut late = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        delay + seed % jitter
    };
    let (w, h) = (640, 384);
    let c = &mut Costs::default();
    let mut tx = Tx::create(&[], c).unwrap();
    tx.start_stream(w, h, true, true, true);
    tx.planar_batches(true);
    tx.surface_encoder(Box::new(Game), false);
    tx.start_capture(true);
    let mut rx = Rx::create(Stream { width: w, height: h, surface_id: 1 }, c).unwrap();
    rx.set_decoder(Box::new(Eye));
    let mut delivery = Delivery::default();
    let mut there = BTreeMap::<(u64, u64), Vec<u8>>::new();
    let mut back = there.clone();
    let mut pixels = vec![0; (w * h * 4) as usize];
    let mut view = pixels.clone();
    let mut buf = [0; MAX];
    let (mut t, mut free, mut next, mut packets) = (MS, 0, 0, 0);
    while t < 6000 * MS {
        while back.first_key_value().is_some_and(|(at, _)| at.0 <= t) {
            delivery.feedback(&mut tx, t, &back.pop_first().unwrap().1, c).unwrap();
        }
        let capture_ns = next * 1000 * MS / 60;
        if capture_ns <= t {
            next += 1;
            for (n, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *p = (n as u32).wrapping_mul(2_654_435_761).wrapping_add(next as u32 * 7919).to_le_bytes();
            }
            let info =
                Frame { width: w, height: h, stride: w as usize * 4, format: 1, colour: 1, cursor: Cursor::default(), capture_ns };
            let dirty = [Rect { x: 0, y: 0, width: w, height: h }];
            tx.frame(t, Capture { info: &info, pixels: &pixels, dirty: &dirty }, c).unwrap();
        }
        while free <= t + 12 * MS {
            let (release, n) = tx.poll_desktop(t, true, &mut buf, c).unwrap();
            if n == 0 {
                break;
            }
            // The path carries 100 Mb/s.
            free = free.max(t).max(release) + (n as u64 + 40) * 80;
            packets += 1;
            there.insert((free + late(), packets), buf[..n].to_vec());
        }
        while there.first_key_value().is_some_and(|(at, _)| at.0 <= t) {
            let ((at, _), packet) = there.pop_first().unwrap();
            rx.packet(at, &packet, 0, c).unwrap();
            rx.present(at, &mut view, w as usize * 4, c).unwrap();
        }
        loop {
            let n = rx.poll(t, &mut buf, c).unwrap();
            if n == 0 {
                break;
            }
            back.insert((t + late(), back.len() as u64 + (t << 8)), buf[..n].to_vec());
        }
        t += MS / 10;
    }
    let mut row = Vec::new();
    tx.telemetry(true, &mut row).unwrap();
    let sent_again: u64 = std::str::from_utf8(&row).unwrap().split(',').nth(6).unwrap().parse().unwrap();
    sent_again * 1000 / packets
}

#[test]
fn a_packet_that_is_only_late_is_not_sent_again() {
    let mut worst = vec![];
    for (delay, jitter) in [(8 * MS, 5 * MS), (20 * MS, 12 * MS), (40 * MS, 24 * MS)] {
        worst.push((1..=4).map(|seed| repairs(delay, jitter, seed * 7919)).max().unwrap());
    }
    eprintln!("sent again of a thousand: {worst:?}");
    assert!(worst.iter().all(|&n| n < 20), "{worst:?} of a thousand");
}

/// What a link does to packets, and what the viewer's owner allows.
#[derive(Clone, Copy)]
struct Path {
    /// One way, and up to this much more for each packet by itself.
    delay: u64,
    jitter: u64,
    /// Of a thousand packets on the way there.
    lost: u64,
    /// Bits a second that the link carries, with a queue in front of it, and from 4 s on.
    rate: (u64, u64),
    /// How long it carries the second, if not for good.
    moment: u64,
    /// How long a packet may have to wait in that queue before it's dropped.
    queue: u64,
    /// For so long after 5 s nothing gets through either way.
    outage: u64,
    /// For so long after 4 s the receiver's radio looks at another channel, for 110 of
    /// every 150 ms. What was held for it then comes at once.
    search: u64,
    cap: u32,
}

#[derive(Default)]
struct Seen {
    /// Only the corner differs in this one.
    small: bool,
    coded: Vec<u64>,
    shown: Vec<(u64, u64)>,
    now: u64,
    capture: u64,
    bytes: u64,
    seed: u64,
}
fn random(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed >> 8
}
type Shared = std::rc::Rc<std::cell::RefCell<Seen>>;
/// Pictures as large as a hardware encoder made them for this link on 23
/// December 2026, against their share of the budget: tenths of all.
struct Uneven(Shared, usize);
impl SurfaceEncoder for Uneven {
    fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
        const SHARE: [usize; 10] = [32, 55, 65, 75, 82, 90, 100, 112, 135, 170];
        let mut seen = self.0.borrow_mut();
        let share = SHARE[(random(&mut seen.seed) % 10) as usize];
        let size = (s.bps / 8 / s.hz.max(1) * share / 100 * self.1 / 100).min(s.frame_limit).max(64);
        let mut unit = vec![0; size];
        unit[size - 8..].copy_from_slice(&seen.capture.to_le_bytes());
        let now = seen.now;
        seen.coded.push(now);
        Ok((unit, s.min_qp.max(26).min(s.max_qp) as u8))
    }
}
/// A game that draws a little less often than the screen, and something small that
/// moves every time: every fifth picture has only that. NVIDIA's encoder took a fifth
/// of a share for those and gave the rest of it to the next ones.
struct Between(Shared, usize);
impl SurfaceEncoder for Between {
    fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
        let share = s.bps / 8 / s.hz.max(1);
        let small = self.0.borrow().small;
        let size = if small { share / 5 } else { share + self.1 / 4 };
        self.1 = (self.1 + share).saturating_sub(size);
        let mut seen = self.0.borrow_mut();
        let size = size * (80 + random(&mut seen.seed) as usize % 41) / 100;
        let mut unit = vec![0; size.min(s.frame_limit).max(64)];
        let end = unit.len();
        unit[end - 8..].copy_from_slice(&seen.capture.to_le_bytes());
        let now = seen.now;
        seen.coded.push(now);
        Ok((unit, s.min_qp.max(26).min(s.max_qp) as u8))
    }
}
/// Like Apple's at a limit of 20 Mb/s, of which 17.8 are for pictures: it refuses
/// three in a row, soon again at first and then every 100. While it's told more
/// than there is, only the quality step decides how large the others get, and
/// at 33 that's a little more than there is, in percent of it.
struct Picky(Shared, u64, usize);
impl SurfaceEncoder for Picky {
    fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
        self.1 += 1;
        if self.1 >= 30 && self.1 % (if self.1 < 100 { 30 } else { 100 }) < 3 {
            return Ok((Vec::new(), 0));
        }
        let qp = s.min_qp.clamp(32, 51);
        let most = 177_760. * self.2 as f32 * 2f32.powf((33. - qp as f32) / 6.);
        let mut seen = self.0.borrow_mut();
        let mut unit = vec![0; (s.bps.min(most as usize) / 8 / s.hz.max(1)).min(s.frame_limit).max(64)];
        let size = unit.len();
        unit[size - 8..].copy_from_slice(&seen.capture.to_le_bytes());
        let now = seen.now;
        seen.coded.push(now);
        Ok((unit, qp as u8))
    }
}
/// Pages of text and parts of them: their size is what's on them.
struct Pages(Shared);
impl SurfaceEncoder for Pages {
    fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
        let mut seen = self.0.borrow_mut();
        let size = (10_000 + (random(&mut seen.seed) % 70_000) as usize).min(s.frame_limit).max(64);
        let mut unit = vec![0; size];
        unit[size - 8..].copy_from_slice(&seen.capture.to_le_bytes());
        let now = seen.now;
        seen.coded.push(now);
        Ok((unit, s.min_qp.max(26).min(s.max_qp) as u8))
    }
}
struct Watch(Shared);
impl VideoDecoder for Watch {
    fn av1(&self) -> bool {
        false
    }
    fn decode(&mut self, _: usize, _: usize, unit: &[u8], _: &mut [u8]) -> bool {
        let mut seen = self.0.borrow_mut();
        let now = seen.now;
        if let Some(n) = unit.last_chunk::<8>() {
            let capture = u64::from_le_bytes(*n);
            seen.shown.push((now, now.saturating_sub(capture)));
        }
        true
    }
}

/// Ten seconds of a game at 60 on this path, the first two left out: pictures
/// coded and shown a second, the longest time without one (ms), how old they are
/// when shown (ms, half and 95 of 100), the rate estimate and the data (Mb/s).
fn game(path: Path, seed: u64) -> [f64; 7] {
    session(path, seed, 60, |seen| Box::new(Uneven(seen, 100)))
}
/// The same for a desktop that changes ten times a second.
fn desk(path: Path, seed: u64) -> [f64; 7] {
    session(path, seed, 10, |seen| Box::new(Pages(seen)))
}
fn session(path: Path, seed: u64, hz: u64, encoder: fn(Shared) -> Box<dyn SurfaceEncoder>) -> [f64; 7] {
    session_of(path, seed, hz, u64::MAX, encoder)
}
/// The same, but every `small`th picture differs only in a corner.
fn session_of(path: Path, seed: u64, hz: u64, small: u64, encoder: fn(Shared) -> Box<dyn SurfaceEncoder>) -> [f64; 7] {
    const CODING: u64 = 11 * MS;
    let mut dice = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let shared = Shared::default();
    shared.borrow_mut().seed = dice.rotate_left(17);
    let (w, h) = (640, 384);
    let c = &mut Costs::default();
    let mut tx = Tx::create(&[], c).unwrap();
    tx.start_stream(w, h, true, true, true);
    tx.planar_batches(true);
    tx.set_max_bps(path.cap);
    tx.surface_encoder(encoder(shared.clone()), false);
    tx.start_capture(true);
    let mut rx = Rx::create(Stream { width: w, height: h, surface_id: 1 }, c).unwrap();
    rx.set_decoder(Box::new(Watch(shared.clone())));
    let mut delivery = Delivery::default();
    let mut there = BTreeMap::<(u64, u64), Vec<u8>>::new();
    let mut back = there.clone();
    let mut pixels = vec![0; (w * h * 4) as usize];
    let mut view = pixels.clone();
    let mut buf = [0; MAX];
    let (mut t, mut next, mut packets, mut busy, mut coded) = (MS, 0, 0, 0, 0);
    // When the sender's own socket and the link's queue are free again.
    let (mut socket, mut link) = (0, 0);
    // When the radio is there for what arrives now, and what's held until then.
    let away = |at: u64| {
        let since = at.wrapping_sub(4000 * MS);
        if since < path.search && since % (150 * MS) < 110 * MS { at + 110 * MS - since % (150 * MS) } else { at }
    };
    let mut held = (0, 0);
    let mut estimates = vec![];
    while t < 10_000 * MS {
        shared.borrow_mut().now = t;
        while back.first_key_value().is_some_and(|(at, _)| at.0 <= t) {
            delivery.feedback(&mut tx, t, &back.pop_first().unwrap().1, c).unwrap();
        }
        let capture_ns = next * 1000 * MS / hz;
        if capture_ns <= t && t >= busy {
            // An encoder that is busy takes the latest one when it's done.
            next = t * hz / (1000 * MS) + 1;
            let corner = next % small == 0;
            let (cw, ch) = if corner { (64, 64) } else { (w, h) };
            for (n, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if n as u32 % w < cw && n as u32 / w < ch {
                    *p = (n as u32).wrapping_mul(2_654_435_761).wrapping_add(next as u32 * 7919).to_le_bytes();
                }
            }
            let info =
                Frame { width: w, height: h, stride: w as usize * 4, format: 1, colour: 1, cursor: Cursor::default(), capture_ns };
            let dirty = [Rect { x: 0, y: 0, width: cw, height: ch }];
            shared.borrow_mut().small = corner;
            shared.borrow_mut().capture = capture_ns;
            tx.frame(t, Capture { info: &info, pixels: &pixels, dirty: &dirty }, c).unwrap();
        }
        while t >= busy {
            let (release, n) = tx.poll_desktop(t, true, &mut buf, c).unwrap();
            let made = shared.borrow().coded.len();
            if made > coded {
                (coded, busy) = (made, t + CODING);
            }
            if n == 0 {
                break;
            }
            packets += 1;
            // The sender's own network card takes 1 Gb/s.
            socket = socket.max(t).max(release) + (n as u64 + 40) * 8;
            if t > 2000 * MS {
                shared.borrow_mut().bytes += n as u64 + 40;
            }
            let slow = t >= 4000 * MS && (path.moment == 0 || t < 4000 * MS + path.moment);
            let rate = if slow { path.rate.1 } else { path.rate.0 };
            let took = (n as u64 + 40) * 8 * 1000 * MS / rate;
            let out = (5000 * MS..5000 * MS + path.outage).contains(&t);
            if out || link > socket + path.queue || random(&mut dice) % 1000 < path.lost {
                continue;
            }
            link = link.max(socket) + took;
            let at = away(link);
            if at > link {
                held = if held.0 == at { (at, held.1 + 1) } else { (at, 1) };
                if held.1 > 60 {
                    continue;
                }
            }
            there.insert((at + path.delay + random(&mut dice) % path.jitter.max(1), packets), buf[..n].to_vec());
        }
        while there.first_key_value().is_some_and(|(at, _)| at.0 <= t) {
            let ((at, _), packet) = there.pop_first().unwrap();
            rx.packet(at, &packet, 0, c).unwrap();
            rx.present(at, &mut view, w as usize * 4, c).unwrap();
        }
        loop {
            let n = rx.poll(t, &mut buf, c).unwrap();
            if n == 0 {
                break;
            }
            if (5000 * MS..5000 * MS + path.outage).contains(&t) {
                continue;
            }
            let at = away(t) + path.delay + random(&mut dice) % path.jitter.max(1);
            back.insert((at, back.len() as u64 + (t << 8)), buf[..n].to_vec());
        }
        if t > 2000 * MS {
            estimates.push(tx.picture().estimate_bps);
        }
        t += MS / 10;
    }
    let seen = shared.borrow();
    let after = |v: &Vec<u64>| v.iter().filter(|&&at| at > 2000 * MS).count() as f64 / 8.;
    let shown: Vec<_> = seen.shown.iter().filter(|s| s.0 > 2000 * MS).collect();
    let mut old: Vec<_> = shown.iter().map(|s| s.1).collect();
    old.sort_unstable();
    let at = |share: usize| old.get(old.len() * share / 100).map_or(f64::NAN, |&ns| ns as f64 / 1e6);
    let gap = shown.windows(2).map(|s| s[1].0 - s[0].0).max().unwrap_or(0) as f64 / 1e6;
    estimates.sort_unstable();
    [
        after(&seen.coded),
        shown.len() as f64 / 8.,
        gap,
        at(50),
        at(95),
        estimates[estimates.len() / 2] as f64 / 1e6,
        seen.bytes as f64 * 8. / 8. / 1e6,
    ]
}

const MBIT: u64 = 1_000_000;
const FREE: (u64, u64) = (1000 * MBIT, 1000 * MBIT);
/// The medians of several runs.
fn games(path: Path, seeds: u64) -> [f64; 7] {
    middle((1..=seeds).map(|seed| game(path, seed)).collect())
}
fn middle(runs: Vec<[f64; 7]>) -> [f64; 7] {
    std::array::from_fn(|n| {
        let mut v: Vec<_> = runs.iter().map(|r| r[n]).collect();
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    })
}

/// A radio that is gone for a moment. The host looked for it only every 200 ms, so
/// 100 ms without it stopped the pictures for 224, and 200 ms for 425.
#[test]
fn a_link_that_was_gone_is_found_soon() {
    for outage in [100, 200, 300] {
        let path = Path { delay: 3 * MS, jitter: 5 * MS, lost: 0, rate: FREE, queue: 200 * MS, outage: outage * MS, cap: 25_000_000, moment: 0, search: 0 };
        let [_, _, gap, ..] = games(path, 9);
        eprintln!("{outage} ms without the link, {gap} ms without a picture");
        assert!(gap < outage as f64 + 75., "{outage} ms without the link, {gap} ms without a picture");
    }
    // On a far link it was looked for once in two round trips: 450 ms without a picture.
    let path = Path { delay: 40 * MS, jitter: 5 * MS, lost: 10, rate: FREE, queue: 200 * MS, outage: 200 * MS, cap: 25_000_000, moment: 0, search: 0 };
    let [_, _, gap, ..] = games(path, 15);
    eprintln!("far: {gap} ms without a picture");
    assert!(gap < 390., "far: {gap} ms without a picture");
}

/// A link falls to a fraction and its short queue drops nearly everything. The
/// estimate stayed where it was, and the same packets were sent over and over. Then
/// the lost ones, once found, held up everything new: 1.2 s without a picture.
#[test]
fn a_link_that_falls_far_is_followed() {
    for (rate, most, oldest) in [(500_000, 450., 200.), (2 * MBIT, 400., 100.)] {
        let path = Path { delay: 10 * MS, jitter: 0, lost: 0, rate: (30 * MBIT, rate), queue: 60 * MS, outage: 0, cap: 0, moment: 0, search: 0 };
        let [_, _, gap, _, slow, ..] = games(path, 15);
        eprintln!("at {rate}: {gap} ms without a picture, the slowest take {slow} ms");
        assert!(gap < most && slow < oldest, "at {rate}: {gap} ms without a picture, the slowest take {slow} ms");
    }
}

/// Wi-Fi that is slow for half a second and then as fast as before. The speed was
/// down to what got through at the end, and at that the lost packets went out again
/// one by one: up to 1 s more without a picture.
#[test]
fn repairs_show_that_the_link_is_fast_again() {
    for (rate, moment) in [(MBIT / 2, 400), (MBIT, 500), (MBIT, 900), (2 * MBIT, 500)] {
        let path =
            Path { delay: 2 * MS, jitter: 3 * MS, lost: 0, rate: (200 * MBIT, rate), queue: 300 * MS, outage: 0, cap: 20_000_000, moment: moment * MS, search: 0 };
        let gaps: Vec<_> = (1..=15).map(|seed| game(path, seed)[2] as u64).collect();
        eprintln!("{moment} ms at {rate}: {gaps:?}");
        assert!(gaps.iter().all(|&gap| gap < moment + 450), "{moment} ms at {rate}: {gaps:?}");
    }
}

#[test]
fn a_lost_packet_does_not_stop_the_pictures() {
    // 44 while the sender waited for every repair, 50 with more jitter while one
    // late packet before a gap counted as a full queue.
    for (jitter, least) in [(5 * MS, 49.), (15 * MS, 54.)] {
        let path = Path { delay: 40 * MS - jitter / 2, jitter, lost: 30, rate: FREE, queue: 200 * MS, outage: 0, cap: 25_000_000, moment: 0, search: 0 };
        let [_, shown, _, _, slow, ..] = games(path, 15);
        eprintln!("{shown} pictures a second, the slowest take {slow} ms");
        assert!(shown > least && slow < 290., "{shown} pictures a second, the slowest take {slow} ms");
    }
}

/// A test of 9 Mb/s ran when something else showed 9. It went on for good, and
/// no faster one could begin: 10 of 40 runs stayed there.
#[test]
fn a_test_of_a_speed_known_by_now_ends() {
    let path = Path { delay: 20 * MS, jitter: 5 * MS, lost: 0, rate: (100 * MBIT, 100 * MBIT), queue: 100 * MS, outage: 0, cap: 0, moment: 0, search: 0 };
    for seed in 1..=12 {
        let [_, shown, .., estimate, _] = session(path, seed, 60, |seen| Box::new(Pages(seen)));
        assert!(estimate > 30., "{seed}: {estimate} Mb/s, {shown} pictures a second");
    }
}

/// Where packets overtake each other a short test of a faster pace has no
/// result, and the estimate stayed where the first guess was.
#[test]
fn a_link_that_mixes_packets_up_is_measured() {
    let far = Path { delay: 40 * MS, jitter: 5 * MS, lost: 30, rate: FREE, queue: 200 * MS, outage: 0, cap: 25_000_000, moment: 0, search: 0 };
    let [_, _, _, _, _, estimate, _] = games(far, 15);
    eprintln!("3% lost, no limit: {estimate} Mb/s");
    assert!(estimate > 28., "{estimate} Mb/s");
    // Eight packets of such a link show up to twice its rate now and then.
    let slow = Path { lost: 0, rate: (15 * MBIT, 15 * MBIT), queue: 30 * MS, ..far };
    let [_, shown, _, half, _, estimate, _] = games(slow, 15);
    eprintln!("15 Mb/s: {estimate} Mb/s, {shown} pictures a second, {half} ms old");
    assert!(estimate < 22. && shown > 50. && half < 100., "{estimate} Mb/s, {shown} pictures a second, {half} ms");
    // Packets that came after the next picture's first ones made each picture
    // look as if it arrived faster than it was sent: 38 Mb/s here.
    let mixed = Path { delay: 8 * MS, jitter: 12 * MS, rate: (20 * MBIT, 20 * MBIT), queue: 50 * MS, cap: 0, ..slow };
    let [_, shown, gap, _, _, estimate, _] = games(mixed, 15);
    eprintln!("20 Mb/s, 12 ms of jitter: {estimate} Mb/s, {shown} pictures a second, {gap} ms without one");
    assert!(estimate < 25. && shown > 58. && gap < 80., "{estimate} Mb/s, {shown} pictures a second, {gap} ms");
}

/// One run in ten started at 33 Mb/s here and stayed there, so every new page
/// and game came up to 0.3 s late.
#[test]
fn a_start_on_a_link_that_mixes_packets_up_is_not_too_fast() {
    let path = Path { delay: 8 * MS, jitter: 10 * MS, lost: 0, rate: (20 * MBIT, 20 * MBIT), queue: 50 * MS, outage: 0, cap: 0, moment: 0, search: 0 };
    let mut estimates: Vec<_> = (1..=40).map(|seed| desk(path, seed)[5]).collect();
    estimates.sort_by(f64::total_cmp);
    eprintln!("half {} Mb/s, nine of ten {} Mb/s", estimates[20], estimates[35]);
    assert!(estimates[35] < 26., "{estimates:?}");
    // 16 Mb/s, and the slowest pictures took 169 ms.
    let path = Path { jitter: 5 * MS, rate: (10 * MBIT, 10 * MBIT), ..path };
    let [_, shown, _, _, slow, estimate, _] = games(path, 20);
    eprintln!("10 Mb/s: {estimate} Mb/s, {shown} pictures a second, the slowest {slow} ms");
    assert!(estimate < 14. && shown > 58. && slow < 100., "{estimate} Mb/s, {shown} pictures a second, the slowest {slow} ms");
}

/// Odyssey at a limit of 44 Mb/s, here 20: the encoder made 3 to 10% more than it was told,
/// for many seconds. That used up the lead over the limit, and then each picture
/// waited behind the last.
#[test]
fn an_encoder_that_makes_a_little_more_keeps_the_lead() {
    let path = Path { delay: MS, jitter: 0, lost: 0, rate: FREE, queue: 200 * MS, outage: 0, cap: 20_000_000, moment: 0, search: 0 };
    let encoders: [(u64, fn(Shared) -> Box<dyn SurfaceEncoder>); 3] = [
        (100, |seen| Box::new(Uneven(seen, 100))),
        (110, |seen| Box::new(Uneven(seen, 110))),
        (120, |seen| Box::new(Uneven(seen, 120))),
    ];
    for (more, encoder) in encoders {
        let [_, shown, _, half, slow, _, data] = middle((1..=15).map(|seed| session(path, seed, 60, encoder)).collect());
        eprintln!("{more}%: {shown} pictures a second, {half} ms old, the slowest {slow} ms, {data} Mb/s");
        // At 120% it was 54 pictures a second, 31 and 51 ms.
        assert!(shown > 59. && slow < 20. && data > 16., "{more}%: {shown} pictures a second, the slowest {slow} ms, {data} Mb/s");
    }
}

/// Skyrim at 44 Mb/s, here 20, with a time in a corner that changed at every refresh: the
/// game's pictures shared the whole rate, and those with only the time came on top.
/// The lead was used up for 45 s, and pictures waited 20 to 30 ms.
#[test]
fn something_small_between_a_games_pictures_keeps_the_lead() {
    let path = Path { delay: MS, jitter: 0, lost: 0, rate: FREE, queue: 200 * MS, outage: 0, cap: 20_000_000, moment: 0, search: 0 };
    for small in [3, 5, 10] {
        let runs = (1..=15).map(|seed| session_of(path, seed, 60, small, |seen| Box::new(Between(seen, 0)))).collect();
        let [_, shown, _, half, slow, _, data] = middle(runs);
        eprintln!("every {small}th: {shown} pictures a second, {half} ms old, the slowest {slow} ms, {data} Mb/s");
        assert!(shown > 58. && slow < 20. && data > 15., "every {small}th: {shown} pictures a second, the slowest {slow} ms, {data} Mb/s");
    }
}

/// A test pattern at 1440p120 and a limit of 50 Mb/s, here 20: Apple's encoder
/// refused some pictures and was told more for it. Meanwhile the lead stayed
/// used up, and each picture waited behind the last, for a second and longer.
#[test]
fn an_encoder_that_refused_pictures_wins_the_lead_back() {
    let path = Path { delay: MS, jitter: 0, lost: 0, rate: FREE, queue: 200 * MS, outage: 0, cap: 20_000_000, moment: 0, search: 0 };
    let encoders: [(u64, fn(Shared) -> Box<dyn SurfaceEncoder>); 3] = [
        (100, |seen| Box::new(Picky(seen, 0, 100))),
        (104, |seen| Box::new(Picky(seen, 0, 104))),
        (108, |seen| Box::new(Picky(seen, 0, 108))),
    ];
    for (more, encoder) in encoders {
        let [_, shown, _, half, slow, _, data] = middle((1..=15).map(|seed| session(path, seed, 60, encoder)).collect());
        eprintln!("{more}%: {shown} pictures a second, {half} ms old, the slowest {slow} ms, {data} Mb/s");
        // 13 ms without any wait. It was 44 with 104%, and 46 with 108%.
        assert!(shown > 58. && slow < 16. && data > 15., "{more}%: {shown} pictures a second, the slowest {slow} ms, {data} Mb/s");
    }
}

/// Desktop work sends little to measure with. A more careful test took up to
/// 10 s here, and pages of text were less sharp until then.
#[test]
fn a_fast_link_that_mixes_packets_up_is_found_by_a_few_pages() {
    for jitter in [MS, 5 * MS, 10 * MS] {
        let path =
            Path { delay: 8 * MS, jitter, lost: 0, rate: (200 * MBIT, 200 * MBIT), queue: 50 * MS, outage: 0, cap: 50_000_000, moment: 0, search: 0 };
        let estimate = middle((1..=11).map(|seed| desk(path, seed)).collect())[5];
        eprintln!("{} ms: {estimate} Mb/s", jitter / MS);
        // With 10 ms it was 42.
        assert!(estimate > 50., "{} ms: {estimate} Mb/s", jitter / MS);
    }
}

#[test]
#[ignore = "a table to compare versions with"]
fn a_table_of_links_that_lose_packets() {
    let seeds = std::env::var("SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(10);
    let base = Path { delay: 40 * MS, jitter: 5 * MS, lost: 30, rate: FREE, queue: 200 * MS, outage: 0, cap: 25_000_000, moment: 0, search: 0 };
    println!("{:34} coded shown   gap   half    95   estimate  data", "");
    for (name, path) in [
        ("3% lost, 80 ms, jitter 5", base),
        ("3% lost, 80 ms, jitter 15", Path { delay: 33 * MS, jitter: 15 * MS, ..base }),
        ("3% lost, 80 ms, jitter 25", Path { delay: 28 * MS, jitter: 25 * MS, ..base }),
        ("3% lost, 80 ms, in order", Path { jitter: 0, ..base }),
        ("1% lost, 80 ms, jitter 5", Path { lost: 10, ..base }),
        ("3% lost, 80 ms, no limit", Path { cap: 0, ..base }),
        ("3% lost, 80 ms, link of 30", Path { rate: (30 * MBIT, 30 * MBIT), ..base }),
        ("3% lost, 20 ms, jitter 5", Path { delay: 10 * MS, ..base }),
        ("clean, 80 ms, jitter 5", Path { lost: 0, ..base }),
        ("clean, 80 ms, in order", Path { lost: 0, jitter: 0, ..base }),
        ("clean, 4 ms", Path { delay: 2 * MS, jitter: MS / 2, lost: 0, ..base }),
        ("falling 20 to 4, 20 ms", Path { delay: 10 * MS, jitter: MS, lost: 0, rate: (20 * MBIT, 4 * MBIT), ..base }),
        ("falling 20 to 4, 20 ms, 3% lost", Path { delay: 10 * MS, jitter: MS, rate: (20 * MBIT, 4 * MBIT), ..base }),
        ("falling 20 to 4, queue of 30 ms", Path { delay: 10 * MS, jitter: MS, lost: 0, rate: (20 * MBIT, 4 * MBIT), queue: 30 * MS, ..base }),
        ("15, 80 ms, queue of 30 ms", Path { lost: 0, rate: (15 * MBIT, 15 * MBIT), queue: 30 * MS, ..base }),
        ("15, 80 ms, queue of 10 ms", Path { lost: 0, rate: (15 * MBIT, 15 * MBIT), queue: 10 * MS, ..base }),
        ("4, 80 ms, queue of 30 ms", Path { lost: 0, rate: (4 * MBIT, 4 * MBIT), queue: 30 * MS, ..base }),
        ("4, 80 ms, 3% lost", Path { rate: (4 * MBIT, 4 * MBIT), ..base }),
        ("2, 80 ms, 3% lost", Path { rate: (2 * MBIT, 2 * MBIT), ..base }),
        ("3% lost, 80 ms, 300 ms of nothing", Path { outage: 300 * MS, ..base }),
        ("3%, link of 15, 300 ms of nothing", Path { outage: 300 * MS, rate: (15 * MBIT, 15 * MBIT), ..base }),
        ("10% lost, 80 ms", Path { lost: 100, ..base }),
        ("link of 15, 20 ms", Path { delay: 10 * MS, jitter: MS, lost: 0, rate: (15 * MBIT, 15 * MBIT), ..base }),
    ] {
        let [coded, shown, gap, half, most, estimate, data] = games(path, seeds);
        println!("{name:34} {coded:5.1} {shown:5.1} {gap:5.0} {half:6.1} {most:5.0} {estimate:10.1} {data:5.1}");
    }
}

/// The screen is quiet but for a small thing that moves all the time, after a
/// second in which all of it moved. How long until the rest is exact (ms).
fn rests(cap: u32) -> u64 {
    struct Fine;
    impl SurfaceEncoder for Fine {
        fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
            // What a moving page takes of its limit, and next to nothing at rest.
            Ok((vec![7; (s.bps / 8 / s.hz.max(1) / 2).min(s.frame_limit).clamp(64, 20_000)], s.min_qp.max(20).min(s.max_qp) as u8))
        }
    }
    const STOP: u64 = 1500 * MS;
    let (w, h) = (1920u32, 1088u32);
    let c = &mut Costs::default();
    let mut tx = Tx::create(&[], c).unwrap();
    tx.start_stream(w, h, true, true, true);
    tx.planar_batches(true);
    tx.set_max_bps(cap);
    tx.surface_encoder(Box::new(Fine), false);
    tx.start_capture(true);
    let mut rx = Rx::create(Stream { width: w, height: h, surface_id: 1 }, c).unwrap();
    rx.set_decoder(Box::new(Watch(Shared::default())));
    let mut delivery = Delivery::default();
    let mut there = std::collections::VecDeque::new();
    let mut back = std::collections::VecDeque::new();
    // Lines of something like small text on white.
    let page = |row: usize, x: usize| {
        let ink = row % 20 < 12 && ((x / 2 * 7919 + row / 20 * 104_729) ^ (row / 2 * 31)) % 5 == 0;
        if ink { [40, 40, 40, 255] } else { [255; 4] }
    };
    let mut pixels = vec![255; (w * h * 4) as usize];
    let mut view = pixels.clone();
    let mut buf = [0; MAX];
    let (mut t, mut next, mut link) = (MS, 0, 0);
    while t < STOP + 5000 * MS {
        while back.front().is_some_and(|(at, _)| *at <= t) {
            let (_, packet): (u64, Vec<u8>) = back.pop_front().unwrap();
            delivery.feedback(&mut tx, t, &packet, c).unwrap();
        }
        let capture_ns = next * 1000 * MS / 60;
        if capture_ns <= t {
            next += 1;
            let moves = t < STOP;
            if moves {
                for (n, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    *p = page(n / w as usize + next as usize * 13, n % w as usize);
                }
            }
            for y in 0..60 {
                pixels[y * w as usize * 4..][..60 * 4].fill((next * 3) as u8);
            }
            let info =
                Frame { width: w, height: h, stride: w as usize * 4, format: 1, colour: 1, cursor: Cursor::default(), capture_ns };
            let dirty = [if moves { Rect { x: 0, y: 0, width: w, height: h } } else { Rect { x: 0, y: 0, width: 64, height: 64 } }];
            tx.frame(t, Capture { info: &info, pixels: &pixels, dirty: &dirty }, c).unwrap();
        }
        loop {
            let (_, n) = tx.poll_desktop(t, true, &mut buf, c).unwrap();
            if n == 0 {
                break;
            }
            link = link.max(t) + (n as u64 + 40) * 8 * 1000 / 300;
            there.push_back((link + MS, buf[..n].to_vec()));
        }
        while there.front().is_some_and(|(at, _)| *at <= t) {
            let (at, packet) = there.pop_front().unwrap();
            rx.packet(at, &packet, 0, c).unwrap();
            rx.present(at, &mut view, w as usize * 4, c).unwrap();
        }
        loop {
            let n = rx.poll(t, &mut buf, c).unwrap();
            if n == 0 {
                break;
            }
            back.push_back((t + MS, buf[..n].to_vec()));
        }
        if t > STOP + 17 * MS && t % (5 * MS) == 0 {
            let row = w as usize * 4;
            let same = |y: usize| {
                let from = y * row + if y < 64 { 256 } else { 0 };
                view[from..(y + 1) * row] == pixels[from..(y + 1) * row]
            };
            if (0..h as usize).all(same) {
                return (t - STOP) / MS;
            }
        }
        t += MS / 10;
    }
    u64::MAX
}

#[test]
fn a_page_at_rest_is_exact_soon_under_a_limit() {
    // At 10 Mb/s it never was: a small part of each picture's share paid for it.
    let took = [0, 20, 10].map(|mbps| rests(mbps * 1_000_000));
    assert!(took[0] < 100 && took[1] < 800 && took[2] < 2000, "{took:?} ms");
}

/// A Steam Deck's radio left for 110 of every 150 ms, for 3.4 s. The first loss took the
/// estimate from 131 to 2.5 Mb/s, and each test of a faster pace met the next pause.
#[test]
fn a_radio_that_leaves_again_and_again_keeps_its_speed() {
    let path = Path {
        delay: 10 * MS,
        jitter: 2 * MS,
        lost: 0,
        rate: (150 * MBIT, 150 * MBIT),
        queue: 300 * MS,
        outage: 0,
        cap: 50_000_000,
        moment: 0,
        search: 3400 * MS,
    };
    let half: Vec<_> = (1..=24).map(|seed| session(path, seed, 60, |seen| Box::new(Pages(seen)))[5] as u64).collect();
    eprintln!("away again and again: {half:?} Mb/s");
    assert!(half.iter().all(|&rate| rate >= 25), "{half:?} Mb/s");
}

/// A click draws a large flat shape, 200 times, one third of a second apart, 10 ms of round
/// trip away, on a link that loses `lost` of a thousand packets. How long until the viewer
/// shows it exactly (ms, sorted).
fn shapes(lost: u64) -> Vec<f64> {
    let (w, h) = (1920u32, 1088u32);
    let c = &mut Costs::default();
    let mut tx = Tx::create(&[], c).unwrap();
    tx.start_stream(w, h, true, true, true);
    tx.planar_batches(true);
    tx.surface_encoder(Box::new(Game), false);
    tx.start_capture(true);
    let mut rx = Rx::create(Stream { width: w, height: h, surface_id: 1 }, c).unwrap();
    rx.set_decoder(Box::new(Watch(Shared::default())));
    let mut delivery = Delivery::default();
    let mut there = std::collections::VecDeque::new();
    let mut back = std::collections::VecDeque::new();
    let row = w as usize * 4;
    let mut pixels = vec![255; row * h as usize];
    let mut view = vec![0; pixels.len()];
    let mut buf = [0; MAX];
    let (mut seed, mut waits) = (9, vec![]);
    let (mut t, mut next, mut link, mut drawn) = (MS, 0, 0, None);
    while waits.len() < 200 {
        while back.front().is_some_and(|(at, _)| *at <= t) {
            let (_, packet): (u64, Vec<u8>) = back.pop_front().unwrap();
            delivery.feedback(&mut tx, t, &packet, c).unwrap();
        }
        if t >= next * 333 * MS && drawn.is_none() {
            next = t / (333 * MS) + 1;
            for y in 340..690 {
                pixels[y * row + 660 * 4..][..600 * 4].fill(60 + (next % 5 * 30) as u8);
            }
            let info = Frame { width: w, height: h, stride: row, format: 1, colour: 1, cursor: Cursor::default(), capture_ns: t };
            let dirty = [if next == 1 { Rect { x: 0, y: 0, width: w, height: h } } else { Rect { x: 640, y: 320, width: 640, height: 384 } }];
            tx.frame(t, Capture { info: &info, pixels: &pixels, dirty: &dirty }, c).unwrap();
            drawn = Some(t);
        }
        loop {
            let (_, n) = tx.poll_desktop(t, true, &mut buf, c).unwrap();
            if n == 0 {
                break;
            }
            link = link.max(t) + (n as u64 + 40) * 8 * 1000 / 300;
            if random(&mut seed) % 1000 >= lost {
                there.push_back((link + 5 * MS, buf[..n].to_vec()));
            }
        }
        while there.front().is_some_and(|(at, _)| *at <= t) {
            let (at, packet) = there.pop_front().unwrap();
            rx.packet(at, &packet, 0, c).unwrap();
            rx.present(at, &mut view, row, c).unwrap();
            if let Some(at) = drawn
                && (340..690).step_by(50).all(|y| view[y * row..][..row] == pixels[y * row..][..row])
                && view == pixels
            {
                if next > 6 {
                    waits.push((t - at) as f64 / 1e6);
                }
                drawn = None;
            }
        }
        loop {
            let n = rx.poll(t, &mut buf, c).unwrap();
            if n == 0 {
                break;
            }
            if random(&mut seed) % 1000 >= lost {
                back.push_back((t + 5 * MS, buf[..n].to_vec()));
            }
        }
        t += MS / 10;
    }
    waits.sort_by(f64::total_cmp);
    waits
}

#[test]
fn a_flat_shape_comes_soon_though_packets_get_lost() {
    // Nothing follows it that would show the loss, so without protection of its end
    // the slowest waited for a timeout.
    for lost in [0, 10, 20] {
        let v = shapes(lost);
        println!("{lost} of 1000 lost: half {:.1}, 95% {:.1}, 99% {:.1}, all {:.1} ms", v[100], v[190], v[198], v[199]);
        assert!(v[100] < 7., "{}", v[100]);
        assert!(v[190] < 25. && v[199] < 60., "{} {}", v[190], v[199]);
    }
}
