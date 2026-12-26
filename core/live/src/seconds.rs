//! One 96-byte row a second per side: `ID.ROLE.seconds`.
//!
//! The session thread only adds numbers into the current second's slot
//! (`Meter`); a finished second goes to the frame writer's thread as a row,
//! where the load fields are filled in and the file is written. Nothing here
//! waits on the disk.
use std::{collections::VecDeque, path::Path};

const NONE16: u16 = u16::MAX;
/// Seconds kept open for late events (a frame's row finishes after its sends).
const LAG: u64 = 2;
/// Rows the file keeps: a rolling 24 hours.
pub const KEEP: u64 = 24 * 3600;
pub const ROW: usize = 96;
pub const HEAD: usize = 64;

/// Tenths of a millisecond from nanoseconds, all ones past the field.
fn tenths(ns: u64) -> u16 {
    (ns / 100_000).min(u64::from(NONE16 - 1)) as u16
}
fn sat16(n: u64) -> u16 {
    n.min(u64::from(NONE16 - 1)) as u16
}

/// The header, as `Head::read` in history.rs reads it.
#[derive(Clone, Copy, Default)]
pub struct Head {
    pub host: bool,
    pub trial: bool,
    pub id: u64,
    pub wall_ms: u64,
    pub clock_ns: u64,
    pub width: u32,
    pub height: u32,
    pub dropped: u32,
    pub end: u32,
    pub peer: u64,
}
impl Head {
    pub fn from_bytes(b: &[u8; HEAD]) -> Self {
        let u32at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap_or_default());
        let u64at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap_or_default());
        Self {
            host: b[8] == 0,
            trial: b[9] == 1,
            id: u64at(16),
            wall_ms: u64at(24),
            clock_ns: u64at(32),
            width: u32at(40),
            height: u32at(44),
            dropped: u32at(48),
            end: u32at(52),
            peer: u64at(56),
        }
    }
    pub fn bytes(&self) -> [u8; HEAD] {
        let mut b = [0u8; HEAD];
        b[0..4].copy_from_slice(b"LMS1");
        b[4..6].copy_from_slice(&1u16.to_le_bytes());
        b[6..8].copy_from_slice(&(ROW as u16).to_le_bytes());
        b[8] = u8::from(!self.host);
        b[9] = u8::from(self.trial);
        // A viewer's delay and wait count from `frames::on_screen`.
        b[10] = u8::from(!self.host);
        b[16..24].copy_from_slice(&self.id.to_le_bytes());
        b[24..32].copy_from_slice(&self.wall_ms.to_le_bytes());
        b[32..40].copy_from_slice(&self.clock_ns.to_le_bytes());
        b[40..44].copy_from_slice(&self.width.to_le_bytes());
        b[44..48].copy_from_slice(&self.height.to_le_bytes());
        b[48..52].copy_from_slice(&self.dropped.to_le_bytes());
        b[52..56].copy_from_slice(&self.end.to_le_bytes());
        b[56..64].copy_from_slice(&self.peer.to_le_bytes());
        b
    }
}

/// End reason (ffi::end_reason's name) as the header's number.
pub fn end_code(why: &str) -> u32 {
    match why {
        "closed" => 1,
        "peer-ended-session" => 2,
        "viewer-resizing" => 3,
        "UDP-consent-expired" => 4,
        w if w.starts_with("io-") => 4,
        _ => 5,
    }
}

/// Input kinds counted each second: keys, pointer, scroll, touch, controller.
pub fn input_kind(kind: i32) -> usize {
    match kind {
        4 | 9 | 11 | 12 => 0,
        3 => 2,
        _ => 1,
    }
}

/// One second's numbers.
#[derive(Clone, Default)]
pub struct Second {
    pub bytes: u64,
    pub frames: u32,
    delays: Vec<u64>,
    rtt: Option<u64>,
    wait: u64,
    /// Viewer: data packets expected and received (loss); host: the engine's ppm.
    expected: u64,
    received: u64,
    loss_ppm: Option<u64>,
    // Host.
    ids: Option<(u64, u64)>,
    encoded: u32,
    moving: u32,
    exact: u32,
    tiles: u32,
    retries: u32,
    queue_max: u64,
    encode_max: u64,
    spread_max: u64,
    qps: Vec<u8>,
    /// Per frame: capture to encode start, the whole encode, and its parts
    /// (the encoder call, the text step, conversion), nanoseconds.
    times: [Vec<u64>; 5],
    estimate: Option<u64>,
    min_rtt: Option<u64>,
    // Viewer.
    pictures: u32,
    decoded: u32,
    pub(super) decode: Vec<u64>,
    gap_max: u64,
    late: u32,
    pub lost_rows: u64,
    pub inputs: [u32; 5],
    /// Longest gap between session-loop steps; viewer: longest input
    /// delay (live_input to the network) and main-thread lateness.
    loop_gap: u64,
    input_delay: u64,
    main_late: u64,
    /// Viewer: longest wait of an input for the session thread, and of a
    /// receipt from being made to the network. Host: longest time from a
    /// key or click arriving to its injection.
    input_wait: u64,
    receipt_hold: u64,
    key_wait: u64,
    /// Sound this second. Host: sent, dropped from the queue; viewer:
    /// decoded, concealed, late, underruns.
    sound: [u64; 4],
    /// Viewer: sound that came too late for the speakers, and what the app kept ready.
    missed: u64,
    ahead: u32,
    /// Viewer: the host's app cpu, machine cpu and gpu, as it last said.
    pub host_load: Option<[u16; 3]>,
}

