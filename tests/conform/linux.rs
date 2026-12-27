//! Tier 2. Run on a Mac with a real decoder, against the private Xvfb fixture.
//! One direct UDP peer. Model the LAN in addition to the physical tailnet.
use crate::*;
use laminar_harness::{MS, network::Link, profile::Profile};
use std::{
    cell::Cell,
    io,
    net::{SocketAddr, UdpSocket},
    path::Path,
};

thread_local! {pub(super) static PROFILE: Cell<Option<Box<Lan>>> = const { Cell::new(None) };}
pub(super) struct Lan {
    start: Instant,
    up: Link,
    down: Link,
    ready: VecDeque<Vec<u8>>,
}
impl Lan {
    fn pump(&mut self, socket: &UdpSocket) -> io::Result<u64> {
        let now = self.start.elapsed().as_nanos() as u64;
        while self.up.next() <= now {
            for d in self.up.advance(self.up.next()) {
                socket.send(&d.packet.data)?;
            }
        }
        while self.down.next() <= now {
            for d in self.down.advance(self.down.next()) {
                self.ready.push_back(d.packet.data);
            }
        }
        Ok(now)
    }
    pub(super) fn send(
        &mut self,
        socket: &UdpSocket,
        data: &[u8],
        to: SocketAddr,
    ) -> io::Result<usize> {
        if socket.peer_addr().is_err() {
            socket.connect(to)?;
        }
        assert_eq!(socket.peer_addr()?, to);
        let now = self.pump(socket)?;
        self.up.datagram(now, data.to_vec()).map_err(io::Error::other)?;
        Ok(data.len())
    }
    pub(super) fn recv(
        &mut self,
        socket: &UdpSocket,
        buf: &mut [u8],
    ) -> io::Result<(usize, SocketAddr)> {
        let from = socket.peer_addr().map_err(|_| ErrorKind::WouldBlock)?;
        let now = self.pump(socket)?;
        while let Ok(n) = socket.recv(buf) {
            self.down.datagram(now, buf[..n].to_vec()).map_err(io::Error::other)?;
        }
        let data = self.ready.pop_front().ok_or(ErrorKind::WouldBlock)?;
        buf[..data.len()].copy_from_slice(&data);
        Ok((data.len(), from))
    }
}

#[test]
#[ignore = "requires private Xvfb, NVENC and Pulse monitor fixture"]
fn linux_session() -> Result<()> {
    let (mut p, _) = Profile::load(Path::new("../../tests/profiles/lan.toml"), 1)?;
    if let Ok(rate) = std::env::var("LINUX_DOWN_BPS") {
        p.down.rate_bps = rate.parse()?;
        ensure!(p.down.rate_bps > 0);
    }
    eprintln!("modeled downlink {} bps", p.down.rate_bps);
    PROFILE.set(Some(Box::new(Lan {
        start: Instant::now(),
        ready: VecDeque::new(),
        up: Link::new(p.up, 1, "up", false),
        down: Link::new(p.down, 1, "down", false),
    })));
    let mut client = Live::new(false);
    client.reports.desktop = true;
    extern "C" fn prompt(event: i32, words: *const c_char, _: u32) -> i32 {
        if event == 2 {
            eprintln!("Compare {}", unsafe { CStr::from_ptr(words) }.to_string_lossy());
        }
        1
    }
    live_pairing(&mut client, Some(prompt), 0);
    client.game.hz = std::env::var("LINUX_HZ").unwrap_or_else(|_| "60".into()).parse()?;
    ensure!(matches!(client.game.hz, 60 | 120));
    let hz = client.game.hz;
    client.connect(
        &std::env::var("LINUX_ADDR")?,
        &std::env::var("LINUX_CODE")?,
        "",
        "",
        &mut tests::settings(1920, 1080),
    )?;
    ensure!((client.w, client.h) == (1920, 1080) && client.negotiated.has(NativeVideo));
    ensure!(client.game.hz == hz && client.negotiated.has(PhysicalKeys));
    let mut base = vec![0; 1920 * 1080 * 4];
    let mut movie = base.clone();
    let mut s = Sample::default();
    client.audio_route(true)?; // the host sends sound to a viewer that listens
    let start = clock();
    let mut next = start;
    let mut sent = None;
    let mut tone = 0;
    let mut previous = 0;
    let mut cycles = 0;
    let mut frames = 0;
    let mut last = 0;
    let mut colors = [false; 2];
    let seconds: u64 = std::env::var("LINUX_SECONDS").unwrap_or_else(|_| "12".into()).parse()?;
    ensure!((6..=45).contains(&seconds));
    while clock() - start < seconds * 1000 * MS {
        let now = clock();
        if client.step()? > 0 {
            if now >= next {
                next = (next + 10 * MS).max(now);
                let mut pcm = [0.; 960];
                let rx = client.audio.as_mut().unwrap().rx.as_mut().unwrap();
                if rx.render(now, &mut pcm).is_some() && pcm.iter().any(|v| v.abs() > 0.01) {
                    tone += 1;
                    cycles += pcm.windows(3).step_by(2).filter(|x| x[0] <= 0. && x[2] > 0.).count();
                }
            }
            let stats = client.audio.as_ref().unwrap().rx.as_ref().unwrap().stats;
            let errors = stats.late + stats.concealed + stats.underruns;
            if errors > previous {
                eprintln!("audio at {} ms: {stats:?}", (now - start) / MS);
                previous = errors;
            }
            let changed = client.layers(&mut base, &mut movie, &mut s)? > 0;
            if s.controlling != 0 && now - start > 3000 * MS && sent.is_none() {
                for mut a in [
                    Action { kind: 8, x: 16384, y: 32768, ..Default::default() },
                    Action { kind: 2, ..Default::default() },
                    Action { kind: 1, x: 3, y: -2, ..Default::default() },
                    Action { kind: 11, key: 4, ..Default::default() },
                    Action { kind: 12, key: 4, ..Default::default() },
                ] {
                    ensure!(live_input(&mut client, &mut a) == 1);
                }
                sent = Some(clock());
            }
            if changed && s.movie_width > 0 && s.capture > last && now - start > 2000 * MS {
                last = s.capture;
                frames += 1;
                let i = 4
                    * (16 * s.movie_width as usize / client.w as usize
                        + (16 * s.movie_height as usize / client.h as usize)
                            * s.movie_width as usize);
                let j = 4 * (16 * client.w as usize + 16);
                let pixel = if movie[i + 3] == 0 { &base[j..j + 4] } else { &movie[i..i + 4] };
                colors[0] |= sent.is_none() && pixel[2] > 180 && pixel[0] < 70;
                if let Some(t) = sent
                    && !colors[1]
                    && pixel[0] > 180
                    && pixel[2] < 70
                {
                    eprintln!("click/key to blue marker: {} us", (clock() - t) / 1000);
                    colors[1] = true;
                }
                println!(
                    "frame,{},{},{},{},{},{},{},{}",
                    s.capture,
                    s.decoded,
                    s.offset,
                    s.bytes,
                    s.rtt,
                    s.movie_width,
                    s.movie_height,
                    clock()
                );
            }
        }
        std::thread::sleep(Duration::from_micros(200));
    }
    let audio = client.audio.as_mut().unwrap().rx.take().unwrap();
    let hz = 100 * cycles / tone.max(1);
    eprintln!(
        "frames={frames} tone_hz={hz} colors={colors:?} audio={:?} tone_blocks={tone}",
        audio.stats
    );
    // The modeled uplink also delays Leave. Pump it before closing the socket.
    client.control(Message::Leave)?;
    client.flush()?;
    std::thread::sleep(Duration::from_millis(5));
    client.link.as_mut().unwrap().media.receive(&mut [0; 2048]).ok();
    live_close(&mut client);
    ensure!(frames > 100 && colors == [true, true] && tone > 100 && (425..=455).contains(&hz));
    Ok(())
}

