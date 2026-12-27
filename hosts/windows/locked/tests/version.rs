//! A PC keeps its service while the app's has the same VERSION. So a change to its
//! sources that forgets the number would never get there.
use std::{fs, path::Path};

/// VERSION, and the sources it stands for.
const KNOWN: (u32, u64) = (2, 0x51f4be2fcdbad242);

fn add(hash: &mut u64, folder: &Path) {
    let mut all: Vec<_> = fs::read_dir(folder).unwrap().map(|f| f.unwrap().path()).collect();
    all.sort();
    for path in all {
        if path.is_dir() {
            add(hash, &path);
            continue;
        }
        let name = path.file_name().unwrap().to_str().unwrap().bytes();
        // Git may write other line ends on Windows.
        for byte in name.chain(fs::read(&path).unwrap().into_iter().filter(|&b| b != b'\r')) {
            *hash = (*hash ^ byte as u64).wrapping_mul(0x100_0000_01b3);
        }
    }
}

#[test]
fn a_change_of_the_service_has_a_number() {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for folder in ["src", "../../../core/locked/src", "../../../core/code/src"] {
        add(&mut hash, &Path::new(env!("CARGO_MANIFEST_DIR")).join(folder));
    }
    let now = (laminar_keeper::VERSION, hash);
    assert!(
        now == KNOWN,
        "The service changed. Raise VERSION in src/lib.rs if PCs that have it should get this, and in any case put ({}, {:#x}) here",
        now.0, now.1
    );
}
