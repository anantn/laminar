//! Tier 1. No sockets, GPU, sleep, local credentials or OS input. Real
//! encrypted Hello records, ordered input boundaries and canvas datagrams.
use super::{begin, derive};
use crate::{
    client::{Modifiers, live_modifiers},
    gestures::*,
    input::*,
    *,
};
use laminar_harness::{
    MS,
    accounting::Flow,
    network::Link,
    profile::{Mode, Outage, Profile},
};
use std::{fmt::Write, path::Path};

fn links() -> Result<(Link, Link)> {
    let (p, _) = Profile::load(Path::new("../../tests/profiles/lan.toml"), 1)?;
    Ok((Link::new(p.up, 1, "up", false), Link::new(p.down, 1, "down", false)))
}
fn deliver(link: &mut Link, data: Vec<u8>) -> Result<Vec<u8>> {
    let now = SIM_TIME.get();
    while link.next() <= now {
        assert!(link.advance(link.next()).is_empty())
    }
    link.ingress(now, Flow::Engine, data)?;
    while link.next() < now + 10 * MS {
        let t = link.next();
        if let Some(d) = link.advance(t).pop() {
            SIM_TIME.set(t);
            return Ok(d.packet.data);
        }
    }
    anyhow::bail!("missing ordered message")
}

fn ordered(link: &mut Link, sender: &mut Live, receiver: &mut Live) -> Result<()> {
    while let Some(msg) = sender.timing.pending.pop_front() {
        let packet = deliver(link, serde_json::to_vec(&msg)?)?;
        receiver.handle(serde_json::from_slice(&packet)?)?;
    }
    Ok(())
}

fn connect(
    host: &mut Live,
    client: &mut Live,
    w: u32,
    password: &[u8],
    log: &mut String,
) -> Result<Vec<u8>> {
    let (mut up, mut down) = links()?;
    let (a, offer) = begin(password, false);
    let (b, answer) = begin(password, true);
    let h = derive(&b.finish(&deliver(&mut up, offer)?).unwrap(), true)?;
    let v = derive(&a.finish(&deliver(&mut down, answer)?).unwrap(), false)?;
    assert_eq!(h.secret, v.secret);
    let mut hs = tests::settings(1920, 1080);
    hs.phone_session = 1;
    let mut cs = tests::settings(w, 128);
    // This fixture represents a Windows host without a GPU adapter on every OS.
    let mut hc = host.capabilities(false, false);
    hc.remove(NativeVideo);
    let cc = client.capabilities(false, false);
    let mut answer = host.hello(&hs, 0, hc)?;
    answer.windows = true;
    let offer = client.hello(&cs, 0, cc)?;
    let mut offer = h.rx.decode(deliver(&mut up, v.tx.seal(&offer)?)?)?;
    answer.negotiate(&mut offer)?;
    let answer = v.rx.decode(deliver(&mut down, h.tx.seal(&answer)?)?)?;
    assert_eq!(offer.revision, 6);
    assert_eq!(answer.revision, offer.revision);
    host.configure(&mut hs, answer.session, hc, &offer)?;
    client.configure(&mut cs, offer.session, cc, &answer)?;
    assert_eq!(host.negotiated, client.negotiated);
    let resume = offer.session != 0 && offer.session == answer.session;
    assert!(!host.timing.reconfigure && !client.timing.reconfigure);
    assert!(host.inputs.is_empty() && client.timing.pending.is_empty());
    client.control(Message::Paired)?;
    host.control(Message::Paired)?;
    ordered(&mut up, client, host)?;
    ordered(&mut down, host, client)?;
    assert!(host.timing.paired && client.timing.paired);
    writeln!(
        log,
        "paired {}x{} resume={resume} hz={} caps={}",
        host.w,
        host.h,
        host.game.hz,
        // Only a Mac has it, and the log is the same everywhere.
        serde_json::to_string(&host.negotiated)?.replace(",\"two_parts\":true", "")
    )?;
    Ok(h.secret)
}

