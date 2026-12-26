//! Wire bytes/sec, monotonic nanoseconds. Receiver and sender clocks need
//! neither a common origin nor a symmetric path.
use crate::{MAX, MAX_WINDOW, MS, NONE};

pub const OVERHEAD: u64 = 128;
const PACKET: u64 = MAX as u64 + OVERHEAD;
const SECOND: u64 = 1000 * MS;
const COLD: u64 = 2_000_000;
const ENOUGH: u64 = 3_750_000;
/// The first picture after a pause looks for a link this fast. Nothing else is on its way
/// and somebody may wait for it: a page of text that answered a click took 40 ms to leave
/// at 30 Mb/s, and 13 at 90. In motion that search would cost pictures on a radio.
const AHEAD: u64 = 12_500_000;
const FLOOR: u64 = 16_000;
/// How far ahead of the user's limit pictures may go. A new scene is worth
/// about 140 ms of the limit, and all of it is wanted at once.
const ADVANCE: u64 = 3 * SECOND / 20;

#[derive(Clone, Copy, Default)]
pub struct Stamp {
    pub sent: u64,
    pub bytes: u64,
    pub pace: u64,
    pub limited: bool,
    /// Carries a repeat of a still screen. See `Controller::spare`.
    pub spare: bool,
}

#[derive(Default)]
struct Train {
    first: Stamp,
    last: Stamp,
    start: u64,
    end: u64,
    bytes: u64,
    count: u32,
    /// The three longest waits in it, each with the packet that ended it.
    waits: [(u64, u64); 3],
}

#[derive(Default)]
struct Delay {
    // Monotone minima of loaded forward offsets. Expire by sender time,
    // so an idle gap or two drifting clocks cannot manufacture backlog.
    minima: std::collections::VecDeque<(u64, i128)>,
    jitter: u64,
    queue: u64,
    rising: u8,
}

/// Packets sent without a gap, and the bytes after the first.
#[derive(Default)]
struct Run {
    first: u64,
    last: u64,
    packets: u32,
    bytes: u64,
    pace: u64,
}

/// A test of a faster pace over several pictures, for a path on which packets
/// arrive earlier and later by more than ten of them take. On a link that is
/// slower than the pace each packet of a picture comes later than the one
/// before. One picture can't show that beside the variation, their mean can.
#[derive(Default)]
struct Long {
    pace: u64,
    until: u64,
    /// How much later than the quickest packets the others came before, in ms.
    vary: f64,
    /// The pictures on their way, as they were sent: which packets come first
    /// must not decide where one ends. The last ones of a picture may come after
    /// the first ones of the next.
    lines: std::collections::VecDeque<Line>,
    /// When the last packet was sent.
    last: u64,
    /// How much later per millisecond the packets of each picture came, and
    /// how much that picture says about it: longer ones say more.
    slopes: Vec<(f64, f64)>,
    /// Pictures in a row that began far later than usual.
    waiting: u8,
    /// Packets settled, and those of them that were lost.
    settled: (u32, u32),
    /// `Gap::full` when it began.
    full: u32,
}

/// A picture, or 12 ms of one, and the sums of the line through how late each
/// packet came, in milliseconds.
#[derive(Default)]
struct Line {
    start: u64,
    /// Nothing was sent just before it.
    fresh: bool,
    /// How late the first one came.
    first: i128,
    n: f64,
    sums: [f64; 4],
}

impl Line {
    fn add(&mut self, p: Stamp, offset: i128) {
        if self.n == 0. {
            self.first = offset;
        }
        let x = (p.sent - self.start) as f64 / 1e6;
        let y = (offset - self.first) as f64 / 1e6;
        self.n += 1.;
        for (sum, v) in self.sums.iter_mut().zip([x, y, x * x, x * y]) {
            *sum += v;
        }
    }
}

impl Long {
    fn sent(&mut self, t: u64) {
        let fresh = t > self.last + (3 * PACKET * SECOND / self.pace).max(2 * MS);
        if fresh || self.lines.back().is_none_or(|line| t > line.start + 12 * MS) {
            self.lines.push_back(Line { start: t, fresh, ..Default::default() });
        }
        self.last = t;
    }
    /// Counts all but the last `keep`.
    fn close(&mut self, keep: usize) {
        while self.lines.len() > keep {
            let Some(Line { n, sums: [x, y, xx, xy], .. }) = self.lines.pop_front() else { break };
            let spread = xx - x * x / n.max(1.);
            if n >= 4. && spread > 0. {
                self.slopes.push(((xy - x * y / n) / spread, spread));
            }
        }
    }
    /// The slowest and the fastest link that would explain it.
    fn verdict(&self) -> Option<(u64, u64)> {
        let all: f64 = self.slopes.iter().map(|s| s.1).sum();
        // Too few to say how much they differ. A whole new screen is long
        // enough all the same to stand out from the variation there was.
        let few = self.slopes.len() < 8;
        if self.slopes.is_empty() || few && 6. * self.vary > 0.5 * all.sqrt() {
            return None;
        }
        let mean = self.slopes.iter().map(|s| s.0 * s.1).sum::<f64>() / all;
        let off = self.slopes.iter().map(|s| ((s.0 - mean) * s.1).powi(2)).sum::<f64>();
        let give = if few { 6. * self.vary / all.sqrt() } else { 3. * off.sqrt() / all };
        let rate = |slope: f64| (self.pace as f64 / (1. + slope.max(0.))) as u64;
        Some((rate(mean + give), rate(mean - give)))
    }
}

/// Packets that all came late, since the last one on time. Jitter and pauses
/// let some through on time. A queue that stands, or grows by too little a
/// picture to be seen in one, lets none. It also closes the gaps between the
/// pictures: a route that got longer keeps them.
#[derive(Default)]
struct Standing {
    /// When the first was sent and arrived, and the same for the last.
    first: (u64, u64),
    last: (u64, u64),
    /// Of those after the first.
    bytes: u64,
    packets: u32,
    /// The bytes and packets until halfway, and when that one arrived.
    half: (u64, u32, u64),
    /// The pauses between pictures, as sent and as they arrived.
    pauses: (u64, u64),
}

/// What arrived since the link last had nothing to do. For as long as every
/// packet comes late, one waits behind the other, and the link carried what came
/// in that time. That holds for a radio that hands packets on in groups too,
/// where the distance between two of them shows only how fast one group is.
#[derive(Default)]
struct Busy {
    /// When the first late packet arrived, and when the last was sent and came.
    since: u64,
    last: (u64, u64),
    bytes: u64,
    packets: u32,
    /// The rates of the last two stretches of 40 ms, and when this one began
    /// and the bytes until then. The link may have become slower meanwhile. A
    /// pause makes one of them slow, a slower link both.
    lately: [u64; 2],
    mark: (u64, u64),
    /// The pauses between pictures, as sent and as they arrived.
    pauses: (u64, u64),
}

impl Busy {
    fn add(&mut self, packet: Stamp, rx: u64, lag: u64) {
        if lag < PAUSE || self.since == 0 {
            // From the first late one on: a pause may have come before it.
            let since = if lag < PAUSE { 0 } else { rx };
            *self = Self { since, last: (packet.sent, rx), mark: (rx, 0), ..Default::default() };
            return;
        }
        let gap = packet.sent.saturating_sub(self.last.0);
        if gap > 4 * MS {
            self.pauses.0 += gap;
            self.pauses.1 += rx.saturating_sub(self.last.1);
        }
        self.last = (packet.sent.max(self.last.0), rx.max(self.last.1));
        self.bytes += packet.bytes;
        self.packets += 1;
        let (since, bytes) = self.mark;
        if rx > since + 40 * MS {
            let rate = ((self.bytes - bytes) * SECOND / (rx - since)).max(FLOOR);
            self.lately = [self.lately[1], rate];
            self.mark = (rx, self.bytes);
        }
    }
    /// The link's rate, once that shows. A route that got longer keeps the
    /// pauses between the pictures, a queue closes them.
    fn rate(&self) -> Option<u64> {
        let took = self.last.1.saturating_sub(self.since);
        (took >= 30 * MS && self.packets >= 10 && self.pauses.1 * 2 <= self.pauses.0)
            .then(|| match self.lately {
                [0, _] => (self.bytes * SECOND / took).max(FLOOR),
                [a, b] => a.max(b),
            })
    }
}

/// A cut for a train that may only have waited for a pause of the radio. What
/// was on its way by then tells.
struct Doubt {
    from: u64,
    to: u64,
    /// How long the queue would be by now at the lower rate.
    queue: u64,
    /// The queue at the cut, and how long that packet took by both clocks.
    first: (u64, i128),
    sent: u64,
    until: u64,
}

/// A deep cut, and what has come since of the queue behind it.
struct Undo {
    from: u64,
    /// When the first and the last late packet came, and the bytes after the first.
    first: u64,
    last: u64,
    bytes: u64,
    /// The bytes since the last wait of more than 5 ms, and when that began.
    end: (u64, u64),
}

/// A slow, late train whose cut waits for a packet sent after it.
struct Suspect {
    sent: u64,
    /// Packets read together with it get later by less and less, as after a
    /// pause. When so long a queue may stand, the next read tells.
    rx: u64,
    late: u64,
    to: u64,
    cause: &'static str,
}

/// How much of the link the pictures take. Encoders stay below what they are
/// told, some by a fifth. While no queue shows it, they are told more.
#[derive(Default)]
struct Fill {
    since: u64,
    bytes: u64,
    /// The longest queue meanwhile.
    late: u64,
    /// Per cent of the link on top of the usual share.
    more: u64,
}

/// The longest queue that a radio's short wait leaves.
const PAUSE: u64 = 10 * MS;
const GROUP: usize = 5;
/// A queue that people notice in every picture.
const LONG: u64 = 60 * MS;

impl Delay {
    fn observe(&mut self, sent: u64, offset: i128, gradient: i128) -> bool {
        while self
            .minima
            .front()
            .is_some_and(|&(at, _)| sent.saturating_sub(at) >= 10 * SECOND)
        {
            self.minima.pop_front();
        }
        if self.minima.is_empty() {
            self.rising = 0;
            self.queue = 0;
        }
        while self
            .minima
            .back()
            .is_some_and(|&(_, value)| value >= offset)
        {
            self.minima.pop_back();
        }
        self.minima.push_back((sent, offset));
        let queue = (offset - self.minima[0].1).min(SECOND as i128) as u64;
        if queue > self.queue + MS && gradient > 0 {
            self.rising = self.rising.saturating_add(1);
        } else {
            self.rising = 0;
            self.jitter = (7 * self.jitter + self.queue.abs_diff(queue).min(50 * MS)) / 8;
        }
        self.queue = queue;
        self.rising >= 3 && queue > self.threshold()
    }

