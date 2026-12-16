//! Link-level tests feed the same fixed-size CBR probe used by the CLI.
//! Except where explicitly varied, propagation is zero and time starts at 0.
use laminar_harness::probes::Probe;
use laminar_harness::{
    MS, OVERHEAD, SECOND,
    accounting::{Counts, Flow},
    network::{Delivery, Link},
    profile::*,
};
use laminar_laminar::api::{Costs, Endpoint, Sender};
use std::{fs, path::Path};
fn profile(name: &str) -> Profile {
    Profile::load(&Path::new("../profiles").join(format!("{name}.toml")), 5)
        .unwrap()
        .0
}
fn config(rate: u64) -> LinkConfig {
    let mut cfg = profile("lan").down;
    cfg.rate_bps = rate;
    cfg.delay_ms = 0;
    cfg.queue_bytes = 64000;
    cfg
}
fn link(cfg: LinkConfig) -> Link {
    Link::new(cfg, 17, "down", false)
}
fn advance(l: &mut Link, t: u64) -> Vec<Delivery> {
    let mut out = vec![];
    while l.next() <= t {
        out.extend(l.advance(l.next()))
    }
    out
}
fn send(l: &mut Link, t: u64, flow: Flow, wire: usize) {
    l.ingress(t, flow, vec![0; wire - 80]).unwrap();
}
fn probe(l: &mut Link, wire: u64, period: u64, end: u64) -> Vec<Delivery> {
    let mut cost = Costs::default();
    let mut p = Probe::create(format!("{},{}", wire - 80, period).as_bytes(), &mut cost).unwrap();
    let mut buf = [0; 1200];
    let mut delivered = vec![];
    loop {
        let t = p.next_wakeup(&mut cost);
        if t >= end {
            break;
        }
        delivered.extend(advance(l, t));
        let n = p.poll(t, &mut buf, &mut cost).unwrap();
        l.ingress(t, Flow::Engine, buf[..n].to_vec()).unwrap();
    }
    delivered.extend(advance(l, end));
    l.counts.check(p.stats(&mut cost)).unwrap();
    delivered
}
fn rate(ds: &[Delivery], start: u64, end: u64, target: u64) {
    let bits: u64 = ds
        .iter()
        .filter(|d| start < d.time && d.time <= end)
        .map(|d| (d.packet.data.len() as u64 + 80) * 8)
        .sum();
    let measured = (bits as u128 * SECOND as u128 / (end - start) as u128) as u64;
    println!("target {target} bps, measured {measured} bps");
    assert!(
        measured.abs_diff(target) * 100 <= target,
        "{measured} vs {target}"
    );
}
#[test]
fn rate_conformance() {
    // Saturated CBR, 1280 B wire at double capacity, (1 s, 6 s].
    for bps in [300_000, 800_000, 10_000_000, 200_000_000] {
        let mut l = link(config(bps));
        let ds = probe(&mut l, 1280, 5120 * SECOND / bps, 6 * SECOND);
        rate(&ds, SECOND, 6 * SECOND, bps);
    }
}
#[test]
fn bursty_service() {
    // CBR 1000 B every 0.25 ms, (0, 2 s]. Each 20 ms cycle has 8 on ms.
    let mut cfg = config(8_000_000);
    cfg.burst = Some(Burst {
        period_ms: 20,
        duty: 40,
    });
    let mut l = link(cfg);
    let ds = probe(&mut l, 1000, MS / 4, 2 * SECOND);
    rate(&ds, 0, 2 * SECOND, 8_000_000);
    assert_eq!((0..20).filter(|i| l.active(i * MS)).count(), 8);
    assert!(ds.iter().all(|d| l.active(d.tx - 1)));
    assert!(
        ds.windows(2)
            .filter(|w| w[1].tx - w[0].tx >= 12 * MS)
            .count()
            >= 99
    );
}
#[test]
fn gilbert_elliott() {
    // One 1000 B CBR packet per ms at exactly 8 Mbps, exits at ticks
    // 1..=1_000_000. Measure the actual packet drops, including idle-free runs.
    let mut cfg = config(8_000_000);
    cfg.loss = Loss {
        ppm: 30000,
        mean_burst_ms: 3,
    };
    let mut l = link(cfg);
    advance(&mut l, 0);
    let mut lost = 0u64;
    let mut bursts = 0;
    let mut previous = false;
    for tick in 1..=1_000_000 {
        send(&mut l, (tick - 1) * MS, Flow::Engine, 1000);
        let bad = l.advance(tick * MS).is_empty();
        if bad {
            lost += 1;
            if !previous {
                bursts += 1;
            }
        }
        previous = bad;
    }
    assert_eq!(lost, l.counts.flows[&Flow::Engine].drops.loss.packets);
    // Two-sided 99% asymptotic intervals. The state autocorrelation at lag
    // k is rho^k. Bad run lengths are geometric with variance m*(m-1).
    let (p, m, n, z) = (0.03_f64, 3.0_f64, 1_000_000.0_f64, 2.575829);
    let rho = 1.0 - 1.0 / ((1.0 - p) * m);
    let se = (p * (1.0 - p) * (1.0 + rho) / (1.0 - rho) / n).sqrt();
    let burst_se = (m * (m - 1.0) / f64::from(bursts)).sqrt();
    let measured = lost as f64 / n;
    let mean = lost as f64 / f64::from(bursts);
    println!("loss {measured:.6}, mean burst {mean:.6} ms over {bursts} runs");
    assert!((measured - p).abs() < z * se, "{measured}");
    assert!((mean - m).abs() < z * burst_se, "{mean}");
}
#[test]
fn outage_edges() {
    // CBR 1000 B/ms, [0,10 ms), outage [3,6 ms). Drain to 14 ms.
    for mode in [Mode::Hold, Mode::Drop] {
        let mut cfg = config(8_000_000);
        cfg.outages = vec![Outage {
            start_ms: 3,
            end_ms: 6,
        }];
        cfg.outage_mode = mode;
        let mut l = link(cfg);
        let mut ds = probe(&mut l, 1000, MS, 10 * MS);
        ds.extend(advance(&mut l, 14 * MS));
        let window = 3 * MS..6 * MS;
        if mode == Mode::Drop {
            assert_eq!(ds.len(), 7);
            assert!(ds.iter().all(|d| !window.contains(&d.packet.entered)));
            assert_eq!(l.counts.flows[&Flow::Engine].drops.outage.packets, 3);
        } else {
            assert_eq!(ds.len(), 10);
            assert!(ds.iter().all(|d| !window.contains(&d.tx)));
            assert_eq!(ds[2].tx, 6 * MS);
        }
    }
}
#[test]
fn overhead_accounting() {
    // Three variable-size packets per flow and direction straddle exactly
    // 1 s and 60 s. The 60 s packets are dropped at ingress.
    for name in ["up", "down"] {
        let mut c = config(200_000_000);
        c.outage_mode = Mode::Drop;
        c.outages = vec![Outage {
            start_ms: 60000,
            end_ms: 61000,
        }];
        let mut l = Link::new(c, 9, name, false);
        for (t, size) in [(SECOND - 1, 81), (SECOND, 1280), (60 * SECOND, 300)] {
            advance(&mut l, t);
            for f in [Flow::Engine, Flow::Cross, Flow::P0] {
                send(&mut l, t, f, size)
            }
        }
        for c in l.counts.flows.values() {
            assert_eq!(c.ingress.packets, 3);
            assert_eq!(
                c.ingress.wire,
                c.ingress.payload + OVERHEAD * c.ingress.packets
            );
            assert_eq!(c.delivered.wire, 1361);
            assert_eq!(c.minutes[0].ingress.wire, 1361);
            assert_eq!(c.minutes[1].ingress.wire, 300);
            assert_eq!(c.seconds[0].ingress.wire, 81);
            assert_eq!(c.seconds[1].ingress.wire, 1280);
            assert_eq!(c.drops.outage.wire, 300);
        }
    }
}
fn fixture(name: &str, body: &str) -> Profile {
    let dir = Path::new("../../target/wp1-fixtures");
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    Profile::load(&path, 42).unwrap().0
}
#[test]
fn mahimahi_replay() {
    // Saturated 1200 B wire probe, [0,15 ms]. Each loop gives 6016 B.
    let text = include_str!("../../profiles/lan.toml").replacen(
        "trace = false",
        "trace = {file='../../tests/harness/tests/data/opportunities.txt'}",
        1,
    );
    let mut cfg = fixture("trace.toml", &text).down;
    cfg.delay_ms = 0;
    assert_eq!(cfg.trace.as_ref().unwrap().opportunity_bytes, 1504);
    let mut l = link(cfg.clone());
    let ds = probe(&mut l, 1200, MS / 10, 15 * MS);
    let mut actual = [0; 16];
    for d in ds {
        actual[(d.time / MS) as usize] += d.packet.data.len() + 80;
    }
    assert_eq!(
        actual,
        [
            0, 2400, 0, 1200, 0, 2400, 2400, 0, 1200, 0, 2400, 2400, 0, 1200, 0, 2400
        ]
    );
    // Idle first budgets cannot be banked. Two 600 B opportunities needed.
    cfg.trace.as_mut().unwrap().opportunity_bytes = 600;
    let mut l = link(cfg);
    advance(&mut l, 2 * MS);
    send(&mut l, 2 * MS, Flow::Engine, 1200);
    assert_eq!(advance(&mut l, 6 * MS)[0].tx, 5 * MS);
}
#[test]
fn queue_depth_and_delay() {
    // CBR 1280 B every ms on 800 kbps for 1 s.
    assert_eq!(profile("cell-severe").down.queue_bytes, 4500);
    assert_eq!(profile("bufferbloat").down.queue_bytes, 625000);
    let mut cfg = profile("cell-choppy").down;
    assert_eq!(cfg.queue_bytes, 5000);
    cfg.burst = None;
    cfg.loss.ppm = 0;
    let mut l = link(cfg);
    probe(&mut l, 1280, MS, SECOND);
    let c = &l.counts.flows[&Flow::Engine];
    assert!(c.drops.queue.packets > 0 && c.max_queue_ns > 0);
    assert!(c.max_queue_ns <= 50 * MS + 1280 * 8 * SECOND / 800000);
}
#[test]
fn policer_and_steps() {
    // 8 Mbps offered with 1000 B packets, [0,2 s). Initial 25 kB
    // plus 2 Mbps refill, rounded down to the last full packet.
    let mut l = link(profile("policed").down);
    probe(&mut l, 1000, MS, 2 * SECOND);
    let c = &l.counts.flows[&Flow::Engine];
    assert_eq!(c.ingress.wire - c.drops.policer.wire, 524000);
    assert_eq!(c.drops.queue.packets, 0);
    // 20 Mbps CBR, each complete 1 s plateau, no propagation.
    let mut cfg = config(10_000_000);
    cfg.steps = vec![
        Step {
            at_ms: 1000,
            rate_bps: 1_000_000,
        },
        Step {
            at_ms: 2000,
            rate_bps: 10_000_000,
        },
    ];
    let ds = probe(&mut link(cfg), 1000, 400000, 3 * SECOND);
    for (i, r) in [10_000_000, 1_000_000, 10_000_000].into_iter().enumerate() {
        rate(&ds, i as u64 * SECOND, (i as u64 + 1) * SECOND, r);
    }
}
#[test]
fn atomic_path_change() {
    // Five 1000 B packets at zero, then one at 2 ms, observe to 13 ms.
    for ppm in [0, MILLION] {
        let mut cfg = config(8_000_000);
        cfg.delay_ms = 10;
        cfg.path_change = Some(Change {
            queue_bytes: None,
            keep_queue: false,
            at_ms: 2,
            rate_bps: 4_000_000,
            delay_ms: 1,
            loss: Loss {
                ppm,
                mean_burst_ms: 0,
            },
        });
        let mut l = link(cfg);
        advance(&mut l, 0);
        for _ in 0..5 {
            send(&mut l, 0, Flow::Engine, 1000)
        }
        advance(&mut l, 2 * MS);
        send(&mut l, 2 * MS, Flow::Engine, 1000);
        assert_eq!(l.rate(), 4_000_000);
        let ds = advance(&mut l, 13 * MS);
        let c = &l.counts.flows[&Flow::Engine];
        assert_eq!(c.drops.path_change.packets, 3);
        assert_eq!((ds[0].tx, ds[0].time), (MS, 11 * MS));
        if ppm == 0 {
            assert_eq!(ds.len(), 3);
            assert_eq!(ds[2].tx, 4 * MS);
            assert!(ds.iter().all(|d| d.time == 11 * MS));
        } else {
            assert_eq!(ds.len(), 1);
            assert_eq!(c.drops.loss.packets, 2);
        }
    }
}
#[test]
fn competing_flows() {
    // 1000 B packets at t=0 share a 2000 B waiting queue. Observe to 5 ms.
    use Flow::*;
    for priority in [true, false] {
        let mut cfg = config(8_000_000);
        cfg.queue_bytes = 2000;
        let mut l = Link::new(cfg, 1, "up", priority);
        advance(&mut l, 0);
        for flow in [Engine, Cross, P0, Engine] {
            send(&mut l, 0, flow, 1000)
        }
        let order: Vec<_> = advance(&mut l, 5 * MS)
            .iter()
            .map(|d| d.packet.flow)
            .collect();
        assert_eq!(
            order,
            if priority {
                [Engine, P0, Cross]
            } else {
                [Engine, Cross, P0]
            }
        );
        assert_eq!(l.counts.flows[&Engine].drops.queue.packets, 1);
        for Counts { delivered, .. } in l.counts.flows.values() {
            assert_eq!(delivered.wire, 1000)
        }
    }
}
#[test]
fn named_profiles_family_and_unsupported_modes() {
    for n in [
        "lan",
        "wifi",
        "cell-good",
        "cell-choppy",
        "cell-severe",
        "bufferbloat",
        "policed",
        "step-down",
        "handover",
        "path-change",
        "cross-cubic",
        "cross-bbr",
    ] {
        profile(n);
    }
    let base = include_str!("../../profiles/cell-severe.toml");
    let f = fixture(
        "family.toml",
        &format!(
            "{base}\n[family]\ndown_rate_bps=[1000000,2000000]\nup_loss_ppm=[0,10]\noutage_start_ms=[500,750]"
        ),
    );
    assert_eq!(f.down.queue_bytes, f.down.rate_bps / 160);
    assert!(f.up.loss.ppm <= 10);
    assert_eq!(f.up.outages[0].start_ms, f.down.outages[0].start_ms);
    assert!((500..=750).contains(&f.up.outages[0].start_ms));
    for k in ["codel", "l4s"] {
        assert!(toml::from_str::<Profile>(&format!("{base}\n{k}=true")).is_err());
    }
}

