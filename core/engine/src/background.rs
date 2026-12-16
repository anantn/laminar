//! A cold canvas often has more than 256 colours, yet the same glyphs
//! and colours recur across tile boundaries. Share a larger palette once.
use crate::api::Result;
use crate::cache::SLOTS;
use crate::canvas::{Grid, SIDE, short, take};
use crate::crew::{Crew, parts};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub const BACKGROUND: u32 = 1 << 29;
const LIMIT: usize = 4096;

pub fn pack(pixels: &[u8], puts: &[(u16, u16)]) -> Result<Option<Vec<u8>>> {
    let mut codes = HashMap::new();
    let mut raw = vec![0; 2];
    let mut ids = Vec::with_capacity(pixels.len() / 2);
    for &pixel in pixels.as_chunks::<4>().0 {
        let next = codes.len() as u16;
        let code = codes.entry(pixel).or_insert_with(|| {
            raw.extend(pixel);
            next
        });
        if *code as usize >= LIMIT {
            return Ok(None);
        }
        ids.extend(code.to_le_bytes());
    }
    raw[..2].copy_from_slice(&(codes.len() as u16).to_le_bytes());
    raw.extend(ids);
    for &(i, slot) in puts {
        raw.extend(i.to_le_bytes());
        raw.extend(slot.to_le_bytes());
    }
    let packed = zstd::bulk::compress(&raw, 10).map_err(|_| -2)?;
    // Spend extra compression effort only on large bootstrap transfers.
    if packed.len() > 32 * 1024 {
        let dense = zstd::bulk::compress(&raw, 19).map_err(|_| -2)?;
        if dense.len() < packed.len() {
            return Ok(Some(dense));
        }
    }
    Ok(Some(packed))
}

pub fn unpack(g: Grid, body: &[u8]) -> Result<(Vec<u8>, Vec<Option<usize>>)> {
    let data =
        zstd::bulk::decompress(body, 2 + 4 * LIMIT + 2 * g.w * g.h + 4 * SLOTS).map_err(|_| -2)?;
    let mut b = data.as_slice();
    let n = short(&mut b)?;
    if n > LIMIT {
        return Err(-1);
    }
    let colors = take(&mut b, n * 4)?.as_chunks::<4>().0;
    let mut pixels = Vec::with_capacity(g.w * g.h * 4);
    for &id in take(&mut b, 2 * g.w * g.h)?.as_chunks::<2>().0 {
        pixels.extend(colors.get(u16::from_le_bytes(id) as usize).ok_or(-1)?);
    }
    let mut slots = vec![None; g.len()];
    while !b.is_empty() {
        let i = short(&mut b)?;
        let slot = short(&mut b)?;
        if i >= g.len() || slot >= SLOTS {
            return Err(-1);
        }
        slots[i] = Some(slot);
    }
    Ok((pixels, slots))
}

#[test]
fn extended_palette_and_explicit_puts() {
    let g = Grid { w: 75, h: 61 };
    let pixels: Vec<u8> = (0..g.w * g.h)
        .flat_map(|v| ((v % 1800) as u32).to_le_bytes())
        .collect();
    let payload = pack(&pixels, &[(1, 77)]).unwrap().unwrap();
    let (decoded, slots) = unpack(g, &payload).unwrap();
    assert_eq!(decoded, pixels);
    assert_eq!(slots, [None, Some(77)]);
    assert!(unpack(g, &payload[..payload.len() - 1]).is_err());
    let unique: Vec<u8> = (0..=LIMIT).flat_map(|i| (i as u32).to_le_bytes()).collect();
    assert!(pack(&unique, &[]).unwrap().is_none());
}

pub fn band(g: Grid, pixels: &[u8], row: usize, rate: u64, crew: &mut Crew) -> Result<Option<(Vec<u8>, usize)>> {
    let y = row * SIDE;
    let mut rows = (g.h - y).div_ceil(SIDE);
    let budget = (rate as usize / 2).clamp(20_480, 128_000);
    loop {
        let band = Grid {
            w: g.w,
            h: (rows * SIDE).min(g.h - y),
        };
        let data = &pixels[y * g.w * 4..][..band.w * band.h * 4];
        let Some((raw, head)) = page(band, data, crew) else {
            return Ok(None);
        };
        let bytes = zip(&raw, head, 2 * raw.len() + 1024, crew)?.ok_or(-2)?;
        if bytes.len() <= budget {
            return Ok(Some((bytes, rows)));
        }
        if rows <= 1 {
            return Ok(None);
        }
        rows = (rows * budget / bytes.len()).max(1);
    }
}