    /// How much later than the recent minimum a packet arrived.
    fn lag(&self, offset: i128) -> u64 {
        let base = self.minima.front().map_or(offset, |m| m.1);
        (offset - base).clamp(0, SECOND as i128) as u64
    }

    fn threshold(&self) -> u64 {
        (4 * self.jitter).max(18 * MS)
    }
}

/// One capacity decrease and the evidence behind it, for session logs.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cut {
    pub at: u64,
    pub cause: &'static str,
    pub from: u64,
    pub to: u64,
    pub measured: u64,
    pub receive_span: u64,
    pub send_span: u64,
    pub queue: u64,
    pub jitter: u64,
    pub lost: u32,
    pub packets: u32,
}

// A round ends at the first packet sent after feedback for its first
// packet. Count original fragments once at cumulative retirement, after
// parity and selective repair. Measure service on busy intervals only.
#[derive(Default)]
struct Round {
    end: u64,
    packets: u32,
    lost: u32,
    bytes: u64,
    elapsed: u64,
    offered: u64,
    /// The longest wait for one packet, and that packet's bytes.
    longest: (u64, u64),
    /// The packets since then, their bytes and the time they took.
    after: (u32, u64, u64),
    /// Send time and lag of the last packet timed.
    sent: u64,
    late: u64,
}

impl Round {
    /// The rate when packets take longer to arrive than they were sent.
    fn rate(&self) -> Option<u64> {
        (self.elapsed > self.offered + 5 * MS).then(|| self.bytes * SECOND / self.elapsed)
    }

    /// The same without the longest wait, if that was a pause. A slow link
    /// makes every packet wait about as long for its size, and a pause holds
    /// one up far longer than the others: its length says nothing about the
    /// link. The packets after it count alone if they were slower: the link may
    /// have changed.
    fn steady(&self) -> Option<u64> {
        let (wait, bytes) = self.longest;
        let (rest, others) = (self.elapsed - wait, self.bytes - bytes);
        if others * wait <= 4 * bytes * rest {
            return self.rate();
        }
        let mut rate = others * SECOND / rest.max(1);
        let (packets, bytes, took) = self.after;
        if packets >= 2 {
            rate = rate.min(bytes * SECOND / took.max(1));
        }
        (rest > self.offered + 5 * MS).then_some(rate)
    }
}

/// Packets sent close together that all arrived on time.
#[derive(Default)]
struct OnTime {
    /// When the first arrived, and when the last was sent.
    start: u64,
    sent: u64,
    packets: u32,
    /// Of those after the first.
    bytes: u64,
}

// A flat-delay policer can only be distinguished from wireless loss by
// varying the offered load. Compare goodput before and after a 20% trial.
#[derive(Default)]
struct Loss {
    packets: u32,
    missing: u32,
    heavy: u8,
    trial: u64,
    retry: u64,
    /// Lost of a million, usually, without a full queue or a faster pace.
    usual: u64,
    /// `Gap::full` when the count began.
    full: u32,
}

/// Single losses, at any pace, which is what a spare packet makes up for.
/// `Loss::usual` needs a pace near the link's, and also counts what goes missing
/// in a row, as when a queue overflows or a radio is gone for a moment.
#[derive(Default)]
struct Flat {
    packets: u32,
    missing: u32,
    /// The packet that was lost last. What spares made up for in one picture is
    /// settled all at once, so counting the packets between says nothing.
    last: u32,
    full: u32,
    counts: u64,
    ppm: u64,
}
impl Flat {
    fn receipt(&mut self, seq: u32, lost: bool, full: u32) {
        self.packets += 1;
        if lost {
            self.missing += u32::from((seq.wrapping_sub(self.last) as i32).unsigned_abs() > 8);
            self.last = seq;
        }
        if self.packets == 64 {
            if full == self.full {
                self.counts = (self.counts + 1).clamp(4, 12);
                let ppm = u64::from(self.missing) * 1_000_000 / 64;
                self.ppm = (self.ppm * (self.counts - 1) + ppm) / self.counts;
            }
            (self.packets, self.missing, self.full) = (0, 0, full);
        }
    }
}

/// The newest packet that arrived and how late the last ones were, how late any was lately,
/// and the packet after the last gap that a full queue made.
#[derive(Default)]
struct Gap {
    seq: u32,
    sent: u64,
    late: [u64; 4],
    most: u64,
    full: u32,
}

// On reordering, an ACK often retires packets before their individual
// reports arrive. Count new cumulative progress once, excluding retries.
// Use the outer span of the original sends and receiver reports. This
// coarser observation can raise the estimate but never declare congestion.
#[derive(Default)]
struct Spread {
    sent: u64,
    last: u64,
    first_rx: u64,
    last_rx: u64,
    bytes: u64,
}

impl Spread {
    fn observe(&mut self, p: Stamp, rx: u64, least: u64) -> Option<u64> {
        if self.bytes == 0 || p.sent > self.last + 100 * MS {
            *self = Self {
                sent: p.sent,
                first_rx: rx,
                ..Self::default()
            };
        }
        self.sent = self.sent.min(p.sent);
        self.last = self.last.max(p.sent);
        self.first_rx = self.first_rx.min(rx);
        self.last_rx = self.last_rx.max(rx);
        self.bytes += p.bytes;
        if self.bytes < least * PACKET {
            return None;
        }
        let batch = std::mem::take(self);
        let send = batch.last - batch.sent;
        let receive = batch.last_rx - batch.first_rx;
        if receive < send / 3 || receive < 100_000 || send == 0 {
            return None;
        }
        Some((batch.bytes - PACKET) * SECOND / send.max(receive))
    }
}

/// What was sent lately, repairs too: how much of it came, and how much had to be
/// sent again. When a link falls to a fraction, its short queue drops nearly
/// everything. No train arrives whole then, and nothing else shows its rate.
#[derive(Default)]
struct Thin {
    came: u32,
    gone: u32,
    steps: std::collections::VecDeque<(u64, u32, u32)>,
}
impl Thin {
    /// Packets in a second, if for 200 ms only a third or less came. In a pause
    /// of the radio nothing comes at all, and after it everything.
    fn rate(&mut self, now: u64, came: u32) -> Option<u64> {
        self.came += came;
        self.steps.push_back((now, self.came, self.gone));
        while self.steps.get(1).is_some_and(|s| s.0 + 200 * MS <= now) {
            self.steps.pop_front();
        }
        let first = *self.steps.front()?;
        if first.0 + 200 * MS > now || first.0 + 300 * MS < now {
            return None;
        }
        let middle = *self.steps.iter().rev().find(|s| s.0 + 100 * MS <= now)?;
        let all = |a: (u64, u32, u32), b: (u64, u32, u32)| (b.1 - a.1, b.2 - a.2);
        let thin = |(came, gone): (u32, u32)| came >= 2 && gone >= 2 * came + 4;
        let last = (now, self.came, self.gone);
        (thin(all(first, middle)) && thin(all(middle, last)))
            .then(|| u64::from(self.came - first.1) * SECOND / (now - first.0))
    }
}

/// What came at once after a pause of the radio.
#[derive(Default)]
struct Held {
    first: u64,
    last: u64,
    packets: u32,
    bytes: u64,
    /// When they last raised the rate, how often that led to a cut, and until when
    /// they may not do it again.
    raised: u64,
    failed: u32,
    next: u64,
}

/// Repairs sent close together, to see how soon they arrive.
#[derive(Default)]
struct Group {
    left: usize,
    seqs: Vec<u32>,
    bytes: u64,
    start: u64,
    last: u64,
    /// When they would have gone out at the rate.
    paid: u64,
    next: u64,
    failed: u32,
}

pub struct Controller {
    /// The next packets repeat a still screen. They may show that the link is
    /// faster, but nobody waits for them: a failed probe must not make the
    /// next real change wait longer for its own.
    pub spare: bool,
    pub due: u64,
    pub rtt: u64,
    pub min_rtt: u64,
    pub samples: u32,
    pub cap: u64,
    /// The viewer keeps spare packets until their group is there.
    pub spares: bool,
    pub capacity: u64,
    pub delivered: u64,
    /// Recent decreases, drained by the session log.
    pub cuts: Vec<Cut>,
    // Spans of the last loaded train, for Cut records.
    spans: (u64, u64),
    prior: u64,
    /// What `prior` was before packets went unanswered.
    guess: u64,
    thin: Thin,
    group: Group,
    lump: Held,
    /// The shortest round trip of all. `min_rtt` forgets, and then holds a queue.
    nearest: u64,
    startup_packets: u8,
    quantum_end: u64,
    quantum_left: u8,
    high_water: u64,
    /// When the rate last fell to a quarter or less at once.
    deep_cut: u64,
    shifts: u8,
    train: Train,
    next_seq: u32,
    pub first_seq: u32,
    /// Padding trains since one last found a faster link, and the last packet.
    pub padded: u8,
    padded_at: u64,
    /// The link carried the last test as fast as it was sent, and how many of
    /// those in a row still showed no faster link.
    fill: Fill,
    kept_up: bool,
    unclear: u32,
    delay: Delay,
    /// The way back: how long receipts take, and the longest one lately was
    /// held beyond the usual, and when.
    back: Delay,
    /// The same for each packet's way there, whatever it says about the rate.
    there: Delay,
    run: Run,
    known: Option<u64>,
    /// How much later than the quickest packets the others usually come.
    vary: u64,
    /// By how much its lag differs from that of the packet before, on average,
    /// and that packet's. A longer route changes it once, a radio all the time.
    uneven: u64,
    before: u64,
    /// Packets in the pictures lately, times eight.
    usual: u64,
    /// How fast a few packets came together on a path that varies: up to
    /// where to look for a faster link.
    hint: u64,
    /// When the last packet of a picture went, and whether the next ones come after a pause.
    last: u64,
    rested: bool,
    busy: Busy,
    flat: Flat,
    long: Long,
    /// The same at the pace the link is thought to have, for one that became slower.
    watch: Long,
    standing: Standing,
    /// When all that was sent is paid for at the user's limit.
    pub(crate) paid: u64,
    /// The most that runs proved since the last round.
    proved: u64,
    /// Cut, and not yet tested at double the rate since.
    again: bool,
    held: u64,
    held_at: u64,
    loss: Loss,
    peaks: [u64; 10],
    /// The rates of the last two groups of four.
    groups: [u64; 2],
    rounds: u32,
    verified: Option<u64>,
    round_after: u64,
    drain_until: u64,
    /// Until then at half the rate.
    deep_until: u64,
    probe_at: u64,
    probe_count: u8,
    stalls: u8,
    /// Tests of a faster pace since the last one with a result. Where packets
    /// overtake each other a short one has none.
    asked: u8,
    cooldown: u64,
    shortage: u8,
    round: Round,
    // A conservative rate for new pictures, independent of capacity.
    recent: Option<(u64, u64)>,
    /// Since when no packet has waited, or since `recent` was last raised.
    calm: u64,
    /// When the last packet that waited was sent.
    waited: u64,
    prompt: OnTime,
    /// When the newest packet that showed a fast link was sent.
    clear: u64,
    probe_bytes: u64,
    compensate_until: u64,
    pub(crate) reorder: u64,
    /// When a packet last arrived after a later one.
    pub(crate) reordered: u64,
    spread: Spread,
    gap: Gap,
    suspect: Option<Suspect>,
    doubt: Option<Doubt>,
    undo: Option<Undo>,
    undone: u64,
    /// The first packet sent after a cut that was still late, and how late.
    drained: Option<(u64, u64)>,
    /// Send time that began the round trip now arriving, its bytes and the last one's.
    trip: (u64, u64, u64),
}
impl Default for Controller {
    fn default() -> Self {
        Self {
            due: 0,
            rtt: 100 * MS,
            min_rtt: NONE,
            samples: 0,
            cap: 0,
            spares: false,
            capacity: 0,
            delivered: 0,
            prior: COLD,
            guess: COLD,
            thin: Thin::default(),
            group: Group::default(),
            lump: Held::default(),
            nearest: NONE,
            startup_packets: 0,
            quantum_end: 0,
            quantum_left: 0,
            high_water: 0,
            deep_cut: 0,
            shifts: 0,
            train: Train::default(),
            next_seq: 0,
            first_seq: 0,
            padded: 0,
            padded_at: 0,
            kept_up: false,
            unclear: 0,
            delay: Delay::default(),
            back: Delay::default(),
            there: Delay::default(),
            run: Run::default(),
            known: None,
            vary: 0,
            usual: 80,
            fill: Fill::default(),
            uneven: 0,
            before: 0,
            hint: 0,
            last: 0,
            rested: false,
            busy: Busy::default(),
            flat: Flat::default(),
            long: Long::default(),
            watch: Long::default(),
            standing: Standing::default(),
            paid: 0,
            proved: 0,
            again: true,
            held: 0,
            held_at: 0,
            loss: Loss::default(),
            peaks: [0; 10],
            groups: [0; 2],
            rounds: 0,
            verified: None,
            round_after: 0,
            drain_until: 0,
            deep_until: 0,
            probe_at: 0,
            probe_count: 0,
            stalls: 0,
            asked: 0,
            cooldown: 2 * SECOND,
            shortage: 0,
            round: Round::default(),
            recent: None,
            calm: 0,
            waited: 0,
            prompt: OnTime::default(),
            clear: 0,
            probe_bytes: 0,
            compensate_until: 0,
            reorder: 0,
            reordered: 0,
            cuts: Vec::new(),
            spans: (0, 0),
            spread: Spread::default(),
            gap: Gap::default(),
            suspect: None,
            doubt: None,
            undo: None,
            undone: 0,
            drained: None,
            spare: false,
            trip: (0, 0, 0),
        }
    }
}

