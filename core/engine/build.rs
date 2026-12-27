use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    process::{Command, Stdio},
};

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(["-C", "../.."])
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The commit these sources are, and a hash of any changes to it. Cargo
/// compiles the engine again when this differs. Two revisions still need their
/// own target folders: Cargo can also reuse the other's copy of this script.
fn source() -> Option<String> {
    // `git archive` writes the commit here.
    let archived = fs::read_to_string("REVISION").ok()?;
    if !archived.starts_with('$') {
        return Some(archived.trim().to_owned());
    }
    // Not the repository that an unpacked copy happens to sit in.
    let top = fs::canonicalize(git(&["rev-parse", "--show-toplevel"])?).ok()?;
    if top != fs::canonicalize("../..").ok()? {
        return None;
    }
    let commit = git(&["rev-parse", "HEAD"])?;
    let paths = ["--", "core", "hosts", "clients", "Cargo.toml", "Cargo.lock"];
    let mut diff = Command::new("git")
        .args(["-C", "../..", "diff", "--binary", "HEAD"])
        .args(paths)
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let changes = Command::new("git")
        .args(["hash-object", "--stdin"])
        .stdin(diff.stdout.take()?)
        .output()
        .ok()?;
    diff.wait().ok()?;
    let changes = String::from_utf8(changes.stdout).ok()?;
    // Git's name for an empty file.
    Some(if changes.starts_with("e69de29b") {
        commit
    } else {
        format!("{commit}+{}", changes.get(..8)?)
    })
}

fn main() {
    println!("cargo:rerun-if-changed=REVISION");
    let source = if env::var("PROFILE").unwrap() == "release" {
        // No such file, so every release build compiles the engine again.
        println!("cargo:rerun-if-changed=.ask-every-time");
        source().unwrap_or_else(|| "unknown".into())
    } else {
        "debug".into()
    };
    println!("cargo:rustc-env=LAMINAR_SOURCE={source}");
    println!("cargo:rerun-if-changed=Video.swift");
    println!("cargo:rerun-if-changed=Video.h");
    println!("cargo:rerun-if-changed=../live/include/Live.h");
    let (platform, target) = match env::var("TARGET").unwrap().as_str() {
        "aarch64-apple-ios" => ("iphoneos", Some("arm64-apple-ios26.0")),
        "aarch64-apple-ios-sim" => ("iphonesimulator", Some("arm64-apple-ios26.0-simulator")),
        "aarch64-apple-tvos" => ("appletvos", Some("arm64-apple-tvos26.0")),
        "aarch64-apple-tvos-sim" => ("appletvsimulator", Some("arm64-apple-tvos26.0-simulator")),
        _ if env::var("CARGO_CFG_TARGET_OS").unwrap() == "macos" => ("macosx", None),
        _ => return,
    };
    let sdk = Command::new("xcrun")
        .args(["--sdk", platform, "--show-sdk-path"])
        .output()
        .unwrap();
    let sdk = String::from_utf8(sdk.stdout).unwrap();
    let sdk = sdk.trim();
    let mut compiler = Command::new("swiftc");
    if platform.ends_with("simulator") {
        println!("cargo:rerun-if-env-changed=FIXTURE");
        if env::var("FIXTURE").as_deref() == Ok("1") {
            compiler.args(["-D", "FIXTURE"]);
        }
    }
    if let Some(target) = target {
        compiler.args(["-sdk", sdk, "-target", target]);
    } else {
        println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
        if let Ok(version) = env::var("MACOSX_DEPLOYMENT_TARGET") {
            let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
            let arch = if arch == "aarch64" { "arm64" } else { &arch };
            compiler.args(["-target", &format!("{arch}-apple-macos{version}")]);
        }
    }
    let out = env::var("OUT_DIR").unwrap();
    compiler.args([
        "-parse-as-library",
        "-import-objc-header",
        "Video.h",
        "-O",
        "-module-cache-path",
        &format!("{out}/cache"),
        "-emit-library",
        "-static",
        "-module-name",
        "layer",
        "Video.swift",
        "-o",
    ]);
    // Compare contents, not times: this script runs on every release build.
    let mut inputs = DefaultHasher::new();
    format!("{compiler:?}{sdk}").hash(&mut inputs);
    let swift = Command::new("swiftc").arg("--version").output().unwrap();
    swift.stdout.hash(&mut inputs);
    for file in ["Video.swift", "Video.h", "../live/include/Live.h"] {
        fs::read(file).unwrap().hash(&mut inputs);
    }
    // The hash is in the name, so no other revision's library can be linked.
    let layer = format!("layer-{:016x}", inputs.finish());
    let library = format!("{out}/lib{layer}.a");
    if !Path::new(&library).exists() {
        let part = format!("{out}/part.a");
        assert!(compiler.arg(&part).status().unwrap().success());
        fs::rename(part, library).unwrap();
    }
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-lib=static={layer}");
    if target.is_none() {
        println!("cargo:rustc-link-search=native=/usr/lib/swift");
    }
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
}
