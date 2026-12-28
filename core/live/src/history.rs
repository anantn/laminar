//! Session history: what a viewer shows about its past and running sessions.
//!
//! The session logs (one folder for all of them) hold a row a second for each
//! connection and a few lines of events. `History` reads the ones with one
//! computer, joins connections into sessions, and reduces a stretch to columns
//! for a chart. It only reads, apart from deleting a session. A running session
//! is followed by reading what its file has gained. Numbers only, never pixels,
//! sound or keys.
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

mod words;
pub use words::bound;

/// Connections to one computer at most this many seconds apart are one session.
const JOIN: u32 = 300;
/// A file without a closing row that has stood still this many seconds has
/// crashed. A running viewer writes at least every 10.
const LATE: u32 = 30;

// ---- The files. Nothing below this part knows how
// they are laid out.

const MAGIC: &[u8; 4] = b"LMS1";
const HEAD: usize = 64;
/// What this reader uses of a row. The header says how long a row is.
const ROW: usize = 54;
/// The time of the closing row.
const END: u32 = u32::MAX;

fn seconds(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("{id}.viewer.seconds"))
}
fn events(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("{id}.viewer.events"))
}
/// The id of a viewer's per-second file.
fn named(name: &str) -> Option<u64> {
    name.strip_suffix(".viewer.seconds")?.parse().ok()
}

#[derive(Clone, Copy)]
struct Head {
    /// The length of a row.
    row: usize,
    trial: bool,
    id: u64,
    /// This viewer's wall clock (ms) at the start.
    wall: u64,
    /// Which computer it was with (`viewer::peer`), 0 if unknown.
    peer: u64,
    size: (u32, u32),
    /// Its delay and wait count from when a picture could be seen. Before,
    /// Windows viewers counted from a refresh that could be long before it.
    seen: bool,
    /// Written when it ends.
    why: Why,
}
impl Head {
    fn read(b: &[u8; HEAD]) -> Option<Self> {
        let wide = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let word = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let short = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let ours = &b[..4] == MAGIC && short(4) == 1 && short(6) as usize >= ROW;
        ours.then(|| Self {
            row: short(6).into(),
            trial: b[9] != 0,
            id: wide(16),
            wall: wide(24),
            peer: wide(56),
            size: (word(40), word(44)),
            seen: b[10] == 1,
            why: Why::from(word(52)),
        })
    }
    fn start(&self) -> u32 {
        (self.wall / 1000) as u32
    }
}

/// One second of a session. Times are tenths of a millisecond, 0 if unknown.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Row {
    /// Wall clock, seconds since 1970.
    pub t: u32,
    pub bytes: u32,
    /// New pictures. Refinements of one picture don't count again.
    pub pictures: u16,
    /// From capture on the host to the display taking it: median and worst.
    pub delay: u16,
    pub delay_worst: u16,
    pub round_trip: u16,
    /// Longest wait for a picture the host already had, in milliseconds.
    pub wait: u16,
    /// Lost packets, in hundredths of a percent.
    pub loss: u16,
    /// Tenths of a percent, `u16::MAX` if unknown: this app's use of one core,
    /// the machine's of all of them, and of its graphics card.
    pub app: u16,
    pub cpu: u16,
    pub gpu: u16,
    /// The host's, as it told this viewer.
    pub host_app: u16,
    pub host_cpu: u16,
    pub host_gpu: u16,
    /// Longest gap between pictures shown, in milliseconds.
    gap: u16,
    /// How it felt (`judge`): 0 well, 1 rough, 2 in trouble.
    bad: u8,
    /// The picture ran behind, this second and those around it.
    late: bool,
    /// Why: the delay stayed high, or the network was slow or losing packets.
    slow: bool,
    link: bool,
}
impl Row {
    /// Pictures a second while the picture moved, if it moved for most of this
    /// one. A longer gap is a screen that stood still.
    fn pace(&self) -> Option<f32> {
        let still = if self.gap >= 100 { self.gap } else { 0 };
        (self.pictures >= 8 && still < 600)
            .then(|| f32::from(self.pictures) * 1000. / f32::from(1000 - still))
    }
    /// None is the closing row. `start` is the session's first wall second.
    fn read(b: &[u8], start: u32) -> Option<Self> {
        let word = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let short = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let host = |i: usize| if i + 2 <= b.len() { short(i) } else { u16::MAX };
        // All ones is a number nobody has.
        let known = |i: usize| Some(short(i)).filter(|v| *v != u16::MAX).unwrap_or(0);
        (word(0) != END).then(|| Self {
            t: start.saturating_add(word(0)),
            bytes: word(4),
            pictures: known(8),
            delay: known(10),
            delay_worst: known(12),
            round_trip: known(14),
            wait: known(16) / 10,
            loss: known(18),
            gap: known(52) / 10,
            app: short(24),
            cpu: short(26),
            gpu: short(28),
            host_app: host(72),
            host_cpu: host(74),
            host_gpu: host(76),
            ..Default::default()
        })
    }
    /// Two connections to one computer in the same second.
    fn join(&mut self, o: &Self) {
        self.bytes = self.bytes.saturating_add(o.bytes);
        self.pictures = self.pictures.saturating_add(o.pictures);
        self.delay = self.delay.max(o.delay);
        self.delay_worst = self.delay_worst.max(o.delay_worst);
        self.round_trip = self.round_trip.max(o.round_trip);
        self.wait = self.wait.max(o.wait);
        self.loss = self.loss.max(o.loss);
        self.gap = self.gap.max(o.gap);
        for (a, b) in [
            (&mut self.app, o.app),
            (&mut self.cpu, o.cpu),
            (&mut self.gpu, o.gpu),
            (&mut self.host_app, o.host_app),
            (&mut self.host_cpu, o.host_cpu),
            (&mut self.host_gpu, o.host_gpu),
        ] {
            *a = if *a == u16::MAX {
                b
            } else if b == u16::MAX {
                *a
            } else {
                b.max(*a)
            };
        }
    }
}

/// A picture this late (ms) is a stutter people see.
const STUTTER: u16 = 250;
/// Nothing new for this long (ms) is a stopped picture, as in the bar.
const STOPPED: u16 = 2500;
/// The delay has to stay high this many seconds to count.
const SLOW: usize = 3;
/// And the network slow this many: shorter, and nobody notices.
const LINK: usize = 5;
/// A picture this far behind (ms), without the network's half of a round trip,
/// feels late. Sessions that felt slow had 52 to 60, and one that felt remarkably
/// smooth had 30.
const LATE_PICTURE: f32 = 45.;
/// Judged over this many moving seconds, so that one slow second is no verdict.
const AROUND: usize = 20;
/// Rough moments this close together (s) are one stretch.
const NEAR: u32 = 60;

/// The typical delay in milliseconds: the median of the seconds with new
/// pictures. 0 if unknown.
fn typical(rows: &[Row]) -> f32 {
    let mut all: Vec<_> =
        rows.iter().filter(|r| r.pictures > 0 && r.delay > 0).map(|r| r.delay).collect();
    all.sort_unstable();
    all.get(all.len() / 2).map_or(0., |d| f32::from(*d) / 10.)
}
/// Say of each second how it felt. In trouble: the picture stopped. Rough: a
/// stutter, a delay that stayed high for this session, or a picture that ran
/// behind all around it. A slow link (`HealthState`) is a reason, not a
/// verdict: only what it does to the picture is felt, as by the mark in the
/// viewer's bar (felt.rs).
/// A lost connection is no second of its own: see `drops`.
fn judge(rows: &mut [Row]) {
    let high = (typical(rows) + 40.).max(100.);
    let (mut link, mut lost, mut last) = (crate::HealthState::default(), 0., 0);
    let (mut run, mut poor) = (0, 0);
    let moving: Vec<_> =
        (0..rows.len()).filter(|i| rows[*i].pace().is_some() && rows[*i].delay > 0).collect();
    for (n, &i) in moving.iter().enumerate() {
        let near = &moving[n.saturating_sub(AROUND / 2)..moving.len().min(n + AROUND / 2 + 1)];
        let mut own: Vec<_> = near
            .iter()
            .map(|j| (f32::from(rows[*j].delay) - f32::from(rows[*j].round_trip) / 2.) / 10.)
            .collect();
        own.sort_by(f32::total_cmp);
        // A few seconds say nothing about the rest.
        rows[i].late = own.len() >= AROUND / 2 && own[own.len() / 2] >= LATE_PICTURE;
    }
    // A moment's stillness between late pictures belongs to them.
    for two in moving.windows(2) {
        let [a, b] = [two[0], two[1]].map(|i| rows[i]);
        if a.late && b.late && b.t - a.t <= AROUND as u32 {
            rows[two[0]..two[1]].iter_mut().for_each(|r| r.late = true);
        }
    }
    for i in 0..rows.len() {
        let r = rows[i];
        let next = r.t == last + 1;
        // The log keeps the share that was lost, not how many: whole packets.
        let now = f32::from(r.loss) / 10_000. * r.bytes as f32 / 1200.;
        let two = now + if next { lost } else { 0. };
        let level = link.step(r.t.into(), f32::from(r.round_trip) / 10., two as u32, false);
        (lost, last) = (now, r.t);
        poor = if level < 2 && r.pictures > 0 { if next { poor + 1 } else { 1 } } else { 0 };
        if poor >= LINK {
            rows[i + 1 - poor..=i].iter_mut().for_each(|r| r.link = true);
        }
        run = if r.pictures > 0 && f32::from(r.delay) / 10. > high {
            if next { run + 1 } else { 1 }
        } else {
            0
        };
        if run >= SLOW {
            rows[i + 1 - run..=i].iter_mut().for_each(|r| r.slow = true);
        }
    }
    for r in rows {
        r.bad = match r.wait {
            STOPPED.. => 2,
            STUTTER.. => 1,
            _ => u8::from(r.slow || r.late),
        };
    }
}

