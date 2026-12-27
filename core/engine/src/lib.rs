//! Reliable cumulative structure, cancellable transaction bodies.
//! A cut replaces outstanding dependencies except confirmed tile groups.
//! The cut point is repeated on every datagram until another cut or a new resize epoch.
pub fn av1_supported() -> bool {
    #[cfg(target_vendor = "apple")]
    {
        unsafe extern "C" {
            fn layer_av1_supported() -> bool;
        }
        unsafe { layer_av1_supported() }
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        false
    }
}
#[cfg(target_vendor = "apple")]
pub fn hevc_supported() -> bool {
    unsafe extern "C" {
        fn layer_hevc_supported() -> bool;
    }
    unsafe { layer_hevc_supported() }
}
mod background;
pub mod beside;
pub mod diag;
mod cache;
mod canvas;
mod codec;
mod crew;
mod desktop;
mod glyph;
mod group;
mod motion;
mod past;
mod rate;
pub use rate::Cut;
mod region;
mod repair;
mod session;
use group::{GROUP, Group};
use repair::{CHECK, CUT, INVENTORY, PAGE, seal, valid};
pub use session::{Delivery, Picture};
mod video;
use crate::api::*;
use canvas::{Canvas, Encoder, FRAME_HEADER, take, word};
use std::collections::{BTreeMap, VecDeque};
#[cfg(not(target_vendor = "apple"))]
pub use region::Patch;
#[cfg(not(target_vendor = "apple"))]
pub use video::{Movie, VideoDecoder};
pub use video::{SurfaceEncoder, VideoSettings};
pub mod api;
/// Which commit this program was built from. `tools/source.py` reads it out of
/// a finished binary, and hosts print it when they start.
pub const SOURCE: &str = concat!("laminar-source ", env!("LAMINAR_SOURCE"), ";");
const MS: u64 = 1_000_000;
const EDIT_WINDOW: u64 = 160 * MS;
// Reserve room for media framing below the transport limit.
pub const MAX: usize = 1140;
const HEADER: usize = 13;
/// The most gaps that a receipt lists.
const GAPS: usize = 32;
// CHECK alone with a four-byte body remains an inventory request.
// Longer CHECK packets carry a negotiated live extension instead.
pub type FrameHeader = [u8; 68];
fn body(packet: &[u8]) -> &[u8] {
    let extra = if packet[12] & CHECK != 0 {
        size_of::<FrameHeader>()
    } else {
        0
    };
    &packet[HEADER + extra..]
}
/// A packet's sequence number and whether it ends a picture. None for parity,
/// padding and checks, which carry no picture data.
pub fn sequence(b: &[u8]) -> Option<(u32, bool)> {
    let kind = *b.get(12)?;
    if kind & PARITY != 0 || kind & CHECK != 0 && b.len() == HEADER + 4 {
        return None;
    }
    Some((
        u32::from_le_bytes(b[8..12].try_into().ok()?),
        kind & END != 0,
    ))
}
/// What the application sent with a picture, if this packet starts one.
pub fn frame_header(b: &[u8]) -> Option<FrameHeader> {
    let kind = *b.get(12)?;
    if kind & CHECK == 0 || kind & PARITY != 0 {
        return None;
    }
    b.get(HEADER..HEADER + size_of::<FrameHeader>())?.try_into().ok()
}
const CHUNK: usize = MAX - HEADER;
const VIEW: u32 = 1 << 31;
const END: u8 = 1;
const PAIR: u8 = 2;
const PARITY: u8 = 16;
const STRUCTURE: u8 = 32;
const PACKED: u8 = 64;
const RECORD_LIMIT: usize = 64 * 1024;
// One 100 Mbps flight at 200 ms plus reordering headroom.
const MAX_WINDOW: u32 = 4096;
const ARRIVALS: u32 = VIEW - 1;
// Ten short packets fit even a three-MTU access queue. The reply
// cannot acknowledge a picture or consume a media sequence number.
// Continue answering older peers that use short validation packets.
const LEGACY_VALIDATE: usize = 296;
const PADDING_ACK: u32 = INVENTORY - 1;

#[derive(Default)]
struct Padding {
    id: u32,
    count: u32,
    first: u64,
    last: u64,
    pace: u64,
    /// Bytes sent since the first packet, pictures included, now and when
    /// each packet went out.
    bytes: u64,
    sent: [u64; 10],
    reordered: bool,
    anchor: u32,
    fastest: u32,
}

struct Fragment {
    stamp: rate::Stamp,
    generation: u32,
    deadline: u64,
    /// Where the spares that may make up for it follow.
    parity_end: Option<u32>,
    retried: bool,
    /// The viewer listed it as a gap, or it was sent again.
    missed: bool,
    /// The first copy came. An older list of gaps can still arrive after this.
    came: bool,
    bytes: Vec<u8>,
    sent: u64,
    /// The capture it belongs to.
    pts: u64,
}
/// A viewer that can't decode and draw as fast as pictures come. They would
/// wait there ever longer, and nothing on the network would tell.
#[derive(Default)]
struct Behind {
    /// Since when two or more whole pictures wait there, and how many it has
    /// drawn since.
    since: Option<(u64, u64)>,
    /// Since when it seems to take longer for a picture than the captures do.
    slower: Option<u64>,
    /// How long it takes for a picture, while it counts as slow, and how long
    /// it was between two captures when that was found out. Since then fewer
    /// come this far.
    each: u64,
    period: u64,
    slow_until: u64,
    /// No new picture before this, or before a receipt says that fewer wait.
    hold_until: u64,
    work: Work,
}
/// How long a slow viewer takes for a picture of so many bytes. Decoding on a
/// processor takes 7 ms and 13 more for each 100 kB, so it keeps up with smaller
/// ones. Where size makes no difference, nothing is gained by it.
#[derive(Default)]
struct Work {
    /// When it last drew one.
    drew: u64,
    bytes: usize,
    /// Of the last pictures that had waited: how many, and the means of size,
    /// time, size squared, size by time and time squared (kB and ms).
    n: f64,
    mean: [f64; 5],
    /// The most bytes in a picture, 0 for any, and when that was last clear.
    most: usize,
    at: u64,
}
impl Work {
    /// `bytes`: of these pictures, and of the start of the next. `came`: when the last of these pictures had arrived there.
    fn drawn(&mut self, t: u64, drawn: u64, (bytes, begun): (usize, usize), came: u64) {
        if drawn == 0 {
            self.bytes += begun;
            return;
        }
        let bytes = bytes + std::mem::replace(&mut self.bytes, begun);
        // From when it was free, or from when the picture was there.
        let from = std::mem::replace(&mut self.drew, t).max(came);
        if from >= t || drawn > 1 {
            return;
        }
        let kb = bytes as f64 / 1e3;
        let ms = ((t - from) as f64 / MS as f64).min(200.);
        self.n = (self.n + 1.).min(100.);
        for (mean, new) in self.mean.iter_mut().zip([kb, ms, kb * kb, kb * ms, ms * ms]) {
            *mean += (new - *mean) / self.n;
        }
    }

    /// The time for a picture of no size and for each kB more, if it's clear.
    fn line(&self) -> Option<(f64, f64)> {
        let [kb, ms, kb2, both, ms2] = self.mean;
        let (wide, high, along) = (kb2 - kb * kb, ms2 - ms * ms, both - kb * ms);
        let clear = self.n >= 20. && wide > kb * kb / 50. && along > 0. && along * along > 0.3 * wide * high;
        clear.then(|| (ms - along / wide * kb, along / wide))
    }

    /// `slow`: it doesn't keep up now. `least`: smaller ones would look poor.
    /// Returns whether it will from now on.
    fn fit(&mut self, t: u64, slow: bool, period: u64, least: usize) -> bool {
        if self.most == 0 && !slow {
            return false;
        }
        let period = period as f64 / MS as f64;
        let Some((none, each)) = self.line().filter(|l| l.0 < period * 0.7) else {
            // Pictures of one size tell nothing. Larger ones show whether it
            // takes more by now, unless it's too slow for these.
            if self.most > 0 && t > self.at + 2_000 * MS {
                self.at = t;
                self.most = if slow { (self.most * 7 / 8).max(least) } else { self.most * 9 / 8 };
                if self.most as f64 > self.mean[0] * 4e3 {
                    self.most = 0;
                }
            }
            return false;
        };
        self.at = t;
        let most = (((period * 0.9 - none) / each * 1e3) as usize).max(least);
        // A new rate starts the encoder's rate control afresh.
        if self.most == 0 || most.abs_diff(self.most) * 8 > self.most {
            self.most = most;
        }
        if self.most as f64 > self.mean[0] * 4e3 {
            self.most = 0;
            return false;
        }
        none + each * self.most as f64 / 1e3 <= period
    }
}
impl Behind {
    /// `period`: between two captures.
    fn receipt(&mut self, t: u64, drawn: u64, waiting: u64, period: u64) {
        self.hold_until = 0;
        if waiting < 2 {
            (self.since, self.slower) = (None, None);
            // One more is decoded already and isn't counted. A slow viewer draws
            // that one while the next comes, so nothing else has to wait there.
            if t < self.slow_until {
                self.hold_until = t + waiting * self.each;
            }
            return;
        }
        let (since, n) = self.since.map_or((t, 0), |(since, n)| (since, n + drawn));
        self.since = Some((since, n));
        // It was slow a moment ago, so it takes less to believe it, and only a
        // few pictures may wait meanwhile.
        let again = self.each > 0 && t < self.slow_until + 5_000 * MS;
        let (period, long) = if again { (self.period, 50 * MS) } else { (period, 250 * MS) };
        // Receipts that come late make it look slow until the last of them is
        // here. So it has to look slow for as long again.
        if t - since >= long {
            let each = (t - since) / n.max(1);
            // One that is slower by so little never clears a pile by itself.
            if each <= period * 11 / 10 && (waiting < 3 || t - since < 1_000 * MS) {
                (self.slower, self.slow_until, self.each) = (None, 0, 0);
            } else if t - *self.slower.get_or_insert(t) >= long {
                (self.each, self.period, self.slow_until) = (each, period, t + 5_000 * MS);
            }
        }
        // Until they are drawn. Not until a receipt says so, because on
        // Wi-Fi that can come late.
        let stay = if t < self.slow_until { 0 } else { 3 };
        if self.each > 0 && t < self.slow_until + 5_000 * MS {
            self.hold_until = t + (waiting.saturating_sub(stay) * self.each).min(500 * MS);
        }
    }
}
/// How many pictures end in these packets.
fn whole<'a>(packets: impl Iterator<Item = &'a Fragment>) -> u64 {
    let (mut n, mut last) = (0, 0);
    for f in packets {
        if f.bytes[12] & (END | PARITY) == END && f.pts != last {
            (n, last) = (n + 1, f.pts);
        }
    }
    n
}
#[derive(Default)]
pub struct Tx {
    pub frame_header: Option<FrameHeader>,
    cut: u32,
    deadline: u64,
    check_at: Option<u64>,
    /// The end that the viewer was last told of, see `untold`.
    told: u32,
    page: usize,
    startup: bool,
    received: u32,
    /// When the newest packet known to have arrived was sent, a repair too, and
    /// when a receipt last told of something newer.
    seen: u64,
    heard: u64,
    /// Packets that have arrived, the first or a later copy, as far as the last
    /// report listed all gaps. True if it couldn't.
    came: (bool, u32),
    parity: Option<Vec<u8>>,
    protection: VecDeque<(u32, Vec<u8>)>,
    /// The picture with spares: its first and last packet go twice.
    twice: std::ops::Range<u32>,
    /// Those of its packets that lie in a group.
    grouped: std::ops::Range<u32>,
    /// When the last spare left.
    spared: u64,
    /// What spares made up for: when the viewer had it, and which packet. It
    /// counts as lost if the packet itself doesn't come soon after.
    made_up: VecDeque<(u64, u32, rate::Stamp)>,
    loss_ppm: u64,
    retries: u64,
    ledger: Option<std::io::BufWriter<std::fs::File>>,
    picture: &'static str,
    /// The capture that the packets in `queue` are made of. `encoder.pts` may
    /// already be that of the next.
    pts: u64,
    epoch: u64,
    encoder: Encoder,
    acked: u32,
    next: u32,
    base: u32,
    controller: rate::Controller,
    padding: Padding,
    queue: VecDeque<Vec<u8>>,
    flight: VecDeque<Fragment>,
    repairs: VecDeque<u32>,
    /// Packets that one receipt passed over, when they are more than a list
    /// of gaps holds: the first, and the one that arrived after them.
    passed: std::ops::Range<u32>,
    behind: Behind,
    stats: Stats,
}
impl Sender for Tx {
    fn create(params: &[u8], _: &mut Costs) -> Result<Self> {
        if !params.is_empty() {
            return Err(-1);
        }
        Ok(Self {
            ledger: std::env::var_os("LAMINAR_LEDGER")
                // Appends, so the log limit can trim it while it runs.
                .map(|path| {
                    std::fs::OpenOptions::new()
                        .create(true)
                        .write(true)
                        .truncate(true)
                        .open(&path)
                        .and_then(|_| std::fs::OpenOptions::new().append(true).open(path))
                        .map(std::io::BufWriter::new)
                })
                .transpose()
                .map_err(|_| -1)?,
            ..Self::default()
        })
    }
    fn frame(&mut self, _: u64, f: Capture<'_>, _: &mut Costs) -> Result<()> {
        // Standalone senders can submit frames without live stream negotiation.
        #[cfg(target_os = "macos")]
        if self.encoder.layer.surface.is_none() {
            self.surface_encoder(Box::new(video::Session::default()), false);
        }
        // There is one replaceable capture slot. While the pacer drains
        // the previous frame, accumulate damage but keep only the latest
        // pixels. No queued capture can enlarge the next bit budget.
        if !f.dirty.is_empty() || self.encoder.canvas.pixels.is_empty() {
            self.check_at = None;
            // Sparse local input can get stuck behind a slow bootstrap
            // or a queued repaint. Prioritize it like remote keyboard input
            // when waiting for feedback would exhaust the edit window.
            if (self.acked == 0 || self.encoder.queued)
                && self.encoder.batch
                && self.controller.samples > 0
                && self.controller.min_rtt > EDIT_WINDOW
                && self.controller.usable_capacity() < 200_000
                && self.encoder.pts != 0
                && f.info.capture_ns.saturating_sub(self.encoder.pts) >= 50 * MS
                && (1..=4).contains(&f.dirty.len())
                && f.dirty
                    .iter()
                    .all(|r| r.width.max(r.height) as usize <= canvas::SIDE)
            {
                self.keyboard_input(f.info.capture_ns.max(self.encoder.now));
            }
            self.encoder.capture(f)?;
        }
        Ok(())
    }
}
impl Tx {
    fn log_frame(&mut self, t: u64, frame: &[u8], replacing: bool) -> Result<()> {
        if let Some(log) = &mut self.ledger {
            use std::io::Write;
            let e = &self.encoder;
            let v = e.layer.bytes;
            self.picture = if v == 0 {
                "tile"
            } else if replacing {
                "recovery"
            } else if frame[FRAME_HEADER + 4 + e.canvas.grid.len().div_ceil(8)] & 15 != 0 {
                "key"
            } else {
                "inter"
            };
            writeln!(
                log,
                "frame,{t},{},{},{},{v},{},{},{},{},{}",
                e.canvas.generation,
                e.pts,
                self.picture,
                frame.len(),
                e.demoted,
                e.layer.active.iter().filter(|x| **x).count(),
                e.rate,
                e.layer.qp
            )
            .map_err(|_| -1)?;
            // Logical tile sizes, before group framing or shared compression.
            // Region boundaries belong to the observer, never the encoder.
            if frame[7] & ((background::BACKGROUND | canvas::BATCH) >> 24) as u8 == 0 {
                let prefix = if v == 0 {
                    FRAME_HEADER
                } else {
                    FRAME_HEADER + 4 + e.canvas.grid.len().div_ceil(8) + v
                };
                let mut tiles = &frame[prefix..];
                if v != 0 && frame[6] & (canvas::GLYPHS >> 16) as u8 != 0 {
                    let words = word(&mut tiles)? as usize;
                    take(&mut tiles, words)?;
                }
                while !tiles.is_empty() {
                    let i = canvas::short(&mut tiles)?;
                    let n = canvas::short(&mut tiles)?;
                    take(&mut tiles, n)?;
                    let (x, y, w, h) = e.canvas.grid.rect(i);
                    writeln!(log, "rect,{t},{x},{y},{w},{h},{}", n + 4).map_err(|_| -1)?;
                }
            }
        }
        Ok(())
    }
    /// Spare packets for the picture in the queue, so that a lost one needs no
    /// round trip. One makes up for any packet of its group, but the viewer can
    /// only rebuild full ones without flags: the first and last go twice. They
    /// all follow the picture, as between its packets they would make the link
    /// look slower.
    fn spares(&mut self) {
        let ppm = self.controller.spare_ppm();
        let plain = |p: &Vec<u8>| p[12] == 0 && p.len() == MAX;
        let from = self.queue.iter().take_while(|p| !plain(p)).count();
        let n = self.queue.iter().skip(from).take_while(|p| plain(p)).count();
        let groups = ((n as u64 * ppm + 500_000) / 1_000_000) as usize;
        if n < 2 || groups == 0 {
            return;
        }
        let groups = groups.max(n.div_ceil(32)); // What a viewer keeps.
        let end = self.next + self.queue.len() as u32;
        for g in 0..groups {
            let a = from + n * g / groups;
            let b = from + n * (g + 1) / groups;
            let mut parity = vec![0; MAX];
            parity[4..8].copy_from_slice(&(self.next + a as u32).to_le_bytes());
            parity[8..12].copy_from_slice(&(self.next + b as u32).to_le_bytes());
            parity[12] = PARITY | END;
            for p in self.queue.range(a..b) {
                repair::xor(&mut parity[HEADER..], &p[HEADER..]);
            }
            seal(self.epoch, &mut parity);
            self.protection.push_back((end, parity));
        }
        self.twice = self.next..end;
        self.grouped = self.next + from as u32..self.next + (from + n) as u32;
        self.spared = NONE;
    }
    /// The viewer told when a packet came.
    fn came(&mut self, t: u64, seq: u32) {
        if let Some(i) = self.made_up.iter().position(|(_, n, _)| *n == seq) {
            let (.., stamp) = self.made_up.remove(i).unwrap();
            Self::settle(&mut self.controller, &mut self.loss_ppm, t, seq, stamp, false, false);
        }
        if let Some(f) = self.flight.get_mut(seq.wrapping_sub(self.base) as usize) {
            // A repair can't be back in less than a round trip.
            f.came |= !f.retried || t < f.sent + self.controller.min_rtt / 10 * 9;
        }
    }
    /// A packet is off the list. Whether it had to be sent again or made up for,
    /// and whether its first copy never came.
    fn settle(controller: &mut rate::Controller, ppm: &mut u64, t: u64, seq: u32, stamp: rate::Stamp, lost: bool, gone: bool) {
        controller.settled(seq, gone);
        controller.receipt(t, stamp, lost);
        *ppm = (*ppm * 127 + u64::from(lost) * 1_000_000) / 128;
    }
    fn goes_twice(&self, seq: u32) -> bool {
        !self.twice.is_empty() && (seq == self.twice.start || seq + 1 == self.twice.end)
    }
    fn supersede(&mut self, missing: &[usize]) {
        self.encoder.supersede(self.acked, missing);
        self.repairs.clear();
        self.controller.ungroup();
        self.protection.clear();
        (self.twice, self.grouped) = (0..0, 0..0);
        self.flight.clear();
        self.queue.clear();
        self.base = self.next;
        self.cut = self.next;
        self.check_at = None;
    }

