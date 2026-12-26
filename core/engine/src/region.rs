//! The 64px map still owns the overlay. A negotiated unit may code a
//! smaller movie and exact subtiles (static margins or stationary type).
//! These travel in the same ordered transaction as the movie. Never use
//! their pixels for canvas prediction or acknowledge them as exact tiles.
use crate::api::Result;
use crate::canvas::{Canvas, Grid, SIDE, short, take, word};
use crate::crew::Crew;
use crate::motion::Search;
use crate::{codec, video};
use std::collections::HashMap;
use std::io::{Read as _, Write};
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub const REGION: u8 = 32;
pub const AV1: u8 = 16;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}
impl Rect {
    pub fn full(g: Grid) -> Self {
        Self {
            x: 0,
            y: 0,
            w: g.w,
            h: g.h,
        }
    }
    /// The box around these tiles.
    pub fn around(g: Grid, tiles: impl Iterator<Item = usize>) -> Self {
        let (mut x, mut y, mut right, mut bottom) = (g.w, g.h, 0, 0);
        for (a, b, w, h) in tiles.map(|i| g.rect(i)) {
            (x, y) = (x.min(a), y.min(b));
            (right, bottom) = (right.max(a + w), bottom.max(b + h));
        }
        Self { x, y, w: right.saturating_sub(x), h: bottom.saturating_sub(y) }
    }
    pub fn size(self) -> Grid {
        Grid {
            w: self.w,
            h: self.h,
        }
    }
    pub fn contains(self, b: Self) -> bool {
        self.x <= b.x
            && self.y <= b.y
            && self.x + self.w >= b.x + b.w
            && self.y + self.h >= b.y + b.h
    }
    fn pack(self, out: &mut Vec<u8>) {
        for n in [self.x, self.y, self.w, self.h] {
            out.extend((n as u16).to_le_bytes())
        }
    }
    fn parse(g: Grid, b: &mut &[u8]) -> Result<Self> {
        let r = Self {
            x: short(b)?,
            y: short(b)?,
            w: short(b)?,
            h: short(b)?,
        };
        if r.w == 0 || r.h == 0 || !Self::full(g).contains(r) {
            return Err(-1);
        }
        Ok(r)
    }
    pub fn overlap(self, b: Self) -> Option<Self> {
        let (x, y) = (self.x.max(b.x), self.y.max(b.y));
        let (right, bottom) = ((self.x + self.w).min(b.x + b.w), (self.y + self.h).min(b.y + b.h));
        (x < right && y < bottom).then(|| Self { x, y, w: right - x, h: bottom - y })
    }
    fn write(self, g: Grid, p: &mut [u8], src: &[u8]) {
        for (y, row) in src.chunks_exact(self.w * 4).enumerate() {
            let a = ((self.y + y) * g.w + self.x) * 4;
            p[a..a + row.len()].copy_from_slice(row);
        }
    }
}

/// Patches share the lifetime and presentation boundary of the coded picture.
/// After them, the mark of the text and what is left of the text before.
#[derive(Default)]
pub struct Patches(pub(super) Vec<Patch>, u32, Vec<(Rect, Patch)>, Spare);
/// Memory of pages gone by, for the next ones while text moves, the oldest first: 20 MB
/// that are new for each picture cost as much time as filling them.
type Spare = std::sync::Mutex<std::collections::VecDeque<Vec<u8>>>;
/// So much of it at most, for a screen of so many pixels: two pages and a little.
const fn spares(g: Grid) -> usize {
    g.w * g.h * 9
}
/// A page is 20 MB on a large screen: nobody copies it who needn't.
pub type Patch = (Rect, Arc<Vec<u8>>);

/// The first byte of a patch. Its pixels follow, how they differ from the last
/// exact text, or, before all others, the versions of the exact squares of the
/// canvas that stand for that text.
const WHOLE: u8 = 255;
const MOVED: u8 = 254;
const CANVAS: u8 = 253;
/// Before the others: outside of a box, the last text is still there.
const STAYS: u8 = 252;
/// So many areas of it at most.
const LEFT: usize = 64;
/// The most patches in a picture.
const PATCHES: usize = 48;

/// Pixels that both sides have: the first one in `area`, and pixels to a row.
struct Known<'a> {
    area: Rect,
    pixels: &'a [u8],
    row: usize,
}
/// What is left of these areas outside of `r`, each with its number. Both sides
/// come to the same.
fn left(areas: impl Iterator<Item = Rect>, r: Rect) -> Vec<(usize, Rect)> {
    let mut all = Vec::new();
    for (n, a) in areas.enumerate() {
        let Some(o) = a.overlap(r) else {
            all.push((n, a));
            continue;
        };
        let (bottom, right) = (a.y + a.h, a.x + a.w);
        all.extend([
            (n, Rect { h: o.y - a.y, ..a }),
            (n, Rect { w: o.x - a.x, ..Rect { y: o.y, h: o.h, ..a } }),
            (n, Rect { x: o.x + o.w, w: right - o.x - o.w, y: o.y, h: o.h }),
            (n, Rect { y: o.y + o.h, h: bottom - o.y - o.h, ..a }),
        ]);
    }
    all.retain(|(_, a)| a.w * a.h > 0);
    all.sort_by_key(|(_, a)| std::cmp::Reverse(a.w * a.h));
    all.truncate(LEFT);
    all
}
/// How far right and down something moved.
type By = (isize, isize);
/// Row `y` of `r` from pixels that moved there `by`, black where none are known.
/// It's only put together in `row`, which has room for it, if no area has all of it.
fn line<'a>(known: &[Known<'a>], r: Rect, y: usize, by: By, row: &'a mut [u8]) -> &'a [u8] {
    let from = y.checked_add_signed(-by.1);
    let part = |k: &Known<'a>| {
        let from = from.filter(|from| (k.area.y..k.area.y + k.area.h).contains(from))?;
        let left = (r.x as isize).max(k.area.x as isize + by.0);
        let right = ((r.x + r.w) as isize).min((k.area.x + k.area.w) as isize + by.0);
        let at = || ((from - k.area.y) * k.row + (left - by.0) as usize - k.area.x) * 4;
        (left < right).then(|| (left as usize - r.x, &k.pixels[at()..][..(right - left) as usize * 4]))
    };
    // What comes later in the list lies above.
    let whole = known.iter().rposition(|k| part(k).is_some_and(|(_, p)| p.len() == r.w * 4));
    let mut above = known[whole.map_or(0, |n| n + 1)..].iter().filter_map(part).peekable();
    let below = whole.and_then(|n| part(&known[n]));
    if let (Some((_, p)), None) = (below, above.peek()) {
        return p;
    }
    match below {
        Some((_, p)) => row.copy_from_slice(p),
        None => row.fill(0),
    }
    for (x, p) in above {
        row[x * 4..][..p.len()].copy_from_slice(p);
    }
    row
}
/// Changes `raw`, the pixels of `r`, to how they differ from the known ones. In
/// each row of a square, a bit in `map` says whether it is compared with what
/// moved there, or with what was there. A bit in `new` says that it is compared
/// with neither. This sets those first.
fn differ(known: &[Known], r: Rect, by: By, (map, new): (&[u8], &mut [u8]), raw: &mut [u8]) {
    let across = r.w.div_ceil(SIDE).div_ceil(8);
    let mut rows = [vec![0; r.w * 4], vec![0; r.w * 4]];
    let bits = map.chunks_exact(across).zip(new.chunks_exact_mut(across));
    for ((n, row), (map, new)) in raw.chunks_exact_mut(r.w * 4).enumerate().zip(bits) {
        let [there, moved] = &mut rows;
        let old = [line(known, r, r.y + n, (0, 0), there), line(known, r, r.y + n, by, moved)];
        for (x, now) in row.chunks_mut(SIDE * 4).enumerate() {
            let old = &old[usize::from(video::selected(map, x))][x * SIDE * 4..][..now.len()];
            if now != old && alike(now, old) * 16 < now.len() * 3 {
                new[x / 8] |= 1 << (x % 8);
            } else {
                now.iter_mut().zip(old).for_each(|(a, b)| *a ^= b);
            }
        }
    }
}
/// Back from there: the pixels of `r` from how they `differ`.
fn join(known: &[Known], r: Rect, by: By, (map, new, differ): (&[u8], &[u8], &[u8]), raw: &mut [u8]) {
    let across = r.w.div_ceil(SIDE).div_ceil(8);
    let mut rows = [vec![0; r.w * 4], vec![0; r.w * 4]];
    let bits = map.chunks_exact(across).zip(new.chunks_exact(across));
    let pixels = raw.chunks_exact_mut(r.w * 4).zip(differ.chunks_exact(r.w * 4));
    for ((n, (row, differ)), (map, new)) in pixels.enumerate().zip(bits) {
        // Most rows need only one of them.
        let [there, moved] = &mut rows;
        let any = |bit| (0..r.w.div_ceil(SIDE)).any(|x| video::selected(map, x) == bit);
        let there = if any(false) { line(known, r, r.y + n, (0, 0), there) } else { &[] };
        let moved = if any(true) { line(known, r, r.y + n, by, moved) } else { &[] };
        for (x, (now, differ)) in row.chunks_mut(SIDE * 4).zip(differ.chunks(SIDE * 4)).enumerate() {
            if video::selected(new, x) {
                now.copy_from_slice(differ);
                continue;
            }
            let old = if video::selected(map, x) { moved } else { there };
            let old = &old[x * SIDE * 4..][..now.len()];
            now.iter_mut().zip(differ).zip(old).for_each(|((now, a), b)| *now = a ^ b);
        }
    }
}
/// Rows `y` to `y + h` of the last text, as wide as `r`. New text is packed
/// after them: it has the same letters.
fn before(known: &[Known], r: Rect, y: usize, h: usize) -> Vec<u8> {
    let mut rows = vec![0; r.w * h * 4];
    let mut part = vec![0; r.w * 4];
    for (n, row) in rows.chunks_exact_mut(r.w * 4).enumerate() {
        row.copy_from_slice(line(known, r, y + n, (0, 0), &mut part));
    }
    rows
}
/// As many of them. Twice as many save a tenth more.
const BEFORE: usize = 256;

