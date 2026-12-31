use super::*;
pub(super) fn settings(width: u32, height: u32) -> Settings {
    Settings {
        width,
        height,
        scale: 1,
        mirror: 0,
        relay: 0,
        saved: [0; 8192],
        length: 0,
        pc_screen: 0,
        phone_session: 0,
    }
}

#[cfg(test)]
mod pairing_tests {
    use super::*;
    use std::thread;

    const CODE: &str = "12345678";

    #[test]
    fn live_rejects_immediate_retry_before_exchange() -> Result<()> {
        let mut host = Live::new(true);
        host.gate.ui.automatic = true;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        host.listener.set(listener);
        let mut s = settings(320, 240);
        use std::io::Write;
        for _ in 0..6 {
            drop(TcpStream::connect(&addr)?);
        }
        // A whole first message (P and 33 bytes) that isn't a real exchange.
        // Unknown first bytes never reach the exchange at all.
        let bad = [&b"P"[..], &[7; 33]].concat();
        TcpStream::connect(&addr)?.write_all(&bad)?;
        assert!(host.connect(&addr, CODE, "", "", &mut s).is_err());
        let mut retry = TcpStream::connect(&addr)?;
        retry.write_all(&bad)?;
        let error = host.connect(&addr, CODE, "", "", &mut s).unwrap_err();
        assert_eq!(error.to_string(), "pairing backoff");
        assert_eq!(host.gate.code, CODE);
        assert_eq!(s.length, 0);
        Ok(())
    }

    // Complete pinned DTLS and wait for the other side's Paired, but
    // deliberately end the session instead of replying with our own.
    fn withhold(live: &mut Live, s: &mut Settings) -> Result<()> {
        let start = Instant::now();
        while !live.timing.paired {
            ensure!(start.elapsed() < Duration::from_secs(5), "no Paired received");
            live.transport()?;
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(s.length, 0);
        assert_eq!(s.saved, [0; 8192]);
        live.control(Message::Leave)?;
        live.flush()
    }
    fn attempt(withhold_host: Option<bool>) -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let expected = std::sync::OnceLock::new();
        let run = |listener: Option<TcpListener>| -> Result<()> {
            let host = listener.is_some();
            let mut live = Live::new(host);
            if let Some(l) = listener {
                live.listener.set(l);
            }
            live.gate.ui.automatic = true;
            let mut s = settings(320, 240);
            if host {
                live.computer = std::ffi::CString::new("Office")?;
                expected.set(discovery_id(&mut live, &s)?).unwrap();
            }
            if withhold_host == Some(host) {
                live.open(&addr, CODE, "", "", &mut s)?;
                return withhold(&mut live, &mut s);
            }
            let result = live.connect(&addr, CODE, "", "", &mut s);
            if withhold_host.is_some() {
                assert_eq!(result.unwrap_err().to_string(), "peer ended session");
                assert_eq!(s.length, 0);
                assert_eq!(s.saved, [0; 8192]);
                assert!(live.link.is_none());
            } else {
                result?;
                let link = live.link.as_ref().unwrap();
                assert!(link.peer.ready() && live.timing.paired);
                assert!(s.length > 0);
                assert_eq!(&s.saved[..s.length], link.saved);
                assert_eq!(live.computer.to_str()?, "Office");
                let mut restored = Live::new(host);
                let id = discovery_id(&mut restored, &s)?;
                assert_eq!(Some(&id), expected.get());
                assert_eq!(id.len(), 32);
                if !host {
                    assert_eq!(id, crate::viewer::discovery(&s.saved[..s.length])?);
                }
            }
            Ok(())
        };
        thread::scope(|scope| {
            let server = scope.spawn(|| run(Some(listener)));
            let viewer = run(None);
            server.join().unwrap()?;
            viewer
        })
    }

    #[test]
    fn live_commits_only_after_mutual_confirmation() -> Result<()> {
        attempt(Some(false))?;
        attempt(Some(true))?;
        attempt(None)
    }

