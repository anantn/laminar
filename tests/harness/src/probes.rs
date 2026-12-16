use laminar_laminar::api::*;
/// Presentation shared by packet probes and the null engine.
pub struct Black(bool);
impl Endpoint for Black {
    fn resize(&mut self, _: u64, _: u32, _: u32, _: u64, _: &mut Costs) -> Result<()> {
        self.0 = false;
        Ok(())
    }
}
impl Receiver for Black {
    fn create(_: Stream, _: &mut Costs) -> Result<Self> {
        Ok(Self(false))
    }
    fn present(&mut self, _: u64, out: &mut [u8], _: usize, _: &mut Costs) -> Result<Option<u32>> {
        if self.0 {
            return Ok(None);
        }
        for p in out.as_chunks_mut::<4>().0 {
            p.copy_from_slice(&[0, 0, 0, 255]);
        }
        self.0 = true;
        Ok(Some(SRGB))
    }
}

/// Params are ASCII "payload_bytes,interval_ns". First packet at t=0.
pub struct Probe {
    size: usize,
    interval: u64,
    next: u64,
    total: u64,
}
impl Sender for Probe {
    fn create(params: &[u8], _: &mut Costs) -> Result<Self> {
        let spec = if params.is_empty() {
            "1200,40000"
        } else {
            std::str::from_utf8(params).map_err(|_| -1)?
        };
        let (size, interval) = spec.split_once(',').ok_or(-1)?;
        let size = size.parse().map_err(|_| -1)?;
        let interval = interval.parse().map_err(|_| -1)?;
        if !(1..=MAX).contains(&size) || interval == 0 {
            return Err(-1);
        }
        Ok(Self {
            size,
            interval,
            next: 0,
            total: 0,
        })
    }
    fn frame(&mut self, _: u64, _: Capture<'_>, _: &mut Costs) -> Result<()> {
        Ok(())
    }
}
impl Endpoint for Probe {
    fn poll(&mut self, t: u64, buf: &mut [u8], _: &mut Costs) -> Result<usize> {
        if t < self.next {
            return Ok(0);
        }
        buf[..self.size].fill(0);
        self.next = self.next.saturating_add(self.interval);
        self.total += self.size as u64;
        Ok(self.size)
    }
    fn next_wakeup(&self, _: &mut Costs) -> u64 {
        self.next
    }
    fn stats(&self, _: &mut Costs) -> Stats {
        Stats {
            other: self.total,
            ..Stats::default()
        }
    }
    fn resize(&mut self, _: u64, _: u32, _: u32, _: u64, _: &mut Costs) -> Result<()> {
        Ok(())
    }
}

pub struct Null;
impl Endpoint for Null {
    fn resize(&mut self, _: u64, _: u32, _: u32, _: u64, _: &mut Costs) -> Result<()> {
        Ok(())
    }
}
impl Sender for Null {
    fn create(_: &[u8], _: &mut Costs) -> Result<Self> {
        Ok(Self)
    }
    fn frame(&mut self, _: u64, _: Capture<'_>, _: &mut Costs) -> Result<()> {
        Ok(())
    }
}

pub struct Liar {
    mode: Vec<u8>,
    sent: bool,
}
impl Sender for Liar {
    fn create(p: &[u8], _: &mut Costs) -> Result<Self> {
        Ok(Self {
            mode: p.to_vec(),
            sent: false,
        })
    }
    fn frame(&mut self, _: u64, _: Capture<'_>, _: &mut Costs) -> Result<()> {
        Ok(())
    }
}
impl Endpoint for Liar {
    fn poll(&mut self, _: u64, b: &mut [u8], _: &mut Costs) -> Result<usize> {
        if self.sent || self.mode == b"livelock" {
            return Ok(0);
        }
        self.sent = true;
        b[0] = 1;
        Ok(if self.mode == b"oversize" { MAX + 1 } else { 1 })
    }
    fn next_wakeup(&self, _: &mut Costs) -> u64 {
        if self.sent { NONE } else { 0 }
    }
    // Deliberately leaves stats at zero.
}
