//! Takes the viewer that clients/web/build.sh made, if it is there. Without it
//! everything still builds, and the page says that it is missing.
use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=web");
    let from = Path::new("web/laminar.wasm");
    let to = Path::new(&env::var("OUT_DIR").unwrap()).join("laminar.wasm");
    fs::write(to, fs::read(from).unwrap_or_default()).unwrap();
}