    #[test]
    fn interrupted_addition_preserves_existing_vault() -> Result<()> {
        let mut host = Live::new(true);
        let mut hs = settings(320, 240);
        host.gate.ui.automatic = true;
        for first in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let addr = listener.local_addr()?.to_string();
            host.listener.set(listener);
            let before = hs.credentials()?.to_vec();
            thread::scope(|scope| -> Result<()> {
                let other = scope.spawn(|| {
                    let mut v = Live::new(false);
                    let mut vs = settings(320, 240);
                    if first {
                        return v.connect(&addr, CODE, "", "", &mut vs);
                    }
                    v.open(&addr, CODE, "", "", &mut vs)?;
                    withhold(&mut v, &mut vs)
                });
                let result = host.connect(&addr, CODE, "", "", &mut hs);
                other.join().unwrap()?;
                if first {
                    result?;
                    live_close(&mut host);
                } else {
                    assert_eq!(result.unwrap_err().to_string(), "peer ended session");
                    assert_eq!(hs.credentials()?, before);
                    assert!(host.link.is_none());
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Pair `n` viewers with one host; returns its listener, address and
    /// vault, and each viewer's vault.
    fn pair_viewers(n: usize) -> Result<(TcpListener, String, Settings, Vec<Settings>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let mut host = Live::new(true);
        host.gate.ui.automatic = true;
        host.listener.set(listener);
        let mut hs = settings(320, 240);
        let mut paired = Vec::new();
        for _ in 0..n {
            let mut vs = settings(320, 240);
            thread::scope(|scope| -> Result<()> {
                let viewer = scope.spawn(|| Live::new(false).connect(&addr, CODE, "", "", &mut vs));
                host.connect(&addr, CODE, "", "", &mut hs)?;
                viewer.join().unwrap()?;
                live_close(&mut host);
                Ok(())
            })?;
            paired.push(vs);
        }
        Ok((host.listener.take().unwrap(), addr, hs, paired))
    }
    /// A host serves every session with one Live, and tells each viewer what it
    /// is. Until 2026-12-25 only the first after its start heard it, and the
    /// others' pages said "Not recorded for this session".
    #[test]
    fn every_session_hears_what_the_host_is() -> Result<()> {
        within(Duration::from_secs(40), every_session_hears_what_the_host_is_body)
    }
    fn every_session_hears_what_the_host_is_body() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let mut host = Live::new(true);
        host.listener.set(listener);
        let logs = tempfile::tempdir()?;
        for id in 1797900000000021..1797900000000024u64 {
            let over = AtomicBool::new(false);
            let events = logs.path().join(format!("{id}.viewer.events"));
            thread::scope(|scope| -> Result<()> {
                let viewer = scope.spawn(|| -> Result<()> {
                    let mut v = Live::new(false);
                    let done = v.connect(&addr, "", "", "", &mut vs[0]).and_then(|_| {
                        v.log_frames(logs.path(), id);
                        let until = Instant::now() + Duration::from_secs(5);
                        let heard = || std::fs::read_to_string(&events).is_ok_and(|e| e.contains("side=host"));
                        while Instant::now() < until && !heard() {
                            v.step()?;
                            thread::sleep(Duration::from_millis(1));
                        }
                        Ok(())
                    });
                    live_close(&mut v);
                    over.store(true, SeqCst);
                    done
                });
                host.connect(&addr, "", "", "", &mut hs)?;
                while !over.load(SeqCst) {
                    let _ = host.step(); // it ends when the viewer leaves
                    thread::sleep(Duration::from_millis(1));
                }
                live_close(&mut host);
                viewer.join().unwrap()
            })?;
            let events = std::fs::read_to_string(&events)?;
            let said = events.lines().filter(|l| l.starts_with("hardware,") && l.contains(",side=host,"));
            assert_eq!(said.count(), 1, "session {id}: {events}");
        }
        Ok(())
    }
    /// A key pressed while the host takes over a capture is handled before that
    /// capture is coded, not after: an encode takes milliseconds.
    #[test]
    fn a_key_goes_before_the_next_encode() -> Result<()> {
        use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
        // Asked for by the host, pressed by the viewer. u32::MAX ends it.
        static ASKED: AtomicU32 = AtomicU32::new(0);
        static PRESSED: AtomicU32 = AtomicU32::new(0);
        struct Host {
            live: *mut Live,
            until: Instant,
            pixels: Vec<u8>,
            next: Instant,
            /// Pictures coded when the key was asked for.
            coded: u32,
            keys: u32,
            late: u32,
        }
        extern "C" fn running(p: *mut std::ffi::c_void) -> bool {
            let h = unsafe { &*p.cast::<Host>() };
            Instant::now() < h.until && h.keys < 40
        }
        extern "C" fn ready(_: *mut std::ffi::c_void) -> bool {
            true
        }
        extern "C" fn inject(p: *mut std::ffi::c_void, a: Action) -> bool {
            let h = unsafe { &mut *p.cast::<Host>() };
            if a.kind == 4 {
                h.keys += 1;
                h.late += u32::from(unsafe { &*h.live }.tx.generation() != h.coded);
            }
            true
        }
        extern "C" fn service(p: *mut std::ffi::c_void, _: u64, _: u64) -> i32 {
            let h = unsafe { &mut *p.cast::<Host>() };
            let l = unsafe { &mut *h.live };
            if Instant::now() >= h.next && h.keys == ASKED.load(SeqCst) {
                h.next = Instant::now() + Duration::from_millis(30);
                h.pixels[..4000].iter_mut().for_each(|x| *x = x.wrapping_add(90));
                l.frame(&h.pixels, l.w as usize * 4, clock(), 0, None).unwrap();
                h.coded = l.tx.generation();
                let n = ASKED.fetch_add(1, SeqCst) + 1;
                while PRESSED.load(SeqCst) < n && Instant::now() < h.until {
                    thread::sleep(Duration::from_micros(100));
                }
                // Its packets are on their way. A Mac's hand-over takes 3 ms.
                thread::sleep(Duration::from_millis(3));
            }
            150
        }
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        thread::scope(|scope| {
            let viewer = scope.spawn(|| -> Result<()> {
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut vs[0])?;
                let pixels = v.w as usize * v.h as usize * 4;
                let (mut base, mut movie) = (vec![0; pixels], vec![0; pixels]);
                while ASKED.load(SeqCst) != u32::MAX && v.step().is_ok() {
                    v.layers(&mut base, &mut movie, &mut Sample::default())?;
                    if PRESSED.load(SeqCst) < ASKED.load(SeqCst) {
                        // Not the same letter soon again: that waits for the first to go up.
                        let key = 97 + PRESSED.load(SeqCst) as u16 % 8;
                        let mut key = Action { kind: 4, key, ..Default::default() };
                        assert_eq!(live_input(&mut v, &mut key), 1);
                        PRESSED.fetch_add(1, SeqCst);
                    }
                    thread::sleep(Duration::from_micros(100));
                }
                Ok(())
            });
            let mut host = Live::new(true);
            host.adapter = crate::caps::Adapter { inject: Some(inject), ..Default::default() };
            host.listener.set(listener);
            host.connect(&addr, "", "", "", &mut hs)?;
            let now = Instant::now();
            let mut h = Host {
                live: &mut host,
                until: now + Duration::from_secs(8),
                pixels: vec![0; hs.width as usize * hs.height as usize * 4],
                next: now + Duration::from_millis(300),
                coded: 0,
                keys: 0,
                late: 0,
            };
            unsafe {
                crate::host::live_host_run(h.live, (&raw mut h).cast(), running, ready, service)
            };
            ASKED.store(u32::MAX, SeqCst);
            viewer.join().unwrap()?;
            live_close(&mut host);
            assert_eq!((h.keys, h.late), (40, 0), "keys handled, and after an encode");
            Ok(())
        })
    }
    /// Encoding holds up the thread that hands packets to the pacer. So all of a
    /// picture that the pacer may hold has to be there before the host looks for
    /// the next one, or that can't be coded while this one is on its way.
    #[test]
    fn a_picture_is_handed_over_before_the_next_is_looked_for() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        struct Host {
            live: *mut Live,
            until: Instant,
            pixels: Vec<u8>,
            seed: u32,
            sent: u64,
            most: u64,
        }
        extern "C" fn running(p: *mut std::ffi::c_void) -> bool {
            let h = unsafe { &*p.cast::<Host>() };
            Instant::now() < h.until && h.most < 12
        }
        extern "C" fn ready(_: *mut std::ffi::c_void) -> bool {
            true
        }
        extern "C" fn service(p: *mut std::ffi::c_void, _: u64, _: u64) -> i32 {
            let h = unsafe { &mut *p.cast::<Host>() };
            let l = unsafe { &mut *h.live };
            if l.timing.pacer.is_none() {
                let socket = l.link.as_ref().unwrap().media.sender().unwrap();
                l.timing.pacer = Some(crate::pacer::Pacer::start(socket).unwrap());
            }
            let sent = l.timing.sent as u64;
            h.most = h.most.max(sent - h.sent);
            h.sent = sent;
            // Noise, so that a picture is many packets.
            if l.encoded == l.latest.id {
                for x in &mut h.pixels {
                    h.seed = h.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    *x = (h.seed >> 24) as u8;
                }
                l.frame(&h.pixels, l.w as usize * 4, clock(), 0, None).unwrap();
            }
            150
        }
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let done = AtomicBool::new(false);
        thread::scope(|scope| {
            let viewer = scope.spawn(|| -> Result<()> {
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut vs[0])?;
                while !done.load(SeqCst) && v.step().is_ok() {
                    thread::sleep(Duration::from_micros(200));
                }
                Ok(())
            });
            let mut host = Live::new(true);
            host.listener.set(listener);
            host.connect(&addr, "", "", "", &mut hs)?;
            let mut h = Host {
                live: &mut host,
                until: Instant::now() + Duration::from_secs(8),
                pixels: vec![0; hs.width as usize * hs.height as usize * 4],
                seed: 1,
                sent: 0,
                most: 0,
            };
            unsafe {
                crate::host::live_host_run(h.live, (&raw mut h).cast(), running, ready, service);
            }
            done.store(true, SeqCst);
            viewer.join().unwrap()?;
            live_close(&mut host);
            ensure!(h.most >= 12, "at most {} packets between two looks", h.most);
            Ok(())
        })
    }
    /// Keys and clicks go in while a picture is coded, in the order sent. The
    /// encoder here takes 30 ms a picture, as a Mac's did for 3456x2168; the
    /// keys come at random moments. LAMINAR_ENCODE_INLINE=1 shows the old way.
    #[test]
    fn keys_go_in_while_a_picture_is_coded() -> Result<()> {
        keys_during_encodes(None, 8, true)
    }
    /// A viewer that sends controller states nobody agreed on: they reach the
    /// sender, and never while the encoder has it.
    #[test]
    fn a_controller_nobody_agreed_on_waits_for_the_picture() -> Result<()> {
        keys_during_encodes(None, 8, false)
    }
    /// The same for a game that holds the pointer: every step counts, and at each
    /// key exactly those made before it have gone in.
    #[test]
    fn steps_go_in_while_a_picture_is_coded() -> Result<()> {
        keys_during_encodes(None, 1, true)
    }
    /// The same with the computer's own encoder at 3456x2168, as a Mac host
    /// codes the MacBook's screen (macOS only; it takes a minute):
    /// cargo test -p laminar-live --lib -- --ignored keys_go_in_beside_a_real --nocapture
    #[test]
    #[ignore]
    #[cfg(target_os = "macos")]
    fn keys_go_in_beside_a_real_encoder() -> Result<()> {
        keys_during_encodes(Some((3456, 2168)), 8, true)
    }
    fn keys_during_encodes(size: Option<(u32, u32)>, mouse: i32, agreed: bool) -> Result<()> {
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
        const KEYS: usize = 200;
        // Each run its own: the two tests may run at once.
        let pressed: Vec<AtomicU64> = (0..KEYS).map(|_| AtomicU64::new(0)).collect();
        let place: Vec<AtomicU64> = (0..KEYS).map(|_| AtomicU64::new(u64::MAX)).collect();
        let done = AtomicBool::new(false);
        let pictures = std::sync::Arc::new(AtomicU32::new(0));
        struct Slow(std::sync::Arc<AtomicU32>);
        impl laminar_laminar::SurfaceEncoder for Slow {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: laminar_laminar::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> laminar_laminar::api::Result<(Vec<u8>, u8)> {
                thread::sleep(Duration::from_millis(30));
                self.0.fetch_add(1, SeqCst);
                Ok((Vec::new(), 0))
            }
        }
        struct Host {
            live: *mut Live,
            until: Instant,
            pixels: Vec<u8>,
            seed: u32,
            /// (kind, key) as injected, the delay of each key and how many came
            /// in during an encode.
            order: Mutex<Vec<(i32, u16)>>,
            delays: Vec<u64>,
            waits: Vec<u64>,
            during: u32,
            moves: u32,
            moves_during: u32,
            /// A press or click came before the position sent ahead of it.
            overtook: bool,
            at: i32,
            /// Controller states that came in, and those during an encode.
            pads: u32,
            pads_during: u32,
            /// Where the mouse was when the viewer pressed each key.
            place: *const AtomicU64,
            frames: u32,
            pressed: *const AtomicU64,
        }
        extern "C" fn running(p: *mut std::ffi::c_void) -> bool {
            let h = unsafe { &*p.cast::<Host>() };
            Instant::now() < h.until && h.delays.len() < KEYS
        }
        extern "C" fn ready(_: *mut std::ffi::c_void) -> bool {
            true
        }
        extern "C" fn inject(p: *mut std::ffi::c_void, a: Action) -> bool {
            let h = unsafe { &mut *p.cast::<Host>() };
            if matches!(a.kind, 4 | 6 | 7) {
                h.order.lock().unwrap().push((a.kind, a.key));
            }
            if matches!(a.kind, 1 | 8) {
                h.moves += 1;
                h.moves_during += u32::from(laminar_laminar::beside::coding());
                h.at = if a.kind == 1 { h.at + a.x } else { a.x };
            }
            if a.kind == 4 {
                h.overtook |= h.at as u64 != unsafe { &*h.place.add(a.key as usize) }.load(SeqCst);
                let pressed = unsafe { &*h.pressed.add(a.key as usize) };
                h.delays.push(clock() - pressed.load(SeqCst));
                h.waits.push(unsafe { &*h.live }.timing.key_waited);
                h.during += u32::from(laminar_laminar::beside::coding());
            }
            true
        }
        extern "C" fn controller(p: *mut std::ffi::c_void, _: crate::game::Pad) {
            let h = unsafe { &mut *p.cast::<Host>() };
            h.pads += 1;
            h.pads_during += u32::from(laminar_laminar::beside::coding());
        }
        extern "C" fn service(p: *mut std::ffi::c_void, _: u64, _: u64) -> i32 {
            let h = unsafe { &mut *p.cast::<Host>() };
            let l = unsafe { &mut *h.live };
            // A whole new picture each time: the encoder always has work. A
            // window into twice as much noise, moved each time.
            if l.encoded == l.latest.id {
                let n = l.w as usize * l.h as usize * 4;
                h.seed = h.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let at = (h.seed as usize % n) & !3;
                l.frame(&h.pixels[at..at + n], l.w as usize * 4, clock(), 0, None).unwrap();
                h.frames += 1;
            }
            150
        }
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        if let Some((w, h)) = size {
            (hs.width, hs.height, vs[0].width, vs[0].height) = (w, h, w, h);
        }
        thread::scope(|scope| {
            let viewer = scope.spawn(|| -> Result<Vec<(i32, u16)>> {
                extern "C" fn source(_: *mut std::ffi::c_void, _: *mut Live) {}
                let mut v = Live::new(false);
                v.adapter.poll = Some(source);
                v.connect(&addr, "", "", "", &mut vs[0])?;
                let (mut sent, mut seed, mut next) = (Vec::new(), 99u32, Instant::now() + Duration::from_millis(500));
                let mut key = 0;
                let (mut at, mut stepped) = (0, Instant::now());
                let mut step = |v: &mut Live| {
                    at += 1;
                    let x = if mouse == 1 { 1 } else { at };
                    ensure!(live_input(v, &mut Action { kind: mouse, x, ..Default::default() }) == 1);
                    Ok(at as u64)
                };
                let pixels = v.w as usize * v.h as usize * 4;
                let (mut base, mut movie) = (vec![0; pixels], vec![0; pixels]);
                while !done.load(SeqCst) && v.step().is_ok() {
                    v.layers(&mut base, &mut movie, &mut Sample::default())?;
                    // The mouse moves all the time between two keys.
                    if key > 0 && key < KEYS && stepped.elapsed() > Duration::from_millis(1) {
                        stepped = Instant::now();
                        // The stick moves with it.
                        let place = step(&mut v)?;
                        let lx = (place % 30_000) as i16;
                        if !agreed {
                            for tag in [crate::game::TAG, crate::game::FULL] {
                                v.send_packet(&[tag, &[7; 32]].concat(), clock(), false)?;
                            }
                        }
                        ensure!(crate::game::live_pad(&mut v, &mut crate::game::Pad { caps: 1, lx, ..Default::default() }) >= 0);
                    }
                    if key < KEYS && Instant::now() >= next {
                        place[key].store(step(&mut v)?, SeqCst);
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        next = Instant::now() + Duration::from_micros(5_000 + u64::from(seed >> 16) % 40_000);
                        // A key, and every third time a click right after it.
                        pressed[key].store(clock(), SeqCst);
                        let mut a = Action { kind: 4, key: key as u16, ..Default::default() };
                        ensure!(live_input(&mut v, &mut a) == 1);
                        sent.push((4, key as u16));
                        if key % 3 == 0 {
                            for kind in [6, 7] {
                                let mut a = Action { kind, x: 10, y: 10, ..Default::default() };
                                ensure!(live_input(&mut v, &mut a) == 1);
                                sent.push((kind, 0));
                            }
                        }
                        key += 1;
                    }
                    thread::sleep(Duration::from_micros(100));
                }
                Ok(sent)
            });
            let mut host = Live::new(true);
            host.adapter =
                crate::caps::Adapter { inject: Some(inject), controller: agreed.then_some(controller as _), ..Default::default() };
            host.listener.set(listener);
            host.connect(&addr, "", "", "", &mut hs)?;
            if size.is_none() {
                host.tx.surface_encoder(Box::new(Slow(pictures.clone())), false);
            }
            // Noise for the test encoder; for a real one a picture that codes
            // like a busy screen, not like noise, which no link carries.
            let mut seed = 1u32;
            let pixels = (0..hs.width as usize * hs.height as usize * 8)
                .map(|i| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let (x, y) = ((i / 4) % 997, i / 4 / 997);
                    if size.is_some() { ((x / 3 + y / 7) ^ (y / 40)) as u8 & 0xf0 } else { (seed >> 24) as u8 }
                })
                .collect();
            let start = Instant::now();
            let mut h = Host {
                live: &mut host,
                until: Instant::now() + Duration::from_secs(if size.is_some() { 90 } else { 20 }),
                pixels,
                frames: 0,
                pressed: pressed.as_ptr(),
                seed: 1,
                order: Mutex::new(Vec::new()),
                delays: Vec::new(),
                waits: Vec::new(),
                during: 0,
                moves: 0,
                moves_during: 0,
                overtook: false,
                pads: 0,
                pads_during: 0,
                at: 0,
                place: place.as_ptr(),
            };
            unsafe {
                crate::host::live_host_run(h.live, (&raw mut h).cast(), running, ready, service);
            }
            done.store(true, SeqCst);
            let sent = viewer.join().unwrap()?;
            live_close(&mut host);
            let mut d = h.delays.clone();
            d.sort_unstable();
            let ms = |i: usize| d.get(i).map_or(f64::NAN, |&v| v as f64 / 1e6);
            let mut w = h.waits.clone();
            w.sort_unstable();
            let wms = |i: usize| w.get(i).map_or(f64::NAN, |&v| v as f64 / 1e6);
            eprintln!(
                "on the host, arrival to injection p50 {:.1} p95 {:.1} max {:.1} ms",
                wms(w.len() / 2), wms(w.len() * 95 / 100), wms(w.len().saturating_sub(1))
            );
            let coded = if size.is_some() { host.tx.generation() } else { pictures.load(SeqCst) };
            eprintln!(
                "keys {} (in during an encode {}), press to injection p50 {:.1} p95 {:.1} max {:.1} ms; \
                 {coded} pictures, {:.1} a second",
                d.len(), h.during, ms(d.len() / 2), ms(d.len() * 95 / 100), ms(d.len().saturating_sub(1)),
                f64::from(coded) / start.elapsed().as_secs_f64()
            );
            eprintln!("positions {} (in during an encode {})", h.moves, h.moves_during);
            eprintln!("controller states {} (in during an encode {})", h.pads, h.pads_during);
            ensure!(!h.overtook, "at a key the mouse wasn't where it was when the key was pressed");
            ensure!(d.len() == KEYS, "only {} keys arrived", d.len());
            ensure!(coded >= 20, "only {coded} pictures coded");
            let order = h.order.into_inner().unwrap();
            ensure!(order == sent[..order.len()], "out of order: {order:?}");
            if std::env::var_os("LAMINAR_ENCODE_INLINE").is_none() {
                ensure!(h.during > 0, "no key went in during an encode");
                // Each key brings one along; more than that came by themselves.
                ensure!(h.moves_during as usize > KEYS, "positions waited for the encoder: {}", h.moves_during);
                ensure!(agreed == (h.pads > 0), "{} controller states", h.pads);
                ensure!(!agreed || h.pads_during > h.pads / 2, "controller states waited for the encoder: {}", h.pads_during);
                // From arrival on: the way here also takes the viewer's thread, which
                // a busy computer holds up whatever the encoder does.
                ensure!(wms(w.len() * 95 / 100) < 10., "keys waited for the encoder");
            }
            Ok(())
        })
    }
    /// A film's pictures come without a sum. Once it stands still, the last picture's
    /// arrives, and the viewer knows it for exact (macOS only, for its codec).
    #[test]
    #[cfg(target_os = "macos")]
    fn a_picture_that_stays_after_a_film_is_known_for_exact() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let (w, h) = (640usize, 480usize);
        for s in [&mut hs, &mut vs[0]] {
            (s.width, s.height) = (w as u32, h as u32);
        }
        // Two places in turn, as a host that lends its pictures has them.
        let mut places = [vec![0u8; w * h * 4], vec![0u8; w * h * 4]];
        let mut last = Vec::new();
        let done = AtomicBool::new(false);
        thread::scope(|scope| {
            let viewer = scope.spawn(|| -> Result<Option<Vec<u8>>> {
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut vs[0])?;
                let (mut base, mut movie) = (vec![0; w * h * 4], vec![0; w * h * 4]);
                let mut s = Sample::default();
                let end = Instant::now() + Duration::from_secs(20);
                while Instant::now() < end && v.step().is_ok() {
                    if v.layers(&mut base, &mut movie, &mut s)? > 0 && s.id >= 90 && s.exact == 1 {
                        done.store(true, SeqCst);
                        return Ok(Some(base));
                    }
                    thread::sleep(Duration::from_micros(200));
                }
                done.store(true, SeqCst);
                Ok(None)
            });
            let mut host = Live::new(true);
            host.listener.set(listener);
            host.connect(&addr, "", "", "", &mut hs)?;
            let (mut n, mut next, mut unknown) = (0usize, clock(), 0);
            while !done.load(SeqCst) {
                if host.step()? > 0 && n < 90 && clock() >= next {
                    let place = &mut places[n % 2];
                    for (i, p) in place.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let (x, y) = (i % w + 5 * n, i / w + 3 * n);
                        *p = [if x / 40 % 2 == 0 { 30 } else { 200 }, if y / 32 % 2 == 0 { 60 } else { 220 }, 90, 255];
                    }
                    last.clone_from(place);
                    let place: *const [u8] = &raw const **place;
                    // SAFETY: the place is written again only after the picture that follows.
                    unsafe {
                        host.tx.lend_next();
                        host.frame(&*place, w * 4, clock(), 0, None)?;
                    }
                    host.tx.lent();
                    unknown += usize::from(host.latest.crc == 0);
                    (n, next) = (n + 1, next + 16_666_667);
                }
                thread::sleep(Duration::from_micros(200));
            }
            let seen = viewer.join().unwrap()?;
            live_close(&mut host);
            ensure!(unknown > 40, "only {unknown} pictures of the film without a sum");
            ensure!(seen.is_some_and(|p| p == last), "the last picture is not known for exact");
            Ok(())
        })
    }
    /// A Leave that comes while a picture is coded waits for it, then ends the
    /// session as a Leave: nothing of it is lost or handled with the sender away.
    #[test]
    fn a_leave_during_an_encode_ends_the_session() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        // Each side waits for the other, so no load decides who is first: the viewer
        // asks for an encode that lasts, sees it begin, and leaves; then it ends.
        static WANTED: AtomicBool = AtomicBool::new(false);
        static CODING: AtomicBool = AtomicBool::new(false);
        static LEFT: AtomicBool = AtomicBool::new(false);
        struct Slow;
        impl laminar_laminar::SurfaceEncoder for Slow {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                _: laminar_laminar::VideoSettings,
                _: &[u8],
                _: usize,
            ) -> laminar_laminar::api::Result<(Vec<u8>, u8)> {
                if WANTED.load(SeqCst) {
                    CODING.store(true, SeqCst);
                    let begun = Instant::now();
                    while !LEFT.load(SeqCst) && begun.elapsed() < Duration::from_secs(5) {
                        thread::sleep(Duration::from_millis(1));
                    }
                }
                thread::sleep(Duration::from_millis(40));
                Ok((Vec::new(), 0))
            }
        }
        struct Host {
            live: *mut Live,
            until: Instant,
            pixels: Vec<u8>,
            seed: u32,
        }
        extern "C" fn running(p: *mut std::ffi::c_void) -> bool {
            Instant::now() < unsafe { &*p.cast::<Host>() }.until
        }
        extern "C" fn ready(_: *mut std::ffi::c_void) -> bool {
            true
        }
        extern "C" fn inject(_: *mut std::ffi::c_void, _: Action) -> bool {
            true
        }
        extern "C" fn service(p: *mut std::ffi::c_void, _: u64, _: u64) -> i32 {
            let h = unsafe { &mut *p.cast::<Host>() };
            let l = unsafe { &mut *h.live };
            if l.encoded == l.latest.id {
                for x in &mut h.pixels {
                    h.seed = h.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    *x = (h.seed >> 24) as u8;
                }
                l.frame(&h.pixels, l.w as usize * 4, clock(), 0, None).unwrap();
            }
            150
        }
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        thread::scope(|scope| {
            let viewer = scope.spawn(|| -> Result<Instant> {
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut vs[0])?;
                let start = Instant::now();
                // Into the middle of an encode, after a few pictures.
                while v.step().is_ok() && !CODING.load(SeqCst) {
                    WANTED.store(start.elapsed() > Duration::from_millis(600), SeqCst);
                    thread::sleep(Duration::from_micros(200));
                }
                ensure!(CODING.load(SeqCst), "the session ended before the encode");
                let left = Instant::now();
                v.control(Message::Leave)?;
                v.flush()?;
                LEFT.store(true, SeqCst);
                live_close(&mut v);
                Ok(left)
            });
            let mut host = Live::new(true);
            host.adapter = crate::caps::Adapter { inject: Some(inject), ..Default::default() };
            host.listener.set(listener);
            host.connect(&addr, "", "", "", &mut hs)?;
            host.tx.surface_encoder(Box::new(Slow), false);
            let mut h = Host {
                live: &mut host,
                until: Instant::now() + Duration::from_secs(10),
                pixels: vec![0; hs.width as usize * hs.height as usize * 4],
                seed: 1,
            };
            unsafe {
                crate::host::live_host_run(h.live, (&raw mut h).cast(), running, ready, service);
            }
            let ended = Instant::now();
            let left = viewer.join().unwrap()?;
            ensure!(host.left == 1, "ended as {} instead of a Leave", host.left);
            ensure!(ended.duration_since(left) < Duration::from_secs(2), "the Leave took {:?}", ended - left);
            live_close(&mut host);
            Ok(())
        })
    }
    /// A mouse that never stops brings an input with every capture. Pictures must
    /// still be coded when taking over a capture outlasts the time between two.
    #[test]
    fn a_moving_mouse_never_holds_back_the_picture() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        struct Host {
            live: *mut Live,
            until: Instant,
            pixels: Vec<u8>,
            moves: u32,
            taken: u32,
        }
        extern "C" fn running(p: *mut std::ffi::c_void) -> bool {
            Instant::now() < unsafe { &*p.cast::<Host>() }.until
        }
        extern "C" fn ready(_: *mut std::ffi::c_void) -> bool {
            true
        }
        extern "C" fn inject(p: *mut std::ffi::c_void, _: Action) -> bool {
            unsafe { &mut *p.cast::<Host>() }.moves += 1;
            true
        }
        // The next capture is always waiting already, as at 120 Hz.
        extern "C" fn service(p: *mut std::ffi::c_void, _: u64, _: u64) -> i32 {
            let h = unsafe { &mut *p.cast::<Host>() };
            let l = unsafe { &mut *h.live };
            thread::sleep(Duration::from_millis(9));
            h.taken += 1;
            h.pixels[..4000].iter_mut().for_each(|x| *x = x.wrapping_add(90));
            l.frame(&h.pixels, l.w as usize * 4, clock(), 0, None).unwrap();
            150
        }
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let done = AtomicBool::new(false);
        thread::scope(|scope| {
            let viewer = scope.spawn(|| -> Result<()> {
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut vs[0])?;
                let pixels = v.w as usize * v.h as usize * 4;
                let (mut base, mut movie) = (vec![0; pixels], vec![0; pixels]);
                while !done.load(SeqCst) && v.step().is_ok() {
                    v.layers(&mut base, &mut movie, &mut Sample::default())?;
                    live_input(&mut v, &mut Action { kind: 1, x: 1, ..Default::default() });
                    thread::sleep(Duration::from_millis(1));
                }
                Ok(())
            });
            let mut host = Live::new(true);
            host.adapter = crate::caps::Adapter { inject: Some(inject), ..Default::default() };
            host.listener.set(listener);
            host.connect(&addr, "", "", "", &mut hs)?;
            let mut h = Host {
                live: &mut host,
                until: Instant::now() + Duration::from_secs(2),
                pixels: vec![0; hs.width as usize * hs.height as usize * 4],
                moves: 0,
                taken: 0,
            };
            unsafe {
                crate::host::live_host_run(h.live, (&raw mut h).cast(), running, ready, service);
            }
            done.store(true, SeqCst);
            let coded = host.tx.generation();
            viewer.join().unwrap()?;
            live_close(&mut host);
            ensure!(h.moves > 100 && coded >= 10, "{} moves, {coded} pictures of {}", h.moves, h.taken);
            Ok(())
        })
    }

    /// A TCP connection to `to` from the loopback address `from`, which
    /// Linux has for all of 127/8 and macOS only as 127.0.0.1: None there.
    #[cfg(unix)]
    fn connect_from(from: std::net::Ipv4Addr, to: std::net::SocketAddr) -> Option<TcpStream> {
        use std::os::fd::FromRawFd;
        let std::net::SocketAddr::V4(to) = to else { return None };
        let sockaddr = |a: std::net::SocketAddrV4| {
            let mut s: libc::sockaddr_in = unsafe { std::mem::zeroed() };
            s.sin_family = libc::AF_INET as _;
            s.sin_port = a.port().to_be();
            s.sin_addr.s_addr = u32::from(*a.ip()).to_be();
            s
        };
        let (src, dst) = (sockaddr(std::net::SocketAddrV4::new(from, 0)), sockaddr(to));
        let size = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
        unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
            if fd < 0 {
                return None;
            }
            let s = TcpStream::from_raw_fd(fd);
            (libc::bind(fd, &src as *const _ as *const libc::sockaddr, size) == 0
                && libc::connect(fd, &dst as *const _ as *const libc::sockaddr, size) == 0)
                .then_some(s)
        }
    }
    /// What this thread has done, and how long it has been blocked. Neither
    /// counts the time it stood ready with no processor free, so a busy
    /// computer can't make a step look slow. Only Linux tells the blocked
    /// time apart; elsewhere it is zero.
    #[cfg(unix)]
    fn own_time() -> (Duration, Duration) {
        let clock = |id| {
            let mut t: libc::timespec = unsafe { std::mem::zeroed() };
            unsafe { libc::clock_gettime(id, &mut t) };
            Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
        };
        let ran = clock(libc::CLOCK_THREAD_CPUTIME_ID);
        if !cfg!(target_os = "linux") {
            return (ran, Duration::ZERO);
        }
        let stat = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
        let ready = stat.split(' ').nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);
        let wall = clock(libc::CLOCK_MONOTONIC);
        (ran, wall.saturating_sub(ran + Duration::from_nanos(ready)))
    }
    #[cfg(not(unix))]
    fn own_time() -> (Duration, Duration) {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        (START.get_or_init(Instant::now).elapsed(), Duration::ZERO)
    }
    /// Host side of one session, consent kept fresh as pongs would: how it
    /// ended (or "held" after `hold`), and its longest transport() call: the
    /// most work one did, or the third longest one was blocked if that is
    /// more. On a crowded computer a step or two can block behind a thread
    /// that has no processor; a fault of ours blocks every step that takes
    /// dials. A step that waits for a dial panics (pair::receive).
    /// A session test that hangs fails after `limit` instead of holding
    /// the run: its threads are left behind and die with the process.
    fn within(limit: Duration, body: fn() -> Result<()>) -> Result<()> {
        let (done, result) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let outcome = std::panic::catch_unwind(body);
            let _ = done.send(outcome);
        });
        match result.recv_timeout(limit) {
            Ok(Ok(r)) => r,
            Ok(Err(panic)) => std::panic::resume_unwind(panic),
            Err(_) => anyhow::bail!("hung for {limit:?}"),
        }
    }
    fn host_session(
        host: &mut Live,
        addr: &str,
        hs: &mut Settings,
        hold: Duration,
    ) -> Result<(String, Duration)> {
        host_session_with(host, addr, hs, hold, |host, _| host.consent = clock())
    }
    /// The same, with `tick` run before every transport() call instead of
    /// the fresh consent.
    fn host_session_with(
        host: &mut Live,
        addr: &str,
        hs: &mut Settings,
        hold: Duration,
        mut tick: impl FnMut(&mut Live, Duration),
    ) -> Result<(String, Duration)> {
        host.connect(addr, "", "", "", hs)?;
        let (start, mut worked, mut blocked) = (Instant::now(), Duration::ZERO, [Duration::ZERO; 3]);
        loop {
            let longest = worked.max(blocked[0]);
            if start.elapsed() > hold {
                live_close(host);
                return Ok(("held".into(), longest));
            }
            tick(host, start.elapsed());
            let t = own_time();
            pair::STEPPING.set(true);
            let step = host.transport();
            pair::STEPPING.set(false);
            let now = own_time();
            worked = worked.max(now.0.saturating_sub(t.0));
            blocked[0] = blocked[0].max(now.1.saturating_sub(t.1));
            blocked.sort();
            if let Err(e) = step {
                live_close(host);
                return Ok((e.to_string(), longest));
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
    /// Viewer side: connect, then report how the session ended or "held".
    fn viewer_session(
        addr: &str,
        s: &mut Settings,
        takeover: bool,
        hold: Duration,
    ) -> Result<String> {
        let mut v = Live::new(false);
        v.takeover = takeover;
        v.connect(addr, "", "", "", s)?;
        let start = Instant::now();
        while start.elapsed() < hold {
            if let Err(e) = v.transport() {
                live_close(&mut v);
                return Ok(e.to_string());
            }
            thread::sleep(Duration::from_millis(2));
        }
        live_close(&mut v);
        Ok("held".into())
    }

    // The host's confirmation and its goodbye can arrive together, when the
    // viewer's computer is busy. The pairing holds all the same.
    #[test]
    fn a_host_that_leaves_right_after_pairing_has_paired() -> Result<()> {
        within(Duration::from_secs(20), || {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let addr = listener.local_addr()?.to_string();
            let (mut hs, mut vs) = (settings(320, 240), settings(320, 240));
            thread::scope(|scope| -> Result<()> {
                let to = addr.clone();
                let host = scope.spawn(move || -> Result<()> {
                    let mut host = Live::new(true);
                    host.gate.ui.automatic = true;
                    host.listener.set(listener);
                    host.connect(&to, CODE, "", "", &mut hs)?;
                    live_close(&mut host);
                    Ok(())
                });
                let mut v = Live::new(false);
                v.open(&addr, CODE, "", "", &mut vs)?;
                while !v.ready() {
                    v.transport()?;
                    thread::sleep(Duration::from_millis(1));
                }
                v.control(Message::Paired)?;
                v.flush()?;
                v.timing.confirmed = true;
                thread::sleep(Duration::from_millis(100));
                v.confirm_transport(true, false)?;
                host.join().unwrap()
            })
        })
    }

    // Another device takes the session: the first viewer has nobody to
    // confirm its close to, so it closes at once.
    #[test]
    fn a_viewer_taken_over_closes_at_once() -> Result<()> {
        within(Duration::from_secs(60), a_viewer_taken_over_closes_at_once_body)
    }
    fn a_viewer_taken_over_closes_at_once_body() -> Result<()> {
        for _ in 0..3 {
            let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
            let (mut a, mut b) = (vs.remove(0), vs.remove(0));
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| -> Result<()> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    host_session(&mut host, &addr, &mut hs, Duration::from_secs(10))?;
                    host_session(&mut host, &addr, &mut hs, Duration::from_secs(4))?;
                    Ok(())
                });
                let first = scope.spawn(|| -> Result<(String, Duration)> {
                    let mut v = Live::new(false);
                    v.connect(&addr, "", "", "", &mut a)?;
                    let end = loop {
                        if let Err(e) = v.transport() {
                            break e.to_string();
                        }
                        thread::sleep(Duration::from_millis(2));
                    };
                    let t = Instant::now();
                    live_close(&mut v);
                    Ok((end, t.elapsed()))
                });
                thread::sleep(Duration::from_millis(500));
                let mut w = Live::new(false);
                w.takeover = true;
                w.connect(&addr, "", "", "", &mut b)?;
                let (end, took) = first.join().unwrap()?;
                // Waiting for a host to confirm takes 2 s.
                ensure!(end == pair::TAKEN_OVER && took < Duration::from_secs(1), "{end:?}, close took {took:?}");
                live_close(&mut w);
                host.join().unwrap()
            })?;
        }
        Ok(())
    }
    // One end from before confirmed_end: the viewer closes at once and the
    // host still ends on Leave.
    #[test]
    fn an_older_host_or_viewer_still_ends_at_once() -> Result<()> {
        for (old_host, old_viewer) in [(false, false), (true, false), (false, true)] {
            let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
            let mut a = vs.remove(0);
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| -> Result<(String, Duration)> {
                    crate::caps::NO_REPEAT.set(old_host);
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    let t = Instant::now();
                    let (end, _) = host_session(&mut host, &addr, &mut hs, Duration::from_secs(10))?;
                    Ok((end, t.elapsed()))
                });
                crate::caps::NO_REPEAT.set(old_viewer);
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut a)?;
                let t = Instant::now();
                while t.elapsed() < Duration::from_millis(500) {
                    v.transport()?;
                    thread::sleep(Duration::from_millis(2));
                }
                let t = Instant::now();
                live_close(&mut v);
                let took = t.elapsed();
                crate::caps::NO_REPEAT.set(false);
                let (end, held) = host.join().unwrap()?;
                ensure!(
                    end == "peer ended session" && took < Duration::from_millis(500) && held < Duration::from_secs(3),
                    "old host {old_host}, old viewer {old_viewer}: {end}, close {took:?}, host {held:?}"
                );
                Ok(())
            })?;
        }
        Ok(())
    }
    // A host from before takeover closes a 'T' dial unanswered: the viewer
    // dials once more the ordinary way and connects. A host that closes
    // every dial costs exactly those two dials, then an error.
    #[test]
    fn takeover_dial_falls_back_on_an_older_host() -> Result<()> {
        within(Duration::from_secs(30), takeover_dial_falls_back_on_an_older_host_body)
    }
    fn takeover_dial_falls_back_on_an_older_host_body() -> Result<()> {
        use std::io::Read;
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        thread::scope(|scope| -> Result<()> {
            let (addr2, hs) = (addr.clone(), &mut hs);
            let old = scope.spawn(move || -> Result<()> {
                let addr = addr2;
                listener.set_nonblocking(false)?;
                // A late second dial (a starved first one, see session::dial)
                // closes without a byte: skip it, as a host does.
                let mut tag = [0];
                loop {
                    let mut dial = listener.accept()?.0;
                    if dial.read_exact(&mut tag).is_ok() {
                        break;
                    }
                }
                assert_eq!(&tag, b"T");
                let mut host = Live::new(true);
                host.listener.set(listener);
                host.connect(&addr, "", "", "", hs)?;
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(1500) && host.transport().is_ok() {
                    thread::sleep(Duration::from_millis(2));
                }
                live_close(&mut host);
                Ok(())
            });
            let mut v = Live::new(false);
            v.takeover = true;
            v.connect(&addr, "", "", "", &mut vs[0]).context("fallback connect")?;
            assert!(v.takeover);
            live_close(&mut v);
            old.join().unwrap().context("old host")
        })?;
        let refusing = TcpListener::bind("127.0.0.1:0")?;
        let addr = refusing.local_addr()?.to_string();
        refusing.set_nonblocking(true)?;
        let dials = std::sync::atomic::AtomicUsize::new(0);
        let done = std::sync::atomic::AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    if let Ok((s, _)) = refusing.accept() {
                        let _ = s.set_nonblocking(false);
                        // Count dials that say something: a late second dial
                        // closes without a byte.
                        if (&s).read(&mut [0; 1]).is_ok_and(|n| n > 0) {
                            dials.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        drop(s);
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            });
            let mut v = Live::new(false);
            v.takeover = true;
            assert!(v.connect(&addr, "", "", "", &mut vs[0]).is_err());
            thread::sleep(Duration::from_millis(300));
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        assert_eq!(dials.into_inner(), 2);
        Ok(())
    }

    // Two paired viewers press Connect together while a third holds the
    // session: one ends up holding it, the other is told, and it settles.
    #[test]
    fn simultaneous_takeovers_settle_on_one_viewer() -> Result<()> {
        within(Duration::from_secs(30), simultaneous_takeovers_settle_on_one_viewer_body)
    }
    fn simultaneous_takeovers_settle_on_one_viewer_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(3)?;
        let (mut a, mut b, mut c) = (vs.remove(0), vs.remove(0), vs.remove(0));
        let hold = Duration::from_secs(4);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| -> Result<Vec<String>> {
                let mut host = Live::new(true);
                host.listener.set(listener);
                let mut ends = Vec::new();
                for _ in 0..3 {
                    let (end, _) = host_session(&mut host, &addr, &mut hs, hold)?;
                    // The winner holds as long as the host does: whichever
                    // closes first, nobody dials again after it.
                    let last = end == "held" || end == pair::PEER_ENDED;
                    ends.push(end);
                    if last {
                        break;
                    }
                }
                Ok(ends)
            });
            let first = scope.spawn(|| viewer_session(&addr, &mut a, false, hold * 3));
            thread::sleep(Duration::from_millis(500));
            let (x, y) = (
                scope.spawn(|| viewer_session(&addr, &mut b, true, hold)),
                scope.spawn(|| viewer_session(&addr, &mut c, true, hold)),
            );
            assert_eq!(first.join().unwrap()?, pair::TAKEN_OVER);
            let outcomes =
                [x.join().unwrap(), y.join().unwrap()].map(|r| r.unwrap_or_else(|e| e.to_string()));
            // The winner holds; when the host's hold ends first, it hears
            // the host leave instead. The other is told it lost.
            let won = |o: &String| o == "held" || o == pair::PEER_ENDED;
            assert_eq!(outcomes.iter().filter(|o| won(o)).count(), 1, "{outcomes:?}");
            assert!(
                outcomes.iter().any(|o| o == pair::BUSY || o == pair::TAKEN_OVER),
                "{outcomes:?}"
            );
            let ends = host.join().unwrap()?;
            let last = ends.last().map(String::as_str);
            assert!(matches!(last, Some("held" | pair::PEER_ENDED)), "{ends:?}");
            assert!(ends.len() <= 3, "{ends:?}");
            Ok(())
        })
    }

    // A host busy with one viewer pairs another while a code is open on
    // it, and only then. The pairing is stored without touching the
    // session; the new device then takes over as a person's connect would,
    // and the host saves the pairing at that open (live_new_pairing).
    /// The host for the busy-pairing tests: a session with `a`, where
    /// `tick` runs every step (a code opened, say), then (if `again`) the
    /// session after it. How each ended, whether the host was told to save
    /// pairings after the second open, and its saved pairings.
    fn busy_host(
        listener: TcpListener,
        addr: &str,
        hs: &mut Settings,
        hold: Duration,
        again: bool,
        mut tick: impl FnMut(&mut Live, Duration),
    ) -> Result<(Vec<String>, bool, Vec<u8>, Duration)> {
        let mut host = Live::new(true);
        host.gate.ui.automatic = true;
        host.listener.set(listener);
        let (first, longest) = host_session_with(&mut host, addr, hs, hold, |h, t| {
            h.consent = clock();
            tick(h, t)
        })?;
        let mut ends = vec![first];
        let mut saved = false;
        if again {
            host.connect(addr, "", "", "", hs)?;
            saved = live_new_pairing(&host);
            let start = Instant::now();
            let mut end = "held".to_string();
            while start.elapsed() < hold {
                host.consent = clock();
                if let Err(e) = host.transport() {
                    end = e.to_string();
                    break;
                }
                thread::sleep(Duration::from_millis(2));
            }
            live_close(&mut host);
            ends.push(end);
        }
        Ok((ends, saved, hs.credentials()?.to_vec(), longest))
    }
    /// Open a code on the host, as at its own screen, once.
    fn open_code(h: &mut Live, t: Duration) {
        if t > Duration::from_millis(300) && h.gate.expires.is_none() && h.gate.code.is_empty() {
            h.gate.refresh(Instant::now(), CODE).unwrap();
        }
    }

    #[test]
    fn a_busy_host_pairs_a_new_device_while_a_code_is_open() -> Result<()> {
        within(Duration::from_secs(40), a_busy_host_pairs_a_new_device_while_a_code_is_open_body)
    }
    fn a_busy_host_pairs_a_new_device_while_a_code_is_open_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let mut a = vs.remove(0);
        let mut b = settings(320, 240);
        let hold = Duration::from_secs(4);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| busy_host(listener, &addr, &mut hs, hold, true, open_code));
            let first = scope.spawn(|| viewer_session(&addr, &mut a, false, hold * 2));
            thread::sleep(Duration::from_millis(800));
            // A new device types the code: it pairs, then takes over.
            let mut v = Live::new(false);
            v.connect(&addr, CODE, "", "", &mut b)?;
            assert!(live_new_pairing(&v), "the viewer must save its new pairing");
            thread::sleep(Duration::from_millis(500));
            live_close(&mut v);
            assert_eq!(first.join().unwrap()?, pair::TAKEN_OVER);
            let (ends, saved, pairings, _) = host.join().unwrap()?;
            assert_eq!(ends[0], "another device took over", "{ends:?}");
            assert!(saved, "the host must save the pairing made while busy");
            let host_vault: pair::Vault = serde_json::from_slice(&pairings)?;
            let viewer: pair::Vault = serde_json::from_slice(b.credentials()?)?;
            assert!(host_vault.has(viewer.viewer_id()));
            Ok(())
        })
    }

    // The host stops before the device paired during a session comes back: it
    // is on file already, and the restarted host lets it in without a code.
    #[test]
    fn a_device_paired_while_busy_is_saved_at_once() -> Result<()> {
        within(Duration::from_secs(40), a_device_paired_while_busy_is_saved_at_once_body)
    }
    fn a_device_paired_while_busy_is_saved_at_once_body() -> Result<()> {
        static FILE: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(vec![]);
        extern "C" fn save(event: i32, text: *const std::ffi::c_char, _: u32) -> i32 {
            if event == 6 {
                let mut s = settings(320, 240);
                s.store(&FILE.lock().unwrap()).unwrap();
                assert_eq!(unsafe { crate::ffi::live_add_viewer(&mut s, text) }, 1);
                *FILE.lock().unwrap() = s.credentials().unwrap().to_vec();
            }
            1
        }
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        *FILE.lock().unwrap() = hs.credentials()?.to_vec();
        let (mut a, mut b) = (vs.remove(0), settings(320, 240));
        let hold = Duration::from_secs(3);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| {
                busy_host(listener, &addr, &mut hs, hold, false, |h, t| {
                    h.gate.ui.prompt = Some(save);
                    open_code(h, t);
                    assert!(h.busy_paired.is_none(), "it is on file: nothing is left to save");
                })
            });
            let first = scope.spawn(|| viewer_session(&addr, &mut a, false, hold * 2));
            thread::sleep(Duration::from_millis(800));
            // Paired, but the host is gone before it is used.
            let mut v = Live::new(false);
            let _ = v.connect(&addr, CODE, "", "", &mut b);
            live_close(&mut v);
            host.join().unwrap()?;
            let _ = first.join().unwrap();
            Ok(())
        })?;
        let id = serde_json::from_slice::<pair::Vault>(b.credentials()?)?.viewer_id();
        let mut file = settings(320, 240);
        file.store(&FILE.lock().unwrap())?;
        assert!(serde_json::from_slice::<pair::Vault>(file.credentials()?)?.has(id), "on file");
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        thread::scope(|scope| -> Result<()> {
            let viewer = scope.spawn(|| viewer_session(&addr, &mut b, false, Duration::from_millis(300)));
            let mut host = Live::new(true);
            host.listener.set(listener);
            host.connect(&addr, "", "", "", &mut file)?;
            live_close(&mut host);
            let _ = viewer.join().unwrap();
            Ok(())
        })
    }

    // No code open on the host: a pairing during a session is refused
    // before any exchange, and the session carries on.
    #[test]
    fn a_busy_host_refuses_pairing_with_no_code_open() -> Result<()> {
        within(Duration::from_secs(30), a_busy_host_refuses_pairing_with_no_code_open_body)
    }
    fn a_busy_host_refuses_pairing_with_no_code_open_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let mut a = vs.remove(0);
        let mut b = settings(320, 240);
        let hold = Duration::from_secs(3);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| busy_host(listener, &addr, &mut hs, hold, false, |_, _| {}));
            let first =
                scope.spawn(|| viewer_session(&addr, &mut a, false, hold + Duration::from_secs(2)));
            thread::sleep(Duration::from_millis(800));
            assert!(Live::new(false).connect(&addr, CODE, "", "", &mut b).is_err());
            assert_eq!(b.length, 0);
            let (ends, _, pairings, _) = host.join().unwrap()?;
            assert_eq!(ends, ["held"]);
            assert_eq!(first.join().unwrap()?, pair::PEER_ENDED);
            assert_eq!(pairings.len(), hs_len(&pairings), "no pairing added");
            Ok(())
        })
    }
    fn hs_len(saved: &[u8]) -> usize {
        let v: pair::Vault = serde_json::from_slice(saved).unwrap();
        assert_eq!(v.list().lines().count(), 1, "{}", v.list());
        saved.len()
    }

    // A wrong code during a session counts as one, like any other, and the
    // session carries on. A flood of pairings (whole first messages, wrong
    // codes) costs the session nothing: the guess limit locks pairing and
    // the session thread never waits on an exchange.
    #[test]
    fn a_busy_host_counts_wrong_codes_and_survives_a_flood() -> Result<()> {
        within(Duration::from_secs(40), a_busy_host_counts_wrong_codes_and_survives_a_flood_body)
    }
    fn a_busy_host_counts_wrong_codes_and_survives_a_flood_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let mut a = vs.remove(0);
        let hold = Duration::from_secs(5);
        let wrong = std::sync::Mutex::new((0u32,));
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| {
                busy_host(listener, &addr, &mut hs, hold, false, |h, t| {
                    open_code(h, t);
                    wrong.lock().unwrap().0 = h.gate.guesses().0;
                })
            });
            let first =
                scope.spawn(|| viewer_session(&addr, &mut a, false, hold + Duration::from_secs(2)));
            thread::sleep(Duration::from_millis(800));
            // One real viewer with the wrong code.
            let mut b = settings(320, 240);
            assert!(Live::new(false).connect(&addr, "87654321", "", "", &mut b).is_err());
            assert_eq!(b.length, 0);
            thread::sleep(Duration::from_millis(200));
            assert!(wrong.lock().unwrap().0 >= 1, "a wrong code during a session must count");
            // Then a flood of whole pairing first messages.
            let flood: Vec<_> = (0..40)
                .map(|i| {
                    thread::spawn({
                        let addr = addr.clone();
                        move || {
                            use std::io::{Read, Write};
                            let Ok(mut s) = TcpStream::connect(&addr) else { return };
                            let mut first = vec![b'P'];
                            first.extend((0..33).map(|j| (i * 7 + j) as u8));
                            let _ = s.write_all(&first);
                            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                            let _ = s.read(&mut [0; 64]);
                        }
                    })
                })
                .collect();
            for f in flood {
                let _ = f.join();
            }
            let (ends, _, pairings, longest) = host.join().unwrap()?;
            assert_eq!(ends, ["held"], "the session must carry on");
            assert!(longest < Duration::from_millis(150), "a step took {longest:?}");
            assert_eq!(first.join().unwrap()?, pair::PEER_ENDED);
            hs_len(&pairings);
            Ok(())
        })
    }

    // Two devices type the same code together during a session: one pairing
    // check runs at a time, and a code pairs one device only.
    #[test]
    fn a_busy_host_pairs_one_device_per_code() -> Result<()> {
        within(Duration::from_secs(40), a_busy_host_pairs_one_device_per_code_body)
    }
    fn a_busy_host_pairs_one_device_per_code_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let mut a = vs.remove(0);
        let (mut b, mut c) = (settings(320, 240), settings(320, 240));
        let try_pair = |s: &mut Settings| {
            let mut v = Live::new(false);
            let r = v.connect(&addr, CODE, "", "", s);
            thread::sleep(Duration::from_millis(500));
            live_close(&mut v);
            r.is_ok()
        };
        let try_pair = &try_pair;
        let hold = Duration::from_secs(4);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| busy_host(listener, &addr, &mut hs, hold, true, open_code));
            let first = scope.spawn(|| viewer_session(&addr, &mut a, false, hold * 2));
            thread::sleep(Duration::from_millis(800));
            let (b, c) = (&mut b, &mut c);
            let (x, y) = (scope.spawn(move || try_pair(b)), scope.spawn(move || try_pair(c)));
            let (x, y) = (x.join().unwrap(), y.join().unwrap());
            assert!(x != y, "exactly one device pairs: {x} {y}");
            assert_eq!(first.join().unwrap()?, pair::TAKEN_OVER);
            let (_, saved, pairings, _) = host.join().unwrap()?;
            assert!(saved);
            let v: pair::Vault = serde_json::from_slice(&pairings)?;
            assert_eq!(v.list().lines().count(), 2, "{}", v.list());
            Ok(())
        })
    }

    // A device paired while busy survives an open that fails before it
    // dials (a refused dial while waiting), even when the host app then
    // goes back to the Settings it had (the Mac does), and is saved at the
    // open that succeeds.
    #[test]
    fn a_pairing_made_while_busy_survives_a_failed_open() -> Result<()> {
        within(Duration::from_secs(30), a_pairing_made_while_busy_survives_a_failed_open_body)
    }
    fn a_pairing_made_while_busy_survives_a_failed_open_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
        let mut b = vs.remove(1);
        let full = hs.credentials()?.to_vec();
        let id: pair::Vault = serde_json::from_slice(b.credentials()?)?;
        let id = id.viewer_id();
        // As if `b` had paired during the last session and not been saved.
        hs = without(&hs, &b)?;
        let mut host = Live::new(true);
        host.gate.ui.automatic = true;
        host.listener.set(listener);
        host.busy_paired = Some((full, vec![id]));
        let copy = |s: &Settings| {
            let mut c = settings(s.width, s.height);
            c.saved = s.saved;
            c.length = s.length;
            c
        };
        let before = copy(&hs);
        // A dial that fails the exchange: an unknown viewer id.
        thread::scope(|scope| -> Result<()> {
            let rogue = scope.spawn(|| {
                use std::io::{Read, Write};
                let mut s = TcpStream::connect(&addr).unwrap();
                let mut first = vec![b'V'];
                first.extend([9u8; 8]);
                first.extend([3u8; 33]);
                let _ = s.write_all(&first);
                let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
                let _ = s.read(&mut [0; 64]);
            });
            assert!(host.connect(&addr, "", "", "", &mut hs).is_err());
            rogue.join().unwrap();
            Ok(())
        })?;
        assert!(host.busy_paired.is_some(), "a failed open must not use it up");
        // The Mac drops the Settings a failed open had.
        hs = before;
        thread::scope(|scope| -> Result<()> {
            let viewer = scope.spawn(|| viewer_session(&addr, &mut b, false, Duration::from_millis(500)));
            host.connect(&addr, "", "", "", &mut hs)?;
            assert!(live_new_pairing(&host), "the host must save it now");
            assert_eq!(host.fresh, [id]);
            assert!(!live_saved(&mut host, false), "nothing has the one that connected");
            assert!(host.busy_paired.is_some(), "the next open brings it again");
            assert!(live_saved(&mut host, true));
            assert!(host.busy_paired.is_none());
            let saved: pair::Vault = serde_json::from_slice(hs.credentials()?)?;
            assert!(saved.has(id));
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(300) {
                host.consent = clock();
                let _ = host.transport();
                thread::sleep(Duration::from_millis(2));
            }
            live_close(&mut host);
            let _ = viewer.join().unwrap();
            Ok(())
        })
    }

    // A kept pairing that can't be added (another host's, a full list) is
    // dropped, not kept failing every pairings check and open after it.
    #[test]
    fn a_kept_pairing_that_cannot_be_added_is_dropped() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let mut a = vs.remove(0);
        let (_, _, other, _) = pair_viewers(1)?;
        let mut host = Live::new(true);
        host.host = true;
        host.busy_paired = Some((other.credentials()?.to_vec(), vec![7]));
        assert_eq!(live_pairings(&mut host, &hs), 1);
        assert!(host.busy_paired.is_none());
        host.gate.ui.automatic = true;
        host.listener.set(listener);
        host.busy_paired = Some((other.credentials()?.to_vec(), vec![7]));
        thread::scope(|scope| -> Result<()> {
            let viewer = scope.spawn(|| viewer_session(&addr, &mut a, false, Duration::from_millis(300)));
            host.connect(&addr, "", "", "", &mut hs)?;
            assert!(host.busy_paired.is_none());
            assert!(!live_new_pairing(&host));
            live_close(&mut host);
            let _ = viewer.join().unwrap();
            Ok(())
        })
    }

    // A viewer the host doesn't know (removed while away) hears the same
    // fixed answer, idle or busy, and keeps its saved pairing; core reports
    // FORGOTTEN so the app can offer pairing again.
    #[test]
    fn a_forgotten_viewer_hears_so_and_keeps_its_pairing() -> Result<()> {
        within(Duration::from_secs(30), a_forgotten_viewer_hears_so_and_keeps_its_pairing_body)
    }
    fn a_forgotten_viewer_hears_so_and_keeps_its_pairing_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
        let mut b = vs.remove(1);
        let mut a = vs.remove(0);
        let id: pair::Vault = serde_json::from_slice(b.credentials()?)?;
        let hex = std::ffi::CString::new(format!("{:016x}", id.viewer_id()))?;
        assert_eq!(unsafe { live_remove_viewer(&mut hs, hex.as_ptr()) }, 1);
        let saved = b.credentials()?.to_vec();
        let raw = |tag: u8| -> Vec<u8> {
            use std::io::{Read, Write};
            let mut s = TcpStream::connect(&addr).unwrap();
            let mut first = vec![tag];
            first.extend(0x5eed_u64.to_be_bytes());
            first.extend([3u8; 33]);
            s.write_all(&first).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut answer = Vec::new();
            let _ = s.read_to_end(&mut answer);
            answer
        };
        let mut host = Live::new(true);
        host.gate.ui.automatic = true;
        host.listener.set(listener);
        // Idle: the forgotten viewer, then a made-up id, hear the same bytes.
        thread::scope(|scope| -> Result<()> {
            let viewer = scope.spawn(|| {
                let mut v = Live::new(false);
                let e = v.connect(&addr, "", "", "", &mut b).unwrap_err();
                (e.to_string(), live_path_text(&v))
            });
            assert!(host.connect(&addr, "", "", "", &mut hs).is_err());
            let (error, path) = viewer.join().unwrap();
            assert_eq!(error, pair::FORGOTTEN);
            assert_eq!(path, pair::FORGOTTEN);
            Ok(())
        })?;
        assert_eq!(b.credentials()?, &saved[..], "the viewer keeps its pairing");
        thread::scope(|scope| -> Result<()> {
            let made_up = scope.spawn(|| raw(b'V'));
            assert!(host.connect(&addr, "", "", "", &mut hs).is_err());
            assert_eq!(made_up.join().unwrap(), [b'~'; 33]);
            Ok(())
        })?;
        // Busy: a takeover dial from it hears the same, and the session holds.
        let listener = host.listener.take().unwrap();
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| busy_host(listener, &addr, &mut hs, Duration::from_secs(3), false, |_, _| {}));
            let first = scope.spawn(|| viewer_session(&addr, &mut a, false, Duration::from_secs(5)));
            thread::sleep(Duration::from_millis(800));
            assert_eq!(raw(b'T'), [b'~'; 33]);
            let mut v = Live::new(false);
            v.takeover = true;
            assert_eq!(v.connect(&addr, "", "", "", &mut b).unwrap_err().to_string(), pair::FORGOTTEN);
            let (ends, ..) = host.join().unwrap()?;
            assert_eq!(ends, ["held"]);
            assert_eq!(first.join().unwrap()?, pair::PEER_ENDED);
            Ok(())
        })?;
        assert_eq!(b.credentials()?, &saved[..]);
        Ok(())
    }
    // The app removes it after the host has read its list, and before it waits with that.
    #[test]
    fn one_removed_just_before_the_host_waits_is_off_its_list() -> Result<()> {
        within(Duration::from_secs(20), || {
            let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
            let mut b = vs.remove(1);
            let id = serde_json::from_slice::<pair::Vault>(b.credentials()?)?.viewer_id();
            let mut app = settings(320, 240);
            app.store(hs.credentials()?)?;
            let hex = std::ffi::CString::new(format!("{id:016x}"))?;
            assert_eq!(unsafe { live_remove_viewer(&mut app, hex.as_ptr()) }, 1);
            live_removed(true);
            assert!(serde_json::from_slice::<pair::Vault>(hs.credentials()?)?.has(id), "the host has the old one");
            let mut host = Live::new(true);
            host.gate.ui.automatic = true;
            host.listener.set(listener);
            thread::scope(|scope| -> Result<()> {
                let viewer = scope.spawn(|| Live::new(false).connect(&addr, "", "", "", &mut b).unwrap_err().to_string());
                assert!(host.connect(&addr, "", "", "", &mut hs).is_err());
                assert_eq!(viewer.join().unwrap(), pair::FORGOTTEN);
                Ok(())
            })?;
            assert!(!serde_json::from_slice::<pair::Vault>(hs.credentials()?)?.has(id));
            Ok(())
        })
    }
    fn live_path_text(v: &Live) -> String {
        v.path.to_owned()
    }

    // --lan: the same host is reached on this computer's own LAN address
    // too. A viewer paired there takes over a session that came in on the
    // main address: one gate, one vault, one session. With --lan off the
    // LAN address is not listened on at all, exactly as before.
    #[test]
    fn silent_connections_dont_hold_up_an_idle_host() -> Result<()> {
        within(Duration::from_secs(30), silent_connections_dont_hold_up_an_idle_host_body)
    }
    fn silent_connections_dont_hold_up_an_idle_host_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let mut a = vs.remove(0);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| -> Result<String> {
                let mut host = Live::new(true);
                host.gate.ui.automatic = true;
                host.listener.set(listener);
                Ok(host_session(&mut host, &addr, &mut hs, Duration::from_secs(3))?.0)
            });
            thread::sleep(Duration::from_millis(200));
            // Connections that never speak, ahead of the paired viewer: more
            // than fit in the waiting room, so the oldest must give way.
            let mut _silent: Vec<_> = (0..20).map(|_| TcpStream::connect(&addr).unwrap()).collect();
            // And some that send one byte of a first message, then nothing.
            for tag in [b"V", b"V", b"P"] {
                use std::io::Write;
                let mut s = TcpStream::connect(&addr).unwrap();
                s.write_all(tag).unwrap();
                _silent.push(s);
            }
            thread::sleep(Duration::from_millis(100));
            let start = Instant::now();
            let mut v = Live::new(false);
            v.connect(&addr, "", "", "", &mut a)?;
            assert!(start.elapsed() < Duration::from_secs(2), "waited {:?}", start.elapsed());
            live_close(&mut v);
            let _ = host.join().unwrap();
            Ok(())
        })
    }

    #[test]
    fn a_lan_address_shares_the_session_and_pairings() -> Result<()> {
        within(Duration::from_secs(40), a_lan_address_shares_the_session_and_pairings_body)
    }
    fn a_lan_address_shares_the_session_and_pairings_body() -> Result<()> {
        let Some(lan) = crate::listen::lan_addresses(None).into_iter().next() else {
            eprintln!("no Ethernet or Wi-Fi address here; skipped");
            return Ok(());
        };
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let port = listener.local_addr()?.port();
        let lan_addr = format!("{lan}:{port}");
        // Off: nothing answers on the LAN address.
        assert!(
            TcpStream::connect_timeout(&lan_addr.parse()?, Duration::from_millis(500)).is_err()
        );
        let mut a = vs.remove(0);
        let mut b = settings(320, 240);
        let hold = Duration::from_secs(4);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| -> Result<Vec<String>> {
                let mut host = Live::new(true);
                host.gate.ui.automatic = true;
                host.listener.lan = true;
                host.listener.set(listener);
                // A new viewer pairs over the LAN address with the code.
                host.connect(&addr, CODE, "", "", &mut hs)?;
                live_close(&mut host);
                // The first session ends at the takeover; the second, the
                // LAN viewer's, ends when that viewer leaves.
                let first = host_session(&mut host, &addr, &mut hs, hold * 3)?.0;
                let second = host_session(&mut host, &addr, &mut hs, hold * 3)?.0;
                Ok(vec![first, second])
            });
            thread::sleep(Duration::from_millis(300));
            Live::new(false).connect(&lan_addr, CODE, "", "", &mut b).context("pair over LAN")?;
            thread::sleep(Duration::from_millis(300));
            let first = scope.spawn(|| viewer_session(&addr, &mut a, false, hold * 3));
            thread::sleep(Duration::from_millis(800));
            let second = viewer_session(&lan_addr, &mut b, true, hold).context("LAN takeover")?;
            assert_eq!(second, "held");
            assert_eq!(first.join().unwrap()?, pair::TAKEN_OVER);
            let ends = host.join().unwrap()?;
            assert_eq!(ends[1], "peer ended session", "{ends:?}");
            Ok(())
        })
    }

    /// The list without this viewer, as another process or time has it: no host here hears of it.
    fn without(s: &Settings, viewer: &Settings) -> Result<Settings> {
        let id = serde_json::from_slice::<pair::Vault>(viewer.credentials()?)?.viewer_id();
        let mut c = settings_with(s);
        let mut vault: pair::Vault = serde_json::from_slice(c.credentials()?)?;
        vault.remove(&format!("{id:016x}"))?;
        c.store(&serde_json::to_vec(&vault)?)?;
        Ok(c)
    }

    fn ids(s: &Settings) -> Result<Vec<String>> {
        let v: pair::Vault = serde_json::from_slice(s.credentials()?)?;
        Ok(v.list().lines().map(|l| l[..16].to_owned()).collect())
    }

    // A host with as many devices as it allows waits for one of them. One is removed
    // in the meantime, so a new one may pair, in the same wait.
    #[test]
    fn a_removal_makes_room_while_the_host_waits() -> Result<()> {
        let (listener, addr, mut hs, vs) = pair_viewers(16)?;
        let file = settings_with(&hs);
        let left = std::sync::OnceLock::new();
        let mut new = settings(320, 240);
        let knock = || -> Result<u8> {
            use std::io::{Read, Write};
            let mut s = TcpStream::connect(&addr)?;
            s.set_read_timeout(Some(Duration::from_secs(5)))?;
            s.write_all(b"?")?;
            let mut said = [0];
            s.read_exact(&mut said)?;
            Ok(said[0])
        };
        thread::scope(|scope| -> Result<()> {
            let (hs, list, addr) = (&mut hs, &left, &addr);
            let host = scope.spawn(move || -> Result<i32> {
                let mut host = Live::new(true);
                host.gate.ui.automatic = true;
                extern "C" fn prompt(_: i32, _: *const std::ffi::c_char, _: u32) -> i32 {
                    1
                }
                host.gate.ui.prompt = Some(prompt);
                host.listener.set(listener);
                host.connect(addr, CODE, "", "", hs)?;
                let settled = unsafe { live_settle_pairings(&host, hs, list.get().context("nothing removed")?) };
                live_close(&mut host);
                Ok(settled)
            });
            let before = knock();
            let mut list = settings_with(&file);
            let gone = std::ffi::CString::new(format!("{:016x}", serde_json::from_slice::<pair::Vault>(vs[3].credentials()?)?.viewer_id()))?;
            // One that can't be saved changes nothing: the list is still full.
            assert_eq!(unsafe { live_remove_viewer(&mut settings_with(&file), gone.as_ptr()) }, 1);
            live_removed(false);
            thread::sleep(Duration::from_millis(300));
            assert_eq!(knock().ok(), before.as_ref().ok().copied());
            assert_eq!(unsafe { live_remove_viewer(&mut list, gone.as_ptr()) }, 1);
            live_removed(true);
            assert!(left.set(list).is_ok());
            // The wait looks every 25 ms.
            thread::sleep(Duration::from_millis(300));
            let after = knock();
            // A device that shows a code, as a web page does: SPAKE and its name.
            let asks = || -> Result<u8> {
                use std::io::{Read, Write};
                let mut s = TcpStream::connect(addr)?;
                s.set_read_timeout(Some(Duration::from_secs(5)))?;
                let mut first = vec![0; crate::ask::HEAD];
                (first[0], first[1]) = (b'R', b'A');
                s.write_all(&first)?;
                let mut said = [0];
                s.read_exact(&mut said)?;
                Ok(said[0])
            };
            let asked = asks();
            let mut viewer = Live::new(false);
            let paired = viewer.connect(addr, CODE, "", "", &mut new);
            if paired.is_err() {
                // The host still waits: a device it knows ends that.
                let mut known = settings_with(&vs[0]);
                let _ = Live::new(false).connect(addr, "", "", "", &mut known);
            }
            let settled = host.join().unwrap();
            assert_eq!(before?, b'#');
            assert_eq!(after?, b'+');
            assert_eq!(asked?, crate::ask::SHOWN);
            paired?;
            assert_eq!(settled?, 1);
            Ok(())
        })?;
        let (all, id) = (ids(&hs)?, |s: &Settings| -> Result<String> {
            Ok(format!("{:016x}", serde_json::from_slice::<pair::Vault>(s.credentials()?)?.viewer_id()))
        });
        assert!(all.len() == 16 && all.contains(&id(&new)?) && !all.contains(&id(&vs[3])?), "{all:?}");
        Ok(())
    }
    fn settings_with(s: &Settings) -> Settings {
        let mut c = settings(320, 240);
        (c.saved, c.length) = (s.saved, s.length);
        c
    }

    // live_open waits with the list from before it: a viewer removed in that
    // wait (another process saved the file) stays removed, and only a viewer
    // paired in that wait is added to what is on file.
    #[test]
    fn a_viewer_removed_while_waiting_stays_removed() -> Result<()> {
        let (_listener, _addr, hs, vs) = pair_viewers(3)?;
        let before = without(&hs, &vs[2])?; // c pairs during the wait
        let file = without(&before, &vs[0])?; // a is removed during the wait
        let mut opened = settings(320, 240);
        (opened.saved, opened.length) = (hs.saved, hs.length);
        let mut host = Live::new(true);
        let new: pair::Vault = serde_json::from_slice(vs[2].credentials()?)?;
        host.fresh = vec![new.viewer_id()];
        assert_eq!(unsafe { live_settle_pairings(&host, &mut opened, &file) }, 1);
        let mut want = ids(&file)?;
        want.extend(ids(&hs)?.into_iter().filter(|id| !ids(&before).unwrap().contains(id)));
        let (mut got, _) = (ids(&opened)?, want.sort());
        got.sort();
        assert_eq!(got, want);
        assert_eq!(got.len(), 2);
        // One let in and removed in the same wait was never in the list from
        // before it, and is gone all the same.
        host.fresh.clear();
        (opened.saved, opened.length) = (hs.saved, hs.length);
        assert_eq!(unsafe { live_settle_pairings(&host, &mut opened, &file) }, 1);
        assert_eq!(ids(&opened)?, ids(&file)?);
        // Nothing on file yet (the first pairing): the opened list stands.
        let mut first = settings(320, 240);
        (first.saved, first.length) = (hs.saved, hs.length);
        assert_eq!(unsafe { live_settle_pairings(&host, &mut first, &settings(320, 240)) }, 1);
        assert_eq!(ids(&first)?.len(), 3);
        Ok(())
    }

    // The host's own copy can be older than the file: a read of it failed, or another
    // program let a device in. What is saved after an open must not lose that device.
    #[test]
    fn a_host_with_an_older_list_loses_nobody() -> Result<()> {
        let (_listener, _addr, hs, vs) = pair_viewers(3)?;
        let number = |s: &Settings| anyhow::Ok(serde_json::from_slice::<pair::Vault>(s.credentials()?)?.viewer_id());
        let id = |s: &Settings| anyhow::Ok(format!("{:016x}", number(s)?));
        let all = ids(&hs)?;
        let mut host = Live::new(true);
        // c pairs while the host doesn't know that a is on file.
        let file = without(&hs, &vs[2])?;
        let mut opened = without(&hs, &vs[0])?;
        host.fresh = vec![number(&vs[2])?];
        assert_eq!(unsafe { live_settle_pairings(&host, &mut opened, &file) }, 1);
        let mut got = ids(&opened)?;
        assert_eq!(got[0], id(&vs[2])?, "the connected one is first");
        got.sort();
        let mut want = all.clone();
        want.sort();
        assert_eq!(got, want);
        // b, which is known, brings a new key for signing in. The key is kept, and so is a.
        let settle = |opened: &mut Settings, file: &Settings, brought: bool| {
            opened.store(&pair::Vault::settled(file.credentials()?, opened.credentials()?, &[], brought)?)
        };
        let key = |s: &Settings| {
            anyhow::Ok(serde_json::from_slice::<serde_json::Value>(s.credentials()?)?["login_key"].clone())
        };
        let with_key = |s: &Settings, key: &str| {
            let mut vault: serde_json::Value = serde_json::from_slice(s.credentials()?)?;
            vault["login_key"] = key.into();
            let mut s = settings_with(s);
            s.store(&serde_json::to_vec(&vault)?)?;
            anyhow::Ok(s)
        };
        let older = without(&without(&hs, &vs[0])?, &vs[2])?;
        let mut opened = with_key(&older, "new")?;
        settle(&mut opened, &hs, true)?;
        assert_eq!((ids(&opened)?.len(), ids(&opened)?.remove(0)), (3, id(&vs[1])?));
        assert_eq!(key(&opened)?, "new");
        // It brought none this time, and the host's copy has an old one: the saved key stays.
        let first = without(&without(&hs, &vs[0])?, &vs[2])?;
        let mut opened = with_key(&older, "old")?;
        settle(&mut opened, &with_key(&first, "new")?, false)?;
        assert_eq!(key(&opened)?, "new");
        // Removed meanwhile, its new key doesn't bring it back.
        let mut opened = with_key(&older, "new")?;
        settle(&mut opened, &without(&hs, &vs[1])?, true)?;
        assert!(!ids(&opened)?.contains(&id(&vs[1])?) && ids(&opened)?.len() == 2);
        Ok(())
    }

    // A viewer removed on the host during a session can no longer take it
    // over, and removing the session's own viewer ends the session.
    #[test]
    fn a_removed_viewer_cannot_take_over() -> Result<()> {
        within(Duration::from_secs(30), a_removed_viewer_cannot_take_over_body)
    }
    fn a_removed_viewer_cannot_take_over_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
        let (mut a, mut b) = (vs.remove(0), vs.remove(0));
        let no_b = without(&hs, &b)?;
        let no_a = without(&no_b, &a)?;
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| {
                let mut host = Live::new(true);
                host.listener.set(listener);
                host_session_with(&mut host, &addr, &mut hs, Duration::from_secs(6), |host, t| {
                    host.consent = clock();
                    if t > Duration::from_millis(300) && t < Duration::from_millis(320) {
                        live_pairings(host, &no_b);
                    }
                    if t > Duration::from_secs(3) {
                        live_pairings(host, &no_a);
                    }
                })
            });
            let watching =
                scope.spawn(|| viewer_session(&addr, &mut a, false, Duration::from_secs(8)));
            thread::sleep(Duration::from_millis(600));
            let removed = viewer_session(&addr, &mut b, true, Duration::from_millis(500));
            assert!(removed.is_err(), "a removed viewer connected: {removed:?}");
            let (end, _) = host.join().unwrap()?;
            assert_eq!(end, "viewer removed");
            watching.join().unwrap()?;
            Ok(())
        })
    }

    // An automatic reconnect checked while the session was silent must not
    // end it if the session has recovered by the time the check finishes.
    #[test]
    fn a_recovered_session_survives_a_late_check() -> Result<()> {
        within(Duration::from_secs(30), a_recovered_session_survives_a_late_check_body)
    }
    fn a_recovered_session_survives_a_late_check_body() -> Result<()> {
        use std::io::{Read, Write};
        let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
        let (mut a, mut b) = (vs.remove(0), vs.remove(0));
        // Forward the second viewer's dial, holding its first bytes 1 s.
        let relay = TcpListener::bind("127.0.0.1:0")?;
        let via = relay.local_addr()?.to_string();
        let recovered = std::sync::atomic::AtomicBool::new(false);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| {
                let mut host = Live::new(true);
                host.listener.set(listener);
                host_session_with(&mut host, &addr, &mut hs, Duration::from_secs(6), |host, t| {
                    // Silent from 0.5 s until the relay says it recovered.
                    if t < Duration::from_millis(500)
                        || recovered.load(std::sync::atomic::Ordering::SeqCst)
                    {
                        host.consent = clock();
                    }
                })
            });
            let watching =
                scope.spawn(|| viewer_session(&addr, &mut a, false, Duration::from_secs(8)));
            scope.spawn(|| -> Result<()> {
                let (mut inbound, _) = relay.accept()?;
                let mut outbound = TcpStream::connect(&addr)?;
                let mut first = [0; 42];
                inbound.read_exact(&mut first)?;
                // The host accepts while the session is silent...
                thread::sleep(Duration::from_millis(400));
                recovered.store(true, std::sync::atomic::Ordering::SeqCst);
                // ...and the exchange completes after it has recovered.
                thread::sleep(Duration::from_millis(300));
                outbound.write_all(&first)?;
                let (mut i2, mut o2) = (inbound.try_clone()?, outbound.try_clone()?);
                let up = thread::spawn(move || std::io::copy(&mut i2, &mut o2));
                let _ = std::io::copy(&mut outbound, &mut inbound);
                let _ = up.join();
                Ok(())
            });
            thread::sleep(Duration::from_millis(3700));
            let late = viewer_session(&via, &mut b, false, Duration::from_millis(500));
            assert!(late.is_err(), "an automatic reconnect took a recovered session: {late:?}");
            let (end, _) = host.join().unwrap()?;
            assert_eq!(end, "held");
            watching.join().unwrap()?;
            Ok(())
        })
    }

    // Apple viewers read why a session ended through live_path.
    #[test]
    fn a_taken_over_viewer_can_read_why() {
        let mut v = Live::new(false);
        for why in [
            pair::TAKEN_OVER, pair::FORGOTTEN, pair::BUSY, pair::DISCONNECTED, pair::REMOVED, pair::RESTARTING,
            pair::ASKING, pair::FULL, pair::UNAVAILABLE, pair::ASK_OLD, pair::ASK_OFF, pair::ASK_UNSAVED,
            pair::ASK_LATE, pair::ASK_DECLINED, pair::ASK_STOPPED, pair::ASK_WRONG,
        ] {
            v.path = why;
            let text = unsafe { std::ffi::CStr::from_ptr(crate::ffi::live_path(&v)) };
            assert_eq!(text.to_str().unwrap(), why);
        }
    }

    // A host that ends a session on purpose says why, and the viewer can
    // read it: Disconnect and Removed are final, Restarting and Asking ask
    // for a dial.
    #[test]
    fn a_host_says_why_it_ended_the_session() -> Result<()> {
        within(Duration::from_secs(30), a_host_says_why_it_ended_the_session_body)
    }
    fn a_host_says_why_it_ended_the_session_body() -> Result<()> {
        for (code, text) in [(2, pair::DISCONNECTED), (3, pair::REMOVED), (4, pair::RESTARTING), (5, pair::ASKING)] {
          // Also at once, before the viewer's channels are open.
          for at_once in [false, true] {
            let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    if at_once {
                        host.connect(&addr, "", "", "", &mut hs)?;
                        crate::ffi::live_end(&mut host, code);
                        live_close(&mut host);
                        return Ok(("refused".into(), Duration::ZERO));
                    }
                    host_session_with(
                        &mut host,
                        &addr,
                        &mut hs,
                        Duration::from_millis(800),
                        |host, t| {
                            if t > Duration::from_millis(500) {
                                crate::ffi::live_end(host, code);
                            }
                        },
                    )
                });
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut vs[0])?;
                let start = Instant::now();
                let end = loop {
                    if let Err(e) = v.transport() {
                        break e.to_string();
                    }
                    ensure!(start.elapsed() < Duration::from_secs(5), "no reason within 5 s");
                    thread::sleep(Duration::from_millis(2));
                };
                assert_eq!(end, text);
                assert_eq!(crate::ffi::live_end(&mut v, -1), code);
                let path = unsafe { std::ffi::CStr::from_ptr(crate::ffi::live_path(&v)) };
                assert_eq!(path.to_str()?, text);
                live_close(&mut v);
                host.join().unwrap()?;
                Ok(())
            })?;
          }
        }
        Ok(())
    }

    // The host tells a viewer leaving apart from a takeover, a resize and a
    // lost link, so it can put its display back at once only for the first.
    #[test]
    fn a_host_knows_how_a_session_ended() {
        use crate::ffi::left;
        assert_eq!(left(&anyhow::anyhow!(pair::PEER_ENDED)), 1);
        assert_eq!(left(&anyhow::anyhow!("another device took over")), 2);
        assert_eq!(left(&anyhow::anyhow!("silent peer replaced by a new dial")), 2);
        assert_eq!(left(&anyhow::anyhow!("viewer resizing")), 3);
        assert_eq!(left(&anyhow::anyhow!("UDP consent expired")), 0);
    }

    // Viewers ask every host for viewer only. A host that shares its own screen
    // goes on doing that, and says that it has no other choice.
    #[test]
    fn a_host_offers_only_the_screens_it_has() -> Result<()> {
        within(Duration::from_secs(30), a_host_offers_only_the_screens_it_has_body)
    }
    fn a_host_offers_only_the_screens_it_has_body() -> Result<()> {
        // (display at the viewer's size, what the host sets) and what comes of it.
        for (own, set, screens) in [(0, 0, 0b010), (1, 0, 0b111), (0, 0b111, 0b111), (1, 0b111, 0b111), (1, 0b011, 0b011)] {
            let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| -> Result<u32> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    assert_eq!(crate::ffi::live_screens(&mut host, set), set);
                    (hs.width, hs.height) = (640, 400);
                    (hs.phone_session, hs.mirror) = (own, 1 - own);
                    host.connect(&addr, "", "", "", &mut hs)?;
                    live_close(&mut host);
                    Ok(hs.phone_session)
                });
                let mut v = Live::new(false);
                vs[0].pc_screen = 2;
                v.connect(&addr, "", "", "", &mut vs[0])?;
                assert_eq!(crate::ffi::live_screens(&mut v, -1), screens);
                // It has such a display, and this session is without it.
                let failed = own == 0 && set == 0b111;
                assert_eq!(crate::ffi::live_screen_failed(&v), i32::from(failed));
                let size = if own == 1 { (320, 240) } else { (640, 400) };
                assert_eq!((vs[0].width, vs[0].height), size);
                live_close(&mut v);
                // Dark only when the host offers Exclusive.
                assert_eq!(host.join().unwrap()?, if screens & 4 != 0 { 2 * own } else { own });
                Ok(())
            })?;
        }
        Ok(())
    }

    // The host's list, the one the viewer picks and its size, over a real connect.
    // The same goes for the question before one.
    #[test]
    fn a_viewer_sees_the_monitor_it_picked() -> Result<()> {
        extern "C" fn two(out: *mut std::ffi::c_char, size: usize) -> usize {
            let text = b"left\tDell\t0\t0\t640\t400\nright\tTV\t640\t0\t480\t320\n";
            assert!(text.len() <= size);
            unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), text.len()) };
            text.len()
        }
        crate::monitors::live_monitors(two);
        within(Duration::from_secs(30), || {
            for (pc_screen, asked, size, got) in
                [(1, "right", (480, 320), "right"), (1, "gone", (640, 400), ""), (0, "right", (320, 240), "")]
            {
                let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
                thread::scope(|scope| -> Result<()> {
                    let host = scope.spawn(|| -> Result<(u32, u32, String)> {
                        let mut host = Live::new(true);
                        host.listener.set(listener);
                        (hs.width, hs.height, hs.phone_session) = (640, 400, 1);
                        host.connect(&addr, "", "", "", &mut hs)?;
                        live_close(&mut host);
                        Ok((hs.width, hs.height, host.showing))
                    });
                    let mut v = Live::new(false);
                    vs[0].pc_screen = pc_screen;
                    v.monitor = asked.into();
                    v.connect(&addr, "", "", "", &mut vs[0])?;
                    assert_eq!((vs[0].width, vs[0].height, &*v.showing), (size.0, size.1, got));
                    assert_eq!(v.monitors.iter().map(|m| &*m.name).collect::<Vec<_>>(), ["Dell", "TV"]);
                    live_close(&mut v);
                    assert_eq!(host.join().unwrap()?, (size.0, size.1, got.to_owned()));
                    Ok(())
                })?;
            }
            Ok(())
        })
    }

    // What a viewer picked is opened at the first picture of a person's own
    // connect, once, and Steam's is closed when that person leaves.
    #[test]
    fn a_launcher_opens_only_on_a_persons_connect() -> Result<()> {
        within(Duration::from_secs(60), a_launcher_opens_only_on_a_persons_connect_body)
    }
    fn a_launcher_opens_only_on_a_persons_connect_body() -> Result<()> {
        extern "C" fn inject(_: *mut std::ffi::c_void, _: Action) -> bool {
            true
        }
        let (open, close) = (("steam", false), ("steam", true));
        // Who connects, what for, whether the host takes no input (0), takes
        // it but hasn't allowed control (1) or has (2), whether they leave on
        // purpose, and what that opens and closes.
        for (person, id, input, leave, expect) in [
            (true, "", 2, true, vec![]),
            (true, "steam", 2, true, vec![open, close]),
            (true, "steam", 2, false, vec![open]),
            (false, "steam", 2, true, vec![]),
            (true, "steam", 1, true, vec![]),
            (true, "steam", 0, true, vec![]),
            (true, "heroic", 2, true, vec![]), // not installed
            (true, "/bin/sh -c true", 2, true, vec![]),
        ] {
            let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
            let (launch, log) = crate::launch::pretend();
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| -> Result<()> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    host.launch = launch;
                    host.adapter.inject = (input > 0).then_some(inject as _);
                    host.connect(&addr, "", "", "", &mut hs)?;
                    let (start, mut shown) = (Instant::now(), 0);
                    while crate::ffi::live_step(&mut host) >= 0 {
                        ensure!(start.elapsed() < Duration::from_secs(8), "the host never noticed");
                        if host.ready() && shown < 3 {
                            crate::ffi::live_controlling(&mut host, i32::from(input > 1));
                            let pixels = vec![shown * 40; host.w as usize * host.h as usize * 4];
                            host.frame(&pixels, host.w as usize * 4, clock(), 0, None)?;
                            shown += 1;
                        }
                        thread::sleep(Duration::from_millis(1));
                    }
                    assert_eq!(shown, 3);
                    Ok(())
                });
                let mut v = Live::new(false);
                v.takeover = person;
                v.start_in = id.into();
                v.connect(&addr, "", "", "", &mut vs[0])?;
                let offered = v.launchers.iter().any(|l| l.0 == "steam" && l.1 == "Steam Big Picture");
                assert_eq!(offered, input > 0);
                // The viewer's half of once: a redial would carry nothing.
                v.takeover = true;
                assert!(v.hello(&vs[0], 0, Default::default())?.launch.is_empty());
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(500) {
                    crate::ffi::live_step(&mut v);
                    thread::sleep(Duration::from_millis(1));
                }
                if !leave {
                    crate::ffi::live_away(&mut v);
                }
                live_close(&mut v);
                host.join().unwrap()
            })?;
            let start = Instant::now();
            while log.lock().unwrap().len() < expect.len() && start.elapsed() < Duration::from_secs(5) {
                thread::sleep(Duration::from_millis(5));
            }
            thread::sleep(Duration::from_millis(50));
            assert_eq!(*log.lock().unwrap(), expect, "{person} {id} {input} {leave}");
        }
        Ok(())
    }
    // "Start in" before a connect: a paired viewer hears the list, from a host that
    // waits and from one that streams, and neither notices. Nobody else hears it.
    #[test]
    fn a_viewer_hears_what_a_host_can_start_without_connecting() -> Result<()> {
        within(Duration::from_secs(40), a_viewer_hears_what_a_host_can_start_without_connecting_body)
    }
    fn a_viewer_hears_what_a_host_can_start_without_connecting_body() -> Result<()> {
        extern "C" fn inject(_: *mut std::ffi::c_void, _: Action) -> bool {
            true
        }
        use crate::viewer::Viewer;
        let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
        let (_other, _, _, mut strangers) = pair_viewers(1)?;
        let (mut first, second) = (vs.remove(0), vs.remove(0));
        // Paired here once, and since removed.
        let mut vault: serde_json::Value = serde_json::from_slice(strangers.remove(0).credentials()?)?;
        let stranger = serde_json::to_vec(&vault)?;
        // Knows a paired viewer's id, which anyone on the network can see, but not its key.
        let known: serde_json::Value = serde_json::from_slice(second.credentials()?)?;
        vault["current"]["id"] = known["current"]["id"].clone();
        let forged = serde_json::to_vec(&vault)?;
        let hold = Duration::from_secs(3);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| -> Result<(String, Duration)> {
                let mut host = Live::new(true);
                (host.launch, _) = crate::launch::pretend();
                host.adapter.inject = Some(inject);
                host.listener.set(listener);
                host_session_with(&mut host, &addr, &mut hs, hold, |h, _| h.consent = clock())
            });
            let ask = |saved: &[u8]| Viewer::offer(&addr, saved).map(|(all, _)| all.iter().any(|l| l.0 == "steam"));
            let all = |when: &str| {
                for _ in 0..3 {
                    assert_eq!(ask(second.credentials().unwrap()), Some(true), "{when}");
                }
                assert_eq!(ask(&stranger), None, "{when}, a stranger");
                assert_eq!(ask(&forged), None, "{when}, another's id");
                assert_eq!(ask(b""), None, "{when}, not paired");
            };
            all("waiting");
            let viewer = scope.spawn(|| viewer_session(&addr, &mut first, false, hold * 2));
            thread::sleep(Duration::from_millis(1000));
            all("streaming");
            let (end, longest) = host.join().unwrap()?;
            assert_eq!(end, "held", "the session goes on");
            assert!(longest < Duration::from_millis(500), "a question held it up for {longest:?}");
            let _ = viewer.join().unwrap();
            Ok(())
        })
    }
    // Someone in between turns the question into a dial (its first byte isn't sealed).
    // It would replace a session that has gone silent, as a real dial does.
    #[test]
    fn a_question_never_ends_a_silent_session() -> Result<()> {
        within(Duration::from_secs(40), a_question_never_ends_a_silent_session_body)
    }
    fn a_question_never_ends_a_silent_session_body() -> Result<()> {
        for (tag, asks, expect) in [
            (b'V', true, "held"),
            (b'T', true, "held"),
            (b'L', false, "held"),
            (b'V', false, "silent peer replaced by a new dial"), // so it was silent
        ] {
            let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    host_session_with(&mut host, &addr, &mut hs, Duration::from_secs(6), |host, at| {
                        if at < Duration::from_millis(500) {
                            host.consent = clock();
                        }
                    })
                });
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut vs[0])?;
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(500) {
                    v.transport()?;
                    thread::sleep(Duration::from_millis(2));
                }
                std::mem::forget(v); // no goodbye
                thread::sleep(Duration::from_millis(4000));
                let hello = pair::Hello { revision: pair::Hello::REVISION, asks, ..Default::default() };
                let answer = pair::ask(TcpStream::connect(&addr)?, vs[1].credentials()?, tag, &hello);
                let (end, _) = host.join().unwrap()?;
                assert_eq!(end, expect, "{} {asks}", tag as char);
                let heard = answer.map(|h| (h.busy, h.retry, h.launchers.len()));
                eprintln!("{} {asks}: {end}, {heard:?}", tag as char);
                // Only the real dial hears that the session is free now.
                assert_eq!(heard.is_ok_and(|h| h.1), expect != "held", "{} {asks}", tag as char);
                Ok(())
            })?;
        }
        Ok(())
    }
    // The host's half of once, whatever a viewer sends.
    #[test]
    fn a_host_opens_nothing_for_a_session_that_goes_on() -> Result<()> {
        extern "C" fn inject(_: *mut std::ffi::c_void, _: Action) -> bool {
            true
        }
        // A person's connect or not, the same session or another, how the last
        // one ended (live_left), and what is opened.
        for (takeover, same, left, expect) in [
            (true, false, 0, "steam"),
            (true, false, 2, "steam"), // instead of another viewer
            (true, true, 1, "steam"),  // left, and back in the same app
            (true, true, 0, ""),       // the link was lost
            (true, true, 3, ""),       // a resize
            (false, false, 1, ""),
            (false, true, 0, ""),
        ] {
            let mut host = Live::new(true);
            (host.launch, _) = crate::launch::pretend();
            host.adapter.inject = Some(inject);
            host.launch.asked(false, 0, 7, "");
            if left == 1 {
                host.launch.left();
            }
            let (width, height, launch) = (320, 240, "steam".to_owned());
            let session = if same { 7 } else { 8 };
            let hello = pair::Hello { width, height, session, takeover, launch, ..Default::default() };
            host.configure(&mut settings(320, 240), 7, Default::default(), &hello)?;
            assert_eq!(host.launch.wanted(), expect, "{takeover} {same} {left}");
        }
        Ok(())
    }
    // Peers from before launchers: neither field is sent, and none is needed.
    #[test]
    fn launchers_are_optional_both_ways() -> Result<()> {
        let mut json = serde_json::to_value(pair::Hello::default())?;
        assert!(json.get("launchers").is_none() && json.get("launch").is_none());
        let old: pair::Hello = serde_json::from_value(json.clone())?;
        assert!(old.launchers.is_empty() && old.launch.is_empty());
        json["launchers"] = serde_json::json!([["steam", "Steam Big Picture"]]);
        assert_eq!(serde_json::from_value::<pair::Hello>(json)?.launchers.len(), 1);
        Ok(())
    }

    // Over a real session: what each way of ending it on the viewer looks like
    // to a host that makes a display at the viewer's size.
    #[test]
    fn a_viewer_says_whether_it_will_be_back() -> Result<()> {
        within(Duration::from_secs(30), a_viewer_says_whether_it_will_be_back_body)
    }
    fn a_viewer_says_whether_it_will_be_back_body() -> Result<()> {
        type End = fn(&mut Live);
        let resize: End = |v| assert_eq!(crate::ffi::live_reconfigure(v), 1);
        let away: End = |v| crate::ffi::live_away(v);
        for (code, end) in [(1, (|_| {}) as End), (3, resize), (0, away)] {
            let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| -> Result<(i32, Duration)> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    hs.phone_session = 1;
                    host.connect(&addr, "", "", "", &mut hs)?;
                    let start = Instant::now();
                    while crate::ffi::live_step(&mut host) >= 0 {
                        ensure!(start.elapsed() < Duration::from_secs(8), "the host never noticed");
                        thread::sleep(Duration::from_millis(1));
                    }
                    let took = start.elapsed();
                    live_close(&mut host);
                    Ok((crate::ffi::live_left(&host), took))
                });
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut vs[0])?;
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(600) {
                    v.transport()?;
                    thread::sleep(Duration::from_millis(1));
                }
                end(&mut v);
                live_close(&mut v);
                let (left, took) = host.join().unwrap()?;
                assert_eq!(left, code);
                assert!(took < Duration::from_secs(2), "at once, not after a timeout: {took:?}");
                Ok(())
            })?;
        }
        Ok(())
    }

    /// One more monitor of a host, from a second host that the first one starts. In a
    /// process of its own: which viewer it streams to is one thing for a whole process.
    #[test]
    fn a_further_monitor_for_its_viewer_alone() -> Result<()> {
        further_monitor("")
    }
    /// The first window's link is lost, and the person takes the device off the list
    /// before it's back.
    #[test]
    fn a_removed_viewer_loses_its_further_monitors() -> Result<()> {
        further_monitor("here")?;
        further_monitor("on file")
    }
    fn further_monitor(removed: &str) -> Result<()> {
        let test = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "--ignored", "--nocapture", "tests::pairing_tests::two_hosts"])
            .env("LAMINAR_TEST_REMOVED", removed)
            .output()?;
        ensure!(test.status.success(), "{}", String::from_utf8_lossy(&test.stderr));
        Ok(())
    }
    #[test]
    #[ignore = "started by further_monitor"]
    fn two_hosts() -> Result<()> {
        within(Duration::from_secs(60), two_hosts_body)
    }
    fn stream_beside(at: &str, saved: &[u8]) -> Result<(Live, String)> {
        let mut s = settings(320, 240);
        s.store(saved)?;
        let mut w = Live::new(false);
        w.connect(at, "", "", "", &mut s)?;
        // Only a session that is up hears why it ends. On a busy computer that took over 300 ms.
        let (began, mut steps) = (Instant::now(), 0);
        while !w.ready() || steps < 300 {
            ensure!(began.elapsed() < Duration::from_secs(20), "no session");
            w.step()?;
            steps += 1;
            thread::sleep(Duration::from_millis(1));
        }
        Ok((w, at.into()))
    }
    fn two_hosts_body() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use viewer::Viewer;
        static FILE: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(vec![]);
        extern "C" fn on_file(s: &mut Settings) -> bool {
            s.store(&FILE.lock().unwrap()).is_ok()
        }
        extern "C" fn monitors(out: *mut std::ffi::c_char, _: usize) -> usize {
            let text = "a\tLeft\t0\t0\t1920\t1080\nb\tRight\t1920\t0\t1920\t1080\n";
            unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), text.len()) };
            text.len()
        }
        crate::monitors::live_monitors(monitors);
        let again = c"--exact\n--ignored\n--nocapture\ntests::pairing_tests::the_second_host\n%at\n%monitor";
        unsafe { crate::beside::live_beside(again.as_ptr(), Some(on_file)) };
        let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
        let ids = |s: &Settings| anyhow::Ok(s.credentials()?.to_vec());
        let (first, other) = (ids(&vs[0])?, ids(&vs[1])?);
        *FILE.lock().unwrap() = ids(&hs)?;
        let left = without(&hs, &vs[0])?;
        let mut list = settings(320, 240);
        list.store(&ids(&hs)?)?;
        let id = std::ffi::CString::new(format!("{:016x}", serde_json::from_slice::<pair::Vault>(&first)?.viewer_id()))?;
        let part = std::sync::atomic::AtomicU32::new(u32::MAX);
        let over = AtomicBool::new(false);
        thread::scope(|scope| -> Result<()> {
            scope.spawn(|| {
                let mut host = Live::new(true);
                host.listener.set(listener);
                host.connect(&addr, "", "", "", &mut hs).unwrap();
                while crate::ffi::live_step(&mut host) >= 0 {
                    if host.part.now != 0 {
                        part.fetch_min(host.part.now, SeqCst);
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                live_close(&mut host);
            });
            let (tx, connected) = std::sync::mpsc::channel();
            let over = &over;
            // However this ends, so that a failure is told and not waited for.
            struct Ends<'a>(&'a AtomicBool);
            impl Drop for Ends<'_> {
                fn drop(&mut self) {
                    self.0.store(true, SeqCst);
                }
            }
            let ends = Ends(over);
            let (to, own) = (&addr, &mut vs[0]);
            let stream = scope.spawn(move || -> Result<()> {
                let mut v = Live::new(false);
                v.max_bps = 40_000_000;
                v.connect(to, "", "", "", own)?;
                tx.send(v.further.iter().map(|m| m.id.clone()).collect::<Vec<_>>())?;
                while !over.load(SeqCst) {
                    if let Err(e) = v.step() {
                        // Removed here, it hears that itself.
                        ensure!(e.to_string() == pair::REMOVED && std::env::var("LAMINAR_TEST_REMOVED")? == "here", e);
                        break;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                live_close(&mut v);
                Ok(())
            });
            let shown = connected.recv()?;
            let asked = || -> Result<(Live, String)> {
                assert_eq!(shown, ["b"], "the first one is the one it has");
                ensure!(Viewer::beside(&addr, &other, "b").is_err(), "for a viewer it doesn't stream to");
                ensure!(Viewer::beside(&addr, &first, "c").is_err(), "a monitor it hasn't");
                let at = Viewer::beside(&addr, &first, "b")?.to_string();
                ensure!(at != addr);
                ensure!(Viewer::knock(&at) == 4, "it answers a knock");
                ensure!(Viewer::offer(&at, &first).is_none(), "it answers a question");
                let mut stranger = settings(320, 240);
                stranger.store(&other)?;
                ensure!(Live::new(false).connect(&at, "", "", "", &mut stranger).is_err(), "it lets another viewer in");
                stream_beside(&at, &first)
            };
            let asked = asked();
            // The window's link was lost and is back: it asks again, and may still hear the
            // host it had.
            let asked = asked.and_then(|(mut old, before)| {
                let (new, at) = stream_beside(&Viewer::beside(&addr, &first, "b")?.to_string(), &first)?;
                ensure!(before != at, "a new one");
                let began = Instant::now();
                let end = loop {
                    if let Err(e) = old.step() {
                        break e.to_string();
                    }
                    ensure!(began.elapsed() < Duration::from_secs(5), "the one before goes on");
                    thread::sleep(Duration::from_millis(1));
                };
                assert_eq!(end, pair::RESTARTING, "its window doesn't close");
                Ok((new, at))
            });
            let removed = std::env::var("LAMINAR_TEST_REMOVED").unwrap_or_default();
            if removed.is_empty() {
                over.store(true, SeqCst);
            } else if asked.is_ok() {
                crate::beside::left(false);
                thread::sleep(Duration::from_millis(1200));
                let at = &asked.as_ref().unwrap().1;
                ensure!(std::net::TcpStream::connect(at).is_ok(), "it waits for a lost link");
                if removed == "here" {
                    ensure!(unsafe { live_remove_viewer(&mut list, id.as_ptr()) } == 1);
                    live_removed(true);
                } else {
                    *FILE.lock().unwrap() = left.credentials()?.to_vec();
                }
            }
            let (mut w, at) = asked?;
            assert_eq!(part.load(SeqCst), 32_000_000, "a fifth of the viewer's limit is always the other's");
            // The first session is over, so the second host is too.
            let began = Instant::now();
            let end = loop {
                if let Err(e) = w.step() {
                    break e.to_string();
                }
                ensure!(began.elapsed() < Duration::from_secs(5), "it goes on alone");
                thread::sleep(Duration::from_millis(1));
            };
            live_close(&mut w); // as the apps do
            drop(ends);
            stream.join().unwrap()?;
            assert_eq!(end, pair::DISCONNECTED);
            thread::sleep(Duration::from_millis(300));
            ensure!(std::net::TcpStream::connect(&at).is_err(), "it still listens");
            ensure!(Viewer::beside(&addr, &first, "b").is_err(), "with no session");
            Ok(())
        })
    }
    #[test]
    #[ignore = "started by two_hosts"]
    fn the_second_host() -> Result<()> {
        static END: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        extern "C" fn end() {
            END.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let Some(at) = std::env::args().find(|a| a.starts_with("127.0.0.1:")) else { return Ok(()) };
        let (mut host, mut s) = (Live::new(true), settings(320, 240));
        ensure!(crate::beside::live_beside_serve(&mut host, &mut s, end) == 1);
        while host.connect(&at, "", "", "", &mut s).is_err() {
            ensure!(host.listener.is_some() && !END.load(std::sync::atomic::Ordering::SeqCst));
        }
        while !END.load(std::sync::atomic::Ordering::SeqCst) && crate::ffi::live_step(&mut host) >= 0 {
            thread::sleep(Duration::from_millis(1));
        }
        crate::ffi::live_end(&mut host, 2);
        live_close(&mut host);
        Ok(())
    }

    // A viewer whose link drops for 1, 2 or 5 s, with no other viewer
    // around, gets its own session back by automatic reconnects alone: any
    // busy answers end within BUSY_GRACE, so no viewer offers Take over.
    #[test]
    fn a_dropped_viewer_gets_back_in_without_take_over() -> Result<()> {
        within(Duration::from_secs(60), a_dropped_viewer_gets_back_in_without_take_over_body)
    }
    fn a_dropped_viewer_gets_back_in_without_take_over_body() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        for cut in [1, 2, 5] {
            let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
            let mut a = vs.remove(0);
            let mut back = settings(320, 240);
            back.saved = a.saved;
            back.length = a.length;
            let dropped = AtomicBool::new(false);
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| -> Result<String> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    let (end, _) = host_session_with(
                        &mut host,
                        &addr,
                        &mut hs,
                        Duration::from_secs(20),
                        |host, _| {
                            if !dropped.load(SeqCst) {
                                host.consent = clock();
                            }
                        },
                    )?;
                    host_session(&mut host, &addr, &mut hs, Duration::from_millis(300))?;
                    Ok(end)
                });
                // The first session, then the link goes: no Leave, no packets.
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut a)?;
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(500) {
                    v.transport()?;
                    thread::sleep(Duration::from_millis(2));
                }
                dropped.store(true, SeqCst);
                thread::sleep(Duration::from_secs(cut));
                // The link is back: dial as a dropped viewer does, every 500 ms.
                let mut first_busy = None;
                loop {
                    let mut again = Live::new(false);
                    match again.connect(&addr, "", "", "", &mut back) {
                        Ok(()) => {
                            live_close(&mut again);
                            break;
                        }
                        Err(e) => {
                            ensure!(e.to_string() == pair::BUSY, "cut {cut}: {e:#}");
                            let since = *first_busy.get_or_insert_with(Instant::now);
                            ensure!(
                                since.elapsed() < pair::BUSY_GRACE,
                                "cut {cut}: busy {:?}",
                                since.elapsed()
                            );
                        }
                    }
                    thread::sleep(Duration::from_millis(500));
                }
                let end = host.join().unwrap()?;
                ensure!(end == "silent peer replaced by a new dial", "cut {cut}: {end}");
                std::mem::forget(v);
                Ok(())
            })?;
        }
        Ok(())
    }

    // Just back from a long outage, a host takes a new dial from its own
    // viewer over the live session, but never one from another paired
    // viewer reconnecting by itself.
    #[test]
    fn only_the_own_viewer_replaces_a_recovering_session() -> Result<()> {
        within(Duration::from_secs(30), only_the_own_viewer_replaces_a_recovering_session_body)
    }
    fn only_the_own_viewer_replaces_a_recovering_session_body() -> Result<()> {
        for own in [false, true] {
            let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
            let (mut a, mut b) = (vs.remove(0), vs.remove(0));
            let mut again = settings(320, 240);
            again.saved = a.saved;
            again.length = a.length;
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| -> Result<String> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    let (end, _) = host_session_with(&mut host, &addr, &mut hs, Duration::from_secs(4), |h, _| {
                        h.consent = clock();
                        h.recovered = clock();
                    })?;
                    if end.starts_with("silent peer") {
                        host_session(&mut host, &addr, &mut hs, Duration::from_millis(300))?;
                    }
                    Ok(end)
                });
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut a)?;
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(500) {
                    let _ = v.transport();
                    thread::sleep(Duration::from_millis(2));
                }
                let mut other = Live::new(false);
                let dialed = if own {
                    other.connect(&addr, "", "", "", &mut again)
                } else {
                    other.connect(&addr, "", "", "", &mut b)
                };
                let end = host.join().unwrap()?;
                if own {
                    ensure!(dialed.is_ok(), "own viewer: {dialed:?}");
                    ensure!(end == "silent peer replaced by a new dial", "own viewer: {end}");
                    live_close(&mut other);
                } else {
                    ensure!(dialed.as_ref().is_err_and(|e| e.to_string() == pair::BUSY), "other viewer: {dialed:?}");
                    ensure!(end == "held", "other viewer: {end}");
                }
                std::mem::forget(v);
                Ok(())
            })?;
        }
        Ok(())
    }

    // The same viewer Live opened again 16 s after its last session is a new
    // session, not one back from an outage: no redial due.
    #[test]
    fn a_reopened_viewer_is_not_recovering() -> Result<()> {
        within(Duration::from_secs(30), a_reopened_viewer_is_not_recovering_body)
    }
    fn a_reopened_viewer_is_not_recovering_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let mut a = vs.remove(0);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| -> Result<()> {
                let mut host = Live::new(true);
                host.listener.set(listener);
                host_session(&mut host, &addr, &mut hs, Duration::from_millis(800))?;
                host_session(&mut host, &addr, &mut hs, Duration::from_millis(800))?;
                Ok(())
            });
            let mut v = Live::new(false);
            v.connect(&addr, "", "", "", &mut a)?;
            while v.transport().is_ok() {
                thread::sleep(Duration::from_millis(2));
            }
            live_close(&mut v);
            // As if the last session ended 16 s ago.
            v.consent = clock() - 16_000_000_000;
            v.connect(&addr, "", "", "", &mut a)?;
            ensure!(!v.recovering(), "a new session counted as back from an outage");
            ensure!(crate::ffi::live_redial_due(&v) == 0, "redial due on a new session");
            while v.transport().is_ok() {
                thread::sleep(Duration::from_millis(2));
            }
            live_close(&mut v);
            host.join().unwrap()
        })
    }

    // A viewer closed right after it connects (a redial that arrives after
    // End) still says Leave: the host ends at once, not after KEEP_MS.
    #[test]
    fn a_session_closed_at_once_still_leaves() -> Result<()> {
        within(Duration::from_secs(20), a_session_closed_at_once_still_leaves_body)
    }
    fn a_session_closed_at_once_still_leaves_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let mut a = vs.remove(0);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| -> Result<(String, Duration)> {
                let mut host = Live::new(true);
                host.listener.set(listener);
                let start = Instant::now();
                let (end, _) = host_session_with(&mut host, &addr, &mut hs, Duration::from_secs(10), |_, _| {})?;
                Ok((end, start.elapsed()))
            });
            let mut v = Live::new(false);
            v.connect(&addr, "", "", "", &mut a)?;
            live_close(&mut v);
            let (end, took) = host.join().unwrap()?;
            ensure!(end == "peer ended session" && took < Duration::from_secs(3), "{end} after {took:?}");
            Ok(())
        })
    }

    // End is confirmed: the viewer's close returns once the host has heard
    // Leave, well before its 2 s limit.
    #[test]
    fn end_is_confirmed_at_once() -> Result<()> {
        within(Duration::from_secs(20), end_is_confirmed_at_once_body)
    }
    fn end_is_confirmed_at_once_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let mut a = vs.remove(0);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| -> Result<String> {
                let mut host = Live::new(true);
                host.listener.set(listener);
                let (end, _) = host_session_with(&mut host, &addr, &mut hs, Duration::from_secs(10), |_, _| {})?;
                Ok(end)
            });
            let mut v = Live::new(false);
            v.connect(&addr, "", "", "", &mut a)?;
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(500) {
                v.transport()?;
                thread::sleep(Duration::from_millis(2));
            }
            let t = Instant::now();
            live_close(&mut v);
            let took = t.elapsed();
            let end = host.join().unwrap()?;
            ensure!(end == "peer ended session" && took < Duration::from_millis(500), "{end}, closing took {took:?}");
            Ok(())
        })
    }

    // A host ends a session KEEP_MS after the viewer's last sign of life,
    // not later, and not after a shorter silence; live_silent_ms then says
    // how long the viewer has been quiet.
    #[test]
    fn a_host_waits_keep_ms_from_the_last_sign_of_life() -> Result<()> {
        within(Duration::from_secs(30), a_host_waits_keep_ms_from_the_last_sign_of_life_body)
    }
    fn a_host_waits_keep_ms_from_the_last_sign_of_life_body() -> Result<()> {
        let keep = crate::KEEP_MS as u64 * 1_000_000;
        for (quiet, ends) in [(keep - 4_000_000_000, false), (keep + 500_000_000, true)] {
            let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
            let mut a = vs.remove(0);
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| -> Result<(String, u64)> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    host.connect(&addr, "", "", "", &mut hs)?;
                    let (start, mut once) = (Instant::now(), true);
                    let end = loop {
                        // The viewer goes quiet after a second: as if it had
                        // been quiet for `quiet` already.
                        if start.elapsed() >= Duration::from_secs(1) && std::mem::take(&mut once) {
                            host.consent = clock() - quiet;
                        }
                        if start.elapsed() > Duration::from_secs(3) {
                            break "held".to_string();
                        }
                        if let Err(e) = host.step() {
                            break e.to_string();
                        }
                        thread::sleep(Duration::from_millis(2));
                    };
                    Ok((end, crate::ffi::live_silent_ms(&host)))
                });
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut a)?;
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(900) {
                    let _ = v.transport();
                    thread::sleep(Duration::from_millis(2));
                }
                let (end, silent) = host.join().unwrap()?;
                if ends {
                    ensure!(end == "UDP consent expired", "{end}");
                    ensure!(silent >= crate::KEEP_MS as u64, "{silent} ms");
                } else {
                    ensure!(end == "held", "{end}");
                }
                std::mem::forget(v);
                Ok(())
            })?;
        }
        Ok(())
    }

    // After 15 to 19 s without a word the connection counts as down (str0m).
    // The host waits for that viewer as for any that went quiet, not MEET_MS.
    #[test]
    fn a_viewer_that_was_there_is_waited_for() {
        for met in [false, true] {
            let mut t = crate::Timing { met, ..Default::default() };
            let listens = (1..=10_000).step_by(100).take_while(|ms| t.awaits(ms * 1_000_000)).count();
            assert_eq!(listens, if met { 100 } else { 61 });
        }
    }
    #[test]
    #[ignore = "takes half a minute"]
    fn a_real_pause_ends_a_session_only_after_the_usual_time() -> Result<()> {
        within(Duration::from_secs(60), a_real_pause_ends_a_session_only_after_the_usual_time_body)
    }
    fn a_real_pause_ends_a_session_only_after_the_usual_time_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        let mut a = vs.remove(0);
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| -> Result<(String, Duration, bool)> {
                let mut host = Live::new(true);
                host.listener.set(listener);
                host.connect(&addr, "", "", "", &mut hs)?;
                let (start, mut down) = (Instant::now(), false);
                loop {
                    if let Err(e) = host.step() {
                        return Ok((e.to_string(), start.elapsed(), down));
                    }
                    let up = host.link.as_ref().unwrap().peer.media_ready();
                    if host.timing.met && !up && !down {
                        println!("down after {:?}", start.elapsed());
                        down = true;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            });
            let mut v = Live::new(false);
            v.connect(&addr, "", "", "", &mut a)?;
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(1) {
                let _ = v.transport();
                thread::sleep(Duration::from_millis(2));
            }
            let (end, took, down) = host.join().unwrap()?;
            println!("{end} after {took:?}");
            ensure!(down && end == "UDP consent expired", "{end}, down: {down}");
            ensure!(took >= Duration::from_millis(crate::KEEP_MS as u64), "{took:?}");
            std::mem::forget(v);
            Ok(())
        })
    }

    // A viewer that gave its dial up after the exchange can't say Leave, as
    // nothing connects them yet. On 23 Dec 2026 the Windows PC kept its
    // monitors off for one for 30 s, while the viewer's next dial waited. Time
    // in which the host doesn't listen isn't counted.
    #[test]
    fn a_viewer_that_never_connects_doesnt_hold_the_host() -> Result<()> {
        within(Duration::from_secs(40), a_viewer_that_never_connects_doesnt_hold_the_host_body)
    }
    fn a_viewer_that_never_connects_doesnt_hold_the_host_body() -> Result<()> {
        let meet = Duration::from_millis(crate::MEET_MS);
        for busy in [Duration::ZERO, Duration::from_secs(3)] {
            let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
            let mut a = vs.remove(0);
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| -> Result<(String, Duration)> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    host.connect(&addr, "", "", "", &mut hs)?;
                    let start = Instant::now();
                    host.step()?;
                    thread::sleep(busy);
                    loop {
                        if let Err(e) = host.step() {
                            return Ok((e.to_string(), start.elapsed()));
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                });
                let mut v = Live::new(false);
                v.connect(&addr, "", "", "", &mut a)?;
                drop(v);
                let (end, took) = host.join().unwrap()?;
                ensure!(end == "viewer never arrived", "{end}");
                let least = meet + busy.saturating_sub(Duration::from_millis(300));
                ensure!(took >= least && took < least + Duration::from_millis(1500), "{took:?}, busy {busy:?}");
                Ok(())
            })?;
        }
        Ok(())
    }

    // How long a slow, lossy network needs until the connection is up, as the
    // host counts it (MEET_MS). One-way delay in ms, loss in a thousand each way.
    // ROUNDS=40 cargo test --release -p laminar-live --lib -- --ignored --nocapture first_connection_times
    #[test]
    #[ignore = "measures"]
    fn first_connection_times() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let rounds: usize = std::env::var("ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(20);
        let (listener, addr, hs, vs) = pair_viewers(1)?;
        drop(listener);
        let saved = |s: &Settings| (s.saved, s.length);
        let (hs, vs) = (saved(&hs), saved(&vs[0]));
        let with = |(saved, length)| {
            let mut s = settings(320, 240);
            s.saved = saved;
            s.length = length;
            s
        };
        let _ = addr;
        fn poor(delay: u64, loss: u32) {
            ice::DELAY_US.set(delay * 1000);
            ice::LOSS.set(loss);
            ice::SEED.set(rand::random::<u64>() | 1);
        }
        for (delay, loss) in [(5, 0), (100, 0), (100, 50), (100, 100), (150, 200), (300, 0), (300, 100), (300, 200), (500, 100)] {
            let mut times = thread::scope(|scope| -> Result<Vec<f64>> {
                let all: Vec<_> = (0..rounds)
                    .map(|_| {
                        scope.spawn(|| -> Result<f64> {
                            let listener = TcpListener::bind("127.0.0.1:0")?;
                            let addr = listener.local_addr()?.to_string();
                            let up = AtomicBool::new(false);
                            thread::scope(|scope| -> Result<f64> {
                                let viewer = scope.spawn(|| -> Result<()> {
                                    poor(delay, loss);
                                    let mut v = Live::new(false);
                                    v.connect(&addr, "", "", "", &mut with(vs))?;
                                    let start = Instant::now();
                                    while !up.load(SeqCst) && start.elapsed() < Duration::from_secs(25) {
                                        let _ = v.transport();
                                        thread::sleep(Duration::from_millis(1));
                                    }
                                    Ok(())
                                });
                                poor(delay, loss);
                                let mut host = Live::new(true);
                                host.listener.set(listener);
                                host.connect(&addr, "", "", "", &mut with(hs))?;
                                let start = Instant::now();
                                while !host.link.as_ref().unwrap().peer.media_ready() && start.elapsed() < Duration::from_secs(25) {
                                    let _ = host.transport();
                                    thread::sleep(Duration::from_millis(1));
                                }
                                let took = start.elapsed().as_secs_f64();
                                up.store(true, SeqCst);
                                viewer.join().unwrap()?;
                                Ok(took)
                            })
                        })
                    })
                    .collect();
                all.into_iter().map(|t| t.join().unwrap()).collect()
            })?;
            times.sort_by(f64::total_cmp);
            let at = |q: usize| times[(times.len() - 1) * q / 100];
            let late = times.iter().filter(|t| **t > crate::MEET_MS as f64 / 1000.).count();
            println!("{delay} ms each way, {loss} in 1000 lost: median {:.2} s, 90% {:.2}, longest {:.2}; {late} of {} over the limit", at(50), at(90), at(100), times.len());
        }
        Ok(())
    }

    // A slow link: the first dial takes 1.2 to 2 s to connect, so the
    // second (after 1 s) connects too. The host sees one session, no
    // takeover, no refused dial and no pairing guess used up.
    #[test]
    fn a_slow_first_dial_and_the_second_make_one_session() -> Result<()> {
        within(Duration::from_secs(40), a_slow_first_dial_and_the_second_make_one_session_body)
    }
    fn a_slow_first_dial_and_the_second_make_one_session_body() -> Result<()> {
        for slow in [1200, 1600, 2000] {
            let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
            let mut a = vs.remove(0);
            crate::session::dial_tests::SLOW.lock().unwrap().push((addr.parse()?, Duration::from_millis(slow)));
            thread::scope(|scope| -> Result<()> {
                let host = scope.spawn(|| -> Result<(String, u32, (u32, usize))> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    let (end, _) = host_session(&mut host, &addr, &mut hs, Duration::from_secs(2))?;
                    Ok((end, host.timing.dials.refusals(), host.gate.guesses()))
                });
                let start = Instant::now();
                let v = viewer_session(&addr, &mut a, false, Duration::from_secs(3));
                let took = start.elapsed();
                let (end, refused, (attempts, failures)) = host.join().unwrap()?;
                // The host closes first (held for 2 s): the viewer saw it end.
                ensure!(v.as_deref().is_ok_and(|e| e == pair::PEER_ENDED), "slow {slow}: viewer {v:?}");
                ensure!(end == "held", "slow {slow}: host ended with {end}");
                ensure!(refused == 0, "slow {slow}: {refused} dials refused");
                ensure!(attempts == 0 && failures == 0, "slow {slow}: guesses {attempts} {failures}");
                ensure!(took < Duration::from_secs(6), "slow {slow}: {took:?}");
                Ok(())
            })?;
        }
        Ok(())
    }

    // A takeover over a slow link (600 ms each way) still gets the session.
    #[test]
    fn a_takeover_over_a_slow_link_succeeds() -> Result<()> {
        within(Duration::from_secs(30), a_takeover_over_a_slow_link_succeeds_body)
    }
    fn a_takeover_over_a_slow_link_succeeds_body() -> Result<()> {
        use std::io::{Read, Write};
        let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
        let (mut a, mut b) = (vs.remove(0), vs.remove(0));
        let relay = TcpListener::bind("127.0.0.1:0")?;
        let via = relay.local_addr()?.to_string();
        // Each chunk arrives 600 ms after it was sent, in both directions.
        fn slow(mut from: TcpStream, mut to: TcpStream) {
            let (send, delayed) = std::sync::mpsc::channel::<(Instant, Vec<u8>)>();
            let writer = thread::spawn(move || {
                for (due, data) in delayed {
                    thread::sleep(due.saturating_duration_since(Instant::now()));
                    if to.write_all(&data).is_err() {
                        break;
                    }
                }
                let _ = to.shutdown(std::net::Shutdown::Both);
            });
            let mut buf = [0; 65536];
            while let Ok(n @ 1..) = from.read(&mut buf) {
                let due = Instant::now() + Duration::from_millis(600);
                if send.send((due, buf[..n].to_vec())).is_err() {
                    break;
                }
            }
            drop(send);
            let _ = writer.join();
        }
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| {
                let mut host = Live::new(true);
                host.listener.set(listener);
                host_session(&mut host, &addr, &mut hs, Duration::from_secs(10))?;
                host_session(&mut host, &addr, &mut hs, Duration::from_millis(300))
            });
            let watching =
                scope.spawn(|| viewer_session(&addr, &mut a, false, Duration::from_secs(14)));
            // The taker dials twice: the check, then the session itself.
            let relay = &relay;
            let addr = &addr;
            scope.spawn(move || -> Result<()> {
                for _ in 0..2 {
                    let (inbound, _) = relay.accept()?;
                    let outbound = TcpStream::connect(addr)?;
                    let (i2, o2) = (inbound.try_clone()?, outbound.try_clone()?);
                    thread::spawn(move || slow(i2, o2));
                    thread::spawn(move || slow(outbound, inbound));
                }
                Ok(())
            });
            thread::sleep(Duration::from_millis(500));
            let mut taker = Live::new(false);
            taker.takeover = true;
            taker.connect(&via, "", "", "", &mut b)?;
            assert_eq!(watching.join().unwrap()?, pair::TAKEN_OVER);
            live_close(&mut taker);
            host.join().unwrap()?;
            Ok(())
        })
    }

    // A socket that opens and sends nothing must not hold up a real
    // takeover behind it.
    #[test]
    fn an_idle_dial_does_not_block_a_takeover() -> Result<()> {
        within(Duration::from_secs(30), an_idle_dial_does_not_block_a_takeover_body)
    }
    fn an_idle_dial_does_not_block_a_takeover_body() -> Result<()> {
        let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
        let (mut a, mut b) = (vs.remove(0), vs.remove(0));
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| {
                let mut host = Live::new(true);
                host.listener.set(listener);
                host_session(&mut host, &addr, &mut hs, Duration::from_secs(6))?;
                host_session(&mut host, &addr, &mut hs, Duration::from_millis(300))
            });
            let watching =
                scope.spawn(|| viewer_session(&addr, &mut a, false, Duration::from_secs(8)));
            thread::sleep(Duration::from_millis(500));
            // More idle sockets than the host keeps waiting.
            let idle: Vec<_> = (0..24).map(|_| TcpStream::connect(&addr)).collect();
            thread::sleep(Duration::from_millis(100));
            let start = Instant::now();
            let mut taker = Live::new(false);
            taker.takeover = true;
            taker.connect(&addr, "", "", "", &mut b)?;
            assert!(start.elapsed() < Duration::from_millis(1500), "{:?}", start.elapsed());
            assert_eq!(watching.join().unwrap()?, pair::TAKEN_OVER);
            drop(idle);
            live_close(&mut taker);
            let _ = host.join().unwrap();
            Ok(())
        })
    }

    // A burst of forged takeover dials from one address ends nothing, runs
    // at most two checks at a time, and never stalls the session's loop.
    #[test]
    fn forged_takeover_flood_is_bounded() -> Result<()> {
        within(Duration::from_secs(30), forged_takeover_flood_is_bounded_body)
    }
    fn forged_takeover_flood_is_bounded_body() -> Result<()> {
        use std::io::Write;
        let (listener, addr, mut hs, mut vs) = pair_viewers(1)?;
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| {
                let mut host = Live::new(true);
                host.listener.set(listener);
                let mut checks = 0;
                let hold = Duration::from_secs(3);
                host_session_with(&mut host, &addr, &mut hs, hold, |host, _| {
                    host.consent = clock();
                    checks = checks.max(host.timing.dials.checks());
                })
                .map(|(end, longest)| (end, longest, checks))
            });
            let viewer =
                scope.spawn(|| viewer_session(&addr, &mut vs[0], false, Duration::from_secs(5)));
            thread::sleep(Duration::from_millis(500));
            let mut forged = Vec::new();
            for i in 0..if std::env::var_os("NOFLOOD").is_some() { 0 } else { 64u8 } {
                if let Ok(mut s) = TcpStream::connect(&addr) {
                    let _ = s.write_all(&[b'T', 0, 0, 0, 0, 0, 0, 0, i]);
                    let _ = s.write_all(&[i; 33]);
                    forged.push(s);
                }
            }
            let (end, longest, checks) = host.join().unwrap()?;
            eprintln!("FLOOD longest transport {longest:?}, {checks} checks at once");
            assert_eq!(end, "held", "a forged dial ended the session");
            assert!(longest < Duration::from_millis(5), "transport stalled {longest:?}");
            assert!(forged.is_empty() || (1..=2).contains(&checks), "{checks} checks at once");
            drop(forged);
            let _ = viewer.join().unwrap();
            Ok(())
        })
    }

    // A stranger (127.0.0.2) floods the host with silent connects,
    // half-sent dials and forged takeovers, as fast as it can: a paired
    // viewer (127.0.0.1) still takes over promptly, and the session's loop
    // never stalls. Needs a second loopback address, so Linux only in effect.
    #[cfg(unix)]
    #[test]
    fn a_paired_viewer_takes_over_through_a_flood() -> Result<()> {
        within(Duration::from_secs(40), a_paired_viewer_takes_over_through_a_flood_body)
    }
    #[cfg(unix)]
    fn a_paired_viewer_takes_over_through_a_flood_body() -> Result<()> {
        use std::io::Write;
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let stranger = std::net::Ipv4Addr::new(127, 0, 0, 2);
        let (listener, addr, mut hs, mut vs) = pair_viewers(2)?;
        let to = listener.local_addr()?;
        if connect_from(stranger, to).is_none() {
            eprintln!("no second loopback address here; skipped");
            return Ok(());
        }
        let (mut first, mut second) = (vs.remove(0), vs.remove(0));
        let (stop, started) = (AtomicBool::new(false), AtomicBool::new(false));
        thread::scope(|scope| -> Result<()> {
            let host = scope.spawn(|| -> Result<(String, Duration)> {
                let mut host = Live::new(true);
                host.listener.set(listener);
                let ended = host_session_with(&mut host, &addr, &mut hs, Duration::from_secs(20), |host, _| {
                    host.consent = clock();
                    started.store(true, SeqCst);
                })?;
                // The device that took over dials again at once. Forged
                // dials the flood left waiting fail first, as a host's loop
                // would try again after each.
                let t = Instant::now();
                while let Err(e) = host.connect(&addr, "", "", "", &mut hs) {
                    eprintln!("FLOOD host connect: {e}");
                    ensure!(t.elapsed() < Duration::from_secs(10), "the new viewer never got in");
                }
                live_close(&mut host);
                Ok(ended)
            });
            let old = scope.spawn(|| viewer_session(&addr, &mut first, false, Duration::from_secs(12)));
            // The flood starts once the first session runs: a dial still in
            // the waiting room is the flood's to evict, by design.
            let t = Instant::now();
            while !started.load(SeqCst) {
                ensure!(t.elapsed() < Duration::from_secs(10), "the first session never started");
                thread::sleep(Duration::from_millis(5));
            }
            let flood = scope.spawn(|| {
                let (mut held, mut n) = (std::collections::VecDeque::new(), 0u32);
                while !stop.load(SeqCst) {
                    let Some(mut s) = connect_from(stranger, to) else { continue };
                    let _ = match n % 3 {
                        0 => Ok(()),
                        1 => s.write_all(b"T\x00\x00"),
                        _ => s.write_all(&[b'T', 0, 0, 0, 0, 0, 0, 0, n as u8]).and_then(|_| s.write_all(&[n as u8; 33])),
                    };
                    held.push_back(s);
                    if held.len() > 200 {
                        held.pop_front();
                    }
                    n += 1;
                }
                n
            });
            thread::sleep(Duration::from_millis(500));
            // The new viewer stays a moment: one that leaves at once may be
            // gone before the host lets the old session go, and then it keeps it.
            let (t, stay) = (Instant::now(), Duration::from_millis(500));
            let taken = viewer_session(&addr, &mut second, true, stay);
            let took = t.elapsed().saturating_sub(stay);
            stop.store(true, SeqCst);
            let n = flood.join().unwrap();
            eprintln!("FLOOD {n} stranger connects; takeover took {took:?}");
            assert_eq!(taken?, "held");
            let (ended, longest) = host.join().unwrap()?;
            eprintln!("FLOOD longest transport {longest:?}");
            assert_eq!(ended, "another device took over");
            assert!(took < Duration::from_secs(3), "takeover took {took:?}");
            assert!(longest < Duration::from_millis(5), "transport stalled {longest:?}");
            assert_eq!(old.join().unwrap()?, pair::TAKEN_OVER);
            Ok(())
        })
    }

    // Pair two viewers with one host, start a session with the first, then
    // try every way a second dial can meet that busy session.
    #[test]
    fn a_paired_viewer_takes_over_and_others_cannot() -> Result<()> {
        within(Duration::from_secs(30), a_paired_viewer_takes_over_and_others_cannot_body)
    }
    fn a_paired_viewer_takes_over_and_others_cannot_body() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let mut host = Live::new(true);
        host.gate.ui.automatic = true;
        host.listener.set(listener);
        let mut hs = settings(320, 240);
        let mut paired = Vec::new();
        for _ in 0..2 {
            let mut vs = settings(320, 240);
            thread::scope(|scope| -> Result<()> {
                let viewer = scope.spawn(|| {
                    let mut v = Live::new(false);
                    v.connect(&addr, CODE, "", "", &mut vs)
                });
                host.connect(&addr, CODE, "", "", &mut hs)?;
                viewer.join().unwrap()?;
                live_close(&mut host);
                Ok(())
            })?;
            paired.push(vs);
        }
        let (mut first, mut second) = (paired.remove(0), paired.remove(0));
        // Keep consent fresh as pongs would: a silent session is a separate case.
        let listener = host.listener.take();
        drop(host);
        // Serve one session until it ends, or with `until_end` false only
        // until it starts.
        let serve = |host: &mut Live,
                     hs: &mut Settings,
                     fresh: &AtomicBool,
                     until_end: bool|
         -> Result<String> {
            host.connect(&addr, "", "", "", hs)?;
            if !until_end {
                live_close(host);
                return Ok(String::new());
            }
            let start = Instant::now();
            loop {
                ensure!(start.elapsed() < Duration::from_secs(20), "session never ended");
                if fresh.load(SeqCst) {
                    host.consent = clock();
                }
                if let Err(e) = host.transport() {
                    live_close(host);
                    return Ok(e.to_string());
                }
                thread::sleep(Duration::from_millis(2));
            }
        };
        let watch = |s: &mut Settings, takeover: bool| -> Result<String> {
            let mut v = Live::new(false);
            v.takeover = takeover;
            v.connect(&addr, "", "", "", s)?;
            if takeover {
                return Ok(String::new());
            }
            let start = Instant::now();
            loop {
                ensure!(start.elapsed() < Duration::from_secs(20), "viewer never ended");
                if let Err(e) = v.transport() {
                    live_close(&mut v);
                    return Ok(e.to_string());
                }
                thread::sleep(Duration::from_millis(2));
            }
        };
        let mut again = settings(320, 240);
        again.saved = first.saved;
        again.length = first.length;
        let fresh = AtomicBool::new(true);
        thread::scope(|scope| -> Result<()> {
            let server = scope.spawn(|| {
                let mut host = Live::new(true);
                if let Some(l) = listener {
                    host.listener.set(l);
                }
                let first_end = serve(&mut host, &mut hs, &fresh, true)?;
                fresh.store(false, SeqCst);
                let second_end = serve(&mut host, &mut hs, &fresh, true)?;
                serve(&mut host, &mut hs, &fresh, false)?;
                anyhow::Ok((first_end, second_end))
            });
            let old = scope.spawn(|| watch(&mut first, false));
            thread::sleep(Duration::from_millis(500));
            // An automatic reconnect never takes a live session.
            let mut v = Live::new(false);
            let mut copy = settings(320, 240);
            copy.saved = second.saved;
            copy.length = second.length;
            let refused = v.connect(&addr, "", "", "", &mut copy).unwrap_err();
            assert_eq!(refused.to_string(), pair::BUSY);
            // An unpaired device's takeover dial fails its exchange and ends nothing.
            {
                use std::io::Write;
                let mut forged = TcpStream::connect(&addr)?;
                forged.write_all(b"T\x00\x00\x00\x00\x00\x00\x00\x07")?;
                forged.write_all(&[7; 33])?;
                thread::sleep(Duration::from_millis(300));
            }
            // An unpaired device has no viewer to claim either.
            let mut stranger = settings(320, 240);
            let mut s = Live::new(false);
            s.takeover = true;
            assert!(s.connect(&addr, "", "", "", &mut stranger).is_err());
            assert!(!old.is_finished(), "an unpaired dial ended the session");
            // A person's own connect on the second paired viewer takes over.
            let new = scope.spawn(|| watch(&mut second, true));
            assert_eq!(old.join().unwrap()?, pair::TAKEN_OVER);
            new.join().unwrap()?;
            // That viewer goes silent without Leave. An unpaired dial still
            // ends nothing; the first viewer's automatic reconnect replaces it.
            thread::sleep(Duration::from_millis(3500));
            {
                use std::io::Write;
                let mut forged = TcpStream::connect(&addr)?;
                forged.write_all(b"V\x00\x00\x00\x00\x00\x00\x00\x07")?;
                forged.write_all(&[7; 33])?;
                thread::sleep(Duration::from_millis(300));
            }
            assert!(!server.is_finished(), "an unpaired dial replaced a silent viewer");
            let mut back = Live::new(false);
            back.connect(&addr, "", "", "", &mut again)?;
            let (first_end, second_end) = server.join().unwrap()?;
            assert_eq!(first_end, "another device took over");
            assert_eq!(second_end, "silent peer replaced by a new dial");
            Ok(())
        })
    }

    #[test]
    fn maximum_pong_count_does_not_overflow() -> Result<()> {
        let mut live = Live::new(true);
        let now = clock();
        live.timing.ping = now;
        live.handle(Message::Pong(now, now, now, u64::MAX))?;
        assert_eq!(live.timing.loss, 10000);
        Ok(())
    }
}

