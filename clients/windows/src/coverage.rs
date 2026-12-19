// Video ownership uses a row-major bitmap with no per-row padding.
pub struct Tiles<'a> {
    width: usize,
    height: usize,
    cols: usize,
    rows: usize,
    map: &'a [u8],
}

impl<'a> Tiles<'a> {
    pub fn new(width: usize, height: usize, map: &'a [u8]) -> Option<Self> {
        let (cols, rows) = (width.div_ceil(64), height.div_ceil(64));
        (map.len() == (cols * rows).div_ceil(8)).then_some(Self { width, height, cols, rows, map })
    }
    fn selected(&self, i: usize) -> bool {
        self.map[i / 8] & (1 << (i % 8)) != 0
    }
    pub fn full(&self) -> bool {
        (0..self.cols * self.rows).all(|i| self.selected(i))
    }
    pub fn spans(&self, mut emit: impl FnMut(u32, u32, u32, u32)) {
        for row in 0..self.rows {
            let mut col = 0;
            while col < self.cols {
                if !self.selected(row * self.cols + col) {
                    col += 1;
                    continue;
                }
                let left = col * 64;
                while col < self.cols && self.selected(row * self.cols + col) {
                    col += 1;
                }
                let right = (col * 64).min(self.width);
                emit(
                    left as _,
                    (row * 64) as _,
                    (right - left) as _,
                    (self.height - row * 64).min(64) as _,
                );
            }
        }
    }
}

#[test]
fn partial_rows_preserve_old_pixels_and_clip_edge_tiles() {
    assert!(Tiles::new(130, 65, &[]).is_none());
    assert!(Tiles::new(130, 65, &[0b111111]).unwrap().full());
    let t = Tiles::new(130, 65, &[0b101011]).unwrap();
    assert!(!t.full());
    let mut boxes = vec![];
    t.spans(|x, y, w, h| boxes.push((x, y, w, h)));
    assert_eq!(boxes, [(0, 0, 128, 64), (0, 64, 64, 1), (128, 64, 2, 1)]);
    let mut area = 0;
    Tiles::new(3440, 1440, &[255; 156]).unwrap().spans(|_, _, w, h| area += w * h);
    assert_eq!(area, 3440 * 1440);
}