impl Controller {
    pub fn reset(&mut self, seq: u32, previous: u64) {
        let guess = if previous == 0 {
            COLD
        } else {
            previous.max(FLOOR) / 10 * 7
        };
        *self = Self {
            cap: self.cap,
            spares: self.spares,
            paid: self.paid,
            next_seq: seq,
            first_seq: seq,
            high_water: previous,
            prior: guess,
            guess,
            ..Self::default()
        };
    }

    pub fn stable_rate(&self) -> Option<(u64, u64)> {
        (self.rounds >= 3 && self.shortage == 0 && self.min_rtt != NONE)
            .then_some((self.capacity, self.min_rtt))
    }

    fn capped(&self, rate: u64) -> u64 {
        if self.cap == 0 {
            rate
        } else {
            rate.min(self.cap)
        }
    }

    // No unverified history can buy a large first picture or flight.
    /// Forward delay minima show a standing queue beyond the path's jitter.
    fn queue_building(&self) -> bool {
        self.delay.queue > (2 * self.delay.jitter).max(2 * MS)
    }

    /// What the link carries, whatever the user's limit.
    fn link(&self) -> u64 {
        if self.capacity == 0 {
            self.prior.min(COLD)
        } else {
            self.capacity
        }
    }

    pub fn usable_capacity(&self) -> u64 {
        self.capped(self.link())
    }

    /// How many spare packets to send for a million of a picture's: nearly one
    /// for five where 3% are lost and a repair takes 80 ms, and fewer the less
    /// is lost and the sooner a repair is there. One for ten left a delay of 150
    /// ms there, one for six 80: each loss it can't make up for also holds up the
    /// next five pictures. At 3% every fifth loss comes too soon after another to
    /// count.
    pub fn spare_ppm(&self) -> u64 {
        if !self.spares || self.samples == 0 {
            return 0;
        }
        (self.flat.ppm * (self.min_rtt / MS).min(1000) * 24 / 250).min(200_000)
    }

    /// A packet is off the list, and whether its first copy never came.
    pub fn settled(&mut self, seq: u32, lost: bool) {
        self.flat.receipt(seq, lost, self.gap.full);
    }

    #[cfg(test)]
    pub fn lossy(&mut self, ppm: u64, rtt: u64) {
        (self.flat.ppm, self.min_rtt, self.samples) = (ppm, rtt, self.samples.max(9));
        self.spares = true;
    }

    /// For a viewer that uses a spare only at the right moment.
    pub fn parity_span(loss_ppm: u64) -> Option<usize> {
        (loss_ppm >= 10_000).then(|| (1_000_000 / loss_ppm).clamp(8, 32) as usize)
    }

    pub fn budget(&self, loss_ppm: u64) -> u64 {
        self.payload(self.usable_capacity(), loss_ppm)
    }

    pub fn picture_budget(&self, loss_ppm: u64) -> u64 {
        let link = if self.capacity == 0 {
            self.usable_capacity().min(10 * PACKET * 9)
        } else {
            self.capacity
        };
        self.payload(link, loss_ppm)
    }

    fn payload(&self, link: u64, loss_ppm: u64) -> u64 {
        let share = if self.loss.trial > 0 { 80 } else { 85 + self.fill.more };
        let gross = self.capped(link * share / 100);
        if self.spares {
            // The second copies of the first and last packet, too.
            let spare = 1_000_000 + self.spare_ppm() * 3 / 2;
            return gross * 1_000_000 / spare * (MAX as u64 - 13) / PACKET;
        }
        let payload = gross * (MAX as u64 - 13) / PACKET;
        Self::parity_span(loss_ppm).map_or(payload, |n| payload * n as u64 / (n + 1) as u64)
    }

    // Price a new video dependency independently of remembered capacity.
    // A short burst may reveal slow service without enough evidence to
    // change the pacer. Retire the temporary limit on fresh delivery.
    pub fn admission(&self, now: u64, oldest: Option<u64>, outstanding: u64) -> Option<usize> {
        // A packet still missing when later ones have shown a fast link was
        // lost. It does not wait in a queue.
        let age = oldest.map_or(0, |t| now.saturating_sub(t.max(self.clear)));
        let late = age.saturating_sub(self.min_rtt.min(250 * MS) + self.reorder);
        let recent = self
            .recent
            .filter(|&(at, _)| now.saturating_sub(at) < 2 * SECOND);
        let rate = if let Some((_, rate)) = recent {
            rate.min(self.usable_capacity())
        } else if late > 150 * MS && outstanding >= 4 * PACKET {
            self.usable_capacity().min(10 * PACKET * 6)
        } else {
            return None;
        };
        // Spend at most half a second including older dependencies.
        // Keep enough credit for a small prediction to make progress.
        let remaining = (500 * MS).saturating_sub(late);
        let room = (rate * remaining / SECOND).saturating_sub(outstanding);
        // With room for the largest picture there is nothing to limit. One
        // wait on a fast link still measures several megabits a second.
        (room < 256_000).then_some(room.max(8_192) as usize)
    }

    /// The round trip at its best in the last 10 s: the quickest way there and
    /// the quickest way back. `min_rtt` follows a wait of a few receipts.
    fn path(&self) -> u64 {
        match (self.delay.minima.front(), self.back.minima.front()) {
            (Some(there), Some(back)) => (there.1 + back.1).clamp(1, self.min_rtt as i128) as u64,
            _ => self.min_rtt,
        }
    }

    /// Whether a picture may carry exact text as well. While receipts come on
    /// time, what is under way may fill the path at its best and one small
    /// update more. When one is late the link may have slowed down, and only
    /// the update is left. A radio that holds packets back has little under way.
    pub fn text_burst(&self, now: u64, oldest: Option<u64>, outstanding: u64) -> bool {
        const UPDATE: u64 = 64 * 1024;
        // Until the first receipt the quickest round trip is unknown.
        let path = self.path().min(self.rtt);
        let full = if oldest.is_none_or(|t| now.saturating_sub(t) <= path + 10 * MS) {
            path.saturating_mul(self.usable_capacity()) / SECOND
        } else {
            0
        };
        self.capacity != 0 && self.reorder == 0 && outstanding <= full + UPDATE
    }

    pub fn queued(&self, t: u64) -> bool {
        t < self.drain_until || self.delay.rising > 0 && self.delay.queue > self.delay.threshold()
    }

    pub fn window(&self) -> u32 {
        if self.capacity == 0 && self.reorder == 0 {
            return 10;
        }
        let wait = self.min_rtt.min(250 * MS) + self.reorder + self.held.max(15 * MS);
        // The owner's limit says nothing about what may be on its way.
        let flight = self.link() * wait / SECOND;
        (flight.div_ceil(PACKET) as u32).clamp(6, MAX_WINDOW)
    }

    fn stale(&self, t: u64) -> bool {
        self.verified
            .is_some_and(|at| t.saturating_sub(at) >= SECOND)
    }

    // For a rate that pictures have not measured: they are too small, or there
    // are none. Padding has no dependency sequence, no repair, and may only
    // provide a higher lower bound.
    pub fn padding_at(&self) -> u64 {
        // An answer came, but no picture was large enough to measure with.
        // They stay small until something does.
        let unknown = self.capacity == 0 && self.samples > 0;
        let rate = if self.capacity == 0 { self.prior } else { self.capacity };
        if !unknown && rate >= if self.padded == 0 { ENOUGH } else { COLD }
            || self.capped(rate * 2) <= rate
        {
            return NONE;
        }
        // A low first rate may be only how fast a few small pictures were
        // sent. Test it at once. Each failed test doubles the wait, so that a
        // link that really is slow is left alone.
        let wait = if self.padded == 0 && (unknown || rate < COLD) {
            0
        } else if unknown {
            // Its answer got lost. Pictures stay small until one comes.
            SECOND << (self.padded - 1).min(20)
        } else {
            (11 * SECOND) << self.padded.min(20)
        };
        let due = self.verified
            .or(unknown.then_some(0))
            .map_or(NONE, |at| at.max(self.padded_at) + wait);
        // One that failed while a radio was slow says nothing about the link after
        // that. Once nothing waits the next comes soon, and each that fails doubles
        // the wait.
        if self.slowed() {
            due.min(self.padded_at.max(self.waited) + ((100 * MS) << self.padded.min(20)))
        } else {
            due
        }
    }