impl Column {
    /// Its colour in a session's bar: `health`, or 3 where nothing was
    /// connected. A lost connection counts until the next one.
    pub fn mark(&self) -> u8 {
        if self.seconds == 0 && self.health != 0 { 3 } else { self.health as u8 }
    }
}

/// A stretch that was rough, and why.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Rough {
    pub from: u32,
    pub to: u32,
    /// As the mark in the bar: 1 rough, 0 in trouble.
    pub health: u8,
    /// Lost connections, and the seconds without one after them.
    pub drops: u32,
    pub away: u32,
    /// Seconds with a stutter, and the longest wait in milliseconds.
    pub stutters: u32,
    pub wait: u16,
    /// Seconds the delay stayed high, and the highest in milliseconds.
    pub slow: u32,
    pub delay: f32,
    /// Seconds the network was slow or losing packets.
    pub link: u32,
    /// Seconds the picture ran behind.
    pub late: u32,
}
impl Rough {
    fn of(r: &Row) -> Self {
        Self {
            from: r.t,
            to: r.t.saturating_add(1),
            health: 2 - r.bad,
            stutters: (r.wait >= STUTTER).into(),
            wait: if r.wait >= STUTTER { r.wait } else { 0 },
            slow: r.slow.into(),
            // A quick second among late ones is no reason.
            delay: Some(f32::from(r.delay) / 10.)
                .filter(|d| r.slow || r.late && *d >= LATE_PICTURE)
                .unwrap_or(0.),
            link: r.link.into(),
            late: r.late.into(),
            ..Self::default()
        }
    }
    fn join(&mut self, o: &Self) {
        self.to = self.to.max(o.to);
        self.health = self.health.min(o.health);
        self.drops += o.drops;
        self.away += o.away;
        self.stutters += o.stutters;
        self.wait = self.wait.max(o.wait);
        self.slow += o.slow;
        self.delay = self.delay.max(o.delay);
        self.link += o.link;
        self.late += o.late;
    }
}

/// How a session or a part of it went.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Verdict {
    /// The delay is known, and with it stutters. If not, it can't be called
    /// smooth.
    pub timed: bool,
    /// The typical delay in this part, in milliseconds, 0 if unknown.
    pub typical: f32,
    /// Its length, the seconds of it that were connected, and those that were
    /// rough, all in seconds.
    pub length: u32,
    pub connected: u32,
    pub bad: u32,
    /// Seconds in which the picture moved, those of them it ran behind, and
    /// how many pictures a second it had then.
    pub moving: u32,
    pub late: u32,
    pub pace: f32,
    pub rough: Vec<Rough>,
}
impl Verdict {
    /// The parts added up. 2 is well, 1 rough, 0 in trouble.
    pub fn sum(&self) -> Rough {
        let mut all = Rough { health: 2, ..Rough::default() };
        self.rough.iter().for_each(|r| all.join(r));
        all
    }
    /// The picture ran behind for most of it: how it was, not a moment in it.
    fn behind(&self) -> bool {
        self.late > 0 && self.late * 2 >= self.moving
    }
    /// Each stretch's place among them, 0 for the worst.
    pub fn ranks(&self) -> Vec<usize> {
        let weight = |r: &Rough| {
            let stopped = if r.wait >= STOPPED { 200 } else { 0 };
            r.drops * 300 + r.stutters * 20 + r.slow + r.late + stopped
        };
        let mut by: Vec<_> = (0..self.rough.len()).collect();
        by.sort_by_key(|i| std::cmp::Reverse(weight(&self.rough[*i])));
        let mut ranks = vec![0; by.len()];
        by.iter().enumerate().for_each(|(rank, i)| ranks[*i] = rank);
        ranks
    }
    pub fn json(&self) -> serde_json::Value {
        let (all, (word, colour)) = (self.sum(), self.word());
        let rough: Vec<_> = self
            .rough
            .iter()
            .zip(self.ranks())
            .map(|(r, rank)| {
                serde_json::json!({
                    "rank": rank, "from": r.from, "to": r.to, "health": r.health, "drops": r.drops,
                    "stutters": r.stutters, "wait": r.wait, "slow": r.slow,
                    "delay": r.delay, "link": r.link, "why": bound(r.why()),
                })
            })
            .collect();
        serde_json::json!({
            "word": word, "line": bound(self.line()), "colour": colour, "length": self.length,
            "connected": self.connected, "bad": self.bad,
            "figures": self.figures().map(|(value, name)| [bound(value), name.into()]),
            "moving": self.moving, "late": self.late, "pace": self.pace,
            "timed": self.timed, "typical": self.typical, "health": all.health,
            "drops": all.drops, "away": all.away, "stutters": all.stutters, "wait": all.wait,
            "slow": all.slow, "delay": all.delay, "link": all.link, "rough": rough,
        })
    }
}

/// Why a connection ended.
#[repr(u32)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Why {
    /// Still open, or the viewer crashed before it could say.
    #[default]
    Unknown,
    /// Closed on this side.
    Closed,
    /// The other computer ended it.
    Ended,
    /// Reconnected at once for a new size.
    Resized,
    /// The network went quiet.
    Lost,
    Other,
}
impl Why {
    fn from(n: u32) -> Self {
        let all = [Self::Unknown, Self::Closed, Self::Ended, Self::Resized, Self::Lost];
        all.get(n as usize).copied().unwrap_or(Self::Other)
    }
}

/// One line about a connection, `KIND,T,FIELDS`, T in wall-clock seconds:
/// hardware, codec and the like. When, and `KIND,FIELDS`.
fn note(line: &str) -> Option<(u32, String)> {
    let (kind, rest) = line.split_once(',')?;
    let (t, fields) = rest.split_once(',')?;
    Some((t.parse::<f64>().ok()? as u32, format!("{kind},{fields}")))
}

/// `KIND,KEY=VALUE,...`, or a bare word for a value.
struct Fields<'a> {
    kind: &'a str,
    rest: &'a str,
}
impl<'a> Fields<'a> {
    fn new(note: &'a str) -> Self {
        let (kind, rest) = note.split_once(',').unwrap_or((note, ""));
        Self { kind, rest }
    }
    fn get(&self, key: &str) -> Option<&'a str> {
        let mut all = self.rest.split(',').filter_map(|f| f.split_once('='));
        all.find(|(k, _)| *k == key).map(|(_, v)| v.trim()).filter(|v| !v.is_empty())
    }
    /// About the host's side. A line that doesn't say is about this viewer.
    fn host(&self) -> bool {
        self.get("side") == Some("host")
    }
    /// What the pictures are, in words: `HEVC 4:4:4, 10-bit`.
    fn format(&self) -> Option<String> {
        let name = self.get("name")?;
        let plain = name.strip_suffix("444").unwrap_or(name);
        let mut words = match plain.to_ascii_lowercase().as_str() {
            "hevc" | "h265" => "HEVC".into(),
            "h264" | "avc" => "H.264".into(),
            "av1" => "AV1".into(),
            _ => plain.to_owned(),
        };
        if plain != name || self.get("chroma") == Some("444") {
            words += " 4:4:4";
        }
        if let Some(bits) = self.get("bit_depth").filter(|b| *b != "8") {
            words += &format!(", {bits}-bit");
        }
        Some(words)
    }
    fn hardware(&self) -> Option<bool> {
        Some(match self.get("hardware") {
            Some(h) => h == "1",
            // Older logs and some writers name only the engine.
            None => {
                let e = self.get(if self.host() { "encoder" } else { "decoder" })?.to_ascii_lowercase();
                let known = ["videotoolbox", "nvenc", "nvdec", "amf", "qsv", "vaapi", "d3d11", "dxva", "mediacodec", "mediafoundation", "v4l2"];
                let soft = ["ffmpeg", "x264", "x265", "openh264", "libavcodec", "dav1d", "svt"];
                if known.iter().any(|k| e.contains(k)) {
                    true
                } else if soft.iter().any(|k| e.contains(k)) {
                    false
                } else {
                    return None;
                }
            }
        })
    }
    /// Rows for a page: a name and a value.
    fn facts(&self, codec: Option<&str>) -> Vec<(&'static str, String)> {
        // The writer puts `_` for a space, or for a comma in Apple's models.
        let get = |k| self.get(k).map(|v| v.replace('_', " "));
        let os = get("os").map(|os| match os.as_str() {
            "macos" => "macOS".into(),
            "ios" => "iOS".into(),
            "tvos" => "tvOS".into(),
            "linux" => "Linux".into(), // English
            "windows" => "Windows".into(), // English
            _ => os,
        });
        let apple = os.as_ref().is_some_and(|os| os.ends_with("OS"));
        // The name people know ("Mac Studio (2025)"), else Apple's model code.
        let model = get("product").map(|p| p.replace(';', ",")).or_else(|| self.get("model").map(|m| m.replace('_', if apple { "," } else { " " })));
        let with = |a: Option<String>, b: Option<String>| match (a, b) {
            (Some(a), Some(b)) => Some(format!("{a}, {b}")),
            (a, b) => a.or(b),
        };
        let all = if self.kind == "codec" {
            // The same words both sides, on every viewer: "HEVC (hardware)".
            // The engine's name (VideoToolbox, NVENC…) stays in the log.
            // A viewer's line names no codec: the host's does.
            let codec = self.format().or_else(|| codec.map(str::to_owned));
            let how = match (codec, self.hardware()) {
                (Some(c), Some(true)) => Some(tr!("{codec} (hardware)", codec = c)),
                (Some(c), Some(false)) => Some(tr!("{codec} (software)", codec = c)),
                (None, Some(true)) => Some(tr!("Hardware").into()),
                (None, Some(false)) => Some(tr!("Software").into()),
                (codec, None) => codec,
            };
            vec![(if self.host() { tr!("Encoding") } else { tr!("Decoding") }, how)]
        } else {
            let cores = self.get("cores").and_then(|n| n.parse::<u32>().ok());
            let cores = cores.map(|n| count!(n, "1 core", "{n} cores"));
            let system = [os, get("os_version")];
            let system = system.into_iter().flatten().collect::<Vec<_>>().join(" ");
            vec![
                (tr!("Computer"), model),
                (tr!("System"), Some(system).filter(|s| !s.is_empty())),
                (tr!("Processor"), with(get("cpu"), cores)),
                (tr!("Memory"), get("memory_gb").map(|n| format!("{n} GB"))),
                (tr!("Graphics"), with(get("gpu"), get("gpu_driver").map(|v| tr!("driver {version}", version = v)))),
                (tr!("Display"), with(get("display"), get("refresh_hz").map(|n| format!("{n} Hz")))),
            ]
        };
        all.into_iter().filter_map(|(k, v)| Some((k, v?))).collect()
    }
}

