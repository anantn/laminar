//! Score first GPU completions against their own source. Optional export
//! samples the actual completion timeline once per refresh, including holds.
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{File, read_to_string},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

const W: usize = 1920;
const H: usize = 1080;
type Rect = (usize, usize, usize, usize);
const ALL: Rect = (0, 0, W, H);
#[derive(Clone, Copy)]
struct Record {
    at: u64,
    n: usize,
    scene: u32,
}
struct Tap {
    file: File,
    index: HashMap<(u64, u32), Record>,
}
impl Tap {
    fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut index = HashMap::new();
        while file.stream_position()? < len {
            let mut h = [0; 20];
            file.read_exact(&mut h)?;
            let t = u64::from_le_bytes(h[..8].try_into()?);
            let field = |i| u32::from_le_bytes(h[i..i + 4].try_into().unwrap());
            let n = field(16) as usize;
            let at = file.stream_position()?;
            ensure!(at + n as u64 <= len && n < 10_000_000);
            index.entry((t, field(8))).or_insert(Record { at, n, scene: field(12) });
            file.seek(SeekFrom::Current(n as i64))?;
        }
        Ok(Self { file, index })
    }
    fn get(&mut self, r: Record) -> Result<Vec<u8>> {
        self.file.seek(SeekFrom::Start(r.at))?;
        let mut data = vec![0; r.n];
        self.file.read_exact(&mut data)?;
        let pixels = zstd::bulk::decompress(&data, W * H * 4)?;
        ensure!(pixels.len() == W * H * 4);
        Ok(pixels)
    }
}
fn luma(p: &[u8]) -> Vec<u8> {
    p.as_chunks::<4>()
        .0
        .iter()
        .map(|&[b, g, r, _]| ((19 * b as u32 + 183 * g as u32 + 54 * r as u32 + 128) >> 8) as u8)
        .collect()
}
// Mean SSIM over non-overlapping 8x8 windows, including edge blocks.
fn metrics(a: &[u8], b: &[u8], (x, y, w, h): Rect) -> (u64, f64) {
    let mut err = 0;
    let mut sum = 0.;
    for j in (y..y + h).step_by(8) {
        for i in (x..x + w).step_by(8) {
            let mut v = [0i32; 5];
            for row in j..(y + h).min(j + 8) {
                let k = row * W + i;
                for p in k..k + (x + w - i).min(8) {
                    let (s, d) = (a[p] as i32, b[p] as i32);
                    v[0] += s;
                    v[1] += d;
                    v[2] += s * s;
                    v[3] += d * d;
                    v[4] += s * d;
                }
            }
            err += (v[2] + v[3] - 2 * v[4]) as u64;
            let [u, v, aa, bb, ab] = v.map(f64::from);
            let n = ((x + w - i).min(8) * (y + h - j).min(8)) as f64;
            let c = 6.5025 * n * n;
            let d = 9. * c;
            sum += (2. * u * v + c) * (2. * (n * ab - u * v) + d)
                / ((u * u + v * v + c) * (n * (aa + bb) - u * u - v * v + d));
        }
    }
    (err, sum / (w.div_ceil(8) * h.div_ceil(8)) as f64)
}
// Fraction of source glyph transitions retaining polarity and >=75% contrast.
fn edges(a: &[u8], b: &[u8], (x, y, w, h): Rect) -> (usize, usize) {
    let (mut kept, mut total) = (0, 0);
    for row in y..y + h {
        for k in row * W + x + 1..row * W + x + w {
            let d = a[k] as i32 - a[k - 1] as i32;
            if d.abs() >= 32 {
                total += 1;
                kept +=
                    usize::from((b[k] as i32 - b[k - 1] as i32) * d.signum() * 4 >= 3 * d.abs());
            }
        }
    }
    (kept, total)
}
// Sample at the center of each nominal refresh interval. Use a fixed
// playout offset, never shift individual frames to hide missed deadlines.
fn tick(start: u64, i: u64, hz: u64) -> u64 {
    start + (2 * i + 1) * 500_000_000 / hz
}

fn held<T>(times: &BTreeMap<u64, T>, at: u64) -> Result<(&u64, &T)> {
    times.range(..=at).next_back().context("empty timeline")
}

