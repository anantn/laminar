//! Exact text over moving video. The host finds small shapes of ink on a
//! flat background, uploads each distinct shape once, leaves the shapes
//! the viewer already holds out of the exact text patch, and sends where
//! they go. The viewer paints them over the decoded picture. The search
//! runs beside the encoder, which codes the words anyway.
//!
//! The atlas uploads and the placement delta travel inside the ordered
//! movie transaction, so its cumulative ACK certifies both. A cut resets
//! both ends. Placements belong to the picture they came with: the viewer
//! keeps, per tile, the placements of the picture that tile was taken from.
use crate::api::Result;
use crate::canvas::{Grid, SIDE, short, take, word};
use crate::crew::Crew;
use crate::video::selected;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::sync::OnceLock;

const ATLAS: usize = 32 << 20;
const ENTRIES: usize = 65535;
const BLOCK: usize = 2 << 20;
/// More shapes than this and the search takes longer than the encoder: 17 ms
/// for 32,000 on an M4 Max. A terminal full of text at 1080p has 16,000.
const MOST: usize = 20_000;
type Pixel = [u8; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}
impl Rect {
    fn read(self, g: Grid, p: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.w * self.h * 4);
        for y in self.y..self.y + self.h {
            let a = 4 * (y * g.w + self.x);
            out.extend_from_slice(&p[a..a + 4 * self.w]);
        }
        out
    }
}

fn scale(g: Grid) -> usize {
    if g.h > 1440 { 2 } else { 1 }
}

fn tiles_of(g: Grid, r: Rect) -> impl Iterator<Item = usize> {
    let cols = g.w.div_ceil(SIDE);
    (r.y / SIDE..=(r.y + r.h - 1) / SIDE)
        .flat_map(move |j| (r.x / SIDE..=(r.x + r.w - 1) / SIDE).map(move |i| j * cols + i))
}

type Bits = Box<[u64; SIDE]>;

// A tile of text on a plain background: one colour covers at least 60% of
// it, and its ink is every other pixel. Sixteen samples turn away a photo
// or a game first, so most of their tiles cost almost nothing.
fn classify(g: Grid, p: &[Pixel], i: usize) -> Option<([Pixel; 2], Bits)> {
    let (x, y, w, h) = g.rect(i);
    let samples: [Pixel; 16] = std::array::from_fn(|n| {
        p[(y + (2 * (n / 4) + 1) * h / 8) * g.w + x + (2 * (n % 4) + 1) * w / 8]
    });
    let count = |c: &Pixel| samples.iter().filter(|&d| d == c).count();
    let first = *samples.iter().max_by_key(|c| count(c))?;
    // No second colour is more frequent than the first, so this can't become the 6 below.
    // Nearly every tile of a game or a film ends here, before its edges are read.
    if count(&first) < 3 {
        return None;
    }
    // Striped, tinted or highlighted rows: a band of a second flat colour
    // across the whole tile is background too. Rows whose two outer
    // pixels match, where text rarely reaches, find it; the flat shapes of a
    // drawn scene seldom span a tile edge to edge.
    let second = {
        let mut seen: [(Pixel, usize); 4] = [([0; 4], 0); 4];
        for j in 0..h {
            let row = (y + j) * g.w + x;
            let c = p[row];
            if c == first || c != p[row + w - 1] {
                continue;
            }
            if let Some(slot) = seen.iter_mut().find(|(d, n)| *n == 0 || *d == c) {
                *slot = (c, slot.1 + 1);
            }
        }
        let (c, n) = seen.into_iter().max_by_key(|s| s.1).unwrap_or_default();
        if n * 8 >= h { c } else { first }
    };
    if count(&first) + if second == first { 0 } else { count(&second) } < 6 {
        return None;
    }
    let mut bits: Bits = Box::new([0; SIDE]);
    let mut plain = 0;
    let (one, two) = (u32::from_ne_bytes(first), u32::from_ne_bytes(second));
    // A picture gives itself away within a few rows: stop once the rows
    // still to come could not bring the tile up to its plain share.
    for (j, m) in bits.iter_mut().enumerate().take(h) {
        // The whole row at once, and first whether it's bare: a dot at a time took
        // a sixth of the host's work beside a film.
        let row = &p[(y + j) * g.w + x..][..w];
        if row.iter().fold(0, |a, &c| a | (u32::from_ne_bytes(c) ^ one)) == 0 {
            plain += w;
            continue;
        }
        let mut ink = [0u8; SIDE];
        for (i, &c) in ink.iter_mut().zip(row) {
            let c = u32::from_ne_bytes(c);
            *i = u8::from(c != one) & u8::from(c != two);
        }
        for (k, eight) in ink.as_chunks::<8>().0.iter().enumerate() {
            *m |= (u64::from_le_bytes(*eight).wrapping_mul(0x0102_0408_1020_4080) >> 56) << (8 * k);
        }
        plain += w - m.count_ones() as usize;
        if (plain + (h - j - 1) * w) * 5 < w * h * 3 {
            return None;
        }
    }
    (plain * 5 >= w * h * 3).then_some(([first, second], bits))
}

