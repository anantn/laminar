//! An installed helper of the same version stays in place.
#[path = "../../../windows/locked/tests/common/mod.rs"]
mod common;
use std::{fs, path::Path};

const KNOWN: (i32, u64) = (3, 0x7ba26c9905d3eed4);

#[test]
fn a_change_of_the_helper_has_a_number() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for folder in ["src", "../../windows/locked/src", "../../../core/locked/src", "../../../core/code/src"] {
        common::add(&mut hash, &root.join(folder));
    }
    let mut files: Vec<_> = fs::read_dir(root).unwrap().map(|f| f.unwrap().path()).collect();
    files.sort();
    for path in files {
        if matches!(path.extension().and_then(|s| s.to_str()), Some("swift" | "h")) || path.ends_with("build.sh") {
            common::add(&mut hash, &path);
        }
    }
    // The helper is a static library. Read VERSION the same way build.sh does.
    let version = include_str!("../src/files.rs")
        .lines()
        .find_map(|s| s.strip_prefix("pub const VERSION: i32 = ")?.strip_suffix(';'))
        .unwrap()
        .parse::<i32>()
        .unwrap();
    assert!(
        (version, hash) == KNOWN,
        "The helper changed. Raise VERSION in src/files.rs if Macs that have it should get this, then put ({version}, {hash:#x}) here"
    );
}
