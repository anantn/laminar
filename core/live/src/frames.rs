//! One row per picture on each side of a session, joined by generation.
//! Times are this machine's uptime clock. The viewer's rows carry the offset
//! to the host's clock. A blank time was not observed. Never pixels, window
//! titles, addresses or which key: input rows hold a class and a time.
use super::{Action, Stamp};
use std::{
    collections::VecDeque,
    fs::File,
    io::Write,
    path::Path,
    sync::mpsc::{Receiver, SyncSender, sync_channel},
    thread::JoinHandle,
};

/// 4: a row's id is kept as a step at its end (3 lost it after a block's
/// first row).
///
/// From 5 on, a viewer's row holds its own picture's packets, and clicks and
/// scrolls have their right names. Before, after a picture that never finished,
/// a row's arrival times, packets and bytes were an earlier picture's, `button`
/// rows were scrolls and presses, and `scroll` rows were whole clicks.
const VERSION: u32 = 6;
/// When a picture handed to the display at `submitted` counts as seen. A
/// Windows viewer that doesn't wait for the refresh is told of one before the
/// picture, even seconds before: then it is the hand-over. `seen_at` in
pub(crate) fn on_screen(submitted: u64, shown: u64) -> u64 {
    shown.max(submitted)
}
/// The host's columns end with what its decision log had for each frame.
/// Its other decisions are rows that start `d,`, as in session-ID.host.csv.
const HOST: &str = "generation,id,capture,submitted,encode_start,encoded,first_send,last_send,packets,sent_bytes,retries,reason,moving,codec,qp,estimate_bps,pacer_bps,delivery_bps,srtt_ns,min_rtt_ns,retry_loss_ppm,engine_retries,retry_bytes,fec_bytes,inflight_packets,video_bytes,budget_bps,width,height,max_qp,bursts,longest_gap,encoder_ns,text_ns,convert_ns,tiles,area_x,area_y,area_w,area_h,shift,told_bps,search_ns,searched,gap_after,gap_asked,gap_handed";
/// Host columns left blank when they repeat the row before.
const HOST_SAME: &[usize] = &[13, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 26, 27, 28, 29];
const VIEWER: &str = "generation,id,capture,first_read,last_read,decoding,decoded,submitted,shown,packets,read_bytes,offset,rtt,width,height,bursts,longest_gap";
/// Packets of one picture this far apart (ns) left or arrived in separate bursts.
const GAP: u64 = 500_000;
/// Pictures still waiting for a send or a display time.
const OPEN: usize = 64;
/// Generations from here on name previews, never a decoded picture.
const EARLY: u32 = 1 << 31;
/// Every frame is kept for a session's last 6 hours: one file an hour.
const HOURS: u64 = 6;
const HOUR: std::time::Duration = std::time::Duration::from_secs(3600);
/// Rows are compressed in blocks this long, so a crash loses at most this.
const BLOCK: std::time::Duration = std::time::Duration::from_secs(5);

