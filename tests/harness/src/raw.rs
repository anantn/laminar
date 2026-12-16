//! Simple ordered dirty tiles. Each chunk carries the first sequence number
//! of its tile implicitly (seq - index). NACK the first gap until filled.
use laminar_laminar::api::*;
use std::collections::{BTreeMap, VecDeque};
const HEADER: usize = 28;
const CHUNK: usize = MAX - HEADER;
const RETRY: u64 = 100_000_000;
fn word(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i * 4..][..4].try_into().unwrap())
}
#[derive(Default)]
pub struct Tx {
    next: u32,
    queue: VecDeque<(Vec<u8>, bool)>,
    history: BTreeMap<u32, Vec<u8>>,
    stats: Stats,
}
impl Sender for Tx {
    fn create(_: &[u8], _: &mut Costs) -> Result<Self> {
        Ok(Self::default())
    }
    fn frame(&mut self, _: u64, f: Capture<'_>, cost: &mut Costs) -> Result<()> {
        let mut area = 0;
        for r in f.dirty {
            for y in (r.y..r.y + r.height).step_by(64) {
                for x in (r.x..r.x + r.width).step_by(64) {
                    let w = (r.x + r.width - x).min(64);
                    let h = (r.y + r.height - y).min(64);
                    area += u64::from(w * h);
                    let mut tile = Vec::with_capacity((w * h * 4) as usize);
                    for row in y..y + h {
                        let start = row as usize * f.info.stride + x as usize * 4;
                        tile.extend_from_slice(&f.pixels[start..start + w as usize * 4]);
                    }
                    let data = zstd::bulk::compress(&tile, 1).map_err(|_| -2)?;
                    let count = data.len().div_ceil(CHUNK) as u32;
                    for (i, chunk) in data.chunks(CHUNK).enumerate() {
                        let mut packet = Vec::with_capacity(HEADER + chunk.len());
                        for v in [self.next, i as u32, count, x, y, w, h] {
                            packet.extend(v.to_le_bytes());
                        }
                        packet.extend(chunk);
                        self.queue.push_back((packet, false));
                        self.next += 1;
                    }
                }
            }
        }
        cost.add(1, area);
        Ok(())
    }
}
impl Endpoint for Tx {
    fn packet(&mut self, _: u64, b: &[u8], _: u8, _: &mut Costs) -> Result<()> {
        if b.len() != 4 {
            return Err(-1);
        }
        if let Some(p) = self.history.get(&word(b, 0)) {
            self.queue.push_front((p.clone(), true));
        }
        Ok(())
    }
    fn poll(&mut self, _: u64, out: &mut [u8], _: &mut Costs) -> Result<usize> {
        let Some((p, retry)) = self.queue.pop_front() else {
            return Ok(0);
        };
        let n = p.len();
        out[..n].copy_from_slice(&p);
        if retry {
            self.stats.retransmit += n as u64
        } else {
            self.stats.tiles += n as u64;
            self.history.insert(word(&p, 0), p);
            if self.history.len() > 8192 {
                self.history.pop_first();
            }
        }
        Ok(n)
    }
    fn stats(&self, _: &mut Costs) -> Stats {
        self.stats
    }
    fn resize(&mut self, _: u64, _: u32, _: u32, _: u64, _: &mut Costs) -> Result<()> {
        self.history.clear();
        self.queue.clear();
        self.next = 0;
        Ok(())
    }
}
pub struct Rx {
    width: u32,
    height: u32,
    canvas: Vec<u8>,
    changed: bool,
    pending: BTreeMap<u32, Vec<u8>>,
    next: u32,
    until: u32,
    retry: u64,
    tile: Vec<u8>,
    stats: Stats,
}
impl Receiver for Rx {
    fn create(s: Stream, _: &mut Costs) -> Result<Self> {
        Ok(Self {
            width: s.width,
            height: s.height,
            canvas: vec![0; (s.width * s.height * 4) as usize],
            changed: false,
            pending: BTreeMap::new(),
            next: 0,
            until: 0,
            retry: NONE,
            tile: Vec::new(),
            stats: Stats::default(),
        })
    }
    fn present(
        &mut self,
        _: u64,
        out: &mut [u8],
        stride: usize,
        _: &mut Costs,
    ) -> Result<Option<u32>> {
        if !self.changed {
            return Ok(None);
        }
        for (row, src) in self
            .canvas
            .chunks_exact(self.width as usize * 4)
            .enumerate()
        {
            out[row * stride..][..src.len()].copy_from_slice(src);
        }
        self.changed = false;
        Ok(Some(SRGB))
    }
}
impl Endpoint for Rx {
    fn resize(&mut self, _: u64, width: u32, height: u32, _: u64, c: &mut Costs) -> Result<()> {
        let stats = self.stats;
        *self = Self::create(
            Stream {
                width,
                height,
                surface_id: 0,
            },
            c,
        )?;
        self.stats = stats;
        Ok(())
    }
    fn packet(&mut self, t: u64, b: &[u8], _: u8, cost: &mut Costs) -> Result<()> {
        if b.len() <= HEADER {
            return Err(-1);
        }
        let seq = word(b, 0);
        if seq < self.next {
            return Ok(());
        }
        let end = seq
            .checked_sub(word(b, 1))
            .and_then(|n| n.checked_add(word(b, 2)))
            .ok_or(-1)?;
        if end <= seq {
            return Err(-1);
        }
        self.until = self.until.max(end);
        if seq - self.next < 8192 {
            self.pending.insert(seq, b.to_vec());
        }
        let before = self.next;
        let mut area = 0;
        while let Some(p) = self.pending.remove(&self.next) {
            self.next += 1;
            self.tile.extend_from_slice(&p[HEADER..]);
            if word(&p, 1) + 1 != word(&p, 2) {
                continue;
            }
            let [x, y, w, h] = [3, 4, 5, 6].map(|i| word(&p, i));
            if !(1..=64).contains(&w)
                || !(1..=64).contains(&h)
                || x.saturating_add(w) > self.width
                || y.saturating_add(h) > self.height
            {
                return Err(-1);
            }
            let n = (w * h * 4) as usize;
            let raw = zstd::bulk::decompress(&self.tile, n).map_err(|_| -2)?;
            if raw.len() != n {
                return Err(-2);
            }
            self.tile.clear();
            for (row, src) in raw.chunks_exact(w as usize * 4).enumerate() {
                let at = (((y + row as u32) * self.width + x) * 4) as usize;
                self.canvas[at..at + src.len()].copy_from_slice(src);
            }
            area += u64::from(w * h);
            self.changed = true;
        }
        if area > 0 {
            cost.add(2, area)
        }
        // Allow adjacent chunks to arrive before asking for a missing tail.
        if self.next == self.until {
            self.retry = NONE
        } else if self.next != before || self.retry == NONE {
            self.retry = t + 10_000_000
        }
        Ok(())
    }
    fn next_wakeup(&self, _: &mut Costs) -> u64 {
        self.retry
    }
    fn poll(&mut self, t: u64, out: &mut [u8], _: &mut Costs) -> Result<usize> {
        if t < self.retry {
            return Ok(0);
        }
        out[..4].copy_from_slice(&self.next.to_le_bytes());
        self.stats.feedback += 4;
        self.retry = t + RETRY;
        Ok(4)
    }
    fn stats(&self, _: &mut Costs) -> Stats {
        self.stats
    }
}