    /// A radio's bad moment left a rate far below what the link did before. Pictures
    /// are then too small to measure with, and follow each other without a break.
    pub fn slowed(&self) -> bool {
        self.capacity != 0 && self.capacity < COLD && self.waited > 0 && self.high_water >= self.capacity * 4
    }

    /// The rate for a train of padding that starts now.
    pub fn padding(&mut self, t: u64) -> u64 {
        self.padded_at = t;
        self.padded = self.padded.saturating_add(1);
        self.capped(if self.kept_up || self.slowed() && t > self.waited + 100 * MS {
            // A test is ten packets at any rate. The faster they go, the less
            // a busy computer's delays hide, and the less it holds up a picture.
            ENOUGH
        } else if self.capacity == 0 {
            self.prior
        } else {
            (self.capacity * 2).min(ENOUGH)
        })
    }

    /// How long to wait for a packet that others have passed. One that is only
    /// late can take all of the lateness seen so far on top of the round trip.
    /// Repairing it any sooner spends the link twice and counts as a loss that
    /// never was.
    pub fn reorder_wait(&self) -> u64 {
        if self.reorder == 0 {
            0
        } else {
            self.rtt + self.reorder
        }
    }

    /// `sent` and `seen` are the bytes behind each span, with any pictures that
    /// went between the padding. `took` runs from the first packet to the answer.
    pub fn padding_result(&mut self, offered: u64, sent: (u64, u64), seen: (u64, u64), took: u64) {
        self.arrived(offered, sent, seen, took, self.min_rtt);
    }

    fn arrived(&mut self, offered: u64, sent: (u64, u64), seen: (u64, u64), took: u64, rtt: u64) {
        // All of it arrived within this time, however late a busy computer
        // sent or read it. The smallest round trip so far may still hold a
        // queue, so the spans bound it too.
        let within = took.saturating_sub(rtt).max(sent.1).max(seen.1).max(100_000);
        let mut sample = seen.0 * SECOND / within;
        if sent.1 > 0 && seen.1 >= 100_000 && seen.1 >= sent.1 / 3 {
            sample = sample.max((sent.0 * SECOND / sent.1).min(seen.0 * SECOND / seen.1));
        }
        sample = sample.min(offered).max(FLOOR);
        self.delivered = sample;
        // Give or take what round trips vary by.
        self.kept_up = within <= sent.1 * 6 / 5 + 2 * self.rtt.saturating_sub(self.min_rtt).max(MS);
        if sample * 5 >= self.capacity * 6 {
            // Faster than thought, and perhaps faster still.
            self.verified.get_or_insert(self.padded_at);
            (self.padded, self.padded_at, self.unclear) = (0, 0, 0);
        } else if self.kept_up {
            // A busy computer sent it no faster than that, which says nothing
            // against the link. Try again soon.
            self.padded = 0;
            self.padded_at += (5 * took) << self.unclear.min(10);
            self.unclear += 1;
        }
        self.capacity = self.capacity.max(sample);
    }

    pub fn recovering(&self) -> bool {
        self.capacity > 0
            && self.capacity < COLD / 4
            && self.high_water >= self.link() * 4
    }

    /// Up to where to look for a faster link. Pictures take less than their
    /// share of it, so a limit the user set needs more to be used.
    fn goal(&self) -> u64 {
        let least = if self.rested { AHEAD } else { ENOUGH };
        least.max(self.cap * 5 / 4).max(self.hint)
    }

    fn pace(&self, t: u64) -> u64 {
        let service = self.link();
        if t < self.drain_until.max(self.compensate_until) {
            // A quarter less takes four times as long as the queue is.
            let share = if t < self.deep_until { 2 } else { 3 };
            return (service * share / 4).max(1);
        }
        if self.loss.trial > 0 {
            return (service * 4 / 5).max(1);
        }
        if self.capacity == 0 {
            return self.prior;
        }
        if self.long.pace > 0 {
            return self.long.pace;
        }
        // No speculative growth above the goal. A useful burst may
        // revalidate a higher rate this path demonstrated previously.
        if service < self.goal().max(self.high_water)
            && (t >= self.probe_at || t.saturating_sub(self.due) >= SECOND && self.stale(t))
        {
            if self.recovering() {
                return self.high_water.min(COLD);
            }
            let fast = self.stalls < 3 || self.stale(t);
            let target = if fast { service * 2 } else { service * 5 / 4 };
            // Step a little past the limit. A train is never measured faster
            // than its pace, so one paced at the limit stays just below it.
            return target.min((self.goal() * 5 / 4).max(self.high_water));
        }
        service
    }

    /// A repair goes out and `more` wait. After a bad moment there may be nothing
    /// else for seconds, and at the rate the link had then they can't show that it's
    /// fast again. So a few go close together, and the next ones wait until those are
    /// paid for: on the whole no more is sent. If they are there sooner, it's faster.
    pub fn repaired(&mut self, t: u64, n: usize, seq: u32, more: usize) {
        let bytes = n as u64 + OVERHEAD;
        let g = &mut self.group;
        if g.seqs.is_empty()
            && more + 1 >= GROUP
            && (1..COLD / 2).contains(&self.capacity)
            && self.high_water >= 4 * self.capacity
            && t >= self.drain_until.max(g.next)
        {
            (g.left, g.start, g.bytes) = (GROUP, t, 0);
        }
        if g.left == 0 {
            return self.sent(t, n);
        }
        g.left -= 1;
        g.bytes += bytes;
        g.seqs.push(seq);
        (g.last, g.paid) = (t, g.start + g.bytes * SECOND / self.capacity);
        self.due = if g.left > 0 { t + bytes * SECOND / COLD } else { g.paid };
        self.spend(t, bytes);
    }

    /// What was on its way is given up.
    pub fn ungroup(&mut self) {
        self.group = Group { next: self.group.next, failed: self.group.failed, ..Default::default() };
    }

    /// Whether such a group is there by now, as `there` tells for each packet.
    pub fn regrouped(&mut self, now: u64, there: impl Fn(u32) -> bool) {
        let g = &mut self.group;
        if g.seqs.is_empty() {
            return;
        }
        if g.left == 0 && g.seqs.iter().all(|&seq| there(seq)) {
            let (before, start, bytes, span) = (self.capacity, g.start, g.bytes, g.last - g.start);
            *g = Group::default();
            self.padded_at = start;
            self.arrived(COLD, (bytes, span), (bytes, 0), now - start, self.nearest);
            if self.capacity * 5 >= before * 6 {
                (self.due, self.probe_at, self.stalls) = (now, now, 0);
            }
        } else if now > g.paid + self.rtt {
            // Some were lost again. A short queue can't take so many at once.
            let failed = (g.failed + 1).min(6);
            *g = Group { failed, next: now + (100 * MS << failed), ..Default::default() };
        }
    }

    pub fn sent(&mut self, t: u64, n: usize) {
        self.schedule(t, n, self.pace(t).min(self.link()));
        self.spend(t, n as u64 + OVERHEAD);
    }

    fn schedule(&mut self, t: u64, n: usize, pace: u64) {
        // Keep phase through a delayed wakeup, never bank idle credit.
        let credit = (5 * MS).min(PACKET * SECOND / pace);
        let start = if self.capacity == 0 || t > self.due.saturating_add(credit) {
            t
        } else {
            self.due
        };
        self.due = start + ((n as u64 + OVERHEAD) * SECOND).div_ceil(pace);
    }

    /// A limit the user set holds for the mean, not for each packet: a picture
    /// goes out as fast as the link carries it and the next ones wait until it's
    /// paid for. At the limit's own pace it would arrive up to a picture later,
    /// and nothing would ever show how fast the link is.
    fn spend(&mut self, t: u64, n: u64) {
        if self.cap != 0 {
            self.paid = self.paid.max(t) + (n * SECOND).div_ceil(self.cap);
            self.due = self.due.max(self.paid.saturating_sub(ADVANCE));
        }
    }

    /// How far pictures are ahead of the user's limit, in percent of the most.
    pub fn lead(&self, now: u64) -> usize {
        (self.paid.saturating_sub(now).min(ADVANCE) * 100 / ADVANCE) as usize
    }

    /// Bytes that may go beside a picture on credit: what is still there when a
    /// third of the lead over the user's limit is used, as fast as the link is.
    /// The page that has come to rest is exact sooner, for the same data.
    pub fn credit(&self, now: u64) -> usize {
        if self.cap == 0 {
            return 0;
        }
        let free = (now + ADVANCE / 3).saturating_sub(self.paid.max(now));
        (free * self.cap / SECOND).min(self.link() / 80) as usize
    }

    /// `n` bytes of sound, the pointer or control messages went out by
    /// themselves. A limit the user set covers them, so pictures wait for them.
    pub fn beside(&mut self, t: u64, n: u64) {
        self.spend(t, n);
    }