    fn probe(&mut self, t: u64, out: &mut [u8], n: usize) -> usize {
        let p = &mut self.padding;
        if p.count == 0 {
            p.id = p.id.wrapping_add(1);
            p.first = t;
            p.bytes = 0;
            p.pace = self.controller.padding(t);
        } else {
            p.bytes += n as u64 + rate::OVERHEAD;
        }
        p.sent[p.count as usize] = p.bytes;
        // An empty parity range is inert on older receivers.
        out[..n].fill(0);
        out[8..12].copy_from_slice(&p.count.to_le_bytes());
        out[12] = PARITY | PAIR;
        out[13..17].copy_from_slice(&p.id.to_le_bytes());
        seal(self.epoch, &mut out[..n]);
        p.count += 1;
        p.last = t;
        // Kept to a schedule from the first: a thread that wakes late catches
        // up, so that the test is of the link and not of a busy computer.
        // A picture that went in between has kept to its own pace. At the test's,
        // often a tenth of it, the next picture would wait up to 0.4 s.
        let own = n as u64 + rate::OVERHEAD;
        self.controller.due = (p.first + (p.bytes + own) * 1_000_000_000 / p.pace)
            .min(t + (own * 1_000_000_000).div_ceil(p.pace));
        self.controller.beside(t, n as u64 + rate::OVERHEAD);
        self.stats.other += n as u64;
        n
    }

    /// An empty parity range: the viewer lists what it lacks before `end`.
    fn end_hint(&self, end: u32) -> Vec<u8> {
        let mut hint = vec![0; HEADER];
        hint[4..8].copy_from_slice(&end.to_le_bytes());
        hint[8..12].copy_from_slice(&end.to_le_bytes());
        hint[12] = PARITY | END;
        seal(self.epoch, &mut hint);
        hint
    }
    fn check(&mut self, t: u64, out: &mut [u8]) -> usize {
        let canvas = &self.encoder.canvas;
        let digest = crc32fast::hash(&canvas.inventory(self.page));
        let mut b = vec![0; 4];
        b.extend((self.page as u32).to_le_bytes());
        b.extend(canvas.generation.to_le_bytes());
        b.push(CHECK);
        b.extend(digest.to_le_bytes());
        seal(self.epoch, &mut b);
        out[..b.len()].copy_from_slice(&b);
        self.stats.other += b.len() as u64;
        self.check_at = Some(t + (self.controller.rtt * 2).max(200 * MS));
        self.controller.sent(t, b.len());
        b.len()
    }

    /// When to repair what was sent before a packet that got through, and that
    /// no receipt lists or will: the packets after the last one that arrived,
    /// and a repair sent just before the others. The viewer can't miss those
    /// until something later arrives, and there may be nothing. Unless the path
    /// reorders, or the receipt was for a first copy that a pause held up, they
    /// are lost. Else they are close behind, and each packet that arrives starts
    /// the wait again.
    fn overtaken(&self) -> u64 {
        let c = &self.controller;
        let after = self.flight.get(self.received.saturating_sub(self.base) as usize);
        let old = |f: &Fragment| f.sent < self.seen;
        if c.samples == 0
            || !self.repairs.is_empty()
            || !(after.is_some_and(old) || self.flight.front().is_some_and(|f| f.retried && old(f)))
        {
            return NONE;
        }
        let four = 4000 * MAX as u64 * MS / c.usable_capacity().max(1);
        self.heard + c.min_rtt.clamp(10 * MS, 50 * MS).max(four).max(c.reorder_wait())
    }
    /// When to tell the viewer where the packets end. If a queue on the way was
    /// full, it dropped the last ones of a picture, and the viewer misses them only
    /// when the next picture comes. The receipt for them should be here by now.
    fn untold(&self) -> u64 {
        let c = &self.controller;
        match self.flight.back() {
            Some(last)
                if self.queue.is_empty()
                    && self.told != self.next
                    && self.received < self.next
                    && !last.retried
                    && c.samples > 0
                    && c.usable_capacity() >= 48_000 =>
            {
                last.sent + c.min_rtt + 4 * MS + c.reorder_wait()
            }
            _ => NONE,
        }
    }
    fn timeout(&self) -> u64 {
        // Once a repair has shown that the rest are lost too, wait for all of
        // them. Repairing the oldest first would hide them: it is new again.
        let (oldest, all) = (self.oldest_lost(), self.overtaken());
        if all != NONE && self.flight.front().is_some_and(|f| !f.retried) { all } else { oldest.min(all) }
    }
    fn oldest_lost(&self) -> u64 {
        self.flight.front().map_or(NONE, |f| {
            let tail =
                self.queue.is_empty() && self.flight.len() == 1 && f.bytes[12] & STRUCTURE == 0;
            f.sent
                + if (self.encoder.progressive || self.encoder.surface_start)
                    && self.controller.samples == 0
                {
                    // An early retry of the initial probe makes its RTT
                    // ambiguous. Allow the first feedback to open the window.
                    4 * self.controller.rtt
                } else if self.controller.usable_capacity() < 48_000 {
                    // On a narrow path even an intact ACK can take longer
                    // than 200 ms. Allow a round trip plus queue variation.
                    (2 * self.controller.rtt).clamp(320 * MS, 750 * MS)
                } else if tail {
                    (self.controller.rtt * 3 / 2).clamp(35 * MS, 600 * MS)
                } else {
                    // When nothing at all comes back, the link may be gone for a
                    // moment, and one packet at a time finds out when it's there again.
                    let wait = |least| (2 * self.controller.rtt).clamp(least * MS, 750 * MS);
                    if f.retried && self.heard < f.sent {
                        // Two of them on the way at once do no harm.
                        (self.controller.rtt / 2).clamp(35 * MS, 750 * MS)
                    } else {
                        wait(200).min(self.heard.saturating_sub(f.sent) + wait(80))
                    }
                }
        })
    }
    // A timeout with no selective progress may be a reverse-path gap.
    // Once the oldest fragment has been retried, let the sender
    // keep pacing within a bounded extra flight. Never grant ACK credit.
    fn feedback_gap(&self) -> bool {
        self.acked >= 2
            && self.received <= self.base
            && self.flight.front().is_some_and(|f| f.retried)
            && self.next - self.base < (self.controller.window() * 8).min(96)
    }

