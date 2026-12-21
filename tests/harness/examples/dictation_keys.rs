//! Does speech on the control channel hold up keys? Real peers, simulated time
//! and link. A key every 97 ms, alone and beside dictation packed as in
//! core/live/src/dictate.rs, plus the same speech without its pacing.
//! Usage: cargo run --release -p laminar-harness --example dictation_keys -- PROFILE.toml [SECONDS] [SEEDS]
use anyhow::Result;
use laminar_harness::{MS, accounting::Flow, network::Link, profile::Profile};
use std::{path::Path, time::Duration};

#[derive(Clone, Copy, PartialEq)]
enum Speech {
    None,
    Paced,
    Unpaced,
}
fn run(path: &Path, seed: u64, seconds: u64, speech: Speech) -> Result<Vec<u64>> {
    let (p, _) = Profile::load(path, seed)?;
    let mut links = [Link::new(p.up, seed, "up", false), Link::new(p.down, seed, "down", false)];
    let (mut peers, start) = laminar_net::connected()?;
    let addrs = [peers[0].address(), peers[1].address()];
    let (mut waiting, mut delays) = (0, vec![]);
    for ms in 0..seconds * 1000 + 3000 {
        let (t, now) = (ms * MS, start + Duration::from_millis(ms));
        let live = ms < seconds * 1000;
        // Opus at 24 kb/s is 60 bytes for each 20 ms, base64 in JSON.
        waiting += usize::from(live && speech != Speech::None && ms % 20 == 0);
        let key = live && ms % 97 == 50;
        // Speech goes ahead of a key pressed after it.
        while waiting > 0
            && (key
                || speech == Speech::Unpaced
                || waiting >= 5 && peers[0].control_backlog() <= 1000)
        {
            let n = waiting.min(12);
            waiting -= n;
            peers[0].control(&vec![b's'; 20 + n * 62 * 4 / 3])?;
        }
        if key {
            let mut data = format!("k{ms} ").into_bytes();
            data.resize(150, b' ');
            peers[0].control(&data)?;
        }
        for i in 0..2 {
            let batch = peers[i].poll(now)?;
            for (_, data) in batch.udp {
                links[i].ingress(t, Flow::Engine, data)?;
            }
            for data in batch.control {
                if data[0] == b'k' {
                    let sent = std::str::from_utf8(&data[1..])?.trim().parse::<u64>()?;
                    delays.push(ms - sent);
                }
            }
            while links[i].next() <= t {
                let due = links[i].next();
                for d in links[i].advance(due) {
                    peers[1 - i].receive(now, addrs[i], &d.packet.data)?;
                }
            }
        }
    }
    Ok(delays)
}
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("PROFILE.toml");
    let seconds = args.next().map_or(Ok(120), |s| s.parse())?;
    let seeds: u64 = args.next().map_or(Ok(12), |s| s.parse())?;
    println!(
        "{:<18}{:>7}{:>6}{:>6}{:>6}{:>7}{:>6}",
        "ms", "keys", "p50", "p95", "p99", "p99.9", "max"
    );
    for (name, speech) in [
        ("keys alone", Speech::None),
        ("with speech", Speech::Paced),
        ("speech unpaced", Speech::Unpaced),
    ] {
        let mut all = vec![];
        for seed in 1..=seeds {
            all.extend(run(Path::new(&path), seed, seconds, speech)?);
        }
        all.sort_unstable();
        let at = |q: f64| all[((all.len() - 1) as f64 * q) as usize];
        println!(
            "{name:<18}{:>7}{:>6}{:>6}{:>6}{:>7}{:>6}",
            all.len(),
            at(0.5),
            at(0.95),
            at(0.99),
            at(0.999),
            at(1.)
        );
    }
    Ok(())
}