impl Second {
    fn delay(&mut self, ns: u64) {
        if self.delays.len() < 512 {
            self.delays.push(ns);
        }
    }
    pub fn row(&self, t: u32, host: bool) -> [u8; ROW] {
        let mut b = [0u8; ROW];
        let put16 = |b: &mut [u8; ROW], at: usize, v: u16| b[at..at + 2].copy_from_slice(&v.to_le_bytes());
        b[0..4].copy_from_slice(&t.to_le_bytes());
        b[4..8].copy_from_slice(&(self.bytes.min(u64::from(u32::MAX)) as u32).to_le_bytes());
        put16(&mut b, 8, sat16(u64::from(self.frames)));
        let mut d = self.delays.clone();
        d.sort_unstable();
        put16(&mut b, 10, d.get(d.len() / 2).map_or(NONE16, |&v| tenths(v)));
        put16(&mut b, 12, d.last().map_or(NONE16, |&v| tenths(v)));
        put16(&mut b, 14, self.rtt.map_or(NONE16, tenths));
        put16(&mut b, 16, tenths(self.wait));
        let loss = if let Some(ppm) = self.loss_ppm {
            sat16(ppm / 100)
        } else if self.expected > 0 {
            sat16(self.expected.saturating_sub(self.received) * 10_000 / self.expected)
        } else {
            0
        };
        put16(&mut b, 18, loss);
        // 24..40: load, filled on the writer thread; all ones until then.
        b[24..40].fill(0xff);
        let inputs = |b: &mut [u8; ROW], at: usize| {
            for (i, &n) in self.inputs.iter().enumerate() {
                // Touch is not told apart from pointer yet.
                put16(b, at + 2 * i, if i == 3 { NONE16 } else { sat16(u64::from(n)) });
            }
        };
        if host {
            let captured = self.ids.map_or(0, |(a, z)| z - a + 1);
            put16(&mut b, 40, sat16(captured));
            put16(&mut b, 42, sat16(u64::from(self.encoded)));
            put16(&mut b, 44, sat16(u64::from(self.moving)));
            put16(&mut b, 46, sat16(u64::from(self.exact)));
            put16(&mut b, 48, sat16(u64::from(self.tiles)));
            put16(&mut b, 50, sat16(u64::from(self.retries)));
            put16(&mut b, 52, tenths(self.queue_max));
            put16(&mut b, 54, tenths(self.encode_max));
            put16(&mut b, 56, tenths(self.spread_max));
            let mut q = self.qps.clone();
            q.sort_unstable();
            b[58] = q.get(q.len() / 2).copied().unwrap_or(0xff);
            b[59] = 0xff; // Coarse share: not measured yet.
            b[60..64].copy_from_slice(
                &self.estimate.map_or(u32::MAX, |e| (e / 1000).min(u64::from(u32::MAX - 1)) as u32).to_le_bytes(),
            );
            put16(&mut b, 64, self.min_rtt.map_or(NONE16, tenths));
            put16(&mut b, 66, tenths(self.loop_gap));
            put16(&mut b, 68, sat16(self.sound[0]));
            put16(&mut b, 70, sat16(self.sound[1]));
            inputs(&mut b, 72);
            put16(&mut b, 94, tenths(self.key_wait));
            let spread = |i: usize| {
                let mut v = self.times[i].clone();
                v.sort_unstable();
                (v.get(v.len() / 2).map_or(NONE16, |&x| tenths(x)), v.last().map_or(NONE16, |&x| tenths(x)))
            };
            let (wait, _) = spread(0);
            let (encode, _) = spread(1);
            put16(&mut b, 82, wait);
            put16(&mut b, 84, encode);
            for (i, at) in [(2, 86), (3, 90), (4, 20)] {
                let (median, longest) = spread(i);
                put16(&mut b, at, median);
                put16(&mut b, at + 2, longest);
            }
        } else {
            put16(&mut b, 40, sat16(u64::from(self.pictures)));
            put16(&mut b, 42, sat16(u64::from(self.decoded)));
            put16(&mut b, 44, sat16(u64::from(self.frames)));
            let mut dec = self.decode.clone();
            dec.sort_unstable();
            put16(&mut b, 46, dec.get(dec.len() / 2).map_or(NONE16, |&v| tenths(v)));
            put16(&mut b, 48, dec.last().map_or(NONE16, |&v| tenths(v)));
            put16(&mut b, 50, d.get(d.len() * 95 / 100).map_or(NONE16, |&v| tenths(v)));
            put16(&mut b, 52, tenths(self.gap_max));
            put16(&mut b, 54, sat16(u64::from(self.late)));
            put16(&mut b, 56, sat16(self.lost_rows));
            put16(&mut b, 58, tenths(self.input_delay));
            put16(&mut b, 60, tenths(self.main_late));
            for (i, &n) in self.sound.iter().enumerate() {
                put16(&mut b, 62 + 2 * i, sat16(n));
            }
            put16(&mut b, 70, tenths(self.loop_gap));
            // 72..78: the host's load, once the host sends it.
            b[72..78].fill(0xff);
            if let Some(l) = self.host_load {
                for (i, v) in l.iter().enumerate() {
                    put16(&mut b, 72 + 2 * i, *v);
                }
            }
            inputs(&mut b, 78);
            put16(&mut b, 88, tenths(self.input_wait));
            put16(&mut b, 90, tenths(self.receipt_hold));
            put16(&mut b, 92, sat16(self.missed));
            put16(&mut b, 94, sat16(u64::from(self.ahead)));
        }
        b
    }
    /// Totals and worst values, for the closing row.
    fn add(&mut self, o: &Second) {
        self.bytes += o.bytes;
        self.frames += o.frames;
        if let Some(&w) = o.delays.iter().max() {
            self.delays = vec![self.delays.first().copied().unwrap_or(0).max(w)];
        }
        self.rtt = o.rtt.or(self.rtt);
        self.wait = self.wait.max(o.wait);
        self.expected += o.expected;
        self.received += o.received;
        self.ids = match (self.ids, o.ids) {
            (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
            (a, b) => a.or(b),
        };
        self.encoded += o.encoded;
        self.moving += o.moving;
        self.exact += o.exact;
        self.tiles += o.tiles;
        self.retries += o.retries;
        self.queue_max = self.queue_max.max(o.queue_max);
        self.encode_max = self.encode_max.max(o.encode_max);
        self.spread_max = self.spread_max.max(o.spread_max);
        self.min_rtt = match (self.min_rtt, o.min_rtt) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.pictures += o.pictures;
        self.decoded += o.decoded;
        if let Some(&w) = o.decode.iter().max() {
            self.decode = vec![self.decode.first().copied().unwrap_or(0).max(w)];
        }
        self.gap_max = self.gap_max.max(o.gap_max);
        self.late += o.late;
        self.lost_rows += o.lost_rows;
        self.host_load = o.host_load.or(self.host_load);
        for i in 0..5 {
            self.inputs[i] += o.inputs[i];
        }
    }
}

/// The session thread's side: numbers by second of the Laminar clock.
#[derive(Default)]
pub struct Meter {
    host: bool,
    clock0: u64,
    wall0_ms: u64,
    /// First second in `open`, counted from clock0.
    base: u64,
    open: VecDeque<Second>,
    total: Second,
    last_t: Option<u32>,
    next_tick: u64,
    // Viewer: packets sent and received so far, the last new frame shown.
    packets: (u64, u64),
    shown: Option<(u32, u64, u64)>,
    last_step: u64,
    sound_total: [u64; 4],
    missed_total: u64,
}

impl Meter {
    pub fn new(host: bool, clock0: u64, wall0_ms: u64) -> Self {
        Self { host, clock0, wall0_ms, ..Default::default() }
    }
    pub fn at(&mut self, t: u64) -> &mut Second {
        let sec = t.saturating_sub(self.clock0) / 1_000_000_000;
        let i = sec.saturating_sub(self.base).min(64) as usize;
        while self.open.len() <= i {
            self.open.push_back(Second::default());
        }
        &mut self.open[i]
    }
    /// Rows for every second that can no longer change. `now` is the
    /// Laminar clock, `wall_ms` the wall clock now.
    pub fn due(&mut self, now: u64, wall_ms: u64, closing: bool) -> Vec<[u8; ROW]> {
        let mut out = vec![];
        if !closing && now < self.next_tick {
            return out;
        }
        self.next_tick = now + 250_000_000;
        let sec = now.saturating_sub(self.clock0) / 1_000_000_000;
        // A machine that slept: the wall clock ran on while ours did not.
        let wall_sec = wall_ms.saturating_sub(self.wall0_ms) / 1000;
        while closing && !self.open.is_empty() || self.base + LAG < sec {
            let s = self.open.pop_front().unwrap_or_default();
            let age = sec.saturating_sub(self.base);
            let mut t = wall_sec.saturating_sub(age).min(u64::from(u32::MAX - 1)) as u32;
            if let Some(last) = self.last_t {
                t = t.max(last + 1);
            }
            self.last_t = Some(t);
            out.push(s.row(t, self.host));
            self.total.add(&s);
            self.base += 1;
        }
        if closing {
            out.push(self.total.row(u32::MAX, self.host));
        }
        out
    }

