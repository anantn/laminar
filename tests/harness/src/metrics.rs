//! Causal, pixel-only measurement on the presentation clock.
use crate::{MS, SECOND, hash, profile::Outage};
use anyhow::Result;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::PathBuf,
    sync::Arc,
};

const WINDOW: u64 = 500 * MS;
const SETTLE: u64 = 200 * MS;
const MATCH_SSIM: f64 = 0.90;
pub fn ms(t: u64) -> f64 {
    t as f64 / MS as f64
}

#[derive(Clone, Copy)]
pub struct Size(pub usize, pub usize);
impl Size {
    fn tiles(self) -> impl Iterator<Item = (usize, usize, usize, usize)> {
        let Self(w, h) = self;
        (0..h).step_by(64).flat_map(move |y| {
            (0..w)
                .step_by(64)
                .map(move |x| (x, y, (x + 64).min(w), (y + 64).min(h)))
        })
    }
    // Count strong horizontal/vertical transitions and quantised RGB colours.
    fn mask(self, p: &[u8]) -> Vec<u8> {
        let stride = self.0 * 4;
        self.tiles()
            .map(|(x, y, r, b)| {
                let mut colours = [0u64; 64];
                let (mut count, mut edges) = (0, 0);
                for j in y..b {
                    for i in x..r {
                        let k = j * stride + i * 4;
                        let id = (p[k] >> 4) as usize
                            + (p[k + 1] & 240) as usize
                            + ((p[k + 2] >> 4) as usize) * 256;
                        let bit = 1 << (id % 64);
                        if colours[id / 64] & bit == 0 {
                            colours[id / 64] |= bit;
                            count += 1;
                            if count > 128 {
                                return 0;
                            }
                        }
                        let edge = |q: usize| (0..3).any(|c| p[k + c].abs_diff(p[q + c]) >= 32);
                        edges += usize::from((i > x && edge(k - 4)) || (j > y && edge(k - stride)));
                    }
                }
                u8::from(edges * 50 >= (b - y) * (r - x))
            })
            .collect()
    }
    // SSIM on *new* text must not be swamped by unchanged paragraphs.
    // Record the changed 8x8 windows of each text tile in row-major order.
    fn changed_blocks(self, p: &[u8], previous: Option<&[u8]>, mask: &[u8]) -> Vec<u64> {
        self.tiles()
            .zip(mask)
            .map(|((x, y, r, b), &text)| {
                if text == 0 {
                    return 0;
                }
                let Some(old) = previous else { return u64::MAX };
                let mut bits = 0;
                for j in (y..b).step_by(8) {
                    for i in (x..r).step_by(8) {
                        if (j..b.min(j + 8)).any(|row| {
                            let span = (row * self.0 + i) * 4..(row * self.0 + r.min(i + 8)) * 4;
                            p[span.clone()] != old[span]
                        }) {
                            bits |= 1 << ((j - y) + (i - x) / 8);
                        }
                    }
                }
                bits
            })
            .collect()
    }
    fn preview(self, p: &[u8]) -> Vec<u8> {
        let mut v = Vec::with_capacity(self.0.div_ceil(8) * self.1.div_ceil(8) * 3);
        for row in p.chunks_exact(self.0 * 4).step_by(8) {
            for pixel in row.as_chunks::<4>().0.iter().step_by(8) {
                v.extend_from_slice(&pixel[..3])
            }
        }
        v
    }
}

// Only publish complete caches. A digest catches truncation or accidental edits.
struct Masks {
    path: Option<PathBuf>,
    bytes: Vec<u8>,
    frames: usize,
    index: usize,
    loaded: bool,
}
impl Masks {
    fn new(spec: &Value, size: Size) -> Self {
        let frames = spec["frame_count"].as_u64().unwrap_or_default() as usize;
        let path = (frames > 0).then(|| {
            PathBuf::from("target/text-masks")
                .join(hash(&serde_json::to_vec(&("mask-v1", spec)).unwrap()))
        });
        let bytes = path.as_ref().and_then(|p| fs::read(p).ok()).filter(|v| {
            v.len() == frames * size.tiles().count() + 32
                && blake3::hash(&v[32..]).as_bytes() == &v[..32]
        });
        Self {
            path,
            frames,
            index: 0,
            loaded: bytes.is_some(),
            bytes: bytes.unwrap_or_else(|| vec![0; 32]),
        }
    }
    fn next(&mut self, size: Size, p: &[u8]) -> Result<Vec<u8>> {
        if self.loaded {
            let n = size.tiles().count();
            self.index += 1;
            return Ok(self.bytes[32 + (self.index - 1) * n..32 + self.index * n].to_vec());
        }
        let v = size.mask(p);
        if let Some(path) = &self.path {
            self.bytes.extend_from_slice(&v);
            self.index += 1;
            if self.index == self.frames {
                fs::create_dir_all(path.parent().unwrap())?;
                let tmp = path.with_extension(std::process::id().to_string());
                let digest = blake3::hash(&self.bytes[32..]);
                self.bytes[..32].copy_from_slice(digest.as_bytes());
                fs::write(&tmp, &self.bytes)?;
                fs::rename(tmp, path)?;
            }
        }
        Ok(v)
    }
}