    fn room(&self) -> bool {
        let mut window = self.controller.window();
        // A delivery peak measured before a drag may be stale by the
        // time the window stops. ACK-clock discretionary refinements
        // behind recent input, keeping the path clear for the next edit.
        // A picture of what just changed is not a refinement: it is the
        // answer to the key.
        let typing = self.encoder.now < self.encoder.typing_until && !self.encoder.fresh_picture;
        let quiet = self.encoder.refining && self.encoder.reading.is_some();
        if typing && !self.startup {
            // Background motion is already rate limited. Leave a second
            // group for the caret's neighbours when the queue is short.
            // On a fast link that many packets are gone long before their
            // receipt is back, and the picture after this one waits for them
            // all. What the link carries in 5 ms doesn't hold up a key.
            let group = if self.encoder.peripheral_motion && !self.encoder.queued { 12 } else { 6 };
            let brief = self.controller.usable_capacity() / 200 / MAX as u64;
            window = window.min(group.max(brief as u32));
        } else if quiet && self.encoder.queued && !self.startup {
            window = window.min(8);
        }
        // Selective receipts and the reverse-path gap allowance can grow
        // the flight well beyond this window. During overload only a
        // cumulative ACK opens space for more speculative work. Repairs
        // and sparse key datagrams do not pass through this check.
        if !self.startup && self.encoder.queued && (typing || quiet) {
            return self.next - self.base < window;
        }
        // The peer may already have the rest of a protected group.
        // Pace past a hole without granting any dependency credit.
        // At 3% loss there nearly always is a hole, and waiting for each repair
        // cost one picture in four. A queue that overflowed needs that wait.
        let seen = if self.startup
            || (!self.controller.overflowed(self.base) && self.next - self.base < window * 2)
            || self.controller.usable_capacity() < 200_000
        {
            self.received.max(self.base)
        } else {
            self.base
        };
        self.next - self.base < MAX_WINDOW && (self.next - seen < window || self.feedback_gap())
    }
    fn prepare(&mut self, t: u64, c: &mut Costs) -> Result<()> {
        self.encoder.probing = self.controller.capacity == 0;
        self.encoder.rate = if self.encoder.surface_start {
            self.controller.picture_budget(self.loss_ppm)
        } else {
            self.controller.budget(self.loss_ppm)
        }
        .max(1);
        let outstanding = self.flight.iter().map(|f| f.stamp.bytes).sum();
        let oldest = self.flight.front().map(|f| f.stamp.sent);
        self.encoder.layer.text_burst = self.controller.text_burst(t, oldest, outstanding);
        self.encoder.layer.admission = self.controller.admission(t, oldest, outstanding);
        self.encoder.layer.recovering = self.controller.recovering();
        self.encoder.layer.lead = self.controller.lead(t);
        self.encoder.layer.credit = self.controller.credit(t);
        self.encoder.queued = self.controller.queued(t);
        self.encoder.now = t;
        let replacing = self.encoder.replacing;
        self.pts = self.encoder.pts;
        let (mut frame, area) = self.encoder.encode(self.acked)?;
        let area = area
            + if self.encoder.layer.attempted {
                video::charge(self.encoder.canvas.grid, true)
            } else {
                0
            };
        if area > 0 {
            c.add(1, area);
        }
        if frame.is_empty() {
            return Ok(());
        }
        // For diagnosis only: what it can't write or read never ends a session.
        let _ = self.log_frame(t, &frame, replacing);
        self.startup = self.encoder.canvas.generation == 1
            && frame.len() > 32 * 1024
            && frame[7] & (background::BACKGROUND >> 24) as u8 != 0;
        // Reliable bootstrap, structural predictors and recovery anchors.
        let structural = self.encoder.canvas.generation == 1
            || replacing
            || self.encoder.puts && self.encoder.layer.bytes == 0;
        let slack = if self.encoder.canvas.generation == 1
            || (self.encoder.reading.is_some() && self.encoder.rate < 200_000)
        {
            NONE
        } else if structural {
            // Even a structural chain can be retired by an explicit
            // replacement that carries all outstanding writes.
            (750 * MS).max(6 * self.controller.rtt)
        } else if self.encoder.refining {
            90 * MS
        } else if self.encoder.layer.bytes > 32 * 1024 {
            // A large desktop refresh can span several flights. One
            // delayed NACK must not restart the entire access unit.
            (400 * MS).max(self.controller.rtt * 4)
        } else if self.encoder.layer.bytes > 0 {
            // Rebuilding a reference chain is much more expensive than
            // retrying a short fragment on a narrow path.
            (120 * MS).max(self.controller.rtt * 2)
        } else {
            (240 * MS).max(self.controller.rtt * 4)
        };
        // Include serialization time. On a saturated link an access
        // unit may take several RTTs just to leave the sender.
        let drain = frame.len() as u64 * 1_000_000_000 / self.controller.usable_capacity();
        self.deadline = t.saturating_add(slack).saturating_add(drain);
        let mut header = self.frame_header.take();
        let reserve = header.as_ref().map_or(0, |h| h.len());
        // A future group must not appear under the previous movie's
        // capture stamp. Only split pure exact updates.
        if self.encoder.canvas.generation > 1
            && !replacing
            && !self.encoder.refining
            // Keep the exact fallback for a rejected picture atomic too.
            && !self.encoder.layer.attempted
            && let Some(body) = group::standalone(&frame, CHUNK - reserve)?
        {
            let mut packet = vec![0; 4];
            packet.extend(self.cut.to_le_bytes());
            packet.extend(self.next.to_le_bytes());
            packet.push(GROUP | END);
            if let Some(h) = header.take() {
                packet[12] |= CHECK;
                packet.extend(h);
            }
            packet.extend(body);
            self.queue.push_back(packet);
            return Ok(());
        }
        // Ordered media already has a generation and codec timestamps.
        // The capture tap observes PTS before this redundant field is elided.
        let media = self.encoder.layer.bytes > 0;
        if self.encoder.canvas.generation > 1
            && media
            && self.controller.usable_capacity() >= 2_000_000
        {
            frame[7] |= (group::COMPACT >> 24) as u8;
            frame.drain(8..16);
        }
        // Pool adjacent small ordered records, including their tile
        // headers. Only pay the extra decode barrier on short batches.
        let pool = self.encoder.canvas.generation > 1
            && self.controller.usable_capacity() >= 2_000_000
            && frame.len() <= 8 * CHUNK;
        let compressed = if pool && !media && (512..=RECORD_LIMIT).contains(&frame.len()) {
            zstd::bulk::compress(&frame, 3).map_err(|_| -2)?
        } else {
            Vec::new()
        };
        let packed = !compressed.is_empty() && compressed.len() * 10 < frame.len() * 9;
        let data = if packed { &compressed } else { &frame };
        let mut rest = data.as_slice();
        while !rest.is_empty() {
            let capacity = if header.is_some() {
                CHUNK - reserve
            } else {
                CHUNK
            };
            let len = rest.len().min(capacity);
            let part = take(&mut rest, len)?;
            let mut b = Vec::with_capacity(HEADER + part.len());
            b.extend([0; 4]);
            b.extend(self.cut.to_le_bytes());
            b.extend((self.next + self.queue.len() as u32).to_le_bytes());
            b.push(if rest.is_empty() { END } else { 0 });
            if packed {
                b[12] |= PACKED;
            }
            if structural {
                b[12] |= STRUCTURE;
            }
            if replacing && self.queue.is_empty() {
                b[12] |= CUT;
            }
            if let Some(h) = header.take() {
                b[12] |= CHECK;
                b.extend(h);
            }
            b.extend(part);
            self.queue.push_back(b);
        }
        if self.controller.spares && self.encoder.layer.bytes > 0 && !structural {
            self.spares();
        }
        // Single-layer video consists only of base pictures. Protect
        // complete interior fragments so the receiver can infer their
        // flags and length. Never include CUT, groups or a transaction end.
        if self.encoder.layer.bytes > 0
            && !self.controller.spares
            && !structural
            && let Some(span) = rate::Controller::parity_span(self.loss_ppm)
        {
            let mut from = 0;
            for (i, packet) in self.queue.iter().enumerate() {
                if packet[12] != 0 || packet.len() != MAX {
                    from = i + 1;
                    continue;
                }
                if i + 1 - from == span {
                    let start = self.next + from as u32;
                    let end = start + span as u32;
                    let mut parity = vec![0; MAX];
                    parity[4..8].copy_from_slice(&start.to_le_bytes());
                    parity[8..12].copy_from_slice(&end.to_le_bytes());
                    parity[12] = PARITY | END;
                    for p in self.queue.range(from..=i) {
                        repair::xor(&mut parity[HEADER..], &p[HEADER..]);
                    }
                    seal(self.epoch, &mut parity);
                    self.protection.push_back((end, parity));
                    from = i + 1;
                }
            }
        }
        if self.startup && reserve == 0 && self.queue.len() > 3 {
            // The sequence and tail length fit the ordinary header.
            let mut parity = vec![0; MAX];
            let end = self.queue.len() as u32;
            let tail = (self.queue.back().unwrap().len() - HEADER) as u32;
            parity[4..8].copy_from_slice(&tail.to_le_bytes());
            parity[8..12].copy_from_slice(&end.to_le_bytes());
            parity[12] = PARITY;
            for b in &self.queue {
                repair::xor(&mut parity[HEADER..], &b[HEADER..]);
            }
            seal(self.epoch, &mut parity);
            self.parity = Some(parity);
        }
        Ok(())
    }
}
impl Endpoint for Tx {
    fn resize(&mut self, _: u64, _: u32, _: u32, epoch: u64, c: &mut Costs) -> Result<()> {
        *self = Self {
            epoch,
            stats: self.stats,
            ..Self::create(&[], c)?
        };
        Ok(())
    }
    fn packet(&mut self, t: u64, mut b: &[u8], _: u8, _: &mut Costs) -> Result<()> {
        if b.len() < 20 || !valid(self.epoch, b) {
            return Ok(());
        }
        take(&mut b, 4)?;
        let kind = word(&mut b)?;
        let next = word(&mut b)?;
        let generation = word(&mut b)?;
        let spacing = word(&mut b)?;
        if kind == PADDING_ACK {
            let p = &mut self.padding;
            if next == p.id && p.count == 10 && (4..=10).contains(&generation) {
                self.controller.padding_result(
                    p.pace,
                    (p.sent[9], p.last.saturating_sub(p.first)),
                    (p.sent[generation as usize - 1], u64::from(spacing)),
                    t.saturating_sub(p.first),
                );
                p.count = 0;
            }
            return Ok(());
        }
        if kind == INVENTORY {
            if self.check_at.is_some()
                && generation == self.encoder.canvas.generation
                && next as usize == self.page
            {
                if !b.is_empty() {
                    let missing = self.encoder.canvas.differences(self.page, b)?;
                    if !missing.is_empty() {
                        self.supersede(&missing);
                        return Ok(());
                    }
                }
                self.page += PAGE;
                self.check_at = Some(if self.page < self.encoder.canvas.grid.len() {
                    t
                } else {
                    // Continue checking after a clean sweep. Bit rot need
                    // not coincide with a source change.
                    self.page = 0;
                    t + 60_000 * MS
                });
            }
            return Ok(());
        }
        if next < self.base {
            // A later receipt overtook this one. It still says what came.
            if spacing & VIEW != 0 {
                word(&mut b)?;
            }
            if spacing & !VIEW == ARRIVALS && !b.is_empty() {
                for _ in 0..word(&mut b)? & !VIEW {
                    let seq = word(&mut b)? ^ VIEW;
                    (word(&mut b)?, word(&mut b)?);
                    self.came(t, seq);
                }
            }
            return Ok(());
        }
        if next > self.next || generation > self.encoder.canvas.generation {
            return Ok(());
        }
        let previous_high = self.received;
        let speed = self.controller.capacity;
        if kind <= self.next {
            if kind > self.received {
                self.heard = t;
            }
            if kind > self.received + 1 + GAPS as u32 {
                self.passed = self.received..kind - 1;
            }
            self.received = self.received.max(kind);
            if kind > next
                && self.encoder.surface_start
                && self.base >= self.controller.first_seq
                && self.base - self.controller.first_seq < 10
                && let Some(first) = self.flight.front()
                && !first.retried
            {
                let bytes = self
                    .flight
                    .iter()
                    .take((kind - self.base).min(10) as usize)
                    .map(|p| p.stamp.bytes)
                    .sum();
                self.controller.prefix(t, first.stamp.sent, bytes);
            }
        }
        if generation > self.acked
            && generation == self.encoder.canvas.generation
            && !self.encoder.ready
            && self.encoder.refine_at.is_none()
        {
            self.page = 0;
            self.check_at = Some(t + 1500 * MS);
        }
        if spacing & VIEW != 0 {
            word(&mut b)?; // Optional visible-area word from revision 5.
        }
        let mut report_at = 0;
        if spacing & !VIEW == ARRIVALS && !b.is_empty() {
            let count = word(&mut b)? & !VIEW;
            for _ in 0..count {
                let seq = word(&mut b)? ^ VIEW;
                let low = word(&mut b)? & !VIEW;
                let high = word(&mut b)? & !VIEW;
                let arrival = (u64::from(high) << 31) | u64::from(low);
                report_at = report_at.max(arrival);
                self.came(t, seq);
                if let Some(f) = self.flight.get(seq.wrapping_sub(self.base) as usize)
                    && !f.retried
                {
                    self.controller.arrival(t, seq, f.stamp, arrival);
                }
            }
        }
        if report_at != 0 {
            self.controller.returned(t, report_at);
        }
        self.acked = self.acked.max(generation);
        if let Some(f) = kind
            .checked_sub(self.base + 1)
            .and_then(|n| self.flight.get(n as usize))
            && !f.retried
        {
            self.seen = self.seen.max(f.stamp.sent);
        }

        // With reordered arrivals a cumulative ACK can retire packets
        // received many rounds ago. Timing the last one folds repair
        // latency into RTT, which delays the next repair even further.
        let sample = if next > self.base && next > self.controller.first_seq {
            let f = &self.flight[(next - self.base - 1) as usize];
            // A cumulative ACK after a retry is ambiguous (Karn).
            let delay = t.saturating_sub(f.sent).max(1);
            let grace = self.controller.reorder_wait();
            (!f.retried && (next > previous_high || grace == 0 || delay <= grace)).then_some(delay)
        } else {
            None
        };
        if let Some(delay) = sample {
            self.controller.feedback(delay);
        }
        // A cumulative receipt and the actual highest received packet
        // are unambiguous even when the selective gap list is truncated.
        let count = (next - self.base) as usize;
        let repaired = self.flight.iter().take(count).filter(|f| f.retried);
        if let Some(sent) = repaired.map(|f| f.sent).max().filter(|&sent| sent > self.seen) {
            (self.seen, self.heard) = (sent, t);
        }
        let high = kind
            .checked_sub(self.base + 1)
            .and_then(|n| self.flight.get(n as usize));
        for f in self.flight.iter().take(count).chain(high) {
            if f.bytes[12] & GROUP != 0 {
                self.encoder
                    .confirmed
                    .resize(self.encoder.canvas.grid.len(), 0);
                group::confirm(body(&f.bytes), &mut self.encoder.confirmed)?;
            }
        }
        // Count a gap once, on cumulative receipt. Repeated selective
        // reports must not turn a single burst into persistent high loss.
        for f in self
            .flight
            .iter()
            .take(count)
            .skip(self.controller.first_seq.saturating_sub(self.base) as usize)
        {
            if report_at != 0 && !f.retried {
                self.controller.progress(t, f.stamp, report_at);
            }
            // One that a spare made up for was lost all the same, or only late.
            // One without spares that wasn't sent again came by itself.
            let gone = f.missed && !f.came;
            let seq = u32::from_le_bytes(f.bytes[8..12].try_into().unwrap());
            if gone && !f.retried && f.parity_end.is_some() {
                self.made_up.push_back((t, seq, f.stamp));
            } else {
                Self::settle(&mut self.controller, &mut self.loss_ppm, t, seq, f.stamp, f.retried, f.retried && gone);
            }
        }
        let wait = self.controller.rtt.max(self.controller.reorder_wait());
        while let Some(&(at, seq, stamp)) = self.made_up.front()
            && t > at + wait
        {
            self.made_up.pop_front();
            Self::settle(&mut self.controller, &mut self.loss_ppm, t, seq, stamp, true, true);
        }
        let drawn = whole(self.flight.iter().take(count));
        // The start of the next one may be off the list already.
        let mut came = [(0, 0); 2];
        for f in self.flight.iter().take(count).rev() {
            let part = usize::from(came[1].0 > 0 || f.bytes[12] & (END | PARITY) == END);
            came[part] = (came[part].0 + f.bytes.len(), came[part].1.max(f.sent));
        }
        let [begun, (bytes, sent)] = came;
        self.flight.drain(..count);
        self.base = next;
        // A repair missing from the list of gaps has arrived, unless the list
        // is full and ends before it.
        let gaps = b.as_chunks::<4>().0;
        let gap = |n: usize| u32::from_le_bytes(gaps[n]);
        // A full list ends at its last gap: what came after that isn't known to have.
        let full = gaps.len() == GAPS;
        let end = if full { gap(GAPS - 1) + 1 } else { kind.max(next) };
        // A viewer also lists what it knows of only by a hint, behind all that arrived.
        let missing = (0..gaps.len()).filter(|&n| gap(n) < end).count() as u32;
        let came = end.saturating_sub(missing);
        let more = if full == self.came.0 { came.saturating_sub(self.came.1) } else { 0 };
        self.controller.came(t, more);
        self.controller.regrouped(t, |seq| seq < next || seq < end && !(0..gaps.len()).any(|n| gap(n) == seq));
        self.came = (full, if more > 0 || full != self.came.0 { came } else { self.came.1 });
        // At a small part of the speed, what the link's queue dropped would hold up
        // everything new for a second or more. If that's more than three pictures, the next one
        // stands for them all: go on from what the viewer has. A few pages would
        // only cost the same again, so those finish.
        let lost = if gaps.len() < GAPS { gaps.len() } else { self.flight.len() };
        let left = ((lost + self.queue.len()) * MAX) as u64;
        let late = left * 5 > self.controller.capacity * 2;
        let many = self.encoder.canvas.generation > self.acked + 3;
        if self.controller.capacity * 4 <= speed && late && many && self.acked > 1 {
            self.supersede(&[]);
            return Ok(());
        }
        let end = if gaps.len() < GAPS { kind } else { gap(gaps.len() - 1) };
        // What arrived whole and isn't decoded. Behind a gap it waits for the
        // repair, not for the viewer.
        let gap_at = if gaps.is_empty() { kind } else { gap(0) };
        let waiting = whole(self.flight.iter().take(gap_at.saturating_sub(next) as usize));
        let period = 1_000 * MS / self.encoder.layer.hz.max(1) as u64;
        self.behind.receipt(t, drawn, waiting, period);
        self.behind.work.drawn(t, drawn, (bytes, begun.0), sent.saturating_add(self.controller.min_rtt));
        let slow = t < self.behind.slow_until;
        let period = if slow { self.behind.period } else { period };
        let g = self.encoder.canvas.grid;
        if self.behind.work.fit(t, slow, period, g.w * g.h / 256) && slow {
            self.behind.slow_until = t;
        }
        self.encoder.layer.bearable = self.behind.work.most;
        let mut n = 0;
        for (seq, f) in (next..end).zip(&self.flight).filter(|(_, f)| f.retried) {
            while n < gaps.len() && gap(n) < seq {
                n += 1;
            }
            if (n == gaps.len() || gap(n) != seq) && f.sent > self.seen {
                (self.seen, self.heard) = (f.sent, t);
            }
        }
        while !b.is_empty() {
            let seq = word(&mut b)?;
            if let Some(f) = self.flight.get_mut(seq.wrapping_sub(self.base) as usize) {
                f.missed = true;
            }
            if let Some(f) = self.flight.get(seq.wrapping_sub(self.base) as usize)
                // Not while its spares are on the way. A viewer that keeps none
                // is sent a repair at once, unless it would come too late.
                && f.parity_end.is_none_or(|end| {
                    kind > end
                        || if self.controller.spares {
                            end < self.twice.end || t > self.spared.saturating_add(self.controller.rtt.max(self.controller.reorder_wait()))
                        } else {
                            t + self.controller.rtt / 2 < f.deadline
                        }
                })
                // A jittery forward path routinely delivers later sequences
                // first. Allow reordering before spending a repair packet.
                && t > f.sent + self.controller.reorder_wait().max(MS)
                // A packet sent after a repair has arrived, so the repair is
                // lost. After a long pause a round trip is a poor clock: it
                // still holds the pause, and every repair would wait for it.
                && (!f.retried
                    || self.seen > f.sent + self.controller.reorder_wait().max(MS)
                    || t - f.sent
                        >= self.controller.rtt
                            + if self.controller.usable_capacity() < 48_000 {
                                80 * MS
                            } else {
                                0
                            })
                && !self.repairs.contains(&seq)
            {
                self.repairs.push_back(seq);
            }
        }
        // A link that carried nothing for a while loses more than the list
        // holds, and one list a round trip is 4 Mb/s at 80 ms. A list that ends
        // in a long run says that the rest of what was passed over is lost too.
        let run = gaps.iter().rev().zip(1..).take_while(|(g, n)| u32::from_le_bytes(**g) + n == end + 1).count();
        if gaps.len() == GAPS && self.passed.contains(&end) && run >= GAPS / 2 {
            let wait = self.controller.reorder_wait().max(MS);
            let rest = end + 1..std::mem::take(&mut self.passed).end;
            self.repairs.extend(rest.filter(|seq| {
                let f = self.flight.get(seq.wrapping_sub(self.base) as usize);
                f.is_some_and(|f| !f.retried && t > f.sent + wait)
            }));
        }
        Ok(())
    }
    fn poll(&mut self, t: u64, out: &mut [u8], c: &mut Costs) -> Result<usize> {
        if t < self.controller.due {
            return Ok(0);
        }
        if self
            .protection
            .front()
            .is_some_and(|(end, _)| *end <= self.next)
        {
            let (_, p) = self.protection.pop_front().unwrap();
            if self.protection.is_empty() {
                self.spared = t;
            }
            out[..p.len()].copy_from_slice(&p);
            self.controller.sent(t, p.len());
            self.stats.fec += p.len() as u64;
            return Ok(p.len());
        }
        if self.queue.is_empty()
            && let Some(p) = self.parity.take()
            && self.controller.rtt > 60 * MS
            && self.acked == 0
        {
            out[..p.len()].copy_from_slice(&p);
            self.controller.sent(t, p.len());
            self.stats.fec += p.len() as u64;
            return Ok(p.len());
        }
        if self.check_at.is_some_and(|due| t >= due) {
            return Ok(self.check(t, out));
        }
        if t >= self.untold() {
            self.told = self.next;
            let hint = self.end_hint(self.next);
            out[..hint.len()].copy_from_slice(&hint);
            self.controller.sent(t, hint.len());
            self.stats.other += hint.len() as u64;
            return Ok(hint.len());
        }
        if t >= self.overtaken() {
            let after = self.received.saturating_sub(self.base) as usize;
            let old = |f: &Fragment| f.sent < self.seen;
            let gaps = self.flight.iter().take(1.min(after)).take_while(|f| old(f)).count();
            let tail = self.flight.iter().skip(after).take_while(|f| old(f)).count();
            let first = self.base + after as u32;
            self.repairs.extend(self.base..self.base + gaps as u32);
            self.repairs.extend(first..first + tail as u32);
        } else if t >= self.timeout() {
            self.repairs.push_back(self.base)
        }
        // Repairs are never sent faster than the rate, so they can't show that
        // it is too low, and after a large loss they may be all there is for
        // many seconds. Then a test of the link goes between them.
        if !self.repairs.is_empty()
            && self.controller.capacity != 0
            && (self.flight.len() * MAX) as u64 > 2 * self.controller.capacity
            && ((1..10).contains(&self.padding.count) || t >= self.controller.padding_at())
        {
            if !(1..10).contains(&self.padding.count) {
                self.padding.count = 0;
            }
            return Ok(self.probe(t, out, MAX));
        }
        while let Some(seq) = self.repairs.pop_front() {
            let feedback_gap = self.feedback_gap();
            let latest = self.encoder.canvas.generation;
            // A cut must rebuild every unconfirmed tile. Do not amplify
            // a single late repair into a large repaint during interaction.
            let small_flight = self.flight.len() <= 4 && self.queue.is_empty();
            if let Some(f) = self.flight.get_mut(seq.wrapping_sub(self.base) as usize) {
                // A stale NACK must not stall newer content. Only retry
                // when still useful or when no replacement exists.
                let service = (f.bytes.len() as u64 + rate::OVERHEAD) * 1_000_000_000
                    / self.controller.usable_capacity();
                if t + self.controller.rtt / 2 + service >= f.deadline
                    && self.acked > 0
                    && (self.encoder.ready || latest > f.generation)
                {
                    // Never expand a quiet tile repair into a desktop repaint.
                    if !feedback_gap
                        && small_flight
                        && t >= self.encoder.typing_until
                        && self.encoder.ready
                        && t.saturating_sub(f.sent) > 200 * MS
                        && self.encoder.layer.active.iter().all(|&x| !x)
                        && self.encoder.refine_at.is_none()
                        && service * 4 < self.controller.rtt.max(20 * MS)
                    {
                        self.supersede(&[]);
                        break;
                    }
                }
                if f.sent == t {
                    continue;
                }
                (f.retried, f.missed) = (true, true);
                f.sent = t;
                self.controller.again();
                let n = f.bytes.len();
                out[..n].copy_from_slice(&f.bytes);
                self.controller.repaired(t, n, seq, self.repairs.len());
                self.retries += 1;
                self.stats.retransmit += n as u64;
                return Ok(n);
            }
        }
        if !self.room() {
            return Ok(0);
        }
        // After a radio's bad moment pictures leave no gap for a test of the link, and
        // the rate would stay as low as it was then. So it goes between two of them.
        let test = (1..10).contains(&self.padding.count);
        if self.queue.is_empty()
            && self.controller.slowed()
            && if test { self.padding.pace > self.controller.capacity * 4 } else { t >= self.controller.padding_at() }
        {
            if !test {
                self.padding.count = 0;
            }
            return Ok(self.probe(t, out, MAX));
        }
        if self.queue.is_empty()
            && t >= self.encoder.opens().max(self.behind.hold_until)
            && (self.encoder.ready || self.encoder.refine_at.is_some_and(|due| t >= due))
        {
            self.prepare(t, c)?;
            // Release the encode charge before dating the first packet.
            return Ok(0);
        }
        let Some(mut b) = self.queue.pop_front() else {
            // One train at a time. Pictures go first and count as part of it.
            if !(1..10).contains(&self.padding.count) {
                if t < self.controller.padding_at() {
                    return Ok(0);
                }
                self.padding.count = 0;
            }
            return Ok(self.probe(t, out, MAX));
        };
        // PAIR on sequence zero was impossible with legacy packet
        // pairs. It opts in to the extended timing report.
        if self.next == 0
            || b.len() == MAX
                && self
                    .flight
                    .back()
                    .is_some_and(|p| t.saturating_sub(p.sent) <= 30_000 && p.bytes.len() == MAX)
        {
            b[12] |= PAIR;
        }
        seal(self.epoch, &mut b);
        let n = b.len();
        self.padding.bytes += n as u64 + rate::OVERHEAD;
        out[..n].copy_from_slice(&b);
        if self.encoder.refining {
            self.stats.refine += n as u64;
        } else {
            let video = if b[12] & GROUP != 0 {
                0
            } else {
                self.encoder.layer.bytes.min(n)
            };
            self.encoder.layer.bytes -= video;
            // A short motion unit fits twice within one capture interval.
            // A second paced copy can beat an entire reverse-path loss
            // report. It has the same sequence and no predictor credit.
            // For short tails a paced copy costs little more than a
            // loss hint and saves a full round trip if the tail is lost.
            let protect_tail =
                self.encoder.layer.swap || t < self.encoder.typing_until || self.loss_ppm >= 10_000;
            let copy_limit = if t < self.encoder.typing_until {
                768
            } else {
                384
            };
            if self.goes_twice(self.next) {
                // Before the spares, which need all before their group.
                let first = self.next == self.twice.start;
                let copy = (self.twice.end, b.clone());
                if first { self.protection.push_front(copy) } else { self.protection.push_back(copy) }
            } else if ((protect_tail && n <= copy_limit)
                || (video > 0
                    && self.controller.usable_capacity() < 150_000
                    && self.loss_ppm >= 20_000))
                && b[12] & !(CHECK | PAIR) == END
                && (n as u64 + rate::OVERHEAD) * 30 <= self.controller.usable_capacity()
            {
                self.protection.push_back((self.next + 1, b.clone()));
            } else if protect_tail && b[12] & END != 0 {
                // Without a successor a lost tail costs an extra capture
                // interval (or a timeout for a single sparse edit). Send
                // an empty parity range to advertise the exclusive end.
                // Older receivers ignore parity without a full XOR body.
                let end = self.next + 1;
                let hint = self.end_hint(end);
                self.protection.push_back((end, hint));
            }
            if video != 0
                && let Some(log) = &mut self.ledger
            {
                use std::io::Write;
                let _ = writeln!(log, "sent,{t},{},{video}", self.picture);
            }
            self.stats.video += video as u64;
            self.stats.tiles += (n - video) as u64;
        }
        self.controller.spare = self.encoder.layer.still;
        let stamp = self.controller.send_data(t, n, self.queue.is_empty());
        let parity_end = if self.controller.spares {
            (self.grouped.contains(&self.next) || self.goes_twice(self.next)).then_some(self.twice.end)
        } else {
            self.protection.front().and_then(|(end, p)| {
                (p[12] == PARITY | END
                    && p.len() == MAX
                    && self.next >= u32::from_le_bytes(p[4..8].try_into().unwrap()))
                .then_some(*end)
            })
        };
        self.next += 1;
        self.flight.push_back(Fragment {
            stamp,
            parity_end,
            generation: self.encoder.canvas.generation,
            deadline: self.deadline,
            bytes: b,
            sent: t,
            pts: self.pts,
            retried: false,
            missed: false,
            came: false,
        });
        Ok(n)
    }
    fn next_wakeup(&self, _: &mut Costs) -> u64 {
        if self
            .protection
            .front()
            .is_some_and(|(end, _)| *end <= self.next)
            || self.parity.is_some() && self.queue.is_empty()
            || !self.repairs.is_empty()
            || self.room() && !self.queue.is_empty()
        {
            self.controller.due
        } else {
            self.timeout()
                .min(self.untold())
                .min(if !self.queue.is_empty() || !self.room() {
                    NONE
                } else if (1..10).contains(&self.padding.count) {
                    self.controller.due
                } else {
                    self.controller.padding_at().max(self.controller.due)
                })
                .min(self.check_at.unwrap_or(NONE))
                .min(if self.room() {
                    let due = if self.encoder.ready {
                        0
                    } else {
                        self.encoder.refine_at.unwrap_or(NONE)
                    };
                    due.max(self.encoder.opens()).max(self.behind.hold_until)
                } else {
                    NONE
                })
                .max(self.controller.due)
        }
    }
    fn stats(&self, _: &mut Costs) -> Stats {
        self.stats
    }
}
#[derive(Clone)]
struct Kept {
    /// What each tile of the base holds: a canvas version, `u64::MAX` for a
    /// hole that shows video, 0 for anything else.
    holds: Vec<u64>,
    changed: Vec<bool>,
    /// What is painted each time counts as changed only if it is.
    compares: bool,
}

