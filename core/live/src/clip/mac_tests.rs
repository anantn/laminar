use super::*;
use crate::clip::tests::*;
use std::time::Instant;

#[test]
fn shared_keeps_text_without_a_promise_or_an_echo() {
    let name = format!("in.kix.laminar.shared.{}", std::process::id());
    let mut board = Board::new(Some(&name));
    let pasteboard = board.board();
    let clip = Clip::default();
    clip.open(1, true, true);
    let theirs = Theirs { id: 1, text: Some("shared".into()), image: None, files: vec![], count: 0, session: 1 };
    board.give(&clip, 0, theirs.clone());
    let count = pasteboard.changeCount();
    assert!(board.given.is_none() && board.from.is_none());
    assert_eq!(clip.state().given, Some(1));
    board.look(&clip);
    assert_eq!(clip.message(100).unwrap(), None);
    board.gone();
    assert_eq!(pasteboard.changeCount(), count);
    let string = unsafe { NSPasteboardTypeString };
    assert_eq!(pasteboard.stringForType(string).unwrap().to_string(), "shared");

    board.give(&clip, 0, Theirs { image: Some(100), ..theirs });
    assert!(board.given.is_some());
    board.gone();
    assert_eq!(pasteboard.stringForType(string).unwrap().to_string(), "shared");
    assert!(board.given.is_none());
    board.look(&clip);
    assert_eq!(clip.message(100).unwrap(), None);
    unsafe { let _: () = msg_send![&pasteboard, releaseGlobally]; }
}

/// A named pasteboard is nobody's clipboard, and reading one asks nobody.
#[test]
fn programs_copy_and_paste() {
    let name = format!("in.kix.laminar.test.{}", std::process::id());
    let board = NSPasteboard::pasteboardWithName(&NSString::from_str(&name));
    let (png, text) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeString) };
    let p = pair(true, calm).ready();
    watch(p.host.clone(), Some(&name)).unwrap();
    let until = |what: &str, done: &dyn Fn() -> bool| {
        let begun = Instant::now();
        while !done() {
            assert!(begun.elapsed() < LONG, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("{what}: {:?}", begun.elapsed());
    };
    let read = |kind: &NSPasteboardType| board.dataForType(kind).map(|d| d.to_vec());
    let put = |all: &[(&NSPasteboardType, &[u8])]| {
        board.clearContents();
        for (kind, b) in all {
            assert!(board.setData_forType(Some(&NSData::with_bytes(b)), kind));
        }
    };
    let types = || board.types().unwrap().iter().map(|t| t.to_string()).collect::<Vec<_>>();
    // On a pasteboard server under load the first look may see the change only half made.
    let from_mac = |c: &Clip, want: &dyn Fn(&Theirs) -> bool| loop {
        let t = theirs(c);
        if want(&t) {
            return t;
        }
    };

    put(&[(text, "from the Mac ✓".as_bytes())]);
    from_mac(&p.viewer, &|t| t.text.as_deref() == Some("from the Mac ✓"));
    p.viewer.copied(crate::clip::tests::text("to the Mac ✓"));
    until("text to the Mac", &|| read(text).is_some_and(|b| b == "to the Mac ✓".as_bytes()));
    // A password stays.
    let mark = NSString::from_str("org.nspasteboard.ConcealedType");
    let item = NSPasteboardItem::new();
    item.setString_forType(&NSString::from_str("hunter2"), text);
    item.setString_forType(&NSString::from_str(""), &mark);
    board.clearContents();
    assert!(board.writeObjects(&NSArray::from_retained_slice(&[ProtocolObject::from_retained(item)])));
    std::thread::sleep(OFTEN * 2);
    while let Some(News::Copied(t)) = p.viewer.next(SHORT) {
        assert_ne!(t.text.as_deref(), Some("hunter2"));
    }
    // An image, with TIFF for the programs that want it.
    let image = noise(2_000_000);
    put(&[(png, &image)]);
    let t = from_mac(&p.viewer, &|t| t.image.is_some());
    assert!(p.viewer.image(&t).unwrap() == image);
    p.viewer.copied(Copied { image: Some(image.clone()), ..Default::default() });
    until("an image is offered", &|| types().iter().any(|t| t == "org.nspasteboard.TransientType"));
    until("and pasted", &|| read(png).is_some_and(|b| b == image));

    // Files from the Mac, by address as Finder gives them.
    let from = tempfile::tempdir().unwrap();
    let files = tree(from.path());
    let urls: Vec<_> = files
        .iter()
        .map(|f| NSURL::fileURLWithPath(&NSString::from_str(f.to_str().unwrap())))
        .map(ProtocolObject::from_retained)
        .collect();
    board.clearContents();
    assert!(board.writeObjects(&NSArray::from_retained_slice(&urls)));
    let t = from_mac(&p.viewer, &|t| t.count == 2);
    let to = tempfile::tempdir().unwrap();
    p.viewer.save(&t, to.path(), |_, _| true).unwrap();
    assert!(std::fs::read(to.path().join("album/one.bin")).unwrap() == noise(3_000_000));
    // And to it, one item each, fetched by the first that is read.
    p.viewer.copied(copied(files));
    let promised = || types().iter().any(|t| t == "org.nspasteboard.TransientType");
    until("files are offered", &|| promised() && board.pasteboardItems().is_some_and(|i| i.len() == 2));
    let url = unsafe { NSPasteboardTypeFileURL };
    let begun = Instant::now();
    let got: Vec<_> = board
        .pasteboardItems()
        .unwrap()
        .iter()
        .map(|i| NSURL::URLWithString(&i.stringForType(url).unwrap()).unwrap().path().unwrap())
        .map(|p| PathBuf::from(p.to_string()))
        .collect();
    println!("their contents: {:?}", begun.elapsed());
    assert!(!got[0].starts_with(from.path()));
    assert!(std::fs::read(got[0].join("one.bin")).unwrap() == noise(3_000_000));
    assert_eq!(std::fs::read(&got[1]).unwrap(), b"hello");
    // The link goes, and with it the promise.
    p.viewer.copied(Copied { image: Some(image), ..Default::default() });
    until("another image", &|| promised() && types().iter().any(|t| *t == png.to_string()));
    p.end();
    until("nothing left after the session", &|| types().is_empty());
    unsafe { let _: () = msg_send![&board, releaseGlobally]; }
}

/// The promise that look_window gives a second window, without a pasteboard.
fn pass(from: &Clip, t: Theirs, to: &Clip) {
    let p = Pasted {
        clip: from.clone(),
        theirs: t,
        image: Arc::new(Mutex::new(Coming::Unasked)),
        files: Mutex::new(Coming::Unasked),
    };
    let relay = p.relay();
    Clip::offer_locked(to.state(), Copied::default(), false, None, Some(relay));
}

#[test]
fn two_windows_paste_from_each_other_and_neither_keeps_the_other_alive() {
    let (a, b) = (pair(true, calm).ready(), pair(true, calm).ready());
    let (one, two) = (noise(1_250_000), noise(1_500_000));
    a.host.copied(Copied { image: Some(one.clone()), ..Default::default() });
    b.host.copied(Copied { image: Some(two.clone()), ..Default::default() });
    let (x, y) = (theirs(&a.viewer), theirs(&b.viewer));
    pass(&a.viewer, x, &b.viewer);
    pass(&b.viewer, y, &a.viewer);
    let (x, y) = (theirs(&a.host), theirs(&b.host));
    thread::scope(|s| {
        s.spawn(|| assert!(a.host.image(&x).unwrap() == two));
        s.spawn(|| assert!(b.host.image(&y).unwrap() == one));
    });
    let weak = Arc::downgrade(&a.viewer.0);
    a.end();
    assert!(weak.upgrade().is_none());
    let start = Instant::now();
    assert_eq!(b.host.image(&y).unwrap_err().to_string(), super::super::ENDED);
    assert!(start.elapsed() < SHORT);
    b.end();
}

#[test]
fn ending_either_half_of_a_paste_between_windows_stops_the_other() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = from.path().join("long");
    std::fs::File::create(&file).unwrap().set_len(30_000_000).unwrap();
    let (a, b) = (pair(true, calm).ready(), pair(true, calm).ready());
    a.host.copied(copied(vec![file]));
    pass(&a.viewer, theirs(&a.viewer), &b.viewer);
    let t = theirs(&b.host);
    for how in 0..4 {
        let mut stopped = false;
        let got = b.host.save(&t, to.path(), |done, _| {
            if done > 500_000 && !stopped {
                stopped = true;
                assert!(a.host.progress().unwrap().done < 15_000_000);
                match how {
                    0 => return false, // the reader is dropped
                    1 => b.viewer.cancel(),
                    2 => a.viewer.cancel(),
                    _ => a.stop.store(true, Ordering::SeqCst),
                }
            }
            true
        });
        assert!(stopped && got.is_err());
        assert!(std::fs::read_dir(to.path()).unwrap().next().is_none());
        let begun = Instant::now();
        while a.host.progress().is_some() || a.viewer.progress().is_some() || b.viewer.progress().is_some() {
            assert!(begun.elapsed() < LONG);
            thread::sleep(Duration::from_millis(5));
        }
    }
    a.end();
    let start = Instant::now();
    assert!(b.host.save(&t, to.path(), |_, _| true).is_err());
    assert!(start.elapsed() < SHORT);
    b.end();
}

