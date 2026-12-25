//! On Linux the pictures are coded as a host without a graphics card does it: the host's own
//! H.264 through OpenH264 (hosts/linux/openh264.h). A Mac uses Apple's encoder.
fn main() {
    println!("cargo:rerun-if-changed=codec.cpp");
    println!("cargo:rerun-if-changed=../../hosts/linux/openh264.h");
    println!("cargo:rerun-if-changed=../../hosts/windows/software.h");
    println!("cargo:rerun-if-env-changed=OPENH264_HEADERS");
    println!("cargo:rustc-check-cfg=cfg(software)");
    // Without OpenH264's headers it compiles, but says so when it runs. perf.py brings them.
    let headers = std::env::var("OPENH264_HEADERS").unwrap_or("../../target/linux".into());
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() != "linux"
        || !std::path::Path::new(&headers)
            .join("wels/codec_api.h")
            .exists()
    {
        return;
    }
    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .opt_level(3)
        .define("LAMINAR_NOTE_STDERR", None)
        .include("../../core/live/include")
        .include(headers)
        .file("codec.cpp")
        .compile("perfcodec");
    println!("cargo:rustc-link-lib=dl");
    println!("cargo:rustc-cfg=software");
}