    pub fn send_data(&mut self, t: u64, n: usize, limited: bool) -> Stamp {
        let service = self.link();
        if self.long.pace > 0 && self.long.pace * 8 <= self.capacity * 9 {
            // Something else has shown that speed meanwhile. A test at the
            // speed that is known never ends: it can't show a faster one.
            self.long_result(t, true);
        }
        // A path that varies can't show in one picture that it's faster. On a radio that had
        // just become slower, the search cost drags 7% of their pictures.
        let steady = self.vary.max(self.uneven) < MS / 2;
        self.rested = steady && t > self.last + 100 * MS || self.rested && self.probe_count > 0;
        self.last = t;
        let mut pace = self.pace(t);
        if self.long.pace > 0 && t >= self.long.until {
            // What was sent couldn't tell yet, which says nothing against the
            // link. The older half may be from before it changed.
            let half = self.long.slopes.len() / 2;
            if half == 0 {
                // Nor will it: these pictures are too small. It's the short test's turn.
                (self.long, self.asked) = (Long::default(), 0);
            } else {
                self.long.until = t + 2 * SECOND;
                self.long.slopes.drain(..half);
            }
            pace = self.pace(t);
        }
        if limited && self.probe_count == 0 && self.capacity != 0 && self.long.pace == 0 {
            pace = pace.min(service);
        }
        if pace > service && self.capacity != 0 && self.long.pace == 0 && self.probe_count == 0 {
            let varies = 4 * self.vary > 10.min(self.usual / 8) * PACKET * SECOND / pace;
            if self.asked >= 3 && (varies || self.reorder > 0) || self.stalls >= 1 && self.capacity >= COLD && varies {
                if varies && self.asked >= 3 && self.stalls == 0 {
                    // The faster the test, the fewer pictures it needs to stand
                    // out from the variation, whether the link is fast or not.
                    pace = (pace * 2).min((self.goal() * 5 / 4).max(self.high_water)).max(pace);
                }
                self.long =
                    Long { pace, until: t + 2 * SECOND, vary: self.vary as f64 / 1e6, full: self.gap.full, ..Default::default() };
            }
        }
        if pace > service && self.capacity != 0 && self.long.pace == 0 {
            if self.probe_count == 0 && self.stale(t) {
                self.stalls = 0;
                self.cooldown = 2 * SECOND;
                self.probe_at = t;
            }
            self.probe_count += 1;
            self.probe_bytes += n as u64 + OVERHEAD;
            if limited || self.probe_count >= if self.recovering() { 3 } else { 10 } {
                self.finish_probe(t + (n as u64 + OVERHEAD) * SECOND / pace, pace);
            }
        }
        if self.long.pace > 0 && pace == self.long.pace {
            self.long.sent(t);
        } else if pace == service && self.capacity > COLD {
            if self.watch.pace.abs_diff(pace) > pace / 20 {
                self.watch = Long { pace, until: t + 2 * SECOND, ..Default::default() };
            } else if t >= self.watch.until {
                self.watch.until = t + 2 * SECOND;
                let half = self.watch.slopes.len() / 2;
                self.watch.slopes.drain(..half);
                self.watch.close(64);
            }
            self.watch.sent(t);
        }
        self.schedule(t, n, pace);
        self.fill(t, n as u64 + OVERHEAD);
        // At broadband speeds use a small pacing quantum. Four useful
        // datagrams at socket speed expose serialization on a LAN without
        // increasing the average offered rate. Charge the entire group,
        // including when an application burst ends early.
        if service >= ENOUGH
            && pace == service
            && n == MAX
            && !limited
            && self.reorder == 0
            && self.loss.trial == 0
        {
            if self.quantum_left == 0 || t > self.quantum_end + MS {
                self.quantum_left = 4;
                self.quantum_end = t;
            }
            self.quantum_end += (PACKET * SECOND).div_ceil(pace);
            self.quantum_left -= 1;
            self.due = if self.quantum_left > 0 {
                t + 30_000
            } else {
                self.quantum_end.max(t + 1)
            };
        } else if self.quantum_left != 0 {
            self.due += self.quantum_end.saturating_sub(t);
            self.quantum_left = 0;
        }
        self.spend(t, n as u64 + OVERHEAD);
        if self.capacity == 0 {
            // The first useful flight validates the path. If no usable
            // feedback comes back, never continue at a speculative pace.
            self.startup_packets = self.startup_packets.saturating_add(1);
            if self.startup_packets == 10 {
                self.prior = self.prior.min(10 * PACKET * 10);
            }
        }
        Stamp {
            sent: t,
            bytes: n as u64 + OVERHEAD,
            pace,
            limited,
            spare: self.spare,
        }
    }

    fn fill(&mut self, t: u64, n: u64) {
        const MOST: u64 = 30;
        let took = t.saturating_sub(self.fill.since);
        if took >= 100 * MS {
            let f = &mut self.fill;
            let used = f.bytes * SECOND / took * 100 / self.capacity.max(1);
            f.more = match used {
                60..85 if took < 200 * MS && f.late <= PAUSE => (f.more + 5).min(MOST),
                60..95 => f.more,
                _ => f.more.saturating_sub(5),
            };
            (f.since, f.bytes, f.late) = (t, 0, 0);
        }
        self.fill.bytes += n;
    }

    /// A packet of a test over several pictures arrived.
    fn long_arrival(&mut self, now: u64, packet: Stamp, rx: u64) {
        let offset = rx as i128 - packet.sent as i128;
        let Some(n) = self.long.lines.iter().rposition(|line| line.start <= packet.sent) else { return };
        let line = &mut self.long.lines[n];
        let (first, fresh) = (line.n == 0., line.fresh);
        line.add(packet, offset);
        if first {
            // The last packets of the one before may still come.
            self.long.close(self.long.lines.len() - n + 1);
            // A queue that stands from one picture to the next has to end now.
            let late = self.there.lag(offset) > (4 * self.vary).max(18 * MS);
            self.long.waiting = if !late { 0 } else { self.long.waiting + u8::from(fresh) };
            if self.long.waiting >= 3 {
                return self.long_result(now, false);
            }
            if let Some((least, most)) = self.long.verdict() {
                let half = self.capacity + self.long.pace.saturating_sub(self.capacity) / 2;
                if least >= half {
                    self.capacity = least;
                    self.verified = Some(now);
                    return self.long_result(now, true);
                }
                if most < half {
                    // Not as fast as that, but maybe faster than it was known to be.
                    self.capacity = self.capacity.max(least);
                    return self.long_result(now, false);
                }
            }
        }
    }

    /// Whether many pictures together show that the link became slower. A film or a page
    /// is too small to leave a queue, and none of its pictures alone stands out from the
    /// variation. The next game then began far above what the link still carried.
    fn slower(&mut self, packet: Stamp, rx: u64) -> Option<u64> {
        let watch = &mut self.watch;
        if watch.pace == 0 || packet.pace.abs_diff(watch.pace) > watch.pace / 20 {
            return None;
        }
        let n = watch.lines.iter().rposition(|line| line.start <= packet.sent)?;
        let first = watch.lines[n].n == 0.;
        watch.lines[n].add(packet, rx as i128 - packet.sent as i128);
        if !first {
            return None;
        }
        watch.close(watch.lines.len() - n + 1);
        if watch.slopes.len() < 8 {
            return None;
        }
        watch.verdict().map(|(_, most)| most).filter(|most| *most < self.capacity / 4 * 3)
    }

    fn long_result(&mut self, now: u64, faster: bool) {
        self.long = Long::default();
        if faster {
            (self.stalls, self.cooldown, self.probe_at) = (0, 2 * SECOND, now);
        } else {
            self.asked = 0;
            self.stalls = self.stalls.saturating_add(1);
            self.probe_at = now + self.cooldown;
            self.cooldown = (self.cooldown * 2).min(4 * SECOND);
        }
    }

    fn finish_probe(&mut self, t: u64, pace: u64) {
        let bytes = std::mem::take(&mut self.probe_bytes);
        self.probe_count = 0;
        if bytes > 0 {
            // Spend one cluster duration below unity. Idle time also pays
            // back a burst. Do not charge this pacing debt to the encoder.
            self.compensate_until = t + bytes * SECOND / pace;
            self.asked = self.asked.saturating_add(1);
            self.probe_at = self.compensate_until
                + self
                    .rtt
                    .max(if self.recovering() { 500 * MS } else { 20 * MS });
        }
    }

    pub fn feedback(&mut self, delay: u64) {
        self.nearest = self.nearest.min(delay);
        let delay = delay.clamp(1, 5 * SECOND);
        self.samples = self.samples.saturating_add(1);
        // The path works. Only packets that nobody confirms count against it,
        // and the guess they lowered was no measurement.
        self.startup_packets = 0;
        self.prior = self.prior.max(self.guess);
        if self.samples == 1 || delay < self.min_rtt {
            if self.min_rtt.saturating_sub(delay) > 20 * MS {
                self.delay = Delay::default();
            }
            self.min_rtt = delay;
            self.rtt = delay;
            self.shifts = 0;
        } else {
            self.rtt = (self.rtt * 7 + delay) / 8;
            if delay - self.min_rtt > (self.min_rtt / 2).max(20 * MS) {
                self.shifts += 1;
                if self.shifts >= 3 {
                    self.shifts = 0;
                    // Leave the forward delay's own baseline alone: a queue
                    // looks the same from here. A longer route replaces it
                    // when the old minimum expires.
                    self.min_rtt = delay;
                }
            } else {
                self.shifts = 0;
            }
        }
    }

    // If packet zero arrives late, the receiver may not yet know to
    // report timestamps. The first selective ACKs still bound the
    // time to the far end of the initial flight, including propagation.
    pub fn prefix(&mut self, now: u64, first: u64, bytes: u64) {
        if self.rounds == 0 && bytes >= 4 * PACKET && now > first {
            let pace = (bytes * SECOND / (now - first)).min(COLD);
            if pace > self.capacity && pace > 10 * PACKET * 10 {
                self.capacity = pace;
                self.verified = Some(now);
                self.probe_at = now;
            }
        }
    }

    /// A receipt for packets that arrived up to `rx`. Wi-Fi power saving holds
    /// receipts for up to 100 ms while the way there is clear, and the window
    /// has to last until the next one. A queue on the way there delays the
    /// arrival, not its receipt, so it does not open the window.
    pub fn returned(&mut self, now: u64, rx: u64) {
        let offset = now as i128 - rx as i128;
        self.back.observe(now, offset, 0);
        let held = self.back.lag(offset).min(120 * MS);
        if held >= self.held || now > self.held_at + 2 * SECOND {
            (self.held, self.held_at) = (held, now);
        }
    }

    pub fn progress(&mut self, now: u64, packet: Stamp, rx: u64) {
        // The more packets, the less those that overtake each other add to it. A
        // first guess has to do with fewer, and so does a hint what to test.
        let least = if (1..COLD).contains(&self.capacity) { 16 } else { 8 };
        if (self.reorder > 0 || self.capacity == 0)
            && packet.pace > 0
            && let Some(rate) = self.spread.observe(packet, rx, least)
        {
            let sample = rate.min(packet.pace);
            // A spread containing a repair stall or a camera pause
            // must not establish a tiny first rate on a reordered path.
            if sample > self.capacity.max(COLD) {
                // A few packets that overtake each other show up to twice the
                // rate now and then. The test over several pictures tells.
                self.hint = self.hint.max(sample);
            }
            let sample = sample.min(COLD);
            if sample > self.capacity
                && (self.capacity != 0 || sample * 2 >= self.link())
            {
                self.capacity = sample.max(FLOOR);
                self.verified = Some(now);
                self.probe_at = now;
            }
        }
    }