fn linux_pad_client(desktop: bool) -> Result<Live> {
    let mut client = Live::new(false);
    client.reports.desktop = desktop;
    extern "C" fn agree(_: i32, _: *const c_char, _: u32) -> i32 {
        1
    }
    live_pairing(&mut client, Some(agree), 0);
    client.game.hz = 60;
    // Having this offers a controller to the host. The loop below polls instead.
    extern "C" fn poll(_: *mut std::ffi::c_void, _: *mut Live) {}
    client.adapter.poll = Some(poll);
    #[cfg(not(target_vendor = "apple"))]
    {
        // Accepts every picture and draws none. Only the controller matters.
        client.decoder = Some(Box::new(Blind));
    }
    client.connect(
        &std::env::var("LINUX_ADDR")?,
        &std::env::var("LINUX_CODE")?,
        "",
        "",
        &mut tests::settings(1920, 1080),
    )?;
    Ok(client)
}

/// A controller through a whole session: the "game" in linux_pad_game.cpp must
/// see A pressed, its rumble must arrive here, and unplugging must remove the
/// controller while the session goes on.
#[test]
#[ignore = "requires a Linux host started for it, see linux_pad_session.sh"]
fn linux_pad_session() -> Result<()> {
    let mut client = linux_pad_client(false)?;
    let start = clock();
    let (mut pulses, mut strongest, mut after) = (0, 0, 0);
    while clock() - start < 16_000 * MS {
        client.step()?;
        let at = (clock() - start) / MS;
        // Plugged in from 2 s to 8 s, holding A for one of them.
        let on = (2000..8000).contains(&at);
        let mut pad = game::Pad::default();
        if on {
            pad.caps = 7;
            pad.buttons = u32::from((4000..5000).contains(&at));
        }
        ensure!(game::live_pad(&mut client, &mut pad) >= 0);
        let mut feel = game::Feel::default();
        while game::live_feel(&mut client, &mut feel) > 0 {
            ensure!(feel.kind == 1 && feel.length == 5);
            pulses += u32::from(feel.data[0] > 0);
            strongest = strongest.max(feel.data[0]);
            after += u32::from(at > 9000);
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    eprintln!("rumble pulses={pulses} strongest={strongest} after unplugging={after}");
    client.control(Message::Leave)?;
    client.flush()?;
    live_close(&mut client);
    ensure!(pulses >= 3 && strongest == 0x80 && after == 0);
    Ok(())
}

/// linux_pad_desk.cpp opens the pad after Return and closes it on X up.
#[test]
#[ignore = "requires linux_pad_session.sh ADDRESS:PORT IMAGE desk"]
fn linux_pad_desk_session() -> Result<()> {
    use game::Pad;
    let mut client = linux_pad_client(true)?;
    ensure!(live_physical_keys(&client), "physical keys not negotiated");
    ensure!(client.negotiated.has(Playing), "Playing not negotiated");
    ensure!(client.game.full, "full controller reports not negotiated");

    let rest = Pad { caps: 7, kind: 1, ..Default::default() };
    let right = Pad { rx: 16384, ..rest };
    let held = Pad { rt: 255, ..rest };
    let drag = Pad { rt: 255, ..right };
    // End times in ms, shared by the desktop and game passes.
    let moves = [
        (500, right),
        (1000, drag),
        (1200, Pad { lt: 200, ..rest }),
        (1700, Pad { ly: -32767, ..rest }),
        (1800, Pad { buttons: 1, ..rest }),
        (1900, Pad { buttons: 1 << 11, ..rest }),
        (2000, rest),
    ];
    let x = Pad { buttons: 1 << 2, lx: -12000, ly: 8000, rx: 16000, ry: -4000, ..held };
    let mut playing = moves.to_vec();
    playing.push((2400, x));
    let mut next = clock();
    for (name, idle, before, sequence) in [
        ("desktop", true, rest, &moves[..]),
        ("game", false, rest, &playing[..]),
        ("back", true, held, &[(300, drag), (500, rest)][..]),
    ] {
        let deadline = clock() + 15_000 * MS;
        let mut start = None;
        let mut settled = None;
        let mut count = 0;
        loop {
            client.step()?;
            let now = clock();
            if now < next {
                std::thread::sleep(Duration::from_micros(500));
                continue;
            }
            let ready = client.timing.controlling && client.timing.pad_idle == idle;
            ensure!(start.is_none() || ready, "{name}: lost control or pad_idle changed");
            ensure!(
                start.is_some() || now <= deadline,
                "{name}: waited 15 s for control and pad_idle={idle}, controlling={} pad_idle={}",
                client.timing.controlling,
                client.timing.pad_idle
            );
            // Whoever opens a new controller counts as a game until the host
            // has looked who it is, so wait until its word stands for a second.
            if !ready {
                settled = None;
            }
            let ready = ready && now - *settled.get_or_insert(now) >= 1000 * MS;
            // Centre the sticks on entry so only RT, held across X up and
            // the return to the desktop, is blocked until released.
            let at = if ready { (now - *start.get_or_insert(now)) / MS } else { 0 };
            let Some(&(_, state)) = sequence.iter().find(|(end, _)| at <= *end) else {
                break;
            };
            next = (next + 4 * MS).max(now);
            let raw = if at == 0 { before } else { state };
            let mut pad = raw;
            let mut actions = [Action::default(); 16];
            // SAFETY: pad and all 16 output slots are writable for the call.
            let n = unsafe {
                deskpad::live_pad_desk(&mut client, &mut pad, actions.as_mut_ptr(), 16, false)
            };
            for a in &mut actions[..n as usize] {
                ensure!(live_input(&mut client, a) == 1, "{name}: input failed {a:?}");
                ensure!(idle, "{name}: unexpected live_pad_desk action {a:?}");
                ensure!(name != "back" || a.kind == 1, "back: unexpected {a:?}");
            }
            count += n;
            let expected = if client.timing.pad_idle { rest } else { raw };
            ensure!(pad == expected, "{name}: {raw:?} became {pad:?}");
            ensure!(game::live_pad(&mut client, &mut pad) >= 0, "{name}: live_pad failed");
        }
        eprintln!("{name}: live_pad_desk actions={count}");
        ensure!((count > 0) == idle, "{name}: unexpected action count {count}");
    }
    client.control(Message::Leave)?;
    client.flush()?;
    live_close(&mut client);
    Ok(())
}

/// A host on loopback that serves drawn pictures and logs input as it arrives.
/// It captures nothing, shows nothing and never touches this computer's input.
/// DRAWN_HOST=127.0.0.1:52417, DRAWN_SECONDS=600. Pair with 12345678.
#[test]
#[ignore = "a test host for viewers: runs until DRAWN_SECONDS"]
fn drawn_host() -> Result<()> {
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    const W: usize = 1920;
    const H: usize = 1080;
    static KEYS: AtomicU32 = AtomicU32::new(0);
    extern "C" fn inject(_: *mut std::ffi::c_void, _: Action) -> bool {
        true
    }
    extern "C" fn unlocked() -> bool {
        false
    }
    let addr = std::env::var("DRAWN_HOST").unwrap_or("127.0.0.1:52417".into());
    ensure!(addr.starts_with("127."), "loopback only");
    let seconds = std::env::var("DRAWN_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(600);
    let end = Instant::now() + Duration::from_secs(seconds);
    // Accepting blocks, so the limit is kept from outside.
    std::thread::spawn(move || {
        std::thread::sleep(end - Instant::now());
        println!("DRAWN limit reached");
        std::process::exit(0);
    });
    // DRAWN_TONE=1: a quiet 400 Hz tone, so a viewer's sound can be checked.
    // DRAWN_LOUD=0.001: one that nobody hears (0.1 without it).
    let tone_on = std::env::var("DRAWN_TONE").is_ok_and(|v| v == "1");
    let loud = std::env::var("DRAWN_LOUD").ok().and_then(|v| v.parse().ok()).unwrap_or(0.1f32);
    let tone: Vec<f32> =
        (0..960).map(|i| loud * ((i / 2) as f32 * std::f32::consts::TAU * 400. / 48_000.).sin()).collect();
    let mut settings = tests::settings(W as _, H as _);
    // DRAWN_PAIRING=FILE keeps the pairings there, so a host started again
    // (a restart test) knows the viewer.
    let pairing = std::env::var_os("DRAWN_PAIRING").map(std::path::PathBuf::from);
    if let Some(saved) = pairing.as_ref().and_then(|p| std::fs::read(p).ok()) {
        settings.saved[..saved.len()].copy_from_slice(&saved);
        settings.length = saved.len();
    }
    let mut host = Live::new(true);
    host.gate.ui.automatic = true;
    host.adapter.inject = Some(inject);
    host.adapter.locked = Some(unlocked);
    loop {
        settings.width = W as _;
        settings.height = H as _;
        // DRAWN_MIRROR=0: a desktop of its own, so a viewer's turn or fold
        // reconnects at the new size (the picture stays W x H).
        settings.mirror = std::env::var("DRAWN_MIRROR").map_or(1, |v| (v != "0") as _);
        println!("DRAWN listening {addr}");
        if let Err(e) = host.connect(&addr, "12345678", "", "", &mut settings) {
            println!("DRAWN refused: {e:#}");
            std::thread::sleep(Duration::from_millis(300));
            continue;
        }
        println!("DRAWN connected");
        if let Some(p) = &pairing {
            std::fs::write(p, &settings.saved[..settings.length])?;
        }
        // A desktop of its own is drawn at the size agreed with the viewer.
        let (w, h) = (host.w as usize, host.h as usize);
        let (mut drawn, mut controlling, mut id) = (u32::MAX, false, 0);
        let (mut next_tone, mut blocks) = (Instant::now(), 0u64);
        while let Ok(rc) = host.step() {
            while tone_on && rc > 0 && Instant::now() >= next_tone {
                // SAFETY: 480 stereo frames are there.
                if unsafe { crate::sound::live_capture(&mut host, tone.as_ptr(), 480) } == 1 {
                    blocks += 1;
                    if blocks % 500 == 0 {
                        let a = host.audio.as_ref();
                        let (sent, on) = a.map_or((0, false), |a| (a.sent, a.enabled));
                        println!("DRAWN tone {} s, sent {sent}, viewer wants sound {on}", blocks / 100);
                    }
                }
                next_tone += Duration::from_millis(10);
            }
            if rc > 0 && !controlling {
                controlling = live_controlling(&mut host, 1) >= 0;
            }
            let mut a = Action::default();
            while live_input(&mut host, &mut a) > 0 {
                live_injected(&mut host);
                // The clock of core/live, so a viewer on this computer can compare.
                println!("DRAWN input t={} {a:?}", clock());
                if matches!(a.kind, 4 | 9 | 11) {
                    KEYS.fetch_add(1, Relaxed);
                }
            }
            // The page stands still. Each key turns one more cell dark.
            let keys = KEYS.load(Relaxed);
            if keys != drawn {
                drawn = keys;
                let mut pixels = vec![255u8; w * h * 4];
                for cell in 0..(keys as usize % 480) {
                    let (x, y) = (60 + cell % 40 * 45, 60 + cell / 40 * 80);
                    for row in y..(y + 40).min(h) {
                        for c in x..(x + 25).min(w) {
                            pixels[4 * (row * w + c)..][..3].fill(32);
                        }
                    }
                }
                id += 1;
                host.frame(&pixels, w * 4, clock(), id, None)?;
                println!("DRAWN picture {id} t={} keys={keys}", clock());
            }
            std::thread::sleep(Duration::from_micros(300));
        }
        live_close(&mut host);
        println!("DRAWN session ended");
    }
}

/// Accepts every picture and draws none.
#[cfg(not(target_vendor = "apple"))]
struct Blind;
#[cfg(not(target_vendor = "apple"))]
impl viewer::VideoDecoder for Blind {
    fn av1(&self) -> bool {
        false
    }
    fn gpu(&self) -> bool {
        true
    }
    fn movie(&mut self, _: viewer::Movie<'_>) -> bool {
        true
    }
    fn decode(&mut self, _: usize, _: usize, _: &[u8], _: &mut [u8]) -> bool {
        true
    }
}

/// One viewer against drawn_host: pairs, types three letters, sees them drawn.
#[test]
#[ignore = "checks drawn_host, which must be running"]
fn drawn_viewer() -> Result<()> {
    extern "C" fn yes(_: i32, _: *const c_char, _: u32) -> i32 {
        1
    }
    let addr = std::env::var("DRAWN_HOST").unwrap_or("127.0.0.1:52417".into());
    let mut viewer = crate::viewer::Viewer::connect(
        &addr, "12345678", &mut vec![], Some([1920, 1080, 1]), 0, true, 0, Some(60), false, yes,
        // The typed letters arrive as exact tiles: no video needs decoding.
        #[cfg(not(target_vendor = "apple"))]
        Box::new(Blind),
    )?;
    let mut base = vec![0; 1920 * 1080 * 4];
    let mut movie = base.clone();
    let mut s = Sample::default();
    let (start, mut sent, mut last) = (clock(), 0, 0);
    while clock() - start < 6000 * MS {
        viewer.step()?;
        viewer.layers(&mut base, &mut movie, &mut s)?;
        if sent < 3 && clock() - start > (2000 + 1000 * sent) * MS {
            viewer.input(Action { kind: 4, key: 97 + sent as u16, ..Default::default() })?;
            sent += 1;
        }
        let dark = (0..3).filter(|c| base[4 * (80 * 1920 + 70 + c * 45)] < 100).count();
        if dark != last {
            last = dark;
            println!("VIEWER cells={dark} t={}", clock());
        }
        std::thread::sleep(Duration::from_micros(300));
    }
    ensure!(last == 3, "typed three, saw {last}");
    Ok(())
}

/// Clicks, a drag, a scroll and keys, for hosts/mac/input-trial.sh. The window
/// there paints a red square where it was clicked, and this looks for the square
/// in the picture: it must be where this side clicked.
/// INPUT_VIEW="address code saved-file width height scale screen [monitor]".
#[test]
#[ignore = "needs a host that is running"]
fn input_viewer() -> Result<()> {
    extern "C" fn yes(_: i32, _: *const c_char, _: u32) -> i32 {
        1
    }
    let view = std::env::var("INPUT_VIEW")?;
    let [addr, code, file, n @ ..] = &view.split(' ').collect::<Vec<_>>()[..] else {
        anyhow::bail!("INPUT_VIEW")
    };
    let (n, monitor) = n.split_at_checked(4).context("INPUT_VIEW numbers")?;
    let monitor = monitor.first().copied().unwrap_or_default();
    let n = n.iter().map(|s| Ok(s.parse::<u32>()?)).collect::<Result<Vec<_>>>()?;
    let [w, h, scale, screen] = n[..] else { anyhow::bail!("INPUT_VIEW numbers") };
    let mut saved = std::fs::read(file).unwrap_or_default();
    let code = if saved.is_empty() { code } else { "" };
    let end = Instant::now() + Duration::from_secs(20);
    let mut viewer = loop {
        match crate::viewer::Viewer::dial(
            addr, code, &mut saved, Some([w, h, scale]), screen, true, 0, Some(60), true, "", monitor, yes, false,
        ) {
            #[cfg(not(target_vendor = "apple"))]
            Ok(v) => break v.viewer(Box::new(Blind)),
            #[cfg(target_vendor = "apple")]
            Ok(v) => break v.viewer(),
            Err(e) if Instant::now() > end => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    };
    std::fs::write(file, &saved)?;
    let (w, h) = viewer.size();
    println!("TRIAL connected {w}x{h}");
    let own: Vec<_> = viewer.monitors().iter().map(|m| format!("{} {}x{}", m.name, m.width, m.height)).collect();
    println!("TRIAL its monitors: {}", own.join(", "));
    let (wide, high) = (w as usize, h as usize);
    let mut base = vec![0; wide * high * 4];
    let mut movie = base.clone();
    let mut s = Sample::default();
    // Runs the session, then gives the middle of the red square, if any.
    let mut run = |viewer: &mut crate::viewer::Viewer, ms: u64| -> Result<Option<(i64, i64)>> {
        let until = clock() + ms * MS;
        while clock() < until {
            viewer.step()?;
            viewer.layers(&mut base, &mut movie, &mut s)?;
            std::thread::sleep(Duration::from_micros(300));
        }
        let (mut x, mut y, mut n) = (0, 0, 0);
        for (i, p) in base.chunks_exact(4).enumerate() {
            if p[2] > 200 && p[1] < 80 && p[0] < 80 {
                (x, y, n) = (x + i % wide, y + i / wide, n + 1);
            }
        }
        Ok((n > 50).then(|| ((x / n) as i64, (y / n) as i64)))
    };
    let act = |kind, x, y, key| Action { kind, x, y, key, ..Default::default() };
    let to = |x: u32, y: u32| {
        let part = |v: u32, of: u32| (u64::from(v) * 65535 / u64::from(of - 1)) as i32;
        act(8, part(x, w), part(y, h), 0)
    };
    run(&mut viewer, 4000)?;
    let mut wrong = 0;
    // Not in the corners: macOS can have actions there.
    for (x, y) in [(120, 120), (w - 120, 120), (w / 2, h / 2), (120, h - 120), (w - 120, h - 120), (w / 3, h / 5)] {
        viewer.input(to(x, y))?;
        run(&mut viewer, 60)?;
        println!("TRIAL click {x} {y}");
        viewer.input(act(2, 0, 0, 0))?;
        let seen = run(&mut viewer, 1200)?;
        let near = seen.is_some_and(|(a, b)| (a - i64::from(x)).abs() <= 3 && (b - i64::from(y)).abs() <= 3);
        println!("TRIAL {} square at {seen:?} for {x},{y}", if near { "ok" } else { "WRONG" });
        wrong += u32::from(!near);
    }
    println!("TRIAL right click, drag, scroll, typed a, key b");
    viewer.input(to(w / 2, h / 2))?;
    viewer.input(act(2, 0, 0, 1))?;
    run(&mut viewer, 200)?;
    viewer.input(act(6, 0, 0, 0))?;
    for i in 1..=10 {
        viewer.input(to(w / 2 + i * 20, h / 2 + i * 10))?;
        run(&mut viewer, 30)?;
    }
    viewer.input(act(7, 0, 0, 0))?;
    run(&mut viewer, 200)?;
    viewer.input(Action { phase: 1, ..act(3, 0, -40, 0) })?;
    viewer.input(Action { phase: 4, ..act(3, 0, 0, 0) })?;
    viewer.input(act(4, 0, 0, u16::from(b'a')))?;
    viewer.input(act(11, 0, 0, 5))?;
    viewer.input(act(12, 0, 0, 5))?;
    run(&mut viewer, 800)?;
    println!("TRIAL done, {wrong} wrong");
    ensure!(wrong == 0);
    Ok(())
}

/// Two of the host's monitors at once, each from a host of its own that the first one
/// starts. The window over there paints a red square where it was clicked, so a click must
/// show in that monitor's picture alone. Then the first viewer leaves, or the first host is
/// killed, and the second has to end by itself.
/// BESIDE_VIEW="address code saved-file one other host-pid"; - for the main monitor and the
/// next. With BESIDE_LOOK it clicks nowhere, for a real
/// desktop, but it still ends the host with that number at the end. With BESIDE_MOVE neither.
#[test]
#[ignore = "needs a host that is running"]
fn beside_viewer() -> Result<()> {
    use crate::viewer::Viewer;
    extern "C" fn yes(_: i32, _: *const c_char, _: u32) -> i32 {
        1
    }
    struct Shown(Viewer, Vec<u8>, Vec<u8>, Sample, u32, u32);
    impl Shown {
        fn dial(addr: &str, code: &str, saved: &mut Vec<u8>, id: &str, limit: u32) -> Result<Self> {
            let code = if saved.is_empty() { code } else { "" };
            let dialed = Viewer::dial(addr, code, saved, Some([1280, 720, 1]), 1, true, limit, Some(60), true, "", id, yes, false)?;
            #[cfg(not(target_vendor = "apple"))]
            let viewer = dialed.viewer(Box::new(Blind));
            #[cfg(target_vendor = "apple")]
            let viewer = dialed.viewer();
            let (w, h) = viewer.size();
            println!("TRIAL connected to {id} {w}x{h}");
            let picture = vec![0; (w * h * 4) as usize];
            Ok(Self(viewer, picture.clone(), picture, Sample::default(), w, h))
        }
        fn step(&mut self) -> Result<()> {
            self.0.step()?;
            self.0.layers(&mut self.1, &mut self.2, &mut self.3)?;
            Ok(())
        }
        fn square(&self) -> Option<(u32, u32)> {
            let (mut x, mut y, mut n) = (0, 0, 0);
            for (i, p) in self.1.chunks_exact(4).enumerate() {
                if p[2] > 200 && p[1] < 80 && p[0] < 80 {
                    (x, y, n) = (x + i % self.4 as usize, y + i / self.4 as usize, n + 1);
                }
            }
            (n > 50).then(|| ((x / n) as u32, (y / n) as u32))
        }
        fn click(&mut self, x: u32, y: u32) -> Result<()> {
            let part = |v: u32, of: u32| (u64::from(v) * 65535 / u64::from(of - 1)) as i32;
            let to = Action { kind: 8, x: part(x, self.4), y: part(y, self.5), ..Default::default() };
            self.0.input(to)?;
            self.0.input(Action { kind: 2, ..Default::default() })
        }
    }
    fn run(all: &mut [&mut Shown], ms: u64) -> Result<()> {
        let until = clock() + ms * MS;
        while clock() < until {
            for one in all.iter_mut() {
                one.step()?;
            }
            std::thread::sleep(Duration::from_micros(300));
        }
        Ok(())
    }
    // Asks for `id` while the first stream goes on, as the app does.
    fn ask(first: &mut Shown, addr: &str, saved: &[u8], id: &str) -> Result<std::net::SocketAddr> {
        std::thread::scope(|s| {
            let asked = s.spawn(|| Viewer::beside(addr, saved, id));
            while !asked.is_finished() {
                run(&mut [&mut *first], 5)?;
            }
            asked.join().unwrap()
        })
    }
    let view = std::env::var("BESIDE_VIEW")?;
    let [addr, code, file, one, other, pid] = &view.split(' ').collect::<Vec<_>>()[..] else {
        anyhow::bail!("BESIDE_VIEW")
    };
    let mut saved = std::fs::read(file).unwrap_or_default();
    // On a real desktop: clicks nowhere, and says only how much of a picture is drawn.
    let look = std::env::var_os("BESIDE_LOOK").is_some();
    // Something moves on both monitors: ten seconds of both, then of the first alone, once
    // freely and once under a limit. The host's logs say how much of it each one got.
    let moving = std::env::var_os("BESIDE_MOVE").is_some();
    for killed in [false, true] {
        let limit = if moving && killed { 20_000_000 } else { 0 };
        if !saved.is_empty() {
            // Nobody streams: the last one left on purpose.
            ensure!(Viewer::beside(addr, &saved, other).is_err(), "opened for nobody");
        }
        let mut a = Shown::dial(addr, code, &mut saved, if *one == "-" { "" } else { one }, limit)?;
        let other = match *other {
            "-" => a.0.monitors().get(1).context("one monitor only")?.id.clone(),
            id => id.to_owned(),
        };
        let other = &other[..];
        std::fs::write(file, &saved)?;
        run(&mut [&mut a], 1500)?;
        ensure!(ask(&mut a, addr, &saved, "nowhere").is_err(), "opened a monitor that isn't there");
        let began = Instant::now();
        let at = ask(&mut a, addr, &saved, other)?;
        println!("TRIAL a second host after {} ms", began.elapsed().as_millis());
        let theirs = saved.clone();
        // It takes streams only: no knock, no question.
        ensure!(Viewer::knock(&at.to_string()) == 4, "the second host answers a knock");
        ensure!(Viewer::offer(&at.to_string(), &theirs).is_none(), "the second host answers a question");
        let mut b = Shown::dial(&at.to_string(), "", &mut theirs.clone(), other, limit)?;
        println!("TRIAL both after {} ms", began.elapsed().as_millis());
        run(&mut [&mut a, &mut b], 3000)?;
        if moving {
            run(&mut [&mut a, &mut b], 7000)?;
            drop(b);
            let closed = Instant::now();
            run(&mut [&mut a], 5000)?;
            println!("TRIAL limit {limit}: the first goes on {} ms after the second is closed", closed.elapsed().as_millis());
            drop(a);
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        if look {
            let drawn = |s: &Shown| s.1.chunks_exact(4).filter(|p| p[..3] != [0; 3]).count() * 100 / (s.1.len() / 4);
            let same = (a.4, a.5) == (b.4, b.5) && a.1 == b.1;
            println!("TRIAL drawn {}% and {}%, the same picture: {same}", drawn(&a), drawn(&b));
            ensure!(drawn(&a) > 0 && drawn(&b) > 0 && !same);
        }
        for (x, y) in if look { &[][..] } else { &[(200, 200), (600, 400), (900, 300)] }.iter().copied() {
            for second in [false, true] {
                let at = if second { &mut b } else { &mut a };
                at.click(x, y)?;
                run(&mut [&mut a, &mut b], 1200)?;
                let (here, there) = if second { (&b, &a) } else { (&a, &b) };
                let (here, there) = (here.square(), there.square());
                println!("TRIAL click {x},{y} in {}: {here:?}, in the other picture {there:?}", if second { "the second" } else { "the first" });
                ensure!(here.is_some_and(|(a, b)| a.abs_diff(x) <= 3 && b.abs_diff(y) <= 3) && there.is_none());
            }
        }
        let began = Instant::now();
        if killed {
            #[cfg(unix)]
            let done = std::process::Command::new("kill").args(["-9", pid]).status()?;
            #[cfg(windows)]
            let done = std::process::Command::new("taskkill").args(["/f", "/pid", pid]).status()?;
            ensure!(done.success());
        } else {
            drop(a);
        }
        let end = loop {
            if let Err(e) = b.step() {
                break e;
            }
            ensure!(began.elapsed() < Duration::from_secs(8), "the second one goes on");
            std::thread::sleep(Duration::from_micros(300));
        };
        println!("TRIAL the second ended after {} ms: {end:#}", began.elapsed().as_millis());
        std::thread::sleep(Duration::from_secs(1));
    }
    println!("TRIAL done");
    Ok(())
}

/// Each of the host's own monitors in turn, by its id, on any kind of host, and one it
/// hasn't, which gives the main one. It looks and sends no input: start the host with
/// --view-only. MONITOR_VIEW="address code saved-file".
#[test]
#[ignore = "needs a host that is running"]
fn monitor_viewer() -> Result<()> {
    extern "C" fn yes(_: i32, _: *const c_char, _: u32) -> i32 {
        1
    }
    let view = std::env::var("MONITOR_VIEW")?;
    let [addr, code, file] = &view.split(' ').collect::<Vec<_>>()[..] else { anyhow::bail!("MONITOR_VIEW") };
    let mut saved = std::fs::read(file).unwrap_or_default();
    // What it shows, once it has settled, and its list.
    let mut show = |id: &str| -> Result<(u32, u32, Vec<u8>, Vec<crate::monitors::Monitor>)> {
        let code = if saved.is_empty() { code } else { "" };
        let dialed =
            crate::viewer::Viewer::dial(addr, code, &mut saved, Some([1280, 720, 1]), 1, true, 0, Some(60), true, "", id, yes, false)?;
        #[cfg(not(target_vendor = "apple"))]
        let mut viewer = dialed.viewer(Box::new(Blind));
        #[cfg(target_vendor = "apple")]
        let mut viewer = dialed.viewer();
        std::fs::write(file, &saved)?;
        let (w, h) = viewer.size();
        let mut base = vec![0; w as usize * h as usize * 4];
        let (mut movie, mut s) = (base.clone(), Sample::default());
        let until = clock() + 3000 * MS;
        while clock() < until {
            viewer.step()?;
            viewer.layers(&mut base, &mut movie, &mut s)?;
            std::thread::sleep(Duration::from_micros(300));
        }
        Ok((w, h, base, viewer.monitors().to_vec()))
    };
    let (w, h, _, all) = show("")?;
    println!("TRIAL {w}x{h} unasked, of {} monitors", all.len());
    let main = all.first().context("no monitors")?.clone();
    let mut before: Option<(u32, u32, Vec<u8>)> = None;
    let mut wrong = u32::from((w, h) != (main.width, main.height));
    for m in all.iter().chain([&crate::monitors::Monitor { id: "gone".into(), ..main }]) {
        std::thread::sleep(Duration::from_millis(500));
        let (w, h, picture, _) = show(&m.id)?;
        let drawn = picture.chunks_exact(4).filter(|p| p[..3] != [0; 3]).count() * 100 / (picture.len() / 4);
        // Only how much differs is said, never what is on the screen.
        let other = before.as_ref().filter(|b| (b.0, b.1) == (w, h)).map(|b| {
            b.2.chunks_exact(4).zip(picture.chunks_exact(4)).filter(|(a, b)| a != b).count() * 100 / (picture.len() / 4)
        });
        let ok = (w, h) == (m.width, m.height);
        println!("TRIAL {} {}: {w}x{h}, {drawn}% drawn, {other:?}% unlike the one before", if ok { "ok" } else { "WRONG" }, m.name);
        wrong += u32::from(!ok);
        before = Some((w, h, picture));
    }
    println!("TRIAL done, {wrong} wrong");
    ensure!(wrong == 0);
    Ok(())
}

/// Drops this program's own file at DROP_AT (two parts of 65535) on a host whose
/// clipboard is nobody's: LAMINAR_TRIAL and LAMINAR_CLIPBOARD=none on both sides.
/// The host clicks there and presses its paste keys, and pastes nothing.
#[test]
#[ignore = "needs a host that is running"]
fn drop_viewer() -> Result<()> {
    extern "C" fn yes(_: i32, _: *const c_char, _: u32) -> i32 {
        1
    }
    let (view, at) = (std::env::var("INPUT_VIEW")?, std::env::var("DROP_AT")?);
    let [addr, code, ..] = &view.split(' ').collect::<Vec<_>>()[..] else { anyhow::bail!("INPUT_VIEW") };
    let (x, y) = at.split_once(',').context("DROP_AT")?;
    let mut viewer = crate::viewer::Viewer::connect(
        addr, code, &mut vec![], Some([1280, 720, 1]), 0, true, 0, Some(60), true, yes,
        #[cfg(not(target_vendor = "apple"))]
        Box::new(Blind),
    )?;
    let (w, h) = viewer.size();
    println!("TRIAL connected {w}x{h}");
    let mut base = vec![0; w as usize * h as usize * 4];
    let (mut movie, mut s) = (base.clone(), Sample::default());
    let act = |kind| Action { kind, ..Default::default() };
    let there = Action { x: x.parse()?, y: y.parse()?, ..act(8) };
    let click = if std::env::var_os("DROP_DRY").is_some() { vec![] } else { vec![there, act(6), act(7)] };
    for (actions, ms) in [(vec![there], 2000), (click, 2500), (vec![act(1)], 300)] {
        let falls = actions.len() == 3;
        for a in actions {
            viewer.input(a)?;
        }
        if falls {
            ensure!(viewer.dropped(vec![std::env::current_exe()?]), "the host takes no files");
            println!("TRIAL dropped");
        }
        let until = clock() + ms * MS;
        while clock() < until {
            viewer.step()?;
            viewer.layers(&mut base, &mut movie, &mut s)?;
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    println!("TRIAL done");
    Ok(())
}

/// What a phone's quick taps and short keys send.
/// INPUT_VIEW as in input_viewer; without a code ("-") it uses the pairing in the file.
#[test]
#[ignore = "needs a host that is running"]
fn presses_viewer() -> Result<()> {
    extern "C" fn yes(_: i32, _: *const c_char, _: u32) -> i32 {
        1
    }
    let view = std::env::var("INPUT_VIEW")?;
    let [addr, code, file @ ..] = &view.split(' ').collect::<Vec<_>>()[..] else { anyhow::bail!("INPUT_VIEW") };
    let mut saved = if *code == "-" { std::fs::read(file[0])? } else { vec![] };
    let code = if *code == "-" { "" } else { code };
    let mut viewer = crate::viewer::Viewer::connect(
        addr, code, &mut saved, Some([1280, 720, 1]), 0, true, 0, Some(60), true, yes,
        #[cfg(not(target_vendor = "apple"))]
        Box::new(Blind),
    )?;
    let (w, h) = viewer.size();
    println!("TRIAL connected {w}x{h}");
    let mut base = vec![0; w as usize * h as usize * 4];
    let (mut movie, mut s) = (base.clone(), Sample::default());
    let (mut pictures, mut lit) = (0, 0);
    let act = |kind, key| Action { kind, key, ..Default::default() };
    let step = |x| Action { x, ..act(1, 0) };
    // Each with the ms to go on for after it. 0: the next one leaves with it.
    let mut list = vec![(Action { x: 9000, y: 9000, ..act(8, 0) }, 2000)];
    list.extend([(act(2, 0), 150); 20]);
    list.extend([(act(2, 0), 100), (act(2, 0), 400)].repeat(10));
    list.extend([(act(2, 0), 100); 10]);
    // A thumb that aims with the other: small moves all through the tap.
    for _ in 0..10 {
        list.extend([(act(2, 0), 5)]);
        list.extend([(step(1), 8), (step(-1), 8)].repeat(9));
    }
    list.extend([(act(5, 0), 150); 5]);
    for _ in 0..5 {
        list.extend([(act(2, 0), 120), (act(6, 0), 0)]);
        list.extend([(step(20), 10); 10]);
        list.extend([(act(7, 0), 100), (step(-200), 300)]);
    }
    list.extend([(act(6, 0), 0), (act(7, 0), 150)].repeat(10));
    if std::env::var_os("PRESSES_NO_KEYS").is_none() {
        list.extend([(act(11, 26), 0), (act(12, 26), 150)].repeat(10)); // w
        list.extend([(act(4, u16::from(b'd')), 150); 10]);
    }
    let start = clock();
    list.insert(0, (step(0), if std::env::var_os("PRESSES_NO_KEYS").is_some() { 16000 } else { 1500 }));
    for (a, ms) in list {
        viewer.input(a)?;
        let until = clock() + ms * MS;
        while clock() < until {
            viewer.step()?;
            if viewer.layers(&mut base, &mut movie, &mut s)? {
                pictures += 1;
                lit = base.chunks_exact(4).filter(|p| p[..3].iter().any(|&c| c > 40)).count();
            }
            std::thread::sleep(Duration::from_micros(300));
        }
    }
    println!("TRIAL {pictures} pictures, {} % of the last one isn't black", lit * 100 / (base.len() / 4));
    println!("TRIAL done after {} s", (clock() - start) / 1000 / MS);
    Ok(())
}

/// A viewer that locks its mouse as ours do, against tests/conform/held_game.cpp on the host:
/// when it locks, when it lets go, and how far it turned. INPUT_VIEW as in presses_viewer.
#[test]
#[ignore = "needs a host that is running"]
fn held_viewer() -> Result<()> {
    extern "C" fn yes(_: i32, _: *const c_char, _: u32) -> i32 {
        1
    }
    let view = std::env::var("INPUT_VIEW")?;
    let [addr, code, file @ ..] = &view.split(' ').collect::<Vec<_>>()[..] else { anyhow::bail!("INPUT_VIEW") };
    let mut saved = if *code == "-" { std::fs::read(file[0])? } else { vec![] };
    let code = if *code == "-" { "" } else { code };
    let mut viewer = crate::viewer::Viewer::connect(
        addr, code, &mut saved, Some([1920, 1080, 1]), 0, true, 0, Some(60), true, yes,
        #[cfg(not(target_vendor = "apple"))]
        Box::new(Blind),
    )?;
    let (w, h) = viewer.size();
    println!("TRIAL connected {w}x{h}");
    let mut base = vec![0; w as usize * h as usize * 4];
    let (mut movie, mut s) = (base.clone(), Sample::default());
    let act = |kind, key| Action { kind, key, ..Default::default() };
    let begin = clock();
    // 0 a cursor, 1 hidden, 2 held, as in clients/windows/src/stream.rs.
    let (mut now, mut at, mut place) = (0, 32768, 0);
    let mut go = |viewer: &mut crate::viewer::Viewer, now: &mut i32, ms: u64| -> Result<()> {
        let until = clock() + ms * MS;
        while clock() < until {
            viewer.step()?;
            viewer.layers(&mut base, &mut movie, &mut s)?;
            if let Some((shape, pixels)) = viewer.cursor() {
                let clear = pixels.chunks_exact(4).all(|p| p[3] == 0);
                let next = if !clear { 0 } else if (shape.width, shape.height) == (1, 1) { 2 } else { 1 };
                if next != *now {
                    println!("TRIAL   {:.2} s: the cursor is {}", (clock() - begin) as f64 / 1e9, ["shown", "hidden", "held"][next as usize]);
                }
                *now = next;
            }
            std::thread::sleep(Duration::from_micros(300));
        }
        Ok(())
    };
    go(&mut viewer, &mut now, 1500)?;
    viewer.input(Action { x: at, y: 32768, ..act(8, 0) })?;
    viewer.input(act(2, 0))?;
    go(&mut viewer, &mut now, 700)?;
    let mut wrong = vec![];
    for (key, name, held) in [
        (30, "a desktop", false), (31, "a film", false), (32, "typing", false), (38, "a slide show that is slow", false), (33, "a game that confines the cursor", true),
        (37, "another program on another monitor", false), (41, "its menu", false), (34, "a game that only hides it", true), (41, "its menu", false),
        (35, "a game that puts it back", true), (41, "its menu", false),
    ] {
        viewer.input(act(11, key))?;
        viewer.input(act(12, key))?;
        println!("TRIAL {name}");
        go(&mut viewer, &mut now, 700)?;
        if name == "typing" {
            for _ in 0..5 {
                viewer.input(act(11, 4))?;
                viewer.input(act(12, 4))?;
                go(&mut viewer, &mut now, 100)?;
            }
            wrong.extend((now == 2).then_some("held while typing"));
        }
        // To the right for three screens, a hand's turn: 480 times 12 points.
        let (mut steps, mut places, mut locked) = (0, 0, false);
        for i in 0..480 {
            if now == 2 {
                viewer.input(Action { x: 12, ..act(1, 0) })?;
                (steps, locked) = (steps + 12, true);
            } else {
                place = (place + 1) % 2;
                at = if held { (at + 409).min(65535) } else { 32768 + (i % 100) * 200 };
                viewer.input(Action { x: at, y: 32768 + place, ..act(8, 0) })?;
                places += 1;
            }
            go(&mut viewer, &mut now, 4)?;
        }
        println!("TRIAL   {steps} points as steps, {places} places, {}", if locked { "locked" } else { "not locked" });
        // Once locked it stays so, and every step arrives.
        let bad = if held { steps < 4800 } else { locked };
        if bad {
            wrong.push(name);
        }
        // A shot right after the turn.
        viewer.input(act(2, 0))?;
        go(&mut viewer, &mut now, 300)?;
    }
    // Leave while a game holds the mouse.
    viewer.input(act(11, 34))?;
    viewer.input(act(12, 34))?;
    for _ in 0..240 {
        viewer.input(if now == 2 { Action { x: 12, ..act(1, 0) } } else { at = (at + 409) % 65536; Action { x: at, y: 32768, ..act(8, 0) } })?;
        go(&mut viewer, &mut now, 4)?;
    }
    wrong.extend((now != 2).then_some("not held at the end"));
    println!("TRIAL done, wrong: {wrong:?}");
    ensure!(wrong.is_empty());
    Ok(())
}

/// A viewer whose window changes size right after it connects ends that session
/// and dials again at once, once. SCREEN_RESIZE="address saved-file times width height...",
/// with the sizes taken in turn.
#[test]
#[ignore = "needs a host that is running"]
fn resize_redials() -> Result<()> {
    extern "C" fn yes(_: i32, _: *const c_char, _: u32) -> i32 {
        1
    }
    let view = std::env::var("SCREEN_RESIZE")?;
    let [addr, file, n @ ..] = &view.split(' ').collect::<Vec<_>>()[..] else {
        anyhow::bail!("SCREEN_RESIZE")
    };
    let n = n.iter().map(|s| Ok(s.parse::<u32>()?)).collect::<Result<Vec<_>>>()?;
    let mut saved = std::fs::read(file)?;
    let mut session = |w, h, seconds: u64, resizing: bool| -> Result<(u64, u32)> {
        let start = clock();
        let mut viewer = crate::viewer::Viewer::connect(
            // The second dial is automatic, and has no second try.
            addr, "", &mut saved, Some([w, h, 1]), 0, true, 0, Some(60), resizing, yes,
            #[cfg(not(target_vendor = "apple"))]
            Box::new(Blind),
        )?;
        ensure!(viewer.size() == (w, h), "asked for {w}x{h}, got {:?}", viewer.size());
        let mut base = vec![0; w as usize * h as usize * 4];
        let mut movie = base.clone();
        let (mut s, mut last, mut seen, mut first) = (Sample::default(), 0, 0, 0);
        while clock() < start + 5000 * MS && (last == 0 || clock() < first + seconds * MS) {
            viewer.step()?;
            viewer.layers(&mut base, &mut movie, &mut s)?;
            if s.capture > last {
                if last == 0 {
                    first = clock();
                }
                (last, seen) = (s.capture, seen + 1);
            }
            std::thread::sleep(Duration::from_micros(300));
        }
        ensure!(last > 0, "no picture");
        if resizing {
            viewer.resizing();
        }
        Ok(((first - start) / MS, seen))
    };
    let mut failed = 0;
    for i in 0..n[0] {
        for size in n[1..].chunks(2) {
            session(1280, 800, 100, true)?;
            std::thread::sleep(Duration::from_millis(20));
            match session(size[0], size[1], 1000, false) {
                Ok((ms, seen)) => println!("TRIAL {i} {size:?}: picture after {ms} ms, {seen} in the next second"),
                Err(e) => {
                    failed += 1;
                    println!("TRIAL {i} {size:?}: FAILED {e:#}");
                    std::thread::sleep(Duration::from_secs(3)); // for the next try
                }
            }
        }
    }
    ensure!(failed == 0, "{failed} dials failed");
    Ok(())
}

/// One session at a given size, for hosts/mac/screen-trial.sh. Kill it to drop
/// the link. SCREEN_VIEW="address code saved-file width height scale hz seconds screen",
/// with screen 0 for its own desktop, 1 for the host's screen, 2 for viewer only,
/// and after it, if wanted, a limit in Mb/s.
#[test]
#[ignore = "needs a host that is running"]
fn screen_viewer() -> Result<()> {
    extern "C" fn yes(_: i32, _: *const c_char, _: u32) -> i32 {
        1
    }
    let view = std::env::var("SCREEN_VIEW")?;
    let [addr, code, file, n @ ..] = &view.split(' ').collect::<Vec<_>>()[..] else {
        anyhow::bail!("SCREEN_VIEW")
    };
    let n = n.iter().map(|s| Ok(s.parse::<u32>()?)).collect::<Result<Vec<_>>>()?;
    let [w, h, scale, hz, seconds, screen, ref limit @ ..] = n[..] else { anyhow::bail!("SCREEN_VIEW numbers") };
    let mut saved = std::fs::read(file).unwrap_or_default();
    let code = if saved.is_empty() { code } else { "" };
    let (start, end) = (clock(), Instant::now() + Duration::from_secs(20));
    // The host may still be starting, or going back to its own screen.
    let mut viewer = loop {
        match crate::viewer::Viewer::connect(
            addr, code, &mut saved, Some([w, h, scale]), screen, true, limit.first().unwrap_or(&0) * 1_000_000, Some(hz), true, yes,
            // Counts pictures only.
            #[cfg(not(target_vendor = "apple"))]
            Box::new(Blind),
        ) {
            Ok(v) => break v,
            Err(e) if Instant::now() > end => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    };
    std::fs::write(file, &saved)?;
    let (w, h) = viewer.size();
    println!("TRIAL connected {w}x{h} after {} ms", (clock() - start) / MS);
    let mut base = vec![0; w as usize * h as usize * 4];
    let mut movie = base.clone();
    let (mut s, mut last, mut seen, mut second) = (Sample::default(), 0, 0, clock());
    let until = clock() + u64::from(seconds) * 1000 * MS;
    while clock() < until {
        if let Err(e) = viewer.step() {
            println!("TRIAL ended by the host: {e:#}");
            return Ok(());
        }
        viewer.layers(&mut base, &mut movie, &mut s)?;
        if s.capture > last {
            if last == 0 {
                println!("TRIAL first picture after {} ms", (clock() - start) / MS);
            }
            last = s.capture;
            seen += 1;
        }
        if clock() - second > 1000 * MS {
            // One number for the whole picture, to tell a black one.
            let light = base.iter().step_by(997).map(|&v| u64::from(v)).sum::<u64>()
                / base.len().div_ceil(997) as u64;
            println!("TRIAL {seen} pictures a second, brightness {light}");
            (seen, second) = (0, clock());
        }
        std::thread::sleep(Duration::from_micros(300));
    }
    println!("TRIAL leaving");
    Ok(())
}
