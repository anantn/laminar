//! Everything in laminar-locked that reads bytes from somebody else.
mod driver;
use crate::{allow, door, hand, jpeg, line, person, say, view};

#[test]
#[ignore]
fn asks() {
    let seeds: Vec<_> = say::tests::asks().iter().map(|ask| ask.write().unwrap()).collect();
    driver::run(&seeds.iter().map(|s| &s[..]).collect::<Vec<_>>(), |p| {
        // Whatever is read is exactly what would be written.
        if let Ok(ask) = say::Ask::read(p) {
            assert_eq!(&ask.write().unwrap()[..], p);
        }
        let mut whole = p.to_vec();
        whole.resize(say::UP, 0);
        if let Ok(ask) = say::Ask::read(&whole) {
            assert_eq!(&ask.write().unwrap()[..], whole);
        }
    });
}
#[test]
#[ignore]
fn tells() {
    let seeds: Vec<_> = say::tests::tells().iter().map(|tell| tell.write().unwrap()).collect();
    driver::run(&seeds.iter().map(|s| &s[..]).collect::<Vec<_>>(), |p| {
        if let Ok(tell) = say::Tell::read(p) {
            assert_eq!(tell.write().unwrap(), p);
        }
    });
}
#[test]
#[ignore]
fn passes() {
    let all: Vec<u8> = door::tests::passes().iter().flat_map(door::Pass::write).collect();
    driver::run(&[&all, &door::Pass::Closed(1, true).write()], |p| {
        let mut got = p.to_vec();
        while let Ok(Some(pass)) = door::Pass::read(&mut got, hand::RECORD) {
            assert!(pass.write().len() + got.len() <= p.len());
        }
        let mut got = p.to_vec();
        while let Ok(Some(record)) = line::unframe(&mut got, hand::RECORD) {
            assert!(record.len() <= hand::RECORD);
        }
    });
}
#[test]
#[ignore]
fn pictures() {
    driver::run(&[&jpeg::tests::jpeg(640, 400), &jpeg::tests::jpeg(1, 9)], |p| {
        if jpeg::size(p).is_ok() {
            assert!(p.starts_with(&[0xff, 0xd8]) && p.ends_with(&[0xff, 0xd9]));
        }
    });
}
/// A PC that says anything at all to a viewer.
#[test]
#[ignore]
fn views() {
    let picture = jpeg::tests::jpeg(640, 400);
    let part = say::Tell::Part { screen: 1, picture: 9, x: 0, y: 0, last: true, jpeg: picture.clone() };
    let begin = say::Tell::Begin { screen: 1, kind: say::Kind::Prompt, width: 640, height: 400, layout: String::new() };
    let mut seeds: Vec<_> = say::tests::tells().iter().map(|tell| tell.write().unwrap()).collect();
    seeds.extend([part.write().unwrap(), begin.write().unwrap(), picture]);
    let mut all = view::tests::seated();
    let mut size = 0;
    driver::run(&seeds.iter().map(|s| &s[..]).collect::<Vec<_>>(), |p| {
        // Too long for a record: it can't even be sent.
        let Ok(sealed) = all.1.seal(p) else { return };
        match all.0.hear(&sealed, 0) {
            Err(_) => all = view::tests::seated(),
            Ok((_, Some(view::Show::Begin { width, height, .. }))) => size = width as u32 * height as u32,
            Ok((_, Some(view::Show::Part { picture, jpeg, last, .. }))) => {
                let (w, h) = jpeg::size(&jpeg).unwrap();
                assert!(w as u32 * h as u32 <= size);
                if last {
                    all.0.shown(picture, 0).unwrap().unwrap();
                }
            }
            Ok(_) => {}
        }
    });
}
/// A stranger, and an approved paired device that says anything at all.
#[test]
#[ignore]
fn connections() {
    let mut v = hand::tests::Viewer::new(1);
    let mut there = hand::tests::hand(&[&v]);
    there.look(Some((say::Kind::Prompt, 1)), (1280, 800), true, 0);
    let mut conn = 0;
    let first = v.first(0, &line::Key::new().public);
    let seeds: Vec<_> = say::tests::asks().iter().map(|ask| ask.write().unwrap()).collect();
    let mut all: Vec<_> = seeds.iter().map(|s| &s[..]).collect();
    all.push(&first);
    let mut seated = false;
    driver::run(&all, |p| {
        there.opened(1, 0);
        assert!(matches!(there.came(1, p, 0)[..], [hand::Do::Close { conn: 1, blame: true }]));
        if !seated {
            conn += 2;
            v.sit(&mut there, conn, 0);
            v.told.clear();
        }
        let sealed = v.line.as_mut().unwrap().0.seal(p).unwrap();
        let done = there.came(conn, &sealed, 0);
        seated = !done.iter().any(|d| matches!(d, hand::Do::Left(_)));
        v.hear(&done);
        assert!(done.iter().all(|d| !matches!(d, hand::Do::Input(ask) if ask.write().is_err())));
    });
}
#[test]
#[ignore]
fn prompt_keys() {
    use base64ct::{Base64, Encoding};
    let chip = person::tests::Chip::new(1);
    let signature = chip.sign(b"said");
    let public = chip.person().public;
    let seed = serde_json::json!({
        "next": 1,
        "prompts": [{
            "id": 0, "name": "Phone", "owner": "A", "key": line::Key::new().public,
            "person": person::Offer::P256(Base64::encode_string(&public))
        }]
    });
    let list = allow::Grants::read(seed.to_string().as_bytes()).unwrap().write();
    driver::run(&[&list, &signature, &public, include_bytes!("../../core/locked/tests/rsa.der")], |p| {
        if let Ok(list) = allow::Grants::read(p) {
            assert_eq!(allow::Grants::read(&list.write()), Ok(list));
        }
        let _ = chip.person().agreed(b"said", p);
        for kind in [person::Kind::P256, person::Kind::Rsa] {
            let _ = person::Person { kind, public: p.to_vec() }.sound();
        }
    });
}