/// The exact text the viewer got last. While a page scrolls, most of the next
/// is the same, moved.
#[derive(Default)]
pub struct Kept {
    /// The viewer can take text as moved.
    pub on: bool,
    /// How far the last look for text went: 1 for the first scan, 2 for all of it,
    /// 3 if the last text had only moved.
    pub depth: u8,
    /// Pictures like a game's to let pass before the next look for what moved, and
    /// how many after that.
    rest: (u8, u8),
    /// Most of the last picture was in the one before, elsewhere.
    slides: bool,
    /// The last picture. The viewer has it in these areas only.
    pixels: Vec<u8>,
    areas: Vec<Rect>,
    /// Checksum of the patches that brought it, which begin with that of the
    /// ones before. So it stands for the pixels. 0 for none.
    mark: u32,
    /// It is the canvas, and no picture that says so went out yet.
    loaded: bool,
    /// Where `pixels` has a picture that didn't go out yet.
    ahead: Option<Rect>,
    /// The words that the viewer paints itself are left out of it.
    bare: bool,
    /// The last text went out as moved.
    pub carried: bool,
    /// Most of the last picture was in the one before, elsewhere: a page that scrolls.
    pub slid: bool,
    /// Room for a picture without them.
    own: Vec<u8>,
    /// Bytes that 1024 pixels of text cost when they came lately.
    cost: usize,
    search: Search,
}
/// How many rows of a square go together, exact or not. Bars end anywhere.
const HIGH: usize = 16;
/// What came of the last picture in a box of this one.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// Not text.
    Video,
    /// The viewer has it exactly.
    Held,
    /// Text that the last picture didn't have.
    New,
    /// Text that was in it, but the viewer got only as video.
    Seen,
}
struct Found {
    by: By,
    /// Most of what is known moved there.
    slides: bool,
    /// The parts of squares, `HIGH` rows each.
    parts: Vec<Part>,
    /// A bit for each row of a square: it moved.
    map: Vec<u8>,
}
impl Kept {
    pub fn clear(&mut self) {
        self.areas.clear();
        (self.mark, self.loaded, self.ahead, self.carried) = (0, false, None, false);
    }
    /// The start of the patches of a picture that changes `changed`: the last
    /// text stays outside of that.
    fn stays(&self, changed: Rect) -> (Vec<Rect>, Vec<u8>) {
        let areas: Vec<_> = left(self.areas.iter().copied(), changed).into_iter().map(|(_, r)| r).collect();
        let mut patch = Vec::new();
        if self.mark != 0 && !areas.is_empty() {
            patch.push(STAYS);
            changed.pack(&mut patch);
            patch.extend(self.mark.to_le_bytes());
            return (areas, patch);
        }
        (Vec::new(), patch)
    }
    /// A picture has no exact text. Says in its unit that the last one stays, or
    /// forgets it.
    pub fn stay(&mut self, unit: &mut Vec<u8>) {
        self.carried = false;
        let (areas, patch) = self.stays(self.ahead.unwrap_or(Rect { x: 0, y: 0, w: 0, h: 0 }));
        if self.loaded || patch.is_empty() || unit.get(9) != Some(&0) {
            return self.clear();
        }
        (self.areas, self.mark, self.ahead) = (areas, crc32fast::hash(&patch), None);
        unit[9] = 1;
        unit.splice(10..10, patch);
    }
    /// Text in `changed` as the last, moved, and what differs. Nothing if most
    /// of it is new.
    fn moved(
        &mut self,
        g: Grid,
        p: &[u8],
        changed: Rect,
        budget: usize,
        canvas: Option<(&Canvas, u32)>,
        crew: &mut Crew,
    ) -> Result<Option<Text>> {
        let mut patches = Vec::new();
        let mut now = None;
        let size = |areas: &mut dyn Iterator<Item = Rect>| areas.map(|a| a.w * a.h).sum::<usize>();
        let known = size(&mut self.areas.iter().filter_map(|a| a.overlap(changed)));
        // What the viewer has of the canvas.
        let page = canvas.map(|(canvas, acked)| {
            let versions = canvas.confirmed(acked);
            let held: Vec<_> = versions.iter().map(|v| *v != 0).collect();
            (canvas, versions, merge(Rect::full(g), SIDE, &held))
        });
        // A scroll begins: the page it moves is on the canvas. Or that has more
        // of it than the last text. Then it's the only one to look at: each look
        // at a large screen takes a few milliseconds.
        let more = page.as_ref().is_some_and(|(.., held)| {
            known * 4 < changed.w * changed.h * 3
                && size(&mut held.iter().copied()) > size(&mut self.areas.iter().copied())
        });
        let mut loaded = None;
        for first in [true, false] {
            if let (Some((canvas, _, held)), true) = (&page, first == more && now.is_none() && loaded.is_none()) {
                loaded = found(&canvas.pixels, held, g, p, changed, &mut self.search, crew);
            }
            if first && loaded.is_none() && self.mark != 0 {
                now = found(&self.pixels, &self.areas, g, p, changed, &mut self.search, crew);
                if now.is_none() && changed.w * changed.h * 2 > g.w * g.h {
                    self.clear();
                }
            }
        }
        if let (Some((canvas, versions, held)), true) = (page, loaded.is_some()) {
            self.pixels.clone_from(&canvas.pixels);
            self.areas = held;
            let raw: Vec<u8> = versions.iter().flat_map(|v| v.to_le_bytes()).collect();
            let packed = zstd::bulk::compress(&raw, 1).map_err(|_| -2)?;
            (self.mark, self.loaded, self.bare) = (crc32fast::hash(&packed), true, false);
            patches.push(CANVAS);
            patches.extend((packed.len() as u32).to_le_bytes());
            patches.extend(packed);
            now = loaded;
        }
        let Some(found) = now else {
            return Ok(None);
        };
        (self.slid, self.slides) = (found.by != (0, 0), found.slides);
        let (rest, patch) = self.stays(changed);
        let first = usize::from(!patches.is_empty()) + usize::from(!patch.is_empty());
        patches.extend(patch);
        // On a larger screen a few threads share the work.
        let most = if changed.w * changed.h > 1920 * 1088 { SIDE * 6 } else { g.h };
        // If not all of it fits, some of what the viewer got as video stays that,
        // then what is new as well. What it has costs next to nothing.
        let part = SIDE * HIGH;
        let room = budget.saturating_sub(patches.len());
        let new = found.parts.iter().filter(|p| **p == Part::New).count();
        let seen = found.parts.iter().filter(|p| **p == Part::Seen).count();
        let cost = self.cost.max(64);
        let fits = (room * 3 / 4 * 1024 / cost / part).saturating_sub(new);
        for (n, seen) in [seen.min(fits), 0, 0].into_iter().enumerate() {
            if n == 1 && fits == 0 || n == 2 && new == 0 {
                continue;
            }
            let chosen = found.chosen(changed, seen, n < 2);
            let areas = areas(changed, most, PATCHES - first, &chosen);
            if areas.is_empty() {
                return Ok(None);
            }
            if let Some(packed) = self.pack(g, p, changed, &found, &areas, room, crew) {
                if new + seen > 8 && n < 2 {
                    // Slowly: a few lines cost more each than a page.
                    let now = packed.len() * 1024 / ((new + seen) * part);
                    self.cost = (self.cost.max(now) * 3 + now) / 4;
                }
                patches.extend(packed);
                let count = (first + areas.len()) as u8;
                return Ok(Some(Text { count, known: [rest, areas.clone()].concat(), areas, patches, moved: true }));
            }
            self.cost = cost * 3 / 2;
        }
        Ok(None)
    }
    /// The text in these areas, as it differs from the last, moved.
    fn pack(
        &self,
        g: Grid,
        p: &[u8],
        changed: Rect,
        found: &Found,
        areas: &[Rect],
        budget: usize,
        crew: &mut Crew,
    ) -> Option<Vec<u8>> {
        let known: Vec<_> = self
            .areas
            .iter()
            .map(|&area| Known { area, pixels: &self.pixels[(area.y * g.w + area.x) * 4..], row: g.w })
            .collect();
        let total = AtomicUsize::new(0);
        let packed: Vec<_> = areas.iter().map(|_| OnceLock::new()).collect();
        let across = changed.w.div_ceil(SIDE).div_ceil(8);
        crew.share(areas.len(), &|n| {
            let r = areas[n];
            let squares = r.w.div_ceil(SIDE);
            let mut map = Vec::with_capacity(squares.div_ceil(8) * r.h);
            for row in found.map.chunks_exact(across).skip(r.y - changed.y).take(r.h) {
                let mut bits = vec![0; squares.div_ceil(8)];
                for x in 0..squares {
                    let moved = video::selected(row, (r.x - changed.x) / SIDE + x);
                    bits[x / 8] |= u8::from(moved) << (x % 8);
                }
                map.extend(bits);
            }
            let mut raw = Vec::with_capacity(r.w * r.h * 4);
            for row in p.chunks_exact(g.w * 4).skip(r.y).take(r.h) {
                raw.extend(&row[r.x * 4..][..r.w * 4]);
            }
            let mut new = vec![0; map.len()];
            differ(&known, r, found.by, (&map, &mut new), &mut raw);
            // The rows next to where half of the new text is.
            let count = |row: &[u8]| row.iter().map(|b| b.count_ones() as usize).sum::<usize>();
            let rows: Vec<_> = new.chunks_exact(squares.div_ceil(8)).map(count).collect();
            let all: usize = rows.iter().sum();
            let mut sum = 0;
            let middle = rows.iter().take_while(|n| { sum += **n; sum * 2 < all }).count();
            let h = if all > HIGH { BEFORE.min(g.h) } else { 0 };
            let y = (r.y + middle).saturating_add_signed(-found.by.1).saturating_sub(h / 2).min(g.h - h);
            let old = before(&known, r, y, h);
            let mut head = vec![MOVED];
            r.pack(&mut head);
            let start = head.len() + 4;
            head.extend([0; 4]);
            head.extend(self.mark.to_le_bytes());
            for n in [found.by.0, found.by.1] {
                head.extend((n as i16).to_le_bytes());
            }
            for n in [y, h] {
                head.extend((n as u16).to_le_bytes());
            }
            let rows = [&*map, &*new].into_iter().chain(raw.chunks_exact(r.w * 4));
            let level = if h > 0 { 3 } else { 1 };
            if let Ok(Some(bytes)) = pack(rows, 2 * map.len() + raw.len(), level, &old, head, start, &total, budget) {
                let _ = packed[n].set(bytes);
            }
        });
        packed.into_iter().map(OnceLock::into_inner).collect::<Option<Vec<_>>>().map(|p| p.concat())
    }
    /// The first exact text of a page that already moves, where a whole one
    /// doesn't fit: what came into the picture since the last. It moves along
    /// from then on, so in a page's length all of it is exact.
    fn begin(&mut self, g: Grid, p: &[u8], changed: Rect, budget: usize, crew: &mut Crew) -> Option<Text> {
        if self.pixels.len() != p.len() {
            return None;
        }
        let found = found(&self.pixels, &[], g, p, changed, &mut self.search, crew)?;
        (self.slid, self.slides) = (found.by != (0, 0), found.slides);
        if !self.slid {
            return None;
        }
        let boxes = areas(changed, g.h, PATCHES - 1, &found.chosen(changed, 0, true));
        let (mut areas, mut patches) = (Vec::new(), Vec::new());
        for r in boxes {
            let mut head = vec![WHOLE];
            r.pack(&mut head);
            let start = head.len() + 4;
            head.extend([0; 4]);
            head.push(1); // RAW
            let rows = p.chunks_exact(g.w * 4).skip(r.y).take(r.h).map(|row| &row[r.x * 4..][..r.w * 4]);
            let total = AtomicUsize::new(patches.len());
            if let Ok(Some(bytes)) = pack(rows, r.w * r.h * 4, 3, &[], head, start, &total, budget) {
                patches.extend(bytes);
                areas.push(r);
            }
        }
        let known = areas.clone();
        (!areas.is_empty()).then(|| Text { count: areas.len() as u8, areas, known, patches, moved: true })
    }
    /// Remember the picture. It counts once its text goes out.
    fn copy(&mut self, g: Grid, p: &[u8], changed: Rect, crew: &mut Crew) {
        if self.mark == 0 || self.pixels.len() != p.len() {
            self.clear();
            p.clone_into(&mut self.pixels);
        } else {
            let rows = changed.y * g.w * 4..(changed.y + changed.h) * g.w * 4;
            let from = &p[rows.clone()];
            crate::crew::parts(crew, &mut self.pixels[rows], SIDE * 2 * g.w * 4, &|n, part| {
                let from = from[n * SIDE * 2 * g.w * 4..].chunks_exact(g.w * 4);
                for (to, from) in part.chunks_exact_mut(g.w * 4).zip(from) {
                    let row = changed.x * 4..(changed.x + changed.w) * 4;
                    to[row.clone()].copy_from_slice(&from[row]);
                }
            });
        }
        self.ahead = Some(changed);
    }
}
impl Found {
    /// What goes out exactly of the box `r`: what the viewer has, the new text
    /// if `new`, and so many parts of what it got as video. Those stay longest
    /// that lie where the page comes in.
    fn chosen(&self, r: Rect, mut seen: usize, new: bool) -> Vec<bool> {
        let mut chosen: Vec<_> = self.parts.iter().map(|&p| p == Part::Held || new && p == Part::New).collect();
        let across = r.w.div_ceil(SIDE);
        let rows = self.parts.len() / across;
        for n in 0..rows {
            let y = if self.by.1 < 0 { rows - 1 - n } else { n };
            for at in y * across..(y + 1) * across {
                if seen > 0 && self.parts[at] == Part::Seen {
                    (chosen[at], seen) = (true, seen - 1);
                }
            }
        }
        chosen
    }
}
/// Boxes of at most `high` rows that hold the chosen parts of `r`.
fn areas(r: Rect, high: usize, count: usize, chosen: &[bool]) -> Vec<Rect> {
    let mut areas = Vec::new();
    for r in merge(r, HIGH, chosen) {
        let mut y = r.y;
        while y < r.y + r.h {
            let end = (y / high * high + high).min(r.y + r.h);
            areas.push(Rect { y, h: end - y, ..r });
            y = end;
        }
    }
    // The video shows the smallest if there are too many.
    areas.sort_by_key(|r| std::cmp::Reverse(r.w * r.h));
    areas.truncate(count);
    areas
}
/// What of the box `r` was in the last picture, in place or moved. The viewer
/// has only `areas` of that. Nothing if most of it is new.
fn found(
    last: &[u8],
    areas: &[Rect],
    g: Grid,
    p: &[u8],
    r: Rect,
    search: &mut Search,
    crew: &mut Crew,
) -> Option<Found> {
    let first = (r.y * g.w + r.x) * 4;
    let by = search.find((&last[first..], g.w * 4), (&p[first..], g.w * 4), r.w, r.h, crew);
    let all = [Known { area: Rect::full(g), pixels: last, row: g.w }];
    let wide = r.w.div_ceil(SIDE);
    let across = wide.div_ceil(8);
    // Most pictures of a game or a film end here. In the end it takes half of the
    // squares, so two fifths of the sample leave room for chance.
    let (mut few, mut stood, mut rows, mut old) = (0, 0, 0, vec![0; r.w * 4]);
    for y in (r.y..r.y + r.h).step_by(13) {
        let (now, still) = (at(p, g, r, y), at(last, g, r, y));
        let old = line(&all, r, y, by, &mut old);
        let olds = still.chunks(SIDE * 4).zip(old.chunks(SIDE * 4));
        few += now.chunks(SIDE * 4).zip(olds).filter(|(now, (a, b))| now == a || now == b).count();
        stood += now.chunks(SIDE * 4).zip(still.chunks(SIDE * 4)).filter(|(now, a)| now == a).count();
        rows += 1;
    }
    if few * 5 < wide * rows * 2 {
        return None;
    }
    // Whether the viewer has what is now in `c`, from where it was before.
    let has = |c: Rect, by: By| {
        let from = (c.x.checked_add_signed(-by.0), c.y.checked_add_signed(-by.1));
        let (Some(x), Some(y)) = from else { return false };
        let of = |a: &Rect| a.overlap(Rect { x, y, ..c }).map_or(0, |o| o.w * o.h);
        areas.iter().map(of).sum::<usize>() == c.w * c.h
    };
    let done: Vec<_> = (0..r.h.div_ceil(SIDE)).map(|_| OnceLock::new()).collect();
    crew.share(done.len(), &|n| {
        let top = r.y + n * SIDE;
        let end = (top + SIDE).min(r.y + r.h);
        let (mut parts, mut map, mut equal) = (Vec::new(), Vec::new(), 0);
        let mut old = vec![0; r.w * 4];
        let mut moved = vec![by != (0, 0); wide];
        let mut text = vec![None; wide];
        for y in (top..end).step_by(HIGH) {
            let h = HIGH.min(end - y);
            // Rows as they were in place, as they were before they moved, and
            // as one of the two, and pixels that differ a little.
            let mut count = vec![[0; 4]; wide];
            for y in y..y + h {
                let old = line(&all, r, y, by, &mut old);
                let mut bits = vec![0; across];
                let olds = at(last, g, r, y).chunks(SIDE * 4).zip(old.chunks(SIDE * 4));
                for (x, (now, (a, b))) in at(p, g, r, y).chunks(SIDE * 4).zip(olds).enumerate() {
                    let (still, went) = (now == a, now == b);
                    if still != went {
                        moved[x] = went;
                    } else if !still {
                        moved[x] = alike(now, b) > alike(now, a);
                        count[x][3] += faint(now, if moved[x] { b } else { a });
                    }
                    count[x][0] += usize::from(still);
                    count[x][1] += usize::from(went);
                    count[x][2] += usize::from(still || went);
                    bits[x / 8] |= u8::from(moved[x]) << (x % 8);
                }
                map.extend(bits);
            }
            for (x, [still, went, either, faint]) in count.into_iter().enumerate() {
                let x0 = r.x + x * SIDE;
                let c = Rect { x: x0, y, w: SIDE.min(r.x + r.w - x0), h };
                equal += either;
                // Photographs would cost far more than text.
                let tile = y / SIDE * g.w.div_ceil(SIDE) + x0 / SIDE;
                // Text that stands still beside what moves is only as good as the
                // video under it, which the encoder pays for with every picture.
                parts.push(if still == h && has(c, (0, 0)) || either == h && has(c, by) && (still < h || went == h) {
                    Part::Held
                } else if still < h && faint * 16 > c.w * h {
                    Part::Video
                } else if !*text[x].get_or_insert_with(|| video::ui(g, p, tile)) || grain(g, p, c) {
                    Part::Video
                } else if either == h {
                    Part::Seen
                } else {
                    Part::New
                });
            }
        }
        let _ = done[n].set((parts, map, equal));
    });
    let mut all = Found { by, slides: stood * 2 < few, parts: Vec::new(), map: Vec::new() };
    let mut equal = 0;
    for part in done {
        let (parts, map, same) = part.into_inner()?;
        all.parts.extend(parts);
        all.map.extend(map);
        equal += same;
    }
    (equal * 2 >= wide * r.h).then_some(all)
}
/// Row `y` of the picture, as wide as `r`.
fn at(p: &[u8], g: Grid, r: Rect, y: usize) -> &[u8] {
    &p[(y * g.w + r.x) * 4..][..r.w * 4]
}
fn alike(a: &[u8], b: &[u8]) -> usize {
    a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(a, b)| a == b).count()
}
/// How many pixels differ by a few shades, each by others than the one before.
/// See-through bars do that everywhere while a page moves under them. That
/// costs far more than text, and in the video nobody sees it.
fn faint(now: &[u8], old: &[u8]) -> usize {
    let mut last = [0; 3];
    let pairs = now.as_chunks::<4>().0.iter().zip(old.as_chunks::<4>().0);
    let differs = |(a, b): (&[u8; 4], &[u8; 4])| {
        let by = [0, 1, 2].map(|n| i16::from(a[n]) - i16::from(b[n]));
        let new = by != std::mem::replace(&mut last, by);
        new && by != [0; 3] && by.iter().all(|n| n.abs() <= 8)
    };
    pairs.map(differs).filter(|d| *d).count()
}
/// The edge of a photo looks like text, as sharp as it is. But its grain changes
/// a little with each pixel, and hardly any pixel of text does. A few rows of it
/// may come along: the text beside them would be missed more.
fn grain(g: Grid, p: &[u8], c: Rect) -> bool {
    let changes = |y| {
        let row = &p[(y * g.w + c.x) * 4..][..c.w * 4];
        faint(row.get(4..).unwrap_or(&[]), row)
    };
    (c.y..c.y + c.h).map(changes).sum::<usize>() * 4 > c.w * c.h
}
/// Few boxes that hold the chosen parts of `r`, each a square wide and `high`
/// rows, and no others.
fn merge(r: Rect, high: usize, chosen: &[bool]) -> Vec<Rect> {
    let across = r.w.div_ceil(SIDE);
    let mut areas: Vec<Rect> = Vec::new();
    for (n, row) in chosen.chunks(across).enumerate() {
        let y = r.y + n * high;
        let h = high.min(r.y + r.h - y);
        let mut x = 0;
        while x < across {
            let wide = row[x..].iter().take_while(|s| **s).count();
            if wide == 0 {
                x += 1;
                continue;
            }
            let left = r.x + x * SIDE;
            let w = (wide * SIDE).min(r.x + r.w - left);
            if let Some(a) = areas.iter_mut().find(|a| (a.x, a.w, a.y + a.h) == (left, w, y)) {
                a.h += h;
            } else {
                areas.push(Rect { x: left, y, w, h });
            }
            x += wide;
        }
    }
    areas
}
pub fn wrap(size: Grid, av1: bool, unit: Vec<u8>) -> Vec<u8> {
    let mut out = vec![REGION | if av1 { AV1 } else { 0 } | unit[0]];
    Rect::full(size).pack(&mut out);
    out.push(0);
    out.extend(&unit[1..]);
    out
}
/// Protect fine type on a uniform field, inside the box around the tiles
/// that changed. Reject textured backgrounds before packing anything. The
/// region is a single contiguous span, never an independently presentable
/// update. Covers all of the span or, over budget, nothing. Text that isn't
/// the last one moved goes only if `whole`.
///
/// The picture may wait for this, so a few threads pack it in bands, and all
/// of them stop as soon as it can't fit.
pub fn protect_text(
    g: Grid,
    p: &[u8],
    erase: &[(usize, usize, [u8; 4])],
    changed: Rect,
    (budget, room, whole): (usize, usize, bool),
    canvas: Option<(&Canvas, u32)>,
    kept: &mut Kept,
    crew: &mut Crew,
) -> Result<Option<Text>> {
    (kept.slid, kept.depth) = (false, 1);
    if budget < LEAST && !kept.on {
        return Ok(None);
    }
    if kept.ahead.is_some() {
        kept.clear();
    }
    let rows = || p.chunks_exact(g.w * 4).skip(changed.y).take(changed.h);
    let mut left = g.w;
    let mut right = 0;
    let mut flat = 0;
    let mut edges = 0;
    let mut samples = 0;
    // While it rests, only for whether the picture is still a game's.
    let resting = kept.rest.0 > 0;
    for row in rows().step_by(if resting { 16 } else { 4 }) {
        let mut prev = row[changed.x * 4 + 1];
        for x in (changed.x..changed.x + changed.w).step_by(4) {
            let value = row[x * 4 + 1];
            flat += usize::from(value == prev);
            samples += 1;
            if prev.abs_diff(value) >= 64 {
                left = left.min(x);
                right = right.max(x);
                edges += 1;
            }
            prev = value;
        }
    }
    // A game's picture has few even places, StarCraft II's 18% of these, a page of
    // photos not many more. Looking for what moved kept a core busy there, which the
    // game then lacked. So it goes on only while it finds a page that slides, and
    // rests longer each time.
    let uneven = flat * 5 < samples * 2 && changed.w * changed.h * 2 > g.w * g.h;
    if !uneven {
        kept.rest = (0, 0);
        if resting {
            return protect_text(g, p, erase, changed, (budget, room, whole), canvas, kept, crew);
        }
    } else if resting {
        kept.rest.0 -= 1;
        kept.clear();
        return Ok(None);
    }
    if kept.on {
        // As the last one went: with the words the viewer paints itself, which
        // then move for free, or without.
        let mut own = std::mem::take(&mut kept.own);
        let bare = kept.bare && kept.mark != 0 && !kept.loaded;
        let now = if bare { without(g, p, erase, changed, &mut own) } else { p };
        let text = kept.moved(g, now, changed, room, canvas, crew)?;
        kept.carried = text.is_some();
        if uneven {
            let next = (kept.rest.1 * 2).clamp(15, 120);
            kept.rest = if kept.carried && kept.slides { (0, 0) } else { (next, next) };
        }
        if text.is_some() {
            kept.copy(g, now, changed, crew);
        } else if kept.loaded {
            kept.clear();
        }
        kept.own = own;
        if text.is_some() {
            kept.depth = 3;
            return Ok(text);
        }
    }
    if !whole && !kept.on {
        return Ok(None);
    }
    if flat * 4 < samples * 3 || edges * 100 < samples {
        return Ok(None);
    }
    kept.depth = 2;
    let x = left.saturating_sub(8).max(changed.x);
    let w = (right + 8).min(changed.x + changed.w) - x;
    let mut r = Rect { x, w, ..changed };
    if kept.on {
        // In whole squares, as it is compared when it moves.
        let end = (x + w).next_multiple_of(SIDE).min(changed.x + changed.w);
        r.x = x / SIDE * SIDE;
        r.w = end - r.x;
    }
    let mut own = std::mem::take(&mut kept.own);
    let p = without(g, p, erase, changed, &mut own);
    let some = budget > 0;
    let packed = (whole && some).then(|| page(g, p, r, budget, crew)).flatten();
    if !kept.on {
        kept.own = own;
        return Ok(packed);
    }
    let mut text = packed.or_else(|| some.then(|| kept.begin(g, p, changed, room, crew)).flatten());
    if let Some(text) = &mut text {
        let (rest, patch) = kept.stays(changed);
        text.count += u8::from(!patch.is_empty());
        text.known.splice(0..0, rest);
        text.patches.splice(0..0, patch);
    }
    kept.copy(g, p, changed, crew);
    kept.bare = !erase.is_empty();
    kept.own = own;
    Ok(text)
}
/// All of `r` exactly.
fn page(g: Grid, p: &[u8], r: Rect, budget: usize, crew: &mut Crew) -> Option<Text> {
    // Text repeats itself across a page, so one band packs smallest. A
    // larger screen takes four, at a level that packs a third worse, to be
    // as quick.
    let (bands, level) = if r.w * r.h > 1920 * 1088 { (4, 3) } else { (1, 7) };
    let band = |n: usize| {
        let y = r.y + r.h * n / bands;
        Rect { y, h: r.y + r.h * (n + 1) / bands - y, ..r }
    };
    let total = AtomicUsize::new(0);
    let packed: Vec<_> = (0..bands).map(|_| OnceLock::new()).collect();
    crew.share(bands, &|n| {
        let r = band(n);
        let rows = p.chunks_exact(g.w * 4).skip(r.y).take(r.h);
        let rows = rows.map(|row| &row[r.x * 4..][..r.w * 4]);
        let mut head = vec![WHOLE];
        r.pack(&mut head);
        let start = head.len() + 4;
        head.extend([0; 4]);
        head.push(1); // RAW
        if let Ok(Some(bytes)) = pack(rows, r.w * r.h * 4, level, &[], head, start, &total, budget) {
            let _ = packed[n].set(bytes);
        }
    });
    let patches: Option<Vec<_>> = packed.into_iter().map(|b| b.into_inner()).collect();
    let known = (0..bands).map(band).collect();
    Some(Text { areas: vec![r], known, count: bands as u8, patches: patches?.concat(), moved: false })
}
/// The picture with these words as their fill, in the rows of `changed`.
fn without<'a>(
    g: Grid,
    p: &'a [u8],
    words: &[(usize, usize, [u8; 4])],
    changed: Rect,
    own: &'a mut Vec<u8>,
) -> &'a [u8] {
    if words.is_empty() {
        return p;
    }
    let rows = changed.y * g.w * 4..(changed.y + changed.h) * g.w * 4;
    own.resize(p.len(), 0);
    own[rows.clone()].copy_from_slice(&p[rows.clone()]);
    for &(at, n, fill) in words.iter().filter(|w| rows.contains(&w.0)) {
        own[at..][..n * 4].as_chunks_mut::<4>().0.fill(fill);
    }
    own
}
/// A picture needs this much room beside it for any text.
const LEAST: usize = 16384;
/// Exact text for a coded picture, packed while the encoder works on it.
pub struct Text {
    areas: Vec<Rect>,
    /// All that the viewer has then.
    known: Vec<Rect>,
    count: u8,
    patches: Vec<u8>,
    /// Costs little, and what it brings goes on to move.
    pub moved: bool,
}
impl Text {
    /// Puts it into the picture's unit if both fit in the budget. Returns the
    /// areas it covers.
    pub fn attach(self, unit: &mut Vec<u8>, budget: usize, kept: &mut Kept) -> Option<Vec<Rect>> {
        // The encoder doesn't know of it, and spends its share to the full.
        let (len, budget) = match self.moved {
            true => (self.patches.len(), budget * 5 / 4),
            false => (self.patches.len().max(LEAST), budget),
        };
        // Nor does what is small beside a picture that is over it already.
        if unit.len() + len > budget && !(self.moved && len * 3 <= unit.len()) {
            return None;
        }
        if kept.on {
            (kept.areas, kept.mark) = (self.known, crc32fast::hash(&self.patches));
            (kept.loaded, kept.ahead) = (false, None);
        }
        unit[9] = self.count;
        unit.splice(10..10, self.patches);
        Some(self.areas)
    }
}

