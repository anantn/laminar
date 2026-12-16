//! A small absolute edit can be displayed immediately, even across an
//! earlier video hole. It never advances or repairs the ordered predictor.
use super::{Rect, Stamp};
use anyhow::{Result, ensure};
const MAGIC: &[u8] = b"LM-edit-1";
pub struct Retry {
    pub generation: u32,
    pub before: u32,
    pub due: u64,
    pub capture: u64,
    pub packet: Vec<u8>,
}
pub struct Edit {
    pub stamp: Stamp,
    pub area: Rect,
    pixels: Vec<u8>,
}
impl Edit {
    pub fn encode(
        old: &[u8],
        new: &[u8],
        stride: usize,
        width: usize,
        dirty: &[Rect],
        stamp: Stamp,
    ) -> Result<Option<Vec<u8>>> {
        let (mut x, mut y, mut right, mut bottom) = (width, usize::MAX, 0, 0);
        for r in dirty {
            for row in r.y as usize..(r.y + r.height) as usize {
                for col in r.x as usize..(r.x + r.width) as usize {
                    let a = (row * width + col) * 4;
                    let b = row * stride + col * 4;
                    if old[a..a + 4] != new[b..b + 4] {
                        x = x.min(col);
                        y = y.min(row);
                        right = right.max(col + 1);
                        bottom = bottom.max(row + 1);
                    }
                }
            }
        }
        if right <= x || right - x > 256 || bottom - y > 128 {
            return Ok(None);
        }
        // Include enough of the line to read the start of a word over
        // a scaled or still-sharpening picture. Keep the original
        // datagram bound, falling back to just the new glyph.
        let leads: &[usize] = if right - x <= 32 && (8..=40).contains(&(bottom - y)) {
            if bottom - y > 20 { &[96, 48, 16, 0] } else { &[48, 16, 0] }
        } else {
            &[0]
        };
        for &lead in leads {
            let left = x.saturating_sub(lead);
            let mut pixels = Vec::new();
            for row in y..bottom {
                pixels.extend(&new[row * stride + left * 4..row * stride + right * 4]);
            }
            let mut b = MAGIC.to_vec();
            b.extend(stamp.id.to_le_bytes());
            b.extend(stamp.capture.to_le_bytes());
            b.extend(stamp.scene.to_le_bytes());
            for k in [left, y, right - left, bottom - y] {
                b.extend((k as u16).to_le_bytes());
            }
            b.extend(zstd::bulk::compress(&pixels, 1)?);
            if b.len() <= 1100 {
                return Ok(Some(b));
            }
            if left == x {
                break;
            }
        }
        Ok(None)
    }
    pub fn read(packet: &[u8], w: u32, h: u32) -> Result<Option<Self>> {
        let Some(b) = packet.strip_prefix(MAGIC) else {
            return Ok(None);
        };
        ensure!(b.len() > 28);
        let value = |i| u16::from_le_bytes([b[i], b[i + 1]]) as u32;
        let area = Rect { x: value(20), y: value(22), width: value(24), height: value(26) };
        ensure!(
            (1..=256).contains(&area.width)
                && (1..=128).contains(&area.height)
                && area.x + area.width <= w
                && area.y + area.height <= h
        );
        let len = (area.width * area.height * 4) as usize;
        let pixels = zstd::bulk::decompress(&b[28..], len)?;
        ensure!(pixels.len() == len);
        let stamp = Stamp {
            id: u64::from_le_bytes(b[..8].try_into()?),
            capture: u64::from_le_bytes(b[8..16].try_into()?),
            scene: u32::from_le_bytes(b[16..20].try_into()?),
            ..Default::default()
        };
        Ok(Some(Self { stamp, area, pixels }))
    }
    /// One edit for each tile it covers. The tiles can arrive separately.
    pub fn split(self) -> impl Iterator<Item = Self> {
        let all = self.area;
        let cut = |at: u32, n: u32| {
            (at / 64..(at + n).div_ceil(64))
                .map(move |k| (at.max(k * 64), (at + n).min(k * 64 + 64)))
        };
        cut(all.y, all.height)
            .flat_map(move |(y, bottom)| {
                cut(all.x, all.width).map(move |(x, right)| (x, y, right, bottom))
            })
            .map(move |(x, y, right, bottom)| {
                let mut pixels = Vec::new();
                for row in y - all.y..bottom - all.y {
                    let line = (row * all.width) as usize;
                    let (a, b) = (line + (x - all.x) as usize, line + (right - all.x) as usize);
                    pixels.extend(&self.pixels[a * 4..b * 4]);
                }
                let area = Rect { x, y, width: right - x, height: bottom - y };
                Self { stamp: self.stamp, area, pixels }
            })
    }
    pub fn paint(&self, base: &mut [u8], width: usize, video: &mut [u8], mw: usize) {
        let r = &self.area;
        for (row, line) in self.pixels.chunks_exact(r.width as usize * 4).enumerate() {
            let y = row + r.y as usize;
            let start = 4 * (y * width + r.x as usize);
            base[start..start + line.len()].copy_from_slice(line);
            if mw > 0 {
                let d = if mw == width { 1 } else { 2 };
                let left = y / d * mw + r.x as usize / d;
                let right = y / d * mw + ((r.x + r.width) as usize).div_ceil(d);
                video[4 * left..4 * right].fill(0);
            }
        }
    }
}