#[test]
fn reorder_duplicate_and_partial_hold() {
    // 40 fixed 1000 B packets at t=0 on 8 Mbps. Delay half by 4 ms and
    // duplicate every arrival. All copies must be delivered by 44 ms.
    let mut c = config(8_000_000);
    c.reorder_ppm = 500000;
    c.reorder_ms = 4;
    c.duplicate_ppm = MILLION;
    let mut l = link(c);
    advance(&mut l, 0);
    for _ in 0..40 {
        send(&mut l, 0, Flow::Engine, 1000)
    }
    let ds = advance(&mut l, 44 * MS);
    assert_eq!(ds.len(), 80);
    assert!(ds.windows(2).any(|d| d[0].tx > d[1].tx));
    for pair in ds.as_chunks::<2>().0 {
        assert_eq!(pair[0].time, pair[1].time);
        assert_eq!(pair[0].tx, pair[1].tx);
    }
    // Start half a packet before the hold. The other half must consume
    // 500 us after resume, with no accumulated service credit.
    let mut c = config(8_000_000);
    c.outage_mode = Mode::Hold;
    c.outages.push(Outage {
        start_ms: 1,
        end_ms: 4,
    });
    let mut l = link(c);
    advance(&mut l, MS / 2);
    send(&mut l, MS / 2, Flow::Engine, 1000);
    assert_eq!(advance(&mut l, 5 * MS)[0].tx, 4 * MS + MS / 2);
}

