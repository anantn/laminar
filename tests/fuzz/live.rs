use super::*;
use laminar_net::{Peer, identity};
mod driver;
const ROW: &str = "1,2,3,100,140,150,-20,10,1200,1,0,170,1,1,27.00,26.844727,1\n";
#[test]
#[ignore]
fn batches() {
    let (seed, _) = batch::encode(ROW).unwrap();
    driver::run(&[&seed, &[0; 30], &[255; 17]], |p| {
        if let Ok(text) = batch::decode(p) {
            let mut rest = text.as_str();
            while !rest.is_empty() {
                let (encoded, n) = batch::encode(rest).unwrap();
                assert!(n > 0);
                assert_eq!(batch::decode(&encoded).unwrap(), rest[..n]);
                rest = &rest[n..];
            }
        }
    });
}
#[test]
#[ignore]
fn reports() {
    let csv = ROW.repeat(3);
    driver::run(&[csv.as_bytes(), ROW.as_bytes(), b"input,1,2\ndispatch,1,1\n"], |p| {
        if let Ok(s) = std::str::from_utf8(p) {
            let _ = report::Row::parse(s);
            let _ = report::render(s, Some(s));
            let _ = report::render(ROW, Some(s));
        }
    });
}
#[test]
#[ignore]
fn inbox() {
    let dir = tempfile::tempdir().unwrap();
    let mut probe = vec![4, 1];
    probe.resize(17, 0);
    let mut batch = probe.clone();
    batch[0] = 2;
    batch.extend(batch::encode(ROW).unwrap().0);
    let mut end = probe.clone();
    end[0] = 3;
    end[9] = ROW.len() as u8;
    end.resize(41, 0);
    end.extend(crc32fast::hash(ROW.as_bytes()).to_le_bytes());
    let last = report::render(ROW, None).unwrap().1;
    end.push(last.len() as u8);
    end.extend(last.as_bytes());
    // The change mask in a valid batch can contain 0xff.
    let burst = vec![probe.clone(); 66].join(&0xfe);
    let sequence = [probe, batch, end].join(&0xfe);
    assert_eq!(sequence.split(|b| *b == 0xfe).count(), 3);
    driver::run(&[&sequence, &burst], |p| {
        let mut r = upload::Reports {
            inbox: Some(upload::Inbox::open(dir.path(), 1).unwrap()),
            ..Default::default()
        };
        for (i, msg) in p.split(|b| *b == 0xfe).take(96).enumerate() {
            let _ = r.handle(msg, i as u64 * 10_000_000);
        }
        for ext in ["csv", "pending", "txt"] {
            let _ = std::fs::remove_file(dir.path().join(format!("session-1.{ext}")));
        }
    });
}
#[test]
#[ignore]
fn stun() {
    let mut seed = vec![1, 1, 0, 12];
    seed.resize(20, 0);
    seed.extend([0, 32, 0, 8, 0, 1, 0x21, 0x13, 0x20, 0x10, 0xa7, 0x46]);
    driver::run(&[&seed], |p| {
        let _ = pair::mapped(p, p);
    });
}
#[test]
#[ignore]
fn udp() {
    let mut peer =
        Peer::live(Instant::now(), "127.0.0.1:49961".parse().unwrap(), None, identity().unwrap(), laminar_net::Keys::Hybrid)
            .unwrap();
    let from = "127.0.0.1:49962".parse().unwrap();
    let mut errors = 0;
    driver::run(&[&[22, 254, 253, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0], &[128; 16], &[0; 24]], |p| {
        let t = Instant::now();
        if peer.receive(t, from, p).is_err() {
            errors += 1;
        }
        let _ = peer.poll(t);
    });
    eprintln!("receive errors {errors}, ignored {}", peer.rejected());
}
#[test]
#[ignore]
fn signalling() {
    let cert = identity().unwrap();
    let peer = || {
        Peer::live(Instant::now(), "127.0.0.1:49961".parse().unwrap(), None, cert.clone(), laminar_net::Keys::Hybrid).unwrap()
    };
    let offer = peer().offer().unwrap();
    let answer = peer().answer(&offer).unwrap();
    let json = serde_json::to_vec(&Hello {
        width: 640,
        height: 480,
        sdp: offer.clone(),
        ..Default::default()
    })
    .unwrap();
    driver::run(&[offer.as_bytes(), answer.as_bytes(), &json], |p| {
        if let Ok(mut hello) = serde_json::from_slice::<Hello>(p) {
            let _ = hello.select_display(hello.mirror);
        }
        if let Ok(s) = std::str::from_utf8(p) {
            let mut a = peer();
            let _ = a.pin(s);
            let _ = a.answer(s);
            let mut b = peer();
            b.offer().unwrap();
            let _ = b.accept(s, laminar_net::Keys::Hybrid);
        }
    });
}
#[test]
#[ignore]
fn viewer() {
    let preview = Preview::encode(&[0; 256], 8, 8, Stamp::default()).unwrap();
    let edit = edit::Edit::encode(
        &[0; 256],
        &[1; 256],
        32,
        8,
        &[Rect { x: 0, y: 0, width: 8, height: 8 }],
        Stamp::default(),
    )
    .unwrap()
    .unwrap();
    driver::run(
        &[
            &preview,
            &edit,
            br#"{"Pong":[1,2,3,4]}"#,
            br#"{"Input":{"kind":1,"x":1,"y":1,"phase":0,"momentum":0,"key":0,"modifiers":0}}"#,
        ],
        |p| {
            let _ = Preview::read(p);
            let _ = edit::Edit::read(p, 1920, 1080);
            let _ = serde_json::from_slice::<Message>(p);
        },
    );
}
