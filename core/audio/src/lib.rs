//! Clock-driven duplex audio. All times are local monotonic nanoseconds except
//! RTP timestamps (48 kHz, first sample). The consumer supplies the output clock.
use opus::{Application, Bitrate, Channels, Decoder, Encoder};
use std::collections::BTreeMap;

pub const RATE: u32 = 48_000;
pub const FRAME: usize = 960;
pub const BLOCK: usize = 480;
/// One voice packet at the 16 kHz recognizers want.
pub const HEARD: usize = 320;
const NS_PER_SAMPLE: f64 = 1e9 / RATE as f64;

#[derive(Clone, Copy)]
pub enum Format {
    Voice,
    Stereo,
}
impl Format {
    pub fn channels(self) -> usize {
        match self {
            Self::Voice => 1,
            Self::Stereo => 2,
        }
    }
    fn opus(self) -> Channels {
        match self {
            Self::Voice => Channels::Mono,
            Self::Stereo => Channels::Stereo,
        }
    }
}

pub struct Capture {
    encoder: Encoder,
    samples: Vec<f32>,
    size: usize,
    timestamp: u32,
}

impl Capture {
    pub fn new(format: Format) -> opus::Result<Self> {
        let (mode, rate) = match format {
            Format::Voice => (Application::Voip, 24_000),
            Format::Stereo => (Application::Audio, 80_000),
        };
        let mut encoder = Encoder::new(RATE, format.opus(), mode)?;
        encoder.set_bitrate(Bitrate::Bits(rate))?;
        let size = FRAME * format.channels();
        Ok(Self {
            encoder,
            samples: Vec::with_capacity(size),
            size,
            timestamp: 0,
        })
    }
    pub fn lookahead(&mut self) -> opus::Result<i32> {
        self.encoder.get_lookahead()
    }
    pub fn restart(&mut self, timestamp: u32) -> opus::Result<()> {
        self.samples.clear();
        self.timestamp = timestamp;
        self.encoder.reset_state()
    }
    /// Accept arbitrary interleaved chunks. Emit exactly 20 ms per packet.
    pub fn push(
        &mut self,
        mut input: &[f32],
        mut emit: impl FnMut(u32, &[u8]),
    ) -> opus::Result<()> {
        let mut buf = [0; 1200];
        while !input.is_empty() {
            let n = input.len().min(self.size - self.samples.len());
            self.samples.extend_from_slice(&input[..n]);
            input = &input[n..];
            if self.samples.len() == self.size {
                let count = self.encoder.encode_float(&self.samples, &mut buf)?;
                emit(self.timestamp, &buf[..count]);
                self.timestamp = self.timestamp.wrapping_add(FRAME as u32);
                self.samples.clear();
            }
        }
        Ok(())
    }
}

