//! Plays a new device, for tests of a whole host (tests/conform/letting-in.sh).
//!
//!     newcomer code HOST:PORT FILE   shows a code, and keeps the pairing in FILE
//!     newcomer qr FILE               the QR code's text, then what a phone gave it
//!     newcomer again HOST:PORT FILE  connects with the pairing in FILE
//!     newcomer resizes HOST:PORT FILE MS TIMES HOW  the same, and MS after each connect its window
//!                                    has another size: it hangs up and dials again, TIMES times.
//!                                    HOW: resize says so to the host, leave only leaves
//!     newcomer hear HOST:PORT FILE S the same, stays S seconds, and prints each second
//!                                    how many sound packets came and how loud they were
//!     newcomer talk HOST:PORT FILE S the same, and is a microphone that hears a tone,
//!                                    open only while an app on the host listens
//!     newcomer screen HOST CODE FILE CHOICE W H SCALE MONITOR S STEP...  as see, saving the pairing in FILE
//!                                    (- for a saved code or the main monitor, +NAME for a further window)
//!                                    start ID before the steps picks a program
//!                                    talk in place of STEP... sends the microphone tone instead
//!     newcomer apps HOST:PORT CODE FILE  pairs and lists programs
//!     newcomer start HOST:PORT FILE ID S  asks for one of those programs
//!     newcomer pads HOST:PORT CODE   presses A and moves the sticks on two controllers, prints rumble
//!     newcomer see HOST:PORT CODE S  pairs with a code the computer opened for tests, stays S seconds, and
//!                                    prints each second how many pictures came, and what the
//!                                    host says: open, locked or asking for permission
//!                                    (CODE may be @FILE, the pairing in FILE)
//!     newcomer see HOST:PORT CODE S STEP...  and does this meanwhile: wait SECONDS,
//!                                    click X Y (0 to 65535), keys 4,5,40 (USB numbers of
//!                                    keys, as a keyboard has them), letters TEXT (as a phone)
//!                                    move X Y (0 to 65535), step DX DY (relative),
//!                                    wheel X Y (points, as a mouse's wheel on a Mac: no begin)
//!                                    keep FILE (the desktop's picture, as PPM)
//!                                    together 224,25 (keys at once, let go backwards),
//!                                    copy FILE (as if copied here: a PNG, text or, as
//!                                    copy-file FILE, a file), paste FILE and paste-file FILE
//!                                    (the same, and pastes it there, as a phone does).
//!                                    With LAMINAR_TRIAL=1 LAMINAR_CLIPBOARD=none, so that
//!                                    this computer's own clipboard stays as it is
use anyhow::{Context, Result, bail};
use laminar_live::{
    Action, NEW_CODE, Sample,
    clip::Copied,
    viewer::{Controllers, Dialed, Feel, Pad, Viewer, call_me, clipboard, granted},
    vouch::{DONE, Invite, OVER},
};
use std::{
    ffi::{CStr, c_char},
    fs,
    thread::sleep,
    time::{Duration, Instant},
};

