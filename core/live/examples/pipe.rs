//! What does a large copy do to the picture and to keys? Real peers, simulated
//! time and link. Pictures come 60 times a second at a share of the link's
//! rate, a key goes every 97 ms on the control channel, and a file that never
//! ends goes one way, as in clip.rs.
//! Usage: cargo run --release -p laminar-live --example pipe -- PROFILE.toml MBPS [SECONDS] [SEEDS]
use anyhow::Result;
use laminar_harness::{MS, accounting::Flow, network::Link, profile::Profile};
use laminar_live::pipe::{self, Pipe};
use std::{path::Path, time::Duration};

#[derive(Clone, Copy, PartialEq)]
enum File {
    None,
    Down,
    Up,
}
#[derive(Default)]
struct Found {
    pictures: Vec<f64>,
    /// Ordered messages without copies, to the host and to the viewer.
    ordered: [Vec<f64>; 2],
    /// The first of a key and its copies on plain packets, as in motion.rs.
    fast: Vec<f64>,
    lost: usize,
    sent: usize,
    file: usize,
}
fn run(path: &Path, seed: u64, seconds: u64, rate: f64, file: File) -> Result<Found> {
    const STEPS: u64 = 2; // a step is half a millisecond
    let (p, _) = Profile::load(path, seed)?;
    let link = p.down.rate_bps;
    let mut links = [Link::new(p.up, seed, "up", false), Link::new(p.down, seed, "down", false)];
    let (mut peers, start) = laminar_net::connected()?;
    let addrs = [peers[0].address(), peers[1].address()];
    let mut pipes = [Pipe::default(), Pipe::default()];
    let mut found = Found::default();
    let mut pictured = laminar_laminar::api::Stats::default();
    let (mut copies, mut pressed) = (vec![], std::collections::BTreeSet::new());
    let mut arrived: [Vec<Vec<u8>>; 2] = Default::default();
    // KEYS=calm: as if clip.rs didn't know of the keys, for the rate between them.
    let typing = std::env::var("KEYS").as_deref() != Ok("calm");
    let packets = ((rate / 8. / 60. / 1150.).round() as usize).max(1);
    let (mut have, mut next, mut number) = (std::collections::BTreeMap::new(), 0, 0u64);
    for step in 0..(seconds * 1000 + 1500) * STEPS {
        let (t, now) = (step * MS / STEPS, start + Duration::from_micros(step * 1000 / STEPS));
        // The first second and a half is for the file to find its rate.
        let count = t > 1500 * MS && t < seconds * 1000 * MS;
        if t >= next && t < seconds * 1000 * MS {
            next += 1_000_000_000 / 60;
            number += 1;
            for i in 0..packets {
                let mut data = vec![0; 1150];
                data[..8].copy_from_slice(&number.to_le_bytes());
                data[8..16].copy_from_slice(&t.to_le_bytes());
                data[16] = i as u8;
                peers[1].send(now, &data, number as u32, true)?;
            }
            pictured.video += 1150 * packets as u64;
            pipes[1].picture(t, &pictured, link);
            found.sent += usize::from(count);
        }
        if step % (97 * STEPS) == 50 && t < seconds * 1000 * MS {
            let mut data = format!("{t} ").into_bytes();
            data.resize(150, b' ');
            peers[0].control(&data)?;
            peers[1].control(&data)?;
            if typing {
                pipes.iter_mut().for_each(|p| p.typed(t));
            }
            copies.push((t, 0));
        }
        for (sent, n) in &mut copies {
            if *n < 6 && t >= *sent + *n * 30 * MS {
                let mut data = vec![255; 60];
                data[8..16].copy_from_slice(&sent.to_le_bytes());
                peers[0].send(now, &data, 0, false)?;
                *n += 1;
            }
        }
        copies.retain(|c| c.1 < 6);
        // A link takes nothing new before it has done what was due by now.
        for (i, link) in links.iter_mut().enumerate() {
            while link.next() <= t {
                let due = link.next();
                arrived[1 - i].extend(link.advance(due).into_iter().map(|d| d.packet.data));
            }
        }
        let from = usize::from(file != File::Up);
        for (i, pipe) in pipes.iter_mut().enumerate() {
            let busy = file != File::None && i == from;
            while let Some(b) = pipe.send(t, || Ok(busy.then(|| vec![0; 16 << 10])))? {
                peers[i].send(now, &b, 0, false)?;
            }
        }
        for i in 0..2 {
            // Every datagram is handled before the next, as in Live::transport.
            let mut batch = peers[i].poll(now)?;
            for data in std::mem::take(&mut arrived[i]) {
                peers[i].receive(now, addrs[1 - i], &data)?;
                let more = peers[i].poll(now)?;
                batch.udp.extend(more.udp);
                batch.packets.extend(more.packets);
                batch.control.extend(more.control);
            }
            for (_, data) in batch.udp {
                links[i].ingress(t, Flow::Engine, data)?;
            }
            for data in batch.packets {
                if let Some(b) = data.strip_prefix(pipe::SEEN) {
                    pipes[i].seen(t, b)?;
                    continue;
                } else if let Some(b) = data.strip_prefix(pipe::DATA) {
                    let got = pipes[i].data(t, b)?.iter().map(Vec::len).sum::<usize>();
                    found.file += if count { got } else { 0 };
                    continue;
                }
                let number = u64::from_le_bytes(data[..8].try_into()?);
                let sent = u64::from_le_bytes(data[8..16].try_into()?);
                if i == 1 {
                    if pressed.insert(sent) && sent > 1500 * MS {
                        found.fast.push((t - sent) as f64 / 1e6);
                    }
                    continue;
                }
                let n = have.entry(number).or_insert(0);
                *n += 1;
                if *n == packets && sent > 1500 * MS {
                    found.pictures.push((t - sent) as f64 / 1e6);
                }
            }
            for data in batch.control {
                let sent = std::str::from_utf8(&data)?.trim().parse::<u64>()?;
                if sent > 1500 * MS {
                    found.ordered[1 - i].push((t - sent) as f64 / 1e6);
                }
                if i == 1 && pressed.insert(sent) && sent > 1500 * MS {
                    found.fast.push((t - sent) as f64 / 1e6);
                }
            }
        }
    }
    found.lost = found.sent.saturating_sub(found.pictures.len());
    Ok(found)
}
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("PROFILE.toml");
    let rate = args.next().expect("MBPS").parse::<f64>()? * 1e6;
    let seconds: u64 = args.next().map_or(Ok(10), |s| s.parse())?;
    let seeds: u64 = args.next().map_or(Ok(4), |s| s.parse())?;
    println!(
        "{path}, pictures at {:.1} Mb/s\n{:<10}{:>28}{:>12}{:>28}{:>28}{:>28}{:>9}",
        rate / 1e6, "file", "picture ms p50 p95 p99", "incomplete", "key ms p50 p95 p99", "ordered up p50 p95 p99", "ordered down p50 p95 p99", "Mb/s"
    );
    for (name, file) in
        [("none", File::None), ("down", File::Down), ("up", File::Up)]
    {
        let mut all = Found::default();
        let runs: Vec<_> = std::thread::scope(|s| {
            let started: Vec<_> = (1..=seeds)
                .map(|seed| s.spawn({ let path = &path; move || run(Path::new(path), seed, seconds, rate, file) }))
                .collect();
            started.into_iter().map(|t| t.join().unwrap()).collect::<Result<_>>()
        })?;
        for r in runs {
            all.pictures.extend(r.pictures);
            for (all, r) in all.ordered.iter_mut().zip(r.ordered) {
                all.extend(r);
            }
            all.fast.extend(r.fast);
            all.lost += r.lost;
            all.sent += r.sent;
            all.file += r.file;
        }
        let at = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            let q = |q: f64| v.get((v.len().max(1) - 1) * (q * 100.) as usize / 100).copied().unwrap_or(f64::NAN);
            format!("{:>8.1}{:>8.1}{:>8.1}", q(0.5), q(0.95), q(0.99))
        };
        println!(
            "{name:<10}{:>28}{:>11.1}%{:>28}{:>28}{:>28}{:>9.1}",
            at(&mut all.pictures),
            all.lost as f64 * 100. / all.sent.max(1) as f64,
            at(&mut all.fast),
            at(&mut all.ordered[0]),
            at(&mut all.ordered[1]),
            all.file as f64 * 8. / 1e6 / ((seconds as f64 - 1.5) * seeds as f64)
        );
    }
    Ok(())
}