/// A browser has no threads. It keeps the numbers of each second, not of each
/// frame, and the page writes them to its own store.
#[cfg(target_family = "wasm")]
struct Writer {
    rows: Option<SyncSender<String>>,
    lost: u64,
    beside: Beside,
    checked: std::time::Instant,
    _running: super::logs::Running,
}
#[cfg(target_family = "wasm")]
impl Writer {
    fn open(base: &Path, _: String, host: bool) -> std::io::Result<Self> {
        let name = base.file_name().unwrap_or_default().to_string_lossy();
        let id = name.split('.').next().and_then(|d| d.parse().ok()).unwrap_or(0);
        let running = super::logs::Running::new(id);
        base.parent().into_iter().for_each(super::logs::prune);
        let (beside, checked) = (Beside::new(base, host), std::time::Instant::now());
        Ok(Self { rows: None, lost: 0, beside, checked, _running: running })
    }
    fn push(&mut self, row: String) {
        self.beside.take(&row);
        if self.checked.elapsed() >= HOUR {
            self.checked = std::time::Instant::now();
            self.beside.base.parent().into_iter().for_each(super::logs::prune);
        }
    }
}
/// Files are written by their own thread. A slow disk costs rows, never time.
#[cfg(not(target_family = "wasm"))]
struct Writer {
    rows: Option<SyncSender<String>>,
    lost: u64,
    thread: Option<JoinHandle<()>>,
    /// Says when the thread has written its last block.
    done: Option<Receiver<()>>,
    _running: Option<super::logs::Running>,
}
/// Asks the writer thread to finish, whoever else still holds a sender.
const STOP: &str = "";
/// Messages for the writer thread's other files, by their first character:
/// a `.seconds` row or header (hex), and a `.events` line.
const SECOND: char = '\u{1}';
const EVENT: char = '\u{2}';
const HEAD: char = '\u{3}';
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}
fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
fn wall_s() -> String {
    let ms = wall_ms();
    format!("{}.{:03}", ms / 1000, ms % 1000)
}
#[cfg(not(target_family = "wasm"))]
impl Writer {
    /// `base` names the session's files: base.H.frames.zst, H counting hours.
    fn open(base: &Path, header: String, host: bool) -> std::io::Result<Self> {
        let name = base.file_name().unwrap_or_default().to_string_lossy();
        let id = name.split('.').next().and_then(|d| d.parse().ok());
        let running = id.map(super::logs::Running::new);
        let first = File::create_new(hour(base, 0))?;
        let (rows, queue) = sync_channel(1024);
        let (finished, done) = sync_channel(1);
        let base = base.to_owned();
        let thread = std::thread::Builder::new().name("laminar-frames".into()).spawn(move || {
            if let Some(dir) = base.parent() {
                super::logs::prune(dir);
            }
            drain(&base, first, header, host, queue);
            let _ = finished.send(());
        })?;
        Ok(Self {
            rows: Some(rows),
            lost: 0,
            thread: Some(thread),
            done: Some(done),
            _running: running,
        })
    }
    fn push(&mut self, row: String) {
        let Some(rows) = &self.rows else { return };
        if self.lost > 0 && rows.try_send(format!("lost,{}\n", self.lost)).is_ok() {
            self.lost = 0;
        }
        self.lost += u64::from(rows.try_send(row).is_err());
    }
}
#[cfg(not(target_family = "wasm"))]
impl Drop for Writer {
    /// Waits about a second at most for the last block, never forever.
    fn drop(&mut self) {
        let wait = std::time::Duration::from_secs(1);
        let until = std::time::Instant::now() + wait;
        if let Some(rows) = self.rows.take() {
            while rows.try_send(STOP.into()).is_err_and(|e| {
                matches!(e, std::sync::mpsc::TrySendError::Full(_))
            }) && std::time::Instant::now() < until
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        let left = until.saturating_duration_since(std::time::Instant::now());
        if self.done.take().is_some_and(|d| d.recv_timeout(left).is_ok())
            && let Some(t) = self.thread.take()
        {
            let _ = t.join();
        }
    }
}

fn hour(base: &Path, h: u64) -> std::path::PathBuf {
    let name = base.file_name().unwrap_or_default().to_string_lossy();
    base.with_file_name(format!("{name}.{h}.frames.zst"))
}

/// Shortens rows for the file: times become microseconds, as steps from the
/// row before or offsets from the frame's own start, and a column that
/// repeats the row before is left blank. The first row of every block is
/// written whole after `=`, so each block reads on its own. Nothing a
/// replay uses is lost but the nanoseconds.
#[derive(Default)]
struct Compact {
    host: bool,
    whole: bool,
    generation: i64,
    id: i64,
    capture: i64,
    read: i64,
    same: Vec<String>,
}
impl Compact {
    fn row(&mut self, row: &str, out: &mut String) {
        use std::fmt::Write as _;
        if !row.starts_with(|c: char| c.is_ascii_digit()) {
            out.push_str(row);
            return;
        }
        let f: Vec<&str> = row.trim_end().split(',').collect();
        let n = |i: usize| f.get(i).and_then(|v| v.parse::<i64>().ok());
        let us = |v: Option<i64>, from: i64| {
            v.map_or(String::new(), |v| ((v - from) / 1000).to_string())
        };
        let (Some(generation), Some(capture)) = (n(0), n(2)) else {
            out.push_str(row);
            return;
        };
        // Columns left blank when they repeat: host codec, size, estimate,
        // round trip; viewer clock offset, round trip and size.
        let repeat: &[usize] = if self.host { HOST_SAME } else { &[11, 12, 13, 14] };
        let whole = self.whole || self.same.len() != f.len();
        if whole {
            self.whole = false;
            out.push('=');
            out.push_str(row);
            self.same = f.iter().map(|v| v.to_string()).collect();
        } else {
            let _ =
                write!(out, "{},{}", generation - self.generation, (capture - self.capture) / 1000);
            let stages = if self.host {
                for i in 3..8 {
                    let _ = write!(out, ",{}", us(n(i), capture));
                }
                8
            } else {
                let read = n(3).unwrap_or(self.read);
                let _ = write!(out, ",{}", us(n(3), self.read));
                for i in 4..9 {
                    let _ = write!(out, ",{}", us(n(i), read));
                }
                9
            };
            for (i, v) in f.iter().enumerate().skip(stages) {
                out.push(',');
                if i + 1 == f.len() {
                    out.push_str(&us(n(i), 0));
                } else if !(repeat.contains(&i) && self.same.get(i).is_some_and(|s| s == v)) {
                    out.push_str(v);
                }
            }
            let _ = write!(out, ",{}", n(1).unwrap_or(self.id) - self.id);
            out.push('\n');
            for &i in repeat {
                if i < f.len() && i < self.same.len() {
                    self.same[i] = f[i].to_string();
                }
            }
        }
        // Steps add up on the reader's side: keep what it will compute.
        if whole {
            (self.capture, self.read) = (capture, n(3).unwrap_or(self.read));
        } else {
            self.capture += (capture - self.capture) / 1000 * 1000;
            if !self.host
                && let Some(read) = n(3)
            {
                self.read += (read - self.read) / 1000 * 1000;
            }
        }
        self.generation = generation;
        self.id = n(1).unwrap_or(self.id);
    }
}

/// The session's per-second and event files, which stand beside its frames.
struct Beside {
    base: std::path::PathBuf,
    host: bool,
    seconds: Option<super::seconds::File>,
    events: Option<File>,
}
impl Beside {
    fn new(base: &Path, host: bool) -> Self {
        Self { base: base.to_owned(), host, seconds: None, events: None }
    }
    /// Write a message meant for one of them. False if it is a frame's row.
    fn take(&mut self, row: &str) -> bool {
        if let Some(r) = row.strip_prefix(SECOND) {
            if let (Some(f), Some(r)) = (&mut self.seconds, unhex(r)) {
                f.row(r);
            }
        } else if let Some(h) = row.strip_prefix(HEAD) {
            if let Some(h) = unhex::<{ super::seconds::HEAD }>(h) {
                let head = super::seconds::Head::from_bytes(&h);
                match &mut self.seconds {
                    Some(f) => f.head(&head),
                    None => self.seconds = Some(super::seconds::File::create(&self.base, &head)),
                }
            }
        } else if let Some(line) = row.strip_prefix(EVENT) {
            let name = self.base.file_name().unwrap_or_default().to_string_lossy();
            if self.events.is_none() {
                self.events = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.base.with_file_name(format!("{name}.events")))
                    .ok();
            }
            // This machine's own hardware, asked for by Frames::hardware.
            let line = if let Some(t) = line.strip_prefix("hardware-here,") {
                format!("hardware,{t},{}\n", super::seconds::hardware(self.host))
            } else {
                line.to_owned()
            };
            if let Some(f) = &mut self.events
                && line.len() <= 512
                && f.write_all(line.as_bytes()).is_err()
            {
                self.events = None;
            }
        } else {
            return false;
        }
        true
    }
}

fn drain(base: &Path, first: File, header: String, host: bool, queue: Receiver<String>) {
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Instant;
    let start = Instant::now();
    let (mut h, mut file) = (0, Some(first));
    let mut compact = Compact { host, whole: true, ..Default::default() };
    let mut block = header.clone();
    let mut since = Instant::now();
    let mut beside = Beside::new(base, host);
    loop {
        let row = queue.recv_timeout(BLOCK);
        if let Ok(row) = &row
            && row != STOP
        {
            if !beside.take(row) {
                compact.row(row, &mut block);
            }
        }
        let done = matches!(&row, Err(RecvTimeoutError::Disconnected))
            || row.as_ref().is_ok_and(|r| r == STOP);
        if !(done || since.elapsed() >= BLOCK || block.len() >= 1 << 20) {
            continue;
        }
        if !block.is_empty() {
            if let Some(f) = &mut file
                && let Ok(z) = zstd::encode_all(block.as_bytes(), 3)
                && f.write_all(&z).is_err()
            {
                file = None;
            }
            block.clear();
            compact.whole = true;
        }
        since = Instant::now();
        if done {
            return;
        }
        // A new hour gets a new file; the 7th oldest goes, whole.
        let now = start.elapsed().as_secs() / HOUR.as_secs();
        if now > h {
            h = now;
            file = File::create_new(hour(base, h)).ok();
            block.push_str(&header);
            if h >= HOURS {
                let _ = std::fs::remove_file(hour(base, h - HOURS));
            }
            if let Some(dir) = base.parent() {
                super::logs::prune(dir);
            }
        }
    }
}