#[test]
fn setup_retries_are_interleaved_and_bounded() -> Result<()> {
    let mut t = Timing::default();
    let addr = "127.0.0.1:4000".parse()?;
    let addr = (addr, addr);
    t.setup_packet(0, addr, &[22, 1], false)?;
    t.setup_packet(1, addr, &[22, 2], false)?;
    assert!(t.setup.iter().map(|p| p.0).is_sorted());
    assert!(t.setup.iter().map(|p| p.2[1]).eq([1, 2, 1, 2, 1, 2]));
    for _ in 0..50 {
        if t.setup_packet(2, addr, &[22, 3], true).is_err() {
            assert!(t.setup.len() <= 128);
            return Ok(());
        }
    }
    panic!("unbounded setup queue")
}

#[test]
fn uploads_require_recent_healthy_control() {
    let mut timing = Timing::default();
    assert!(!timing.upload_ready(1));
    timing.update(1, 2, 3, 4);
    assert!(timing.upload_ready(5));
    assert!(!timing.upload_ready(2_000_000_000));
    timing.loss = 301;
    assert!(!timing.upload_ready(5));
    timing.loss = 0;
    timing.rtt = 125_000_000;
    assert!(!timing.upload_ready(5));
}
#[test]
fn offset_uses_fastest_round_trip() {
    let mut t = Timing::default();
    t.update(100, 115, 119, 114);
    assert_eq!((t.rtt, t.offset), (10, 10));
    t.update(200, 260, 270, 280);
    assert_eq!((t.rtt, t.offset), (70, 10));
    t.update(300, 290, 291, 305);
    assert_eq!(t.offset, -12);
}
#[test]
fn a_clock_that_is_being_set_is_followed() {
    // As between a Deck and its host: 4 ms a second, and round trips of 3 to 20 ms.
    let mut t = Timing::default();
    for i in 0..300u64 {
        let now = 10_000_000_000 + i * 300_000_000;
        let drift = i * 1_200_000;
        let trip = if i % 7 == 0 { 3_000_000 } else { 16_000_000 + i % 5 * 1_000_000 };
        let there = now + trip / 2 + drift;
        t.update(now, there, there, now + trip);
        let off = (t.offset - drift as i64).unsigned_abs();
        assert!(off <= trip / 2, "{i}: {off} ns off");
    }
}
#[test]
fn offset_follows_clocks_that_drift_apart() {
    // 7 us a second, as between two computers here, for 90 minutes. The round
    // trip is 1 to 5 ms, with one of 0.2 ms at the start.
    let mut t = Timing::default();
    for second in 1..5400u64 {
        let (now, ahead) = (second * 1_000_000_000, second * 7_000);
        let trip = if second == 5 { 200_000 } else { 1_000_000 + second * 7_919 % 41 * 100_000 };
        // All of the delay above the shortest is on the way back.
        let there = now + ahead + trip.min(1_000_000) / 2;
        t.update(now, there, there, now + trip);
        let error = t.offset.abs_diff(ahead as i64);
        assert!(second < 60 || error < 1_000_000, "{error} ns off after {second} s");
    }
}
#[test]
fn capture_ignores_padding_and_detects_partial_edge_tiles() -> Result<()> {
    let mut l = Live::new(true);
    l.tx = engine(Tx::create(&[], &mut Costs::default()))?;
    l.w = 66;
    l.h = 66;
    let mut data = vec![0; 280 * 66];
    l.frame(&data, 280, 1, 0, None)?;
    data[279] = 7;
    l.frame(&data, 280, 2, 0, None)?;
    assert_eq!(l.latest.id, 1);
    data[280 * 65 + 263] = 8;
    l.frame(&data, 280, 3, 0, None)?;
    assert_eq!(l.latest.id, 2);
    // The host is told whether anything differed.
    assert_eq!(unsafe { live_frame(&mut l, data.as_ptr(), 280, 4, 0) }, 1);
    data[4] = 9;
    assert_eq!(unsafe { live_frame(&mut l, data.as_ptr(), 280, 5, 0) }, 2);
    Ok(())
}

