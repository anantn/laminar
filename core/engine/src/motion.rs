//! Find how far a page scrolled or a picture was dragged, from its pixels alone.
use crate::crew::Crew;
use std::collections::HashMap;

/// How far the content of a picture, `wide` by `high` pixels, moved down since
/// an older one, 0 if it didn't. Each begins at its first pixel and has its own
/// row length in bytes. Compares the rows of four narrow strips, two at a time,
/// as doubled pixels make single ones repeat. Two that are found once,
/// elsewhere, vote for their distance. More than a third of those that
/// changed must agree, as new ones come in at the edge. Two strips usually
/// settle it, so a game costs little more than those.
pub fn vertical(old: (&[u8], usize), new: (&[u8], usize), wide: usize, high: usize) -> i32 {
    const WIDE: usize = 16;
    const SLOTS: usize = 2048;
    const ROWS: usize = 768;
    if wide < 4 * WIDE || high < 128 {
        return 0;
    }
    // The middle of a high change shows scrolls of up to about 450 rows, at
    // a third of the cost at 4K.
    let rows = high.min(ROWS);
    let top = (high - rows) / 2;
    // One key for each row and the one below it.
    let keys = |(pixels, row): (&[u8], usize), x: usize, keys: &mut Vec<u64>| {
        let mix = |k: u64, w: u64| (k ^ w).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
        keys.clear();
        keys.extend((top..top + rows).map(|y| {
            let words = pixels[y * row + x..][..4 * WIDE].chunks_exact(8);
            words.fold(0, |k, w| mix(k, u64::from_le_bytes(w.try_into().unwrap())))
        }));
        for y in 1..keys.len() {
            keys[y - 1] = mix(keys[y - 1], keys[y]);
        }
        keys.pop();
    };
    let (mut moved, mut votes) = (0, HashMap::new());
    let (mut before, mut now) = (Vec::new(), Vec::new());
    // Key and place of each row of the old strip, and whether it is alone.
    let mut table = vec![(0u64, u16::MAX, true); SLOTS];
    let find = |table: &[(u64, u16, bool)], k: u64| {
        let mut slot = (k >> 53) as usize;
        while table[slot].1 != u16::MAX && table[slot].0 != k {
            slot = (slot + 1) % SLOTS;
        }
        slot
    };
    for strip in 0..4 {
        let x = 4 * ((wide - WIDE) * (2 * strip + 1) / 8);
        table.fill((0, u16::MAX, true));
        keys(old, x, &mut before);
        keys(new, x, &mut now);
        for (y, &k) in before.iter().enumerate() {
            let slot = find(&table, k);
            table[slot] = (k, y as u16, table[slot].1 == u16::MAX);
        }
        for (y, (&k, _)) in now.iter().zip(&before).enumerate().filter(|(_, (a, b))| a != b) {
            match table[find(&table, k)] {
                (_, u16::MAX, _) => moved += 1,
                (_, from, true) => {
                    moved += 1;
                    *votes.entry(y as i32 - i32::from(from)).or_insert(0) += 1;
                }
                // Blank rows, or ones that repeat, say nothing.
                _ => {}
            }
        }
        let best = votes.iter().max_by_key(|&(_, n)| n);
        let (by, n) = best.map_or((0, 0), |(&by, &n)| (by, n));
        if n >= 32 && n * 3 > moved {
            return by;
        }
        if strip > 0 && moved >= 64 && n * 8 < moved {
            return 0;
        }
    }
    0
}

type Pixels<'a> = (&'a [u8], usize);