    // What the frame log sees, by side.
    pub fn sent(&mut self, t: u64, bytes: usize) {
        self.at(t).bytes += bytes as u64;
    }
    #[allow(clippy::too_many_arguments)]
    pub fn encoded(
        &mut self,
        t: u64,
        id: u64,
        capture: u64,
        start: u64,
        reason: &str,
        moving: bool,
        qp: u8,
        telemetry: &str,
        parts: [u64; 3],
    ) {
        let s = self.at(t);
        if s.times[0].len() < 512 {
            let all = [start.saturating_sub(capture), t.saturating_sub(start)];
            for (v, x) in s.times.iter_mut().zip(all.into_iter().chain(parts)) {
                v.push(x);
            }
        }
        s.frames += 1;
        s.encoded += 1;
        s.moving += u32::from(moving);
        s.exact += u32::from(reason.starts_with("exact"));
        s.tiles += u32::from(reason.starts_with("tiles"));
        s.queue_max = s.queue_max.max(start.saturating_sub(capture));
        s.encode_max = s.encode_max.max(t.saturating_sub(start));
        if s.qps.len() < 256 {
            s.qps.push(qp);
        }
        s.ids = Some(s.ids.map_or((id, id), |(a, z)| (a.min(id), z.max(id))));
        let mut c = telemetry.trim_end().split(',').map(|v| v.parse::<u64>().ok());
        let (est, _, _, srtt, min_rtt, ppm) = (c.next(), c.next(), c.next(), c.next(), c.next(), c.next());
        s.estimate = est.flatten().or(s.estimate);
        s.rtt = srtt.flatten().filter(|&v| v > 0).or(s.rtt);
        s.min_rtt = min_rtt.flatten().filter(|&v| v > 0).or(s.min_rtt);
        s.loss_ppm = ppm.flatten().or(s.loss_ppm);
    }
    /// A host frame whose packets have all left.
    pub fn host_frame(&mut self, capture: u64, encoded: u64, wire: (u64, u64), retries: u32) {
        if wire.1 == 0 {
            return;
        }
        let s = self.at(wire.1);
        s.delay(wire.1.saturating_sub(capture));
        s.spread_max = s.spread_max.max(wire.1 - wire.0);
        s.wait = s.wait.max(wire.0.saturating_sub(encoded));
        s.retries += retries;
    }
    pub fn read(&mut self, t: u64, bytes: usize) {
        self.at(t).bytes += bytes as u64;
    }
    /// All packets of the session so far: sent, by the highest number that came,
    /// and received. One that another has overtaken, as when the path changes, is
    /// not lost, and one sent again has a number of its own.
    pub fn packets(&mut self, t: u64, sent: u64, received: u64) {
        let before = std::mem::replace(&mut self.packets, (sent, received));
        let s = self.at(t);
        s.expected += sent.saturating_sub(before.0);
        s.received += received.saturating_sub(before.1);
    }
    pub fn decoded(&mut self, end: u64, start: u64, rtt: u64, packets: bool) {
        let s = self.at(end);
        s.decoded += 1;
        s.pictures += u32::from(packets);
        if s.decode.len() < 256 {
            s.decode.push(end.saturating_sub(start));
        }
        if rtt > 0 {
            s.rtt = Some(rtt);
        }
    }
    /// The picture of `decoded(end, ..)` was only handed over then, and finished at `done`.
    pub fn finished(&mut self, end: u64, done: u64) {
        if let Some(took) = self.at(end).decode.last_mut() {
            *took += done.saturating_sub(end);
        }
    }
    /// A new frame reached the screen: capture (host clock), the clock
    /// offset to the host, and when it was shown (this clock).
    pub fn shown(&mut self, generation: u32, capture: u64, offset: i64, shown: u64) {
        if self.shown.is_some_and(|(g, _, _)| generation <= g) || capture == 0 {
            return;
        }
        // The same moment once more, only sharper: it's neither late nor a new picture.
        if let Some(last) = &mut self.shown
            && last.1 == capture
        {
            last.0 = generation;
            self.at(shown).frames += 1;
            return;
        }
        let host_shown = (shown as i64).saturating_add(offset).max(0) as u64;
        let last = self.shown.replace((generation, capture, shown));
        let s = self.at(shown);
        s.frames += 1;
        s.delay(host_shown.saturating_sub(capture));
        if let Some((_, c, t)) = last {
            let gap = shown.saturating_sub(t);
            s.gap_max = s.gap_max.max(gap);
            // Overdue: longer than the host's own gap between captures.
            let overdue = gap.saturating_sub(capture.saturating_sub(c));
            s.wait = s.wait.max(overdue);
            s.late += u32::from(overdue > 25_000_000);
        }
    }
    pub fn input(&mut self, t: u64, kind: usize) {
        self.at(t).inputs[kind] += 1;
    }
    /// One step of the session loop.
    pub fn step(&mut self, t: u64) {
        if self.last_step > 0 {
            let gap = t.saturating_sub(self.last_step);
            let s = self.at(t);
            s.loop_gap = s.loop_gap.max(gap);
        }
        self.last_step = t;
    }
    /// An input took this long from live_input to the network.
    pub fn input_delay(&mut self, t: u64, ns: u64) {
        let s = self.at(t);
        s.input_delay = s.input_delay.max(ns);
    }
    pub fn input_wait(&mut self, t: u64, ns: u64) {
        let s = self.at(t);
        s.input_wait = s.input_wait.max(ns);
    }
    pub fn receipt_hold(&mut self, t: u64, ns: u64) {
        let s = self.at(t);
        s.receipt_hold = s.receipt_hold.max(ns);
    }
    pub fn key_wait(&mut self, t: u64, ns: u64) {
        let s = self.at(t);
        s.key_wait = s.key_wait.max(ns);
    }
    /// The viewer's main thread ran this late (what the app measured).
    pub fn main_late(&mut self, t: u64, ns: u64) {
        let s = self.at(t);
        s.main_late = s.main_late.max(ns);
    }
    /// The sound counters so far; this second gets what changed. A counter
    /// that went back (a new playout) starts again from 0.
    pub fn sound(&mut self, t: u64, totals: [u64; 4]) {
        let was = std::mem::replace(&mut self.sound_total, totals);
        let s = self.at(t);
        for i in 0..4 {
            s.sound[i] += totals[i].checked_sub(was[i]).unwrap_or(totals[i]);
        }
    }
    /// Sound missed so far, and the milliseconds kept ready now.
    pub fn ahead(&mut self, t: u64, missed: u64, ms: u32) {
        let was = std::mem::replace(&mut self.missed_total, missed);
        let s = self.at(t);
        s.missed += missed.checked_sub(was).unwrap_or(missed);
        s.ahead = s.ahead.max(ms);
    }
}

/// The writer thread's side: the file, the load, the 24-hour window.
pub struct File {
    path: std::path::PathBuf,
    file: Option<std::fs::File>,
    rows: u64,
}
impl File {
    pub fn create(base: &Path, head: &Head) -> Self {
        use std::io::Write;
        let name = base.file_name().unwrap_or_default().to_string_lossy();
        let path = base.with_file_name(format!("{name}.seconds"));
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .and_then(|mut f| f.write_all(&head.bytes()).map(|()| f))
            .ok();
        Self { path, file, rows: 0 }
    }
    pub fn head(&mut self, head: &Head) {
        use std::io::{Seek, SeekFrom, Write};
        if let Some(f) = &mut self.file {
            let _ = f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(&head.bytes()));
            let _ = f.seek(SeekFrom::End(0));
        }
    }
    pub fn row(&mut self, mut row: [u8; ROW]) {
        use std::io::Write;
        self.load(&mut row);
        let Some(f) = &mut self.file else { return };
        if f.write_all(&row).is_err() {
            self.file = None;
            return;
        }
        self.rows += 1;
        // Once an hour past a day, drop the oldest hour: a new file beside
        // the old, renamed over it, so a reader sees one or the other.
        if self.rows >= KEEP + 3600 {
            self.trim();
        }
    }
    fn trim(&mut self) {
        use std::io::{Seek, SeekFrom};
        let Ok(all) = std::fs::read(&self.path) else { return };
        let drop = (self.rows - KEEP) as usize * ROW;
        if all.len() < HEAD + drop {
            return;
        }
        let tmp = self.path.with_extension("seconds.new");
        let mut keep = all[..HEAD].to_vec();
        keep.extend_from_slice(&all[HEAD + drop..]);
        if std::fs::write(&tmp, &keep).is_ok() && std::fs::rename(&tmp, &self.path).is_ok() {
            self.rows = KEEP;
            // Not for appending: that would put the next header at the end.
            self.file = std::fs::OpenOptions::new().read(true).write(true).open(&self.path).ok();
            if let Some(f) = &mut self.file {
                let _ = f.seek(SeekFrom::End(0));
            }
        }
    }
    /// This app's processor use, from the system's own count; the rest all
    /// ones until measured cheaply on each system.
    fn load(&mut self, row: &mut [u8; ROW]) {
        let [app, machine, gpu] = gauge().load();
        for (at, v) in [(24, app), (26, machine), (28, gpu)] {
            row[at..at + 2].copy_from_slice(&v.to_le_bytes());
        }
    }

}

