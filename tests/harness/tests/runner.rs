//! Black-box runs invoke the actual CLI with linked engines.
//! Default measurement window here is 1 s of input plus 500 ms of settling.
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
const BIN: &str = env!("CARGO_BIN_EXE_laminar-harness");
fn output(tag: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/wp1-tests")
        .join(std::process::id().to_string())
        .join(tag)
}
fn invoke(dir: &str, args: &[&str]) -> Output {
    Command::new(BIN)
        .current_dir("../..")
        .args(args)
        .arg("--out")
        .arg(output(dir))
        .output()
        .unwrap()
}
fn success(o: Output) {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}
fn run(tag: &str, engine: &str, profile: &str, seed: &str, extra: &[&str]) -> Value {
    let mut args = vec![
        "run",
        "--engine",
        engine,
        "--profile",
        profile,
        "--source",
        "typing",
        "--seed",
        seed,
        "--duration-ms",
        "1000",
    ];
    args.extend_from_slice(extra);
    success(invoke(tag, &args));
    let dir = output(tag);
    assert!(dir.join("timing.json").is_file());
    serde_json::from_slice(&fs::read(dir.join("report.json")).unwrap()).unwrap()
}
fn matrix(tag: &str, engines: &str, seeds: &str, workers: &str) -> BTreeMap<String, Vec<u8>> {
    success(invoke(
        tag,
        &[
            "matrix",
            "--engines",
            engines,
            "--sources",
            "static,typing",
            "--profiles",
            "lan,cell-choppy",
            "--seeds",
            seeds,
            "--duration-ms",
            "250",
            "--settle-ms",
            "100",
            "--workers",
            workers,
        ],
    ));
    // WP3 adds exactly two top-level viewer files alongside the cell directories.
    for file in ["index.html", "matrix.json"] {
        assert!(output(tag).join(file).is_file());
    }
    fs::read_dir(output(tag))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            !matches!(
                path.file_name().unwrap().to_str(),
                Some("index.html" | "matrix.json")
            )
        })
        .map(|path| {
            let report = fs::read(path.join("report.json")).unwrap();
            let id = path.file_name().unwrap().to_str().unwrap().to_owned();
            assert_eq!(
                serde_json::from_slice::<Value>(&report).unwrap()["run_id"],
                id
            );
            (id, report)
        })
        .collect()
}
#[test]
fn deterministic_runs_and_matrix() {
    // Raw typing twice, then 16 cells of 350 ms in reversed orders.
    let a = run("first", "raw", "cell-choppy", "7", &[]);
    run("second", "raw", "cell-choppy", "7", &[]);
    assert!(
        fs::read(output("first/report.json")).unwrap()
            == fs::read(output("second/report.json")).unwrap()
    );
    let b = run("other", "raw", "cell-choppy", "8", &[]);
    assert_ne!(a["final_source_hash"], b["final_source_hash"]);
    assert_ne!(a["network_processes"], b["network_processes"]);
    let one = matrix("one", "null,raw", "1,2", "1");
    let many = matrix("many", "raw,null", "2,1", "4");
    assert_eq!(one.len(), 16);
    assert!(one == many);
}
#[test]
fn engine_independent_network() {
    // 1500 ms on both links. Compare empty, paced and competing workloads.
    let a = run("empty", "null", "cell-choppy", "49", &[]);
    let b = run(
        "paced",
        "cbr-probe",
        "cell-choppy",
        "49",
        &["--params", "500,1000000"],
    );
    assert_eq!(a["network_processes"], b["network_processes"]);
    assert_ne!(
        a["down"]["flows"]["engine"]["ingress"],
        b["down"]["flows"]["engine"]["ingress"]
    );
    let extra = include_str!("../../profiles/cell-choppy.toml")
        .replace("inject_p0 = true", "inject_p0 = false")
        .replace("reorder_ppm = 0", "reorder_ppm = 500000")
        .replace("duplicate_ppm = 0", "duplicate_ppm = 200000")
        .replacen(
            "cross = false",
            "cross={rate_bps=300000,payload=500,on_ms=100,off_ms=100}",
            1,
        );
    let path = output("extra.toml");
    fs::write(&path, extra).unwrap();
    let c = run("compete", "raw", path.to_str().unwrap(), "49", &[]);
    assert_eq!(b["network_processes"], c["network_processes"]);
    assert!(
        c["down"]["flows"]["cross"]["ingress"]["wire"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(c["up"]["flows"]["p0"]["ingress"]["wire"], 0);
    assert_eq!(
        a["up"]["flows"]["p0"]["ingress"]["wire"],
        76 * 140 + 188 * 104
    );
}
fn reject(mode: &str, reason: &str) {
    // Liar starts at zero. Observe through the first failure or 10 ms.
    let o = invoke(
        reason,
        &[
            "run",
            "--engine",
            "liar",
            "--profile",
            "lan",
            "--source",
            "static",
            "--seed",
            "4",
            "--params",
            mode,
            "--duration-ms",
            "10",
            "--settle-ms",
            "0",
        ],
    );
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains(reason), "{err}");
}
#[test]
fn livelock_guard() {
    reject("livelock", "livelock")
}
#[test]
fn liar_and_oversize() {
    reject("", "accounting error");
    reject("oversize", "oversize payload");
}
#[test]
fn raw_typing_end_to_end() {
    // 8 typing captures, sample at 60 Hz through 1500 ms.
    for profile in ["lan", "cell-choppy"] {
        let r = run(profile, "raw", profile, "57", &[]);
        assert_eq!(r["source_frames"], 8);
        let charges = r["costs"].as_array().unwrap();
        for (op, rate) in [(1, 12), (2, 6)] {
            let charge = charges.iter().find(|c| c["ops"][0]["op_id"] == op).unwrap();
            let units: u64 = charge["ops"]
                .as_array()
                .unwrap()
                .iter()
                .map(|o| o["units"].as_u64().unwrap())
                .sum();
            assert!(units > 0);
            assert_eq!(
                charge["until_ns"].as_u64().unwrap() - charge["at_ns"].as_u64().unwrap(),
                rate * units
            );
        }
        let samples = r["presentation"]["samples"].as_array().unwrap();
        assert_eq!(samples.len(), 91);
        assert!(r["down"]["engine_classes"]["tiles"].as_u64().unwrap() > 0);
        assert!(r["presentation"]["updated"].as_u64().unwrap() > 0);
        if profile == "lan" {
            assert_eq!(samples.last().unwrap()["hash"], r["final_source_hash"]);
        }
    }
}

#[test]
fn raw_nack_repair() {
    // Lose the whole second typing update, then expose the gap at 250 ms.
    // Verify that feedback, repair bytes and the displayed pixels agree.
    let text = include_str!("../../profiles/lan.toml")
        .replacen("outages = []", "outages = [{start_ms=125, end_ms=126}]", 1)
        .replacen("outage_mode = \"hold\"", "outage_mode = \"drop\"", 1);
    let path = output("gap.toml");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    let r = run("repair", "raw", path.to_str().unwrap(), "17", &[]);
    let dropped = &r["down"]["flows"]["engine"]["drops"]["outage"];
    assert_eq!(dropped["packets"], 2);
    assert_eq!(
        r["down"]["engine_classes"]["retransmit"],
        dropped["payload"]
    );
    assert_eq!(r["up"]["engine_classes"]["feedback"], 8);
    assert_eq!(
        r["presentation"]["samples"][90]["hash"],
        r["final_source_hash"]
    );
}

#[test]
fn synthetic_cadence_and_damage() {
    use laminar_harness::source::{Source, Spec};
    // Inspect the generator for 1 s at both video cadences. The frame count
    // also checks segment boundaries and the fixed typing/scroll clocks.
    for (name, count) in [
        ("static", 1),
        ("typing", 8),
        ("scroll", 60),
        ("video", 30),
        ("video:96x64:60", 60),
        ("mixed:96x64:60", 33),
    ] {
        let mut s = Source::new(Spec::parse(name, 1000).unwrap(), 5);
        let mut last = None;
        for i in 1..=count {
            let frame = s.capture();
            let counter = frame.pixels()[..128]
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .fold(0, |v, (bit, p)| v | ((p[0] as u64 & 1) << bit));
            assert_eq!(counter, i);
            assert!(frame.captured < 1_000_000_000);
            if name == "typing" && i > 1 {
                assert_eq!(frame.dirty.len(), 2);
            }
            if let Some(prev) = last {
                assert_ne!(frame.pixels(), prev);
            }
            last = Some(frame.pixels().to_vec());
        }
        assert_eq!(s.next, u64::MAX);
        assert_eq!(
            s.markers.len(),
            if name.starts_with("mixed") { 4 } else { 1 }
        );
    }
}
