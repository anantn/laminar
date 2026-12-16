use crate::{MS, SECOND, stream};
use anyhow::{Result, ensure};
use laminar_laminar::api::{BGRA8, Cursor, Frame, Rect, SRGB};
use laminar_trace::{EventKind, Reader};
use rand_core::RngCore;
use serde::Serialize;
use std::{collections::VecDeque, sync::Arc};

#[derive(Clone, Copy, Serialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Static,
    Typing,
    Scroll,
    Video,
    Mixed,
}
#[derive(Serialize, Clone)]
pub struct Spec {
    pub kind: Kind,
    pub width: u32,
    pub height: u32,
    pub fps: u64,
    pub duration_ms: u64,
}
impl Spec {
    pub fn parse(s: &str, duration_ms: u64) -> Result<Self> {
        let mut words = s.split(':');
        let kind = match words.next().unwrap() {
            "static" => Kind::Static,
            "typing" => Kind::Typing,
            "scroll" => Kind::Scroll,
            "video" => Kind::Video,
            "mixed" => Kind::Mixed,
            _ => anyhow::bail!("unknown synthetic source"),
        };
        let (w, h) = words
            .next()
            .unwrap_or("160x96")
            .split_once('x')
            .ok_or_else(|| anyhow::anyhow!("expected WIDTHxHEIGHT"))?;
        let (width, height) = (w.parse()?, h.parse()?);
        let fps = words.next().unwrap_or("30").parse()?;
        ensure!(
            words.next().is_none()
                && (32..=8192).contains(&width)
                && (16..=8192).contains(&height)
                && matches!(fps, 30 | 60)
                && (1..=86_400_000).contains(&duration_ms),
            "invalid source parameters"
        );
        Ok(Self {
            kind,
            width,
            height,
            fps,
            duration_ms,
        })
    }
}
pub struct Image {
    width: u32,
    height: u32,
    pub(crate) pixels: Arc<[u8]>,
    cursor: laminar_trace::Cursor,
    pub dirty: Vec<Rect>,
    pub captured: u64,
}
impl Image {
    pub fn view(&self) -> Frame {
        Frame {
            width: self.width,
            height: self.height,
            stride: self.width as usize * 4,
            format: BGRA8,
            colour: SRGB,
            cursor: Cursor {
                x: self.cursor.x,
                y: self.cursor.y,
                visible: self.cursor.visible.into(),
                shape_id: self.cursor.shape_id,
                ..Cursor::default()
            },
            capture_ns: self.captured,
        }
    }
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}
#[derive(Serialize)]
pub struct Marker {
    pub at_ns: u64,
    pub segment: Kind,
}
pub struct Source {
    spec: Spec,
    base: u32,
    pixels: Vec<u8>,
    segment: usize,
    index: u64,
    pub count: u64,
    pub next: u64,
    pub markers: Vec<Marker>,
}
impl Source {
    pub fn new(spec: Spec, seed: u64) -> Self {
        let pixels = vec![0; (spec.width * spec.height * 4) as usize];
        Self {
            spec,
            base: stream(seed, "source").next_u32(),
            pixels,
            segment: 0,
            index: 0,
            count: 0,
            next: 0,
            markers: vec![],
        }
    }
    pub fn capture(&mut self) -> Image {
        let captured = self.next;
        let (w, h) = (self.spec.width, self.spec.height);
        let mixed = self.spec.kind == Kind::Mixed;
        let kind = if mixed {
            [Kind::Static, Kind::Typing, Kind::Scroll, Kind::Video][self.segment]
        } else {
            self.spec.kind
        };
        let duration = self.spec.duration_ms * MS;
        let segments = if mixed { 4 } else { 1 };
        let start = duration * self.segment as u64 / segments;
        let end = duration * (self.segment + 1) as u64 / segments;
        if self.index == 0 {
            self.markers.push(Marker {
                at_ns: captured,
                segment: kind,
            })
        }
        let mut dirty = Vec::new();
        if self.index == 0 || kind != Kind::Typing {
            dirty.push(Rect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            });
            let shift = if kind == Kind::Scroll {
                self.index as u32 * 3
            } else {
                0
            };
            let phase = if kind == Kind::Video {
                self.index as u32 * 5
            } else {
                0
            };
            for (i, p) in self.pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (i as u32 % w, i as u32 / w + shift);
                let v = if kind == Kind::Video {
                    (x + phase) ^ (y + phase)
                } else {
                    (x / 12 + y / 8 * 3) * 13
                };
                let colour = self
                    .base
                    .wrapping_add(v.wrapping_mul(0x030711))
                    .to_le_bytes();
                p.copy_from_slice(&[colour[0], colour[1], colour[2], 255]);
            }
        } else {
            let n = self.index as u32 - 1;
            let r = Rect {
                x: n % (w / 8) * 8,
                y: 4 + (n / (w / 8)) % ((h - 4) / 10) * 10,
                width: 8,
                height: 10,
            };
            for y in r.y..r.y + 10 {
                for x in r.x..r.x + 8 {
                    let i = ((y * w + x) * 4) as usize;
                    let v = if (x * y + n + self.base % 997).is_multiple_of(3) {
                        230
                    } else {
                        32
                    };
                    self.pixels[i..i + 4].copy_from_slice(&[v, v, v, 255]);
                }
            }
            dirty.push(r);
            dirty.push(Rect {
                x: 0,
                y: 0,
                width: 32,
                height: 1,
            });
        }
        // A binary, low-bit-first counter occupies the top 32 pixels.
        self.count += 1;
        for i in 0..32 {
            let v = if (self.count >> i) & 1 == 1 { 255 } else { 0 };
            self.pixels[i * 4..i * 4 + 4].copy_from_slice(&[v, v, v, 255]);
        }
        self.index += 1;
        let hz = match kind {
            Kind::Typing => 8,
            Kind::Scroll => 60,
            _ => self.spec.fps,
        };
        self.next = start + self.index * SECOND / hz;
        if kind == Kind::Static || self.next >= end {
            self.segment += 1;
            self.index = 0;
            self.next = if end == duration { u64::MAX } else { end };
        }
        Image {
            width: w,
            height: h,
            dirty,
            pixels: Arc::from(self.pixels.as_slice()),
            cursor: Default::default(),
            captured,
        }
    }
}

