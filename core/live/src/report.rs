//! Summarize sessions from the client CSV, including sparse exact refinements.
use anyhow::{Result, ensure};
use std::io::{BufRead, Write};

#[derive(Clone, Copy)]
pub struct Row(pub [i64; 13], bool);
impl Row {
    pub fn parse(s: &str) -> Result<Self> {
        ensure!(s.len() <= 512);
        let fields = s.split(',').collect::<Vec<_>>();
        ensure!(matches!(fields.len(), 13 | 16 | 17), "expected 13, 16 or 17 frame fields");
        let mut row = Self([0; 13], false);
        for (value, field) in row.0.iter_mut().zip(&fields) {
            *value = field.parse()?;
        }
        ensure!(
            row.0.iter().all(|v| v.unsigned_abs() < 1 << 60)
                && row.0[4] <= row.0[5]
                && row.0[5] <= row.0[11],
            "invalid stage order"
        );
        if fields.len() >= 16 {
            let pixels = fields[14].parse::<f32>()?;
            let reference = fields[15].parse::<f32>()?;
            let readable = crate::live_readable(pixels, 1., reference);
            row.1 = fields.get(16) == Some(&"1") && readable != 0;
            let raw = fields[13].parse::<i64>()?;
            ensure!(row.0[9] == (raw & i64::from(readable)), "invalid readability gate");
        }
        Ok(row)
    }
    fn latency(self) -> i64 {
        self.0[11] + self.0[6] - self.0[3]
    }
}
pub fn percentile(mut v: Vec<i64>, p: usize) -> f64 {
    v.sort_unstable();
    v[(v.len() * p).div_ceil(100) - 1] as f64 / 1e6
}

const NAMES: [&str; 9] = [
    "window",
    "terminal",
    "scroll-code",
    "typing-page",
    "web-video",
    "fullscreen",
    "text-editor",
    "idle",
    "runway",
];