/// A host that compares on the graphics card must get what the comparison here finds.
#[test]
fn a_hosts_own_map_gives_the_same_damage() -> Result<()> {
    let (w, h) = (200u32, 130u32);
    let mut l = Live::new(true);
    l.tx = engine(Tx::create(&[], &mut Costs::default()))?;
    (l.w, l.h) = (w, h);
    let bytes = |x: u32, y: u32| ((y * w + x) * 4) as usize;
    let map = |old: &[u8], new: &[u8]| {
        let mut map = vec![0; 4 * 3];
        for (i, _) in old.iter().zip(new).enumerate().filter(|(_, (a, b))| a != b) {
            let (x, y) = (i as u32 / 4 % w, i as u32 / 4 / w);
            map[(y / 64 * 4 + x / 64) as usize] += 1;
        }
        map
    };
    let mut sent = vec![0; bytes(0, h)];
    let mut now = sent.clone();
    l.frame(&now, bytes(w, 0), 1, 0, Some((0, &[0; 12])))?;
    assert_eq!(l.latest.id, 1, "the first picture is sent whatever the map says");
    let mut since = 1;
    for (t, x, y) in [(2, 0, 0), (3, 64, 63), (4, 199, 129), (5, 191, 128), (6, 63, 64)] {
        now[bytes(x, y) + t as usize % 3] ^= 1;
        let m = map(&sent, &now);
        let dirty = l.tx.desktop_damage(w, h, &now, bytes(w, 0), false);
        assert_eq!(dirty.len(), 1);
        assert_eq!(l.tx.mapped_damage(w, h, since, &m), Some(dirty));
        assert_eq!(l.tx.mapped_damage(w, h, since + 1, &m), None);
        assert_eq!(l.tx.mapped_damage(w, h, 0, &m), None);
        l.frame(&now, bytes(w, 0), t, 0, Some((since, &m)))?;
        assert_eq!(l.tx.source_pixels(), now);
        assert_eq!(l.latest.crc, crc32fast::hash(&now));
        (since, sent) = (t, now.clone());
    }
    // A picture against one that was never sent: the map is ignored.
    now[0] ^= 1;
    l.frame(&now, bytes(w, 0), 7, 0, Some((99, &[0; 12])))?;
    assert_eq!(l.latest.id, 7);
    // A resumed session shows the viewer's own pixels, not the last capture.
    engine(l.tx.reshape(&[0; 8 * 12], w as usize, h as usize))?;
    assert_eq!(l.tx.mapped_damage(w, h, 7, &[0; 12]), None);
    assert_eq!(l.tx.source_sum(super::clock()), crc32fast::hash(l.tx.source_pixels()));
    l.frame(&now, bytes(w, 0), 8, 0, None)?;
    assert_eq!(l.tx.source_pixels(), now);
    assert_eq!(l.latest.crc, crc32fast::hash(&now));
    Ok(())
}