// ---- Sessions

fn now() -> u32 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32)
}

/// One connection. A session is one or more of them.
#[derive(Clone, Debug)]
pub struct Connection {
    pub id: u64,
    /// Wall clock, seconds. `end` is the second after the last.
    pub start: u32,
    pub end: u32,
    pub size: (u32, u32),
    pub why: Why,
    pub live: bool,
    pub trial: bool,
    pub bytes: u64,
    pub pictures: u64,
    /// Seconds with a row.
    pub seconds: u32,
    /// The first second still kept.
    pub first: u32,
}
impl Connection {
    fn new(h: &Head) -> Self {
        let start = h.start();
        Self {
            id: h.id,
            start,
            end: start.saturating_add(1),
            size: h.size,
            why: Why::Unknown,
            live: false,
            trial: h.trial,
            bytes: 0,
            pictures: 0,
            seconds: 0,
            first: start,
        }
    }
    fn add(&mut self, r: &Row) {
        if self.seconds == 0 {
            self.first = r.t;
        }
        self.end = self.end.max(r.t.saturating_add(1));
        self.bytes += u64::from(r.bytes);
        self.pictures += u64::from(r.pictures);
        self.seconds += 1;
    }
}

/// Connections to one computer with only short breaks between them.
#[derive(Clone, Debug)]
pub struct Session {
    /// The first connection's.
    pub id: u64,
    pub start: u32,
    pub end: u32,
    pub connections: Vec<Connection>,
    /// What it ran on and what changed: a wall-clock second, and the kind and
    /// fields of an event. One that repeats what still holds is left out.
    pub notes: Vec<(u32, String)>,
}
impl Session {
    /// What a computer ran on and how it handled the pictures, as rows of a
    /// name and a value. Empty if the log doesn't say.
    pub fn ran_on(&self, host: bool) -> Vec<(&'static str, String)> {
        // The codec the pictures were in, from whichever side said last.
        let notes = || self.notes.iter().rev().map(|n| Fields::new(&n.1));
        let codec = notes().filter(|f| f.kind == "codec").find_map(|f| f.format());
        let last = |kind: &str| notes().find(|f| f.kind == kind && f.host() == host).map(|f| f.facts(codec.as_deref()));
        let mut rows: Vec<_> = ["hardware", "codec"].into_iter().filter_map(last).flatten().collect();
        // Said, not left out. Every host tells each viewer in the first second,
        // but those before 2026-12-25 told only the first viewer after their
        // start, and the oldest nobody. So in a longer session it was an older one.
        if host && rows.is_empty() {
            let older = self.end.saturating_sub(self.start) >= 10;
            let why = if older { tr!("Not recorded. The computer ran an older version of Laminar.") } else { tr!("Not recorded for this session") };
            rows.push((tr!("Computer"), why.into()));
        }
        rows
    }
    /// When the pictures' codec or colours changed, or moved between hardware
    /// and software, and to what.
    pub fn changes(&self) -> Vec<(u32, String)> {
        let (mut format, mut places) = (None, [None; 2]);
        let mut out = vec![];
        for (at, note) in &self.notes {
            let f = Fields::new(note);
            if f.kind != "codec" {
                continue;
            }
            let place = f.hardware();
            let was = std::mem::replace(&mut places[usize::from(f.host())], place);
            let new = f.format().or_else(|| format.clone());
            let old = std::mem::replace(&mut format, new);
            if old.is_some() && old != format {
                out.push((*at, tr!("Now using {format}", format = format.as_deref().unwrap_or_default())));
            } else if let (Some(was), Some(now)) = (was, place)
                && was != now
            {
                let now = match (f.host(), now) {
                    (true, true) => tr!("Now encoding in hardware"),
                    (true, false) => tr!("Now encoding in software"),
                    (false, true) => tr!("Now decoding in hardware"),
                    (false, false) => tr!("Now decoding in software"),
                };
                out.push((*at, now.into()));
            }
        }
        out
    }
    /// `ran_on` and `changes` for a page: {viewer, host: [[name, value]],
    /// changes: [{at, text}]}.
    pub fn about(&self) -> serde_json::Value {
        let changes = self.changes().into_iter();
        let changes: Vec<_> =
            changes.map(|(at, text)| serde_json::json!({"at": at, "text": text})).collect();
        let breaks = self.connections.windows(2).map(|c| {
            let (from, to) = (c[0].end, c[1].start.max(c[0].end));
            serde_json::json!({
                "from": from, "to": to, "lost": c[0].why == Why::Lost, "why": c[0].why.text(),
            })
        });
        serde_json::json!({
            "viewer": self.ran_on(false), "host": self.ran_on(true), "changes": changes,
            "breaks": breaks.collect::<Vec<_>>(),
        })
    }
    pub fn live(&self) -> bool {
        self.connections.iter().any(|c| c.live)
    }
    /// When a connection was lost, until the next one. Every other break is a
    /// reconnect that somebody chose or a new size.
    pub fn drops(&self) -> Vec<(u32, u32)> {
        let next = self.connections.iter().skip(1).map(|c| Some(c.start)).chain([None]);
        let lost = self.connections.iter().zip(next).filter(|(c, _)| c.why == Why::Lost);
        lost.map(|(c, next)| {
            let from = c.end.saturating_sub(1);
            (from, next.unwrap_or(0).max(c.end))
        })
        .collect()
    }
    pub fn bytes(&self) -> u64 {
        self.connections.iter().map(|c| c.bytes).sum()
    }
    pub fn seconds(&self) -> u32 {
        self.connections.iter().map(|c| c.seconds).sum()
    }
    /// The first second still kept: `start`, unless the session outgrew a day.
    pub fn kept(&self) -> u32 {
        let kept = self.connections.iter().filter(|c| c.seconds > 0);
        let first = kept.map(|c| c.first).min().unwrap_or(self.start);
        // A slow start is no loss. An hour goes at a time.
        if first.saturating_sub(self.start) < 600 { self.start } else { first }
    }
    /// Never showed a picture: a try, which a list can fold away.
    pub fn empty(&self) -> bool {
        self.connections.iter().all(|c| c.pictures == 0)
    }
}

/// A slice of time reduced to one mark of a chart.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Column {
    /// Seconds with a row. The rest is zero when this is.
    pub seconds: u32,
    /// Mean and highest rate, in kilobits a second.
    pub kbps: f32,
    pub peak: f32,
    /// New pictures a second.
    pub pictures: f32,
    /// Milliseconds. The mean of each second's median, and the worst.
    pub delay: f32,
    pub delay_worst: f32,
    pub round_trip: f32,
    pub wait: f32,
    /// The worst second, in percent.
    pub loss: f32,
    /// Percent, below 0 if unknown: this app's use of one core, the machine's
    /// of all of them, and of its graphics card.
    pub app: f32,
    pub cpu: f32,
    pub gpu: f32,
    /// The same for the host.
    pub host_app: f32,
    pub host_cpu: f32,
    pub host_gpu: f32,
    /// The worst second, as the mark in the bar: 2 well, 1 rough, 0 in trouble or
    /// the connection was lost. 2 where nothing was connected.
    pub health: u32,
}

/// One file, as far as it has been read.
struct Known {
    head: Head,
    /// How far, always a whole row.
    at: u64,
    connection: Connection,
    closed: bool,
    /// The time in its first row. It changes when the oldest rows go.
    first: Option<[u8; 4]>,
    /// Whether its delay and wait can be trusted. If not, they are unknown.
    timed: bool,
    /// Its rows, for the session being charted.
    rows: Option<Vec<Row>>,
}
impl Known {
    /// Read `path` from the start, or what it gained since `old` was read.
    /// None if it isn't ours to read.
    fn read(path: &Path, old: Option<Self>, rows: bool) -> Option<Self> {
        let mut f = File::open(path).ok()?;
        let mut head = [0; HEAD];
        f.read_exact(&mut head).ok()?;
        let head = Head::read(&head)?;
        let m = f.metadata().ok()?;
        let long = m.len();
        let mut first = [0; 4];
        let first = f.read_exact(&mut first).is_ok().then_some(first);
        // Rows dropped from the front move all the others.
        let same = |k: &Self| k.first.is_none() || k.first == first;
        let grown = old.filter(|k| same(k) && k.at <= long && (!rows || k.rows.is_some()));
        let mut k = grown.unwrap_or_else(|| Self {
            head,
            at: HEAD as u64,
            connection: Connection::new(&head),
            closed: false,
            first,
            timed: timed(path, &head),
            rows: rows.then(Vec::new),
        });
        (k.head, k.first) = (head, first);
        if !rows {
            k.rows = None;
        }
        f.seek(SeekFrom::Start(k.at)).ok()?;
        let (mut f, mut b) = (BufReader::with_capacity(1 << 16, f), vec![0; head.row]);
        // A row cut short by a crash is no row.
        while !k.closed && f.read_exact(&mut b).is_ok() {
            k.at += head.row as u64;
            let Some(mut r) = Row::read(&b, head.start()) else {
                k.closed = true;
                break;
            };
            if !k.timed {
                (r.delay, r.delay_worst, r.wait) = (0, 0, 0);
            }
            k.connection.add(&r);
            if let Some(rows) = &mut k.rows {
                rows.push(r);
            }
        }
        // Set when it ends, and the size may have changed since the start.
        (k.connection.why, k.connection.size) = (head.why, head.size);
        k.look(m.modified().ok());
        Some(k)
    }
    /// Is it running? Either sign will do, as a clock that is set while it
    /// runs upsets one: its last row is about now, or it was just written.
    fn look(&mut self, written: Option<SystemTime>) {
        let near = |t: SystemTime| {
            let now = SystemTime::now();
            let apart = now.duration_since(t).unwrap_or_else(|e| e.duration());
            apart.as_secs() < LATE.into()
        };
        self.connection.live = !self.closed
            && (now().abs_diff(self.connection.end) < LATE || written.is_some_and(near));
    }
}

