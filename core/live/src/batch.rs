//! Lossless encoding of the 17 viewer fields. Difference integer columns,
//! keep the two decimal strings verbatim (including trailing zeroes).
use anyhow::{Context, Result, ensure};
use std::fmt::Write;

const ROWS: usize = 48;
const LIMIT: usize = 1050;

// Uptime often comes from a 24 MHz clock. Use ticks only when every
// timestamp in the row round-trips exactly, otherwise keep nanoseconds.
const TICKS: u32 = 1 << 17;
const TIMES: [usize; 4] = [3, 4, 5, 11];
fn nanos(t: i64) -> i64 {
    (i128::from(t) * 125 / 3) as i64
}

fn put(out: &mut Vec<u8>, v: i64) {
    let mut n = ((v << 1) ^ (v >> 63)) as u64;
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
fn get(bytes: &mut &[u8]) -> Result<i64> {
    let mut n = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *bytes.split_off_first().context("short integer")?;
        n |= u64::from(b & 127) << shift;
        if b < 128 {
            return Ok((n >> 1) as i64 ^ -((n & 1) as i64));
        }
    }
    anyhow::bail!("long integer")
}

pub fn encode(text: &str) -> Result<(Vec<u8>, usize)> {
    let mut out = Vec::new();
    let mut used = 0;
    let mut prev = [0i64; 17];
    let mut decimal = [""; 2];
    for line in text.split_inclusive('\n').take(ROWS) {
        if !line.ends_with('\n') {
            break;
        }
        let start = out.len();
        out.extend([0; 3]);
        let mut mask = 0u32;
        let fields = line.trim_end().split(',').collect::<Vec<_>>();
        ensure!(fields.len() == 17);
        let mut values = [0i64; 17];
        for (i, f) in fields.iter().enumerate() {
            if !matches!(i, 14 | 15) {
                values[i] = f.parse()?;
                ensure!(values[i].unsigned_abs() < 1 << 60);
            }
        }
        let ticks = TIMES.map(|i| (values[i] * 3 + 62) / 125);
        if TIMES.map(|i| values[i]) == ticks.map(nanos) {
            mask |= TICKS;
            for (i, v) in TIMES.into_iter().zip(ticks) {
                values[i] = v;
            }
        }
        // Stage durations are shorter than intervals between frames.
        values[11] -= values[5];
        values[5] -= values[4];
        for (i, f) in fields.into_iter().enumerate() {
            if matches!(i, 14 | 15) {
                if f == decimal[i - 14] {
                    continue;
                }
                decimal[i - 14] = f;
                out.push(f.len().try_into()?);
                out.extend(f.as_bytes());
            } else {
                let value = values[i];
                if value == prev[i] {
                    continue;
                }
                put(&mut out, value - prev[i]);
                prev[i] = value;
            }
            mask |= 1 << i;
        }
        if out.len() > LIMIT {
            out.truncate(start);
            break;
        }
        out[start..start + 3].copy_from_slice(&mask.to_le_bytes()[..3]);
        used += line.len();
    }
    Ok((out, used))
}

pub fn decode(mut bytes: &[u8]) -> Result<String> {
    ensure!(bytes.len() <= LIMIT);
    let mut out = String::new();
    let mut prev = [0i64; 17];
    let mut decimal = [""; 2];
    for _ in 0..ROWS {
        if bytes.is_empty() {
            break;
        }
        let [a, b, c]: [u8; 3] = bytes.split_off(..3).context("short mask")?.try_into()?;
        let mask = u32::from_le_bytes([a, b, c, 0]);
        for (i, v) in prev.iter_mut().enumerate() {
            let changed = mask & (1 << i) != 0;
            if matches!(i, 14 | 15) {
                if changed {
                    let n = *bytes.split_off_first().context("short decimal")? as usize;
                    let s = std::str::from_utf8(bytes.split_off(..n).context("short decimal")?)?;
                    ensure!(n <= 32 && s.parse::<f32>()?.is_finite());
                    decimal[i - 14] = s;
                }
            } else {
                if changed {
                    *v = v.checked_add(get(&mut bytes)?).context("timestamp overflow")?;
                }
                ensure!(v.unsigned_abs() < 1 << 61);
            }
        }
        let mut values = prev;
        values[5] += values[4];
        values[11] += values[5];
        if mask & TICKS != 0 {
            for i in TIMES {
                ensure!(values[i].unsigned_abs() < 1 << 55);
                values[i] = nanos(values[i]);
            }
        }
        for (i, v) in values.into_iter().enumerate() {
            ensure!(v.unsigned_abs() < 1 << 60);
            if matches!(i, 14 | 15) {
                out.push_str(decimal[i - 14]);
            } else {
                write!(out, "{v}")?;
            }
            out.push(if i == 16 { '\n' } else { ',' });
        }
    }
    ensure!(bytes.is_empty());
    for line in out.lines() {
        crate::report::Row::parse(line)?;
    }
    Ok(out)
}

#[test]
fn lossless_bounded_batches() -> Result<()> {
    let text = (0..137)
        .map(|n| {
            format!("2,{n},4294967294,100,140,150,-20,10,1200,1,0,170,1,1,27.00,26.844727,1\n")
        })
        .collect::<String>();
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let (b, n) = encode(rest)?;
        assert!(n > 0 && b.len() <= LIMIT);
        assert_eq!(decode(&b)?, rest[..n]);
        assert!(decode(&b[..b.len() - 1]).is_err());
        rest = &rest[n..];
    }
    assert!(decode(&[255; 100]).is_err());
    assert_eq!(encode("unfinished")?.1, 0);
    Ok(())
}

#[test]
fn tick_and_nanosecond_rows_can_alternate() -> Result<()> {
    let tick = "1,1,1,51880655817291,51880747800583,51880747866750,64875,3020375,7649,0,0,51880775394250,0,0,0.0,26.844727,0\n";
    let ns = tick.replace("51880775394250", "51880775394251");
    let text = format!("{tick}{ns}{tick}");
    let (packet, len) = encode(&text)?;
    assert_eq!(len, text.len());
    assert_eq!(decode(&packet)?, text);
    Ok(())
}