    pub fn arrival(&mut self, now: u64, seq: u32, packet: Stamp, rx: u64) {
        self.gap(seq, packet, rx);
        if self.reorder > 0 && now > self.reordered + 2 * SECOND {
            self.reorder = 0;
        }
        if self.train.count > 0
            && seq >= self.first_seq
            && packet.sent < self.train.last.sent
            && rx > self.train.end
        {
            // A later packet received earlier establishes genuine forward
            // reordering. A gap alone does not: a lost packet leaves one too.
            // Allow for how much longer this one took, for as long as others
            // keep doing it.
            let late = rx - self.train.end + self.train.last.sent - packet.sent;
            self.reorder = self.reorder.max(late).min(120 * MS);
            self.reordered = now;
            if self.capacity == 0 {
                // The first picture is still in flight. A reordering gap
                // buys time for repairs but cannot validate a low rate.
                self.prior = self
                    .prior
                    .max(4 * PACKET * SECOND / self.rtt.clamp(10 * MS, 120 * MS))
                    .min(COLD);
            }
        }
        if self.long.pace > 0 && packet.pace == self.long.pace {
            self.long_arrival(now, packet, rx);
        }
        if let Some(rate) = self.slower(packet, rx) {
            return self.drain(now, rate, "slopes");
        }
        if seq < self.next_seq || packet.pace == 0 {
            return;
        }
        // Its receipt restores the guess, but only after this.
        self.prior = self.prior.max(self.guess);
        if self
            .suspect
            .as_ref()
            .is_some_and(|s| packet.sent >= s.sent + 200_000 && (s.late < 20 * MS || rx > s.rx + 50_000))
        {
            let s = self.suspect.take().unwrap();
            let lag = self.delay.lag(rx as i128 - packet.sent as i128);
            let gap = packet.sent - s.sent;
            // After a pause the lag falls as fast as time passes. A queue
            // drains slower than that. Past twice the lag neither is left,
            // and a late packet is new evidence, not this train's.
            if gap < 2 * s.late && lag > (s.late - gap / 2).max(MS) {
                let to = match self.busy.rate() {
                    Some(rate) if self.busy.lately[0] > 0 => rate.min(self.capacity * 95 / 100),
                    Some(rate) => rate.min(s.to),
                    None => s.to,
                };
                let from = self.capacity;
                self.drain(now, to, s.cause);
                let offset = rx as i128 - packet.sent as i128;
                let queue = self.there.lag(offset);
                self.doubt = Some(Doubt {
                    from,
                    to,
                    queue,
                    first: (queue, offset),
                    sent: packet.sent,
                    until: packet.sent + SECOND / 2,
                });
                return;
            }
        }
        if let Some(d) = &mut self.doubt {
            // Had the link become that slow, all that was sent since would have
            // made the queue longer. If it hardly grew, that was a pause.
            let drained = d.queue.saturating_sub(packet.sent.saturating_sub(d.sent));
            (d.queue, d.sent) = (drained + packet.bytes * SECOND / d.to.max(1), packet.sent);
            let longer = d.queue as i128 - d.first.0 as i128;
            let is = rx as i128 - packet.sent as i128 - d.first.1;
            if longer > PAUSE as i128 && is * 4 < longer {
                self.capacity = self.capacity.max(d.from);
                self.drain_until = now;
                self.doubt = None;
            } else if packet.sent > d.until || longer > PAUSE as i128 && is * 2 > longer {
                // Late, or it did grow. It empties before the reckoning says so
                // where the link is a little faster than the cut took it for.
                self.doubt = None;
            }
        }
        self.at_least(now, packet, rx);
        if let Some(rate) = self.stands(packet, rx).or_else(|| self.floods(packet, rx)) {
            self.delay.queue = self.delay.queue.max(self.there.lag(rx as i128 - packet.sent as i128));
            // What it carried is known, whatever was sent when.
            self.busy.lately = [0; 2];
            self.drain(now, rate, "standing");
            return;
        }
        // The limit is for a slow link. One packet on time says only that its
        // queue is empty now. Several sent close together, all on time, say
        // that the link is fast, once there is a usual delay to compare with.
        let service = self.link();
        let lag = self.delay.lag(rx as i128 - packet.sent as i128);
        let late = self.delay.minima.is_empty() || lag > (2 * self.delay.jitter).max(2 * MS);
        // The limit itself can make pictures so small that no such run comes. Then it
        // is raised step by step while nothing waits. It stayed for all of its 2 s
        // after a radio's bad moment had passed.
        if lag > PAUSE {
            (self.calm, self.waited) = (packet.sent, packet.sent);
        } else if let Some((at, rate)) = &mut self.recent
            && packet.sent > self.calm.max(*at) + 200 * MS
        {
            *rate = rate.saturating_mul(2);
            self.calm = packet.sent;
        }
        let run = &mut self.prompt;
        let gap = packet.sent.saturating_sub(run.sent);
        if late || run.packets == 0 || gap * service > 4 * packet.bytes * SECOND {
            *run = OnTime { start: rx, sent: packet.sent, packets: u32::from(!late), bytes: 0 };
        } else {
            (run.sent, run.packets) = (packet.sent, run.packets + 1);
            run.bytes += packet.bytes;
            if run.bytes * SECOND * 4 >= service * rx.saturating_sub(run.start) {
                self.recent = None;
                self.clear = packet.sent;
            }
            // Trains too quick to time say so too: slow ones before them were
            // pauses, unless a long queue stood after them. A shaper lets the
            // start of each picture through at once.
            if run.packets >= 4
                && self.delay.queue <= PAUSE
                && run.bytes * SECOND * 4 >= 3 * service * rx.saturating_sub(run.start)
            {
                self.shortage = 0;
            }
        }
        if packet.sent >= self.trip.0 + self.rtt {
            self.trip = (packet.sent, 0, self.trip.1);
        }
        self.trip.1 += packet.bytes;
        let train = &mut self.train;
        let gap = packet.sent.saturating_sub(train.last.sent);
        if seq != self.next_seq
            || train.count == 0
            || train.last.limited
            || packet.pace != train.last.pace
            || rx < train.end
            || gap > (3 * PACKET * SECOND / packet.pace.max(1)).max(2 * MS)
        {
            *train = Train {
                first: packet,
                start: rx,
                ..Default::default()
            };
        }
        self.next_seq = seq.saturating_add(1);
        // Pair each interval with the bytes that actually arrived. Never
        // include a missing datagram, a retry or the silence between bursts.
        if train.count > 0
            && gap > 0
            && self.reorder == 0
            && packet.sent >= self.drain_until
            && packet.pace >= service
            && rx > train.end
            && gap * service <= 2 * train.last.bytes * SECOND
        {
            if train.last.sent >= self.round.end {
                self.round = Round {
                    end: now,
                    ..Default::default()
                };
            }
            let round = &mut self.round;
            round.bytes += packet.bytes;
            round.elapsed += rx - train.end;
            if rx - train.end > round.longest.0 {
                round.longest = (rx - train.end, packet.bytes);
                round.after = (0, 0, 0);
            } else {
                round.after.0 += 1;
                round.after.1 += packet.bytes;
                round.after.2 += rx - train.end;
            }
            round.offered += gap;
            round.sent = packet.sent;
            round.late = lag;
            // One wait alone may be a pause. The next packet tells.
            if late
                && round.bytes > packet.bytes
                && let Some(rate) = round.steady()
                && rate * 4 < service
            {
                self.recent = Some((now, rate.max(FLOOR)));
            }
        }
        if train.count > 0 {
            let mut wait = (rx - train.end, packet.bytes);
            for w in &mut train.waits {
                if wait.0 > w.0 {
                    std::mem::swap(w, &mut wait);
                }
            }
        }
        train.count += 1;
        train.bytes += packet.bytes;
        train.last = packet;
        train.end = rx;
        let receive_span = rx.saturating_sub(train.start);
        let prompt = receive_span < 100_000;
        // A busy sender wakes late and sends at once what was due apart.
        let late = service < ENOUGH && prompt && 3 * PACKET * SECOND / packet.pace > 100_000;
        let quantum = train.count == 4
            && (service >= ENOUGH && packet.pace == service || late && packet.pace >= service)
            && packet.sent.saturating_sub(train.first.sent) <= 100_000;
        let recovery_sample = self.capacity > 0
            && train.count == 3
            && self.high_water >= service * 4
            && packet.pace >= service * 4;
        // At a low rate a whole picture is only a few packets. Without this no
        // picture could show that the link is faster, and it would stay low.
        let short_probe =
            train.count == 3 && packet.limited && (self.capacity == 0 || packet.pace > service);
        if !quantum
            && !recovery_sample
            && !short_probe
            && (train.count < 4 || (train.count < 10 && !packet.limited && receive_span < 6 * MS))
        {
            return;
        }
        let train = std::mem::take(train);
        let send_span = packet.sent.saturating_sub(train.first.sent);
        // Socket write timestamps precede serialization; arrival timestamps
        // follow it. Match the byte boundaries and reject coalesced trains.
        let offset = rx as i128 - packet.sent as i128;
        if prompt && !(quantum && (late || now >= self.probe_at) && self.delay.lag(offset) < MS / 2)
            || receive_span <= send_span / 3
            || send_span == 0
        {
            return;
        }
        self.spans = (receive_span, send_span);
        let offered = (train.bytes - packet.bytes) * SECOND / send_span;
        let measured = offered
            .min((train.bytes - train.first.bytes) * SECOND / receive_span)
            .min(if quantum { offered } else { packet.pace })
            .max(FLOOR);
        // Too quick to time is not a rate: a slower link passes a short
        // burst like this too. On time, it permits a step past what the last
        // round trip delivered, and the delay at that rate decides the next.
        // Never step past what a train can offer, or none could test it.
        let measured = if prompt {
            let trip = self.trip.1.max(self.trip.2) * SECOND / self.rtt.max(MS);
            let step = (trip.min(service) * 3 / 2).min(offered);
            // The first rate is a guess. Until something confirms it, pictures
            // stay too small to deliver more.
            if self.capacity == 0 {
                step.max(service)
            } else if step <= service {
                return;
            } else {
                step
            }
        } else {
            measured
        };
        // A viewer sometimes reads four packets together, and then stamps them
        // closer than the link delivered them. That is one group in thirty or
        // so. Only three in a row show a faster link. Those too quick to time
        // are limited above.
        let measured = if quantum && !prompt {
            let [a, b] = self.groups;
            self.groups = [b, measured];
            let measured = measured.min(a.min(b).max(service));
            // On a radio they are one group, and show how fast that is.
            if self.vary > MS / 2 {
                self.hint = self.hint.max(measured);
                measured.min(service)
            } else {
                measured
            }
        } else {
            measured
        };
        // A radio hands on several packets together, faster than it carries them
        // on the whole. `at_least` and the test over several pictures tell.
        let bunched = self.uneven > MS / 4 && receive_span < 12 * MS;
        let measured = if self.capacity >= COLD && bunched && measured > service {
            self.hint = self.hint.max(measured);
            service
        } else {
            measured
        };
        self.delivered = measured;
        // One train doesn't end a test over several pictures.
        let measured = if self.long.pace > 0 { measured.min(service) } else { measured };
        if train.first.sent < self.round_after {
            return;
        }
        // Do not convert sub-jitter trains into a capacity cut. Require more
        // excess delivery time than reordering explains, or a train that is
        // later than it explains: that one waited in a queue.
        let cold = self.capacity == 0;
        if self.reorder > 0
            && receive_span <= send_span + self.reorder * 2
            && self.delay.lag(offset) <= self.reorder * 2
        {
            self.delay.observe(packet.sent, offset, 0);
            // They can still raise it, or be the first rate unless a gap
            // made it tiny.
            if measured > self.capacity && (!cold || measured * 2 >= service) {
                self.capacity = measured;
                self.verified = Some(now);
                self.probe_at = now;
            }
            return;
        }
        let loaded = !packet.limited && offered * 10 >= self.link() * 7;
        if !loaded && !cold {
            if measured * 5 >= self.capacity * 6 {
                self.stalls = 0;
                self.probe_at = now;
                self.cooldown = 2 * SECOND;
            }
            self.capacity = self.capacity.max(measured);
            return;
        }
        // Only packets sent after this ACK can validate the next gain.
        self.round_after = now;
        if !packet.spare {
            self.verified = Some(now);
        }
        // A low rate stays in doubt, and keeps the wait that its tests earned.
        if self.capacity >= COLD {
            self.padded = 0;
        }
        let gradient = receive_span as i128 - send_span as i128;
        let before = self.delay.queue;
        let rising = self.delay.observe(packet.sent, offset, gradient);
        if train.first.sent < self.drain_until {
            // A stale high queue sample expires after silence. Under
            // load keep draining for as many observations as it takes.
            let queue = self.delay.queue;
            self.drain_until = now;
            if queue > self.delay.threshold() {
                let (since, first) = *self.drained.get_or_insert((packet.sent, queue));
                if queue.min(before) > first + first / 4 + 2 * MS {
                    // Twice in a row, so no pause. It grows at three quarters
                    // of the rate: the link is slower still.
                    self.drain(now, measured.min(service * 3 / 4), "drain");
                } else if queue + first / 4 < first {
                    self.drained = Some((packet.sent, queue));
                    self.drain_until = now + self.rtt + queue;
                } else if packet.sent < since + 4 * first {
                    self.drain_until = now + self.rtt + queue;
                } else {
                    // A queue would be gone by now. The route got longer.
                    self.delay = Delay::default();
                    self.delay.observe(packet.sent, offset, 0);
                    self.probe_at = now;
                    self.stalls = 0;
                }
            }
            return;
        }
        // Deliberately paced-down traffic does not age a service peak.
        if !cold && packet.pace < self.link() {
            return;
        }
        // The rate without the longest waits. A slow link makes every packet
        // wait. A pause holds one up, and its length says nothing about the
        // link. A viewer that reads what came every 3 ms, as on a Steam Deck,
        // makes one such wait after the other. The rest has to arrive about as
        // far apart as it was sent: read all at once, it does not show a rate.
        let old = self.capacity;
        let gaps = u64::from(train.count) - 1;
        let few = (gaps / 3).min(3);
        let (waited, held) =
            train.waits[..few as usize].iter().fold((0, 0), |sum, w| (sum.0 + w.0, sum.1 + w.1));
        let rest = receive_span - waited;
        let others = (train.bytes - train.first.bytes - held) * SECOND / rest.max(1);
        let apart = rest * 2 * gaps >= send_span * (gaps - few);
        let steady = if apart {
            others.min(offered).min(old).max(measured)
        } else {
            measured
        };
        self.rounds = self.rounds.saturating_add(1);
        // Behind a short queue, a train read in two goes says nothing about how
        // fast the link is. Viewers on some radios read every 3 ms, so almost
        // all of theirs do, and the estimate would sink to what they show.
        let shows = apart || self.delay.queue > PAUSE;
        if shows {
            self.peaks.rotate_left(1);
        }
        // Ignore the sub-nanosecond rounding in schedule().
        self.peaks[9] = if self.long.pace == 0 && measured.abs_diff(packet.pace) <= packet.pace / 10_000 {
            packet.pace
        } else if shows {
            steady.max(self.proved)
        } else {
            self.peaks[9].max(old).max(steady)
        };
        self.proved = 0;
        let peak = *self.peaks.iter().max().unwrap();
        let probing = packet.pace > self.link();
        // A bounded gain test can fill the queue on a healthy link. Compare
        // with demonstrated service, never the speculative gain.
        if !cold && measured * 4 < self.link() * 3 && gradient > 0 {
            self.shortage = self.shortage.saturating_add(1);
        } else {
            self.shortage = 0;
        }
        // A slow train alone is not evidence of a slower link. Viewers stamp
        // arrivals when they read the socket, so a decode or a coarse
        // receive clock stretches a train that the link delivered at full
        // speed, and makes its last packet late too: one pause, not two
        // signs. Only a packet sent later can show that a queue is standing.
        // A radio often waits a few milliseconds, and now and then again for
        // the next picture. The other packets then arrive together, where a
        // slower link spaces them all. Until 22 December 2026 two such waits
        // with a second of prompt trains in between cut the rate to a third.
        // Less than 0.3 ms in all is the clock's own scatter.
        let spaced = others * 4 < self.link() * 3
            && rest > send_span * (gaps - few) / gaps + 300_000
            || self.delay.queue > PAUSE;
        let slow = spaced && (self.shortage >= 2 || measured * 3 < self.link());
        let to = steady.min(old * 95 / 100);
        if !cold && rising && !probing {
            // While a queue stands, all that arrives shows the rate. A train
            // through a radio shows its groups too, and up to a fifth less.
            let to = match self.busy.rate() {
                Some(rate) if self.busy.lately[0] > 0 => rate.min(old * 95 / 100),
                Some(rate) => rate.min(to),
                None => to,
            };
            self.drain(now, to, "delay");
            return;
        }
        if !cold && slow && self.queue_building() {
            self.suspect.get_or_insert(Suspect {
                sent: packet.sent,
                rx,
                late: self.delay.queue,
                to,
                cause: if self.shortage >= 2 {
                    "shortage"
                } else {
                    "slow-train"
                },
            });
            return;
        }
        self.capacity = if self.rounds < 10 {
            old.max(peak)
        } else {
            peak
        };
        let round = (self.round.lost, self.round.packets);
        self.record(now, "peak-aged", old, measured, round);
        if measured * 2 >= old {
            self.recent = None;
        }
        if cold || probing {
            self.finish_probe(now, packet.pace);
            self.asked = 0;
            if measured * 5 >= old * 6 {
                self.stalls = 0;
                self.cooldown = 2 * SECOND;
            } else if packet.spare {
                self.probe_at = now + self.cooldown;
                return;
            } else {
                self.stalls = self.stalls.saturating_add(1);
            }
            if gradient > (15 * MS) as i128 || rising {
                self.stalls = 3;
            }
            if self.stalls >= 3 {
                self.probe_at = now
                    + if self.recovering() {
                        500 * MS
                    } else {
                        self.cooldown
                    };
                self.cooldown = (self.cooldown * 2).min(4 * SECOND);
            } else {
                self.probe_at = now;
            }
        }
    }

