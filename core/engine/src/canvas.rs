//! Versioned 64-pixel tiles. A frame generation is also the new version
//! of every tile it writes, so one cumulative ACK covers all its writes.
use crate::api::{Capture, Result};
use crate::background::{self, BACKGROUND};
use crate::cache::{Cache, PUT, SLOTS, USE};
use crate::crew::Crew;
use crate::video::{self, VIDEO};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

/// Pixels that a viewer's last text may share. Whoever changes them meanwhile makes a
/// copy first.
#[derive(Clone, Default, Debug)]
pub struct Page(Arc<Vec<u8>>);
#[cfg(test)]
impl<T: std::ops::Deref<Target = [u8]>> PartialEq<T> for Page {
    fn eq(&self, other: &T) -> bool {
        self.0[..] == other[..]
    }
}
impl From<Vec<u8>> for Page {
    fn from(pixels: Vec<u8>) -> Self {
        Self(pixels.into())
    }
}
impl std::ops::Deref for Page {
    type Target = Vec<u8>;
    fn deref(&self) -> &Vec<u8> {
        &self.0
    }
}
impl std::ops::DerefMut for Page {
    fn deref_mut(&mut self) -> &mut Vec<u8> {
        Arc::make_mut(&mut self.0)
    }
}

/// What a tile was before: its own pixels, or a whole page it was part of.
#[derive(Clone)]
enum Old {
    Tile(Vec<u8>),
    Page(Page),
}
impl Old {
    fn pixels(&self, g: Grid, i: usize) -> std::borrow::Cow<'_, [u8]> {
        match self {
            Self::Tile(pixels) => pixels.into(),
            Self::Page(page) => g.read(page, i).into(),
        }
    }
}

// Keep the ordered layout stable for packetization and pacing. The last
// word is reserved and must be zero, including in compact frames.
pub const FRAME_HEADER: usize = 20;
const LEGACY_SURFACE: u32 = 1 << 26;
pub const BATCH: u32 = 1 << 25;
// Ordered chunks can advance prediction while the viewer retains the
// previous picture. Only the last REFINE publishes the accumulated pass.
const MORE: u32 = 1 << 24;
const REFINE: u32 = 1 << 30;
// A video unit carries a glyph section after it.
pub const GLYPHS: u32 = 1 << 23;
const PRIOR: u8 = 8;
/// What tile_op() gives, by tile.
type Packed = std::collections::HashMap<usize, (Vec<u8>, usize)>;
pub const SIDE: usize = 64;
// A tile unchanged for this long is not part of the motion beside it.
const SETTLED: u64 = 250 * crate::MS;
// Links, in bytes a second, where moving text takes its own part of each
// picture's share. Below the first, its shapes would cost the motion more
// than they give.
const SLICE_FROM: u64 = 1_500_000 / 8;
const SLICE_UP_TO: u64 = 2_500_000 / 8;
#[derive(Clone, Copy, Default)]
pub struct Grid {
    pub w: usize,
    pub h: usize,
}
impl Grid {
    pub fn len(self) -> usize {
        self.w.div_ceil(SIDE) * self.h.div_ceil(SIDE)
    }
    pub fn rect(self, i: usize) -> (usize, usize, usize, usize) {
        let cols = self.w.div_ceil(SIDE);
        let (x, y) = (i % cols * SIDE, i / cols * SIDE);
        (x, y, SIDE.min(self.w - x), SIDE.min(self.h - y))
    }
    pub fn movie_rect(self, i: usize, half: bool) -> (usize, usize, usize, usize) {
        let (x, y, w, h) = self.rect(i);
        if half {
            (x / 2, y / 2, w.div_ceil(2), h.div_ceil(2))
        } else {
            (x, y, w, h)
        }
    }
    pub fn read(self, pixels: &[u8], i: usize) -> Vec<u8> {
        self.read_movie(pixels, i, false)
    }
    /// All tiles.
    pub(crate) fn cut(self, pixels: &[u8], crew: &mut Crew) -> Vec<Vec<u8>> {
        let tiles: Vec<_> = (0..self.len()).map(|_| Mutex::new(Vec::new())).collect();
        crew.run(self.len(), &|i| *tiles[i].lock().unwrap() = self.read(pixels, i));
        tiles.into_iter().map(|t| t.into_inner().unwrap()).collect()
    }
    fn read_movie(self, pixels: &[u8], i: usize, half: bool) -> Vec<u8> {
        let (x, y, w, h) = self.movie_rect(i, half);
        let stride = if half { video::half(self).w } else { self.w };
        let mut tile = Vec::with_capacity(w * h * 4);
        for row in y..y + h {
            let a = (row * stride + x) * 4;
            tile.extend_from_slice(&pixels[a..a + w * 4]);
        }
        tile
    }
    pub fn write(self, pixels: &mut [u8], i: usize, tile: &[u8]) {
        let (x, y, w, h) = self.rect(i);
        for row in 0..h {
            let a = ((y + row) * self.w + x) * 4;
            pixels[a..a + w * 4].copy_from_slice(&tile[row * w * 4..][..w * 4]);
        }
    }
}
pub fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (v, rest) = b.split_at_checked(n).ok_or(-1)?;
    *b = rest;
    Ok(v)
}
pub fn word(b: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(take(b, 4)?.try_into().unwrap()))
}
pub fn short(b: &mut &[u8]) -> Result<usize> {
    Ok(u16::from_le_bytes(take(b, 2)?.try_into().unwrap()) as usize)
}
#[derive(Default)]
pub struct Canvas {
    pub grid: Grid,
    pub pixels: Page,
    /// The page before, and which tiles have changed since (`unshare`).
    spare: Option<(Page, Vec<bool>)>,
    pub versions: Vec<u32>,
    // Keep up to six previous exact writes per tile. Some compositors
    // alternate between incomplete and finished paints of a text run.
    history: Vec<Vec<(u32, Old)>>,
    pub generation: u32,
    dictionary: Option<crate::codec::Dictionary>,
    pub colour: u32,
}
impl Canvas {
    pub fn new(w: usize, h: usize) -> Self {
        let grid = Grid { w, h };
        Self {
            grid,
            pixels: vec![0; w * h * 4].into(),
            versions: vec![0; grid.len()],
            history: vec![Vec::new(); grid.len()],
            ..Self::default()
        }
    }
    // Both peers derive the dictionary from the same committed first frame.
    fn commit(&mut self, generation: u32) {
        self.generation = generation;
        if generation == 1 {
            self.dictionary = crate::codec::Dictionary::train(self.grid, &self.pixels);
        }
    }
    /// The version of each tile that the viewer confirmed, 0 for the others.
    pub(crate) fn confirmed(&self, acked: u32) -> Vec<u32> {
        let held = |&v: &u32| if (1..=acked).contains(&v) { v } else { 0 };
        self.versions.iter().map(held).collect()
    }
    /// The whole picture in these versions, black where they are 0.
    pub(crate) fn recall(&self, versions: &[u32]) -> Result<Arc<Vec<u8>>> {
        // Usually it's the canvas as it is. A copy took 5 ms on a Steam Deck.
        if versions.len() == self.versions.len() && versions.iter().zip(&self.versions).all(|(v, now)| *v == 0 || v == now) {
            return Ok(self.pixels.0.clone());
        }
        let mut out = vec![0; self.pixels.len()];
        for (i, tile) in self.held(versions)? {
            self.grid.write(&mut out, i, &tile);
        }
        Ok(out.into())
    }
    /// The tiles in these versions, without those that are 0.
    pub(crate) fn held(&self, versions: &[u32]) -> Result<Vec<(usize, Vec<u8>)>> {
        if versions.len() != self.grid.len() {
            return Err(-1);
        }
        let tile = |(i, &v): (usize, &u32)| {
            if self.versions[i] == v {
                return Ok((i, self.grid.read(&self.pixels, i)));
            }
            let old = self.history[i].iter().find(|(o, _)| *o == v).ok_or(-1)?;
            Ok((i, old.1.pixels(self.grid, i).into_owned()))
        };
        versions.iter().enumerate().filter(|(_, v)| **v != 0).map(tile).collect()
    }
    /// The version of a tile in which both sides hold these exact pixels.
    fn shown_before(&self, i: usize, tile: &[u8], acked: u32) -> Option<u32> {
        let held = |v: &u32| (1..=acked).contains(v);
        if held(&self.versions[i]) && self.grid.read(&self.pixels, i) == tile {
            return Some(self.versions[i]);
        }
        let mut old = self.history[i].iter().rev();
        old.find(|(v, old)| held(v) && *old.pixels(self.grid, i) == *tile).map(|&(v, _)| v)
    }
    pub(crate) fn apply(&mut self, i: usize, data: &[u8], generation: u32) {
        let last = (self.versions[i] != 0 && generation != 0).then(|| self.grid.read(&self.pixels, i));
        self.replace(i, data, generation, last);
    }
    /// What `replace` needs of each of these tiles, once each.
    pub(crate) fn last(&self, tiles: &[usize], generation: u32, crew: &mut Crew) -> std::vec::IntoIter<Option<Vec<u8>>> {
        let out: Vec<_> = tiles.iter().map(|_| Mutex::new(None)).collect();
        crew.run(tiles.len(), &|n| {
            let i = tiles[n];
            if self.versions[i] != 0 && generation != 0 {
                *out[n].lock().unwrap() = Some(self.grid.read(&self.pixels, i));
            }
        });
        out.into_iter().map(|t| t.into_inner().unwrap()).collect::<Vec<_>>().into_iter()
    }
    pub(crate) fn replace(&mut self, i: usize, data: &[u8], generation: u32, last: Option<Vec<u8>>) {
        let old = self.versions[i];
        let entries = &mut self.history[i];
        if let Some(last) = last {
            if entries.len() == 6 {
                entries.remove(0);
            }
            entries.push((old, Old::Tile(last)));
        } else {
            entries.clear();
        }
        self.unshare();
        self.grid.write(&mut self.pixels, i, data);
        if let Some((_, changed)) = &mut self.spare {
            changed[i] = true;
        }
        self.versions[i] = generation;
    }
    /// A page of its own to write to, while a text still needs this one as it is. A copy of
    /// it all for one tile took 15 ms at 3440x1440, so the page before is used again.
    fn unshare(&mut self) {
        if Arc::strong_count(&self.pixels.0) == 1 {
            return;
        }
        let next = match self.spare.take() {
            Some((mut page, changed)) if Arc::strong_count(&page.0) == 1 => {
                if 2 * changed.iter().filter(|c| **c).count() > changed.len() {
                    page.copy_from_slice(&self.pixels);
                } else {
                    for i in (0..changed.len()).filter(|&i| changed[i]) {
                        self.grid.write(&mut page, i, &self.grid.read(&self.pixels, i));
                    }
                }
                page
            }
            _ => self.pixels.to_vec().into(),
        };
        self.spare = Some((std::mem::replace(&mut self.pixels, next), vec![false; self.grid.len()]));
    }
    /// All tiles at once, without a copy: `apply` for each took a Steam Deck several
    /// times as long as reading a page. Gives the oldest page back once nobody needs it.
    pub(crate) fn turn(&mut self, pixels: Vec<u8>, generation: u32) -> Option<Vec<u8>> {
        let last = std::mem::replace(&mut self.pixels, pixels.into());
        if let Some((_, changed)) = &mut self.spare {
            changed.fill(true);
        }
        let mut oldest = None;
        for (version, entries) in self.versions.iter_mut().zip(&mut self.history) {
            let old = std::mem::replace(version, generation);
            if old == 0 {
                entries.clear();
                continue;
            }
            if entries.len() == 6 {
                oldest = Some(entries.remove(0).1);
            }
            entries.push((old, Old::Page(last.clone())));
        }
        match oldest {
            Some(Old::Page(Page(page))) => Arc::try_unwrap(page).ok(),
            _ => None,
        }
    }
}

#[test]
fn a_page_turned_at_once_leaves_what_its_tiles_would() {
    let (w, h) = (200, 140);
    let (mut a, mut b) = (Canvas::new(w, h), Canvas::new(w, h));
    let g = a.grid;
    let mut versions = Vec::new();
    // Longer than what is kept, with single tiles between the pages.
    for n in 1..12u32 {
        let page: Vec<u8> = (0..w * h * 4).map(|k| (k as u32).wrapping_mul(2_654_435_761 + 2 * n) as u8).collect();
        if n % 3 == 0 {
            for c in [&mut a, &mut b] {
                c.apply(4, &g.read(&page, 4), n);
            }
        } else {
            (0..g.len()).for_each(|i| b.apply(i, &g.read(&page, i), n));
            a.turn(page, n);
        }
        assert!(a.pixels[..] == b.pixels[..]);
        assert_eq!(a.versions, b.versions);
        versions.push(a.versions.clone());
        for v in &versions {
            assert_eq!(a.recall(v).ok(), b.recall(v).ok());
        }
    }
    assert!(a.recall(&versions[0]).is_err() && a.recall(&versions[7]).is_ok());
}

#[test]
fn a_shared_page_stays_as_it_was_and_is_not_copied_again() {
    let (w, h) = (200, 140);
    let mut c = Canvas::new(w, h);
    let g = c.grid;
    let mut model = vec![0; w * h * 4];
    let mut pages = std::collections::HashSet::new();
    for n in 1..60u32 {
        let versions = c.versions.clone();
        let text = c.recall(&versions).unwrap(); // held while a few tiles change
        let before = model.clone();
        for k in 0..n % 4 {
            let i = ((n * 7 + k * 5) as usize) % g.len();
            let tile = vec![(n + k) as u8; g.rect(i).2 * g.rect(i).3 * 4];
            c.apply(i, &tile, n);
            g.write(&mut model, i, &tile);
        }
        if n == 30 {
            model = (0..w * h * 4).map(|k| (k * 7) as u8).collect();
            c.turn(model.clone(), n);
        }
        assert!(text[..] == before[..] && c.pixels[..] == model[..], "{n}");
        pages.insert(c.pixels.as_ptr());
    }
    assert!(pages.len() <= 4, "{} pages", pages.len()); // two, and two more for the page turned
}