#[test]
fn next_character_restores_a_late_neighbour() -> Result<()> {
    let mut screen = vec![255; 64 * 16 * 4];
    let mut previous = screen.clone();
    for line in previous.chunks_exact_mut(256) {
        line[64..72].fill(0);
    }
    let mut latest = previous.clone();
    for line in latest.chunks_exact_mut(256) {
        line[104..112].fill(0);
    }
    let dirty = [Rect { x: 0, y: 0, width: 64, height: 16 }];
    let bytes = Edit::encode(&previous, &latest, 256, 64, &dirty, Stamp::default())?.unwrap();
    Edit::read(&bytes, 64, 16)?.unwrap().paint(&mut screen, 64, &mut [], 0);
    assert_eq!(screen, latest);
    Ok(())
}

#[test]
fn absolute_edit_crosses_tile_boundary_without_predictor() -> Result<()> {
    let old = vec![255; 128 * 64 * 4];
    let mut p = old.clone();
    p[252..260].fill(7);
    let dirty = [Rect { x: 0, y: 0, width: 128, height: 64 }];
    let bytes =
        Edit::encode(&old, &p, 512, 128, &dirty, Stamp { id: 5, ..Default::default() })?.unwrap();
    assert!(Edit::read(&bytes, 64, 64).is_err());
    assert!(Edit::read(&bytes[..24], 128, 64).is_err());
    let e = Edit::read(&bytes, 128, 64)?.unwrap();
    let mut base = old.clone();
    let mut movie = old;
    e.paint(&mut base, 128, &mut movie, 128);
    assert_eq!(base, p);
    assert_eq!(&movie[248..264], &[255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255]);
    Ok(())
}

#[test]
fn a_split_edit_paints_the_same_pixels() -> Result<()> {
    let old = vec![255; 256 * 192 * 4];
    let mut p = old.clone();
    for (y, line) in p.chunks_exact_mut(1024).enumerate().skip(50).take(90) {
        for (x, px) in line.as_chunks_mut::<4>().0.iter_mut().enumerate().skip(30).take(170) {
            *px = [x as u8, y as u8, 3, 255];
        }
    }
    let area = Rect { x: 30, y: 50, width: 170, height: 90 };
    let pixels = (50..140).flat_map(|y| p[(y * 256 + 30) * 4..][..680].to_vec()).collect();
    let parts: Vec<_> = Edit { stamp: Stamp::default(), area, pixels }.split().collect();
    assert_eq!(parts.len(), 4 * 3);
    let (mut base, mut movie) = (old.clone(), old);
    for e in &parts {
        assert_eq!(e.area.x / 64, (e.area.x + e.area.width - 1) / 64);
        assert_eq!(e.area.y / 64, (e.area.y + e.area.height - 1) / 64);
        e.paint(&mut base, 256, &mut movie, 256);
    }
    assert_eq!(base, p);
    Ok(())
}