/// Voice for a speech recognizer. Every packet arrives, in order.
pub struct Ear(Decoder);
impl Ear {
    pub fn new() -> opus::Result<Self> {
        Ok(Self(Decoder::new(16_000, Channels::Mono)?))
    }
    pub fn hear(&mut self, packet: &[u8]) -> Option<[f32; HEARD]> {
        let mut pcm = [0.; HEARD];
        (!packet.is_empty() && self.0.decode_float(packet, &mut pcm, false).ok()? == HEARD)
            .then_some(pcm)
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub decoded: u64,
    pub concealed: u64,
    pub underruns: u64,
    pub late: u64,
}
pub struct Playout {
    decoder: Decoder,
    channels: usize,
    queue: BTreeMap<i64, Vec<u8>>,
    latest: Option<(i64, u64)>,
    start: u64,
    next: i64,
    // Fractional position within the decoded frame.
    position: f64,
    pcm: Vec<f32>,
    last_render: Option<u64>,
    jitter: f64,
    target: f64,
    minimum: f64,
    integral: f64,
    smoothed: f64,
    ratio: f64,
    missing: usize,
    pub stats: Stats,
}
impl Playout {
    pub fn new(format: Format) -> opus::Result<Self> {
        Ok(Self {
            decoder: Decoder::new(RATE, format.opus())?,
            channels: format.channels(),
            queue: BTreeMap::new(),
            latest: None,
            start: 0,
            next: 0,
            position: FRAME as f64,
            pcm: vec![0.; FRAME * format.channels()],
            last_render: None,
            jitter: 0.,
            target: 720.,
            minimum: 720.,
            integral: 0.,
            smoothed: 0.,
            ratio: 1.,
            missing: 0,
            stats: Stats::default(),
        })
    }
    /// Allow one packet plus two callback periods for bursts from a
    /// synchronous game encoder and the sink's own queue. Audio only.
    pub fn stereo(game: bool) -> opus::Result<Self> {
        let mut p = Self::new(Format::Stereo)?;
        if game {
            p.minimum = (FRAME + 2 * BLOCK) as f64;
            p.target = p.minimum;
        }
        Ok(p)
    }
    pub fn receive(&mut self, now: u64, timestamp: u32, data: &[u8]) {
        if data.is_empty() || data.len() > 1200 {
            return;
        }
        // Extend the timestamp around the latest received sample, including
        // wrap and reordering. Discard packets outside the playout window.
        let mut t = timestamp as i64;
        if let Some((prev, arrival)) = self.latest {
            let delta = timestamp.wrapping_sub(prev as u32) as i32 as i64;
            t = prev + delta;
            if delta <= 0 && (delta < -12 * FRAME as i64 || delta % FRAME as i64 != 0) {
                return;
            }
            // A large path-delay increase can put every new packet behind
            // the deadline. Re-prime after exhausted PLC instead of waiting
            // seconds for the bounded drift controller to catch up.
            if (self.missing > 2 && delta > 0 && t < self.next)
                || delta > 12 * FRAME as i64
                || delta % FRAME as i64 != 0
                || now.saturating_sub(arrival) > 250_000_000
                || t > self.next + 12 * FRAME as i64
            {
                self.latest = None;
            } else if delta > 0 {
                let elapsed = now.saturating_sub(arrival) as f64 / NS_PER_SAMPLE;
                self.jitter += ((elapsed - delta as f64).abs() - self.jitter) / 16.;
                // Grow quickly on variable transit time, release slowly.
                self.target = (self.minimum + 4. * self.jitter)
                    .clamp((self.target * 0.995).max(self.minimum), 3840.);
                if let Some(last) = self.last_render {
                    // At arrival, t should be target samples ahead of the
                    // playhead. Interpolate between calls to avoid block bias.
                    let cursor = self.cursor() + now.saturating_sub(last) as f64 / NS_PER_SAMPLE
                        - BLOCK as f64;
                    let error =
                        ((t as f64 - cursor - self.target) / RATE as f64).clamp(-0.08, 0.08);
                    // Packet arrival jitter must not reach the playback rate: any
                    // per-packet ratio change is audible as pitch wobble (FM) on
                    // tones and piano. Low-pass the error over about a second and
                    // slew the ratio by at most 100 ppm per packet.
                    self.smoothed += (error - self.smoothed) * 0.02;
                    // The jitter target itself wanders by a few ms; ignore that.
                    let e = self.smoothed.signum() * (self.smoothed.abs() - 0.002).max(0.);
                    self.integral = (self.integral + e * 0.001).clamp(-0.002, 0.002);
                    let want = 1. + (e * 0.5 + self.integral).clamp(-0.005, 0.005);
                    self.ratio += (want - self.ratio).clamp(-1e-4, 1e-4);
                }
            }
        }
        if self.latest.is_none() {
            self.queue.clear();
            self.start = now + (self.target * NS_PER_SAMPLE) as u64;
            self.next = t;
            self.position = FRAME as f64;
            self.last_render = None;
            self.missing = 0;
            self.integral = 0.;
            self.smoothed = 0.;
            self.ratio = 1.;
            let _ = self.decoder.reset_state();
        }
        if self.latest.is_none_or(|(prev, _)| t > prev) {
            self.latest = Some((t, now));
        }
        if t < self.next {
            if self.last_render.is_none() && self.next - t <= FRAME as i64 {
                self.next = t;
            } else {
                self.stats.late += 1;
                return;
            }
        }
        self.queue.entry(t).or_insert_with(|| data.to_vec());
    }
    fn cursor(&self) -> f64 {
        self.next as f64 - FRAME as f64 + self.position
    }
    fn decode(&mut self) {
        let packet = self.queue.remove(&self.next);
        // Nothing queued at all means this packet is late, not lost: conceal in
        // place and wait for it, so the buffer grows at once instead of
        // dropping a run of late packets while the slow drift loop catches up.
        let starved = packet.is_none() && self.queue.is_empty() && self.missing < 2;
        if !starved {
            self.next += FRAME as i64;
        }
        self.position -= FRAME as f64;
        if packet.is_some_and(|p| {
            self.decoder.decode_float(&p, &mut self.pcm, false).ok() == Some(FRAME)
        }) {
            self.missing = 0;
            self.stats.decoded += 1;
        } else {
            self.missing += 1;
            if self.missing <= 2 && self.decoder.decode_float(&[], &mut self.pcm, false).is_ok() {
                self.stats.concealed += 1;
            } else {
                self.pcm.fill(0.);
                self.stats.underruns += 1;
            }
        }
    }
    /// Pull 10 ms, returning the extended first RTP sample for measurements.
    /// Pre-roll is silence. Count post-start starvation in 20 ms units.
    pub fn render(&mut self, now: u64, out: &mut [f32]) -> Option<f64> {
        assert_eq!(out.len(), BLOCK * self.channels);
        if self.latest.is_none() || now < self.start {
            out.fill(0.);
            return None;
        }
        let first = self.cursor();
        self.last_render = Some(now);
        for frame in out.chunks_exact_mut(self.channels) {
            if self.position >= FRAME as f64 {
                self.decode();
            }
            let i = self.position as usize;
            let frac = self.position.fract() as f32;
            for (ch, dst) in frame.iter_mut().enumerate() {
                let a = self.pcm[i * self.channels + ch];
                let b = self.pcm[(i + 1).min(FRAME - 1) * self.channels + ch];
                *dst = a + (b - a) * frac;
            }
            self.position += self.ratio;
        }
        Some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MS: u64 = 1_000_000;

    fn tone(i: usize) -> f32 {
        0.2 * (std::f32::consts::TAU * (i % 120) as f32 / 120.).sin()
    }

    #[test]
    fn packetization_and_stereo() -> opus::Result<()> {
        for format in [Format::Voice, Format::Stereo] {
            let mut capture = Capture::new(format)?;
            let c = format.channels();
            let mut rx = Playout::new(format)?;
            let mut packets = vec![];
            let samples: Vec<_> = (0..FRAME * 50 * c)
                .map(|i| if i % c == 0 { tone(i / c) } else { 0. })
                .collect();
            for chunk in samples.chunks(137) {
                capture.push(chunk, |t, p| packets.push((t, p.to_vec())))?;
            }
            assert_eq!(packets.len(), 50);
            let mut pcm = vec![0.; BLOCK * c];
            let mut bytes = 0;
            for (i, (ts, data)) in packets.iter().enumerate() {
                assert_eq!(*ts as usize, i * FRAME);
                bytes += data.len();
                rx.receive(i as u64 * 20 * MS, *ts, data);
                for dt in [15, 25] {
                    rx.render((i as u64 * 20 + dt) * MS, &mut pcm);
                }
            }
            if c == 1 {
                assert!((16000..34000).contains(&(bytes * 8)), "{}", bytes * 8);
            }
            assert!(pcm.iter().any(|v| v.abs() > 0.1));
            if c == 2 {
                assert!(pcm.iter().skip(1).step_by(2).all(|v| v.abs() < 0.05));
            }
        }
        Ok(())
    }

    #[test]
    fn wrap_reordering_loss_and_silence() -> opus::Result<()> {
        let mut capture = Capture::new(Format::Voice)?;
        let mut rx = Playout::new(Format::Voice)?;
        let mut pcm = [1.; BLOCK];
        assert!(rx.render(0, &mut pcm).is_none());
        assert_eq!(pcm, [0.; BLOCK]);
        capture.restart(u32::MAX - 959)?;
        let mut packets = vec![];
        capture.push(&(0..3 * FRAME).map(tone).collect::<Vec<_>>(), |t, p| {
            packets.push((t, p.to_vec()))
        })?;
        for i in [0, 2, 1, 1] {
            rx.receive(0, packets[i].0, &packets[i].1);
        }
        assert!(rx.render(10 * MS, &mut pcm).is_none());
        for i in 0..12 {
            rx.render((20 + i * 10) * MS, &mut pcm);
        }
        assert_eq!(rx.stats.decoded, 3);
        assert_eq!(rx.stats.concealed, 2);
        assert!(rx.stats.underruns >= 1);
        assert_eq!(pcm, [0.; BLOCK]);
        rx.receive(500 * MS, 48000, &packets[0].1);
        assert_eq!(
            rx.render(600 * MS, &mut pcm),
            Some((1u64 << 32) as f64 + 48000.)
        );
        Ok(())
    }

    #[test]
    fn stereo_game_absorbs_a_delayed_packet() -> opus::Result<()> {
        let mut rx = Playout::stereo(true)?;
        let mut tx = Capture::new(Format::Stereo)?;
        let mut packet = vec![];
        tx.push(&[0.; FRAME * 2], |_, p| packet.extend_from_slice(p))?;
        let mut pcm = [0.; BLOCK * 2];
        rx.receive(0, 0, &packet);
        assert!(rx.render(30 * MS, &mut pcm).is_none());
        rx.render(40 * MS, &mut pcm);
        rx.render(50 * MS, &mut pcm);
        rx.receive(55 * MS, FRAME as u32, &packet);
        rx.render(60 * MS, &mut pcm);
        assert_eq!(rx.stats.decoded, 2);
        assert_eq!(rx.stats.concealed, 0);
        assert_eq!(Playout::stereo(false)?.minimum, 720.);
        Ok(())
    }

    #[test]
    fn adaptive_and_bounded_under_clock_skew() -> opus::Result<()> {
        let mut capture = Capture::new(Format::Voice)?;
        let mut frame = vec![];
        capture.push(&[0.; FRAME], |_, p| frame.extend_from_slice(p))?;
        for step in [19_990_000, 20_010_000] {
            let mut rx = Playout::new(Format::Voice)?;
            let mut i = 0;
            let mut pcm = [0.; BLOCK];
            for t in (0..60_000 * MS).step_by(10 * MS as usize) {
                while i * step <= t {
                    rx.receive(i * step, i as u32 * FRAME as u32, &frame);
                    i += 1;
                }
                rx.render(t, &mut pcm);
            }
            assert_eq!(rx.stats.underruns + rx.stats.concealed, 0);
            assert!(
                (rx.ratio - 20_000_000. / step as f64).abs() < 0.0002,
                "{}",
                rx.ratio
            );
            let before = rx.target;
            rx.receive(i * step + 25 * MS, i as u32 * FRAME as u32, &frame);
            assert!(rx.target > before);
        }
        Ok(())
    }

    #[test]
    fn arrival_jitter_does_not_wobble_pitch() -> opus::Result<()> {
        let mut capture = Capture::new(Format::Stereo)?;
        let mut frame = vec![];
        capture.push(&[0.; FRAME * 2], |_, p| frame.extend_from_slice(p))?;
        let mut rx = Playout::stereo(true)?;
        let (mut i, mut seed, mut pcm, mut worst, mut last) = (0u64, 1u64, [0.; BLOCK * 2], 0f64, 1f64);
        for t in (0..30_000 * MS).step_by(10 * MS as usize) {
            while i * 20 * MS <= t {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let jitter = (seed >> 33) % (10 * MS); // 0-10 ms late
                rx.receive(i * 20 * MS + jitter, (i as usize * FRAME) as u32, &frame);
                i += 1;
            }
            rx.render(t, &mut pcm);
            if t > 10_000 * MS {
                worst = worst.max((rx.ratio - last).abs());
            }
            last = rx.ratio;
        }
        // The old per-packet controller stepped by about 0.2% per packet here,
        // heard as warble on held notes. Allow only slow drift.
        assert!(worst < 0.0002, "{worst}");
        assert_eq!((rx.stats.underruns, rx.stats.concealed, rx.stats.late), (0, 0, 0));
        Ok(())
    }

    #[test]
    fn sink_lead_and_jitter_do_not_starve() -> opus::Result<()> {
        // The viewer keeps 10-20 ms queued in its audio device, so render runs
        // that far ahead of the speaker, while packets arrive 0-15 ms late.
        let mut capture = Capture::new(Format::Stereo)?;
        let mut frame = vec![];
        capture.push(&[0.; FRAME * 2], |_, p| frame.extend_from_slice(p))?;
        let mut rx = Playout::stereo(true)?;
        let (mut i, mut seed, mut queued, mut pcm) = (0u64, 7u64, 0i64, [0.; BLOCK * 2]);
        let mut after_warmup = None;
        for ms in 0..30_000u64 {
            let t = ms * MS;
            while i * 20 * MS + 15 * MS <= t {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let at = i * 20 * MS + (seed >> 33) % (15 * MS);
                rx.receive(at.min(t), (i as usize * FRAME) as u32, &frame);
                i += 1;
            }
            if ms % 10 == 0 {
                queued = (queued - 10).max(0);
            }
            while queued < 20 {
                rx.render(t, &mut pcm);
                queued += 10;
            }
            if ms == 5_000 {
                after_warmup = Some(rx.stats);
            }
        }
        let w = after_warmup.unwrap();
        let bad = rx.stats.concealed + rx.stats.underruns - w.concealed - w.underruns;
        assert!(bad == 0, "{:?} since warmup {bad}", rx.stats);
        Ok(())
    }
}