/// Whether the delay and wait in the per-second file at `path` can be trusted:
/// it says so, or its viewer ran on a system that always got them right.
fn timed(path: &Path, head: &Head) -> bool {
    let of = |text: String| {
        text.lines().find_map(|l| {
            let f = Fields::new(l);
            let os = f.get("os").filter(|_| f.kind == "hardware" && !f.host())?;
            Some(!os.to_ascii_lowercase().starts_with("windows"))
        })
    };
    let notes = || std::fs::read(path.with_extension("events")).ok();
    head.seen || notes().and_then(|b| of(String::from_utf8_lossy(&b).into_owned())) == Some(true)
}

/// The id and the computer in a file's header, if it has one yet.
fn whose(path: &Path) -> Option<(u64, u64)> {
    let mut b = [0; HEAD];
    File::open(path).ok()?.read_exact(&mut b).ok()?;
    Head::read(&b).map(|h| (h.id, h.peer))
}

/// The sessions with one computer, oldest first.
pub struct History {
    dir: PathBuf,
    peer: u64,
    /// Files by id, with their length and time when read. None is another
    /// computer's.
    files: BTreeMap<u64, ((u64, Option<SystemTime>), Option<Known>)>,
    sessions: Vec<Session>,
    /// The rows last charted, by session.
    rows: (u64, Vec<Row>),
}

impl History {
    /// The sessions in the log folder `dir` with the computer `peer`
    /// (`viewer::peer`).
    pub fn open(dir: &Path, peer: u64) -> Self {
        let mut h = Self {
            dir: dir.into(),
            peer,
            files: BTreeMap::new(),
            sessions: vec![],
            rows: (0, vec![]),
        };
        h.refresh();
        h
    }
    pub fn sessions(&self) -> &[Session] {
        &self.sessions
    }

