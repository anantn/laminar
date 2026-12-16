use crate::{
    MS, OVERHEAD, SECOND,
    accounting::Flow,
    engine::*,
    hash,
    media::Media,
    metrics::{Metrics, Size},
    network::Link,
    profile::{Cross, Profile},
    scoring,
    source::{Image, Playback},
    stream, viewer,
};
use anyhow::{Context, Result, bail, ensure};
use laminar_laminar::api::{NONE, Op, SRGB, Stats, Stream};
use rand_core::RngCore;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

#[derive(Clone, Serialize)]
pub struct Options {
    pub engine: String,
    #[serde(skip_serializing)]
    pub params: String,
    pub source: String,
    pub profile: String,
    pub seed: u64,
    pub duration_ms: u64,
    pub settle_ms: u64,
    pub hz: u64,
}
#[derive(Serialize)]
struct Charge {
    endpoint: &'static str,
    call: &'static str,
    at_ns: u64,
    until_ns: u64,
    ops: Vec<Op>,
}
#[derive(Deserialize)]
struct Model {
    ns_per_unit: BTreeMap<String, u64>,
}
struct Meter {
    rates: BTreeMap<u32, u64>,
    log: Vec<Charge>,
    at: u64,
    calls: usize,
}
impl Meter {
    fn load(data: &str) -> Result<Self> {
        let m: Model = toml::from_str(data)?;
        let mut rates = BTreeMap::new();
        for (k, v) in m.ns_per_unit {
            rates.insert(k.parse()?, v);
        }
        Ok(Self {
            rates,
            log: vec![],
            at: 0,
            calls: 0,
        })
    }
    fn charge(
        &mut self,
        t: u64,
        endpoint: &'static str,
        call: &'static str,
        ops: Vec<Op>,
    ) -> Result<u64> {
        if t != self.at {
            self.at = t;
            self.calls = 0;
        }
        self.calls += 1;
        ensure!(
            self.calls <= 65536,
            "engine livelock at {t} ns: too many calls (poll or next_wakeup <= now)"
        );
        let mut until = t;
        for op in &ops {
            let rate = self
                .rates
                .get(&op.op_id)
                .context("unknown cost model operation")?;
            until = until
                .checked_add(rate.checked_mul(op.units).context("cost overflow")?)
                .context("time overflow")?;
        }
        if !ops.is_empty() {
            self.log.push(Charge {
                endpoint,
                call,
                at_ns: t,
                until_ns: until,
                ops,
            })
        }
        Ok(until)
    }
}
enum Input {
    Frame(Image),
    Packet(Vec<u8>),
}
struct Endpoint {
    name: &'static str,
    engine: Engine,
    inbox: VecDeque<Input>,
    free: u64,
    pending: Option<Output>,
    wake: u64,
    query: bool,
    poll: bool,
    ready: Option<(Vec<u8>, u32, u32)>,
    classes: BTreeMap<usize, Stats>,
}
impl Endpoint {
    fn new(name: &'static str, engine: Engine, r: Reply, m: &mut Meter) -> Result<Self> {
        let free = m.charge(0, name, "create", r.ops)?;
        Ok(Self {
            name,
            engine,
            inbox: VecDeque::new(),
            free,
            pending: Some(r.output),
            wake: NONE,
            query: true,
            poll: false,
            ready: None,
            classes: BTreeMap::new(),
        })
    }
    fn next(&self, now: u64) -> u64 {
        if self.pending.is_some() || !self.inbox.is_empty() || self.query || self.poll {
            return self.free.max(now);
        }
        self.wake.max(now)
    }
    fn begin(&mut self, t: u64, call: &'static str, r: Reply, m: &mut Meter) -> Result<()> {
        self.free = m.charge(t, self.name, call, r.ops)?;
        self.pending = Some(r.output);
        Ok(())
    }
    fn release(&mut self, t: u64, link: &mut Link) -> Result<()> {
        match self.pending.take().unwrap() {
            Output::Done => {}
            Output::Packet(b) => {
                self.poll = !b.is_empty();
                if self.poll {
                    // Snapshot cumulative classes at release, including polls
                    // whose modeled cost crossed a second boundary.
                    let snapshot = self.engine.call(Call::Stats)?;
                    ensure!(snapshot.ops.is_empty(), "diagnostic stats must be free");
                    let video = if let Output::Stats(stats) = snapshot.output {
                        let video =
                            stats.video > self.classes.last_key_value().map_or(0, |(_, v)| v.video);
                        self.classes.insert((t / SECOND) as usize, stats);
                        video
                    } else {
                        false
                    };
                    link.transmit(t, b, video)?;
                }
            }
            Output::Wake(at) => self.wake = at,
            Output::Frame(Some(frame)) => self.ready = Some(frame),
            Output::Frame(None) => {}
            Output::Stats(_) => unreachable!(),
        }
        Ok(())
    }
    // Release first, then re-query every wakeup before doing any further
    // work. Draining poll takes precedence over the next queued input.
    fn pump(&mut self, t: u64, link: &mut Link, m: &mut Meter) -> Result<()> {
        while self.next(t) == t {
            if self.pending.is_some() {
                self.release(t, link)?;
                continue;
            }
            let (name, r) = if self.query {
                self.query = false;
                ("next_wakeup", self.engine.call(Call::Wake)?)
            } else if self.poll || self.wake <= t {
                self.query = true;
                ("poll", self.engine.call(Call::Poll(t))?)
            } else {
                self.query = true;
                self.poll = true;
                match self.inbox.pop_front().unwrap() {
                    Input::Packet(b) => ("on_packet", self.engine.call(Call::Packet(t, b))?),
                    Input::Frame(f) => ("on_frame", self.engine.call(Call::Frame(t, &f))?),
                }
            };
            self.begin(t, name, r, m)?;
        }
        Ok(())
    }
    fn finish(&mut self, t: u64, m: &mut Meter) -> Result<Stats> {
        let r = self.engine.call(Call::Stats)?;
        m.charge(t, self.name, "stats", r.ops)?;
        let Output::Stats(stats) = r.output else {
            bail!("invalid stats")
        };
        Ok(stats)
    }
}

