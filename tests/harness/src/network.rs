//! A link is an event source. Process its deadlines before ingress at the
//! same instant. A waiting packet has not yet consumed any server capacity.
use crate::{MS, OVERHEAD, SECOND, accounting::*, profile::*, stream};
use anyhow::{Result, ensure};
use rand_chacha::ChaCha8Rng;
use rand_core::RngCore;
use std::collections::{BTreeMap, VecDeque};

const NEVER: u64 = u64::MAX;
const BYTE: u128 = 8 * SECOND as u128; // one wire byte in bit-nanoseconds
fn draw(rng: &mut ChaCha8Rng, num: u64, den: u64) -> bool {
    (rng.next_u64() as u128) * (den as u128) < (num as u128) << 64
}
struct Weather {
    loss: ChaCha8Rng,
    bad: bool,
    phase: u64,
    digest: blake3::Hasher,
}
impl Weather {
    fn tick(&mut self, l: Loss, first: bool, active: bool) {
        // With stationary bad fraction p and mean bad run m, q(B->G)=1/m
        // and q(G->B)=p/((1-p)m). One draw per ms including idle periods.
        self.bad = if first || l.mean_burst_ms == 0 {
            draw(&mut self.loss, l.ppm, MILLION)
        } else if self.bad {
            !draw(&mut self.loss, 1, l.mean_burst_ms)
        } else {
            draw(&mut self.loss, l.ppm, (MILLION - l.ppm) * l.mean_burst_ms)
        };
        self.digest.update(&[self.bad as u8, active as u8]);
    }
}

#[derive(Clone, Debug)]
pub struct Packet {
    pub flow: Flow,
    pub data: Vec<u8>,
    pub entered: u64,
    overhead: u64,
}
impl Packet {
    fn payload(&self) -> u64 {
        self.data.len() as u64
    }
    fn wire(&self) -> u64 {
        self.payload() + self.overhead
    }
}
#[derive(Clone, Debug)]
pub struct Delivery {
    pub packet: Packet,
    pub tx: u64,
    pub time: u64,
}

