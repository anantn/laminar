//! Recorded with the version 5 codecs before Noise sealing, using a 4×4
//! test picture. Requests are padded to 512 bytes. Replies use the two-byte
//! length prefix to separate them here. Only sealed records go on the wire.
use laminar_locked::{
    door::Pass,
    line::{self, Key},
    say::{Ask, Kind, Spot, Tell, Text, Why},
    view::{Act, Show, View},
};

#[test]
fn version_5_prompt_records() {
    let mut up = include_bytes!("v5/viewer.bin").chunks_exact(512);
    let at = Spot { picture: 42, x: 1, y: 2 };
    for ask in [
        Ask::Here, Ask::Agreed(vec![1, 2, 3]), Ask::Drawn(42), Ask::Answer(7, true),
        Ask::Answer(7, false), Ask::Still, Ask::Click { screen: 7, at, right: false, twice: false },
        Ask::Press(7, laminar_locked::say::Key::Enter), Ask::Type(7, Text("x".into()), true),
    ] {
        let bytes = up.next().unwrap();
        assert_eq!(Ask::read(bytes), Ok(ask.clone()));
        assert_eq!(&ask.write().unwrap()[..], bytes);
    }
    assert!(up.next().is_none() && up.remainder().is_empty());

    // An independent v5 responder catches changes to the handshake, request
    // sequence and signature context even if both current ends change together.
    let (pc, device) = (Key::new(), Key::new());
    let (mut view, first) = View::prompt(&device, &pc.public, 0, true).unwrap();
    let mut old = snow::Builder::new("Noise_KK_25519_ChaChaPoly_SHA256".parse().unwrap())
        .prologue(b"laminar/locked/1").unwrap()
        .local_private_key(&pc.save()[32..]).unwrap()
        .remote_public_key(&device.public).unwrap().build_responder().unwrap();
    let mut buf = [0; 1024];
    assert_eq!(old.read_message(&first, &mut buf).unwrap(), 0);
    let n = old.write_message(&[], &mut buf).unwrap();
    let (here, agree) = view.hear(&buf[..n], 1).unwrap();
    let signed = [b"laminar/locked/1/connect/".as_slice(), old.get_handshake_hash()].concat();
    assert_eq!(agree, Some(Show::Agree(signed)));
    let mut old = old.into_transport_mode().unwrap();
    let mut up = include_bytes!("v5/viewer.bin").chunks_exact(512);
    let mut check = |old: &mut snow::TransportState, record: Vec<u8>| {
        let mut plain = [0; 512];
        assert_eq!(old.read_message(&record, &mut plain).unwrap(), 512);
        assert_eq!(plain, up.next().unwrap());
    };
    check(&mut old, here.unwrap());
    check(&mut old, view.agreed(vec![1, 2, 3], 2).unwrap());

    let mut down = include_bytes!("v5/hand.bin").to_vec();
    let mut read = || {
        let bytes = line::unframe(&mut down, 65535).unwrap().unwrap();
        let tell = Tell::read(&bytes).unwrap();
        assert_eq!(tell.write().unwrap(), bytes);
        bytes
    };
    for step in 0..7 {
        let n = old.write_message(&read(), &mut buf).unwrap();
        let now = if step < 3 { 3 + step } else { 505 + step };
        let (send, show) = view.hear(&buf[..n], now).unwrap();
        assert!(send.is_none());
        match step {
            0 => assert_eq!(show, Some(Show::Ready)),
            1 => assert_eq!(show, Some(Show::Begin { kind: Kind::Prompt, width: 4, height: 4, layout: String::new() })),
            2 => {
                assert!(matches!(show, Some(Show::Part { picture: 42, x: 0, y: 0, last: true, .. })));
                check(&mut old, view.shown(42, 5).unwrap().unwrap());
                check(&mut old, view.act(Act::Answer(true), 505).unwrap().unwrap());
            }
            3 => assert_eq!(show, None),
            4 => assert_eq!(show, Some(Show::Nothing(Why::Late))),
            5 => assert_eq!(show, Some(Show::Nothing(Why::Refused))),
            _ => assert_eq!(show, Some(Show::Gone)),
        }
    }
    assert_eq!(Tell::read(&read()), Ok(Tell::Busy));
    assert!(down.is_empty());
}

#[test]
fn version_5_door_records() {
    let mut stream = vec![0, 3, 7, 8, 9];
    assert_eq!(line::frame(&[7, 8, 9]), stream);
    assert_eq!(line::unframe(&mut stream, 528), Ok(Some(vec![7, 8, 9])));
    for (pass, bytes) in [
        (Pass::Opened(1), &[1, 0, 0, 0, 1, 0, 0][..]),
        (Pass::Record(1, vec![7, 8, 9]), &[2, 0, 0, 0, 1, 0, 3, 7, 8, 9]),
        (Pass::Closed(1, false), &[3, 0, 0, 0, 1, 0, 0]),
        (Pass::Closed(1, true), &[4, 0, 0, 0, 1, 0, 0]),
    ] {
        assert_eq!(pass.write(), bytes);
        assert_eq!(Pass::read(&mut bytes.to_vec(), 528), Ok(Some(pass)));
    }
}