#[derive(Serialize)]
struct Sample {
    at_ns: u64,
    hash: String,
    colour: u32,
    updated: bool,
    busy: bool,
}
#[derive(Default, Serialize)]
struct Presentation {
    #[serde(skip)]
    committed: u32,
    samples: Vec<Sample>,
    updated: u64,
    repeated: u64,
    busy: u64,
}
impl Presentation {
    fn vsync(
        &mut self,
        t: u64,
        rx: &mut Endpoint,
        link: &mut Link,
        m: &mut Meter,
        display: &mut (String, u32, Arc<Vec<u8>>),
    ) -> Result<bool> {
        let busy = rx.free > t;
        if !busy {
            let r = rx.engine.call(Call::Present(t))?;
            rx.query = true;
            rx.begin(t, "present", r, m)?;
            if rx.free == t {
                rx.release(t, link)?
            }
        }
        // A charged present becomes eligible on the first free vsync after
        // completion. An already busy receiver always repeats its last sample.
        let frame = if busy { None } else { rx.ready.take() };
        let updated = frame.is_some();
        let mut changed = false;
        if let Some(f) = frame {
            changed =
                f.0.as_chunks::<4>()
                    .0
                    .iter()
                    .zip(display.2.as_chunks::<4>().0)
                    .any(|(l, r)| l[..3] != r[..3]);
            self.committed = f.2;
            *display = (hash(&f.0), f.1, Arc::new(f.0));
            self.updated += 1
        } else {
            self.repeated += 1
        }
        self.busy += busy as u64;
        self.samples.push(Sample {
            at_ns: t,
            hash: display.0.clone(),
            colour: display.1,
            updated,
            busy,
        });
        Ok(changed)
    }
}

