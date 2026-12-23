//! Which parts of the picture have changed, and those as JPEG.
use laminar_locked::{say::JPEG, stage::Rect};

/// Changed squares, put together to a few rectangles.
const SQUARE: u16 = 32;
pub fn changed(old: &[u8], new: &[u8], w: u16, h: u16) -> Vec<Rect> {
    if old.len() != new.len() {
        return vec![Rect(0, 0, w, h)];
    }
    let (row, mut all) = (w as usize * 4, Vec::<Rect>::new());
    for y in (0..h).step_by(SQUARE as usize) {
        let high = SQUARE.min(h - y);
        let differs = |x: u16| {
            let wide = SQUARE.min(w - x) as usize * 4;
            (y..y + high).any(|y| {
                let at = y as usize * row + x as usize * 4;
                old[at..at + wide] != new[at..at + wide]
            })
        };
        let mut from = None;
        for x in (0..w).step_by(SQUARE as usize).chain([w]) {
            match (x < w && differs(x), from) {
                (true, None) => from = Some(x),
                (false, Some(left)) => {
                    from = None;
                    // The same columns as just above: one rectangle.
                    match all.iter_mut().find(|r| (r.0, r.2, r.1 + r.3) == (left, x - left, y)) {
                        Some(r) => r.3 += high,
                        None => all.push(Rect(left, y, x - left, high)),
                    }
                }
                _ => {}
            }
        }
    }
    all
}
/// As JPEG, in halves until each fits into one record.
pub fn pack(picture: &[u8], width: u16, r: Rect, to: &mut Vec<(Rect, Vec<u8>)>) {
    let Rect(x, y, w, h) = r;
    let mut part = Vec::with_capacity(w as usize * h as usize * 4);
    for y in y..y + h {
        let at = (y as usize * width as usize + x as usize) * 4;
        part.extend(&picture[at..at + w as usize * 4]);
    }
    let mut jpeg = vec![];
    let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 90);
    encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
    let made = encoder.encode(&part, w, h, jpeg_encoder::ColorType::Bgra);
    if made.is_ok() && jpeg.len() <= JPEG {
        to.push((r, jpeg));
    } else if h > w && h > 1 {
        pack(picture, width, Rect(x, y, w, h / 2), to);
        pack(picture, width, Rect(x, y + h / 2, w, h - h / 2), to);
    } else if w > 1 {
        pack(picture, width, Rect(x, y, w / 2, h), to);
        pack(picture, width, Rect(x + w / 2, y, w - w / 2, h), to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Something that is hard to pack, and the same each time.
    fn noise(n: usize, mut seed: u32) -> Vec<u8> {
        (0..n)
            .map(|_| {
                (seed ^= seed << 13, seed ^= seed >> 17, seed ^= seed << 5);
                seed as u8
            })
            .collect()
    }
    fn covered(parts: &[Rect], w: u16, h: u16) -> Vec<u8> {
        let mut all = vec![0; w as usize * h as usize];
        for r in parts {
            assert!(r.2 > 0 && r.3 > 0 && r.0 + r.2 <= w && r.1 + r.3 <= h);
            for y in r.1..r.1 + r.3 {
                for x in r.0..r.0 + r.2 {
                    all[y as usize * w as usize + x as usize] += 1;
                }
            }
        }
        all
    }
    #[test]
    fn every_changed_pixel_is_in_exactly_one_part() {
        let (w, h) = (333u16, 217u16);
        let old = noise(w as usize * h as usize * 4, 7);
        assert!(changed(&old, &old, w, h).is_empty());
        assert_eq!(changed(&[], &old, w, h), [Rect(0, 0, w, h)]);
        let picks = noise(4000, 9);
        for some in picks.chunks_exact(40) {
            let mut new = old.clone();
            let mut at = vec![];
            for p in some.chunks_exact(4) {
                let i = u32::from_le_bytes(p.try_into().unwrap()) as usize % (new.len() / 4);
                new[i * 4] ^= 1;
                at.push(i);
            }
            // Two flips of one pixel leave it as it was.
            let all = covered(&changed(&old, &new, w, h), w, h);
            assert!(all.iter().all(|&n| n < 2));
            assert!(at.iter().all(|&i| new[i * 4] == old[i * 4] || all[i] == 1));
        }
        // The last pixel, in squares that aren't whole.
        let mut new = old.clone();
        *new.iter_mut().rev().nth(3).unwrap() ^= 1;
        assert_eq!(changed(&old, &new, w, h), [Rect(320, 192, 13, 25)]);
    }
    #[test]
    fn what_is_too_big_for_a_record_goes_in_pieces() {
        let (w, h) = (640u16, 480u16);
        let mut parts = vec![];
        pack(&noise(w as usize * h as usize * 4, 3), w, Rect(0, 0, w, h), &mut parts);
        assert!(parts.len() > 1 && parts.iter().all(|(_, jpeg)| jpeg.len() <= JPEG));
        // Noise has every kind of byte in it, and a viewer has to take it.
        assert!(parts.iter().all(|(r, jpeg)| laminar_locked::jpeg::size(jpeg) == Ok((r.2, r.3))));
        let rects: Vec<Rect> = parts.iter().map(|p| p.0).collect();
        assert!(covered(&rects, w, h).iter().all(|&n| n == 1));
    }
    #[test]
    fn colours_come_back() {
        let (w, h) = (40u16, 24u16);
        let picture = [10u8, 120, 240, 0].repeat(w as usize * h as usize);
        let mut parts = vec![];
        pack(&picture, w, Rect(4, 8, 20, 16), &mut parts);
        // A viewer checks the size before it opens one.
        for (r, jpeg) in &parts {
            assert_eq!(laminar_locked::jpeg::size(jpeg), Ok((r.2, r.3)));
        }
        let mut decoder = jpeg_decoder::Decoder::new(&parts[0].1[..]);
        let back = decoder.decode().unwrap();
        assert_eq!(back.len(), 20 * 16 * 3);
        assert!(back.chunks_exact(3).all(|p| p[0].abs_diff(240) < 6 && p[1].abs_diff(120) < 6 && p[2].abs_diff(10) < 6));
    }
}
