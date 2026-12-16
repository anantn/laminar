//! Optional lossless video-region tap for the offline reference driver.
//! Use the same source alignment as the inspector. Advance on a fixed
//! content clock, holding a missing picture until its successor arrives.
use crate::{SECOND, metrics::Size};
use anyhow::{Result, ensure};
use std::{
    io::Write,
    path::Path,
    process::{Child, Command, Stdio},
    sync::Arc,
};

enum Picture {
    Source(Arc<[u8]>),
    Display(Arc<Vec<u8>>),
}

struct Track {
    pipe: Child,
    last: Option<Picture>,
    index: u64,
}
impl Drop for Track {
    fn drop(&mut self) {
        // Also close and reap on a failed run or a failed second spawn.
        let _ = self.pipe.wait();
    }
}

struct Alignment {
    tracks: [Track; 2],
    index: std::fs::File,
    committed: u32,
}

pub struct Tap {
    alignment: Option<Alignment>,
    roi: [usize; 4],
    stride: usize,
    start: u64,
    count: u64,
    fps: u64,
    tracks: [Track; 2],
}

impl Tap {
    pub fn open(out: &Path, Size(width, height): Size) -> Result<Option<Self>> {
        let Ok(spec) = std::env::var("LAMINAR_REFERENCE") else {
            return Ok(None);
        };
        let values = spec
            .split(',')
            .map(str::parse)
            .collect::<Result<Vec<usize>, _>>()?;
        let &[x, y, w, h, start, seconds, fps] = values.as_slice() else {
            anyhow::bail!("expected x,y,w,h,start,seconds,fps")
        };
        ensure!(
            x <= width
                && y <= height
                && w <= width - x
                && h <= height - y
                && w * h > 0
                && (w | h) & 1 == 0
        );
        ensure!((1..=120).contains(&fps) && seconds > 0 && seconds <= 86400 && start <= 86400);
        let track = |name: &str| -> Result<Track> {
            let pipe = Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-y",
                    "-filter_threads",
                    "1",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    "bgra",
                    "-s",
                    &format!("{w}x{h}"),
                    "-i",
                    "-",
                    "-threads",
                    "1",
                    "-pix_fmt",
                    "yuv420p",
                    "-f",
                    "rawvideo",
                ])
                .arg(out.join(name))
                .stdin(Stdio::piped())
                .spawn()?;
            Ok(Track {
                pipe,
                last: None,
                index: 0,
            })
        };
        let alignment = if std::env::var_os("LAMINAR_LEDGER").is_some() {
            Some(Alignment {
                tracks: [track("captures.yuv")?, track("delivered.yuv")?],
                index: std::fs::File::create(out.join("alignment.csv"))?,
                committed: 0,
            })
        } else {
            None
        };
        Ok(Some(Self {
            alignment,
            roi: [x, y, w, h],
            stride: width * 4,
            start: start as u64 * SECOND,
            count: (seconds * fps) as u64,
            fps: fps as u64,
            tracks: [track("source.yuv")?, track("display.yuv")?],
        }))
    }
    pub fn capture(&mut self, time: u64, pixels: &[u8]) -> Result<()> {
        if time >= self.start && time < self.start + self.count * SECOND / self.fps {
            self.record(0, time, pixels)?;
        }
        Ok(())
    }
    pub fn delivered(&mut self, generation: u32, pixels: &[u8]) -> Result<()> {
        if let Some(a) = &mut self.alignment
            && generation > a.committed
        {
            a.committed = generation;
            if self.tracks[0].last.is_some() && self.tracks[1].index < self.count {
                self.record(1, generation.into(), pixels)?;
            }
        }
        Ok(())
    }
    fn record(&mut self, i: usize, id: u64, pixels: &[u8]) -> Result<()> {
        if let Some(a) = &mut self.alignment {
            let [x, y, w, h] = self.roi;
            writeln!(a.index, "{i},{id}")?;
            let writer = a.tracks[i].pipe.stdin.as_mut().unwrap();
            for row in y..y + h {
                let offset = row * self.stride + x * 4;
                writer.write_all(&pixels[offset..offset + w * 4])?;
            }
        }
        Ok(())
    }
    fn advance(&mut self, i: usize, t: u64) -> Result<()> {
        let track = &mut self.tracks[i];
        let [x, y, w, h] = self.roi;
        while track.index < self.count && self.start + track.index * SECOND / self.fps < t {
            let frame: &[u8] = match track.last.as_ref().unwrap() {
                Picture::Source(p) => p,
                Picture::Display(p) => p,
            };
            let writer = track.pipe.stdin.as_mut().unwrap();
            if self.stride == 4 * w {
                writer.write_all(&frame[y * self.stride..(y + h) * self.stride])?;
            } else {
                for row in y..y + h {
                    let offset = row * self.stride + x * 4;
                    writer.write_all(&frame[offset..offset + 4 * w])?;
                }
            }
            track.index += 1;
        }
        Ok(())
    }
    pub fn sample(
        &mut self,
        t: u64,
        src: u64,
        gt: &Arc<[u8]>,
        client: &Arc<Vec<u8>>,
    ) -> Result<()> {
        if t + SECOND < self.start || self.tracks[1].index == self.count {
            return Ok(());
        }
        for (i, time) in [t, src].into_iter().enumerate() {
            if self.tracks[i].last.is_some() {
                self.advance(i, time)?;
            }
            if self.start + self.tracks[i].index * SECOND / self.fps >= time
                || self.tracks[i].last.is_none()
            {
                self.tracks[i].last = Some(if i == 0 {
                    Picture::Source(gt.clone())
                } else {
                    Picture::Display(client.clone())
                });
            }
        }
        Ok(())
    }
    pub fn finish(mut self) -> Result<()> {
        if let Some(a) = &mut self.alignment {
            for track in &mut a.tracks {
                ensure!(track.pipe.wait()?.success(), "alignment conversion failed");
            }
        }
        for i in 0..2 {
            ensure!(self.tracks[i].last.is_some(), "missing reference frames");
            self.advance(i, u64::MAX)?;
            ensure!(
                self.tracks[i].pipe.wait()?.success(),
                "region conversion failed"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cropped_clock_holds_until_replacement() {
        // A pipe stand-in keeps the test independent of the video codecs.
        fn track() -> Track {
            Track {
                pipe: Command::new("cat")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap(),
                last: None,
                index: 0,
            }
        }
        let mut tap = Tap {
            alignment: None,
            roi: [1, 0, 2, 2],
            stride: 16,
            start: SECOND,
            count: 3,
            fps: 2,
            tracks: [track(), track()],
        };
        for (t, src, n) in [
            (0, 0, 1),
            (SECOND, SECOND, 2),
            (SECOND * 2, SECOND + SECOND / 2, 3),
        ] {
            let mut picture = vec![n; 32];
            picture[..4].fill(0);
            picture[28..].fill(0);
            tap.sample(t, src, &Arc::from(picture.clone()), &Arc::new(picture))
                .unwrap();
        }
        for i in 0..2 {
            tap.advance(i, u64::MAX).unwrap();
            let pipe = &mut tap.tracks[i].pipe;
            assert!(pipe.wait().unwrap().success());
            let mut pixels = Vec::new();
            std::io::Read::read_to_end(pipe.stdout.as_mut().unwrap(), &mut pixels).unwrap();
            assert_eq!(pixels, [[2; 16], [2 + i as u8; 16], [3; 16]].concat());
        }
    }
}