#[derive(Default, Clone, Copy)]
struct Quality {
    n: u64,
    equal: u64,
    squared: u64,
    ssim_sum: f64,
}
impl Quality {
    fn exact(self) -> f64 {
        self.equal as f64 / self.n as f64
    }
    fn ssim(self) -> f64 {
        self.ssim_sum / self.n as f64
    }
    fn psnr(self) -> f64 {
        10. * (255. * 255. * 3. * self.n as f64 / self.squared as f64).log10()
    }
    fn report(self) -> Option<Value> {
        (self.n > 0).then(|| {
            json!({"pixels":self.n,"exactness":self.exact(),"ssim":self.ssim(),
            "psnr_db":if self.squared==0 {json!("inf")} else {json!(self.psnr())}})
        })
    }
    fn add(&mut self, q: Self) {
        self.n += q.n;
        self.equal += q.equal;
        self.squared += q.squared;
        self.ssim_sum += q.ssim_sum;
    }
}

// Local RGB SSIM with uniform 8x8 windows and population covariance.
// Weight edge windows by their actual area. Alpha never contributes.
fn measure(size: Size, a: &[u8], b: &[u8], mask: &[u8], blocks: &[u64]) -> Comparison {
    let mut result = Comparison::default();
    let stride = size.0 * 4;
    for (((x, y, r, bottom), &text), &changed) in size.tiles().zip(mask).zip(blocks) {
        let mut q = Quality::default();
        let identical = (y..bottom).all(|j| {
            let span = j * stride + x * 4..j * stride + r * 4;
            a[span.clone()] == b[span]
        });
        if identical {
            let n = ((r - x) * (bottom - y)) as u64;
            q = Quality {
                n,
                equal: n,
                squared: 0,
                ssim_sum: n as f64,
            };
            if changed != 0 {
                for j in (y..bottom).step_by(8) {
                    for i in (x..r).step_by(8) {
                        if changed & (1 << ((j - y) + (i - x) / 8)) != 0 {
                            let n = ((r - i).min(8) * (bottom - j).min(8)) as u64;
                            result.new_text.n += n;
                            result.new_text.ssim_sum += n as f64;
                        }
                    }
                }
            }
        } else {
            for j in (y..bottom).step_by(8) {
                for i in (x..r).step_by(8) {
                    let before = q.ssim_sum;
                    let mut sums = [[0u32; 5]; 3];
                    let w = 8.min(r - i);
                    let h = 8.min(bottom - j);
                    for row in j..j + h {
                        let at = row * stride + i * 4;
                        let left = a[at..at + w * 4].as_chunks::<4>().0;
                        let right = b[at..at + w * 4].as_chunks::<4>().0;
                        for (l, r) in left.iter().zip(right) {
                            q.equal += u64::from(l[..3] == r[..3]);
                            for c in 0..3 {
                                let (u, v) = (l[c] as u32, r[c] as u32);
                                let s = &mut sums[c];
                                s[0] += u;
                                s[1] += v;
                                s[2] += u * u;
                                s[3] += v * v;
                                s[4] += u * v;
                            }
                        }
                    }
                    q.n += (w * h) as u64;
                    let n = (w * h) as f64;
                    for s in sums {
                        q.squared += (s[2] + s[3] - 2 * s[4]) as u64;
                        let [u, v, uu, vv, uv] = s.map(|i| i as f64 / n);
                        let lum = (2. * u * v + 6.5025) / (u * u + v * v + 6.5025);
                        let contrast =
                            (2. * (uv - u * v) + 58.5225) / (uu + vv - u * u - v * v + 58.5225);
                        q.ssim_sum += lum * contrast * n / 3.;
                    }
                    if changed & (1 << ((j - y) + (i - x) / 8)) != 0 {
                        result.new_text.n += n as u64;
                        result.new_text.ssim_sum += q.ssim_sum - before;
                    }
                }
            }
        }
        if q.squared == 0 {
            q.ssim_sum = q.n as f64
        }
        result.matches.push(q.equal == q.n);
        result.all.add(q);
        if text != 0 {
            result.text.add(q)
        }
    }
    result
}

