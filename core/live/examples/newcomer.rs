//! Plays a new device, for tests of a whole host (tests/conform/letting-in.sh).
//!
//!     newcomer code HOST:PORT FILE   shows a code, and keeps the pairing in FILE
//!     newcomer qr FILE               the QR code's text, then what a phone gave it
//!     newcomer again HOST:PORT FILE  connects with the pairing in FILE
//!     newcomer login-row FILE        prints on, off or changed for Mac sign-in
//!     newcomer login-key FILE KIND OUT  copies FILE with a new Mac pin (other-mac)
//!                                    or device key pair (other-mine)
//!     newcomer login HOST FILE S STEP...  watches the sign-in screen for S seconds
//!                                    HOST needs no port. Steps: wait SECONDS, click X Y
//!                                    (picture pixels), letters TEXT, enter, tab, escape,
//!                                    backspace (also keys tab,enter), keep FILE (whole PPM).
//!                                    In the disposable guest, race sends x repeatedly after Enter.
//!                                    held waits for the guest to stop the hand and sends one x.
//!                                    Needs a picture to succeed, or refused-ok to accept refusal
//!     newcomer prompt HOST FILE S STEP...  the same at a Windows PC's permission prompt, also with
//!                                    yes and no. With LAMINAR_CHIP=KEYFILE and the feature chip-test it is
//!                                    a device with a security chip, here and in every other command;
//!                                    without LAMINAR_CHIP one that says it can't have one
//!     newcomer resizes HOST:PORT FILE MS TIMES HOW  the same, and MS after each connect its window
//!                                    has another size: it hangs up and dials again, TIMES times.
//!                                    HOW: resize says so to the host, leave only leaves
//!     newcomer hear HOST:PORT FILE S the same, stays S seconds, and prints each second
//!                                    how many sound packets came, how loud they were, and
//!                                    the longest time without any sign of life from the host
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
//!                                    slide DX DY (a finger in the phones' Pointer mode, in points,
//!                                    from the middle; prints the way there that the viewer
//!                                    expects and that the host tells, as parts of the desktop)
//!                                    wheel X Y (points, as a mouse's wheel on a Mac: no begin)
//!                                    keep FILE (the desktop's picture, as PPM)
//!                                    together 224,25 (keys at once, let go backwards),
//!                                    copy FILE (as if copied here: a PNG, text or, as
//!                                    copy-file FILE, a file), paste FILE and paste-file FILE
//!                                    (the same, and pastes it there, as a phone does).
//!                                    With LAMINAR_TRIAL=1 LAMINAR_CLIPBOARD=none, so that
//!                                    this computer's own clipboard stays as it is
use anyhow::{Context, Result, bail, ensure};
use base64ct::{Base64, Encoding};
use laminar_live::{
    Action, NEW_CODE, Sample,
    clip::Copied,
    gestures::TouchPoint,
    locked::{self, Locked, LockedEnd, LockedShow, LockedWhat, mac_login},
    touch::Touch,
    viewer::{Controllers, Dialed, Feel, Pad, Viewer, call_me, clipboard, granted},
    vouch::{DONE, Invite, OVER},
};
use laminar_locked::{line::Key, say::Key as Press};
use std::{
    ffi::{CStr, CString, c_char},
    fs,
    sync::Mutex,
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
fn reconnect(file: &str, connect: impl FnOnce(&mut Vec<u8>) -> Result<Dialed>) -> Result<Dialed> {
    let before = fs::read(file)?;
    let mut saved = before.clone();
    let dialed = connect(&mut saved);
    // The pairing can change even if the stream never starts.
    if saved != before {
        fs::write(file, saved)?;
    }
    dialed
}
fn again(host: &str, file: &str) -> Result<Dialed> {
    reconnect(file, |saved| dial(host, "", saved))
}
fn login_key(file: &str, kind: &str, out: &str) -> Result<()> {
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(file)?)?;
    let (field, key) = match kind {
        "other-mac" => ("/login/mac/key", Base64::encode_string(&Key::new().public)),
        "other-mine" => ("/login/mine", Base64::encode_string(&Key::new().save()[..])),
        _ => bail!("expected other-mac or other-mine"),
    };
    *saved.pointer_mut(field).context("no such login key in this pairing")? = key.into();
    fs::write(out, serde_json::to_vec(&saved)?)?;
    Ok(())
}

