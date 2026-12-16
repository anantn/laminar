use laminar_trace::{Cursor, Event, EventKind, Reader, Rect, Writer};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
use tempfile::{TempDir, tempdir_in};

fn scratch() -> TempDir {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/wp2-tests");
    fs::create_dir_all(&dir).unwrap();
    tempdir_in(dir).unwrap()
}

#[test]
fn random_bgra_round_trip_and_seek() {
    let dir = scratch();
    let mut w = Writer::create(dir.path(), 129, 67, 2., 4).unwrap();
    let mut state = 123456789_u32;
    let mut frames = vec![];
    let mut times = vec![];
    for i in 0..17 {
        let pixels: Vec<_> = (0..129 * 67 * 4)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        let t = 9_000_000_000 + i * i * 123;
        assert!(w.push(t, &pixels).unwrap());
        times.push(t);
        frames.push(pixels);
    }
    w.finish(u64::MAX).unwrap();
    let mut r = Reader::open(dir.path()).unwrap();
    r.verify().unwrap();
    assert!(r.frame_at(times[0] - 1).unwrap().is_none());
    for i in [6, 3, 4, 1, 12, 8, 7, 16, 0, 15, 13, 11, 2, 5, 10, 9, 14] {
        assert_eq!(r.timestamp(i), Some(times[i]));
        assert_eq!(r.frame(i).unwrap(), frames[i]);
        assert_eq!(r.frame_at(times[i]).unwrap().unwrap(), frames[i]);
        if i > 0 {
            assert_eq!(r.frame_at(times[i] - 1).unwrap().unwrap(), frames[i - 1]);
        }
    }
    assert_eq!(r.frame_at(u64::MAX).unwrap().unwrap(), frames[16]);
    assert!(r.frame(17).is_err());
}

#[test]
fn idle_skips_duplicates_but_advances_capture_clock() {
    let dir = scratch();
    let mut w = Writer::create(dir.path(), 4, 3, 1., 60).unwrap();
    for t in 0..100 {
        assert_eq!(w.push(t, &[33; 48]).unwrap(), t == 0);
    }
    assert!(w.push(98, &[77; 48]).is_err());
    assert!(w.push(99, &[77; 48]).is_err());
    assert!(w.push(100, &[77; 47]).is_err());
    let cursor = Event {
        t: 52,
        data: EventKind::Cursor(Cursor {
            x: 3,
            y: 2,
            shape_id: 7,
            visible: true,
        }),
    };
    w.event(&cursor).unwrap();
    assert!(
        w.event(&Event {
            t: 51,
            data: EventKind::FullScreen { enabled: true }
        })
        .is_err()
    );
    let m = w.finish(101).unwrap();
    assert_eq!(m.frame_count, 1);
    let mut r = Reader::open(dir.path()).unwrap();
    assert_eq!(r.events(), [cursor]);
    assert_eq!(r.frame_at(100).unwrap().unwrap(), &[33; 48]);
    r.verify().unwrap();
}

#[test]
fn clipped_damage_is_relative_even_at_keys() {
    let dir = scratch();
    let mut w = Writer::create(dir.path(), 137, 65, 1., 2).unwrap();
    let mut image = vec![255; 137 * 65 * 4];
    w.push(0, &image).unwrap();
    image[0] = 1;
    image[(64 * 137 + 136) * 4 + 3] = 0;
    w.push(10, &image).unwrap();
    image[64 * 4] = 1;
    w.push(50, &image).unwrap();
    w.finish(51).unwrap();
    let mut r = Reader::open(dir.path()).unwrap();
    assert_eq!(r.dirty(0).unwrap().len(), 6);
    assert_eq!(
        r.dirty(1).unwrap(),
        [
            Rect {
                x: 0,
                y: 0,
                width: 64,
                height: 64
            },
            Rect {
                x: 128,
                y: 64,
                width: 9,
                height: 1
            }
        ]
    );
    assert_eq!(
        r.dirty(2).unwrap(),
        [Rect {
            x: 64,
            y: 0,
            width: 64,
            height: 64
        }]
    );
    r.verify().unwrap();
}

#[test]
fn track_hashes_corruption_and_decoded_hash() {
    let dir = scratch();
    let mut w = Writer::create(dir.path(), 7, 3, 1., 10).unwrap();
    w.push(0, &[0; 84]).unwrap();
    w.event(&Event {
        t: 0,
        data: EventKind::Segment {
            label: "start".into(),
        },
    })
    .unwrap();
    let mut m = w.finish(100).unwrap();
    for (file, expected) in [
        ("frames.ltr", &m.sha256.frames),
        ("meta.jsonl", &m.sha256.meta),
    ] {
        let path = dir.path().join(file);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&bytes)), *expected);
        fs::write(&path, &bytes[1..]).unwrap();
        assert!(Reader::open(dir.path()).is_err());
        fs::write(path, bytes).unwrap();
    }
    // Even a recomputed track SHA cannot mask a bad per-frame reconstruction.
    let path = dir.path().join("frames.ltr");
    let mut bytes = fs::read(&path).unwrap();
    let pos = bytes.len() - 33;
    bytes[pos] ^= 1;
    m.sha256.frames = format!("{:x}", Sha256::digest(&bytes));
    fs::write(path, bytes).unwrap();
    fs::write(
        dir.path().join("manifest.json"),
        serde_json::to_vec(&m).unwrap(),
    )
    .unwrap();
    assert!(Reader::open(dir.path()).unwrap().verify().is_err());
}

// Keep the corpus optional for a clean Rust checkout. The acceptance run uses
// the full browser capture and exercises both the writer and random access.
#[test]
fn browser_frames_when_corpus_present() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../corpus/typing-1280x800@1");
    if !path.exists() {
        eprintln!("record tests/scenes/record-all.sh to exercise the browser fixture");
        return;
    }
    let mut source = Reader::open(path).unwrap();
    let dir = scratch();
    let mut w = Writer::create(dir.path(), 1280, 800, 1., 3).unwrap();
    let indices = [0, 1, 2, 60, 61, 120, 180];
    for i in indices {
        w.push(source.timestamp(i).unwrap(), source.frame(i).unwrap())
            .unwrap();
    }
    w.finish(source.manifest().duration_ns).unwrap();
    let mut r = Reader::open(dir.path()).unwrap();
    r.verify().unwrap();
    for (j, i) in indices.into_iter().enumerate().rev() {
        assert_eq!(r.frame(j).unwrap(), source.frame(i).unwrap());
    }
}
