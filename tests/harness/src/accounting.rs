use crate::{OVERHEAD, SECOND};
use laminar_laminar::api::Stats;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Flow {
    Engine,
    P0,
    Cross,
}
#[derive(Serialize, Debug, Default, Copy, Clone)]
pub struct Bytes {
    pub packets: u64,
    pub payload: u64,
    pub wire: u64,
}
impl Bytes {
    fn add(&mut self, n: u64, overhead: u64) {
        self.packets += 1;
        self.payload += n;
        self.wire += n + overhead;
    }
}
#[derive(Serialize, Default)]
pub struct Bucket {
    pub ingress: Bytes,
    pub delivered: Bytes,
}
#[derive(Serialize, Default)]
pub struct Drops {
    pub mtu: Bytes,
    pub policer: Bytes,
    pub queue: Bytes,
    pub loss: Bytes,
    pub outage: Bytes,
    pub path_change: Bytes,
}
#[derive(Serialize, Default)]
pub struct Counts {
    pub ingress: Bytes,
    pub delivered: Bytes,
    pub drops: Drops,
    pub seconds: Vec<Bucket>,
    pub minutes: Vec<Bucket>,
    pub max_queue_ns: u64,
}
#[derive(Serialize)]
pub struct Accounting {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub udp: bool,
    pub flows: BTreeMap<Flow, Counts>,
    pub engine_classes: Stats,
}
impl Default for Accounting {
    fn default() -> Self {
        Self {
            udp: false,
            flows: [Flow::Engine, Flow::P0, Flow::Cross]
                .map(|f| (f, Counts::default()))
                .into(),
            engine_classes: Stats::default(),
        }
    }
}
#[derive(Clone, Copy)]
pub enum DropReason {
    Mtu,
    Policer,
    Queue,
    Loss,
    Outage,
    PathChange,
}
impl Counts {
    pub fn record(&mut self, t: u64, n: u64, overhead: u64, ingress: bool) {
        if ingress {
            self.ingress.add(n, overhead)
        } else {
            self.delivered.add(n, overhead)
        }
        for (series, period) in [
            (&mut self.seconds, SECOND),
            (&mut self.minutes, 60 * SECOND),
        ] {
            let i = (t / period) as usize;
            if series.len() <= i {
                series.resize_with(i + 1, Bucket::default);
            }
            if ingress {
                series[i].ingress.add(n, overhead)
            } else {
                series[i].delivered.add(n, overhead)
            }
        }
    }
    pub fn dropped(&mut self, reason: DropReason, n: u64, overhead: u64) {
        let d = &mut self.drops;
        match reason {
            DropReason::Mtu => &mut d.mtu,
            DropReason::Policer => &mut d.policer,
            DropReason::Queue => &mut d.queue,
            DropReason::Loss => &mut d.loss,
            DropReason::Outage => &mut d.outage,
            DropReason::PathChange => &mut d.path_change,
        }
        .add(n, overhead)
    }
}
impl Accounting {
    pub fn check(&mut self, classes: Stats) -> anyhow::Result<()> {
        let b = self.flows[&Flow::Engine].ingress;
        anyhow::ensure!(
            classes.payload() == b.payload as u128 && b.wire == b.payload + b.packets * OVERHEAD,
            "accounting error: engine classes total {} but emitted {} payload bytes",
            classes.payload(),
            b.payload
        );
        self.engine_classes = classes;
        Ok(())
    }
    pub fn finish(&mut self, end: u64) {
        for c in self.flows.values_mut() {
            c.seconds
                .resize_with((end / SECOND + 1) as usize, Bucket::default);
            c.minutes
                .resize_with((end / (60 * SECOND) + 1) as usize, Bucket::default);
        }
    }
}