#[test]
fn chunk_reassembly() {
    // One incompressible 64x64 tile at 0 ns. Feed fragments in reverse
    // order, duplicate one and repair a hole at the 10 ms NACK deadline.
    let mut state = 5u32;
    let pixels: Vec<_> = (0..64 * 64 * 4)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    let dirty = [Rect {
        x: 0,
        y: 0,
        width: 64,
        height: 64,
    }];
    let info = Frame {
        width: 64,
        height: 64,
        stride: 256,
        format: BGRA8,
        colour: SRGB,
        cursor: Cursor::default(),
        capture_ns: 0,
    };
    let mut c = Costs::default();
    let mut tx = Tx::default();
    tx.frame(
        0,
        Capture {
            info: &info,
            pixels: &pixels,
            dirty: &dirty,
        },
        &mut c,
    )
    .unwrap();
    let mut rx = Rx::create(
        Stream {
            width: 64,
            height: 64,
            surface_id: 1,
        },
        &mut c,
    )
    .unwrap();
    let mut fragments = Vec::new();
    let mut buf = [0; MAX];
    loop {
        let n = tx.poll(0, &mut buf, &mut c).unwrap();
        if n == 0 {
            break;
        }
        fragments.push(buf[..n].to_vec());
    }
    assert!(fragments.len() > 10);
    for (i, p) in fragments.iter().enumerate().rev() {
        if i != 3 {
            rx.packet(0, p, 0, &mut c).unwrap();
        }
    }
    rx.packet(0, &fragments[0], 0, &mut c).unwrap();
    let mut out = vec![0; pixels.len()];
    assert_eq!(rx.present(0, &mut out, 256, &mut c).unwrap(), None);
    let now = 10_000_000;
    assert_eq!(rx.poll(now, &mut buf, &mut c).unwrap(), 4);
    assert_eq!(word(&buf, 0), 3);
    tx.packet(now, &buf[..4], 0, &mut c).unwrap();
    let n = tx.poll(now, &mut buf, &mut c).unwrap();
    assert_eq!(&buf[..n], fragments[3]);
    rx.packet(now, &buf[..n], 0, &mut c).unwrap();
    assert_eq!(rx.present(now, &mut out, 256, &mut c).unwrap(), Some(SRGB));
    assert_eq!(out, pixels);
}