/// Rows as the session made them, from a session's frame files: for tests
/// and for tools that read one session.
pub fn expand(base: &Path) -> std::io::Result<String> {
    let mut out = String::new();
    for h in 0..HOURS * 24 * 30 {
        let path = hour(base, h);
        if !path.exists() {
            continue;
        }
        // Block by block: a block cut off by a crash loses only itself.
        let mut raw = vec![];
        {
            use std::io::Read;
            let mut z = zstd::stream::read::Decoder::new(File::open(path)?)?;
            let mut buf = [0; 65536];
            while let Ok(n) = z.read(&mut buf) {
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
            }
        }
        // A torn last line is dropped.
        if !raw.ends_with(b"\n")
            && let Some(i) = raw.iter().rposition(|&b| b == b'\n')
        {
            raw.truncate(i + 1);
        }
        let text = String::from_utf8_lossy(&raw).into_owned();
        let mut host = false;
        let mut ids = false;
        let (mut last, mut read): (Vec<i64>, i64) = (vec![], 0);
        let mut same: Vec<String> = vec![];
        for line in text.lines() {
            if line.starts_with("# ") {
                host = line.contains("role=host");
                ids = line
                    .split_whitespace()
                    .nth(2)
                    .and_then(|v| v.parse::<u32>().ok())
                    .is_some_and(|v| v >= 4);
                if !out.contains(line) {
                    out.push_str(line);
                    out.push('\n');
                }
                continue;
            }
            if line.starts_with("generation,") {
                if !out.contains(line) {
                    out.push_str(line);
                    out.push('\n');
                }
                continue;
            }
            if let Some(whole) = line.strip_prefix('=') {
                let f: Vec<&str> = whole.split(',').collect();
                last = f.iter().map(|v| v.parse().unwrap_or(0)).collect();
                read = if host { 0 } else { last.get(3).copied().unwrap_or(0) };
                same = f.iter().map(|v| v.to_string()).collect();
                out.push_str(whole);
                out.push('\n');
                continue;
            }
            if !line.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
                out.push_str(line);
                out.push('\n');
                continue;
            }
            // Its block lost its whole row: nothing to count from.
            if last.len() < 3 {
                continue;
            }
            let mut f: Vec<&str> = line.split(',').collect();
            let id = if ids {
                let step = f.pop().and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
                last[1] += step;
                last[1].to_string()
            } else {
                same[1].clone()
            };
            let n = |i: usize| f.get(i).and_then(|v| v.parse::<i64>().ok());
            let generation = last[0] + n(0).unwrap_or(0);
            let capture = last[2] + n(1).unwrap_or(0) * 1000;
            let ns = |v: Option<i64>, from: i64| {
                v.map_or(String::new(), |v| (from + v * 1000).to_string())
            };
            let mut row = vec![generation.to_string(), id, capture.to_string()];
            let stages = if host {
                for i in 2..7 {
                    row.push(ns(n(i), capture));
                }
                7
            } else {
                let r = n(2).map(|v| read + v * 1000);
                row.push(r.map_or(String::new(), |r| r.to_string()));
                let base = r.unwrap_or(read);
                for i in 3..8 {
                    row.push(ns(n(i), base));
                }
                if let Some(r) = r {
                    read = r;
                }
                8
            };
            let repeat: &[usize] = if host { HOST_SAME } else { &[11, 12, 13, 14] };
            for (k, v) in f.iter().enumerate().skip(stages) {
                let i = k + 1;
                if k + 1 == f.len() {
                    row.push(ns(n(k), 0));
                } else if repeat.contains(&i) && v.is_empty() && i < same.len() {
                    row.push(same[i].clone());
                } else {
                    row.push(v.to_string());
                }
            }
            for &i in repeat {
                if i < same.len() && i < row.len() {
                    same[i] = row[i].clone();
                }
            }
            last[0] = generation;
            last[2] = capture;
            out.push_str(&row.join(","));
            out.push('\n');
        }
    }
    Ok(out)
}

#[derive(Default)]
struct Picture {
    generation: u32,
    /// Host: the first sequence number.
    first: u32,
    /// First and last time on the wire, or off it.
    wire: (u64, u64),
    packets: u32,
    bytes: u64,
    bursts: u32,
    longest_gap: u64,
    /// Host: the packets before the longest gap, and how much of it had passed when
    /// the next packet was due and when the pacer got it. The rest is the pacer's.
    hole: (u32, u64, u64),
    /// Host: encoder_ns,text_ns,convert_ns,tiles,area (4),shift,told_bps,search_ns,searched.
    parts: String,
    retries: u32,
    /// Submitted to and shown by the display.
    display: (u64, u64),
    /// Capture (host clock), encode end (host) or clock offset (viewer).
    capture: u64,
    made: u64,
    offset: i64,
    /// Columns known when the picture was made, before and after the above.
    before: String,
    after: String,
}

impl Picture {
    /// One of its packets left or arrived.
    fn packet(&mut self, t: u64) {
        if self.packets == 0 {
            (self.wire, self.bursts) = ((t, t), 1);
        }
        let gap = t.saturating_sub(self.wire.1);
        self.bursts += u32::from(gap >= GAP);
        self.longest_gap = self.longest_gap.max(gap);
        self.wire.1 = self.wire.1.max(t);
        self.packets += 1;
    }
}

/// What the host knows when an encode ends.
pub struct Encoded<'a> {
    pub generation: u32,
    pub id: u64,
    pub capture: u64,
    pub submitted: u64,
    pub start: u64,
    pub end: u64,
    /// The sequence number of its first packet.
    pub first: u32,
    pub reason: &'a str,
    /// More than half the screen in sustained motion, the engine's own call.
    pub moving: bool,
    pub picture: laminar_laminar::Picture,
    /// The engine's telemetry columns (Tx::telemetry), without the newline.
    pub telemetry: String,
}

/// What the viewer knows when a picture is complete.
pub struct Decoded {
    pub generation: u32,
    pub id: u64,
    pub capture: u64,
    pub start: u64,
    pub end: u64,
    pub offset: i64,
    pub rtt: u64,
    pub size: (u32, u32),
}

#[derive(Default)]
pub struct Frames {
    out: Option<Writer>,
    host: bool,
    open: VecDeque<Picture>,
    /// Viewer packets read and not yet part of a finished picture:
    /// sequence, time, bytes, whether it ends a picture, and the generation
    /// if it starts one.
    read: VecDeque<(u32, u64, u32, bool, Option<u32>)>,
    next: u32,
    /// One row a second (`.seconds`), and what its header says.
    meter: Option<super::seconds::Meter>,
    head: super::seconds::Head,
    /// This viewer learns when the display showed a picture.
    told: bool,
    next_tick: u64,
    /// Kept with or without a log.
    pub felt: super::felt::Felt,
    codec: String,
    /// Lines the host has sent about itself: a few per session at most.
    host_lines: u32,
    /// What the host said before this log opened: the Apple viewers open it
    /// once connected, after a Mac host has already told its hardware.
    early: Vec<String>,
}

fn time(t: u64) -> String {
    if t == 0 { String::new() } else { t.to_string() }
}

/// Sequence number and end mark of a packet that carries picture data.
fn data(b: &[u8]) -> Option<(u32, bool)> {
    laminar_laminar::sequence(b)
}