// Only the candidate tiles are looked at, a row of tiles per thread.
// Components touching the screen edge are clipped glyphs and stay in the
// video. Returns each text tile's background and the shapes.
fn extract(
    g: Grid,
    pixels: &[u8],
    candidates: &[u8],
    crew: &mut Crew,
) -> (Vec<Option<[Pixel; 2]>>, Vec<Rect>) {
    let p = pixels.as_chunks::<4>().0;
    let cols = g.w.div_ceil(SIDE);
    let found: Vec<OnceLock<Vec<(usize, [Pixel; 2], Bits)>>> =
        (0..g.h.div_ceil(SIDE)).map(|_| OnceLock::new()).collect();
    crew.run(found.len(), &|row| {
        let tiles = row * cols..(row * cols + cols).min(g.len());
        let text = tiles.filter(|&i| selected(candidates, i));
        let _ = found[row].set(
            text.filter_map(|i| classify(g, p, i).map(|(c, b)| (i, c, b)))
                .collect(),
        );
    });
    let mut backgrounds = vec![None; g.len()];
    let mut ink: Vec<Option<Bits>> = (0..g.len()).map(|_| None).collect();
    for (i, colour, bits) in found
        .into_iter()
        .flat_map(|f| f.into_inner().unwrap_or_default())
    {
        backgrounds[i] = Some(colour);
        ink[i] = Some(bits);
    }
    // Runs of ink along each row, joined to the runs they touch in the row
    // above: a blob costs its runs, not its pixels.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut starts = Vec::with_capacity(g.h + 1);
    let inked: Vec<Vec<_>> = ink.chunks(cols).map(|row| row.iter().enumerate().filter_map(|(i, bits)| Some((i, bits.as_ref()?))).collect()).collect();
    for y in 0..g.h {
        starts.push(runs.len());
        for &(column, bits) in &inked[y / SIDE] {
            let mut m = bits[y % SIDE];
            while m != 0 {
                let a = m.trailing_zeros() as usize;
                let b = a + (m >> a).trailing_ones() as usize;
                m = if b >= SIDE { 0 } else { m & !((1 << b) - 1) };
                let (a, b) = (column * SIDE + a, column * SIDE + b);
                let fresh = runs.len() == starts[y];
                match runs.last_mut() {
                    Some(last) if !fresh && last.1 == a => last.1 = b,
                    _ => runs.push((a, b)),
                }
            }
        }
    }
    starts.push(runs.len());
    let mut parent: Vec<usize> = (0..runs.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for y in 1..g.h {
        let mut j = starts[y - 1];
        for c in starts[y]..starts[y + 1] {
            let (a, b) = runs[c];
            while j < starts[y] && runs[j].1 < a {
                j += 1;
            }
            let mut k = j;
            while k < starts[y] && runs[k].0 <= b {
                let (x, z) = (root(&mut parent, k), root(&mut parent, c));
                parent[x.max(z)] = x.min(z);
                k += 1;
            }
        }
    }
    let mut bounds = vec![(usize::MAX, 0, usize::MAX, 0); runs.len()];
    for y in 0..g.h {
        for c in starts[y]..starts[y + 1] {
            let r = root(&mut parent, c);
            let e = &mut bounds[r];
            *e = (
                e.0.min(runs[c].0),
                e.1.max(runs[c].1),
                e.2.min(y),
                e.3.max(y + 1),
            );
        }
    }
    let s = scale(g);
    let mut boxes = Vec::new();
    for (r, &(left, right, top, bottom)) in bounds.iter().enumerate() {
        if parent[r] != r {
            continue;
        }
        let (w, h) = (right - left, bottom - top);
        let edge = left == 0 || top == 0 || right == g.w || bottom == g.h;
        if !edge && h <= 48 * s && w <= 160 * s && w * h >= 4 * s * s {
            boxes.push(Rect {
                x: left,
                y: top,
                w,
                h,
            });
        }
    }
    (backgrounds, boxes)
}

// Sweep left to right. Nearby ink on the same rows belongs to one
// baseline band. Allow a small vertical gap for dots and accents, but
// forget rows across column gutters.
fn lines(mut boxes: Vec<Rect>, height: usize, s: usize) -> Vec<Vec<Rect>> {
    boxes.sort_unstable_by_key(|r| (r.x, r.y));
    let mut rows: Vec<Option<(usize, usize)>> = vec![None; height];
    let mut bands: Vec<Vec<Rect>> = Vec::new();
    for r in boxes {
        let top = r.y.saturating_sub(3 * s);
        let bottom = (r.y + r.h + 3 * s).min(height);
        let band = rows[top..bottom]
            .iter()
            .flatten()
            .filter(|&&(right, _)| r.x <= right + 32 * s)
            .max_by_key(|&&(right, _)| right)
            .map_or_else(
                || {
                    bands.push(Vec::new());
                    bands.len() - 1
                },
                |&(_, i)| i,
            );
        bands[band].push(r);
        for row in &mut rows[r.y..r.y + r.h] {
            if row.is_none_or(|(right, _)| right <= r.x + r.w) {
                *row = Some((r.x + r.w, band));
            }
        }
    }
    bands.sort_unstable_by_key(|line| (line.iter().map(|r| r.y).min(), line[0].x));
    bands
}

// Words: split a band where the gap exceeds 0.6 of its median height.
fn runs(line: &[Rect]) -> impl Iterator<Item = &[Rect]> {
    let mut heights: Vec<_> = line.iter().map(|r| r.h).collect();
    let median = *heights.select_nth_unstable(line.len() / 2).1;
    let mut start = 0;
    std::iter::from_fn(move || {
        let first = line.get(start)?;
        let mut right = first.x + first.w;
        let mut end = start + 1;
        while end < line.len() && line[end].x.saturating_sub(right) * 5 < median * 3 {
            right = right.max(line[end].x + line[end].w);
            end += 1;
        }
        let run = &line[start..end];
        start = end;
        Some(run)
    })
}

#[derive(Hash, Eq, PartialEq)]
struct Patch {
    w: usize,
    pixels: Vec<u8>,
}
impl Patch {
    fn height(&self) -> usize {
        self.pixels.len() / (4 * self.w)
    }
}

// Raster order. A dictionary key is the dimensions and every source byte.
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Debug)]
struct Place {
    y: u16,
    x: u16,
    id: u16,
}
type Layer = BTreeSet<Place>;