/// Processor use since the last call, in tenths of a percent of one core:
/// this app, and the whole machine where the system says cheaply.
#[derive(Default)]
pub struct Cpu {
    app: Option<(std::time::Instant, u64)>,
    #[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
    machine: Option<(u64, u64)>,
}
impl Cpu {
    pub fn sample(&mut self) -> [u16; 2] {
        #[allow(unused_mut)]
        let mut out = [NONE16; 2];
        #[cfg(unix)]
        {
            let mut u: libc::rusage = unsafe { std::mem::zeroed() };
            if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) } == 0 {
                let us = |t: libc::timeval| t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64;
                let busy = us(u.ru_utime) + us(u.ru_stime);
                let now = std::time::Instant::now();
                if let Some((then, was)) = self.app {
                    let wall = now.duration_since(then).as_micros().max(1) as u64;
                    out[0] = (busy.saturating_sub(was) * 1000 / wall).min(u64::from(NONE16 - 1)) as u16;
                }
                self.app = Some((now, busy));
            }
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::FILETIME;
            use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};
            let t = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)) / 10;
            let z = || FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut a, mut b, mut k, mut u) = (z(), z(), z(), z());
            if unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u) } != 0 {
                let busy = t(k) + t(u);
                let now = std::time::Instant::now();
                if let Some((then, was)) = self.app {
                    let wall = now.duration_since(then).as_micros().max(1) as u64;
                    out[0] = (busy.saturating_sub(was) * 1000 / wall).min(u64::from(NONE16 - 1)) as u16;
                }
                self.app = Some((now, busy));
            }
            let (mut idle, mut kernel, mut user) = (z(), z(), z());
            if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0 {
                // Kernel time includes idle time.
                let (total, idle) = (t(kernel) + t(user), t(idle));
                if let Some((t0, i0)) = self.machine
                    && total > t0
                {
                    let busy = (total - t0).saturating_sub(idle.saturating_sub(i0));
                    out[1] = (busy * 1000 / (total - t0)).min(u64::from(NONE16 - 1)) as u16;
                }
                self.machine = Some((total, idle));
            }
        }
        #[cfg(target_os = "linux")]
        if let Ok(stat) = std::fs::read_to_string("/proc/stat")
            && let Some(cpu) = stat.lines().next().and_then(|l| l.strip_prefix("cpu "))
        {
            let n: Vec<u64> = cpu.split_whitespace().filter_map(|v| v.parse().ok()).collect();
            let total: u64 = n.iter().take(8).sum();
            let idle = n.get(3).copied().unwrap_or(0) + n.get(4).copied().unwrap_or(0);
            if let Some((t0, i0)) = self.machine
                && total > t0
            {
                let busy = (total - t0).saturating_sub(idle.saturating_sub(i0));
                // Tenths of a percent of all cores together.
                out[1] = (busy * 1000 / (total - t0)).min(u64::from(NONE16 - 1)) as u16;
            }
            self.machine = Some((total, idle));
        }
        out
    }
}

