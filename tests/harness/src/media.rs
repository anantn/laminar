//! One-pass movie and sparse, lossless inspection frames. No frame spool.
use crate::{
    MS, SECOND,
    metrics::{Point, Size},
    runner::Options,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
};

struct Movie {
    child: Child,
    size: Size,
    canvas: Vec<u8>,
    stride: usize,
    step: usize,
}
const CAP: u64 = 120 * SECOND;

impl Movie {
    fn new(path: &Path, Size(w, h): Size, opt: &Options, scale: f64) -> Result<Self> {
        let step = if opt.duration_ms >= 30_000 && opt.hz.is_multiple_of(2) {
            2
        } else {
            1
        };
        let rate = opt.hz / step;
        let stride = (scale.ceil() as usize)
            .max(w.div_ceil(1280))
            .max(h.div_ceil(1080));
        let width = w.div_ceil(stride).max(160).next_multiple_of(2);
        let height = h.div_ceil(stride).next_multiple_of(2);
        let dimensions = format!("{}x{}", width * 3, height + 32);
        let child = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-s",
                &dimensions,
                "-r",
                &rate.to_string(),
                "-i",
                "pipe:0",
                "-an",
                "-map_metadata",
                "-1",
                "-filter_threads",
                "1",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "16",
                "-threads",
                "2",
                "-g",
                &rate.to_string(),
                "-sc_threshold",
                "0",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
            ])
            .arg(path.join("comparison.mp4"))
            .stdin(Stdio::piped())
            .spawn()?;
        Ok(Self {
            child,
            size: Size(width, height),
            stride,
            step: step as usize,
            canvas: vec![0; width * 9 * (height + 32)],
        })
    }
    fn write(&mut self, shot: &Shot, info: &str) -> Result<()> {
        let width = self.size.0;
        let row = width * 9;
        let Size(w, h) = shot.size;
        for y in (0..h).step_by(self.stride) {
            let offset = (y / self.stride + 32) * row;
            let (left, rest) = self.canvas[offset..offset + row].split_at_mut(width * 3);
            let (center, right) = rest.split_at_mut(width * 3);
            for (i, x) in (0..w).step_by(self.stride).enumerate() {
                let j = (y * w + x) * 4;
                for c in 0..3 {
                    let (a, b) = (shot.gt[j + 2 - c], shot.client[j + 2 - c]);
                    left[i * 3 + c] = a;
                    center[i * 3 + c] = b;
                    right[i * 3 + c] = diff(a, b);
                }
            }
        }
        self.canvas[..row * 32].fill(18);
        let size = if width >= 1000 {
            3
        } else if width >= 560 {
            2
        } else {
            1
        };
        label(&mut self.canvas, row, 8, "HOST", size);
        label(&mut self.canvas, row, width + 8, "CLIENT", size);
        label(&mut self.canvas, row, width * 2 + 8, "DIFF X4", size);
        if width >= 560 {
            label(
                &mut self.canvas,
                row,
                width * 2 - 8 - info.len() * 6 * size,
                info,
                size,
            );
        } else {
            let parts: Vec<_> = info.split("  ").collect();
            label(&mut self.canvas, row, 44, parts[0], 1);
            label(&mut self.canvas, row, width + 54, parts[1], 1);
            label(&mut self.canvas, row, 100, parts[2], 1);
            label(&mut self.canvas, row, width * 3 - 50, parts[3], 1);
        }
        self.child.stdin.as_mut().unwrap().write_all(&self.canvas)?;
        Ok(())
    }
}
// Compact 5x7 overlay works with ffmpeg builds lacking drawtext.
fn label(buf: &mut [u8], row: usize, x: usize, text: &str, size: usize) {
    for (i, c) in text.chars().enumerate() {
        let glyph = match c {
            '0' => [14, 17, 19, 21, 25, 17, 14],
            '1' => [4, 12, 4, 4, 4, 4, 14],
            '2' => [14, 17, 1, 2, 4, 8, 31],
            '3' => [30, 1, 1, 14, 1, 1, 30],
            '4' => [2, 6, 10, 18, 31, 2, 2],
            '5' => [31, 16, 16, 30, 1, 1, 30],
            '6' => [14, 16, 16, 30, 17, 17, 14],
            '7' => [31, 1, 2, 4, 8, 8, 8],
            '8' => [14, 17, 17, 14, 17, 17, 14],
            '9' => [14, 17, 17, 15, 1, 1, 14],
            '.' => [0, 0, 0, 0, 0, 6, 6],
            'A' => [14, 17, 17, 31, 17, 17, 17],
            'B' => [30, 17, 17, 30, 17, 17, 30],
            'C' => [15, 16, 16, 16, 16, 16, 15],
            'D' => [30, 17, 17, 17, 17, 17, 30],
            'E' => [31, 16, 16, 30, 16, 16, 31],
            'F' => [31, 16, 16, 30, 16, 16, 16],
            'G' => [15, 16, 16, 23, 17, 17, 15],
            'H' => [17, 17, 17, 31, 17, 17, 17],
            'I' => [14, 4, 4, 4, 4, 4, 14],
            'K' => [17, 18, 20, 24, 20, 18, 17],
            'L' => [16, 16, 16, 16, 16, 16, 31],
            'M' => [17, 27, 21, 21, 17, 17, 17],
            'N' => [17, 25, 21, 21, 19, 17, 17],
            'O' => [14, 17, 17, 17, 17, 17, 14],
            'P' => [30, 17, 17, 30, 16, 16, 16],
            'R' => [30, 17, 17, 30, 20, 18, 17],
            'S' => [15, 16, 16, 14, 1, 1, 30],
            'T' => [31, 4, 4, 4, 4, 4, 4],
            'U' => [17, 17, 17, 17, 17, 17, 14],
            'V' => [17, 17, 17, 17, 17, 10, 4],
            'X' => [17, 17, 10, 4, 10, 17, 17],
            'Z' => [31, 1, 2, 4, 8, 16, 31],
            _ => [0; 7],
        };
        for (j, bits) in glyph.into_iter().enumerate() {
            for k in 0..5 {
                if bits & (16 >> k) != 0 {
                    for dy in 0..size {
                        let at = (16 - 7 * size / 2 + j * size + dy) * row
                            + (x + (i * 6 + k) * size) * 3;
                        buf[at..at + 3 * size].fill(245);
                    }
                }
            }
        }
    }
}