#[derive(Default)]
pub struct Rx {
    /// Set for a caller that keeps its base from picture to picture.
    kept: Option<Kept>,
    pub frame_header: Option<FrameHeader>,
    epoch: u64,
    canvas: Canvas,
    changed: bool,
    last_present: u64,
    deferred: bool,
    /// Leave `base` as it is while the picture on the graphics card covers
    /// all of it. Copying it costs more than drawing at 3440x1440.
    pub lean: bool,
    owed: bool,
    inventory: Option<Vec<u8>>,
    startup_xor: Vec<u8>,
    recent: VecDeque<(u32, Vec<u8>)>,
    /// Groups that aren't complete, and what all their packets add up to.
    spares: Vec<(std::ops::Range<u32>, Vec<u8>)>,
    /// What they made up for lately. If it comes after all, it was only late.
    rebuilt: VecDeque<u32>,
    packed: Vec<u8>,
    next: u32,
    pending: BTreeMap<u32, Vec<u8>>,
    groups: BTreeMap<u32, Group>,
    frame: canvas::Staging,
    timestamps: bool,
    arrivals: Vec<(u32, u64)>,
    padding: Padding,
    previous: Option<(u32, u64)>,
    spacing: u32,
    /// Tiles kept from another size, with holes and nothing new from the host yet.
    reshaped: bool,
    feedback: u64,
    last_ack: u32,
    hinted_end: u32,
    stats: Stats,
}
impl Receiver for Rx {
    fn generation(&self) -> u32 {
        self.canvas.generation
    }
    fn create(s: Stream, _: &mut Costs) -> Result<Self> {
        Ok(Self {
            canvas: Canvas::new(s.width as usize, s.height as usize),
            feedback: NONE,
            ..Self::default()
        })
    }
    fn present(
        &mut self,
        t: u64,
        out: &mut [u8],
        stride: usize,
        _: &mut Costs,
    ) -> Result<Option<u32>> {
        self.last_present = t;
        // Out-of-order groups can precede the reliable bootstrap.
        // No colour space or complete background is known until commit.
        if !self.whole() || !std::mem::take(&mut self.changed) {
            return Ok(None);
        }
        for (y, row) in self
            .canvas
            .pixels
            .chunks_exact(self.canvas.grid.w * 4)
            .enumerate()
        {
            out[y * stride..][..row.len()].copy_from_slice(row);
        }
        let g = self.canvas.grid;
        self.frame.restore_held(g, out, stride);
        for (i, slot) in self.frame.overlay.iter().enumerate() {
            if let Some(tile) = slot {
                let (x, y, w, h) = g.rect(i);
                if tile.is_empty() {
                    return Err(-4);
                } // GPU-only, use layers
                if self.frame.half {
                    // Flatten the same padded half-size overlay used by Metal.
                    for j in 0..h {
                        let start = (y + j) * stride + x * 4;
                        for (k, pixel) in out[start..start + w * 4]
                            .as_chunks_mut::<4>()
                            .0
                            .iter_mut()
                            .enumerate()
                        {
                            let offset = (j / 2 * w.div_ceil(2) + k / 2) * 4;
                            pixel.copy_from_slice(&tile[offset..offset + 4]);
                        }
                    }
                    continue;
                }
                for j in 0..h {
                    out[(y + j) * stride + x * 4..][..w * 4]
                        .copy_from_slice(&tile[j * w * 4..][..w * 4]);
                }
            }
        }
        self.paint_glyphs(out, stride);
        // Presentation may lead the ordered predictor. Apply complete
        // groups in sequence order so a late older write cannot win.
        for group in self.groups.values() {
            for (i, tile) in &group.tiles {
                let (x, y, w, h) = g.rect(*i);
                for j in 0..h {
                    out[(y + j) * stride + x * 4..][..w * 4]
                        .copy_from_slice(&tile[j * w * 4..][..w * 4]);
                }
            }
        }
        Ok(Some(self.canvas.colour))
    }
}
impl Rx {
    fn drain(&mut self, t: u64, c: &mut Costs) -> Result<()> {
        self.deferred = false;
        let mut area = 0;
        while let Some(part) = self.pending.get(&self.next) {
            // Keep one decoded image ready for scanout. Starting another
            // hardware decode here can occupy the receiver at every vsync.
            if self.whole()
                && self.changed
                && self.frame.video_pending()
                && part[0] & END != 0
            {
                self.deferred = true;
                break;
            }
            let part = self.pending.remove(&self.next).unwrap();
            if part[0] & !PAIR == 0 && part.len() == CHUNK + 1 {
                if self.recent.len() == 32 {
                    self.recent.pop_front();
                }
                self.recent.push_back((self.next, part[1..].to_vec()));
            }
            if self.canvas.generation == 0 {
                self.startup_xor.resize(CHUNK, 0);
                repair::xor(&mut self.startup_xor, &part[1..]);
            }
            self.next += 1;
            if part[0] & CUT != 0 {
                self.packed.clear();
                self.frame.supersede(&mut self.canvas);
            }
            if part[0] & GROUP != 0 {
                self.groups.remove(&(self.next - 1)).ok_or(-1)?.apply(
                    &mut self.canvas,
                    &mut self.frame,
                    part[0] & END != 0,
                )?;
            } else if part[0] & PACKED != 0 {
                if self.packed.len() + part.len() - 1 > RECORD_LIMIT {
                    return Err(-1);
                }
                self.packed.extend(&part[1..]);
                if part[0] & END != 0 {
                    let frame =
                        zstd::bulk::decompress(&self.packed, RECORD_LIMIT).map_err(|_| -2)?;
                    self.packed.clear();
                    area += self.frame.push(&mut self.canvas, &frame, true)?;
                }
            } else {
                area += self
                    .frame
                    .push(&mut self.canvas, &part[1..], part[0] & END != 0)?;
            }
            if part[0] & END != 0 {
                self.changed |= part[0] & GROUP != 0 || !self.frame.more;
                self.feedback = t;
            }
        }
        area += std::mem::take(&mut self.frame.decode_cost);
        if area > 0 {
            c.add(2, area)
        }
        if self.next - self.last_ack >= 32 {
            self.feedback = t
        }
        Ok(())
    }
}
impl Rx {
    /// Packets that a spare makes up for: the only one missing of its group. A
    /// group that is complete makes room for others.
    fn rebuild(&mut self) -> bool {
        let (next, before) = (self.next, self.pending.len());
        let mut spares = std::mem::take(&mut self.spares);
        spares.retain_mut(|(group, spare)| {
            let mut missing = group.clone().filter(|n| *n >= next && !self.pending.contains_key(n));
            let Some(hole) = missing.next() else { return false };
            if missing.next().is_some() {
                return true;
            }
            let known = |n| {
                let drained = || self.recent.iter().find(|(i, _)| *i == n).map(|(_, v)| &v[..]);
                self.pending.get(&n).map(|v| &v[1..]).or_else(drained)
            };
            let others = || group.clone().filter(|n| *n != hole);
            if others().any(|n| known(n).is_none()) {
                return true;
            }
            let mut part = vec![0; 1];
            part.append(spare);
            others().for_each(|n| repair::xor(&mut part[1..], known(n).unwrap()));
            self.pending.insert(hole, part);
            self.rebuilt.truncate(63);
            self.rebuilt.push_front(hole);
            false
        });
        self.spares = spares;
        self.pending.len() > before
    }
    fn fragment(&mut self, t: u64, cut: u32, seq: u32, b: &[u8], c: &mut Costs) -> Result<()> {
        if b[0] == PARITY | END {
            if cut == seq && b.len() == 1 && seq > self.next && seq - self.next <= MAX_WINDOW {
                self.hinted_end = self.hinted_end.max(seq);
                self.feedback = t;
                return Ok(());
            }
            // It may overtake its group, or find an older hole still open.
            if cut < seq
                && seq > self.next
                && seq - cut <= 32
                && seq - self.next < MAX_WINDOW
                && b.len() == CHUNK + 1
                && self.spares.len() < 64
            {
                self.spares.push((cut..seq, b[1..].to_vec()));
                if self.rebuild() {
                    self.feedback = t;
                    self.drain(t, c)?;
                }
            }
            return Ok(());
        }
        if b[0] & PARITY != 0 {
            if self.canvas.generation == 0
                && seq > self.next
                && (1..=CHUNK).contains(&(cut as usize))
                && b.len() == CHUNK + 1
                && (self.next + 1..seq).all(|n| self.pending.contains_key(&n))
            {
                let mut part = b.to_vec();
                part[0] = STRUCTURE;
                repair::xor(&mut part[1..], &self.startup_xor);
                for (_, other) in self.pending.range(self.next + 1..seq) {
                    repair::xor(&mut part[1..], &other[1..]);
                }
                if self.next + 1 == seq {
                    part[0] |= END;
                    part.truncate(1 + cut as usize);
                }
                self.pending.insert(self.next, part);
                self.feedback = t;
                self.drain(t, c)?;
            }
            return Ok(());
        }
        // Feedback uses the exclusive upper bound in a u32.
        if cut > seq || seq == u32::MAX || b.len() > crate::api::MAX - HEADER + 1 {
            return Err(-1);
        }
        if cut > self.next {
            while self
                .groups
                .first_key_value()
                .is_some_and(|(&seq, _)| seq < cut)
            {
                self.groups.pop_first().unwrap().1.apply(
                    &mut self.canvas,
                    &mut self.frame,
                    false,
                )?;
            }
            self.pending.retain(|&k, _| k >= cut);
            self.spares.retain(|(group, _)| group.start >= cut);
            self.next = cut;
        }
        if b.len() < 2 {
            return Err(-1);
        }
        if b[0] & PAIR != 0
            && self.spacing == 0
            && let Some((prev, time)) = self.previous
            && prev + 1 == seq
            && t > time
        {
            self.spacing = (t - time).min(u32::MAX as u64) as u32;
        }
        self.previous = Some((seq, t));
        if let Some(i) = self.rebuilt.iter().position(|n| *n == seq) {
            self.rebuilt.remove(i);
            if self.timestamps && self.arrivals.len() < 64 {
                self.arrivals.push((seq, t));
            }
        }
        if seq >= self.next && seq - self.next < MAX_WINDOW {
            self.timestamps |= seq == 0 && b[0] & PAIR != 0;
            if self.timestamps && !self.pending.contains_key(&seq) && self.arrivals.len() < 64 {
                self.arrivals.push((seq, t));
            }
            if b[0] & GROUP != 0 && !self.pending.contains_key(&seq) {
                let (group, cost) = Group::read(self.canvas.grid, &b[1..])?;
                c.add(2, cost);
                self.groups.insert(seq, group);
                self.changed = true;
            }
            self.pending.insert(seq, b.to_vec());
            if !self.spares.is_empty() {
                self.rebuild();
            }
        }
        // Request the first hole immediately instead of waiting for a
        // later video deadline. Coalesce subsequent reports normally.
        let delay = if seq > self.next && self.pending.len() == 1 {
            0
        } else if self.spacing != 0
            && self.spacing < 750_000
            && self.frame.video_pending()
            && self.pending.len() == 1
            && seq == self.next
        {
            5
        } else {
            2
        };
        self.feedback = self.feedback.min(t + delay * MS);
        self.drain(t, c)
    }
}
impl Endpoint for Rx {
    fn resize(&mut self, _: u64, w: u32, h: u32, epoch: u64, _: &mut Costs) -> Result<()> {
        *self = Self {
            epoch,
            stats: self.stats,
            canvas: Canvas::new(w as usize, h as usize),
            feedback: NONE,
            ..Self::default()
        };
        Ok(())
    }
    fn packet(&mut self, t: u64, mut b: &[u8], _: u8, c: &mut Costs) -> Result<()> {
        if !valid(self.epoch, b) {
            return Ok(());
        }
        take(&mut b, 4)?;
        let cut = word(&mut b)?;
        let seq = word(&mut b)?;
        if b[0] == PARITY | PAIR
            && cut == 0
            && seq < 10
            && [MAX, LEGACY_VALIDATE].contains(&(b.len() + HEADER - 1))
        {
            let id = word(&mut &b[1..])?;
            self.timestamps = true;
            let p = &mut self.padding;
            if id != p.id || p.count == 0 {
                *p = Padding {
                    id,
                    first: t,
                    anchor: seq,
                    ..Default::default()
                };
            }
            // A bitmap tolerates reordered arrivals without crediting
            // duplicates. Report the span of actually observed packets.
            if p.count & (1 << seq) == 0 {
                // On a narrow link even the earliest tail packets need
                // several serialization intervals. Measure the fastest
                // long prefix from the start, ignoring late stragglers.
                if p.anchor == 0 && seq >= 4 && t > p.first {
                    let bytes = u64::from(seq) * ((b.len() + HEADER - 1) as u64 + rate::OVERHEAD);
                    let pace = bytes * 1_000_000_000 / (t - p.first);
                    p.fastest = p.fastest.max(pace.min(u64::from(u32::MAX)) as u32);
                }
                p.reordered |= p.count >> seq != 0;
                p.count |= 1 << seq;
            }
            let seen = p.count.count_ones();
            if seen >= 8 && self.inventory.is_none() {
                let mut reply = vec![0; 4];
                for x in [
                    PADDING_ACK,
                    id,
                    seen,
                    t.saturating_sub(p.first).min(u64::from(u32::MAX)) as u32,
                ] {
                    reply.extend(x.to_le_bytes());
                }
                // Optional extension. Older senders ignore the trailer.
                reply.extend(u32::from(p.reordered).to_le_bytes());
                if p.reordered {
                    reply.extend(p.fastest.to_le_bytes());
                }
                self.inventory = Some(reply);
            }
            return Ok(());
        }
        if b[0] == CHECK && b.len() == 5 {
            if seq == self.canvas.generation && (cut as usize) < self.canvas.grid.len() {
                let page = self.canvas.inventory(cut as usize);
                let mut reply = vec![0; 4];
                for field in [INVENTORY, cut, seq, 0] {
                    reply.extend(field.to_le_bytes());
                }
                if crc32fast::hash(&page) != word(&mut &b[1..])? {
                    reply.extend(page);
                }
                self.inventory = Some(reply);
            }
            return Ok(());
        }
        let mut stripped;
        if b[0] & CHECK != 0 {
            if b.len() > CHUNK + 1 || b[0] & PARITY != 0 {
                return Err(-1);
            }
            let flags = b[0] & !CHECK;
            let mut rest = &b[1..];
            self.frame_header = Some(
                take(&mut rest, size_of::<FrameHeader>())?
                    .try_into()
                    .unwrap(),
            );
            stripped = vec![flags];
            stripped.extend(rest);
            // Process the stripped packet with the same window and CRC checks.
            return self.fragment(t, cut, seq, &stripped, c);
        }
        self.fragment(t, cut, seq, b, c)
    }
    fn next_wakeup(&self, _: &mut Costs) -> u64 {
        if self.inventory.is_some() || self.deferred && !self.changed {
            0
        } else {
            self.feedback
        }
    }
    fn poll(&mut self, t: u64, out: &mut [u8], c: &mut Costs) -> Result<usize> {
        if self.deferred && !self.changed {
            self.drain(t, c)?;
        }
        if let Some(mut reply) = self.inventory.take() {
            seal(self.epoch, &mut reply);
            out[..reply.len()].copy_from_slice(&reply);
            self.stats.feedback += reply.len() as u64;
            return Ok(reply.len());
        }
        if t < self.feedback {
            return Ok(0);
        }
        self.feedback = NONE;
        self.last_ack = self.next;
        let mut b = Vec::new();
        b.extend([0; 4]);
        let high = self
            .pending
            .last_key_value()
            .map_or(self.next, |(&seq, _)| seq + 1);
        b.extend(high.to_le_bytes());
        b.extend(self.next.to_le_bytes());
        b.extend(self.canvas.generation.to_le_bytes());
        // The viewer presents the entire surface. A paused presentation
        // clock advertises zero visible area until presentation resumes.
        let report = !self.frame.overlay.is_empty() || self.frame.picture.is_some();
        let spacing = if self.arrivals.is_empty() {
            self.spacing.min(ARRIVALS - 1)
        } else {
            ARRIVALS
        };
        b.extend((spacing | if report { VIEW } else { 0 }).to_le_bytes());
        if report {
            let g = self.canvas.grid;
            let view = if t.saturating_sub(self.last_present) > 500 * MS {
                0
            } else {
                (g.w.min(65535) as u32) << 16 | g.h.min(65535) as u32
            };
            b.extend(view.to_le_bytes());
        }

        // Escape in the old spacing field. Mark extension words out
        // of range for legacy NACK readers. 64 records plus 32 holes fit
        // in one datagram. A missing report never grants delivery credit.
        if !self.arrivals.is_empty() {
            b.extend((VIEW | self.arrivals.len() as u32).to_le_bytes());
            for (seq, at) in self.arrivals.drain(..) {
                b.extend((seq ^ VIEW).to_le_bytes());
                b.extend((VIEW | at as u32).to_le_bytes());
                b.extend((VIEW | (at >> 31) as u32).to_le_bytes());
            }
        }
        // Hints solicit NACKs only. They cannot advance a receipt,
        // confirm a group, or grant congestion-window credit.
        let end = high.max(std::mem::take(&mut self.hinted_end));
        for seq in (self.next..end)
            .filter(|s| !self.pending.contains_key(s))
            .take(GAPS)
        {
            b.extend(seq.to_le_bytes());
        }
        seal(self.epoch, &mut b);
        out[..b.len()].copy_from_slice(&b);
        self.stats.feedback += b.len() as u64;
        Ok(b.len())
    }
    fn stats(&self, _: &mut Costs) -> Stats {
        self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gaps_reorder_feedback_loss_and_resize() {
        let mut cost = Costs::default();
        let mut tx = Tx::create(&[], &mut cost).unwrap();
        let mut rx = Rx::create(
            Stream {
                width: 128,
                height: 128,
                surface_id: 1,
            },
            &mut cost,
        )
        .unwrap();
        let mut rng = 1u32;
        let pixels: Vec<u8> = (0..65536)
            .map(|_| {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                rng as u8
            })
            .collect();
        let dirty = [Rect {
            x: 0,
            y: 0,
            width: 128,
            height: 128,
        }];
        let info = Frame {
            width: 128,
            height: 128,
            stride: 512,
            format: BGRA8,
            colour: SRGB,
            capture_ns: 0,
            cursor: Cursor::default(),
        };
        tx.frame(
            0,
            Capture {
                info: &info,
                pixels: &pixels,
                dirty: &dirty,
            },
            &mut cost,
        )
        .unwrap();
        let mut packet = [0; MAX];
        let mut lost = None;
        let mut feedback_lost = false;
        let mut now = 0;
        for _ in 0..5000 {
            let mut c = Costs::default();
            let n = tx.poll(now, &mut packet, &mut c).unwrap();
            if n > 0 {
                if lost.is_none() {
                    lost = Some(packet[..n].to_vec())
                } else {
                    rx.packet(now, &packet[..n], 0, &mut c).unwrap();
                    if rx.canvas.generation == 0 {
                        assert!(rx.canvas.pixels.iter().all(|&x| x == 0));
                    }
                }
            }
            let n = rx.poll(now, &mut packet, &mut c).unwrap();
            if n > 0 {
                if rx.canvas.generation == 1 && !feedback_lost {
                    feedback_lost = true
                } else {
                    tx.packet(now, &packet[..n], 0, &mut c).unwrap();
                }
            }
            if tx.acked == 1 {
                break;
            }
            now += MS;
        }
        assert!(feedback_lost);
        assert_eq!(tx.acked, 1);
        assert!(tx.stats.retransmit > 0);
        assert_eq!(rx.canvas.pixels, pixels);
        rx.resize(now, 31, 17, 9, &mut cost).unwrap();
        rx.packet(now, &lost.unwrap(), 0, &mut cost).unwrap();
        assert_eq!(rx.next, 0);
        assert_eq!(rx.canvas.pixels, vec![0; 31 * 17 * 4]);
    }
    #[test]
    fn picture_budget_tracks_damage_without_pacer_feedback() {
        let (mut tx, _) = pair(320, 192);
        let pixels = vec![0; 320 * 192 * 4];
        tx.encoder.rate = 187_500;
        for t in [1, 51, 100, 151, 201, 251, 334] {
            capture(&mut tx, t * MS, &pixels, 320);
        }
        assert_eq!(tx.encoder.layer.picture_hz(), 20);
        capture(&mut tx, 1500 * MS, &pixels, 320);
        assert_eq!(tx.encoder.layer.picture_hz(), 30);
        for t in [1540, 1580, 1620] {
            capture(&mut tx, t * MS, &pixels, 320);
        }
        assert_eq!(tx.encoder.layer.picture_hz(), 25);
    }

    #[test]
    fn fast_capture_cadence_is_independent_of_a_transient_low_budget() {
        let (mut tx, _) = pair(320, 192);
        let pixels = vec![0; 320 * 192 * 4];
        let mut t = 0;
        for (step, hz) in [(16, 60), (8, 120)] {
            for i in 1..=6 {
                tx.encoder.rate = if i % 2 == 0 { 24_000 } else { 2_000_000 };
                t += step * MS;
                capture(&mut tx, t, &pixels, 320);
            }
            assert_eq!(tx.encoder.layer.picture_hz(), hz as usize);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn media_parity_repairs_one_interior_hole_without_retransmission() {
        let (mut tx, mut rx) = pair(640, 400);
        let mut state = 3u32;
        let mut frame: Vec<_> = (0..640 * 400 * 4)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect();
        tx.controller.capacity = 10_000_000;
        let mut c = Costs::default();
        capture(&mut tx, 0, &frame, 640);
        tx.prepare(0, &mut c).unwrap();
        while let Some(mut packet) = tx.queue.pop_front() {
            seal(0, &mut packet);
            rx.packet(0, &packet, 0, &mut c).unwrap();
            tx.next += 1;
        }
        assert_eq!(rx.canvas.generation, 1);
        tx.acked = 1;
        rx.changed = false;
        tx.controller.lossy(200_000, 80 * MS);
        frame.reverse();
        capture(&mut tx, 34 * MS, &frame, 640);
        tx.prepare(34 * MS, &mut c).unwrap();
        let (_, parity) = tx.protection.pop_front().unwrap();
        let hole = u32::from_le_bytes(parity[8..12].try_into().unwrap()) - 3;
        for (i, packet) in tx.queue.iter_mut().enumerate() {
            if tx.next + i as u32 == hole {
                continue;
            }
            seal(0, packet);
            rx.packet(35 * MS, packet, 0, &mut c).unwrap();
        }
        assert_eq!(rx.next, hole);
        rx.packet(36 * MS, &parity, 0, &mut c).unwrap();
        assert_eq!(rx.canvas.generation, 2);
    }
    /// A spare made up for two packets. One was only late, and a newer receipt
    /// overtook the one that says so. Only the other counts as lost.
    #[test]
    fn a_late_packet_is_not_lost() {
        let (mut tx, _) = pair(640, 400);
        tx.controller.lossy(30_000, 20 * MS);
        for seq in 0..12 {
            tx.next = seq + 1;
            let mut bytes = vec![0; MAX];
            bytes[8..12].copy_from_slice(&seq.to_le_bytes());
            tx.flight.push_back(Fragment {
                stamp: rate::Stamp { bytes: 1200, ..Default::default() },
                generation: 0,
                deadline: NONE,
                parity_end: Some(12),
                missed: false,
                came: false,
                retried: false,
                bytes,
                sent: 0,
                pts: 0,
            });
        }
        let receipt = |next: u32, came: &[u32], gaps: &[u32]| {
            let mut b = vec![0; 4];
            let words = [12, next, 0, if came.is_empty() { 0 } else { ARRIVALS }];
            words.iter().for_each(|w| b.extend(w.to_le_bytes()));
            if !came.is_empty() {
                b.extend((VIEW | came.len() as u32).to_le_bytes());
                came.iter().for_each(|n| [n ^ VIEW, VIEW | 1, VIEW].iter().for_each(|w| b.extend(w.to_le_bytes())));
            }
            gaps.iter().for_each(|n| b.extend(n.to_le_bytes()));
            seal(0, &mut b);
            b
        };
        let mut c = Costs::default();
        tx.packet(20 * MS, &receipt(3, &[], &[3, 7]), 0, &mut c).unwrap();
        tx.packet(22 * MS, &receipt(12, &[], &[]), 0, &mut c).unwrap();
        assert_eq!((tx.made_up.len(), tx.loss_ppm), (2, 0));
        tx.packet(24 * MS, &receipt(3, &[7], &[]), 0, &mut c).unwrap();
        assert_eq!((tx.made_up.len(), tx.loss_ppm), (1, 0));
        tx.packet(1000 * MS, &receipt(12, &[], &[]), 0, &mut c).unwrap();
        assert!(tx.made_up.is_empty() && tx.loss_ppm > 0);
    }
    /// However few spares there are, each full packet has one. Repairs wait only
    /// for packets that do, and until all spares have left.
    #[test]
    fn every_full_packet_has_a_spare() {
        let (mut tx, _) = pair(640, 400);
        tx.controller.lossy(2_000, 80 * MS);
        for i in 0..200u32 {
            let mut b = vec![0; if i == 199 { 500 } else { MAX }];
            b[12] = if i == 0 || i == 150 { END } else { 0 };
            tx.queue.push_back(b);
        }
        tx.spares();
        let groups: Vec<_> = tx.protection.iter().map(|(_, p)| [4, 8].map(|i| u32::from_le_bytes(p[i..i + 4].try_into().unwrap()) - tx.next)).collect();
        assert_eq!(groups.len(), 5);
        assert!(groups[0][0] == 1 && groups[4][1] == 150 && groups.windows(2).all(|g| g[0][1] == g[1][0]));
        assert!(groups.iter().all(|[a, b]| b - a <= 32));
        assert_eq!(tx.grouped, tx.next + 1..tx.next + 150);
        assert_eq!([0, 1, 198, 199].map(|n| tx.goes_twice(tx.next + n)), [true, false, false, true]);
        assert_eq!(tx.spared, NONE);
    }
    /// A spare can overtake its group, or come while an older packet is missing.
    /// The viewer keeps it until it is of use.
    #[test]
    fn spares_wait_for_their_group() {
        let plain = |seq: u32| {
            let mut b = vec![seq as u8 ^ 0x5a; MAX];
            b[4..13].fill(0);
            b[8..12].copy_from_slice(&seq.to_le_bytes());
            b
        };
        let spare = |from: u32, to: u32| {
            let mut b = vec![0; MAX];
            b[4..8].copy_from_slice(&from.to_le_bytes());
            b[8..12].copy_from_slice(&to.to_le_bytes());
            b[12] = PARITY | END;
            (from..to).for_each(|n| repair::xor(&mut b[HEADER..], &plain(n)[HEADER..]));
            b
        };
        let (_, mut rx) = pair(640, 400);
        let mut c = Costs::default();
        let mut send = |rx: &mut Rx, mut b: Vec<u8>| {
            seal(0, &mut b);
            rx.packet(MS, &b, 0, &mut c).unwrap();
        };
        // 0 is missing, and 3 and 12 with it. Nothing is taken in order yet.
        send(&mut rx, spare(1, 9));
        (1..17).filter(|n| ![3, 12].contains(n)).for_each(|n| send(&mut rx, plain(n)));
        assert_eq!(rx.pending[&3][1..], plain(3)[HEADER..]);
        assert!(!rx.pending.contains_key(&12));
        send(&mut rx, spare(9, 17));
        assert_eq!(rx.pending[&12][1..], plain(12)[HEADER..]);
        // Two of a group are more than one spare makes up for.
        send(&mut rx, spare(17, 25));
        (17..25).filter(|n| ![18, 20].contains(n)).for_each(|n| send(&mut rx, plain(n)));
        assert!(!rx.pending.contains_key(&18) && rx.next == 0);
        assert_eq!(rx.spares.len(), 1, "complete groups make room");
        send(&mut rx, plain(20));
        assert_eq!(rx.pending[&18][1..], plain(18)[HEADER..]);
        assert!(rx.spares.is_empty());
    }
    /// The diagnostic log read the words after a picture as tiles, and its
    /// error ended the session at every page of moving text.
    #[test]
    fn a_picture_with_words_is_logged_and_sent() {
        struct Coded;
        impl video::SurfaceEncoder for Coded {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                Ok((vec![2; 2_000], 30))
            }
        }
        let (w, h) = (640, 384);
        let path = std::env::temp_dir().join(format!("laminar-ledger-{}", std::process::id()));
        let (mut tx, _) = pair(w, h);
        tx.ledger = Some(std::io::BufWriter::new(std::fs::File::create(&path).unwrap()));
        tx.glyphs(true);
        tx.start_stream(w, h, true, true, true);
        tx.encoder.layer.surface = Some(Box::new(Coded));
        for frame in 0..4u64 {
            let mut p = vec![255u8; (w * h * 4) as usize];
            for (y, row) in p.chunks_exact_mut(4 * w as usize).enumerate() {
                let line = y + frame as usize;
                for x in (40..600).filter(|x| line % 16 < 10 && x % 30 < 14 && x % 5 < 3) {
                    row[4 * x..4 * x + 4].copy_from_slice(&[20, 20, 20, 255]);
                }
            }
            let t = (frame + 1) * 16 * MS;
            tx.controller.capacity = 1_250_000;
            tx.controller.min_rtt = 2 * MS;
            capture(&mut tx, t, &p, w);
            for step in 0..16 {
                while !send(&mut tx, t + step * MS).is_empty() {}
            }
        }
        tx.ledger = None;
        let log = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(log.lines().filter(|l| l.starts_with("frame,")).count() > 1, "{log}");
        assert!(tx.encoder.glyphs.as_ref().unwrap().sent(), "no picture had words");
    }
    /// A GPU decoder's viewer draws `base` only when the movie is not
    /// opaque: words painted there must not vanish when the whole screen
    /// moves.
    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn words_stay_when_a_gpu_decoder_has_the_whole_screen() {
        struct Coded;
        impl video::SurfaceEncoder for Coded {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                Ok((vec![2; 2_000], 30))
            }
        }
        struct Gpu;
        impl video::VideoDecoder for Gpu {
            fn av1(&self) -> bool {
                false
            }
            fn gpu(&self) -> bool {
                true
            }
            fn movie(&mut self, _: video::Movie<'_>) -> bool {
                true
            }
            fn decode(&mut self, _: usize, _: usize, _: &[u8], _: &mut [u8]) -> bool {
                true
            }
        }
        let (w, h) = (640, 384);
        let written = |compares: bool| {
        let (mut tx, mut rx) = pair(w, h);
        tx.glyphs(true);
        rx.glyphs(true);
        rx.set_decoder(Box::new(Gpu));
        let mut kept = vec![9; (w * h * 4) as usize];
        let mut card = kept.clone();
        tx.start_stream(w, h, true, true, true);
        tx.encoder.layer.surface = Some(Box::new(Coded));
        // Lines of words, scrolled a row a picture: every tile changes.
        let page = |dy: usize| {
            let mut p = vec![255u8; (w * h * 4) as usize];
            for line in 0..30 {
                for word in 0..20 {
                    for bar in 0..3 {
                        let (x, y) = (8 + word * 30 + bar * 5, (line * 16 + 600 - dy) % 480);
                        for row in y..(y + 10).min(h as usize) {
                            let a = 4 * (row * w as usize + x);
                            if a + 12 <= p.len() && x > 0 {
                                p[a..a + 12].copy_from_slice(&[20, 20, 20, 255].repeat(3));
                            }
                        }
                    }
                }
            }
            p
        };
        let (mut base, mut movie) = (vec![0; (w * h * 4) as usize], vec![0; (w * h * 4) as usize]);
        let (mut checked, mut all, mut written) = (0, 0, 0);
        for frame in 0..150u64 {
            let t = (frame + 1) * 16 * MS;
            tx.controller.capacity = 1_250_000;
            tx.controller.min_rtt = 2 * MS;
            // It stops, so that exact tiles come back, and moves again.
            capture(&mut tx, t, &page(if frame < 90 { frame } else { 90 + frame / 140 * 7 } as usize), w);
            for step in 0..16 {
                let t = t + step * MS;
                loop {
                    let b = send(&mut tx, t);
                    if b.is_empty() {
                        break;
                    }
                    deliver(&mut rx, t, &b);
                }
                let b = send(&mut rx, t);
                if !b.is_empty() {
                    deliver(&mut tx, t, &b);
                }
                // The same picture, for a viewer that keeps its base.
                let changed = rx.changed;
                let kept_state = rx.kept.take();
                rx.layers(t, &mut base, &mut movie).unwrap();
                rx.changed = changed;
                rx.kept = kept_state;
                if !rx.keeps_base() {
                    rx.keep_base();
                    if compares {
                        rx.compare_base();
                    }
                }
                if rx.layers(t, &mut kept, &mut movie).unwrap() {
                    let tiles = rx.take_changed();
                    (all, written) = (all + 60, written + tiles.len());
                    // A card that only gets what changed has the same picture.
                    for &(x, y, tw, th) in &tiles {
                        for row in y..y + th {
                            let line = (row * w as usize + x) * 4..(row * w as usize + x + tw) * 4;
                            card[line.clone()].copy_from_slice(&kept[line]);
                        }
                    }
                    assert!(card == kept, "picture {frame} on the card");
                    assert!(kept == base, "picture {frame}");
                }
                if rx.frame.overlay.iter().all(Option::is_some) && rx.holds_glyphs() {
                    assert!(!rx.opaque_movie(), "picture {frame}");
                    // The words are in `base`, over holes for the movie.
                    assert!(base.chunks_exact(4).any(|px| px == [20, 20, 20, 255]));
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "no picture had the whole screen and words");
        assert!(written < all, "nothing was kept");
        written
        };
        // Without the comparison all that is painted again counts as changed.
        let (plain, compared) = (written(false), written(true));
        println!("tiles to the card: {plain} without a comparison, {compared} with it");
        assert!(compared < plain);
    }

    /// `script(ms)` says whether the network delivers what it holds, there and
    /// back, and whether the viewer draws. For 3 seconds of 60 pictures each: the
    /// pictures drawn, and how old a drawn one was at the most, in ms.
    #[cfg(not(target_vendor = "apple"))]
    fn watch(script: impl Fn(u64) -> (bool, bool, bool)) -> Vec<(u32, u64)> {
        watch_losing(u64::MAX, 3, script)
    }
    /// Of so many packets one is lost.
    #[cfg(not(target_vendor = "apple"))]
    fn watch_losing(one_of: u64, seconds: usize, script: impl Fn(u64) -> (bool, bool, bool)) -> Vec<(u32, u64)> {
        watch_sizes(one_of, seconds, script, None).0
    }
    /// `takes`: a viewer that at this ms needs so many microseconds for so many bytes, from an encoder that uses its rate. Returns their mean size, too, by second.
    #[cfg(not(target_vendor = "apple"))]
    fn watch_sizes(
        one_of: u64,
        seconds: usize,
        script: impl Fn(u64) -> (bool, bool, bool),
        takes: Option<fn(u64, u64) -> u64>,
    ) -> (Vec<(u32, u64)>, Vec<u64>) {
        struct Gpu;
        impl video::VideoDecoder for Gpu {
            fn av1(&self) -> bool {
                false
            }
            fn gpu(&self) -> bool {
                true
            }
            fn movie(&mut self, _: video::Movie<'_>) -> bool {
                true
            }
            fn decode(&mut self, _: usize, _: usize, _: &[u8], _: &mut [u8]) -> bool {
                true
            }
        }
        struct Fixed(bool, u64);
        impl video::SurfaceEncoder for Fixed {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                s: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                self.1 = self.1.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let share = 60 + (self.1 >> 40) as usize % 80;
                let size = if self.0 { s.bps / 8 / s.hz.max(1) * share / 100 } else { 2_000 };
                Ok((vec![2; size.clamp(100, s.frame_limit)], 30))
            }
        }
        let (w, h) = (640, 384);
        let (mut tx, mut rx) = pair(w, h);
        rx.set_decoder(Box::new(Gpu));
        tx.start_stream(w, h, true, true, true);
        tx.encoder.layer.surface = Some(Box::new(Fixed(takes.is_some(), 7)));
        let size = (w * h * 4) as usize;
        let (mut sizes, mut busy) = (vec![0u64; 1], 0);
        let mut bytes = vec![(0, 0); seconds];
        let mut newest = None;
        let (mut base, mut movie) = (vec![0; size], vec![0; size]);
        let (mut seen, mut held, mut made) = (vec![(0, 0); seconds], [vec![], vec![]], Vec::new());
        let mut sent = 0u64;
        for ms in 0..seconds as u64 * 1000 {
            let t = (16 + ms) * MS;
            tx.controller.capacity = 12_500_000;
            tx.controller.min_rtt = 2 * MS;
            if ms == 0 || ms * 60 / 1000 != (ms - 1) * 60 / 1000 {
                let page: Vec<u8> = (0..size as u64 / 4)
                    .flat_map(|i| ((i / 7 + ms * 977).wrapping_mul(2654435761) as u32).to_le_bytes())
                    .collect();
                newest = Some((t, if ms == 0 { vec![90; size] } else { page }));
            }
            // As the hosts do: a capture replaces the one before it.
            if let Some((t, page)) = newest.take() {
                capture(&mut tx, t, &page, w);
            }
            let (delivers, answers, draws) = script(ms);
            let mut part = 0;
            loop {
                let b = send(&mut tx, t + part * MS / 20);
                // Large pictures leave over the whole millisecond.
                if b.is_empty() && takes.is_some() && part < 19 {
                    part += 1;
                    continue;
                }
                made.resize(tx.generation() as usize + 1, tx.encoder.pts);
                if b.is_empty() {
                    break;
                }
                sizes.resize(made.len(), 0);
                sizes[made.len() - 1] += b.len() as u64;
                sent += 1;
                if sent % one_of != 0 {
                    held[0].push(b);
                }
            }
            // It does nothing else while it decodes.
            if t < busy {
                continue;
            }
            if takes.is_some() {
                held[1].drain(..).for_each(|b| deliver(&mut tx, t, &b));
            }
            let known = rx.generation();
            if delivers {
                held[0].drain(..).for_each(|b| deliver(&mut rx, t, &b));
            }
            let b = send(&mut rx, t);
            if !b.is_empty() {
                held[1].push(b);
            }
            if let Some(takes) = takes
                && rx.generation() > known
            {
                busy = t + takes(ms, sizes[rx.generation() as usize]) * 1000;
            } else if answers {
                held[1].drain(..).for_each(|b| deliver(&mut tx, t, &b));
            }
            if draws && rx.layers(t, &mut base, &mut movie).unwrap() {
                let all = &mut bytes[ms as usize / 1000];
                *all = (all.0 + sizes[rx.generation() as usize], all.1 + 1);
                let second = &mut seen[ms as usize / 1000];
                second.0 += 1;
                second.1 = second.1.max((t - made[rx.generation() as usize]) / MS);
            }
        }
        eprintln!("drawn, oldest in ms, by second: {seen:?}");
        (seen, bytes.iter().map(|b| b.0 / b.1.max(1)).collect())
    }

    /// Decoding on a processor takes longer for a larger picture. The host makes
    /// them only as large as this viewer draws in time, and no smaller.
    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn a_viewer_slowed_by_large_pictures_gets_smaller_ones() {
        let all = |takes| watch_sizes(u64::MAX, 20, |_| (true, true, true), Some(takes));
        // 19 ms for 52 kB. From the 13th second on it has more time.
        let (seen, bytes) = all(|ms, n| if ms < 12_000 { 12_000 + n * 13 / 100 } else { 4_000 + n * 5 / 100 });
        eprintln!("{bytes:?}");
        assert!(seen[2..].iter().all(|s| s.0 >= 57 && s.1 <= 80), "{seen:?}");
        assert!(bytes[2..12].iter().all(|&n| (24_000..40_000).contains(&n)), "{bytes:?}");
        assert!(bytes[18] > 40_000, "{bytes:?}");
        // Fast enough, or slow at any size: nothing to gain.
        for takes in [|_, n| 7_000 + n * 13 / 100, |_, n| 30_000 + n / 1000] as [fn(u64, u64) -> u64; 2] {
            let bytes = all(takes).1;
            assert!(bytes.iter().all(|&n| n > 45_000), "{bytes:?}");
        }
    }

    /// Pictures come faster than this viewer draws them. The host makes only
    /// as many as it can draw, so they stay new.
    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn a_slow_viewer_is_sent_only_what_it_can_draw() {
        for each in [20, 25, 30, 33, 36, 48] {
            let seen = watch(|ms| (true, true, ms % each == 0));
            assert!(seen[1..].iter().all(|s| u64::from(s.0) >= 1000 / each - 2), "{each} ms: {seen:?}");
            // It is found out in half a second, and then the pile is drawn first.
            assert!(seen[2].1 <= 60 + 2 * each, "{each} ms: {seen:?}");
        }
    }

    /// Slower by so little that the pile grows for seconds.
    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn a_viewer_that_is_only_a_little_slow_stays_close_behind() {
        for each in [17, 18] {
            let seen = watch_losing(u64::MAX, 15, |ms| (true, true, ms % each == 0));
            let close = |s: &(u32, u64)| u64::from(s.0) >= 1000 / each - 2 && s.1 <= 150;
            assert!(seen[4..].iter().all(close), "{each} ms: {seen:?}");
        }
    }

    /// The host looks again every few seconds whether it still is slow. That
    /// must not cost a pile each time.
    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn a_viewer_that_stays_slow_stays_close_behind() {
        for each in [25, 33, 40] {
            // Not every picture takes the same time.
            let draws = move |ms: u64| ms % (3 * each) == 0 || ms % (3 * each) == each / 2 || ms % (3 * each) == 2 * each;
            let seen = watch_losing(u64::MAX, 20, |ms| (true, true, draws(ms)));
let close = |s: &(u32, u64)| u64::from(s.0) >= 1000 / each - 2 && s.1 <= 60 + 5 * each;
            assert!(seen[2..].iter().all(close), "{each} ms: {seen:?}");
        }
    }

    /// A packet lost somewhere behind the pile doesn't hide it.
    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn a_slow_viewer_is_found_out_where_packets_are_lost() {
        for one_of in [7, 20, 50] {
            let seen = watch_losing(one_of, 3, |ms| (true, true, ms % 25 == 0));
            assert!(seen[1..].iter().all(|s| s.0 >= 35 && s.1 <= 250), "{one_of}: {seen:?}");
        }
    }

    /// The next capture often comes while the last picture still leaves.
    #[test]
    fn a_packet_counts_for_the_capture_its_picture_is_made_of() {
        let (mut tx, _) = pair(128, 128);
        let page = |n: u32| -> Vec<u8> {
            (0..128 * 128).flat_map(|i: u32| (i + n).wrapping_mul(2654435761).to_le_bytes()).collect()
        };
        tx.controller.capacity = 12_500_000;
        capture(&mut tx, MS, &page(0), 128);
        send(&mut tx, 2 * MS);
        assert!(!send(&mut tx, 3 * MS).is_empty() && tx.queue.len() > 3);
        capture(&mut tx, 4 * MS, &page(1), 128);
        for ms in 5..30 {
            if tx.queue.is_empty() {
                break;
            }
            send(&mut tx, ms * MS);
        }
        assert!(tx.flight.len() > 4 && tx.flight.iter().all(|f| f.pts == MS));
    }

    /// Slow for half a second, as when a window opens in front of it: it catches
    /// up and draws every picture again.
    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn a_viewer_that_was_slow_for_a_moment_loses_no_rate() {
        let seen = watch(|ms| (true, true, ms % if (1000..1500).contains(&ms) { 50 } else { 8 } == 0));
        assert!(seen[0].0 >= 59 && seen[2].0 >= 59 && seen[2].1 <= 16, "{seen:?}");
    }

    /// Wi-Fi hands over three pictures at once, and once none for 300 ms.
    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn a_viewer_that_keeps_up_draws_every_picture_of_a_bunch() {
        let seen = watch(|ms| (ms % 50 == 0 && !(1050..1350).contains(&ms), true, ms % 8 == 0));
        assert!(seen[0].0 >= 56 && seen[2].0 >= 58, "{seen:?}");
    }

    /// It draws exactly as many as are captured. That isn't slow, also when a
    /// pause leaves a pile and receipts come late.
    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn a_viewer_at_the_rate_of_the_captures_is_not_slow() {
        let vsync = |ms: u64| ms * 60 / 1000 != (ms + 1) * 60 / 1000;
        for late in [1, 90] {
            let seen = watch(|ms| (!(1050..1200).contains(&ms), ms % late == 0, vsync(ms)));
            assert!(seen[2].0 >= 59, "{late} ms: {seen:?}");
        }
    }

    fn pair(w: u32, h: u32) -> (Tx, Rx) {
        let mut cost = Costs::default();
        let tx = Tx::create(&[], &mut cost).unwrap();
        let rx = Rx::create(
            Stream {
                width: w,
                height: h,
                surface_id: 1,
            },
            &mut cost,
        )
        .unwrap();
        (tx, rx)
    }

    fn capture(tx: &mut Tx, t: u64, pixels: &[u8], w: u32) {
        capture_rows(tx, t, pixels, w, (pixels.len() / 4 / w as usize) as u32);
    }

    /// A capture that changed only its first `rows`.
    fn capture_rows(tx: &mut Tx, t: u64, pixels: &[u8], w: u32, rows: u32) {
        let h = (pixels.len() / 4 / w as usize) as u32;
        let dirty = [Rect {
            x: 0,
            y: 0,
            width: w,
            height: rows,
        }];
        let info = Frame {
            width: w,
            height: h,
            stride: 4 * w as usize,
            format: BGRA8,
            colour: SRGB,
            capture_ns: t,
            cursor: Cursor::default(),
        };
        tx.frame(
            t,
            Capture {
                info: &info,
                pixels,
                dirty: &dirty,
            },
            &mut Costs::default(),
        )
        .unwrap();
    }

    fn send(endpoint: &mut impl Endpoint, t: u64) -> Vec<u8> {
        let mut b = [0; MAX];
        let n = endpoint.poll(t, &mut b, &mut Costs::default()).unwrap();
        b[..n].to_vec()
    }
    fn deliver(endpoint: &mut impl Endpoint, t: u64, b: &[u8]) {
        endpoint.packet(t, b, 0, &mut Costs::default()).unwrap();
    }
    fn bootstrap(tx: &mut Tx, rx: &mut Rx, pixels: &[u8]) {
        capture(tx, 0, pixels, 64);
        assert!(send(tx, 0).is_empty());
        deliver(rx, MS, &send(tx, MS));
        deliver(tx, 2 * MS, &send(rx, 2 * MS));
        assert_eq!(tx.acked, 1);
    }

    #[test]
    fn another_size_shows_nothing_before_the_hosts_first_picture() {
        for same in [true, false] {
            let (mut tx, mut rx) = pair(128, 128);
            let old: Vec<u8> = (0..128 * 128 * 4).map(|i| if i % 4 == 3 { 255 } else { (i / 512 * 7) as u8 }).collect();
            let mut t = 0;
            let run = |tx: &mut Tx, rx: &mut Rx, t: &mut u64| {
                for _ in 0..60 {
                    *t += MS;
                    let (a, b) = (send(tx, *t), send(rx, *t));
                    if !a.is_empty() { deliver(rx, *t, &a) }
                    if !b.is_empty() { deliver(tx, *t, &b) }
                }
            };
            capture(&mut tx, 0, &old, 128);
            run(&mut tx, &mut rx, &mut t);
            let (mut base, mut film) = (vec![0; 128 * 128 * 4], vec![0; 128 * 128 * 4]);
            assert!(rx.layers(t, &mut base, &mut film).unwrap());
            assert!(base == old);
            // Half as high: all that is left of the old picture is right, if `same`.
            let (theirs, ours) = (rx.inventory(), tx.inventory());
            assert_eq!(tx.reshape(&theirs, 128, 64), Ok(2));
            assert_eq!(rx.reshape(&ours, 128, 64), Ok(2));
            base.truncate(128 * 64 * 4);
            film.truncate(128 * 64 * 4);
            base.fill(9);
            run(&mut tx, &mut rx, &mut t);
            assert!(!rx.layers(t, &mut base, &mut film).unwrap(), "nothing from the host yet");
            assert!(base.iter().all(|b| *b == 9));
            let mut new = old[..128 * 64 * 4].to_vec();
            if !same { new[..64 * 4].fill(255) }
            t += MS;
            capture(&mut tx, t, &new, 128);
            run(&mut tx, &mut rx, &mut t);
            assert!(rx.layers(t, &mut base, &mut film).unwrap(), "same: {same}");
            assert!(base == new);
            // And then nothing more on a still screen.
            let g = rx.generation();
            t += MS;
            capture(&mut tx, t, &new, 128);
            run(&mut tx, &mut rx, &mut t);
            assert_eq!(rx.generation(), g);
        }
    }

    #[test]
    fn sparse_edits_get_priority_only_after_slow_feedback() {
        let (mut tx, _) = pair(64, 64);
        tx.encoder.batch = true;
        let pixels = [0; 64 * 64 * 4];
        capture(&mut tx, MS, &pixels, 64);
        capture(&mut tx, 101 * MS, &pixels, 64);
        assert_eq!(tx.encoder.typing_until, 0);
        tx.controller.capacity = 64_000;
        tx.controller.feedback(200 * MS);
        capture(&mut tx, 201 * MS, &pixels, 64);
        assert_eq!(tx.encoder.typing_until, 201 * MS + EDIT_WINDOW);
        capture(&mut tx, 217 * MS, &pixels, 64);
        assert_eq!(tx.encoder.typing_until, 201 * MS + EDIT_WINDOW);
        tx.acked = 1;
        capture(&mut tx, 400 * MS, &pixels, 64);
        assert_eq!(tx.encoder.typing_until, 201 * MS + EDIT_WINDOW);
    }

    #[test]
    fn host_queue_is_excluded_from_loopback_delay() {
        let (mut tx, mut rx) = pair(64, 64);
        bootstrap(&mut tx, &mut rx, &[0; 64 * 64 * 4]);
        let rate = tx.controller.usable_capacity();
        for i in 1..=5 {
            let t = i * 300 * MS;
            capture(&mut tx, t, &[i as u8; 64 * 64 * 4], 64);
            assert!(send(&mut tx, t).is_empty());
            let packet = send(&mut tx, t + MS);
            let actual = t + 181 * MS;
            tx.released(t + MS, actual);
            deliver(&mut rx, actual + MS, &packet);
            deliver(&mut tx, actual + 2 * MS, &send(&mut rx, actual + 2 * MS));
            assert_eq!(tx.acked, i as u32 + 1);
            assert_eq!(tx.controller.usable_capacity(), rate);
            assert!(tx.controller.rtt <= 2 * MS);
        }
    }

    #[test]
    fn client_cap_bounds_bootstrap_and_feedback() {
        let (mut tx, mut rx) = pair(64, 64);
        tx.set_max_bps(2_000_000);
        assert_eq!(tx.controller.usable_capacity(), 250_000);
        bootstrap(&mut tx, &mut rx, &[0; 64 * 64 * 4]);
        assert_eq!(tx.controller.usable_capacity(), 250_000);
    }

    #[test]
    fn missing_tail_hint_requests_repair_without_acknowledging_data() {
        let (mut tx, mut rx) = pair(64, 64);
        bootstrap(&mut tx, &mut rx, &[0; 64 * 64 * 4]);
        tx.controller.min_rtt = 60 * MS;
        tx.loss_ppm = 10_000; // Continuous low-loss video omits tail hints.
        let seq = tx.next;
        let mut packet = vec![0; MAX];
        packet[8..12].copy_from_slice(&seq.to_le_bytes());
        packet[12] = END;
        tx.queue.push_back(packet);
        let lost = send(&mut tx, 10 * MS);
        let hint = send(&mut tx, 11 * MS);
        assert_eq!(hint.len(), HEADER);
        deliver(&mut rx, 41 * MS, &hint);
        let feedback = send(&mut rx, 41 * MS);
        assert_eq!(&feedback[4..8], &seq.to_le_bytes());
        deliver(&mut tx, 71 * MS, &feedback);
        assert_eq!(tx.base, seq);
        assert_eq!(tx.received, seq);
        assert_eq!(tx.repairs.front(), Some(&seq));
        assert_eq!(send(&mut tx, 72 * MS), lost);
        assert!(send(&mut rx, 73 * MS).is_empty());
    }

    #[test]
    fn small_keyboard_echo_is_paced_twice_with_one_sequence() {
        let (mut tx, mut rx) = pair(64, 64);
        bootstrap(&mut tx, &mut rx, &[0; 64 * 64 * 4]);
        tx.controller.min_rtt = 60 * MS;
        tx.controller.capacity = 180_000;
        tx.controller.due = 10 * MS;
        tx.keyboard_input(5 * MS);
        let seq = tx.next;
        let mut packet = vec![0; 600];
        packet[8..12].copy_from_slice(&seq.to_le_bytes());
        packet[12] = CHECK | END;
        tx.queue.push_back(packet);
        let first = send(&mut tx, 10 * MS);
        assert_eq!(first.len(), 600);
        let due = tx.controller.due;
        assert!(due > 10 * MS);
        assert!(send(&mut tx, due - 1).is_empty());
        assert_eq!(send(&mut tx, due), first);
        assert_eq!(tx.next, seq + 1);
        assert_eq!(tx.flight.len(), 1);
    }

    #[test]
    fn keyboard_does_not_starve_idle_refinement() {
        let (mut tx, _) = pair(64, 64);
        tx.encoder.refine_at = Some(100 * MS);
        tx.keyboard_input(90 * MS);
        assert_eq!(tx.encoder.refine_at, Some(100 * MS));
        tx.keyboard_input(90 * MS);
        assert_eq!(tx.encoder.refine_at, Some(100 * MS));
        tx.encoder.ready = true;
        assert_eq!(tx.next_wakeup(&mut Costs::default()), 0);
    }

    #[test]
    fn live_reading_precedes_background_and_survives_long_ack() {
        let (mut tx, mut rx) = pair(512, 128);
        tx.progressive();
        tx.reading_region(Some(Rect {
            x: 448,
            y: 64,
            width: 64,
            height: 64,
        }));
        let mut state = 1u32;
        let pixels: Vec<_> = (0..512 * 128 * 4)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect();
        capture(&mut tx, 0, &pixels, 512);
        tx.prepare(0, &mut Costs::default()).unwrap();
        assert_eq!(tx.encoder.canvas.versions[15], 1);
        assert_eq!(tx.encoder.canvas.versions[0], 0);
        assert!(tx.encoder.refine_at.is_some());
        assert_eq!(tx.encoder.layer.bytes, 0);
        let bytes = send(&mut tx, MS);
        deliver(&mut rx, 80 * MS, &bytes);
        let ack = send(&mut rx, 83 * MS);
        let mut delivery = Delivery::default();
        delivery
            .feedback(&mut tx, 165 * MS, &ack, &mut Costs::default())
            .unwrap();
        assert_eq!(tx.controller.capacity, 0, "one packet is not a train");
        assert!(!send(&mut tx, 170 * MS).is_empty());
        assert!(tx.timeout() >= 370 * MS);
        let retry = send(&mut tx, 700 * MS);
        assert!(tx.flight[0].retried);
        deliver(&mut rx, 701 * MS, &retry);
        let ack = send(&mut rx, 704 * MS);
        let before_retry_ack = tx.controller.usable_capacity();
        delivery
            .feedback(&mut tx, 705 * MS, &ack, &mut Costs::default())
            .unwrap();
        assert_eq!(tx.base, 2);
        assert_eq!(tx.controller.usable_capacity(), before_retry_ack);
    }

    /// Sends 200 packets over a path of 5 ms each way. `lost` says which ones
    /// don't get through, the packets themselves (0) or their repairs (1, 2...),
    /// and `late` how much longer the others take.
    /// Returns when the viewer had the last one, and how many were repairs.
    fn tail(
        lost: impl Fn(u32, u8) -> bool,
        late: impl Fn(u64, u32) -> u64,
        reorder: u64,
    ) -> (u64, u64) {
        let (mut tx, _) = pair(1920, 1080);
        let c = &mut Costs::default();
        (tx.controller.capacity, tx.controller.samples) = (12_500_000, 9);
        (tx.controller.reorder, tx.controller.reordered) = (reorder, 1000 * MS);
        // The round trip still holds the last pause.
        (tx.controller.min_rtt, tx.controller.rtt) = (10 * MS, 270 * MS);
        let start = 1000 * MS;
        for seq in 0..200u32 {
            let mut bytes = vec![0; MAX];
            bytes[4..8].copy_from_slice(&seq.to_le_bytes());
            seal(tx.epoch, &mut bytes);
            let sent = start + u64::from(seq) * 100_000;
            tx.flight.push_back(Fragment {
                stamp: rate::Stamp { sent, bytes: 1200, pace: 12_500_000, limited: false, spare: false },
                generation: 0,
                deadline: NONE,
                parity_end: None,
                missed: false,
                came: false,
                retried: false,
                bytes,
                sent,
                pts: 0,
            });
        }
        tx.next = 200;
        let mut wire: Vec<(u64, u32)> = (0..200)
            .filter(|&n| !lost(n, 0))
            .map(|n| (start + u64::from(n) * 100_000 + 5 * MS, n))
            .map(|(at, n)| (at + late(at, n), n))
            .collect();
        let (mut back, mut have, mut report, mut told) = (Vec::new(), [false; 200], start, None);
        let (mut now, mut b, mut copies) = (start + 20 * MS, [0; MAX], [0; 200]);
        while have.contains(&false) {
            assert!(now < start + 5000 * MS, "never repaired");
            wire.retain(|&(at, n)| {
                have[n as usize] |= at <= now;
                at > now
            });
            // The viewer reports every 5 ms: all before `next`, some up to
            // `high`, and the gaps between them.
            if now >= report {
                report = now + 5 * MS;
                let next = have.iter().position(|h| !h).unwrap_or(200) as u32;
                let high = have.iter().rposition(|h| *h).map_or(0, |n| n as u32 + 1);
                let high = if told.is_some_and(|at| at <= now) { 200 } else { high };
                let gaps = (next..high).filter(|&n| !have[n as usize]).take(GAPS);
                let words: Vec<u32> = [0, high.max(next), next, 0, 0].into_iter().chain(gaps).collect();
                let mut ack: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
                seal(tx.epoch, &mut ack);
                back.push((now + 5 * MS, ack));
            }
            while back.first().is_some_and(|(at, _)| *at <= now) {
                tx.packet(now, &back.remove(0).1, 0, c).unwrap();
            }
            while tx.controller.due <= now && (now >= tx.timeout().min(tx.untold()) || !tx.repairs.is_empty()) {
                if tx.poll(now, &mut b, c).unwrap() == 0 {
                    break;
                }
                let n = u32::from_le_bytes(b[4..8].try_into().unwrap());
                let at = now + 5 * MS;
                if b[12] == PARITY | END {
                    told = Some(at + late(at, 199));
                    continue;
                }
                copies[n as usize] += 1;
                if !lost(n, copies[n as usize]) {
                    wire.push((at + late(at, n), n));
                }
            }
            now += MS / 10;
        }
        (now - start, tx.retries)
    }
    #[test]
    fn a_lost_tail_is_repaired_once_a_repair_gets_through() {
        // A pause swallows packets 40 to 49 and everything after 70.
        let (took, repairs) = tail(|n, copy| copy == 0 && ((40..50).contains(&n) || n >= 70), |_, _| 0, 0);
        assert!(took < 100 * MS && repairs <= 145, "{} ms, {repairs} repairs", took / MS);
    }
    #[test]
    fn a_tail_lost_whole_is_repaired_at_once() {
        // A pause swallows the last 130 packets, and nothing later arrives. Until
        // 24 Dec 2026 the first repair took two round trips, 0.5 s here, as the
        // viewer didn't know that anything was missing.
        let (took, repairs) = tail(|n, copy| copy == 0 && n >= 70, |_, _| 0, 0);
        assert!(took < 80 * MS && repairs <= 135, "{} ms, {repairs} repairs", took / MS);
    }
    #[test]
    fn a_loss_longer_than_a_list_of_gaps_is_repaired_at_once() {
        // A receipt lists 32 gaps. Until 23 Dec 2026 each round trip repaired
        // that many: 96 ms here, and a second at 80 ms of round trip. The nine
        // that came before the receipt go again too.
        let (took, repairs) = tail(|n, copy| copy == 0 && (40..190).contains(&n), |_, _| 0, 0);
        assert!(took < 60 * MS && repairs < 160, "{} ms, {repairs} repairs", took / MS);
    }
    #[test]
    fn a_repair_lost_before_others_got_through_is_sent_again() {
        // Packets 40 to 49 are lost, and the first repair of 40 too.
        let lost = |n, copy| copy == 0 && (40..50).contains(&n) || copy == 1 && n == 40;
        let (took, repairs) = tail(lost, |_, _| 0, 0);
        assert!(took < 60 * MS && repairs <= 12, "{} ms, {repairs} repairs", took / MS);
    }
    #[test]
    fn a_late_tail_is_not_repaired_in_vain() {
        let lost = |n, copy| copy == 0 && (40..50).contains(&n);
        // Wi-Fi sends nothing until 60 ms, then what waited, in order.
        let paused = |at: u64, _: u32| (1060 * MS).saturating_sub(at);
        // Repairs overtake the packets after 70 by up to 8 ms.
        let overtaken = |at: u64, n: u32| if n < 70 { 0 } else { (1038 * MS).saturating_sub(at) };
        // Every other packet takes 4 ms longer than its neighbour, on a path
        // that is known to reorder.
        let swapped = |_: u64, n: u32| u64::from(n % 2) * 4 * MS;
        for (name, late, reorder) in [
            ("paused", &paused as &dyn Fn(u64, u32) -> u64, 0),
            ("overtaken", &overtaken, 0),
            ("swapped", &swapped, 4 * MS),
        ] {
            let (_, repairs) = tail(lost, late, reorder);
            assert_eq!(repairs, 10, "{name}");
        }
    }

    #[test]
    fn a_lost_repair_is_sent_again_once_a_later_packet_arrives() {
        let (mut tx, _) = pair(64, 64);
        // A long pause has just ended, and the round trip still holds it.
        tx.controller.rtt = 700 * MS;
        tx.controller.min_rtt = 10 * MS;
        tx.controller.capacity = 10_000_000;
        tx.controller.samples = 9;
        let packet = |seq: u32, sent: u64| Fragment {
            stamp: rate::Stamp { sent, bytes: 1000, pace: 1, limited: true, spare: false },
            generation: 0,
            deadline: NONE,
            parity_end: None,
            missed: false,
            came: false,
            retried: false,
            bytes: vec![seq as u8; 100],
            sent,
            pts: 0,
        };
        for (seq, sent) in [(0, 0), (1, MS), (2, 60 * MS)] {
            tx.flight.push_back(packet(seq, sent));
        }
        tx.next = 3;
        // The receiver has everything up to `high` but packet zero.
        let report = |tx: &mut Tx, t: u64, high: u32| {
            let words = [0, high, 0, 0, 0, 0];
            let mut ack: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            seal(tx.epoch, &mut ack);
            Delivery::default().feedback(tx, t, &ack, &mut Costs::default()).unwrap();
            tx.repairs.drain(..).collect::<Vec<_>>()
        };
        assert_eq!(report(&mut tx, 20 * MS, 2), [0], "a gap is repaired");
        (tx.flight[0].retried, tx.flight[0].sent) = (true, 20 * MS);
        assert!(report(&mut tx, 40 * MS, 2).is_empty(), "the repair may be on its way");
        assert_eq!(report(&mut tx, 80 * MS, 3), [0], "a later packet overtook it");
        (tx.flight[0].retried, tx.flight[0].sent) = (true, 80 * MS);
        assert!(report(&mut tx, 100 * MS, 3).is_empty(), "only once for each repair");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn live_movie_settles_text_and_odd_edges() {
        let (mut tx, mut rx) = pair(321, 259);
        // Exercise the sparse overlay itself, without the first-paint probe.
        tx.encoder.layer.prepare(rx.canvas.grid);

        let mut seed = 17u32;
        let mut pixels: Vec<_> = (0..321 * 259)
            .flat_map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed | 0xff000000).to_le_bytes()
            })
            .collect();
        let text: Vec<_> = (0..64 * 64)
            .flat_map(|i| if i % 8 < 4 { [0, 0, 0, 255] } else { [255; 4] })
            .collect();
        let grid = rx.canvas.grid;
        grid.write(&mut pixels, 0, &text);
        capture(&mut tx, 0, &pixels, 321);
        let mut base = vec![0; pixels.len()];
        let mut movie = base.clone();
        let mut moving = false;
        for t in (0..3000).map(|v| v * MS) {
            let data = send(&mut tx, t);
            if !data.is_empty() {
                deliver(&mut rx, t, &data);
            }
            let ack = send(&mut rx, t);
            if !ack.is_empty() {
                deliver(&mut tx, t, &ack);
            }
            if rx.layers(t, &mut base, &mut movie).unwrap() {
                if rx.movie_size() == (321, 259) {
                    if movie[3] == 0 {
                        assert_eq!(grid.read(&base, 0), text);
                    }
                    // Partial refinement can already have paid the second tile.
                    if !moving {
                        assert_eq!(movie[64 * 4 + 3], 255);
                    }
                    moving = true;
                } else if moving {
                    assert_eq!(base, pixels);
                    assert_eq!(rx.movie_size(), (0, 0));
                    return;
                }
            }
        }
        panic!("missing video or refinement");
    }