// The sprite is reliable. Coordinates ride existing SRTP stamps and
// periodic reliable pongs, so motion on a still screen costs no packets.
#[test]
fn desktop_fit_fails_phone_reference() {
    let reference = 9. * 3.;
    assert_eq!(live_readable(9., (2556_f32 / 1280.).min(1179. / 800.), reference), 0);
    assert_eq!(live_readable(27., 1., reference), 1);
    assert_eq!(live_readable(0., 1., reference), 0);
    assert_eq!(live_readable(27., 0.8, reference), 0);
}

#[test]
fn first_key_and_single_capture_after_idle() -> Result<()> {
    first_key(false, false)
}

#[test]
fn first_key_bypasses_blocked_ordered_sender() -> Result<()> {
    first_key(true, false)
}

#[test]
fn first_key_recovers_after_lost_burst() -> Result<()> {
    first_key(true, true)
}

/// Both logs must hold the first picture's whole path, in order.
#[cfg(test)]
fn timed(dir: &std::path::Path) -> Result<()> {
    let row = |side: &str| -> Result<BTreeMap<String, u64>> {
        let text = crate::frames::expand(&dir.join(format!("5.{side}")))?;
        let columns = text.lines().nth(1).context("no columns")?.split(',');
        let row = text.lines().find(|l| l.starts_with("1,1,")).context("no first picture")?;
        let n = |v: &str| v.parse::<i64>().unwrap_or(0) as u64;
        Ok(columns.map(str::to_owned).zip(row.split(',').map(n)).collect())
    };
    let (host, viewer) = (row("host")?, row("viewer")?);
    let path = |r: &BTreeMap<String, u64>, names: &[&str]| {
        let t: Vec<_> = names.iter().map(|n| r[*n]).collect();
        assert!(t[0] > 0 && t.is_sorted(), "{names:?} {t:?}");
    };
    // One process, one clock.
    path(&host, &["capture", "submitted", "encode_start", "encoded", "first_send", "last_send"]);
    path(
        &viewer,
        &["capture", "first_read", "last_read", "decoding", "decoded", "submitted", "shown"],
    );
    assert_eq!(host["capture"], viewer["capture"]);
    assert_eq!(host["packets"], viewer["packets"]);
    assert_eq!(host["sent_bytes"], host["sent_bytes"].max(viewer["read_bytes"]));
    assert!(host["last_send"] <= viewer["last_read"]);
    // Each side's second file: the header, and a closing row at the end.
    for (side, role) in [("host", 0u8), ("viewer", 1)] {
        let b = std::fs::read(dir.join(format!("5.{side}.seconds")))?;
        assert!(b.len() >= 64 + 96 && (b.len() - 64) % 96 == 0, "{side} {}", b.len());
        assert_eq!((&b[0..4], b[8]), (&b"LMS1"[..], role));
        assert_ne!(u32::from_le_bytes(b[40..44].try_into()?), 0, "{side} width");
        assert_ne!(u32::from_le_bytes(b[52..56].try_into()?), 0, "{side} end");
        let last = &b[b.len() - 96..];
        assert_eq!(u32::from_le_bytes(last[0..4].try_into()?), u32::MAX);
        assert!(u16::from_le_bytes([last[8], last[9]]) > 0, "{side} frames");
        let events = std::fs::read_to_string(dir.join(format!("5.{side}.events")))?;
        assert!(events.starts_with("hardware,"), "{events}");
        assert!(events.contains(&format!("side={side},")), "{events}");
    }
    Ok(())
}