fn diff(a: u8, b: u8) -> u8 {
    a.abs_diff(b).saturating_mul(4)
}
#[derive(Clone)]
struct Shot {
    size: Size,
    t: u64,
    gt: Arc<[u8]>,
    client: Arc<Vec<u8>>,
}
impl Shot {
    fn save(&self, dir: &Path, panel: &str) -> Result<()> {
        let Size(w, h) = self.size;
        let (name, step) = if panel == "worst" {
            ("worst.png".to_owned(), w.div_ceil(224))
        } else {
            (format!("{}-{panel}.png", self.t), 1)
        };
        let mut rgb = Vec::with_capacity(w * h * 3 / step);
        for y in (0..h).step_by(step) {
            for x in (0..w).step_by(step) {
                let j = (y * w + x) * 4;
                for c in (0..3).rev() {
                    let a = self.gt[j + c];
                    let b = self.client[j + c];
                    rgb.push(match panel {
                        "host" => a,
                        "client" => b,
                        _ => diff(a, b),
                    });
                }
            }
        }
        let mut enc = png::Encoder::new(
            BufWriter::new(File::create(dir.join(name))?),
            w.div_ceil(step) as u32,
            h.div_ceil(step) as u32,
        );
        enc.set_color(png::ColorType::Rgb);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header()?;
        writer.write_image_data(&rgb)?;
        writer.finish()?;
        Ok(())
    }
}
pub struct Media {
    dir: PathBuf,
    size: Size,
    movie: Option<Movie>,
    next: u64,
    count: u64,
    rate_sum: f64,
    interval: u64,
    settled: Option<Shot>,
    worst: [Option<(f64, Shot)>; 3],
    shots: BTreeMap<u64, Vec<&'static str>>,
}
impl Media {
    pub fn new(dir: &Path, size: Size, scale: f64, opt: &Options, video: bool) -> Result<Self> {
        let movie = video
            .then(|| Movie::new(dir, size, opt, scale))
            .transpose()?;
        Ok(Self {
            dir: dir.to_owned(),
            size,
            movie,
            next: 0,
            count: 0,
            rate_sum: 0.,
            interval: (opt.duration_ms + opt.settle_ms) * MS / 20,
            settled: None,
            worst: [None, None, None],
            shots: BTreeMap::new(),
        })
    }
    fn export(&mut self, s: &Shot, why: &'static str) -> Result<()> {
        let reasons = self.shots.entry(s.t).or_default();
        if reasons.is_empty() {
            for panel in ["host", "client", "diff"] {
                s.save(&self.dir, panel)?;
            }
        }
        reasons.push(why);
        Ok(())
    }
    pub fn change(&mut self) -> Result<()> {
        if let Some(s) = self.settled.take() {
            self.export(&s, "settled")?
        }
        Ok(())
    }
    pub fn sample(
        &mut self,
        p: &Point,
        gt: &Arc<[u8]>,
        client: &Arc<Vec<u8>>,
        kbps: f64,
        outage: bool,
    ) -> Result<()> {
        let t = p.at_ns;
        let s = Shot {
            size: self.size,
            t,
            gt: gt.clone(),
            client: client.clone(),
        };
        self.rate_sum += kbps;
        if let Some(movie) = &mut self.movie
            && t < CAP
            && self.count.is_multiple_of(movie.step as u64)
        {
            let state = if outage {
                "OUTAGE"
            } else if p.timeliness_ms > 250. {
                "FREEZE"
            } else if p.settled {
                "SETTLED"
            } else {
                "LIVE"
            };
            let info = format!(
                "{:.3}S  {:.0}MS  {:.0}KBPS  {state}",
                t as f64 / SECOND as f64,
                p.timeliness_ms,
                self.rate_sum / if t == 0 { 1. } else { movie.step as f64 }
            );
            self.rate_sum = 0.;
            movie.write(&s, &info)?;
        }
        self.count += 1;
        if t >= self.next {
            self.export(&s, "sample")?;
            self.next += self.interval;
        }
        if p.settled {
            self.settled = Some(s.clone());
        }
        for (slot, v) in self.worst.iter_mut().zip([
            p.current_mse,
            p.timeliness_ms,
            if t >= 500 * MS { p.current_mse } else { -1. },
        ]) {
            if v >= 0. && slot.as_ref().is_none_or(|(best, _)| v > *best) {
                *slot = Some((v, s.clone()))
            }
        }
        Ok(())
    }
    pub fn finish(mut self) -> Result<Value> {
        if let Some(mut movie) = self.movie.take() {
            ensure!(movie.child.wait()?.success(), "ffmpeg failed");
        }
        self.change()?;
        for (i, label) in ["worst diff", "max lag", "worst after startup"]
            .into_iter()
            .enumerate()
        {
            if let Some((_, shot)) = self.worst[i].take() {
                if i == 0 {
                    shot.save(&self.dir, "worst")?;
                }
                self.export(&shot, label)?;
            }
        }
        Ok(json!(
            self.shots
                .into_iter()
                .map(|(t, reasons)| json!({"at_ns":t,"reasons":reasons}))
                .collect::<Vec<_>>()
        ))
    }
}