    /// The same packets to a viewer that keeps pictures on the graphics chip and
    /// to one that copies them out. Both have to show the same.
    #[cfg(target_os = "macos")]
    #[test]
    fn pictures_on_the_chip_show_what_copied_ones_do() {
        // A session with words of their own over the video, and one that
        // settles its text as exact tiles.
        let (covered, mixed, _) = chip_beside_copied(true);
        assert!(covered > 20 && mixed > 40, "{covered} alone, {mixed} under exact pixels");
        let (covered, mixed, exact) = chip_beside_copied(false);
        assert!(covered > 20 && mixed > 5, "{covered} alone, {mixed} under exact tiles");
        assert!(exact > 100, "{exact} exact tiles of still words");
    }
    #[cfg(target_os = "macos")]
    fn chip_beside_copied(words: bool) -> (usize, usize, usize) {
        let (w, h) = (640usize, 384usize);
        let g = canvas::Grid { w, h };
        let (mut tx, mut chip) = pair(w as u32, h as u32);
        let (_, mut copied) = pair(w as u32, h as u32);
        copied.epoch = chip.epoch;
        tx.glyphs(words);
        for rx in [&mut chip, &mut copied] {
            rx.glyphs(words);
            rx.direct_video();
        }
        chip.metal(true);
        chip.lean = true;
        if words {
            tx.start_stream(w as u32, h as u32, true, true, true);
        } else {
            tx.encoder.layer.prepare(g);
        }
        // A soft picture that moves, beside a page of words that stands still or
        // scrolls. Then only a part of it moves, and at last nothing.
        let page = 256;
        let screen = |frame: usize| {
            let phase = frame / 40;
            let mut p = Vec::with_capacity(w * h * 4);
            for y in 0..h {
                for x in 0..w {
                    if x < page && phase > 0 {
                        p.extend([255; 4]);
                        continue;
                    }
                    let moves = phase != 2 || (330..500).contains(&x) && (90..300).contains(&y);
                    let at = if moves { x + frame * 5 } else { x };
                    let wave = |n: usize| ((at * n + y * 2) % 512).abs_diff(256).min(255) as u8;
                    p.extend([wave(1), wave(2), wave(3), 255]);
                }
            }
            let up = if phase == 3 { frame } else { 0 };
            for line in (0..20).filter(|_| phase > 0) {
                for word in 0..8 {
                    for bar in 0..5 {
                        let (x, y) = (8 + word * 30 + bar * 5, (line * 16 + 640 - up) % 320 + 20);
                        for row in y..y + 10 {
                            p[4 * (row * w + x)..][..12].copy_from_slice(&[20, 20, 20, 255].repeat(3));
                        }
                    }
                }
            }
            p
        };
        let blank = || vec![0u8; w * h * 4];
        let (mut base, mut unused) = (blank(), blank());
        let (mut base2, mut movie2) = (blank(), blank());
        let (mut covered, mut mixed, mut settled, mut lost, mut last) = (0, 0, 0, 0u32, blank());
        for frame in 0..400usize {
            let t = (frame as u64 + 1) * 16 * MS;
            tx.controller.capacity = 2_500_000;
            tx.controller.min_rtt = 2 * MS;
            if frame <= 160 {
                last = screen(frame);
                capture(&mut tx, t, &last, w as u32);
            }
            for step in 0..16 {
                let t = t + step * MS;
                loop {
                    let b = send(&mut tx, t);
                    if b.is_empty() {
                        break;
                    }
                    lost += 1;
                    // Every packet of a tenth of a second now and then.
                    if frame % 50 > 45 && frame < 160 {
                        continue;
                    }
                    deliver(&mut chip, t, &b);
                    deliver(&mut copied, t, &b);
                }
                let b = send(&mut chip, t);
                send(&mut copied, t);
                if !b.is_empty() {
                    deliver(&mut tx, t, &b);
                }
                let shown = chip.layers(t, &mut base, &mut unused).unwrap();
                assert_eq!(shown, copied.layers(t, &mut base2, &mut movie2).unwrap());
                if !shown {
                    continue;
                }
                let all: Vec<_> = (0..g.len()).collect();
                let mut one = match &chip.frame.chip {
                    Some(picture) => {
                        let mut out = blank();
                        for (i, tile) in all.iter().zip(picture.tiles(g, &all).unwrap()) {
                            g.write(&mut out, *i, &tile);
                        }
                        out
                    }
                    None => blank(),
                };
                // A picture on the chip that covers everything is drawn alone.
                let whole = chip.on_chip() && chip.opaque_movie();
                covered += usize::from(whole);
                mixed += usize::from(chip.on_chip() && !whole);
                let over = |to: &mut [u8], from: &[u8]| {
                    for (to, from) in to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0) {
                        if from[3] != 0 {
                            *to = *from;
                        }
                    }
                };
                if !whole {
                    over(&mut one, &base);
                    if !chip.on_chip() && chip.movie_size().0 != 0 {
                        over(&mut one, &unused);
                    }
                }
                let mut two = base2.clone();
                if copied.movie_size().0 != 0 {
                    over(&mut two, &movie2);
                }
                for i in 0..g.len() {
                    let (a, b) = (g.read(&one, i), g.read(&two, i));
                    if chip.frame.overlay.get(i).is_none_or(Option::is_none) {
                        assert!(a == b, "exact tile {i} of picture {frame}");
                        settled += usize::from(g.rect(i).0 < page && a == g.read(&last, i));
                        continue;
                    }
                    let off: usize = a.iter().zip(&b).map(|(a, b)| a.abs_diff(*b) as usize).sum();
                    assert!(off < 3 * a.len(), "tile {i} of picture {frame} is off by {}", off as f32 / a.len() as f32);
                }
            }
        }
        let left = |rx: &Rx| rx.frame.overlay.iter().map(Option::is_some).collect::<Vec<_>>();
        assert_eq!(left(&chip), left(&copied));
        eprintln!("{covered} pictures alone, {mixed} under exact pixels, {settled} exact tiles, {lost} packets");
        // Another size starts without a picture, and keeps the next one again.
        chip.reshape(&vec![0; g.len() * 8], w, h).unwrap();
        assert!(chip.frame.metal && !chip.on_chip() && chip.picture().is_null());
        (covered, mixed, settled)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_surface_starts_in_hevc_and_refines_text() {
        let (mut tx, _) = pair(256, 128);
        tx.start_stream(256, 128, true, true, true);
        tx.av1_capabilities(true);
        assert_eq!(tx.surface_format(256, 128), (256, 128, false));
        assert!(tx.start_with_surface());
        let pixels = [0, 0, 0, 255, 255, 255, 255, 255].repeat(256 * 128 / 2);
        capture(&mut tx, MS, &pixels, 256);
        let e = &mut tx.encoder;
        e.rate = 50_000_000;
        let (first, _) = e.encode(0).unwrap();
        assert_eq!(e.reason, "video-start");
        assert_eq!(first[FRAME_HEADER], 255);
        assert_eq!(first[FRAME_HEADER + 5] & 15, 2);
        e.rate = 1_000_000;
        e.encode(1).unwrap();
        assert!(!e.layer.active.contains(&true));
        assert_eq!(e.canvas.pixels, pixels);
    }