struct Competitor {
    cfg: Cross,
    phase: u64,
    next: u64,
    index: u64,
}
impl Competitor {
    fn new(cfg: Cross, seed: u64, name: &str) -> Self {
        let mut rng = stream(seed, &format!("{name}/cross"));
        let phase = rng.next_u64() % ((cfg.on_ms + cfg.off_ms) * MS);
        let next = rng.next_u64() % ((cfg.payload + OVERHEAD) * 8 * SECOND).div_ceil(cfg.rate_bps);
        Self {
            cfg,
            phase,
            next,
            index: 0,
        }
    }
    fn send(&mut self, t: u64, l: &mut Link) -> Result<()> {
        let c = self.cfg;
        if (t + self.phase) % ((c.on_ms + c.off_ms) * MS) < c.on_ms * MS {
            l.ingress(t, Flow::Cross, vec![0; c.payload as usize])?;
        }
        // Carry the fractional interval instead of rounding it every packet.
        let bits = (c.payload + OVERHEAD) * 8 * SECOND;
        let rem = (self.index as u128 * bits as u128 % c.rate_bps as u128) as u64;
        self.index += 1;
        self.next += (bits + rem) / c.rate_bps;
        Ok(())
    }
}
fn profile_path(name: &str) -> PathBuf {
    let path = Path::new(name);
    if path.extension().is_some() {
        path.to_owned()
    } else {
        Path::new("tests/profiles").join(format!("{name}.toml"))
    }
}
pub fn run(mut opt: Options, folder: &Path, matrix: bool, video: bool) -> Result<PathBuf> {
    let started = Instant::now();
    ensure!(
        (1..=1000).contains(&opt.hz) && opt.settle_ms <= 86_400_000,
        "invalid hz or settle interval"
    );
    if opt.engine == "freeze" && opt.params.is_empty() {
        opt.params = opt.duration_ms.div_ceil(2).to_string();
    }
    let mut source = Playback::open(&opt.source, opt.duration_ms, opt.seed)?;
    let spec = source.spec();
    let (width, height) = source.dimensions();
    let path = profile_path(&opt.profile);
    let (profile, profile_hash) = Profile::load(&path, opt.seed)?;
    opt.profile = path
        .file_stem()
        .context("profile name")?
        .to_string_lossy()
        .to_string();
    let table = fs::read_to_string("tests/profiles/cost-model.toml")?;
    let mut meter = Meter::load(&table)?;
    let version = env!("CARGO_PKG_VERSION");
    let mut hashes = serde_json::json!({"profile":profile_hash,"sender_params":hash(opt.params.as_bytes()),"cost_model":hash(table.as_bytes()),
        "harness_version":hash(version.as_bytes()),"engine":hash(&fs::read(std::env::current_exe()?)?)});
    if matches!(source, Playback::Trace(_)) {
        hashes["trace"] = hash(&serde_json::to_vec(&spec)?).into();
    }
    let gates = fs::read_to_string("tests/profiles/gates.toml")?;
    hashes["gates"] = hash(gates.as_bytes()).into();
    let rtp = opt.engine == "laminar" || profile.down.wireguard || profile.up.wireguard;
    if rtp {
        hashes["transport"] = "rtp".into();
    }
    let id = hash(&serde_json::to_vec(&(&opt, &hashes, &profile))?);
    let mut links = [
        Link::new(profile.down.clone(), opt.seed, "down", false),
        Link::new(profile.up.clone(), opt.seed, "up", profile.strict_priority),
    ];
    if rtp {
        Link::connect(&mut links)?;
    }
    let mut cross = [
        profile
            .down
            .cross
            .map(|c| Competitor::new(c, opt.seed, "down")),
        profile.up.cross.map(|c| Competitor::new(c, opt.seed, "up")),
    ];
    let mut p0 = [if profile.inject_p0 { 0 } else { NONE }; 2];
    let stream = Stream {
        width,
        height,
        surface_id: 1,
    };
    let [(s, sc), (r, rc)] = Engine::pair(&opt.engine, opt.params.as_bytes(), stream)?;
    let rx = Endpoint::new("receiver", r, rc, &mut meter)?;
    let tx = Endpoint::new("sender", s, sc, &mut meter)?;
    let mut ends = [tx, rx];
    let mut presentation = Presentation::default();
    let blank = [0, 0, 0, 255].repeat((width * height) as usize);
    let mut display = (hash(&blank), SRGB, Arc::new(blank));
    let mut final_source = String::new();
    let (mut now, mut vsync) = (0, 0);
    let end = (opt.duration_ms + opt.settle_ms) * MS;

    let out = if matrix {
        folder.join(&id)
    } else {
        folder.to_owned()
    };
    fs::create_dir_all(&out)?;
    let size = Size(width as usize, height as usize);
    let mut metrics = Metrics::new(size, &spec);
    let mut tap = crate::reference::Tap::open(&out, size)?;
    let mut media = Media::new(
        &out,
        size,
        spec["scale_factor"].as_f64().unwrap_or(1.),
        &opt,
        video,
    )?;
    if source.next() > 0 {
        metrics.blank(Arc::from(display.2.as_slice()));
    }
    let mut last_wire = 0;
    let mut outages = profile.down.outages.clone();
    outages.extend_from_slice(&profile.up.outages);
    outages.sort_by_key(|o| o.start_ms);
    outages.dedup_by_key(|o| (o.start_ms, o.end_ms));

    // Merge sorted component calendars. Array order gives fixed component
    // rank on ties. Each calendar breaks its own ties by insertion sequence.
    loop {
        let deadlines = [
            links[0].next(),
            links[1].next(),
            cross[0].as_ref().map_or(NONE, |c| c.next),
            cross[1].as_ref().map_or(NONE, |c| c.next),
            p0[0],
            p0[1],
            source.next(),
            ends[0].next(now),
            ends[1].next(now),
            vsync,
            links[0].deadline(now),
            links[1].deadline(now),
        ];
        let (rank, t) = deadlines
            .into_iter()
            .enumerate()
            .min_by_key(|&(i, t)| (t, i))
            .unwrap();
        if t > end {
            break;
        }
        now = t;
        match rank {
            0 | 1 => {
                for d in links[rank].advance(t) {
                    if d.packet.flow == Flow::Engine {
                        for payload in links[1 - rank].service(t, Some(d.packet.data))? {
                            ends[1 - rank].inbox.push_back(Input::Packet(payload));
                        }
                    }
                }
            }
            2 | 3 => cross[rank - 2]
                .as_mut()
                .unwrap()
                .send(t, &mut links[rank - 2])?,
            4 | 5 => {
                let (size, period) = if rank == 4 { (60, 20) } else { (24, 8) };
                links[1].ingress(t, Flow::P0, vec![0; size])?;
                p0[rank - 4] += period * MS;
            }
            6 => {
                let f = source.capture()?;
                if !f.dirty.is_empty() {
                    media.change()?;
                    if let Some(tap) = &mut tap {
                        tap.capture(t, &f.pixels)?;
                    }
                    metrics.capture(t, f.pixels.clone())?;
                }
                if source.next() == NONE {
                    final_source = hash(f.pixels())
                }
                ends[0].inbox.push_back(Input::Frame(f));
            }
            10 | 11 => {
                for payload in links[rank - 10].service(t, None)? {
                    ends[rank - 10].inbox.push_back(Input::Packet(payload));
                }
            }
            7 | 8 => ends[rank - 7].pump(t, &mut links[rank - 7], &mut meter)?,
            _ => {
                let changed =
                    presentation.vsync(t, &mut ends[1], &mut links[1], &mut meter, &mut display)?;
                if let Some(gt) = metrics.current().cloned() {
                    let point = metrics.sample(t, &display.2, changed);
                    if let Some(tap) = &mut tap {
                        tap.delivered(presentation.committed, &display.2)?;
                        tap.sample(t, point.src_ns, &gt, &display.2)?;
                    }
                    let wire = links[0].counts.flows[&Flow::Engine].ingress.wire;
                    let kbps = (wire - last_wire) as f64 * 0.008 * opt.hz as f64;
                    let outage = outages
                        .iter()
                        .any(|o| (o.start_ms * MS..o.end_ms * MS).contains(&t));
                    media.sample(point, &gt, &display.2, kbps, outage)?;
                    last_wire = wire;
                }
                vsync = presentation.samples.len() as u64 * SECOND / opt.hz;
            }
        }
    }
    // Fingerprint the common observation window before accounting for late
    // poll results. Different endpoint costs cannot extend this window.
    let processes = links.each_ref().map(Link::process_hash);
    // Stop initiating work at the horizon. A poll already executed can have
    // bytes in stats: release its result at completion before checking totals.
    for (ep, l) in ends.iter_mut().zip(&mut links) {
        let stop = end.max(ep.free);
        if ep.pending.is_some() {
            while l.next() <= stop {
                l.advance(l.next());
            }
            ep.release(stop, l)?;
        }
        let final_classes = ep.finish(stop, &mut meter)?;
        if let Some(s) = &l.transport {
            ensure!(
                s.submitted == final_classes.payload(),
                "transport submission mismatch"
            );
            l.counts.engine_classes = final_classes;
            l.counts.udp = true;
        } else {
            l.counts.check(final_classes)?;
        }
        let seconds = &l.counts.flows[&Flow::Engine].seconds;
        if let Some(i) = seconds.iter().rposition(|b| b.ingress.wire > 0) {
            ep.classes.insert(i, final_classes);
        }
        l.counts.finish(stop);
    }
    let markers = source.markers();
    let summary = metrics.finish(&markers, opt.duration_ms * MS, end, &outages);
    let down = scoring::rates(&links[0].counts, &ends[0].classes, end)?;
    let up = scoring::rates(&links[1].counts, &ends[1].classes, end)?;
    let bytes = links
        .iter()
        .map(|l| l.counts.flows[&Flow::Engine].ingress.wire)
        .sum();
    let evaluation = scoring::score(&gates, &opt.profile, &summary, bytes)?;
    if let Some(tap) = tap {
        tap.finish()?;
    }
    let shots = media.finish()?;
    let report = serde_json::json!({
        "metrics":summary,"timeline":metrics.points,"rates":{"down":down,"up":up},
        "evaluation":evaluation,"inspector":shots,
        "run_id":id,"harness_version":version,"hashes":hashes,"inputs":opt,
        "resolved_profile":profile,"source":spec,"segments":markers,
        "source_frames":source.count(),"final_source_hash":final_source,
        "presentation":presentation,"costs":meter.log,
        "down":links[0].counts,"up":links[1].counts,
        "network_processes":{"down":processes[0],"up":processes[1]}
    });
    viewer::report(&out, &report, video)?;
    fs::write(out.join("report.json"), serde_json::to_vec(&report)?)?;
    fs::write(
        out.join("timing.json"),
        serde_json::to_vec(&serde_json::json!({"elapsed_ns":started.elapsed().as_nanos() as u64}))?,
    )?;
    Ok(out)
}