enum LoginStep<'a> {
    Wait(Duration),
    Keep(&'a str),
    Click(u16, u16),
    Letters(CString),
    Key(Press),
    Answer(bool),
    Race,
    Held,
}
impl LoginStep<'_> {
    // None until the picture or the input is ready.
    fn run(&self, link: &Locked, whole: &Mutex<Option<Vec<u8>>>) -> Result<Option<Duration>> {
        let sent = match self {
            Self::Wait(delay) => return Ok(Some(*delay)),
            Self::Keep(file) => {
                let picture = whole.lock().unwrap();
                let Some(ppm) = picture.as_ref() else { return Ok(None) };
                fs::write(file, ppm)?;
                return Ok(Some(Duration::ZERO));
            }
            _ if locked::live_locked_ready(link) == 0 => return Ok(None),
            Self::Click(x, y) => locked::live_locked_click(link, *x, *y, 0, 0) == 1,
            Self::Letters(text) => unsafe { locked::live_locked_type(link, text.as_ptr(), 0) == 1 },
            Self::Key(key) => link.press(*key),
            Self::Held => {
                let mut go = String::new();
                ensure!(std::io::stdin().read_line(&mut go)? == 3 && go == "go\n", "missing test signal");
                ensure!(unsafe { locked::live_locked_type(link, c"x".as_ptr(), 0) } == 1, "key not sent");
                println!("key sent while stopped");
                std::io::Write::flush(&mut std::io::stdout())?;
                return Ok(Some(Duration::ZERO));
            }
            Self::Race => {
                let mut sent = 0;
                while sent < 200 && unsafe { locked::live_locked_type(link, c"x".as_ptr(), 0) } == 1 {
                    sent += 1;
                    sleep(Duration::from_millis(10));
                }
                println!("{sent} keys after Enter");
                return Ok(Some(Duration::ZERO));
            }
            Self::Answer(yes) => locked::live_locked_answer(link, *yes as i32) == 1,
        };
        ensure!(sent, "login input not sent");
        Ok(Some(Duration::from_millis(60)))
    }
}
fn login_steps<'a>(words: &[&'a str]) -> Result<(Vec<LoginStep<'a>>, bool)> {
    let (mut steps, mut refused_ok) = (vec![], false);
    let mut words = words.iter().copied();
    while let Some(step) = words.next() {
        let mut word = || words.next().context("missing login step argument");
        match step {
            "refused-ok" => refused_ok = true,
            "race" if matches!(steps.last(), Some(LoginStep::Key(Press::Enter))) => steps.push(LoginStep::Race),
            "held" => steps.push(LoginStep::Held),
            "yes" | "no" => steps.push(LoginStep::Answer(step == "yes")),
            "wait" => steps.push(LoginStep::Wait(Duration::try_from_secs_f64(word()?.parse()?)?)),
            "keep" => steps.push(LoginStep::Keep(word()?)),
            "click" => steps.push(LoginStep::Click(word()?.parse()?, word()?.parse()?)),
            "letters" => {
                let text = word()?;
                ensure!(laminar_locked::say::typable(text), "invalid login text");
                steps.push(LoginStep::Letters(CString::new(text)?));
            }
            _ => {
                let names = if step == "keys" { word()? } else { step };
                for name in names.split(',') {
                    steps.push(LoginStep::Key(match name {
                        "enter" => Press::Enter,
                        "tab" => Press::Tab,
                        "escape" => Press::Escape,
                        "backspace" => Press::Backspace,
                        _ => bail!("unknown login step or key"),
                    }));
                }
            }
        }
    }
    Ok((steps, refused_ok))
}

