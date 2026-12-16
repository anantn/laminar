//! All costs include the mode byte, palette and reference version.
use crate::api::Result;
use crate::canvas::{take, word};

const SOLID: u8 = 0;
const RAW: u8 = 1;
const INDEXED: u8 = 2;
const XOR: u8 = 3;
const DICT: u8 = 4;
use zstd::dict::{DecoderDictionary, EncoderDictionary};
pub fn independent(payload: &[u8]) -> bool {
    matches!(payload.first(), Some(&SOLID | &INDEXED | &RAW))
}
pub struct Dictionary {
    encoder: EncoderDictionary<'static>,
    decoder: DecoderDictionary<'static>,
}
impl Dictionary {
    pub fn train(g: crate::canvas::Grid, pixels: &[u8]) -> Option<Self> {
        let samples: Vec<_> = (0..g.len().min(256))
            .map(|i| g.read(pixels, i))
            .filter(|v| !v.as_chunks::<4>().0.iter().all(|p| *p == v[..4]))
            .collect();
        if samples.len() < 16 {
            return None;
        }
        let bytes = zstd::dict::from_samples(&samples, 16384).ok()?;
        Some(Self {
            encoder: EncoderDictionary::copy(&bytes, 1),
            decoder: DecoderDictionary::copy(&bytes),
        })
    }
}

fn palette(tile: &[u8]) -> Option<Vec<u8>> {
    // Linear probing in a small table avoids allocating a map per tile.
    let mut slots = [0u16; 512];
    let mut colors = Vec::new();
    let mut indices = Vec::with_capacity(tile.len() / 4);
    for px in tile.as_chunks::<4>().0 {
        let mut pos = (u32::from_le_bytes(*px).wrapping_mul(0x9e3779b1) >> 23) as usize;
        loop {
            let n = slots[pos] as usize;
            if n == 0 {
                if colors.len() == 256 {
                    return None;
                }
                indices.push(colors.len() as u8);
                colors.push(*px);
                slots[pos] = colors.len() as u16;
                break;
            }
            if colors[n - 1] == *px {
                indices.push((n - 1) as u8);
                break;
            }
            pos = (pos + 1) & 511;
        }
    }
    let mut packed = vec![(colors.len() - 1) as u8];
    packed.extend_from_slice(colors.as_flattened());
    packed.extend(indices);
    Some(packed)
}

fn candidate(
    z: &mut zstd::bulk::Compressor<'_>,
    best: &mut Vec<u8>,
    header: &[u8],
    data: &[u8],
) -> Result<()> {
    let payload = z.compress(data).map_err(|_| -2)?;
    if best.is_empty() || payload.len() + header.len() < best.len() {
        best.clear();
        best.extend(header);
        best.extend(payload);
    }
    Ok(())
}

pub fn encode(
    tile: &[u8],
    base: &[u8],
    version: u32,
    acked: u32,
    dict: Option<&Dictionary>,
) -> Result<Vec<u8>> {
    if tile.as_chunks::<4>().0.iter().all(|p| *p == tile[..4]) {
        return Ok([&[SOLID], &tile[..4]].concat());
    }
    let mut best = Vec::new();
    let mut z = zstd::bulk::Compressor::new(1).map_err(|_| -2)?;
    candidate(&mut z, &mut best, &[RAW], tile)?;
    if let Some(indexed) = palette(tile) {
        candidate(&mut z, &mut best, &[INDEXED], &indexed)?;
    }
    if version > 0 && version <= acked {
        let mut header = [XOR; 5];
        header[1..].copy_from_slice(&version.to_le_bytes());
        let delta: Vec<u8> = tile.iter().zip(base).map(|(a, b)| a ^ b).collect();
        candidate(&mut z, &mut best, &header, &delta)?;
    }
    if acked > 0
        && let Some(d) = dict
    {
        let mut z = zstd::bulk::Compressor::with_prepared_dictionary(&d.encoder).map_err(|_| -2)?;
        candidate(&mut z, &mut best, &[DICT], tile)?;
    }
    Ok(best)
}

pub fn decode(
    mut b: &[u8],
    base: &[u8],
    version: u32,
    dict: Option<&Dictionary>,
) -> Result<Vec<u8>> {
    let size = base.len();
    let mode = take(&mut b, 1)?[0];
    let result = match mode {
        SOLID if b.len() == 4 => b.repeat(size / 4),
        DICT => zstd::bulk::Decompressor::with_prepared_dictionary(&dict.ok_or(-1)?.decoder)
            .map_err(|_| -2)?
            .decompress(b, size)
            .map_err(|_| -2)?,
        RAW => zstd::bulk::decompress(b, size).map_err(|_| -2)?,
        INDEXED => {
            let packed = zstd::bulk::decompress(b, 1 + 1024 + size / 4).map_err(|_| -2)?;
            let mut p = packed.as_slice();
            let count = 1 + take(&mut p, 1)?[0] as usize;
            let colors = take(&mut p, count * 4)?.as_chunks::<4>().0;
            let mut raw = Vec::with_capacity(size);
            for index in p {
                raw.extend(colors.get(*index as usize).ok_or(-1)?);
            }
            raw
        }
        XOR if version != 0 && word(&mut b)? == version => {
            let mut delta = zstd::bulk::decompress(b, size).map_err(|_| -2)?;
            for (x, y) in delta.iter_mut().zip(base) {
                *x ^= y;
            }
            delta
        }
        _ => return Err(-1),
    };
    if result.len() != size {
        return Err(-1);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn noise(n: usize) -> Vec<u8> {
        let mut x = 12345u32;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect()
    }
    #[test]
    fn lossless_modes() {
        let random = noise(16384);
        let mut indexed = Vec::new();
        for &x in &random[..4096] {
            indexed.extend([x % 16, 255, 2, 3]);
        }
        let blank = vec![0; 16384];
        for (tile, expected) in [
            ([4, 7, 1, 3].repeat(4096), SOLID),
            (indexed, INDEXED),
            (random, RAW),
        ] {
            let data = encode(&tile, &blank, 0, 0, None).unwrap();
            assert_eq!(data[0], expected);
            assert_eq!(decode(&data, &blank, 0, None).unwrap(), tile);
            assert!(decode(&data[..data.len() - 1], &blank, 0, None).is_err());
        }
    }
    #[test]
    fn delta_requires_ack_and_matching_version() {
        let tile = noise(16384);
        let mut base = tile.clone();
        base[93] ^= 71;
        let sent = encode(&tile, &base, 7, 6, None).unwrap();
        assert_ne!(sent[0], XOR);
        let delta = encode(&tile, &base, 7, 7, None).unwrap();
        assert_eq!(delta[0], XOR);
        assert_eq!(decode(&delta, &base, 7, None).unwrap(), tile);
        assert!(decode(&delta, &base, 6, None).is_err());
    }
}