// Vote from the first occurrence of each shape. The vote only affects
// compression; the set difference corrects every prediction error.
fn translation(old: &Layer, new: &Layer) -> (i16, i16) {
    let mut first = HashMap::new();
    for p in old {
        first.entry(p.id).or_insert(p);
    }
    let mut votes = HashMap::<_, usize>::new();
    let (mut shift, mut best) = ((0, 0), 0);
    for p in new {
        if let Some(q) = first.remove(&p.id) {
            let d = (p.x.wrapping_sub(q.x) as i16, p.y.wrapping_sub(q.y) as i16);
            let n = votes.entry(d).or_default();
            *n += 1;
            if *n > best {
                best = *n;
                shift = d;
            }
        }
    }
    shift
}
fn shifted(old: &Layer, dx: i16, dy: i16, height: usize) -> Layer {
    old.iter()
        .filter_map(|p| {
            let x = p.x.checked_add_signed(dx)?;
            let y = p.y.checked_add_signed(dy)?;
            (usize::from(y) < height).then_some(Place { x, y, ..*p })
        })
        .collect()
}

// A translated placement needs no record. When most placements vanish,
// shift them offscreen instead of listing every removal.
fn delta(base: u32, old: &Layer, new: &Layer, h: usize) -> Result<Vec<u8>> {
    let (dx, dy) = if new.len() * 2 < old.len() && h <= i16::MAX as usize {
        (0, -(h as i16))
    } else {
        translation(old, new)
    };
    let predicted = shifted(old, dx, dy, h);
    let mut raw = base.to_le_bytes().to_vec();
    raw.extend(dx.to_le_bytes());
    raw.extend(dy.to_le_bytes());
    raw.extend((predicted.difference(new).count() as u16).to_le_bytes());
    for (i, p) in predicted.iter().enumerate() {
        if !new.contains(p) {
            raw.extend((i as u16).to_le_bytes());
        }
    }
    let mut last = 0;
    for p in new.difference(&predicted) {
        raw.extend((p.y - last).to_le_bytes());
        raw.extend(p.x.to_le_bytes());
        raw.extend(p.id.to_le_bytes());
        last = p.y;
    }
    zstd::bulk::compress(&raw, 1).map_err(|_| -2)
}

struct UploadRun {
    focus: bool,
    started_line: bool,
    needs: Vec<usize>,
}

#[derive(Default)]
pub struct Host {
    atlas: HashMap<Patch, (u16, u32)>,
    bytes: usize,
    layer: Layer,
    credit: usize,
    /// Shapes in the last picture. Only a shape seen twice is sent: one
    /// that never comes back, as in a game, would be wasted.
    seen: HashSet<u64>,
    /// The last picture had text that the viewer holds or could be sent.
    pub text: bool,
    /// The last picture had too many shapes to look for.
    full: bool,
    /// A failure to pack new shapes has been logged.
    failed: bool,
    /// Send a shape the first time it is seen (tests).
    eager: bool,
}
type Shape = (u64, std::result::Result<(u16, u32), Patch>);
/// Finds the text of a picture, beside the encoder.
pub type Find<'a> = dyn Fn(&mut Crew) -> Result<Update> + Sync + 'a;
pub struct Update {
    /// Rows of held words, as (byte offset, pixels, fill).
    erase: Vec<(usize, usize, Pixel)>,
    layer: Layer,
    /// Shapes the viewer lacks, most wanted first.
    wanted: Vec<Patch>,
    diff: Vec<u8>,
    seen: HashSet<u64>,
    full: bool,
}
impl Update {
    /// The picture as the viewer sees it under the words it paints (tests).
    #[cfg(test)]
    fn input(&self, latest: &[u8]) -> Vec<u8> {
        let mut video = latest.to_vec();
        for &(a, n, colour) in &self.erase {
            for px in video[a..a + 4 * n].chunks_exact_mut(4) {
                px.copy_from_slice(&colour);
            }
        }
        video
    }
    /// Rows of held words, which the exact text patch sends as their fill.
    pub fn rows(&self) -> &[(usize, usize, Pixel)] {
        &self.erase
    }
}
impl Host {
    #[cfg(test)]
    pub fn sent(&self) -> bool {
        !self.atlas.is_empty()
    }
    /// A cut invalidates the viewer's atlas and placements.
    pub fn reset(&mut self) {
        *self = Self {
            credit: self.credit,
            seen: std::mem::take(&mut self.seen),
            eager: self.eager,
            ..Default::default()
        };
    }

    /// A picture goes without a section, which leaves the viewer no placements.
    pub fn skip(&mut self) {
        self.layer.clear();
        self.text = false;
    }