    /// Why packets before this one are missing. A queue that overflows drops
    /// them while the ones before them came about as late as any do. A radio
    /// loses them at any time.
    fn gap(&mut self, seq: u32, packet: Stamp, rx: u64) {
        let gap = &mut self.gap;
        if seq <= gap.seq {
            return;
        }
        // In a full queue all of them wait. Where the time on the way varies
        // that much, single ones come as late with no queue at all.
        let least = gap.late.into_iter().min().unwrap_or(0);
        if seq > gap.seq + 1 && least > 10 * MS && least * 2 > gap.most {
            gap.full = seq;
        }
        let late = self.there.lag(rx as i128 - packet.sent as i128);
        // What was long ago counts less: 10 ms less for each second.
        gap.most = gap.most.saturating_sub(packet.sent.saturating_sub(gap.sent) / 100).max(late);
        gap.late.rotate_left(1);
        gap.late[3] = late;
        (gap.seq, gap.sent) = (seq, packet.sent);
    }

    /// Whether a queue dropped any of the packets from this one on.
    pub fn overflowed(&self, base: u32) -> bool {
        self.gap.full > base
    }

    /// The link's rate, once a queue has stood for 400 ms: it was never idle.
    fn stands(&mut self, packet: Stamp, rx: u64) -> Option<u64> {
        let lag = self.there.lag(rx as i128 - packet.sent as i128);
        let s = &mut self.standing;
        if lag < 15 * MS || self.capacity == 0 || packet.sent < self.drain_until {
            *s = Standing::default();
            return None;
        }
        if s.packets == 0 {
            (s.first, s.last, s.packets) = ((packet.sent, rx), (packet.sent, rx), 1);
            return None;
        }
        let gap = packet.sent.saturating_sub(s.last.0);
        if gap > 4 * MS {
            s.pauses.0 += gap;
            s.pauses.1 += rx.saturating_sub(s.last.1);
        }
        (s.last, s.packets, s.bytes) = ((packet.sent, rx), s.packets + 1, s.bytes + packet.bytes);
        if s.half.1 == 0 && packet.sent >= s.first.0 + 200 * MS {
            s.half = (s.bytes, s.packets, rx);
        }
        if packet.sent < s.first.0 + 400 * MS || s.packets < 10 + s.half.1.max(10) {
            return None;
        }
        let s = std::mem::take(s);
        // The link may have become slow in the first half.
        let rate = (s.bytes - s.half.0) * SECOND / (s.last.1 - s.half.2).max(MS);
        (s.pauses.1 * 2 < s.pauses.0.max(1) && rate * 20 < self.capacity * 21).then_some(rate.min(self.capacity))
    }

    /// The link's rate, once a queue has grown long at far less than ours. That
    /// needs no trains, which a test of a faster pace or a radio may not give.
    fn floods(&self, packet: Stamp, rx: u64) -> Option<u64> {
        let lag = self.there.lag(rx as i128 - packet.sent as i128);
        if lag < 80 * MS || self.busy.lately[0] == 0 {
            return None;
        }
        self.busy.rate().filter(|rate| rate * 4 < self.capacity * 3)
    }

