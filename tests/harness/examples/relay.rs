//! Duplex loopback bridge for --relay-test. Neither socket learns destinations
//! from incoming traffic. Each peer advertises its corresponding proxy port.
use anyhow::{Result, ensure};
use laminar_harness::{MS, accounting::Flow, network::Link, profile::Profile};
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, UdpSocket},
    path::Path,
    time::{Duration, Instant},
};

struct PathModel {
    link: Link,
    background: [u64; 2],
}
impl PathModel {
    fn advance(&mut self, now: u64, mut send: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        loop {
            let t = self
                .link
                .next()
                .min(self.background[0])
                .min(self.background[1]);
            if t > now {
                return Ok(());
            }
            if self.link.next() == t {
                for delivery in self.link.advance(t) {
                    if delivery.packet.flow == Flow::Engine {
                        send(&delivery.packet.data)?;
                    }
                }
            } else {
                let i = usize::from(t != self.background[0]);
                self.link.ingress(t, Flow::P0, vec![0; [60, 24][i]])?;
                self.background[i] += [20, 8][i] * MS;
            }
        }
    }
}
fn profile(name: &str, seed: u64) -> Result<Profile> {
    ensure!(matches!(
        name,
        "lan"
            | "wifi"
            | "wifi-start"
            | "replay"
            | "wifi-congested"
            | "derp-to-direct"
            | "handoff"
            | "handover"
            | "path-change"
            | "cell-good"
            | "cell-choppy"
            | "cell-severe"
            | "cell-fit"
            | "cell-fit80"
            | "cell-uplink"
            | "cell-step"
            | "cell-loss"
            | "lte-tmobile"
            | "lte-verizon"
    ));
    let (p, _) = Profile::load(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../profiles/{name}.toml")),
        seed,
    )?;
    Ok(p)
}
fn model(mut p: Profile, seed: u64, offset: u64) -> [PathModel; 2] {
    // Warm-up traffic uses the initial path. Schedule transitions relative
    // to the workload epoch, independent of pairing time.
    for cfg in [&mut p.down, &mut p.up] {
        for s in &mut cfg.steps {
            s.at_ms += offset;
        }
        for c in cfg
            .path_change
            .iter_mut()
            .chain(&mut cfg.additional_changes)
        {
            c.at_ms += offset;
        }
        for o in &mut cfg.outages {
            o.start_ms += offset;
            o.end_ms += offset;
        }
    }
    [
        PathModel {
            link: Link::new(p.down, seed, "down", false),
            background: [u64::MAX; 2],
        },
        PathModel {
            link: Link::new(p.up, seed, "up", p.strict_priority),
            background: [if p.inject_p0 { 0 } else { u64::MAX }; 2],
        },
    ]
}
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let profile = args.next().expect("relay PROFILE [SEED]");
    let seed = args.next().unwrap_or("1".into()).parse()?;
    // The harness establishes the connection before starting its link clock.
    // Optionally stress the handshake too, including oversized DTLS flights.
    let option = args.next();
    let cold = option.as_deref() == Some("--cold");
    // Optional disconnect trial. Stop synthetic voice/input at hangup,
    // retaining the profile, queued packets, loss process and link clock.
    let mut hangup = match option.as_deref() {
        Some("--hangup-ms") => Some(args.next().expect("milliseconds").parse::<u64>()?),
        _ => None,
    };
    let mut config = Some(self::profile(&profile, seed)?);
    if option.as_deref() == Some("--check") {
        return Ok(());
    }
    let mut paths = None;
    let epoch_ms = if option.as_deref() == Some("--epoch-ms") {
        args.next().expect("epoch milliseconds").parse::<u64>()?
    } else {
        0
    };
    let local = Ipv4Addr::LOCALHOST;
    // The paired comparison simulator uses a separate loopback port range.
    let base = if option.as_deref() == Some("--compare") {
        49862u16
    } else {
        49762
    };
    let peers = [(local, base), (local, base + 1)];
    let mut sockets = vec![];
    for i in 0..2 {
        let socket = UdpSocket::bind((local, base + 2 + i))?;
        socket.set_nonblocking(true)?;
        sockets.push(socket);
    }
    println!("Ready {profile} {seed}");
    let mut start = None;
    let mut report = [0; 2];
    let mut buf = [0; 2048];
    loop {
        let mut idle = true;
        for i in 0..2 {
            let socket = &sockets[1 - i];
            let packet = match socket.recv_from(&mut buf) {
                Ok((n, from)) if from == peers[i].into() && (1..=1500).contains(&n) => Some(n),
                Ok(_) => None,
                Err(e) if e.kind() == ErrorKind::WouldBlock => None,
                Err(e) => return Err(e.into()),
            };
            if let Some(n) = packet
                && start.is_none()
                && !cold
                && !(i == 0 && media(&buf[..n]))
            {
                sockets[i].send_to(&buf[..n], peers[1 - i])?;
                continue;
            }
            if packet.is_some() {
                start.get_or_insert_with(Instant::now);
            }
            let Some(epoch) = start else { continue };
            let path = &mut paths.get_or_insert_with(|| {
                let wall_ms = std::time::SystemTime::UNIX_EPOCH
                    .elapsed()
                    .unwrap()
                    .as_millis() as u64;
                let offset = epoch_ms.saturating_sub(wall_ms);
                println!("Workload offset {offset} ms");
                model(config.take().unwrap(), seed, offset)
            })[i];
            let now = epoch.elapsed().as_nanos() as u64;
            if i == 1 && hangup.is_some_and(|ms| now / MS >= ms) {
                path.background = [u64::MAX; 2];
                println!("{} up stopped synthetic P0", now / MS);
                hangup = None;
            }
            path.advance(now, |bytes| {
                sockets[i].send_to(bytes, peers[1 - i])?;
                Ok(())
            })?;
            if let Some(n) = packet {
                idle = false;
                path.link.datagram(now, buf[..n].to_vec())?;
            }
            if now >= report[i] {
                let c = &path.link.counts.flows[&Flow::Engine];
                println!(
                    "{} {} packets={} delivered={} loss={} queue={} wire={}",
                    now / MS,
                    ["down", "up"][i],
                    c.ingress.packets,
                    c.delivered.packets,
                    c.drops.loss.packets,
                    c.drops.queue.packets,
                    c.delivered.wire
                );
                report[i] = now + 100 * MS;
            }
        }
        if idle {
            std::thread::sleep(Duration::from_micros(100));
        }
    }
}

