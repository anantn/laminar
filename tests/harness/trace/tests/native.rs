use laminar_trace::Reader;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn scratch() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/native-tests");
    fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(root).unwrap()
}

fn feed(cmd: &mut Command, bytes: &[u8]) {
    let mut child = cmd.stdin(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
fn bgra_pipe_keeps_metadata_between_images() {
    let dir = scratch();
    let pixel = [10, 0, 13, 255];
    let mut packets = Vec::new();
    for t in [0, 10] {
        writeln!(packets, r#"{{"t":{t},"bytes":4,"events":[]}}"#).unwrap();
        packets.extend_from_slice(&pixel);
    }
    writeln!(
        packets,
        r#"{{"t":20,"bytes":0,"events":[{{"t":20,"kind":"input","label":"test"}}]}}"#
    )
    .unwrap();
    writeln!(packets, r#"{{"duration_ns":30}}"#).unwrap();
    feed(
        Command::new(env!("CARGO_BIN_EXE_laminar-trace"))
            .arg("write")
            .arg(dir.path())
            .args(["--bgra", "--width", "1", "--height", "1", "--scale", "2"]),
        &packets,
    );
    let mut trace = Reader::open(dir.path()).unwrap();
    trace.verify().unwrap();
    assert_eq!(trace.frame(0).unwrap(), pixel);
    assert_eq!(trace.manifest().scale_factor, 2.);
    assert_eq!(trace.manifest().frame_count, 1);
    assert_eq!(trace.events()[0].t, 20);
}

#[test]
fn matroska_preserves_pts_gaps_and_trailing_hold() {
    let dir = scratch();
    let mkv = dir.path().join("test.mkv");
    let a = [5, 7, 9, 255].repeat(16);
    let b = [21, 73, 33, 255].repeat(16);
    // Two repeated pairs at 1.0, 1.1, 1.4, 1.5 seconds.
    feed(
        Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "rawvideo",
                "-pixel_format",
                "bgra",
                "-video_size",
                "4x4",
                "-framerate",
                "10",
                "-i",
                "pipe:0",
                "-vf",
                "setpts=PTS+10+2*floor(N/2)",
                "-fps_mode",
                "passthrough",
                "-c:v",
                "ffv1",
            ])
            .arg(&mkv),
        &[&a[..], &a, &b, &b].concat(),
    );
    for width in [4, 2] {
        let out = dir.path().join(width.to_string());
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_laminar-trace"));
        cmd.arg("import").arg(&mkv).arg("--out").arg(&out);
        if width == 2 {
            cmd.args(["--size", "2x2"]);
        }
        assert!(cmd.status().unwrap().success());
        let mut trace = Reader::open(out).unwrap();
        trace.verify().unwrap();
        assert_eq!(trace.manifest().width, width);
        assert_eq!(trace.manifest().frame_count, 2);
        assert_eq!(trace.timestamp(0), Some(0));
        assert_eq!(trace.timestamp(1), Some(400_000_000));
        assert_eq!(trace.manifest().duration_ns, 600_000_000);
        if width == 4 {
            assert_eq!(trace.frame(0).unwrap(), a);
            assert_eq!(trace.frame(1).unwrap(), b);
        }
    }
}