/// Merge metadata-only cursor changes and VFR images on the sender's calendar.
pub(crate) struct Recorded {
    reader: Reader,
    frame: usize,
    cursors: VecDeque<(u64, laminar_trace::Cursor)>,
    cursor: laminar_trace::Cursor,
    pixels: Arc<[u8]>,
    end: u64,
}
impl Recorded {
    fn next(&self) -> u64 {
        let image = self.reader.timestamp(self.frame).unwrap_or(u64::MAX);
        // A cursor before the first image is applied when that image arrives.
        let t = if self.frame == 0 {
            image
        } else {
            image.min(self.cursors.front().map_or(u64::MAX, |c| c.0))
        };
        if t < self.end { t } else { u64::MAX }
    }
    fn capture(&mut self) -> Result<Image> {
        let captured = self.next();
        while self.cursors.front().is_some_and(|c| c.0 <= captured) {
            self.cursor = self.cursors.pop_front().unwrap().1;
        }
        let mut dirty = vec![];
        if self.reader.timestamp(self.frame) == Some(captured) {
            self.pixels = Arc::from(self.reader.frame(self.frame)?);
            dirty = self
                .reader
                .dirty(self.frame)?
                .into_iter()
                .map(|r| Rect {
                    x: r.x,
                    y: r.y,
                    width: r.width,
                    height: r.height,
                })
                .collect();
            self.frame += 1;
        }
        let m = self.reader.manifest();
        Ok(Image {
            width: m.width,
            height: m.height,
            dirty,
            pixels: self.pixels.clone(),
            cursor: self.cursor,
            captured,
        })
    }
}