fn export(
    tap: &mut Tap,
    times: &BTreeMap<u64, Record>,
    path: &Path,
    (x, y, w, h): Rect,
    start: u64,
    hz: u64,
) -> Result<()> {
    let mut out = File::create(path)?;
    for i in 0..4 * hz {
        let (_, r) = held(times, tick(start, i, hz))?;
        let pixels = tap.get(*r)?;
        for row in y..y + h {
            let k = 4 * (row * W + x);
            out.write_all(&pixels[k..k + 4 * w])?;
        }
    }
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    ensure!(matches!(args.len(), 2 | 3), "usage: quality RUN [30|60]");
    let hz = args.get(2).map(|s| s.parse::<u64>()).transpose()?;
    ensure!(matches!(hz, None | Some(30 | 60)), "expected 30 or 60 Hz");
    let mut delays = BTreeMap::new();
    let dir = Path::new(&args[1]);
    let mut src = Tap::open(&dir.join("source.bin"))?;
    let mut dst = Tap::open(&dir.join("client.bin"))?;
    let mut display = BTreeMap::new();
    let mut seen = std::collections::HashSet::new();
    let mut csv = File::create(dir.join("quality.csv"))?;
    writeln!(csv, "scene,capture,generation,sse,area,ssim,kept,edges")?;
    for row in read_to_string(dir.join("frames.csv"))?.lines() {
        let fields: Vec<_> = row.split(',').collect();
        ensure!(fields.len() >= 13, "truncated completion row");
        let scene = fields[0].parse::<u32>()?;
        let t = fields[3].parse::<u64>()?;
        let g = fields[2].parse::<u32>()?;
        let r = dst.index.get(&(t, g)).copied().context("missing GPU sample")?;
        ensure!(r.scene == scene);
        let completion = fields[11]
            .parse::<u64>()?
            .checked_add_signed(fields[6].parse()?)
            .context("invalid completion")?;
        display.insert(completion, r);
        if !seen.insert(t) {
            continue;
        }
        delays.insert(t, completion.saturating_sub(t));
        let source = *src.index.get(&(t, 0)).context("missing source capture")?;
        ensure!(source.scene == scene);
        let a = luma(&src.get(source)?);
        let b = luma(&dst.get(r)?);
        let region = if scene == 4 { (640, 68, 640, 360) } else { ALL };
        let text = match scene {
            1 | 2 => (0, 56, 1350, H - 56),
            3 | 7 => (220, 56, 1100, 800),
            4 => (640, 428, 640, 200),
            5 => (6, 6, 300, 108),
            8 => (24, 24, 480, 68),
            _ => ALL,
        };
        let (err, ssim) = metrics(&a, &b, region);
        let (kept, total) = edges(&a, &b, text);
        writeln!(csv, "{scene},{t},{g},{err},{},{ssim},{kept},{total}", region.2 * region.3)?;
    }
    ensure!(!seen.is_empty(), "no matched frames");
    if let Some(rate) = hz {
        let source: BTreeMap<_, _> = src.index.iter().map(|(&(t, _), &r)| (t, r)).collect();
        for (scene, region) in [(4, (640, 68, 640, 360)), (5, ALL), (8, ALL)] {
            let mut times = source.iter().filter(|(_, r)| r.scene == scene);
            let start = *times.next().context("missing scene")?.0 + 500_000_000;
            ensure!(
                *times.next_back().context("empty scene")?.0 >= start + 4_000_000_000,
                "incomplete reference window"
            );
            // Align once by typical delay. Faster sessions must not be
            // compared against future source pictures just because they
            // finish early. Keep all timing variation within the scene.
            let mut samples: Vec<_> =
                delays.range(start..start + 4_000_000_000).map(|(_, &v)| v).collect();
            ensure!(!samples.is_empty(), "missing scene completions");
            samples.sort_unstable();
            let lag = samples[(samples.len() - 1) / 2];
            std::fs::write(dir.join(format!("{scene}-start.txt")), start.to_string())?;
            ensure!(
                display.last_key_value().context("empty display")?.0
                    >= &(start + lag + 4_000_000_000),
                "incomplete display window"
            );
            let timeline = (0..4 * rate)
                .map(|i| {
                    let clock = tick(start, i, rate);
                    let (&capture, _) = held(&source, clock)?;
                    let (&shown, _) = held(&display, clock + lag)?;
                    Ok(format!("{clock},{capture},{},{shown}\n", clock + lag))
                })
                .collect::<Result<String>>()?;
            std::fs::write(dir.join(format!("{scene}-timeline.csv")), timeline)?;
            export(&mut src, &source, &dir.join(format!("{scene}-src.bgra")), region, start, rate)?;
            export(
                &mut dst,
                &display,
                &dir.join(format!("{scene}-dst.bgra")),
                region,
                start + lag,
                rate,
            )?;
        }
    }
    Ok(())
}
#[test]
fn exact_and_inverted() {
    let a: Vec<u8> = (0..W * 8).map(|k| if k % 2 == 0 { 0 } else { 255 }).collect();
    let b: Vec<u8> = a.iter().map(|v| 255 - v).collect();
    let r = (0, 0, 8, 8);
    assert_eq!(metrics(&a, &a, r), (0, 1.));
    assert_eq!(edges(&a, &a, r), (56, 56));
    assert_eq!(edges(&a, &b, r), (0, 56));
    assert!(metrics(&a, &b, r).1 < 0.);
}

#[test]
fn holds_until_completion() {
    let start = 500_000_000;
    let lag = 12_000_000;
    let due = |i| tick(start, i, 60) + lag;
    let times = BTreeMap::from([(due(0), 1), (due(1) + 1, 2), (due(3), 4)]);
    assert!(held(&times, due(0) - 1).is_err());
    assert_eq!((0..4).map(|i| *held(&times, due(i)).unwrap().1).collect::<Vec<_>>(), [1, 1, 2, 4]);
}