#[derive(Default)]
struct Comparison {
    all: Quality,
    text: Quality,
    new_text: Quality,
    matches: Vec<bool>,
}
struct Truth {
    t: u64,
    pixels: Arc<[u8]>,
    mask: Vec<u8>,
    blocks: Vec<u64>,
    preview: Vec<u8>,
    coarse: Option<u64>,
    distance: Option<u64>,
    quality: Option<Comparison>,
    change: usize,
}
impl Truth {
    fn quality(&mut self, size: Size, display: &[u8]) -> &Comparison {
        self.quality
            .get_or_insert_with(|| measure(size, &self.pixels, display, &self.mask, &self.blocks))
    }
}
fn sad(a: &[u8], b: &[u8]) -> u64 {
    if a == b {
        return 0;
    }
    a.as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .map(|(x, y)| (0..3).map(|c| x[c].abs_diff(y[c]) as u64).sum::<u64>())
        .sum()
}
#[derive(Serialize)]
struct Change {
    at_ns: u64,
    text_pixels: usize,
    first_pixel_ms: Option<f64>,
    exact_ms: Option<f64>,
    settled: bool,
}
impl Change {
    fn observe(&mut self, t: u64, quality: &Comparison) {
        let text = quality.text;
        if text.n == 0 {
            return;
        }
        let region = if quality.new_text.n == 0 {
            text
        } else {
            quality.new_text
        };
        if region.ssim() >= 0.9 {
            self.first_pixel_ms.get_or_insert(ms(t - self.at_ns));
        }
        if text.equal == text.n {
            self.exact_ms.get_or_insert(ms(t - self.at_ns));
        }
    }
}
#[derive(Serialize)]
pub struct Point {
    pub at_ns: u64,
    pub(crate) src_ns: u64,
    pub timeliness_ms: f64,
    frame: Option<Value>,
    text: Option<Value>,
    pub settled: bool,
    pub current_text_exactness: Option<f64>,
    pub current_text_ssim: Option<f64>,
    pub current_mse: f64,
    tile_staleness_ns_rle: Vec<(u32, u64)>,
    #[serde(skip)]
    changed: bool,
    matched_change: Option<usize>,
}

// A held image remains valid up to the next capture, including when the
// original capture predates the window. No match gives a bounded lower limit.
fn staleness(changes: &[Change], t: u64, matched: Option<usize>) -> u64 {
    match matched {
        Some(i) => changes
            .get(i + 1)
            .map_or(0, |next| (t - next.at_ns).min(WINDOW)),
        None => t.min(WINDOW),
    }
}

fn rgb_equal(a: &[u8], b: &[u8]) -> bool {
    a == b
        || a.as_chunks::<4>()
            .0
            .iter()
            .zip(b.as_chunks::<4>().0)
            .all(|(x, y)| x[..3] == y[..3])
}