// Exact percentiles need samples, but neither raw lines nor a copy of each
// frame (including refinements) needs to survive the read.
#[derive(Default)]
struct Stats {
    first: Option<Row>,
    end: Option<Row>,
    distinct: Option<Row>,
    exact: Option<i64>,
    delays: Vec<i64>,
    arrival: Vec<i64>,
    decode: Vec<i64>,
    scan: Vec<i64>,
    freezes: usize,
    frozen: i128,
}
impl Stats {
    fn push(&mut self, r: Row) {
        self.first.get_or_insert(r);
        self.end = Some(r);
        let b = r.0;
        if let Some(Row(a, _)) = self.distinct {
            if a[1] == b[1] {
                if b[9] == 1 {
                    self.exact.get_or_insert(r.latency());
                }
                return;
            }
            // Consecutive IDs exclude holds with no new capture.
            let start = if b[1] == a[1] + 1 { a[11].max(b[3] - b[6]) } else { a[11] };
            let gap = b[11] - start;
            if gap > 250_000_000 {
                self.freezes += 1;
                self.frozen += i128::from(gap - 250_000_000);
            }
        }
        self.distinct = Some(r);
        self.exact = (b[9] == 1).then(|| r.latency());
        self.delays.push(r.latency());
        self.arrival.push(b[4] + b[6] - b[3]);
        self.decode.push(b[5] - b[4]);
        self.scan.push(b[11] - b[5]);
    }
    fn summarize(
        self,
        out: &mut impl Write,
        last: &mut String,
        label: &str,
        scroll_stopped: bool,
    ) -> Result<()> {
        let Some(first) = self.first else {
            return Ok(());
        };
        let start = first.0;
        let end = self.end.unwrap().0;
        let frames = self.delays.len();
        let secs = (end[11] - start[11]) as f64 / 1e9;
        if secs <= 0.0 {
            let latency = first.latency() as f64 / 1e6;
            if label == "all" {
                *last = format!("idle p50/p95 {latency:.1}/{latency:.1} ms 0 fps 0 Mbps 0 stalls");
            }
            writeln!(
                out,
                "{label:16} {frames:5}  no display interval, first latency {latency:.1} ms"
            )?;
            return Ok(());
        }
        let kbps = (end[8] - start[8]) as f64 * 0.008 / secs;
        let motion_ns = self.distinct.unwrap().0[11] - start[11];
        let fps = (frames - 1) as f64 * 1e9 / motion_ns.max(1) as f64;
        let p50 = percentile(self.delays.clone(), 50);
        let p95 = percentile(self.delays, 95);
        let freezes = self.freezes;
        if label == "all" {
            let scene = if fps < 1.0 {
                "idle"
            } else if start[0] != end[0] {
                "mixed"
            } else {
                NAMES.get(end[0] as usize).copied().unwrap_or("window")
            };
            *last = format!(
                "{scene} p50/p95 {p50:.1}/{p95:.1} ms {fps:.1} fps {:.3} Mbps {freezes} stalls",
                kbps / 1000.
            );
        }
        writeln!(
            out,
            "{label:16} {:5} {secs:6.2} {:7.1} {:7.1} {kbps:9.1} {fps:5.1} {freezes:3} {:8.1} {:6.1} {:6.1} {:6.1}",
            frames,
            p50,
            p95,
            self.frozen as f64 / 1e6,
            percentile(self.arrival, 50),
            percentile(self.decode, 50),
            percentile(self.scan, 50)
        )?;

        if scroll_stopped {
            writeln!(
                out,
                "Scroll stop to full-frame exact (ms) {}",
                self.exact.map_or("unresolved".into(), |ns| format!("{:.2}", ns as f64 / 1e6))
            )?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Section {
    skipped: usize,
    proxy: bool,
    all: Stats,
    scene: Stats,
    scenes: Vec<u8>,
}
impl Section {
    fn finish_scene(&mut self, next: Option<Row>) -> Result<()> {
        let scene = std::mem::take(&mut self.scene);
        if let Some(Row(tail, _)) = scene.end
            && let Some(name) = NAMES.get(tail[0] as usize)
        {
            let stopped = tail[0] == 2
                && next.is_some_and(|Row(r, _)| {
                    r[11] > tail[11] && r[0] == 3 && r[3] - tail[3] > 1_000_000_000
                });
            scene.summarize(&mut self.scenes, &mut String::new(), name, stopped)?;
        }
        Ok(())
    }
    fn push(&mut self, r: Row) -> Result<()> {
        if self.all.first.is_none() && r.0[7] == 0 && r.0[6] == 0 {
            self.skipped += 1;
            return Ok(());
        }
        if self.scene.end.is_some_and(|prev| prev.0[0] != r.0[0]) {
            self.finish_scene(Some(r))?;
        }
        self.proxy |= r.0[12] != 1;
        self.all.push(r);
        self.scene.push(r);
        Ok(())
    }
    fn finish(mut self, out: &mut impl Write, last: &mut String) -> Result<()> {
        let start = self.skipped;
        if self.all.first.is_none() {
            writeln!(out, "No clock synchronization for {start} updates")?;
            return Ok(());
        }
        if start > 0 {
            writeln!(out, "Skipped {start} updates before clock synchronization")?;
        }
        let kind = if self.proxy { "GPU completion proxy" } else { "drawable presentation" };
        writeln!(
            out,
            "Capture to {kind}, milliseconds. Rates include final refinements. FPS ends at the last distinct capture."
        )?;
        writeln!(
            out,
            "scene            frames   sec     p50     p95      kbps   fps   N   stall_ms  arr50  dec50  gpu50"
        )?;

        self.finish_scene(None)?;
        self.all.summarize(out, last, "all", false)?;
        out.write_all(&self.scenes)?;
        Ok(())
    }
}

// Look up readable presentations within each dispatch interval. A linear
// scan of the entire CSV per input is prohibitive for long sessions.
type Presentation = (i64, i64, i64); // display time, scene, capture
fn readable_after(frames: &[Presentation], events: &[(i64, i64)]) -> Vec<Option<i64>> {
    let mut delays = Vec::new();
    for (i, &(t, scene)) in events.iter().enumerate() {
        let next = events.get(i + 1).map_or(i64::MAX, |e| e.0);
        if next.saturating_sub(t) < 250_000_000 {
            continue;
        }
        let start = frames.partition_point(|f| f.0 < t);
        delays.push(
            frames[start..]
                .iter()
                .take_while(|f| f.0 < next)
                .find(|f| f.1 == scene && f.2 >= t)
                .map(|f| f.0 - t),
        );
    }
    delays
}

pub fn render(text: &str, log: Option<&str>) -> Result<(String, String)> {
    let mut out = Vec::new();
    let summary = stream(text.as_bytes(), log.map(str::as_bytes), &mut out)?;
    ensure!(summary.count > 0, "no frames");
    Ok((String::from_utf8(out)?, summary.last))
}

pub(crate) struct Summary {
    pub last: String,
    pub count: usize,
    pub crc: u32,
    pub down: u64,
}

pub(crate) fn stream(
    mut csv: impl BufRead,
    log: Option<impl BufRead>,
    out: &mut impl Write,
) -> Result<Summary> {
    let mut last = String::from("idle, no clock synchronization");
    let mut section = Section::default();
    let mut frames = Vec::new();
    let mut crc = crc32fast::Hasher::new();
    let mut line = String::new();
    let mut prev: Option<Row> = None;
    let mut count = 0;
    loop {
        line.clear();
        if csv.read_line(&mut line)? == 0 {
            break;
        }
        crc.update(line.as_bytes());
        let r = Row::parse(line.lines().next().unwrap())?;
        count += 1;
        if prev
            .is_some_and(|last| last.0[8] > r.0[8] || (last.0[2] < 1 << 31 && last.0[2] >= r.0[2]))
        {
            std::mem::take(&mut section).finish(out, &mut last)?;
        }
        section.push(r)?;
        prev = Some(r);
        if log.is_some() && r.1 {
            frames.push((r.0[11] + r.0[6], r.0[0], r.0[3]));
        }
    }
    if count == 0 {
        // Viewers no longer send frame rows here: they are in the
        // session's own files.
        writeln!(
            out,
            "No viewer rows in this report; each frame is in ID.host.H.frames.zst and \
             ID.viewer.H.frames.zst"
        )?;
        last = "idle, no frames".into();
    } else {
        section.finish(out, &mut last)?;
    }
    if let Some(log) = log {
        let mut times = vec![];
        let mut events = vec![];
        for line in log.lines() {
            let line = line?;
            // Older logs have `energy,` lines (phone battery): skipped.
            if let Some((t, scene)) = line.strip_prefix("dispatch,").and_then(|s| s.split_once(','))
            {
                let t = t.parse::<i64>()?;
                ensure!(t >= 0);
                events.push((t, scene.parse()?));
            }
            if let Some((a, b)) = line.strip_prefix("input,").and_then(|s| s.split_once(',')) {
                times.push(
                    b.parse::<i64>()?
                        .checked_sub(a.parse::<i64>()?)
                        .ok_or_else(|| anyhow::anyhow!("input interval"))?,
                );
            }
        }
        frames.sort_unstable();
        let delays = readable_after(&frames, &events);
        for delay in delays {
            writeln!(
                out,
                "Input to readable focus (ms) {}",
                delay.map_or("unresolved".into(), |ns| format!("{:.2}", ns as f64 / 1e6))
            )?;
        }
        if !times.is_empty() {
            writeln!(
                out,
                "Input to next changed capture, n={} p50 {:.2} ms p95 {:.2} ms",
                times.len(),
                percentile(times.clone(), 50),
                percentile(times, 95)
            )?;
        }
    }
    Ok(Summary {
        last,
        count,
        crc: crc.finalize(),
        down: prev.and_then(|r| r.0[8].try_into().ok()).unwrap_or(0),
    })
}
#[test]
fn separate_resumed_scenes() -> Result<()> {
    let mut section = Section::default();
    for i in [3, 1, 2, 3, 3] {
        let mut r = Row([0; 13], false);
        r.0[0] = i;
        r.0[7] = 1;
        section.push(r)?;
    }
    section.finish_scene(None)?;
    assert_eq!(
        String::from_utf8(section.scenes)?
            .lines()
            .map(|l| l.split_whitespace().next().unwrap())
            .collect::<Vec<_>>(),
        ["typing-page", "terminal", "scroll-code", "typing-page"]
    );
    Ok(())
}
#[test]
fn signed_offset_and_order() -> Result<()> {
    let r = Row::parse("1,2,3,100,140,150,-20,10,1200,1,0,170,1")?;
    assert_eq!(r.latency(), 50);
    assert!(Row::parse("1,2,3,100,160,150,-20,10,1200,1,0,170,1").is_err());
    assert_eq!(percentile(vec![1_000_000, 4_000_000, 2_000_000], 50), 2.);
    Ok(())
}

#[test]
fn unreadable_pixels_cannot_be_exact() {
    let prefix = "1,2,3,100,140,150,-20,10,1200,";
    assert!(Row::parse(&format!("{prefix}1,0,170,1,1,14,27")).is_err());
    assert!(Row::parse(&format!("{prefix}0,0,170,1,1,14,27")).is_ok());
    assert!(Row::parse(&format!("{prefix}1,0,170,1,1,27,27")).is_ok());
}

#[test]
fn only_new_readable_focus_after_last_dispatch_counts() -> Result<()> {
    let row = Row::parse("1,2,3,100,140,150,-20,10,1200,0,0,170,1,0,27,27,1")?;
    let small = Row::parse("1,2,3,100,140,150,-20,10,1200,0,0,170,1,0,12,27,1")?;
    let sample = |r: Row| {
        if r.1 { vec![(r.0[11] + r.0[6], r.0[0], r.0[3])] } else { vec![] }
    };
    assert_eq!(readable_after(&sample(row), &[(40, 1), (60, 1)]), [Some(90)]);
    for (r, event) in [(small, (60, 1)), (row, (101, 1)), (row, (60, 2))] {
        assert_eq!(readable_after(&sample(r), &[event]), [None]);
    }
    Ok(())
}

#[test]
fn last_line_separates_idle_and_motion() -> Result<()> {
    let still = "0,1,1,100,140,150,-20,10,1200,1,0,1000120,1\n";
    let idle = render(still, None)?.1;
    assert_eq!(idle, "idle p50/p95 1.0/1.0 ms 0 fps 0 Mbps 0 stalls");
    let motion =
        format!("{still}1,2,2,100000100,100000140,100000150,-20,10,13700,1,0,103000120,1\n");
    let (report, last) = render(&motion, None)?;
    assert!(report.contains("drawable presentation"));
    assert_eq!(last, "mixed p50/p95 1.0/3.0 ms 9.8 fps 0.980 Mbps 0 stalls");
    Ok(())
}

#[test]
fn negative_dispatch_time() {
    assert!(
        render(
            "1,2,3,100,140,150,-20,10,1200,1,0,170,1",
            Some(include_str!("../../../tests/fuzz/regressions/dispatch.txt"))
        )
        .is_err()
    );
}