    #[test]
    fn legacy_padded_peers_receive_only_tiles() {
        let (mut tx, _) = pair(321, 259);
        tx.start_stream(321, 259, true, false, false);
        assert!(tx.encoder.tiles_only);
        assert!(!tx.encoder.batch);
        tx.start_stream(321, 259, true, true, false);
        assert!(!tx.encoder.tiles_only);
        assert!(tx.encoder.batch);
        tx.start_stream(2560, 1440, true, false, true);
        assert!(!tx.encoder.tiles_only);
        tx.start_stream(2560, 1440, true, false, false);
        assert!(tx.encoder.tiles_only);
    }

    #[test]
    fn first_gap_requests_immediate_repair_without_predictor_credit() {
        let (mut tx, mut rx) = pair(64, 64);
        let mut packet = vec![0; MAX];
        packet[8..12].copy_from_slice(&1u32.to_le_bytes());
        seal(rx.epoch, &mut packet);
        deliver(&mut rx, 80 * MS, &packet);
        let nack = send(&mut rx, 80 * MS);
        assert_eq!(nack.len(), 24);
        assert_eq!(&nack[20..], &0u32.to_le_bytes());
        assert_eq!(rx.generation(), 0);
        tx.controller.feedback(80 * MS);
        tx.queue.push_back(vec![0; MAX]);
        tx.queue.push_back(packet);
        let first = send(&mut tx, 90 * MS);
        send(&mut tx, 110 * MS);
        tx.acked = 1;
        tx.encoder.ready = true;
        deliver(&mut tx, 150 * MS, &nack);
        assert_eq!(first, send(&mut tx, 151 * MS));
        assert_eq!(tx.retries, 1);
        assert_eq!(tx.base, 0);
    }