pub(crate) enum Playback {
    Synthetic(Source),
    Trace(Box<Recorded>),
}
impl Playback {
    pub fn open(name: &str, duration_ms: u64, seed: u64) -> Result<Self> {
        if let Some(dir) = name.strip_prefix("trace:") {
            let reader = Reader::open(dir)?;
            ensure!(
                (1..=86_400_000).contains(&duration_ms),
                "invalid trace duration"
            );
            let end = reader.manifest().duration_ns.min(duration_ms * MS);
            ensure!(
                reader.timestamp(0).is_some_and(|t| t < end),
                "no frame in playback range"
            );
            let cursors = reader
                .events()
                .iter()
                .filter_map(|event| match event.data {
                    EventKind::Cursor(c) => Some((event.t, c)),
                    _ => None,
                })
                .collect();
            Ok(Self::Trace(Box::new(Recorded {
                reader,
                frame: 0,
                cursors,
                cursor: Default::default(),
                pixels: Arc::default(),
                end,
            })))
        } else {
            Ok(Self::Synthetic(Source::new(
                Spec::parse(name, duration_ms)?,
                seed,
            )))
        }
    }
    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Synthetic(s) => (s.spec.width, s.spec.height),
            Self::Trace(r) => {
                let m = r.reader.manifest();
                (m.width, m.height)
            }
        }
    }
    pub fn spec(&self) -> serde_json::Value {
        match self {
            Self::Synthetic(s) => serde_json::json!(s.spec),
            Self::Trace(r) => {
                let mut spec = serde_json::json!(r.reader.manifest());
                spec["kind"] = "trace".into();
                spec
            }
        }
    }
    pub fn next(&self) -> u64 {
        match self {
            Self::Synthetic(s) => s.next,
            Self::Trace(r) => r.next(),
        }
    }
    pub fn capture(&mut self) -> Result<Image> {
        match self {
            Self::Synthetic(s) => Ok(s.capture()),
            Self::Trace(r) => r.capture(),
        }
    }
    pub fn count(&self) -> u64 {
        match self {
            Self::Synthetic(s) => s.count,
            Self::Trace(r) => r.frame as u64,
        }
    }
    pub fn markers(&self) -> serde_json::Value {
        match self {
            Self::Synthetic(s) => serde_json::json!(s.markers),
            Self::Trace(r) => serde_json::json!(
                r.reader
                    .events()
                    .iter()
                    .take_while(|e| e.t <= r.end)
                    .filter(|e| !matches!(e.data, EventKind::Cursor(_)))
                    .collect::<Vec<_>>()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laminar_trace::{Cursor, Event, Writer};

    #[test]
    fn trace_cursor_only_ticks_and_clip() -> Result<()> {
        let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target"))?;
        let mut writer = Writer::create(dir.path(), 4, 4, 1., 60)?;
        writer.push(10, &[42; 64])?;
        writer.push(2 * MS, &[50; 64])?;
        for (t, x) in [(0, 0), (20, 1), (2 * MS, 2)] {
            writer.event(&Event {
                t,
                data: EventKind::Cursor(Cursor {
                    x,
                    y: 1,
                    visible: true,
                    shape_id: 3,
                }),
            })?;
        }
        writer.finish(3 * MS)?;
        let name = format!("trace:{}", dir.path().display());
        let mut source = Playback::open(&name, 3, 1)?;
        assert_eq!(source.next(), 10);
        let first = source.capture()?;
        assert_eq!(first.dirty.len(), 1);
        assert_eq!(first.view().cursor.visible, 1);
        assert_eq!(source.next(), 20);
        let cursor = source.capture()?;
        assert_eq!(cursor.dirty.len(), 0);
        assert_eq!(cursor.view().cursor.x, 1);
        assert_eq!(cursor.view().cursor.shape_id, 3);
        assert_eq!(first.pixels(), cursor.pixels());
        assert_eq!(source.next(), 2 * MS);
        let last = source.capture()?;
        assert_eq!(last.view().cursor.x, 2);
        assert_eq!(last.pixels(), &[50; 64]);
        assert_eq!(source.count(), 2);
        assert_eq!(source.next(), u64::MAX);

        let mut clipped = Playback::open(&name, 2, 1)?;
        clipped.capture()?;
        clipped.capture()?;
        assert_eq!(clipped.count(), 1);
        assert_eq!(clipped.next(), u64::MAX);
        Ok(())
    }
}
