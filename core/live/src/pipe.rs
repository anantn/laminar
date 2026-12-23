//! A stream of messages beside the session that only uses what the picture,
//! sound and keys leave free, for files. It has packets and repeats of its
//! own: sharing the control channel's makes control wait for the file's, up
//! to seconds on a lossy link, or the file crawl.
//!
//! The link's queue tells how much may be on its way: once packets take longer
//! than they do on an empty link, something waits, and this makes room long
//! before the picture's own rate control would (LEDBAT, RFC 6817, with a
//! smaller target). What gets lost says little on a radio link, unless it is
//! a lot.
use anyhow::{Context, Result, ensure};
use laminar_laminar::api::Stats;
use std::collections::{BTreeMap, VecDeque};

/// number u32, when it was sent (µs) u32, bytes of the stream.
pub const DATA: &[u8] = b"LMF1";
/// The first number missing u32, the least delay lately (µs, between two
/// clocks) u32, then a bit for each number after the first missing one.
pub const SEEN: &[u8] = b"LMF2";

const MS: u64 = 1_000_000;
/// The stream's bytes in one packet.
const PIECE: usize = 1100;
/// Packets on their way, or waiting for one before them.
const MOST: u32 = 1024;
/// The longest message, so that a broken peer can't fill the memory.
const LONGEST: usize = 256 << 10;
const BURST: f64 = 3. * PIECE as f64;
/// The window never gets smaller: at nothing no packet would go, so no answer
/// come that could widen it again. Searches that fail would halve it to that.
const LEAST: f64 = PIECE as f64 / 4.;
/// A file may owe this much of the person's limit, half of what a picture may.
const OWING: u64 = 1000 * MS / 60;
/// The delay this may add to the link.
const TARGET: u64 = 4 * MS;
/// On a long way, this share of its round trip.
const SHARE: u64 = 16;
/// Bytes in a millisecond, 200 Mb/s: the session's thread does this work too.
const RATE: f64 = 25_000.;
/// The most of that saved up, so that one step stays short.
const STEP: f64 = 24. * 1024.;
/// What every packet has around it: IP, UDP, SRTP, and a number and time here.
const HEAD: f64 = 80.;
/// After a key or click, this long, a file takes only this part of its share
/// and may add only this part of TARGET: the next key finds about a packet
/// before it, and the file goes on.
const TYPING: u64 = 400 * MS;
const HUSHED: f64 = 1. / 2.;
/// While a picture moves, on any link: more than this, and pictures on a link
/// of 100 Mb/s come 24 ms later instead of 12.
const MOVING: f64 = 1. / 3.;
/// A picture without a new packet for this long is sharp and still. The engine
/// sharpens in steps with pauses between, and typing or a film pauses for less,
/// so a shorter wait would hand the link over in the middle. A game never
/// pauses: beside one on a slow link, a file stays at BESIDE for good, and the
/// viewer says why it is slow.
const STILL: u64 = 500 * MS;
/// Until then a file takes only this part of a slow link: the picture's own
/// rate control would give way to it, and the picture get worse.
const BESIDE: f64 = 1. / 32.;
/// A link where the file alone gets this without a queue isn't slow. Bytes in a
/// millisecond, 15 Mb/s.
const WIDE: f64 = 1_875.;
/// A file held back beside a picture looks again after this long, as noise can
/// make a fast link look slow, then ever less often.
const AGAIN: u64 = 1000 * MS;
/// An empty link's delay is the least of this long, up to twice.
const EMPTY: u64 = 30_000 * MS;
/// More lost than this isn't the radio.
const LOSSY: f64 = 0.1;
/// An answer waits for so many packets, but not longer than ANSWER. Beside a
/// picture that goes the same way as the answers they are fewer: on a slow
/// link those for a fast copy took its room.
const TOGETHER: [u32; 2] = [2, 4];
const ANSWER: u64 = 5 * MS;