/// One band behind its head, whose length from `start` on is written four bytes
/// before that. Nothing once `total` of all bands is over the budget. The
/// viewer has `before`.
fn pack<'a>(
    rows: impl Iterator<Item = &'a [u8]>,
    size: usize,
    level: i32,
    before: &[u8],
    head: Vec<u8>,
    start: usize,
    total: &AtomicUsize,
    budget: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut packed = zstd::Encoder::with_ref_prefix(head, level, before)?;
    // The level's own window doesn't reach across a page.
    packed.window_log((before.len() + size).max(1 << 10).ilog2() + 1)?;
    let mut counted = 0;
    let mut fits = |len: usize| {
        let fresh = len - counted;
        counted = len;
        total.fetch_add(fresh, Relaxed) + fresh <= budget
    };
    for row in rows {
        packed.write_all(row)?;
        if !fits(packed.get_ref().len()) {
            return Ok(None);
        }
    }
    let mut packed = packed.finish()?;
    let len = (packed.len() - start) as u32;
    packed[start - 4..start].copy_from_slice(&len.to_le_bytes());
    Ok(fits(packed.len()).then_some(packed))
}

// Coherent native pictures have no cropped margins or patch list.
pub fn full_unit(g: Grid, mut bytes: &[u8]) -> Result<Vec<u8>> {
    let tag = take(&mut bytes, 1)?[0];
    if Rect::parse(g, &mut bytes)? != Rect::full(g) || !matches!(take(&mut bytes, 1)?[0], 0 | 255) {
        return Err(-1);
    }
    let mut unit = vec![tag];
    unit.extend(bytes);
    Ok(unit)
}
/// Whether a unit's picture is of the whole screen.
#[cfg(target_vendor = "apple")]
pub fn whole(g: Grid, unit: &[u8]) -> bool {
    unit.get(1..).is_some_and(|mut b| Rect::parse(g, &mut b) == Ok(Rect::full(g)))
}
/// A patch as it came: the one before again, or packed.
enum Piece<'a> {
    Same(Arc<Vec<u8>>),
    Packed(&'a [u8]),
    /// How it differs from the patches before, moved by so many pixels.
    /// The new text follows on these rows of them.
    Moved([isize; 2], [usize; 2], &'a [u8]),
}
/// A page of text comes in a few bands. One after the other they took longer
/// to unpack than the picture under them took to decode.
fn unpack(g: Grid, pieces: Vec<(Rect, Piece<'_>)>, last: &Patches) -> Result<Vec<Patch>> {
    // A browser gives the page's viewer no threads.
    let small = |r: Rect| cfg!(target_family = "wasm") || r.w * r.h < 256 * 256;
    let one = |(r, piece): (Rect, Piece<'_>)| {
        let raw = match piece {
            Piece::Same(raw) => return Ok((r, raw)),
            Piece::Packed(b) => codec::decode(b, &vec![0; 4 * r.w * r.h], 0, None)?,
            Piece::Moved(by, [y, h], data) => {
                let by = (by[0], by[1]);
                let known: Vec<_> = last.known();
                let old = before(&known, r, y, h);
                let bits = r.w.div_ceil(SIDE).div_ceil(8) * r.h;
                // All at once: read in parts, zstd would copy each of them again.
                let mut all = last.spare(2 * bits + 4 * r.w * r.h);
                let mut read = zstd::zstd_safe::DCtx::create();
                read.ref_prefix(&old).map_err(|_| -2)?;
                read.decompress(&mut all[..], data).ok().filter(|n| *n == all.len()).ok_or(-2)?;
                let (map, rest) = all.split_at(bits);
                let (new, differ) = rest.split_at(bits);
                let mut raw = last.spare(4 * r.w * r.h);
                // Most of a page's time goes here, and a smaller screen has one piece.
                let across = r.w.div_ceil(SIDE).div_ceil(8);
                let high = if small(r) { r.h } else { r.h.div_ceil(4) }.max(1);
                let bands = map.chunks(across * high).zip(new.chunks(across * high));
                let bands = bands.zip(differ.chunks(r.w * 4 * high)).zip(raw.chunks_mut(r.w * 4 * high));
                let band = |(n, (((map, new), differ), raw)): (usize, (((&[u8], &[u8]), &[u8]), &mut [u8]))| {
                    let r = Rect { y: r.y + n * high, h: raw.len() / (r.w * 4), ..r };
                    join(&known, r, by, (map, new, differ), raw);
                };
                std::thread::scope(|s| {
                    let mut bands = bands.enumerate();
                    let first = bands.next();
                    for b in bands {
                        s.spawn(|| band(b));
                    }
                    first.map(band)
                });
                last.keep(all, spares(g));
                raw
            }
        };
        Ok((r, Arc::new(raw)))
    };
    let large = |(r, piece): &(Rect, Piece<'_>)| !small(*r) && !matches!(piece, Piece::Same(_));
    std::thread::scope(|s| {
        let mut started = Vec::new();
        for piece in pieces {
            started.push(if large(&piece) && started.len() < 8 {
                Err(s.spawn(move || one(piece)))
            } else {
                Ok(one(piece))
            });
        }
        let done = |p: std::result::Result<_, std::thread::ScopedJoinHandle<'_, _>>| {
            p.unwrap_or_else(|t| t.join().unwrap_or(Err(-1)))
        };
        started.into_iter().map(done).collect()
    })
}
/// Patches, the mark they give the text, and the box outside of which the last
/// text stays.
type List<'a> = (Vec<(Rect, Piece<'a>)>, u32, Option<Rect>);
impl Patches {
    /// The last text.
    fn known(&self) -> Vec<Known<'_>> {
        let rest = self.2.iter().map(|(area, from)| {
            let (r, pixels) = from;
            Known { area: *area, pixels: &pixels[((area.y - r.y) * r.w + area.x - r.x) * 4..], row: r.w }
        });
        rest.chain(self.0.iter().map(|(r, p)| Known { area: *r, pixels: p, row: r.w })).collect()
    }
    /// So many bytes, with anything in them.
    fn spare(&self, n: usize) -> Vec<u8> {
        let mut all = self.3.lock().unwrap();
        let fits = |b: &Vec<u8>| (n..=n + n / 4).contains(&b.capacity());
        let found = all.iter().position(fits).and_then(|at| all.remove(at));
        drop(all);
        let Some(mut found) = found else { return vec![0; n] };
        found.resize(n, 0);
        found
    }
    /// Keeps it for `spare`, with no more than `most` bytes in all.
    fn keep(&self, bytes: Vec<u8>, most: usize) {
        if bytes.len() < 256 * 256 * 4 {
            return;
        }
        let mut all = self.3.lock().unwrap();
        all.push_back(bytes);
        while all.iter().map(Vec::capacity).sum::<usize>() > most {
            all.pop_front();
        }
    }
    /// No text moved in this picture: the memory kept for that isn't needed.
    pub fn still(&mut self) {
        *self.3.get_mut().unwrap() = Default::default();
    }
    /// Takes the next text in place of the last.
    fn take(&mut self, g: Grid, next: Vec<Patch>, mark: u32, changed: Option<Rect>) {
        let last = std::mem::replace(&mut self.0, next).into_iter().map(|p| (p.0, p));
        self.2.extend(last);
        let rest = std::mem::take(&mut self.2);
        self.1 = mark;
        let stays = changed.map_or(Vec::new(), |changed| left(rest.iter().map(|(r, _)| *r), changed));
        let mut used = HashMap::new();
        for (n, area) in &stays {
            *used.entry(Arc::as_ptr(&rest[*n].1.1)).or_insert(0) += area.w * area.h;
        }
        for (n, area) in stays {
            let from = &rest[n].1;
            // A few small pieces don't hold on to a page. While more of it is needed, copies
            // of them free nothing: in StarCraft II they took up to 15 ms of a picture.
            let from = if used[&Arc::as_ptr(&from.1)] * 4 < from.0.w * from.0.h && area != from.0 {
                let of = Patches(Vec::new(), 0, vec![(area, from.clone())], Spare::default());
                (area, Arc::new(before(&of.known(), area, area.y, area.h)))
            } else {
                from.clone()
            };
            self.2.push((area, from));
        }
        for (_, (_, pixels)) in rest {
            if let Ok(pixels) = Arc::try_unwrap(pixels) {
                self.keep(pixels, spares(g));
            }
        }
    }
    pub fn decode(
        &mut self,
        session: &mut video::Session,
        g: Grid,
        bytes: &[u8],
        canvas: &Canvas,
    ) -> Result<Vec<u8>> {
        let (rect, pixels) = self.beside(g, bytes, canvas, |rect, unit| {
            session.region_decode(rect.size(), unit, bytes[0] & AV1 != 0)
        })?;
        let mut out = if rect == Rect::full(g) {
            pixels
        } else {
            let mut frame = vec![0; g.w * g.h * 4];
            rect.write(g, &mut frame, &pixels);
            frame
        };
        for (r, raw) in &self.0 {
            r.write(g, &mut out, raw)
        }
        Ok(out)
    }
    /// Takes the patches while `work` decodes the picture under them.
    pub fn beside<T>(
        &mut self,
        g: Grid,
        bytes: &[u8],
        canvas: &Canvas,
        work: impl FnOnce(Rect, &[u8]) -> Result<T>,
    ) -> Result<(Rect, T)> {
        let (rect, unit, list) = split(g, bytes)?;
        let Some(list) = list else {
            self.still();
            return Ok((rect, work(rect, &unit)?));
        };
        let (next, done) = std::thread::scope(|s| {
            let next = s.spawn(|| self.load(g, list, canvas));
            let done = work(rect, &unit);
            (next.join().unwrap_or(Err(-1)), done)
        });
        next?;
        Ok((rect, done?))
    }
    #[cfg(any(test, not(target_vendor = "apple")))]
    pub fn parse(&mut self, g: Grid, bytes: &[u8], canvas: &Canvas) -> Result<(Rect, Vec<u8>)> {
        let (rect, unit, list) = split(g, bytes)?;
        match list {
            Some(list) => self.load(g, list, canvas)?,
            None => self.still(),
        }
        Ok((rect, unit))
    }
    fn load(&mut self, g: Grid, (n, list): (u8, &[u8]), canvas: &Canvas) -> Result<()> {
        let (pieces, mark, changed) = self.read(g, n, list, canvas)?;
        let moves = pieces.iter().any(|(_, p)| matches!(p, Piece::Moved(..)));
        let next = unpack(g, pieces, self)?;
        self.take(g, next, mark, changed);
        if !moves {
            self.still();
        }
        Ok(())
    }
    /// The `n` patches in `list`.
    fn read<'a>(&mut self, g: Grid, n: u8, list: &'a [u8], canvas: &Canvas) -> Result<List<'a>> {
        let mut bytes = list;
        let mut pieces = Vec::new();
        let mut area = 0;
        let mut changed = None;
        for _ in 0..n {
            let index = take(&mut bytes, 1)?[0];
            if index == CANVAS && pieces.is_empty() {
                let len = word(&mut bytes)? as usize;
                let data = take(&mut bytes, len)?;
                let raw = zstd::bulk::decompress(data, 4 * g.len()).map_err(|_| -2)?;
                let versions: Vec<_> = raw.as_chunks().0.iter().map(|v| u32::from_le_bytes(*v)).collect();
                let page = (Rect::full(g), canvas.recall(&versions)?);
                let held: Vec<_> = versions.iter().map(|v| *v != 0).collect();
                self.0.clear();
                self.1 = crc32fast::hash(data);
                self.2 = merge(Rect::full(g), SIDE, &held).into_iter().map(|r| (r, page.clone())).collect();
                continue;
            }
            if index == STAYS && pieces.is_empty() && changed.is_none() {
                // Nothing is in the box if all of it stays.
                let [x, y, w, h] = [short(&mut bytes)?, short(&mut bytes)?, short(&mut bytes)?, short(&mut bytes)?];
                let r = Rect { x, y, w, h };
                if !Rect::full(g).contains(r) || word(&mut bytes)? != self.1 {
                    return Err(-1);
                }
                changed = Some(r);
                continue;
            }
            let prev = if index >= STAYS {
                None
            } else {
                Some(self.0.get(index as usize).ok_or(-1)?)
            };
            let r = if let Some((r, _)) = prev {
                *r
            } else {
                Rect::parse(g, &mut bytes)?
            };
            area += r.w * r.h;
            if area > g.w * g.h {
                return Err(-1);
            }
            let piece = if let Some((_, raw)) = prev {
                Piece::Same(raw.clone())
            } else {
                let len = word(&mut bytes)? as usize;
                let mut data = take(&mut bytes, len)?;
                if index == WHOLE {
                    Piece::Packed(data)
                } else {
                    if index != MOVED || word(&mut data)? != self.1 {
                        return Err(-1);
                    }
                    let by = [short(&mut data)?, short(&mut data)?].map(|n| (n as u16 as i16).into());
                    let [y, h] = [short(&mut data)?, short(&mut data)?];
                    if h > BEFORE || y + h > g.h {
                        return Err(-1);
                    }
                    Piece::Moved(by, [y, h], data)
                }
            };
            pieces.push((r, piece));
        }
        Ok((pieces, crc32fast::hash(list), changed))
    }
}
/// A unit's box, its picture, and its patches as they came, with their number. The
/// decoder gets the picture before any text is unpacked.
type Split<'a> = (Rect, Vec<u8>, Option<(u8, &'a [u8])>);
fn split(g: Grid, mut bytes: &[u8]) -> Result<Split<'_>> {
    let flags = take(&mut bytes, 1)?[0];
    let rect = Rect::parse(g, &mut bytes)?;
    if (rect.w | rect.h) & 1 != 0 {
        return Err(-1);
    }
    let n = take(&mut bytes, 1)?[0];
    let mut list = None;
    if n != 255 {
        if usize::from(n) > PATCHES {
            return Err(-1);
        }
        let all = bytes;
        for _ in 0..n {
            match take(&mut bytes, 1)?[0] {
                STAYS => drop(take(&mut bytes, 12)?),
                index if index == CANVAS || index > STAYS => {
                    if index != CANVAS {
                        Rect::parse(g, &mut bytes)?;
                    }
                    let len = word(&mut bytes)? as usize;
                    take(&mut bytes, len)?;
                }
                _ => {}
            }
        }
        list = Some((n, &all[..all.len() - bytes.len()]));
    }
    let mut unit = vec![flags & 15];
    unit.extend(bytes);
    Ok((rect, unit, list))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_picture_round_trip() {
        let g = Grid { w: 1920, h: 1080 };
        let unit = vec![2, 1, 2];
        assert_eq!(
            full_unit(g, &wrap(g, false, unit.clone())).unwrap(),
            vec![REGION | 2, 1, 2]
        );
    }

    #[test]
    fn reject_out_of_bounds_and_missing_patch_reference() {
        let g = Grid { w: 128, h: 128 };
        let mut t = Patches::default();
        let mut session = video::Session::default();
        let mut packet = vec![REGION];
        Rect::full(g).pack(&mut packet);
        packet.extend([1, 0, 1]);
        assert_eq!(t.decode(&mut session, g, &packet, &Canvas::default()), Err(-1));
        packet[1] = 2;
        packet[9] = 0;
        assert_eq!(t.decode(&mut session, g, &packet, &Canvas::default()), Err(-1));
    }
}