#[cfg(test)]
fn first_key(block: bool, lose_first: bool) -> Result<()> {
    use std::thread;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let mut client = Live::new(false);
    let mut host = Live::new(true);
    let mut settings = Settings {
        width: 201,
        height: 420,
        scale: 3,
        relay: 0,
        mirror: 0,
        pc_screen: 0,
        phone_session: 0,
        saved: [0; 8192],
        length: 0,
    };
    let server = thread::spawn(move || {
        Pair::open(
            listener.accept()?.0,
            true,
            &[],
            "12345678",
            "",
            Hello::default(),
            (
                gate::Ui { automatic: true, ..Default::default() },
                Some(Instant::now() + Duration::from_secs(60)),
            ),
        )
    });
    client.open(&address.to_string(), "12345678", "", "", &mut settings)?;
    let (pair, remote) = server.join().unwrap()?;
    // The viewer's log says whether it offered AV1, which no host offers back.
    #[cfg(target_vendor = "apple")]
    assert_eq!(client.offered_av1, laminar_laminar::av1_supported());
    assert!(!client.negotiated.has(caps::Capability::Av1));
    if !block {
        host.timing.ping = clock();
        host.consent -= 6_000_000_000;
    }
    host.link = Some(pair);
    host.w = remote.width;
    host.h = remote.height;
    host.tx = engine(Tx::create(&[], &mut Costs::default()))?;
    // This fixture pairs with an empty, pre-native capability set.
    host.tx.start_stream(host.w, host.h, false, false, false);
    let mut pixels = vec![255; host.w as usize * host.h as usize * 4];
    let mut base = vec![0; pixels.len()];
    let mut movie = base.clone();
    let mut idle = None;
    let mut sent = false;
    let mut submitted = false;
    let mut lost = false;
    let logs = tempfile::tempdir()?;
    host.log_frames(logs.path(), 5);
    client.log_frames(logs.path(), 5);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        // After submission no video, tile or repair can leave this queue.
        let ready = if block && submitted {
            if lost {
                host.retry_edit(clock())?;
            }
            host.flush()?;
            false
        } else {
            host.step()? > 0
        };
        client.step()?;
        if lose_first && !lost && client.timing.edits.drain(..).next().is_some() {
            lost = true;
        }
        if ready && host.latest.id == 0 {
            assert_eq!(live_controlling(&mut host, 1), 1);
            assert_eq!(live_locked(&mut host, true, Some(true)), 1);
            host.frame(&pixels, 804, clock(), 6, None)?;
        }
        let mut sample = Sample::default();
        if client.layers(&mut base, &mut movie, &mut sample)? > 0 {
            client.frames.shown(sample.generation, clock(), clock());
            if submitted && base == pixels {
                live_close(&mut host);
                live_close(&mut client);
                timed(logs.path())?;
                assert_eq!((sample.controlling, sample.locked), (1, 1));
                if !block {
                    assert_eq!(host.timing.pong, 0);
                    assert!(host.timing.challenge.is_none());
                    assert!(clock() - host.consent < 4_000_000_000);
                }
                if block {
                    assert_eq!(sample.exact, 0);
                    assert_eq!(sample.generation, 0x8000_0002);
                    assert_eq!(client.rx.generation(), 1);
                    assert_eq!(lost, lose_first);
                    assert_eq!(host.timing.retry_edit.is_none(), lost);
                    // A late refinement overwrites the staging buffer
                    // before the next key arrives. Both glyphs must survive.
                    let old = pixels.clone();
                    pixels[1300] = 0;
                    let r = Rect { x: 0, y: 0, width: 201, height: 420 };
                    let packet = edit::Edit::encode(
                        &old,
                        &pixels,
                        804,
                        201,
                        &[r],
                        Stamp { id: 3, ..Default::default() },
                    )?
                    .unwrap();
                    client.timing.edits.push_back(edit::Edit::read(&packet, 201, 420)?.unwrap());
                    base.fill(255);
                    assert_eq!(client.layers(&mut base, &mut movie, &mut sample)?, 1);
                    assert_eq!(base, pixels);
                }
                return Ok(());
            }
            if base == pixels {
                idle = Some(Instant::now());
            }
        }
        if !sent && idle.is_some_and(|t| t.elapsed() > Duration::from_millis(600)) {
            let mut key = Action { kind: 4, key: 120, ..Default::default() };
            assert_eq!(live_input(&mut client, &mut key), 1);
            sent = true;
        }
        let mut event = Action::default();
        if live_input(&mut host, &mut event) > 0 {
            assert_eq!((event.kind, event.key), (4, 120));
            if block {
                assert_eq!(client.timing.presented, 1);
                assert_ne!(host.timing.keyboard_at, 0);
            }
            pixels[1234] = 0;
            host.frame(&pixels, 804, clock(), 6, None)?;
            submitted = true;
        }
        thread::sleep(Duration::from_micros(250));
    }
    anyhow::bail!("first key sent={sent}, changed capture submitted={submitted}")
}

#[test]
fn consent_requires_recent_unique_response() {
    let mut t = Timing { ping: 400, ..Default::default() };
    assert!(!t.accept_echo(0, 0));
    t.challenge = Some(400);
    assert!(!t.accept_echo(399, 500));
    assert!(!t.accept_echo(400, 300));
    assert!(!t.accept_echo(400, 5_000_000_400));
    assert!(t.accept_echo(400, 500));
    assert!(!t.accept_echo(400, 501));
    assert!(!t.accepts(399, 500));
    assert!(!t.accepts(400, 5_000_000_400));
    assert!(t.accepts(400, 500));
    t.update(400, 420, 430, 500);
    assert!(!t.accepts(400, 501));
    let mut host = Live::new(true);
    host.consent -= (u64::from(crate::KEEP_MS) + 1_000) * 1_000_000;
    assert_eq!(host.step().unwrap_err().to_string(), "UDP consent expired");
}

#[test]
fn resumed_unchanged_frame_gets_new_scene_and_clock() -> Result<()> {
    let mut host = Live::new(true);
    host.w = 128;
    host.h = 128;
    let frame = vec![255; 128 * 128 * 4];
    host.frame(&frame, 512, 1, 3, None)?;
    host.waiting_capture = true;
    host.frame(&frame, 512, 2, 1, None)?;
    assert!(!host.waiting_capture);
    assert_eq!((host.latest.id, host.latest.capture, host.latest.scene), (2, 2, 1));
    Ok(())
}