#[cfg(target_os = "macos")]
fn login_part(show: &LockedShow, width: usize, rgb: &mut [u8]) -> Result<()> {
    use objc2_app_kit::NSBitmapImageRep;
    use objc2_foundation::NSData;
    objc2::rc::autoreleasepool(|_| {
        let image = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(show.bytes())).context("login JPEG")?;
        let (w, h) = (image.pixelsWide() as usize, image.pixelsHigh() as usize);
        let (x, y) = (show.x as usize, show.y as usize);
        ensure!(x + w <= width && y + h <= rgb.len() / (3 * width), "login JPEG outside picture");
        let colors = image.samplesPerPixel() - isize::from(image.hasAlpha());
        ensure!(image.bitsPerSample() == 8 && colors == 3, "expected RGB JPEG");
        for row in 0..h {
            let at = ((y + row) * width + x) * 3;
            let to = &mut rgb[at..at + w * 3];
            for (col, pixel) in to.chunks_exact_mut(3).enumerate() {
                let mut samples = [0usize; 4];
                // Room for RGB and an optional alpha sample.
                let out = std::ptr::NonNull::from(&mut samples).cast();
                unsafe { image.getPixel_atX_y(out, col as isize, row as isize) };
                pixel.copy_from_slice(&samples.map(|v| v as u8)[..3]);
            }
        }
        Ok(())
    })
}
#[cfg(not(target_os = "macos"))]
fn login_part(show: &LockedShow, width: usize, rgb: &mut [u8]) -> Result<()> {
    let mut decoder = jpeg_decoder::Decoder::new(show.bytes());
    let data = decoder.decode()?;
    let info = decoder.info().context("login JPEG")?;
    let (x,y,w,h) = (show.x as usize,show.y as usize,info.width as usize,info.height as usize);
    ensure!(info.pixel_format == jpeg_decoder::PixelFormat::RGB24 && x+w<=width && (y+h)*width*3<=rgb.len(), "login JPEG");
    for row in 0..h {
        let start = ((y+row)*width+x)*3;
        rgb[start..start+w*3].copy_from_slice(&data[row*w*3..(row+1)*w*3]);
    }
    Ok(())
}

#[cfg(feature = "chip-test")]
fn chip() -> Result<Option<p256::ecdsa::SigningKey>> {
    let Some(file) = std::env::var_os("LAMINAR_CHIP") else { return Ok(None) };
    if !fs::exists(&file)? {
        fs::write(&file, &Key::new().save()[..32])?;
    }
    Ok(Some(p256::ecdsa::SigningKey::from_slice(&fs::read(&file)?)?))
}
#[cfg(feature = "chip-test")]
fn sign(said: &[u8], out: &mut [u8]) -> usize {
    use p256::ecdsa::{Signature, signature::Signer};
    let Ok(Some(key)) = chip() else { return 0 };
    let signature: Signature = key.sign(said);
    let der = signature.to_der();
    out[..der.as_bytes().len()].copy_from_slice(der.as_bytes());
    der.as_bytes().len()
}
#[cfg(not(feature = "chip-test"))]
fn sign(_: &[u8], _: &mut [u8]) -> usize {
    0
}