#[test]
fn the_exact_box_ends_where_the_change_does() {
    let g = Grid { w: 256, h: 512 };
    // Two tiles of the second row, of four.
    let r = Rect::around(g, [5, 6].into_iter());
    assert_eq!(r, Rect { x: 64, y: 64, w: 128, h: 64 });
    let tile = |i| {
        let (x, y, w, h) = g.rect(i);
        Rect { x, y, w, h }
    };
    // The tiles above and below still owe their text.
    let held: Vec<_> = (0..g.len()).filter(|&i| r.contains(tile(i))).collect();
    assert_eq!(held, [5, 6]);
}

#[test]
fn rgb_strokes_share_the_picture_and_its_budget() {
    let g = Grid { w: 192, h: 128 };
    let mut pixels = vec![0; g.w * g.h * 4];
    for row in pixels.chunks_exact_mut(g.w * 4).step_by(8) {
        for x in (40..132).step_by(8) {
            row[x * 4..x * 4 + 4].fill(255);
        }
    }
    let mut unit = wrap(g, false, vec![2, 7, 8]);
    let mut patches = Patches::default();
    let mut crew = Crew::default();
    assert!(protect_text(g, &pixels, &[], Rect::full(g), (128, 128, true), None, &mut Kept::default(), &mut crew).unwrap().is_none());
    let text = protect_text(g, &pixels, &[], Rect::full(g), (32768, 32768, true), None, &mut Kept::default(), &mut crew).unwrap().unwrap();
    assert_eq!(text.attach(&mut unit, 16000, &mut Kept::default()), None);
    assert_eq!(unit, wrap(g, false, vec![2, 7, 8]));
    let text = protect_text(g, &pixels, &[], Rect::full(g), (32768, 32768, true), None, &mut Kept::default(), &mut crew).unwrap().unwrap();
    assert_eq!(text.attach(&mut unit, 32768, &mut Kept::default()), Some(vec![Rect { x: 32, y: 0, w: 108, h: 128 }]));
    let (_, coded) = patches.parse(g, &unit, &Canvas::default()).unwrap();
    assert_eq!(coded, vec![2, 7, 8]);
    assert_eq!(patches.0.len(), 1);
    let mut dst = vec![0; pixels.len()];
    patches.0[0].0.write(g, &mut dst, &patches.0[0].1);
    assert_eq!(dst, pixels);
}

