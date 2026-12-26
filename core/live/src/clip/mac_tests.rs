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