// Exercise the real progressive sender, feedback and layer compositor on
// flat, exactly encodable tiles, including repair after a blackhole.
fn paint(
    host: &mut Live,
    client: &mut Live,
    colour: u8,
    loss: bool,
    log: &mut String,
) -> Result<()> {
    let (mut profile, _) = Profile::load(Path::new("../../tests/profiles/lan.toml"), 1)?;
    if loss {
        profile.down.outage_mode = Mode::Drop;
        profile.down.outages.push(Outage { start_ms: 0, end_ms: 8 });
    }
    let mut up = Link::new(profile.up, 1, "up", false);
    let mut down = Link::new(profile.down, 1, "down", false);
    let size = (host.w * host.h) as usize;
    let pixels = [colour, 42, 9, 255].repeat(size);
    let mut image = vec![0; size * 4];
    let mut movie = image.clone();
    let mut buf = [0; 2800];
    let start = clock();
    host.frame(&pixels, host.w as usize * 4, start, 1, None)?;
    let mut sample = Sample::default();
    for t in (0..500 * MS).step_by(500_000) {
        SIM_TIME.set(start + t);
        for (l, peer) in [(&mut down, &mut *client), (&mut up, &mut *host)] {
            while l.next() <= t {
                for d in l.advance(l.next()) {
                    peer.endpoint(Some(&d.packet.data), &mut buf)?;
                }
            }
        }
        for (peer, l) in [(&mut *host, &mut down), (&mut *client, &mut up)] {
            let n = peer.endpoint(None, &mut buf)?;
            if n != 0 {
                l.ingress(t, Flow::Engine, buf[..n].to_vec())?;
            }
        }
        client.layers(&mut image, &mut movie, &mut sample)?;
    }
    let lost = down.counts.flows[&Flow::Engine].drops.outage.packets;
    assert_eq!(lost > 0, loss);
    assert_eq!(image.iter().zip(&pixels).filter(|(x, y)| x != y).count(), 0);
    writeln!(log, "present {}x{} crc={:08x} lost={lost}", host.w, host.h, crc32fast::hash(&image))?;
    Ok(())
}

#[test]
fn scripted_session() -> Result<()> {
    SIM_TIME.set(MS);
    let mut log = String::new();
    let mut host = Live::new(true);
    let mut client = Live::new(false);
    host.session = 42;
    extern "C" fn inject(_: *mut std::ffi::c_void, _: Action) -> bool {
        true
    }
    host.adapter.inject = Some(inject);
    client.game.hz = 60;
    let secret = connect(&mut host, &mut client, 128, b"12345678", &mut log)?;
    paint(&mut host, &mut client, 12, true, &mut log)?;

    let mut policy = InputPolicy::default();
    let mut mods = Modifiers::default();
    let mut gestures = GestureState::default();
    let (mut up, _) = links()?;
    client.timing.rtt = 80 * MS;
    let mut send = |mut a: Action| -> Result<()> {
        assert_eq!(live_input(&mut client, &mut a), 1);
        // Stall ordered delivery past one viewer poll. Race the datagram
        // against the reliable copy, even between halves of a surrogate pair.
        if matches!(a.kind, 4 | 9) {
            SIM_TIME.set(clock() + 5 * MS);
            client.send_motion(clock())?;
            let copy = deliver(&mut up, client.timing.datagrams.pop().expect("key backup"))?;
            host.receive_packet(&copy, clock())?;
        }
        ordered(&mut up, &mut client, &mut host)?;
        while live_input(&mut host, &mut a) == 1 {
            let mut event = Injection::default();
            if live_translate(&mut policy, a, clock() as f64 * 1e-9, &mut event) {
                writeln!(log, "inject {} button={} {event:?}", a.kind, a.key)?;
            }
        }
        Ok(())
    };
    let p = [TouchPoint { x: 20., y: 40. }];
    for (kind, t, points) in
        [(0, 0., &p[..]), (2, 0.1, &[]), (0, 0.2, &p), (1, 0.23, &[TouchPoint { x: 42., y: 40. }])]
    {
        for e in gestures.feed(kind, points, t, false) {
            if e.kind == 1 {
                continue;
            } // no more datagrams after the button-down
            send(Action { kind: e.kind, key: e.button, ..Default::default() })?;
        }
    }
    live_modifiers(&mut mods, 4, false);
    for key in "?c🌿".encode_utf16() {
        send(Action { kind: 4, key, modifiers: mods.active, ..Default::default() })?;
        live_modifiers(&mut mods, 0, false);
    }
    live_modifiers(&mut mods, 8, true);
    for key in [122, 115] {
        send(Action { kind: 9, key, modifiers: mods.active, ..Default::default() })?;
        live_modifiers(&mut mods, 0, false);
    }
    live_modifiers(&mut mods, 0, true);
    assert_eq!(mods.active, 0);
    let now = clock() as f64 * 1e-9;
    assert!(!live_drag_expired(&mut policy, now + 1.9));
    assert!(live_drag_expired(&mut policy, now + 2.0));
    assert!(!live_drag_expired(&mut policy, now + 3.0));
    writeln!(log, "watchdog up")?;
    assert_eq!(live_reconfigure(&mut client), 1);
    live_close(&mut client);
    assert!(ordered(&mut up, &mut client, &mut host).is_err());
    assert_eq!(live_reconfigure(&mut host), 1);
    live_close(&mut host);
    let next = connect(&mut host, &mut client, 192, &secret, &mut log)?;
    assert_ne!(next, secret);
    paint(&mut host, &mut client, 16, false, &mut log)?;
    live_close(&mut client);
    assert_eq!(
        ordered(&mut up, &mut client, &mut host).unwrap_err().to_string(),
        "peer ended session"
    );
    live_close(&mut host);
    connect(&mut host, &mut client, 192, &secret, &mut log)?;
    paint(&mut host, &mut client, 21, false, &mut log)?;
    SIM_TIME.set(0);
    assert_eq!(log, include_str!("session.golden"));
    Ok(())
}