/// Four bands on a large screen, one up to 1080p. If one doesn't fit, none
/// goes out and the whole page is still owed.
#[test]
fn bands_go_together_or_not_at_all() {
    for (g, bands) in [(Grid { w: 2560, h: 1440 }, 4), (Grid { w: 1920, h: 1088 }, 1)] {
        let mut pixels = vec![255; g.w * g.h * 4];
        let mut seed = 7u32;
        for (y, row) in pixels.chunks_exact_mut(g.w * 4).enumerate() {
            for p in row.chunks_exact_mut(4).filter(|_| y % 20 < 13) {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                // Shades on the last quarter only, which pack far worse.
                if seed >> 24 < 24 {
                    let shade = if y * 4 < g.h * 3 { 0 } else { seed >> 16 & 63 };
                    p[..3].fill(shade as u8);
                }
            }
        }
        let empty = wrap(g, false, vec![2, 7, 8]);
        let mut crew = Crew::default();
        let mut unit = empty.clone();
        let all = Rect::full(g);
        let text = protect_text(g, &pixels, &[], all, (9_000_000, 9_000_000, true), None, &mut Kept::default(), &mut crew).unwrap().unwrap();
        let r = text.attach(&mut unit, 9_000_000, &mut Kept::default()).unwrap()[0];
        assert_eq!((r.y, r.h), (0, g.h));
        let mut patches = Patches::default();
        assert_eq!(patches.parse(g, &unit, &Canvas::default()).unwrap().1, vec![2, 7, 8]);
        assert_eq!(patches.0.len(), bands);
        let mut tight = empty.clone();
        let less = unit.len() - 100;
        assert!(protect_text(g, &pixels, &[], all, (less - empty.len(), 0, true), None, &mut Kept::default(), &mut crew).unwrap().is_none());
        let text = protect_text(g, &pixels, &[], all, (less, 0, true), None, &mut Kept::default(), &mut crew).unwrap();
        assert_eq!(text.and_then(|t| t.attach(&mut tight, less, &mut Kept::default())), None);
        assert_eq!(tight, empty);
    }
}