#[test]
#[ignore]
fn time_of_a_tile_on_a_shared_page() {
    let mut c = Canvas::new(3440, 1440);
    let tile = vec![5; 64 * 64 * 4];
    let mut took = Vec::new();
    let mut text = None;
    for n in 1..100u32 {
        text.replace(c.recall(&c.versions).unwrap());
        let from = std::time::Instant::now();
        for i in 0..3 {
            c.apply((n as usize * 13 + i) % 1000, &tile, n);
        }
        took.push(from.elapsed().as_secs_f64() * 1e3);
    }
    println!("SHARED first {:.2} ms", took.remove(0));
    took.sort_by(f64::total_cmp);
    println!("SHARED then {:.2} ms, slowest {:.2}", took[49], took[97]);
    let mut took: Vec<_> = (100..140)
        .map(|n| {
            text.replace(c.recall(&c.versions).unwrap());
            if let Some((_, changed)) = &mut c.spare {
                changed.fill(true);
            }
            let from = std::time::Instant::now();
            c.apply(3, &tile, n);
            from.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    took.sort_by(f64::total_cmp);
    println!("SHARED all changed {:.2} ms, slowest {:.2}", took[20], took[39]);
}

/// Decode as bytes arrive. A busy decoder can miss vsync, so avoid
/// concentrating a whole frame's decode work on its last packet.
#[derive(Default)]
pub struct Staging {
    cut: bool,
    pub(super) decoder: video::Session,
    patches: crate::region::Patches,
    /// Shares out the copying of a picture's tiles.
    pub crew: crate::crew::Crew,
    pub half: bool,
    pub direct: bool,
    #[cfg(target_vendor = "apple")]
    pub metal: bool,
    pub picture: Option<(Grid, Vec<u8>)>,
    /// The video's tiles. One without pixels shows the picture on the
    /// graphics chip: `chip` here, or the one a GPU decoder keeps.
    pub overlay: Vec<Option<Vec<u8>>>,
    #[cfg(target_vendor = "apple")]
    pub chip: Option<video::Picture>,
    #[cfg(target_vendor = "apple")]
    told: bool,
    /// The generation that drew each video tile.
    drawn: Vec<u32>,
    pub decode_cost: u64,
    slots: Vec<Option<Vec<u8>>>,
    room: background::Room,
    header: Option<(u32, u32)>,
    input: Vec<u8>,
    updates: Vec<(usize, Vec<u8>, Option<usize>)>,
    // Empty entries are still covered by video. Otherwise remember the
    // old exact pixels during a multi-generation lossless recovery.
    held: std::collections::BTreeMap<usize, Vec<u8>>,
    pub more: bool,
    /// Exact text over the picture, when the peers agreed on it.
    pub glyphs: Option<crate::glyph::Viewer>,
}
impl Staging {
    // Throw away only uncommitted work. The old canvas, including its
    // overlay, stays visible until the replacement commits.
    pub fn supersede(&mut self, canvas: &mut Canvas) {
        self.header = None;
        self.input.clear();
        self.updates.clear();
        self.slots.clear();
        self.cut = true;
        if let Some(glyphs) = &mut self.glyphs {
            glyphs.reset();
        }
        canvas.dictionary = None;
        canvas.history.iter_mut().for_each(Vec::clear);
    }
    pub fn reveal(&mut self, i: usize) {
        self.held.remove(&i);
        if let Some(slot) = self.overlay.get_mut(i) {
            *slot = None;
        }
    }

    /// What these tiles show where no video is.
    pub fn held(&self) -> &std::collections::BTreeMap<usize, Vec<u8>> {
        &self.held
    }
    #[cfg(not(target_vendor = "apple"))]
    pub fn holds(&self, i: usize) -> bool {
        self.held.contains_key(&i)
    }
    pub fn restore_held(&self, g: Grid, out: &mut [u8], stride: usize) {
        for &i in self.held.keys() {
            self.restore_held_tile(g, i, out, stride);
        }
    }
    pub fn restore_held_tile(&self, g: Grid, i: usize, out: &mut [u8], stride: usize) {
        if let Some(old) = self.held.get(&i) {
            let (x, y, w, _) = g.rect(i);
            for (j, row) in old.chunks_exact(w * 4).enumerate() {
                let k = (y + j) * stride + x * 4;
                out[k..k + row.len()].copy_from_slice(row);
            }
        }
    }

    /// Whether the video's tiles are on the graphics chip, some or all.
    pub fn on_chip(&self) -> bool {
        #[cfg(target_vendor = "apple")]
        return self.chip.is_some();
        #[cfg(not(target_vendor = "apple"))]
        self.decoder.0.as_ref().is_some_and(|d| d.gpu())
    }

    /// The pixels of tiles that can't show `new`, the picture about to take
    /// `chip`'s place: those it leaves alone, which go on showing the old one,
    /// and those of its own that hold exact text.
    #[cfg(target_vendor = "apple")]
    fn own_pixels(
        &self,
        g: Grid,
        map: &[u8],
        new: &video::Picture,
        patched: bool,
        crew: &mut crate::crew::Crew,
    ) -> Result<Vec<(usize, Vec<u8>)>> {
        let shows = |i: &usize| matches!(self.overlay.get(*i), Some(Some(t)) if t.is_empty());
        let left: Vec<_> =
            (0..g.len()).filter(|&i| !video::selected(map, i)).filter(shows).collect();
        let mut own = Vec::new();
        if !left.is_empty() {
            let old = self.chip.as_ref().ok_or(-4)?.tiles(g, &left)?;
            own.extend(left.into_iter().zip(old));
        }
        let patches = if patched { &self.patches.0[..] } else { &[] };
        let mut held = vec![false; g.len()];
        let cols = g.w.div_ceil(SIDE);
        for (r, _) in patches.iter().filter(|(r, _)| r.w > 0 && r.h > 0) {
            for row in r.y / SIDE..=(r.y + r.h - 1) / SIDE {
                held[row * cols + r.x / SIDE..=row * cols + (r.x + r.w - 1) / SIDE].fill(true);
            }
        }
        let held: Vec<_> = (0..g.len()).filter(|&i| held[i] && video::selected(map, i)).collect();
        // Those that the text covers whole don't need the picture.
        let mut bare = Vec::new();
        let tiles: Vec<_> = held.iter().map(|_| std::sync::OnceLock::new()).collect();
        crew.run(held.len(), &|n| {
            let i = held[n];
            let (x, y, w, h) = g.rect(i);
            let mut tile = vec![0; w * h * 4];
            for (r, raw) in patches {
                let (left, right) = (r.x.max(x), (r.x + r.w).min(x + w));
                for row in r.y.max(y)..(r.y + r.h).min(y + h) {
                    if left < right {
                        let from = ((row - r.y) * r.w + left - r.x) * 4;
                        let n = (right - left) * 4;
                        tile[((row - y) * w + left - x) * 4..][..n]
                            .copy_from_slice(&raw[from..from + n]);
                    }
                }
            }
            let holes = tile.as_chunks::<4>().0.iter().any(|px| px[3] == 0);
            let _ = tiles[n].set((tile, holes));
        });
        for (i, tile) in held.into_iter().zip(tiles) {
            let (tile, holes) = tile.into_inner().ok_or(-4)?;
            if holes {
                bare.push((own.len(), i));
            }
            own.push((i, tile));
        }
        let wanted: Vec<_> = bare.iter().map(|&(_, i)| i).collect();
        for ((at, _), under) in bare.into_iter().zip(new.tiles(g, &wanted)?) {
            for (px, under) in own[at].1.as_chunks_mut::<4>().0.iter_mut().zip(under.as_chunks::<4>().0) {
                if px[3] == 0 {
                    *px = *under;
                }
            }
        }
        Ok(own)
    }

    /// The generation of what tile `i` shows. 0 if that isn't known.
    pub fn shown(&self, canvas: &Canvas, i: usize) -> u32 {
        if self.held.contains_key(&i) {
            0
        } else if self.overlay.get(i).is_some_and(Option::is_some) {
            self.drawn.get(i).copied().unwrap_or(0)
        } else {
            canvas.versions[i]
        }
    }

    pub fn video_pending(&self) -> bool {
        self.header.is_some_and(|(_, flags)| flags & VIDEO != 0)
    }

    pub fn push(&mut self, canvas: &mut Canvas, data: &[u8], end: bool) -> Result<u64> {
        if data.len() > (64 << 20) - self.input.len() {
            return Err(-1);
        }
        self.input.extend_from_slice(data);
        let mut b = self.input.as_slice();
        if self.header.is_none() {
            let generation = word(&mut b)?;
            if generation <= canvas.generation || (!self.cut && generation != canvas.generation + 1)
            {
                return Err(-1);
            }
            let colour = word(&mut b)?;
            let colour = if colour & crate::group::COMPACT != 0 {
                colour & !crate::group::COMPACT
            } else {
                take(&mut b, 8)?;
                colour
            };
            if word(&mut b)? != 0 {
                return Err(-1);
            }
            if colour & MORE != 0 && colour & (REFINE | VIDEO) != REFINE {
                return Err(-1);
            }
            self.header = Some((generation, colour));
        }
        let mut area = 0;
        let mut whole = None;
        let mut video_frame = None;
        #[cfg(target_vendor = "apple")]
        let mut chip = None;
        if let Some((_, flags)) = self.header
            && flags & BATCH != 0
        {
            if flags & (VIDEO | BACKGROUND) != 0 {
                return Err(-1);
            }
            if !end {
                let used = self.input.len() - b.len();
                self.input.drain(..used);
                return Ok(0);
            }
            let g = canvas.grid;
            let map = take(&mut b, g.len().div_ceil(8))?;
            let count = map.iter().map(|b| b.count_ones() as usize).sum::<usize>();
            if count == 0 || count > 128 {
                return Err(-1);
            }
            let mode = take(&mut b, 1)?[0];
            if mode > 3 {
                return Err(-1);
            }
            let raw = zstd::bulk::decompress(b, count * SIDE * SIDE * 4).map_err(|_| -2)?;
            let raw = if mode == 3 {
                let mut pixels = vec![0u8; raw.len()];
                let n = raw.len() / 4;
                let mut prev = [0u8; 4];
                for (i, px) in pixels.chunks_exact_mut(4).enumerate() {
                    for c in 0..4 {
                        prev[c] = prev[c].wrapping_add(raw[c * n + i]);
                        px[c] = prev[c];
                    }
                }
                pixels
            } else {
                raw
            };
            let mut pixels = &raw[..];
            for i in 0..g.len() {
                if !video::selected(map, i) {
                    continue;
                }
                let (_, _, w, h) = g.rect(i);
                let mut tile = take(&mut pixels, w * h * 4)?.to_vec();
                if mode == 2 {
                    if self.cut || canvas.versions[i] == 0 {
                        return Err(-1);
                    }
                    for (x, base) in tile.iter_mut().zip(g.read(&canvas.pixels, i)) {
                        *x = x.wrapping_add(base);
                    }
                } else if mode == 1 {
                    for j in 4..tile.len() {
                        tile[j] = tile[j].wrapping_add(tile[j - 4]);
                    }
                }
                self.updates.push((i, tile, None));
                area += w * h;
            }
            if !pixels.is_empty() || self.updates.len() != count {
                return Err(-1);
            }
            b = &[];
        }
        if let Some((_, flags)) = self.header
            && flags & VIDEO != 0
        {
            if !end {
                let used = self.input.len() - b.len();
                self.input.drain(..used);
                return Ok(0);
            }
            let g = canvas.grid;
            let map = take(&mut b, g.len().div_ceil(8))?;
            let n = word(&mut b)? as usize;
            let unit = take(&mut b, n)?;
            // Validate now, commit with the picture.
            let glyphs = match &self.glyphs {
                Some(viewer) if flags & GLYPHS != 0 => {
                    let n = word(&mut b)? as usize;
                    Some(viewer.parse(g, take(&mut b, n)?)?)
                }
                Some(_) => Some(Default::default()),
                None => None,
            };
            // Only older peers use the exclusive NV12 surface flag.
            let tag = *unit.first().ok_or(-1)?;
            let shift = tag >> 6;
            let size = if shift == 3 {
                video::half(g)
            } else {
                video::scaled(g, shift)
            };
            #[cfg(target_vendor = "apple")]
            let complete =
                self.direct && b.is_empty() && (0..g.len()).all(|i| video::selected(map, i));
            #[cfg(target_vendor = "apple")]
            let surface = self.metal && complete && flags & LEGACY_SURFACE != 0;
            #[cfg(not(target_vendor = "apple"))]
            let surface = false;
            #[cfg(not(target_vendor = "apple"))]
            let keep = false;
            #[cfg(not(target_vendor = "apple"))]
            let gpu = self.decoder.0.as_ref().is_some_and(|d| d.gpu());
            #[cfg(not(target_vendor = "apple"))]
            let later = self.decoder.0.as_ref().is_some_and(|d| d.later());
            #[cfg(target_vendor = "apple")]
            let gpu = false;
            // A decoder's pictures all go to the same place. One of another
            // size brings its own decoder, so only the size may decide.
            #[cfg(target_vendor = "apple")]
            let keep = self.metal
                && !self.half
                && shift == 0
                && size.w == g.w
                && size.h == g.h
                && (tag & crate::region::REGION == 0 || crate::region::whole(g, unit));
            #[cfg(target_vendor = "apple")]
            let mut kept = None;
            if tag & crate::region::REGION == 0 {
                self.patches.still();
            }
            // Retain scaled pictures as an overlay too. The next capture
            // or exact repair may replace just one tile of a full movie.
            let pixels = if gpu {
                #[cfg(not(target_vendor = "apple"))]
                {
                    use crate::region::{REGION, Rect};
                    let decoder = self.decoder.0.as_mut().ok_or(-4)?;
                    let mut show = |rect: Rect, coded: Grid, unit: &[u8], patches: &[_]| {
                        let shown = decoder.movie(video::Movie {
                            canvas: [g.w, g.h],
                            coded: [coded.w, coded.h],
                            destination: [rect.x, rect.y, rect.w, rect.h],
                            unit,
                            selected: map,
                            patches,
                        });
                        if shown { Ok(()) } else { Err(-4) }
                    };
                    if tag & REGION == 0 {
                        let mut p = unit.to_vec();
                        p[0] &= 15;
                        show(Rect::full(if shift == 0 { size } else { g }), size, &p, &[])?;
                    } else if later {
                        // A page of text took up to 20 ms to unpack on a Steam Deck, and
                        // the picture's decoder waited for it.
                        self.patches.beside(g, unit, canvas, |r, p| show(r, r.size(), p, &[]))?;
                        if !decoder.text(&self.patches.0) {
                            return Err(-4);
                        }
                    } else {
                        let (r, p) = self.patches.parse(g, unit, canvas)?;
                        show(r, r.size(), &p, &self.patches.0)?;
                    }
                }
                Vec::new()
            } else if surface {
                let mut unit = if tag & crate::region::REGION != 0 {
                    crate::region::full_unit(g, unit)?
                } else {
                    unit.to_vec()
                };
                unit[0] &= 15;
                #[cfg(target_vendor = "apple")]
                self.decoder.decode_surface(size, &unit)?;
                Vec::new()
            } else if self.half {
                let mut unit = unit.to_vec();
                let tag = unit.first_mut().ok_or(-1)?;
                if *tag >> 6 != 3 {
                    return Err(-1);
                }
                *tag &= 63;
                self.decoder.decode(video::half(g), &unit)?
            } else if keep {
                #[cfg(target_vendor = "apple")]
                {
                    let picture = if tag & crate::region::REGION != 0 {
                        let decoder = &mut self.decoder;
                        self.patches.beside(g, unit, canvas, |_, coded| decoder.decode_kept(g, coded))?.1
                    } else {
                        self.decoder.decode_kept(g, unit)?
                    };
                    kept = Some((picture, tag & crate::region::REGION != 0));
                }
                Vec::new()
            } else if unit.first().is_some_and(|b| b & crate::region::REGION != 0) {
                self.patches.decode(&mut self.decoder, g, unit, canvas)?
            } else {
                video::decode(&mut self.decoder, g, unit)?
            };
            self.decode_cost += video::charge(g, false);
            #[cfg(target_vendor = "apple")]
            {
                chip = kept;
            }
            video_frame = Some((map, pixels, surface.then_some(size), glyphs));
        }
        if let Some((generation, flags)) = self.header
            && flags & BACKGROUND != 0
        {
            if end {
                let g = canvas.grid;
                if flags & REFINE != 0 {
                    let cols = g.w.div_ceil(SIDE);
                    let start = short(&mut b)? * SIDE;
                    let end = (start + short(&mut b)? * SIDE).min(g.h);
                    if start >= end {
                        return Err(-1);
                    }
                    let band = Grid {
                        w: g.w,
                        h: end - start,
                    };
                    let pixels = background::read_page(band, b, &mut self.crew, &mut self.room)?;
                    if band.h == g.h && flags & MORE == 0 {
                        whole = Some(pixels);
                    } else {
                        for (i, tile) in band.cut(&pixels, &mut self.crew).into_iter().enumerate() {
                            self.updates.push((start / SIDE * cols + i, tile, None));
                        }
                    }
                    area += band.w * band.h;
                } else {
                    if generation != 1 {
                        return Err(-1);
                    }
                    let (pixels, slots) = background::unpack(g, b)?;
                    for (i, slot) in slots.into_iter().enumerate() {
                        self.updates.push((i, g.read(&pixels, i), slot));
                    }
                    area += g.w * g.h;
                }
                b = &[];
            } else {
                let used = self.input.len() - b.len();
                self.input.drain(..used);
                return Ok(0);
            }
        }
        while b.len() >= 4 {
            let mut record = b;
            let i = short(&mut record)?;
            if i >= canvas.grid.len() || self.updates.len() >= canvas.grid.len() {
                return Err(-1);
            }
            let n = short(&mut record)?;
            if record.len() < n {
                break;
            }
            let mut payload = take(&mut record, n)?;
            let put = if payload.first() == Some(&PUT) {
                take(&mut payload, 1)?;
                let slot = short(&mut payload)?;
                if slot >= SLOTS || payload.is_empty() {
                    return Err(-1);
                }
                Some(slot)
            } else {
                None
            };
            let (_, _, w, h) = canvas.grid.rect(i);

            let (tile, work) = if payload.first() == Some(&PRIOR) {
                take(&mut payload, 1)?;
                let version = word(&mut payload)?;
                if self.cut || version == 0 {
                    return Err(-1);
                }
                let mut tile = if canvas.versions[i] == version {
                    canvas.grid.read(&canvas.pixels, i)
                } else {
                    canvas.history[i]
                        .iter()
                        .find(|(v, _)| *v == version)
                        .ok_or(-1)?
                        .1
                        .pixels(canvas.grid, i)
                        .into_owned()
                };
                if !payload.is_empty() {
                    let delta = zstd::bulk::decompress(payload, tile.len()).map_err(|_| -2)?;
                    if delta.len() != tile.len() {
                        return Err(-1);
                    }
                    for (v, d) in tile.iter_mut().zip(delta) {
                        *v ^= d;
                    }
                }
                (tile, w * h)
            } else if payload.first() == Some(&USE) {
                take(&mut payload, 1)?;
                let slot = short(&mut payload)?;
                let value = self.slots.get(slot).and_then(Option::as_ref).ok_or(-1)?;
                if value.len() != w * h * 4 || !payload.is_empty() {
                    return Err(-1);
                }
                (value.clone(), 0)
            } else {
                (
                    crate::codec::decode(
                        payload,
                        &canvas.grid.read(&canvas.pixels, i),
                        canvas.versions[i],
                        canvas.dictionary.as_ref(),
                    )?,
                    w * h,
                )
            };
            area += work;
            self.updates.push((i, tile, put));
            b = record;
        }
        if end {
            if !b.is_empty() {
                return Err(-1);
            }
            // Tiles that need pixels of their own from now on. It can fail, so
            // it comes before anything changes.
            #[cfg(target_vendor = "apple")]
            let own = match (&chip, &video_frame) {
                (Some((new, patched)), Some((map, ..))) => {
                    let mut crew = std::mem::take(&mut self.crew);
                    let own = self.own_pixels(canvas.grid, map, new, *patched, &mut crew);
                    self.crew = crew;
                    own?
                }
                _ => Vec::new(),
            };
            let (generation, colour) = self.header.take().ok_or(-1)?;
            self.more = colour & MORE != 0;
            if !self.more && colour & REFINE != 0 {
                for (i, _) in std::mem::take(&mut self.held) {
                    if let Some(slot) = self.overlay.get_mut(i) {
                        *slot = None;
                    }
                }
            }
            self.picture = None;
            if let Some((map, pixels, direct, glyphs)) = video_frame {
                self.held.retain(|&i, _| !video::selected(map, i));
                if let (Some(viewer), Some(parsed)) = (&mut self.glyphs, glyphs) {
                    viewer.commit(canvas.grid, parsed, map);
                }
                if let Some(size) = direct {
                    self.overlay.clear();
                    self.picture = Some((size, pixels));
                    if self.cut {
                        for i in 0..canvas.grid.len() {
                            let (_, _, w, h) = canvas.grid.rect(i);
                            canvas.apply(i, &vec![0; w * h * 4], 0);
                        }
                    }
                } else {
                    self.overlay.resize(canvas.grid.len(), None);
                    self.drawn.resize(canvas.grid.len(), 0);
                    for (i, slot) in self.overlay.iter_mut().enumerate() {
                        if video::selected(map, i) {
                            self.drawn[i] = generation;
                            if self.cut {
                                let (_, _, w, h) = canvas.grid.rect(i);
                                canvas.apply(i, &vec![0; w * h * 4], 0);
                            }
                            *slot = Some(if pixels.is_empty() {
                                Vec::new() // ownership only, pixels reside on the GPU
                            } else {
                                canvas.grid.read_movie(&pixels, i, self.half)
                            })
                        }
                    }
                    #[cfg(target_vendor = "apple")]
                    if let Some((new, _)) = chip {
                        for (i, tile) in own {
                            if self.overlay[i].is_some() {
                                self.overlay[i] = Some(tile);
                            }
                        }
                        self.chip = Some(new);
                        if !std::mem::replace(&mut self.told, true) {
                            crate::diag::line("moving pictures stay on the graphics chip");
                        }
                    }
                }
            }
            if let Some(pixels) = whole {
                // Nothing is held back: that ended above.
                self.overlay.fill(None);
                self.room.page = canvas.turn(pixels, generation);
            }
            let tiles: Vec<_> = self.updates.iter().map(|u| u.0).collect();
            let mut old = canvas.last(&tiles, generation, &mut self.crew);
            for (i, tile, put) in self.updates.drain(..) {
                if self.more {
                    self.held.entry(i).or_insert_with(|| {
                        if self.overlay.get(i).is_some_and(Option::is_some) {
                            Vec::new()
                        } else {
                            canvas.grid.read(&canvas.pixels, i)
                        }
                    });
                } else {
                    self.held.remove(&i);
                    if let Some(slot) = self.overlay.get_mut(i) {
                        *slot = None;
                    }
                }
                if let Some(slot) = put {
                    if self.slots.len() <= slot {
                        self.slots.resize(slot + 1, None)
                    }
                    self.slots[slot] = Some(tile.clone());
                }
                canvas.replace(i, &tile, generation, old.next().unwrap_or_default());
            }
            #[cfg(target_vendor = "apple")]
            if !self.overlay.iter().flatten().any(Vec::is_empty) {
                self.chip = None;
            }
            self.cut = false;
            canvas.commit(generation);
            canvas.colour =
                colour & !(REFINE | BACKGROUND | VIDEO | LEGACY_SURFACE | BATCH | MORE | GLYPHS);
        }
        let used = self.input.len() - b.len();
        self.input.drain(..used);
        Ok(area as u64)
    }
}
impl Encoder {
    /// More than half the screen in sustained motion (three half-second
    /// windows in a row): a game or a video, not a desktop. The same test
    /// that lets animation skip redundant repairs.
    pub fn moving(&self) -> bool {
        self.sustained.iter().filter(|&&hot| hot >= 3).count() * 2 > self.sustained.len().max(1)
    }
}
#[derive(Default)]
pub struct Encoder {
    pub canvas: Canvas,
    cache: Cache,
    last_pts: u64,
    cadence: [u64; 5],
    pub confirmed: Vec<u32>,
    pub layer: video::Layer,
    pub surface_start: bool,
    pub reason: &'static str,
    pub replacing: bool,
    pub(super) latest: crate::past::Latest,
    /// The next capture's pixels stay as they are until the one after it has been
    /// taken in, or until `settle`, so they need no copy.
    pub(super) lent: bool,
    /// When `latest` was captured, or 0 if it came from a seed.
    pub(super) captured: u64,
    /// The CRC-32 of each row of squares in `latest`, or none after a seed. Not known
    /// where a game or a film changed them last.
    sums: Vec<Option<u32>>,
    /// When that was.
    played: u64,
    crew: Crew,
    /// The oldest whole page, for the next one.
    room: Option<Vec<u8>>,
    dirty: Vec<bool>,
    pub pts: u64,
    colour: u32,
    pub puts: bool,
    pub ready: bool,
    pub refining: bool,
    pub now: u64,
    changed_at: Vec<u64>,
    /// Whether a tile is a photo and what it takes exactly, by repay(), until it changes.
    looks: Vec<Option<(bool, usize)>>,
    repay_credit: usize,
    // Consecutive half-second windows distinguish sustained animation
    // from a passing drag, a blinking caret, or a one-off screen swap.
    activity: Vec<u8>,
    sustained: Vec<u8>,
    sample_at: u64,
    after_hold: bool,
    /// How long packing the last picture as one exact page took. No capture
    /// gets through meanwhile, however fast the screen changes.
    packing: u64,
    /// When most of the screen last changed at once.
    paged: u64,
    small_key: bool,
    // Row offset of an interrupted page. Any new capture cancels the
    // remaining bands and returns to normal damage selection.
    page_row: Option<usize>,
    background_at: u64,
    pub demoted: usize,
    pub progressive: bool,
    pub batch: bool,
    pub atomic: bool,
    refining_set: bool,
    pub planar: bool,
    gradient: bool,
    pub tiles_only: bool,
    seeded: bool,
    pub refine_at: Option<u64>,
    pub typing_until: u64,
    pub interaction_until: u64,
    pub queued: bool,
    pub peripheral_motion: bool,
    /// The latest unit is a picture of what just changed, and not of motion
    /// away from the caret.
    pub fresh_picture: bool,
    caret: Option<(usize, usize, u64)>,
    pub rate: u64,
    pub probing: bool,
    focus: (usize, usize),
    pub reading: Option<crate::api::Rect>,
    /// Pixels the content moved down (up if negative) from the capture before
    /// to the latest one, if that was a scroll.
    pub(crate) scrolled: i32,
    /// Exact text over the picture, when the peers agreed on it.
    pub glyphs: Option<crate::glyph::Host>,
}
impl Encoder {
    pub fn seed(&mut self, canvas: Canvas) {
        self.latest = canvas.pixels.to_vec().into();
        self.looks.clear();
        self.captured = 0;
        self.sums.clear();
        self.dirty = vec![true; canvas.grid.len()];
        self.layer.changed = vec![false; canvas.grid.len()];
        self.layer.active = self.layer.changed.clone();
        self.canvas = canvas;
        self.seeded = true;
    }
    /// Replace unconfirmed writes and fresh damage. Independent groups
    /// survive a cut when the peer confirmed that exact version. Untouched
    /// tiles are common to every possible commit after the cumulative ACK.
    /// A cut invalidates cache pins, dictionary and video reference chain.
    pub fn supersede(&mut self, acked: u32, missing: &[usize]) {
        self.cache = Cache::default();
        if let Some(glyphs) = &mut self.glyphs {
            glyphs.reset();
        }
        self.canvas.dictionary = None;
        self.canvas.history.iter_mut().for_each(Vec::clear);
        self.replacing = true;
        self.ready = true;
        if !self.layer.reset {
            self.layer.acked = acked;
        }
        self.layer.reset = true;
        // A late NACK may cancel the newest access unit before another
        // capture arrives. Reuse its motion evidence on the replacement.
        if self.layer.streak >= 3 {
            for (changed, active) in self.layer.changed.iter_mut().zip(&self.layer.active) {
                *changed |= active;
            }
        }
        for &i in missing {
            self.dirty[i] = true;
        }
        for (i, v) in self.canvas.versions.iter_mut().enumerate() {
            if (*v > acked && self.confirmed.get(i) != Some(v))
                || self.dirty[i]
                || self.layer.active[i]
            {
                self.dirty[i] = true;
                self.layer.changed[i] = true;
                *v = 0;
            }
        }
    }
    /// Which squares of a capture differ from `latest`, in grid order. The same
    /// threads share the rows.
    pub(crate) fn compare(&mut self, w: usize, pixels: &[u8], stride: usize) -> Vec<bool> {
        let row = w * 4;
        let across = w.div_ceil(SIDE);
        let old = self.latest.chunks(row * SIDE);
        let mut changed = vec![false; across * old.len()];
        let bands = changed.chunks_mut(across).zip(old).enumerate();
        // A square known to differ needs no more reading. Line by line, as
        // memory is read fastest in order.
        let line = |i: usize, y: usize, changed: &mut [bool], old: &[u8]| {
            let new = pixels[(i * SIDE + y) * stride..][..row].chunks(4 * SIDE);
            for (changed, (new, old)) in changed.iter_mut().zip(new.zip(old.chunks(4 * SIDE))) {
                *changed = *changed || new != old;
            }
        };
        // In a game or a film the first line of each row settles nearly all of it.
        let bands: Vec<_> = bands
            .filter_map(|(i, (changed, old))| {
                line(i, 0, changed, &old[..row]);
                changed.contains(&false).then(|| Mutex::new((i, changed, old)))
            })
            .collect();
        self.crew.run(bands.len(), &|n| {
            let mut band = bands[n].lock().unwrap();
            let (i, changed, old) = &mut *band;
            for (y, old) in old.chunks_exact(row).enumerate().skip(1) {
                line(*i, y, changed, old);
            }
        });
        drop(bands);
        changed
    }
    /// Copy the rows of squares that changed, and check each while it is in the
    /// cache. A few threads share them, as main memory outruns one core.
    fn copy(&mut self, f: &Capture<'_>) {
        let row = self.canvas.grid.w * 4;
        let n = self.latest.len().div_ceil(row * SIDE);
        let mut changed = vec![self.sums.len() != n; n];
        for r in f.dirty {
            changed[r.y as usize / SIDE..((r.y + r.height) as usize).div_ceil(SIDE)].fill(true);
        }
        self.sums.resize(n, None);
        // Later steps read a small change again, so it stays in the cache.
        let motion = changed.iter().filter(|&&c| c).count() * 2 > n;
        if std::mem::take(&mut self.lent) && f.info.stride == row && f.pixels.len() >= self.latest.len() {
            let pixels = &f.pixels[..self.latest.len()];
            let bands = pixels.chunks(row * SIDE).zip(&mut self.sums).zip(&changed).filter(|(_, c)| **c);
            let bands: Vec<_> = bands.map(|(band, _)| Mutex::new(band)).collect();
            // Reading a whole picture for its sums alone takes a seventh of a core.
            let playing = motion && self.layer.streak >= 2;
            self.crew.run(if playing { 0 } else { bands.len() }, &|n| {
                let mut band = bands[n].lock().unwrap();
                *band.1 = Some(if motion { crate::past::sum(band.0) } else { crc32fast::hash(band.0) });
            });
            if playing {
                self.played = f.info.capture_ns;
                bands.iter().for_each(|b| *b.lock().unwrap().1 = None);
            }
            drop(bands);
            // SAFETY: whoever set `lent` promised that they stay.
            unsafe { self.latest.lend(pixels, row * SIDE, &changed) };
            return;
        }
        let bands = self
            .latest
            .own()
            .chunks_mut(row * SIDE)
            .zip(&mut self.sums)
            .enumerate();
        let bands: Vec<_> = bands.filter(|(i, _)| changed[*i]).map(Mutex::new).collect();
        self.crew.run(bands.len(), &|n| {
            let mut band = bands[n].lock().unwrap();
            let (i, (band, sum)) = &mut *band;
            let from = |y| &f.pixels[(*i * SIDE + y) * f.info.stride..][..row];
            if motion {
                let mut all = crc32fast::Hasher::new();
                for (y, dst) in band.chunks_exact_mut(row).enumerate() {
                    crate::past::copy(dst, from(y), &mut all);
                }
                **sum = Some(all.finalize());
                return;
            }
            for (y, dst) in band.chunks_exact_mut(row).enumerate() {
                dst.copy_from_slice(from(y));
            }
            **sum = Some(crc32fast::hash(band));
        });
    }
    /// How far a scroll moved the content down since the capture before.
    fn scroll(&self, f: &Capture<'_>) -> i32 {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for r in f.dirty {
            (x0, y0) = (x0.min(r.x as usize), y0.min(r.y as usize));
            (x1, y1) = (x1.max((r.x + r.width) as usize), y1.max((r.y + r.height) as usize));
        }
        if x0 >= x1 || y0 >= y1 {
            return 0;
        }
        let (row, stride) = (self.canvas.grid.w * 4, f.info.stride);
        let old = &self.latest[y0 * row + x0 * 4..];
        let new = &f.pixels[y0 * stride + x0 * 4..];
        crate::motion::vertical((old, row), (new, stride), x1 - x0, y1 - y0)
    }
    /// The CRC-32 of `latest`. 0, for not known, while a game or a film plays.
    pub(super) fn sum(&mut self, now: u64) -> u32 {
        let band = self.canvas.grid.w * 4 * SIDE;
        if self.sums.is_empty() {
            return crc32fast::hash(&self.latest);
        }
        if self.sums.contains(&None) && now.saturating_sub(self.played) < 100 * crate::MS {
            return 0;
        }
        // The session waits for this, and all of a large picture took 3 ms. It asks
        // again at once, so a part of it each time.
        let part = (5usize << 20).div_ceil(band);
        let missing: Vec<_> = self.latest.chunks(band).zip(&mut self.sums).filter(|(_, crc)| crc.is_none()).take(part).map(Mutex::new).collect();
        if !missing.is_empty() {
            self.crew.share(missing.len(), &|n| {
                let mut row = missing[n].lock().unwrap();
                *row.1 = Some(crc32fast::hash(row.0));
            });
        }
        drop(missing);
        if self.sums.contains(&None) {
            return 0;
        }
        let mut sum = crc32fast::Hasher::new();
        for (band, crc) in self.latest.chunks(band).zip(&self.sums) {
            sum.combine(&crc32fast::Hasher::new_with_initial_len(
                crc.unwrap_or_default(),
                band.len() as u64,
            ));
        }
        sum.finalize()
    }
    /// Which tiles the latest capture changed, in grid order.
    pub(crate) fn changed_by_latest(&self) -> impl Iterator<Item = bool> + '_ {
        self.changed_at.iter().map(|&t| t != 0 && t == self.captured)
    }
    pub fn capture(&mut self, f: Capture<'_>) -> Result<()> {
        let (w, h) = (f.info.width as usize, f.info.height as usize);
        if self.latest.is_empty() {
            self.canvas = Canvas::new(w, h);
            if self.canvas.grid.len() > 65536 {
                return Err(-1);
            }
            self.latest = vec![0; w * h * 4].into();
            self.looks.clear();
            self.dirty = vec![true; self.canvas.grid.len()];
            self.layer.changed = self.dirty.clone();
            self.layer.active = vec![false; self.dirty.len()];
        } else if (w, h) != (self.canvas.grid.w, self.canvas.grid.h) {
            return Err(-1);
        }

        let gap = f.info.capture_ns.saturating_sub(self.pts);
        // A host may hand over a picture again once it has found more changes
        // in it. That says nothing about how often the screen changes.
        let again = self.pts != 0 && f.info.capture_ns == self.pts;
        self.page_row = Some(0);
        if !again {
            self.after_hold = self.pts != 0 && gap >= 350_000_000;
        }
        self.changed_at.resize(self.dirty.len(), 0);
        self.activity.resize(self.dirty.len(), 0);
        self.sustained.resize(self.dirty.len(), 0);
        if f.info.capture_ns >= self.sample_at {
            let recent = f.info.capture_ns - self.sample_at < 500_000_000;
            for (hot, n) in self.sustained.iter_mut().zip(&mut self.activity) {
                // A scroll or a drag can look exactly like a movie.
                // Only learn new background motion outside that gesture.
                *hot = if recent
                    && *n >= 6
                    && (*hot >= 3 || f.info.capture_ns >= self.interaction_until)
                {
                    hot.saturating_add(1)
                } else {
                    0
                };
                *n = 0;
            }
            self.sample_at = f.info.capture_ns + 500_000_000;
        }
        // A single glyph at a grid corner can touch four squares.
        // Require a compact changed footprint and a plausible key gap.
        self.small_key = self.batch
            && (50_000_000..350_000_000).contains(&gap)
            && (1..=4).contains(&f.dirty.len())
            && f.dirty
                .iter()
                .all(|r| r.width.max(r.height) as usize <= SIDE)
            && {
                let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
                for r in f.dirty {
                    for y in r.y as usize..(r.y + r.height) as usize {
                        for x in r.x as usize..(r.x + r.width) as usize {
                            let a = 4 * (y * w + x);
                            let b = y * f.info.stride + 4 * x;
                            if self.latest[a..a + 4] != f.pixels[b..b + 4] {
                                x0 = x0.min(x);
                                y0 = y0.min(y);
                                x1 = x1.max(x + 1);
                                y1 = y1.max(y + 1);
                            }
                        }
                    }
                }
                x1 > x0 && x1 - x0 <= SIDE && y1 - y0 <= SIDE
            };
        self.scrolled = self.scroll(&f);
        self.copy(&f);
        self.captured = f.info.capture_ns;
        for r in f.dirty {
            for y in r.y as usize / SIDE..((r.y + r.height) as usize).div_ceil(SIDE) {
                for x in r.x as usize / SIDE..((r.x + r.width) as usize).div_ceil(SIDE) {
                    let index = y * w.div_ceil(SIDE) + x;
                    if self.changed_at[index] != f.info.capture_ns {
                        self.activity[index] = self.activity[index].saturating_add(1);
                    }
                    self.changed_at[index] = f.info.capture_ns;
                    self.look_again(x, y);
                    self.dirty[index] = true;
                    self.layer.changed[index] = true;
                }
            }
        }
        if std::mem::take(&mut self.seeded) {
            let g = self.canvas.grid;
            for i in 0..g.len() {
                if self.canvas.versions[i] != 0
                    && g.read(&self.canvas.pixels, i) == g.read(&self.latest, i)
                {
                    self.dirty[i] = false;
                    self.layer.changed[i] = false;
                }
            }
            // The viewer shows nothing of another size before a picture from here,
            // so one goes out even if every tile is as it was.
            if self.layer.reshaped && !self.dirty.contains(&true) {
                self.dirty[0] = true;
                self.canvas.versions[0] = 0;
            }
        }
        // Without a pointer or reading hint, start near the centre of
        // the damaged area. The last dirty rectangle is usually a corner.
        if !f.dirty.is_empty() {
            let (x, y) = f.dirty.iter().fold((0, 0), |(x, y), r| {
                (
                    x + (r.x + r.width / 2) as usize,
                    y + (r.y + r.height / 2) as usize,
                )
            });
            self.focus = (x / f.dirty.len(), y / f.dirty.len());
        }
        // Require a run of changing captures, not a solitary scene cut. A large
        // page of small text can take 90 ms to pack. With that counted as a
        // pause, each picture of a scroll looked like a new page again.
        let packing = std::mem::take(&mut self.packing);
        self.layer.streak = if again {
            self.layer.streak
        } else if (1..85_000_000 + packing).contains(&gap) {
            self.layer.streak.saturating_add(1)
        } else {
            0
        };
        // Median damage interval, independent of the pacer. A missed
        // refresh or an isolated edit must not buy a larger picture.
        if self.pts == 0 || gap >= 100_000_000 {
            self.cadence.fill(0);
        } else if !again {
            self.cadence.rotate_left(1);
            self.cadence[4] = gap;
            let tiles = self.changed_by_latest().filter(|&c| c).count();
            self.layer.came(gap, tiles, self.captured);
        }
        let mut gaps = self.cadence;
        gaps.sort_unstable();
        let period = gaps[2];
        // Measure capture cadence independently of encoder pressure.
        // Only sustained shortage can reduce it, in video::Adaptation.
        let fast = (1..24_000_000).contains(&period);
        self.layer.hz = if fast && period < 12_000_000 {
            120
        } else if fast {
            60
        } else if period > 34_000_000 {
            ((1_000_000_000 + period / 2) / period) as usize
        } else {
            30
        };
        self.pts = f.info.capture_ns;
        self.colour = f.info.colour;
        self.ready = true;
        Ok(())
    }
    /// When the latest capture may be encoded. A Mac stamps a capture with the
    /// time its screen will show it, some 9 ms ahead, and the slots follow the
    /// stamps. So the stamp decides here too: the clock would hold the capture
    /// back until then.
    pub fn opens(&self) -> u64 {
        if self.ready && self.pts >= self.layer.slot() { 0 } else { self.layer.slot() }
    }
    /// Return the record and number of pixels requiring a codec.
    fn tile_op(
        &mut self,
        i: usize,
        tile: &[u8],
        base: &[u8],
        acked: u32,
        repaint: bool,
    ) -> Result<(Vec<u8>, usize)> {
        if let Some(slot) = self.cache.lookup(tile, acked, self.canvas.generation + 1) {
            let mut op = vec![USE];
            op.extend(slot.to_le_bytes());
            return Ok((op, 0));
        }
        Self::pack(&self.canvas, self.layer.streak, i, tile, base, acked, repaint)
    }

    /// The part of tile_op() that threads can share.
    fn pack(
        canvas: &Canvas,
        streak: u8,
        i: usize,
        tile: &[u8],
        base: &[u8],
        acked: u32,
        repaint: bool,
    ) -> Result<(Vec<u8>, usize)> {
        let (_, _, w, h) = canvas.grid.rect(i);
        let dict = canvas.dictionary.as_ref();
        let mut full = crate::codec::encode(tile, base, canvas.versions[i], acked, dict)?;
        // Look back only across a short burst. References must have
        // committed at the peer. They never name the video overlay.
        if repaint && full.len() > 32 {
            for (version, prior) in canvas.history[i]
                .iter()
                .rev()
                .take(if streak >= 3 { 6 } else { 2 })
                .filter(|(v, _)| *v <= acked)
                .take(2)
            {
                if canvas.generation - *version > 6 {
                    continue;
                }
                let mut op = vec![PRIOR];
                op.extend(version.to_le_bytes());
                let prior = prior.pixels(canvas.grid, i);
                if *tile != *prior {
                    let delta: Vec<_> = tile.iter().zip(&*prior).map(|(a, b)| a ^ b).collect();
                    op.extend(zstd::bulk::compress(&delta, 1).map_err(|_| -2)?);
                }
                if op.len() * 2 < full.len() {
                    full = op;
                }
            }
        }
        Ok((full, w * h))
    }

    fn quiet_period(&self, embedded: bool) -> u64 {
        // A throttled capture surface can still be playing a movie.
        // Wait through one more observed period before spending a
        // full exact repaint. Bound the extra wait to broad video.
        let gap = self.pts.saturating_sub(self.last_pts);
        if self.layer.surface.is_some() && !embedded && (100_000_000..350_000_000).contains(&gap) {
            (gap + gap / 2).min(450_000_000)
        } else if self.batch && self.layer.streak < 2 {
            45_000_000
        } else if self.batch && self.layer.surface.is_some() && embedded {
            // Wait out a decelerating scroll before committing a large
            // batch. A final isolated step uses the short delay above.
            130_000_000
        } else {
            100_000_000
        }
    }

    /// Whether the viewer already has nearly the same exact pixels for this
    /// tile. A cursor that blinks or a label that changes leaves most of its
    /// tiles alone, and the difference is a small part of the tile itself.
    fn known(&self, i: usize, acked: u32) -> bool {
        if !(1..=acked).contains(&self.canvas.versions[i]) {
            return false;
        }
        let g = self.canvas.grid;
        let (x, y, w, h) = g.rect(i);
        let (mut all, mut same, mut near) = (0, 0, true);
        for row in (y..y + h).step_by(2) {
            let k = 4 * (row * g.w + x);
            let (new, old) = (&self.latest[k..k + 4 * w], &self.canvas.pixels[k..k + 4 * w]);
            for (a, b) in new.iter().zip(old).step_by(33) {
                all += 1;
                same += usize::from(a == b);
                near &= a.abs_diff(*b) <= 3;
            }
        }
        near || same * 4 >= all * 3
    }

    /// The changed tiles, packed, if they take few bytes exactly. A spinner changes a
    /// tile or two at every refresh. As pictures each would have the encoder
    /// code the whole screen, 23 ms at 3456x2168, with real changes behind it.
    /// While much of the screen waits to be sharpened, those pictures do that.
    /// A change that stands alone may touch more: a button or a big flat shape takes
    /// a few bytes a tile, and the viewer shows it without waiting for its decoder.
    fn small(&mut self, changed: usize, acked: u32, share: usize) -> Result<Option<Packed>> {
        let g = self.canvas.grid;
        let most = if self.layer.streak < 2 { g.len() / 4 } else { 16 };
        if !(1..=most).contains(&changed)
            || changed * 4 > g.len()
            || self.layer.owed().nth(16).is_some()
        {
            return Ok(None);
        }
        let limit = (share / 8).min(if changed > 16 { 8192 } else { 4096 });
        let tiles: Vec<_> = (0..g.len()).filter(|&i| self.layer.changed[i]).collect();
        if changed > 16 {
            // Packing them for nothing would hold up the picture. The estimate is about
            // twice what flat tiles take.
            let mut likely = 0;
            for &i in &tiles {
                likely += video::estimate(g, &self.latest, i);
                if likely > 3 * limit {
                    return Ok(None);
                }
            }
        }
        let mut packed = Packed::new();
        let mut rest = Vec::new();
        let read: Vec<_> = tiles.iter().map(|_| OnceLock::new()).collect();
        let latest = &self.latest;
        self.crew.run(tiles.len(), &|n| {
            let tile = g.read(latest, tiles[n]);
            let plain = tile.as_chunks::<4>().0.iter().all(|p| *p == tile[..4]);
            let _ = read[n].set((tile, plain));
        });
        for (i, tile) in tiles.into_iter().zip(read) {
            let (tile, plain) = tile.into_inner().ok_or(-1)?;
            // Looking for a plain one in the cache takes longer than sending it.
            let slot = if plain { None } else { self.cache.lookup(&tile, acked, self.canvas.generation + 1) };
            match slot {
                Some(slot) => {
                    packed.insert(i, ([&[USE][..], &slot.to_le_bytes()].concat(), 0));
                }
                None => rest.push((i, tile)),
            }
        }
        let size = AtomicUsize::new(packed.values().map(|op| 4 + op.0.len()).sum());
        let done: Vec<_> = rest.iter().map(|_| OnceLock::new()).collect();
        let (canvas, streak) = (&self.canvas, self.layer.streak);
        self.crew.run(rest.len(), &|n| {
            if size.load(Relaxed) > limit {
                return;
            }
            let (i, tile) = &rest[n];
            let op = Self::pack(canvas, streak, *i, tile, &g.read(&canvas.pixels, *i), acked, true);
            size.fetch_add(op.as_ref().map_or(0, |op| 4 + op.0.len()), Relaxed);
            let _ = done[n].set(op);
        });
        if size.into_inner() > limit {
            return Ok(None);
        }
        for ((i, _), op) in rest.into_iter().zip(done) {
            packed.insert(i, op.into_inner().ok_or(-1)??);
        }
        Ok(Some(packed))
    }

    fn mostly_known(&self, tiles: &[usize], acked: u32) -> bool {
        tiles.iter().filter(|&&i| self.known(i, acked)).count() * 2 > tiles.len()
    }

    /// When to code a still screen again. A repeat delays any change behind
    /// it, and changes come in runs, like typing. So wait until the screen has
    /// been still for a few times as long as the link takes to carry one.
    fn repeat_at(&self) -> u64 {
        let pause = (4 * self.layer.still_wire).min(500_000_000);
        (self.layer.still_at.max(self.typing_until)).max(self.pts.saturating_add(pause))
    }

    /// Nothing has changed for a while, so a slow picture is in nobody's way. A
    /// page of small text takes 1.2 MB, and the next key press waits behind it.
    fn quiet_at(&self) -> u64 {
        let rest = if self.rate < 10_000_000 { 1000 } else { 300 };
        self.pts.max(self.typing_until) + rest * crate::MS
    }

    /// This tile changed. video::ui() also asks the ones beside and above a tile.
    fn look_again(&mut self, x: usize, y: usize) {
        let cols = self.canvas.grid.w.div_ceil(SIDE);
        for y in y..=y + 1 {
            for x in x.saturating_sub(1)..(x + 2).min(cols) {
                if let Some(look) = self.looks.get_mut(y * cols + x) {
                    *look = None;
                }
            }
        }
    }

    /// Look at the owed tiles that repay() may pick, each once until it changes. After a
    /// jump in a game that is the whole screen: 5 ms for every picture on an M-series
    /// Mac, and a key that came in meanwhile waited for it.
    fn look(&mut self, pts: u64) {
        let g = self.canvas.grid;
        self.looks.resize(g.len(), None);
        let still = |i: usize| self.changed_at.get(i).map_or(0, |&t| pts.saturating_sub(t));
        let new: Vec<_> = self.layer.owed().filter(|&i| self.looks[i].is_none() && still(i) >= SETTLED).collect();
        let (latest, done) = (&self.latest, new.iter().map(|_| OnceLock::new()).collect::<Vec<_>>());
        self.crew.run(new.len(), &|n| {
            let _ = done[n].set((video::photo(g, latest, new[n]), video::estimate(g, latest, new[n])));
        });
        for (i, look) in new.into_iter().zip(done) {
            self.looks[i] = look.into_inner();
        }
    }

    /// Constant motion leaves no pause to code the still screen again, and
    /// finer pictures would pay for the motion too. Send owed tiles exactly
    /// beside this one, the coarsest first, on part of what it leaves of its
    /// share of the link. Half goes to a tile shown at QP 41 or worse. Six
    /// steps finer looks half as wrong and gets half as much: a tile as fine
    /// as the motion can wait, and may change again before it is paid. Text
    /// and icons go before a photo, which hides the same error.
    fn repay(&mut self, pts: u64, share: usize) -> Vec<usize> {
        self.look(pts);
        let still = |i: usize| self.changed_at.get(i).map_or(0, |&t| pts.saturating_sub(t));
        let settled = |i: &usize| still(*i) >= SETTLED;
        let mut owed: Vec<_> = (self.layer.owed().filter(settled))
            .filter_map(|i| {
                let (photo, price) = self.looks[i]?;
                // One this fine is hard to tell from the exact one. In an article scrolled
                // in steps, with something small moving, they took a third of all data,
                // each time for a second.
                if photo && !self.layer.still && self.layer.fine(i) && still(i) < 4 * SETTLED {
                    return None;
                }
                // Twice as long still, twice the part. It is then less likely
                // to change. Much coarser motion needs the link more. A photo
                // takes 7 kB a tile: in an article scrolled in steps it used half
                // of a 10 Mb/s limit, and the next step threw it away. So photos
                // gain nothing in the first second.
                let calm = match still(i) / SETTLED {
                    n if self.layer.behind(i) && !(photo && n < 4) => n.max(1).ilog2(),
                    _ => 0,
                };
                Some((self.layer.fineness(i).saturating_sub(calm as usize), photo, price, i))
            })
            .collect();
        owed.sort_unstable();
        let Some(&(fineness, photo, ..)) = owed.first() else {
            return Vec::new();
        };
        let spare = share.saturating_sub(self.layer.bytes);
        let part = spare >> (fineness + usize::from(photo || fineness == 0));
        // Beside a clock or a cursor the link is almost unused, so text gets all of it, but
        // no more than a key press behind it can wait for. Not photos: the next step of an
        // article that scrolls had coarser text then, for a difference that's hard to see.
        // And not while a window is dragged, whose pictures can be small as well.
        let new = (0..self.looks.len()).filter(|&i| still(i) < SETTLED).count();
        let free = self.layer.bytes * 8 < share && !photo && new * 16 < self.looks.len();
        let part = if free { part.max(spare.min(24_000)) } else { part };
        self.repay_credit = (self.repay_credit + part).min(share);
        let mut left = self.repay_credit;
        let fit = owed.iter().take_while(|&&(.., price, _)| {
            let fits = price <= left;
            left -= if fits { price } else { 0 };
            fits
        });
        let picked = fit.map(|&(.., i)| i).collect();
        self.repay_credit = left;
        picked
    }

    fn exact_band(
        &mut self,
        mut b: Vec<u8>,
        row: usize,
        rows: usize,
        page: &[u8],
    ) -> (Vec<u8>, u64) {
        let g = self.canvas.grid;
        let gen_id = self.canvas.generation + 1;
        b[4..8].copy_from_slice(&(self.colour | BACKGROUND | REFINE).to_le_bytes());
        self.demoted = page.len();
        b.extend((row as u16).to_le_bytes());
        b.extend((rows as u16).to_le_bytes());
        b.extend(page);
        let cols = g.w.div_ceil(SIDE);
        let area = g.w * ((row + rows) * SIDE).min(g.h).saturating_sub(row * SIDE);
        let whole = area == g.w * g.h;
        if whole {
            // Its first packet waits for this.
            let mut page = self.room.take().filter(|p| p.len() == 4 * area).unwrap_or_else(|| vec![0; 4 * area]);
            let (size, latest) = (g.w * 4 * SIDE, &self.latest[..]);
            crate::crew::parts(&mut self.crew, &mut page, size, &|n, out| {
                out.copy_from_slice(&latest[n * size..][..out.len()]);
            });
            self.room = self.canvas.turn(page, gen_id);
        }
        for i in row * cols..(row + rows) * cols {
            if !whole {
                self.canvas.apply(i, &g.read(&self.latest, i), gen_id);
            }
            self.layer.active[i] = false;
            self.layer.changed[i] = false;
            self.dirty[i] = false;
        }
        self.mark_refinement(&mut b);
        self.canvas.commit(gen_id);
        (b, area as u64)
    }

    fn mark_refinement(&mut self, frame: &mut [u8]) {
        if self.refining && self.atomic {
            self.refining_set = self.refine_at.is_some();
            frame[7] |= ((REFINE | if self.refining_set { MORE } else { 0 }) >> 24) as u8;
        }
    }

    pub fn encode(&mut self, acked: u32) -> Result<(Vec<u8>, u64)> {
        let frame = self.encode_frame(acked)?;
        // Exact text and unsent damage go first.
        if self.batch && self.refine_at.is_none() && self.layer.owed().next().is_some() {
            self.refine_at = Some(self.repeat_at());
        }
        if self.batch && self.refine_at.is_none() && self.layer.wants_two(self.rate) {
            let at = self.quiet_at();
            self.refine_at = Some(if at > self.now { at } else { self.now + 100 * crate::MS });
        }
        Ok(frame)
    }

    fn encode_frame(&mut self, acked: u32) -> Result<(Vec<u8>, u64)> {
        self.demoted = 0;
        // A wakeup without a capture is a new compression timestamp,
        // but keeps the original capture in the presentation metadata.
        let idle = !self.ready && self.refine_at.is_some();
        let clock = if idle {
            self.now.max(self.refine_at.unwrap())
        } else {
            self.now
        };
        // A deferred deadline can represent unsent motion. Only treat
        // the wakeup as settling after all fresh damage was submitted.
        let idle = idle && !self.layer.changed.contains(&true);
        self.refining = idle;
        self.refine_at = None;
        self.ready = false;
        let gen_id = self.canvas.generation + 1;
        let mut b = Vec::new();
        b.extend(gen_id.to_le_bytes());
        b.extend((self.colour | if self.refining { REFINE } else { 0 }).to_le_bytes());
        b.extend(self.pts.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        let mut area = 0;
        let g = self.canvas.grid;
        self.puts = false;
        self.layer.bytes = 0;
        self.layer.swap = false;
        self.layer.attempted = false;
        self.layer.still = false;
        let reading = self.reading;
        // Keep the latest capture for established peripheral animation.
        // Do not throttle fullscreen motion, recovery, or a tile under the
        // pointer. An explicit wakeup pays the last frame even on silence.
        let mut deferred = Vec::new();
        self.peripheral_motion = false;
        if self.batch
            && !idle
            && !self.replacing
            && !self.layer.reset
            && let Some(r) = reading
            && (1..1_500_000).contains(&self.rate)
            && self.sustained.len() == g.len()
        {
            let hot = self.sustained.iter().filter(|&&v| v >= 3).count();
            if hot >= 12 && hot * 2 < g.len() {
                self.peripheral_motion = true;
                let typing = clock < self.typing_until;
                // A ragged line ending can fall below the activity threshold
                // even while the adjacent column scrolls continuously.
                let cols = g.w.div_ceil(SIDE);
                let background = |i: usize| {
                    self.sustained[i] >= 3
                        || i % cols != 0 && self.sustained[i - 1] >= 3
                        || (i + 1) % cols != 0 && self.sustained[i + 1] >= 3
                };
                let edits = (0..g.len())
                    .filter(|&i| self.layer.changed[i] && !background(i))
                    .count();
                if clock.max(self.pts) < self.background_at || (typing && (1..=8).contains(&edits))
                {
                    for i in 0..g.len() {
                        if !self.layer.changed[i] || !background(i) {
                            continue;
                        }
                        let (x, y, w, h) = g.rect(i);
                        if typing
                            || x + w <= r.x as usize
                            || y + h <= r.y as usize
                            || x >= (r.x + r.width) as usize
                            || y >= (r.y + r.height) as usize
                        {
                            deferred.push(i);
                            self.dirty[i] = false;
                            self.layer.changed[i] = false;
                        }
                    }
                } else {
                    self.background_at = clock.max(self.pts) + 100_000_000;
                }
            }
        }
        let changed = self.layer.changed.iter().filter(|&&v| v).count();
        let quiet_foreground = !deferred.is_empty() && changed == 0;
        // An isolated one- or two-square edit is its own transaction.
        // Rapid captures, including tiny sprites, belong to the surface.
        // A keyboard hint can still isolate a caret from deferred motion.
        let typing = self.batch
            && clock.max(self.pts) < self.typing_until
            && !self.replacing
            && (1..=2).contains(&changed);
        let sustained = self
            .layer
            .changed
            .iter()
            .enumerate()
            .any(|(i, &fresh)| fresh && self.sustained.get(i).is_some_and(|&n| n >= 3));
        let echo = if self.batch || self.surface_start {
            !sustained && (changed <= 2 && self.layer.streak < 2 || self.small_key && changed <= 4)
        } else {
            // Standalone and legacy senders can start on an exact canvas.
            changed <= 8
        };
        let surface = self.layer.surface.is_some() && !self.tiles_only;
        // A coded first picture carries the packet pair and covers the
        // entire display. Only a legacy canvas needs a partial probe.
        let probe = self.progressive
            && gen_id == 1
            && (self.probing || self.rate == 50_000_000)
            && !self.surface_start;
        let budget = if self.rate == 0 || self.replacing {
            usize::MAX
        } else if probe {
            4096
        } else {
            (self.rate as usize / self.layer.picture_hz()).max(2048)
        };
        let share = self.rate as usize / self.layer.picture_hz();
        let ask = surface
            && self.batch
            && !idle
            && !probe
            && !echo
            && !self.replacing
            && !self.layer.reset
            && gen_id > 1;
        let ready = if ask { self.small(changed, acked, share)? } else { None };
        let small = ready.is_some();
        let mut ready = ready.unwrap_or_default();
        // Nothing follows a change that stands alone, so its end is protected like a picture's.
        self.layer.swap = small && self.layer.streak < 2;
        let picture = surface
            && g.w.min(g.h) >= 64
            && !idle
            && !probe
            && !small
            && self.rate > 0
            && (!echo || self.surface_start && gen_id == 1);
        self.fresh_picture = picture && !self.peripheral_motion;
        let mut map = vec![0; g.len().div_ceil(8)];
        let opaque = !probe && self.surface_start && gen_id == 1 && self.layer.surface.is_some();
        let video_pts = clock.max(self.pts);
        let quiet = self.quiet_period(changed * 2 < g.len());
        let mut order = Vec::new();
        let mut reuse = Vec::new();
        if !idle {
            self.gradient = false;
        } else if self.planar
            && self.batch
            && self.layer.surface.is_some()
            && !self.gradient
            && self.dirty.iter().filter(|&&d| d).count() > g.len() / 4
        {
            self.gradient = video::gradient(g, &self.latest);
        }
        // A pane can stop on a new page while its old scroll still
        // contributes to the activity history. Only suppress redundant
        // repairs when a majority of the frame was continuously active.
        let animation = idle
            && self.batch
            && !self.replacing
            && self.sustained.iter().filter(|&&hot| hot >= 3).count() * 2 > g.len();
        // A static label can start in the tile above its text. That tile
        // may already have been skipped as non-UI during animation. Revisit
        // it on silence if a flat background spans the two boundary rows.
        let label_edge = |i: usize| {
            let below = i + g.w.div_ceil(SIDE);
            if self.sustained[i] >= 3
                || self.sustained.get(below).is_none_or(|&n| n >= 3)
                || !video::exact_worthy(g, &self.latest, below)
            {
                return false;
            }
            let (x, y, w, _) = g.rect(below);
            let k = 4 * (y * g.w + x);
            let above = &self.latest[k - 4 * g.w..][..4 * w];
            above == &self.latest[k..k + 4 * w] && above[4..] == above[..above.len() - 4]
        };
        // A new capture never pays for unrelated underlay repairs. In
        // particular, a deferred or rejected picture stays video-owned.
        for i in 0..g.len() {
            let fresh = opaque || self.layer.changed.get(i) == Some(&true);
            if surface && self.batch && !idle && !quiet_foreground && !fresh && self.dirty[i] {
                self.refine_at = Some(video_pts + quiet);
                continue;
            }
            let mut movie = fresh && picture;
            if movie && video::reduce(g) {
                let (x, y, w, h) = g.rect(i);
                movie = x + w <= (g.w & !1) && y + h <= (g.h & !1);
            }
            if movie {
                map[i / 8] |= 1 << (i % 8);
            } else {
                map[i / 8] &= !(1 << (i % 8));
                if animation && self.layer.active[i] && label_edge(i) {
                    self.dirty[i] = true;
                    order.push(i);
                    continue;
                }
                if !self.dirty[i] {
                    continue;
                }
                let due = self.changed_at.get(i).copied().unwrap_or(0) + quiet;
                if !fresh
                    && !self.replacing
                    && self.changed_at.get(i).is_some()
                    && self.layer.active.get(i) == Some(&true)
                    && video_pts < due
                {
                    self.refine_at = Some(self.refine_at.unwrap_or(u64::MAX).min(due));
                } else if animation && self.layer.active[i] && self.sustained[i] >= 3 {
                    self.dirty[i] = false;
                } else if self.batch
                    && !fresh
                    && !self.replacing
                    && self.layer.active[i]
                    && surface
                    && !self.gradient
                    && !video::exact_worthy(g, &self.latest, i)
                    && !self.known(i, acked)
                {
                    self.dirty[i] = false;
                } else {
                    order.push(i);
                }
            }
        }
        // The beginning of a word can still be under a scaled overlay
        // when the first glyph arrives mid-refinement. Include the
        // preceding acknowledged text in this same sparse edit, using
        // only a version reference. Never queue extra pixel data.
        if self.refining_set
            && !self.replacing
            && self.after_hold
            && echo
            && !idle
            && changed == 1
            && let [i] = order[..]
            && i % g.w.div_ceil(SIDE) > 0
            && !self.layer.active[i - 1]
            && !self.dirty[i - 1]
            && (1..=acked).contains(&self.canvas.versions[i - 1])
        {
            reuse.push((
                i - 1,
                g.read(&self.canvas.pixels, i - 1),
                self.canvas.versions[i - 1],
            ));
        }
        // A new page of text is often far smaller as exact pixels than as
        // a picture, which takes at least an eighth of a bit per pixel. Then
        // send only the pixels. A video or a game has no page palette, and a
        // page that keeps changing is cheaper as motion, also where some of its
        // pictures change only half of it.
        let page = changed * 4 >= 3 * g.len();
        let again = page && self.now.saturating_sub(std::mem::replace(&mut self.paged, self.now)) < 250_000_000;
        if self.atomic
            && self.batch
            && picture
            && !self.replacing
            && deferred.is_empty()
            && gen_id > 1
            && (self.layer.streak < 2 || self.layer.last_area * 2 < g.len() && !again)
            && page
            && let timer = std::time::Instant::now()
            && let Some(page) = background::whole(g, &self.latest, g.w * g.h / 64, &mut self.crew)?
        {
            self.packing = timer.elapsed().as_nanos() as u64;
            let rows = g.h.div_ceil(SIDE);
            self.reason = "exact-cut";
            self.layer.last_area = changed;
            return Ok(self.exact_band(b, 0, rows, &page));
        }
        // Use the whole page palette when it fits. Divide dense pages
        // into full-width bands, so a fresh capture can interrupt the
        // transmission without exposing an incomplete page.
        if self.atomic
            && idle
            && !self.replacing
            && self.refine_at.is_none()
            && let Some(row) = self.page_row.take()
            && (row > 0
                || order.len() * 2 > g.len()
                    && (self.after_hold || self.layer.streak > 2)
                    && !self.mostly_known(&order, acked))
            && let Some((page, rows)) = background::band(g, &self.latest, row, self.rate, &mut self.crew)?
        {
            self.reason = "exact-quiet";
            if (row + rows) * SIDE < g.h {
                self.page_row = Some(row + rows);
                self.refine_at = Some(video_pts);
            }
            return Ok(self.exact_band(b, row, rows, &page));
        }
        // A drag often uncovers the same desktop that was underneath
        // the video layer. Unmask it in one ordered transaction instead
        // of re-compressing those tiles together with unrelated changes.
        if self.batch && idle && !self.replacing && order.len() >= 4 {
            order.retain(|&i| {
                if !self.layer.active[i] {
                    return true;
                }
                let tile = g.read(&self.latest, i);
                let Some(version) = self.canvas.shown_before(i, &tile, acked) else {
                    return true;
                };
                reuse.push((i, tile, version));
                self.dirty[i] = false;
                self.layer.active[i] = false;
                false
            });
            if !reuse.is_empty() && !order.is_empty() {
                self.refine_at = Some(0);
                order.clear();
            }
        }
        let mut mapped = map.iter().any(|&x| x != 0);
        // Nothing changed and no exact text is due, but some tiles are still
        // shown from a coarse picture. Coding it again waits for the queue.
        if self.queued {
            let slot = video_pts + 1_000_000_000 / self.layer.picture_hz() as u64;
            self.layer.still_at = self.layer.still_at.max(slot);
        }
        let calm = idle && self.batch && !self.replacing && !self.refining_set && !self.dirty.contains(&true);
        let owed = self.layer.owed().next().is_some();
        self.layer.quiet =
            calm && !owed && !self.queued && self.layer.wants_two(self.rate) && video_pts >= self.quiet_at();
        let still = calm && owed && video_pts >= self.repeat_at() || self.layer.quiet;
        let video = mapped && self.layer.due(video_pts) || still;
        if mapped && !video {
            self.refine_at = Some(self.layer.slot());
            order.clear();
        } else {
            self.layer.changed.fill(false);
        }
        if !deferred.is_empty() {
            for i in deferred {
                self.dirty[i] = true;
                self.layer.changed[i] = true;
            }
            self.refine_at = Some(self.refine_at.unwrap_or(u64::MAX).min(self.background_at));
        }
        // Prefer warming on scene changes and small, repeated UI updates.
        // Continuous high-entropy frames otherwise evict useful desktops.
        let warm =
            gen_id == 1 || self.pts.saturating_sub(self.last_pts) > 300_000_000 || order.len() <= 6;
        self.last_pts = self.pts;
        self.progressive = probe;
        // A repeat is a picture, not part of an exact pass.
        self.refining &= !still;
        self.layer.still = still;
        if video {
            self.layer.swap = !idle
                && (self.pts.saturating_sub(self.layer.next_pts) > 150_000_000
                    || (changed * 4 > g.len() * 3 && self.layer.streak < 2)
                    || self.layer.dimensions == (0, 0));
            self.layer.generation = gen_id;
            if !self.layer.reset {
                self.layer.acked = acked;
            }
            // When the viewer has most of these tiles exactly, a single change is
            // sharp in a moment for next to nothing. Its picture needs no text.
            let tiles: Vec<_> = (0..g.len()).filter(|&i| video::selected(&map, i)).collect();
            self.layer.text_known = self.layer.streak < 2 && self.mostly_known(&tiles, acked);
            // Words the viewer holds leave the exact text patch. Candidates
            // include the owed tiles a repeat may still reveal.
            let mut candidates = map.clone();
            if self.glyphs.is_some() {
                for i in self.layer.owed() {
                    candidates[i / 8] |= 1 << (i % 8);
                }
            }
            let center = self
                .caret
                .map_or(self.focus, |(x, y, _)| (x + SIDE / 2, y + SIDE / 2));
            let (mut section, mut glyph_bytes) = (Vec::new(), 0);
            // On a slow link moving text would never be paid from what the
            // picture leaves, so it takes an eighth of the picture's share
            // first, while that text keeps moving and nothing new waits.
            let moving = picture
                && !typing
                && !self.queued
                && self.layer.streak >= 2
                && !self.layer.swap
                // Every capture restarts at row 0; a later row is a page
                // still going out exactly.
                && self.page_row.is_none_or(|row| row == 0);
            // Text that goes out as moved is exact already. New shapes would
            // only take from the picture what it needs.
            let moving = moving && !self.layer.kept.carried;
            // What the last picture held says whether text moves: this one's
            // is found while the encoder works.
            let slice = match &self.glyphs {
                Some(host)
                    if moving && host.text && (SLICE_FROM..=SLICE_UP_TO).contains(&self.rate) =>
                {
                    self.rate / 8
                }
                _ => 0,
            };
            // The encoder still codes the words; the exact text patch,
            // which the viewer draws over them, leaves them out.
            let (host, latest) = (&self.glyphs, &self.latest);
            let find = |crew: &mut Crew| {
                host.as_ref()
                    .map(|host| host.prepare(g, latest, &candidates, acked, center, crew))
                    .unwrap_or(Err(-1))
            };
            let find: Option<&crate::glyph::Find> = if host.is_some() { Some(&find) } else { None };
            let rate = self.rate - slice;
            let known = Some((&self.canvas, acked));
            let unit = self.layer.encode_beside(g, latest, video_pts, rate, &map, known, find)?;
            let mut glyphs = self.layer.found.take();
            if let (Some(host), None, false) = (&mut self.glyphs, &glyphs, unit.is_empty()) {
                host.skip();
            }
            if unit.is_empty() {
                // Nothing reached the decoder. Keep the entire damage set
                // pending, including any underlay reveals. Fresh captures
                // may replace the pixels but never the outstanding damage.
                for i in 0..g.len() {
                    if video::selected(&map, i) {
                        self.dirty[i] = true;
                        self.layer.changed[i] = !idle;
                    }
                }
                // Never turn repeated hardware refusals into a stream
                // of exact squares. A stopped capture still needs a
                // bounded recovery if the encoder cannot produce it.
                let playing = self.batch && video_pts.saturating_sub(self.pts) < quiet;
                if still {
                    return Ok((Vec::new(), 0));
                }
                if self.layer.rejections < 3 || playing {
                    for &i in &order {
                        self.layer.changed[i] |= !idle;
                    }
                    self.refine_at = Some(self.layer.next_pts);
                    return Ok((Vec::new(), 0));
                }
                // A refused unit never reached the receiver. Keep the
                // exact repair preemptible so it cannot block a newer
                // capture behind a lossless full-screen transaction.
                self.refining = true;
                order = (0..g.len()).filter(|&i| self.dirty[i]).collect();
                self.layer.changed.fill(false);
                self.refine_at = None;
                mapped = false;
            } else {
                if self.replacing {
                    for i in 0..g.len() {
                        if video::selected(&map, i) {
                            let (_, _, w, h) = g.rect(i);
                            self.canvas.apply(i, &vec![0; w * h * 4], 0);
                        }
                    }
                }
                if self.batch && !self.replacing {
                    self.layer.reveal(g, &mut map);
                    // Text shapes for moving words come from what the picture
                    // leaves of its share, before repairs. A new screen settles
                    // through exact text instead.
                    if let (Some(host), Some(update)) = (&mut self.glyphs, glyphs.take()) {
                        let (share, earn) = match self.rate {
                            0 => (4 << 20, 4 << 20),
                            50_000_000 => (0, 0),
                            rate if rate < SLICE_FROM => (0, 0),
                            rate => {
                                let share = rate as usize / self.layer.picture_hz();
                                let own = slice as usize / self.layer.picture_hz();
                                let spare = (share - own).saturating_sub(self.layer.bytes);
                                (share, if moving { own + spare / 2 } else { 0 })
                            }
                        };
                        glyph_bytes = host.append(&mut section, update, gen_id, earn, share);
                    }
                    // Pay exactly too if repeating the picture stops helping.
                    if picture && !typing && !self.queued {
                        order.extend(self.repay(video_pts, share.max(self.layer.credit).saturating_sub(glyph_bytes)));
                    } else if still && self.layer.stalled() {
                        order.extend(self.repay(video_pts, budget.max(16384)));
                    }
                    for i in &order {
                        map[i / 8] &= !(1 << (i % 8));
                    }
                }
                mapped = true;
                if let (Some(host), Some(update)) = (&mut self.glyphs, glyphs.take()) {
                    host.append(&mut section, update, gen_id, 0, 0);
                }
                let carried = if section.is_empty() { 0 } else { GLYPHS };
                b[4..8].copy_from_slice(&(self.colour | VIDEO | carried).to_le_bytes());
                b.extend(map);
                b.extend((unit.len() as u32).to_le_bytes());
                b.extend(unit);
                b.extend(section);
            }
            if !idle && mapped {
                self.refine_at = Some(self.refine_at.unwrap_or(u64::MAX).min(video_pts + quiet));
            }
        }
        if small && !typing && !self.queued {
            order.extend(self.repay(video_pts, share.max(self.layer.credit)));
        }
        self.reason = if self.layer.bytes > 0 {
            if self.replacing {
                "video-recovery"
            } else if opaque {
                "video-start"
            } else if self.layer.swap {
                "video-swap"
            } else if still {
                "video-still"
            } else {
                "video-motion"
            }
        } else if self.refining {
            "exact-quiet"
        } else if gen_id == 1 {
            "exact-start"
        } else if self.replacing {
            "exact-recovery"
        } else if reading.is_some() {
            "exact-focus"
        } else {
            "exact-damage"
        };
        let mut updates = Vec::new();
        for (i, tile, version) in reuse {
            self.dirty[i] = false;
            self.layer.active[i] = false;
            b.extend((i as u16).to_le_bytes());
            b.extend(5u16.to_le_bytes());
            b.push(PRIOR);
            b.extend(version.to_le_bytes());
            updates.push((i, tile));
        }
        // After the reading hint, finish nearby lines across the damage
        // before moving on to the rest of each column.
        // The pointer can be parked far from the caret. Retain the last
        // small edit across intervening background captures. Include the
        // neighbouring tile row when glyphs straddle a boundary.
        if typing
            && !idle
            && let Some(&i) = order.iter().find(|&&i| {
                self.changed_at.get(i) == Some(&self.pts)
                    && self.sustained.get(i).copied().unwrap_or(0) < 3
            })
        {
            let (x, y, _, _) = g.rect(i);
            self.caret = Some((x, y, self.typing_until));
        }
        let caret = self.caret.filter(|&(_, _, until)| video_pts < until);
        let mut focus = self.focus;
        let settling = self.batch
            && self.layer.surface.is_some()
            && (idle || quiet_foreground)
            && order.len() >= 16;
        if settling {
            let (x, y) = order
                .iter()
                .map(|&i| g.rect(i))
                .fold((0, 0), |(a, b), (x, y, w, h)| {
                    (a + x + w / 2, b + y + h / 2)
                });
            focus = (x / order.len(), y / order.len());
        }
        let center = caret.map_or(focus, |(x, y, _)| (x + SIDE / 2, y + SIDE / 2));
        if self.refining || reading.is_some() || budget < usize::MAX {
            // For a scrolling pane, finish whole lines near the centre
            // of the damage, including their leading and trailing edges.
            let pane = settling && order.len() * 2 < g.len();
            // Read across broad changes from the leading edge of each band.
            // Explicit caret and reading hints still win.
            let lines = settling
                && !pane
                && self.rate >= 500_000
                && (self.layer.streak >= 2 || self.after_hold);
            order.sort_by_cached_key(|&i| {
                let (x, y, w, h) = g.rect(i);
                let fresh = self.changed_at.get(i) == Some(&self.pts) && !idle;
                let detail =
                    self.batch && !self.gradient && video::estimate(g, &self.latest, i) > 12;
                (
                    !fresh,
                    caret.map_or(0, |(cx, cy, _)| {
                        x.abs_diff(cx) / SIDE + 4 * (y.abs_diff(cy) / SIDE)
                    }),
                    reading.is_none_or(|r| {
                        x >= (r.x + r.width) as usize
                            || y >= (r.y + r.height) as usize
                            || x + w <= r.x as usize
                            || y + h <= r.y as usize
                    }),
                    pane && (y / SIDE).abs_diff(center.1 / SIDE) > 1,
                    self.batch
                        && self.layer.surface.is_some()
                        && self.layer.streak < 2
                        && !pane
                        && !lines
                        && detail,
                    self.batch
                        && self.layer.surface.is_some()
                        && !self.gradient
                        && !video::strokes(g, &self.latest, i)
                        && !i
                            .checked_sub(g.w.div_ceil(SIDE))
                            .is_some_and(|j| video::strokes(g, &self.latest, j)),
                    detail,
                    !self.batch && !video::strokes(g, &self.latest, i),
                    (y + h / 2).abs_diff(center.1) / (g.h / 10).max(SIDE),
                    if lines {
                        x
                    } else {
                        (x + w / 2).abs_diff(center.0)
                    },
                    x,
                    y,
                )
            });
        }
        // Bound bursts even during bootstrap. Grouping columns lets zstd
        // share glyphs across lines within one block.
        if self.batch
            && (self.refining || quiet_foreground)
            && !self.replacing
            && order.len() >= 4
            && !mapped
            && updates.is_empty()
        {
            // Pooled updates are indivisible. The transport must never
            // parse their compressed payload as independent tile groups.
            self.refining = true;
            self.reason = "exact-quiet";
            let mut raw = Vec::new();
            let mut bits = vec![0u8; g.len().div_ceil(8)];
            let mut cost = 0;
            let mut count = 0;
            let surface = self.layer.surface.is_some();
            let planar = self.gradient && idle && !typing;
            let text = surface && !typing;
            // Coalesce large repaints so repeated text shares a Zstd window.
            // Only grow the burst when the whole block fits in 1/30 s.
            // Keep the first lines of a scrolling pane in a smaller group.
            let first = video_pts.saturating_sub(self.pts) < 130_000_000
                && self.layer.active.iter().filter(|&&v| v).count() * 2 < g.len();
            let large =
                text && idle && !planar && !first && order.len() >= 64 && self.rate >= 64_000 * 30;
            let burst = if text {
                // Apply the packet-size floor once per batch. Multiplying a
                // floored frame budget can delay an edit for half a second.
                let frame = self.rate as usize / self.layer.picture_hz();
                if self.queued && self.after_hold {
                    // A page switch can refill an already backed-up link.
                    // Limit its first repairs to two frames or one packet.
                    (frame * 2).clamp(1024, 40_000)
                } else {
                    (frame * 5).clamp(2048, if large { 64_000 } else { 40_000 })
                }
            } else {
                budget
            };
            let cap = if !planar && surface && !text {
                32
            } else if !planar && text && first {
                48
            } else {
                128
            };
            let estimate_limit =
                burst.min(if large { 16_000 } else { 8000 }) * if text { 12 } else { 3 };
            // Tiles that the viewer nearly has go together, as differences. The
            // others follow whole.
            let known: Vec<_> = order.iter().map(|&i| self.known(i, acked)).collect();
            let prior = known[0];
            let (same, other): (Vec<_>, Vec<_>) =
                order.iter().zip(&known).partition(|&(_, &k)| k == prior);
            let alike = same.len();
            order = same.into_iter().chain(other).map(|(&i, _)| i).collect();
            for &i in order[..alike].iter().take(cap) {
                let price = video::estimate(g, &self.latest, i);
                if !planar && count > 0 && cost + price > estimate_limit {
                    break;
                }
                cost += price;
                count += 1;
                bits[i / 8] |= 1 << (i % 8);
            }
            let planar = planar && !prior;
            // The sparse cost probe can miss most of a textured wallpaper.
            // Check actual bytes before committing the predictor. A new
            // capture can supersede all but this one bounded transaction.
            let mut tiles = Vec::with_capacity(count);
            let packed = loop {
                tiles.clear();
                raw.clear();
                for i in (0..g.len()).filter(|&i| video::selected(&bits, i)) {
                    let tile = g.read(&self.latest, i);
                    if prior {
                        raw.extend(
                            tile.iter()
                                .zip(g.read(&self.canvas.pixels, i))
                                .map(|(a, b)| a.wrapping_sub(b)),
                        );
                    } else {
                        raw.extend_from_slice(&tile);
                    }
                    tiles.push((i, tile));
                }
                if planar {
                    // Adjacent pixels in a dithered ramp have repetitive
                    // differences within each channel, but not across RGB.
                    let mut planes = Vec::with_capacity(raw.len());
                    for c in 0..4 {
                        let mut prev = 0;
                        for &v in raw[c..].iter().step_by(4) {
                            planes.push(v.wrapping_sub(prev));
                            prev = v;
                        }
                    }
                    raw = planes;
                }
                let packed =
                    zstd::bulk::compress(&raw, if text { 11 } else { 5 }).map_err(|_| -2)?;
                // Bound the actual compressed burst on software paths too.
                let limit = if planar {
                    if video_pts < self.interaction_until {
                        budget
                    } else {
                        (self.rate as usize / 2).clamp(16384, 100000)
                    }
                } else if typing {
                    budget.min(4096)
                } else if !text && self.queued && reading.is_some() {
                    budget.min(8000)
                } else if surface {
                    burst
                } else {
                    budget.saturating_mul(3).max(24_000)
                };
                if count == 1 || packed.len() <= limit {
                    break packed;
                }
                let keep = (count * limit / packed.len()).max(1);
                // Trim in priority order, then rebuild in wire order.
                for &i in &order[keep..count] {
                    bits[i / 8] &= !(1 << (i % 8));
                }
                count = keep;
            };
            for (i, tile) in tiles {
                self.canvas.apply(i, &tile, gen_id);
                self.layer.active[i] = false;
                self.dirty[i] = false;
            }
            b[4..8].copy_from_slice(&(self.colour | BATCH | REFINE).to_le_bytes());
            b.extend(bits);
            b.push(if planar {
                3
            } else if prior {
                2
            } else {
                0
            });
            self.demoted = packed.len();
            b.extend(packed);
            if count < order.len() {
                let next = if text {
                    video_pts
                } else {
                    video_pts + (self.demoted as u64 + 128) * 1_200_000_000 / self.rate.max(1)
                };
                self.refine_at = Some(self.refine_at.unwrap_or(u64::MAX).min(next));
            }
            self.mark_refinement(&mut b);
            self.canvas.commit(gen_id);
            return Ok((b, (raw.len() / 4) as u64));
        }
        let reused = updates.len();
        let mut records = Vec::new();
        let mut size = 0;
        // Limit history searches to local repaints.
        let repaint = order.len() * 4 <= g.len();
        // The frame budget limits idle work only. A sparse edit or
        // odd-size video fringe must fit into the same ordered END.
        let indivisible = !self.refining && !probe && (surface && self.batch || changed <= 2);
        let mut partial = false;
        for i in order {
            if !indivisible && size >= budget {
                partial = true;
                self.refine_at = Some(0);
                break;
            }
            self.dirty[i] = false;
            let tile = g.read(&self.latest, i);
            let base = g.read(&self.canvas.pixels, i);
            let demote = self.replacing || self.layer.active.get(i) == Some(&true);
            if demote {
                self.layer.active[i] = false;
            }
            if !demote && self.canvas.versions[i] != 0 && base == tile {
                continue;
            }

            let (_, _, w, h) = g.rect(i);
            // The lossless predictor survives video ownership. It is
            // safe for a delta after commit, unless a cut invalidates it.
            // Always emit a record to remove the receiver overlay.
            let (data, work) = if self.replacing {
                (crate::codec::encode(&tile, &[], 0, 0, None)?, w * h)
            } else if let Some(op) = ready.remove(&i) {
                op
            } else {
                self.tile_op(i, &tile, &base, acked, repaint)?
            };
            if demote && !self.replacing {
                self.demoted += 4 + data.len();
            }
            size += 4 + data.len();
            records.push((i, data, warm && work == w * h));
            updates.push((i, tile));
            area += work;
        }
        self.progressive &= partial || (self.refining && self.refine_at.is_some());
        if probe && partial {
            // Reclassify the unsent region even if the source is static.
            self.layer.changed.clone_from(&self.dirty);
            self.ready = true;
        }
        let mut puts = Vec::new();
        for ((i, mut data, admit), (_, tile)) in records.into_iter().zip(&updates[reused..]) {
            if admit
                && (24..6000).contains(&data.len())
                && let Some(slot) = self.cache.put(tile, acked, gen_id)
            {
                if gen_id == 1 {
                    puts.push((i as u16, slot));
                }
                self.puts = true;
                let mut put = vec![PUT];
                put.extend(slot.to_le_bytes());
                put.extend(data);
                data = put;
            }
            b.extend((i as u16).to_le_bytes());
            b.extend((data.len() as u16).to_le_bytes());
            b.extend(data);
        }
        if gen_id == 1
            && self.refine_at.is_none()
            && g.len() > 4
            // Keep large loads on the incremental path. A pooled block
            // defers all decoding until its last fragment arrives.
            && b.len() <= 128 * 1024
            && let Some(packed) = background::pack(&self.latest, &puts)?
            && packed.len() < b.len() - FRAME_HEADER
        {
            b.truncate(FRAME_HEADER);
            b[4..8].copy_from_slice(&(self.colour | BACKGROUND).to_le_bytes());
            b.extend(packed);
        }
        // A cut can leave no pixels to resend when later independent
        // writes covered the entire missing generation. Still publish
        // its ordered reset so future generations have a common base.
        // If a newer edit paid the last outstanding square, an empty
        // boundary still publishes the rest of the interrupted pass.
        let finish = self.refining_set && self.refining && self.refine_at.is_none();
        if !self.refining && self.refining_set && self.refine_at.is_none() {
            self.refine_at = Some(video_pts + quiet);
        }
        if updates.is_empty() && self.layer.bytes == 0 && !self.replacing && !finish {
            b.clear()
        } else {
            // A pass that motion broke off ends here once nothing of it is left to
            // send. Its last unit waits for a moment without a change, and beside a
            // clock that runs there is none: what had arrived would stay hidden.
            if !self.refining && self.refining_set && self.atomic {
                let layer = &self.layer;
                let waits = |i: usize| layer.active[i] && !layer.changed[i] && self.dirty[i];
                if layer.owed().next().is_none() && !(0..g.len()).any(waits) {
                    self.refining_set = false;
                    b[7] |= (REFINE >> 24) as u8;
                }
            }
            self.mark_refinement(&mut b);
            for (i, tile) in updates {
                self.canvas.apply(i, &tile, gen_id);
            }
            self.canvas.commit(gen_id);
        }
        self.replacing = false;
        Ok((b, area as u64))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn moving_is_more_than_half_the_screen_in_sustained_motion() {
        let mut e = super::Encoder::default();
        assert!(!e.moving());
        e.sustained = vec![3, 3, 0, 0];
        assert!(!e.moving());
        e.sustained = vec![3, 4, 3, 0];
        assert!(e.moving());
    }
    use super::*;

    #[test]
    fn a_late_sum_of_a_large_picture_comes_in_parts() {
        let (w, h) = (3440, 1440);
        let mut screen = vec![90u8; w * h * 4];
        screen.chunks_mut(4099).enumerate().for_each(|(i, c)| c[0] = i as u8);
        let mut e = Encoder::default();
        e.seed(Canvas::new(w, h));
        let info = crate::api::Frame { width: w as u32, height: h as u32, stride: w * 4, format: 1, colour: 1, capture_ns: 1, cursor: Default::default() };
        let dirty = [crate::api::Rect { x: 0, y: 0, width: w as u32, height: h as u32 }];
        e.capture(Capture { info: &info, pixels: &screen, dirty: &dirty }).unwrap();
        e.sums.fill(None);
        let mut left = e.sums.len();
        let mut calls = 0;
        let sum = loop {
            let sum = e.sum(u64::MAX);
            let now = e.sums.iter().filter(|s| s.is_none()).count();
            // 5 MB and what is left of a row of squares.
            assert!((left - now) * w * 4 * SIDE < (5 << 20) + w * 4 * SIDE);
            assert_eq!(sum == 0, now > 0);
            (left, calls) = (now, calls + 1);
            if now == 0 {
                break sum;
            }
        };
        assert_eq!((calls, sum), (4, crc32fast::hash(&screen)));
    }
    #[test]
    fn rejected_motion_retries_all_damage_with_latest_pixels_without_ack() {
        struct DropOnce(bool);
        impl video::SurfaceEncoder for DropOnce {
            fn supports_scaling(&self) -> bool {
                true
            }
            fn encode(
                &mut self,
                w: usize,
                h: usize,
                _: bool,
                settings: video::VideoSettings,
                pixels: &[u8],
                stride: usize,
            ) -> Result<(Vec<u8>, u8)> {
                assert_eq!(settings.bps, 20_000_000);
                assert_eq!(stride, 1280 * 4);
                if !std::mem::replace(&mut self.0, true) {
                    assert_eq!((w, h), (1280, 720));
                    return Ok((Vec::new(), 0));
                }
                assert_eq!((w, h), (1280, 720));
                assert!(!settings.reset);
                assert_eq!(pixels[0], 99);
                Ok((vec![2, 1, 2], 30))
            }
        }
        let mut e = Encoder {
            batch: true,
            rate: 2_500_000,
            ready: true,
            pts: 100_000_000,
            ..Default::default()
        };
        e.seed(Canvas::new(1280, 720));
        e.layer.surface = Some(Box::new(DropOnce(false)));
        e.latest.fill(80);
        e.layer.changed.fill(true);
        e.layer.active[3] = true;
        assert!(e.encode(0).unwrap().0.is_empty());
        assert_eq!(e.canvas.generation, 0);
        assert!(e.layer.active[3] && !e.layer.active[0]);
        assert_eq!(e.refine_at, Some(e.layer.next_pts));
        e.now = e.layer.next_pts;
        e.pts = e.now;
        e.ready = true;
        e.latest[0] = 99;
        let (frame, _) = e.encode(0).unwrap();
        let n = e.canvas.grid.len();
        assert!((0..n).all(|i| video::selected(&frame[FRAME_HEADER..], i)));
        assert_eq!(&frame[FRAME_HEADER + 4 + n.div_ceil(8)..], &[2, 1, 2]);
        assert!(e.dirty.iter().all(|v| *v));
        assert!(e.refine_at.is_some());
    }

    #[test]
    fn quiet_gradient_is_not_ui_even_with_dominant_colour() {
        let g = Grid { w: 64, h: 64 };
        let mut p = vec![12; 64 * 64 * 4];
        assert!(video::exact_worthy(g, &p, 0));
        for row in p.chunks_exact_mut(256) {
            for pixel in row[200..].chunks_exact_mut(4) {
                pixel[0] += 1;
            }
        }
        assert!(video::ui(g, &p, 0));
        assert!(!video::exact_worthy(g, &p, 0));
        p[10] = 240;
        assert!(video::exact_worthy(g, &p, 0));
    }

    #[test]
    fn background_motion_retains_last_capture_and_batches_foreground() {
        let mut e = Encoder {
            batch: true,
            rate: 120_000,
            ready: true,
            pts: 400_000_000,
            background_at: 450_000_000,
            reading: Some(crate::api::Rect {
                x: 0,
                y: 0,
                width: 64,
                height: 64,
            }),
            ..Default::default()
        };
        e.seed(Canvas::new(1024, 256));
        e.seeded = false;
        e.changed_at.resize(64, 0);
        e.sustained.resize(64, 0);
        e.sustained[48..].fill(5);
        e.layer.changed[48..].fill(true);
        e.layer.active[48..].fill(true);
        e.latest.fill(7);
        let (packet, _) = e.encode(0).unwrap();
        assert!(e.refining && packet[7] & (BATCH >> 24) as u8 != 0);
        assert!(e.layer.changed[48..].iter().all(|&x| x));
        assert!(e.dirty[48..].iter().all(|&x| x));
        assert_eq!(e.refine_at, Some(450_000_000));
        e.reading = None;
        e.tiles_only = true;
        e.encode(1).unwrap();
        assert!(e.dirty.iter().all(|&x| !x));
    }

    #[test]
    fn idle_skips_only_sustained_video_in_broad_motion() {
        for moving in [2, 3] {
            let mut e = Encoder {
                batch: true,
                rate: 500_000,
                refine_at: Some(500_000_000),
                ..Default::default()
            };
            e.seed(Canvas::new(256, 64));
            e.canvas.generation = 1;
            e.layer.active.fill(true);
            e.sustained = vec![0; 4];
            e.sustained[..moving].fill(3);
            e.latest.fill(7);
            let (frame, _) = e.encode(1).unwrap();
            assert!(!frame.is_empty());
            // A half-screen pane settles exactly. Broad motion retains
            // the movie only under moving pixels, never the static label.
            for i in 0..4 {
                let retained = moving > 2 && i < moving;
                assert_eq!(e.layer.active[i], retained);
                assert_eq!(e.canvas.versions[i] == 2, !retained);
            }
            assert!(!e.dirty.contains(&true));
        }
    }

    #[test]
    fn static_label_top_edge_can_cross_into_a_skipped_tile() {
        for continuous in [false, true] {
            let mut e = Encoder {
                batch: true,
                rate: 500_000,
                refine_at: Some(500_000_000),
                ..Default::default()
            };
            e.seed(Canvas::new(64, 320));
            e.canvas.generation = 1;
            e.layer.active.fill(true);
            e.sustained = vec![0, 0, 3, 3, 3];
            e.latest.fill(7);
            e.dirty[0] = false;
            e.latest[..64 * 60 * 4].fill(30);
            if !continuous {
                e.latest[..64 * 64 * 4].fill(30);
            }
            e.latest[64 * 75 * 4] = 255;
            e.encode(1).unwrap();
            assert_eq!(e.layer.active, [!continuous, false, true, true, true]);
        }
    }

    #[test]
    fn win6_last_resize_minimize_close_survives_video_rejection() {
        // NVENC returns no unit when the bitstream exceeds frame_limit.
        // No further capture will arrive to correct the desktop.
        struct Oversized;
        impl video::SurfaceEncoder for Oversized {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                s: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                assert!(s.frame_limit > 0);
                Ok((Vec::new(), 42))
            }
        }
        let g = Grid { w: 640, h: 384 };
        let desktop = |right: usize| {
            let mut p = Vec::new();
            for y in 0..g.h {
                for x in 0..g.w {
                    let pixel = if (128..right).contains(&x) && (64..320).contains(&y) {
                        if y < 94 {
                            [42, 43, 110, 255]
                        } else {
                            [66, 66, 204, 255]
                        }
                    } else {
                        [(90 + x / 6) as u8, (60 + y / 3) as u8, 24, 255]
                    };
                    p.extend(pixel);
                }
            }
            p
        };
        let mut failures = Vec::new();
        for (name, right) in [("close", 128), ("minimize", 128), ("resize", 320)] {
            let mut e = Encoder::default();
            e.seed(Canvas::new(g.w, g.h));
            let mut rx = Canvas::new(g.w, g.h);
            let mut stage = Staging::default();
            e.latest = desktop(512).into();
            let (first, _) = e.encode(0).unwrap();
            stage.push(&mut rx, &first, true).unwrap();
            assert!(rx.pixels == e.latest);
            e.layer.surface = Some(Box::new(Oversized));
            e.batch = true;
            e.rate = 600_000;
            e.ready = true;
            e.pts = 1_000_000_000;
            e.now = e.pts;
            e.latest = desktop(right).into();
            e.changed_at.resize(g.len(), 0);
            for i in 0..g.len() {
                if g.read(&rx.pixels, i) != g.read(&e.latest, i) {
                    e.dirty[i] = true;
                    e.layer.changed[i] = true;
                    e.changed_at[i] = e.pts;
                }
            }
            for _ in 0..32 {
                let (frame, _) = e.encode(rx.generation).unwrap();
                if !frame.is_empty() {
                    stage.push(&mut rx, &frame, true).unwrap();
                }
                let Some(next) = e.refine_at else { break };
                e.now = e.now.max(next).max(e.layer.slot());
                if e.now > e.pts + 100_000_000 {
                    break;
                }
            }
            let stale = (0..g.len())
                .filter(|&i| g.read(&rx.pixels, i) != g.read(&e.latest, i))
                .count();
            eprintln!("{name}: {stale} stale tiles, next wakeup {:?}", e.refine_at);
            if let Some(dir) = std::env::var_os("WIN6_DUMP") {
                let path = std::path::PathBuf::from(dir);
                for (kind, p) in [("receiver", &rx.pixels[..]), ("source", &e.latest[..])] {
                    std::fs::write(path.join(format!("{name}-{kind}.bgra")), p).unwrap();
                }
            }
            if stale != 0 || e.refine_at.is_some() || e.dirty.contains(&true) {
                failures.push(name);
            }
        }
        assert!(failures.is_empty(), "stale: {failures:?}");
    }

    #[test]
    fn two_encoders_begin_when_nothing_changes_and_nobody_sees_it() {
        use std::cell::RefCell;
        use std::rc::Rc;
        struct Surface(Rc<RefCell<Vec<(usize, bool, usize)>>>);
        impl video::SurfaceEncoder for Surface {
            fn encode(&mut self, _: usize, _: usize, _: bool, s: video::VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
                self.0.borrow_mut().push((s.parts, s.reset, s.min_qp));
                Ok((vec![2; 3000], 12))
            }
        }
        let g = Grid { w: 3456, h: 2168 };
        let seen = Rc::default();
        let mut e = Encoder { batch: true, atomic: true, surface_start: true, rate: 12_000_000, ..Default::default() };
        e.seed(Canvas::new(g.w, g.h));
        e.layer.surface = Some(Box::new(Surface(Rc::clone(&seen))));
        e.layer.two_parts = true;
        let all = [crate::api::Rect { x: 0, y: 0, width: g.w as u32, height: g.h as u32 }];
        let mut at = 1_000_000_000;
        let mut shoot = |e: &mut Encoder, value: u8| {
            at = e.now.max(at) + 16_666_667;
            // A photo: no palette, so that only the encoder can carry it.
            let src: Vec<u8> = (0..g.w * g.h).flat_map(|i| [(i * 7) as u8 ^ value, (i / 11) as u8, (i / g.w) as u8, 255]).collect();
            let info = crate::api::Frame { width: g.w as u32, height: g.h as u32, stride: g.w * 4, format: 1, colour: 1, capture_ns: at, cursor: Default::default() };
            e.capture(Capture { info: &info, pixels: &src, dirty: &all }).unwrap();
            e.now = at;
            e.encode(e.canvas.generation).unwrap();
        };
        (0..12).for_each(|n| shoot(&mut e, n));
        assert!(seen.borrow().iter().all(|s| s.0 == 1), "not in motion");
        let stopped = e.now;
        let mut change = None;
        for _ in 0..400 {
            let Some(due) = e.refine_at else { break };
            // Behind a queue it waits, without polling at once.
            e.now = e.now.max(due);
            e.queued = true;
            e.encode(e.canvas.generation).unwrap();
            assert!(e.refine_at.is_none_or(|due| due > e.now), "polls again at once");
            e.queued = false;
            let Some(due) = e.refine_at else { break };
            e.now = e.now.max(due);
            let before = seen.borrow().len();
            let frame = e.encode(e.canvas.generation).unwrap().0;
            let new = seen.borrow()[before..].to_vec();
            if new.iter().any(|s| s.0 == 2 && s.1) {
                assert!(change.replace(e.now).is_none(), "once");
                assert_eq!(new[0].2, 32, "no finer than a new page");
                let map = &frame[FRAME_HEADER..][..g.len().div_ceil(8)];
                assert!(map.iter().all(|&m| m == 0), "the viewer keeps what it shows");
            }
        }
        assert!(e.refine_at.is_none(), "goes silent");
        assert!(change.expect("changes over") >= stopped + 300 * crate::MS);
        let before = seen.borrow().len();
        (0..3).for_each(|n| shoot(&mut e, 100 + n));
        assert!(seen.borrow()[before..].iter().all(|s| s.0 == 2 && !s.1), "motion goes on without a key picture");
    }

    #[test]
    fn native_motion_survives_changes_in_link_rate() {
        struct Surface;
        impl video::SurfaceEncoder for Surface {
            fn supports_scaling(&self) -> bool {
                true
            }
            fn encode(
                &mut self,
                w: usize,
                h: usize,
                _: bool,
                s: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                assert_eq!(s.bps, 400_000);
                assert_eq!((w, h), (1920, 1080));
                Ok((vec![2, 1, 2], 12))
            }
        }
        let mut e = Encoder {
            batch: true,
            rate: 50_000,
            ready: true,
            ..Default::default()
        };
        e.seed(Canvas::new(1920, 1080));
        e.layer.surface = Some(Box::new(Surface));
        e.layer.changed.fill(true);
        for (i, p) in e.latest.chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(&[(i % 1920 / 8) as u8, (i / 1920 / 5) as u8, 14, 255]);
        }
        let (first, _) = e.encode(0).unwrap();
        let offset = FRAME_HEADER + 4 + e.canvas.grid.len().div_ceil(8);
        assert_eq!(&first[offset..], &[2, 1, 2]);
        e.rate = 500_000;
        e.now = 500_000_000;
        assert!(e.encode(1).unwrap().0.is_empty());
        assert!(e.refine_at.is_none());
        e.rate = 50_000;
        e.pts = e.now + 50_000_000;
        e.now = e.pts;
        e.ready = true;
        e.layer.changed.fill(true);
        e.dirty.fill(true);
        e.latest[0] = 99;
        let (motion, _) = e.encode(2).unwrap();
        assert_eq!(&motion[offset..], &[2, 1, 2]);
    }

    /// Letters in the first `text` columns of tiles, a photo with hard edges and
    /// grain in the others.
    fn page(e: &mut Encoder, text: usize) {
        let (w, mut seed) = (e.canvas.grid.w, 17u32);
        for (n, p) in e.latest.chunks_exact_mut(4).enumerate() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let (x, y, grain) = (n % w, n / w, (seed >> 27) as u8);
            if x < text * SIDE {
                p.fill(if y % 20 < 12 && seed >> 24 < 60 { 16 } else { 255 });
            } else {
                let light = (x * 2 + y) as u8 / 2 + if x / 24 % 2 == 0 { 60 } else { 0 };
                p.copy_from_slice(&[light + grain, light / 2 + grain, 200 - light / 2 + grain, 255]);
            }
        }
    }

    #[test]
    fn a_tile_with_a_strip_of_page_is_no_photo() {
        let mut e = Encoder::default();
        e.seed(Canvas::new(1280, 640));
        page(&mut e, 0);
        let g = e.canvas.grid;
        assert!((0..g.len()).all(|i| video::photo(g, &e.latest, i)));
        // The page ends 8 rows into the second row of tiles.
        e.latest[..4 * g.w * (SIDE + 8)].fill(255);
        assert!((0..g.len()).all(|i| video::photo(g, &e.latest, i) == (i >= 40)));
        assert!(!video::ui(g, &e.latest, 20), "the whole tile still looks like a photo");
    }

    #[test]
    fn a_page_at_rest_gets_its_text_before_its_photos() {
        // An article scrolled in steps, two a second, while something small moves.
        let mut e = Encoder::default();
        e.seed(Canvas::new(1280, 640));
        page(&mut e, 10);
        let g = e.canvas.grid;
        assert!((0..g.len()).all(|i| video::ui(g, &e.latest, i) == (i % 20 < 10)));
        assert!((0..g.len()).any(|i| i % 20 >= 10 && video::strokes(g, &e.latest, i)), "it has edges");
        e.layer.active.fill(true);
        e.layer.changed.fill(false);
        e.layer.shown = vec![22; g.len()];
        e.layer.qp = 26;
        e.changed_at = vec![0; g.len()];
        let (mut text, mut photo, mut spent) = (0, 0, 0);
        for n in 0..30 {
            // 10 Mb/s: 18.5 kB a refresh.
            for i in e.repay(SETTLED + n * 16_666_667, 18_500) {
                e.layer.active[i] = false;
                if i % 20 < 10 {
                    text += 1;
                    assert_eq!(photo, 0, "a photo went before the text");
                } else {
                    photo += 1;
                    spent += video::estimate(g, &e.latest, i);
                }
            }
        }
        eprintln!("{text} of text, {photo} of photos with {spent} bytes");
        assert_eq!(text, g.len() / 2);
        // They look right already: only a page that stays gets them exactly.
        assert_eq!((photo, spent), (0, 0));
        for n in 0..400 {
            for i in e.repay(4 * SETTLED + n * 16_666_667, 18_500) {
                e.layer.active[i] = false;
                photo += 1;
            }
        }
        assert_eq!(photo, g.len() / 2);
    }

    /// What repay() keeps of a tile is what it would find now, also at the tiles beside
    /// and below one that changed: whether a tile is text depends on its neighbours.
    #[test]
    fn what_is_kept_of_a_tile_is_never_old() {
        let (w, h) = (640, 384);
        let mut e = Encoder::default();
        e.seed(Canvas::new(w, h));
        page(&mut e, 5);
        let g = e.canvas.grid;
        let words = e.latest.to_vec();
        let mut src = words.clone();
        let mut x = 41u32;
        let mut roll = |n: usize| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as usize % n
        };
        let (mut looked, mut turned) = (0, 0);
        for n in 1..400u64 {
            let at = n * 16_666_667;
            // One or two tiles become a page, a photo, words or flat.
            let mut dirty = Vec::new();
            for _ in 0..1 + roll(2) {
                let (to, from, flat) = (roll(g.len()), roll(g.len()), roll(3) == 0);
                let tile = if flat { vec![9; SIDE * SIDE * 4] } else { g.read(&words, from) };
                g.write(&mut src, to, &tile);
                let (x, y, w, h) = g.rect(to);
                dirty.push(crate::api::Rect { x: x as u32, y: y as u32, width: w as u32, height: h as u32 });
            }
            let info = crate::api::Frame { width: w as u32, height: h as u32, stride: w * 4, format: 1, colour: 1, capture_ns: at, cursor: Default::default() };
            e.capture(Capture { info: &info, pixels: &src, dirty: &dirty }).unwrap();
            e.layer.active.fill(true);
            e.layer.changed.fill(false);
            e.layer.shown = vec![28; g.len()];
            let before = e.looks.clone();
            e.look(at + SETTLED);
            for i in 0..g.len() {
                let now = (video::photo(g, &src, i), video::estimate(g, &src, i));
                assert_eq!(e.looks[i], Some(now), "tile {i}, picture {n}");
                looked += usize::from(before.get(i).is_none_or(Option::is_none));
                turned += usize::from(e.looks[i].map(|l| l.0) != before.get(i).copied().flatten().map(|l| l.0));
            }
        }
        assert!(turned > 100, "too little changed: {turned}");
        assert!(looked < 400 * g.len() / 4, "{looked} looks: nothing was kept");
    }

    #[test]
    fn a_tile_still_for_longer_is_paid_sooner_unless_the_motion_is_coarse() {
        // How many pictures until the first tile is sent exactly.
        let wait = |still: u64, motion: u8| {
            let mut e = Encoder::default();
            e.seed(Canvas::new(640, 64));
            page(&mut e, 10);
            e.layer.active.fill(true);
            e.layer.changed.fill(false);
            e.layer.shown = vec![28; 10];
            e.layer.qp = motion;
            e.layer.bytes = 500; // more than a clock's
            e.changed_at = vec![0; 10];
            (0..1000).find(|_| !e.repay(still, 2_000).is_empty()).unwrap()
        };
        let soon = wait(SETTLED, 30);
        assert!(wait(4 * SETTLED, 30) * 3 < soon);
        assert_eq!(wait(4 * SETTLED, 40), soon);
    }

    #[test]
    fn text_at_rest_beside_a_clock_uses_the_unused_link() {
        // How many pictures until all text is exact, with so many bytes of motion in each.
        let wait = |motion: usize| {
            let mut e = Encoder::default();
            e.seed(Canvas::new(1280, 640));
            page(&mut e, 10);
            e.layer.active.fill(true);
            e.layer.changed.fill(false);
            e.layer.shown = vec![22; e.canvas.grid.len()];
            e.layer.qp = 40;
            e.layer.bytes = motion;
            e.changed_at = vec![0; e.canvas.grid.len()];
            (0..1000)
                .find(|n| {
                    // 10 Mb/s.
                    e.repay(SETTLED + n * 16_666_667, 18_500).into_iter().for_each(|i| e.layer.active[i] = false);
                    (0..e.layer.active.len()).all(|i| i % 20 >= 10 || !e.layer.active[i])
                })
                .unwrap()
        };
        let [clock, game] = [300, 9_000].map(wait);
        eprintln!("beside a clock {clock} pictures, beside a game {game}");
        assert!(clock * 4 < game, "{clock} {game}");
    }

    #[test]
    fn static_text_beside_a_game_becomes_exact() {
        use crate::api::{Frame, Rect};
        // A taskbar and browser tabs over a game that never pauses.
        let g = Grid { w: 1024, h: 768 };
        let bar = 128;
        let mut src = vec![255; g.w * g.h * 4];
        let mut seed = 17u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed.to_le_bytes()
        };
        for y in 4..bar - 4 {
            for x in 8..g.w - 8 {
                if y % 20 < 12 && noise()[3] < 32 {
                    src[(y * g.w + x) * 4..][..3].fill(16);
                }
            }
        }
        let mut e = Encoder {
            batch: true,
            rate: 4_000_000,
            ..Default::default()
        };
        e.seed(Canvas::new(g.w, g.h));
        e.layer.surface = Some(Box::new(Movie));
        let rect = |y: usize| Rect {
            x: 0,
            y: y as u32,
            width: g.w as u32,
            height: (g.h - y) as u32,
        };
        let text = bar.div_euclid(SIDE) * g.w.div_ceil(SIDE);
        let mut acked = 0;
        let mut clean = None;
        let (mut worst, mut pictures) = (0, 0);
        for n in 0..180u64 {
            for p in src[bar * g.w * 4..].chunks_exact_mut(4) {
                p[..3].copy_from_slice(&noise()[1..]);
            }
            let at = 1_000_000_000 + n * 16_666_667;
            let info = Frame {
                width: g.w as u32,
                height: g.h as u32,
                stride: g.w * 4,
                format: 1,
                colour: 1,
                capture_ns: at,
                cursor: Default::default(),
            };
            // The first capture repaints everything, later ones the game only.
            e.capture(Capture {
                info: &info,
                pixels: &src,
                dirty: &[rect(if n == 0 { 0 } else { bar })],
            })
            .unwrap();
            e.now = at;
            let (frame, _) = e.encode(acked).unwrap();
            if frame.is_empty() {
                continue;
            }
            assert!(e.layer.bytes > 0, "a repair without a picture");
            pictures += 1;
            worst = worst.max(frame.len());
            acked = e.canvas.generation;
            if n == 0 {
                assert!(e.layer.active[..text].contains(&true), "starts as video");
            } else {
                assert!(
                    !e.layer.active[text..].contains(&false),
                    "the game left video"
                );
            }
            if clean.is_none() && !e.layer.active[..text].contains(&true) {
                clean = Some(n);
            }
        }
        eprintln!("exact after {clean:?}, {pictures} pictures of at most {worst} bytes");
        assert!(
            clean.is_some_and(|n| n < 60),
            "static text still coarse after 1 s"
        );
        // A picture and its repairs leave before the next one.
        assert!(worst < 4_000_000 / 60);
        for i in 0..text {
            assert_eq!(g.read(&e.canvas.pixels, i), g.read(&e.latest, i));
        }
    }

    #[test]
    fn a_source_at_our_rate_never_waits_for_a_slot_and_a_faster_one_is_limited() {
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
                Ok((vec![2; 4000], 30))
            }
        }
        const MS: f64 = 1e6;
        let g = Grid { w: 640, h: 384 };
        let all = [crate::api::Rect {
            x: 0,
            y: 0,
            width: 640,
            height: 384,
        }];
        let noise: Vec<u8> = (0..(g.w * g.h + 64) as u32)
            .flat_map(|p| p.wrapping_mul(2654435761).to_be_bytes())
            .collect();
        // The first capture takes `late` ms longer to hand over than the
        // rest, and all of them jitter by `shake` ms either way. Returns the
        // pictures sent a second, and how many after the 60th waited 1 ms.
        // Each is handed over `ahead` ms before the time it is stamped with.
        let run = |source: f64, late: f64, shake: f64, ahead: f64, seconds: f64| {
            let mut e = Encoder {
                batch: true,
                atomic: true,
                surface_start: true,
                rate: 12_500_000,
                ..Default::default()
            };
            e.seed(Canvas::new(g.w, g.h));
            e.layer.surface = Some(Box::new(Coded));
            e.layer.hz = 60;
            let count = (source * seconds) as usize;
            // Gaps of 33 and 16.7 ms by turns, in a small part of the screen.
            let uneven = source == 40.;
            let dirty = [crate::api::Rect {
                width: if uneven { 128 } else { 640 },
                ..all[0]
            }];
            let at = |i: usize| {
                let late = if i == 0 { late * MS } else { 0. };
                let shake = ((i * 7 % 11) as f64 / 5. - 1.) * shake * MS;
                let turn = if uneven {
                    (i % 2) as f64 * 1000. / 120. * MS
                } else {
                    0.
                };
                (1000. * MS + i as f64 * 1000. * MS / source + late + shake + turn) as u64
            };
            let (mut sent, mut waited) = (0, 0);
            for i in 0..count {
                let src = &noise[i % 61 * 4..][..g.w * g.h * 4];
                let info = crate::api::Frame {
                    width: 640,
                    height: 384,
                    stride: g.w * 4,
                    format: 1,
                    colour: 1,
                    capture_ns: at(i),
                    cursor: Default::default(),
                };
                e.capture(Capture {
                    info: &info,
                    pixels: src,
                    dirty: &dirty,
                })
                .unwrap();
                let ahead = (ahead * MS) as u64;
                let arrived = at(i) - ahead;
                // As the session waits for it.
                e.now = arrived.max(e.opens());
                while e.now < at(i + 1) - ahead {
                    let before = e.layer.next_pts;
                    e.encode(e.canvas.generation).unwrap();
                    if e.layer.next_pts != before {
                        sent += 1;
                        if i > 60 && e.now > arrived + MS as u64 {
                            waited += 1;
                        }
                        break;
                    }
                    e.now = e.refine_at.unwrap();
                }
            }
            (sent as f64 / seconds, waited)
        };
        for (source, late, shake, ahead) in [
            (60., 0., 2., 0.),
            (60., 4., 0., 0.),
            (60., 9., 0., 0.),
            (60.5, 0., 2., 0.),
            (60., 0., 2., 9.),
            (60., 9., 0., 9.),
            (40., 0., 1., 0.),
            (40., 0., 1., 9.),
        ] {
            let (sent, waited) = run(source, late, shake, ahead, 3.);
            let case =
                format!("{source} a second, first {late} ms late, jitter {shake} ms, {ahead} ms ahead");
            assert!(
                sent > source - 2. && waited == 0,
                "{case}: {sent} sent, {waited} waited"
            );
        }
        // Above 83 a second the engine aims for 120.
        for (source, target) in [(75., 74.), (144., 120.)] {
            let (sent, _) = run(source, 0., 0., 0., 2.);
            assert!(
                (target..target * 1.04).contains(&sent),
                "{sent} a second from {source}"
            );
        }
    }

    #[test]
    fn a_still_screen_sharpens_until_nothing_is_owed_and_then_goes_silent() {
        // QP falls by four per picture, never below `floor`. VideoToolbox
        // skips pictures after its rate changes.
        struct Still {
            qp: usize,
            floor: usize,
            skip: u8,
        }
        impl video::SurfaceEncoder for Still {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                s: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                if s.reset || self.qp == 0 {
                    self.qp = 49;
                } else if self.skip > 0 {
                    self.skip -= 1;
                    return Ok((Vec::new(), 0));
                }
                self.qp = (self.qp - 4).max(s.min_qp).max(self.floor);
                Ok((vec![2; 4000], self.qp as u8))
            }
        }
        // A photo: nothing here is worth exact text repair.
        let g = Grid { w: 640, h: 384 };
        let mut src = vec![255; g.w * g.h * 4];
        let mut seed = 17u32;
        for (i, p) in src.chunks_exact_mut(4).enumerate() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let shade = (i % g.w / 4 + i / g.w / 4) as u8;
            p[..3].copy_from_slice(
                &[shade, shade / 2, 90].map(|v| v.saturating_add((seed >> 26) as u8)),
            );
        }
        let all = [crate::api::Rect {
            x: 0,
            y: 0,
            width: g.w as u32,
            height: g.h as u32,
        }];
        let shoot = |e: &mut Encoder, at: u64, dirty: &[crate::api::Rect], src: &[u8]| {
            let info = crate::api::Frame {
                width: g.w as u32,
                height: g.h as u32,
                stride: g.w * 4,
                format: 1,
                colour: 1,
                capture_ns: at,
                cursor: Default::default(),
            };
            e.capture(Capture {
                info: &info,
                pixels: src,
                dirty,
            })
            .unwrap();
            e.now = at;
        };
        for (floor, rate) in [(0, 4_000_000), (0, 100_000), (30, 4_000_000), (30, 100_000)] {
            let mut e = Encoder {
                batch: true,
                atomic: true,
                surface_start: true,
                rate,
                ..Default::default()
            };
            e.seed(Canvas::new(g.w, g.h));
            e.layer.surface = Some(Box::new(Still {
                qp: 0,
                floor,
                skip: 5,
            }));
            let start = 1_000_000_000;
            shoot(&mut e, start, &all, &src);
            e.encode(0).unwrap();
            let mut settle = |e: &mut Encoder| {
                let mut sent = 0;
                for _ in 0..400 {
                    let Some(due) = e.refine_at else {
                        assert_eq!(e.layer.owed().count(), 0, "gave up on a coarse tile");
                        return sent;
                    };
                    e.now = e.now.max(due);
                    // A repeat waits for the queue without spinning.
                    e.queued = true;
                    e.encode(e.canvas.generation).unwrap();
                    let due = e.refine_at.unwrap();
                    assert!(due > e.now, "polls again at once behind a queue");
                    e.now = due;
                    e.queued = false;
                    let frame = e.encode(e.canvas.generation).unwrap().0;
                    // The receiver ends the session on a picture marked as
                    // part of an exact pass.
                    let flags = frame.get(4..8).map_or(0, |b| word(&mut &b[..]).unwrap());
                    assert!(flags & VIDEO == 0 || flags & (REFINE | MORE) == 0);
                    sent += frame.len();
                }
                panic!("never goes silent at floor {floor}, rate {rate}");
            };
            let sent = settle(&mut e);
            eprintln!(
                "floor {floor}, rate {rate}: {sent} bytes, {} ms",
                (e.now - start) / 1_000_000
            );
            // A new capture right after a repeat keeps its slot.
            e.layer.still_at = 0;
            let at = e.now + 1_000_000;
            shoot(&mut e, at, &all, &src);
            assert!(e.layer.due(at));
            // Everything in flight is lost: what the viewer shows is unknown.
            e.encode(0).unwrap();
            e.supersede(0, &[]);
            e.now += 20_000_000;
            e.encode(0).unwrap();
            assert!(e.layer.owed().next().is_some(), "a coarse restart is owed");
            settle(&mut e);
        }
    }

    #[test]
    fn win6_refinement_cannot_block_new_damage_for_seconds() {
        struct Unused;
        impl video::SurfaceEncoder for Unused {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                unreachable!()
            }
        }
        let mut e = Encoder {
            batch: true,
            rate: 2_000_000,
            refine_at: Some(200_000_000),
            ..Default::default()
        };
        e.seed(Canvas::new(1024, 512));
        e.layer.surface = Some(Box::new(Unused));
        e.layer.active.fill(true);
        // The 4-pixel estimator sees a solid grid over noisy wallpaper.
        let mut seed = 7u32;
        for (i, p) in e.latest.chunks_exact_mut(4).enumerate() {
            if i % 4 != 0 || i / 1024 % 4 != 0 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                p.copy_from_slice(&seed.to_le_bytes());
            }
            p[3] = 255;
        }
        let (packet, _) = e.encode(0).unwrap();
        let millis = packet.len() * 1000 / e.rate as usize;
        eprintln!(
            "quiet generation {} bytes, {millis} ms serialization",
            packet.len()
        );
        assert!(millis <= 34);
        assert!(e.dirty.contains(&true) && e.refine_at.is_some());
    }

    #[test]
    fn cheap_motion_does_not_churn_the_underlay_on_fast_links() {
        struct Movie;
        impl video::SurfaceEncoder for Movie {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                Ok((vec![1, 2, 3], 26))
            }
        }
        let mut e = Encoder {
            batch: true,
            rate: 2_000_000,
            ..Default::default()
        };
        e.seed(Canvas::new(320, 128));
        e.latest.fill(128);
        e.layer.surface = Some(Box::new(Movie));
        e.layer.active.fill(true);
        e.layer.changed.fill(true);
        e.ready = true;
        e.layer.streak = 7;
        let (frame, _) = e.encode(0).unwrap();
        assert_eq!(frame.len(), FRAME_HEADER + 2 + 4 + 3);
        assert_eq!(&frame[FRAME_HEADER..FRAME_HEADER + 2], &[255, 3]);
        assert!(e.canvas.versions.iter().all(|&v| v == 0));
        e.layer.streak = 0; // isolated edit after a pause
        e.latest[..4].fill(255);
        e.layer.changed[0] = true;
        e.ready = true;
        e.encode(1).unwrap();
        assert!(!e.layer.active[0]);
        assert_eq!(e.canvas.versions[0], 2);
    }

    #[test]
    fn a_page_that_took_long_to_pack_is_no_pause() {
        use crate::{BGRA8, Cursor, Frame, Rect, SRGB};
        let mut e = Encoder::default();
        let info = |capture_ns| Frame {
            width: 128,
            height: 128,
            stride: 512,
            format: BGRA8,
            colour: SRGB,
            cursor: Cursor::default(),
            capture_ns,
        };
        let dirty = [Rect { x: 0, y: 0, width: 128, height: 128 }];
        for n in 1..=4u64 {
            // 95 ms from one to the next, of which packing took 90.
            let pixels = vec![n as u8; 128 * 128 * 4];
            e.capture(Capture { info: &info(n * 95_000_000), pixels: &pixels, dirty: &dirty }).unwrap();
            e.packing = 90_000_000;
        }
        assert_eq!(e.layer.streak, 3);
        // The time counts once. After that the same wait is a pause.
        for n in 5..=6u64 {
            let pixels = vec![n as u8; 128 * 128 * 4];
            e.capture(Capture { info: &info(n * 95_000_000), pixels: &pixels, dirty: &dirty }).unwrap();
        }
        assert_eq!(e.layer.streak, 0);
    }

    #[test]
    fn a_page_right_after_a_drag_is_sent_exactly_but_a_game_is_not() {
        struct Movie;
        impl video::SurfaceEncoder for Movie {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                Ok((vec![1; 100_000], 40))
            }
        }
        for page in [true, false] {
            let mut e = Encoder {
                batch: true,
                atomic: true,
                rate: 125_000,
                now: 1_000_000_000,
                ..Default::default()
            };
            e.seed(Canvas::new(1280, 720));
            e.layer.surface = Some(Box::new(Movie));
            let g = e.canvas.grid;
            let step = |e: &mut Encoder, tiles: usize, seed: u32| {
                for (k, px) in e.latest.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let (x, y) = (k % g.w, k / g.w);
                    let ink = x % 9 == seed as usize && y % 18 < 9;
                    *px = match page {
                        true => [if ink { 0 } else { 255 }; 4],
                        false => (k as u32 + seed).wrapping_mul(0x9e37_79b1).to_le_bytes(),
                    };
                }
                e.layer.changed[..tiles].fill(true);
                e.dirty[..tiles].fill(true);
                e.now += 33_000_000;
                e.pts = e.now;
                e.ready = true;
                e.layer.streak = 7;
                e.encode(1).unwrap().0
            };
            // The first picture covers the screen, then a window is dragged.
            step(&mut e, g.len(), 0);
            for _ in 0..8 {
                step(&mut e, 30, 1);
            }
            assert!(e.layer.bytes > 0);
            let frame = step(&mut e, g.len(), 2);
            assert_eq!(e.reason, if page { "exact-cut" } else { "video-motion" });
            assert_eq!(frame.len() < g.w * g.h / 64, page);
            assert_eq!(e.canvas.pixels == e.latest, page);
            // The next change is motion again.
            step(&mut e, g.len(), 3);
            assert_eq!(e.reason, "video-motion");
            // Flat bars that move change half of the screen in one picture and
            // all of it in the next.
            for n in 4..12 {
                step(&mut e, if n % 2 == 0 { g.len() / 2 - 8 } else { g.len() }, n);
                assert_eq!(e.reason, "video-motion", "picture {n}");
            }
        }
    }

    #[test]
    fn static_photos_keep_the_video_overlay_until_an_edit() {
        struct Photo;
        impl video::SurfaceEncoder for Photo {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                settings: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                panic!("unexpected still encode at {}", settings.bps)
            }
        }
        let g = Grid { w: 640, h: 128 };
        let mut e = Encoder {
            batch: true,
            rate: 120000,
            refine_at: Some(100_000_000),
            ..Default::default()
        };
        e.seed(Canvas::new(g.w, g.h));
        e.layer.surface = Some(Box::new(Photo));
        e.layer.active.fill(true);
        for (i, px) in e.latest.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px.copy_from_slice(&[(i % g.w) as u8, (i / g.w) as u8, 14, 255]);
        }
        assert!(e.encode(0).unwrap().0.is_empty());
        assert!(e.refine_at.is_none());
        e.ready = true;
        e.pts = 200_000_000;
        e.layer.changed[0] = true;
        e.dirty[0] = true;
        g.write(&mut e.latest, 0, &vec![255; 64 * 64 * 4]);
        e.encode(0).unwrap();
        assert!(!e.layer.active[0]);
        let (last, _) = e.encode(1).unwrap();
        assert!(last.is_empty());
        assert!(e.dirty.iter().all(|&d| !d));
        assert!(e.refine_at.is_none());
        assert!(e.encode(2).unwrap().0.is_empty());
    }

    #[test]
    fn retired_tile_records_are_rejected_without_committing() {
        for payload in [&[][..], &[5], &[9]] {
            let mut c = Canvas::new(64, 64);
            let mut frame = vec![0; FRAME_HEADER];
            frame[0] = 1;
            frame.extend(0u16.to_le_bytes());
            frame.extend((payload.len() as u16).to_le_bytes());
            frame.extend(payload);
            assert!(Staging::default().push(&mut c, &frame, true).is_err());
            assert_eq!(c.generation, 0);
        }
    }

    #[test]
    fn a_spinner_never_keeps_the_encoder_busy() {
        // Until 22 Dec 2026 each step was a picture of the whole screen. On a
        // Mac at 3456x2168 that took 23 ms and held everything else at 30 a second.
        struct Count(std::rc::Rc<std::cell::Cell<usize>>);
        impl video::SurfaceEncoder for Count {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                self.0.set(self.0.get() + 1);
                Ok((vec![1; 400], 12))
            }
        }
        let (w, h) = (640usize, 384usize);
        // Coded pictures and tile frames over the last second of three.
        let run = |noise: bool| {
            let coded = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut e = Encoder {
                batch: true,
                atomic: true,
                surface_start: true,
                rate: 6_000_000,
                ..Default::default()
            };
            e.seed(Canvas::new(w, h));
            e.layer.surface = Some(Box::new(Count(coded.clone())));
            e.layer.hz = 60;
            let mut p = vec![40u8; w * h * 4];
            let (mut before, mut sent, mut seed) = (0, 0, 7u32);
            for n in 0..180usize {
                for y in 70..if noise { 126 } else { 90 } {
                    for x in 70..if noise { 126 } else { 90 } {
                        for c in 0..3 {
                            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                            let on = (x / 5 + y / 5) % 8 == n % 8;
                            let step = 40 + 180 * u8::from(on);
                            p[4 * (y * w + x) + c] = if noise { (seed >> 24) as u8 } else { step };
                        }
                    }
                }
                if n == 120 {
                    (before, sent) = (coded.get(), 0);
                }
                let at = 1_000_000_000 + n as u64 * 16_666_667;
                let info = crate::api::Frame {
                    width: w as u32,
                    height: h as u32,
                    stride: w * 4,
                    format: 1,
                    colour: 1,
                    capture_ns: at,
                    cursor: Default::default(),
                };
                let spot = crate::api::Rect { x: 64, y: 64, width: 64, height: 64 };
                let all = crate::api::Rect { x: 0, y: 0, width: w as u32, height: h as u32 };
                e.capture(Capture { info: &info, pixels: &p, dirty: &[if n == 0 { all } else { spot }] })
                    .unwrap();
                e.now = at.max(e.opens());
                // The viewer's answer takes two refreshes.
                let acked = e.canvas.generation.saturating_sub(2);
                sent += usize::from(!e.encode(acked).unwrap().0.is_empty());
            }
            (coded.get() - before, sent)
        };
        assert_eq!(run(false), (0, 60));
        let (coded, _) = run(true);
        assert!(coded >= 59, "{coded}");
    }

    #[test]
    fn a_large_flat_change_that_stands_alone_needs_no_encoder() {
        // A click that draws a big shape: 60 tiles of a few bytes each. As a picture it
        // waited for the encoder, and for the viewer's decoder.
        struct Count(std::rc::Rc<std::cell::Cell<usize>>);
        impl video::SurfaceEncoder for Count {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                self.0.set(self.0.get() + 1);
                Ok((vec![1; 400], 12))
            }
        }
        let (w, h) = (1920usize, 1088usize);
        let run = |gap: u64, noise: bool| {
            let coded = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut e = Encoder {
                batch: true,
                atomic: true,
                surface_start: true,
                rate: 6_000_000,
                ..Default::default()
            };
            e.seed(Canvas::new(w, h));
            e.layer.surface = Some(Box::new(Count(coded.clone())));
            e.layer.hz = 60;
            let mut p = vec![40u8; w * h * 4];
            let (mut before, mut seed) = (0, 7u32);
            let all = crate::api::Rect { x: 0, y: 0, width: w as u32, height: h as u32 };
            let part = crate::api::Rect { x: 640, y: 320, width: 640, height: 384 };
            for n in 0..30usize {
                for y in 340..690 {
                    for x in 660..1260 {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let v = if noise { (seed >> 24) as u8 } else { 60 + 30 * (n % 5) as u8 };
                        p[4 * (y * w + x)..][..3].fill(v);
                    }
                }
                if n == 15 {
                    before = coded.get();
                }
                let at = 1_000_000_000 + n as u64 * gap;
                let info = crate::api::Frame {
                    width: w as u32,
                    height: h as u32,
                    stride: w * 4,
                    format: 1,
                    colour: 1,
                    capture_ns: at,
                    cursor: Default::default(),
                };
                e.capture(Capture { info: &info, pixels: &p, dirty: &[if n == 0 { all } else { part }] })
                    .unwrap();
                e.now = at.max(e.opens());
                let acked = e.canvas.generation.saturating_sub(1);
                assert!(!e.encode(acked).unwrap().0.is_empty());
                assert!(e.layer.swap || noise || n == 0 || gap < 85_000_000, "its end isn't protected");
            }
            coded.get() - before
        };
        assert_eq!(run(300_000_000, false), 0);
        assert_eq!(run(300_000_000, true), 15, "a photo stays a picture");
        assert_eq!(run(16_666_667, false), 15, "motion stays a picture");
        assert!(run(120_000_000, true) == 15);
    }

    #[test]
    fn a_picture_handed_over_again_is_no_new_one() {
        // Windows' list of changes misses some, and its host sends the rest a few
        // milliseconds later. With and without that, the engine must see the same source.
        let run = |again: bool, period: u64| {
            let (w, h) = (640usize, 384usize);
            let mut e = Encoder { batch: true, atomic: true, rate: 6_000_000, ..Default::default() };
            e.seed(Canvas::new(w, h));
            let mut p = vec![40u8; w * h * 4];
            for n in 1..=60u64 {
                let info = crate::api::Frame {
                    width: w as u32,
                    height: h as u32,
                    stride: w * 4,
                    format: 1,
                    colour: 1,
                    capture_ns: 1_000_000_000 + n * period,
                    cursor: Default::default(),
                };
                for part in 0..=usize::from(again) {
                    let (x, y) = (64 * part, 128 * part);
                    p[4 * (y * w + x)..][..200].fill(n as u8);
                    let dirty = [crate::api::Rect { x: x as u32, y: y as u32, width: 64, height: 64 }];
                    e.capture(Capture { info: &info, pixels: &p, dirty: &dirty }).unwrap();
                }
                if again {
                    // Both parts are owed to the viewer.
                    assert!(e.layer.changed[0] && e.layer.changed[2 * w.div_ceil(SIDE) + 1]);
                }
                assert!(e.latest == p);
            }
            (e.layer.hz, e.layer.streak, e.after_hold)
        };
        for period in [16_666_667, 33_333_333, 400_000_000] {
            assert_eq!(run(true, period), run(false, period));
        }
        assert_eq!(run(true, 16_666_667).0, 60);
    }

    #[test]
    fn a_lent_picture_gives_the_same_stream_as_a_copied_one() {
        let run = |lend: bool| {
            let (w, h) = (640usize, 384usize);
            let mut e = Encoder { batch: true, atomic: true, rate: 6_000_000, ..Default::default() };
            e.seed(Canvas::new(w, h));
            let mut screen = vec![40u8; w * h * 4];
            // The host has two places in turn. The one the engine doesn't use is overwritten.
            let mut places = [vec![1u8; w * h * 4], vec![2u8; w * h * 4]];
            let mut out = vec![];
            let mut unknown = 0;
            for n in 1..=90usize {
                let info = crate::api::Frame {
                    width: w as u32,
                    height: h as u32,
                    stride: w * 4,
                    format: 1,
                    colour: 1,
                    capture_ns: 1_000_000_000 + n as u64 * 50_000_000,
                    cursor: Default::default(),
                };
                // Typing, then motion over most of the screen, then typing again.
                let (x, y, tw, th) = if (30..60).contains(&n) { (0, 0, w, 320) } else { (8 * n % 500, 64 * (n % 6), 40, 20) };
                for row in y..y + th {
                    for (i, p) in screen[4 * (row * w + x)..][..4 * tw].iter_mut().enumerate() {
                        *p = (i / 4 * 7 + row * n * 3) as u8;
                    }
                }
                let dirty = [crate::api::Rect { x: x as u32, y: y as u32, width: tw as u32, height: th as u32 }];
                places[n % 2].copy_from_slice(&screen);
                e.lent = lend && n % 20 != 7;
                e.layer.streak = if (32..60).contains(&n) { 3 } else { 0 };
                e.capture(Capture { info: &info, pixels: &places[n % 2], dirty: &dirty }).unwrap();
                if n % 16 == 9 {
                    e.latest.settle();
                    places[n % 2].fill(9);
                }
                places[1 - n % 2].fill(3);
                assert!(e.latest == screen, "{n}");
                // While the motion goes on nobody needs the sum, and it isn't made.
                let sum = e.sum(info.capture_ns);
                unknown += usize::from(sum == 0);
                assert!(sum == 0 || sum == crc32fast::hash(&screen), "{n}");
                if n % 7 == 0 {
                    assert_eq!(e.sum(info.capture_ns + 100_000_000), crc32fast::hash(&screen), "{n}");
                }
                e.now = info.capture_ns.max(e.opens());
                let acked = e.canvas.generation.saturating_sub(2);
                out.push(e.encode(acked).unwrap().0);
            }
            assert_eq!(unknown > 20, lend, "{unknown}");
            out
        };
        assert!(run(true) == run(false));
    }

    #[test]
    fn slow_sharpen_waits_across_chunks_and_a_new_echo() {
        check_interrupted_sharpen(false);
    }

    #[test]
    fn first_echo_and_its_acknowledged_prefix_share_one_end() {
        check_interrupted_sharpen(true);
    }

    fn check_interrupted_sharpen(after_hold: bool) {
        let g = Grid { w: 1024, h: 640 };
        let mut e = Encoder {
            rate: 100000,
            batch: true,
            atomic: true,
            ..Default::default()
        };
        e.seed(Canvas::new(g.w, g.h));
        e.layer.surface = Some(Box::new(Sprite));
        e.layer.active.fill(true);
        e.latest.fill(55);
        e.refine_at = Some(100_000_000);
        let mut c = Canvas::new(g.w, g.h);
        let mut stage = Staging::default();
        stage.overlay = vec![Some(vec![22; SIDE * SIDE * 4]); g.len()];
        let (first, _) = e.encode(0).unwrap();
        assert_ne!(first[7] & (MORE >> 24) as u8, 0);
        stage.push(&mut c, &first, true).unwrap();
        assert!(stage.overlay.iter().all(Option::is_some));
        assert!(c.versions.contains(&1));

        let i = (1..g.len())
            .find(|&i| i % (g.w / SIDE) != 0 && c.versions[i - 1..=i] == [1, 1])
            .unwrap();
        let visible = 1 + usize::from(after_hold);
        e.after_hold = after_hold;
        g.write(&mut e.latest, i, &vec![77; SIDE * SIDE * 4]);
        e.dirty[i] = true;
        e.layer.changed[i] = true;
        e.pts = 130_000_000;
        e.ready = true;
        let (echo, _) = e.encode(1).unwrap();
        let split = echo.len() - 1;
        stage.push(&mut c, &echo[..split], false).unwrap();
        assert!(stage.overlay.iter().all(Option::is_some));
        stage.push(&mut c, &echo[split..], true).unwrap();
        assert_eq!(stage.overlay[i - 1].is_none(), after_hold);
        assert!(stage.overlay[i].is_none());
        assert_eq!(
            stage.overlay.iter().filter(|v| v.is_some()).count(),
            g.len() - visible
        );

        while let Some(due) = e.refine_at {
            e.now = due;
            let (frame, _) = e.encode(c.generation).unwrap();
            stage.push(&mut c, &frame, true).unwrap();
            assert_eq!(
                stage.overlay.iter().filter(|v| v.is_some()).count(),
                if e.refine_at.is_none() {
                    0
                } else {
                    g.len() - visible
                }
            );
        }
        assert_eq!(c.pixels, e.latest);
        assert!(stage.held.is_empty());
    }

    #[test]
    fn a_pass_broken_off_by_a_clock_that_runs_on_is_shown() {
        let g = Grid { w: 1024, h: 640 };
        let mut e = Encoder { rate: 100_000, batch: true, atomic: true, ..Default::default() };
        e.seed(Canvas::new(g.w, g.h));
        e.layer.surface = Some(Box::new(Sprite));
        e.layer.active.fill(true);
        e.layer.shown = vec![26; g.len()];
        e.latest.fill(55);
        e.refine_at = Some(100_000_000);
        let mut c = Canvas::new(g.w, g.h);
        let mut stage = Staging { overlay: vec![Some(vec![22; SIDE * SIDE * 4]); g.len()], ..Default::default() };
        let (first, _) = e.encode(0).unwrap();
        assert_ne!(first[7] & (MORE >> 24) as u8, 0);
        stage.push(&mut c, &first, true).unwrap();
        // From here on the first square changes at every refresh, so there is never a quiet moment.
        for n in 1..200u64 {
            g.write(&mut e.latest, 0, &vec![n as u8; SIDE * SIDE * 4]);
            e.dirty[0] = true;
            e.layer.changed[0] = true;
            e.pts = 100_000_000 + n * 16_666_667;
            e.now = e.pts;
            e.ready = true;
            // Finer pictures show the rest well enough, so nothing of the pass is left.
            if n == 20 {
                assert!(!stage.held.is_empty());
                e.layer.shown.fill(10);
                e.dirty[1..].fill(false);
            }
            let (frame, _) = e.encode(c.generation).unwrap();
            if !frame.is_empty() {
                stage.push(&mut c, &frame, true).unwrap();
            }
        }
        let hidden = (1..g.len()).filter(|&i| !e.layer.active[i] && stage.overlay[i].is_some()).count();
        assert_eq!((hidden, stage.held.len()), (0, 0));
        assert!(e.layer.active.iter().filter(|&&a| !a).count() > 10);
    }

    #[test]
    fn two_square_echo_does_not_split_at_the_budget() {
        let mut e = Encoder {
            rate: 24_000,
            batch: true,
            atomic: true,
            ..Default::default()
        };
        e.seed(Canvas::new(128, 64));
        let mut c = Canvas::new(128, 64);
        let mut stage = Staging::default();
        let (initial, _) = e.encode(0).unwrap();
        stage.push(&mut c, &initial, true).unwrap();
        e.layer.surface = Some(Box::new(Sprite));
        e.dirty.fill(true);
        e.layer.changed.fill(true);
        e.ready = true;
        e.latest[..16384].fill(77);
        let mut seed = 7u32;
        for v in &mut e.latest[16384..] {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = (seed >> 24) as u8;
        }
        let (frame, _) = e.encode(1).unwrap();
        assert!(frame.len() > 16384);
        assert!(crate::group::standalone(&frame, 1100).unwrap().is_none());
        let end = frame.len() - 1;
        stage.push(&mut c, &frame[..end], false).unwrap();
        assert!(c.pixels.iter().all(|&v| v == 0));
        stage.push(&mut c, &frame[end..], true).unwrap();
        assert_eq!(c.pixels, e.latest);
        assert!(e.refine_at.is_none());
    }

    struct Sprite;
    impl video::SurfaceEncoder for Sprite {
        fn encode(
            &mut self,
            _: usize,
            _: usize,
            _: bool,
            _: video::VideoSettings,
            _: &[u8],
            _: usize,
        ) -> Result<(Vec<u8>, u8)> {
            Ok((vec![1, 2, 3], 26))
        }
    }

    #[test]
    fn small_animation_stays_video_until_silence() {
        use crate::api::{Frame, Rect};
        let g = Grid { w: 640, h: 256 };
        let mut e = Encoder {
            batch: true,
            atomic: true,
            rate: 1_000_000,
            ..Default::default()
        };
        e.seed(Canvas::new(g.w, g.h));
        e.encode(0).unwrap();
        e.layer.surface = Some(Box::new(Sprite));
        let mut pixels = e.latest.to_vec();
        let (mut units, mut seed) = (0, 7u32);
        for tick in 0..120 {
            let n = 3 + tick % 6;
            let dirty = [Rect {
                x: 0,
                y: 0,
                width: n * 64,
                height: 64,
            }];
            let info = Frame {
                width: g.w as u32,
                height: g.h as u32,
                stride: g.w * 4,
                colour: 1,
                format: 1,
                capture_ns: 1_000_000_000 + tick as u64 * 1_000_000_000 / 60,
                cursor: Default::default(),
            };
            for i in 0..n as usize {
                // A film, not a spinner: exact pixels would take too much.
                let film: Vec<_> = (0..64 * 64 * 4)
                    .map(|_| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        (seed >> 24) as u8
                    })
                    .collect();
                g.write(&mut pixels, i, &film);
            }
            e.capture(Capture {
                info: &info,
                pixels: &pixels,
                dirty: &dirty,
            })
            .unwrap();
            e.now = info.capture_ns;
            let (frame, _) = e.encode(e.canvas.generation).unwrap();
            if !frame.is_empty() {
                assert_ne!(frame[7] & (VIDEO >> 24) as u8, 0);
                assert_eq!(frame.len(), FRAME_HEADER + g.len().div_ceil(8) + 4 + 3);
                units += 1;
            }
            assert!(e.canvas.versions.iter().all(|&v| v == 1));
        }
        assert!(units >= 60);
        while let Some(t) = e.refine_at {
            e.now = t;
            e.encode(e.canvas.generation).unwrap();
        }
        assert_eq!(e.canvas.pixels, pixels);
    }

    /// A ring that is drawn and cleared once a second over detailed text, two
    /// pixels wide and `n` tiles across. The bytes of each exact pass.
    fn ring_passes(n: usize) -> Vec<usize> {
        use crate::api::{Frame, Rect};
        let g = Grid { w: 1920, h: 1080 };
        let mut e = Encoder {
            batch: true,
            atomic: true,
            rate: 30_000_000,
            ..Default::default()
        };
        e.seed(Canvas::new(g.w, g.h));
        let mut seed = 7u32;
        for px in e.latest.chunks_exact_mut(4) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            px.copy_from_slice(if seed >> 29 == 0 { &[20, 20, 20, 255] } else { &[250, 250, 250, 255] });
        }
        e.dirty.fill(true);
        let mut rx = Canvas::new(g.w, g.h);
        let mut stage = Staging::default();
        let mut passes = Vec::new();
        let page = e.latest.to_vec();
        let mut pixels = page.clone();
        let (first, _) = e.encode(0).unwrap();
        stage.push(&mut rx, &first, true).unwrap();
        e.layer.surface = Some(Box::new(Sprite));
        for blink in 0..8u64 {
            let (x, y, size) = (3 * SIDE + 9, 2 * SIDE + 9, n * SIDE - 18);
            for row in y..y + size {
                for col in x..x + size {
                    if row < y + 2 || row >= y + size - 2 || col < x + 2 || col >= x + size - 2 {
                        let k = 4 * (row * g.w + col);
                        let to = if blink % 2 == 0 { [200, 90, 30, 255] } else { page[k..k + 4].try_into().unwrap() };
                        pixels[k..k + 4].copy_from_slice(&to);
                    }
                }
            }
            let info = Frame {
                width: g.w as u32,
                height: g.h as u32,
                stride: g.w * 4,
                colour: 1,
                format: 1,
                capture_ns: (blink + 1) * 1_000_000_000,
                cursor: Default::default(),
            };
            let dirty: Vec<_> = (0..n * n)
                .map(|i| Rect { x: (3 + i % n) as u32 * 64, y: (2 + i / n) as u32 * 64, width: 64, height: 64 })
                .filter(|r| {
                    (r.y..r.y + 64).any(|row| {
                        let k = 4 * (row as usize * g.w + r.x as usize);
                        pixels[k..k + 256] != e.latest[k..k + 256]
                    })
                })
                .collect();
            e.capture(Capture { info: &info, pixels: &pixels, dirty: &dirty }).unwrap();
            e.now = info.capture_ns;
            let mut sent = 0;
            loop {
                let (frame, _) = e.encode(e.canvas.generation).unwrap();
                if frame.is_empty() {
                } else if frame[7] & (VIDEO >> 24) as u8 != 0 {
                    // Only the exact tiles are tested here.
                    rx.generation += 1;
                } else {
                    sent += frame.len();
                    stage.push(&mut rx, &frame, true).unwrap();
                }
                match e.refine_at {
                    Some(t) if t < info.capture_ns + 900_000_000 => e.now = e.now.max(t),
                    _ => break,
                }
            }
            assert!(rx.pixels == pixels, "blink {blink}");
            passes.push(sent);
        }
        passes
    }

    #[test]
    fn a_small_change_over_text_sends_only_the_difference() {
        for n in [3, 8, 14] {
            let passes = ring_passes(n);
            // A whole tile of this text takes about 3 kB. The small ring goes tile
            // by tile at once, the others together after their picture.
            assert!(passes.iter().all(|&b| b < 450 * n), "{passes:?}");
            // Once both have been shown, neither is sent again.
            assert!(passes[1..].iter().all(|&b| b < 50 * n), "{passes:?}");
        }
    }

    /// Pictures that come back, on a link that loses frames and confirms late. An
    /// old version of a tile must never show up as a new one.
    #[test]
    fn a_picture_that_comes_back_survives_loss_and_late_confirmations() {
        use crate::api::{Frame, Rect};
        let g = Grid { w: 640, h: 384 };
        let mut seed = 5u32;
        let mut random = |n: u32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 16) % n
        };
        let mut text = || -> Vec<u8> {
            let dots = (0..g.w * g.h).map(|_| if random(8) == 0 { [20, 20, 20, 255] } else { [250, 250, 250, 255] });
            dots.flatten().collect()
        };
        let mut shots = vec![text(), text()];
        for (at, size) in [(9, 300), (130, 200), (9, 300)] {
            let mut p = shots[0].clone();
            for (y, x) in (at..at + size).flat_map(|y| (at..at + size).map(move |x| (y, x))) {
                if y < at + 2 || y >= at + size - 2 || x < at + 2 || x >= at + size - 2 {
                    p[4 * (y * g.w + x)..][..4].copy_from_slice(&[200, 90, 30 * shots.len() as u8, 255]);
                }
            }
            shots.push(p);
        }
        let mut e = Encoder { batch: true, atomic: true, rate: 30_000_000, ..Default::default() };
        e.seed(Canvas::new(g.w, g.h));
        e.latest.copy_from_slice(&shots[0]);
        let mut rx = Canvas::new(g.w, g.h);
        let mut stage = Staging::default();
        let (first, _) = e.encode(0).unwrap();
        stage.push(&mut rx, &first, true).unwrap();
        e.layer.surface = Some(Box::new(Sprite));
        let (mut now, mut acked, mut lost) = (1_000_000_000, 1, false);
        let (mut cuts, mut named, mut settled) = (0, 0, 0);
        for _ in 0..200 {
            let shot = &shots[random(5) as usize];
            let dirty: Vec<_> = (0..g.len())
                .map(|i| g.rect(i))
                .filter(|&(x, y, w, h)| {
                    (y..y + h).any(|y| {
                        let row = 4 * (y * g.w + x)..4 * (y * g.w + x + w);
                        shot[row.clone()] != e.latest[row]
                    })
                })
                .map(|(x, y, w, h)| Rect { x: x as u32, y: y as u32, width: w as u32, height: h as u32 })
                .collect();
            let info = Frame {
                width: g.w as u32,
                height: g.h as u32,
                stride: g.w * 4,
                colour: 1,
                format: 1,
                capture_ns: now,
                cursor: Default::default(),
            };
            let until = now + [17, 60, 200, 1000][random(4) as usize] * 1_000_000;
            e.capture(Capture { info: &info, pixels: shot, dirty: &dirty }).unwrap();
            e.now = now;
            loop {
                let cut = lost && random(3) == 0;
                if cut {
                    acked = rx.generation;
                    e.supersede(acked, &[]);
                    (lost, cuts) = (false, cuts + 1);
                }
                let (mut frame, _) = e.encode(acked).unwrap();
                lost |= !frame.is_empty() && random(12) == 0;
                if !frame.is_empty() && !lost {
                    if cut || e.canvas.generation > rx.generation + 1 {
                        stage.supersede(&mut rx);
                    }
                    let flags = word(&mut &frame[4..8]).unwrap();
                    if flags & VIDEO != 0 {
                        // Only the exact tiles are tested here.
                        let map = frame[FRAME_HEADER..][..g.len().div_ceil(8)].to_vec();
                        let at = FRAME_HEADER + map.len();
                        let unit = word(&mut &frame[at..at + 4]).unwrap() as usize;
                        frame.drain(FRAME_HEADER..at + 4 + unit);
                        frame[4..8].copy_from_slice(&(flags & !VIDEO).to_le_bytes());
                        for i in (0..g.len()).filter(|&i| stage.cut && video::selected(&map, i)) {
                            let (_, _, w, h) = g.rect(i);
                            rx.apply(i, &vec![0; w * h * 4], 0);
                        }
                    } else if flags & BATCH == 0 && frame.get(FRAME_HEADER + 4) == Some(&PRIOR) {
                        named += 1;
                    }
                    stage.push(&mut rx, &frame, true).unwrap();
                }
                if !lost && random(2) == 0 {
                    acked = rx.generation;
                }
                match e.refine_at {
                    Some(t) if t < until => e.now = e.now.max(t),
                    _ if lost && e.now < until => e.now += 10_000_000,
                    _ => break,
                }
            }
            if !lost && !e.dirty.contains(&true) && !e.layer.active.contains(&true) {
                assert!(rx.pixels == *shot, "an old picture");
                settled += 1;
            }
            now = until.max(e.now + 1);
        }
        assert!(cuts > 10 && named > 20 && settled > 30, "{cuts} {named} {settled}");
    }

    #[test]
    fn a_scroll_is_recognised_and_nothing_else_is() {
        const W: usize = 1280;
        const H: usize = 960;
        // Lines of type 24 pixels apart, 12 high: `lines` gives each its own.
        let page = |lines: &dyn Fn(usize) -> u32, top: i32| {
            let mut p = vec![250u8; W * H * 4];
            for y in 0..H {
                // A header and a side bar that stay.
                let at = if y < 80 { y } else { (y as i32 - top + 4096) as usize };
                for x in 0..W {
                    let (at, id) = if x < 200 { (y, 7) } else { (at, lines(at / 24)) };
                    if at % 24 >= 12 {
                        continue;
                    }
                    let k = (x as u32 / 2 + 1)
                        .wrapping_mul(2654435761)
                        .wrapping_add(((at % 24) as u32 / 2 + id * 6).wrapping_mul(1013904223));
                    if (k ^ k >> 15).wrapping_mul(2246822519) >> 30 == 0 {
                        p[4 * (y * W + x)..][..4].fill(20);
                    }
                }
            }
            p
        };
        let seen = |old: &[u8], new: &[u8]| {
            let mut e = Encoder::default();
            e.seed(Canvas::new(W, H));
            e.latest.copy_from_slice(old);
            let info = crate::api::Frame {
                width: W as u32,
                height: H as u32,
                stride: W * 4,
                colour: 1,
                format: 1,
                capture_ns: 1_000_000_000,
                cursor: Default::default(),
            };
            let all = [crate::api::Rect { x: 0, y: 0, width: W as u32, height: H as u32 }];
            e.capture(Capture { info: &info, pixels: new, dirty: &all }).unwrap();
            e.scrolled
        };
        let text = |n: usize| n as u32;
        let old = page(&text, 0);
        for by in [-1, 1, 3, 24, -37, 120, -400] {
            assert_eq!(seen(&old, &page(&text, by)), by);
        }
        assert_eq!(seen(&old, &old), 0, "nothing changed");
        let mut e = Encoder::default();
        e.seed(Canvas::new(W, H));
        let info = crate::api::Frame {
            width: W as u32,
            height: H as u32,
            stride: W * 4,
            colour: 1,
            format: 1,
            capture_ns: 1_000_000_000,
            cursor: Default::default(),
        };
        assert_eq!(e.scroll(&Capture { info: &info, pixels: &old, dirty: &[] }), 0, "no part marked");
        assert_eq!(seen(&old, &page(&|n| n as u32 + 5000, 0)), 0, "another page");
        assert_eq!(seen(&old, &page(&|_| 3, 7)), 0, "every line the same");
        let mut noise = 1u32;
        let mut film = || {
            let f = |_| {
                noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                (noise >> 24) as u8
            };
            (0..W * H * 4).map(f).collect::<Vec<_>>()
        };
        assert_eq!(seen(&film(), &film()), 0, "a film");
        assert_eq!(seen(&[250; W * H * 4], &old), 0, "a page that appears");
    }

    #[test]
    fn cached_page_switch_still_uses_video() {
        let mut e = Encoder::default();
        e.seed(Canvas::new(320, 128));
        for color in [1, 2] {
            e.latest.fill(color);
            e.dirty.fill(true);
            e.encode(e.canvas.generation).unwrap();
        }
        e.ready = true;
        e.batch = true;
        e.rate = 100000;
        e.layer.surface = Some(Box::new(Sprite));
        e.layer.changed.fill(true);
        e.layer.active.fill(true);
        e.dirty.fill(true);
        e.latest.fill(1);
        let (frame, _) = e.encode(2).unwrap();
        assert_eq!(frame.len(), FRAME_HEADER + 2 + 4 + 3);
        assert!(e.layer.active.iter().all(|&v| v));
        assert!(e.refine_at.is_some());
    }

    #[test]
    fn surface_covers_even_interior_then_refines_without_motion() {
        struct Static;
        impl video::SurfaceEncoder for Static {
            fn encode(
                &mut self,
                w: usize,
                h: usize,
                _: bool,
                settings: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                assert_eq!((settings.generation, w, h), (1, 192, 128));
                Ok((vec![1, 2, 3], 24))
            }
        }
        let mut e = Encoder {
            rate: 50_000_000,
            progressive: true,
            surface_start: true,
            ready: true,
            ..Default::default()
        };
        e.seed(Canvas::new(193, 129));
        e.latest.fill(123);
        e.layer.surface = Some(Box::new(Static));
        let (first, _) = e.encode(0).unwrap();
        assert_eq!(&first[FRAME_HEADER..FRAME_HEADER + 2], &[0x77, 0]);
        assert_eq!(e.layer.active.iter().filter(|&&v| v).count(), 6);
        assert!(e.refine_at.is_some());
        e.rate = 1_000_000;
        e.encode(1).unwrap();
        assert_eq!(e.canvas.pixels, e.latest);
        assert!(!e.layer.active.contains(&true));
    }

    #[test]
    fn unchanged_exact_tiles_never_enter_motion() {
        let g = Grid { w: 640, h: 384 };
        let mut e = Encoder {
            canvas: Canvas::new(g.w, g.h),
            latest: vec![255; g.w * g.h * 4].into(),
            dirty: vec![true; g.len()],
            ..Default::default()
        };
        e.layer.active = vec![false; g.len()];
        e.layer.changed = vec![true; g.len()];
        e.encode(0).unwrap();
        e.rate = 100_000;
        e.dirty[0] = true;
        e.latest[0] = 0;
        e.layer.changed[0] = true;
        e.encode(1).unwrap();
        assert_eq!(e.layer.bytes, 0);
        assert_eq!(e.canvas.versions[0], 2);
        assert!(e.canvas.versions[1..].iter().all(|&v| v == 1));
    }

    #[test]
    fn throttled_surface_does_not_refine_between_movie_frames() {
        struct Unused;
        impl video::SurfaceEncoder for Unused {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                unreachable!()
            }
        }
        let mut e = Encoder {
            pts: 1_260_000_000,
            last_pts: 1_000_000_000,
            ..Default::default()
        };
        assert_eq!(e.quiet_period(false), 100_000_000);
        e.layer.surface = Some(Box::new(Unused));
        assert_eq!(e.quiet_period(false), 390_000_000);
        assert_eq!(e.quiet_period(true), 100_000_000);
        e.pts += 1_000_000_000;
        assert_eq!(e.quiet_period(false), 100_000_000);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn scroll_uses_video_and_finishes_exact() {
        use crate::api::{Frame, Rect};
        let g = Grid { w: 768, h: 320 };
        let mut seed = 17u32;
        let mut original = vec![255; g.w * g.h * 4];
        // Sharp strokes interrupted by blank lines. Keep the margin
        // white so a two-pixel scroll needs no new data at the bottom.
        for y in 16..290 {
            for x in 20..300 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                if y % 20 < 12 && seed >> 29 == 0 {
                    let k = (y * g.w + x) * 4;
                    original[k..k + 3].fill(16);
                }
            }
        }
        for (dx, blur, rate) in [(0, false, 64_000), (0, true, 125_000), (3, true, 187_500)] {
            let mut e = Encoder {
                canvas: Canvas::new(g.w, g.h),
                latest: original.clone().into(),
                dirty: vec![true; g.len()],
                pts: 10_000_000,
                ..Default::default()
            };
            let mut c = Canvas::new(g.w, g.h);
            let mut stage = Staging::default();
            let (first, _) = e.encode(0).unwrap();
            stage.push(&mut c, &first, true).unwrap();
            e.layer.prepare(g);
            e.layer.changed = vec![false; g.len()];
            e.layer.active = e.layer.changed.clone();
            e.batch = true;
            e.rate = rate;
            let stride = g.w * 4 + 32;
            let mut src = vec![255; stride * g.h];
            for y in 0..g.h - 2 {
                let k = ((y + 2) * g.w + dx) * 4;
                src[y * stride..][..320 * 4].copy_from_slice(&original[k..][..320 * 4]);
                if blur && (64..160).contains(&y) {
                    for x in 96..224 {
                        src[y * stride + x * 4 + 1] -= 1;
                    }
                }
            }
            // An unrelated simultaneous edit must still be lossless.
            src[g.w * 4 - 4] = 0;
            let tiles: Vec<_> = (0..g.len())
                .filter_map(|i| {
                    let (x, y, w, h) = g.rect(i);
                    (x < 320 || (x + w == g.w && y == 0)).then_some(Rect {
                        x: x as u32,
                        y: y as u32,
                        width: w as u32,
                        height: h as u32,
                    })
                })
                .collect();
            let info = Frame {
                width: g.w as u32,
                height: g.h as u32,
                stride,
                format: 1,
                colour: 1,
                capture_ns: 27_000_000,
                cursor: Default::default(),
            };
            e.capture(Capture {
                info: &info,
                pixels: &src,
                dirty: &tiles,
            })
            .unwrap();
            let (frame, _) = e.encode(1).unwrap();
            // The timing log reads the capture's change after encoding.
            assert_eq!(e.changed_by_latest().filter(|&c| c).count(), tiles.len());
            stage.push(&mut c, &frame, true).unwrap();
            assert!(e.layer.bytes > 0);
            assert!(stage.overlay[0].is_some());
            assert!(stage.overlay[11].is_some());
            for _ in 0..tiles.len() {
                e.now = e.refine_at.unwrap();
                let (refine, _) = e.encode(c.generation).unwrap();
                stage.push(&mut c, &refine, true).unwrap();
                if e.refine_at.is_none() {
                    break;
                }
            }
            assert!(e.refine_at.is_none());
            assert!(stage.overlay.iter().all(Option::is_none));
            assert!(c.pixels == e.latest);
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn progressive_video_probes_before_choosing_resolution() {
        let g = Grid { w: 512, h: 256 };
        let mut seed = 17u32;
        let mut e = Encoder {
            canvas: Canvas::new(g.w, g.h),
            latest: (0..g.w * g.h)
                .flat_map(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    [seed as u8, 128, (seed >> 24) as u8, 255]
                })
                .collect::<Vec<u8>>()
                .into(),
            dirty: vec![true; g.len()],
            progressive: true,
            rate: 50_000_000,
            ..Default::default()
        };
        e.layer.prepare(g);
        e.layer.regions = true;
        e.layer.changed = e.dirty.clone();
        e.layer.active = vec![false; g.len()];
        let (probe, _) = e.encode(0).unwrap();
        assert!(probe.len() < 4096 + SIDE * SIDE * 4 + 1024);
        assert_eq!(e.layer.bytes, 0);
        assert!(e.ready);
        assert_eq!(e.layer.changed, e.dirty);
        e.rate = 24_000;
        e.encode(1).unwrap();
        assert!(e.layer.bytes > 0);
        for _ in 0..g.len() {
            if e.refine_at.is_none() {
                break;
            }
            e.encode(e.canvas.generation).unwrap();
        }
        assert!(!e.layer.active.contains(&true));
        assert_eq!(e.canvas.pixels, e.latest);
    }

    #[test]
    fn narrow_refinement_keeps_text_first_after_motion_expires() {
        let mut e = Encoder {
            canvas: Canvas::new(128, 64),
            latest: vec![255; 128 * 64 * 4].into(),
            dirty: vec![true; 2],
            rate: 24_000,
            refine_at: Some(0),
            ..Default::default()
        };
        e.layer.active = vec![true; 2];
        e.layer.changed = vec![false; 2];
        let strokes: Vec<_> = (0..64 * 64)
            .flat_map(|i| if i % 8 < 4 { [0, 0, 0, 255] } else { [255; 4] })
            .collect();
        e.canvas.grid.write(&mut e.latest, 1, &strokes);
        let (frame, _) = e.encode(0).unwrap();
        // Tile zero is closer to the last damage, but has no strokes.
        assert_eq!(&frame[FRAME_HEADER..FRAME_HEADER + 2], &1u16.to_le_bytes());
    }

    #[test]
    fn dropped_movie_frames_coalesce_until_the_source_stops() {
        struct Reject;
        impl video::SurfaceEncoder for Reject {
            fn supports_scaling(&self) -> bool {
                true
            }
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                Ok((Vec::new(), 42))
            }
        }
        let mut e = Encoder {
            batch: true,
            surface_start: true,
            rate: 187_500,
            ..Default::default()
        };
        let mut rx = Canvas::new(640, 384);
        e.seed(Canvas::new(640, 384));
        e.layer.surface = Some(Box::new(Reject));
        e.layer.streak = 5;
        for n in 1..=5 {
            e.latest.fill(n);
            e.ready = true;
            e.pts += 34_000_000;
            e.now = e.pts;
            e.layer.changed.fill(true);
            assert!(e.encode(0).unwrap().0.is_empty());
            assert!(e.refine_at.is_some());
        }
        assert_eq!(e.layer.rejections, 5);
        e.now += 160_000_000;
        let packet = e.encode(0).unwrap().0;
        Staging::default().push(&mut rx, &packet, true).unwrap();
        assert_eq!(rx.pixels, e.latest);
        assert!(e.refine_at.is_none());
    }

    #[test]
    fn live_surface_keeps_scale_and_settles_dither_losslessly() {
        thread_local!(static SIZES: std::cell::RefCell<Vec<(usize, usize, bool)>> = Default::default());
        struct Screen;
        impl video::SurfaceEncoder for Screen {
            fn supports_scaling(&self) -> bool {
                true
            }
            fn encode(
                &mut self,
                w: usize,
                h: usize,
                _: bool,
                s: video::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                SIZES.with(|v| v.borrow_mut().push((w, h, s.reset)));
                Ok((vec![u8::from(s.generation == 1), 1, 2], 32))
            }
        }
        let g = Grid { w: 1280, h: 720 };
        let mut e = Encoder {
            batch: true,
            planar: true,
            surface_start: true,
            rate: 100_000,
            ready: true,
            ..Default::default()
        };
        e.seed(Canvas::new(g.w, g.h));
        e.layer.surface = Some(Box::new(Screen));
        for (i, p) in e.latest.chunks_exact_mut(4).enumerate() {
            let value = (i % g.w / 16) as u8;
            p.copy_from_slice(&[value + (i % 3) as u8, value, value, 255]);
        }
        e.layer.changed.fill(true);
        e.encode(0).unwrap();
        e.rate = 2_000_000;
        e.pts = 100_000_000;
        e.ready = true;
        e.layer.changed.fill(true);
        e.encode(1).unwrap();
        let mut rx = Canvas::new(g.w, g.h);
        rx.generation = 2;
        let mut stage = Staging::default();
        while let Some(due) = e.refine_at {
            e.now = due;
            let (packet, _) = e.encode(rx.generation).unwrap();
            assert!(rx.generation < 10);
            if rx.generation == 2 {
                assert_eq!(packet[FRAME_HEADER + g.len().div_ceil(8)], 3);
            }
            stage.push(&mut rx, &packet, true).unwrap();
        }
        assert_eq!(rx.pixels, e.latest);
        assert!(!e.layer.active.contains(&true));
        let sizes = SIZES.with(|v| v.take());
        assert!(sizes.len() >= 2);
        assert_eq!(sizes[0].0, g.w);
        assert_eq!(sizes[1], (g.w, g.h, false));
    }

    #[test]
    fn tile_batches_round_trip_at_partial_edges() {
        for textured in [true, false] {
            let mut e = Encoder {
                canvas: Canvas::new(257, 131),
                latest: vec![255; 257 * 131 * 4].into(),
                dirty: vec![true; 15],
                batch: true,
                rate: 250_000,
                refine_at: Some(0),
                ..Default::default()
            };
            for (i, x) in e.latest.iter_mut().enumerate() {
                *x = if textured {
                    (i * 37) as u8
                } else {
                    (i / 24) as u8
                };
            }
            e.layer.active = vec![true; 15];
            let mut c = Canvas::new(257, 131);
            let mut stage = Staging::default();
            while e.refine_at.is_some() {
                let (data, _) = e.encode(c.generation).unwrap();
                for (n, bytes) in data.chunks(600).enumerate() {
                    stage
                        .push(&mut c, bytes, (n + 1) * 600 >= data.len())
                        .unwrap();
                }
            }
            assert_eq!(c.pixels, e.latest);
            // A near-identical repaint should use the acknowledged
            // exact canvas, including the partial final row and column.
            e.dirty.fill(true);
            e.refine_at = Some(0);
            for x in e.latest.iter_mut() {
                *x = x.saturating_sub(1);
            }
            let (data, _) = e.encode(c.generation).unwrap();
            assert_eq!(data[FRAME_HEADER + 15usize.div_ceil(8)], 2);
            stage.push(&mut c, &data, true).unwrap();
            while e.refine_at.is_some() {
                let (data, _) = e.encode(c.generation).unwrap();
                stage.push(&mut c, &data, true).unwrap();
            }
            assert_eq!(c.pixels, e.latest);
        }
    }

    #[test]
    fn fragmented_transaction_is_atomic() {
        let mut e = Encoder {
            canvas: Canvas::new(127, 65),
            latest: (0usize..127 * 65 * 4)
                .map(|i| (i * i.wrapping_add(23)) as u8)
                .collect::<Vec<u8>>()
                .into(),
            dirty: vec![true; 4],
            ..Encoder::default()
        };
        let mut c = Canvas::new(127, 65);
        let mut staging = Staging::default();
        let (data, area) = e.encode(0).unwrap();
        assert_eq!(area, 127 * 65);
        let n = data.len() - 1;
        staging.push(&mut c, &data[..n], false).unwrap();
        assert_eq!(c.versions, [0; 4]);
        assert!(c.pixels.iter().all(|&p| p == 0));
        staging.push(&mut c, &data[n..], true).unwrap();
        assert_eq!(c.pixels, e.latest);
        assert_eq!(c.versions, [1; 4]);
        assert!(staging.push(&mut c, &data, true).is_err());
    }

    #[test]
    fn revisit_uses_acknowledged_slot() {
        let screen: Vec<_> = (0usize..4096)
            .flat_map(|i| [(i * i) as u8, 3, 5, 255])
            .collect();
        let mut e = Encoder {
            canvas: Canvas::new(64, 64),
            latest: screen.clone().into(),
            dirty: vec![true],
            ..Encoder::default()
        };
        let mut c = Canvas::new(64, 64);
        let mut staging = Staging::default();
        let (first, _) = e.encode(0).unwrap();
        assert_eq!(first[FRAME_HEADER + 4], PUT);
        staging.push(&mut c, &first, true).unwrap();
        e.latest.fill(8);
        e.dirty.fill(true);
        let (away, _) = e.encode(1).unwrap();
        staging.push(&mut c, &away, true).unwrap();
        e.latest = screen.clone().into();
        e.dirty.fill(true);
        let (back, area) = e.encode(2).unwrap();
        assert_eq!(area, 0);
        assert_eq!(back[FRAME_HEADER + 4], USE);
        staging.push(&mut c, &back, true).unwrap();
        assert_eq!(c.pixels, screen);
        assert_eq!(c.versions, [3]);
    }

    #[test]
    fn only_committed_exact_pixels_can_predict_a_demotion() {
        for acked in [0, 1] {
            let mut x = 79u32;
            let mut encoder = Encoder {
                canvas: Canvas::new(64, 64),
                latest: (0..64 * 64 * 4)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 17;
                        x ^= x << 5;
                        x as u8
                    })
                    .collect::<Vec<u8>>()
                    .into(),
                dirty: vec![true],
                ..Encoder::default()
            };
            let mut receiver = Canvas::new(64, 64);
            let mut stage = Staging::default();
            let (initial, _) = encoder.encode(0).unwrap();
            stage.push(&mut receiver, &initial, true).unwrap();
            stage.overlay = vec![Some(vec![0; 64 * 64 * 4])];
            encoder.layer.active = vec![true];
            encoder.dirty[0] = true;
            encoder.latest[0] ^= 1;
            let (exact, _) = encoder.encode(acked).unwrap();
            assert_eq!(exact.len() < 256, acked == 1);
            stage.push(&mut receiver, &exact, true).unwrap();
            assert_eq!(receiver.pixels, encoder.latest);
            assert!(stage.overlay[0].is_none());
        }
    }

    #[test]
    fn demotion_refines_focus_first_even_over_unchanged_base() {
        let mut e = Encoder {
            canvas: Canvas::new(127, 65),
            latest: vec![255; 127 * 65 * 4].into(),
            dirty: vec![true; 4],
            rate: 16_000,
            focus: (96, 32),
            ..Encoder::default()
        };
        let mut c = Canvas::new(127, 65);
        let mut staging = Staging::default();
        let (data, _) = e.encode(0).unwrap();
        staging.push(&mut c, &data, true).unwrap();
        let mut x = 1234567u32;
        for p in e.latest.iter_mut() {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *p = x as u8;
        }
        // The overlay is not a legal base for exact deltas. Even a
        // tile returning to its old pixels needs an ownership change.
        e.latest[..64 * 4].fill(255);
        e.dirty.fill(true);
        e.layer.active = vec![true; 4];
        staging.overlay = vec![Some(vec![0; 64 * 64 * 4]); 4];
        e.refine_at = Some(0);
        for round in 0..4 {
            if e.refine_at.is_none() {
                break;
            }
            let (exact, _) = e.encode(c.generation).unwrap();
            assert!(e.refining);
            staging.push(&mut c, &exact, true).unwrap();
            if round == 0 {
                assert_eq!(c.versions[1], 2);
                assert_eq!(c.versions[0], 1);
            }
        }
        assert_eq!(c.pixels, e.latest);
        assert!(e.refine_at.is_none());
        assert!(staging.overlay.iter().all(Option::is_none));
    }

    #[test]
    fn repaint_history_is_versioned_and_acknowledged() {
        let mut e = Encoder {
            canvas: Canvas::new(64, 64),
            ..Encoder::default()
        };
        let mut c = Canvas::new(64, 64);
        let mut stage = Staging::default();
        let mut x = 21u32;
        let pixels: Vec<_> = (0..16384)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        for (i, tile) in [pixels.clone(), vec![20; 16384], vec![41; 16384]]
            .iter()
            .enumerate()
        {
            e.canvas.apply(0, tile, i as u32 + 1);
            c.apply(0, tile, i as u32 + 1);
        }
        e.canvas.generation = 3;
        c.generation = 3;
        let mut changed = pixels;
        changed[198] ^= 1;
        let base = c.pixels.clone();
        assert_ne!(e.tile_op(0, &changed, &base, 0, true).unwrap().0[0], PRIOR);
        let (op, _) = e.tile_op(0, &changed, &base, 1, true).unwrap();
        assert_eq!(op[0], PRIOR);
        let mut body = vec![0; FRAME_HEADER];
        body[..4].copy_from_slice(&4u32.to_le_bytes());
        body.extend(0u16.to_le_bytes());
        body.extend((op.len() as u16).to_le_bytes());
        body.extend(op);
        stage.push(&mut c, &body, true).unwrap();
        assert_eq!(c.pixels, changed);
        // Version 1 survives six intervening writes and is then evicted.
        for generation in 5..=8 {
            body[0] = generation;
            stage.push(&mut c, &body, true).unwrap();
        }
        body[0] = 9;
        assert!(stage.push(&mut c, &body, true).is_err());
        stage.supersede(&mut c);
        assert!(c.history[0].is_empty());
    }

    /// Always a small picture, at no cost.
    struct Movie;
    impl video::SurfaceEncoder for Movie {
        fn encode(
            &mut self,
            _: usize,
            _: usize,
            _: bool,
            _: video::VideoSettings,
            _: &[u8],
            _: usize,
        ) -> Result<(Vec<u8>, u8)> {
            Ok((vec![2; 4000], 40))
        }
    }

    /// A dense page dragged about on a large screen, over a link of 500 Mb/s.
    #[test]
    fn exact_text_never_holds_up_a_moving_picture() {
        use crate::api::{Capture, Frame, Rect};
        let g = Grid { w: 3440, h: 1440 };
        let mut seed = 17u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed.to_le_bytes()
        };
        let mut page = vec![255; g.w * g.h * 4];
        for (i, p) in page.chunks_exact_mut(4).enumerate() {
            let n = noise();
            if i / g.w % 20 < 13 && n[3] < 24 {
                p[..3].fill(n[2] / 4);
            }
        }
        let mut e = Encoder { batch: true, rate: 62_500_000, ..Default::default() };
        e.seed(Canvas::new(g.w, g.h));
        e.layer.surface = Some(Box::new(Movie));
        e.layer.regions = true;
        for n in 0..12u64 {
            page.rotate_left(g.w * 4 * 7);
            let info = Frame {
                width: g.w as u32,
                height: g.h as u32,
                stride: g.w * 4,
                format: 1,
                colour: 1,
                capture_ns: 1_000_000_000 + n * 16_666_667,
                cursor: Default::default(),
            };
            let all = Rect { x: 0, y: 0, width: g.w as u32, height: g.h as u32 };
            e.capture(Capture { info: &info, pixels: &page, dirty: &[all] }).unwrap();
            e.now = info.capture_ns;
            let (frame, _) = e.encode(e.canvas.generation).unwrap();
            assert!(n < 4 || frame.len() < 1_010_000, "{} bytes", frame.len());
        }
    }

    /// How long the text of a picture takes that slides as a whole: a game's
    /// menu, and a map, before and after the screen was exact.
    #[test]
    #[ignore = "prints times"]
    fn timed_sliding_picture() {
        use crate::api::{Capture, Frame, Rect};
        for (w, h) in [(3440usize, 1440usize), (1920, 1080)] {
            let g = Grid { w, h };
            let (wide, high) = (w + 512, h + 512);
            for (name, map, exact, slide) in [("noise slides, never exact", false, false, true), ("noise slides, exact once", false, true, true), ("other noise, exact once", false, true, false), ("map dragged, never exact", true, false, true), ("map dragged, exact once", true, true, true)] {
                let mut seed = 41u32;
                let mut next = move || {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    seed
                };
                let mut field = vec![255u8; wide * high * 4];
                for y in 0..high {
                    for x in 0..wide {
                        let n = next();
                        let px = &mut field[(y * wide + x) * 4..][..3];
                        if map {
                            // Flat areas, streets, and names on some of them.
                            let k = ((x / 90) as u32).wrapping_mul(0x9e37_79b1) ^ ((y / 70) as u32).wrapping_mul(0x85eb_ca6b);
                            let k = (k ^ k >> 13).wrapping_mul(0xc2b2_ae35);
                            px.copy_from_slice(&[220 + (k >> 27) as u8, 215 + (k >> 28) as u8, 210 + (k >> 29) as u8]);
                            if x % 90 < 5 || y % 70 < 4 || (x + y) % 311 < 6 {
                                px.fill(255);
                            } else if (k >> 8) % 3 == 0 && (28..40).contains(&(y % 70)) && n >> 30 == 0 {
                                px.fill(60);
                            }
                        } else {
                            px.fill((32 + ((x as u32 / 64 ^ y as u32 / 32) * 19 % 144) + (n >> 27)) as u8);
                        }
                    }
                }
                let draw = |id: usize| {
                    let (dx, dy) = match (slide, map) {
                        (false, _) => (0, 0),
                        (_, false) => ((id * 7 + id / 8 * 173) % 512, 0),
                        _ => (((id as f64 / 25.).sin() * 200. + 220.) as usize, ((id as f64 / 40.).cos() * 200. + 220.) as usize),
                    };
                    let mut p = Vec::with_capacity(w * h * 4);
                    for y in 0..h {
                        p.extend(&field[((y + dy) * wide + dx) * 4..][..w * 4]);
                    }
                    if !slide {
                        let mut s = id as u32 * 77 + 5;
                        for px in p.chunks_exact_mut(4) {
                            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                            px[0] ^= (s >> 28) as u8;
                        }
                    }
                    p
                };
                let mut e = Encoder { batch: true, rate: 12_500_000, ..Default::default() };
                let mut canvas = Canvas::new(w, h);
                if exact {
                    canvas.pixels = draw(0).into();
                    canvas.versions.fill(1);
                    canvas.generation = 1;
                }
                e.seed(canvas);
                e.layer.surface = Some(Box::new(Movie));
                e.layer.regions = true;
                e.layer.kept.on = true;
                let (mut text, mut all, mut bytes, mut carried) = (vec![], vec![], 0, 0);
                for n in 1..150u64 {
                    let page = draw(n as usize);
                    let info = Frame { width: w as u32, height: h as u32, stride: w * 4, format: 1, colour: 1, capture_ns: 1_000_000_000 + n * 16_666_667, cursor: Default::default() };
                    let whole = Rect { x: 0, y: 0, width: w as u32, height: h as u32 };
                    let t = std::time::Instant::now();
                    e.capture(Capture { info: &info, pixels: &page, dirty: &[whole] }).unwrap();
                    e.now = info.capture_ns;
                    let (frame, _) = e.encode(e.canvas.generation).unwrap();
                    if n > 10 {
                        all.push(t.elapsed().as_secs_f64() * 1e3);
                        text.push(e.layer.text_ns as f64 / 1e6);
                        bytes += frame.len();
                        carried += u32::from(e.layer.kept.carried);
                    }
                }
                let of = |v: &mut Vec<f64>| {
                    v.sort_by(f64::total_cmp);
                    format!("{:.1} {:.1} {:.1}", v[v.len() / 2], v[v.len() * 9 / 10], v[v.len() - 1])
                };
                println!("T {w}x{h} {name}: text {} | whole step {} | kB {} | moved {carried} of {}", of(&mut text), of(&mut all), bytes / all.len() / 1000, all.len());
            }
        }
    }

    #[test]
    fn compare_finds_the_squares_that_differ() {
        // Neither side a whole number of squares, and rows with room to spare.
        let (w, h, stride) = (200, 330, 1024);
        let mut e = Encoder::default();
        e.latest = (0..w * h * 4).map(|i| (i * 7 / 5) as u8).collect::<Vec<u8>>().into();
        let mut pixels = vec![0u8; stride * h];
        for (new, old) in pixels.chunks_mut(stride).zip(e.latest.chunks(w * 4)) {
            new[..w * 4].copy_from_slice(old);
            new[w * 4..].fill(9);
        }
        assert_eq!(e.compare(w, &pixels, stride), [false; 4 * 6]);
        for (x, y) in [(0, 0), (63, 63), (64, 63), (199, 0), (199, 329), (130, 200)] {
            let mut pixels = pixels.clone();
            pixels[y * stride + 4 * x + 2] ^= 1;
            let found = e.compare(w, &pixels, stride);
            let at = y / SIDE * 4 + x / SIDE;
            assert!(found.iter().enumerate().all(|(i, &c)| c == (i == at)), "{x},{y}");
        }
    }
}