    /// `candidates` are the tiles this picture may replace at the viewer.
    /// Shapes the viewer holds are left out of the exact text patch, a whole
    /// word at a time. Uploads are chosen later, from what the picture left.
    pub fn prepare(
        &self,
        g: Grid,
        latest: &[u8],
        candidates: &[u8],
        acked: u32,
        center: (usize, usize),
        crew: &mut Crew,
    ) -> Result<Update> {
        let (bg, mut boxes) = extract(g, latest, candidates, crew);
        // Too full: its words stay in the video and the exact text patch.
        // Not on and off again while a page near the limit scrolls.
        let full = boxes.len() > if self.full { MOST * 3 / 4 } else { MOST };
        if full {
            boxes.clear();
        }
        let mut erase = Vec::new();
        let mut layer = Layer::new();
        let mut missing = HashMap::new();
        let mut queue = Vec::new();
        let mut seen = HashSet::new();
        let mut area = 0;
        let lines = lines(boxes, g.h, scale(g));
        let mut shapes = self.look_up(g, latest, &lines, crew).into_iter();
        'lines: for line in &lines {
            let first = queue.len();
            let mut started = false;
            for run in runs(line) {
                area += run.iter().map(|r| r.w * r.h).sum::<usize>();
                if area > g.w * g.h || layer.len() + run.len() > ENTRIES {
                    break 'lines;
                }
                let mut ready = Vec::new();
                let mut needs = Vec::new();
                for (r, (hash, shape)) in run.iter().zip(&mut shapes) {
                    seen.insert(hash);
                    match shape {
                        Ok((id, generation)) => {
                            started = true;
                            if generation <= acked {
                                ready.push(Place {
                                    y: r.y as u16,
                                    x: r.x as u16,
                                    id,
                                });
                            }
                        }
                        Err(patch) if self.seen.contains(&hash) || self.eager => {
                            let next = missing.len();
                            needs.push(*missing.entry(patch).or_insert(next));
                        }
                        // Its word stays in the video for now.
                        Err(_) => needs.push(usize::MAX),
                    }
                }
                if !needs.is_empty() {
                    needs.sort_unstable();
                    needs.dedup();
                    let focus = run.iter().any(|r| {
                        center.0.abs_diff(center.0.clamp(r.x, r.x + r.w)) <= SIDE / 2
                            && center.1.abs_diff(center.1.clamp(r.y, r.y + r.h)) <= SIDE / 2
                    });
                    queue.push(UploadRun {
                        focus,
                        started_line: false,
                        needs,
                    });
                }
                // Never half a word: it stays in the video until every
                // shape in it has been acknowledged.
                if ready.len() != run.len() {
                    continue;
                }
                layer.extend(ready);
                for r in run {
                    // The viewer paints the exact shape over it, so the
                    // colour only has to suit the encoder: the tile's
                    // background, or a stripe's where the row has it on
                    // both sides of the shape.
                    let pair = tiles_of(g, *r).find_map(|i| bg[i]).unwrap_or_default();
                    for y in r.y..r.y + r.h {
                        let a = 4 * (y * g.w + r.x);
                        let b = a + 4 * r.w;
                        let left: Pixel = latest[a - 4..a].try_into().unwrap();
                        let right = latest.get(b..b + 4).and_then(|c| c.try_into().ok());
                        let colour =
                            if left != pair[0] && pair.contains(&left) && right == Some(left) {
                                left
                            } else {
                                pair[0]
                            };
                        erase.push((a, r.w, colour));
                    }
                }
            }
            if started {
                for run in &mut queue[first..] {
                    run.started_line = true;
                }
            }
        }
        // Focused words first, then the cheapest, preferring lines already
        // in progress, then reading order.
        queue.sort_by_key(|run| (!run.focus, run.needs.len(), !run.started_line));
        let mut patches: Vec<Option<Patch>> = Vec::new();
        patches.resize_with(missing.len(), || None);
        for (patch, index) in missing {
            patches[index] = Some(patch);
        }
        let wanted = queue
            .into_iter()
            .flat_map(|run| run.needs)
            .filter_map(|index| patches.get_mut(index)?.take())
            .collect();
        let diff = delta(0, &self.layer, &layer, g.h)?;
        Ok(Update {
            erase,
            layer,
            wanted,
            diff,
            seen,
            full,
        })
    }

    /// Every shape's hash and what the viewer holds of it, or its pixels.
    /// Stops where `prepare` does, at a screen's worth of pixels.
    fn look_up(&self, g: Grid, latest: &[u8], lines: &[Vec<Rect>], crew: &mut Crew) -> Vec<Shape> {
        let mut area = 0;
        let boxes: Vec<&Rect> = lines
            .iter()
            .flatten()
            .take_while(|r| {
                let fits = area <= g.w * g.h;
                area += r.w * r.h;
                fits
            })
            .collect();
        let parts: Vec<&[&Rect]> = boxes.chunks(256).collect();
        let found: Vec<OnceLock<Vec<Shape>>> = parts.iter().map(|_| OnceLock::new()).collect();
        crew.run(parts.len(), &|n| {
            let _ = found[n].set(
                parts[n]
                    .iter()
                    .map(|r| {
                        let patch = Patch {
                            w: r.w,
                            pixels: r.read(g, latest),
                        };
                        let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one(&patch);
                        (hash, self.atlas.get(&patch).copied().ok_or(patch))
                    })
                    .collect(),
            );
        });
        found
            .into_iter()
            .flat_map(|f| f.into_inner().unwrap_or_default())
            .collect()
    }

    /// Commit only after the encoder produced the picture. The section is
    /// a length, the compressed uploads and the placement delta, or nothing
    /// when no text is held or sent. `earn` is
    /// this picture's part of the link for uploads, banked up to `cap`;
    /// the delta is always sent. Returns the bytes written.
    pub fn append(
        &mut self,
        out: &mut Vec<u8>,
        mut update: Update,
        generation: u32,
        earn: usize,
        cap: usize,
    ) -> usize {
        self.credit = (self.credit + earn).min(cap);
        self.full = update.full;
        self.text = !update.wanted.is_empty() || !update.layer.is_empty();
        let available = self.credit.saturating_sub(update.diff.len() + 8);
        let mut raw = Vec::new();
        let mut ends = Vec::new();
        for patch in &update.wanted {
            if self.atlas.len() + ends.len() >= ENTRIES || raw.len() >= available * 16 {
                break;
            }
            if raw.len() + 4 + patch.pixels.len() <= BLOCK.min(ATLAS - self.bytes) {
                raw.extend((patch.w as u16).to_le_bytes());
                raw.extend((patch.height() as u16).to_le_bytes());
                raw.extend(&patch.pixels);
                ends.push(raw.len());
            }
        }
        // Charge compressed bytes, never the raw estimate.
        let pack = |mut ends: Vec<usize>| -> Result<_> {
            while let Some(&end) = ends.last() {
                let data = zstd::bulk::compress(&raw[..end], 1).map_err(|_| -2)?;
                if data.len() <= available {
                    return Ok((data, unpack(&raw[..end])?));
                }
                ends.truncate(ends.len() * available / data.len());
            }
            Ok(Default::default())
        };
        // Only new shapes can fail. The placements must go: the exact text
        // beside the picture already leaves their words out.
        let (packed, uploads) = pack(ends).unwrap_or_else(|e| {
            if !std::mem::replace(&mut self.failed, true) {
                crate::diag::line(&format!("glyphs: a picture went without its new shapes ({e})"));
            }
            Default::default()
        });
        self.seen = std::mem::take(&mut update.seen);
        // Nothing held before or now, and nothing to send: no section at all,
        // so the picture is exactly the one a viewer without glyphs gets.
        if uploads.is_empty() && update.layer.is_empty() && self.layer.is_empty() {
            return 0;
        }
        // The delta names its own generation's predecessor implicitly:
        // movie transactions are ordered, and a cut resets both ends.
        let start = out.len();
        out.extend(0u32.to_le_bytes());
        out.extend((packed.len() as u32).to_le_bytes());
        out.extend(&packed);
        out.append(&mut update.diff);
        let n = out.len() - start;
        out[start..start + 4].copy_from_slice(&((n - 4) as u32).to_le_bytes());
        self.credit = self.credit.saturating_sub(n);
        for patch in uploads {
            let id = self.atlas.len() as u16;
            self.bytes += patch.pixels.len();
            self.atlas.insert(patch, (id, generation));
        }
        self.layer = update.layer;
        n
    }
}

