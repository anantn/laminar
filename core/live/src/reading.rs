//! Independent evidence for readable text during a partial repaint.
//! A content stamp always refers to the source, never to the preview.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Reading {
    pub(super) x: u32,
    pub(super) y: u32,
    pub crc: u32,
}

impl Reading {
    pub fn region(self, w: u32, h: u32) -> Rect {
        Rect { x: self.x, y: self.y, width: w.min(256), height: h.min(128) }
    }

    pub fn at((x, y): (f32, f32), w: u32, h: u32) -> Self {
        // Align to the nearest tile boundary. A partial right or bottom
        // tile must not move the focus point outside the rectangle.
        let start = |pos: f32, n: u32, size: u32| {
            let point = (pos.clamp(0., 1.) * n as f32) as u32;
            ((point + 32).saturating_sub(size / 2) / 64 * 64).min(n.saturating_sub(size))
        };
        Self { x: start(x, w, 256), y: start(y, h, 128), crc: 0 }
    }

    pub fn measure(
        mut self,
        w: u32,
        h: u32,
        pixels: &[u8],
        video: Option<(&[u8], u32)>,
    ) -> Option<Self> {
        let r = self.region(w, h);
        if r.x > w - r.width || r.y > h - r.height {
            return None;
        }
        let mut hash = crc32fast::Hasher::new();
        let mut edges = 0;
        for y in r.y..r.y + r.height {
            let a = (y as usize * w as usize + r.x as usize) * 4;
            let b = a + r.width as usize * 4;
            if video.is_some_and(|(p, stride)| {
                let divisor = if stride == w { 1 } else { 2 };
                let row = y / divisor * stride;
                let start = (row + r.x / divisor) as usize * 4;
                let end = (row + (r.x + r.width).div_ceil(divisor)) as usize * 4;
                p[start..end].iter().any(|v| *v != 0)
            }) {
                return None;
            }
            hash.update(&pixels[a..b]);
            // A blank background is easy to reproduce but supplies no
            // evidence of legible type. Require repeated contrast edges.
            edges += pixels[a..b]
                .as_chunks::<4>()
                .0
                .windows(2)
                .filter(|pair| pair[0][1].abs_diff(pair[1][1]) >= 32)
                .count();
        }
        self.crc = hash.finalize();
        (edges >= 64).then_some(self)
    }
}

#[test]
fn excludes_flat_missing_and_overlaid_text() {
    let mut pixels = vec![0; 512 * 256 * 4];
    let r = Reading::at((1., 1.), 512, 256);
    assert_eq!((r.x, r.y), (256, 128));
    assert!(r.measure(512, 256, &pixels, None).is_none());
    for i in (pixels.len() - 512..pixels.len()).step_by(8) {
        pixels[i + 1] = 255;
    }
    let s = r.measure(512, 256, &pixels, None).unwrap();
    assert!(s.measure(512, 256, &pixels, Some((&pixels, 512))).is_none());
    let mut movie = vec![0; 256 * 128 * 4];
    movie[3] = 255;
    assert!(s.measure(512, 256, &pixels, Some((&movie, 256))).is_some());
    movie[256 * 128 * 4 - 1] = 255;
    assert!(s.measure(512, 256, &pixels, Some((&movie, 256))).is_none());
    assert!(s.measure(256, 256, &pixels, None).is_none());
    pixels[512 * 256 * 4 - 1] = 1;
    assert_ne!(s.measure(512, 256, &pixels, None).unwrap().crc, s.crc);
}
