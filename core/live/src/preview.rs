//! An independent thumbnail fits in one protected media packet. The preview
//! never participates in prediction or earns exactness credit.
use super::Stamp;
use anyhow::{Result, ensure};
const MAGIC: &[u8] = b"LM-preview-1";
pub struct Preview {
    pub stamp: Stamp,
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}
impl Preview {
    pub fn encode(p: &[u8], w: usize, h: usize, stamp: Stamp) -> Result<Vec<u8>> {
        let mut packet = MAGIC.to_vec();
        packet.extend(stamp.id.to_le_bytes());
        packet.extend(stamp.capture.to_le_bytes());
        packet.extend(stamp.scene.to_le_bytes());
        for edge in [320, 224, 160, 112, 80, 56, 32] {
            let a = (edge * w / w.max(h)).max(1);
            let b = (edge * h / w.max(h)).max(1);
            let mut pixels = Vec::with_capacity(a * b);
            for y in 0..b {
                for x in 0..a {
                    let mut sum = [0u32; 3];
                    for j in 0..3 {
                        for i in 0..3 {
                            let row = (6 * y + 2 * j + 1) * h / (6 * b);
                            let col = (6 * x + 2 * i + 1) * w / (6 * a);
                            for c in 0..3 {
                                sum[c] += p[4 * (row * w + col) + c] as u32;
                            }
                        }
                    }
                    pixels.push(((sum[0] / 576) << 6 | (sum[1] / 288) << 3 | (sum[2] / 288)) as u8);
                }
            }
            let data = zstd::bulk::compress(&pixels, 1)?;
            if packet.len() + 4 + data.len() <= 1120 {
                packet.extend((a as u16).to_le_bytes());
                packet.extend((b as u16).to_le_bytes());
                packet.extend(data);
                return Ok(packet);
            }
        }
        anyhow::bail!("preview too large")
    }
    pub fn read(data: &[u8]) -> Result<Option<Self>> {
        let Some(b) = data.strip_prefix(MAGIC) else {
            return Ok(None);
        };
        ensure!(b.len() > 24);
        let stamp = Stamp {
            id: u64::from_le_bytes(b[..8].try_into()?),
            capture: u64::from_le_bytes(b[8..16].try_into()?),
            scene: u32::from_le_bytes(b[16..20].try_into()?),
            ..Stamp::default()
        };
        let width = u16::from_le_bytes(b[20..22].try_into()?) as usize;
        let height = u16::from_le_bytes(b[22..24].try_into()?) as usize;
        ensure!((1..=320).contains(&width) && (1..=320).contains(&height));
        let pixels = zstd::bulk::decompress(&b[24..], width * height)?;
        ensure!(pixels.len() == width * height);
        Ok(Some(Self { stamp, width, height, pixels }))
    }
    pub fn paint(&self, out: &mut [u8], w: usize, h: usize) {
        for (y, row) in out.chunks_exact_mut(w * 4).enumerate() {
            let index = y * self.height / h * self.width;
            for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let c = self.pixels[index + x * self.width / w];
                p.copy_from_slice(&[(c >> 6) * 85, ((c >> 3) & 7) * 36, (c & 7) * 36, 255]);
            }
        }
    }
}
#[test]
fn bounded_and_independent() -> Result<()> {
    let mut p = vec![0; 421 * 240 * 4];
    p[..421 * 120 * 4].fill(255);
    let packet = Preview::encode(&p, 421, 240, Stamp { id: 7, ..Stamp::default() })?;
    assert!(packet.len() <= 1120);
    assert!(Preview::read(&packet[..30]).is_err());
    let decoded = Preview::read(&packet)?.unwrap();
    assert_eq!(decoded.stamp.id, 7);
    decoded.paint(&mut p, 421, 240);
    assert_eq!(&p[..4], &[255, 252, 252, 255]);
    assert_eq!(&p[p.len() - 4..], &[0, 0, 0, 255]);
    Ok(())
}