static ENCODER: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// Names the host's encoder (live_encoder): printable, no separators, short.
pub fn set_encoder(name: &str) {
    let clean: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if matches!(c, ' ' | ',' | '=') { '_' } else { c })
        .take(80)
        .collect();
    *ENCODER.lock().unwrap_or_else(|e| e.into_inner()) = clean;
}
/// The encoder that made this host's video, for a codec line: what the host
/// said, or VideoToolbox on a Mac.
pub fn encoder() -> String {
    let named = ENCODER.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if named.is_empty() && cfg!(target_os = "macos") { "VideoToolbox".into() } else { named }
}
/// `name=X[,encoder=Y]` for a codec line.
pub fn codec_fields(codec: &str) -> String {
    match encoder() {
        e if e.is_empty() || codec == "tiles" => format!("name={codec}"),
        e => format!("name={codec},encoder={e}"),
    }
}

/// The host's side of what it tells its viewer about itself: its hardware
/// once, its codec when it changes, its load once a second.
#[derive(Default)]
pub struct Share {
    next: u64,
    told: bool,
    codec: String,
}
pub enum Tell {
    Line(String),
    Load([u16; 3]),
}
impl Share {
    pub fn due(&mut self, now: u64, size: (u32, u32), codec: impl FnOnce() -> &'static str) -> Vec<Tell> {
        let mut out = vec![];
        if now < self.next {
            return out;
        }
        let codec = codec();
        self.next = now + 1_000_000_000;
        let gauge = gauge();
        if !self.told
            && let Some(hw) = gauge.hardware.get()
        {
            self.told = true;
            out.push(Tell::Line(format!("hardware,display={}x{},side=host,{hw}", size.0, size.1)));
        }
        let fields = codec_fields(codec);
        if codec != "tiles" && !codec.is_empty() && fields != self.codec {
            out.push(Tell::Line(format!("codec,side=host,{fields}")));
            self.codec = fields;
        }
        out.push(Tell::Load(gauge.load()));
        out
    }
}

/// Load and hardware, measured on a thread of their own once a second, so
/// no stream thread reads /proc, the registry or a graphics driver.
pub struct Gauge {
    load: [std::sync::atomic::AtomicU16; 3],
    /// This machine's hardware, without its side.
    pub hardware: std::sync::OnceLock<String>,
}
impl Gauge {
    pub fn load(&self) -> [u16; 3] {
        use std::sync::atomic::Ordering::Relaxed;
        [self.load[0].load(Relaxed), self.load[1].load(Relaxed), self.load[2].load(Relaxed)]
    }
}
pub fn gauge() -> &'static Gauge {
    static GAUGE: std::sync::OnceLock<&'static Gauge> = std::sync::OnceLock::new();
    GAUGE.get_or_init(|| {
        use std::sync::atomic::AtomicU16;
        let g: &'static Gauge = Box::leak(Box::new(Gauge {
            load: [AtomicU16::new(NONE16), AtomicU16::new(NONE16), AtomicU16::new(NONE16)],
            hardware: std::sync::OnceLock::new(),
        }));
        let _ = std::thread::Builder::new().name("laminar-gauge".into()).spawn(move || {
            let mut gpu = gpu::Gpu::open();
            let _ = g.hardware.set(machine(gpu.name()));
            let mut cpu = Cpu::default();
            loop {
                use std::sync::atomic::Ordering::Relaxed;
                let [app, machine] = cpu.sample();
                g.load[0].store(app, Relaxed);
                g.load[1].store(machine, Relaxed);
                g.load[2].store(gpu.busy().map_or(NONE16, |p| p.min(100) as u16 * 10), Relaxed);
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        });
        g
    })
}