/// Looks for one distance, down first, as that is most common and cheapest,
/// then any.
#[derive(Default)]
pub struct Search {
    last: (isize, isize),
    /// Pictures to let pass before the next look at every place. It takes a few
    /// milliseconds of processor time, and in most games finds nothing.
    wait: u8,
}
const WAIT: u8 = 30;
/// A mark is this many pixels in a row, with enough detail to be found again.
const MARK: usize = 16;
/// How far off the last distance to look first.
const NEAR: isize = 16;
fn mark(pixels: Pixels<'_>, x: usize, y: usize) -> &[u8] {
    &pixels.0[y * pixels.1 + x * 4..][..MARK * 4]
}
/// Whether the pixels at two places are the same, a few rows down as well: one
/// row is often like the next.
fn same(old: Pixels, (a, b): (usize, usize), new: Pixels, (x, y): (usize, usize)) -> bool {
    (0..8).all(|n| mark(old, a, b + n) == mark(new, x, y + n))
}
impl Search {
    /// How far right and down the content moved, (0, 0) if it didn't.
    pub fn find(&mut self, old: Pixels, new: Pixels, wide: usize, high: usize, crew: &mut Crew) -> (isize, isize) {
        let down = vertical(old, new, wide, high) as isize;
        self.last = if down != 0 { (0, down) } else { self.any(old, new, wide, high, crew).unwrap_or_default() };
        self.last
    }
    fn any(&mut self, old: Pixels, new: Pixels, wide: usize, high: usize, crew: &mut Crew) -> Option<(isize, isize)> {
        const ACROSS: usize = 12;
        const DOWN: usize = 8;
        self.wait = self.wait.saturating_sub(1);
        if self.last == (0, 0) && self.wait > 0 || wide < 8 * MARK || high < 64 {
            return None;
        }
        // One mark in each field, where the picture changed.
        let mut marks = Vec::new();
        for n in 0..ACROSS * DOWN {
            let (w, h) = (wide / ACROSS, high / DOWN);
            let (left, top) = (n % ACROSS * w, n / ACROSS * h);
            let places = (0..h).step_by(5).flat_map(|y| (0..w.saturating_sub(MARK) + 1).step_by(9).map(move |x| (x, y)));
            marks.extend(places.map(|(x, y)| (left + x, top + y)).filter(|&(x, y)| x + MARK <= wide && y + 8 <= high).find(|&(x, y)| {
                let a = mark(new, x, y);
                a.as_chunks::<4>().0.windows(2).filter(|p| p[0] != p[1]).count() >= 4 && a != mark(old, x, y)
            }));
        }
        if marks.len() < 12 {
            return None;
        }
        let mut votes: HashMap<(isize, isize), usize> = HashMap::new();
        if self.last != (0, 0) {
            let last = self.last;
            let found: Vec<_> = marks.chunks(12).map(|m| (m, std::sync::Mutex::new(Vec::new()))).collect();
            crew.share(found.len(), &|n| {
                let mut hits = Vec::new();
                for &(x, y) in found[n].0 {
                    for dy in last.1 - NEAR..=last.1 + NEAR {
                        for dx in last.0 - NEAR..=last.0 + NEAR {
                            let from = (x.checked_add_signed(-dx), y.checked_add_signed(-dy));
                            let (Some(a), Some(b)) = from else { continue };
                            if a + MARK <= wide && b + 8 <= high && same(old, (a, b), new, (x, y)) {
                                hits.push((dx, dy));
                            }
                        }
                    }
                }
                *found[n].1.lock().unwrap() = hits;
            });
            for by in found.into_iter().flat_map(|(_, f)| f.into_inner().unwrap()) {
                *votes.entry(by).or_insert(0) += 1;
            }
        }
        let best = |votes: &HashMap<(isize, isize), usize>| {
            // The shorter of two that fit as well.
            let best = votes.iter().max_by_key(|&(by, n)| (n, -by.0.abs() - by.1.abs(), by));
            best.filter(|&(_, n)| n * 3 >= marks.len()).map(|(&by, _)| by)
        };
        if let Some(by) = best(&votes) {
            return Some(by);
        }
        if self.wait > 0 {
            return None;
        }
        self.wait = WAIT;
        let found = best(&everywhere(old, new, wide, high, &marks, crew));
        if found.is_some() {
            self.wait = 0;
        }
        found
    }
}
/// Finds the marks at every place of the old picture, with a hash that rolls
/// along each row.
fn everywhere(
    old: Pixels,
    new: Pixels,
    wide: usize,
    high: usize,
    marks: &[(usize, usize)],
    crew: &mut Crew,
) -> HashMap<(isize, isize), usize> {
    const M: u32 = 0x9e37_79b1;
    const BITS: u32 = 12;
    let roll = |h: u32, p: &[u8; 4]| h.wrapping_mul(M).wrapping_add(u32::from_le_bytes(*p));
    let last = (0..MARK).fold(1u32, |m, _| m.wrapping_mul(M));
    let slot = |h: u32| (h.wrapping_mul(0x85eb_ca6b) >> (32 - BITS)) as usize;
    let mut table = vec![Vec::new(); 1 << BITS];
    for &(x, y) in marks {
        let h = mark(new, x, y).as_chunks::<4>().0.iter().fold(0, roll);
        table[slot(h)].push((h, x, y));
    }
    let any: Vec<bool> = table.iter().map(|t| !t.is_empty()).collect();
    let bands = 16;
    let found: Vec<_> = (0..bands).map(|_| std::sync::Mutex::new(Vec::new())).collect();
    crew.share(bands, &|n| {
        let mut hits = Vec::new();
        for y in high * n / bands..high * (n + 1) / bands {
            let row = old.0[y * old.1..][..wide * 4].as_chunks::<4>().0;
            let mut h = 0;
            for x in 0..wide {
                h = roll(h, &row[x]);
                if x >= MARK {
                    h = h.wrapping_sub(u32::from_le_bytes(row[x - MARK]).wrapping_mul(last));
                }
                if x + 1 >= MARK && any[slot(h)] {
                    let from = x + 1 - MARK;
                    for &(k, a, b) in &table[slot(h)] {
                        if k == h && y + 8 <= high && same(old, (from, y), new, (a, b)) {
                            hits.push((a as isize - from as isize, b as isize - y as isize));
                        }
                    }
                }
            }
            // The same pixels everywhere say nothing.
            if hits.len() > 4096 {
                break;
            }
        }
        *found[n].lock().unwrap() = hits;
    });
    let mut votes = HashMap::new();
    for by in found.into_iter().flat_map(|f| f.into_inner().unwrap()) {
        *votes.entry(by).or_insert(0) += 1;
    }
    votes
}