pub struct Link {
    pub(crate) transport: Option<Box<crate::transport::Transport>>,
    cfg: LinkConfig,
    priority: bool,
    weather: Weather,
    jitter: ChaCha8Rng,
    pause: ChaCha8Rng,
    paused: bool,
    reorder: ChaCha8Rng,
    duplicate: ChaCha8Rng,
    tick: u64,
    step: usize,
    outage: usize,
    held: bool,
    blackhole: bool,
    tokens: u128,
    refilled: u64,
    fifo: VecDeque<Packet>,
    fast: VecDeque<Packet>,
    queued: u64,
    current: Option<Packet>,
    remaining: u128,
    updated: u64,
    trace_index: usize,
    trace_base: u64,
    last_delivery: u64,
    seq: u64,
    flight: BTreeMap<(u64, u64), Delivery>,
    pub counts: Accounting,
}
impl Link {
    pub fn new(cfg: LinkConfig, seed: u64, name: &str, priority: bool) -> Self {
        let rng = |key: &str| stream(seed, &format!("{name}/{key}"));
        let phase = cfg
            .burst
            .map_or(0, |b| rng("service").next_u64() % b.period_ms * MS);
        let weather = Weather {
            loss: rng("loss"),
            bad: false,
            phase,
            digest: blake3::Hasher::new(),
        };
        let tokens = cfg.policer.map_or(0, |p| p.burst_bytes as u128 * BYTE);
        Self {
            transport: None,
            cfg,
            priority,
            weather,
            jitter: rng("jitter"),
            pause: rng("pause"),
            paused: false,
            reorder: rng("reorder"),
            duplicate: rng("duplicate"),
            tick: 0,
            step: 0,
            outage: 0,
            held: false,
            blackhole: false,
            tokens,
            refilled: 0,
            fifo: VecDeque::new(),
            fast: VecDeque::new(),
            queued: 0,
            current: None,
            remaining: 0,
            updated: 0,
            trace_index: 0,
            trace_base: 0,
            last_delivery: 0,
            seq: 0,
            flight: BTreeMap::new(),
            counts: Accounting::default(),
        }
    }
    pub fn process_hash(&self) -> String {
        self.weather.digest.finalize().to_hex().to_string()
    }
    pub fn losing(&self) -> bool {
        self.weather.bad
    }
    pub fn active(&self, t: u64) -> bool {
        self.cfg.burst.is_none_or(|b| {
            (t + self.weather.phase) % (b.period_ms * MS) < b.period_ms * MS * b.duty / 100
        })
    }
    pub fn rate(&self) -> u64 {
        self.cfg.rate_bps
    }
    fn scale(&self) -> u128 {
        self.cfg.burst.map_or(100, |b| b.duty) as u128
    }
    fn speed(&self) -> u128 {
        if self.held || !self.active(self.updated) || self.cfg.trace.is_some() {
            0
        } else {
            self.cfg.rate_bps as u128 * 100
        }
    }
    fn opportunity(&self) -> u64 {
        self.cfg.trace.as_ref().map_or(NEVER, |tr| {
            self.trace_base + tr.timestamps_ns[self.trace_index]
        })
    }
    pub fn next(&self) -> u64 {
        let mut t = self.tick.min(self.opportunity());
        if let Some((&(arrival, _), _)) = self.flight.first_key_value() {
            t = t.min(arrival)
        }
        if let Some(b) = self.cfg.burst {
            let period = b.period_ms * MS;
            let pos = (self.updated + self.weather.phase) % period;
            let end = period * b.duty / 100;
            if pos < end {
                t = t.min(self.updated + (end - pos));
            }
        }
        let speed = self.speed();
        if self.current.is_some() && speed != 0 {
            t = t.min(self.updated + (self.remaining.div_ceil(speed) as u64));
        }
        t
    }
    fn flow(&mut self, f: Flow) -> &mut Counts {
        self.counts.flows.get_mut(&f).unwrap()
    }
    pub fn ingress(&mut self, t: u64, flow: Flow, data: Vec<u8>) -> Result<()> {
        let udp = flow == Flow::Engine && self.transport.is_some();
        self.enqueue(t, flow, data, udp)
    }
    /// A complete encrypted UDP datagram from a real socket. Charge the same
    /// IPv6 + UDP overhead as the in-process transport replay.
    pub fn datagram(&mut self, t: u64, data: Vec<u8>) -> Result<()> {
        self.enqueue(t, Flow::Engine, data, true)
    }
    fn enqueue(&mut self, t: u64, flow: Flow, data: Vec<u8>, udp: bool) -> Result<()> {
        // Transport mode receives complete encrypted datagrams here. The
        // 1200-byte engine limit is enforced before encapsulation.
        let limit = if udp { 1500 } else { 1200 };
        ensure!(
            (1..=limit).contains(&data.len()),
            "invalid payload length {} (must be 1..={limit})",
            data.len()
        );
        // Inner IPv4/UDP plus 32 bytes of SRTP framing for raw engine
        // events. WireGuard pads the inner IP packet to 16 bytes before
        // adding its 32-byte envelope and outer IPv4/UDP.
        let inner = data.len() as u64 + if udp { 28 } else { 60 };
        let overhead = if self.cfg.wireguard {
            inner.next_multiple_of(16) + 60 - data.len() as u64
        } else if udp {
            48
        } else {
            OVERHEAD
        };
        let p = Packet {
            entered: t,
            overhead,
            flow,
            data,
        };
        self.flow(flow).record(t, p.payload(), p.overhead, true);
        if self.cfg.wireguard && inner > 1280 {
            self.flow(flow)
                .dropped(DropReason::Mtu, p.payload(), p.overhead);
            return Ok(());
        }
        if self.blackhole {
            self.flow(flow)
                .dropped(DropReason::Outage, p.payload(), p.overhead);
            return Ok(());
        }
        if let Some(pol) = self.cfg.policer {
            self.tokens = (self.tokens + (t - self.refilled) as u128 * pol.rate_bps as u128)
                .min(pol.burst_bytes as u128 * BYTE);
            self.refilled = t;
            let charge = p.wire() as u128 * BYTE;
            if self.tokens < charge {
                self.flow(flow)
                    .dropped(DropReason::Policer, p.payload(), p.overhead);
                return Ok(());
            }
            self.tokens -= charge;
        }
        if self.queued + p.wire() > self.cfg.queue_bytes {
            self.flow(flow)
                .dropped(DropReason::Queue, p.payload(), p.overhead);
            return Ok(());
        }
        self.queued += p.wire();
        if self.priority && flow == Flow::P0 {
            self.fast.push_back(p)
        } else {
            self.fifo.push_back(p)
        }
        self.start(t);
        Ok(())
    }
    fn start(&mut self, t: u64) {
        if self.held || self.current.is_some() {
            return;
        }
        if let Some(p) = self.fast.pop_front().or_else(|| self.fifo.pop_front()) {
            self.queued -= p.wire();
            let c = self.flow(p.flow);
            c.max_queue_ns = c.max_queue_ns.max(t - p.entered);
            self.remaining = p.wire() as u128 * BYTE * self.scale();
            self.current = Some(p);
            self.updated = t;
        }
    }
    fn configure(&mut self, t: u64) {
        let ms = t / MS;
        if let Some(s) = self.cfg.steps.get(self.step).filter(|s| s.at_ms == ms) {
            self.cfg.rate_bps = s.rate_bps;
            self.step += 1;
        }
        let mut reset = t == 0;
        if let Some(c) = self.cfg.path_change.filter(|c| c.at_ms == ms) {
            self.cfg.path_change = if self.cfg.additional_changes.is_empty() {
                None
            } else {
                Some(self.cfg.additional_changes.remove(0))
            };
            self.cfg.rate_bps = c.rate_bps;
            self.cfg.delay_ms = c.delay_ms;
            if let Some(bytes) = c.queue_bytes {
                self.cfg.queue_bytes = bytes;
            }
            self.cfg.loss = c.loss;
            reset = true;
            if !c.keep_queue {
                while let Some(p) = self.fast.pop_front().or_else(|| self.fifo.pop_front()) {
                    self.flow(p.flow)
                        .dropped(DropReason::PathChange, p.payload(), p.overhead);
                }
                self.queued = 0;
            }
        }
        if self
            .cfg
            .outages
            .get(self.outage)
            .is_some_and(|o| o.end_ms == ms)
        {
            self.outage += 1;
        }
        let out = self
            .cfg
            .outages
            .get(self.outage)
            .is_some_and(|o| ms >= o.start_ms);
        if let Some(h) = self.cfg.hold {
            let (num, den) = if self.paused {
                (h.mean_ms - 1, h.mean_ms)
            } else {
                (h.ppm, (MILLION - h.ppm) * h.mean_ms)
            };
            self.paused = draw(&mut self.pause, num, den);
        }
        self.held = self.paused || out && self.cfg.outage_mode == Mode::Hold;
        self.blackhole = out && self.cfg.outage_mode == Mode::Drop;
        self.weather.tick(self.cfg.loss, reset, self.active(t));
        self.tick += MS;
    }
    fn depart(&mut self, t: u64) {
        let p = self.current.take().unwrap();
        if self.weather.bad {
            self.flow(p.flow)
                .dropped(DropReason::Loss, p.payload(), p.overhead);
            return;
        }
        let mut delay = self.cfg.delay_ms * MS;
        let spread = self.cfg.jitter_ms * MS;
        if spread != 0 {
            let offset = (self.jitter.next_u64() as u128 * (2 * spread + 1) as u128 >> 64) as u64;
            delay = (delay + offset).saturating_sub(spread);
        }
        let mut time = t + delay;
        // Independent propagation jitter can itself reorder packets.
        if self.cfg.reorder_ppm == 0 && spread == 0 {
            time = time.max(self.last_delivery)
        } else if self.cfg.reorder_ppm != 0
            && draw(&mut self.reorder, self.cfg.reorder_ppm, MILLION)
        {
            time += self.cfg.reorder_ms * MS
        }
        self.last_delivery = time;
        let d = Delivery {
            packet: p,
            time,
            tx: t,
        };
        if draw(&mut self.duplicate, self.cfg.duplicate_ppm, MILLION) {
            self.flight.insert((time, self.seq), d.clone());
            self.seq += 1;
        }
        self.flight.insert((time, self.seq), d);
        self.seq += 1;
    }
    fn replay(&mut self, t: u64) {
        while self.opportunity() == t {
            let tr = self.cfg.trace.as_ref().unwrap();
            let mut budget = tr.opportunity_bytes as u128 * BYTE * self.scale();
            self.trace_index += 1;
            if self.trace_index == tr.timestamps_ns.len() {
                self.trace_index = 0;
                self.trace_base += tr.timestamps_ns.last().unwrap();
            }
            while !self.held && budget > 0 && self.current.is_some() {
                let used = budget.min(self.remaining);
                self.remaining -= used;
                budget -= used;
                if self.remaining == 0 {
                    self.depart(t);
                    self.start(t);
                }
            }
            // Unspent opportunity bytes expire here.
        }
    }
    /// Advance exactly one deadline, returning arrivals in stable insertion order.
    pub fn advance(&mut self, t: u64) -> Vec<Delivery> {
        debug_assert_eq!(self.next(), t);
        let work = (t - self.updated) as u128 * self.speed();
        self.updated = t;
        let excess = work.saturating_sub(self.remaining);
        self.remaining = self.remaining.saturating_sub(work);
        if self.tick == t {
            self.configure(t);
        }
        // Completion coinciding with the start of a hold waits until resume.
        let completed = self.current.is_some() && self.remaining == 0 && !self.held;
        if completed {
            self.depart(t)
        }
        self.start(t);
        if completed && self.current.is_some() {
            self.remaining = self.remaining.saturating_sub(excess)
        }
        if self.cfg.trace.is_some() {
            self.replay(t);
        }
        let mut arrivals = Vec::new();
        while self
            .flight
            .first_key_value()
            .is_some_and(|(&(at, _), _)| at == t)
        {
            let (_, d) = self.flight.pop_first().unwrap();
            self.flow(d.packet.flow)
                .record(t, d.packet.payload(), d.packet.overhead, false);
            arrivals.push(d);
        }
        arrivals
    }
}
