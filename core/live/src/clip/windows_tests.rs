use super::*;
use crate::clip::tests::*;

#[test]
fn bitmaps_and_png_say_the_same() {
    // 3 x 2, bottom up, with rows padded to 4 bytes.
    let mut dib = vec![];
    for v in [40u32, 3, 2, 1 | 24 << 16, 0, 0, 0, 0, 0, 0] {
        dib.extend(v.to_le_bytes());
    }
    let (low, high) = ([1u8, 2, 3, 4, 5, 6, 7, 8, 9, 0, 0, 0], [11u8, 12, 13, 14, 15, 16, 17, 18, 19, 0, 0, 0]);
    dib.extend(low);
    dib.extend(high);
    let png = to_png(&dib).unwrap();
    let back = to_dib(&png).unwrap();
    assert_eq!(back[40..52], [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255]);
    assert!(to_png(&back).unwrap() == png);
    for n in 0..dib.len() {
        assert!(to_png(&dib[..n]).is_err());
    }
}

/// Reads and writes the clipboard as programs do. Over SSH Windows gives a
/// process a window station of its own, and so a clipboard of its own.
#[test]
#[ignore = "run over SSH, never on somebody's screen"]
fn programs_copy_and_paste() {
    assert_ne!(station(), "WinSta0", "this is somebody's own clipboard");
    let p = pair(true, calm).ready();
    watch(p.host.clone()).unwrap();
    unsafe { OleInitialize(None).unwrap() };
    let (f, me) = (formats(), window().unwrap());
    // Whoever empties the clipboard waits for the window that filled it.
    let pump = || unsafe {
        let mut m = MSG::default();
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&m);
        }
    };
    let put = |all: &[(u16, &[u8])]| {
        pump();
        let _open = Open::new(me).unwrap();
        unsafe {
            EmptyClipboard().unwrap();
            for (format, b) in all {
                SetClipboardData((*format).into(), Some(HANDLE(memory(b).unwrap().0))).unwrap();
            }
        }
    };
    let until = |what: &str, done: &dyn Fn() -> bool| {
        let begun = std::time::Instant::now();
        while !done() {
            assert!(begun.elapsed() < LONG, "{what}");
            pump();
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("{what}: {:?}", begun.elapsed());
    };
    let read = |format: u16| {
        pump();
        Open::new(me).ok()?.read(format, 1 << 30).ok()
    };

    // Text, both ways, with the line ends of each side.
    put(&[(TEXT, &wide("from\nWindows ✓"))]);
    assert_eq!(theirs(&p.viewer).text.as_deref(), Some("from\nWindows ✓"));
    p.viewer.copied(text("to\nWindows ✓"));
    until("text to Windows", &|| read(TEXT).is_some_and(|b| b.starts_with(&wide("to\nWindows ✓"))));
    // Pasted from a phone: here first, then the host presses the keys.
    p.viewer.paste(text("from a phone"));
    until("text pasted into Windows", &|| p.typed.lock().unwrap().len() == 1);
    assert!(read(TEXT).unwrap().starts_with(&wide("from a phone")));
    // A password stays.
    put(&[(TEXT, &wide("hunter2")), (f.exclude, &[0; 4])]);
    assert_eq!(p.viewer.next(SHORT), None);
    put(&[(TEXT, &wide("hunter2")), (f.history, &[0; 4])]);
    assert_eq!(p.viewer.next(SHORT), None);
    // A bitmap goes as PNG and comes back as both.
    let mut dib = vec![];
    for v in [40u32, 100, 50, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        dib.extend(v.to_le_bytes());
    }
    dib.extend(noise(100 * 50 * 4).chunks(4).flat_map(|c| [c[0], c[1], c[2], 255]));
    put(&[(DIB, &dib)]);
    let t = theirs(&p.viewer);
    let png = p.viewer.image(&t).unwrap();
    assert!(to_dib(&png).unwrap()[40..] == dib[40..]);
    p.viewer.copied(Copied { image: Some(png.clone()), ..Default::default() });
    until("an image to Windows", &|| has(f.png) && read(f.png).is_some_and(|b| b.starts_with(&png)));
    assert!(read(DIB).unwrap()[40..][..20_000] == dib[40..]);

    // Files from here, by name as Explorer gives them.
    let from = tempfile::tempdir().unwrap();
    let files = tree(from.path());
    let mut drop = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
    for name in &files {
        drop.extend(name.to_str().unwrap().encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    }
    drop.extend([0, 0]);
    put(&[(CF_HDROP.0, &drop)]);
    let t = theirs(&p.viewer);
    let to = tempfile::tempdir().unwrap();
    p.viewer.save(&t, to.path(), |_, _| true).unwrap();
    assert!(std::fs::read(to.path().join("album/one.bin")).unwrap() == noise(3_000_000));

    // And to here, through OLE as Explorer reads them.
    p.viewer.copied(copied(files.clone()));
    until("files to Windows", &|| has(f.descriptor));
    assert!(!has(TEXT));
    let object = unsafe { OleGetClipboard().unwrap() };
    let get = |format: u16, index: i32, kind: TYMED| {
        let f = FORMATETC {
            cfFormat: format,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: index,
            tymed: kind.0 as u32,
        };
        unsafe { object.GetData(&f) }
    };
    let list = bytes(unsafe { get(f.descriptor, -1, TYMED_HGLOBAL).unwrap().u.hGlobal }, 1 << 20).unwrap();
    let n = u32::from_le_bytes(list[..4].try_into().unwrap()) as usize;
    let mut got = std::collections::BTreeMap::<String, Vec<u8>>::new();
    let begun = std::time::Instant::now();
    for i in 0..n {
        let d = unsafe { list[4..].as_ptr().cast::<FILEDESCRIPTORW>().add(i).read_unaligned() };
        let name = d.cFileName;
        let name = String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap()]);
        if d.dwFileAttributes == 0x10 {
            continue;
        }
        let stream = unsafe { get(f.contents, i as i32, TYMED_ISTREAM).unwrap().u.pstm.as_ref().unwrap().clone() };
        let (mut all, mut part) = (vec![], vec![0u8; 100_000]);
        loop {
            let mut n = 0;
            unsafe { stream.Read(part.as_mut_ptr().cast(), 100_000, Some(&mut n)).unwrap() };
            if n == 0 {
                break;
            }
            all.extend(&part[..n as usize]);
        }
        got.insert(name, all);
    }
    println!("their contents: {:?}", begun.elapsed());
    assert_eq!(got.keys().collect::<Vec<_>>(), ["album\\nothing", "album\\one.bin", "notes.txt"]);
    assert!(got["album\\one.bin"] == noise(3_000_000) && got["notes.txt"] == b"hello");
    std::mem::drop(object);
    // For a browser: on disk, and before the keys that paste them.
    p.typed.lock().unwrap().clear();
    p.viewer.paste(copied(files));
    until("files pasted into Windows", &|| p.typed.lock().unwrap().len() == 1);
    let begun = std::time::Instant::now();
    let drop = read(CF_HDROP.0).unwrap();
    println!("their names: {:?}", begun.elapsed());
    let names: Vec<_> = drop[20..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let names: Vec<_> = names.split(|c| *c == 0).filter(|n| !n.is_empty()).map(|n| PathBuf::from(String::from_utf16_lossy(n))).collect();
    assert_eq!(names.len(), 2);
    assert!(std::fs::read(names[0].join("one.bin")).unwrap() == noise(3_000_000));
    assert_eq!(std::fs::read(&names[1]).unwrap(), b"hello");
    // The link goes, and with it what can't be pasted any more.
    assert!(has(f.descriptor));
    p.end();
    until("nothing left after the session", &|| !has(f.descriptor));
}