/// The graphics card's model and how busy it is, where the driver says
/// cheaply: NVIDIA's management library (loaded, never a program started),
/// AMD's sysfs, Linux's PCI names, the Windows display class.
mod gpu {
    pub struct Gpu {
        name: Option<String>,
        #[cfg(any(target_os = "linux", windows))]
        nvml: Option<Nvml>,
        #[cfg(target_os = "linux")]
        amd_busy: Option<std::path::PathBuf>,
    }
    #[cfg(any(target_os = "linux", windows))]
    struct Nvml {
        device: *mut std::ffi::c_void,
        utilization: unsafe extern "C" fn(*mut std::ffi::c_void, *mut [u32; 2]) -> i32,
    }
    // The handle is only used from the gauge thread.
    #[cfg(any(target_os = "linux", windows))]
    unsafe impl Send for Nvml {}
    impl Gpu {
        pub fn name(&self) -> Option<&str> {
            self.name.as_deref()
        }
        pub fn busy(&mut self) -> Option<u32> {
            #[cfg(any(target_os = "linux", windows))]
            if let Some(n) = &self.nvml {
                let mut u = [0u32; 2];
                return (unsafe { (n.utilization)(n.device, &mut u) } == 0).then_some(u[0]);
            }
            #[cfg(target_os = "linux")]
            if let Some(p) = &self.amd_busy {
                return std::fs::read_to_string(p).ok()?.trim().parse().ok();
            }
            None
        }
        pub fn open() -> Self {
            #[allow(unused_mut)]
            let mut g = Gpu {
                name: None,
                #[cfg(any(target_os = "linux", windows))]
                nvml: None,
                #[cfg(target_os = "linux")]
                amd_busy: None,
            };
            #[cfg(any(target_os = "linux", windows))]
            if let Some((name, nvml)) = nvml() {
                g.name = Some(name);
                g.nvml = Some(nvml);
            }
            #[cfg(target_os = "linux")]
            {
                let card = std::path::Path::new("/sys/class/drm/card0/device");
                let busy = card.join("gpu_busy_percent");
                if busy.exists() {
                    g.amd_busy = Some(busy);
                }
                if g.name.is_none() {
                    g.name = pci_name(card);
                }
            }
            #[cfg(windows)]
            {
                // Every real adapter, the one NVIDIA's library names first.
                let mut all: Vec<String> = g.name.iter().cloned().collect();
                for n in display_class() {
                    if !all.contains(&n) {
                        all.push(n);
                    }
                }
                g.name = (!all.is_empty()).then(|| all.join("+"));
            }
            g
        }
    }
    #[cfg(any(target_os = "linux", windows))]
    fn nvml() -> Option<(String, Nvml)> {
        type Init = unsafe extern "C" fn() -> i32;
        type Handle = unsafe extern "C" fn(u32, *mut *mut std::ffi::c_void) -> i32;
        type Name = unsafe extern "C" fn(*mut std::ffi::c_void, *mut u8, u32) -> i32;
        #[cfg(target_os = "linux")]
        let sym = {
            let lib = unsafe { libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if lib.is_null() {
                return None;
            }
            move |name: &std::ffi::CStr| unsafe { libc::dlsym(lib, name.as_ptr()) }
        };
        #[cfg(windows)]
        let sym = {
            use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExA};
            // Only the driver's own. Without NVIDIA the search would go on to the working folder and PATH.
            let lib = unsafe { LoadLibraryExA(c"nvml.dll".as_ptr().cast(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
            if lib.is_null() {
                return None;
            }
            move |name: &std::ffi::CStr| unsafe {
                GetProcAddress(lib, name.as_ptr().cast()).map_or(std::ptr::null_mut(), |f| f as *mut std::ffi::c_void)
            }
        };
        let (init, handle, name, utilization) = (
            sym(c"nvmlInit_v2"),
            sym(c"nvmlDeviceGetHandleByIndex_v2"),
            sym(c"nvmlDeviceGetName"),
            sym(c"nvmlDeviceGetUtilizationRates"),
        );
        if [init, handle, name, utilization].iter().any(|p| p.is_null()) {
            return None;
        }
        unsafe {
            let init: Init = std::mem::transmute(init);
            let handle: Handle = std::mem::transmute(handle);
            let name: Name = std::mem::transmute(name);
            if init() != 0 {
                return None;
            }
            let mut device = std::ptr::null_mut();
            if handle(0, &mut device) != 0 {
                return None;
            }
            let mut buf = [0u8; 96];
            if name(device, buf.as_mut_ptr(), buf.len() as u32) != 0 {
                return None;
            }
            let text = std::ffi::CStr::from_bytes_until_nul(&buf).ok()?.to_string_lossy().into_owned();
            Some((text, Nvml { device, utilization: std::mem::transmute(utilization) }))
        }
    }
    /// The PCI ids' names from the system's own list, if it has one.
    #[cfg(target_os = "linux")]
    fn pci_name(card: &std::path::Path) -> Option<String> {
        let id = |f: &str| {
            std::fs::read_to_string(card.join(f)).ok().map(|v| v.trim().trim_start_matches("0x").to_lowercase())
        };
        let (vendor, device) = (id("vendor")?, id("device")?);
        let fallback = format!("{vendor}:{device}");
        let list = ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids", "/usr/share/pci.ids"]
            .iter()
            .find_map(|p| std::fs::read_to_string(p).ok());
        let Some(list) = list else { return Some(fallback) };
        let mut in_vendor = None;
        for line in list.lines() {
            if let Some(rest) = line.strip_prefix('\t') {
                if let (Some(v), false) = (&in_vendor, rest.starts_with('\t'))
                    && let Some(name) = rest.strip_prefix(device.as_str())
                {
                    return Some(format!("{v} {}", name.trim()));
                }
            } else if !line.starts_with('#') {
                in_vendor = line.strip_prefix(vendor.as_str()).map(|v| v.trim().to_owned());
                if in_vendor.is_none() && line.len() > 4 && line[..4] > *vendor {
                    // The list is sorted by vendor.
                    if line[..4].bytes().all(|b| b.is_ascii_hexdigit()) {
                        break;
                    }
                }
            }
        }
        Some(fallback)
    }
    /// The real display adapters' names, from the display class keys.
    #[cfg(windows)]
    fn display_class() -> Vec<String> {
        (0..8)
            .filter_map(|i| {
                super::registry(
                    &format!(
                        "SYSTEM\\CurrentControlSet\\Control\\Class\\{{4d36e968-e325-11ce-bfc1-08002be10318}}\\{i:04}"
                    ),
                    "DriverDesc",
                )
            })
            // Real cards only: no virtual displays (ours, other programs', remote ones).
            .filter(|n| !["Basic Render", "Basic Display", "Remote", "Virtual", "Indirect"].iter().any(|v| n.contains(v)))
            .collect()
    }
}

/// A text value under HKEY_LOCAL_MACHINE.
#[cfg(windows)]
fn registry(key: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, value) = (wide(key), wide(value));
    let mut buf = [0u16; 128];
    let mut len = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    } == 0;
    ok.then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]).trim().to_owned())
}

/// What this machine is, with its side: from the gauge thread once it has
/// looked, else measured here (the writer thread).
pub fn hardware(host: bool) -> String {
    let side = if host { "side=host" } else { "side=viewer" };
    match gauge().hardware.get() {
        Some(hw) => format!("{side},{hw}"),
        None => format!("{side},{}", machine(None)),
    }
}

/// The Mac's name as people know it, "Mac Studio (2025)", from the device
/// tree (Apple silicon), where sysctl has only "Mac16,9". IOKit is opened
/// here rather than linked, so no program that carries this crate needs it.
#[cfg(target_os = "macos")]
fn product_name() -> Option<String> {
    use std::ffi::{CStr, c_char, c_void};
    type Ref = *const c_void;
    let lib = |path: &CStr| unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) };
    let iokit = lib(c"/System/Library/Frameworks/IOKit.framework/IOKit");
    let cf = lib(c"/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation");
    if iokit.is_null() || cf.is_null() {
        return None;
    }
    macro_rules! sym {
        ($lib:expr, $name:literal, $ty:ty) => {{
            let f = unsafe { libc::dlsym($lib, $name.as_ptr()) };
            if f.is_null() {
                return None;
            }
            unsafe { std::mem::transmute::<*mut c_void, $ty>(f) }
        }};
    }
    let from_path = sym!(iokit, c"IORegistryEntryFromPath", unsafe extern "C" fn(u32, *const c_char) -> u32);
    let property = sym!(iokit, c"IORegistryEntryCreateCFProperty", unsafe extern "C" fn(u32, Ref, Ref, u32) -> Ref);
    let release_entry = sym!(iokit, c"IOObjectRelease", unsafe extern "C" fn(u32) -> i32);
    let string = sym!(cf, c"CFStringCreateWithCString", unsafe extern "C" fn(Ref, *const c_char, u32) -> Ref);
    let length = sym!(cf, c"CFDataGetLength", unsafe extern "C" fn(Ref) -> isize);
    let bytes = sym!(cf, c"CFDataGetBytePtr", unsafe extern "C" fn(Ref) -> *const u8);
    let type_of = sym!(cf, c"CFGetTypeID", unsafe extern "C" fn(Ref) -> usize);
    let data_type = sym!(cf, c"CFDataGetTypeID", unsafe extern "C" fn() -> usize);
    let release = sym!(cf, c"CFRelease", unsafe extern "C" fn(Ref));
    unsafe {
        let entry = from_path(0, c"IODeviceTree:/product".as_ptr());
        if entry == 0 {
            return None;
        }
        let key = string(std::ptr::null(), c"product-name".as_ptr(), 0x0800_0100);
        let value = if key.is_null() { std::ptr::null() } else { property(entry, key, std::ptr::null(), 0) };
        let mut name = None;
        if !value.is_null() {
            if type_of(value) == data_type() {
                let raw = std::slice::from_raw_parts(bytes(value), length(value).max(0) as usize);
                let text = String::from_utf8_lossy(raw).trim_end_matches('\0').trim().to_owned();
                name = Some(text).filter(|t| !t.is_empty() && t.len() < 80);
            }
            release(value);
        }
        if !key.is_null() {
            release(key);
        }
        release_entry(entry);
        name
    }
}