    #[test]
    fn inline_first_fragment_survives_a_retry_and_a_group_ack() {
        let (mut tx, mut rx) = pair(64, 64);
        let mut pixels = vec![128; 64 * 64 * 4];
        bootstrap(&mut tx, &mut rx, &pixels);
        pixels[3] ^= 1;
        tx.frame_header = Some([91; 68]);
        capture(&mut tx, 10 * MS, &pixels, 64);
        assert!(send(&mut tx, 10 * MS).is_empty());
        let original = send(&mut tx, 11 * MS);
        assert_eq!(original[12] & (CHECK | GROUP), CHECK | GROUP);
        tx.frame_header = Some([92; 68]);
        tx.repairs.push_back(tx.base);
        let retry = send(&mut tx, 15 * MS);
        assert_eq!(original, retry);
        deliver(&mut rx, 16 * MS, &retry);
        assert_eq!(rx.frame_header.take(), Some([91; 68]));
        deliver(&mut tx, 17 * MS, &send(&mut rx, 17 * MS));
        assert_eq!(tx.acked, 2);
        assert_eq!(rx.canvas.pixels, pixels);
    }

    #[test]
    fn quiet_repairs_use_the_full_window_until_queue_pressure() {
        let mut tx = Tx::default();
        tx.controller.capacity = 220_000;
        tx.controller.min_rtt = 80 * MS;
        tx.encoder.refining = true;
        tx.encoder.reading = Some(crate::api::Rect {
            x: 0,
            y: 0,
            width: 256,
            height: 128,
        });
        tx.next = tx.base + 8;
        assert!(tx.room());
        tx.encoder.queued = true;
        assert!(!tx.room());
        tx.received = tx.next - 1;
        assert!(!tx.room(), "selective receipts must not bypass the cap");
        tx.received = tx.base;
        tx.encoder.queued = false;
        tx.keyboard_input(0);
        assert!(!tx.room());
        tx.encoder.peripheral_motion = true;
        assert!(tx.room());
        tx.encoder.queued = true;
        assert!(!tx.room());
        tx.encoder.queued = false;
        tx.encoder.peripheral_motion = false;
        tx.encoder.now = 200 * MS;
        assert!(tx.room());
    }

