//! Usage: cargo run --release -p laminar-harness --example audio -- DIR [live]
//! DIR contains source.wav, and optionally received.wav, epoch.txt and sink.csv.
use anyhow::{Context, Result, ensure};
use audio::{BLOCK, Capture, FRAME, Format, Playout, RATE, Stats};
use laminar_harness::{MS, accounting::Flow, network::Link, profile::Profile};
use rustfft::{FftPlanner, num_complex::Complex32};
use std::{fs, path::Path};

fn read(path: &Path) -> Result<Vec<f32>> {
    let mut file = hound::WavReader::open(path)?;
    let spec = file.spec();
    ensure!(spec.channels == 1 && spec.sample_rate == RATE);
    let pcm = match spec.sample_format {
        hound::SampleFormat::Float => file.samples::<f32>().collect::<Result<Vec<_>, _>>()?,
        _ => file
            .samples::<i16>()
            .map(|v| v.map(|s| s as f32 / 32768.))
            .collect::<Result<Vec<_>, _>>()?,
    };
    ensure!(pcm.len() > RATE as usize);
    Ok(pcm)
}

// Compare aligned 10 ms Hann-windowed spectra in 200 Hz bands to 8 kHz.
// Floor at -70 dBFS and skip silent reference blocks. Lower is better.
fn distance(source: &[f32], result: &[f32]) -> f64 {
    let fft = FftPlanner::new().plan_fft_forward(BLOCK);
    let spectrum = |s: &[f32]| {
        let mut buf = [Complex32::default(); BLOCK];
        for (i, &v) in s.iter().enumerate() {
            buf[i].re =
                v * (1. - (std::f32::consts::TAU * i as f32 / BLOCK as f32).cos()) / BLOCK as f32;
        }
        fft.process(&mut buf);
        std::array::from_fn::<_, 40, _>(|i| {
            let power = buf[i * 2 + 1].norm_sqr() + buf[i * 2 + 2].norm_sqr();
            10. * power.max(1e-7).log10()
        })
    };
    let mut sum = 0.;
    let mut n = 0;
    for (a, b) in source
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .zip(result.as_chunks::<BLOCK>().0)
    {
        if a.iter().map(|x| x * x).sum::<f32>() < BLOCK as f32 * 1e-5 {
            continue;
        }
        let sq: f32 = spectrum(a)
            .iter()
            .zip(spectrum(b))
            .map(|(x, y)| (x - y).powi(2))
            .sum();
        sum += (sq as f64 / 40.).sqrt();
        n += 1;
    }
    sum / n as f64
}

struct Measurement {
    aligned: Vec<f32>,
    latency: Vec<f64>,
    delay: f64,
    stats: Stats,
    previous: Option<(f64, [f32; BLOCK])>,
}
impl Measurement {
    fn new(samples: usize) -> Result<Self> {
        Ok(Self {
            aligned: vec![0.; samples],
            latency: vec![],
            delay: Capture::new(Format::Voice)?.lookahead()? as f64,
            stats: Stats::default(),
            previous: None,
        })
    }
    fn record(&mut self, elapsed_ns: u64, first: f64, pcm: &[f32; BLOCK], stats: Stats) {
        let index = first - self.delay;
        // Invert each block's actual drift ratio. Never interpolate across
        // a re-prime gap. Missing spans retain zero energy.
        if let Some((start, block)) = self.previous.replace((index, *pcm)) {
            let span = index - start;
            let end = if (472.0..=488.0).contains(&span) {
                index
            } else {
                start + BLOCK as f64
            };
            for pos in start.ceil() as usize..(end.ceil() as usize).min(self.aligned.len()) {
                let x = (pos as f64 - start) * BLOCK as f64 / (end - start);
                let i = (x as usize).min(BLOCK - 1);
                let next = block.get(i + 1).copied().unwrap_or(pcm[0]);
                self.aligned[pos] = block[i] + (next - block[i]) * x.fract() as f32;
            }
        }
        if index < self.aligned.len() as f64 {
            self.stats = stats;
            self.latency.push(elapsed_ns as f64 / 1e6 - index / 48.);
        }
    }
    fn report(mut self, name: &str, source: &[f32]) -> Result<()> {
        ensure!(!self.latency.is_empty());
        self.latency.sort_by(f64::total_cmp);
        let q = |p: usize| self.latency[(self.latency.len() * p).div_ceil(100) - 1];
        let d = distance(source, &self.aligned);
        ensure!(d.is_finite());
        println!(
            "{name},{:.2},{:.2},{:.3},{},{},{},{}",
            q(50),
            q(95),
            d,
            self.stats.decoded,
            self.stats.concealed,
            self.stats.underruns,
            self.stats.late
        );
        Ok(())
    }
}