impl Frames {
    /// Where the host's decision rows go (Reports::log).
    pub fn decisions(&self) -> Option<SyncSender<String>> {
        self.out.as_ref()?.rows.clone()
    }
    /// Start a log. `about` says what the session ran on, as key=value words.
    /// `base` names the session's files, as dir/ID.ROLE.
    pub fn open(path: &Path, host: bool, about: &str) -> std::io::Result<Self> {
        let role = if host { "host" } else { "viewer" };
        let trial = std::env::var("LAMINAR_TRIAL").unwrap_or_default();
        let trial: String = trial.chars().filter(|c| !c.is_whitespace()).collect();
        let columns = if host { HOST } else { VIEWER };
        let header = format!(
            "# laminar-frames {VERSION} role={role} os={} trial={trial} {about}\n{columns}\n",
            std::env::consts::OS
        );
        let mut log = Self::default();
        log.out = Some(Writer::open(path, header, host)?);
        log.host = host;
        let now = super::clock();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        log.head = super::seconds::Head {
            host,
            trial: !trial.is_empty(),
            id: name.split('.').next().and_then(|d| d.parse().ok()).unwrap_or(0),
            wall_ms: wall_ms(),
            clock_ns: now,
            ..Default::default()
        };
        log.meter = Some(super::seconds::Meter::new(host, now, log.head.wall_ms));
        if let Some(dir) = path.parent() {
            super::logs::folder(dir);
        }
        log.write_head();
        Ok(log)
    }
    fn write_head(&mut self) {
        let h = format!("{HEAD}{}", hex(&self.head.bytes()));
        if let Some(out) = &mut self.out {
            out.push(h);
        }
    }
    /// A line for `ID.ROLE.events`.
    fn line(&mut self, line: String) {
        if let Some(out) = &mut self.out {
            out.push(format!("{EVENT}{line}"));
        }
    }
    /// Called every step of the session loop: hands finished seconds to the
    /// writer, four times a second at most.
    pub fn tick(&mut self, now: u64) {
        if let Some(m) = &mut self.meter {
            m.step(now);
        }
        if now < self.next_tick || self.out.is_none() {
            return;
        }
        self.next_tick = now + 250_000_000;
        let rows = self.meter.as_mut().map(|m| m.due(now, wall_ms(), false)).unwrap_or_default();
        self.rows(rows);
    }
    fn rows(&mut self, rows: Vec<[u8; super::seconds::ROW]>) {
        if let Some(out) = &mut self.out {
            for r in rows {
                out.push(format!("{SECOND}{}", hex(&r)));
            }
        }
    }
    /// This machine's hardware line; the writer thread fills in the rest.
    pub fn hardware(&mut self, w: u32, h: u32) {
        self.line(format!("hardware-here,{},display={w}x{h}", wall_s()));
    }
    /// The viewer's own decoder: one codec line at the start.
    pub fn viewer_codec(&mut self, what: &str) {
        self.line(format!("codec,{},side=viewer,{what}\n", wall_s()));
    }
    /// A line the host sent about itself (hardware or codec), side=host.
    pub fn host_line(&mut self, line: &str) {
        let Some((kind, rest)) = line.split_once(',') else { return };
        if !matches!(kind, "hardware" | "codec") || line.len() > 480 || rest.contains('\n') {
            return;
        }
        if self.out.is_none() {
            if self.early.len() < 32 {
                self.early.push(line.to_owned());
            }
            return;
        }
        // A host can say this much about itself, not fill the disk.
        if self.host_lines >= 32 {
            return;
        }
        self.host_lines += 1;
        let rest = rest.replace("side=host,", "").replace(",side=host", "");
        self.line(format!("{kind},{},side=host,{rest}\n", wall_s()));
    }
    /// What the host said before `self` opened, written into `log`.
    pub fn hand_over(&mut self, log: &mut Frames) {
        for line in std::mem::take(&mut self.early) {
            log.host_line(&line);
        }
        log.felt = std::mem::take(&mut self.felt);
    }
    /// The host's load, for this second's row.
    pub fn host_load(&mut self, t: u64, load: [u16; 3]) {
        if let Some(m) = &mut self.meter {
            m.at(t).host_load = Some(load);
        }
    }
    /// Which computer this viewer's session is with (viewer::peer).
    pub fn peer(&mut self, peer: u64) {
        if self.out.is_some() && self.head.peer != peer {
            self.head.peer = peer;
            self.write_head();
        }
    }
    /// The stream's size, if no frame has told it yet.
    pub fn size(&mut self, w: u32, h: u32) {
        if self.head.width == 0 && w > 0 {
            (self.head.width, self.head.height) = (w, h);
            self.write_head();
        }
    }
    pub fn on(&self) -> bool {
        self.out.is_some()
    }
    /// The class and time of an input. Pointer moves are too frequent to help.
    pub fn input(&mut self, t: u64, a: &Action) {
        if let Some(m) = &mut self.meter {
            m.input(t, super::seconds::input_kind(a.kind));
        }
        let class = match a.kind {
            1 | 8 => return,
            3 => "scroll",
            2 | 5 | 6 | 7 | 10 => "button",
            4 | 9 | 11 | 12 => "key",
            _ => "other",
        };
        if let Some(out) = &mut self.out {
            out.push(format!("input,{class},{t}\n"));
        }
    }
    /// A route, a cut, an encoder error: anything that explains a bad second.
    pub fn event(&mut self, t: u64, what: &str) {
        if let Some(out) = &mut self.out {
            out.push(format!("event,{t},{what}\n"));
        }
        let name: String = what.chars().map(|c| if c == ',' || c == ' ' { '-' } else { c }).collect();
        self.line(format!("event,{},{name}\n", wall_s()));
    }
    /// Viewer: an input took `ns` from live_input to the network.
    pub fn input_delay(&mut self, t: u64, ns: u64) {
        if let Some(m) = &mut self.meter {
            m.input_delay(t, ns);
        }
    }
    /// Viewer: an input waited `ns` for the session thread (live_input_waited).
    pub fn input_wait(&mut self, t: u64, ns: u64) {
        if let Some(m) = &mut self.meter {
            m.input_wait(t, ns);
        }
    }
    /// Viewer: a receipt took `ns` from being made to the network.
    pub fn receipt_hold(&mut self, t: u64, ns: u64) {
        if let Some(m) = &mut self.meter {
            m.receipt_hold(t, ns);
        }
    }
    /// Host: a key or click took `ns` from arriving to its injection.
    pub fn key_wait(&mut self, t: u64, ns: u64) {
        if let Some(m) = &mut self.meter {
            m.key_wait(t, ns);
        }
    }
    /// Viewer: the app's main thread ran `ns` late.
    pub fn main_late(&mut self, t: u64, ns: u64) {
        if let Some(m) = &mut self.meter {
            m.main_late(t, ns);
        }
    }
    /// The sound counters so far (Meter::sound).
    pub fn sound(&mut self, t: u64, totals: [u64; 4], missed: u64, ahead: u32) {
        if !self.host {
            self.felt.sound(t, totals[1] + missed);
        }
        if let Some(m) = &mut self.meter {
            m.sound(t, totals);
            m.ahead(t, missed, ahead);
        }
    }
    /// A controller's state was sent (viewer) or taken (host).
    pub fn pad(&mut self, t: u64) {
        if let Some(m) = &mut self.meter {
            m.input(t, 4);
        }
    }

    /// Why the session ended. Known reasons by name, an I/O error by kind,
    /// anything else as `other`: an error's text can carry an address.
    pub fn ended(&mut self, t: u64, e: &anyhow::Error) {
        let why = super::ffi::end_reason(e);
        self.event(t, &format!("end,{why}"));
        self.head.end = super::seconds::end_code(&why);
        self.write_head();
    }