    #[cfg(target_os = "macos")]
    /// Motion over the whole display on a LAN whose receipts take 7 ms, as
    /// measured between a Mac and a Windows PC. Returns pictures shown per second.
    fn motion(key_every: Option<u64>) -> usize {
        let (w, h) = (640, 384);
        let (mut tx, mut rx) = pair(w, h);
        tx.start_stream(w, h, true, true, true);
        tx.controller.capacity = 11_000_000;
        tx.controller.min_rtt = 7 * MS;
        let mut wire = VecDeque::new();
        let mut back = VecDeque::new();
        let mut x = 19u32;
        let noise: Vec<u8> = (0..w * h * 4 + 400_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8 & 63
            })
            .collect();
        let mut shown = 0;
        let (mut base, mut movie) = (vec![0; (w * h * 4) as usize], vec![0; (w * h * 4) as usize]);
        for step in 0..20_000 {
            let t = MS + step * MS / 10;
            if step % 167 == 0 {
                // New detail in each picture, so that none is cheap.
                let from = (step / 167 * 1604) as usize;
                capture(&mut tx, t, &noise[from..][..(w * h * 4) as usize], w);
            }
            if key_every.is_some_and(|n| step % (n * 10) == 0) {
                tx.foreground_input(t);
                tx.keyboard_input(t);
            }
            loop {
                let b = send(&mut tx, t);
                if b.is_empty() {
                    break;
                }
                wire.push_back((t + 7 * MS / 2, b));
            }
            while wire.front().is_some_and(|x| x.0 <= t) {
                deliver(&mut rx, t, &wire.pop_front().unwrap().1);
            }
            let b = send(&mut rx, t);
            if !b.is_empty() {
                back.push_back((t + 7 * MS / 2, b));
            }
            while back.front().is_some_and(|x| x.0 <= t) {
                deliver(&mut tx, t, &back.pop_front().unwrap().1);
            }
            if rx.layers(t, &mut base, &mut movie).unwrap() && t >= 1000 * MS {
                shown += 1;
            }
        }
        shown
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn held_keys_do_not_slow_a_moving_picture() {
        let (still, held) = (motion(None), motion(Some(33)));
        assert!(still >= 57, "{still} fps without input");
        assert!(held >= 57, "{held} fps with a key held");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn what_a_key_opens_goes_out_at_the_speed_of_the_link() {
        // Until 22 Dec 2026 a single change went out at six packets a round
        // trip: a new screen took 1.6 s at 9 Mb/s and 40 ms.
        struct Coded;
        impl video::SurfaceEncoder for Coded {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                Ok((vec![2; 30_000], 30))
            }
        }
        let (w, h) = (640, 384);
        // A sixth of the screen, as a menu, and all of it.
        for rows in [64, h] {
            let (mut tx, mut rx) = pair(w, h);
            tx.start_stream(w, h, true, true, true);
            tx.controller.capacity = 1_100_000;
            tx.controller.min_rtt = 40 * MS;
            let mut pixels = vec![255; (w * h * 4) as usize];
            capture(&mut tx, MS, &pixels, w);
            for t in 1..1000 {
                let t = t * MS;
                loop {
                    let b = send(&mut tx, t);
                    if b.is_empty() {
                        break;
                    }
                    deliver(&mut rx, t, &b);
                }
                let b = send(&mut rx, t);
                if !b.is_empty() {
                    deliver(&mut tx, t, &b);
                }
            }
            tx.controller.capacity = 1_100_000;
            tx.controller.min_rtt = 40 * MS;
            tx.encoder.layer.surface = Some(Box::new(Coded));
            tx.keyboard_input(1000 * MS);
            for (i, p) in pixels[..(w * rows * 4) as usize].iter_mut().enumerate() {
                *p = (i as u32).wrapping_mul(2654435761).to_be_bytes()[0];
            }
            capture_rows(&mut tx, 1000 * MS, &pixels, w, rows);
            // No receipt can be back yet.
            let sent = (0..400).filter(|i| !send(&mut tx, 1000 * MS + i * MS / 10).is_empty());
            let sent = sent.count();
            assert!(sent >= 20, "{sent} packets in a round trip, {rows} rows");
        }
    }

    #[test]
    fn remote_timeout_keeps_pacing_without_forgiving_missing_data() {
        let mut tx = Tx::default();
        tx.controller.capacity = 160_000;
        tx.controller.min_rtt = 80 * MS;
        tx.encoder.canvas.generation = 3;
        tx.acked = 2;
        tx.queue.resize(100, vec![0; 800]);
        for _ in 0..tx.controller.window() {
            let due = tx.controller.due;
            assert_eq!(send(&mut tx, due).len(), 800);
        }
        assert!(!tx.room());
        for _ in 0..2 {
            let due = tx.timeout();
            assert_eq!(send(&mut tx, due).len(), 800);
            assert!(tx.room());
        }
        while tx.room() {
            let due = tx.controller.due;
            assert_eq!(send(&mut tx, due).len(), 800);
        }
        assert_eq!((tx.base, tx.acked, tx.next), (0, 2, 96));
        assert_eq!(tx.flight.len(), 96);
        tx.next -= 1;
        tx.flight.pop_back();
        assert!(tx.feedback_gap());
        tx.received = 3;
        assert!(!tx.feedback_gap());
    }

    #[test]
    fn a_picture_within_a_test_of_the_link_does_not_hold_up_the_next() {
        let mut tx = Tx::default();
        let (mut now, mut out) = (1000 * MS, [0; MAX]);
        tx.controller.capacity = 600_000;
        for _ in 0..3 {
            tx.probe(now, &mut out, MAX);
            now = tx.controller.due;
        }
        assert!((3 * MS..4 * MS).contains(&(now - 1000 * MS)), "{now}");
        // A receipt shows that the link is fast, and a picture goes at that pace.
        tx.controller.capacity = 25_000_000;
        tx.acked = 2;
        tx.queue.resize(250, vec![0; MAX]);
        while !tx.queue.is_empty() {
            assert_ne!(send(&mut tx, now).len(), 0);
            now = tx.controller.due;
        }
        tx.probe(now, &mut out, MAX);
        let wait = tx.controller.due - now;
        assert!(wait < 3 * MS, "{} ms", wait / MS);
    }

    #[test]
    fn paced_motion_copy_does_not_advance_the_window() {
        let mut tx = Tx::default();
        tx.controller.capacity = 24_000;
        tx.loss_ppm = 30_000;
        let mut packet = vec![0; 600];
        packet[12] = END;
        tx.encoder.layer.bytes = 512;
        tx.queue.push_back(packet);
        let original = send(&mut tx, 0);
        assert!(!original.is_empty());
        assert!(send(&mut tx, MS).is_empty());
        // Account for tunnel overhead in the serialization interval.
        let due = tx.controller.due;
        assert_eq!(
            due,
            ((600 + rate::OVERHEAD) * 1_000_000_000).div_ceil(24_000)
        );
        assert_eq!(send(&mut tx, due), original);
        assert_eq!((tx.next, tx.flight.len(), tx.acked), (1, 1, 0));
        assert!(tx.protection.is_empty());
        // A high selective receipt can keep transmission moving past
        // a hole, but cannot acknowledge a generation.
        tx.next = 6;
        assert!(!tx.room());
        tx.received = 5;
        assert!(tx.room());
        assert_eq!((tx.base, tx.acked), (0, 0));
    }

    #[test]
    fn slow_live_repaint_repairs_a_hole_without_replaying_the_page() {
        let (mut tx, mut rx) = pair(256, 128);
        tx.controller.capacity = 30_000;
        let mut image = [0, 0, 0, 255].repeat(256 * 128);
        let mut base = vec![0; image.len()];
        let mut video = base.clone();
        let mut lost = None;
        let mut retried = false;
        let mut updated = false;
        capture(&mut tx, 0, &image, 256);
        for i in 0..12_000 {
            let t = i * MS;
            tx.controller.capacity = 30_000;
            if tx.acked == 1 && !updated {
                updated = true;
                let mut rng = 17_u32;
                for pixel in image.as_chunks_mut::<4>().0 {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    pixel[..3].fill((rng >> 24) as u8);
                }
                // Reading suppresses video for this solitary desktop cut.
                tx.reading_region(Some(Rect {
                    x: 0,
                    y: 0,
                    width: 64,
                    height: 64,
                }));
                capture(&mut tx, t, &image, 256);
            }
            let packet = send(&mut tx, t);
            if !packet.is_empty() {
                if updated && lost.is_none() {
                    assert!(tx.encoder.refine_at.is_some());
                    // Model an expired refinement with fresher damage.
                    tx.flight.back_mut().unwrap().deadline = t;
                    image[0] ^= 1;
                    capture(&mut tx, t + MS, &image, 256);
                    lost = Some(packet);
                    continue;
                }
                retried |= Some(&packet) == lost.as_ref();
                assert_eq!(packet[12] & CUT, 0);
                deliver(&mut rx, t, &packet);
            }
            let ack = send(&mut rx, t);
            if !ack.is_empty() {
                deliver(&mut tx, t, &ack);
            }
            if rx.layers(t, &mut base, &mut video).unwrap() && base == image && updated {
                assert!(retried);
                assert_eq!(rx.inventory(), tx.inventory());
                return;
            }
        }
        panic!("incomplete repaint");
    }

    #[test]
    fn progressive_static_frame_finishes_without_more_captures() {
        let (mut tx, mut rx) = pair(192, 128);
        tx.progressive();
        let mut state = 1u32;
        let pixels: Vec<_> = (0..192 * 128 * 4)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect();
        capture(&mut tx, 0, &pixels, 192);
        let mut partial = false;
        let mut base = vec![0; pixels.len()];
        let mut video = base.clone();
        let preview = vec![91; pixels.len()];
        for t in (0..3000).map(|i| i * MS) {
            let data = send(&mut tx, t);
            if !data.is_empty() {
                deliver(&mut rx, t, &data);
            }
            let ack = send(&mut rx, t);
            if !ack.is_empty() {
                deliver(&mut tx, t, &ack);
            }
            if rx.layers(t, &mut base, &mut video).unwrap() {
                let missing = rx.fill_missing(&mut base, &preview);
                if missing == 0 {
                    assert!(partial);
                    assert_eq!(base, pixels);
                    assert_eq!(rx.inventory(), tx.inventory());
                    return;
                }
                assert!(missing < 6);
                assert_ne!(base, rx.canvas.pixels.to_vec());
                partial = true;
            }
        }
        panic!("incomplete first paint");
    }

    #[test]
    fn resumed_layers_repair_changed_tile() {
        let (mut tx, mut rx) = pair(64, 64);
        let image = vec![88; 64 * 64 * 4];
        bootstrap(&mut tx, &mut rx, &image);
        assert!(tx.resume(&[0; 5]).is_err());
        rx.canvas.pixels[123] ^= 1;
        tx.resume(&rx.inventory()).unwrap();
        assert!(send(&mut tx, 3 * MS).is_empty());
        deliver(&mut rx, 5 * MS, &send(&mut tx, 4 * MS));
        let mut base = vec![0; image.len()];
        let mut video = vec![7; image.len()];
        assert!(rx.layers(6 * MS, &mut base, &mut video).unwrap());
        assert_eq!(base, image);
        assert!(video.iter().all(|v| *v == 0));
        assert!(!rx.layers(7 * MS, &mut base, &mut video).unwrap());
    }

    #[test]
    fn expired_payload_is_superseded_even_if_it_arrives_late() {
        let (mut tx, mut rx) = pair(64, 64);
        let mut pixels = vec![50; 64 * 64 * 4];
        bootstrap(&mut tx, &mut rx, &pixels);
        pixels.fill(19);
        capture(&mut tx, 3 * MS, &pixels, 64);
        assert!(send(&mut tx, 3 * MS).is_empty());
        let lost = send(&mut tx, 4 * MS);
        assert_eq!(lost[12] & STRUCTURE, 0);
        tx.told = tx.next; // No question about it in between.
        pixels.fill(173);
        capture(&mut tx, 600 * MS, &pixels, 64);
        assert!(send(&mut tx, 600 * MS).is_empty());
        let replacement = send(&mut tx, 601 * MS);
        assert_ne!(replacement[12] & CUT, 0);
        let mut damaged = replacement.clone();
        damaged[20] ^= 1;
        deliver(&mut rx, 602 * MS, &damaged);
        assert_eq!(rx.canvas.generation, 1);
        deliver(&mut rx, 603 * MS, &replacement);
        deliver(&mut rx, 604 * MS, &lost);
        assert_eq!(rx.canvas.pixels, pixels);
        assert_eq!(rx.canvas.generation, 3);
        assert_eq!(tx.stats.retransmit, 0);
    }

    #[test]
    fn inventory_replaces_only_divergent_versions_and_pixels() {
        let (mut tx, mut rx) = pair(64, 192);
        let pixels = vec![32; 64 * 192 * 4];
        bootstrap(&mut tx, &mut rx, &pixels);
        rx.canvas.pixels[4] ^= 1;
        rx.canvas.versions[2] = 0;
        let check = send(&mut tx, 2000 * MS);
        deliver(&mut rx, 2001 * MS, &check);
        let report = send(&mut rx, 2002 * MS);
        assert_eq!(report.len(), 20 + 8 * 3);
        deliver(&mut tx, 2003 * MS, &report);
        assert!(send(&mut tx, 2004 * MS).is_empty());
        deliver(&mut rx, 2005 * MS, &send(&mut tx, 2005 * MS));
        assert_eq!(rx.canvas.versions, [2, 1, 2]);
        assert_eq!(rx.canvas.pixels, pixels);
    }

    #[test]
    fn bootstrap_parity_recovers_header_body_and_short_tail() {
        let mut x = 19u32;
        let stripe: Vec<_> = (0..256 * 128)
            .flat_map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                [x as u8, 0, 0, 255]
            })
            .collect();
        let pixels = stripe.repeat(2);
        let (mut tx, _) = pair(256, 256);
        capture(&mut tx, 0, &pixels, 256);
        tx.controller.capacity = 12_500_000;
        // Exercise a pooled background, outside the movie classifier.
        tx.encoder.layer.changed.fill(false);
        tx.prepare(0, &mut Costs::default()).unwrap();
        let parity = tx.parity.as_ref().unwrap();
        for lost in [0, 2, tx.queue.len() - 1] {
            let (_, mut rx) = pair(256, 256);
            for (i, b) in tx.queue.iter().enumerate() {
                if i != lost {
                    let mut data = b.clone();
                    seal(0, &mut data);
                    deliver(&mut rx, MS, &data);
                }
            }
            assert_eq!(rx.canvas.generation, 0);
            deliver(&mut rx, 2 * MS, parity);
            assert_eq!(rx.canvas.pixels, pixels);
        }
    }
    #[test]
    fn burst_loss_does_not_block_or_replay_an_independent_group() {
        let (mut tx, mut rx) = pair(64, 256);
        let mut pixels = vec![32; 64 * 256 * 4];
        bootstrap(&mut tx, &mut rx, &pixels);
        let mut burst = vec![];
        for i in 0..3 {
            let now = (i as u64 + 1) * 10 * MS;
            pixels[i * 16384..(i + 1) * 16384].fill(64 + i as u8);
            capture(&mut tx, now, &pixels, 64);
            assert!(send(&mut tx, now).is_empty());
            let body = send(&mut tx, now + MS);
            assert_ne!(body[12] & GROUP, 0);
            tx.told = tx.next; // No question about it in between.
            burst.push(body);
        }
        // Lose two consecutive transactions. The third is visible and
        // durable without giving the sender ordered predictor credit.
        deliver(&mut rx, 32 * MS, &burst[2]);
        let mut shown = vec![0; pixels.len()];
        rx.present(33 * MS, &mut shown, 256, &mut Costs::default())
            .unwrap()
            .unwrap();
        assert_eq!(&shown[32768..], &pixels[32768..]);
        assert_eq!(shown[0], 32);
        assert_eq!(rx.canvas.generation, 1);
        deliver(&mut tx, 36 * MS, &send(&mut rx, 35 * MS));
        assert_eq!(tx.acked, 1);
        assert_eq!(tx.encoder.confirmed[2], 4);
        // Replace after the burst. The unchanged third tile must not
        // appear in the replacement or be rolled back by late arrivals.
        tx.supersede(&[]);
        assert!(send(&mut tx, 600 * MS).is_empty());
        let cut = send(&mut tx, 601 * MS);
        assert_ne!(cut[12] & CUT, 0);
        deliver(&mut rx, 602 * MS, &cut);
        for b in burst.iter().rev() {
            deliver(&mut rx, 603 * MS, b);
        }
        assert_eq!(rx.canvas.versions, [5, 5, 4, 1]);
        assert_eq!(rx.canvas.pixels, pixels);
    }

    #[test]
    fn long_idle_rechecks_after_clean_inventory_and_repeated_corruption() {
        let (mut tx, mut rx) = pair(64, 192);
        let pixels = vec![74; 64 * 192 * 4];
        bootstrap(&mut tx, &mut rx, &pixels);
        for round in 0..3 {
            let now = tx.check_at.unwrap();
            let probe = send(&mut tx, now);
            deliver(&mut rx, now + MS, &probe);
            deliver(&mut tx, now + 2 * MS, &send(&mut rx, now + 2 * MS));
            let next = tx.check_at.unwrap();
            assert!(next >= now + 60_000 * MS);
            rx.canvas.pixels[round * 16384 + 11] ^= 1;
            // The first check reply is lost. A retry recovers one tile.
            deliver(&mut rx, next + MS, &send(&mut tx, next));
            let _lost = send(&mut rx, next + 2 * MS);
            let retry = tx.check_at.unwrap();
            deliver(&mut rx, retry + MS, &send(&mut tx, retry));
            deliver(&mut tx, retry + 2 * MS, &send(&mut rx, retry + 2 * MS));
            assert!(send(&mut tx, retry + 3 * MS).is_empty());
            deliver(&mut rx, retry + 4 * MS, &send(&mut tx, retry + 4 * MS));
            deliver(&mut tx, retry + 5 * MS, &send(&mut rx, retry + 5 * MS));
            assert_eq!(rx.canvas.pixels, pixels);
            assert_eq!(rx.canvas.versions[round], round as u32 + 2);
        }
        assert_eq!(rx.canvas.versions, [2, 3, 4]);
    }

    #[test]
    fn a_repair_is_not_evidence_of_video_motion() {
        let (mut tx, mut rx) = pair(64, 192);
        let source = vec![80; 64 * 192 * 4];
        bootstrap(&mut tx, &mut rx, &source);
        tx.supersede(&[1]);
        assert!(!tx.encoder.layer.active.contains(&true));
        assert!(send(&mut tx, 10 * MS).is_empty());
        deliver(&mut rx, 11 * MS, &send(&mut tx, 11 * MS));
        assert_eq!(rx.canvas.versions, [1, 2, 1]);
    }
    #[test]
    fn entirely_covered_hole_still_commits_a_cut() {
        let (mut tx, mut rx) = pair(64, 64);
        let mut source = vec![4; 16384];
        bootstrap(&mut tx, &mut rx, &source);
        for i in 1..=2 {
            source.fill(i);
            let now = u64::from(i) * 10 * MS;
            capture(&mut tx, now, &source, 64);
            assert!(send(&mut tx, now).is_empty());
            let packet = send(&mut tx, now + MS);
            tx.told = tx.next; // No question about it in between.
            if i == 2 {
                deliver(&mut rx, now + 2 * MS, &packet);
            }
        }
        deliver(&mut tx, 26 * MS, &send(&mut rx, 25 * MS));
        tx.supersede(&[]);
        assert!(send(&mut tx, 30 * MS).is_empty());
        let cut = send(&mut tx, 31 * MS);
        assert_eq!(cut.len(), HEADER + FRAME_HEADER);
        deliver(&mut rx, 32 * MS, &cut);
        assert_eq!(rx.canvas.generation, 4);
        assert_eq!(rx.canvas.versions, [3]);
        assert_eq!(rx.canvas.pixels, source);
    }

    #[test]
    fn resize_resets_prediction() {
        let (mut tx, mut rx) = pair(64, 64);
        tx.resize(0, 1280, 720, 4, &mut Costs::default()).unwrap();
        rx.resize(0, 1280, 720, 4, &mut Costs::default()).unwrap();
        assert_eq!(
            (tx.epoch, rx.epoch, tx.generation(), rx.generation()),
            (4, 4, 0, 0)
        );
    }
}

#[cfg(test)]
#[path = "../../../tests/fuzz/engine.rs"]
mod fuzz;

#[test]
fn reject_unrepresentable_feedback_bound() {
    let mut packet = *include_bytes!("../../../tests/fuzz/regressions/receiver.bin");
    seal(0, &mut packet);
    let mut rx = Rx {
        canvas: Canvas::new(128, 96),
        ..Default::default()
    };
    let mut costs = Costs::default();
    assert!(rx.packet(MS, &packet, 0, &mut costs).is_err());
    rx.poll(10 * MS, &mut [0; MAX], &mut costs).unwrap();
}
#[cfg(all(test, not(target_vendor = "apple")))]
mod path_tests;
