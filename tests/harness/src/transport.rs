//! The workload starts after negotiation. All subsequent traffic, including
//! RTCP, consent and data channel acknowledgments, traverses the two links.
use crate::{SECOND, accounting::Flow, network::Link};
use anyhow::Result;
use laminar_net::Peer;
use std::time::{Duration, Instant};
pub(crate) struct Transport {
    peer: Peer,
    remote: std::net::SocketAddr,
    start: Instant,
    pub submitted: u128,
}
impl Transport {
    fn time(&self, t: u64) -> Instant {
        self.start + Duration::from_nanos(t)
    }
    pub fn deadline(&self) -> u64 {
        self.peer
            .due
            .saturating_duration_since(self.start)
            .as_nanos() as u64
    }
}
impl Link {
    pub fn connect(links: &mut [Link; 2]) -> Result<()> {
        let (peers, start) = laminar_net::connected()?;
        let addresses = peers.each_ref().map(Peer::address);
        for (i, peer) in peers.into_iter().enumerate() {
            links[i].transport = Some(Box::new(Transport {
                peer,
                remote: addresses[1 - i],
                start,
                submitted: 0,
            }));
        }
        Ok(())
    }
    pub fn transmit(&mut self, t: u64, b: Vec<u8>, video: bool) -> Result<()> {
        if let Some(s) = self.transport.as_mut() {
            s.submitted += b.len() as u128;
            s.peer
                .send(s.time(t), &b, (t * 90000 / SECOND) as u32, video)?;
            self.service(t, None)?;
            Ok(())
        } else {
            self.ingress(t, Flow::Engine, b)
        }
    }
    pub fn service(&mut self, t: u64, b: Option<Vec<u8>>) -> Result<Vec<Vec<u8>>> {
        let Some(s) = self.transport.as_mut() else {
            return Ok(b.into_iter().collect());
        };
        let now = s.time(t);
        if let Some(data) = b {
            s.peer.receive(now, s.remote, &data)?;
        }
        let batch = s.peer.poll(now)?;
        for (_, data) in batch.udp {
            self.ingress(t, Flow::Engine, data)?;
        }
        Ok(batch.packets)
    }
    pub fn deadline(&self, now: u64) -> u64 {
        self.transport
            .as_ref()
            .map_or(u64::MAX, |s| s.deadline().max(now))
    }
}

#[test]
fn simulated_wire_includes_encryption_and_ip() -> Result<()> {
    let (cfg, _) = crate::profile::Profile::load(std::path::Path::new("../profiles/lan.toml"), 1)?;
    {
        let mut links = [
            Link::new(cfg.down.clone(), 1, "down", false),
            Link::new(cfg.up.clone(), 1, "up", false),
        ];
        Link::connect(&mut links)?;
        links[0].transmit(0, vec![17; 1200], false)?;
        let mut got = vec![];
        for t in (0..100_000_000).step_by(100_000) {
            for i in 0..2 {
                while links[i].next() <= t {
                    let at = links[i].next();
                    for d in links[i].advance(at) {
                        got.extend(links[1 - i].service(t, Some(d.packet.data))?);
                    }
                }
                got.extend(links[i].service(t, None)?);
            }
        }
        assert_eq!(got, vec![vec![17; 1200]]);
        let wire = links[0].counts.flows[&Flow::Engine].ingress;
        assert!(wire.payload > 1200);
        assert_eq!(wire.wire, wire.payload + 48 * wire.packets);
    }
    Ok(())
}