fn unpack(mut raw: &[u8]) -> Result<Vec<Patch>> {
    let mut patches = Vec::new();
    while !raw.is_empty() {
        let w = short(&mut raw)?;
        let h = short(&mut raw)?;
        if w == 0 || h == 0 || h > 48 * 4 || w > 160 * 4 || patches.len() >= ENTRIES {
            return Err(-1);
        }
        patches.push(Patch {
            w,
            pixels: take(&mut raw, w * h * 4)?.to_vec(),
        });
    }
    Ok(patches)
}

#[derive(Default)]
pub struct Viewer {
    atlas: Vec<Patch>,
    bytes: usize,
    layer: Layer,
    // Placements of the picture each tile was last taken from.
    tiles: Vec<Vec<Place>>,
}
impl Viewer {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Validate a movie's section without changing anything.
    pub fn parse(&self, g: Grid, mut data: &[u8]) -> Result<Parsed> {
        let n = word(&mut data)? as usize;
        let packed = take(&mut data, n)?;
        let uploads = if n == 0 {
            Vec::new()
        } else {
            unpack(&zstd::bulk::decompress(packed, BLOCK).map_err(|_| -2)?)?
        };
        let bytes = uploads.iter().map(|p| p.pixels.len()).sum::<usize>();
        if self.bytes + bytes > ATLAS || self.atlas.len() + uploads.len() > ENTRIES {
            return Err(-1);
        }
        let raw = zstd::bulk::decompress(data, BLOCK).map_err(|_| -2)?;
        let mut b = &raw[..];
        if word(&mut b)? != 0 {
            return Err(-1);
        }
        let dx = short(&mut b)? as i16;
        let dy = short(&mut b)? as i16;
        let predicted = shifted(&self.layer, dx, dy, g.h);
        let mut layer = predicted.clone();
        let ordered: Vec<_> = predicted.iter().collect();
        for _ in 0..short(&mut b)? {
            if !layer.remove(*ordered.get(short(&mut b)?).ok_or(-1)?) {
                return Err(-1);
            }
        }
        let mut y = 0u16;
        while !b.is_empty() {
            y = y.checked_add(short(&mut b)? as u16).ok_or(-1)?;
            let p = Place {
                y,
                x: short(&mut b)? as u16,
                id: short(&mut b)? as u16,
            };
            if layer.len() >= ENTRIES || !layer.insert(p) {
                return Err(-1);
            }
        }
        let mut area = 0;
        for p in &layer {
            // Uploads in this same transaction are never placed.
            let patch = self.atlas.get(p.id as usize).ok_or(-1)?;
            area += patch.pixels.len() / 4;
            if p.x as usize + patch.w > g.w
                || p.y as usize + patch.height() > g.h
                || area > g.w * g.h
            {
                return Err(-1);
            }
        }
        Ok(Parsed { uploads, layer })
    }

    /// Commit with the picture: tiles in `map` take this picture's placements.
    pub fn commit(&mut self, g: Grid, parsed: Parsed, map: &[u8]) {
        self.tiles.resize(g.len(), Vec::new());
        for (i, tile) in self.tiles.iter_mut().enumerate() {
            if selected(map, i) {
                tile.clear();
            }
        }
        for p in &parsed.layer {
            let patch = &self.atlas[p.id as usize];
            let r = Rect {
                x: p.x as usize,
                y: p.y as usize,
                w: patch.w,
                h: patch.height(),
            };
            for i in tiles_of(g, r) {
                if selected(map, i) {
                    self.tiles[i].push(*p);
                }
            }
        }
        self.bytes += parsed.uploads.iter().map(|p| p.pixels.len()).sum::<usize>();
        self.atlas.extend(parsed.uploads);
        self.layer = parsed.layer;
    }

    /// Paint tile `i`'s placements, clipped to the tile, into a canvas-sized
    /// BGRA buffer with rows `stride` bytes apart.
    pub fn paint(&self, g: Grid, i: usize, out: &mut [u8], stride: usize) {
        let Some(places) = self.tiles.get(i) else {
            return;
        };
        let (tx, ty, tw, th) = g.rect(i);
        for p in places {
            let patch = &self.atlas[p.id as usize];
            let (px, py) = (p.x as usize, p.y as usize);
            let x0 = px.max(tx);
            let x1 = (px + patch.w).min(tx + tw);
            if x1 <= x0 {
                continue;
            }
            for y in py.max(ty)..(py + patch.height()).min(ty + th) {
                let src = 4 * ((y - py) * patch.w + x0 - px);
                let dst = y * stride + 4 * x0;
                out[dst..dst + 4 * (x1 - x0)]
                    .copy_from_slice(&patch.pixels[src..src + 4 * (x1 - x0)]);
            }
        }
    }

    pub fn has(&self, i: usize) -> bool {
        self.tiles.get(i).is_some_and(|t| !t.is_empty())
    }
}
/// A picture without a section has no placements and no uploads.
#[derive(Default)]
pub struct Parsed {
    uploads: Vec<Patch>,
    layer: Layer,
}

