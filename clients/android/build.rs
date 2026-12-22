fn main() {
    // Elsewhere this crate is empty, so a workspace build on a Mac passes over it.
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() != "android" {
        return;
    }
    let files = ["src/plane.c", "src/jni.c", "src/locked.c", "src/sound.c"];
    for file in files {
        println!("cargo:rerun-if-changed={file}");
    }
    println!("cargo:rerun-if-changed=../../core/live/include/Live.h");
    let mut c = cc::Build::new();
    c.files(files).include("../../core/live/include").warnings_into_errors(true).compile("plane");
    for lib in ["aaudio", "EGL", "GLESv3", "android", "mediandk", "log"] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
