//! Raw transport with deliberately impaired presentation for calibration.
use crate::raw::{Rx, Tx};
use laminar_laminar::api::{self, Capture, Costs, Endpoint, Result, Stats, Stream};
use std::collections::VecDeque;

pub const DELAY: u8 = 1;
pub const FPS5: u8 = 2;
pub const FREEZE: u8 = 3;
pub const BLUR: u8 = 4;
pub const CHROMA: u8 = 5;
const MS: u64 = 1_000_000;

pub struct Sender<const MODE: u8> {
    raw: Tx,
    setting: u64,
    header: bool,
    extra: u64,
}
impl<const MODE: u8> api::Sender for Sender<MODE> {
    fn create(params: &[u8], cost: &mut Costs) -> Result<Self> {
        let setting = if params.is_empty() {
            300
        } else {
            std::str::from_utf8(params)
                .map_err(|_| -1)?
                .parse::<u64>()
                .map_err(|_| -1)?
        };
        Ok(Self {
            raw: Tx::create(&[], cost)?,
            setting: setting.checked_mul(MS).ok_or(-1)?,
            header: MODE == DELAY,
            extra: 0,
        })
    }
    fn frame(&mut self, t: u64, f: Capture<'_>, c: &mut Costs) -> Result<()> {
        if MODE == FREEZE && f.info.capture_ns >= self.setting {
            return Ok(());
        }
        self.raw.frame(t, f, c)
    }
}
impl<const MODE: u8> Endpoint for Sender<MODE> {
    fn packet(&mut self, t: u64, p: &[u8], e: u8, c: &mut Costs) -> Result<()> {
        self.raw.packet(t, p, e, c)
    }
    fn poll(&mut self, t: u64, out: &mut [u8], c: &mut Costs) -> Result<usize> {
        if self.header {
            self.header = false;
            out[..8].copy_from_slice(&self.setting.to_le_bytes());
            self.extra += 8;
            return Ok(8);
        }
        self.raw.poll(t, out, c)
    }
    fn resize(&mut self, t: u64, w: u32, h: u32, e: u64, c: &mut Costs) -> Result<()> {
        self.header = MODE == DELAY;
        self.raw.resize(t, w, h, e, c)
    }
    fn stats(&self, c: &mut Costs) -> Stats {
        let mut s = self.raw.stats(c);
        s.other += self.extra;
        s
    }
}

pub struct Receiver<const MODE: u8> {
    raw: Rx,
    delay: u64,
    next: u64,
    queue: VecDeque<(u64, Vec<u8>)>,
    width: usize,
}
impl<const MODE: u8> Endpoint for Receiver<MODE> {
    fn packet(&mut self, t: u64, p: &[u8], e: u8, c: &mut Costs) -> Result<()> {
        if MODE == DELAY && p.len() == 8 {
            self.delay = u64::from_le_bytes(p.try_into().unwrap());
            return Ok(());
        }
        self.raw.packet(t, p, e, c)
    }
    fn poll(&mut self, t: u64, out: &mut [u8], c: &mut Costs) -> Result<usize> {
        self.raw.poll(t, out, c)
    }
    fn next_wakeup(&self, c: &mut Costs) -> u64 {
        self.raw.next_wakeup(c)
    }
    fn stats(&self, c: &mut Costs) -> Stats {
        self.raw.stats(c)
    }
    fn resize(&mut self, t: u64, w: u32, h: u32, e: u64, c: &mut Costs) -> Result<()> {
        self.queue.clear();
        self.width = w as usize;
        self.raw.resize(t, w, h, e, c)
    }
}
impl<const MODE: u8> api::Receiver for Receiver<MODE> {
    fn create(stream: Stream, c: &mut Costs) -> Result<Self> {
        Ok(Self {
            raw: Rx::create(stream, c)?,
            delay: 300 * MS,
            next: 0,
            queue: VecDeque::new(),
            width: stream.width as usize,
        })
    }
    fn present(
        &mut self,
        t: u64,
        out: &mut [u8],
        stride: usize,
        c: &mut Costs,
    ) -> Result<Option<u32>> {
        if MODE == FPS5 && t < self.next {
            return Ok(None);
        }
        let updated = self.raw.present(t, out, stride, c)?;
        if MODE == DELAY {
            if updated.is_some() {
                self.queue
                    .push_back((t.saturating_add(self.delay), out.to_vec()));
            }
            let mut result = None;
            while self.queue.front().is_some_and(|(due, _)| *due <= t) {
                out.copy_from_slice(&self.queue.pop_front().unwrap().1);
                result = Some(api::SRGB);
            }
            return Ok(result);
        }
        if updated.is_some() {
            match MODE {
                FPS5 => self.next = t + 200 * MS,
                BLUR => blur(out, stride, self.width),
                CHROMA => subsample(out, stride, self.width),
                _ => {}
            }
        }
        Ok(updated)
    }
}

fn blur(out: &mut [u8], stride: usize, w: usize) {
    let src = out.to_vec();
    let h = src.len() / stride;
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u32; 3];
            let mut n = 0;
            for j in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for i in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    for c in 0..3 {
                        sum[c] += src[j * stride + i * 4 + c] as u32;
                    }
                    n += 1;
                }
            }
            for c in 0..3 {
                out[y * stride + x * 4 + c] = (sum[c] / n) as u8;
            }
        }
    }
}
// Keep full-resolution BT.709 luma, average colour differences per 2x2 block.
fn subsample(out: &mut [u8], stride: usize, w: usize) {
    let h = out.len() / stride;
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            let mut luma = [0; 4];
            let mut pos = [0; 4];
            let mut chroma = [0; 3];
            let mut n = 0;
            for j in y..(y + 2).min(h) {
                for i in x..(x + 2).min(w) {
                    let p = j * stride + i * 4;
                    pos[n] = p;
                    let l =
                        722 * out[p] as i32 + 7152 * out[p + 1] as i32 + 2126 * out[p + 2] as i32;
                    luma[n] = l;
                    for c in 0..3 {
                        chroma[c] += 10000 * out[p + c] as i32 - l;
                    }
                    n += 1;
                }
            }
            for i in 0..n {
                for c in 0..3 {
                    out[pos[i] + c] =
                        ((luma[i] + chroma[c] / n as i32 + 5000) / 10000).clamp(0, 255) as u8;
                }
            }
        }
    }
}