#[test]
fn dropping_a_paste_stops_even_a_source_that_has_sent_nothing() {
    use crate::clip::{OFFER, PART, STOP, WANT, What, message};
    let (x, y, b) = (Clip::default(), Clip::default(), Clip::default());
    x.open(1, true, false);
    y.open(1, true, false);
    b.open(1, true, true);
    let pump = || {
        while let Some(m) = b.message(PART).unwrap() {
            y.handle(1, &m).unwrap();
        }
    };
    let read = |clip: &Clip| {
        let start = Instant::now();
        loop {
            if let Some(m) = clip.message(PART).unwrap() {
                break m;
            }
            assert!(start.elapsed() < SHORT);
            thread::sleep(Duration::from_millis(1));
        }
    };
    for what in [What::List, What::Files, What::Image] {
        let offer: &[u8] = if what == What::Image { br#"{"image":8}"# } else { br#"{"count":1,"files":["f"]}"# };
        x.handle(1, &message(OFFER, 1, offer)).unwrap();
        pass(&x, theirs(&x), &y);
        b.handle(1, &read(&y)).unwrap();
        let t = theirs(&b);
        let get = b.get(&t, what, 0, u64::MAX, 0).unwrap();
        pump();
        let want = read(&x);
        assert_eq!(want[0], WANT);
        drop(get);
        pump();
        assert_eq!(read(&x), message(STOP, u32::from_le_bytes(want[1..5].try_into().unwrap()), &[]));
        assert!(x.state().getting.is_empty());
        assert!(y.message(PART).unwrap().is_none());
    }
}