#[test]
fn scrolled_text_is_sent_as_the_last_moved() {
    let g = Grid { w: 640, h: 512 };
    // Lines of made-up letters under a toolbar the page shows through, and a
    // scroll bar beside them.
    let page = |down: usize| {
        let mut p = vec![250; g.w * g.h * 4];
        for y in 0..g.h {
            for x in 0..g.w {
                let line = y + down;
                let letter = (line / 16 * 131 + x / 8).wrapping_mul(2_654_435_761) >> 7;
                let ink = line % 16 < 11 && x % 8 < 6 && letter >> (line % 16 / 2 * 3 + x % 8 / 2) & 1 != 0;
                let at = &mut p[(y * g.w + x) * 4..][..4];
                if y < 64 && (192..448).contains(&x) {
                    let shine = (x * 7 + line * 5) ^ (x * line / 9);
                    at.copy_from_slice(&[shine as u8, (shine / 3) as u8, (x + down) as u8, 255]);
                } else if ink && line / 16 % 2 == 0 && (24..500).contains(&x) || x > 610 && y / 40 == 2 + down / 30 {
                    at.fill(20);
                }
            }
        }
        p
    };
    // A word on every fourth line that the viewer holds and paints itself.
    let words = |down: usize| {
        let rows = (64..g.h).filter(|y| (y + down) % 64 < 11);
        rows.map(|y| ((y * g.w + 96) * 4, 90, [250; 4])).collect::<Vec<_>>()
    };
    let (full, bar) = (Rect::full(g), Rect { x: 192, y: 0, w: 256, h: 64 });
    let mut crew = Crew::default();
    let mut send = |held: bool, down: usize, area: Rect, canvas: Option<(&Canvas, u32)>, kept: &mut Kept| {
        let pixels = page(down);
        let left = if held { words(down) } else { Vec::new() };
        let text = protect_text(g, &pixels, &left, area, (9_000_000, 9_000_000, true), canvas, kept, &mut crew).unwrap().unwrap();
        let mut unit = wrap(g, false, vec![2, 7, 8]);
        let areas = text.attach(&mut unit, 9_000_000, kept).unwrap();
        (pixels, unit, areas)
    };
    let exact = |held: bool, down: usize, viewer: &Patches, pixels: &[u8], areas: &[Rect]| {
        let mut out = pixels.to_vec();
        for (r, raw) in &viewer.0 {
            r.write(g, &mut out, raw);
        }
        for (at, n, _) in words(down).into_iter().filter(|_| held) {
            out[at..][..n * 4].copy_from_slice(&pixels[at..][..n * 4]);
        }
        let size = |areas: &mut dyn Iterator<Item = Rect>| areas.map(|r| r.w * r.h).sum::<usize>();
        size(&mut viewer.0.iter().map(|(r, _)| *r)) == size(&mut areas.iter().copied()) && out == pixels
    };
    let part = Rect { x: 64, y: 128, w: 448, h: 320 };
    for (known, held) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut kept = Kept { on: true, ..Default::default() };
        let mut viewer = Patches::default();
        let mut canvas = Canvas::new(g.w, g.h);
        let first = page(0);
        for i in 0..g.len() {
            canvas.apply(i, &g.read(&first, i), 1 + i as u32 % 2);
        }
        let host = known.then_some((&canvas, 2));
        let mut sizes = Vec::new();
        // Down, up, not at all, in a smaller area, and in a larger one again.
        let steps = [(9, full), (29, full), (60, full), (41, full), (41, full), (47, part), (90, part)];
        for (n, (down, area)) in steps.into_iter().enumerate() {
            // The viewer holds the words from the start, or from the third on.
            let held = held && (n > 1 || !known);
            let (pixels, unit, areas) = send(held, down, area, host, &mut kept);
            assert_eq!(viewer.parse(g, &unit, &canvas).unwrap().1, [2, 7, 8]);
            assert!(exact(held, down, &viewer, &pixels, &areas), "{down}");
            assert_eq!(kept.bare, held && !known);
            let left = areas.iter().all(|a| a.overlap(bar).is_none());
            assert_eq!(left, known || !sizes.is_empty(), "{down}");
            sizes.push(unit.len());
        }
        println!("{sizes:?}");
        let whole = if known { send(false, 9, full, None, &mut Kept::default()).1.len() } else { sizes[0] };
        assert!(sizes[usize::from(!known)..].iter().all(|n| n * 4 < whole), "{whole} {sizes:?}");
        // A few changes leave the page around them known, with text or without.
        for (n, y) in [128, 192, 64].into_iter().enumerate() {
            let area = Rect { x: 128, y, w: 128, h: 64 };
            if n == 1 {
                let mut unit = wrap(g, false, vec![2, 7, 8]);
                kept.stay(&mut unit);
                viewer.parse(g, &unit, &canvas).unwrap();
                assert!(viewer.0.is_empty());
            } else {
                let (pixels, unit, areas) = send(held, 90, area, None, &mut kept);
                viewer.parse(g, &unit, &canvas).unwrap();
                assert!(exact(held, 90, &viewer, &pixels, &areas));
            }
        }
        let (pixels, unit, areas) = send(held, 99, full, None, &mut kept);
        viewer.parse(g, &unit, &canvas).unwrap();
        assert!(exact(held, 99, &viewer, &pixels, &areas));
        assert!(unit.len() * 3 < whole, "{} {whole}", unit.len());
        // One that never went out leaves nothing behind.
        kept.clear();
        send(held, 5, full, host, &mut Kept { on: true, ..Default::default() });
        let text = protect_text(g, &page(9), &[], full, (9_000_000, 9_000_000, true), host, &mut kept, &mut Crew::default());
        assert!(text.unwrap().is_some());
        let (pixels, unit, areas) = send(held, 12, full, host, &mut kept);
        viewer.parse(g, &unit, &canvas).unwrap();
        assert!(exact(held, 12, &viewer, &pixels, &areas));
        // A viewer that missed one says so instead of showing something wrong.
        send(held, 100, full, host, &mut kept);
        let (_, unit, _) = send(held, 110, full, host, &mut kept);
        assert!(viewer.parse(g, &unit, &canvas).is_err());
        // After a loss the host starts again.
        kept.clear();
        let (pixels, unit, areas) = send(held, 120, full, host, &mut kept);
        viewer.parse(g, &unit, &canvas).unwrap();
        assert!(exact(held, 120, &viewer, &pixels, &areas));
    }
}