    /// Radios hand packets on in groups, often a whole picture at once. How far
    /// apart those arrive says nothing about the link, so none of them would
    /// ever show that it is faster. But all of them were there when the last one
    /// was. So the link carries at least what was sent since the first, in the
    /// time that took plus how much longer than an empty link the last one took.
    fn at_least(&mut self, now: u64, packet: Stamp, rx: u64) {
        let offset = rx as i128 - packet.sent as i128;
        self.there.observe(packet.sent, offset, 0);
        let lag = self.there.lag(offset);
        self.vary = (63 * self.vary + lag) / 64;
        if packet.sent > self.run.last + SECOND / 2 {
            self.uneven = 0;
        }
        self.uneven = (63 * self.uneven + lag.abs_diff(self.before).min(PAUSE)) / 64;
        self.before = lag;
        self.fill.late = self.fill.late.max(lag);
        if lag > 2 * PAUSE {
            self.fill.more = 0;
        }
        self.busy.add(packet, rx, lag);
        self.gone(now, packet, rx, lag);
        self.lump(now, packet, rx, lag);
        let run = &mut self.run;
        let gap = packet.sent.saturating_sub(run.last);
        // A test of a higher rate stands for itself.
        if run.packets == 0
            || packet.pace > run.pace
            || gap > (3 * PACKET * SECOND / packet.pace.max(1)).max(2 * MS)
        {
            if run.packets > 0 && gap > 0 {
                self.usual = self.usual - self.usual / 8 + u64::from(run.packets).min(100);
            }
            *run = Run { first: packet.sent, last: packet.sent, packets: 1, bytes: 0, pace: packet.pace };
            return;
        }
        (run.last, run.packets, run.bytes) = (packet.sent, run.packets + 1, run.bytes + packet.bytes);
        // Never more than the path was measured at before: some links let a few
        // pictures through at once that they can't carry for long. The least
        // of 1 ms keeps so few packets from proving much more than 40 Mb/s. One
        // group of a radio's shows nothing either: it may come as early as the
        // first packets of any.
        let took = packet.sent.saturating_sub(run.first) + lag;
        let least = (run.bytes * SECOND / took.max(MS).max(2 * self.vary)).min(self.high_water.max(self.capacity));
        // The least delay takes a while to show.
        let known = self.known.get_or_insert(packet.sent);
        if run.packets < 4 || run.first < self.drain_until.max(*known + SECOND) {
            return;
        }
        self.proved = self.proved.max(least);
        if least * 10 >= self.capacity * 9 {
            self.suspect = None;
            self.shortage = 0;
        }
        if self.capacity != 0 && least > self.capacity {
            // A gain is worth the next test at once, however long the tests
            // before it had to wait. The step stays as small as they made it.
            if least * 50 >= self.capacity * 51 {
                self.probe_at = self.probe_at.min(now.max(self.compensate_until));
                if self.again && self.min_rtt < 30 * MS && least < self.high_water {
                    self.again = false;
                    self.stalls = 0;
                    self.cooldown = 2 * SECOND;
                }
            }
            self.capacity = least;
            self.verified = Some(now);
        }
    }

    /// The queue that led to a deep cut has gone. At the rate of the cut it would have
    /// taken much longer: something held the packets up, and the link was never that slow.
    /// Windows hands them over ten at a time now and then while it plays sound. Only what
    /// arrived counts, as a full queue that drops packets is gone soon too.
    fn gone(&mut self, now: u64, packet: Stamp, rx: u64, lag: u64) {
        let Some(u) = &mut self.undo else { return };
        if lag > PAUSE {
            if u.first == 0 {
                (u.first, u.last, u.end) = (rx, rx, (0, rx));
                return;
            }
            if rx > u.last + 5 * MS {
                u.end = (0, u.last);
            }
            u.bytes += packet.bytes;
            u.end.0 += packet.bytes;
            u.last = u.last.max(rx);
            return;
        }
        let rate = u.bytes * SECOND / (u.last - u.first).max(MS);
        let (from, bytes) = (u.from, u.bytes);
        // The link was busy in that last wait too, so it carries at least this.
        let end = u.end.0 * SECOND / (u.last - u.end.1).max(MS);
        self.undo = None;
        if rate > self.capacity * 2 && bytes * SECOND > self.capacity * 50 * MS {
            (self.capacity, self.undone) = (end.max(rate).min(from), now);
            self.verified = Some(now);
            self.recent = None;
            (self.drain_until, self.deep_until, self.probe_at) = (now, now, now);
            (self.stalls, self.cooldown) = (0, 2 * SECOND);
        }
    }

    /// A radio that looks at other channels is away most of the time for seconds.
    /// What it lost makes the rate very low, and each test of a faster one meets the
    /// next pause. But what waited comes at once, much faster than that rate, and then
    /// nothing waits: the queue of a slow link never ends like that.
    fn lump(&mut self, now: u64, packet: Stamp, rx: u64, lag: u64) {
        let h = &mut self.lump;
        if lag > PAUSE {
            if h.packets == 0 || rx > h.last + PAUSE {
                (h.first, h.last, h.packets, h.bytes) = (rx, rx, 1, 0);
            } else {
                (h.last, h.packets, h.bytes) = (h.last.max(rx), h.packets + 1, h.bytes + packet.bytes);
            }
            return;
        }
        let (packets, rate) = (h.packets, h.bytes * SECOND / (h.last - h.first).max(MS));
        h.packets = 0;
        if packets >= 4
            && rx < h.last + 5 * PAUSE
            && packet.sent > h.next.max(self.drain_until)
            && rate > self.capacity * 2
            && self.capacity * 4 < self.high_water
        {
            h.raised = now;
            self.capacity *= 2;
            self.verified = Some(now);
            self.recent = None;
        }
    }

    fn record(
        &mut self,
        now: u64,
        cause: &'static str,
        from: u64,
        measured: u64,
        lost: (u32, u32),
    ) {
        if self.capacity * 10 < from * 9 && self.cuts.len() < 64 {
            self.cuts.push(Cut {
                at: now,
                cause,
                from,
                to: self.capacity,
                measured,
                receive_span: self.spans.0,
                send_span: self.spans.1,
                queue: self.delay.queue,
                jitter: self.delay.jitter,
                lost: lost.0,
                packets: lost.1,
            });
        }
    }

    /// A packet is sent again.
    pub fn again(&mut self) {
        self.thin.gone += 1;
    }

    /// So many more packets have arrived, whether at once or as a repair.
    pub fn came(&mut self, now: u64, packets: u32) {
        if let Some(rate) = self.thin.rate(now, packets).map(|n| n * PACKET)
            && rate * 2 < self.capacity
        {
            self.thin = Thin::default();
            self.drain(now, rate, "thin");
        }
    }

    fn drain(&mut self, now: u64, measured: u64, cause: &'static str) {
        let from = self.capacity;
        let (lost, packets) = (self.round.lost, self.round.packets);
        self.round = Round::default();
        self.probe_count = 0;
        self.probe_bytes = 0;
        self.compensate_until = 0;
        if self.lump.raised > 0 && now < self.lump.raised + SECOND {
            self.lump.failed = (self.lump.failed + 1).min(6);
            self.lump.next = now + (SECOND << self.lump.failed);
            self.lump.raised = 0;
        }
        self.round_after = now;
        self.train = Train::default();
        (self.run, self.proved, self.again) = (Run::default(), 0, true);
        self.fill = Fill::default();
        (self.long, self.watch) = (Long::default(), Long::default());
        self.standing = Standing::default();
        self.hint = 0;
        self.suspect = None;
        self.doubt = None;
        self.drained = None;
        self.spread = Spread::default();
        self.high_water = self.high_water.max(self.capacity);
        self.capacity = measured.max(FLOOR);
        self.record(now, cause, from, measured, (lost, packets));
        self.peaks.fill(0);
        self.shortage = 0;
        self.rounds = 0;
        self.delay.rising = 0;
        self.loss = Loss::default();
        self.drain_until = now + self.rtt.clamp(20 * MS, 250 * MS) + self.delay.queue;
        // Only a queue that surely stands is worth half the pictures.
        if cause == "standing" && self.delay.queue > LONG {
            self.drain_until += self.delay.queue;
            self.deep_until = self.drain_until;
        }
        // A pause of the radio looks like a link that got very slow. Look again
        // soon, but not when that led here: some links pass bursts only.
        let deep = self.capacity * 4 <= from;
        let soon = deep && (self.deep_cut == 0 || now > self.deep_cut + 10 * SECOND);
        // Once in 2 s: a link that goes up and down all the time must not be believed.
        self.undo = (deep && now > self.undone + 2 * SECOND).then_some(Undo { from, first: 0, last: 0, bytes: 0, end: (0, 0) });
        if deep {
            self.deep_cut = now;
        }
        self.probe_at = self.drain_until
            + if self.recovering() || soon {
                500 * MS
            } else {
                2 * SECOND
            };
        self.stalls = 3;
    }

    pub fn receipt(&mut self, now: u64, stamp: Stamp, lost: bool) {
        if self.long.pace > 0 && stamp.pace == self.long.pace {
            let (all, gone) = &mut self.long.settled;
            (*all, *gone) = (*all + 1, *gone + u32::from(lost));
            // More than this path loses anyway, unless a queue is full.
            let usual = if self.long.full == self.gap.full { self.loss.usual } else { 0 };
            let usual = u64::from(*all) * usual * 2 / 1_000_000;
            if u64::from(*gone) > usual + u64::from(*all / 20).max(2) {
                self.long_result(now, false);
            }
        }
        if stamp.limited
            || stamp.bytes < PACKET / 2
            || self.capacity == 0
            || stamp.sent < self.drain_until
            || stamp.pace < self.link() * 7 / 10
        {
            return;
        }
        if self.loss.trial > 0 && stamp.pace != self.link() * 4 / 5 {
            return;
        }
        if stamp.sent >= self.round.end {
            self.round = Round {
                end: now,
                ..Default::default()
            };
        }
        self.round.packets += 1;
        self.round.lost += u32::from(lost);
        // Flat loss alone buys repair. A deficit and growing forward
        // delay identify congestion even if a gap broke every train.
        if self.round.lost * 50 > self.round.packets
            && let Some(rate) = self.round.steady()
            && rate * 10 < self.link() * 9
        {
            // A lost packet and a late one can be chance. Only a packet sent
            // later can show that a queue is standing.
            self.suspect.get_or_insert(Suspect {
                rx: 0,
                sent: self.round.sent,
                late: self.round.late,
                to: rate,
                cause: "round-loss",
            });
            return;
        }
        let loss = &mut self.loss;
        loss.packets += 1;
        loss.missing += u32::from(lost);
        if loss.packets < 100 {
            return;
        }
        let ppm = u64::from(loss.missing) * 1_000_000 / u64::from(loss.packets);
        loss.packets = 0;
        loss.missing = 0;
        if self.long.pace == 0 && loss.full == self.gap.full {
            loss.usual = (loss.usual * 7 + ppm) / 8;
        }
        loss.full = self.gap.full;
        if loss.trial > 0 {
            let goodput = self.capacity * 4 / 5 * (1_000_000 - ppm) / 1_000_000;
            if goodput >= loss.trial * 9 / 10 && goodput <= loss.trial * 11 / 10 {
                self.drain(now, goodput, "loss-trial");
            } else {
                *loss = Loss {
                    retry: now + 10 * SECOND,
                    usual: loss.usual,
                    full: loss.full,
                    ..Default::default()
                };
            }
        } else if ppm >= 150_000 && now >= loss.retry {
            loss.heavy += 1;
            if loss.heavy >= 2 {
                loss.trial = self.capacity * (1_000_000 - ppm) / 1_000_000;
            }
        } else {
            loss.heavy = 0;
        }
    }
}

#[cfg(test)]
mod tests;
