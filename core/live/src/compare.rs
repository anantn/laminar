//! Sample both paths at the replay refresh ticks. A live stamp names the
//! transaction's source. The replay matcher infers the source from its pixels.
use super::{Row, percentile};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{fs, path::Path};

fn age(t: i64, next: Option<i64>) -> i64 {
    next.map_or(0, |n| (t - n).clamp(0, 500_000_000))
}

pub fn compare(dir: &Path) -> Result<()> {
    let source = fs::read_to_string(dir.join("replay"))
        .unwrap_or_else(|_| format!("{} 1", dir.file_name().unwrap().to_string_lossy()));
    let (profile, seed) = source.trim().split_once(' ').context("invalid replay metadata")?;
    let replay: Value = serde_json::from_reader(fs::File::open(dir.join("tests/harness/report.json"))?)?;
    ensure!(
        replay["inputs"]["profile"] == profile
            && replay["inputs"]["seed"] == seed.parse::<u64>()?
    );
    let m = &replay["metrics"];
    let changes = m["changes"]
        .as_array()
        .context("missing reference")?
        .iter()
        .map(|v| v["at_ns"].as_i64().context("capture"))
        .collect::<Result<Vec<_>>>()?;
    let frames = fs::read_to_string(dir.join("frames.csv"))?;
    let mut rows = frames.lines().map(Row::parse).collect::<Result<Vec<_>>>()?;
    rows.dedup_by_key(|r| r.0[1]);
    // Both ends of a simulator trial read the same machine's uptime. A
    // four-timestamp offset under asymmetric shaping introduces avoidable bias.
    let mut epoch = None;
    for r in &rows {
        ensure!(r.0[1] > 0, "invalid capture ID");
        let stamp = r.0[3] - changes.get(r.0[1] as usize - 1).context("missing change")?;
        ensure!(*epoch.get_or_insert(stamp) == stamp, "capture alignment");
    }
    let start = epoch.unwrap_or(0);
    let mut next = 0;
    let mut stamps = rows.iter().peekable();
    let mut ages = vec![];
    let timeline = replay["timeline"].as_array().context("missing timeline")?;
    ensure!(!timeline.is_empty() && !changes.is_empty(), "empty replay");
    for tick in timeline {
        let t = tick["at_ns"].as_i64().context("tick")?;
        while stamps.peek().is_some_and(|r| r.0[11] <= start + t) {
            next = stamps.next().unwrap().0[1] as usize;
        }
        ages.push(age(t, changes.get(next).copied()));
    }
    let frozen = ages.iter().filter(|&&a| a > 250_000_000).count() as f64 / ages.len() as f64;
    let lag = percentile(ages, 95);
    let log = fs::read_to_string(dir.join("relay.log"))?;
    let delivered = log
        .lines()
        .rev()
        .find(|l| l.contains(" down "))
        .and_then(|l| l.split_once("wire="))
        .context("missing relay totals")?
        .1
        .parse::<u64>()?;
    let replay_bytes = replay["down"]["flows"]["engine"]["delivered"]["wire"]
        .as_u64()
        .context("missing byte totals")?;
    let seconds = replay["inputs"]["duration_ms"].as_f64().context("duration")? / 1000.;
    let mbps = |bytes: u64| bytes as f64 * 8e-6 / seconds;
    println!(
        "| {profile} | {}/{} | {:.2} / {:.2} | {:.1} / {:.1} | {:.1} / {:.1} |",
        rows.len(),
        changes.len(),
        mbps(delivered),
        mbps(replay_bytes),
        lag,
        m["p95_timeliness_ms"].as_f64().context("lag")?,
        frozen * 100.,
        m["freezes"]["fraction"].as_f64().context("freeze")? * 100.
    );
    Ok(())
}

#[test]
fn freshness_counts_only_waiting_changes() {
    assert_eq!(age(200, None), 0);
    assert_eq!(age(200, Some(205)), 0);
    assert_eq!(age(200, Some(160)), 40);
    assert_eq!(age(900_000_000, Some(10)), 500_000_000);
}
