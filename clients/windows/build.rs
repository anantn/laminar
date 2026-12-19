use std::env;
fn main() {
    println!("cargo:rerun-if-env-changed=SDL3_DIR");
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    for var in ["SDL3_DIR", "FFMPEG_DIR"] {
        if let Ok(dir) = env::var(var) {
            println!("cargo:rustc-link-search=native={dir}/lib");
        }
    }
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        println!("cargo:rerun-if-changed=d3d11.cpp");
        cc::Build::new()
            .cpp(true)
            .cpp_link_stdlib(None)
            .include(format!("{}/include", env::var("FFMPEG_DIR").unwrap()))
            .include(format!("{}/include", env::var("SDL3_DIR").unwrap()))
            .flag("-fno-exceptions")
            .flag("-fno-rtti")
            .file("d3d11.cpp")
            .compile("desktop_gpu");
        // The exe's icon (UI v1, b1a glass streamlines with redrawn small sizes).
        println!("cargo:rerun-if-changed=ui/laminar.rc");
        println!("cargo:rerun-if-changed=ui/Laminar.ico");
        let res = format!("{}/laminar-res.o", env::var("OUT_DIR").unwrap());
        let ok = std::process::Command::new("x86_64-w64-mingw32-windres")
            .args(["ui/laminar.rc", "-O", "coff", "-o", &res])
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            println!("cargo:rustc-link-arg-bins={res}");
        }
        for lib in [
            "avcodec", "avutil", "ole32", "user32", "bcrypt", "gdi32", "winmm",
            "imm32", "oleaut32", "version", "uuid", "advapi32", "setupapi", "shell32", "dinput8", "d3dcompiler_47",
        ] {
            println!("cargo:rustc-link-lib={lib}");
        }
        // windows.sh builds these itself, and cargo doesn't look at them. A viewer
        // linked with the old ones would look new.
        for var in ["FFMPEG_DIR", "SDL3_DIR"] {
            println!("cargo:rerun-if-changed={}/lib", env::var(var).unwrap());
        }
    } else if env::var("CARGO_CFG_TARGET_VENDOR").unwrap() != "apple" {
        println!("cargo:rerun-if-changed=decode.c");
        let mut cc = cc::Build::new();
        if let Ok(dir) = env::var("FFMPEG_DIR") {
            cc.include(format!("{dir}/include"));
        }
        if let Ok(dir) = env::var("SDL3_DIR") {
            cc.include(format!("{dir}/include"));
        }
        println!("cargo:rerun-if-changed=plane.c");
        cc.file("decode.c").file("plane.c").compile("decode");
        for lib in ["avcodec", "avutil", "swscale", "xcb", "xcb-present"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
