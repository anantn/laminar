use std::{env, process::Command};
/// The name Windows shows when it asks for an administrator, and in which folder these
/// programs look for Windows' own libraries: only System32, never their own.
fn main() {
    for file in ["../../../clients/windows/ui/laminar.rc", "locked.rc", "locked.manifest"] {
        println!("cargo:rerun-if-changed={file}");
    }
    // The folder with the three programs that the app's laminar-allow.exe has inside.
    println!("cargo:rustc-check-cfg=cfg(brings)");
    println!("cargo:rerun-if-env-changed=LAMINAR_PROGRAMS");
    if env::var_os("LAMINAR_PROGRAMS").is_some() {
        println!("cargo:rustc-cfg=brings");
    }
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "windows" {
        return;
    }
    let res = format!("{}/res.o", env::var("OUT_DIR").unwrap());
    let made = Command::new("x86_64-w64-mingw32-windres")
        .args(["-I../../../clients/windows/ui", "-I.", "locked.rc", "-O", "coff", "-o", &res])
        .status();
    // Not without it: the manifest in there keeps the app's folder out.
    assert!(made.is_ok_and(|s| s.success()), "x86_64-w64-mingw32-windres didn't make {res}");
    println!("cargo:rustc-link-arg-bins={res}");
    println!("cargo:rustc-link-arg-bins=-Wl,-Xlink=/dependentloadflag:0x800");
}