/// What the page says it runs in: key=value words.
#[cfg(target_family = "wasm")]
pub(crate) static MACHINE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// What this machine is: names and sizes only, never a serial or a name
/// the owner gave it.
fn machine(gpu: Option<&str>) -> String {
    #[cfg(target_family = "wasm")]
    if let Some(m) = MACHINE.get() {
        return m.clone();
    }
    #[allow(unused_mut)]
    let mut out = format!(
        "os={} arch={} cores={}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::thread::available_parallelism().map_or(0, |n| n.get())
    );
    #[cfg(target_vendor = "apple")]
    {
        let sysctl = |name: &str| -> Option<Vec<u8>> {
            let name = std::ffi::CString::new(name).ok()?;
            let mut len = 0usize;
            unsafe { libc::sysctlbyname(name.as_ptr(), std::ptr::null_mut(), &mut len, std::ptr::null_mut(), 0) };
            let mut buf = vec![0u8; len];
            (unsafe { libc::sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) } == 0)
                .then(|| {
                    buf.truncate(len);
                    buf
                })
        };
        let text = |b: Vec<u8>| String::from_utf8_lossy(&b).trim_end_matches('\0').replace([' ', ','], "_");
        if let Some(m) = sysctl("hw.model") {
            out += &format!(" model={}", text(m));
        }
        #[cfg(target_os = "macos")]
        if let Some(p) = product_name() {
            // A comma would end the field: ";" stands for it ("MacBook Pro (16-inch, M5 Max)").
            out += &format!(" product={}", p.replace(',', ";").replace([' ', '='], "_"));
        }
        if let Some(c) = sysctl("machdep.cpu.brand_string") {
            out += &format!(" cpu={}", text(c));
        }
        if let Some(v) = sysctl("kern.osproductversion") {
            out += &format!(" os_version={}", text(v));
        }
        if let Some(c) = sysctl("machdep.cpu.brand_string") {
            // Apple silicon: the graphics are part of the chip.
            out += &format!(" gpu={}", text(c));
        }
        if let Some(m) = sysctl("hw.memsize").filter(|m| m.len() == 8) {
            let bytes = u64::from_le_bytes(m.try_into().unwrap_or_default());
            out += &format!(" memory_gb={}", bytes >> 30);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(info) = std::fs::read_to_string("/proc/meminfo")
            && let Some(kb) = info.lines().find_map(|l| l.strip_prefix("MemTotal:"))
            && let Ok(kb) = kb.trim().trim_end_matches("kB").trim().parse::<u64>()
        {
            out += &format!(" memory_gb={}", kb >> 20);
        }
        if let Ok(cpu) = std::fs::read_to_string("/proc/cpuinfo")
            && let Some(name) = cpu.lines().find_map(|l| l.strip_prefix("model name"))
        {
            out += &format!(" cpu={}", name.trim_start_matches([' ', '\t', ':']).replace([' ', ','], "_"));
        }
        if let Ok(v) = std::fs::read_to_string("/proc/sys/kernel/osrelease") {
            out += &format!(" os_version={}", v.trim());
        }
        let card = std::path::Path::new("/sys/class/drm/card0/device");
        if let Ok(driver) = std::fs::read_link(card.join("driver"))
            && let Some(name) = driver.file_name()
        {
            out += &format!(" gpu_driver={}", name.to_string_lossy());
        }
    }
    #[cfg(windows)]
    {
        let clean = |s: String| s.replace([' ', ',', '='], "_");
        if let Some(c) = registry("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "ProcessorNameString") {
            out += &format!(" cpu={}", clean(c));
        }
        let nt = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
        if let (Some(v), Some(b)) = (registry(nt, "DisplayVersion"), registry(nt, "CurrentBuild")) {
            out += &format!(" os_version={}.{}", clean(v), clean(b));
        }
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 {
            out += &format!(" memory_gb={}", (m.ullTotalPhys + (1 << 29)) >> 30);
        }
    }
    if let Some(g) = gpu
        && !out.contains(" gpu=")
    {
        out += &format!(" gpu={}", g.replace([' ', ',', '='], "_"));
    }
    out.replace(' ', ",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_is_called_by_the_name_people_know() {
        let name = product_name().unwrap_or_default();
        assert!(name.starts_with("Mac"), "{name}");
        assert!(machine(None).contains(",product=Mac"), "{}", machine(None));
    }

    #[test]
    fn rows_come_once_a_second_with_wall_time_that_never_goes_back() {
        let s = 1_000_000_000;
        let mut m = Meter::new(false, 10 * s, 1_000_000);
        m.read(10 * s + 1, 1200);
        m.read(10 * s + 2, 1200);
        m.packets(10 * s + 2, 4, 1);
        m.packets(10 * s + 3, 4, 2); // one came late, two are lost
        m.decoded(10 * s + 5_000_000, 10 * s + 3_000_000, 4_000_000, true);
        m.shown(1, 10 * s, 0, 10 * s + 20_000_000);
        m.input(10 * s, input_kind(11));
        assert!(m.due(11 * s, 1_001_000, false).is_empty());
        let rows = m.due(13 * s + 1, 1_003_000, false);
        assert_eq!(rows.len(), 1);
        let r = rows[0];
        let u16at = |at: usize| u16::from_le_bytes([r[at], r[at + 1]]);
        assert_eq!(u32::from_le_bytes(r[0..4].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(r[4..8].try_into().unwrap()), 2400);
        assert_eq!(u16at(8), 1);
        // Shown 20 ms after capture on the host's clock: 200 tenths.
        assert_eq!((u16at(10), u16at(12)), (200, 200));
        assert_eq!(u16at(14), 40);
        assert_eq!(u16at(18), 5000); // 2 of 4 lost
        assert_eq!(u16at(24), NONE16);
        assert_eq!((u16at(42), u16at(44), u16at(46)), (1, 1, 20));
        assert_eq!(u16at(72), NONE16);
        assert_eq!((u16at(78), u16at(80), u16at(84)), (1, 0, NONE16));
        // The machine slept 100 s: rows jump ahead, never back.
        let rows = m.due(15 * s, 1_105_000, true);
        let ts: Vec<u32> = rows.iter().map(|r| u32::from_le_bytes(r[0..4].try_into().unwrap())).collect();
        assert_eq!(*ts.last().unwrap(), u32::MAX);
        assert!(ts.windows(2).all(|w| w[0] < w[1]), "{ts:?}");
        assert!(ts[0] >= 100);
    }

    /// A page that rests is sent again until it's sharp.
    #[test]
    fn a_picture_that_gets_sharper_is_not_late() {
        let (s, ms) = (1_000_000_000, 1_000_000);
        let mut m = Meter::new(false, 0, 0);
        m.shown(1, s, 0, s + 20 * ms);
        m.shown(2, s, 0, s + 400 * ms);
        m.shown(3, s + 500 * ms, 0, s + 530 * ms);
        let r = m.due(9 * s, 9000, false)[1];
        let u16at = |at: usize| u16::from_le_bytes([r[at], r[at + 1]]);
        // Three pictures, delays of 20 and 30 ms, and the last one 10 ms late.
        assert_eq!((u16at(8), u16at(12), u16at(16), u16at(54)), (3, 300, 100, 0));
    }

    #[test]
    fn a_connected_second_with_nothing_still_has_a_row() {
        let s = 1_000_000_000;
        let mut m = Meter::new(true, 0, 0);
        m.sent(0, 100);
        let rows = m.due(5 * s, 5000, false);
        assert_eq!(rows.len(), 3);
        let empty = rows[2];
        assert_eq!(u16::from_le_bytes([empty[10], empty[11]]), NONE16);
        assert_eq!(u16::from_le_bytes([empty[14], empty[15]]), NONE16);
    }

    #[test]
    fn the_header_is_where_history_reads_it() {
        let h = Head { host: false, id: 7, wall_ms: 8, clock_ns: 9, width: 10, height: 11, dropped: 12, end: 2, peer: 13, trial: true };
        let b = h.bytes();
        assert_eq!(&b[0..4], b"LMS1");
        assert_eq!((b[8], b[9]), (1, 1));
        assert_eq!(u16::from_le_bytes([b[6], b[7]]), 96);
        let u32at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let u64at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        assert_eq!((u64at(16), u64at(24), u64at(32)), (7, 8, 9));
        assert_eq!((u32at(40), u32at(44), u32at(48), u32at(52)), (10, 11, 12, 2));
        assert_eq!(u64at(56), 13);
        assert_eq!(b[10..16], [1, 0, 0, 0, 0, 0]);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_machines_processor_use_is_out_of_all_cores() {
        let mut c = Cpu::default();
        c.sample();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let [_, machine] = c.sample();
        assert!(machine <= 1000, "{machine}");
    }

    #[test]
    fn a_host_second_holds_the_parts_of_its_encodes() {
        let mut s = Meter::new(true, 0, 0);
        let ms = 1_000_000;
        for (i, part) in [10, 2, 30].into_iter().enumerate() {
            let start = 100 * ms * (i as u64 + 1);
            s.encoded(start + 40 * ms, i as u64, start - ms, start, "video-motion", true, 30, "", [part * ms / 2, part * ms / 4, 0]);
        }
        let r = s.at(0).row(0, true);
        let at = |o: usize| u16::from_le_bytes([r[o], r[o + 1]]);
        assert_eq!((at(82), at(84)), (10, 400), "capture wait and encode, tenths of a ms");
        assert_eq!((at(86), at(88)), (50, 150), "encoder median and longest");
        assert_eq!((at(90), at(92)), (25, 75), "text step");
        assert_eq!((at(20), at(22)), (0, 0), "conversion, not measured");
        assert_eq!(Second::default().row(0, false)[20..24], [0; 4]);
    }

    #[test]
    fn waits_for_the_loop_land_in_their_fields() {
        let ms = 1_000_000;
        let mut h = Meter::new(true, 0, 0);
        h.key_wait(10 * ms, 3 * ms);
        h.key_wait(20 * ms, 21 * ms);
        let r = h.at(0).row(0, true);
        assert_eq!(u16::from_le_bytes([r[94], r[95]]), 210);
        let mut v = Meter::new(false, 0, 0);
        v.input_wait(10 * ms, 2 * ms);
        v.receipt_hold(10 * ms, 4 * ms);
        let r = v.at(0).row(0, false);
        assert_eq!((u16::from_le_bytes([r[88], r[89]]), u16::from_le_bytes([r[90], r[91]])), (20, 40));
        assert_eq!(r[92..96], [0; 4]);
    }

    #[test]
    fn sound_loop_gaps_and_lateness_land_in_their_second() {
        let ms = 1_000_000;
        let mut h = Meter::new(true, 0, 0);
        h.sound(0, [5, 1, 0, 0]);
        h.sound(500 * ms, [12, 1, 0, 0]);
        for t in [10, 20, 95, 100] {
            h.step(t * ms);
        }
        let r = h.at(0).row(0, true);
        let at = |r: &[u8; ROW], o: usize| u16::from_le_bytes([r[o], r[o + 1]]);
        assert_eq!((at(&r, 66), at(&r, 68), at(&r, 70)), (750, 12, 1));
        let mut v = Meter::new(false, 0, 0);
        v.sound(0, [100, 3, 2, 1]);
        v.sound(1500 * ms, [150, 3, 2, 1]);
        v.sound(1600 * ms, [4, 0, 0, 0]); // a new playout
        v.input_delay(10 * ms, 2 * ms);
        v.main_late(10 * ms, 30 * ms);
        let r = v.at(0).row(0, false);
        assert_eq!((at(&r, 58), at(&r, 60)), (20, 300));
        assert_eq!([at(&r, 62), at(&r, 64), at(&r, 66), at(&r, 68)], [100, 3, 2, 1]);
        let r = v.at(1500 * ms).row(1, false);
        assert_eq!([at(&r, 62), at(&r, 64)], [54, 0]);
    }

    #[test]
    fn a_codec_line_names_the_encoder() {
        set_encoder("NVENC NVIDIA GeForce RTX 5090, card=1");
        assert_eq!(codec_fields("hevc"), "name=hevc,encoder=NVENC_NVIDIA_GeForce_RTX_5090__card_1");
        assert_eq!(codec_fields("tiles"), "name=tiles");
        set_encoder("");
        let mac = if cfg!(target_os = "macos") { ",encoder=VideoToolbox" } else { "" };
        assert_eq!(codec_fields("av1"), format!("name=av1{mac}"));
    }

    #[test]
    #[ignore = "prints this machine's line"]
    fn print_this_machines_hardware_and_load() {
        let g = gauge();
        std::thread::sleep(std::time::Duration::from_millis(2500));
        println!("{}", hardware(true));
        println!("load {:?}", g.load());
    }

    #[test]
    fn hardware_names_no_person_or_place() {
        let h = hardware(true);
        assert!(h.starts_with("side=host,os="), "{h}");
        assert!(!h.contains(' '));
    }
}
