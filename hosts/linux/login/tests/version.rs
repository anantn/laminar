//! Track the version printed by laminar-login allow version and the sources it covers.
#[path = "../../../windows/locked/tests/common/mod.rs"]
mod common;
use std::path::Path;

const KNOWN: (u32, u64) = (1, 0xa2f7f86241e35949);

#[test]
fn login_sources_match_the_package() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for path in [
        "src", "build.rs", "build.sh", "fetch.c", "in.kix.laminar.login.policy",
        "laminar-login.conf", "laminar-login.service", "../../login",
        "../../windows/locked/src", "../../../core/locked/src",
    ] {
        common::add(&mut hash, &root.join(path));
    }
    let version = include_str!("../src/files.rs")
        .lines()
        .find_map(|s| s.strip_prefix("pub const VERSION: u32 = ")?.strip_suffix(';'))
        .unwrap()
        .parse::<u32>()
        .unwrap();
    assert!((version, hash) == KNOWN, "Linux sign-in changed. Put ({version}, {hash:#x}) here");
}