/// The whole screen as one band, if it has a page palette and fits.
pub fn whole(g: Grid, pixels: &[u8], limit: usize, crew: &mut Crew) -> Result<Option<Vec<u8>>> {
    let Some((raw, head)) = page(g, &pixels[..g.w * g.h * 4], crew) else {
        return Ok(None);
    };
    zip(&raw, head, limit, crew)
}

/// Compressed, unless that takes more than `limit`: a picture waits for this answer.
/// A large page goes in parts at the same time, which zstd reads as one.
fn zip(raw: &[u8], head: usize, limit: usize, crew: &mut Crew) -> Result<Option<Vec<u8>>> {
    let mut pieces = vec![raw];
    if raw.len() > 512_000 {
        // The mask takes longer than the numbers, which are twice as large.
        let (mask, ink) = raw.split_at(head);
        pieces = ink.chunks(ink.len().div_ceil(2).max(128_000)).collect();
        pieces.splice(0..0, mask.chunks(mask.len().div_ceil(4)));
    }
    let done: Vec<_> = pieces.iter().map(|_| Mutex::new(None)).collect();
    crew.share(pieces.len(), &|n| {
        // Stops once it's over the limit. zstd wants a little room at the end.
        let mut bytes = Vec::with_capacity(limit.min(pieces[n].len() * 129 / 128) + 1024);
        // Its tables are several MB, and new memory for them takes longer than the work.
        thread_local!(static ZIP: RefCell<Option<zstd::bulk::Compressor<'static>>> = const { RefCell::new(None) });
        let fits = ZIP.with_borrow_mut(|z| {
            if z.is_none() {
                *z = Some(zstd::bulk::Compressor::new(6)?);
            }
            Ok::<_, std::io::Error>(z.as_mut().unwrap().compress_to_buffer(pieces[n], &mut bytes).is_ok())
        });
        *done[n].lock().unwrap() = Some(fits.map(|fits| fits.then_some(bytes)));
    });
    let mut all = Vec::new();
    for part in done {
        match part.into_inner().unwrap().ok_or(-1)?.map_err(|_| -2)? {
            Some(bytes) if all.is_empty() => all = bytes,
            Some(bytes) => all.extend(bytes),
            None => return Ok(None),
        }
    }
    Ok((all.len() <= limit).then_some(all))
}

/// 64 rows of a page or fewer: its colours in the order found, the ink as numbers of
/// these, and its part of the mask, whose first bit is that of its first pixel.
#[derive(Default)]
struct Ink {
    colours: Vec<[u8; 4]>,
    ids: Vec<u16>,
    mask: Vec<u8>,
}
impl Ink {
    fn of(px: &[[u8; 4]], w: usize, paper: [u8; 4], bit: usize) -> Option<Self> {
        let h = px.len() / w;
        let mut used = vec![false; w];
        for row in px.chunks_exact(w) {
            for (used, v) in used.iter_mut().zip(row) {
                *used |= *v != paper;
            }
        }
        let mut ink = Self { mask: vec![0; (bit + px.len()).div_ceil(8)], ..Self::default() };
        let mut codes = HashMap::new();
        // Most ink repeats a few colours. Never holds the paper as a found colour.
        let mut recent = vec![(paper, 0u16); 1024];
        let mut k = bit;
        for (x, used) in used.iter().enumerate() {
            if !used {
                k += h;
                continue;
            }
            for row in 0..h {
                let v = px[row * w + x];
                if v != paper {
                    ink.mask[k / 8] |= 1 << (k % 8);
                    let near = &mut recent[u32::from_le_bytes(v).wrapping_mul(0x9e37_79b1) as usize >> 22];
                    if near.0 != v {
                        let id = *codes.entry(v).or_insert_with(|| {
                            ink.colours.push(v);
                            ink.colours.len() as u16 - 1
                        });
                        if id as usize >= LIMIT {
                            return None;
                        }
                        *near = (v, id);
                    }
                    ink.ids.push(near.1);
                }
                k += 1;
            }
        }
        Some(ink)
    }
}

// A single quiet page can share glyphs across the entire picture. Scan
// each line vertically so that blank columns and repeated strokes are
// adjacent. Separate the ink mask from the palette indices.
// Also says where these begin.
fn page(g: Grid, pixels: &[u8], crew: &mut Crew) -> Option<(Vec<u8>, usize)> {
    let px = pixels.as_chunks::<4>().0;
    // A band can begin in the middle of a glyph. Find the majority
    // colour on a sparse sample before validating its coverage.
    let mut paper = px[0];
    let mut votes = 0;
    for &pixel in px.iter().step_by(31) {
        if votes == 0 {
            paper = pixel;
        }
        votes += if pixel == paper { 1 } else { -1 };
    }
    if px.iter().step_by(31).filter(|&&v| v == paper).count() * 2 < px.len().div_ceil(31) {
        return None;
    }
    // A band ends after 64 rows, or where ink begins below a blank row.
    let mut blank = vec![0u8; g.h];
    parts(crew, &mut blank, 64, &|n, out| {
        for (row, blank) in px[n * 64 * g.w..].chunks_exact(g.w).zip(out) {
            *blank = u8::from(row.iter().all(|&v| v == paper));
        }
    });
    let mut starts = vec![0];
    let mut last = blank[0] == 1;
    for (y, &now) in blank.iter().enumerate().skip(1) {
        let now = now == 1;
        if last && !now || y - starts[starts.len() - 1] == 64 {
            starts.push(y);
        }
        last = now;
    }
    starts.push(g.h);
    let done: Vec<_> = starts[1..].iter().map(|_| Mutex::new(None)).collect();
    let many = AtomicBool::new(false);
    crew.run(done.len(), &|n| {
        let (from, to) = (starts[n] * g.w, starts[n + 1] * g.w);
        // A photo has too many colours in its first bands already.
        if !many.load(Relaxed) {
            let ink = Ink::of(&px[from..to], g.w, paper, from % 8);
            many.fetch_or(ink.is_none(), Relaxed);
            *done[n].lock().unwrap() = ink;
        }
    });
    let mut codes = HashMap::new();
    let mut raw = vec![0; 2];
    raw.extend(paper);
    let mut mask = vec![0u8; px.len().div_ceil(8)];
    let mut found = Vec::with_capacity(done.len());
    let mut count = 0;
    for (n, ink) in done.into_iter().enumerate() {
        let ink = ink.into_inner().unwrap()?;
        let global = |v| {
            let next = codes.len() as u16;
            *codes.entry(v).or_insert_with(|| {
                raw.extend(v);
                next
            })
        };
        let global: Vec<u16> = ink.colours.iter().copied().map(global).collect();
        if codes.len() > LIMIT {
            return None;
        }
        // Two bands can share a byte.
        for (to, from) in mask[starts[n] * g.w / 8..].iter_mut().zip(&ink.mask) {
            *to |= from;
        }
        count += ink.ids.len();
        found.push((ink.ids, global));
    }
    raw[..2].copy_from_slice(&(codes.len() as u16).to_le_bytes());
    raw.extend(starts.windows(2).map(|w| (w[1] - w[0]) as u8));
    raw.extend(mask);
    let head = raw.len();
    raw.resize(head + 2 * count, 0);
    let mut rest = &mut raw[head..];
    let mut out = Vec::with_capacity(found.len());
    for (ids, global) in &found {
        let (own, after) = rest.split_at_mut(2 * ids.len());
        out.push(Mutex::new((own, ids, global)));
        rest = after;
    }
    crew.run(out.len(), &|n| {
        let (own, ids, global) = &mut *out[n].lock().unwrap();
        for (to, &id) in own.as_chunks_mut::<2>().0.iter_mut().zip(ids.iter()) {
            *to = global[id as usize].to_le_bytes();
        }
    });
    drop(out);
    Some((raw, head))
}

/// Memory used before. New memory for a wide page took a Steam Deck several ms.
#[derive(Default)]
pub struct Room {
    raw: Vec<u8>,
    pub page: Option<Vec<u8>>,
}

/// `crew` shares out the rows: a Steam Deck took 20 ms for a wide page by itself.
pub fn read_page(g: Grid, body: &[u8], crew: &mut Crew, room: &mut Room) -> Result<Vec<u8>> {
    let n = g.w * g.h;
    let limit = 6 + 4 * LIMIT + g.h + n.div_ceil(8) + 2 * n;
    room.raw.clear();
    room.raw.reserve_exact(limit);
    let unzip = zstd::bulk::Decompressor::new().and_then(|mut z| z.decompress_to_buffer(body, &mut room.raw));
    unzip.map_err(|_| -2)?;
    let mut b = room.raw.as_slice();
    let len = short(&mut b)?;
    if len > LIMIT {
        return Err(-1);
    }
    let paper = take(&mut b, 4)?;
    let colors = take(&mut b, 4 * len)?.as_chunks::<4>().0;
    let mut bands = Vec::new();
    let mut y = 0;
    while y < g.h {
        let h = take(&mut b, 1)?[0] as usize;
        if !(1..=64).contains(&h) || y + h > g.h {
            return Err(-1);
        }
        bands.push(y..y + h);
        y += h;
    }
    let mask = take(&mut b, n.div_ceil(8))?;
    // The rows below write all of it.
    let mut pixels = room.page.take().filter(|p| p.len() == 4 * n).unwrap_or_else(|| vec![0; 4 * n]);
    let mut rest = &mut pixels[..];
    let mut parts = Vec::new();
    for rows in bands {
        // How many colours the ink of these rows takes.
        let (from, to) = (rows.start * g.w, rows.end * g.w);
        let edge = |k: usize| (mask.get(k / 8).copied().unwrap_or(0) & ((1 << (k % 8)) - 1)).count_ones() as usize;
        let bytes = mask[from / 8..to / 8].iter().map(|v| v.count_ones() as usize).sum::<usize>();
        let ink = take(&mut b, 2 * (bytes + edge(to) - edge(from)))?;
        let (part, more) = rest.split_at_mut(4 * (to - from));
        rest = more;
        parts.push(Mutex::new((from, part, ink, Ok(()))));
    }
    if !b.is_empty() {
        return Err(-1);
    }
    crew.run(parts.len(), &|n| {
        let mut part = parts[n].lock().unwrap();
        let (from, out, ink, result) = &mut *part;
        for at in out.chunks_exact_mut(4) {
            at.copy_from_slice(paper);
        }
        let high = out.len() / (4 * g.w);
        let mut ink = ink.as_chunks::<2>().0.iter();
        for x in 0..g.w {
            let k = *from + x * high;
            for y in (0..high).filter(|y| mask[(k + y) / 8] & (1 << ((k + y) % 8)) != 0) {
                let colour = ink.next().and_then(|c| colors.get(u16::from_le_bytes(*c) as usize));
                let Some(colour) = colour else {
                    *result = Err(-1);
                    return;
                };
                out[4 * (y * g.w + x)..][..4].copy_from_slice(colour);
            }
        }
    });
    for part in parts {
        part.into_inner().map_err(|_| -1)?.3?;
    }
    Ok(pixels)
}

#[test]
fn indexed_page_round_trip_across_blank_and_partial_bands() {
    let g = Grid { w: 79, h: 137 };
    let mut pixels = vec![255; g.w * g.h * 4];
    for y in (0..g.h).filter(|y| y % 17 > 4) {
        for x in (2..g.w).step_by(7) {
            let k = (y * g.w + x) * 4;
            pixels[k..k + 4].copy_from_slice(&(k as u32).to_le_bytes());
        }
    }
    let page = whole(g, &pixels, 1 << 20, &mut Crew::default()).unwrap().unwrap();
    assert!(whole(g, &pixels, page.len(), &mut Crew::default()).unwrap().is_some());
    assert!(whole(g, &pixels, page.len() - 1, &mut Crew::default()).unwrap().is_none());
    assert_eq!(read_page(g, &page, &mut Crew::default(), &mut Room::default()).unwrap(), pixels);
    assert!(read_page(g, &page[..page.len() - 1], &mut Crew::default(), &mut Room::default()).is_err());
    let zero_band = zstd::bulk::compress(&[0; 7], 1).unwrap();
    assert!(read_page(g, &zero_band, &mut Crew::default(), &mut Room::default()).is_err());
}

#[test]
fn dense_page_splits_only_at_whole_square_rows() {
    let g = Grid { w: 512, h: 275 };
    let mut pixels = vec![0; 4 * g.w * g.h];
    let mut seed = 1u32;
    for px in pixels.chunks_exact_mut(4).skip(1) {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        if seed >> 30 == 0 {
            px[0] = (seed >> 16) as u8;
        }
    }
    let mut row = 0;
    let mut result = Vec::new();
    while row * SIDE < g.h {
        let (bytes, rows) = band(g, &pixels, row, 24_000, &mut Crew::default()).unwrap().unwrap();
        assert!(bytes.len() <= 20_480 && rows > 0 && rows * SIDE < g.h);
        let size = Grid {
            w: g.w,
            h: (rows * SIDE).min(g.h - row * SIDE),
        };
        result.extend(read_page(size, &bytes, &mut Crew::default(), &mut Room::default()).unwrap());
        row += rows;
    }
    assert_eq!(pixels, result);
}

#[test]
fn a_page_of_exactly_the_limit_goes() {
    // Text of every density: strokes of a few colours in random places.
    let mut seed = 7u64;
    let mut next = |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    for turn in 0..60 {
        let g = Grid {
            w: 300 + next(1200),
            h: 200 + next(800),
        };
        let mut pixels = vec![255; g.w * g.h * 4];
        for _ in 0..g.w * g.h / (4 + 5 * turn) {
            let (x, y, ink) = (next(g.w - 8), next(g.h), next(1 + 40 * (turn % 9)) as u32);
            for x in x..x + 1 + next(7) {
                pixels[4 * (y * g.w + x)..][..4].copy_from_slice(&ink.to_le_bytes());
            }
        }
        let bytes = whole(g, &pixels, 1 << 24, &mut Crew::default()).unwrap().unwrap();
        assert_eq!(
            whole(g, &pixels, bytes.len(), &mut Crew::default()).unwrap(),
            Some(bytes),
            "turn {turn}"
        );
    }
}

#[test]
#[ignore = "prints times"]
fn timed_exact_page() {
    for (w, h) in [(1920, 1080), (3440, 1440)] {
        let g = Grid { w, h };
        // Letters with soft edges.
        let mut p = vec![250u8; w * h * 4];
        for (k, at) in p.chunks_exact_mut(4).enumerate() {
            let (x, y) = (k % w, k / w);
            if y % 18 < 11 && x % 8 < 6 && x % 900 < 800 {
                let n = (y / 18 * 4096 + x / 8) as u64;
                let glyph = ((n.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40) % 60) as usize;
                let v = (glyph * 7919 + (y % 18) * 31 + (x % 8) * 17).wrapping_mul(2_654_435_761) >> 7;
                if v % 3 == 0 {
                    at.fill((v / 3 % 24 * 10) as u8);
                }
            }
        }
        let ms = |t: std::time::Instant| t.elapsed().as_nanos() as f64 / 1e6;
        let mut crew = Crew::default();
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let (raw, head) = page(g, &p, &mut crew).unwrap();
            let a = ms(t);
            let mut line = format!("T {w}x{h} page {a:.1} raw {} kB;", raw.len() / 1000);
            for level in [1, 3, 6] {
                let t = std::time::Instant::now();
                let z = zstd::bulk::compress(&raw, level).unwrap();
                line += &format!(" level {level}: {:.1} ms {} kB;", ms(t), z.len() / 1000);
            }
            let mut z = Vec::new();
            for _ in 0..3 {
                let t = std::time::Instant::now();
                z = zip(&raw, head, 1 << 24, &mut crew).unwrap().unwrap();
                line += &format!(" in parts {:.1} ms {} kB;", ms(t), z.len() / 1000);
            }
            let t = std::time::Instant::now();
            zstd::bulk::decompress(&z, 50_000_000).unwrap();
            line += &format!(" unzip {:.1}", ms(t));
            let t = std::time::Instant::now();
            let px = read_page(g, &z, &mut crew, &mut Room::default()).unwrap();
            line += &format!(" read_page {:.1}", ms(t));
            let mut c = crate::canvas::Canvas::new(w, h);
            for n in 1..3 {
                let t = std::time::Instant::now();
                let tiles = g.cut(&px, &mut crew);
                let cut = ms(t);
                let t = std::time::Instant::now();
                let all: Vec<_> = (0..g.len()).collect();
                let mut old = c.last(&all, n, &mut crew);
                for (i, tile) in tiles.iter().enumerate() {
                    c.replace(i, tile, n, old.next().unwrap());
                }
                line += &format!(" tiles {cut:.1} apply {:.1}", ms(t));
            }
            println!("{line}");
        }
    }
}