    pub fn encoded(&mut self, e: Encoded) {
        if !self.on() {
            return;
        }
        let p = e.picture;
        if let Some(m) = &mut self.meter {
            m.encoded(
                e.end,
                e.id,
                e.capture,
                e.start,
                e.reason,
                e.moving,
                p.qp,
                &e.telemetry,
                [p.encoder_ns, p.text_ns, p.convert_ns],
            );
        }
        // Tile frames come and go between video frames: only a change of
        // video codec or encoder is worth a line.
        let codec = super::seconds::codec_fields(p.codec);
        if p.codec != "tiles" && codec != self.codec {
            self.line(format!("codec,{},side=host,{codec}\n", wall_s()));
            self.codec = codec;
        }
        if self.head.width == 0 && p.size.0 > 0 {
            (self.head.width, self.head.height) = (p.size.0 as u32, p.size.1 as u32);
            self.write_head();
        }
        self.add(Picture {
            generation: e.generation,
            capture: e.capture,
            made: e.end,
            first: e.first,
            before: format!(
                "{},{},{},{},{},{}",
                e.generation,
                e.id,
                e.capture,
                time(e.submitted),
                e.start,
                e.end
            ),
            after: format!(
                "{},{},{},{},{}",
                e.reason,
                u8::from(e.moving),
                p.codec,
                p.qp,
                e.telemetry.trim_end()
            ),
            parts: format!(
                "{},{},{},{},{},{},{},{},{},{},{},{}",
                p.encoder_ns, p.text_ns, p.convert_ns, p.tiles, p.area[0], p.area[1], p.area[2], p.area[3], p.shift, p.told_bps, p.search_ns, p.searched
            ),
            ..Default::default()
        });
    }
    /// A packet left the socket.
    pub fn sent(&mut self, seq: u32, t: u64, bytes: usize, (due, handed): (u64, u64)) {
        if let Some(m) = &mut self.meter {
            m.sent(t, bytes);
        }
        let retry = seq < self.next;
        self.next = self.next.max(seq + 1);
        // The next picture is often encoded while packets of this one wait.
        let Some(p) = self.open.iter_mut().rev().find(|p| p.first <= seq) else { return };
        p.bytes += bytes as u64;
        if retry {
            p.retries += 1;
            return;
        }
        let (last, widest, before) = (p.wire.1, p.longest_gap, p.packets);
        p.packet(t);
        if p.longest_gap > widest {
            p.hole = (before, due.saturating_sub(last), handed.saturating_sub(last));
        }
    }

    /// A datagram was read, before anything was decoded.
    pub fn read(&mut self, t: u64, b: &[u8]) {
        if !self.on() {
            return;
        }
        if let Some(m) = &mut self.meter {
            m.read(t, b.len());
        }
        if let Some((seq, end)) = data(b)
            && seq >= self.next
        {
            if self.read.len() == 8192 {
                self.read.pop_front();
            }
            let starts = laminar_laminar::frame_header(b).map(|h| Stamp::parse(h).0);
            self.read.push_back((seq, t, b.len() as u32, end, starts));
        }
    }
    /// Packets of the session so far, see `Meter::packets`.
    pub fn packets(&mut self, t: u64, sent: u64, received: u64) {
        if let Some(m) = self.meter.as_mut().filter(|_| !self.host) {
            m.packets(t, sent, received);
        }
    }
    pub fn decoded(&mut self, d: Decoded) {
        self.felt.decoded(d.generation, d.id, d.capture, d.offset);
        if !self.on() {
            return;
        }
        // Pictures finish in order, but not every one does: whatever came
        // before this one's first packet belongs to one that was given up.
        let first = self.read.iter().find(|r| r.4 == Some(d.generation)).map_or(0, |r| r.0);
        let last = self.read.iter().filter(|r| r.3 && r.0 >= first).map(|r| r.0).min();
        if let Some(m) = &mut self.meter {
            m.decoded(d.end, d.start, d.rtt, last.is_some());
        }
        if self.head.width == 0 && d.size.0 > 0 {
            (self.head.width, self.head.height) = d.size;
            self.write_head();
        }
        let mut p = Picture {
            generation: d.generation,
            capture: d.capture,
            offset: d.offset,
            ..Default::default()
        };
        if let Some(last) = last {
            for r in self.read.iter().filter(|r| (first..=last).contains(&r.0)) {
                p.packet(r.1);
                p.bytes += u64::from(r.2);
            }
            self.read.retain(|r| r.0 > last);
            self.next = last + 1;
        }
        p.before = format!("{},{},{}", d.generation, d.id, d.capture);
        p.after = format!("{},{},{},{},{},{}", d.start, d.end, d.offset, d.rtt, d.size.0, d.size.1);
        self.add(p);
    }
    /// The unit handed to a decoder on a thread of its own at `asked` was
    /// finished at `done`. Until now its picture ended with the hand-over.
    pub fn finished(&mut self, asked: u64, done: u64) {
        for p in self.open.iter_mut().rev() {
            let mut after = p.after.splitn(3, ',');
            let mut time = || after.next().and_then(|t| t.parse::<u64>().ok());
            let (Some(start), Some(end)) = (time(), time()) else { continue };
            if (start..=end).contains(&asked) {
                p.after = format!("{start},{},{}", done.max(end), after.next().unwrap_or(""));
                if let Some(m) = &mut self.meter {
                    m.finished(end, done);
                }
                return;
            }
        }
    }
    /// The display took a picture (0 if unknown), and later showed it. The
    /// file keeps both times as they came.
    pub fn shown(&mut self, generation: u32, submitted: u64, shown: u64) {
        self.felt.shown(generation, submitted, shown);
        if generation >= EARLY {
            // An edit or thumbnail, drawn before its picture was complete.
            if submitted != 0
                && let Some(out) = &mut self.out
            {
                out.push(format!("early,{generation},{submitted}\n"));
            }
        } else if let Some(p) = self.open.iter_mut().rev().find(|p| p.generation == generation) {
            if submitted != 0 {
                p.display.0 = submitted;
                // Some never learn more than this (the Deck).
                if !self.told
                    && let Some(m) = &mut self.meter
                {
                    m.shown(generation, p.capture, p.offset, submitted);
                }
            }
            if shown != 0 {
                let shown = on_screen(p.display.0, shown);
                p.display.1 = shown;
                self.told = true;
                if let Some(m) = &mut self.meter {
                    m.shown(generation, p.capture, p.offset, shown);
                }
            }
        }
    }