    /// Look again. Only new files and what others gained are read.
    pub fn refresh(&mut self) {
        let mut files = BTreeMap::new();
        let mut changed = false;
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let Some(id) = f.file_name().to_str().and_then(named) else { continue };
            // Not the folder's own numbers: Windows leaves those old while
            // the viewer still has the file open.
            let Ok(m) = std::fs::metadata(f.path()) else { continue };
            let stamp = (m.len(), m.modified().ok());
            let known = match self.files.remove(&id) {
                // Another computer's stays so.
                Some((_, None)) => None,
                // One that stood still may only have stopped being live.
                Some((n, Some(mut k))) if n == stamp => {
                    k.look(stamp.1);
                    Some(k)
                }
                old => {
                    let old = old.and_then(|o| o.1);
                    match whose(&f.path()) {
                        // The header comes first and says which computer a
                        // moment later: look again next time.
                        None | Some((_, 0)) => {
                            changed |= old.is_some();
                            continue;
                        }
                        Some(who) if who != (id, self.peer) => {
                            changed |= old.is_some();
                            None
                        }
                        _ => {
                            changed = true;
                            let rows = old.as_ref().is_some_and(|k| k.rows.is_some());
                            let Some(k) = Known::read(&f.path(), old, rows) else { continue };
                            Some(k)
                        }
                    }
                }
            };
            files.insert(id, (stamp, known));
        }
        changed |= !self.files.is_empty();
        self.files = files;
        if changed {
            self.rows = (0, vec![]);
        }
        self.sessions.clear();
        for c in self.files.values().filter_map(|f| f.1.as_ref()).map(|k: &Known| &k.connection) {
            match self.sessions.last_mut() {
                Some(s) if c.start.saturating_sub(s.end) <= JOIN => {
                    // Earlier only if the clock was set back in between.
                    s.start = s.start.min(c.start);
                    s.end = s.end.max(c.end);
                    s.connections.push(c.clone());
                }
                _ => self.sessions.push(Session {
                    id: c.id,
                    start: c.start,
                    end: c.end,
                    connections: vec![c.clone()],
                    notes: vec![],
                }),
            }
        }
        for s in &mut self.sessions {
            let mut holds = BTreeMap::new();
            for c in &s.connections {
                let text = std::fs::read(events(&self.dir, c.id)).unwrap_or_default();
                // A damaged line must not take the others with it.
                for (at, text) in String::from_utf8_lossy(&text).lines().filter_map(note) {
                    let f = Fields::new(&text);
                    let lasts = matches!(f.kind, "hardware" | "codec");
                    let what = (f.kind.to_owned(), f.host());
                    if !lasts || holds.insert(what, text.clone()) != Some(text.clone()) {
                        s.notes.push((at, text));
                    }
                }
            }
        }
    }
    fn session(&self, id: u64) -> Result<&Session> {
        self.sessions.iter().find(|s| s.id == id).context("no such session")
    }
    fn read(&mut self, id: u64) -> Result<&[Row]> {
        if self.rows.0 != id {
            let ids: Vec<_> = self.session(id)?.connections.iter().map(|c| c.id).collect();
            // Rows are kept for one session at a time.
            for (_, k) in self.files.iter_mut().filter(|(id, _)| !ids.contains(id)) {
                if let Some(k) = &mut k.1 {
                    k.rows = None;
                }
            }
            let mut all: Vec<Row> = vec![];
            for id in ids {
                let Some((_, Some(k))) = self.files.get_mut(&id) else { continue };
                if k.rows.is_none()
                    && let Some(new) = Known::read(&seconds(&self.dir, id), None, true)
                {
                    // The list keeps what it showed until it looks again.
                    k.rows = new.rows;
                    k.at = new.at;
                    k.closed = new.closed;
                    k.connection = new.connection;
                }
                all.extend(k.rows.iter().flatten());
            }
            all.sort_by_key(|r| r.t);
            all.dedup_by(|b, a| {
                a.t == b.t && {
                    a.join(b);
                    true
                }
            });
            judge(&mut all);
            self.rows = (id, all);
        }
        Ok(&self.rows.1)
    }

    /// How wall-clock seconds `from..to` of a session went, and where it was
    /// rough. The columns' `health` is made of the same seconds.
    pub fn verdict(&mut self, id: u64, from: f64, to: f64) -> Result<Verdict> {
        let s = self.session(id)?;
        let within = |a: u32, b: u32| f64::from(b) > from && f64::from(a) < to;
        let drops = s.drops().into_iter().filter(|(a, b)| within(*a, *b));
        let mut all: Vec<_> = drops
            .map(|(from, to)| Rough { from, to, drops: 1, away: to - from - 1, ..Rough::default() })
            .collect();
        let ids: Vec<_> = s.connections.iter().map(|c| c.id).collect();
        let timed =
            ids.iter().all(|id| matches!(self.files.get(id), Some((_, Some(k))) if k.timed));
        let rows = self.read(id)?;
        let first = rows.partition_point(|r| f64::from(r.t) + 1. <= from);
        let end = rows.partition_point(|r| f64::from(r.t) < to).max(first);
        let rows = &rows[first..end];
        let mut paces: Vec<_> = rows.iter().filter_map(Row::pace).collect();
        paces.sort_by(f32::total_cmp);
        let moves = |r: &&Row| r.pace().is_some() && r.delay > 0;
        let moving = rows.iter().filter(moves).count() as u32;
        let late = rows.iter().filter(moves).filter(|r| r.late).count() as u32;
        // Where it ran behind all along, a stretch is what stood out from that.
        let along = late * 2 >= moving;
        let stood = |r: &&Row| r.bad > 0 && !(along && r.late && !r.slow && r.wait < STUTTER);
        all.extend(rows.iter().filter(stood).map(Rough::of));
        all.sort_by_key(|r| r.from);
        let mut rough: Vec<Rough> = vec![];
        for r in all {
            match rough.last_mut() {
                Some(last) if r.from <= last.to.saturating_add(NEAR) => last.join(&r),
                _ => rough.push(r),
            }
        }
        Ok(Verdict {
            timed,
            typical: typical(rows),
            length: (to - from) as u32,
            connected: rows.len() as u32,
            bad: rows.iter().filter(|r| r.bad > 0).count() as u32,
            moving,
            late,
            pace: paces.get(paces.len() / 2).copied().unwrap_or(0.),
            rough,
        })
    }

    /// Reduce wall-clock seconds `from..to` of a session to `out.len()` columns.
    pub fn columns(&mut self, id: u64, from: f64, to: f64, out: &mut [Column]) -> Result<()> {
        ensure!(to > from && !out.is_empty(), "empty stretch");
        out.fill(Column::default());
        let n = out.len();
        let width = (to - from) / n as f64;
        out.iter_mut().for_each(|c| c.health = 2);
        for (a, b) in self.session(id)?.drops() {
            let (a, b) = ((f64::from(a) - from) / width, (f64::from(b) - from) / width);
            if b > 0. && a < n as f64 {
                let last = ((b - 1e-9) as usize).min(n - 1);
                out[a.max(0.) as usize..=last].iter_mut().for_each(|c| c.health = 0);
            }
        }
        let rows = self.read(id)?;
        let first = rows.partition_point(|r| f64::from(r.t) + 1. <= from);
        // Seconds that knew their delay.
        let mut delays = vec![0u32; n];
        let mut loads = vec![[(0f32, 0u32); 6]; n];
        for r in rows[first..].iter().take_while(|r| f64::from(r.t) < to) {
            let at = f64::from(r.t) - from;
            let a = (at / width).max(0.) as usize;
            // Zoomed in past a second, a row covers several columns.
            let b = if width < 1. { ((at + 1.) / width - 1e-9) as usize } else { a };
            for j in a.min(n - 1)..=b.clamp(a, n - 1) {
                let (c, k) = (&mut out[j], r.bytes as f32 * 0.008);
                c.seconds += 1;
                c.kbps += k;
                c.peak = c.peak.max(k);
                c.pictures += f32::from(r.pictures);
                c.delay += f32::from(r.delay) / 10.;
                c.delay_worst = c.delay_worst.max(f32::from(r.delay_worst) / 10.);
                c.round_trip += f32::from(r.round_trip) / 10.;
                c.wait = c.wait.max(f32::from(r.wait));
                c.loss = c.loss.max(f32::from(r.loss) / 100.);
                c.health = c.health.min(u32::from(2 - r.bad));
                delays[j] += u32::from(r.delay > 0);
                for (sum, v) in loads[j]
                    .iter_mut()
                    .zip([r.app, r.cpu, r.gpu, r.host_app, r.host_cpu, r.host_gpu])
                {
                    if v != u16::MAX {
                        *sum = (sum.0 + f32::from(v) / 10., sum.1 + 1);
                    }
                }
            }
        }
        for ((c, delays), load) in out.iter_mut().zip(delays).zip(loads) {
            [c.app, c.cpu, c.gpu, c.host_app, c.host_cpu, c.host_gpu] =
                load.map(|(sum, n)| if n > 0 { sum / n as f32 } else { -1. });
            if c.seconds == 0 {
                continue;
            }
            let s = c.seconds as f32;
            c.kbps /= s;
            c.pictures /= s;
            c.round_trip /= s;
            c.delay /= delays.max(1) as f32;
        }
        Ok(())
    }

    /// Delete a session and everything logged about it. A running one can't be.
    pub fn delete(&mut self, id: u64) -> Result<()> {
        self.refresh();
        let s = self.session(id)?;
        ensure!(!s.live(), "this session is running");
        let ids: Vec<_> = s.connections.iter().map(|c| c.id).collect();
        // A viewer elsewhere that stopped writing may only be stuck, and
        // `live` gives up on it soon.
        let closed = |id| matches!(self.files.get(id), Some((_, Some(k))) if k.closed);
        let stuck = ids.iter().any(|id| !closed(id) && crate::logs::in_use(&self.dir, *id));
        ensure!(!stuck, "this session may still be running");
        // It refuses one this process runs. The above covers the others.
        let (start, end) = (s.start, s.end);
        let gone = crate::logs::delete(&self.dir, &ids);
        crate::logs::delete_flights(&self.dir, start, end.saturating_add(30));
        self.refresh();
        ensure!(ids.iter().all(|id| gone.contains(id)), "not all of it could be deleted");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufWriter, Write};

    const MS: u64 = 1_000_000;
    /// 2025, on a whole second.
    const WALL: u64 = 1_750_000_000_000;
    const T: u32 = (WALL / 1000) as u32;
    const PEER: u64 = 77;
    /// Longer than this reader knows: the rest is for others.
    const LONG: usize = 96;

    /// `r.t` counts from the start here, as in the file.
    fn encode(r: &Row) -> [u8; LONG] {
        let mut b = [0xAB; LONG];
        b[..4].copy_from_slice(&r.t.to_le_bytes());
        b[4..8].copy_from_slice(&r.bytes.to_le_bytes());
        let unknown = if r.delay == 0 { u16::MAX } else { r.delay };
        let short = [r.pictures, unknown, r.delay_worst, r.round_trip, r.wait * 10, r.loss];
        for (d, v) in b[8..20].as_chunks_mut::<2>().0.iter_mut().zip(short) {
            *d = v.to_le_bytes();
        }
        b[52..54].copy_from_slice(&(r.gap * 10).to_le_bytes());
        for (at, load) in [(24, [r.app, r.cpu, r.gpu]), (72, [r.host_app, r.host_cpu, r.host_gpu])]
        {
            for (d, v) in b[at..at + 6].as_chunks_mut::<2>().0.iter_mut().zip(load) {
                *d = v.to_le_bytes();
            }
        }
        b
    }
    /// A session's file, as the viewer writes it.
    struct Log(File, PathBuf, u64, u32);
    impl Log {
        fn at(dir: &Path, wall: u64, peer: u64) -> Self {
            std::fs::create_dir_all(dir).unwrap();
            let id = wall * 1000;
            let mut b = [0; HEAD];
            b[..4].copy_from_slice(MAGIC);
            b[4..6].copy_from_slice(&1u16.to_le_bytes());
            b[6..8].copy_from_slice(&(LONG as u16).to_le_bytes());
            b[8] = 1;
            for (i, v) in [(16, id), (24, wall), (32, SECOND), (56, peer)] {
                b[i..i + 8].copy_from_slice(&v.to_le_bytes());
            }
            for (i, v) in [(40, 64), (44, 32)] {
                b[i..i + 4].copy_from_slice(&u32::to_le_bytes(v));
            }
            let mut f = File::create(seconds(dir, id)).unwrap();
            f.write_all(&b).unwrap();
            std::fs::write(events(dir, id), format!("hardware,{}.5,os=mac\n", wall / 1000))
                .unwrap();
            Self(f, dir.into(), id, (wall / 1000) as u32)
        }
        fn new(dir: &Path, after: u32) -> Self {
            Self::at(dir, WALL + u64::from(after) * 1000, PEER)
        }
        fn row(&mut self, r: Row) {
            self.0.write_all(&encode(&r)).unwrap();
            // As old as what it holds.
            if r.t != END {
                self.written(self.3 + r.t);
            }
        }
        fn written(&self, t: u32) {
            let t = UNIX_EPOCH + std::time::Duration::from_secs(t.into());
            self.0.set_modified(t).unwrap();
        }
        /// Seconds `from..to` after `WALL`, 20 ms old when drawn.
        fn play(&mut self, from: u32, to: u32, pictures: u16, size: u32) -> &mut Self {
            for s in from..to {
                self.row(Row {
                    t: T + s - self.3,
                    bytes: u32::from(pictures) * size,
                    pictures,
                    delay: if pictures > 0 { 200 } else { 0 },
                    delay_worst: 200,
                    round_trip: 50,
                    cpu: 250,
                    gpu: u16::MAX,
                    ..Default::default()
                });
            }
            self
        }
        fn close(&mut self, why: Why) {
            self.row(Row { t: END, bytes: 9999, ..Default::default() });
            self.0.seek(SeekFrom::Start(52)).unwrap();
            self.0.write_all(&(why as u32).to_le_bytes()).unwrap();
            self.0.seek(SeekFrom::End(0)).unwrap();
        }
        /// The last `n` rows only, as after a day.
        fn shorten(&self, n: usize) {
            let b = std::fs::read(seconds(&self.1, self.2)).unwrap();
            let kept = [&b[..HEAD], &b[b.len() - n * LONG..]].concat();
            std::fs::write(self.1.join("new"), kept).unwrap();
            std::fs::rename(self.1.join("new"), seconds(&self.1, self.2)).unwrap();
        }
        fn write(&self, line: &str) {
            let mut f = File::options().append(true).open(events(&self.1, self.2)).unwrap();
            f.write_all(line.as_bytes()).unwrap();
        }
    }
    const SECOND: u64 = 1000 * MS;
    fn files(dir: &Path) -> Vec<String> {
        let all = std::fs::read_dir(dir).unwrap();
        let mut all: Vec<_> = all.map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }

    #[test]
    fn seconds_fold_into_columns() {
        let dir = tempfile::tempdir().unwrap();
        let mut l = Log::new(dir.path(), 0);
        l.play(0, 6, 60, 4000).play(6, 9, 60, 100).play(9, 12, 0, 0).close(Why::Closed);
        let mut h = History::open(dir.path(), PEER);
        let s = h.sessions()[0].clone();
        assert_eq!((s.start, s.end, s.seconds()), (T, T + 12, 12));
        assert_eq!((s.connections[0].why, s.live()), (Why::Closed, false));
        assert_eq!(s.bytes(), 6 * 60 * 4000 + 3 * 60 * 100);
        let mut c = [Column::default(); 4];
        h.columns(s.id, T.into(), (T + 12).into(), &mut c).unwrap();
        assert_eq!(c.map(|c| c.kbps as u32), [1920, 1920, 48, 0]);
        assert_eq!((c[0].pictures, c[0].delay, c[0].round_trip), (60., 20., 5.));
        // An idle screen has no delay, and is not a gap.
        assert_eq!((c[3].seconds, c[3].delay), (3, 0.));
        assert_eq!((c[0].cpu, c[0].gpu, c[0].app), (25., -1., 0.));
        // Closer than a second, one row spans columns.
        let mut c = [Column::default(); 8];
        h.columns(s.id, f64::from(T) + 5., f64::from(T) + 7., &mut c).unwrap();
        assert_eq!(c.map(|c| c.kbps as u32), [1920, 1920, 1920, 1920, 48, 48, 48, 48]);
        assert!(h.columns(1, 0., 1., &mut c).is_err());
    }

    /// The real writer's files, through to a page's rows.
    #[test]
    fn it_reads_what_the_session_writes() {
        use crate::seconds::{self, Meter};
        let (dir, id) = (tempfile::tempdir().unwrap(), WALL * 1000);
        let base = dir.path().join(format!("{id}.viewer"));
        let mut head =
            seconds::Head { id, wall_ms: WALL, clock_ns: SECOND, peer: PEER, ..Default::default() };
        let mut file = seconds::File::create(&base, &head);
        let mut meter = Meter::new(false, SECOND, WALL);
        for n in 0..5 {
            let at = SECOND + n * SECOND;
            meter.at(at).bytes += 1000;
            meter.shown(n as u32 + 1, at, 0, at + 20 * MS);
        }
        for row in meter.due(6 * SECOND, WALL + 5000, true) {
            file.row(row);
        }
        head.end = 2;
        file.head(&head);
        let hardware = seconds::hardware(false);
        std::fs::write(events(dir.path(), id), format!("hardware,{T},{hardware}\n")).unwrap();
        let h = History::open(dir.path(), PEER);
        let [s] = h.sessions() else { panic!("{:?}", h.sessions()) };
        let c = &s.connections[0];
        assert_eq!((c.why, s.live(), c.bytes, c.pictures), (Why::Ended, false, 5000, 5));
        let facts = s.ran_on(false);
        assert!(facts.iter().any(|(k, _)| *k == "System"), "{facts:?}");
        assert!(facts.iter().all(|(_, v)| !v.contains('_')), "{facts:?}");
    }

    #[test]
    fn a_day_long_session_still_ends_in_its_header() {
        use crate::seconds::{self, KEEP, Meter};
        let (dir, id) = (tempfile::tempdir().unwrap(), WALL * 1000);
        let base = dir.path().join(format!("{id}.viewer"));
        let mut head =
            seconds::Head { id, wall_ms: WALL, clock_ns: 0, peer: PEER, ..Default::default() };
        let mut file = seconds::File::create(&base, &head);
        let blank = Meter::new(false, 0, 0).at(0).clone();
        for t in 0..(KEEP + 3600 + 10) as u32 {
            file.row(blank.row(t, false));
        }
        head.end = 1;
        file.head(&head);
        file.row(blank.row(END, false));
        let size = std::fs::metadata(seconds(dir.path(), id)).unwrap().len();
        assert_eq!((size - HEAD as u64) % seconds::ROW as u64, 0);
        let h = History::open(dir.path(), PEER);
        let c = &h.sessions()[0].connections[0];
        assert_eq!((c.why, c.first - T, c.seconds), (Why::Closed, 3600, KEEP as u32 + 10));
    }

    #[test]
    fn short_breaks_join_and_long_ones_split() {
        let dir = tempfile::tempdir().unwrap();
        for (at, pictures) in [(0, 10), (100, 10), (100 + 5 + 300, 10), (1000, 0)] {
            Log::new(dir.path(), at).play(at, at + 5, pictures, 10);
        }
        let h = History::open(dir.path(), PEER);
        let got: Vec<_> =
            h.sessions().iter().map(|s| (s.start - T, s.connections.len(), s.empty())).collect();
        assert_eq!(got, [(0, 3, false), (1000, 1, true)]);
    }

    #[test]
    fn one_folder_holds_every_computer_and_role() {
        let dir = tempfile::tempdir().unwrap();
        Log::new(dir.path(), 0).play(0, 5, 10, 10);
        Log::at(dir.path(), WALL + 9000, 5).play(9, 12, 10, 10);
        // Not known who it was with, so nobody's.
        Log::at(dir.path(), WALL + 20_000, 0).play(20, 22, 10, 10);
        std::fs::write(dir.path().join("7.host.seconds"), [0; 500]).unwrap();
        std::fs::write(dir.path().join("7.viewer.seconds"), b"not ours").unwrap();
        let count = |peer| -> Vec<_> {
            let mut h = History::open(dir.path(), peer);
            h.refresh();
            h.sessions().iter().map(|s| s.seconds()).collect()
        };
        assert_eq!((count(PEER), count(5), count(0)), (vec![5], vec![3], vec![]));
    }

    #[test]
    fn two_windows_on_one_computer_add_up() {
        let dir = tempfile::tempdir().unwrap();
        for at in [0, 2] {
            Log::new(dir.path(), at).play(at, at + 4, 10, 1000);
        }
        let mut h = History::open(dir.path(), PEER);
        let id = h.sessions()[0].id;
        let mut c = [Column::default(); 6];
        h.columns(id, T.into(), (T + 6).into(), &mut c).unwrap();
        assert_eq!(c.map(|c| c.kbps as u32), [80, 80, 160, 160, 80, 80]);
        assert!(c.iter().all(|c| c.seconds == 1));
    }

    #[test]
    fn a_running_session_is_followed_as_it_grows() {
        let dir = tempfile::tempdir().unwrap();
        let start = now() - 10;
        let mut l = Log::at(dir.path(), u64::from(start) * 1000, PEER);
        l.play(start - T, start - T + 3, 10, 1000);
        let mut h = History::open(dir.path(), PEER);
        let s = h.sessions()[0].clone();
        assert_eq!((s.live(), s.seconds()), (true, 3));
        let chart = |h: &mut History| {
            let mut c = [Column::default(); 1];
            h.columns(s.id, start.into(), (start + 100).into(), &mut c).unwrap();
            c[0].seconds
        };
        assert_eq!(chart(&mut h), 3);
        // Half a row is still on its way.
        l.play(start - T + 3, start - T + 5, 10, 1000);
        l.0.write_all(&[1; 10]).unwrap();
        h.refresh();
        assert_eq!((chart(&mut h), h.sessions()[0].seconds()), (5, 5));
        assert_eq!(h.sessions()[0].bytes(), 50_000);
        l.0.seek(SeekFrom::Current(-10)).unwrap();
        l.play(start - T + 5, start - T + 6, 10, 1000).close(Why::Lost);
        h.refresh();
        assert_eq!(chart(&mut h), 6);
        let s = &h.sessions()[0];
        assert_eq!((s.seconds(), s.live(), s.connections[0].why), (6, false, Why::Lost));
    }

    #[test]
    fn a_session_whose_start_was_dropped_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let mut l = Log::new(dir.path(), 0);
        l.play(0, 4000, 1, 10);
        let mut h = History::open(dir.path(), PEER);
        let id = h.sessions()[0].id;
        let mut c = [Column::default(); 1];
        h.columns(id, T.into(), (T + 9000).into(), &mut c).unwrap();
        assert_eq!((c[0].seconds, h.sessions()[0].kept()), (4000, T));
        // An hour went, and the file has since grown past where it was.
        l.shorten(400);
        let path = seconds(dir.path(), id);
        l.0 = File::options().append(true).open(path).unwrap();
        l.play(4000, 8000, 1, 10);
        h.refresh();
        h.columns(id, T.into(), (T + 9000).into(), &mut c).unwrap();
        let s = &h.sessions()[0];
        assert_eq!((c[0].seconds, s.start, s.kept(), s.end), (4400, T, T + 3600, T + 8000));
        assert_eq!(s.seconds(), 4400);
    }

    #[test]
    fn a_crashed_viewer_is_not_running() {
        let dir = tempfile::tempdir().unwrap();
        Log::new(dir.path(), 0).play(0, 5, 10, 10);
        let h = History::open(dir.path(), PEER);
        let c = &h.sessions()[0].connections[0];
        assert_eq!((c.live, c.why, c.seconds), (false, Why::Unknown, 5));
    }

    /// The header says which computer only a moment after the file is made.
    #[test]
    fn a_session_seen_before_its_computer_is_known_shows_up_later() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::open(dir.path(), PEER);
        let path = seconds(dir.path(), WALL * 1000);
        std::fs::write(&path, b"LMS1").unwrap();
        h.refresh();
        let mut l = Log::at(dir.path(), WALL, 0);
        l.play(0, 3, 10, 10);
        h.refresh();
        assert_eq!(h.sessions().len(), 0);
        l.0.seek(SeekFrom::Start(56)).unwrap();
        l.0.write_all(&PEER.to_le_bytes()).unwrap();
        h.refresh();
        assert_eq!(h.sessions()[0].seconds(), 3);
        // Another's is remembered, not read again.
        Log::at(dir.path(), WALL + 9_000_000, 5).play(9000, 9003, 10, 10);
        h.refresh();
        assert_eq!((h.sessions().len(), h.files.len()), (1, 2));
    }

    #[test]
    fn running_is_told_by_the_file_too_when_a_clock_is_wrong() {
        let start = now() - T;
        // Seconds from now of its last row and of its last write.
        for (row, written, live) in [
            (0, 0, true),
            (-20, -20, true),
            (-100, -100, false),
            // A dead one from when the clock was ahead.
            (5000, 5000, false),
            (5000, -5000, false),
            // The clock was set while it runs, back and ahead.
            (5000, 0, true),
            (-5000, 0, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let at = |d: i32| start.checked_add_signed(d).unwrap();
            let mut l = Log::new(dir.path(), at(row) - 3);
            l.play(at(row) - 3, at(row), 10, 10).written(T + at(written));
            let mut h = History::open(dir.path(), PEER);
            assert_eq!(h.sessions()[0].live(), live, "{row} {written}");
            // The same when nothing new was read.
            h.refresh();
            assert_eq!(h.sessions()[0].live(), live, "{row} {written}");
            if live {
                let id = h.sessions()[0].id;
                assert!(h.delete(id).is_err(), "{row} {written}");
            }
            l.close(Why::Closed);
        }
    }

    /// Its viewer is in another process, so only the files tell.
    #[test]
    fn a_session_that_only_stopped_writing_is_not_deleted() {
        // Seconds since its rows' file and its frames' file changed, whether
        // it closed, and whether it can go.
        for (rows, frames, closed, goes) in [
            (60, 60, false, false),
            (290, 290, false, false),
            (4000, 60, false, false),
            (4000, 4000, false, true),
            (60, 60, true, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let end = now() - rows;
            let mut l = Log::new(dir.path(), end - 3 - T);
            l.play(end - 3 - T, end - T, 10, 10);
            if closed {
                l.close(Why::Closed);
            }
            let at = |t: u32| UNIX_EPOCH + std::time::Duration::from_secs(t.into());
            l.0.set_modified(at(end)).unwrap();
            let id = l.2;
            let frame = File::create(dir.path().join(format!("{id}.viewer.0.frames.zst"))).unwrap();
            frame.set_modified(at(now() - frames)).unwrap();
            let notes = File::options().append(true).open(events(dir.path(), id)).unwrap();
            notes.set_modified(at(end)).unwrap();
            // Windows deletes no file that is still open.
            drop((l, frame, notes));
            let mut h = History::open(dir.path(), PEER);
            assert!(!h.sessions()[0].live());
            assert_eq!(h.delete(id).is_ok(), goes, "{rows} {frames} {closed}");
            assert_eq!(files(dir.path()).len(), if goes { 0 } else { 3 });
        }
    }

    #[test]
    fn a_damaged_file_is_shown_or_skipped_but_never_fatal() {
        let last = u64::from(u32::MAX) * 1000;
        for wall in [last, last - 1000, last + 999, 0, u64::MAX] {
            let dir = tempfile::tempdir().unwrap();
            let mut l = Log::new(dir.path(), 0);
            l.0.seek(SeekFrom::Start(24)).unwrap();
            l.0.write_all(&wall.to_le_bytes()).unwrap();
            l.0.write_all(&encode(&Row { t: 9, pictures: 1, ..Default::default() })).unwrap();
            l.0.seek(SeekFrom::Start(HEAD as u64)).unwrap();
            for t in [0, 9, END - 1, 3] {
                l.0.write_all(&encode(&Row { t, pictures: 1, ..Default::default() })).unwrap();
            }
            // A second one, so that they are compared.
            Log::new(dir.path(), 60).play(60, 65, 10, 10);
            let mut h = History::open(dir.path(), PEER);
            h.refresh();
            for s in h.sessions().to_vec() {
                assert!(s.start < s.end || s.start == u32::MAX, "{s:?}");
                s.kept();
                let mut c = [Column::default(); 8];
                let _ = h.columns(s.id, s.start.into(), f64::from(s.end) + 1., &mut c);
            }
        }
    }

    #[test]
    fn notes_say_what_it_ran_on_and_what_changed() {
        let dir = tempfile::tempdir().unwrap();
        for (at, codec) in [(0, "hevc"), (10, "hevc"), (20, "hevc444")] {
            let mut l = Log::new(dir.path(), at);
            l.write(&format!(
                "codec,{},name={codec},hardware=1\nbroken\nevent,{}.25,link-up\n",
                T + at + 1,
                T + at + 2
            ));
            l.play(at, at + 5, 10, 10).close(Why::Resized);
        }
        let h = History::open(dir.path(), PEER);
        let got: Vec<_> = h.sessions()[0].notes.iter().map(|(t, n)| (t - T, n.as_str())).collect();
        assert_eq!(
            got,
            [
                (0, "hardware,os=mac"),
                (1, "codec,name=hevc,hardware=1"),
                (2, "event,link-up"),
                (12, "event,link-up"),
                (21, "codec,name=hevc444,hardware=1"),
                (22, "event,link-up"),
            ]
        );
    }

    #[test]
    fn deleting_a_session_leaves_the_others() {
        let dir = tempfile::tempdir().unwrap();
        for at in [0, 1000] {
            let mut l = Log::new(dir.path(), at);
            l.play(at, at + 5, 10, 10).close(Why::Closed);
        }
        std::fs::write(dir.path().join(format!("{}.viewer.0.frames.zst", WALL * 1000)), "x")
            .unwrap();
        let live = now() - 2;
        Log::at(dir.path(), u64::from(live) * 1000, PEER).play(live - T, live - T + 1, 1, 1);
        let mut h = History::open(dir.path(), PEER);
        assert!(h.delete(u64::from(live) * 1_000_000).is_err());
        h.delete(WALL * 1000).unwrap();
        assert!(!files(dir.path()).iter().any(|f| f.contains(&(WALL * 1000).to_string())));
        assert_eq!(h.sessions().len(), 2);
    }

    #[test]
    fn a_mac_session_names_its_codec_and_says_when_the_host_told_nothing() {
        // As a Mac viewer writes them: its codec line names no codec.
        let long = |lines: &[&str], seconds: u32| {
            let dir = tempfile::tempdir().unwrap();
            let l = Log::new(dir.path(), 0);
            for line in lines {
                l.write(&(line.replace(",T,", &format!(",{},", T + 1)) + "\n"));
            }
            let mut l = l;
            l.play(0, seconds, 1, 1);
            let s = History::open(dir.path(), PEER).sessions()[0].clone();
            let text = |host| -> Vec<_> { s.ran_on(host).iter().map(|(k, v)| format!("{k}: {v}")).collect() };
            (text(false), text(true))
        };
        let page = |lines: &[&str]| long(lines, 5);
        let viewer = "hardware,T,display=3456x2168,side=viewer,os=macos,cores=18,model=Mac17_6,product=MacBook_Pro_(16-inch;_M5_Max),cpu=Apple_M5_Max";
        let decoder = "codec,T,side=viewer,decoder=videotoolbox,hardware=1,av1=1";
        let (here, there) = page(&[viewer, decoder]);
        assert_eq!(here, ["Computer: MacBook Pro (16-inch, M5 Max)", "System: macOS", "Processor: Apple M5 Max, 18 cores", "Display: 3456x2168", "Decoding: Hardware"]);
        assert_eq!(there, ["Computer: Not recorded for this session"]);
        // A newer host would have said so by now.
        assert_eq!(long(&[viewer, decoder], 60).1, ["Computer: Not recorded. The computer ran an older version of Laminar."]);
        let host = "hardware,T,side=host,os=macos,cores=16,model=Mac16_9,cpu=Apple_M3_Ultra";
        let (here, there) = page(&[viewer, decoder, host, "codec,T,side=host,name=hevc,encoder=VideoToolbox"]);
        assert_eq!(here.last().unwrap(), "Decoding: HEVC (hardware)");
        assert_eq!(there, ["Computer: Mac16,9", "System: macOS", "Processor: Apple M3 Ultra, 16 cores", "Encoding: HEVC (hardware)"]);
    }

    #[test]
    fn a_page_can_say_what_it_ran_on() {
        let dir = tempfile::tempdir().unwrap();
        let l = Log::new(dir.path(), 0);
        for (t, line) in [
            (
                0,
                "hardware,T,side=viewer,os=macOS,os_version=27.3,cpu=Apple M4 Max,cores=16,memory_gb=64",
            ),
            (1, "hardware,T,side=host,os=Windows 11,gpu=GeForce RTX 5090,gpu_driver=591.2"),
            (1, "codec,T,side=host,name=hevc,hardware=1,encoder=NVENC,chroma=420,bit_depth=8"),
            (2, "codec,T,side=viewer,name=hevc,hardware=1,decoder=VideoToolbox"),
            (9, "codec,T,side=host,name=hevc444,hardware=1,encoder=NVENC"),
            (10, "codec,T,side=viewer,name=hevc,chroma=444,hardware=1,decoder=VideoToolbox"),
            (12, "codec,T,side=viewer,name=hevc444,hardware=0,decoder=FFmpeg"),
        ] {
            l.write(&(line.replace(",T,", &format!(",{},", T + t)) + "\n"));
        }
        let mut l = l;
        l.play(0, 20, 1, 1);
        let s = History::open(dir.path(), PEER).sessions()[0].clone();
        let text =
            |host| -> Vec<_> { s.ran_on(host).iter().map(|(k, v)| format!("{k}: {v}")).collect() };
        assert_eq!(
            text(false),
            [
                "System: macOS 27.3",
                "Processor: Apple M4 Max, 16 cores",
                "Memory: 64 GB",
                "Decoding: HEVC 4:4:4 (software)",
            ]
        );
        assert_eq!(
            text(true),
            [
                "System: Windows 11",
                "Graphics: GeForce RTX 5090, driver 591.2",
                "Encoding: HEVC 4:4:4 (hardware)",
            ]
        );
        let changes: Vec<_> = s.changes().into_iter().map(|(t, n)| (t - T, n)).collect();
        assert_eq!(
            changes,
            [(9, "Now using HEVC 4:4:4".to_owned()), (12, "Now decoding in software".to_owned())]
        );
        assert_eq!(s.about()["host"][0], serde_json::json!(["System", "Windows 11"]));
    }

    #[test]
    fn an_older_windows_viewers_delay_is_unknown() {
        let win = "hardware,1.5,side=viewer,os=windows\n";
        let mac = "hardware,1.5,side=viewer,os=macos\n";
        // Only this side's own line counts.
        let from_win = "hardware,1.5,side=host,os=windows\nhardware,1.5,side=viewer,os=macos\n";
        let from_mac = "hardware,1.5,side=host,os=macos\nhardware,1.5,side=viewer,os=windows\n";
        for (new, notes, known) in [
            (0, win, false),
            (0, "", false),
            (0, from_mac, false),
            (0, mac, true),
            (0, from_win, true),
            (1, win, true),
            (1, "", true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let (dir, id) = (root.path().join("logs"), WALL * 1000);
            Log::new(&dir, 0).play(0, 60, 10, 10).close(Why::Closed);
            let mut b = std::fs::read(seconds(&dir, id)).unwrap();
            b[10] = new;
            std::fs::write(seconds(&dir, id), b).unwrap();
            std::fs::write(events(&dir, id), notes).unwrap();
            let mut h = History::open(&dir, PEER);
            let mut c = [Column::default()];
            h.columns(id, T.into(), (T + 60).into(), &mut c).unwrap();
            let c = c[0];
            let want = if known { 20. } else { 0. };
            assert_eq!((c.delay, c.delay_worst), (want, want), "{new} {notes}");
            // The rest stays.
            assert_eq!((c.pictures, c.round_trip), (10., 5.));
        }
    }

    /// Rows with no fault, to change some of.
    fn calm(from: u32, n: u32) -> Vec<Row> {
        let row = |i| Row {
            t: from + i,
            bytes: 1_000_000,
            pictures: 60,
            delay: 200,
            round_trip: 50,
            ..Default::default()
        };
        (0..n).map(row).collect()
    }
    fn bad(rows: &[Row]) -> Vec<(u32, u8)> {
        rows.iter().filter(|r| r.bad > 0).map(|r| (r.t, r.bad)).collect()
    }
    #[test]
    fn a_second_is_rough_only_for_what_a_person_would_notice() {
        let judged = |change: &dyn Fn(&mut [Row])| {
            let mut rows = calm(100, 60);
            change(&mut rows);
            judge(&mut rows);
            bad(&rows)
        };
        assert_eq!(judged(&|_| {}), []);
        // Waits: under the mark, a stutter, a stop.
        assert_eq!(
            judged(&|r| (r[5].wait, r[20].wait, r[40].wait) = (249, 250, 2500)),
            [(120, 1), (140, 2)]
        );
        // One slow second is nothing, three in a row are. Twice the typical 20 ms isn't slow yet.
        assert_eq!(judged(&|r| r[9].delay = 3000), []);
        assert_eq!(
            judged(&|r| r[9..12].iter_mut().for_each(|r| r.delay = 3000)),
            [(109, 1), (110, 1), (111, 1)]
        );
        assert_eq!(judged(&|r| r[9..12].iter_mut().for_each(|r| r.delay = 900)), []);
        // A picture that runs behind all along is, but not for the way's sake.
        assert_eq!(judged(&|r| r.iter_mut().for_each(|r| r.delay = 500)).len(), 60);
        let far = |r: &mut Row| (r.delay, r.round_trip) = (900, 1200);
        assert_eq!(judged(&|r| r.iter_mut().for_each(far)), []);
        // Nor where nothing moved.
        assert_eq!(judged(&|r| r.iter_mut().for_each(|r| (r.delay, r.pictures) = (500, 5))), []);
        // The network by itself isn't felt: a queue, then 5% lost.
        assert_eq!(judged(&|r| r[30..38].iter_mut().for_each(|r| r.round_trip = 1000)), []);
        assert_eq!(judged(&|r| r[30..36].iter_mut().for_each(|r| r.loss = 500)), []);
    }

    #[test]
    fn the_verdict_and_the_marks_agree() {
        let dir = tempfile::tempdir().unwrap();
        let play = |after: u32, change: &dyn Fn(&mut [Row]), why| {
            let mut l = Log::new(dir.path(), after);
            let mut rows = calm(0, 60);
            change(&mut rows);
            rows.into_iter().for_each(|r| l.row(r));
            l.close(why);
        };
        play(0, &|r| (r[10].wait, r[15].wait) = (300, 400), Why::Closed);
        play(70, &|_| {}, Why::Lost);
        play(140, &|r| r[40].wait = 260, Why::Lost);
        let mut h = History::open(dir.path(), PEER);
        let s = h.sessions()[0].clone();
        assert_eq!(s.drops(), [(T + 129, T + 140), (T + 199, T + 200)]);
        let all = h.verdict(s.id, T.into(), (T + 200).into()).unwrap();
        assert_eq!((all.timed, all.typical, all.rough.len()), (true, 20., 2));
        // Two stutters 5 s apart are one stretch.
        let r = all.rough[0];
        assert_eq!((r.from - T, r.to - T, r.health, r.stutters, r.wait), (10, 16, 1, 2, 400));
        let sum = all.sum();
        assert_eq!((sum.health, sum.drops, sum.stutters, sum.wait), (0, 2, 3, 400));
        // One that was closed is no fault, with nothing connected after it.
        let mut c = vec![Column::default(); 200];
        h.columns(s.id, T.into(), (T + 200).into(), &mut c).unwrap();
        for (i, c) in c.iter().enumerate() {
            let t = T + i as u32;
            let hit = all.rough.iter().any(|r| (r.from..r.to).contains(&t));
            assert!(c.health == 2 || hit, "{i}");
        }
        let at = |h: u32| {
            c.iter().enumerate().filter(|(_, c)| c.health == h).map(|(i, _)| i).collect::<Vec<_>>()
        };
        assert_eq!(at(1), [10, 15, 180]);
        assert_eq!(at(0), (129..140).chain([199]).collect::<Vec<_>>());
        // Seen from afar, the worst wins.
        h.columns(s.id, T.into(), (T + 200).into(), &mut c[..4]).unwrap();
        assert_eq!(c[..4].iter().map(|c| c.health).collect::<Vec<_>>(), [1, 2, 0, 0]);
        assert_eq!(all.word(), ("Dropped twice".into(), 0));
        assert_eq!(
            all.rough.iter().map(Rough::why).collect::<Vec<_>>(),
            ["Stutters up to 400 ms", "Connection lost twice. One stutter of 260 ms",]
        );
        assert_eq!(
            all.line(),
            "10 s without a connection. 3 s with stutters, up to 400 ms each."
        );
        assert_eq!(all.ranks(), [1, 0]);
        // A part has its own.
        let part = h.verdict(s.id, (T + 20).into(), (T + 120).into()).unwrap();
        assert_eq!((part.rough.len(), part.sum().health), (0, 2));
        assert_eq!((part.word(), part.connected), (("Smooth".into(), 2), 90));
        assert_eq!(part.line(), "No stutters, high delay, or lost connections.");
    }
    #[test]
    fn a_drop_is_never_called_nothing() {
        let rough = vec![Rough { drops: 1, ..Rough::default() }];
        let v = Verdict { timed: true, length: 60, connected: 60, rough, ..Verdict::default() };
        assert_eq!((v.word().0, v.line()), ("Dropped once".into(), "Reconnected within a second.".into()));
    }
    #[test]
    fn a_number_stays_with_its_unit() {
        assert_eq!(bound("2 h 5 min without. 3 stutters of 250 ms, 6.6 s."), "2\u{a0}h 5\u{a0}min without. 3 stutters of 250\u{a0}ms, 6.6\u{a0}s.");
    }
    /// Sessions that felt slow against one that felt remarkably smooth. The rows stand
    /// for them: seconds, typical delay, round trip, pictures, and every how many
    /// seconds a stutter.
    #[test]
    fn the_word_is_what_people_felt() {
        let told = |n: u32, delay: u16, trip: u16, pictures: u16, stutter: u32| {
            let dir = tempfile::tempdir().unwrap();
            let mut l = Log::new(dir.path(), 0);
            for mut r in calm(0, n) {
                (r.delay, r.round_trip, r.pictures) = (delay, trip, pictures);
                r.wait = if r.t % stutter == 9 { 300 } else { 30 };
                l.row(r);
            }
            l.close(Why::Closed);
            let mut h = History::open(dir.path(), PEER);
            let id = h.sessions()[0].id;
            h.verdict(id, T.into(), (T + n).into()).unwrap()
        };
        let (noon, night) = (told(540, 635, 111, 25, 270), told(134, 360, 51, 37, 22));
        assert_eq!(noon.word(), ("Slow throughout".into(), 1));
        assert_eq!(night.word(), ("Mostly smooth".into(), 2));
        assert_eq!(
            noon.line(),
            "Video ran 64 ms behind, which feels slow. 2 s with stutters, up to 300 ms each."
        );
        assert_eq!(noon.figures().map(|f| f.0), ["64 ms", "25 fps", "2 s"]);
        assert_eq!(night.figures().map(|f| f.0), ["36 ms", "37 fps", "6 s"]);
        // What stood out is the stutters, not all of it.
        assert_eq!(noon.rough.len(), 2);
    }
    #[test]
    fn one_word_says_how_it_went() {
        let word = |connected, stutters, bad, health, timed| {
            let rough = vec![Rough { stutters, health, ..Rough::default() }];
            let v = Verdict { timed, typical: 20., length: 10_000, connected, bad, rough, ..Verdict::default() };
            v.word().0
        };
        for (want, got) in [
            ("Smooth", word(10_000, 0, 0, 2, true)),
            ("Smooth", word(10_000, 9, 9, 1, true)),
            ("Mostly smooth", word(10_000, 10, 10, 1, true)),
            ("Mostly smooth", word(10_000, 0, 999, 1, true)),
            ("Rough", word(10_000, 400, 1_000, 1, true)),
            ("Video froze", word(10_000, 1, 1, 0, true)),
            // Without a delay, nobody knows.
            ("Delay not recorded", word(10_000, 0, 0, 2, false)),
            ("Mostly not connected", word(4_999, 0, 0, 2, true)),
        ] {
            assert_eq!(want, got);
        }
    }

    #[test]
    fn a_damaged_event_leaves_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let mut l = Log::new(dir.path(), 0);
        l.play(0, 60, 10, 10).close(Why::Closed);
        let mut f = File::options().append(true).open(events(dir.path(), l.2)).unwrap();
        f.write_all(b"event,1,\xff\xfe\n").unwrap();
        let h = History::open(dir.path(), PEER);
        let s = &h.sessions()[0];
        assert!(!s.ran_on(false).is_empty());
    }

    /// How long a large history takes to open, follow and chart. Run in
    /// release with --ignored --nocapture.
    #[test]
    #[ignore = "measures time"]
    fn cost() {
        let dir = tempfile::tempdir().unwrap();
        // 30 days of nonstop streaming, in sessions of a day.
        for day in 0..30u32 {
            let wall = WALL + u64::from(day) * 87_000_000;
            let l = Log::at(dir.path(), wall, PEER);
            let mut out = BufWriter::new(l.0);
            for s in 0..86_400 {
                let row = Row { t: s, bytes: s, pictures: 9, ..Default::default() };
                out.write_all(&encode(&row)).unwrap();
            }
        }
        let time = |name: &str, f: &mut dyn FnMut()| {
            let start = std::time::Instant::now();
            f();
            println!("{name} {:?}", start.elapsed());
        };
        let mut h = None;
        time("open", &mut || h = Some(History::open(dir.path(), PEER)));
        let mut h = h.unwrap();
        time("look again", &mut || h.refresh());
        let s = h.sessions()[29].clone();
        let mut c = [Column::default(); 400];
        for name in ["first chart of a day", "next chart"] {
            time(name, &mut || h.columns(s.id, s.start.into(), s.end.into(), &mut c).unwrap());
        }
        let mut f = File::options().append(true).open(seconds(dir.path(), s.id)).unwrap();
        for i in 0..10 {
            f.write_all(&encode(&Row { t: 86_400 + i, ..Default::default() })).unwrap();
        }
        time("look again after 10 s more", &mut || h.refresh());
        time("chart it", &mut || h.columns(s.id, s.start.into(), s.end.into(), &mut c).unwrap());
    }
}