fn emulate(name: &str, seed: u64, source: &[f32], input: bool) -> Result<()> {
    let (profile, _) = Profile::load(Path::new(&format!("tests/profiles/{name}.toml")), seed)?;
    let mut up = Link::new(profile.up, seed, "up", profile.strict_priority);
    let mut capture = Capture::new(Format::Voice)?;
    let mut sink = Playout::new(Format::Voice)?;
    let mut measurement = Measurement::new(source.len())?;
    let mut pcm = [0.; BLOCK];
    // Replace the runner's 60-byte P0 placeholder with real variable-rate
    // frames. Keep the 8 ms input load. RTP time follows the capture clock.
    for ms in 0..source.len() as u64 / 48 + 300 {
        let t = ms * MS;
        while up.next() <= t {
            for d in up.advance(up.next()) {
                if d.packet.flow == Flow::P0 {
                    let timestamp = ((d.packet.entered / MS - 20) * 48) as u32;
                    sink.receive(d.time, timestamp, &d.packet.data);
                }
            }
        }
        if ms > 0 && ms.is_multiple_of(20) && ms as usize * 48 <= source.len() + FRAME {
            let end = ms as usize * 48;
            let mut frame = vec![];
            capture.push(
                source.get(end - FRAME..end).unwrap_or(&[0.; FRAME]),
                |_, p| frame.extend_from_slice(p),
            )?;
            up.ingress(t, Flow::P0, frame)?;
        }
        if input && profile.inject_p0 && ms.is_multiple_of(8) {
            up.ingress(t, Flow::Cross, vec![0; 24])?;
        }
        if ms.is_multiple_of(10)
            && let Some(pos) = sink.render(t, &mut pcm)
        {
            measurement.record(t, pos, &pcm, sink.stats);
        }
    }
    measurement.report(
        &format!("{name}{}", if input { "+input" } else { "" }),
        source,
    )
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let dir = Path::new(args.get(1).context("run directory")?);
    let source = read(&dir.join("source.wav"))?;
    println!("profile,p50_ms,p95_ms,spectral_db,decoded,concealed,underruns,late");
    if args.get(2).is_some_and(|s| s == "live") {
        let epoch: u64 = fs::read_to_string(dir.join("epoch.txt"))?.trim().parse()?;
        let received = read(&dir.join("received.wav"))?;
        let log = fs::read_to_string(dir.join("sink.csv"))?;
        ensure!(log.lines().count() * BLOCK == received.len());
        let mut m = Measurement::new(source.len())?;
        for (line, pcm) in log.lines().zip(received.as_chunks::<BLOCK>().0) {
            let f: Vec<_> = line.split(',').collect();
            ensure!(f.len() == 6);
            m.record(
                f[0].parse::<u64>()?.checked_sub(epoch).context("clock")?,
                f[1].parse()?,
                pcm,
                Stats {
                    decoded: f[2].parse()?,
                    concealed: f[3].parse()?,
                    underruns: f[4].parse()?,
                    late: f[5].parse()?,
                },
            );
        }
        ensure!(
            m.latency.len() * BLOCK >= source.len() * 99 / 100,
            "short capture"
        );
        m.report("loopback", &source)?;
    } else {
        // Include the entire outage at 150 s on the severe profile.
        let repeated: Vec<_> = source
            .into_iter()
            .cycle()
            .take(160 * RATE as usize)
            .collect();
        for name in ["lan", "wifi", "cell-good", "cell-choppy", "cell-severe"] {
            emulate(name, 1, &repeated, false)?;
            emulate(name, 1, &repeated, true)?;
        }
    }
    Ok(())
}

#[test]
fn identity_beats_silence() {
    let speech: Vec<_> = (0..BLOCK).map(|i| (i as f32 * 0.2).sin()).collect();
    assert_eq!(distance(&speech, &speech), 0.);
    assert!(distance(&speech, &[0.; BLOCK]) > 5.);
}