    fn add(&mut self, p: Picture) {
        if self.open.len() == OPEN {
            self.finish();
        }
        self.open.push_back(p);
    }
    fn finish(&mut self) {
        let (Some(p), Some(out)) = (self.open.pop_front(), &mut self.out) else { return };
        if self.host
            && let Some(m) = &mut self.meter
        {
            m.host_frame(p.capture, p.made, p.wire, p.retries);
        }
        let (first, last) = (time(p.wire.0), time(p.wire.1));
        out.push(if self.host {
            format!(
                "{},{first},{last},{},{},{},{},{},{},{},{},{},{}\n",
                p.before,
                p.packets,
                p.bytes,
                p.retries,
                p.after,
                p.bursts,
                p.longest_gap,
                p.parts,
                p.hole.0,
                p.hole.1,
                p.hole.2
            )
        } else {
            let mut after = p.after.splitn(3, ',');
            let (start, end) = (after.next().unwrap_or(""), after.next().unwrap_or(""));
            format!(
                "{},{first},{last},{start},{end},{},{},{},{},{},{},{}\n",
                p.before,
                time(p.display.0),
                time(p.display.1),
                p.packets,
                p.bytes,
                after.next().unwrap_or(""),
                p.bursts,
                p.longest_gap
            )
        });
    }
}
impl Drop for Frames {
    fn drop(&mut self) {
        while !self.open.is_empty() {
            self.finish();
        }
        if self.out.is_some() {
            let rows = self.meter.as_mut().map(|m| m.due(super::clock(), wall_ms(), true)).unwrap_or_default();
            self.rows(rows);
            if self.head.end == 0 {
                self.head.end = 1;
            }
            self.head.dropped = self.out.as_ref().map_or(0, |o| o.lost.min(u64::from(u32::MAX)) as u32);
            self.write_head();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_and_events_are_written_without_a_thread() {
        // As in a browser, where the page keeps no frames.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("1797900000000005.viewer");
        let mut beside = Beside::new(&base, false);
        let head = crate::seconds::Head { peer: 7, ..Default::default() };
        let mut row = [0; crate::seconds::ROW];
        row[..4].copy_from_slice(&9u32.to_le_bytes());
        assert!(beside.take(&format!("{HEAD}{}", hex(&head.bytes()))));
        assert!(beside.take(&format!("{SECOND}{}", hex(&row))));
        assert!(beside.take(&format!("{EVENT}end,9,closed\n")));
        assert!(!beside.take("a frame's row"));
        let b = std::fs::read(base.with_extension("viewer.seconds")).unwrap();
        assert_eq!(b[..crate::seconds::HEAD], head.bytes());
        assert_eq!(b[crate::seconds::HEAD..][..4], row[..4]);
        assert_eq!(b.len(), crate::seconds::HEAD + crate::seconds::ROW);
        let events = std::fs::read_to_string(base.with_extension("viewer.events")).unwrap();
        assert_eq!(events, "end,9,closed\n");
    }

    fn packet(seq: u32, end: bool) -> Vec<u8> {
        let mut b = vec![0; 100];
        b[8..12].copy_from_slice(&seq.to_le_bytes());
        b[12] = u8::from(end);
        b
    }
    fn rows(path: &Path) -> Vec<Vec<String>> {
        let text = expand(path).unwrap();
        text.lines().map(|l| l.split(',').map(str::to_owned).collect()).collect()
    }
    fn encoded(generation: u32, first: u32) -> Encoded<'static> {
        Encoded {
            generation,
            first,
            id: 7,
            capture: 1000,
            submitted: 1100,
            start: 1200,
            end: 1300,
            reason: "video-motion",
            moving: true,
            picture: Default::default(),
            telemetry: "1000,900,800,2000,1000,0,0,0,0,1,100,500,64,32,40\n".into(),
        }
    }

    #[test]
    fn host_row_times_the_first_and_last_packet_and_counts_retries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h");
        let mut f = Frames::open(&path, true, "build=x").unwrap();
        f.encoded(encoded(1, 0));
        f.sent(0, 2000, 100, (0, 0));
        // The next picture is encoded before this one's last packet leaves.
        f.encoded(encoded(2, 2));
        f.sent(1, 2500, 100, (2100, 2300));
        f.sent(2, 3000, 100, (0, 0));
        f.sent(0, 3100, 100, (0, 0));
        drop(f);
        let r = rows(&path);
        assert!(r[0][0].starts_with("# laminar-frames 6 role=host"));
        assert_eq!(r[1].len(), r[2].len());
        assert_eq!(
            r[2][..13],
            [
                "1",
                "7",
                "1000",
                "1100",
                "1200",
                "1300",
                "2000",
                "2500",
                "2",
                "300",
                "1",
                "video-motion",
                "1"
            ]
        );
        assert_eq!(r[1][12], "moving");
        assert_eq!(r[3][6..11], ["3000", "3000", "1", "100", "0"]);
        assert_eq!(r[2][29..32], ["40", "1", "500"]);
        assert_eq!(r[1][32..35], ["encoder_ns", "text_ns", "convert_ns"]);
        assert_eq!(r[1][35..], ["tiles", "area_x", "area_y", "area_w", "area_h", "shift", "told_bps", "search_ns", "searched", "gap_after", "gap_asked", "gap_handed"]);
        assert_eq!(r[1][27..29], ["width", "height"]);
        assert_eq!(r[3][27..29], ["64", "32"]);
        assert_eq!(r[2][r[2].len() - 3..], ["1", "100", "300"]);
    }

    #[test]
    fn packets_that_come_in_groups_count_as_bursts() {
        let dir = tempfile::tempdir().unwrap();
        let ms = 1_000_000;
        // Three groups 2 and 3 ms apart, or the same packets 0.4 ms apart.
        let grouped = [0, 10, 20, 2 * ms, 2 * ms + 10, 5 * ms].map(|t| ms + t);
        let even = [0, 1, 2, 3, 4, 5].map(|i| ms + i * 400_000);
        // A block's first row is kept whole, to the nanosecond.
        for (times, want) in [(grouped, ["3", "2999990"]), (even, ["1", "400000"])] {
            let (host, viewer) = (dir.path().join("h"), dir.path().join("v"));
            let _ = (std::fs::remove_file(hour(&host, 0)), std::fs::remove_file(hour(&viewer, 0)));
            let mut h = Frames::open(&host, true, "").unwrap();
            let mut v = Frames::open(&viewer, false, "").unwrap();
            h.encoded(encoded(1, 0));
            for (seq, t) in times.into_iter().enumerate() {
                h.sent(seq as u32, t, 100, (0, 0));
                v.read(t, &packet(seq as u32, seq == 5));
            }
            v.decoded(Decoded {
                generation: 1,
                id: 1,
                capture: 5,
                start: 20,
                end: 25,
                offset: 0,
                rtt: 9,
                size: (64, 32),
            });
            drop((h, v));
            for path in [host, viewer] {
                let r = rows(&path);
                let n = r[1].iter().position(|c| c == "bursts").unwrap();
                assert_eq!(r[2].len(), r[1].len());
                assert_eq!(r[2][n..n + 2], want);
            }
        }
    }