#[cfg(test)]
mod tests {
    use super::*;

    const BG: [u8; 4] = [34, 22, 11, 255];
    const G: Grid = Grid { w: 128, h: 96 };

    fn text(shapes: &[(usize, usize, u8)]) -> Vec<u8> {
        let mut p = BG.repeat(G.w * G.h);
        for &(x, y, value) in shapes {
            for row in y..y + 10 {
                let a = 4 * (row * G.w + x);
                p[a..a + 12].copy_from_slice(&[value, 0, 0, 255].repeat(3));
            }
        }
        p
    }
    const ALL: [u8; 1] = [0xff];

    fn eager() -> Host {
        Host {
            eager: true,
            ..Default::default()
        }
    }

    #[test]
    fn text_on_striped_rows_is_ink_on_either_stripe() {
        let mut p = text(&[(20, 4, 1), (40, 24, 2)]);
        // Rows 20..40 are a second background, under the second shape.
        for y in 20..40 {
            for x in 0..G.w {
                let a = 4 * (y * G.w + x);
                if p[a..a + 4] == BG {
                    p[a..a + 4].copy_from_slice(&[230, 230, 240, 255]);
                }
            }
        }
        let (_, boxes) = extract(G, &p, &ALL, &mut Crew::default());
        assert_eq!(boxes.len(), 2, "{boxes:?}");
    }

    #[test]
    fn a_page_too_full_of_shapes_stays_in_the_video() {
        let g = Grid { w: 1920, h: 1080 };
        let page = |n: usize| {
            let mut p = BG.repeat(g.w * g.h);
            for i in 0..n {
                let (x, y) = (4 + i % 230 * 8, 4 + i / 230 * 8);
                for y in y..y + 3 {
                    let a = 4 * (y * g.w + x);
                    p[a..a + 12].copy_from_slice(&[200, 0, 0, 255].repeat(3));
                }
            }
            p
        };
        let all = vec![0xff; g.len().div_ceil(8)];
        let mut host = eager();
        let mut acked = 0;
        // Holds its words, gives up above the limit, and takes them again
        // only well below it.
        for (n, held) in [(15_500, 0), (15_500, 15_500), (20_500, 0), (15_500, 0), (14_500, 14_500), (19_500, 19_500)] {
            let u = host
                .prepare(g, &page(n), &all, acked, (0, 0), &mut Crew::default())
                .unwrap();
            assert_eq!(u.layer.len(), held, "{n}");
            assert_eq!(u.rows().len(), 3 * held, "{n}");
            acked += 1;
            host.append(&mut Vec::new(), u, acked, 1 << 20, 1 << 20);
        }
    }

    #[test]
    fn a_shape_is_sent_once_it_comes_back() {
        let p = text(&[(20, 30, 1), (30, 30, 2)]);
        let mut host = Host::default();
        let u = host
            .prepare(G, &p, &ALL, 0, (0, 0), &mut Crew::default())
            .unwrap();
        host.append(&mut Vec::new(), u, 1, 4096, 4096);
        assert!(host.atlas.is_empty(), "first sight");
        let q = text(&[(24, 40, 1), (90, 50, 3)]);
        let u = host
            .prepare(G, &q, &ALL, 1, (0, 0), &mut Crew::default())
            .unwrap();
        host.append(&mut Vec::new(), u, 2, 4096, 4096);
        assert_eq!(host.atlas.len(), 1, "only the shape seen before");
    }

    fn send(host: &mut Host, p: &[u8], ack: u32, generation: u32) -> (Vec<u8>, Vec<u8>) {
        let u = host
            .prepare(G, p, &ALL, ack, (64, 64), &mut Crew::default())
            .unwrap();
        let video = u.input(p);
        let mut out = Vec::new();
        host.append(&mut out, u, generation, 416, 3_125);
        (video, out[4..].to_vec())
    }
    fn show(viewer: &mut Viewer, video: &mut [u8], data: &[u8]) {
        let parsed = viewer.parse(G, data).unwrap();
        viewer.commit(G, parsed, &ALL);
        for i in 0..G.len() {
            viewer.paint(G, i, video, G.w * 4);
        }
    }

    #[test]
    fn words_split_on_gaps_and_dots_join_their_letters() {
        let rect = |x, y, h| Rect { x, y, w: 4, h };
        let first = [
            rect(2, 4, 10),
            rect(8, 1, 2),
            rect(8, 6, 8),
            rect(17, 7, 10),
        ];
        let next = rect(27, 4, 10);
        let below = rect(2, 22, 10);
        let column = rect(90, 12, 10);
        let mut boxes = vec![below, next, column];
        boxes.extend(first);
        let bands = lines(boxes, 40, 1);
        assert_eq!(bands.len(), 3);
        assert_eq!(runs(&bands[0]).collect::<Vec<_>>(), [&first[..], &[next]]);
    }

    #[test]
    fn half_acknowledged_word_stays_in_video_and_composite_is_exact() {
        let mut host = eager();
        let mut viewer = Viewer::default();
        let first = text(&[(60, 10, 1), (88, 10, 3)]);
        let all = text(&[(60, 10, 1), (65, 10, 2), (88, 10, 3)]);
        let partial = text(&[(60, 10, 1), (65, 10, 2)]);
        for (generation, p, ack) in [(1, &first, 0), (2, &all, 1), (3, &all, 1), (4, &all, 2)] {
            let (mut video, data) = send(&mut host, p, ack, generation);
            match generation {
                1 => assert_eq!(&video, p),
                2 | 3 => assert_eq!(video, partial),
                _ => assert_eq!(video, text(&[])),
            }
            show(&mut viewer, &mut video, &data);
            assert_eq!(&video, p);
        }
    }