#[test]
fn a_session_without_an_encoder_tells_the_viewer_to_dial_again() -> Result<()> {
    struct Broken;
    impl laminar_laminar::SurfaceEncoder for Broken {
        fn encode(
            &mut self,
            _: usize,
            _: usize,
            _: bool,
            _: laminar_laminar::VideoSettings,
            _: &[u8],
            _: usize,
        ) -> laminar_laminar::api::Result<(Vec<u8>, u8)> {
            Err(-3)
        }
    }
    // Simulated time. Nobody sends receipts here, so a busy computer that took
    // 100 ms a step ran into the wait for them before the second was over.
    let start = 1_000_000_000;
    SIM_TIME.set(start);
    let mut host = Live::new(true);
    (host.w, host.h) = (128, 128);
    host.tx = engine(Tx::create(&[], &mut Costs::default()))?;
    host.tx.start_stream(128, 128, true, true, true);
    host.tx.surface_encoder(Box::new(Broken), false);
    ensure!(host.tx.start_capture(true));
    let mut frame = vec![255u8; 128 * 128 * 4];
    let mut buf = [0; 2048];
    let mut seed = 7u32;
    let end = loop {
        ensure!(clock() < start + 3_000_000_000, "went on without an encoder");
        // Plain pictures can go out as exact pages, without an encoder.
        for px in frame.as_chunks_mut::<4>().0 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *px = seed.to_le_bytes();
        }
        host.frame(&frame, 128 * 4, clock(), 1, None)?;
        for _ in 0..16 {
            SIM_TIME.set(clock() + 1_000_000);
            while host.endpoint(None, &mut buf).is_ok_and(|n| n > 0) {}
        }
        if host.ended.is_some() {
            break clock() - start;
        }
    };
    assert_eq!(host.ended, Some(Ended::Restarting));
    assert!((1_000_000_000..1_500_000_000).contains(&end), "{end}");
    Ok(())
}

/// A host and a viewer with a simulated clock and no link, to deliver edits
/// and pictures in any order.
#[cfg(test)]
struct Overtaken {
    host: Live,
    viewer: Live,
    base: Vec<u8>,
    movie: Vec<u8>,
    sample: Sample,
}
#[cfg(test)]
impl Overtaken {
    const W: usize = 512;
    fn new() -> Result<Self> {
        let (mut host, mut viewer) = (Live::new(true), Live::new(false));
        let side = Self::W as u32;
        for l in [&mut host, &mut viewer] {
            (l.w, l.h) = (side, side);
        }
        SIM_TIME.set(1_000_000_000);
        host.tx = engine(Tx::create(&[], &mut Costs::default()))?;
        host.tx.start_stream(side, side, false, false, false);
        let stream = Stream { width: side, height: side, surface_id: 1 };
        viewer.rx = engine(Rx::create(stream, &mut Costs::default()))?;
        viewer.rx.direct_video();
        let base = vec![0; Self::W * Self::W * 4];
        Ok(Self { host, viewer, movie: base.clone(), base, sample: Sample::default() })
    }
    fn wait(ms: u64) {
        SIM_TIME.set(clock() + ms * 1_000_000);
    }
    /// The left half in one shade, and marks on the white right half.
    fn picture(shade: u8, marks: &[(usize, usize)]) -> Vec<u8> {
        let mut p = vec![255u8; Self::W * Self::W * 4];
        for row in p.chunks_exact_mut(Self::W * 4) {
            for px in row[..Self::W * 2].as_chunks_mut::<4>().0 {
                *px = [shade, shade, shade, 255];
            }
        }
        for &(x, y) in marks {
            for y in y..y + 16 {
                p[(y * Self::W + x) * 4..][..32].as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);
            }
        }
        p
    }
    /// Captures a picture. Returns its edit.
    fn capture(&mut self, p: &[u8], key: bool) -> Result<Option<Vec<u8>>> {
        Self::wait(1);
        self.host.timing.keyboard_at = if key { clock() } else { 0 };
        self.host.frame(p, Self::W * 4, clock(), 1, None)?;
        let sent = std::mem::take(&mut self.host.timing.datagrams);
        Ok(sent.into_iter().find(|e| e.starts_with(b"LM-edit-1")))
    }
    /// All packets of the latest capture.
    fn coded(&mut self) -> Result<Vec<Vec<u8>>> {
        let (mut out, mut buf) = (Vec::new(), [0; 2048]);
        for _ in 0..50 {
            Self::wait(1);
            let n = self.host.endpoint(None, &mut buf)?;
            if n > 0 {
                out.push(buf[..n].to_vec());
            }
        }
        Ok(out)
    }
    /// Delivers packets and shows what they give, if anything.
    fn deliver(&mut self, packets: &[Vec<u8>]) -> Result<i32> {
        let mut buf = [0; 2048];
        for p in packets {
            Self::wait(1);
            self.viewer.receive_packet(p, clock())?;
            let n = self.viewer.endpoint(None, &mut buf)?;
            if n > 0 {
                self.host.receive_packet(&buf[..n], clock())?;
            }
        }
        self.viewer.layers(&mut self.base, &mut self.movie, &mut self.sample)
    }
    /// The right half is exact. The left half may be video.
    fn check(&self, want: &[u8], what: &str) {
        let w = self.sample.movie_width as usize;
        assert!(w == 0 || w == Self::W);
        for (i, want) in want.chunks_exact(4).enumerate() {
            let video = w != 0 && self.movie[i * 4 + 3] != 0;
            let got = &if video { &self.movie } else { &self.base }[i * 4..][..4];
            let (x, y) = (i % Self::W, i / Self::W);
            let near = if x < Self::W / 2 { 4 } else { 0 };
            assert!(
                got.iter().zip(want).all(|(a, b)| a.abs_diff(*b) <= near),
                "{what}: {got:?} for {want:?} at {x}, {y}"
            );
        }
    }
}

/// An edit can overtake the pictures before it. Those are still shown when
/// they arrive, under the edit: its pixels must never go back to older ones.
#[test]
fn an_older_picture_is_shown_under_a_newer_edit() -> Result<()> {
    let mut o = Overtaken::new()?;
    let picture = Overtaken::picture;
    o.capture(&picture(255, &[]), false)?;
    let first = o.coded()?;
    assert_eq!(o.deliver(&first)?, 1);
    assert_eq!(o.sample.id, 1);
    o.check(&picture(255, &[]), "the first picture");

    // A large change, then two keys. The edits arrive first. One more edit has
    // no tile in the pictures, as when the host leaves out a busy column.
    let (busy, keys) = ((330, 300), [(400, 100), (412, 100)]);
    let area = Rect { x: 330, y: 300, width: 8, height: 16 };
    let stamp = Stamp { id: 2, capture: clock(), ..Default::default() };
    let w = Overtaken::W;
    let old = picture(255, &[]);
    let e = edit::Edit::encode(&old, &picture(255, &[busy]), w * 4, w, &[area], stamp)?;
    o.viewer.receive_packet(&e.unwrap(), clock())?;
    let mut late = Vec::new();
    for n in 0..3 {
        let e = o.capture(&picture(90, &keys[..n]), true)?;
        late.push(o.coded()?);
        assert_eq!(e.is_some(), n > 0);
        if let Some(e) = e {
            assert_eq!(o.deliver(&[e])?, 1);
            assert_eq!(o.sample.id, n as u64 + 2);
            let marks = [&[busy], &keys[..n]].concat();
            o.check(&picture(255, &marks), "the edit");
        }
    }
    assert_eq!(o.viewer.timing.presented, 4);
    for (packets, id) in late.iter().zip(2..) {
        assert!(!packets.is_empty());
        let shown = o.deliver(packets)?;
        assert_eq!((shown, o.sample.id), (1, id), "picture {id} wasn't shown");
        // Logged as the picture, not as the edit on top.
        assert!(o.sample.generation < 0x8000_0000);
        let mut marks = keys.to_vec();
        if id < 4 {
            marks.push(busy);
        }
        o.check(&picture(90, &marks), &format!("picture {id}"));
        // The keys' tile has come with picture 3, the busy column never does.
        let kept: Vec<_> =
            o.viewer.timing.edits.iter().map(|e| (e.stamp.id, e.area.x / 64)).collect();
        assert!(!kept.contains(&(3, 6)) || id < 3, "{kept:?}");
        assert_eq!((kept.contains(&(2, 5)), kept.is_empty()), (id < 4, id == 4), "{kept:?}");
    }
    SIM_TIME.set(0);
    Ok(())
}

/// A mark can come and go before a picture is coded. Its tile is then as the
/// viewer has it, so it is never sent. The mark's edit must go all the same,
/// even while a newer edit is always ahead of its picture.
#[test]
fn a_mark_that_vanished_does_not_stay_behind_newer_edits() -> Result<()> {
    let mut o = Overtaken::new()?;
    let picture = Overtaken::picture;
    o.capture(&picture(255, &[]), false)?;
    let first = o.coded()?;
    o.deliver(&first)?;

    let gone = (330, 300);
    let mark = o.capture(&picture(255, &[gone]), true)?.unwrap();
    let marked = clock();
    Overtaken::wait(10);
    // The edit that would take it away again is lost.
    o.capture(&picture(255, &[]), true)?;
    assert_eq!(o.deliver(&[mark])?, 1);
    o.check(&picture(255, &[gone]), "the mark");
    let mut late = VecDeque::from([(clock(), o.coded()?)]);
    let (mut keys, mut checked) = (Vec::new(), 0);
    for n in 0..40 {
        keys.push((400 + n % 8 * 12, 10 + n / 8 * 20));
        let e = o.capture(&picture(255, &keys), true)?.unwrap();
        let captured = clock();
        late.push_back((captured, o.coded()?));
        o.deliver(&[e])?;
        // Each picture comes two edits after its own.
        if late.len() > 2 {
            let (captured, packets) = late.pop_front().unwrap();
            o.deliver(&packets)?;
            if captured - marked >= 250_000_000 {
                checked += 1;
                assert!(o.viewer.timing.edits.back().is_some(), "no edit is ahead");
                o.check(&picture(255, &keys), &format!("after key {n}"));
            }
        }
    }
    assert!(checked > 30, "{checked}");
    SIM_TIME.set(0);
    Ok(())
}

#[test]
fn captures_replaced_before_encoding_are_logged() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut host = Live::new(true);
    host.log_frames(dir.path(), 1797900000000011);
    (host.w, host.h) = (128, 128);
    host.tx = engine(Tx::create(&[], &mut Costs::default()))?;
    host.tx.start_stream(128, 128, false, false, false);
    let mut frame = vec![255u8; 128 * 128 * 4];
    let mut buf = [0; 2048];
    for burst in [1, 3] {
        for _ in 0..burst {
            frame[0] = frame[0].wrapping_add(1);
            host.frame(&frame, 512, clock(), 1, None)?;
        }
        let g = host.tx.generation();
        while host.tx.generation() == g {
            host.endpoint(None, &mut buf)?;
        }
    }
    drop(host);
    let csv = crate::frames::expand(&dir.path().join("1797900000000011.host"))?;
    let rows: Vec<_> = csv.lines().filter(|l| l.contains(",replaced-")).collect();
    assert!(rows.len() == 1 && rows[0].starts_with("d,"), "{csv}");
    assert!(rows[0].contains(",replaced-2,"), "{csv}");
    // The decision log's 22 columns after `d,`.
    assert_eq!(rows[0].split(',').count(), 23);
    Ok(())
}

#[test]
fn a_picture_logs_when_it_was_drawn_or_that_a_timer_found_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut host = Live::new(true);
    host.log_frames(dir.path(), 1797900000000012);
    ffi::live_drawn(&mut host, 9_000_000, 7_100_000, 2);
    ffi::live_drawn(&mut host, 9_500_000, 0, 1);
    drop(host);
    let csv = crate::frames::expand(&dir.path().join("1797900000000012.host"))?;
    let rows: Vec<_> = csv.lines().filter(|l| l.contains(",drawn-") || l.contains(",found,")).collect();
    assert_eq!(rows.len(), 2, "{csv}");
    let cells: Vec<Vec<_>> = rows.iter().map(|r| r.split(',').collect()).collect();
    assert_eq!((cells[0][2], cells[0][7]), ("drawn-1900/2", "9000000"));
    assert_eq!((cells[1][2], cells[1][7]), ("found", "9500000"));
    // The decision log's 22 columns after `d,`, in order.
    assert!(cells.iter().all(|c| c.len() == 23) && cells[0][1] <= cells[1][1], "{csv}");
    Ok(())
}

#[test]
fn reject_unbounded_or_unknown_input() {
    let mut a = Action { kind: 8, x: 65535, modifiers: 15, ..Action::default() };
    assert!(a.valid());
    a.x += 1;
    assert!(!a.valid());
    a.kind = 3;
    a.x = i32::MIN;
    a.phase = 1;
    assert!(!a.valid());
    a.x = 12;
    assert!(a.valid());
    a.momentum = 1;
    assert!(!a.valid());
    a.kind = 9;
    a.key = 53;
    assert!(a.valid());
    a.key = 99;
    assert!(a.valid());
    for key in [55, 115, 116, 117, 119, 121] {
        a.key = key;
        assert!(a.valid());
    }
    for kind in [2, 6, 7] {
        for key in 0..=6 {
            assert_eq!(Action { kind, key, ..a }.valid(), key <= 4);
        }
    }
    a.key = 102;
    assert!(!a.valid());
    a.kind = 2;
    a.modifiers = 16;
    assert!(!a.valid());
}

#[test]
fn stale_input_cannot_escape_a_closed_channel() {
    let mut host = Live::new(true);
    host.inputs.push_back(Action { kind: 2, ..Default::default() });
    assert_eq!(live_input(&mut host, &mut Action::default()), 0);
}

#[test]
fn admin_front_requires_both_ends_and_reports_the_first_state() -> Result<()> {
    use caps::Capability::AdminFront;
    extern "C" fn high() -> bool { true }
    extern "C" fn ordinary() -> bool { false }
    SIM_TIME.set(1);
    for (reports, reads) in [(true, false), (false, true), (true, true)] {
        let mut host = Live::new(true);
        let mut viewer = Live::new(false);
        host.adapter.locked = Some(ordinary);
        host.adapter.asking = Some(ordinary);
        if reports {
            host.adapter.admin_front = Some(ordinary);
        }
        let mut offered = viewer.capabilities(false, false);
        assert!(offered.has(AdminFront));
        if !reads {
            offered.remove(AdminFront);
        }
        host.negotiated = host.capabilities(false, false).common(offered);
        viewer.negotiated = host.negotiated;
        let both = reports && reads;
        assert_eq!(host.negotiated.has(AdminFront), both);
        let mut sample = Sample::default();
        for (on, changed) in [(false, true), (true, true), (true, false), (false, true)] {
            if reports {
                host.adapter.admin_front = Some(if on { high } else { ordinary });
            }
            assert_eq!(ffi::live_locked(&mut host, false, Some(false)), 1);
            assert_eq!(host.timing.pending.len(), usize::from(both && changed));
            if let Some(msg) = host.timing.pending.pop_front() {
                assert!(matches!(msg, Message::AdminFront(value) if value == on));
                viewer.handle(msg)?;
            }
            viewer.layers(&mut [], &mut [], &mut sample)?;
            assert_eq!(sample.admin_front, u32::from(on && both));
            assert_eq!(sample.locked, 0);
        }
        if both {
            host.adapter.admin_front = Some(high);
            for (locked, asks, says) in [(false, false, 0), (true, true, 2), (true, false, 1), (false, false, 0)] {
                assert_eq!(ffi::live_locked(&mut host, locked, Some(asks)), 1);
                while let Some(msg) = host.timing.pending.pop_front() {
                    viewer.handle(msg)?;
                }
                viewer.layers(&mut [], &mut [], &mut sample)?;
                assert_eq!((sample.locked, sample.admin_front), (says, u32::from(!locked)));
            }
        }
    }
    SIM_TIME.set(0);
    Ok(())
}

#[test]
fn lock_updates_are_independent_of_control() -> Result<()> {
    let mut client = Live::new(false);
    let mut host = Live::new(true);
    for on in [true, false] {
        client.handle(Message::Locked(on))?;
        assert_eq!(client.timing.locked, on);
        assert!(!client.timing.controlling);
        host.handle(Message::Locked(on))?;
        assert!(!host.timing.locked);
    }
    // A viewer hears which of the two it is, and forgets nothing in between.
    for (asking, locked, says) in [(true, true, 2), (false, true, 1), (true, false, 0)] {
        client.handle(Message::Asking(asking))?;
        client.handle(Message::Locked(locked))?;
        let mut sample = Sample::default();
        client.layers(&mut [], &mut [], &mut sample)?;
        assert_eq!(sample.locked, says);
        host.handle(Message::Asking(asking))?;
        assert!(!host.timing.asking);
    }
    Ok(())
}

#[test]
fn keys_go_up_when_the_viewer_falls_silent() -> Result<()> {
    let key = |kind, key| Action { kind, key, ..Default::default() };
    let taken = |h: &mut Live| h.inputs.drain(..).map(|a| (a.kind, a.key)).collect::<Vec<_>>();
    const S: u64 = 1_000_000_000;
    SIM_TIME.set(S);
    let mut host = Live::new(true);
    host.queue_input(key(11, 26))?; // W
    host.queue_input(key(11, 225))?; // Shift
    host.queue_input(key(11, 4))?;
    host.queue_input(key(12, 4))?;
    taken(&mut host);
    // A minute on a still screen: only pings, every second one lost.
    for at in 1..=20 {
        host.last_heard = (at * 3 - 2) * S;
        host.lift_keys(host.last_heard + 3 * S - 1)?;
    }
    assert!(taken(&mut host).is_empty());
    let end = host.last_heard + 3 * S;
    host.lift_keys(end)?;
    assert_eq!(taken(&mut host), [(12, 26), (12, 225)]);
    host.lift_keys(end + S)?;
    assert!(taken(&mut host).is_empty());
    // Back again, with the finger still on W.
    host.last_heard = end + 2 * S;
    host.queue_input(key(11, 26))?;
    host.lift_keys(host.last_heard)?;
    assert_eq!(taken(&mut host), [(11, 26)]);
    SIM_TIME.set(0);
    Ok(())
}

#[test]
fn input_overflow_drops_only_excess_valid_actions() -> Result<()> {
    let mut host = Live::new(true);
    for x in 0..300 {
        host.enqueue_input(Action { kind: 2, x, ..Default::default() })?;
    }
    assert_eq!(host.inputs.len(), 256);
    assert_eq!(host.inputs.back().unwrap().x, 255);
    assert!(host.enqueue_input(Action::default()).is_err());
    host.enqueue_input(Action { kind: 7, ..Default::default() })?;
    assert_eq!(host.inputs.len(), 256);
    assert_eq!(host.inputs.pop_front().unwrap().x, 0);
    assert_eq!(host.inputs.back().unwrap().kind, 7);
    host.enqueue_input(Action { kind: 2, ..Default::default() })?;
    assert_eq!(host.inputs.back().unwrap().kind, 2);
    Ok(())
}

#[test]
fn a_games_mouse_does_not_end_the_session_when_the_host_stands_still() -> Result<()> {
    let mut host = Live::new(true);
    host.negotiated.insert(caps::Capability::PhysicalKeys);
    for n in 1..=1000 {
        host.enqueue_input(Action { kind: 1, x: 3, y: -1, input_seq: n, ..Default::default() })?;
    }
    host.enqueue_input(Action { kind: 6, ..Default::default() })?;
    host.enqueue_input(Action { kind: 1, x: 7, ..Default::default() })?;
    let all: Vec<_> = host.inputs.drain(..).collect();
    assert!(all.len() < 200);
    let moved = |a: &[Action]| a.iter().fold((0, 0), |s, a| (s.0 + a.x, s.1 + a.y));
    let press = all.iter().position(|a| a.kind == 6).unwrap();
    // As far as the hand went, and all of it before the press.
    assert_eq!(moved(&all[..press]), (3000, -1000));
    assert_eq!(all[press - 1].input_seq, 1000);
    assert_eq!(moved(&all[press + 1..]), (7, 0));
    Ok(())
}

#[test]
fn cursor_corrections_do_not_rewind_input_or_position() {
    let mut t = Timing { ..Default::default() };
    t.correct((20, 15, 0.2, 0.7));
    t.correct((19, 15, 0.6, 0.9));
    t.correct((21, 14, 0.3, 0.4));
    t.correct((22, 16, f32::NAN, 0.3));
    assert_eq!(t.position(), Some((20, 15, 0.2, 0.7)));
    t.correct((23, 16, -1., -1.));
    assert_eq!(t.position(), Some((23, 16, -1., -1.)));
}

#[test]
fn idle_correction_waits_for_applied_input_but_not_the_ping() {
    const MS: u64 = 1_000_000;
    let mut host = Live::new(true);
    let mut view = Timing { pending_input: 1, ping: 300 * MS, ..Default::default() };
    host.pointer(0.2, 0.3);
    let stale = host.timing.take_host_move(0).unwrap();
    host.timing.pending_input = 1;
    host.pointer(0.5, 0.6);
    view.correct(stale);
    assert!(view.pointer.is_none());
    assert!(host.timing.take_host_move(40 * MS).is_none());
    view.correct(host.timing.position().unwrap());
    view.correct(stale);
    assert_eq!(view.pointer, Some((0.5, 0.6)));
    // A move just after a slot waits <=50 ms plus 40 ms one-way.
    host.pointer(0.7, 0.3);
    assert!(host.timing.take_host_move(49 * MS).is_none());
    host.pointer(0.9, 0.3);
    view.correct(host.timing.take_host_move(50 * MS).unwrap());
    assert_eq!(view.pointer, Some((0.9, 0.3)));
    assert!(host.timing.take_host_move(100 * MS).is_none());
}

#[test]
fn a_movement_reports_its_pointer_from_inside_and_is_acknowledged() {
    extern "C" fn inject(ctx: *mut std::ffi::c_void, a: Action) -> bool {
        // As the Windows host does, on the thread that puts the input in.
        assert_eq!(unsafe { ffi::live_pointer(ctx.cast(), a.x as f32 / 10., 0.5) }, 1);
        true
    }
    let mut host = Live::new(true);
    host.away.ctx = &raw mut host as usize;
    host.timing.pending_input = 7;
    host.put(inject, Action { kind: 1, x: 3, input_seq: 7, ..Default::default() });
    assert_eq!((host.timing.pointer, host.timing.input_ack, host.timing.host_move), (Some((0.3, 0.5)), 7, false));
    // By itself it still says where the pointer went.
    unsafe { ffi::live_pointer(&mut host, 0.6, 0.5) };
    assert_eq!((host.timing.pointer, host.timing.host_move), (Some((0.6, 0.5)), true));
}

#[test]
fn a_controller_waits_behind_the_end_of_a_session_only() {
    let mut host = Live::new(true);
    host.game.enabled = true;
    let pad = [game::TAG, &[0; 32]].concat();
    assert!(host.goes_in(&pad));
    host.hold(Message::MicSwitch(true));
    assert!(host.goes_in(&pad));
    host.hold(Message::Leave);
    assert!(!host.goes_in(&pad));
}

#[test]
fn nothing_goes_in_behind_a_goodbye_in_a_packet() {
    let mut host = Live::new(true);
    host.game.enabled = true;
    let (pad, moved) = ([game::TAG, &[0; 32]].concat(), [motion::TAG, &[0; 32]].concat());
    host.hold_packet(b"any other", 0);
    assert!(host.goes_in(&pad) && host.goes_in(&moved));
    host.hold_packet(session::LEAVE, 0);
    assert!(!host.goes_in(&pad) && !host.goes_in(&moved));
}

#[test]
fn cursor_shape_requires_valid_hotspot_and_exact_buffer_length() -> Result<()> {
    let mut viewer = Live::new(false);
    let shape =
        Sprite { width: 2, height: 3, hot_x: 1, hot_y: 2, desktop_w: 1920, desktop_h: 1080 };
    let pixels = [0xab; 24];
    let wire = |meta: Sprite, data: &[u8]| -> Result<Message> {
        let m = meta.message(data, 96)?;
        Ok(serde_json::from_slice(&serde_json::to_vec(&m)?)?)
    };
    assert!(viewer.handle(wire(Sprite { hot_x: 2, ..shape }, &pixels)?).is_err());
    assert!(viewer.handle(wire(shape, &pixels[..23])?).is_err());
    assert!(viewer.timing.sprite.is_none());
    viewer.handle(wire(shape, &pixels)?)?;
    let (s, copy) = viewer.timing.sprite.take().unwrap();
    assert!(s == shape);
    assert_eq!(copy, pixels);
    Ok(())
}

#[test]
fn display_pair_and_mode() {
    let id = display_id("viewer", 1398, 2034, 60);
    assert_eq!(id, display_id("viewer", 1398, 2034, 60));
    for other in [
        display_id("viewer", 2034, 1398, 60),
        display_id("viewer", 1398, 2034, 120),
        display_id("other", 1398, 2034, 60),
    ] {
        assert_ne!(id[..4], other[..4]);
    }
}

#[path = "../../../tests/conform/pairing.rs"]
mod conform;