#[test]
fn busy_receiver_repeats_until_charged_frame_completes() -> Result<()> {
    let stream = Stream {
        width: 1,
        height: 1,
        surface_id: 1,
    };
    let [_, (engine, mut reply)] = Engine::pair("null", &[], stream)?;
    let mut meter = Meter::load("[ns_per_unit]\n1 = 1000000")?;
    reply.ops.push(Op {
        op_id: 1,
        units: 36,
    });
    let mut rx = Endpoint::new("receiver", engine, reply, &mut meter)?;
    let (p, _) = Profile::load(Path::new("../profiles/lan.toml"), 1)?;
    let mut link = Link::new(p.up, 1, "up", false);
    let mut shown = ("initial".to_owned(), SRGB, Arc::new(vec![255; 4]));
    let mut presentation = Presentation::default();
    for i in 1..=3 {
        let t = i * SECOND / 60;
        rx.pump(t, &mut link, &mut meter)?;
        let changed = presentation.vsync(t, &mut rx, &mut link, &mut meter, &mut shown)?;
        assert_eq!(changed, i == 3);
    }
    assert_eq!(presentation.busy, 2);
    assert_eq!(presentation.samples[1].hash, "initial");
    assert_ne!(presentation.samples[2].hash, "initial");
    Ok(())
}