/// A page that already moves, over a link that never has room for all of it at
/// once: what comes in is exact, and stays that as it moves on.
#[test]
fn a_page_that_already_moves_gets_exact_from_where_it_comes_in() {
    let g = Grid { w: 640, h: 512 };
    let page = |down: usize| {
        let mut p = vec![250; g.w * g.h * 4];
        for (n, px) in p.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, line) = (n % g.w, n / g.w + down);
            let letter = (line / 16 * 131 + x / 8).wrapping_mul(2_654_435_761) >> 7;
            if line / 16 % 2 == 0 && line % 16 < 11 && x % 8 < 6 && letter >> (line % 16 / 2 * 3 + x % 8 / 2) & 1 != 0 {
                *px = [20; 4];
            }
        }
        p
    };
    let all = Rect::full(g);
    let mut crew = Crew::default();
    let whole = protect_text(g, &page(0), &[], all, (9_000_000, 0, true), None, &mut Kept::default(), &mut crew);
    let room = whole.unwrap().unwrap().patches.len() / 3;
    let (mut kept, mut viewer) = (Kept { on: true, ..Default::default() }, Patches::default());
    let mut covered = Vec::new();
    for n in 0..12 {
        // One picture has no room even for what is new.
        let (pixels, room) = (page(n * 80), if n == 9 { room / 8 } else { room });
        let text = protect_text(g, &pixels, &[], all, (room, room, false), None, &mut kept, &mut crew).unwrap();
        let mut unit = wrap(g, false, vec![2, 7, 8]);
        let areas = text.and_then(|t| t.attach(&mut unit, room + 100, &mut kept)).unwrap_or_default();
        viewer.parse(g, &unit, &Canvas::default()).unwrap();
        let mut out = pixels.clone();
        for (r, raw) in &viewer.0 {
            r.write(g, &mut out, raw);
        }
        assert!(out == pixels, "{n}");
        covered.push(areas.iter().map(|r| r.w * r.h).sum::<usize>() * 100 / (g.w * g.h));
    }
    println!("{covered:?}");
    assert_eq!(covered[0], 0);
    assert!(covered[1] >= 15 && covered[7..9] == [100, 100], "{covered:?}");
    assert!((70..100).contains(&covered[9]) && covered[10] > 70, "{covered:?}");
}

/// Looking for what moved costs milliseconds on several threads, and most of a game
/// stands still between two pictures, where something is found every time.
#[test]
fn a_game_is_seldom_searched_for_what_moved() {
    let g = Grid { w: 1280, h: 768 };
    // A quarter of the squares moves.
    let game = |n: usize| -> Vec<u8> {
        let shade = |x: usize, y: usize| 40 + ((x / 7 * 31 + y / 5 * 17) % 90) as u8 + ((y * 2000 + x).wrapping_mul(2_654_435_761) >> 13 & 31) as u8;
        let at = |x: usize, y: usize| shade(if x / 64 % 2 + y / 64 % 2 == 0 { x + n * 9 } else { x }, y);
        (0..g.w * g.h).flat_map(|k| { let v = at(k % g.w, k / g.w); [v, v / 2 + 40, v, 255] }).collect()
    };
    let mut canvas = Canvas::new(g.w, g.h);
    for i in 0..g.len() {
        canvas.apply(i, &g.read(&game(0), i), 1);
    }
    let (mut kept, mut crew) = (Kept { on: true, ..Default::default() }, Crew::default());
    let mut looked = Vec::new();
    for n in 1..240 {
        let rested = kept.rest.0 > 0;
        let room = (90_000, 90_000, false);
        let text = protect_text(g, &game(n), &[], Rect::full(g), room, Some((&canvas, 1)), &mut kept, &mut crew).unwrap();
        assert!(!rested || text.is_none());
        if !rested {
            looked.push(n);
        }
    }
    assert_eq!(looked, [1, 17, 48, 109, 230]);
}

/// The Steam Deck's viewer unpacked a page's text before its decoder got the picture
/// under it, for up to 20 ms.
#[test]
fn a_picture_does_not_wait_for_its_text() {
    let g = Grid { w: 640, h: 512 };
    let page = |down: usize| {
        let mut p = vec![250; g.w * g.h * 4];
        for (k, at) in p.chunks_exact_mut(4).enumerate() {
            let (x, line) = (k % g.w, k / g.w + down);
            if line % 16 < 11 && x % 8 < 6 && ((line / 16 * 131 + x / 8) * 40_503) >> (line % 16 / 2 * 3 + x % 8 / 2) & 1 != 0 {
                at.fill(20);
            }
        }
        p
    };
    let (mut kept, mut crew) = (Kept { on: true, ..Default::default() }, Crew::default());
    let mut canvas = Canvas::new(g.w, g.h);
    let first = page(0);
    for i in 0..g.len() {
        canvas.apply(i, &g.read(&first, i), 1);
    }
    let mut viewer = Patches::default();
    // The first is on the canvas, the second in the one before.
    for down in [37, 74] {
        let pixels = page(down);
        let room = (9_000_000, 9_000_000, true);
        let text = protect_text(g, &pixels, &[], Rect::full(g), room, Some((&canvas, 1)), &mut kept, &mut crew);
        let mut unit = wrap(g, false, vec![2, 7, 8]);
        text.unwrap().unwrap().attach(&mut unit, 9_000_000, &mut kept).unwrap();
        assert_eq!(split(g, &unit).unwrap().1, [2, 7, 8]);
        // Without its text's versions the canvas can't be copied. The picture was there before.
        if down == 37 {
            let mut shown = false;
            let empty = Canvas::new(g.w, g.h);
            let failed = Patches::default().beside(g, &unit, &empty, |_, coded| {
                shown = coded == [2, 7, 8];
                Ok(())
            });
            assert!(shown && failed.is_err());
        }
        let (r, coded) = viewer.beside(g, &unit, &canvas, |_, coded| Ok(coded.to_vec())).unwrap();
        assert_eq!((r, coded), (Rect::full(g), vec![2, 7, 8]));
        assert!(!viewer.0.is_empty());
        for (r, raw) in &viewer.0 {
            for (row, y) in raw.chunks_exact(r.w * 4).zip(r.y..) {
                assert!(row == &pixels[(y * g.w + r.x) * 4..][..r.w * 4]);
            }
        }
    }
}

/// Text that moved comes out the same from memory with something else in it, which stays
/// small and is gone with the first picture without such text.
#[test]
fn moved_text_is_written_over_what_was_there() {
    let g = Grid { w: 2560, h: 1440 };
    let page = |down: usize| {
        let mut p = vec![250; g.w * g.h * 4];
        for (n, at) in p.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, line) = (n % g.w, n / g.w + down);
            // Lines of letters, and a bar that stands still.
            if n / g.w < 64 || line % 16 < 11 && x % 8 < 6 && ((line / 16 * 131 + x / 8) * 40_503) >> (line % 16 / 2 * 3 + x % 8 / 2) & 1 != 0 {
                *at = [20, (x / 40) as u8, 60, 255];
            }
        }
        p
    };
    let (mut kept, mut crew) = (Kept { on: true, ..Default::default() }, Crew::default());
    let mut canvas = Canvas::new(g.w, g.h);
    let first = page(0);
    for i in 0..g.len() {
        canvas.apply(i, &g.read(&first, i), 1);
    }
    let mut viewers = [Patches::default(), Patches::default()];
    let mut moved = 0;
    for n in 1..6 {
        let pixels = page(n * 37);
        // The box changes its size, too.
        let changed = Rect { x: 0, y: 0, w: g.w - n / 3 * 640, h: g.h };
        let room = (9_000_000, 9_000_000, true);
        let text = protect_text(g, &pixels, &[], changed, room, Some((&canvas, 1)), &mut kept, &mut crew);
        let text = text.unwrap().unwrap();
        moved += usize::from(text.moved);
        let mut unit = wrap(g, false, vec![2, 7, 8]);
        text.attach(&mut unit, 9_000_000, &mut kept).unwrap();
        for old in viewers[1].3.get_mut().unwrap() {
            old.fill(0xAA);
        }
        viewers[0].still();
        for viewer in &mut viewers {
            viewer.parse(g, &unit, &canvas).unwrap();
        }
        let [fresh, used] = &viewers;
        assert_eq!(fresh.0.len(), used.0.len());
        for ((r, a), (s, b)) in fresh.0.iter().zip(&used.0) {
            assert!(r == s && a == b, "{n}: {r:?}");
            for y in 0..r.h {
                assert!(a[y * r.w * 4..][..r.w * 4] == *at(&pixels, g, *r, r.y + y), "{n}: row {y} of {r:?}");
            }
        }
        let held: usize = used.3.lock().unwrap().iter().map(Vec::capacity).sum();
        assert!(held > 0 && held <= spares(g), "{n}: {held}");
    }
    assert!(moved >= 4, "{moved}");
    viewers[1].parse(g, &wrap(g, false, vec![2, 7, 8]), &canvas).unwrap();
    assert!(viewers[1].3.get_mut().unwrap().is_empty());
}