#[test]
fn a_dragged_picture_is_found_wherever_it_went() {
    let (wide, high) = (640, 400);
    let picture = |right: isize, down: isize| {
        let mut p = Vec::new();
        for y in 0..high as isize {
            for x in 0..wide as isize {
                let (x, y) = ((x - right) as u32, (y - down) as u32);
                // Blocks of one colour with a dot in some.
                let k = (x / 3).wrapping_mul(0x9e37_79b1) ^ (y / 5).wrapping_mul(0x85eb_ca6b);
                p.extend((k ^ k >> 13).wrapping_mul(0xc2b2_ae35).to_le_bytes());
            }
        }
        p
    };
    let (mut search, mut crew) = (Search::default(), Crew::default());
    let mut at = (0, 0);
    // From rest, faster, turning, down only, and back.
    for by in [(9, 4), (24, 11), (17, -4), (0, 25), (-3, 26)] {
        let old = picture(at.0, at.1);
        at = (at.0 + by.0, at.1 + by.1);
        let new = picture(at.0, at.1);
        assert_eq!(search.find((&old, wide * 4), (&new, wide * 4), wide, high, &mut crew), by);
    }
    // Something else altogether, and then a new drag after a while.
    let (old, other) = (picture(0, 0), picture(5000, 9000));
    let mut find = |new: &[u8]| search.find((&old, wide * 4), (new, wide * 4), wide, high, &mut crew);
    assert_eq!(find(&other), (0, 0));
    let new = picture(-70, 90);
    let tries = (0..100).take_while(|_| find(&new) == (0, 0)).count();
    assert!(tries < usize::from(WAIT), "{tries}");
    assert_eq!(find(&new), (-70, 90));
}