    #[test]
    fn scroll_is_a_translation_and_unmapped_tiles_keep_their_placements() {
        let mut host = eager();
        let mut viewer = Viewer::default();
        let a = text(&[(20, 40, 1), (90, 40, 2)]);
        for generation in 1..=2 {
            let (mut video, data) = send(&mut host, &a, generation - 1, generation);
            show(&mut viewer, &mut video, &data);
        }
        let b = text(&[(20, 27, 1), (90, 27, 2)]);
        let (mut video, data) = send(&mut host, &b, 2, 3);
        let raw = zstd::bulk::decompress(&data[4..], BLOCK).unwrap();
        assert_eq!(raw.len(), 10, "only the shift");
        show(&mut viewer, &mut video, &data);
        assert_eq!(video, b);
        // Only the left column of tiles takes the next picture.
        let c = text(&[(20, 30, 1), (90, 27, 2)]);
        let u = host
            .prepare(G, &c, &ALL, 3, (0, 0), &mut Crew::default())
            .unwrap();
        let video = u.input(&c);
        let mut out = Vec::new();
        host.append(&mut out, u, 4, 416, 3_125);
        let map = [0b0000_0101];
        let parsed = viewer.parse(G, &out[4..]).unwrap();
        viewer.commit(G, parsed, &map);
        let mut shown = text(&[]);
        for i in 0..G.len() {
            let src = if selected(&map, i) { &video } else { &b };
            G.write(&mut shown, i, &G.read(src, i));
        }
        for i in 0..G.len() {
            viewer.paint(G, i, &mut shown, G.w * 4);
        }
        for i in 0..G.len() {
            let want = if selected(&map, i) { &c } else { &b };
            assert_eq!(G.read(&shown, i), G.read(want, i), "tile {i}");
        }
    }

    #[test]
    fn new_shapes_that_cannot_be_packed_keep_the_words_already_held() {
        let mut host = eager();
        let mut viewer = Viewer::default();
        let p = text(&[(20, 40, 1), (90, 40, 2)]);
        for generation in 1..=2 {
            let (mut video, data) = send(&mut host, &p, generation - 1, generation);
            show(&mut viewer, &mut video, &data);
        }
        let mut u = host
            .prepare(G, &p, &ALL, 2, (0, 0), &mut Crew::default())
            .unwrap();
        let (w, pixels) = (700, vec![0; 2800]); // wider than a viewer takes
        u.wanted.push(Patch { w, pixels });
        let mut video = u.input(&p);
        assert_ne!(video, p);
        let mut out = Vec::new();
        host.append(&mut out, u, 3, 1 << 20, 1 << 20);
        assert!(host.failed);
        show(&mut viewer, &mut video, &out[4..]);
        assert_eq!(video, p);
        let (mut video, data) = send(&mut host, &p, 3, 4);
        show(&mut viewer, &mut video, &data);
        assert_eq!(video, p);
    }

    #[test]
    fn a_picture_whose_search_failed_leaves_both_ends_equal() {
        let mut host = eager();
        let mut viewer = Viewer::default();
        let p = text(&[(20, 40, 1), (90, 40, 2)]);
        for generation in 1..=2 {
            let (mut video, data) = send(&mut host, &p, generation - 1, generation);
            show(&mut viewer, &mut video, &data);
        }
        assert!(!host.layer.is_empty());
        host.skip();
        viewer.commit(G, Parsed::default(), &ALL);
        assert!((0..G.len()).all(|i| !viewer.has(i)));
        let (mut video, data) = send(&mut host, &p, 3, 4);
        assert_ne!(video, p);
        show(&mut viewer, &mut video, &data);
        assert_eq!(video, p);
    }

    #[test]
    fn corrupt_section_changes_nothing() {
        let mut host = eager();
        let mut viewer = Viewer::default();
        let a = text(&[(20, 40, 1)]);
        for generation in 1..=2 {
            let (mut video, data) = send(&mut host, &a, generation - 1, generation);
            show(&mut viewer, &mut video, &data);
        }
        let (_, data) = send(&mut host, &text(&[]), 2, 3);
        assert!(viewer.parse(G, &data[..data.len() - 1]).is_err());
        assert_eq!(viewer.layer.len(), 1);
        let mut video = text(&[]);
        show(&mut viewer, &mut video, &data);
        assert!(viewer.layer.is_empty());
        assert_eq!(video, text(&[]));
    }

    #[test]
    fn edge_glyphs_and_textured_tiles_stay_in_video() {
        let mut p = text(&[(0, 10, 1), (60, 50, 2)]);
        // Noise over the second tile row's right half.
        for y in 64..96 {
            for x in 64..128 {
                let a = 4 * (y * G.w + x);
                p[a] = (x * 7 + y * 13) as u8;
            }
        }
        let (_, boxes) = extract(G, &p, &ALL, &mut Crew::default());
        assert_eq!(
            boxes,
            [Rect {
                x: 60,
                y: 50,
                w: 3,
                h: 10
            }]
        );
    }

    #[test]
    fn uploads_fit_their_part_and_unspent_credit_banks_up_to_the_cap() {
        let mut shapes = Vec::new();
        for y in (4..80).step_by(12) {
            for x in (4..120).step_by(6) {
                shapes.push((x, y, (x + y) as u8));
            }
        }
        let p = text(&shapes);
        let mut host = eager();
        let u = host
            .prepare(G, &p, &ALL, 0, (0, 0), &mut Crew::default())
            .unwrap();
        let mut out = Vec::new();
        let n = host.append(&mut out, u, 1, 416, 3_125);
        assert!(n <= 416 + 8, "{n}");
        assert!(!host.atlas.is_empty() && host.atlas.len() < shapes.len());
        // Nothing new to send: the part banks, but never past the cap.
        let mut host = eager();
        let blank = text(&[]);
        for generation in 1..20 {
            let u = host
                .prepare(G, &blank, &ALL, 0, (0, 0), &mut Crew::default())
                .unwrap();
            let mut out = Vec::new();
            host.append(&mut out, u, generation, 1_000, 2_500);
            assert!(out.is_empty(), "no text, no section");
        }
        assert!(
            host.credit <= 2_500 && host.credit > 2_000,
            "{}",
            host.credit
        );
        // Without a part, nothing is uploaded, yet words stay correct.
        let mut host = eager();
        let u = host
            .prepare(G, &p, &ALL, 0, (0, 0), &mut Crew::default())
            .unwrap();
        host.append(&mut Vec::new(), u, 1, 0, 0);
        assert!(host.atlas.is_empty());
    }