/// What a minute of a moving screen costs on disk with the compact log:
/// cargo test -p laminar-live --release --lib log_size -- --ignored --nocapture
#[test]
#[ignore = "a measurement"]
fn log_size_of_a_moving_minute() -> Result<()> {
    use std::thread;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let mut client = Live::new(false);
    let mut host = Live::new(true);
    let mut settings = Settings {
        width: 640,
        height: 400,
        scale: 1,
        relay: 0,
        mirror: 0,
        pc_screen: 0,
        phone_session: 0,
        saved: [0; 8192],
        length: 0,
    };
    let server = thread::spawn(move || {
        Pair::open(
            listener.accept()?.0,
            true,
            &[],
            "12345678",
            "",
            Hello::default(),
            (
                gate::Ui { automatic: true, ..Default::default() },
                Some(Instant::now() + Duration::from_secs(60)),
            ),
        )
    });
    client.open(&address.to_string(), "12345678", "", "", &mut settings)?;
    let (pair, remote) = server.join().unwrap()?;
    host.link = Some(pair);
    host.w = remote.width;
    host.h = remote.height;
    host.tx = engine(Tx::create(&[], &mut Costs::default()))?;
    host.tx.start_stream(host.w, host.h, false, false, false);
    let (w, h) = (host.w as usize, host.h as usize);
    let mut pixels = vec![255; w * h * 4];
    let mut base = vec![0; pixels.len()];
    let mut movie = base.clone();
    let logs = tempfile::tempdir()?;
    host.log_frames(logs.path(), 7);
    client.log_frames(logs.path(), 7);
    let seconds = std::env::var("LOG_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    let start = Instant::now();
    let (mut next, mut n, mut shown) = (Instant::now(), 0u64, 0u64);
    while start.elapsed() < Duration::from_secs(seconds) {
        if Instant::now() >= next {
            // A bar moves across a still page, like a scrolling window.
            n += 1;
            let x = (n as usize * 7) % w;
            for y in 0..h {
                for k in 0..4 {
                    pixels[(y * w + x) * 4 + k] = (n * 13 + y as u64) as u8;
                }
            }
            host.frame(&pixels, w * 4, clock(), n as u32, None)?;
            next += Duration::from_micros(16_667);
        }
        host.step()?;
        client.step()?;
        let mut sample = Sample::default();
        if client.layers(&mut base, &mut movie, &mut sample)? > 0 {
            client.frames.shown(sample.generation, clock(), clock());
            shown += 1;
        }
        thread::sleep(Duration::from_micros(200));
    }
    live_close(&mut host);
    live_close(&mut client);
    drop((host, client));
    for side in ["host", "viewer"] {
        let mut bytes = 0;
        for f in std::fs::read_dir(logs.path())?.flatten() {
            if f.file_name().to_string_lossy().starts_with(&format!("7.{side}")) {
                bytes += f.metadata()?.len();
            }
        }
        let rows = crate::frames::expand(&logs.path().join(format!("7.{side}")))?.lines().count();
        println!(
            "{side}: {rows} rows, {bytes} B, {:.1} B a frame, {:.2} MB an hour at this rate",
            bytes as f64 / rows.max(1) as f64,
            bytes as f64 * 3600. / seconds as f64 / 1e6
        );
    }
    println!("{n} frames captured, {shown} shown in {seconds} s");
    Ok(())
}

#[test]
fn closing_a_logging_host_never_waits() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Live::new(true);
    host.log_frames(dir.path(), 1797900000000009);
    assert!(host.reports.log.is_some());
    let start = Instant::now();
    live_close(&mut host);
    drop(host);
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    assert!(dir.path().join("1797900000000009.host.0.frames.zst").exists());
}
#[test]
fn pairing_failures_in_plain_words() {
    use crate::viewer::unpaired;
    let says = |cause: &str, words: &str| {
        let said = unpaired(cause, "10.0.0.2:49761", "Office");
        assert!(said.contains(words), "{cause}: {said}");
    };
    says("incompatible viewer or host", "a different version");
    says("failed to lookup address information", "10.0.0.2");
    says("No such host is known. (os error 11001)", "10.0.0.2");
    says("pair rejected: pairing EOF", "Couldn’t pair with Office");
}

/// Real-time outages: how a viewer and host get through them.
#[cfg(test)]
mod outage_tests {
    use super::*;
    use crate::nat;
    use std::thread;

    /// A freshly dialled viewer session, as Dialed: no decoder yet.
    struct Fresh(Live);
    unsafe impl Send for Fresh {}
    impl Drop for Fresh {
        fn drop(&mut self) {
            live_close(&mut self.0);
        }
    }

    struct Outcome {
        secs: u64,
        early: bool,
        /// From the link coming back to the next picture on the viewer.
        picture: Option<Duration>,
        /// How each host session ended, in order.
        ends: Vec<String>,
        /// New sessions the viewer switched to.
        switches: u32,
        /// Pictures in the last second, on the session the viewer has.
        last_second: u32,
        /// From the viewer's Leave to the host's session ending.
        leave: Duration,
        /// From the link coming back to the host's first control message.
        control: Option<Duration>,
        /// Fresh-only dials the viewer sent.
        fresh_dials: u32,
        /// Pictures the second viewer (Plan::second) was shown.
        second_shown: u32,
    }

    /// One outage of `secs` s after 2 s of streaming. `early`: the host's
    /// listener is back 1.5 s before the datagrams, so a new dial gets
    /// there before the old session's packets.
    fn outage(group: u32, secs: u64, early: bool) -> Result<Outcome> {
        run(group, Plan { secs, early, ..Default::default() })
    }
    #[derive(Default, Clone, Copy)]
    struct Plan {
        secs: u64,
        early: bool,
        /// A poor link all along: random loss, and a bit-rate cap.
        loss: f64,
        bps: u64,
        /// Wi-Fi pauses of 1 to 3 s, one every 8 s.
        pauses: bool,
        /// Run this long in all (default: the outage and 10 s).
        length: u64,
        /// A still screen: one picture, then nothing.
        still: bool,
        /// After 2 s the viewer moves to another network (nat::strand).
        moved: bool,
        /// After 2 s the host dies (no Leave, no close) and a new one starts
        /// 0.5 s later on the same port, as a crash or an install does.
        restart: bool,
        /// The host is from before fresh_dial.
        old_host: bool,
        /// With restart: another viewer has the new host first.
        second: bool,
    }
    fn run(group: u32, plan: Plan) -> Result<Outcome> {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let Plan { secs, early, .. } = plan;
        nat::GROUP.set(Some(group));
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        nat::join(port);
        let addr = listener.local_addr()?.to_string();
        // Pair once.
        let mut host = Live::new(true);
        host.gate.ui.automatic = true;
        host.listener.set(listener);
        let mut hs = super::settings(320, 240);
        let mut vs = super::settings(320, 240);
        thread::scope(|scope| -> Result<()> {
            let viewer = scope.spawn(|| {
                nat::GROUP.set(Some(group));
                Live::new(false).connect(&addr, "12345678", "", "", &mut vs)
            });
            host.connect(&addr, "12345678", "", "", &mut hs)?;
            viewer.join().unwrap()?;
            live_close(&mut host);
            Ok(())
        })?;
        let listener = host.listener.take().unwrap();
        let (saved, length) = (vs.saved, vs.length);
        let fresh = move || {
            let mut s = super::settings(320, 240);
            s.saved = saved;
            s.length = length;
            s
        };
        let stop = AtomicBool::new(false);
        let kill = AtomicBool::new(false);
        let back_ns = std::sync::atomic::AtomicU64::new(0);
        let control_ns = std::sync::atomic::AtomicU64::new(0);
        thread::scope(|scope| -> Result<Outcome> {
            let host = scope.spawn(|| -> Result<Vec<String>> {
                nat::GROUP.set(Some(group));
                crate::caps::NO_FRESH.set(plan.old_host);
                let mut host = Live::new(true);
                host.listener.set(listener);
                let mut ends = Vec::new();
                let mut killed = false;
                let pixels = vec![200u8; 320 * 240 * 4];
                while !stop.load(SeqCst) {
                    host.connect(&addr, "", "", "", &mut hs)?;
                    host.tx = engine(Tx::create(&[], &mut Costs::default()))?;
                    host.tx.start_stream(host.w, host.h, false, false, false);
                    let (mut next, mut n) = (Instant::now(), 0u32);
                    let end = loop {
                        if Instant::now() >= next && !(plan.still && n > 0) {
                            n += 1;
                            let mut p = pixels.clone();
                            let i = (n as usize * 4) % p.len();
                            p[i] = n as u8;
                            let _ = host.frame(&p, 320 * 4, clock(), n, None);
                            next += Duration::from_millis(33);
                            if std::env::var("OUTAGE_TRACE").is_ok() && n % 30 == 0 {
                                eprintln!("{secs} host n={n} silent={} ms received={}", (clock() - host.consent) / 1_000_000, host.timing.received);
                            }
                        }
                        if !killed && kill.load(SeqCst) {
                            break "killed".to_string();
                        }
                        if let Err(e) = host.step() {
                            break e.to_string();
                        }
                        let b = back_ns.load(SeqCst);
                        if b != 0 && control_ns.load(SeqCst) == 0 && host.last_control > b {
                            control_ns.store(host.last_control - b, SeqCst);
                        }
                        thread::sleep(Duration::from_millis(2));
                    };
                    if end == "killed" {
                        // Gone without a word: everything but the listener is lost.
                        killed = true;
                        let listener = host.listener.take().unwrap();
                        drop(std::mem::replace(&mut host, Live::new(true)));
                        thread::sleep(Duration::from_millis(500));
                        host.listener.set(listener);
                        back_ns.store(clock(), SeqCst);
                    } else {
                        live_close(&mut host);
                    }
                    ends.push(end);
                }
                Ok(ends)
            });
            let fresh_dials = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
            let dial = {
                let (addr, fresh, fresh_dials) = (addr.clone(), fresh.clone(), fresh_dials.clone());
                move |group| -> Result<Fresh> {
                    nat::GROUP.set(Some(group));
                    let mut l = Live::new(false);
                    l.fresh_only = crate::viewer::fresh_dial();
                    if l.fresh_only {
                        fresh_dials.fetch_add(1, SeqCst);
                    }
                    l.connect(&addr, "", "", "", &mut fresh())?;
                    Ok(Fresh(l))
                }
            };
            // Another viewer that has the restarted host first, until the end.
            let second = scope.spawn(|| -> Result<u32> {
                if !plan.second {
                    return Ok(0);
                }
                nat::GROUP.set(Some(group));
                while back_ns.load(SeqCst) == 0 {
                    if stop.load(SeqCst) {
                        return Ok(0);
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                thread::sleep(Duration::from_millis(100));
                let mut l = Live::new(false);
                l.connect(&addr, "", "", "", &mut fresh())?;
                let (mut base, mut movie, mut shown) = (vec![0; 320 * 240 * 4], vec![0; 320 * 240 * 4], 0);
                while !stop.load(SeqCst) {
                    l.step()?;
                    if l.layers(&mut base, &mut movie, &mut Sample::default()).unwrap_or(0) > 0 {
                        shown += 1;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
                live_close(&mut l);
                Ok(shown)
            });
            // As the viewers do: one for each session, gone with it.
            let another = || {
                let dial = dial.clone();
                crate::viewer::Redial::new(move || dial(group))
            };
            let mut redial = another();
            let own = if plan.moved { group + 1000 } else { group };
            let mut cur = Some(std::mem::take(&mut dial(own)?.0));
            // The dial on its way when a session ended, and when to dial again.
            let (mut last, mut wait) = (None, Duration::ZERO);
            let (mut base, mut movie) = (vec![0; 320 * 240 * 4], vec![0; 320 * 240 * 4]);
            let start = Instant::now();
            let (cut_at, back_at) = (Duration::from_secs(2), Duration::from_secs(2 + secs));
            let end_at = if plan.length > 0 { Duration::from_secs(plan.length) } else { back_at + Duration::from_secs(8) };
            if plan.loss > 0. || plan.bps > 0 {
                nat::impair(group, plan.loss, plan.bps);
            }
            // Pauses: from 4 s on, every 8 s, 1, 2 or 3 s long in turn.
            let pause = |now: Duration| {
                let t = now.as_millis() as u64;
                plan.pauses && t >= 4000 && (t - 4000) % 8000 < 1000 * (1 + ((t - 4000) / 8000) % 3)
            };
            let mut paused = false;
            let (mut cut, mut back, mut picture, mut switches) = (false, false, None, 0);
            let mut shown: Vec<Duration> = Vec::new();
            let mut traced = Duration::ZERO;
            while start.elapsed() < end_at {
                let now = start.elapsed();
                if pause(now) != paused {
                    paused = !paused;
                    nat::cut(group, paused);
                }
                if plan.moved && !cut && now >= cut_at {
                    nat::cut(own, true); // the old network is gone both ways
                    cut = true;
                }
                if plan.restart && !cut && now >= cut_at {
                    kill.store(true, SeqCst);
                    cut = true;
                }
                if plan.restart && cut && !back && back_ns.load(SeqCst) != 0 {
                    back = true;
                }
                if secs > 0 && !cut && now >= cut_at {
                    nat::cut(group, true);
                    cut = true;
                }
                if early && cut && !back && now + Duration::from_millis(1500) >= back_at {
                    nat::leave(port);
                }
                if secs > 0 && cut && !back && now >= back_at {
                    nat::cut(group, false);
                    back = true;
                    back_ns.store(clock(), SeqCst);
                }
                if let Some(l) = cur.as_mut() {
                    if l.step().is_err() {
                        live_close(l);
                        cur = None;
                        last = std::mem::replace(&mut redial, another()).take();
                        wait = now + Duration::from_millis(crate::REDIAL_MS.into());
                    }
                }
                if let Some(l) = cur.as_mut() {
                    let mut sample = Sample::default();
                    if l.layers(&mut base, &mut movie, &mut sample).unwrap_or(0) > 0 {
                        shown.push(now);
                        if plan.restart {
                            // From the host's death.
                            if back && picture.is_none() {
                                picture = Some(now.saturating_sub(cut_at));
                            }
                        } else if (back || secs == 0) && picture.is_none() {
                            picture = Some(now.saturating_sub(back_at));
                        }
                    }
                }
                let silent = cur.as_ref().map_or(u64::MAX, |l| clock().saturating_sub(l.consent) / 1_000_000);
                let recovering = cur.as_ref().is_some_and(|l| l.recovering()) || plan.moved && silent >= 3000;
                if std::env::var("OUTAGE_TRACE").is_ok() && now >= traced {
                    traced = now + Duration::from_millis(500);
                    eprintln!(
                        "{secs} viewer t={} ms silent={silent} ms shown={} session={} dialing={} received={}",
                        now.as_millis(),
                        shown.len(),
                        cur.is_some(),
                        redial.dialing(),
                        cur.as_ref().map_or(0, |l| l.timing.received)
                    );
                }
                let new = match &last {
                    Some(dial) => match dial.try_recv() {
                        Err(std::sync::mpsc::TryRecvError::Empty) => None,
                        done => {
                            last = None;
                            done.ok().and_then(|new| new.ok())
                        }
                    },
                    None if now >= wait => match cur.as_ref() {
                        Some(l) => redial.poll_heard(crate::viewer::Heard { recovering, ..crate::viewer::Heard::of(l) }),
                        None => redial.poll(silent, recovering),
                    },
                    None => None,
                };
                if let Some(mut new) = new {
                    if let Some(mut old) = cur.take() {
                        // Replaced, as the apps do it: closed without Leave.
                        let t = Instant::now();
                        live_abandon(&mut old);
                        live_close(&mut old);
                        if t.elapsed() >= Duration::from_millis(100) {
                            stop.store(true, SeqCst);
                            anyhow::bail!("old close took {:?}", t.elapsed());
                        }
                    }
                    cur = Some(std::mem::take(&mut new.0));
                    redial = another();
                    switches += 1;
                }
                thread::sleep(Duration::from_millis(2));
            }
            let last_second = shown.iter().filter(|t| **t + Duration::from_secs(1) >= end_at).count() as u32;
            stop.store(true, SeqCst);
            let left = Instant::now();
            if let Some(mut l) = cur.take() {
                live_close(&mut l);
            }
            let second_shown = second.join().unwrap()?;
            let ends = host.join().unwrap()?;
            let leave = left.elapsed();
            let control = match control_ns.load(SeqCst) {
                0 => None,
                n => Some(Duration::from_nanos(n)),
            };
            let fresh_dials = fresh_dials.load(SeqCst);
            Ok(Outcome { secs, early, picture, ends, switches, last_second, leave, control, fresh_dials, second_shown })
        })
    }

    // A healthy but poor session is never replaced: 0.5 Mb/s, 5% loss, and
    // Wi-Fi pauses of 1 to 3 s, each for IMPAIR_SECS (default 180 s).
    // cargo test -p laminar-live --lib poor_links -- --ignored --nocapture
    #[test]
    #[ignore]
    fn poor_links_are_never_replaced() -> Result<()> {
        let length = std::env::var("IMPAIR_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(180);
        let plans = [
            ("0.5 Mb/s", Plan { bps: 500_000, length, ..Default::default() }),
            ("5% loss", Plan { loss: 0.05, length, ..Default::default() }),
            ("pauses 1-3 s", Plan { pauses: true, length, ..Default::default() }),
            ("5% loss and pauses", Plan { loss: 0.05, pauses: true, length, ..Default::default() }),
        ];
        let results: Vec<_> = thread::scope(|scope| {
            let runs: Vec<_> = plans
                .iter()
                .enumerate()
                .map(|(i, &(name, plan))| scope.spawn(move || (name, run(7100 + i as u32, plan))))
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        let mut problems = Vec::new();
        for (name, r) in results {
            let o = r?;
            println!(
                "{name}: {length} s, switched {}x, host ends {:?}, {} pictures in the last second",
                o.switches, o.ends, o.last_second
            );
            if o.switches > 0 || o.ends.len() != 1 {
                problems.push(format!("{name}: switched {}x, ends {:?}", o.switches, o.ends));
            }
        }
        ensure!(problems.is_empty(), "{problems:#?}");
        Ok(())
    }

    // A still, silent screen: outages still end with control back (a stuck
    // channel is found from the probes' echoes), and pauses never replace.
    // cargo test -p laminar-live --lib still_screen -- --ignored --nocapture
    #[test]
    #[ignore]
    fn still_screen_outages_and_pauses() -> Result<()> {
        let mut plans: Vec<(String, Plan)> = [5, 7, 8, 9, 10, 12, 18]
            .iter()
            .map(|&secs| (format!("still, outage {secs} s"), Plan { secs, still: true, ..Default::default() }))
            .collect();
        plans.push(("still, pauses 1-3 s".into(), Plan { pauses: true, still: true, length: 120, ..Default::default() }));
        let results: Vec<_> = thread::scope(|scope| {
            let runs: Vec<_> = plans
                .iter()
                .enumerate()
                .map(|(i, (name, plan))| {
                    let plan = *plan;
                    scope.spawn(move || (name.clone(), run(7200 + i as u32, plan)))
                })
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        let mut problems = Vec::new();
        for (name, r) in results {
            let o = r?;
            println!(
                "{name}: control {} after the link, switched {}x, Leave heard in {} ms, host ends {:?}",
                o.control.map_or("-".into(), |d| format!("{} ms", d.as_millis())),
                o.switches,
                o.leave.as_millis(),
                o.ends
            );
            if o.secs == 0 && (o.switches > 0 || o.ends.len() != 1) {
                problems.push(format!("{name}: replaced"));
            }
            if o.secs > 0 && o.control.is_none_or(|c| c > Duration::from_millis(6500)) {
                problems.push(format!("{name}: control {:?}", o.control));
            }
            if o.leave > Duration::from_millis(2500) {
                problems.push(format!("{name}: Leave {:?}", o.leave));
            }
        }
        ensure!(problems.is_empty(), "{problems:#?}");
        Ok(())
    }

    // A viewer that changes networks gets one new session. The old one can
    // hear that it was replaced before the dial that did it is done.
    #[test]
    fn a_change_of_network_makes_one_new_session() -> Result<()> {
        let o = run(7300, Plan { moved: true, length: 9, ..Default::default() })?;
        assert_eq!(o.ends, ["silent peer replaced by a new dial", "peer ended session"]);
        assert!(o.switches == 1 && o.last_second >= 10, "{} switches, {} pictures", o.switches, o.last_second);
        Ok(())
    }

    // A host that dies and starts again 0.5 s later (a crash, an install):
    // the viewer's fresh-only dial finds it within seconds. From before
    // fresh_dial, the host gets none and is found at HOST_SILENT_MS. Another
    // viewer that has the new host first keeps it. And outages of 5 and 10 s
    // carry on with the same session, refusing every fresh-only dial.
    // cargo test -p laminar-live --lib host_restart -- --ignored --nocapture
    #[test]
    #[ignore]
    fn host_restart() -> Result<()> {
        let restart = Plan { restart: true, length: 40, ..Default::default() };
        let plans = [
            ("restart", restart),
            ("restart, host from before", Plan { old_host: true, ..restart }),
            ("restart, another viewer first", Plan { second: true, ..restart }),
            ("outage 5 s", Plan { secs: 5, ..Default::default() }),
            ("outage 10 s", Plan { secs: 10, ..Default::default() }),
            // One picture, then nothing: receipts and control keep it heard.
            ("still screen", Plan { still: true, length: 12, ..Default::default() }),
            ("still screen, restart", Plan { still: true, ..restart }),
        ];
        let results: Vec<_> = thread::scope(|scope| {
            let runs: Vec<_> = plans
                .iter()
                .enumerate()
                .map(|(i, &(name, plan))| scope.spawn(move || (name, plan, run(7400 + i as u32, plan))))
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        let mut problems = Vec::new();
        for (name, plan, r) in results {
            let o = r?;
            let picture = o.picture.map_or("never".into(), |d| format!("{} ms", d.as_millis()));
            println!(
                "{name}: picture {picture} after, switched {}x, {} fresh-only dials, host ends {:?}, second viewer shown {}",
                o.switches, o.fresh_dials, o.ends, o.second_shown
            );
            let late = |most: u64| o.picture.is_none_or(|p| p > Duration::from_secs(most));
            let wrong = if plan.still && !plan.restart {
                o.fresh_dials > 0 || o.switches > 0 || o.ends.len() != 1
            } else if plan.second {
                o.switches > 0 || o.second_shown < 300 || o.ends.len() != 2
            } else if plan.old_host {
                o.fresh_dials > 0 || late(18) || o.picture.is_some_and(|p| p < Duration::from_secs(14))
            } else if plan.restart {
                late(5) || o.switches != 1
            } else {
                o.switches > 0 || o.ends.len() != 1 || o.fresh_dials == 0
            };
            if wrong {
                problems.push(format!("{name}: picture {picture}, switched {}x, {} fresh, ends {:?}", o.switches, o.fresh_dials, o.ends));
            }
        }
        ensure!(problems.is_empty(), "{problems:#?}");
        Ok(())
    }

    // Outages of 5 to 40 s: the display is kept (no host session ends by
    // silence) up to KEEP_MS, the picture is back within about a second of
    // the link, and the viewer always ends with one working session, also
    // when a new dial gets to the host before the old session's packets.
    // Real time, about a minute: cargo test -p laminar-live --lib outages -- --ignored --nocapture
    #[test]
    #[ignore]
    fn outages() -> Result<()> {
        let only: Option<u64> = std::env::var("OUTAGE").ok().and_then(|v| v.parse().ok());
        let cases = [(0, false), (5, false), (7, false), (10, false), (12, false), (16, false), (18, false), (20, false), (22, false), (18, true), (30, false), (40, false)];
        let results: Vec<Result<Outcome>> = thread::scope(|scope| {
            let runs: Vec<_> = cases
                .iter()
                .filter(|c| only.is_none_or(|o| o == c.0))
                .enumerate()
                .map(|(i, &(secs, early))| scope.spawn(move || outage(7000 + i as u32, secs, early)))
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        let mut problems = Vec::new();
        for r in results {
            let o = r?;
            let lost = o.ends.iter().any(|e| e == "UDP consent expired");
            println!(
                "outage {:>2} s{}: picture {:>6} and control {:>6} after the link, display {}, viewer switched {}x, {} pictures in the last second, Leave heard in {} ms, host ends {:?}",
                o.secs,
                if o.early { " (dial first)" } else { "" },
                o.picture.map_or("never".into(), |d| format!("{} ms", d.as_millis())),
                o.control.map_or("-".into(), |d| format!("{} ms", d.as_millis())),
                if lost { "lost" } else { "kept" },
                o.switches,
                o.last_second,
                o.leave.as_millis(),
                o.ends
            );
            // Control (input, Leave) works again: a stuck control channel
            // moves the viewer to a fresh session (CONTROL_STALL_MS).
            if o.leave > Duration::from_millis(2500) || o.ends.last().is_none_or(|e| e != "peer ended session") {
                problems.push(format!("{} s: Leave took {:?}, ends {:?}", o.secs, o.leave, o.ends));
            }
            let keep = u64::from(crate::KEEP_MS) / 1000;
            // No outage: never a new session.
            if o.secs == 0 && (o.switches > 0 || o.ends.len() > 1) {
                problems.push(format!("no outage: switched {}x, ends {:?}", o.switches, o.ends));
            }
            if lost != (o.secs >= keep) {
                problems.push(format!("{} s: display {}", o.secs, if lost { "lost" } else { "kept" }));
            }
            // Within a second, or about two once the old session has expired
            // and the viewer dials (a dial in flight times out first).
            let allowed = if o.secs >= keep { 2500 } else { 1500 };
            if o.picture.is_none_or(|p| p > Duration::from_millis(allowed)) {
                problems.push(format!("{} s: picture {:?}", o.secs, o.picture));
            }
            if o.last_second < 10 {
                problems.push(format!("{} s: {} pictures in the last second", o.secs, o.last_second));
            }
        }
        ensure!(problems.is_empty(), "{problems:#?}");
        Ok(())
    }
}

/// A host that starts on loopback is announced by the address it kept.
#[test]
fn a_kept_address_decides_whether_this_network_hears_of_the_host() -> anyhow::Result<()> {
    extern "C" fn never(_: u32) -> i32 {
        0
    }
    let once = |kept: Option<&std::ffi::CStr>, lan: i32, tailnet: i32| -> anyhow::Result<Option<bool>> {
        let port = std::net::UdpSocket::bind("127.0.0.1:0")?.local_addr()?.port();
        let bind = std::ffi::CString::new(format!("127.0.0.1:{port}"))?;
        let host = live_new(1);
        // SAFETY: `host` is live until live_free, and the strings outlive the calls.
        let found = unsafe {
            live_listen_lan(&mut *host, lan, Some(never));
            live_listen_tailnet(&mut *host, tailnet);
            if let Some(ip) = kept {
                assert_eq!(live_listen_kept(&mut *host, ip.as_ptr()), 1);
            }
            let found = live_lan_port(&mut *host, bind.as_ptr());
            live_free(host);
            found
        };
        assert!([-1, 0, i32::from(port)].contains(&found), "{found}");
        Ok((found >= 0).then_some(found != 0))
    };
    // A test beside this one can take the free port before the host does.
    let announced = |kept, lan, tailnet| -> anyhow::Result<bool> {
        for _ in 0..5 {
            if let Some(found) = once(kept, lan, tailnet)? {
                return Ok(found);
            }
        }
        anyhow::bail!("no port to listen on, five times")
    };
    // Automatic: only with this network chosen. Loopback alone: never.
    assert!(announced(None, 1, 1)? && !announced(None, 0, 1)?);
    assert!(!announced(None, 1, 0)? && !announced(None, 0, 0)?);
    // Kept on this network: always, as when it was the only address.
    assert!(announced(Some(c"192.168.1.20"), 0, 0)? && announced(Some(c"192.168.1.20"), 1, 0)?);
    // Kept on Tailscale: only with this network chosen too.
    assert!(!announced(Some(c"100.64.0.9"), 0, 0)? && announced(Some(c"100.64.0.9"), 1, 0)?);
    Ok(())
}

#[test]
fn a_public_address_cannot_be_kept() {
    let host = live_new(1);
    // SAFETY: `host` is live until live_free, and the strings are static.
    unsafe {
        for ip in [c"8.8.8.8", c"0.0.0.0", c"nonsense"] {
            assert_ne!(live_listen_kept(&mut *host, ip.as_ptr()), 1);
        }
        assert_eq!((*host).listener.kept, None);
        live_free(host);
    }
}
