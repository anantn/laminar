fn main() {
    println!("cargo:rerun-if-changed=src");
    // Cross checks on macOS need no Linux SDK.
    if std::env::var("HOST") != std::env::var("TARGET") {
        return;
    }
    let mut build = cc::Build::new();
    build.file("src/rules.c");
    let linux = std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "linux";
    if linux {
        build.file("src/system.c").file("src/picture.c");
    }
    build.compile("login");
    if linux {
        println!("cargo:rustc-link-lib=systemd");
        println!("cargo:rustc-link-lib=xkbcommon");
    }
}