    /// GLYPH_BENCH=dir of NAME-WxH.raw BGRA frames. Prints prepare() time,
    /// before any shape is held and once all are held.
    #[test]
    #[ignore]
    fn prepare_time() {
        let Some(dir) = std::env::var_os("GLYPH_BENCH") else {
            return;
        };
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        names.sort();
        let mut crew = Crew::default();
        for path in names {
            let stem = path.file_stem().unwrap().to_string_lossy().to_string();
            let size = stem.rsplit('-').next().unwrap();
            let (w, h) = size.split_once('x').unwrap();
            let g = Grid {
                w: w.parse().unwrap(),
                h: h.parse().unwrap(),
            };
            let p = std::fs::read(&path).unwrap();
            let all = vec![0xff; g.len().div_ceil(8)];
            let time = |host: &Host, crew: &mut Crew, acked: u32| {
                let mut t: Vec<f64> = (0..15)
                    .map(|_| {
                        // Finding the text.
                        let start = std::time::Instant::now();
                        let u = host.prepare(g, &p, &all, acked, (0, 0), crew).unwrap();
                        std::hint::black_box(u);
                        start.elapsed().as_secs_f64() * 1e3
                    })
                    .collect();
                t.sort_by(f64::total_cmp);
                t[t.len() / 2]
            };
            let mut host = Host::default();
            let cold = time(&host, &mut crew, 0);
            for generation in 1..40 {
                let u = host
                    .prepare(g, &p, &all, generation - 1, (0, 0), &mut crew)
                    .unwrap();
                host.append(&mut Vec::new(), u, generation, 4 << 20, 4 << 20);
            }
            let held = time(&host, &mut crew, 40);
            let start = std::time::Instant::now();
            let (bg, boxes) = extract(g, &p, &all, &mut crew);
            let ex = start.elapsed().as_secs_f64() * 1e3;
            let text = bg.iter().filter(|b| b.is_some()).count();
            eprintln!("  extract {ex:.2} ms, {text}/{} text tiles", g.len());
            eprintln!(
                "{stem}: {cold:.2} ms cold, {held:.2} ms held, {} shapes, atlas {}",
                boxes.len(),
                host.atlas.len()
            );
        }
    }

    /// A tile's ink is found a row at a time, and is every dot of neither background.
    #[test]
    fn ink_is_each_dot_that_differs() {
        for w in [SIDE, 40, 1] {
            let g = Grid { w, h: 50 };
            // About a fifth of the dots, and both ends of the first row.
            let ink = |i: usize| i == 0 || i == w - 1 || i * i % 11 == 3;
            let p: Vec<Pixel> = (0..w * 50).map(|i| if ink(i) { [i as u8, 1, 2, 255] } else { [9, 9, 9, 255] }).collect();
            let Some((_, bits)) = classify(g, &p, 0) else { panic!("{w} wide isn't text") };
            for (i, c) in p.iter().enumerate() {
                assert_eq!(*c != [9, 9, 9, 255], ink(i));
                assert_eq!(bits[i / w] >> (i % w) & 1 == 1, ink(i), "dot {i}, {w} wide");
            }
        }
    }

    #[test]
    #[ignore]
    fn time_of_flat_tiles() {
        let g = Grid { w: 3440, h: 1440 };
        let all = vec![0xff; g.len().div_ceil(8)];
        for every in [0usize, 97, 5] {
            let p: Vec<u8> = (0..g.w * g.h).flat_map(|i| if every > 0 && i % every < 1 { [i as u8, 1, 2, 255] } else { [9, 9, 9, 255] }).collect();
            let px = p.as_chunks::<4>().0;
            let mut t: Vec<f64> = (0..60).map(|_| { let s = std::time::Instant::now(); for i in 0..g.len() { std::hint::black_box(classify(g, px, i)); } s.elapsed().as_secs_f64() * 1e3 }).collect();
            t.sort_by(f64::total_cmp);
            println!("INK every {every}: {:.2} ms for {} tiles, {} words", t[30], g.len(), extract(g, &p, &all, &mut Crew::default()).1.len());
        }
    }

    /// GLYPH_SEQ=dir of NNN.raw 1920x1080 frames: host to viewer over a
    /// perfect link and perfect video; counts pixels the layer paints wrong.
    #[test]
    #[ignore]
    fn sequence_round_trip() {
        let Some(dir) = std::env::var_os("GLYPH_SEQ") else {
            return;
        };
        let g = Grid { w: 1920, h: 1080 };
        let all = vec![0xff; g.len().div_ceil(8)];
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        names.sort();
        let (mut host, mut viewer) = (Host::default(), Viewer::default());
        for (n, path) in names.iter().enumerate() {
            let p = std::fs::read(path).unwrap();
            let u = host
                .prepare(g, &p, &all, n as u32, (960, 540), &mut Crew::default())
                .unwrap();
            let mut video = u.input(&p);
            let mut out = Vec::new();
            host.append(&mut out, u, n as u32 + 1, 40_000, 200_000);
            let parsed = if out.is_empty() {
                Parsed::default()
            } else {
                viewer.parse(g, &out[4..]).unwrap()
            };
            viewer.commit(g, parsed, &all);
            for i in 0..g.len() {
                viewer.paint(g, i, &mut video, g.w * 4);
            }
            let wrong = video
                .chunks_exact(4)
                .zip(p.chunks_exact(4))
                .filter(|(a, b)| a != b)
                .count();
            eprintln!(
                "{n:3}: {} bytes, {} placed, {wrong} wrong",
                out.len(),
                host.layer.len()
            );
        }
    }
}
