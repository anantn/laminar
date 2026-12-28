//! A PC keeps its service while the app's has the same VERSION. So a change to its
//! sources that forgets the number would never get there.
mod common;
use std::path::Path;

/// VERSION, and the sources it stands for.
const KNOWN: (u32, u64) = (2, 0x6a86e7a52c6ba429);

#[test]
fn a_change_of_the_service_has_a_number() {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for folder in ["src", "../../../core/locked/src", "../../../core/code/src"] {
        common::add(&mut hash, &Path::new(env!("CARGO_MANIFEST_DIR")).join(folder));
    }
    let now = (laminar_keeper::VERSION, hash);
    assert!(
        now == KNOWN,
        "The service changed. Raise VERSION in src/lib.rs if PCs that have it should get this, and in any case put ({}, {:#x}) here",
        now.0, now.1
    );
}
