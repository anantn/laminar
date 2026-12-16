//! One UDP path between a viewer and a host on loopback, with a condition's
//! rate, delay, queue and loss. `relay.rs` does the same for the comparison
//! tests' fixed ports and profiles.
//!
//!     link CONDITION.toml VIEWER_PORT HOST_SIDE_PORT
//!
//! Each line on stdin is the host's current port. Prints a line of totals for
//! each direction every 100 ms.
use anyhow::{Context, Result};
use laminar_harness::{MS, accounting::Flow, network::Link, profile::Profile};
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
    sync::atomic::{AtomicU16, Ordering::Relaxed},
    time::{Duration, Instant},
};

fn main() -> Result<()> {
    static HOST: AtomicU16 = AtomicU16::new(0);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [condition, ports @ ..] = &args[..] else { panic!("link CONDITION VIEWER HOST") };
    let (p, _) = Profile::load(Path::new(condition), 1)?;
    let mut links = [Link::new(p.up, 1, "up", false), Link::new(p.down, 1, "down", false)];
    let sockets = ports
        .iter()
        .map(|port| {
            let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, port.parse()?))?;
            s.set_nonblocking(true)?;
            Ok(s)
        })
        .collect::<Result<Vec<_>>>()?;
    std::thread::spawn(|| {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            HOST.store(line.trim().parse().unwrap(), Relaxed);
        }
        std::process::exit(0);
    });
    println!("ready");
    let mut viewer: Option<SocketAddr> = None;
    let (start, mut report) = (Instant::now(), 0);
    let mut buf = [0; 2048];
    loop {
        let mut idle = true;
        for i in 0..2 {
            let now = start.elapsed().as_nanos() as u64;
            let host = SocketAddr::from((Ipv4Addr::LOCALHOST, HOST.load(Relaxed)));
            let to = if i == 0 { Some(host).filter(|h| h.port() != 0) } else { viewer };
            while links[i].next() <= now {
                let at = links[i].next();
                for d in links[i].advance(at) {
                    if let Some(to) = to {
                        // Loopback refuses a peer that left. That is loss.
                        let _ = sockets[1 - i].send_to(&d.packet.data, to);
                    }
                }
            }
            match sockets[i].recv_from(&mut buf) {
                Ok((n, from)) => {
                    idle = false;
                    if i == 0 {
                        viewer = Some(from);
                    }
                    links[i].datagram(now, buf[..n].to_vec())?;
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::ConnectionRefused) => {}
                Err(e) => return Err(e).context("receive"),
            }
            if now >= report && i == 1 {
                report = now + 100 * MS;
                for (link, name) in links.iter().zip(["up", "down"]) {
                    let c = &link.counts.flows[&Flow::Engine];
                    println!(
                        "{} {name} packets={} loss={} queue={} wire={}",
                        now / MS,
                        c.ingress.packets,
                        c.drops.loss.packets,
                        c.drops.queue.packets,
                        c.delivered.wire
                    );
                }
            }
        }
        if idle {
            std::thread::sleep(Duration::from_micros(100));
        }
    }
}