#[test]
fn gesture_delivery() -> Result<()> {
    SIM_TIME.set(MS);
    let (mut host, mut client) = (Live::new(true), Live::new(false));
    host.session = 42;
    let mut log = String::new();
    connect(&mut host, &mut client, 128, b"12345678", &mut log)?;
    let (mut up, _) = links()?;
    let mut gestures = GestureState::default();
    let mut policy = InputPolicy::default();
    let pair = |x| [TouchPoint { x, y: 20. }, TouchPoint { x, y: 60. }];
    // Drop the final drag delta. The reliable release carries the cumulative
    // endpoint. A heartbeat renews the independent watchdog before that loss.
    for (ms, kind, x, fingers) in [
        (0, 0, 10., 1),
        (400, 1, 25., 1),
        (910, 4, 0., 0),
        (2600, 1, 32., 1),
        (2650, 2, 0., 0),
        (2800, 0, 10., 2),
        (2840, 1, 38., 2),
        (2850, 2, 0., 0),
        (2870, 5, 0., 0),
    ] {
        SIM_TIME.set(100 * MS + ms * MS);
        if ms == 2600 {
            // Without the heartbeat the last delivered move would be over two seconds old.
            assert!(!live_drag_expired(&mut policy, clock() as f64 * 1e-9));
        }
        for e in gestures.feed(kind, &pair(x)[..fingers], ms as f64 / 1000., false) {
            let mut a = Action {
                kind: e.kind,
                x: e.point.x.round() as i32,
                y: e.point.y.round() as i32,
                phase: e.phase,
                momentum: e.momentum,
                key: e.button,
                ..Default::default()
            };
            assert_eq!(live_input(&mut client, &mut a), 1);
            ordered(&mut up, &mut client, &mut host)?;
            for bytes in client.timing.datagrams.drain(..) {
                if ms == 2600 {
                    writeln!(log, "drop drag delta")?;
                } else {
                    let packet = deliver(&mut up, bytes)?;
                    host.receive_packet(&packet, clock())?;
                    host.receive_packet(&packet, clock())?; // duplicate
                }
            }
            while live_input(&mut host, &mut a) == 1 {
                assert!(live_translate(
                    &mut policy,
                    a,
                    clock() as f64 * 1e-9,
                    &mut Injection::default()
                ));
                writeln!(
                    log,
                    "{ms} kind={} x={} y={} phase={} momentum={}",
                    a.kind, a.x, a.y, a.phase, a.momentum
                )?;
            }
        }
    }
    assert!(!live_drag_expired(&mut policy, 5.));
    SIM_TIME.set(0);
    assert_eq!(log, include_str!("gestures.golden"));
    Ok(())
}