    #[test]
    fn a_picture_that_was_given_up_leaves_its_packets_to_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v");
        let mut f = Frames::open(&path, false, "").unwrap();
        let us = 1000;
        for generation in 1..=3u32 {
            let mut b = packet(generation, true);
            b[12] |= 8;
            b[13..81].copy_from_slice(&Stamp::default().header(generation));
            f.read(u64::from(generation) * 10 * us, &b);
        }
        for generation in 2..=3 {
            f.decoded(Decoded {
                generation,
                id: 1,
                capture: us,
                start: 50 * us,
                end: 60 * us,
                offset: 0,
                rtt: 9,
                size: (64, 32),
            });
        }
        drop(f);
        let r = rows(&path);
        assert_eq!([&r[2][3], &r[2][9], &r[3][3], &r[3][9]], ["20000", "1", "30000", "1"]);
    }

    #[test]
    fn a_decoder_on_its_own_thread_tells_when_it_was_done() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("7.viewer");
        let mut f = Frames::open(&path, false, "").unwrap();
        let now = crate::clock();
        for (generation, start) in [(1, now), (2, now + 10_000_000)] {
            f.decoded(Decoded {
                generation,
                id: u64::from(generation),
                capture: now,
                start,
                end: start + 2_000_000,
                offset: 0,
                rtt: 9,
                size: (64, 32),
            });
        }
        f.finished(now + 11_000_000, now + 18_000_000);
        assert_eq!(f.meter.as_mut().unwrap().at(now).decode, [2_000_000, 8_000_000]);
        let after = |i: usize| f.open[i].after.clone();
        assert!(after(0).starts_with(&format!("{now},{},0,9,", now + 2_000_000)));
        assert!(after(1).starts_with(&format!("{},{},0,9,", now + 10_000_000, now + 18_000_000)));
    }

    #[test]
    fn a_picture_shown_after_a_newer_edit_is_counted() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = Frames::open(&dir.path().join("7.viewer"), false, "").unwrap();
        let now = crate::clock();
        // The edit of picture 9 comes before pictures 7 and 8.
        f.shown(EARLY | 9, now, 0);
        for generation in 7..=8 {
            f.decoded(Decoded {
                generation,
                id: u64::from(generation),
                capture: now,
                start: now,
                end: now,
                offset: 0,
                rtt: 9,
                size: (64, 32),
            });
            f.shown(generation, now + 1000, 0);
        }
        assert_eq!(f.meter.as_mut().unwrap().at(now).frames, 2);
    }

    #[test]
    fn a_viewer_that_never_learns_when_a_picture_showed_still_counts_it() {
        for (told, want) in [(false, 2), (true, 1)] {
            let dir = tempfile::tempdir().unwrap();
            let mut f = Frames::open(&dir.path().join("7.viewer"), false, "").unwrap();
            let now = crate::clock();
            for generation in 1..=2 {
                f.decoded(Decoded {
                    generation,
                    id: 1,
                    capture: now,
                    start: now,
                    end: now,
                    offset: 0,
                    rtt: 9,
                    size: (64, 32),
                });
                f.shown(generation, now + 1000, 0);
                // With a display that tells, one handed over and never shown is not a picture.
                if told && generation == 1 {
                    f.shown(generation, 0, now + 2000);
                }
            }
            assert_eq!(f.meter.as_mut().unwrap().at(now).frames, want);
        }
    }

    #[test]
    fn a_picture_is_not_seen_before_it_is_handed_over() {
        const MS: u64 = 1_000_000;
        assert_eq!([on_screen(5, 0), on_screen(5, 3), on_screen(5, 8)], [5, 5, 8]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v");
        let mut f = Frames::open(&path, false, "").unwrap();
        // Seconds count from when the log opened: all of these are in one.
        let t0 = f.head.clock_ns + 3000 * MS;
        // A still desktop: a picture every 300 ms, handed over 30 ms after its
        // capture, and said to be on screen from the last refresh known of.
        let told = [30, 100, 100, 931];
        for (i, told) in (0..).zip(told) {
            let (generation, capture) = (i as u32 + 1, t0 + i * 300 * MS);
            f.decoded(Decoded {
                generation,
                id: generation.into(),
                capture,
                start: capture,
                end: capture,
                offset: 0,
                rtt: 9,
                size: (64, 32),
            });
            f.shown(generation, capture + 30 * MS, 0);
            f.shown(generation, 0, t0 + told * MS);
        }
        let s = f.meter.as_mut().unwrap().at(t0);
        let row = s.row(0, false);
        let at = |i: usize| u16::from_le_bytes([row[i], row[i + 1]]);
        // Median and worst delay in tenths of a ms, and the longest wait.
        assert_eq!((s.frames, at(10), at(12), at(16)), (4, 300, 310, 10));
    }

    #[test]
    fn viewer_row_splits_interleaved_pictures_and_waits_for_the_display() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v");
        let mut f = Frames::open(&path, false, "").unwrap();
        // The next picture's first packet overtakes this one's last.
        // Times in microseconds, as the file keeps them.
        let us = 1000;
        for (seq, t, end) in [(0, 10, false), (2, 11, false), (1, 12, true), (3, 13, true)] {
            f.read(t * us, &packet(seq, end));
        }
        let d = |generation| Decoded {
            generation,
            id: 1,
            capture: 5 * us,
            start: 20 * us,
            end: 25 * us,
            offset: -3,
            rtt: 9,
            size: (64, 32),
        };
        f.decoded(d(1));
        f.decoded(d(2));
        f.shown(1, 30 * us, 0);
        f.shown(1, 0, 38 * us);
        drop(f);
        let r = rows(&path);
        assert_eq!(r[1].len(), r[2].len());
        assert_eq!(
            r[2],
            [
                "1", "1", "5000", "10000", "12000", "20000", "25000", "30000", "38000", "2", "200",
                "-3", "9", "64", "32", "1", "2000"
            ]
        );
        assert_eq!(r[3][3..5], ["11000", "13000"]);
        assert_eq!(r[3][7..9], ["", ""]);
    }

    #[test]
    fn a_sender_left_behind_never_keeps_the_writer_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1797900000000001.host");
        let mut f = Frames::open(&path, true, "").unwrap();
        let stray = f.decisions().unwrap();
        stray.send("d,1,receipt,,,9,9,,,,,,,,,,,,,,,,\n".into()).unwrap();
        f.encoded(encoded(1, 0));
        let start = std::time::Instant::now();
        drop(f);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert!(expand(&path).unwrap().contains("d,1,receipt"));
        drop(stray);
    }

    #[test]
    fn tile_frames_between_video_frames_write_one_codec_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1797900000000778.host");
        let mut f = Frames::open(&path, true, "").unwrap();
        for g in 0..10 {
            let mut e = encoded(g, 0);
            e.picture.codec = if g % 2 == 0 { "hevc" } else { "tiles" };
            f.encoded(e);
        }
        drop(f);
        let events = std::fs::read_to_string(dir.path().join("1797900000000778.host.events")).unwrap();
        assert_eq!(events.lines().filter(|l| l.starts_with("codec,")).count(), 1, "{events}");
    }

    #[test]
    fn the_hosts_lines_land_in_the_viewers_events_with_side_host() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1797900000000777.viewer");
        let mut f = Frames::open(&path, false, "").unwrap();
        f.host_line("hardware,display=3440x1440,side=host,os=linux,cores=16");
        f.host_line("codec,side=host,name=av1");
        f.host_line("event,not-from-the-host");
        for _ in 0..100 {
            f.host_line("codec,side=host,name=hevc");
        }
        f.host_load(super::super::clock(), [120, 900, u16::MAX]);
        drop(f);
        let events = std::fs::read_to_string(dir.path().join("1797900000000777.viewer.events")).unwrap();
        let lines: Vec<&str> = events.lines().collect();
        assert_eq!(lines.len(), 32, "a host says 32 lines at most: {events}");
        assert!(lines[0].starts_with("hardware,") && lines[0].contains(",side=host,display=3440x1440,os=linux"), "{events}");
        assert!(lines[1].starts_with("codec,") && lines[1].ends_with(",side=host,name=av1"), "{events}");
        let b = std::fs::read(dir.path().join("1797900000000777.viewer.seconds")).unwrap();
        let last = &b[b.len() - 96..];
        assert_eq!(u16::from_le_bytes([last[72], last[73]]), 120);
        assert_eq!(u16::from_le_bytes([last[74], last[75]]), 900);
    }

    #[test]
    fn every_row_keeps_its_own_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("i");
        let mut f = Frames::open(&path, true, "").unwrap();
        for (g, id) in [(1, 7), (2, 9), (3, 12)] {
            f.encoded(Encoded { id, ..encoded(g, g - 1) });
            f.sent(g - 1, 2000 + u64::from(g), 100, (0, 0));
        }
        drop(f);
        let ids: Vec<String> = rows(&path)[2..].iter().map(|r| r[1].clone()).collect();
        assert_eq!(ids, ["7", "9", "12"]);
    }

    #[test]
    fn a_cut_off_block_loses_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1797900000000002.host");
        let header = format!("# laminar-frames {VERSION} role=host\n{HOST}\n");
        let mut file = File::create(hour(&path, 0)).unwrap();
        for block in ["d,1,first\n", "d,2,second\n"] {
            let mut z = zstd::encode_all(format!("{header}{block}").as_bytes(), 3).unwrap();
            if block.contains("second") {
                z.truncate(z.len() - 4);
            }
            file.write_all(&z).unwrap();
        }
        drop(file);
        let text = expand(&path).unwrap();
        assert!(text.contains("d,1,first"), "{text}");
    }

    #[test]
    fn input_rows_never_say_which_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("i");
        let mut f = Frames::open(&path, false, "").unwrap();
        f.input(42, &Action { kind: 11, key: 227, ..Default::default() });
        f.input(43, &Action { kind: 8, ..Default::default() });
        drop(f);
        assert_eq!(rows(&path)[2..], [["input", "key", "42"]]);
    }

    #[test]
    fn an_end_names_its_reason_but_never_an_address() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("e");
        let mut f = Frames::open(&path, true, "").unwrap();
        f.ended(7, &anyhow::anyhow!("UDP consent expired"));
        f.ended(8, &anyhow::anyhow!("connect 192.0.2.1:9: refused"));
        f.ended(9, &std::io::Error::from(std::io::ErrorKind::TimedOut).into());
        drop(f);
        assert_eq!(
            rows(&path)[2..],
            [
                ["event", "7", "end", "UDP-consent-expired"],
                ["event", "8", "end", "other"],
                ["event", "9", "end", "io-TimedOut"],
            ]
        );
    }

    /// What a picture costs the session thread on both sides: 40 packets, 120
    /// pictures a second. Run in release with --ignored --nocapture.
    #[test]
    #[ignore = "measures time"]
    fn cost() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = Frames::open(&dir.path().join("h"), true, "").unwrap();
        let mut viewer = Frames::open(&dir.path().join("v"), false, "").unwrap();
        let (mut costs, mut seq) = (vec![], 0u32);
        for g in 1..=1200 {
            let packets: Vec<_> = (0..40).map(|i| packet(seq + i, i == 39)).collect();
            let start = std::time::Instant::now();
            host.encoded(encoded(g, seq));
            for (i, b) in packets.iter().enumerate() {
                host.sent(seq + i as u32, 5000, b.len(), (0, 0));
            }
            let middle = std::time::Instant::now();
            for b in &packets {
                viewer.read(6000, b);
            }
            viewer.decoded(Decoded {
                generation: g,
                id: 1,
                capture: 5,
                start: 20,
                end: 25,
                offset: -3,
                rtt: 9,
                size: (64, 32),
            });
            viewer.shown(g, 30, 0);
            viewer.shown(g, 0, 38);
            costs.push((middle - start, middle.elapsed()));
            seq += 40;
            std::thread::sleep(std::time::Duration::from_micros(500));
        }
        for (name, mut c) in [
            ("host", costs.iter().map(|c| c.0).collect::<Vec<_>>()),
            ("viewer", costs.iter().map(|c| c.1).collect()),
        ] {
            c.sort();
            println!("{name} p50 {:?} p99 {:?} max {:?}", c[600], c[1188], c[1199]);
        }
        drop((host, viewer));
        assert_eq!(rows(&dir.path().join("v")).len(), 1202);
    }
}

