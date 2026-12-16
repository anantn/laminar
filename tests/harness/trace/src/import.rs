use anyhow::{Context, Result, ensure};
use laminar_trace::{Event, EventKind, Writer};
use serde::Deserialize;
use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
};

#[derive(Deserialize)]
struct Probe {
    streams: Vec<Stream>,
    frames: Vec<Frame>,
}
#[derive(Deserialize)]
struct Stream {
    width: u32,
    height: u32,
    time_base: String,
}
#[derive(Deserialize)]
struct Frame {
    best_effort_timestamp: i64,
    duration: Option<i64>,
}

// ffprobe reports decoded images in presentation order, including B frames.
// Rescale each offset independently, so rounding cannot accumulate.
impl Probe {
    fn timeline(&self) -> Result<(Vec<u64>, u64)> {
        let stream = self.streams.first().context("no video stream")?;
        let (num, den) = stream.time_base.split_once('/').context("bad time base")?;
        let (num, den) = (num.parse::<u32>()?, den.parse::<u32>()?);
        ensure!(num > 0 && den > 0, "invalid video time base");
        let first = self
            .frames
            .first()
            .context("empty video")?
            .best_effort_timestamp;
        let ns = |ticks: i128| {
            u64::try_from(ticks * i128::from(num) * 1_000_000_000 / i128::from(den))
                .context("invalid video timestamp")
        };
        let mut times = Vec::with_capacity(self.frames.len());
        for frame in &self.frames {
            let t = ns(i128::from(frame.best_effort_timestamp) - i128::from(first))?;
            ensure!(
                times.last().is_none_or(|&prev| t > prev),
                "non-increasing video timestamps"
            );
            times.push(t);
        }
        let last = self.frames.last().unwrap();
        // Some Matroska recordings have no BlockDuration, even on the final frame.
        let hold = match last.duration {
            Some(d) if d > 0 => i128::from(d),
            _ if self.frames.len() > 1 => {
                i128::from(last.best_effort_timestamp)
                    - i128::from(self.frames[self.frames.len() - 2].best_effort_timestamp)
            }
            _ => 1,
        };
        let end = ns(i128::from(last.best_effort_timestamp) - i128::from(first) + hold)?;
        Ok((times, end))
    }
}

pub fn video(input: &Path, out: &Path, size: Option<&str>) -> Result<()> {
    let result = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-threads",
            "2",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,time_base:frame=best_effort_timestamp,duration",
            "-of",
            "json",
            "-i",
        ])
        .arg(input)
        .output()
        .context("starting ffprobe")?;
    ensure!(
        result.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let probe: Probe =
        serde_json::from_slice(&result.stdout).context("reading video timestamps")?;
    let (times, duration) = probe.timeline()?;
    let stream = &probe.streams[0];
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-xerror",
        "-threads",
        "2",
        "-filter_threads",
        "2",
        "-noautorotate",
        "-i",
    ])
    .arg(input)
    .args(["-map", "0:v:0", "-fps_mode", "passthrough"]);
    let (width, height) = if let Some(size) = size {
        let (w, h) = size.split_once('x').context("expected WIDTHxHEIGHT")?;
        let (w, h) = (w.parse::<u32>()?, h.parse::<u32>()?);
        cmd.args(["-vf", &format!("scale={w}:{h}:flags=lanczos")]);
        (w, h)
    } else {
        (stream.width, stream.height)
    };
    let mut writer = Writer::create(out, width, height, 1., 60)?;
    let mut child = cmd
        .args([
            "-pix_fmt", "bgra", "-f", "rawvideo", "-threads", "1", "pipe:1",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .context("starting ffmpeg")?;
    let decode = || -> Result<()> {
        let mut pipe = child.stdout.take().unwrap();
        let mut pixels = vec![0; (width * height * 4) as usize];
        let label = "recording".to_string();
        writer.event(&Event {
            t: 0,
            data: EventKind::MotionStart {
                label: label.clone(),
            },
        })?;
        for t in times {
            pipe.read_exact(&mut pixels)
                .with_context(|| format!("missing image at {t} ns"))?;
            writer.push(t, &pixels)?;
        }
        ensure!(
            pipe.read(&mut [0])? == 0,
            "more decoded images than timestamps"
        );
        writer.event(&Event {
            t: duration,
            data: EventKind::MotionEnd { label },
        })
    }();
    if decode.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    decode?;
    ensure!(status.success(), "ffmpeg decoding failed");
    let m = writer.finish(duration)?;
    println!("{} frames in {}", m.frame_count, out.display());
    Ok(())
}