#[test]
fn wire_delay_and_bursty_service() -> Result<()> {
    for (name, delay) in [
        ("lan", 1),
        ("wifi", 7),
        ("cell-good", 25),
        ("cell-choppy", 35),
        ("cell-severe", 60),
    ] {
        let [mut path, mut up] = model(profile(name, 1)?, 1, 0);
        path.advance(0, |_| unreachable!())?;
        for _ in 0..20 {
            path.link.datagram(0, vec![0; 1000])?;
        }
        path.advance(delay * MS, |_| unreachable!())?;
        let mut count = 0;
        path.advance(2_000 * MS, |_| {
            count += 1;
            Ok(())
        })?;
        assert!(count > 0);
        assert_eq!(path.link.counts.flows[&Flow::Engine].ingress.wire, 20960);
        if delay >= 35 {
            assert!(count < 10);
        }
        up.advance(100 * MS, |_| unreachable!())?;
        assert_eq!(
            up.link.counts.flows[&Flow::P0].ingress.packets > 0,
            name != "lan"
        );
    }
    Ok(())
}

fn media(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && bytes[0] >> 6 == 2 && matches!(bytes[1] & 127, 98 | 99)
}
#[test]
fn cellular_stress_profiles_load() -> Result<()> {
    for name in [
        "cell-uplink",
        "cell-step",
        "cell-loss",
        "wifi-congested",
        "derp-to-direct",
        "handoff",
        "handover",
        "path-change",
    ] {
        model(profile(name, 1)?, 1, 0);
    }
    Ok(())
}

#[test]
fn start_on_first_protected_media() {
    assert!(!media(&[0; 20]));
    assert!(!media(&[22; 255]));
    let mut header = [128; 12];
    header[1] = 200;
    assert!(!media(&header));
    header[1] = 98;
    assert!(media(&header));
    header[1] = 99 | 128;
    assert!(media(&header));
}

#[test]
fn transitions_follow_workload_clock() -> Result<()> {
    let warmup = 4800;
    for (name, rates) in [
        (
            "wifi-congested",
            &[
                (16999, 30000),
                (17000, 2000),
                (26000, 30000),
                (40000, 2000),
                (48000, 30000),
            ][..],
        ),
        ("derp-to-direct", &[(14999, 1500), (15000, 30000)]),
        (
            "handoff",
            &[(17499, 30000), (17500, 1400), (41999, 1400), (42000, 30000)],
        ),
    ] {
        for mut path in model(profile(name, 1)?, 1, warmup) {
            for &(ms, kbps) in rates {
                let now = (warmup + ms) * MS;
                path.advance(now, |_| Ok(()))?;
                assert_eq!(path.link.rate(), kbps * 1000);
                if name == "handoff" && ms == 17500 {
                    for time in [now, now + 1499 * MS, now + 1500 * MS] {
                        path.advance(time, |_| Ok(()))?;
                        path.link.datagram(time, vec![0; 100])?;
                    }
                    assert_eq!(
                        path.link.counts.flows[&Flow::Engine].drops.outage.packets,
                        2
                    );
                }
            }
        }
    }
    Ok(())
}