/// How long a viewer takes to unpack the text of pages of letters and photos
/// that scroll or stand still while something small changes.
#[test]
#[ignore = "prints times"]
fn timed_text_at_the_viewer() {
    for g in [Grid { w: 1920, h: 1080 }, Grid { w: 3440, h: 1440 }] {
        for (name, photos, step) in [("letters scroll", false, 37), ("photos scroll", true, 37), ("photos, in place", true, 0), ("letters begin", false, 37), ("photos begin", true, 37)] {
            let page = |down: usize| {
                let mut p = vec![250; g.w * g.h * 4];
                for y in 0..g.h {
                    for x in 40..g.w - 40 {
                        let line = y + down * step;
                        let at = &mut p[(y * g.w + x) * 4..][..4];
                        let noise = (line * 640 + x).wrapping_mul(2_654_435_761) >> 13;
                        if photos && line % 330 >= 192 {
                            let shade = |c: usize| (60 + 40 * c + line % 138 / 2 + (noise >> (5 * c)) % 15) as u8;
                            at.copy_from_slice(&[shade(0), shade(1), shade(2), 255]);
                        } else if line % 16 < 11 && x % 8 < 6 && ((line / 16 * 131 + x / 8) * 40_503) >> (line % 16 / 2 * 3 + x % 8 / 2) & 1 != 0 {
                            at.fill(20 + (step == 0 && y / 64 == down % 9) as u8 * 40);
                        }
                    }
                }
                p
            };
            let (mut kept, mut crew) = (Kept { on: true, ..Default::default() }, Crew::default());
            let mut canvas = Canvas::new(g.w, g.h);
            let first = page(0);
            for i in 0..g.len() {
                canvas.apply(i, &g.read(&first, i), 1);
            }
            let mut viewer = Patches::default();
            let (mut times, mut bytes, mut pieces, mut spent) = (Vec::new(), 0, 0, 0.);
            for n in 1..40 {
                // The first picture after a pause: the page is on the canvas.
                let first = name.ends_with("begin");
                if first {
                    (kept, viewer) = (Kept { on: true, ..Default::default() }, Patches::default());
                }
                let down = if first { 1 + n % 2 } else { n };
                let pixels = page(down);
                let room = (9_000_000, 9_000_000, true);
                let Some(text) = protect_text(g, &pixels, &[], Rect::full(g), room, Some((&canvas, 1)), &mut kept, &mut crew).unwrap() else { continue };
                let mut unit = wrap(g, false, vec![2, 7, 8]);
                let Some(areas) = text.attach(&mut unit, 9_000_000, &mut kept) else { continue };
                (bytes, pieces) = (bytes + unit.len(), areas.len());
                let (t, used) = (std::time::Instant::now(), processors());
                viewer.parse(g, &unit, &canvas).unwrap();
                spent += processors() - used;
                times.push(t.elapsed().as_secs_f64() * 1e3);
            }
            times.sort_by(f64::total_cmp);
            let n = times.len();
            if n > 0 {
                println!("T {}x{} {name}: {n} pictures, {} kB, {pieces} pieces: middle {:.1} ms, slowest tenth {:.1}, longest {:.1}, of all processors {:.1}", g.w, g.h, bytes / n / 1000, times[n / 2], times[n * 9 / 10], times[n - 1], spent / n as f64);
            }
        }
    }
}
/// Milliseconds that all threads of this process have worked, so far.
#[cfg(test)]
fn processors() -> f64 {
    unsafe extern "C" {
        fn clock() -> std::ffi::c_long;
    }
    unsafe { clock() as f64 / 1e3 }
}

/// A tile with the edge of a photo in it is taken for text. The photo's grain went
/// out exactly with it: 238 kB for the row where a photo came in at 1920x1080.
#[test]
fn the_edge_of_a_photo_is_not_text() {
    let g = Grid { w: 640, h: 512 };
    // Three lines of letters, a photo of 90 rows, and so on.
    let page = |down: usize| {
        let mut p = vec![250; g.w * g.h * 4];
        for y in 0..g.h {
            for x in 40..600 {
                let line = y + down;
                let at = &mut p[(y * g.w + x) * 4..][..4];
                let noise = (line * 640 + x).wrapping_mul(2_654_435_761) >> 13;
                if line % 138 >= 48 {
                    let shade = |c: usize| (60 + 40 * c + line % 138 / 2 + (noise >> (5 * c)) % 15) as u8;
                    at.copy_from_slice(&[shade(0), shade(1), shade(2), 255]);
                } else if line % 16 < 11 && x % 8 < 6 && ((line / 16 * 131 + x / 8) * 40_503) >> (line % 16 / 2 * 3 + x % 8 / 2) & 1 != 0 {
                    at.fill(20);
                }
            }
        }
        p
    };
    let (mut kept, mut crew) = (Kept { on: true, ..Default::default() }, Crew::default());
    let mut canvas = Canvas::new(g.w, g.h);
    let first = page(0);
    for i in 0..g.len() {
        canvas.apply(i, &g.read(&first, i), 1);
    }
    let (mut lines, mut exact) = (0, 0);
    for down in (37..900).step_by(37) {
        let pixels = page(down);
        let room = (9_000_000, 9_000_000, true);
        let text = protect_text(g, &pixels, &[], Rect::full(g), room, Some((&canvas, 1)), &mut kept, &mut crew);
        let text = text.unwrap().unwrap();
        let mut unit = wrap(g, false, vec![2, 7, 8]);
        let areas = text.attach(&mut unit, 9_000_000, &mut kept).unwrap();
        // It was 38 to 54 kB.
        assert!(unit.len() < 32_000, "{down}: {} bytes", unit.len());
        // Lines of letters that were there before are exact.
        let there = |y: &usize| (y + down) % 138 < 32 && *y < g.h - 96;
        let known = |y| areas.iter().any(|r| r.contains(Rect { x: 128, y, w: 384, h: 1 }));
        lines += (0..g.h).filter(there).count();
        exact += (0..g.h).filter(there).filter(|y| known(*y)).count();
    }
    assert!(exact * 10 > lines * 9, "{exact} of {lines} rows of letters exact");
}

/// What a scrolling page costs when the threads rest between two pictures.
#[test]
#[ignore = "prints times"]
fn timed_scroll_with_rests() {
    let g = Grid { w: 3440, h: 1440 };
    let r = Rect { x: 1088, y: 64, w: 1088, h: 1344 };
    let draw = |down: usize| -> Vec<u8> {
        let mut p = vec![255u8; g.w * g.h * 4];
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                let v = y + down;
                let glyph = ((x / 9) as u32).wrapping_mul(0x9e37_79b1) ^ ((v / 20) as u32).wrapping_mul(0x85eb_ca6b);
                let glyph = (glyph ^ glyph >> 15).wrapping_mul(0xc2b2_ae35) >> 27;
                let dot = glyph.wrapping_mul(0x0101_4567).rotate_left((x % 9 * 3 + v % 20) as u32);
                if v % 20 < 13 && x % 9 < 7 && dot & 3 == 0 {
                    p[(y * g.w + x) * 4..][..4].copy_from_slice(&[(dot >> 8) as u8 & 0xf0, 40, 40, 255]);
                }
            }
        }
        p
    };
    let pages: Vec<_> = (0..60).map(|n| draw(n * 23)).collect();
    for (rest, new) in [(0, 0), (0, 1), (0, 2), (8, 0), (8, 1), (8, 2), (8, 0), (8, 2)] {
        let mut canvas = Canvas::new(g.w, g.h);
        for i in 0..g.len() {
            canvas.apply(i, &g.read(&pages[0], i), 1);
        }
        let (mut kept, mut crew, mut aside) = (Kept { on: true, ..Default::default() }, Crew::default(), Crew::default());
        let (mut took, mut some) = (vec![], 0);
        for _ in 0..4 {
            for p in &pages {
                std::thread::sleep(std::time::Duration::from_millis(rest));
                let t = std::time::Instant::now();
                let mut go = || protect_text(g, p, &[], r, (90_000, 90_000, false), Some((&canvas, 1)), &mut kept, &mut crew).unwrap().is_some();
                let got = match new {
                    0 => std::thread::scope(|s| s.spawn(go).join().unwrap()),
                    1 => go(),
                    _ => {
                        let mut got = false;
                        // The encoder takes about 4.5 ms meanwhile, and rests.
                        aside.beside(|| got = go(), |_| std::thread::sleep(std::time::Duration::from_millis(1)));
                        got
                    }
                };
                took.push(t.elapsed().as_secs_f64() * 1e3);
                some += usize::from(got);
            }
        }
        took.sort_by(f64::total_cmp);
        println!("T rest {rest} {}: {:.1} | {:.1} ms, text in {some} of {}", ["new thread", "same thread", "kept thread"][new], took[took.len() / 2], took[took.len() * 95 / 100], took.len());
    }
}
#[test]
fn what_is_left_of_a_page_is_copied_only_when_that_frees_it() {
    let full = Rect { x: 0, y: 0, w: 2560, h: 1440 };
    let page = Arc::new((0..full.w * full.h).flat_map(|n| (n as u32).to_le_bytes()).collect::<Vec<u8>>());
    let mut text = Patches(vec![(full, page.clone())], 1, Vec::new(), Spare::default());
    // Letters in the middle: four pieces stay, and each is less than a quarter of the page.
    let small = Rect { x: 640, y: 320, w: 1280, h: 800 };
    let one = |r: Rect| vec![(r, Arc::new(vec![7; r.w * r.h * 4]))];
    text.take(Grid { w: full.w, h: full.h }, one(small), 2, Some(small));
    assert_eq!(text.2.len(), 4);
    assert!(text.2.iter().all(|(a, (_, p))| a.w * a.h * 4 < full.w * full.h && Arc::ptr_eq(p, &page)));
    let was: Vec<_> = text.2.iter().map(|(a, _)| before(&text.known(), *a, a.y, a.h)).collect();
    assert!(text.2.iter().zip(&was).all(|((a, _), p)| p[..4] == ((a.y * full.w + a.x) as u32).to_le_bytes()));
    // Hardly anything is left of it: that is copied, and the page is free.
    let most = Rect { h: 1400, ..full };
    text.take(Grid { w: full.w, h: full.h }, one(most), 3, Some(most));
    assert_eq!(Arc::strong_count(&page), 1);
    let foot = Rect { y: 1400, h: 40, ..full };
    assert_eq!(text.2.len(), 1);
    assert!(before(&text.known(), foot, 1400, 40) == page[1400 * full.w * 4..]);
}
