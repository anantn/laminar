//! Real CLI and local viewer artifacts.
use serde_json::Value;
use std::{fs, path::Path, process::Command};
const BIN: &str = env!("CARGO_BIN_EXE_laminar-harness");
fn invoke(args: &[&str], dir: &Path) {
    let r = Command::new(BIN)
        .current_dir("../..")
        .args(args)
        .arg("--out")
        .arg(dir)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
}
fn read(p: &Path) -> Value {
    serde_json::from_slice(&fs::read(p).unwrap()).unwrap()
}
fn work() -> tempfile::TempDir {
    tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target")).unwrap()
}
fn run(engine: &str, source: &str) -> Value {
    let dir = work();
    invoke(
        &[
            "run",
            "--engine",
            engine,
            "--source",
            source,
            "--profile",
            "lan",
            "--seed",
            "1",
            "--duration-ms",
            "1500",
            "--no-video",
        ],
        dir.path(),
    );
    assert!(!dir.path().join("comparison.mp4").exists());
    read(&dir.path().join("report.json"))
}
fn loses(engine: &str, source: &str, gate: &str) -> Value {
    let raw = run("raw", source);
    let bad = run(engine, source);
    let score =
        |v: &Value| serde_json::from_value::<(f64, u64)>(v["evaluation"]["score"].clone()).unwrap();
    assert_eq!(
        raw["evaluation"]["gates"][gate]["pass"], true,
        "{}",
        raw["evaluation"]
    );
    assert_eq!(
        bad["evaluation"]["gates"][gate]["pass"], false,
        "{}",
        bad["evaluation"]
    );
    assert!(
        score(&bad) > score(&raw),
        "{engine} {} vs raw {}",
        bad["evaluation"],
        raw["evaluation"]
    );
    bad
}
#[test]
fn delay_k_loses() {
    let d = loses("delay-k", "scroll:96x64", "p95_timeliness_ms");
    let p95 = d["metrics"]["p95_timeliness_ms"].as_f64().unwrap();
    assert!((p95 - 300.).abs() < 35., "{p95}");
}
#[test]
fn five_fps_loses() {
    let d = loses("fps5", "scroll:96x64", "delivered_fraction");
    assert!((4.5..=5.5).contains(&d["metrics"]["motion_fps"].as_f64().unwrap()));
    let video = loses("fps5", "video:96x64:30", "delivered_fraction");
    let m = &video["metrics"];
    assert_eq!(m["source_fps"], 30.);
    assert!((m["delivered_fraction"].as_f64().unwrap() - 1. / 6.).abs() < 0.02);
    assert!((4.5..=5.5).contains(&m["delivered_fps"].as_f64().unwrap()));
}
#[test]
fn freeze_loses() {
    let d = loses("freeze", "typing", "freeze_fraction");
    assert!(d["metrics"]["freezes"]["longest_ms"].as_f64().unwrap() > 500.);
}
#[test]
fn blur_loses() {
    loses("blur", "typing", "text_exactness");
}
#[test]
fn chroma_loses_on_coloured_text() {
    // Repeated red H glyphs on a dark blue background with odd canvas
    // dimensions exercise single-pixel strokes and both clipped edges.
    let dir = work();
    let mut writer = laminar_trace::Writer::create(dir.path(), 95, 63, 1., 60).unwrap();
    let pixels: Vec<u8> = (0..63)
        .flat_map(|y| {
            (0..95).flat_map(move |x| {
                let col = x % 8;
                let row = y % 10;
                if (1..=7).contains(&row)
                    && (col == 1 || col == 5 || (row == 4 && (2..5).contains(&col)))
                {
                    [12, 36, 230, 255]
                } else {
                    [80, 15, 15, 255]
                }
            })
        })
        .collect();
    writer.push(0, &pixels).unwrap();
    writer.finish(1_500_000_000).unwrap();
    loses(
        "chroma420",
        &format!("trace:{}", dir.path().display()),
        "text_exactness",
    );
}

fn check_links(path: &Path) -> usize {
    let body = fs::read_to_string(path).unwrap();
    let dir = path.parent().unwrap();
    let mut reports = 0;
    for attr in ["href=\"", "src=\""] {
        for piece in body.split(attr).skip(1) {
            let link = piece.split('"').next().unwrap();
            if link.starts_with('#') {
                continue;
            }
            assert!(
                !link.contains("://") && dir.join(link).is_file(),
                "broken {link} from {}",
                path.display()
            );
            if link.ends_with("report.html") {
                reports += 1;
                check_links(&dir.join(link));
                let d = dir.join(link);
                let root = d.parent().unwrap();
                let v = read(&root.join("report.json"));
                assert!(!v["inspector"].as_array().unwrap().is_empty());
                for snap in v["inspector"].as_array().unwrap() {
                    for key in ["host", "client", "diff"] {
                        assert!(root.join(format!("{}-{key}.png", snap["at_ns"])).is_file());
                    }
                }
                for key in ["down", "up"] {
                    let rates = &v["rates"][key];
                    let mut bytes = 0;
                    for sec in rates["seconds"].as_array().unwrap() {
                        bytes += sec["bytes"]
                            .as_object()
                            .unwrap()
                            .values()
                            .map(|x| x.as_u64().unwrap())
                            .sum::<u64>();
                    }
                    assert_eq!(rates["bytes"], bytes);
                    assert_eq!(v[key]["flows"]["engine"]["ingress"]["wire"], bytes);
                }
            }
        }
    }
    reports
}
#[test]
fn baseline_links_when_present() {
    let root = Path::new("../../out/matrix/baseline-raw");
    if root.is_dir() {
        assert_eq!(check_links(&root.join("index.html")), 130);
        let m = read(&root.join("matrix.json"));
        assert_eq!(m["aggregates"].as_array().unwrap().len(), 65);
        for cell in m["cells"].as_array().unwrap() {
            assert_eq!(cell["video"], true);
        }
    }
}
#[test]
fn deterministic_viewer_links_and_compare() {
    let a = work();
    let b = work();
    for (dir, workers, seeds) in [(a.path(), "1", "1,2"), (b.path(), "3", "2,1")] {
        invoke(
            &[
                "matrix",
                "--engines",
                "raw,blur",
                "--source",
                "typing",
                "--profile",
                "lan",
                "--seeds",
                seeds,
                "--workers",
                workers,
                "--duration-ms",
                "300",
            ],
            dir,
        );
        assert_eq!(check_links(&dir.join("index.html")), 4);
    }
    let same = |file: &Path| {
        assert!(
            fs::read(a.path().join(file)).unwrap() == fs::read(b.path().join(file)).unwrap(),
            "mismatch {}",
            file.display()
        )
    };
    same(Path::new("matrix.json"));
    same(Path::new("index.html"));
    let matrix = read(&a.path().join("matrix.json"));
    let cells = matrix["cells"].as_array().unwrap();
    for c in cells {
        let id = Path::new(c["id"].as_str().unwrap());
        for file in ["report.json", "report.html", "comparison.mp4", "worst.png"] {
            same(&id.join(file));
        }
    }
    let path = |engine: &str| {
        a.path().join(
            cells.iter().find(|c| c["engine"] == engine).unwrap()["id"]
                .as_str()
                .unwrap(),
        )
    };
    let compare = Command::new(BIN)
        .arg("compare")
        .arg(path("raw"))
        .arg(path("blur"))
        .output()
        .unwrap();
    assert!(compare.status.success());
    assert!(
        String::from_utf8(compare.stdout)
            .unwrap()
            .contains("REGRESSION")
    );
}
