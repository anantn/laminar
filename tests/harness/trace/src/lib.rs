//! Indexed BGRA8 captures. Timestamps and duration use nanoseconds.
//! Frame numbers count stored images, independently of cursor and marker events.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const MAGIC: &[u8; 8] = b"LTR1BGRA";
const TILE: u32 = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub frame_count: usize,
    pub duration_ns: u64,
    pub key_interval: usize,
    pub sha256: Hashes,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hashes {
    #[serde(rename = "frames.ltr")]
    pub frames: String,
    #[serde(rename = "meta.jsonl")]
    pub meta: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Cursor {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
    pub shape_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum EventKind {
    Cursor(Cursor),
    FullScreen { enabled: bool },
    Segment { label: String },
    Input { label: String },
    MotionStart { label: String },
    MotionEnd { label: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub t: u64,
    #[serde(flatten)]
    pub data: EventKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy)]
struct Geometry {
    width: u32,
    height: u32,
}
impl Geometry {
    fn new(width: u32, height: u32, scale: f64, interval: usize) -> Result<Self> {
        ensure!(
            (1..=8192).contains(&width) && (1..=8192).contains(&height),
            "invalid dimensions"
        );
        ensure!(
            scale.is_finite() && scale > 0. && interval > 0,
            "invalid scale or key interval"
        );
        Ok(Self { width, height })
    }
    fn bytes(self) -> usize {
        (self.width * self.height * 4) as usize
    }
    fn mask_len(self) -> usize {
        (self.width.div_ceil(TILE) * self.height.div_ceil(TILE)).div_ceil(8) as usize
    }
    fn tiles(self) -> impl Iterator<Item = Rect> {
        (0..self.height).step_by(TILE as usize).flat_map(move |y| {
            (0..self.width).step_by(TILE as usize).map(move |x| Rect {
                x,
                y,
                width: TILE.min(self.width - x),
                height: TILE.min(self.height - y),
            })
        })
    }
    fn damage(self, prev: &[u8], pixels: &[u8]) -> Vec<u8> {
        let mut mask = vec![0; self.mask_len()];
        for (i, r) in self.tiles().enumerate() {
            if prev.is_empty()
                || (r.y..r.y + r.height).any(|y| {
                    let start = ((y * self.width + r.x) * 4) as usize;
                    let end = start + (4 * r.width) as usize;
                    prev[start..end] != pixels[start..end]
                })
            {
                mask[i / 8] |= 1 << (i % 8);
            }
        }
        mask
    }
}

struct Entry {
    t: u64,
    offset: u64,
    hash: [u8; 32],
    damage: Vec<u8>,
}

fn sha256(path: &Path) -> Result<String> {
    let mut file = BufReader::with_capacity(256 * 1024, File::open(path)?);
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

impl Manifest {
    pub fn load(dir: impl AsRef<Path>) -> Result<Self> {
        Ok(serde_json::from_slice(&fs::read(
            dir.as_ref().join("manifest.json"),
        )?)?)
    }
}

impl Hashes {
    fn compute(dir: &Path) -> Result<Self> {
        Ok(Self {
            frames: sha256(&dir.join("frames.ltr"))?,
            meta: sha256(&dir.join("meta.jsonl"))?,
        })
    }
}

pub struct Writer {
    dir: PathBuf,
    frames: File,
    meta: BufWriter<File>,
    geometry: Geometry,
    scale: f64,
    interval: usize,
    index: Vec<Entry>,
    last_capture: Option<u64>,
    last_event: u64,
    previous: Vec<u8>,
    delta: Vec<u8>,
    encoder: zstd::bulk::Compressor<'static>,
}
impl Writer {
    pub fn create(
        dir: impl AsRef<Path>,
        width: u32,
        height: u32,
        scale: f64,
        interval: usize,
    ) -> Result<Self> {
        let geometry = Geometry::new(width, height, scale, interval)?;
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let mut frames = File::create_new(dir.join("frames.ltr"))?;
        frames.write_all(MAGIC)?;
        let meta = BufWriter::new(File::create_new(dir.join("meta.jsonl"))?);
        Ok(Self {
            dir,
            frames,
            meta,
            geometry,
            scale,
            interval,
            index: vec![],
            last_capture: None,
            last_event: 0,
            previous: vec![],
            delta: vec![0; geometry.bytes()],
            encoder: zstd::bulk::Compressor::new(1)?,
        })
    }
    pub fn event(&mut self, event: &Event) -> Result<()> {
        ensure!(
            event.t >= self.last_event,
            "metadata timestamps must be nondecreasing"
        );
        serde_json::to_writer(&mut self.meta, event)?;
        writeln!(self.meta)?;
        self.last_event = event.t;
        Ok(())
    }
    /// Returns false if the image was unchanged. Even skipped samples advance the clock.
    pub fn push(&mut self, t: u64, pixels: &[u8]) -> Result<bool> {
        ensure!(
            self.last_capture.is_none_or(|last| t > last),
            "capture timestamps must strictly increase"
        );
        ensure!(pixels.len() == self.geometry.bytes(), "wrong BGRA length");
        self.last_capture = Some(t);
        if self.previous == pixels {
            return Ok(false);
        }
        let damage = self.geometry.damage(&self.previous, pixels);
        let data = if self.index.len().is_multiple_of(self.interval) {
            pixels
        } else {
            for ((d, &a), &b) in self.delta.iter_mut().zip(pixels).zip(&self.previous) {
                *d = a ^ b;
            }
            &self.delta
        };
        let bytes = self.encoder.compress(data)?;
        let offset = self.frames.stream_position()?;
        self.frames.write_all(&bytes)?;
        self.index.push(Entry {
            t,
            offset,
            hash: *blake3::hash(pixels).as_bytes(),
            damage,
        });
        self.previous.clear();
        self.previous.extend_from_slice(pixels);
        Ok(true)
    }
    pub fn finish(mut self, duration_ns: u64) -> Result<Manifest> {
        ensure!(
            self.last_capture.is_some_and(|t| t < duration_ns) && self.last_event <= duration_ns,
            "empty trace or invalid duration"
        );
        for e in &self.index {
            self.frames.write_all(&e.t.to_le_bytes())?;
            self.frames.write_all(&e.offset.to_le_bytes())?;
            self.frames.write_all(&e.hash)?;
            self.frames.write_all(&e.damage)?;
        }
        self.meta.flush()?;
        let m = Manifest {
            version: 1,
            width: self.geometry.width,
            height: self.geometry.height,
            scale_factor: self.scale,
            frame_count: self.index.len(),
            duration_ns,
            key_interval: self.interval,
            sha256: Hashes::compute(&self.dir)?,
        };
        fs::write(
            self.dir.join("manifest.json"),
            serde_json::to_vec_pretty(&m)?,
        )?;
        Ok(m)
    }
}

pub struct Reader {
    manifest: Manifest,
    events: Vec<Event>,
    frames: File,
    geometry: Geometry,
    index: Vec<Entry>,
    index_start: u64,
    cached: Option<usize>,
    pixels: Vec<u8>,
    delta: Vec<u8>,
    decoder: zstd::bulk::Decompressor<'static>,
}

fn read_u64(file: &mut impl Read) -> Result<u64> {
    let mut bytes = [0; 8];
    file.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}
impl Reader {
    /// Hash-check both tracks before exposing any frames or metadata.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        let manifest = Manifest::load(dir)?;
        let m = &manifest;
        ensure!(
            m.version == 1 && m.frame_count > 0,
            "unsupported or empty trace"
        );
        let geometry = Geometry::new(m.width, m.height, m.scale_factor, m.key_interval)?;
        let hashes = Hashes::compute(dir)?;
        ensure!(
            hashes.frames == m.sha256.frames,
            "frames.ltr SHA-256 mismatch"
        );
        ensure!(hashes.meta == m.sha256.meta, "meta.jsonl SHA-256 mismatch");
        let mut events = vec![];
        let mut last = 0;
        for line in BufReader::new(File::open(dir.join("meta.jsonl"))?).lines() {
            let e: Event = serde_json::from_str(&line?)?;
            ensure!(
                (last..=m.duration_ns).contains(&e.t),
                "invalid metadata time"
            );
            last = e.t;
            events.push(e);
        }
        let mut frames = File::open(dir.join("frames.ltr"))?;
        let mut magic = [0; 8];
        frames.read_exact(&mut magic)?;
        ensure!(&magic == MAGIC, "invalid LTR header");
        let size = m
            .frame_count
            .checked_mul(48 + geometry.mask_len())
            .context("index overflow")?;
        let index_start = frames
            .metadata()?
            .len()
            .checked_sub(size as u64)
            .context("short file")?;
        frames.seek(SeekFrom::Start(index_start))?;
        let mut index = Vec::new();
        let mut input = BufReader::new(&mut frames);
        for i in 0..m.frame_count {
            let t = read_u64(&mut input)?;
            let offset = read_u64(&mut input)?;
            ensure!(
                offset < index_start
                    && t < m.duration_ns
                    && index
                        .last()
                        .map_or(offset == 8, |e: &Entry| e.t < t && e.offset < offset),
                "invalid index entry {i}"
            );
            let mut hash = [0; 32];
            let mut damage = vec![0; geometry.mask_len()];
            input.read_exact(&mut hash)?;
            input.read_exact(&mut damage)?;
            index.push(Entry {
                t,
                offset,
                hash,
                damage,
            });
        }
        Ok(Self {
            manifest,
            events,
            frames,
            geometry,
            index,
            index_start,
            cached: None,
            pixels: vec![0; geometry.bytes()],
            delta: vec![0; geometry.bytes()],
            decoder: zstd::bulk::Decompressor::new()?,
        })
    }
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    pub fn events(&self) -> &[Event] {
        &self.events
    }
    pub fn timestamp(&self, i: usize) -> Option<u64> {
        self.index.get(i).map(|e| e.t)
    }
    pub fn index_at(&self, t: u64) -> Option<usize> {
        self.index.partition_point(|e| e.t <= t).checked_sub(1)
    }
    pub fn frame_at(&mut self, t: u64) -> Result<Option<&[u8]>> {
        self.index_at(t).map(|i| self.frame(i)).transpose()
    }
    pub fn dirty(&self, i: usize) -> Result<Vec<Rect>> {
        let mask = &self.index.get(i).context("frame out of range")?.damage;
        Ok(self
            .geometry
            .tiles()
            .enumerate()
            .filter_map(|(j, r)| (mask[j / 8] & (1 << (j % 8)) != 0).then_some(r))
            .collect())
    }
    pub fn frame(&mut self, i: usize) -> Result<&[u8]> {
        ensure!(i < self.index.len(), "frame out of range");
        let key = i - i % self.manifest.key_interval;
        let start = self
            .cached
            .filter(|n| (key..=i).contains(n))
            .map_or(key, |n| n + 1);
        for j in start..=i {
            let e = &self.index[j];
            let end = self.index.get(j + 1).map_or(self.index_start, |n| n.offset);
            let size = (end - e.offset) as usize;
            ensure!(
                size <= zstd::zstd_safe::compress_bound(self.pixels.len()),
                "oversized compressed frame"
            );
            self.frames.seek(SeekFrom::Start(e.offset))?;
            let mut compressed = vec![0; size];
            self.frames.read_exact(&mut compressed)?;
            ensure!(
                self.decoder
                    .decompress_to_buffer(&compressed, &mut self.delta[..])?
                    == self.pixels.len(),
                "short frame"
            );
            if !j.is_multiple_of(self.manifest.key_interval) {
                for (p, &a) in self.delta.iter_mut().zip(&self.pixels) {
                    *p ^= a;
                }
            }
            ensure!(
                blake3::hash(&self.delta).as_bytes() == &e.hash,
                "frame {j} hash mismatch"
            );
            std::mem::swap(&mut self.delta, &mut self.pixels);
            self.cached = Some(j);
        }
        Ok(&self.pixels)
    }
    /// Reconstruct every image, including across keyframe boundaries, and check tile damage.
    pub fn verify(&mut self) -> Result<()> {
        self.cached = None;
        for i in 0..self.index.len() {
            self.frame(i)?;
            let prev = if i == 0 { &[][..] } else { &self.delta };
            ensure!(
                prev != self.pixels
                    && self.geometry.damage(prev, &self.pixels) == self.index[i].damage,
                "bad damage or duplicate at {i}"
            );
        }
        Ok(())
    }
}
