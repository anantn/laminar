mod import;
use anyhow::{Context, Result, ensure};
use clap::Parser;
use laminar_trace::{Event, Reader, Writer};
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, BufRead, Cursor, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Parser)]
enum Cli {
    /// Read newline-delimited packet headers followed by optional PNG or raw BGRA payloads.
    Write {
        dir: PathBuf,
        #[arg(long)]
        width: u32,
        #[arg(long)]
        height: u32,
        #[arg(long, default_value_t = 1.0)]
        scale: f64,
        #[arg(long, default_value_t = 60)]
        key_interval: usize,
        #[arg(long)]
        bgra: bool,
    },
    /// Decode a recording with ffprobe and ffmpeg, preserving frame timestamps.
    Import {
        input: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, value_name = "WIDTHxHEIGHT")]
        size: Option<String>,
    },
    Info {
        dir: PathBuf,
    },
    Verify {
        dir: PathBuf,
    },
    ExportPng {
        dir: PathBuf,
        /// Virtual time in milliseconds.
        #[arg(long)]
        at: u64,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    ExportMp4 {
        dir: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Raw BGRA frames at 60 a second to standard output, from `from` for
    /// `seconds` (virtual time), for an encoder to read.
    ExportRaw {
        dir: PathBuf,
        #[arg(long, default_value_t = 0)]
        from: u64,
        #[arg(long)]
        seconds: Option<u64>,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Packet {
    Sample {
        t: u64,
        bytes: usize,
        events: Vec<Event>,
    },
    End {
        duration_ns: u64,
    },
}

fn read_png(bytes: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::ALPHA);
    let mut reader = decoder.read_info()?;
    ensure!(
        reader.info().size() == (width, height),
        "wrong screenshot dimensions"
    );
    let mut pixels = vec![0; (width * height * 4) as usize];
    let info = reader.next_frame(&mut pixels)?;
    ensure!(
        info.color_type == png::ColorType::Rgba && info.bit_depth == png::BitDepth::Eight,
        "expected 8 bit RGB(A)"
    );
    swap_rb(&mut pixels);
    Ok(pixels)
}
fn swap_rb(pixels: &mut [u8]) {
    for p in pixels.as_chunks_mut::<4>().0 {
        p.swap(0, 2)
    }
}

fn ingest(
    dir: &Path,
    width: u32,
    height: u32,
    scale: f64,
    interval: usize,
    bgra: bool,
) -> Result<()> {
    let mut writer = Writer::create(dir, width, height, scale, interval)?;
    let mut data = Vec::new();
    let mut input = io::stdin().lock();
    loop {
        let mut line = String::new();
        ensure!(input.read_line(&mut line)? > 0, "missing end packet");
        match serde_json::from_str(&line)? {
            Packet::End { duration_ns } => {
                let manifest = writer.finish(duration_ns)?;
                println!("{} frames in {}", manifest.frame_count, dir.display());
                return Ok(());
            }
            Packet::Sample { t, bytes, events } => {
                for e in events {
                    writer.event(&e)?;
                }
                if bytes != 0 {
                    if bgra {
                        ensure!(bytes == (width * height * 4) as usize, "wrong BGRA length");
                    } else {
                        ensure!(
                            bytes <= width as usize * height as usize * 5 + 65536,
                            "oversized PNG"
                        );
                    }
                    data.resize(bytes, 0);
                    input.read_exact(&mut data)?;
                    if bgra {
                        writer.push(t, &data)?;
                    } else {
                        writer.push(t, &read_png(&data, width, height)?)?;
                    }
                }
            }
        }
    }
}

fn export_mp4(mut reader: Reader, path: &Path) -> Result<()> {
    let m = reader.manifest().clone();
    let duration = m.duration_ns;
    let mut ffmpeg = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pixel_format",
            "bgra",
            "-video_size",
            &format!("{}x{}", m.width, m.height),
            "-framerate",
            "60",
            "-i",
            "pipe:0",
            "-an",
            "-c:v",
            "libx264",
            "-crf",
            "15",
            "-preset",
            "veryfast",
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .context("starting ffmpeg")?;
    let pipe = ffmpeg.stdin.take().unwrap();
    let mut send = |mut pipe: std::process::ChildStdin| -> Result<()> {
        let mut tick = 0_u128;
        let blank = [0, 0, 0, 255].repeat((m.width * m.height) as usize);
        while tick / 60 < u128::from(duration) {
            pipe.write_all(reader.frame_at((tick / 60) as u64)?.unwrap_or(&blank))?;
            tick += 1_000_000_000;
        }
        Ok(())
    };
    let result = send(pipe);
    ensure!(ffmpeg.wait()?.success(), "ffmpeg export failed");
    result
}
fn main() -> Result<()> {
    match Cli::parse() {
        Cli::Write {
            dir,
            width,
            height,
            scale,
            key_interval,
            bgra,
        } => ingest(&dir, width, height, scale, key_interval, bgra)?,
        Cli::Import { input, out, size } => import::video(&input, &out, size.as_deref())?,
        Cli::Info { dir } => {
            let mut reader = Reader::open(dir)?;
            let last = reader.manifest().frame_count - 1;
            let hash = blake3::hash(reader.frame(last)?);
            let mut value = serde_json::to_value(reader.manifest())?;
            value["final_frame_blake3"] = hash.to_string().into();
            value["events"] = reader.events().len().into();
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        Cli::Verify { dir } => {
            let mut reader = Reader::open(&dir)?;
            reader.verify()?;
            println!(
                "verified {} frames in {}",
                reader.manifest().frame_count,
                dir.display()
            );
        }
        Cli::ExportPng { dir, at, out } => {
            let mut reader = Reader::open(&dir)?;
            let m = reader.manifest();
            let (width, height) = (m.width, m.height);
            let mut pixels = reader
                .frame_at(at.checked_mul(1_000_000).context("time overflow")?)?
                .context("no image yet")?
                .to_vec();
            swap_rb(&mut pixels);
            let output = out.unwrap_or_else(|| dir.join(format!("frame-{at}.png")));
            let mut encoder = png::Encoder::new(File::create(&output)?, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut png = encoder.write_header()?;
            png.write_image_data(&pixels)?;
            png.finish()?;
            println!("{}", output.display());
        }
        Cli::ExportRaw { dir, from, seconds } => {
            let mut reader = Reader::open(dir)?;
            let m = reader.manifest().clone();
            let blank = [0, 0, 0, 255].repeat((m.width * m.height) as usize);
            let end = seconds.map_or(m.duration_ns, |s| (from + s) * 1_000_000_000).min(m.duration_ns);
            let mut out = std::io::BufWriter::new(std::io::stdout().lock());
            let mut tick = u128::from(from) * 60;
            while tick * 1_000_000_000 / 60 < u128::from(end) {
                let t = (tick * 1_000_000_000 / 60) as u64;
                out.write_all(reader.frame_at(t)?.unwrap_or(&blank))?;
                tick += 1;
            }
            out.flush()?;
        }
        Cli::ExportMp4 { dir, out } => {
            let output = out.unwrap_or_else(|| dir.join("preview.mp4"));
            export_mp4(Reader::open(dir)?, &output)?;
            println!("{}", output.display());
        }
    }
    Ok(())
}