#[test]
fn tunnel_mtu_and_padding() {
    let mut l = link(profile("cell-fit").down);
    advance(&mut l, 0);
    for n in [1232, 1252, 1253] {
        l.datagram(0, vec![1; n]).unwrap();
    }
    assert_eq!(advance(&mut l, SECOND).len(), 2);
    let c = &l.counts.flows[&Flow::Engine];
    assert_eq!(c.drops.mtu.packets, 1);
    assert_eq!(c.delivered.wire, 1264 + 1280 + 120);
}

#[test]
fn replay_samples_preserve_the_queue() {
    let mut cfg = config(8_000_000);
    cfg.path_change = Some(Change {
        queue_bytes: None,
        keep_queue: true,
        at_ms: 2,
        rate_bps: 4_000_000,
        delay_ms: 1,
        loss: Loss {
            ppm: 0,
            mean_burst_ms: 0,
        },
    });
    let mut l = link(cfg);
    advance(&mut l, 0);
    for _ in 0..5 {
        send(&mut l, 0, Flow::Engine, 1000)
    }
    let ds = advance(&mut l, 100 * MS);
    assert_eq!(ds.len(), 5);
    assert_eq!(l.counts.flows[&Flow::Engine].drops.path_change.packets, 0);
}

#[test]
fn packet_jitter_is_seeded_bounded_and_independent() {
    let run = |seed| {
        let mut cfg = config(100_000_000);
        cfg.delay_ms = 10;
        cfg.jitter_ms = 4;
        let mut link = Link::new(cfg, seed, "down", false);
        probe(&mut link, 1000, MS, 100 * MS)
            .into_iter()
            .map(|d| d.time - d.tx)
            .collect::<Vec<_>>()
    };
    let a = run(1);
    assert_eq!(a, run(1));
    assert_ne!(a, run(2));
    assert!(a.iter().all(|d| (6 * MS..=14 * MS).contains(d)));
    assert!(a.windows(2).any(|d| d[0] != d[1]));
}

#[test]
fn a_pausing_link_delays_packets_but_keeps_them_in_order() {
    let run = |seed| {
        let mut cfg = config(100_000_000);
        cfg.delay_ms = 4;
        cfg.queue_bytes = 10_000_000;
        cfg.hold = Some(Hold {
            mean_ms: 90,
            ppm: 200_000,
        });
        let mut link = Link::new(cfg, seed, "down", false);
        // Twenty minutes, one packet every millisecond.
        probe(&mut link, 1000, MS, 1200 * SECOND)
            .into_iter()
            .map(|d| (d.packet.entered, d.time))
            .collect::<Vec<_>>()
    };
    let a = run(1);
    assert!(a.windows(2).all(|p| p[0].0 < p[1].0 && p[0].1 <= p[1].1));
    let late = |ms: u64| a.iter().filter(|(t, at)| at - t > (5 + ms) * MS).count() as f64;
    let n = a.len() as f64;
    assert!((late(0) / n - 0.2).abs() < 0.03, "{}", late(0) / n);
    // Exponential, so a third of the late ones are 99 ms late.
    assert!((late(99) / late(0) - 0.33).abs() < 0.06, "{}", late(99) / late(0));
    assert_ne!(a[..5000], run(2)[..5000]);
}
