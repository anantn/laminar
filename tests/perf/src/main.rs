//! One scene over one link, through the engine that both sides run in a session, with real
//! coding and decoding. The network and the clock are simulated, so a build gives the same
//! numbers each time. Prints one line of JSON. perf.py runs all of them for two builds.
//!
//!     laminar-perf SCENE LINK.toml SEED [--limit MBITS] [--nudge US] [--fault NAME] [--save FOLDER]
use anyhow::{Context, Result, ensure};
use laminar_harness::{SECOND, accounting::Flow, network::Link, profile::Profile};
use laminar_laminar::{
    Delivery, Rx, SurfaceEncoder, Tx, VideoSettings,
    api::{self, Capture, Costs, Endpoint, Frame, NONE, Rect, Receiver, Sender, Stream},
};
use scenes::{Area, H, Scene, W};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    path::Path,
    rc::Rc,
    time::Instant,
};
#[cfg(software)]
mod codec;
#[allow(dead_code)]
#[path = "../../../core/live/src/edit.rs"]
mod edit;
mod scenes;

/// What the live session writes on a picture. edit.rs wants it.
#[derive(Default, Clone, Copy)]
struct Stamp {
    id: u64,
    capture: u64,
    scene: u32,
}
thread_local! {
    /// How long the decoder took, in ns. The rest of the viewer's work is the engine's.
    static DECODING: Cell<u64> = const { Cell::new(0) };
}

fn engine<T>(r: api::Result<T>) -> Result<T> {
    r.map_err(|n| anyhow::anyhow!("engine status {n}"))
}
fn at(tick: usize) -> u64 {
    tick as u64 * SECOND / 60
}
/// The engine counts its work in pixels coded and decoded. These are the ns for each, as in
/// tests/profiles/cost-model.toml.
fn charge(t: u64, costs: &mut Costs) -> u64 {
    t + costs.ops.drain(..).map(|op| op.units * if op.op_id == 1 { 12 } else { 6 }).sum::<u64>()
}

#[derive(Default)]
struct Coded {
    pictures: usize,
    refused: usize,
    bytes: usize,
    qp: usize,
    ns: u64,
}
/// Counts what the encoder does.
struct Tap(Box<dyn SurfaceEncoder>, Rc<RefCell<Coded>>);
impl SurfaceEncoder for Tap {
    fn supports_scaling(&self) -> bool {
        self.0.supports_scaling()
    }
    fn encode(&mut self, w: usize, h: usize, av1: bool, s: VideoSettings, p: &[u8], stride: usize) -> api::Result<(Vec<u8>, u8)> {
        let begin = Instant::now();
        let out = self.0.encode(w, h, av1, s, p, stride)?;
        let mut c = self.1.borrow_mut();
        c.ns += begin.elapsed().as_nanos() as u64;
        if out.0.is_empty() {
            c.refused += 1;
        } else {
            c.pictures += 1;
            c.bytes += out.0.len();
            c.qp += out.1 as usize;
        }
        Ok(out)
    }
}