struct Flight {
    number: u32,
    data: Vec<u8>,
    at: u64,
    /// Counts every packet, repeats too, so one sent later that arrived
    /// tells that this one is lost.
    order: u64,
    /// Went again, so an answer doesn't say to which.
    again: bool,
    arrived: bool,
    lost: bool,
}
pub struct Pipe {
    // Sending.
    flight: VecDeque<Flight>,
    next: u32,
    order: u64,
    /// The last sent of those that arrived, and when it was sent.
    newest: (u64, u64),
    waiting: VecDeque<u8>,
    /// Bytes of all messages so far, and how many of them the other side has.
    pub put: u64,
    pub there: u64,
    under_way: usize,
    /// A round trip, a guess until one is `known`.
    trip: u64,
    known: bool,
    timeouts: u32,
    heard: u64,
    // How much.
    window: f64,
    /// Doubling, until the first sign of a queue.
    searching: bool,
    recent: VecDeque<i64>,
    /// The least delay of this span and the one before, and when it began.
    empty: [i64; 2],
    since: u64,
    cut: u64,
    burst: u64,
    credit: f64,
    paid: u64,
    typing: u64,
    /// The picture is on its way until then, and what a file may take beside
    /// it, in bytes a millisecond.
    shown: u64,
    beside: f64,
    /// Bytes of the picture so far, and of all the picture's sender sent.
    pictured: (u64, u64),
    /// The person's limit for everything, bytes in a millisecond, or 0, and
    /// what of it nobody has used.
    limit: f64,
    spare: f64,
    behind: bool,
    /// The last time this could take what it wanted, it didn't get much.
    narrow: bool,
    /// How long to believe that.
    again: u64,
    counted: (u32, u32),
    // Receiving.
    first: u32,
    early: BTreeMap<u32, Vec<u8>>,
    stream: Vec<u8>,
    least: Option<i32>,
    owed: Option<(u64, u32)>,
}
impl Default for Pipe {
    fn default() -> Self {
        Self {
            flight: VecDeque::new(),
            next: 0,
            order: 0,
            newest: (0, 0),
            waiting: VecDeque::new(),
            put: 0,
            there: 0,
            under_way: 0,
            trip: 100 * MS,
            known: false,
            timeouts: 0,
            heard: 0,
            window: 2. * BURST,
            searching: true,
            recent: VecDeque::new(),
            empty: [i64::MAX; 2],
            since: 0,
            cut: 0,
            burst: 0,
            credit: 0.,
            paid: 0,
            typing: 0,
            shown: 0,
            beside: 0.,
            pictured: (0, 0),
            limit: 0.,
            spare: 0.,
            behind: false,
            narrow: false,
            again: AGAIN,
            counted: (0, 0),
            first: 0,
            early: BTreeMap::new(),
            stream: vec![],
            least: None,
            owed: None,
        }
    }
}
impl Pipe {
    /// Another way to the other side: nothing learned about the last one holds.
    pub fn moved(&mut self) {
        (self.window, self.searching, self.trip, self.known) = (2. * BURST, true, 100 * MS, false);
        (self.timeouts, self.narrow) = (0, false);
        self.lose_all();
        (self.empty, self.counted, self.least) = ([i64::MAX; 2], (0, 0), None);
        self.recent.clear();
    }
    /// A key or click went by.
    pub fn typed(&mut self, now: u64) {
        self.typing = now + TYPING;
    }
    /// The person's limit in bits a second, or 0. It holds for the picture and
    /// a file together, but a file always gets its part beside the picture.
    pub fn limit(&mut self, bps: u32) {
        self.limit = f64::from(bps) / 8000.;
    }
    /// The picture's sender sent a packet, on a link that takes this many bits
    /// a second, as far as its own rate control knows. On a still screen it
    /// goes on with checks and tests of the link, which `sent` tells apart.
    pub fn picture(&mut self, now: u64, sent: &Stats, bps: u64) {
        let new = (sent.video + sent.tiles + sent.refine + sent.retransmit, sent.payload() as u64);
        let old = std::mem::replace(&mut self.pictured, new);
        self.spare -= new.1.saturating_sub(old.1) as f64 + HEAD;
        if new.0 != old.0 {
            self.shown = now + STILL;
            let link = bps as f64 / 8000.;
            let link = if self.limit > 0. { link.min(self.limit) } else { link };
            self.beside = (link * BESIDE).max(PIECE as f64 / 100.);
        }
    }
    /// Whether it has to be asked again within a few milliseconds.
    pub fn busy(&self) -> bool {
        self.owed.is_some() || !self.flight.is_empty() || !self.waiting.is_empty()
    }
    /// How long until all that was sent is paid for at the limit. The picture's
    /// sender counts sound and control messages too, and a picture waits once
    /// that is two pictures long. Before that a file takes only its part.
    pub fn behind(&mut self, ahead: u64) {
        self.behind = ahead > OWING;
    }
    /// The next packet to send now, if one may go. `more` gives the next
    /// message, and is only asked when there is room for it.
    pub fn send(
        &mut self,
        now: u64,
        mut more: impl FnMut() -> Result<Option<Vec<u8>>>,
    ) -> Result<Option<Vec<u8>>> {
        if let Some((since, n)) = self.owed
            && (n >= TOGETHER[usize::from(now < self.shown)] || now >= since + ANSWER)
        {
            self.owed = None;
            let answer = self.answer();
            self.spare -= answer.len() as f64 + HEAD;
            return Ok(Some(answer));
        }
        self.time_out(now);
        if !self.may(now) {
            return Ok(None);
        }
        let i = match self.flight.iter().position(|f| f.lost) {
            Some(i) => {
                self.flight[i].again = true;
                i
            }
            None => {
                while self.waiting.len() < PIECE
                    && let Some(m) = more()?
                {
                    ensure!(m.len() <= LONGEST, "message too long");
                    self.waiting.extend((m.len() as u32).to_le_bytes());
                    self.put += 4 + m.len() as u64;
                    self.waiting.extend(m);
                }
                if self.waiting.is_empty() || self.flight.len() >= MOST as usize {
                    return Ok(None);
                }
                let n = self.waiting.len().min(PIECE);
                let data = self.waiting.drain(..n).collect();
                let (number, at, order) = (self.next, now, 0);
                let [again, arrived, lost] = [false; 3];
                self.flight.push_back(Flight { number, data, at, order, again, arrived, lost });
                self.next = self.next.wrapping_add(1);
                self.flight.len() - 1
            }
        };
        self.order += 1;
        let f = &mut self.flight[i];
        (f.at, f.order, f.lost) = (now, self.order, false);
        self.under_way += f.data.len();
        self.credit -= f.data.len() as f64;
        self.spare -= f.data.len() as f64 + HEAD;
        self.burst = now;
        self.counted.0 += 1;
        let mut packet = DATA.to_vec();
        packet.extend(f.number.to_le_bytes());
        packet.extend(((now / 1000) as u32).to_le_bytes());
        packet.extend(&f.data);
        Ok(Some(packet))
    }
    fn may(&mut self, now: u64) -> bool {
        // Spread out: one window in a round trip, at most RATE. Nothing is saved
        // up, but an encode can keep the session's thread for a few milliseconds.
        let window = self.window * self.part(now);
        let mut most = if self.kept(now) { self.beside } else { RATE };
        let since = now.saturating_sub(self.paid) as f64 / MS as f64;
        if self.limit > 0. {
            self.spare = (self.spare + since * self.limit).clamp(-100. * self.limit, STEP.min(4. * self.limit));
            most = most.min(if self.spare > 0. && !self.behind { self.limit } else { self.beside });
        }
        let rate = (window / self.trip.max(1) as f64 * MS as f64).min(most);
        self.credit = (self.credit + since * rate).min(rate * since.clamp(1., 4.)).min(STEP);
        self.paid = now;
        self.under_way < window as usize && self.credit > 0.
    }
    /// What it takes of its share now. A search is short, and longer with less.
    fn part(&self, now: u64) -> f64 {
        if now < self.shown && !self.searching {
            MOVING
        } else if now < self.typing {
            HUSHED
        } else {
            1.
        }
    }
    /// Whether the picture needs the link more.
    fn kept(&self, now: u64) -> bool {
        self.narrow && now < self.shown
    }
    /// Something is on its way, but nothing was sent or answered for long: all
    /// of it goes again, less and less often until an answer comes.
    fn time_out(&mut self, now: u64) {
        let wait = (3 * self.trip + 20 * MS) << self.timeouts.min(5);
        if self.under_way > 0 && now >= self.burst.max(self.heard) + wait {
            self.timeouts += 1;
            self.lose_all();
            self.window = self.window.min(BURST);
        }
    }
    fn lose_all(&mut self) {
        self.flight.iter_mut().filter(|f| !f.arrived).for_each(|f| f.lost = true);
        self.under_way = 0;
    }
    fn answer(&mut self) -> Vec<u8> {
        let mut out = SEEN.to_vec();
        out.extend(self.first.to_le_bytes());
        out.extend(self.least.take().unwrap_or(i32::MAX).to_le_bytes());
        let mut bits = vec![];
        for number in self.early.keys() {
            let n = number.wrapping_sub(self.first) as usize - 1;
            if bits.len() <= n / 8 {
                bits.resize(n / 8 + 1, 0);
            }
            bits[n / 8] |= 1 << (n % 8);
        }
        out.extend(bits);
        out
    }
    /// A packet's rest after DATA, and when it was read from the socket, however
    /// long it waited since. Gives every message it completes.
    pub fn data(&mut self, now: u64, b: &[u8]) -> Result<Vec<Vec<u8>>> {
        let (head, data) = b.split_first_chunk::<8>().context("short")?;
        let number = u32::from_le_bytes(head[..4].try_into()?);
        let sent = u32::from_le_bytes(head[4..].try_into()?);
        let late = ((now / 1000) as u32).wrapping_sub(sent) as i32;
        // A short packet is faster on an empty link than a whole one.
        if data.len() == PIECE {
            self.least = Some(self.least.map_or(late, |l| if late.wrapping_sub(l) < 0 { late } else { l }));
        }
        let owed = self.owed.get_or_insert((now, 0));
        owed.1 += 1;
        let ahead = number.wrapping_sub(self.first);
        if ahead >= MOST {
            return Ok(vec![]); // Known already.
        }
        self.early.insert(number, data.to_vec());
        while let Some(data) = self.early.remove(&self.first) {
            self.stream.extend(data);
            self.first = self.first.wrapping_add(1);
        }
        let (mut out, mut at) = (vec![], 0);
        while let Some((n, rest)) = self.stream[at..].split_first_chunk::<4>() {
            let n = u32::from_le_bytes(*n) as usize;
            ensure!(n <= LONGEST, "message too long");
            let Some(m) = rest.get(..n) else { break };
            out.push(m.to_vec());
            at += 4 + n;
        }
        self.stream.drain(..at);
        Ok(out)
    }
    /// A packet's rest after SEEN.
    pub fn seen(&mut self, now: u64, b: &[u8]) -> Result<()> {
        let (head, bits) = b.split_first_chunk::<8>().context("short")?;
        let first = u32::from_le_bytes(head[..4].try_into()?);
        let delay = i32::from_le_bytes(head[4..].try_into()?);
        let Some(base) = self.flight.front().map(|f| f.number) else { return Ok(()) };
        let done = first.wrapping_sub(base);
        // Older than another answer, or not about anything sent.
        if done > self.flight.len() as u32 {
            return Ok(());
        }
        let (mut fresh, mut trip) = (0, None);
        for (i, f) in self.flight.iter_mut().enumerate() {
            let there = match (i as u32).checked_sub(done) {
                None => true,
                Some(0) => false,
                Some(n) => bits.get((n as usize - 1) / 8).is_some_and(|b| b >> ((n - 1) % 8) & 1 == 1),
            };
            if there && !f.arrived {
                f.arrived = true;
                if !f.lost {
                    self.under_way = self.under_way.saturating_sub(f.data.len());
                } else if !f.again {
                    self.counted.1 = self.counted.1.saturating_sub(1); // Only late.
                }
                f.lost = false;
                fresh += f.data.len();
                // So soon after the repeat, it is the first one that arrived.
                let first = f.again && now < f.at + self.trip / 2;
                if f.order > self.newest.0 && !first {
                    self.newest = (f.order, f.at);
                    trip = (!f.again).then_some(now.saturating_sub(f.at));
                }
            }
        }
        self.there += self.flight.drain(..done as usize).map(|f| f.data.len() as u64).sum::<u64>();
        if fresh == 0 {
            return Ok(());
        }
        self.heard = now;
        if let Some(trip) = trip {
            self.trip = if self.known { (7 * self.trip + trip) / 8 } else { trip };
            (self.known, self.timeouts) = (true, 0);
        }
        for f in &mut self.flight {
            // On a radio some overtake others, by a part of the round trip.
            if !f.arrived && !f.lost && f.order + 3 < self.newest.0 && f.at + self.trip / 4 < self.newest.1 {
                f.lost = true;
                self.under_way = self.under_way.saturating_sub(f.data.len());
                self.counted.1 += 1;
            }
        }
        if delay != i32::MAX {
            self.learn(now, i64::from(delay) * 1000, fresh as f64);
        }
        Ok(())
    }
    fn learn(&mut self, now: u64, delay: i64, fresh: f64) {
        if now >= self.since + EMPTY {
            self.empty = [i64::MAX, self.empty[0]];
            self.since = now;
        }
        self.empty[0] = self.empty[0].min(delay);
        if self.recent.len() == 6 {
            self.recent.pop_front();
        }
        self.recent.push_back(delay);
        // Radios and a picture's packets hold some back: a queue holds all of them.
        let least = self.recent.iter().min().unwrap();
        let queue = least - self.empty[0].min(self.empty[1]);
        let (sent, lost) = self.counted;
        let lossy = sent >= 50 && f64::from(lost) > f64::from(sent) * LOSSY;
        if sent >= 50 {
            self.counted = (0, 0);
        }
        let target = TARGET.max(self.trip / SHARE) as f64;
        let hushed = if now < self.typing { HUSHED } else { 1. };
        let room = 1. - queue as f64 / (target * hushed);
        if self.kept(now) {
            // Nothing to learn from so little: look again, ever less often.
            if now >= self.typing.max(self.cut + self.again) {
                (self.searching, self.narrow) = (true, false);
                self.window = self.window.min(2. * BURST);
                self.again = (4 * self.again).min(EMPTY);
            }
            return;
        }
        if self.searching && (lossy || room <= if now < self.shown { 0.5 } else { 0. }) {
            // It doubled each round trip, and this answers the one before.
            (self.searching, self.cut) = (false, now);
            let most = MOST as f64 * PIECE as f64;
            self.window = (self.window / 2. / self.part(now)).clamp(LEAST, most);
        } else if lossy || room <= 0. {
            if now >= self.cut + self.trip {
                self.window = (self.window * (1. + room / 2.).clamp(0.5, 0.8)).max(LEAST);
                self.cut = now;
            }
        } else if room > 0.5 || !self.searching {
            // A packet more each round trip, on a fast and long way a share.
            let slow = room * fresh * (PIECE as f64 / self.window).max(1. / 64.);
            let step = if self.searching { fresh } else { slow };
            self.window = (self.window + step).min(MOST as f64 * PIECE as f64);
        }
        let wide = self.window * self.part(now) >= WIDE * self.trip as f64 / MS as f64;
        self.narrow = !self.searching && !wide;
        if wide {
            self.again = AGAIN;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10 Mb/s and 20 ms each way, half a millisecond a step. `other` says
    /// what else uses the link, as a share of it, and `lost` which packets get lost.
    /// Gives the messages that arrived whole and the longest queue in ms
    /// after `from`.
    fn run(steps: u64, from: u64, other: fn(u64) -> f64, lost: fn(u64, u64) -> bool) -> (usize, u64) {
        ran(steps, from, other, lost, false)
    }
    /// `keys`: one every 100 ms.
    fn ran(
        steps: u64,
        from: u64,
        other: fn(u64) -> f64,
        lost: fn(u64, u64) -> bool,
        keys: bool,
    ) -> (usize, u64) {
        let (mut a, mut b) = (Pipe::default(), Pipe::default());
        let mut ways: [VecDeque<(u64, Vec<u8>)>; 2] = Default::default();
        let (mut free, mut most, mut packets) = ([0; 2], 0, 0);
        let (mut made, mut got) = (0u32, 0u32);
        for step in 0..steps {
            let now = 1_000 * MS + step * MS / 2;
            if keys && step % 200 == 0 {
                a.typed(now);
            }
            for (i, p) in [&mut a, &mut b].into_iter().enumerate() {
                while let Some(packet) = p
                    .send(now, || {
                        // One side has messages of all sizes, numbered.
                        made += u32::from(i == 0);
                        let mut m = made.to_le_bytes().to_vec();
                        m.resize(4 + made as usize * 37 % 5000, made as u8);
                        Ok((i == 0).then_some(m))
                    })
                    .unwrap()
                {
                    let busy = if i == 0 { 1. / (1. - other(step)) } else { 1. };
                    free[i] = free[i].max(now) + (packet.len() as f64 * 800. * busy) as u64;
                    packets += 1;
                    if !lost(step, packets) {
                        ways[i].push_back((free[i] + 20 * MS, packet));
                    }
                }
            }
            if step > from {
                most = most.max(free[0].saturating_sub(now) / MS);
            }
            for (i, p) in [&mut b, &mut a].into_iter().enumerate() {
                while ways[i].front().is_some_and(|w| w.0 <= now) {
                    let packet = ways[i].pop_front().unwrap().1;
                    if let Some(rest) = packet.strip_prefix(DATA) {
                        for m in p.data(now, rest).unwrap() {
                            got += 1;
                            assert_eq!(m[..4], got.to_le_bytes());
                            assert!(m.len() == 4 + got as usize * 37 % 5000);
                            assert!(m[4..].iter().all(|b| *b == got as u8));
                        }
                    } else {
                        p.seen(now, packet.strip_prefix(SEEN).unwrap()).unwrap();
                    }
                }
            }
        }
        (got as usize, most)
    }

    #[test]
    fn it_makes_room_and_takes_it_back() {
        // Something else takes nine tenths of the link for five seconds.
        let other = |s| if (10_000..20_000).contains(&s) { 0.9 } else { 0. };
        let (all, queue) = run(40_000, 24_000, other, |_, _| false);
        assert!(queue < 15, "a queue of {queue} ms");
        // 25 MB would fill the link for 20 s.
        assert!(all * 2500 > 12_000_000, "only {all}");
    }
    #[test]
    fn it_goes_on_while_somebody_types() {
        let (all, queue) = ran(40_000, 4_000, |_| 0., |_, _| false, true);
        // One packet is a millisecond.
        assert!(queue <= 3, "a queue of {queue} ms");
        assert!(all * 2500 > 8_000_000, "only {all}");
    }
    #[test]
    fn a_picture_on_a_slow_link_comes_first() {
        // Bytes from 8 to 12 s, between two looks for more room, with a picture
        // every 16 ms or without, on a link that takes so many bytes in a millisecond.
        let run = |link: u64, picture: bool| {
            let (mut a, mut b) = (Pipe::default(), Pipe::default());
            let mut ways: [VecDeque<(u64, Vec<u8>)>; 2] = Default::default();
            let (mut free, mut got, mut sent) = (0, 0, Stats::default());
            for ms in 0..12_000 {
                let t = (1000 + ms) * MS;
                if picture && ms % 16 == 0 {
                    sent.tiles += 1000;
                    a.picture(t, &sent, 5_000_000);
                    free = free.max(t) + 5 * MS;
                }
                for p in all(&mut a, t, true) {
                    free = free.max(t) + p.len() as u64 * MS / link;
                    ways[0].push_back((free + 5 * MS, p));
                }
                ways[1].extend(all(&mut b, t, false).into_iter().map(|p| (t + 5 * MS, p)));
                while ways[0].front().is_some_and(|w| w.0 <= t) {
                    let n = take(&mut b, t, &ways[0].pop_front().unwrap().1);
                    got += if ms >= 8000 { n * 1100 } else { 0 };
                }
                while ways[1].front().is_some_and(|w| w.0 <= t) {
                    take(&mut a, t, &ways[1].pop_front().unwrap().1);
                }
            }
            got
        };
        let (still, moving, wide) = (run(625, false), run(625, true), run(12_500, true));
        assert!(still > 1_600_000, "{still} on a slow link with a still picture");
        assert!((40_000..100_000).contains(&moving), "{moving} beside a picture");
        assert!(wide > 10_000_000, "{wide} beside a picture on a fast link");
    }
    /// A file beside the real sender of a picture that never changes, on a link
    /// of 5 Mb/s, 10 ms each way. Counts the last 4 of 12 s.
    #[test]
    fn a_still_screen_leaves_the_link_to_a_file() {
        use laminar_laminar::{Rx, Tx, MAX, api::*};
        let (link, w, h) = (625, 640usize, 384usize);
        let pixels: Vec<u8> = (0..w * h * 4).map(|i| (i / 4 % w / 7 * (i / 4 / w / 5) * 31) as u8).collect();
        let info = Frame {
            width: w as u32,
            height: h as u32,
            stride: w * 4,
            format: BGRA8,
            colour: SRGB,
            cursor: Cursor::default(),
            capture_ns: 0,
        };
        let dirty = [Rect { x: 0, y: 0, width: w as u32, height: h as u32 }];
        let mut c = Costs::default();
        let mut tx = Tx::default();
        let mut rx = Rx::create(Stream { width: w as u32, height: h as u32, surface_id: 1 }, &mut c).unwrap();
        tx.frame(1000 * MS, Capture { info: &info, pixels: &pixels, dirty: &dirty }, &mut c).unwrap();
        let (mut a, mut b) = (Pipe::default(), Pipe::default());
        let mut ways: [VecDeque<(u64, bool, Vec<u8>)>; 2] = Default::default();
        let (mut free, mut got, mut engine, mut late) = (0, 0, 0, 0);
        let (mut buf, mut out) = ([0; MAX], vec![0; pixels.len()]);
        for ms in 0..12_000 {
            let t = (1000 + ms) * MS;
            loop {
                let n = tx.poll(t, &mut buf, &mut c).unwrap();
                if n == 0 && tx.next_wakeup(&mut c) > t {
                    break;
                }
                if n > 0 {
                    a.picture(t, &tx.stats(&mut c), 5_000_000);
                    free = free.max(t) + n as u64 * MS / link;
                    ways[0].push_back((free + 10 * MS, true, buf[..n].to_vec()));
                    late += usize::from(ms >= 8000);
                }
            }
            for p in all(&mut a, t, true) {
                free = free.max(t) + p.len() as u64 * MS / link;
                ways[0].push_back((free + 10 * MS, false, p));
            }
            while let Some((_, picture, p)) = ways[0].pop_front_if(|w| w.0 <= t) {
                if picture {
                    rx.packet(t, &p, 0, &mut c).unwrap();
                    engine += 1;
                } else {
                    got += if ms >= 8000 { take(&mut b, t, &p) * 1100 } else { take(&mut b, t, &p); 0 };
                }
            }
            rx.present(t, &mut out, w * 4, &mut c).unwrap();
            loop {
                let n = rx.poll(t, &mut buf, &mut c).unwrap();
                if n == 0 {
                    break;
                }
                ways[1].push_back((t + 10 * MS, true, buf[..n].to_vec()));
            }
            ways[1].extend(all(&mut b, t, false).into_iter().map(|p| (t + 10 * MS, false, p)));
            while let Some((_, picture, p)) = ways[1].pop_front_if(|w| w.0 <= t) {
                if picture {
                    tx.packet(t, &p, 0, &mut c).unwrap();
                } else {
                    take(&mut a, t, &p);
                }
            }
        }
        println!("{engine} packets of the picture's sender, {late} in the last 4 s; the file {} of {}", got, 4000 * link);
        assert!(got as u64 > 4000 * link * 3 / 4, "{got}");
    }
    #[test]
    fn a_limit_holds_for_the_picture_and_a_file_together() {
        // Bytes a second of the file and of all, on a fast link, with a
        // picture that takes `picture` bytes every 16 ms.
        let run = |limit: u32, picture: usize| {
            let (mut a, mut b) = (Pipe::default(), Pipe::default());
            a.limit(limit);
            let mut ways: [VecDeque<(u64, Vec<u8>)>; 2] = Default::default();
            let (mut file, mut whole, mut sent) = (0, 0, Stats::default());
            for ms in 0..10_000 {
                let t = (1000 + ms) * MS;
                let count = usize::from(ms >= 5000);
                for _ in 0..if ms % 16 == 0 { picture / 1120 } else { 0 } {
                    sent.video += 1120;
                    a.picture(t, &sent, 100_000_000);
                    whole += 1200 * count;
                }
                for p in all(&mut a, t, true) {
                    (file, whole) = (file + p.len() * count, whole + (p.len() + 68) * count);
                    ways[0].push_back((t + 5 * MS, p));
                }
                ways[1].extend(all(&mut b, t, false).into_iter().map(|p| (t + 5 * MS, p)));
                while let Some((_, p)) = ways[0].pop_front_if(|w| w.0 <= t) {
                    take(&mut b, t, &p);
                }
                while let Some((_, p)) = ways[1].pop_front_if(|w| w.0 <= t) {
                    take(&mut a, t, &p);
                }
            }
            (file / 5, whole / 5)
        };
        for (limit, picture) in [(20_000_000, 0), (20_000_000, 16_000), (20_000_000, 36_000), (5_000_000, 0), (5_000_000, 4_500)] {
            let (file, whole) = run(limit, picture);
            let most = limit as usize / 8;
            println!("limit {most}, picture {}: the file {file}, all {whole}", picture / 1120 * 1200 * 1000 / 16);
            assert!(whole <= most * 101 / 100, "{whole} of {most}");
            assert!(whole > most * 9 / 10 || limit < 15_000_000 && picture > 0, "{whole} of {most}");
            assert!(file >= most / 40, "{file}");
        }
        // A picture that takes all of it still leaves a file its part.
        let (file, _) = run(20_000_000, 41_000);
        assert!((60_000..110_000).contains(&file), "{file}");
    }
    /// The other side's thread stalls for 17 ms of every 20, as a viewer that
    /// draws slowly, with a picture and a link of 100 Mb/s.
    #[test]
    fn a_slow_reader_is_not_a_slow_link() {
        let (mut a, mut b) = (Pipe::default(), Pipe::default());
        let mut ways: [VecDeque<(u64, Vec<u8>)>; 2] = Default::default();
        let (mut free, mut got, mut kept, mut sent) = (0, 0, 0, Stats::default());
        for ms in 0..20_000 {
            let t = (1000 + ms) * MS;
            if ms % 16 == 0 {
                sent.tiles += 1000;
                a.picture(t, &sent, 100_000_000);
            }
            for p in all(&mut a, t, true) {
                free = free.max(t) + p.len() as u64 * MS / 12_500;
                ways[0].push_back((free + 2 * MS, p));
            }
            kept += u64::from(a.narrow);
            // What came in a stall is taken at once after it, with the time
            // when its reader's thread read it.
            if ms % 20 >= 17 {
                while let Some((at, p)) = ways[0].pop_front_if(|w| w.0 <= t) {
                    got += take(&mut b, at, &p);
                }
                ways[1].extend(all(&mut b, t, false).into_iter().map(|p| (t + 2 * MS, p)));
            }
            while let Some((_, p)) = ways[1].pop_front_if(|w| w.0 <= t) {
                take(&mut a, t, &p);
            }
        }
        println!("{} Mb/s, kept back {kept} of 20000 ms", got * 1100 * 8 / 20_000_000);
        assert!(kept < 1000 && got * 1100 * 8 / 20 > 20_000_000, "{kept} ms, {got}");
    }
    /// A viewer that decodes and draws for `busy` ms between two rounds of
    /// reading, beside a moving picture on a link of 1 Gb/s, with 5 µs of work
    /// for each packet. The file's bits a second, and how long packets waited
    /// for the viewer in ms, half of them and the longest.
    fn beside_a_slow_viewer(busy: u64) -> (usize, u64, u64) {
        let (mut a, mut b) = (Pipe::default(), Pipe::default());
        let mut ways: [VecDeque<(u64, Vec<u8>)>; 2] = Default::default();
        let (mut free, mut next, mut last, mut got) = (0, 0, 0, 0);
        let (mut waits, mut sent) = (vec![], Stats::default());
        for step in 0..80_000 {
            let t = 1000 * MS + step * MS / 4;
            if step % 64 == 0 {
                sent.video += 20_000;
                a.picture(t, &sent, 100_000_000);
            }
            for p in all(&mut a, t, true) {
                free = free.max(t) + (p.len() as u64 + 68) * MS / 125_000;
                ways[0].push_back((free + MS / 4, p));
            }
            if t >= next {
                let mut now = t;
                for _ in 0..crate::ROUND {
                    let Some((at, p)) = ways[0].pop_front_if(|w| w.0 <= t) else { break };
                    waits.push(now - at);
                    now += MS / 200;
                    got += take(&mut b, at.max(last), &p);
                }
                (next, last) = (now + busy * MS, t);
                ways[1].extend(all(&mut b, t, false).into_iter().map(|p| (t + MS / 4, p)));
            }
            while let Some((_, p)) = ways[1].pop_front_if(|w| w.0 <= t) {
                take(&mut a, t, &p);
            }
        }
        waits.sort();
        (got * 1100 * 8 / 20_000_000, waits[waits.len() / 2] / MS, waits[waits.len() - 1] / MS)
    }
    /// With rounds of 128 packets, and a file that didn't see what they left
    /// lying, half waited more than 49, 64, 125 and 193 ms, pictures too.
    #[test]
    fn a_file_never_piles_up_in_a_slow_viewer() {
        for busy in [6, 8, 16, 25] {
            let (rate, half, longest) = beside_a_slow_viewer(busy);
            println!("busy for {busy} ms: {rate} Mb/s, packets wait {half} ms, at most {longest}");
            assert!(rate > 80 && half <= busy && longest <= 3 * busy, "{busy}: {rate} Mb/s, {half} ms, {longest}");
        }
    }
    /// A viewer that sleeps until a packet comes, or 5 ms, on a slow link with
    /// a still picture: the file's share of the link, and its queue in ms, the
    /// longest and the mean, once it has found the link's rate.
    fn beside_a_sleeper(bps: u64) -> (f64, u64, u64) {
        let (mut a, mut b) = (Pipe::default(), Pipe::default());
        let mut ways: [VecDeque<(u64, Vec<u8>)>; 2] = Default::default();
        let (mut free, mut woke, mut got, mut most, mut all_of_it) = (0, 0, 0, 0, 0);
        for step in 0..80_000 {
            let t = 1000 * MS + step * MS / 4;
            let count = step >= 20_000;
            if step % 2 == 0 {
                for p in all(&mut a, t, true) {
                    free = free.max(t) + (p.len() as u64 + 68) * 8000 * MS / bps;
                    ways[0].push_back((free + 10 * MS, p));
                }
            }
            if count {
                let queue = free.saturating_sub(t);
                (most, all_of_it) = (most.max(queue), all_of_it + queue);
            }
            let came = ways[0].front().is_some_and(|w| w.0 <= t);
            if came || t >= woke + 5 * MS {
                woke = t;
                while let Some((at, p)) = ways[0].pop_front_if(|w| w.0 <= t) {
                    got += take(&mut b, at, &p) * usize::from(count);
                }
                ways[1].extend(all(&mut b, t, false).into_iter().map(|p| (t + 10 * MS, p)));
            }
            while let Some((_, p)) = ways[1].pop_front_if(|w| w.0 <= t) {
                take(&mut a, t, &p);
            }
        }
        (got as f64 * 1168. * 8. / 15. / bps as f64, most / MS, all_of_it / 60_000 / MS)
    }
    #[test]
    fn a_viewer_that_sleeps_sees_the_queue() {
        for bps in [2_000_000, 2_500_000, 3_000_000, 4_000_000, 10_000_000] {
            let (share, most, mean) = beside_a_sleeper(bps);
            println!("{bps}: {share:.2} of the link, a queue of {mean} ms, at most {most}");
            assert!(share > 0.75 && mean <= 8 && most <= 30, "{bps}: {share}, {mean} ms, {most}");
        }
    }
    /// 40 ms each way and up to 12 more, so that packets overtake each other,
    /// on a link of 100 Mb/s.
    #[test]
    fn late_packets_are_not_lost_ones() {
        let (mut a, mut b) = (Pipe::default(), Pipe::default());
        let mut ways: [Vec<(u64, Vec<u8>)>; 2] = Default::default();
        let (mut x, mut sent, mut got) = (1u64, 0, 0);
        for ms in 0..20_000 {
            let t = (1000 + ms) * MS;
            for (i, p) in [&mut a, &mut b].into_iter().enumerate() {
                for packet in all(p, t, i == 0) {
                    x = x.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
                    sent += usize::from(i == 0);
                    ways[i].push((t + 40 * MS + (x >> 33) % (12 * MS), packet));
                }
            }
            for (i, p) in [&mut b, &mut a].into_iter().enumerate() {
                ways[i].sort_by_key(|w| w.0);
                for (_, packet) in ways[i].extract_if(.., |w| w.0 <= t) {
                    got += take(p, t, &packet);
                }
            }
        }
        println!("{sent} sent, {got} arrived, {} Mb/s", got * 1100 * 8 / 20_000_000);
        assert!(sent < got * 21 / 20 + MOST as usize, "{sent} sent, {got} arrived");
        assert!(got * 1100 * 8 / 20 > 50_000_000, "{got} arrived");
    }
    #[test]
    fn loss_and_a_gap_cost_nothing_but_time() {
        let (all, _) = run(40_000, 0, |_| 0., |s, n| n % 50 == 7 || (4000..8000).contains(&s));
        assert!(all * 2500 > 10_000_000, "only {all}");
    }
    /// Everything `p` sends now, with messages of 1096 bytes if it has any.
    fn all(p: &mut Pipe, now: u64, has: bool) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| p.send(now, || Ok(has.then(|| vec![7; 1096]))).unwrap()).collect()
    }
    fn take(p: &mut Pipe, now: u64, packet: &[u8]) -> usize {
        match packet.strip_prefix(DATA) {
            Some(rest) => return p.data(now, rest).unwrap().len(),
            None => p.seen(now, packet.strip_prefix(SEEN).unwrap()).unwrap(),
        }
        0
    }
    /// The file's bits a second beside sound that takes `sound`, on a screen
    /// that is still, and how long the next picture would wait after a minute.
    fn limited(limit: u32, sound: u64) -> (usize, u64) {
        use laminar_laminar::{Tx, api::Sender};
        let mut tx = Tx::create(&[], &mut Default::default()).unwrap();
        tx.set_max_bps(limit);
        let (mut a, mut b) = (Pipe::default(), Pipe::default());
        a.limit(limit);
        let mut ways: [VecDeque<(u64, Vec<u8>)>; 2] = Default::default();
        let (mut got, mut sent) = (0, Stats::default());
        sent.video = 1000;
        a.picture(1000 * MS, &sent, 100_000_000);
        for ms in 0..60_000 {
            let t = (1000 + ms) * MS;
            if ms % 20 == 0 {
                tx.sent_beside(t, sound / 400);
            }
            a.behind(tx.ahead(t));
            for p in all(&mut a, t, true) {
                tx.sent_beside(t, p.len() as u64 + 68);
                ways[0].push_back((t + 5 * MS, p));
            }
            ways[1].extend(all(&mut b, t, false).into_iter().map(|p| (t + 5 * MS, p)));
            while let Some((_, p)) = ways[0].pop_front_if(|w| w.0 <= t) {
                got += take(&mut b, t, &p);
            }
            while let Some((_, p)) = ways[1].pop_front_if(|w| w.0 <= t) {
                take(&mut a, t, &p);
            }
        }
        (got * 1100 * 8 / 60, tx.ahead(61_000 * MS) / MS)
    }
    #[test]
    fn a_picture_after_a_long_copy_need_not_wait() {
        // Without `behind` it waits 2620 and 1192 ms.
        for (limit, sound) in [(2_000_000, 200_000), (5_000_000, 100_000)] {
            let (file, wait) = limited(limit, sound);
            println!("limit {limit}, sound {sound}: the file {file}, a picture waits {wait} ms");
            assert!(wait <= 33 && file > limit as usize * 3 / 4, "{limit}: {wait} ms, {file}");
        }
    }
    /// A quarter of an hour beside a film on a slow link. Its queue is there
    /// whenever the file looks for room, but for a moment every `gap` ms.
    fn beside_a_film(gap: u64) -> (u64, f64) {
        let (mut a, mut b) = (Pipe::default(), Pipe::default());
        let mut ways: [VecDeque<(u64, Vec<u8>)>; 2] = Default::default();
        let (mut last, mut sent, mut least) = (0, Stats::default(), f64::MAX);
        for ms in 0..900_000 {
            let t = (1000 + ms) * MS;
            if ms % 16 == 0 {
                sent.video += 1000;
                a.picture(t, &sent, 5_000_000);
            }
            let queue = if ms % gap < 100 { 0 } else { 40 };
            ways[0].extend(all(&mut a, t, true).into_iter().map(|p| (t + (10 + queue) * MS, p)));
            ways[1].extend(all(&mut b, t, false).into_iter().map(|p| (t + 10 * MS, p)));
            while let Some((_, p)) = ways[0].pop_front_if(|w| w.0 <= t) {
                last = if take(&mut b, t, &p) > 0 { ms } else { last };
            }
            while let Some((_, p)) = ways[1].pop_front_if(|w| w.0 <= t) {
                take(&mut a, t, &p);
            }
            least = least.min(a.window);
        }
        (last, least)
    }
    #[test]
    fn a_copy_beside_a_film_never_stops() {
        // Without LEAST the window comes down to 15 and 26 bytes.
        for gap in [3_000, 17_000] {
            let (last, least) = beside_a_film(gap);
            println!("gap {gap}: the last piece after {last} of 900000 ms, window at least {least}");
            assert!(last > 890_000 && least >= LEAST, "{gap}: {last} ms, {least}");
        }
    }
    /// The first is lost, a few come late, which shrinks the window, and the
    /// rest is lost in a gap.
    #[test]
    fn a_gap_after_late_answers_ends() {
        let (mut a, mut b) = (Pipe::default(), Pipe::default());
        let mut t = 1000 * MS;
        let last = loop {
            let sent = all(&mut a, t, true);
            if sent.len() >= 15 {
                break sent;
            }
            sent.iter().for_each(|p| _ = take(&mut b, t + 10 * MS, p));
            t += 20 * MS;
            all(&mut b, t, false).iter().for_each(|p| _ = take(&mut a, t, p));
        };
        t += 40 * MS;
        for p in &last[1..5] {
            take(&mut b, t, p);
            all(&mut b, t + 6 * MS, false).iter().for_each(|p| _ = take(&mut a, t + 10 * MS, p));
        }
        let again: usize = (0..2000).map(|ms| all(&mut a, t + (10 + ms) * MS, true).len()).sum();
        assert!(again > 0, "nothing in 2 s");
    }
    #[test]
    fn a_long_way_doesnt_send_everything_twice() {
        for trip in [20, 300, 350, 600, 1500] {
            let (mut a, mut b) = (Pipe::default(), Pipe::default());
            let mut ways: [VecDeque<(u64, Vec<u8>)>; 2] = Default::default();
            let (mut sent, mut got) = (0, 0);
            for ms in 0..30_000 {
                let t = (1000 + ms) * MS;
                for p in all(&mut a, t, true) {
                    sent += 1;
                    ways[0].push_back((t + trip * MS / 2, p));
                }
                while let Some((_, p)) = ways[0].pop_front_if(|w| w.0 <= t) {
                    got += take(&mut b, t, &p);
                }
                ways[1].extend(all(&mut b, t, false).into_iter().map(|p| (t + trip * MS / 2, p)));
                while let Some((_, p)) = ways[1].pop_front_if(|w| w.0 <= t) {
                    take(&mut a, t, &p);
                }
            }
            // What is under way at the end hasn't arrived.
            assert!(sent < got * 11 / 10 + MOST as usize, "{trip} ms: {sent} sent, {got} arrived");
            assert!(got > 5_000, "{trip} ms: {got} arrived");
        }
    }
    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(150))]
        /// Whatever gets lost or late, with a change of path between, all of
        /// it arrives once the link is good.
        #[test]
        fn once_the_link_is_good_everything_arrives(
            fate in proptest::collection::vec((0u8..100, 0u64..120), 200..1500),
            bad in 0u8..100, spell in 1usize..80, trip in 1u64..400, moved in 0u64..3000,
        ) {
            let (mut a, mut b) = (Pipe::default(), Pipe::default());
            let mut ways: [Vec<(u64, Vec<u8>)>; 2] = Default::default();
            let (mut made, mut got, mut n) = (0, 0, 0);
            for ms in 0..60_000 {
                let t = (1000 + ms) * MS;
                if ms == moved {
                    a.moved();
                }
                for (i, p) in [&mut a, &mut b].into_iter().enumerate() {
                    while let Some(packet) = p.send(t, || {
                        let more = i == 0 && made < 1000;
                        made += usize::from(more);
                        Ok(more.then(|| vec![1; 1096]))
                    }).unwrap() {
                        // Spells of loss, then a good link.
                        let (lost, late) = fate.get(n / spell).map_or((false, 0), |f| (f.0 < bad, f.1));
                        n += 1;
                        if !lost {
                            ways[i].push((t + (trip / 2 + late) * MS, packet));
                        }
                    }
                }
                for (i, p) in [&mut b, &mut a].into_iter().enumerate() {
                    for (_, packet) in ways[i].extract_if(.., |w| w.0 <= t) {
                        got += take(p, t, &packet);
                    }
                }
                if got == 1000 {
                    break;
                }
                // The bad part ends with time too.
                n = if ms > 10_000 { usize::MAX / 2 } else { n };
            }
            proptest::prop_assert_eq!(got, 1000);
        }
    }
    #[test]
    fn nonsense_is_survived() {
        let mut p = Pipe::default();
        assert!(p.data(0, &[1; 7]).is_err() && p.seen(0, &[]).is_err());
        p.seen(0, &[9; 200]).unwrap();
        p.send(MS, || Ok(Some(vec![0; 3000]))).unwrap().unwrap();
        p.seen(0, &[255; 200]).unwrap();
        assert!(p.data(0, &[255; 40]).unwrap().is_empty()); // far ahead
        assert!(p.data(0, &[[0; 8], [255; 8]].concat()).is_err()); // 4 GB long
    }
}