#[cfg(test)]
mod switch_tests {
    #[test]
    fn a_logs_off_file_keeps_the_timing_log_closed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("logs-off"), "").unwrap();
        let mut host = crate::Live::new(true);
        host.log_frames(dir.path(), 5);
        assert!(!host.frames.on());
        std::fs::remove_file(dir.path().join("logs-off")).unwrap();
        host.log_frames(dir.path(), 5);
        assert!(host.frames.on());
    }

    /// Rewrites an old host decision log (session-ID.host.csv) as the new
    /// compressed host file, to check the tools read both the same:
    /// OLD=... OUT=dir cargo test -p laminar-live --lib old_host_log -- --ignored
    #[test]
    #[ignore = "a conversion"]
    fn old_host_log_in_the_new_files() {
        use super::{HOST, VERSION, Writer};
        use std::path::Path;
        let (Some(old), Some(out)) = (std::env::var_os("OLD"), std::env::var_os("OUT")) else {
            return;
        };
        let text = std::fs::read_to_string(&old).unwrap();
        let id = Path::new(&old).file_name().unwrap().to_string_lossy()[8..]
            .split('.')
            .next()
            .unwrap()
            .to_string();
        let base = Path::new(&out).join(format!("{id}.host"));
        let header = format!("# laminar-frames {VERSION} role=host os=old trial=0\n{HOST}\n");
        let w = Writer::open(&base, header, true).unwrap();
        let rows = w.rows.clone().unwrap();
        for line in text.lines().skip(1) {
            let c: Vec<&str> = line.split(',').collect();
            if c.len() != 22 || c[1] == "in" || c[1] == "out" {
                continue;
            }
            let framed = !c[6].is_empty()
                && !c[7].is_empty()
                && !c[1].starts_with("preview")
                && !c[1].starts_with("replaced");
            if framed {
                // generation,id,capture,submitted..last_send,packets,sent,retries,
                // reason,moving,codec,qp, the engine's 14, bursts, gap.
                rows.send(format!(
                    "{},0,{},,,{},,,0,0,0,{},0,,,{},0,0\n",
                    c[7],
                    c[6],
                    c[0],
                    c[1],
                    c[8..22].join(",")
                ))
                .unwrap();
            } else {
                rows.send(format!("d,{line}\n")).unwrap();
            }
        }
        drop(rows);
        drop(w);
    }
}
