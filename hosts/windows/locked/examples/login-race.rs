//! Disposable Windows test PC only. The test desktops have no real credentials or actions.
#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
#[path = "../src/bin/laminar-keeper/input.rs"]
mod input;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../src/bin/laminar-keeper/screen.rs"]
mod screen;

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    if std::env::args().nth(1).as_deref() != Some("--disposable-pc") {
        eprintln!("Run only on a disposable Windows test PC with --disposable-pc");
        std::process::exit(2);
    }
    test::run()
}

#[cfg(windows)]
mod test {
    use super::{input, screen};
    use laminar_locked::{
        hand::{Do, Hand, PairedDevice},
        line::{Dial, Key},
        say::{Ask, Kind, Spot, Tell, Text},
        stage::Rect,
    };
    use std::{
        sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        thread,
        time::{Duration, Instant},
    };
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
            System::{LibraryLoader::GetModuleHandleW, RemoteDesktop::ProcessIdToSessionId, StationsAndDesktops::*},
            UI::WindowsAndMessaging::*,
        },
        core::{HSTRING, PCWSTR, Result, w},
    };

    const TRIES: usize = 10_000;
    // Windows 11 26100 with four processors, eight real questions, four of them with every processor
    // busy: consent.exe ran for 187 to 328 ms before its window was in front. Here it is less.
    // It can't be 0: a click takes Windows itself up to 46 ms on a PC that is this busy, inside
    // SendInput, where nothing can look again. A key takes less than 0.1 ms.
    const LEAD: u64 = 150;
    static STOP: AtomicBool = AtomicBool::new(false);
    static PROMPT: AtomicBool = AtomicBool::new(true);
    static OTHER_FRONT: AtomicBool = AtomicBool::new(false);
    static LOCK: AtomicUsize = AtomicUsize::new(0);
    static OTHER: AtomicUsize = AtomicUsize::new(0);
    static LANDED: [[AtomicUsize; 5]; 3] = [const { [const { AtomicUsize::new(0) }; 5] }; 3];

    unsafe extern "system" fn receive(w: HWND, msg: u32, a: WPARAM, b: LPARAM) -> LRESULT {
        let events = [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_KEYDOWN, WM_KEYUP, WM_CHAR];
        if let Some(event) = events.iter().position(|&m| m == msg) {
            let i = if w.0 as usize == LOCK.load(SeqCst) {
                0
            } else if w.0 as usize == OTHER.load(SeqCst) {
                2
            } else {
                1
            };
            LANDED[i][event].fetch_add(1, SeqCst);
        }
        if msg == WM_CLOSE {
            STOP.store(true, SeqCst);
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(w, msg, a, b) }
    }

    // Generate a real paired exchange in memory. No socket and no saved pairing.
    fn viewer(desk: usize, name: String, session: u32) -> Result<(usize, usize)> {
        unsafe { SetThreadDesktop(HDESK(desk as _))? };
        let (pc, key) = (Key::new(), Key::new());
        let (dial, first) = Dial::new(&key, &pc.public).unwrap();
        let mut hand = Hand::new(pc);
        hand.windows(&Default::default(), None, vec![PairedDevice { key: key.public }]);
        hand.opened(1, 0);
        let reply = hand.came(1, &first, 0);
        let Do::Send(_, answer) = &reply[0] else { panic!() };
        let (mut line, _) = dial.finish(answer).unwrap();
        let request = |hand: &mut Hand, line: &mut laminar_locked::line::Line, ask: Ask| {
            hand.came(1, &line.seal(&ask.write().unwrap()).unwrap(), 0)
        };
        let read = |line: &mut laminar_locked::line::Line, messages: Vec<Do>| {
            messages
                .into_iter()
                .filter_map(|m| match m {
                    Do::Send(_, record) => Some(Tell::read(&line.open(&record).unwrap()).unwrap()),
                    Do::Seated(_) => None,
                    Do::Close { blame, .. } => panic!("cut off, blame {blame}"),
                    _ => panic!("not an answer"),
                })
                .collect::<Vec<_>>()
        };
        let ready = request(&mut hand, &mut line, Ask::Paired);
        assert_eq!(read(&mut line, ready), [Tell::Ready]);
        let own = || {
            !STOP.load(SeqCst)
                && !PROMPT.load(SeqCst)
                && screen::active(&name)
                && screen::clear(session)
                && screen::foremost(LOCK.load(SeqCst), std::process::id())
                && screen::active(&name)
        };
        let (mut tries, mut accepted) = (0, 0);
        let mut last = None;
        while !STOP.load(SeqCst) {
            let safe = own();
            let kind = if safe { Kind::Lock } else { Kind::Prompt };
            let messages = read(&mut line, hand.look(Some((kind, 1)), (320, 240), false, 0));
            if !safe {
                assert!(hand.wants().is_none());
            }
            if let [Tell::Begin { screen, kind: Kind::Lock, .. }] = messages.as_slice() {
                let parts = hand.paint(*screen, vec![(Rect(0, 0, 320, 240), vec![1])]);
                let all = read(&mut line, parts);
                let Tell::Part { picture, .. } = all[0] else { panic!() };
                request(&mut hand, &mut line, Ask::Drawn(picture));
                last = Some((*screen, picture));
            }
            if let Some((screen, picture)) = last {
                let at = Spot { picture, x: 160, y: 120 };
                for ask in [Ask::Click { screen, at, right: false, twice: false }, Ask::Type(screen, Text("x".into()), false)] {
                    tries += 1;
                    let work = request(&mut hand, &mut line, ask);
                    if let [Do::Input(ask)] = work.as_slice() {
                        assert!(safe && hand.paired());
                        let area = RECT { left: 0, top: 0, right: 320, bottom: 240 };
                        accepted += usize::from(input::act(ask, area, || screen::awake(LOCK.load(SeqCst)), own));
                    } else {
                        read(&mut line, work);
                    }
                }
            }
            if !safe {
                thread::yield_now();
            }
        }
        Ok((tries, accepted))
    }

    fn pump(ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            let mut msg = MSG::default();
            unsafe {
                if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                } else {
                    MsgWaitForMultipleObjects(None, false, 1, QS_ALLINPUT);
                }
            }
        }
    }

    fn window() -> Result<HWND> {
        unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST,
                w!("LaminarRace"),
                w!("Laminar test"),
                WS_POPUP,
                0,
                0,
                640,
                480,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )
        }
    }

    // Windows' own two programs run above the ordinary ones, so the windows here and what opens them do too.
    fn above() {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
        unsafe { let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST); }
    }

    // The focus moves between two queues in its own time.
    fn front(w: HWND) -> bool {
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            unsafe {
                if GetForegroundWindow() == w { return true; }
                let _ = SetForegroundWindow(w);
            }
            pump(1);
        }
        false
    }

    struct Restore(HDESK);
    impl Drop for Restore {
        fn drop(&mut self) {
            STOP.store(true, SeqCst);
            unsafe {
                let _ = SwitchDesktop(self.0);
            }
        }
    }

    pub fn run() -> Result<()> {
        let name = format!("LaminarRace{}", std::process::id());
        let mut session = 0;
        unsafe {
            ProcessIdToSessionId(std::process::id(), &mut session)?;
            let old = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_SWITCHDESKTOP)?;
            let restore = Restore(old);
            let desk = |s: &str| CreateDesktopW(&HSTRING::from(s), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x1ff, None);
            let a = desk(&name)?;
            let b = desk(&format!("{name}Other"))?;
            SetThreadDesktop(a)?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(receive),
                hInstance: GetModuleHandleW(None)?.into(),
                lpszClassName: w!("LaminarRace"),
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            // Two programs on a real PC: each has its own queue of input, so what one of them
            // has already been given can't turn up in the other when the focus moves.
            let on = a.0 as usize;
            let (tell, told) = std::sync::mpsc::channel();
            let own_queue = move || {
                let tell = tell.clone();
                thread::spawn(move || -> Result<()> {
                    above();
                    SetThreadDesktop(HDESK(on as _))?;
                    let _ = tell.send(window()?.0 as usize);
                    while !STOP.load(SeqCst) { pump(1); }
                    pump(100);
                    Ok(())
                });
                HWND(told.recv().unwrap() as _)
            };
            let (lock, prompt) = (own_queue(), own_queue());
            LOCK.store(lock.0 as usize, SeqCst);
            let other = b.0 as usize;
            above();
            let trap = thread::spawn(move || -> Result<()> {
                above();
                SetThreadDesktop(HDESK(other as _))?;
                let w = window()?;
                OTHER.store(w.0 as usize, SeqCst);
                let _ = ShowWindow(w, SW_SHOW);
                while !STOP.load(SeqCst) {
                    pump(1);
                    if GetForegroundWindow() == w { OTHER_FRONT.store(true, SeqCst); }
                }
                pump(100);
                Ok(())
            });
            SwitchDesktop(a)?;
            let _ = ShowWindow(lock, SW_SHOW);
            let _ = SetForegroundWindow(lock);
            pump(500);
            assert_ne!(OTHER.load(SeqCst), 0);
            let target = a.0 as usize;
            let driver = thread::spawn(move || viewer(target, name, session));
            for _ in 0..thread::available_parallelism()?.get() {
                thread::spawn(|| {
                    while !STOP.load(SeqCst) {
                        std::hint::spin_loop();
                    }
                });
            }
            let lead = std::env::var("LEAD").ok().and_then(|v| v.parse().ok()).unwrap_or(LEAD);
            println!("{lead} ms from a prompt's start to its window");
            let mut cycles = 0;
            for n in 0..TRIES {
                if STOP.load(SeqCst) || driver.is_finished() {
                    break;
                }
                if !front(lock) {
                    println!("the lock window didn't come to the front");
                    break;
                }
                PROMPT.store(false, SeqCst);
                pump(10 + n as u64 % 40);
                PROMPT.store(true, SeqCst);
                thread::sleep(Duration::from_millis(lead));
                let _ = ShowWindow(prompt, SW_SHOW);
                if !front(prompt) {
                    println!("the prompt didn't come to the front");
                    break;
                }
                pump(3);
                OTHER_FRONT.store(false, SeqCst);
                SwitchDesktop(b)?;
                pump(3);
                // Only the thread on that desktop can confirm who took focus.
                let until = Instant::now() + Duration::from_millis(500);
                while !OTHER_FRONT.load(SeqCst) && Instant::now() < until { pump(1); }
                if !OTHER_FRONT.load(SeqCst) {
                    println!("the other desktop didn't come to the front");
                    break;
                }
                SwitchDesktop(a)?;
                let _ = ShowWindow(prompt, SW_HIDE);
                let _ = SetForegroundWindow(lock);
                pump(2);
                cycles += 1;
                if cycles % 200 == 0 {
                    println!("{cycles} switches, {:?}", LANDED.each_ref().map(|row| row.each_ref().map(|v| v.load(SeqCst))));
                }
            }
            STOP.store(true, SeqCst);
            let result = driver.join().unwrap()?;
            pump(100);
            trap.join().unwrap()?;
            drop(restore);
            let counts = LANDED.each_ref().map(|row| row.each_ref().map(|v| v.load(SeqCst)));
            println!(
                "{cycles} cycles, {} attempted, {} accepted, [mouse down/up, key down/up, char] lock {:?}, prompt {:?}, other {:?}",
                result.0, result.1, counts[0], counts[1], counts[2]
            );
            if cycles != TRIES || result.1 < TRIES || counts[0].iter().any(|&n| n < 1000) || counts[1..] != [[0; 5]; 2] {
                std::process::exit(1);
            }
        }
        Ok(())
    }
}
