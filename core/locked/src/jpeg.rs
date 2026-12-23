//! How large a JPEG really is, before anything opens it. A small file can claim
//! a picture of 12 GB. Only what our own encoder writes gets through: one plain
//! picture, nothing in front of it, behind it or beside it.
use crate::{Bad, Result, sure};

/// Width and height.
pub fn size(jpeg: &[u8]) -> Result<(u16, u16)> {
    let two = |at: usize| -> Result<u16> {
        let bytes = jpeg.get(at..at + 2).ok_or(Bad)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    };
    sure(two(0)? == 0xffd8)?;
    let (mut at, mut size, mut scans) = (2, None, 0);
    loop {
        let marker = two(at)?;
        at += 2;
        if marker == 0xffd9 {
            sure(at == jpeg.len() && scans > 0)?;
            return size.ok_or(Bad);
        }
        let long = two(at)? as usize;
        sure(long >= 2)?;
        let inside = jpeg.get(at + 2..at + long).ok_or(Bad)?;
        at += long;
        match marker {
            // JFIF, quantization, Huffman tables.
            0xffe0 | 0xffdb | 0xffc4 => {}
            // The picture: 8 bits, height, width, how many colours.
            0xffc0 => {
                let &[8, a, b, c, d, 1 | 3, ..] = inside else { return Err(Bad) };
                let now = (u16::from_be_bytes([c, d]), u16::from_be_bytes([a, b]));
                sure(size.replace(now).is_none() && now.0 > 0 && now.1 > 0)?;
            }
            // Its pixels, up to the next marker. FF 00 is a pixel's FF.
            0xffda => {
                scans += 1;
                sure(size.is_some() && scans <= 3)?;
                loop {
                    let next = jpeg.get(at..).ok_or(Bad)?.iter().position(|&b| b == 0xff).ok_or(Bad)?;
                    at += next;
                    match two(at)? {
                        0xff00 | 0xffd0..=0xffd7 => at += 2,
                        _ => break,
                    }
                }
            }
            _ => return Err(Bad),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// No picture anyone could open, but whole for [size].
    pub fn jpeg(w: u16, h: u16) -> Vec<u8> {
        let ([a, b], [c, d]) = (h.to_be_bytes(), w.to_be_bytes());
        [&[0xff, 0xd8, 0xff, 0xc0, 0, 9, 8, a, b, c, d, 1, 0][..], &[0xff, 0xda, 0, 2, 5, 0xff, 0, 6, 0xff, 0xd9]].concat()
    }

    #[test]
    fn only_a_plain_picture_has_a_size() {
        let good = jpeg(640, 400);
        assert_eq!(size(&good), Ok((640, 400)));
        for n in 0..good.len() {
            assert_eq!(size(&good[..n]), Err(Bad), "{n} bytes");
        }
        assert!(size(&[&good[..], &[0]].concat()).is_err());
        assert!(size(&jpeg(0, 400)).is_err() && size(&jpeg(640, 0)).is_err());
        // Two sizes, in front of the pixels or behind them.
        let sof = &good[2..13];
        assert!(size(&[&good[..13], sof, &good[13..]].concat()).is_err());
        assert!(size(&[&good[..21], sof, &good[21..]].concat()).is_err());
        // Progressive, a comment, no pixels.
        let mut other = good.clone();
        other[3] = 0xc2;
        assert!(size(&other).is_err());
        assert!(size(&[&good[..2], &[0xff, 0xfe, 0, 3, 1], &good[2..]].concat()).is_err());
        assert!(size(&[&good[..13], &[0xff, 0xd9]].concat()).is_err());
    }
}