extern "C" fn show(event: i32, text: *const c_char, seconds: u32) -> i32 {
    if event == 5 {
        println!("code {} for {seconds} s", unsafe { CStr::from_ptr(text) }.to_string_lossy());
    }
    1
}
/// Pictures come and aren't looked at.
#[cfg(not(target_vendor = "apple"))]
struct Blind;
#[cfg(not(target_vendor = "apple"))]
impl laminar_live::viewer::VideoDecoder for Blind {
    fn av1(&self) -> bool {
        false
    }
    fn gpu(&self) -> bool {
        true
    }
    fn movie(&mut self, _: laminar_live::viewer::Movie<'_>) -> bool {
        true
    }
    fn decode(&mut self, _: usize, _: usize, _: &[u8], _: &mut [u8]) -> bool {
        true
    }
}
fn dial(host: &str, code: &str, saved: &mut Vec<u8>) -> Result<Dialed> {
    let viewer = Viewer::dial(host, code, saved, None, 1, false, 0, None, true, "", "", show, false)?;
    println!("connected to {host}");
    Ok(viewer)
}
fn blind(viewer: Dialed) -> Viewer {
    #[cfg(not(target_vendor = "apple"))]
    let viewer = viewer.viewer(Box::new(Blind));
    #[cfg(target_vendor = "apple")]
    let viewer = viewer.viewer();
    viewer
}
fn hear(viewer: Dialed, seconds: u64) -> Result<()> {
    let mut viewer = blind(viewer);
    let (start, mut pcm, mut chunk, mut told, mut before) = (Instant::now(), [0f32; 960], 0, 0, 0);
    let mut loudest = 0f32;
    while start.elapsed() < Duration::from_secs(seconds) {
        viewer.step()?;
        // 960 samples in stereo are 10 ms.
        while start.elapsed() > Duration::from_millis(10 * chunk) {
            viewer.audio(&mut pcm)?;
            loudest = pcm.iter().fold(loudest, |a, b| a.max(b.abs()));
            chunk += 1;
        }
        if start.elapsed().as_secs() > told {
            told += 1;
            let [decoded, ..] = viewer.audio_stats();
            println!("{told} s: {} packets, loudest {loudest:.4}", decoded - before);
            (before, loudest) = (decoded, 0.);
        }
        sleep(Duration::from_millis(1));
    }
    Ok(())
}
fn see(viewer: Dialed, seconds: u64, steps: &[&str]) -> Result<()> {
    let mut viewer = blind(viewer);
    println!("screens {} monitors {:?} further {:?}", viewer.screens(), viewer.monitors(), viewer.further());
    let (w, h) = viewer.size();
    println!("{w}x{h}, a Windows PC: {}", viewer.windows_host());
    let mut planes = [vec![0; (w * h * 4) as usize], vec![0; (w * h * 4) as usize]];
    let (start, mut told, mut pictures, mut said) = (Instant::now(), 0, 0, None);
    let (mut cursor, mut admin) = (None, None);
    let mut steps = steps.iter();
    let (mut next, mut acts) = (Instant::now(), std::collections::VecDeque::<Action>::new());
    while start.elapsed() < Duration::from_secs(seconds) {
        viewer.step()?;
        let (mut s, [base, video]) = (Sample::default(), &mut planes);
        pictures += u32::from(viewer.layers(base, video, &mut s)?);
        if admin != Some(s.admin_front) {
            admin = Some(s.admin_front);
            println!("{:.2} s: admin_front={}", start.elapsed().as_secs_f32(), s.admin_front);
        }
        if s.generation != 0 && said != Some(s.locked) {
            said = Some(s.locked);
            println!("{:.2} s: {}", start.elapsed().as_secs_f32(), ["open", "locked", "asks for permission"][s.locked.min(2) as usize]);
        }
        if let Some((shape, pixels)) = viewer.cursor() {
            let visible = pixels.chunks_exact(4).any(|p| p[3] != 0);
            println!("{:.2} s: cursor {}x{} visible={visible}", start.elapsed().as_secs_f32(), shape.width, shape.height);
            let locked = shape.width == 1 && shape.height == 1 && pixels == [0; 4];
            if cursor != Some(locked) {
                println!("{:.2} s: pointer {}", start.elapsed().as_secs_f32(), if locked { "locked" } else { "free" });
                cursor = Some(locked);
            }
        }
        if Instant::now() >= next {
            next = Instant::now() + Duration::from_millis(60);
            if let Some(a) = acts.pop_front() {
                viewer.input(a)?;
            } else if let Some(step) = steps.next() {
                println!("{:.2} s: {step}", start.elapsed().as_secs_f32());
                let mut word = || steps.next().copied().unwrap_or_default();
                let act = |kind, key: u16, x, y| Action { kind, key, x, y, ..Default::default() };
                match *step {
                    "resize" => viewer.resizing(),
                    "wait" => next = Instant::now() + Duration::from_secs_f32(word().parse()?),
                    "move" | "step" => acts.push_back(act(if *step == "move" { 8 } else { 1 }, 0, word().parse()?, word().parse()?)),
                    "click" => acts.extend([act(8, 0, word().parse()?, word().parse()?), act(6, 0, 0, 0), act(7, 0, 0, 0)]),
                    "wheel" => acts.push_back(Action { phase: 2, ..act(3, 0, word().parse()?, word().parse()?) }),
                    "keys" => {
                        for key in word().split(',') {
                            let key = key.parse()?;
                            acts.extend([act(11, key, 0, 0), act(12, key, 0, 0)]);
                        }
                    }
                    "together" => {
                        let keys = word().split(',').map(str::parse).collect::<Result<Vec<u16>, _>>()?;
                        acts.extend(keys.iter().map(|&k| act(11, k, 0, 0)));
                        acts.extend(keys.iter().rev().map(|&k| act(12, k, 0, 0)));
                    }
                    "copy" | "copy-file" | "paste" | "paste-file" => {
                        let files = word().split(',').map(|f| fs::canonicalize(f)).collect::<Result<Vec<_>, _>>()?;
                        let copied = if step.ends_with("file") {
                            Copied { files, ..Default::default() }
                        } else {
                            let bytes = fs::read(&files[0])?;
                            match String::from_utf8(bytes) {
                                Ok(text) => Copied { text: Some(text), ..Default::default() },
                                Err(e) => Copied { image: Some(e.into_bytes()), ..Default::default() },
                            }
                        };
                        let clip = clipboard().context("no clipboard")?;
                        if step.starts_with("copy") {
                            clip.copied(copied);
                        } else if !clip.paste(copied) {
                            bail!("the host takes no copies");
                        }
                    }
                    "keep" => {
                        let mut out = format!("P6 {w} {h} 255\n").into_bytes();
                        // BGRA, and the video shows where the desktop has no alpha.
                        let both = planes[0].chunks_exact(4).zip(planes[1].chunks_exact(4));
                        out.extend(both.flat_map(|(d, v)| if d[3] == 0 { v } else { d }[..3].iter().rev().copied()));
                        fs::write(word(), out)?;
                    }
                    "letters" => acts.extend(word().encode_utf16().map(|c| act(4, c, 0, 0))),
                    _ => bail!("no step {step}"),
                }
            }
        }
        if start.elapsed().as_secs() > told {
            told += 1;
            println!("{told} s: {pictures} pictures");
            pictures = 0;
        }
        sleep(Duration::from_millis(1));
    }
    Ok(())
}
/// 440 Hz at a quarter of full, while the host says that an app listens.
fn talk(viewer: Dialed, seconds: u64) -> Result<()> {
    let mut viewer = blind(viewer);
    viewer.mic_switch(true);
    println!("microphone there: {}, tells when an app listens: {}", viewer.microphone(), viewer.listening().is_some());
    let (start, mut opened, mut said) = (Instant::now(), None::<Instant>, 0u64);
    while start.elapsed() < Duration::from_secs(seconds) {
        viewer.step()?;
        let listens = viewer.listening() == Some(true);
        if listens != opened.is_some() {
            println!("{:.1} s: {}", start.elapsed().as_secs_f32(), if listens { "opens" } else { "closes" });
            opened = listens.then(Instant::now);
            said = 0;
            if !listens {
                viewer.speak(&[])?;
            }
        }
        while opened.is_some_and(|at| at.elapsed() > Duration::from_millis(10 * said)) {
            let tone = |i| (((said * 480 + i) % 1200) as f32 * std::f32::consts::TAU * 440. / 48000.).sin() / 4.;
            viewer.speak(&std::array::from_fn::<f32, 480, _>(|i| tone(i as u64)))?;
            said += 1;
        }
        sleep(Duration::from_millis(1));
    }
    Ok(())
}
/// Two games in tests/conform/linux_pad_game.cpp read these. Stay plugged in until the session ends.
fn pads(viewer: Dialed) -> Result<()> {
    struct Pair(Instant);
    impl Controllers for Pair {
        fn sample(&self, slot: usize) -> Option<Pad> {
            let down = (2..4).contains(&self.0.elapsed().as_secs());
            (slot < 2).then_some(Pad {
                caps: 7,
                kind: slot as u8 + 1,
                buttons: u32::from(down),
                lx: if down { 16512 } else { 0 },
                ry: if down { 32767 } else { 0 },
                ..Pad::default()
            })
        }
        fn rumble(&mut self, slot: usize, strength: u8, _: u8) {
            println!("pad {slot} rumble {strength}");
        }
        fn feel(&mut self, slot: usize, f: Feel) {
            if f.kind == 1 {
                self.rumble(slot, f.data[0], f.data[4]);
            }
        }
    }
    let mut viewer = blind(viewer);
    let mut pair = Pair(Instant::now());
    while pair.0.elapsed().as_secs() < 5 {
        viewer.step()?;
        viewer.controllers(&mut pair);
        sleep(Duration::from_millis(2));
    }
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(|s| &**s).collect();
    call_me("Test TV");
    match args[..] {
        ["apps", host, code, file] => {
            let mut saved = vec![];
            let viewer = blind(dial(host, code, &mut saved)?);
            fs::write(file, saved)?;
            for (id, name) in viewer.launchers() {
                println!("{id} {name}");
            }
            drop(viewer);
        }
        ["start", host, file, id, seconds] => {
            let dialed = Viewer::dial(host, "", &mut fs::read(file)?, None, 1, false, 0, None, true, id, "", show, false)?;
            see(dialed, seconds.parse()?, &[])?
        }
        ["pads", host, code] => pads(dial(host, code, &mut vec![])?)?,
        ["code", host, file] => {
            let mut saved = vec![];
            // Kept as an app keeps it, also if the computer is gone right after.
            let dialed = dial(host, NEW_CODE, &mut saved);
            fs::write(file, saved)?;
            drop(dialed?);
        }
        ["again", host, file] => drop(dial(host, "", &mut fs::read(file)?)?),
        ["resizes", host, file, ms, times, how] => {
            let (mut saved, times) = (fs::read(file)?, times.parse::<usize>()?);
            for i in 0..=times {
                let size = if i % 2 == 0 { [1280, 720, 1] } else { [1440, 900, 1] };
                let (start, mut refused) = (Instant::now(), 0);
                let v = loop {
                    match Viewer::dial(host, "", &mut saved, Some(size), 0, false, 0, None, i == 0, "", "", show, false) {
                        Err(e) if e.to_string() == laminar_live::BUSY && start.elapsed() < Duration::from_secs(15) => refused += 1,
                        v => break v?,
                    }
                    sleep(Duration::from_millis(250));
                };
                println!("{size:?} in after {:.2} s, refused {refused} times", start.elapsed().as_secs_f32());
                if i == times {
                    see(v, 8, &[])?;
                    break;
                }
                let (mut v, end) = (blind(v), Instant::now() + Duration::from_millis(ms.parse()?));
                while Instant::now() < end {
                    v.step()?;
                    sleep(Duration::from_millis(1));
                }
                if how == "resize" {
                    v.resizing();
                }
            }
        }
        ["hear", host, file, seconds] => {
            hear(dial(host, "", &mut fs::read(file)?)?, seconds.parse()?)?
        }
        ["screen", host, code, file, choice, w, h, scale, monitor, seconds, ref steps @ ..] => {
            let (code, mut saved) = if code == "-" { ("", fs::read(file)?) } else { (code, vec![]) };
            let (at, monitor) = match monitor.strip_prefix('+') {
                Some(id) => (Viewer::beside(host, &saved, id)?.to_string(), id),
                None => (host.to_owned(), if monitor == "-" { "" } else { monitor }),
            };
            let size = [w.parse()?, h.parse()?, scale.parse()?];
            let (app, steps) = match steps {
                ["start", id, rest @ ..] => (*id, rest),
                _ => ("", steps),
            };
            let v = Viewer::dial(&at, code, &mut saved, Some(size), choice.parse()?, false, 0, None, true, app, monitor, show, false)?;
            if !code.is_empty() {
                fs::write(file, saved)?;
            }
            if steps == ["talk"] {
                talk(v, seconds.parse()?)?
            } else {
                see(v, seconds.parse()?, steps)?
            }
        }
        ["see", host, code, seconds, ref steps @ ..] => {
            let (code, mut saved) = match code.strip_prefix('@') {
                Some(file) => ("", fs::read(file)?),
                None => (code, vec![]),
            };
            see(dial(host, code, &mut saved)?, seconds.parse()?, steps)?
        }
        ["talk", host, file, seconds] => {
            talk(dial(host, "", &mut fs::read(file)?)?, seconds.parse()?)?
        }
        ["qr", file] => {
            let invite = Invite::new("Test TV")?;
            println!("qr {}", invite.text());
            loop {
                match invite.poll() {
                    (DONE, text) => {
                        let Some(got) = granted(&text) else { bail!("unreadable: {text}") };
                        println!("{} added {} and not {:?}", got.by, got.added.len(), got.failed);
                        if let Some(first) = got.added.first() {
                            println!("{} at {:?}", first.name, first.addresses);
                            fs::write(file, &first.saved)?;
                        }
                        return Ok(());
                    }
                    (OVER, _) => bail!("nobody scanned it"),
                    _ => sleep(Duration::from_millis(50)),
                }
            }
        }
        _ => bail!("newcomer code HOST FILE | qr FILE | again HOST FILE"),
    }
    Ok(())
}