/// The share of an area's pixels that are the source's, and its error in levels.
fn compare(src: &[u8], dst: &[u8], [x, y, w, h]: Area) -> (f64, f64) {
    let (mut same, mut error) = (0, 0u64);
    for row in y..y + h {
        let line = 4 * (row * W + x)..4 * (row * W + x + w);
        for (a, b) in src[line.clone()].chunks_exact(4).zip(dst[line].chunks_exact(4)) {
            same += usize::from(a[..3] == b[..3]);
            error += (0..3).map(|i| u64::from(a[i].abs_diff(b[i])).pow(2)).sum::<u64>();
        }
    }
    let n = (w * h) as f64;
    (same as f64 / n, (error as f64 / 3. / n).sqrt())
}
/// The share of 64-pixel squares in which nobody would see a difference at a glance.
fn sharp(src: &[u8], dst: &[u8]) -> f64 {
    let tiles = (0..H / 64).flat_map(|y| (0..W / 64).map(move |x| [64 * x, 64 * y, 64, 64]));
    let (mut n, mut good) = (0, 0);
    for t in tiles {
        n += 1;
        good += usize::from(compare(src, dst, t).1 < 10.);
    }
    good as f64 / n as f64
}
/// How close an area looks to the source, in points of SSIMULACRA2. 100 is the same picture.
fn looks(src: &[u8], dst: &[u8], [x, y, w, h]: Area) -> Result<f64> {
    if compare(src, dst, [x, y, w, h]).0 == 1. {
        return Ok(100.);
    }
    let linear = |v: u8| {
        let v = f32::from(v) / 255.;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let table: [f32; 256] = std::array::from_fn(|i| linear(i as u8));
    let crop = |p: &[u8]| {
        let rows = (y..y + h).flat_map(|r| p[4 * (r * W + x)..][..4 * w].as_chunks::<4>().0);
        ssimulacra2::LinearRgb::new(rows.map(|p| [2, 1, 0].map(|i| table[p[i] as usize])).collect(), w, h)
    };
    Ok(ssimulacra2::compute_frame_ssimulacra2(crop(src)?, crop(dst)?)?)
}
fn mean(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}
fn part(v: &[f64], percent: usize) -> Option<f64> {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    v.get(v.len().saturating_sub(1) * percent / 100).copied()
}

/// The mean of the slowest 5%, so that also something rare shows.
fn slowest(v: &[f64]) -> Option<f64> {
    let mut v = v.to_vec();
    v.sort_by(|a, b| b.total_cmp(a));
    v.truncate(v.len().div_ceil(20));
    mean(&v)
}

/// What the viewer shows, and when it could show it.
struct Screen {
    /// What the engine gave, and the same with letters that came by themselves.
    base: Vec<u8>,
    shown: Vec<u8>,
    letters: VecDeque<edit::Edit>,
    /// The picture on the screen.
    id: Option<usize>,
    /// When something at least as new as each picture could first be seen.
    ready: BTreeMap<usize, u64>,
    keys: Vec<(usize, Area)>,
    /// How long each letter took until it could be read, in ms.
    typed: Vec<f64>,
}
impl Screen {
    fn picture(&mut self, t: u64, id: usize, taken: impl Fn(usize) -> u64, sources: &BTreeMap<usize, Vec<u8>>) {
        self.id = self.id.max(Some(id));
        self.ready.entry(id).or_insert(t);
        let (shown, typed) = (&self.shown, &mut self.typed);
        self.keys.retain(|&(key, area)| {
            // It stands in every later picture too.
            let read = key <= id && sources.get(&id).is_some_and(|src| compare(src, shown, area).1 < 24.);
            if read {
                typed.push((t - taken(key)) as f64 / 1e6);
            }
            !read
        });
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let option = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str);
    let [name, link, seed, ..] = &args[..] else {
        anyhow::bail!("laminar-perf SCENE LINK.toml SEED; scenes: {}", scenes::NAMES.join(" "));
    };
    let seed: u64 = seed.parse()?;
    let fault = option("--fault").unwrap_or_default();
    let scene = Scene::named(name).context("no such scene")?;
    let (profile, _) = Profile::load(Path::new(link), seed)?;
    let rtt = profile.down.delay_ms * 2;
    let began = Instant::now();

    let mut links = [Link::new(profile.down, seed, "down", false), Link::new(profile.up, seed, "up", false)];
    Link::connect(&mut links)?;
    let mut c = Costs::default();
    let (width, height) = (W as u32, H as u32);
    let coded = Rc::new(RefCell::new(Coded::default()));
    ensure!(cfg!(any(software, target_os = "macos")), "built without OpenH264's headers: perf.py brings them");
    let mut tx = engine(Tx::create(&[], &mut c))?;
    tx.start_stream(width, height, true, true, true);
    tx.planar_batches(true);
    tx.moved_text(true);
    tx.glyphs(true);
    tx.spare_packets(true);
    if let Some(limit) = option("--limit") {
        tx.set_max_bps((limit.parse::<f64>()? * 1e6) as u32);
    }
    #[cfg(software)]
    {
        tx.av1_capabilities(false);
        tx.h264(true);
        tx.surface_encoder(Box::new(codec::Encoder::new(W, H)?), false);
    }
    let count = coded.clone();
    tx.wrap_surface(move |inner| Box::new(Tap(inner, count)));
    ensure!(tx.start_capture(true), "no encoder");
    let mut rx = engine(Rx::create(Stream { width, height, surface_id: 1 }, &mut c))?;
    #[cfg(software)]
    rx.set_decoder(Box::new(codec::Decoder::new()));
    rx.glyphs(true);

    let mut feedback = Delivery;
    let mut buf = [0; api::MAX];
    let mut inbox: [VecDeque<Vec<u8>>; 2] = Default::default();
    let mut pacer = VecDeque::<(u64, Vec<u8>, bool)>::new();
    let mut sources = BTreeMap::<usize, Vec<u8>>::new();
    let mut generations = BTreeMap::new();
    let mut screen = Screen {
        base: vec![0; 4 * W * H],
        shown: vec![0; 4 * W * H],
        letters: VecDeque::new(),
        id: None,
        ready: BTreeMap::new(),
        keys: scene.keys.clone(),
        typed: vec![],
    };
    // Where in the 60th of a second a picture is taken decides much by chance, so each seed has its
    // own place. A nudge moves it a little more, to see how far chance moves the numbers.
    let nudge: u64 = option("--nudge").map_or(Ok(0), str::parse)?;
    let offset = seed * 7919 % 11 * 97_000 + nudge * 1000;
    let taken = |id: usize| at(scene.shots[id]) + if id == 0 { 0 } else { offset };
    let (mut capture, mut submitted, mut mailbox) = (0, None::<usize>, None::<(usize, Vec<u8>)>);
    let mut retry: Option<edit::Retry> = None;
    let (mut now, mut tick, mut polls, mut tx_free, mut rx_free) = (0, 0, 0, 0, 0);
    let (mut look, mut ack, mut last_video) = (NONE, None::<Vec<u8>>, 0);
    let (mut sending, mut receiving) = (0u64, 0u64);
    let mut digest = blake3::Hasher::new();
    let (mut moving, mut resting, mut exact, mut lit) = (vec![], vec![], vec![], vec![]);
    let mut on_screen = std::collections::BTreeSet::new();
    let mut spent = vec![];
    let mut sharp_at: BTreeMap<usize, u64> = BTreeMap::new();
    let pages = name == "pages";

    while tick < scene.ticks {
        let tw = if mailbox.is_some() || !inbox[0].is_empty() || tx.can_drain(now) { now } else { tx.next_wakeup(&mut c) };
        let rw = if ack.is_some() || !inbox[1].is_empty() { now } else { rx.next_wakeup(&mut c) };
        let deadlines = [
            links[0].next(),
            links[1].next(),
            if capture < scene.shots.len() { taken(capture) } else { NONE },
            pacer.front().map_or(NONE, |p| p.0),
            tw.max(now).max(tx_free),
            rw.max(now).max(rx_free),
            look,
            links[0].deadline(now),
            links[1].deadline(now),
            retry.as_ref().map_or(NONE, |r| r.due.max(tx_free)),
            at(tick),
        ];
        let (rank, t) = deadlines.into_iter().enumerate().min_by_key(|&(i, t)| (t, i)).unwrap();
        ensure!(t >= now, "the clock went back");
        polls = if t == now { polls + 1 } else { 0 };
        ensure!(polls < 65536, "stuck at {t} ns, {rank}");
        now = t;
        match rank {
            0 | 1 => {
                for d in links[rank].advance(t) {
                    for v in [rank as u64, d.packet.entered, t, d.packet.data.len() as u64] {
                        digest.update(&v.to_le_bytes());
                    }
                    if d.packet.flow == Flow::Engine {
                        inbox[1 - rank].extend(links[1 - rank].service(t, Some(d.packet.data))?);
                    }
                }
            }
            2 => {
                mailbox = Some((capture, scene.draw(capture)));
                capture += 1;
            }
            3 => {
                let (_, b, video) = pacer.pop_front().unwrap();
                links[0].transmit(t, b, video)?;
            }
            4 => {
                if let Some(b) = inbox[0].pop_front() {
                    engine(feedback.feedback(&mut tx, t, &b, &mut c))?;
                } else if let Some((id, pixels)) = mailbox.take() {
                    // A key goes in just before the letter that it makes.
                    if scene.keys.iter().any(|k| k.0 == id) {
                        tx.foreground_input(t);
                        tx.keyboard_input(t);
                    }
                    let info = Frame {
                        width,
                        height,
                        stride: W * 4,
                        format: api::BGRA8,
                        colour: api::SRGB,
                        cursor: Default::default(),
                        capture_ns: taken(id),
                    };
                    let begin = Instant::now();
                    let dirty = tx.desktop_damage(width, height, &pixels, W * 4, submitted.is_none());
                    if !dirty.is_empty() {
                        // A letter goes ahead by itself, as in core/live/src/host.rs.
                        if let Some(prev) = submitted
                            && dirty.len() <= 4
                            && fault != "letters"
                            && (50_000_000..350_000_000).contains(&(taken(id) - taken(prev)))
                            && let Some(packet) = edit::Edit::encode(
                                tx.source_pixels(),
                                &pixels,
                                W * 4,
                                W,
                                &dirty,
                                Stamp { id: id as u64 + 1, capture: taken(id), scene: 0 },
                            )?
                        {
                            links[0].transmit(t, packet.clone(), false)?;
                            retry = Some(edit::Retry {
                                before: tx.generation(),
                                capture: taken(id),
                                generation: 0x80000000 | (id as u32 + 1),
                                packet,
                                due: t + (rtt + 8).clamp(30, 80) * 1_000_000,
                            });
                        }
                        engine(tx.frame(t, Capture { info: &info, pixels: &pixels, dirty: &dirty }, &mut c))?;
                        submitted = Some(id);
                    }
                    sending += begin.elapsed().as_nanos() as u64;
                    sources.insert(id, pixels);
                    // Only what may still be shown.
                    while sources.len() > 40 && sources.keys().next() < screen.id.as_ref() {
                        sources.pop_first();
                    }
                } else {
                    let before = tx.generation();
                    let id = submitted.context("nothing to send yet")?;
                    let mut header = [0; 68];
                    header[..4].copy_from_slice(&(before + 1).to_le_bytes());
                    header[4..12].copy_from_slice(&(id as u64 + 1).to_le_bytes());
                    header[12..20].copy_from_slice(&taken(id).to_le_bytes());
                    tx.frame_header = Some(header);
                    let (begin, coding) = (Instant::now(), coded.borrow().ns);
                    let (release, n) = engine(tx.poll_desktop(t, true, &mut buf, &mut c))?;
                    sending += (begin.elapsed().as_nanos() as u64).saturating_sub(coded.borrow().ns - coding);
                    if tx.generation() != before {
                        generations.insert(tx.generation(), id);
                    }
                    tx_free = charge(t, &mut c);
                    if n > 0 {
                        let video = tx.stats(&mut c).video;
                        c.ops.clear();
                        let due = release.max(tx_free).max(pacer.back().map_or(0, |p| p.0));
                        pacer.push_back((due, buf[..n].to_vec(), video > last_video));
                        last_video = video;
                    }
                    continue;
                }
                tx_free = charge(t, &mut c);
            }
            5 => {
                if let Some(b) = ack.take() {
                    links[1].transmit(t, b, false)?;
                    continue;
                }
                let previous = rx.generation();
                let (begin, decoding) = (Instant::now(), DECODING.get());
                let mut n = 0;
                if let Some(b) = inbox[1].pop_front() {
                    if let Some(e) = edit::Edit::read(&b, width, height)? {
                        let id = e.stamp.id as usize - 1;
                        if screen.id.is_some_and(|s| id > s) {
                            e.paint(&mut screen.shown, W, &mut [], 0);
                            screen.letters.push_back(e);
                            screen.picture(t, id, taken, &sources);
                        }
                    } else {
                        engine(rx.packet(t, &b, 0, &mut c))?;
                    }
                } else {
                    n = engine(rx.poll(t, &mut buf, &mut c))?;
                }
                receiving += (begin.elapsed().as_nanos() as u64).saturating_sub(DECODING.get() - decoding);
                rx_free = charge(t, &mut c);
                if previous != rx.generation() {
                    look = rx_free;
                }
                if n > 0 {
                    ack = Some(buf[..n].to_vec());
                }
            }
            6 => {
                look = NONE;
                let (begin, decoding) = (Instant::now(), DECODING.get());
                let new = engine(rx.present(t, &mut screen.base, W * 4, &mut c))?.is_some();
                receiving += (begin.elapsed().as_nanos() as u64).saturating_sub(DECODING.get() - decoding);
                if new {
                    let &id = generations.get(&rx.generation()).context("a picture that nobody sent")?;
                    screen.letters.retain(|e| e.stamp.id > id as u64 + 1);
                    screen.shown.copy_from_slice(&screen.base);
                    for e in &screen.letters {
                        e.paint(&mut screen.shown, W, &mut [], 0);
                    }
                    screen.picture(t, id, taken, &sources);
                    if pages && let Some(src) = sources.get(&id) && !sharp_at.contains_key(&id) && sharp(src, &screen.shown) > 0.98 {
                        sharp_at.insert(id, t);
                    }
                }
            }
            7 | 8 => inbox[rank - 7].extend(links[rank - 7].service(t, None)?),
            9 => {
                let r = retry.take().unwrap();
                if tx.acknowledged() <= r.before {
                    links[0].transmit(t, r.packet, false)?;
                }
            }
            _ => {
                spent.push([0, 1].map(|i| links[i].counts.flows.get(&Flow::Engine).map_or(0, |f| f.ingress.wire)));
                let going = scene.moving.contains(&tick);
                if going {
                    on_screen.extend(screen.id);
                }
                let rest = scene.rests.contains(&tick);
                if (going && !pages && tick % 12 == 0 || rest)
                    && let Some(id) = screen.id
                {
                    let src = sources.get(&id).context("a source was dropped too early")?;
                    digest.update(&screen.shown);
                    let score = (if rest { &scene.still } else { &scene.crops }).iter().map(|&a| looks(src, &screen.shown, a)).collect::<Result<Vec<_>>>()?;
                    if rest {
                        // A rest is judged by what stands on the screen now, not by what was sent.
                        if !going {
                            lit.push(if scene.shot(tick) == id { 1. } else { 0. });
                        }
                        exact.extend(scene.still.iter().map(|&a| compare(src, &screen.shown, a).0));
                        resting.extend(score);
                    } else {
                        moving.extend(score);
                    }
                    if let Some(folder) = option("--save") {
                        for (what, p) in [("source", src), ("shown", &screen.shown)] {
                            std::fs::write(Path::new(folder).join(format!("{name}-{tick:03}-{what}.bgra")), p)?;
                        }
                    }
                } else if rest && !going {
                    lit.push(0.); // Nothing is on the screen.
                }
                tick += 1;
            }
        }
    }

    // How late each picture of the motion could be seen, also one that a newer one replaced.
    let first = scene.shots.partition_point(|&t| t < scene.moving.start);
    let last = scene.shot(scene.moving.end - 1);
    let end = at(scene.ticks);
    let mut late = vec![];
    for id in first..=last {
        let t = screen.ready.range(id..).map(|r| *r.1).min().unwrap_or(end);
        late.push((t - taken(id)) as f64 / 1e6);
    }
    // With the motion's begin and end, or a picture that never came would be no stop.
    let mut seen = vec![taken(first) as f64 / 1e6];
    seen.extend(screen.ready.iter().filter(|(id, _)| (first..=last).contains(id)).map(|(_, &t)| t as f64 / 1e6));
    seen.push(seen[seen.len() - 1].max(at(scene.moving.end) as f64 / 1e6));
    let stands: Vec<_> = seen.windows(2).map(|w| w[1] - w[0]).collect();
    let changes: std::collections::BTreeSet<_> = scene.moving.clone().map(|t| scene.shot(t)).collect();
    // A letter that never came counts as long as the scene had left.
    let missing = screen.keys.len();
    let mut typed = screen.typed.clone();
    typed.extend(screen.keys.iter().map(|k| (end - taken(k.0)) as f64 / 1e6));
    let sharpened: Vec<_> = (first..=last).filter(|_| pages).map(|id| (sharp_at.get(&id).copied().unwrap_or(end.min(taken(id) + SECOND)) - taken(id)) as f64 / 1e6).collect();
    let bytes = |a: usize, b: usize, i: usize| (spent[b][i] - spent[a][i]) as f64;
    let (a, b) = (scene.moving.start, scene.moving.end - 1);
    let seconds = (b - a) as f64 / 60.;
    let peak = (a..=b.saturating_sub(15)).map(|t| bytes(t, t + 15, 0)).fold(0., f64::max);
    let coded = coded.borrow();
    let digest = digest.finalize().to_hex().to_string();
    println!(
        "{}",
        json!({
            "scene": name, "link": Path::new(link).file_stem().and_then(|s| s.to_str()), "seed": seed, "digest": digest,
            "key_ms": part(&typed, 50), "key_late_ms": slowest(&typed), "keys_missing": missing,
            "late_ms": part(&late, 50), "late_worst_ms": slowest(&late),
            "sharp_ms": mean(&sharpened),
            "shown": on_screen.intersection(&changes).count() as f64 / changes.len() as f64,
            "stand_ms": part(&stands, 100).filter(|_| !pages),
            "looks": mean(&moving), "looks_worst": part(&moving, 10),
            "rest_looks": mean(&resting), "rest_exact": mean(&exact), "rest_current": mean(&lit),
            "mbps": bytes(a, b, 0) * 8. / seconds / 1e6, "peak_mbps": peak * 8. * 4. / 1e6,
            "total_kb": spent.last().unwrap()[0] as f64 / 1e3, "back_kbps": bytes(a, b, 1) * 8. / seconds / 1e3,
            "still_kb_s": (scene.ticks > b + 60).then(|| bytes(scene.ticks - 31, scene.ticks - 1, 0) * 2. / 1e3),
            "send_ms": sending as f64 / 1e6 / scene.shots.len() as f64, "receive_ms": receiving as f64 / 1e6 / screen.ready.len().max(1) as f64,
            "coded": {"pictures": coded.pictures, "refused": coded.refused, "qp": coded.qp as f64 / coded.pictures.max(1) as f64, "bytes": coded.bytes,
                "encode_ms": coded.ns as f64 / 1e6 / coded.pictures.max(1) as f64, "decode_ms": DECODING.get() as f64 / 1e6 / coded.pictures.max(1) as f64},
            "wall_s": began.elapsed().as_secs_f64(),
        })
    );
    Ok(())
}
