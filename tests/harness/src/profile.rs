use crate::{MS, hash, stream};
use anyhow::{Context, Result, ensure};
use rand_core::RngCore;
use serde::{Deserialize, Deserializer, Serialize};
use std::{fs, path::Path};

pub const MILLION: u64 = 1_000_000;
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Hold,
    Drop,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outage {
    pub start_ms: u64,
    pub end_ms: u64,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub at_ms: u64,
    pub rate_bps: u64,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    /// Optional new queue limit in bytes, applied with the path change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_bytes: Option<u64>,
    // Replay can sample one path many times without losing queued packets.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_queue: bool,
    pub at_ms: u64,
    pub rate_bps: u64,
    pub delay_ms: u64,
    pub loss: Loss,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Loss {
    pub ppm: u64,
    pub mean_burst_ms: u64,
} // zero selects independent random ticks
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policer {
    pub rate_bps: u64,
    pub burst_bytes: u64,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hold {
    pub mean_ms: u64, // exponential
    pub ppm: u64,     // of the time
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Burst {
    pub period_ms: u64,
    pub duty: u64,
} // percent
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cross {
    pub rate_bps: u64,
    pub payload: u64,
    pub on_ms: u64,
    pub off_ms: u64,
}
fn budget() -> u64 {
    1504
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    #[serde(skip_serializing)]
    pub file: String,
    #[serde(default = "budget")]
    pub opportunity_bytes: u64,
    #[serde(skip_deserializing)]
    pub timestamps_ns: Vec<u64>,
    #[serde(skip_deserializing)]
    pub hash: String,
}
// Require a decision for every optional stage. A bare true would leave its
// parameters unspecified, so only false and complete tables are valid.
fn stage<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stage<T> {
        Switch(bool),
        Enabled(T),
    }
    match Stage::deserialize(d)? {
        Stage::Switch(false) => Ok(None),
        Stage::Switch(true) => Err(serde::de::Error::custom(
            "enabled stage requires a parameter table",
        )),
        Stage::Enabled(value) => Ok(Some(value)),
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkConfig {
    /// Independent uniform propagation offset in ±ms, clamped at zero delay.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub jitter_ms: u64,
    /// Random pauses in service. Packets wait and leave in order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<Hold>,
    /// IPv4 inner and outer with a 1280-byte inner path MTU.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wireguard: bool,
    pub rate_bps: u64,
    pub delay_ms: u64,
    pub loss: Loss,
    #[serde(skip_serializing)]
    pub queue_ms: Option<u64>,
    #[serde(default)]
    pub queue_bytes: u64,
    pub steps: Vec<Step>,
    #[serde(deserialize_with = "stage")]
    pub burst: Option<Burst>,
    #[serde(deserialize_with = "stage")]
    pub trace: Option<Trace>,
    pub outage_mode: Mode,
    pub outages: Vec<Outage>,
    #[serde(deserialize_with = "stage")]
    pub path_change: Option<Change>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_changes: Vec<Change>,
    pub reorder_ppm: u64,
    pub reorder_ms: u64,
    pub duplicate_ppm: u64,
    #[serde(deserialize_with = "stage")]
    pub policer: Option<Policer>,
    #[serde(deserialize_with = "stage")]
    pub cross: Option<Cross>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub down: LinkConfig,
    pub up: LinkConfig,
    pub inject_p0: bool,
    pub strict_priority: bool,
    #[serde(skip_serializing)]
    family: Option<Family>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Family {
    down_rate_bps: Option<[u64; 2]>,
    up_rate_bps: Option<[u64; 2]>,
    down_loss_ppm: Option<[u64; 2]>,
    up_loss_ppm: Option<[u64; 2]>,
    outage_start_ms: Option<[u64; 2]>,
}
fn valid_rate(rate: u64) -> bool {
    (1..=1_000_000_000_000).contains(&rate)
}
fn validate_loss(l: Loss) -> Result<()> {
    ensure!(
        l.ppm <= MILLION && l.mean_burst_ms <= 1_000_000,
        "invalid loss"
    );
    if l.mean_burst_ms != 0 {
        ensure!(
            l.ppm <= (MILLION - l.ppm) * l.mean_burst_ms,
            "impossible GE transition probability"
        )
    }
    Ok(())
}
impl Profile {
    pub fn load(path: &Path, seed: u64) -> Result<(Self, String)> {
        let data =
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut p: Self = toml::from_str(&data)?;
        if let Some(f) = p.family.take() {
            let mut rng = stream(seed, "profile-family");
            let mut draw = |range: Option<[u64; 2]>, old: u64| -> Result<u64> {
                let Some([lo, hi]) = range else {
                    return Ok(old);
                };
                ensure!(lo <= hi && hi < u64::MAX, "invalid family range");
                Ok(lo + ((rng.next_u64() as u128 * (hi - lo + 1) as u128) >> 64) as u64)
            };
            p.down.rate_bps = draw(f.down_rate_bps, p.down.rate_bps)?;
            p.up.rate_bps = draw(f.up_rate_bps, p.up.rate_bps)?;
            p.down.loss.ppm = draw(f.down_loss_ppm, p.down.loss.ppm)?;
            p.up.loss.ppm = draw(f.up_loss_ppm, p.up.loss.ppm)?;
            if f.outage_start_ms.is_some() {
                let at = draw(f.outage_start_ms, 0)?;
                ensure!(
                    !p.down.outages.is_empty() || !p.up.outages.is_empty(),
                    "family requires outage"
                );
                for o in [&mut p.down, &mut p.up]
                    .into_iter()
                    .filter_map(|l| l.outages.first_mut())
                {
                    o.end_ms = at
                        .checked_add(o.end_ms.saturating_sub(o.start_ms))
                        .context("outage overflow")?;
                    o.start_ms = at;
                }
            }
        }
        for l in [&mut p.down, &mut p.up] {
            l.resolve(path.parent().unwrap())?;
        }
        Ok((p, hash(data.as_bytes())))
    }
}
fn is_zero(v: &u64) -> bool {
    *v == 0
}

impl LinkConfig {
    fn resolve(&mut self, dir: &Path) -> Result<()> {
        ensure!(
            valid_rate(self.rate_bps)
                && self.delay_ms <= u32::MAX as u64
                && self.jitter_ms <= u32::MAX as u64,
            "invalid link rate/delay"
        );
        ensure!(
            self.hold
                .is_none_or(|h| (1..=10_000).contains(&h.mean_ms) && h.ppm < 500_000),
            "invalid hold"
        );
        validate_loss(self.loss)?;
        if let Some(ms) = self.queue_ms.take() {
            ensure!(self.queue_bytes == 0, "set only one queue depth");
            self.queue_bytes =
                u64::try_from((self.rate_bps as u128 * ms as u128 / 8000).max(4500))?;
        }
        ensure!(self.queue_bytes > 0, "missing queue depth");
        ensure!(
            self.duplicate_ppm <= MILLION
                && self.reorder_ppm <= MILLION
                && self.reorder_ms <= u32::MAX as u64,
            "invalid duplicate/reorder"
        );
        let mut last = 0;
        for s in &self.steps {
            ensure!(
                valid_rate(s.rate_bps) && s.at_ms > last && s.at_ms <= u32::MAX as u64,
                "invalid step"
            );
            last = s.at_ms;
        }
        last = 0;
        for o in &self.outages {
            ensure!(
                o.start_ms >= last && o.start_ms < o.end_ms && o.end_ms <= u32::MAX as u64,
                "invalid outage"
            );
            last = o.end_ms;
        }
        ensure!(
            self.additional_changes.is_empty() || self.path_change.is_some(),
            "missing first path change"
        );
        let mut previous = None;
        for c in self.path_change.iter().chain(&self.additional_changes) {
            ensure!(
                previous.is_none_or(|t| t < c.at_ms),
                "unordered path changes"
            );
            previous = Some(c.at_ms);
            ensure!(
                valid_rate(c.rate_bps)
                    && c.queue_bytes != Some(0)
                    && c.delay_ms <= u32::MAX as u64
                    && c.at_ms <= u32::MAX as u64,
                "invalid path change"
            );
            validate_loss(c.loss)?;
        }
        if let Some(b) = self.burst {
            ensure!(
                (1..=1_000_000).contains(&b.period_ms) && (1..=100).contains(&b.duty),
                "invalid burst"
            );
        }
        if let Some(p) = self.policer {
            ensure!(
                valid_rate(p.rate_bps) && p.burst_bytes > 0,
                "invalid policer"
            );
        }
        if let Some(c) = self.cross {
            ensure!(
                valid_rate(c.rate_bps)
                    && (1..=1200).contains(&c.payload)
                    && c.on_ms > 0
                    && c.on_ms <= u32::MAX as u64
                    && c.off_ms <= u32::MAX as u64,
                "invalid cross flow"
            );
        }
        if let Some(tr) = &mut self.trace {
            ensure!(
                tr.opportunity_bytes > 0
                    && self.burst.is_none()
                    && self.steps.is_empty()
                    && self.path_change.is_none(),
                "trace requires a standalone rate server"
            );
            let data = fs::read_to_string(dir.join(&tr.file))?;
            tr.hash = hash(data.as_bytes());
            for line in data.lines() {
                let t = line.trim().parse::<u32>()? as u64 * MS;
                ensure!(
                    tr.timestamps_ns.last().is_none_or(|&prev| prev <= t),
                    "unsorted opportunity trace"
                );
                tr.timestamps_ns.push(t);
            }
            ensure!(
                tr.timestamps_ns.last().is_some_and(|&t| t > 0),
                "empty or zero-duration trace"
            );
        }
        Ok(())
    }
}