fn login(host: &str, file: &str, seconds: u64, words: &[&str], prompt: bool) -> Result<()> {
    let saved = fs::read(file)?;
    let kept = match prompt {
        true => locked::prompts(&saved)?.flatten().context("this device may not answer permission prompts")?,
        false => mac_login(&saved)?.context("Signing in remotely is off")?,
    };
    let (steps, refused_ok) = login_steps(words)?;
    if steps.iter().any(|step| matches!(step, LoginStep::Race | LoginStep::Held)) {
        ensure!(!prompt && host == "127.0.0.1" && std::env::var("LAMINAR_TRIAL").as_deref() == Ok("linux-login"),
                "needs the Linux sign-in test guest");
    }
    let keep = steps.iter().any(|step| matches!(step, LoginStep::Keep(_)));
    let host = match host.split_once(':') {
        Some((name, port)) if !port.contains(':') => name,
        _ => host,
    };
    let host = host.strip_prefix('[').and_then(|s| s.split_once(']')).map_or(host, |(ip, _)| ip);
    let (link, start, whole) = (Locked::default(), Instant::now(), Mutex::new(None));
    let ms = || start.elapsed().as_millis();
    std::thread::scope(|scope| {
        let watch = scope.spawn(|| {
            let (mut seen, mut error) = (false, None);
            let (mut width, mut header, mut ppm) = (0, 0, vec![]);
            let end = link.open(&kept, host, &mut |show, out| {
                match show.what {
                    LockedWhat::Sign => {
                        println!("{} ms: Sign", ms());
                        return sign(show.bytes(), out);
                    }
                    LockedWhat::Begin => {
                        let (w, h) = (show.width as usize, show.height as usize);
                        println!("{} ms: Begin {w}x{h} kind {}", ms(), show.kind);
                        if show.kind == 4 { println!("Keyboard {}", String::from_utf8_lossy(show.bytes())); }
                        *whole.lock().unwrap() = None;
                        if keep {
                            width = w;
                            ppm = format!("P6 {w} {h} 255\n").into_bytes();
                            header = ppm.len();
                            ppm.resize(header + w * h * 3, 0);
                        }
                    }
                    LockedWhat::Part => {
                        if keep && let Err(e) = login_part(show, width, &mut ppm[header..]) {
                            error = Some(e);
                            locked::live_locked_stop(&link);
                            return 0;
                        }
                        if show.last != 0 {
                            // Later pictures replace only the parts that changed.
                            if keep {
                                *whole.lock().unwrap() = Some(ppm.clone());
                            }
                            seen = true;
                            println!("{} ms: whole picture {}", ms(), show.picture);
                            let _ = std::io::Write::flush(&mut std::io::stdout());
                            locked::live_locked_shown(&link, show.picture);
                        }
                    }
                    LockedWhat::Gone => {
                        *whole.lock().unwrap() = None;
                        println!("{} ms: Gone", ms());
                    }
                    LockedWhat::Nothing => println!("{} ms: Nothing kind {}", ms(), show.kind),
                    what => println!("{} ms: {what:?}", ms()),
                }
                0
            });
            if end == LockedEnd::Refused {
                println!("{} ms: refused", ms());
            }
            println!("{} ms: ended {end:?}", ms());
            if let Some(e) = error {
                return Err(e);
            }
            ensure!(seen || refused_ok && end == LockedEnd::Refused, "no login picture");
            Ok(())
        });
        let (mut remaining, mut next) = (steps.as_slice(), Duration::ZERO);
        let result = loop {
            if watch.is_finished() || start.elapsed() >= Duration::from_secs(seconds) {
                break Ok(());
            }
            if start.elapsed() >= next && let Some((step, rest)) = remaining.split_first() {
                match step.run(&link, &whole) {
                    Ok(Some(delay)) => {
                        remaining = rest;
                        next = if matches!(rest.first(), Some(LoginStep::Race)) {
                            Duration::ZERO
                        } else { start.elapsed().saturating_add(delay) };
                    }
                    Ok(None) => {}
                    Err(e) => break Err(e),
                }
            }
            sleep(Duration::from_millis(5));
        };
        locked::live_locked_stop(&link);
        result.and(watch.join().unwrap())
    })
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
    let (mut loudest, mut silent) = (0f32, 0);
    while start.elapsed() < Duration::from_secs(seconds) {
        viewer.step()?;
        silent = silent.max(viewer.silent_ms());
        // 960 samples in stereo are 10 ms.
        while start.elapsed() > Duration::from_millis(10 * chunk) {
            viewer.audio(&mut pcm)?;
            loudest = pcm.iter().fold(loudest, |a, b| a.max(b.abs()));
            chunk += 1;
        }
        if start.elapsed().as_secs() > told {
            told += 1;
            let [decoded, ..] = viewer.audio_stats();
            println!("{told} s: {} packets, loudest {loudest:.4}, silent for {silent} ms", decoded - before);
            (before, loudest, silent) = (decoded, 0., 0);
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
                    "slide" => slide(&mut viewer, TouchPoint { x: word().parse()?, y: word().parse()? })?,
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
fn slide(viewer: &mut Viewer, by: TouchPoint) -> Result<()> {
    let run = |viewer: &mut Viewer, ms| -> Result<()> {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            viewer.step()?;
            sleep(Duration::from_millis(1));
        }
        Ok(())
    };
    let (start, mut touch) = (Instant::now(), Touch::default());
    let now = || start.elapsed().as_secs_f64();
    viewer.input(Action { kind: 8, x: 32768, y: 32768, ..Default::default() })?;
    run(viewer, 1000)?;
    touch.follow(viewer.live());
    let from = touch.pointer.context("the host tells no pointer")?;
    for i in 0..=50 {
        let part = f64::from(i) / 50.;
        touch.feed(viewer.live(), i32::from(i > 0), &[TouchPoint { x: by.x * part, y: by.y * part }], now())?;
        run(viewer, 8)?;
    }
    touch.feed(viewer.live(), 2, &[], now())?;
    let expected = touch.pointer.context("no pointer")?;
    run(viewer, 1000)?;
    touch.follow(viewer.live());
    let told = touch.pointer.context("the host tells no pointer")?;
    for (who, to) in [("expected", expected), ("host", told)] {
        println!("{who}: {:.4} {:.4} of the desktop", to.x - from.x, to.y - from.y);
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
    #[cfg(feature = "chip-test")]
    {
        use p256::pkcs8::EncodePublicKey;
        let public = chip()?.map(|key| key.verifying_key().to_public_key_der()).transpose()?;
        let _ = locked::CHIP.set(public.map_or(String::new(), |k| Base64::encode_string(k.as_bytes())));
    }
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
        ["again", host, file] => {
            let mut viewer = blind(again(host, file)?);
            // A PC's door has to prove its key first.
            let until = Instant::now() + Duration::from_secs(8 * viewer.windows_host() as u64);
            while Instant::now() < until {
                viewer.step()?;
                if let Some(saved) = locked::verified(viewer.live()) {
                    fs::write(file, saved)?;
                    println!("the PC's door has proved its key");
                    break;
                }
                sleep(Duration::from_millis(5));
            }
        }
        ["login-row", file] => {
            let row = match mac_login(&fs::read(file)?) {
                Ok(Some(_)) => "on",
                Ok(None) => "off",
                Err(_) => "changed",
            };
            println!("{row}");
        }
        ["login-key", file, kind, out] => login_key(file, kind, out)?,
        ["login", host, file, seconds, ref steps @ ..] => login(host, file, seconds.parse()?, steps, false)?,
        ["prompt", host, file, seconds, ref steps @ ..] => login(host, file, seconds.parse()?, steps, true)?,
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
            let size = [w.parse()?, h.parse()?, scale.parse()?];
            let (app, steps) = match steps {
                ["start", id, rest @ ..] => (*id, rest),
                _ => ("", steps),
            };
            let connect = |saved: &mut Vec<u8>| {
                let (at, monitor) = match monitor.strip_prefix('+') {
                    Some(id) => (Viewer::beside(host, saved, id)?.to_string(), id),
                    None => (host.to_owned(), if monitor == "-" { "" } else { monitor }),
                };
                let code = if code == "-" { "" } else { code };
                Viewer::dial(&at, code, saved, Some(size), choice.parse()?, false, 0, None, true, app, monitor, show, false)
            };
            let v = if code == "-" {
                reconnect(file, connect)?
            } else {
                let mut saved = vec![];
                let v = connect(&mut saved)?;
                fs::write(file, saved)?;
                v
            };
            if steps == ["talk"] {
                talk(v, seconds.parse()?)?
            } else {
                see(v, seconds.parse()?, steps)?
            }
        }
        ["see", host, code, seconds, ref steps @ ..] => {
            let v = match code.strip_prefix('@') {
                Some(file) => again(host, file)?,
                None => dial(host, code, &mut vec![])?,
            };
            see(v, seconds.parse()?, steps)?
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