pub struct Metrics {
    size: Size,
    history: VecDeque<Truth>,
    masks: Masks,
    first_capture: usize,
    preview: Vec<u8>,
    changes: Vec<Change>,
    pub points: Vec<Point>,
    settled: Quality,
}
impl Metrics {
    pub fn new(size: Size, spec: &Value) -> Self {
        Self {
            size,
            history: VecDeque::new(),
            masks: Masks::new(spec, size),
            first_capture: 0,
            preview: vec![],
            changes: vec![],
            points: vec![],
            settled: Quality::default(),
        }
    }
    pub fn capture(&mut self, t: u64, pixels: Arc<[u8]>) -> Result<()> {
        let mask = self.masks.next(self.size, &pixels)?;
        // Consume the mask for every recorded frame, even an alpha-only update.
        if self
            .history
            .back()
            .is_some_and(|f| f.change >= self.first_capture && rgb_equal(&f.pixels, &pixels))
        {
            return Ok(());
        }
        let text_pixels = self
            .size
            .tiles()
            .zip(&mask)
            .map(|((x, y, r, b), &m)| (r - x) * (b - y) * m as usize)
            .sum();
        let blocks = self
            .size
            .changed_blocks(&pixels, self.current().map(AsRef::as_ref), &mask);
        self.history.push_back(Truth {
            blocks,
            t,
            preview: self.size.preview(&pixels),
            pixels,
            mask,
            coarse: None,
            distance: None,
            quality: None,
            change: self.changes.len(),
        });
        self.changes.push(Change {
            at_ns: t,
            text_pixels,
            first_pixel_ms: None,
            exact_ms: None,
            settled: false,
        });
        Ok(())
    }
    // A trace may start after the first vsync. The canvas is black until then.
    pub fn blank(&mut self, pixels: Arc<[u8]>) {
        self.first_capture = 1;
        self.history.push_back(Truth {
            t: 0,
            preview: self.size.preview(&pixels),
            pixels,
            mask: vec![0; self.size.tiles().count()],
            blocks: vec![0; self.size.tiles().count()],
            coarse: None,
            distance: None,
            quality: None,
            change: 0,
        });
        self.changes.push(Change {
            at_ns: 0,
            text_pixels: 0,
            first_pixel_ms: None,
            exact_ms: None,
            settled: false,
        });
    }
    pub fn current(&self) -> Option<&Arc<[u8]>> {
        self.history.back().map(|f| &f.pixels)
    }
    fn align(&mut self, t: u64, display: &[u8], changed: bool) -> usize {
        let start = t.saturating_sub(WINDOW);
        // Include the held image at the left edge of the window.
        while self.history.get(1).is_some_and(|f| f.t <= start) {
            self.history.pop_front();
        }
        if changed || self.preview.is_empty() {
            self.preview = self.size.preview(display);
            for f in &mut self.history {
                f.distance = None;
                f.coarse = None;
                f.quality = None;
            }
        }
        let mut candidates: Vec<_> = self
            .history
            .iter_mut()
            .enumerate()
            .rev()
            .map(|(i, f)| {
                let d = *f.coarse.get_or_insert_with(|| {
                    f.preview
                        .iter()
                        .zip(&self.preview)
                        .map(|(a, b)| a.abs_diff(*b) as u64)
                        .sum::<u64>()
                });
                (d, i)
            })
            .collect();
        candidates.sort_by_key(|p| p.0);
        let mut best = (u64::MAX, 0);
        for (rank, (d, i)) in candidates.into_iter().enumerate() {
            if rank >= 3 && d != 0 {
                break;
            }
            let f = &mut self.history[i];
            let exact = *f.distance.get_or_insert_with(|| sad(&f.pixels, display));
            if exact < best.0 || (exact == best.0 && i > best.1) {
                best = (exact, i)
            }
            if exact == 0 {
                break;
            }
        }
        best.1
    }
    // A partially delivered canvas may contain tiles from several captures.
    // Reuse full comparisons where available and stop at the newest RGB match.
    fn tile_ages(&self, t: u64, display: &[u8]) -> Vec<(u32, u64)> {
        let mut ages: Vec<(u32, u64)> = vec![];
        for (tile, (x, y, r, b)) in self.size.tiles().enumerate() {
            let matched = self.history.iter().rev().find(|f| {
                if let Some(q) = &f.quality {
                    return q.matches[tile];
                }
                (y..b).all(|row| {
                    let span = (row * self.size.0 + x) * 4..(row * self.size.0 + r) * 4;
                    rgb_equal(&f.pixels[span.clone()], &display[span])
                })
            });
            let age = staleness(&self.changes, t, matched.map(|f| f.change));
            if let Some(run) = ages.last_mut()
                && run.1 == age
            {
                run.0 += 1
            } else {
                ages.push((1, age))
            }
        }
        ages
    }
    pub fn sample(&mut self, t: u64, display: &[u8], changed: bool) -> &Point {
        let index = self.align(t, display, changed);
        let last = self.history.len() - 1;
        let f = &mut self.history[index];
        let mut src = f.t.max(t.saturating_sub(WINDOW));
        let change = f.change;
        let aligned = f.quality(self.size, display);
        let exact = aligned.all.squared == 0;
        // A lossy presentation can be timely. Require the same confidence as
        // outage recovery. A non-exact best candidate pinned to the left edge
        // of a moving window may simply be the nearest remaining neighbour.
        // Never let a held display follow new similar captures as old ones expire.
        let matched_change = if exact {
            Some(change)
        } else if !changed {
            self.points
                .last()
                .and_then(|p| p.matched_change)
                .filter(|&i| staleness(&self.changes, t, Some(i)) < WINDOW)
        } else if aligned.all.ssim() >= MATCH_SSIM && (index == last || t - src < WINDOW) {
            Some(change)
        } else {
            None
        };
        if index == last && exact {
            src = t
        }
        self.changes[change].observe(t, aligned);
        let frame = aligned.all.report();
        let text = aligned.text.report();
        let f = &mut self.history[last];
        let current_change = &mut self.changes[f.change];
        let settled = t - f.t >= SETTLE;
        let now = f.quality(self.size, display);
        current_change.observe(t, now);
        if settled {
            current_change.settled = true;
            self.settled.add(now.text);
        }
        let (current_text, current_frame) = (now.text, now.all);
        let has_text = current_text.n > 0;
        self.points.push(Point {
            at_ns: t,
            src_ns: src,
            timeliness_ms: ms(staleness(&self.changes, t, matched_change)),
            matched_change,
            frame,
            text,
            settled,
            changed,
            current_text_exactness: has_text.then(|| current_text.exact()),
            current_text_ssim: has_text.then(|| current_text.ssim()),
            current_mse: current_frame.squared as f64 / (3 * current_frame.n) as f64,
            tile_staleness_ns_rle: self.tile_ages(t, display),
        });
        self.points.last().unwrap()
    }
    pub fn finish(&self, markers: &Value, duration: u64, end: u64, outages: &[Outage]) -> Value {
        let mut latency: Vec<_> = self.points.iter().map(|p| p.timeliness_ms).collect();
        latency.sort_by(f64::total_cmp);
        let mut freeze = vec![];
        let mut start = None;
        for p in &self.points {
            if p.timeliness_ms > 250. {
                start.get_or_insert(p.at_ns);
            } else if let Some(s) = start.take() {
                freeze.push([s, p.at_ns]);
            }
        }
        if let Some(s) = start
            && s < end
        {
            freeze.push([s, end])
        }
        let total: u64 = freeze.iter().map(|[a, b]| b - a).sum();
        let longest = freeze.iter().map(|[a, b]| b - a).max().unwrap_or_default();
        let recovery: Vec<_> = outages
            .iter()
            .filter(|o| o.start_ms * MS < end)
            .map(|o| {
                let from = o.end_ms * MS;
                let back = self.points.iter().find(|p| {
                    let ssim = p.frame.as_ref().and_then(|q| q["ssim"].as_f64());
                    p.at_ns >= from
                        && p.src_ns >= from
                        && p.timeliness_ms <= 250.
                        && ssim.is_some_and(|v| v >= MATCH_SSIM)
                });
                json!({
                    "start_ms": o.start_ms,
                    "end_ms": o.end_ms,
                    "recovery_ms": back.map(|p| ms(p.at_ns - from))
                })
            })
            .collect();

        let mut intervals = vec![];
        let mut active = None;
        for m in markers.as_array().unwrap() {
            if m["segment"].is_null()
                && !matches!(m["kind"].as_str(), Some("motion-start" | "motion-end"))
            {
                continue;
            }
            let t = m["t"]
                .as_u64()
                .or(m["at_ns"].as_u64())
                .unwrap()
                .min(duration);
            if let Some(s) = active.take()
                && s < t
            {
                intervals.push((s, t));
            }
            if m["kind"] == "motion-start"
                || matches!(m["segment"].as_str(), Some("scroll" | "video" | "typing"))
            {
                active = Some(t);
            }
        }
        if let Some(s) = active
            && s < duration
        {
            intervals.push((s, duration))
        }
        let (mut motion, mut frames, mut source_frames) = (0, 0, 0);
        let (mut delivered, mut opportunities) = (0, 0);
        let fraction = |n: usize, cap: usize| (cap > 0).then(|| n as f64 / cap as f64);
        let mut gaps = vec![];
        let mut segments = vec![];
        for (a, b) in intervals {
            let samples = self.points.iter().filter(|p| (a..b).contains(&p.at_ns));
            let times: Vec<_> = samples
                .clone()
                .filter(|p| p.changed)
                .map(|p| p.at_ns)
                .collect();
            let first = self
                .changes
                .partition_point(|c| c.at_ns < a)
                .max(self.first_capture);
            let limit = self.changes.partition_point(|c| c.at_ns < b);
            let captures = limit.saturating_sub(first);
            // A lone initial background (e.g. cursor metadata) is not motion.
            // Later single changes, such as an app switch, are real transitions.
            let cap = if limit > self.first_capture + 1 {
                captures.min(samples.clone().count())
            } else {
                0
            };
            let shown = samples
                .filter(|p| p.changed || p.at_ns == 0)
                .filter_map(|p| p.matched_change)
                .filter(|i| (first..limit).contains(i))
                .collect::<BTreeSet<_>>()
                .len()
                .min(cap);
            delivered += shown;
            opportunities += cap;
            motion += b - a;
            frames += times.len();
            source_frames += captures;
            gaps.extend(times.windows(2).map(|p| ms(p[1] - p[0])));
            segments.push(
                json!({"start_ns":a,"end_ns":b,"fps":times.len() as f64*SECOND as f64/(b-a) as f64,
                "source_frames":captures,"displayable_frames":cap,"delivered_frames":shown,
                "delivered_fraction":fraction(shown, cap)}),
            );
        }
        let jitter = (gaps.len() > 1).then(|| {
            let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
            (gaps.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / gaps.len() as f64).sqrt()
        });
        let fps = |n: usize| (motion > 0).then(|| n as f64 * SECOND as f64 / motion as f64);
        let mut missed = 0;
        let mut worst = None::<f64>;
        for (i, c) in self
            .changes
            .iter()
            .enumerate()
            .filter(|(_, c)| c.text_pixels > 0)
        {
            let delay = if let Some(d) = c.exact_ms {
                d
            } else if c.settled {
                missed += 1;
                ms(self.changes.get(i + 1).map_or(end, |next| next.at_ns) - c.at_ns)
            } else {
                continue;
            };
            worst = Some(worst.unwrap_or_default().max(delay));
        }
        json!({"p95_timeliness_ms":latency.get((latency.len()*95).div_ceil(100).saturating_sub(1)),
            "settled_text_exactness":(self.settled.n>0).then(||self.settled.exact()),"settled_text_pixels":self.settled.n,
            "time_to_exact_ms":worst,"unresolved_settles":missed,"changes":self.changes,
            "delivered_fraction":fraction(delivered, opportunities),"delivered_fps":fps(delivered),
            "motion_fps":fps(frames),"source_fps":fps(source_frames),"jitter_ms":jitter,"motion_segments":segments,
            "freezes":{"ranges_ns":freeze,"count":freeze.len(),"total_ms":ms(total),"longest_ms":ms(longest),"fraction":total as f64/end as f64},
            "outages":recovery})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stripes(level: u8) -> Vec<u8> {
        (0..64 * 64)
            .flat_map(|i| {
                if i % 4 < 2 {
                    [0, level, 250, 255]
                } else {
                    [192, 32, 0, 255]
                }
            })
            .collect()
    }
    fn fixture() -> Metrics {
        Metrics::new(Size(64, 64), &json!({}))
    }
    #[test]
    fn identical_rgb_and_single_pixel_error() {
        let a = stripes(4);
        let mut b = a.clone();
        b[3] = 0;
        let size = Size(64, 64);
        let mask = size.mask(&a);
        assert_eq!(mask, [1]);
        let same = measure(size, &a, &b, &mask, &[1]);
        for q in [same.all, same.text] {
            assert_eq!(q.ssim(), 1.);
            assert_eq!(q.psnr(), f64::INFINITY);
            assert_eq!(q.exact(), 1.);
            assert_eq!(q.report().unwrap()["psnr_db"], "inf");
        }
        b[1] += 1;
        let changed = measure(size, &a, &b, &mask, &[1]);
        assert_eq!(changed.text.exact(), 4095. / 4096.);
        assert_eq!(changed.all.squared, 1);
        assert!(changed.text.ssim() < 1.);
        let mut m = fixture();
        m.capture(0, a.into()).unwrap();
        m.sample(200 * MS, &b, true);
        assert_eq!(m.settled.exact(), 4095. / 4096.);
    }
    #[test]
    fn identity_on_vsync_and_held_idle() {
        let mut m = fixture();
        let mut a = vec![];
        for n in 0..=40 {
            let t = n * SECOND / 60;
            if n <= 6 {
                a = stripes(n as u8);
                m.capture(t, a.clone().into()).unwrap();
            }
            let p = m.sample(t, &a, n <= 6);
            assert_eq!(p.timeliness_ms, 0.);
            assert_eq!(p.tile_staleness_ns_rle, vec![(1, 0)]);
            assert_eq!(p.text.as_ref().unwrap()["ssim"], 1.);
        }
        let v = m.finish(&json!([]), SECOND, SECOND, &[]);
        assert_eq!(v["settled_text_exactness"], 1.);
        assert_eq!(v["p95_timeliness_ms"], 0.);
        assert_eq!(v["time_to_exact_ms"], 0.);
        assert_eq!(v["freezes"]["count"], 0);
    }
    #[test]
    fn known_delay_and_causal_alignment() {
        let mut m = fixture();
        for n in 0..20 {
            let t = n * 25 * MS;
            m.capture(t, stripes(n as u8).into()).unwrap();
            let p = m.sample(t, &stripes(n.saturating_sub(6) as u8), true);
            assert_eq!(p.src_ns, n.saturating_sub(6) * 25 * MS);
            assert_eq!(p.timeliness_ms, n.min(6).saturating_sub(1) as f64 * 25.);
            assert_eq!(p.frame.as_ref().unwrap()["exactness"], 1.);
        }
        // At 750 ms the first capture is out of scope.
        let p = m.sample(750 * MS, &stripes(0), true);
        assert_eq!(p.src_ns, 250 * MS);
        assert_eq!(p.timeliness_ms, 500.);
        assert_eq!(p.tile_staleness_ns_rle, [(1, WINDOW)]);
        assert_ne!(p.frame.as_ref().unwrap()["exactness"], 1.);
    }
    #[test]
    fn prefilter_ties_are_resolved_at_full_resolution() {
        let mut m = fixture();
        for n in 0..10 {
            let mut a = stripes(10);
            a[5] = n;
            m.capture(n as u64 * 20 * MS, a.into()).unwrap();
        }
        let mut b = stripes(10);
        b[5] = 2;
        let p = m.sample(180 * MS, &b, true);
        assert_eq!(p.src_ns, 40 * MS);
        assert_eq!(p.timeliness_ms, 120.);
    }
    #[test]
    fn changed_text_recovery_and_freeze_ranges() {
        let mut m = fixture();
        let a = stripes(1);
        m.capture(0, a.clone().into()).unwrap();
        m.sample(0, &a, true);
        let mut b = a.clone();
        for y in 0..8 {
            b[y * 256..y * 256 + 32].fill(255);
        }
        m.capture(100 * MS, b.clone().into()).unwrap();
        let p = m.sample(100 * MS, &a, false);
        assert!(p.current_text_ssim.unwrap() > 0.9);
        assert_eq!(m.changes[1].first_pixel_ms, None);
        assert_eq!(
            m.sample(300 * MS, &a, false).tile_staleness_ns_rle,
            [(1, 200 * MS)]
        );
        let mut approximate = b.clone();
        approximate[0] -= 1;
        assert_eq!(m.sample(360 * MS, &a, false).timeliness_ms, 260.);
        m.sample(400 * MS, &approximate, true);
        m.sample(450 * MS, &b, true);
        assert_eq!(m.changes[1].first_pixel_ms, Some(300.));
        assert_eq!(m.changes[1].exact_ms, Some(350.));
        let v = m.finish(
            &json!([]),
            SECOND,
            SECOND,
            &[Outage {
                start_ms: 100,
                end_ms: 350,
            }],
        );
        assert_eq!(v["outages"][0]["recovery_ms"], 100.);
        assert_eq!(v["freezes"]["count"], 1);
        assert_eq!(v["freezes"]["ranges_ns"], json!([[360 * MS, 400 * MS]]));
        assert_eq!(v["freezes"]["longest_ms"], 40.);
    }
    #[test]
    fn one_frame_behind_at_eight_hz() {
        let mut m = fixture();
        m.capture(0, stripes(0).into()).unwrap();
        for i in 1..=8 {
            let t = i * 125 * MS;
            m.capture(t, stripes(i as u8).into()).unwrap();
            let previous = stripes(i as u8 - 1);
            for offset in [0, 9 * MS, 117 * MS] {
                let p = m.sample(t + offset, &previous, offset == 0);
                assert_eq!(p.src_ns, t - 125 * MS);
                assert_eq!(p.timeliness_ms, ms(offset));
                assert_eq!(p.tile_staleness_ns_rle, [(1, offset)]);
            }
        }
    }
    #[test]
    fn current_at_one_hz_and_freeze_after_a_long_hold() {
        let mut m = fixture();
        for n in 0..180 {
            let t = n * SECOND / 60;
            let a = stripes((n / 60) as u8);
            if n % 60 == 0 {
                m.capture(t, a.clone().into()).unwrap();
            }
            let p = m.sample(t, &a, n % 60 == 0);
            assert_eq!(p.timeliness_ms, 0.);
            assert_eq!(p.tile_staleness_ns_rle, [(1, 0)]);
        }
        m.capture(3 * SECOND, stripes(3).into()).unwrap();
        for offset in [0, 250, 251, 499, 500, 700] {
            let p = m.sample(3 * SECOND + offset * MS, &stripes(2), false);
            assert_eq!(p.timeliness_ms, offset.min(500) as f64);
            assert_eq!(p.tile_staleness_ns_rle, [(1, offset.min(500) * MS)]);
        }
        let v = m.finish(&json!([]), 4 * SECOND, 4 * SECOND, &[]);
        assert_eq!(v["freezes"]["ranges_ns"], json!([[3251 * MS, 4 * SECOND]]));
    }
    #[test]
    fn held_lossy_display_cannot_follow_similar_new_captures() {
        let mut m = fixture();
        let mut lossy = stripes(20);
        lossy[1] += 1;
        m.capture(0, stripes(20).into()).unwrap();
        let p = m.sample(0, &lossy, true);
        assert_eq!(p.matched_change, Some(0));
        for n in 1..=7 {
            let t = n * 100 * MS;
            m.capture(t, stripes(20 + n as u8).into()).unwrap();
            let p = m.sample(t, &lossy, false);
            assert!(p.frame.as_ref().unwrap()["ssim"].as_f64().unwrap() > MATCH_SSIM);
            assert_eq!(p.timeliness_ms, ((n - 1) * 100).min(500) as f64);
        }
        let v = motion(&m);
        assert_eq!(v["motion_segments"][0]["delivered_frames"], 1);
        assert_eq!(v["freezes"]["ranges_ns"], json!([[400 * MS, SECOND]]));
    }
    #[test]
    fn tiles_have_independent_change_times() {
        let mut m = Metrics::new(Size(129, 1), &json!({}));
        let frame = |a, b, c| {
            [
                [a, 0, 0, 255].repeat(64),
                [b, 0, 0, 255].repeat(64),
                vec![c, 0, 0, 255],
            ]
            .concat()
        };
        m.capture(0, frame(1, 1, 1).into()).unwrap();
        m.capture(90 * MS, frame(2, 1, 1).into()).unwrap();
        m.capture(120 * MS, frame(2, 2, 1).into()).unwrap();
        m.capture(240 * MS, frame(3, 2, 2).into()).unwrap();
        // The mixed display aligns closely with the first frame.
        let p = m.sample(300 * MS, &frame(1, 1, 2), true);
        assert_eq!(p.timeliness_ms, 210.);
        assert_eq!(
            p.tile_staleness_ns_rle,
            [(1, 210 * MS), (1, 180 * MS), (1, 0)]
        );
        let p = m.sample(350 * MS, &frame(2, 1, 2), true);
        assert_eq!(
            p.tile_staleness_ns_rle,
            [(1, 110 * MS), (1, 230 * MS), (1, 0)]
        );
    }

    fn motion(m: &Metrics) -> Value {
        m.finish(
            &json!([{"kind":"motion-start","t":0},{"kind":"motion-end","t":SECOND}]),
            SECOND,
            SECOND,
            &[],
        )
    }
    fn evaluate(metrics: &Value, profile: &str) -> Value {
        crate::scoring::score(
            include_str!("../../profiles/gates.toml"),
            profile,
            metrics,
            0,
        )
        .unwrap()
    }
    #[test]
    fn perfect_typing_and_cursor_only() {
        let mut typing = fixture();
        let mut cursor = fixture();
        for n in 0..60 {
            let t = n * SECOND / 60;
            let i = n * 8 / 60;
            let changed = n == 0 || (n - 1) * 8 / 60 != i;
            let a = stripes(i as u8);
            if changed {
                typing.capture(t, a.clone().into()).unwrap();
            }
            typing.sample(t, &a, changed);
            if n == 0 {
                cursor.capture(t, a.into()).unwrap();
            }
            cursor.sample(t, &stripes(0), n == 0);
        }
        let v = motion(&typing);
        assert_eq!(v["delivered_fraction"], 1.);
        assert_eq!(v["delivered_fps"], 8.);
        assert_eq!(evaluate(&v, "wifi")["pass"], true);
        let v = motion(&cursor);
        assert!(v["delivered_fraction"].is_null());
        assert!(evaluate(&v, "wifi")["gates"]["delivered_fraction"]["pass"].is_null());
    }
    #[test]
    fn delivery_counts_distinct_captures_and_caps_at_vsyncs() {
        let mut m = fixture();
        for n in 0..8 {
            let t = n * 125 * MS;
            m.capture(t, stripes(n as u8).into()).unwrap();
            if n % 2 == 0 {
                m.sample(t, &stripes(n as u8), true);
            }
        }
        let v = motion(&m);
        assert_eq!(v["motion_segments"][0]["displayable_frames"], 4);
        assert_eq!(v["delivered_fraction"], 1.);

        let mut m = fixture();
        for n in 0..4 {
            m.capture(n * 100 * MS, stripes(n as u8).into()).unwrap();
        }
        // Duplicate and alpha-only captures, partial display, repeat and replay.
        let mut same = stripes(3);
        m.capture(310 * MS, same.clone().into()).unwrap();
        same[3] = 0;
        m.capture(320 * MS, same.into()).unwrap();
        for (n, level) in [0, 255, 1, 1, 0].into_iter().enumerate() {
            m.sample((330 + n as u64 * 10) * MS, &stripes(level), n != 3);
        }
        let v = motion(&m);
        assert_eq!(v["source_fps"], 4.);
        assert_eq!(v["motion_fps"], 4.);
        assert_eq!(v["delivered_fps"], 2.);
        assert_eq!(v["delivered_fraction"], 0.5);
    }
    #[test]
    fn delivery_thresholds() {
        for (profile, floor) in [
            ("lan", 0.9),
            ("wifi", 0.9),
            ("cell-good", 0.9),
            ("cell-choppy", 0.6),
        ] {
            let at = evaluate(&json!({"delivered_fraction":floor}), profile);
            assert_eq!(at["gates"]["delivered_fraction"]["pass"], true);
            let below = evaluate(&json!({"delivered_fraction":floor/2.}), profile);
            assert_eq!(below["gates"]["delivered_fraction"]["pass"], false);
            assert_eq!(below["score"][0], 0.5);
        }
        let severe = evaluate(&json!({"delivered_fraction":0.}), "cell-severe");
        assert!(severe["gates"]["delivered_fraction"]["pass"].is_null());
        assert_eq!(severe["pass"], true);
    }
    #[test]
    fn motion_counts_only_presentations_and_captures_in_the_same_segment() {
        let mut m = fixture();
        for n in 0..10 {
            let t = n * 100 * MS;
            if n == 0 || n >= 4 {
                m.capture(t, stripes(n as u8).into()).unwrap();
            }
            let level = match n {
                0..=3 => 0,
                4..=7 => n - 1,
                _ => n,
            };
            m.sample(t, &stripes(level as u8), n == 0 || n >= 4);
        }
        let markers = json!([
            {"kind":"motion-start","t":0},
            {"kind":"motion-end","t":400 * MS},
            {"kind":"motion-start","t":400 * MS},
            {"kind":"motion-end","t":700 * MS},
            {"kind":"motion-start","t":700 * MS}
        ]);
        let v = m.finish(&markers, SECOND, SECOND, &[]);
        let segments = &v["motion_segments"];
        assert!(segments[0]["delivered_fraction"].is_null());
        assert_eq!(segments[1]["delivered_frames"], 2);
        assert_eq!(segments[2]["delivered_frames"], 2);
        assert_eq!(v["delivered_fraction"], 4. / 6.);
    }

    #[test]
    fn corpus_identity_when_present() {
        use crate::source::Playback;
        for name in ["typing", "cursor-only"] {
            let path = format!("../corpus/{name}-1280x800@1");
            if !std::path::Path::new(&path).is_dir() {
                continue;
            }
            let mut input = Playback::open(&format!("trace:{path}"), 30000, 1).unwrap();
            let mut m = Metrics::new(Size(1280, 800), &input.spec());
            for n in 0..=1830 {
                let t = n * SECOND / 60;
                let mut changed = false;
                while input.next() <= t {
                    let image = input.capture().unwrap();
                    if !image.dirty.is_empty() {
                        m.capture(image.captured, image.pixels).unwrap();
                        changed = true;
                    }
                }
                let display = m.current().unwrap().clone();
                let point = m.sample(t, &display, changed);
                assert_eq!(point.timeliness_ms, 0.);
                assert_eq!(point.tile_staleness_ns_rle, [(260, 0)]);
            }
            let v = m.finish(&input.markers(), 30 * SECOND, 30500 * MS, &[]);
            let e = evaluate(&v, "wifi");
            assert_eq!(e["pass"], true);
            assert_eq!(v["settled_text_exactness"], 1.);
            assert_eq!(v["time_to_exact_ms"], 0.);
            assert_eq!(v["freezes"]["count"], 0);
            if name == "typing" {
                assert_eq!(v["delivered_fraction"], 1.);
                assert_eq!(v["motion_segments"][0]["delivered_frames"], 240);
            } else {
                assert!(v["delivered_fraction"].is_null());
                assert!(e["gates"]["delivered_fraction"]["pass"].is_null());
            }
        }
    }
}
