// A code on the new device, typed at the host. Loopback only.
use super::*;
use crate::{Live, NEW_CODE, Settings, ffi::*, pair, tests::settings};
use std::{
    cell::RefCell,
    ffi::{CStr, c_char},
    net::TcpListener,
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};

thread_local! {
    /// What this thread's Live showed: each end runs on its own thread.
    static SHOWN_TO: RefCell<Option<Sender<(i32, String)>>> = const { RefCell::new(None) };
}
extern "C" fn prompt(event: i32, text: *const c_char, _: u32) -> i32 {
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned();
    SHOWN_TO.with_borrow(|s| s.as_ref().map(|s| s.send((event, text))));
    1
}
extern "C" fn off(event: i32, _: *const c_char, _: u32) -> i32 {
    i32::from(event != 5)
}
fn host() -> (Live, String, Desk) {
    let mut host = Live::new(true);
    live_pairing(&mut host, Some(prompt), 0);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    host.listener.set(listener);
    let desk = host.gate.asks.desk.clone();
    (host, addr, desk)
}
/// A new device's connect, and what it shows. Its saved pairing, if any.
type Device = thread::JoinHandle<(Result<(), String>, &'static str, Box<Settings>)>;
fn device(addr: &str) -> (Device, Receiver<(i32, String)>) {
    let (tx, rx) = channel();
    let addr = addr.to_owned();
    let run = thread::spawn(move || {
        SHOWN_TO.set(Some(tx));
        let mut s = Box::new(settings(320, 240));
        let mut live = Live::new(false);
        live_pairing(&mut live, Some(prompt), 0);
        assert_eq!(unsafe { live_set_computer(&mut live, c"Sam's TV".as_ptr()) }, 1);
        let opened = live.connect(&addr, NEW_CODE, "", "", &mut s).map_err(|e| e.to_string());
        (opened, live.path, s)
    });
    (run, rx)
}
fn shown(rx: &Receiver<(i32, String)>) -> String {
    let (event, code) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(event == 5 && valid(&code), "{event} {code}");
    code
}
/// Waits for the only request, as a person looking at the card does, after
/// the one numbered `last`.
fn card(desk: &Desk, last: u32) -> Request {
    let start = Instant::now();
    loop {
        if let [only] = &desk.list()[..]
            && only.id != last
        {
            return only.clone();
        }
        assert!(start.elapsed() < Duration::from_secs(5), "no card");
        thread::sleep(Duration::from_millis(2));
    }
}
/// The person at the host. One that fails ends the host's wait too, which
/// goes on for ever otherwise.
fn person<T: Send + 'static>(addr: &str, act: impl FnOnce() -> T + Send + 'static) -> thread::JoinHandle<T> {
    struct End(String);
    impl Drop for End {
        fn drop(&mut self) {
            if thread::panicking()
                && let Ok(mut s) = TcpStream::connect(&self.0)
            {
                let _ = s.write_all(&[b'V'; 42]);
                let _ = s.read(&mut [0]);
            }
        }
    }
    let end = End(addr.to_owned());
    thread::spawn(move || {
        let _end = end;
        act()
    })
}
fn other(code: &str) -> String {
    format!("{:04}", (code.parse::<u32>().unwrap() + 1) % 10_000)
}
fn wrong(live: &Live) -> u32 {
    live.gate.ledger.typed_wrong()
}

#[test]
fn a_typed_code_pairs_an_idle_host() -> anyhow::Result<()> {
    let (mut host, addr, desk) = host();
    let mut hs = settings(320, 240);
    let (tv, codes) = device(&addr);
    let person = person(&addr, move || {
        let code = shown(&codes);
        let card = card(&desk, 0);
        assert_eq!((&card.name[..], &card.via[..], card.again), ("A new device", "network", false));
        assert!(card.seconds > 170);
        assert!(!desk.type_code(card.id + 1, &code) && !desk.type_code(0, "123"));
        assert!(desk.answer(0, &code, true));
        codes
    });
    host.connect(&addr, "", "", "", &mut hs)?;
    assert!(desk_of(&host).tried().is_none() && !live_waiting_for_admin(&host), "not before it is saved");
    assert!(live_saved(&mut host, true));
    let (opened, _, mut saved) = tv.join().unwrap();
    opened.unwrap();
    assert_eq!(person.join().unwrap().recv()?.0, 0, "the code goes once it is used");
    assert!(host.gate.asks.desk.list().is_empty() && wrong(&host) == 0);
    assert!(live_waiting_for_admin(&host));
    live_close(&mut host);
    // An ordinary pairing from here on: a reconnect asks for nothing.
    let at = addr.clone();
    let again = thread::spawn(move || Live::new(false).connect(&at, NEW_CODE, "", "", &mut saved).is_ok());
    host.connect(&addr, "", "", "", &mut hs)?;
    assert!(again.join().unwrap());
    assert!(live_waiting_for_admin(&host));
    Ok(())
}

#[test]
fn a_wrong_code_is_used_up_and_the_device_shows_a_new_one() -> anyhow::Result<()> {
    let (mut host, addr, desk) = host();
    let mut hs = settings(320, 240);
    let (tv, codes) = device(&addr);
    let person = person(&addr, move || {
        let first = shown(&codes);
        let id = card(&desk, 0).id;
        assert!(desk.type_code(id, &other(&first)));
        let second = shown(&codes);
        assert!(card(&desk, id).again);
        assert!(desk.type_code(0, &second));
    });
    let e = host.connect(&addr, "", "", "", &mut hs).unwrap_err();
    assert!(e.downcast_ref::<pair::WrongCode>().is_some(), "{e:#}");
    assert_eq!((wrong(&host), hs.length), (1, 0));
    host.connect(&addr, "", "", "", &mut hs)?;
    assert!(live_saved(&mut host, true));
    person.join().unwrap();
    tv.join().unwrap().0.unwrap();
    assert_eq!(wrong(&host), 0);
    Ok(())
}

#[test]
fn a_device_stops_after_three_wrong_codes() {
    let (mut host, addr, desk) = host();
    let (tv, codes) = device(&addr);
    let person = person(&addr, move || {
        let mut last = 0;
        for _ in 0..pair::ASK_TRIES {
            let code = shown(&codes);
            last = card(&desk, last).id;
            assert!(desk.type_code(last, &other(&code)));
        }
    });
    let mut hs = settings(320, 240);
    for _ in 0..pair::ASK_TRIES {
        assert!(host.connect(&addr, "", "", "", &mut hs).is_err());
    }
    person.join().unwrap();
    let (opened, path, saved) = tv.join().unwrap();
    assert!(opened.is_err() && path == pair::ASK_WRONG && saved.length == 0 && hs.length == 0);
    assert_eq!(wrong(&host), 3);
}

#[test]
fn a_typed_code_pairs_during_a_session() -> anyhow::Result<()> {
    let (mut host, addr, desk) = host();
    let mut hs = settings(320, 240);
    let (first, codes) = device(&addr);
    let typed = person(&addr, {
        let desk = desk.clone();
        move || {
            let code = shown(&codes);
            card(&desk, 0);
            assert!(desk.type_code(0, &code));
        }
    });
    host.connect(&addr, "", "", "", &mut hs)?;
    assert!(live_saved(&mut host, true));
    typed.join().unwrap();
    first.join().unwrap().0.unwrap();
    // The first device's session goes on while another asks. The host hears
    // a wrong code, then the right one, and never leaves its session.
    let session = host.session;
    let (tx, codes) = channel();
    let second = thread::spawn(move || {
        SHOWN_TO.set(Some(tx));
        let tcp = TcpStream::connect(&addr).unwrap();
        let signal = pair::Signal { name: "Duo".into(), stops: pair::STOPS.load(std::sync::atomic::Ordering::SeqCst), ..tcp.into() };
        let mut hello = pair::Hello { width: 320, height: 240, ..Default::default() };
        hello.caps.insert(crate::caps::Capability::PairBusy);
        let bad = pair::Pair::open(signal, false, &[], "1234", "", hello, Default::default()).err().unwrap();
        assert!(bad.downcast_ref::<pair::Mistyped>().is_some(), "{bad:#}");
        let tcp = TcpStream::connect(&addr).unwrap();
        let signal = pair::Signal { name: "Duo".into(), stops: pair::STOPS.load(std::sync::atomic::Ordering::SeqCst), ..tcp.into() };
        let mut hello = pair::Hello { width: 320, height: 240, ..Default::default() };
        hello.caps.insert(crate::caps::Capability::PairBusy);
        pair::Pair::open(signal, false, &[], "5678", "", hello, Default::default()).err().unwrap()
    });
    let _ = codes;
    let start = Instant::now();
    let mut last = 0;
    while !second.is_finished() {
        assert!(start.elapsed() < Duration::from_secs(10));
        host.step()?;
        if let [only] = &desk.list()[..]
            && only.id != last
        {
            assert!(desk.answer(only.id, if last == 0 { "4321" } else { "5678" }, true));
            last = only.id;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let paired = second.join().unwrap();
    assert!(paired.downcast_ref::<pair::PairedWhileBusy>().is_some(), "{paired:#}");
    assert_eq!(desk.allowing(Instant::now()).unwrap().0, last);
    assert!(!live_waiting_for_admin(&host));
    assert_eq!((host.session, wrong(&host)), (session, 0));
    Ok(())
}

extern "C" fn cannot_save(event: i32, _: *const c_char, _: u32) -> i32 {
    if event == 6 { -1 } else { 1 }
}
fn desk_of(host: &Live) -> &Desk {
    &host.gate.asks.desk
}
/// The host can't save its list. The code was right, and yet nobody is paired:
/// not at the host, and the device hears why and keeps nothing.
#[test]
fn a_pairing_that_cannot_be_saved_is_none() -> anyhow::Result<()> {
    let (mut host, addr, desk) = host();
    let mut hs = settings(320, 240);
    let (tv, codes) = device(&addr);
    let typed = person(&addr, move || {
        let code = shown(&codes);
        card(&desk, 0);
        assert!(desk.type_code(0, &code));
    });
    host.connect(&addr, "", "", "", &mut hs)?;
    typed.join().unwrap();
    assert!(!host.timing.confirmed, "the device doesn't hear that it is paired yet");
    assert!(!live_saved(&mut host, false));
    assert!(matches!(desk_of(&host).tried(), Some((_, false))) && desk_of(&host).unsaved());
    assert_eq!(wrong(&host), 0, "it doesn't count as a wrong code");
    live_close(&mut host);
    let (opened, _, s) = tv.join().unwrap();
    assert_eq!(opened.unwrap_err(), pair::ASK_UNSAVED);
    assert_eq!(s.length, 0);
    Ok(())
}

/// The same while another device is connected: that one's session goes on.
#[test]
fn a_pairing_during_a_session_that_cannot_be_saved_is_none() -> anyhow::Result<()> {
    let (mut host, addr, desk) = host();
    let mut hs = settings(320, 240);
    let (first, codes) = device(&addr);
    let typed = person(&addr, {
        let desk = desk.clone();
        move || {
            let code = shown(&codes);
            card(&desk, 0);
            assert!(desk.type_code(0, &code));
        }
    });
    host.connect(&addr, "", "", "", &mut hs)?;
    assert!(live_saved(&mut host, true));
    typed.join().unwrap();
    first.join().unwrap().0.unwrap();
    live_pairing(&mut host, Some(cannot_save), 0);
    let (second, codes) = device(&addr);
    let start = Instant::now();
    let mut code = None;
    while !desk.unsaved() {
        assert!(start.elapsed() < Duration::from_secs(10));
        host.step()?;
        if code.is_none() && !desk.list().is_empty() {
            code = Some(shown(&codes));
            assert!(desk.type_code(0, code.as_ref().unwrap()));
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(host.busy_paired.is_none());
    let (opened, _, s) = second.join().unwrap();
    assert_eq!(opened.unwrap_err(), pair::ASK_UNSAVED);
    assert_eq!(s.length, 0);
    Ok(())
}

extern "C" fn leaves_it(event: i32, _: *const c_char, _: u32) -> i32 {
    i32::from(event != 6)
}
/// A host that didn't save it, for whatever reason, has no pairing either.
#[test]
fn a_pairing_during_a_session_that_was_not_saved_is_none() -> anyhow::Result<()> {
    let (mut host, addr, desk) = host();
    paired(&mut host, &addr, &mut settings(320, 240))?;
    live_pairing(&mut host, Some(leaves_it), 0);
    let before = host.pairings.clone();
    let (second, codes) = device(&addr);
    let start = Instant::now();
    let mut typed = false;
    while !second.is_finished() {
        assert!(start.elapsed() < Duration::from_secs(10));
        host.step()?;
        if !typed && !desk.list().is_empty() {
            assert!(desk.type_code(0, &shown(&codes)));
            typed = true;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let (opened, _, s) = second.join().unwrap();
    assert_eq!((opened.unwrap_err().as_str(), s.length), (pair::ASK_UNSAVED, 0));
    assert!(host.busy_paired.is_none() && host.pairings == before);
    Ok(())
}

/// While a host waits until a refused device has heard why, it asks its app nothing:
/// that may be the thread that closes.
#[test]
fn a_host_that_closes_serves_nobody_else() -> anyhow::Result<()> {
    let (mut host, addr, desk) = host();
    paired(&mut host, &addr, &mut settings(320, 240))?;
    let (tx, asked) = channel();
    SHOWN_TO.set(Some(tx));
    let mut other = TcpStream::connect(&addr)?;
    other.write_all(&pair::Dial::start(&[], "1234", false)?.1)?;
    thread::sleep(Duration::from_millis(50));
    host.timing.closing = true;
    for _ in 0..50 {
        host.transport()?;
        thread::sleep(Duration::from_millis(1));
    }
    assert!(asked.try_recv().is_err() && desk.list().is_empty());
    // It is still there for whoever serves next.
    host.timing.closing = false;
    let start = Instant::now();
    while desk.list().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(5));
        host.transport()?;
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(asked.try_recv()?.0, 5);
    Ok(())
}

/// Another device that asks at once doesn't turn "couldn't be saved" into a wrong code.
#[test]
fn unsaved_outlasts_the_next_request() {
    let (mut host, _, desk) = host();
    let now = Instant::now();
    let (_tv, _) = asks(&mut host.gate, "192.168.1.5", "TV", now);
    assert!(desk.type_code(0, "1234"));
    assert!(host.gate.typed(now).is_some());
    host.gate.typed_unsaved();
    let (_other, _) = asks(&mut host.gate, "192.168.1.6", "Phone", Instant::now());
    assert!(desk.unsaved());
    thread::sleep(Duration::from_millis(3100));
    assert!(!desk.unsaved());
    assert!(matches!(desk.outcome(), Some((_, false, true))), "--pair may read it late");
}

/// Hold the host's half for ten seconds, as if the device slept through it.
fn sleeping(addr: &str, desk: Desk, typed: &'static str) -> (String, thread::JoinHandle<u32>) {
    let relay = TcpListener::bind("127.0.0.1:0").unwrap();
    let via = relay.local_addr().unwrap().to_string();
    let at = addr.to_owned();
    let run = person(addr, move || {
        let mut tv = relay.accept().unwrap().0;
        let mut host = TcpStream::connect(at).unwrap();
        let (mut from, mut to) = (tv.try_clone().unwrap(), host.try_clone().unwrap());
        let send = thread::spawn(move || std::io::copy(&mut from, &mut to));
        let mut shown = [0];
        host.read_exact(&mut shown).unwrap();
        assert_eq!(shown, [SHOWN]);
        tv.write_all(&shown).unwrap();
        let id = card(&desk, 0).id;
        assert!(desk.type_code(id, typed));
        let mut half = [0; 33];
        host.read_exact(&mut half).unwrap();
        thread::sleep(Duration::from_secs(10));
        tv.write_all(&half).unwrap();
        std::io::copy(&mut host, &mut tv).unwrap();
        tv.shutdown(std::net::Shutdown::Write).unwrap();
        let _ = send.join().unwrap(); // The host may have closed before the hello.
        id
    });
    (via, run)
}

#[test]
fn asking_after_sleep_pairs_on_an_idle_host() -> anyhow::Result<()> {
    let (mut host, addr, desk) = host();
    let (via, typed) = sleeping(&addr, desk.clone(), "1234");
    let tv = thread::spawn(move || {
        let mut s = settings(320, 240);
        let mut live = Live::new(false);
        live.gate.asks.stops = pair::STOPS.load(std::sync::atomic::Ordering::SeqCst);
        live.connect(&via, "1234", "", "", &mut s)?;
        Ok::<_, anyhow::Error>(s.length)
    });
    let mut hs = settings(320, 240);
    let opened = host.connect(&addr, "", "", "", &mut hs);
    let id = typed.join().unwrap();
    opened?;
    assert!(live_saved(&mut host, true)); // the device waits for it
    assert!(tv.join().unwrap()? > 0 && hs.length > 0);
    assert_eq!(desk.tried(), Some((id, true)));
    assert_eq!(wrong(&host), 0);
    Ok(())
}

fn paired(host: &mut Live, addr: &str, hs: &mut Settings) -> anyhow::Result<Box<Settings>> {
    let (first, codes) = device(addr);
    let typing = host.gate.asks.desk.clone();
    let typed = person(addr, move || {
        let code = shown(&codes);
        assert!(typing.type_code(card(&typing, 0).id, &code));
    });
    host.connect(addr, "", "", "", hs)?;
    assert!(live_saved(host, true));
    typed.join().unwrap();
    let (opened, _, saved) = first.join().unwrap();
    opened.unwrap();
    Ok(saved)
}

/// Stop before the device dials again, whether paired while busy or refused.
fn one_dial(via: String) -> thread::JoinHandle<anyhow::Error> {
    thread::spawn(move || {
        let mut live = Live::new(false);
        live.gate.asks.stops = pair::STOPS.load(std::sync::atomic::Ordering::SeqCst);
        live.open(&via, "1234", "", "", &mut settings(320, 240)).unwrap_err()
    })
}

#[test]
fn asking_after_sleep_pairs_during_a_session() -> anyhow::Result<()> {
    let (mut host, addr, desk) = host();
    let mut hs = settings(320, 240);
    paired(&mut host, &addr, &mut hs)?;
    let session = host.session;
    let (via, typed) = sleeping(&addr, desk.clone(), "1234");
    let second = one_dial(via);
    let start = Instant::now();
    while !second.is_finished() {
        assert!(start.elapsed() < Duration::from_secs(20));
        host.step()?;
        thread::sleep(Duration::from_millis(2));
    }
    let paired = second.join().unwrap();
    assert!(paired.downcast_ref::<pair::PairedWhileBusy>().is_some(), "{paired:#}");
    assert_eq!(desk.tried(), Some((typed.join().unwrap(), true)));
    assert_eq!((host.session, wrong(&host)), (session, 0));
    Ok(())
}

#[test]
fn asking_without_answering_still_counts() -> anyhow::Result<()> {
    let (mut host, addr, desk) = host();
    let typing = desk.clone();
    let typed = person(&addr, move || {
        let id = card(&typing, 0).id;
        assert!(typing.type_code(id, "1234"));
        id
    });
    let mut tv = TcpStream::connect(&addr)?;
    tv.write_all(&pair::Dial::start(&[], "1234", false)?.1)?;
    let start = Instant::now();
    let mut hs = settings(320, 240);
    assert!(host.connect(&addr, "", "", "", &mut hs).is_err());
    let took = start.elapsed();
    assert!((29..35).contains(&took.as_secs()), "{took:?}");
    let mut reply = [0; 34];
    tv.read_exact(&mut reply)?;
    assert_eq!(reply[0], SHOWN);
    assert_eq!(tv.read(&mut [0])?, 0);
    assert_eq!(desk.tried(), Some((typed.join().unwrap(), false)));
    assert_eq!((wrong(&host), hs.length), (1, 0));
    // The timeout used one of the three free tries.
    for n in 2..=4 {
        let now = Instant::now();
        let (_tv, _) = asks(&mut host.gate, "192.168.1.5", "TV", now);
        assert!(desk.type_code(0, "1234"));
        host.gate.typed(now).unwrap();
        host.gate.typed_wrong();
        assert_eq!(wrong(&host), n);
    }
    let _next = asks(&mut host.gate, "100.100.1.2", "Duo", Instant::now());
    assert!((9..=10).contains(&desk.wait()) && !desk.type_code(0, "1234"));
    Ok(())
}

#[test]
fn asking_after_sleep_with_a_wrong_code_uses_up_the_request() {
    let (mut host, addr, desk) = host();
    let (via, typed) = sleeping(&addr, desk.clone(), "4321");
    let tv = one_dial(via);
    let mut hs = settings(320, 240);
    let e = host.connect(&addr, "", "", "", &mut hs).unwrap_err();
    assert!(e.downcast_ref::<pair::WrongCode>().is_some(), "{e:#}");
    assert!(tv.join().unwrap().downcast_ref::<pair::Mistyped>().is_some());
    let id = typed.join().unwrap();
    assert_eq!(desk.tried(), Some((id, false)));
    assert_eq!((wrong(&host), hs.length), (1, 0));
    assert!(desk.list().is_empty() && !desk.type_code(id, "1234"));
}

#[test]
fn a_paired_viewer_is_not_asking_and_still_has_three_seconds() -> anyhow::Result<()> {
    let (mut host, addr, _) = host();
    let mut hs = settings(320, 240);
    let saved = paired(&mut host, &addr, &mut hs)?;
    live_close(&mut host);
    let mut tv = TcpStream::connect(&addr)?;
    tv.write_all(&pair::Dial::start(saved.credentials()?, "", false)?.1)?;
    let start = Instant::now();
    assert!(host.connect(&addr, "", "", "", &mut hs).is_err());
    let took = start.elapsed();
    assert!((2800..5000).contains(&took.as_millis()), "{took:?}");
    tv.read_exact(&mut [0; 33])?;
    assert_eq!(tv.read(&mut [0])?, 0);
    assert_eq!(wrong(&host), 0);
    Ok(())
}

#[test]
fn an_older_host_needs_its_own_code() {
    // One that hangs up at once, and one that is busy.
    for busy in [false, true] {
        let old = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = old.local_addr().unwrap().to_string();
        let (tv, codes) = device(&addr);
        let (mut s, _) = old.accept().unwrap();
        s.read_exact(&mut [0; HEAD]).unwrap();
        if busy {
            s.write_all(&[b'!'; 33]).unwrap();
        }
        drop(s);
        shown(&codes);
        let (opened, path, _) = tv.join().unwrap();
        assert!(opened.is_err() && path == pair::ASK_OLD, "{opened:?} {path}");
    }
}

#[test]
fn no_means_no() {
    let (mut host, addr, desk) = host();
    let (tv, codes) = device(&addr);
    let person = person(&addr, move || {
        shown(&codes);
        desk.decline(card(&desk, 0).id);
    });
    let start = Instant::now();
    while !tv.is_finished() {
        assert!(start.elapsed() < Duration::from_secs(5), "the device still waits");
        pump(&mut host);
    }
    person.join().unwrap();
    let (opened, path, _) = tv.join().unwrap();
    assert!(opened.is_err() && path == pair::ASK_DECLINED && wrong(&host) == 0, "{path}");
}
/// The host's side of a wait, without its blocking connect.
fn pump(host: &mut Live) {
    if let Ok((s, from)) = host.listener.accept() {
        let _ = s.set_nonblocking(false);
        let mut first = [0; HEAD];
        while s.peek(&mut first).unwrap_or(0) < HEAD {}
        thread::sleep(Duration::from_millis(5));
        host.gate.ask(s, from.ip(), Opener::Local, false, Instant::now());
    }
    host.gate.typed(Instant::now());
    thread::sleep(Duration::from_millis(1));
}

/// A device that asks by hand: its end, and what the host said.
fn asks(gate: &mut Gate, from: &str, name: &str, at: Instant) -> (TcpStream, u8) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut mine = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let theirs = listener.accept().unwrap().0;
    let mut first = vec![b'R', b'A'];
    first.extend([7; 32]);
    first.push(name.len() as u8);
    first.extend(name.as_bytes());
    mine.write_all(&first).unwrap();
    let from: IpAddr = from.parse().unwrap();
    let kind = if from.to_string().starts_with("100.") { Opener::Tailnet } else { Opener::Local };
    gate.ask(theirs, from, kind, false, at);
    let mut told = [0];
    mine.read_exact(&mut told).unwrap();
    (mine, told[0])
}
fn gate() -> Gate {
    let mut g = Gate::default();
    g.ui.prompt = Some(prompt);
    g
}

#[test]
fn a_code_for_a_device_that_just_left_gets_an_answer() {
    let mut g = gate();
    let now = Instant::now();
    let (mine, _) = asks(&mut g, "192.168.1.5", "TV", now);
    let desk = g.asks.desk.clone();
    let id = desk.list()[0].id;
    assert!(desk.answer(id, "1234", true));
    drop(mine);
    let until = Instant::now() + Duration::from_secs(3);
    // The other end hears of it a moment later.
    while g.asks.waiting[0].stream.peek(&mut [0]).is_err() && Instant::now() < until {
        thread::sleep(Duration::from_millis(1));
    }
    while !desk.list().is_empty() && Instant::now() < until {
        assert!(g.typed(Instant::now()).is_none());
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(desk.tried(), Some((id, false)));
    assert!(desk.allowing(Instant::now()).is_none());
    assert_eq!((g.ledger.typed_wrong(), desk.wait()), (0, 0));
}

/// Nothing a stranger writes stands on the card, spelled-out codes included.
#[test]
fn a_name_cannot_carry_the_code() {
    let mut g = gate();
    let now = Instant::now();
    for (name, card) in [
        ("TV code 4821", "A new device"),
        ("enter four two zero one", "A new device"),
        ("iPhone enter four two zero one", "An iPhone"),
        ("", "A new device"),
        ("MacBook-Pro.local", "A Mac"),
        ("steamdeck", "A Steam Deck"),
        ("Browser", "A browser"),
    ] {
        let _held = asks(&mut g, "192.168.1.5", name, now);
        assert_eq!(g.asks.desk.list().pop().unwrap().name, card);
    }
}

#[test]
fn a_device_that_hangs_up_after_the_answer_still_counts() {
    let mut g = gate();
    let now = Instant::now();
    for n in 1..=5 {
        let (mine, told) = asks(&mut g, "192.168.1.5", "TV", now);
        assert_eq!(told, SHOWN);
        let typed = g.asks.desk.type_code(0, "1234");
        if n == 5 {
            // Three were free. The fourth made everyone wait.
            assert!(!typed && (9..=10).contains(&g.asks.desk.wait()));
            break;
        }
        assert!(typed);
        let (ask, code) = g.typed(now).unwrap();
        assert_eq!((ask.id, &code[..]), (n, "1234"));
        assert_eq!(g.ledger.typed_wrong(), n);
        drop(mine);
    }
    // Another device waits as long: the count is the host's.
    let (_mine, _) = asks(&mut g, "100.100.1.2", "Duo", now);
    let id = g.asks.desk.list().last().unwrap().id;
    assert!(!g.asks.desk.type_code(id, "1234"));
    g.typed_right(42);
    assert!(g.asks.desk.type_code(id, "1234"));
}

#[test]
fn a_code_is_for_one_device_and_none_is_chosen_for_you() {
    let mut g = gate();
    let now = Instant::now();
    let _a = asks(&mut g, "192.168.1.5", "TV", now);
    let _b = asks(&mut g, "192.168.1.6", "TV", now);
    let desk = g.asks.desk.clone();
    let list = desk.list();
    assert_eq!(list.iter().map(|r| &r.address[..]).collect::<Vec<_>>(), ["192.168.1.5", "192.168.1.6"]);
    assert!(!desk.type_code(0, "1234"));
    assert!(desk.type_code(list[1].id, "12 34"));
    // One guess at a time.
    assert!(!desk.type_code(list[0].id, "1234"));
    let (ask, code) = g.typed(now).unwrap();
    assert_eq!((ask.id, &code[..]), (list[1].id, "1234"));
    assert!(g.typed(now).is_none());
    assert_eq!(desk.list().len(), 1);
}

#[test]
fn strangers_cannot_fill_the_list_or_keep_cards_coming() {
    let mut g = gate();
    let mut now = Instant::now();
    let mut held = vec![];
    for (from, told) in [("192.168.1.1", SHOWN), ("192.168.1.2", SHOWN), ("192.168.1.3", SHOWN), ("192.168.1.4", OFF), ("100.100.1.2", SHOWN)] {
        let (mine, said) = asks(&mut g, from, "TV", now);
        assert_eq!(said, told, "{from}");
        held.push(mine);
    }
    // One that asks again replaces itself.
    held.push(asks(&mut g, "192.168.1.3", "TV", now).0);
    assert_eq!(g.asks.desk.list().len(), 4);
    // Nobody types: they time out, and after enough of them no card shows
    // for that network for a while. Tailscale's still do.
    now += LIFE;
    assert!(g.typed(now).is_none() && g.asks.desk.list().is_empty());
    for _ in 0..2 {
        assert_eq!(asks(&mut g, "192.168.1.1", "TV", now).1, SHOWN);
        now += LIFE;
        g.typed(now);
    }
    assert_eq!(asks(&mut g, "192.168.1.1", "TV", now).1, OFF);
    let (_duo, told) = asks(&mut g, "100.100.1.2", "Duo", now);
    assert_eq!(told, SHOWN);
    // An answer at the host opens the door again.
    g.asks.desk.decline(g.asks.desk.list()[0].id);
    g.typed(now);
    assert_eq!(asks(&mut g, "192.168.1.1", "TV", now).1, SHOWN);
}

#[test]
fn a_host_that_takes_no_devices_says_so() {
    for p in [None, Some(off as extern "C" fn(i32, *const c_char, u32) -> i32)] {
        let mut g = Gate::default();
        g.ui.prompt = p;
        assert_eq!(asks(&mut g, "192.168.1.1", "TV", Instant::now()).1, OFF);
        assert!(g.asks.desk.list().is_empty());
    }
}

/// The exchange holds only for the name the host was sent.
#[test]
fn a_changed_name_fails_the_exchange() {
    let run = |name: &str| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let tv = thread::spawn(move || {
            let mut tcp = TcpStream::connect(addr).unwrap();
            let stops = pair::STOPS.load(std::sync::atomic::Ordering::SeqCst);
            pair::ask_in(&mut tcp, "1234", "TV", stops).map(|k| k.secret).unwrap()
        });
        let mut s = listener.accept().unwrap().0;
        let mut first = [0; HEAD + 2];
        s.read_exact(&mut first).unwrap();
        assert_eq!(&first[HEAD..], b"TV");
        s.write_all(&[SHOWN]).unwrap();
        let asked = Asked { msg: first[1..34].to_vec(), name: name.into() };
        let host = pair::answer(&mut s, "1234", &asked).unwrap().secret;
        host == tv.join().unwrap()
    };
    assert!(run("TV") && !run("Duo"));
}

/// The person at the device gives up, or the host goes away.
#[test]
fn the_wait_ends_early() {
    for (stopped, said) in [(true, pair::ASK_STOPPED), (false, pair::ASK_LATE)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let mut host = listener.accept().unwrap().0;
        // It answers what it has read, or its going away could take the answer along.
        let host = thread::spawn(move || {
            host.read_exact(&mut [0; HEAD + 2]).unwrap();
            host.write_all(&[SHOWN]).unwrap();
            stopped.then_some(host)
        });
        // The real count is shared with tests that run beside this one.
        let stops = pair::STOPS.load(std::sync::atomic::Ordering::SeqCst) + u64::from(stopped);
        let start = Instant::now();
        let e = pair::ask_in(&mut tcp, "1234", "TV", stops).err().unwrap();
        assert!(e.to_string() == said && start.elapsed() < Duration::from_secs(5), "{e:#}");
        host.join().unwrap();
    }
}

/// `laminar-host --pair 1234`, over the socket that the apps use.
#[cfg(unix)]
#[test]
fn a_code_typed_over_the_share_socket() -> anyhow::Result<()> {
    use crate::share::{Server, Status, type_code};
    let dir = std::path::PathBuf::from(format!("/tmp/lsh-{}-ask", std::process::id()));
    let path = dir.join("s");
    let server = Server::open(&path, |c| panic!("{c:?} reached the host"))?;
    let mut g = gate();
    server.desk(g.asks.desk.clone())?;
    server.publish(&Status { name: "nix".into(), ..Default::default() })?;
    let wait = Duration::from_secs(5);
    let e = type_code(&path, 0, "1234", wait).unwrap_err().to_string();
    assert!(e.starts_with("No device is asking"), "{e}");
    let now = Instant::now();
    let _tv = asks(&mut g, "192.168.1.5", "TV", now).0;
    let _duo = asks(&mut g, "100.100.1.2", "iPhone Duo", now).0;
    // The board looks a few times a second.
    thread::sleep(Duration::from_millis(500));
    let e = type_code(&path, 0, "1234", wait).unwrap_err().to_string();
    assert!(e.contains("2 devices") && e.contains("2  An iPhone at 100.100.1.2"), "{e}");
    let mut held = vec![];
    for right in [false, true] {
        let typing = thread::spawn({
            let path = path.clone();
            let id = g.asks.desk.list().last().unwrap().id;
            move || type_code(&path, id, "1234", wait).map_err(|e| e.to_string())
        });
        let (ask, _) = loop {
            assert!(!typing.is_finished() && now.elapsed() < Duration::from_secs(20));
            if let Some(typed) = g.typed(Instant::now()) {
                break typed;
            }
            thread::sleep(Duration::from_millis(5));
        };
        if right { g.typed_right(42) } else { g.typed_wrong() }
        assert_eq!(typing.join().unwrap().is_ok(), right, "{}", ask.id);
        if !right {
            held.push(asks(&mut g, "100.100.1.2", "Duo", now).0);
            thread::sleep(Duration::from_millis(500));
        }
    }
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[cfg(unix)]
#[test]
fn administrator_access_holds_only_the_paired_viewer_until_done_or_timeout() -> anyhow::Result<()> {
    use crate::share::{Client, Command, Server, Status};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("private/s");
    let server = Server::open(&path, |c| panic!("{c:?} reached the host"))?;
    let mut g = gate();
    let desk = g.asks.desk.clone();
    server.desk(desk.clone())?;
    let status = Status { name: "PC".into(), ..Default::default() };
    server.publish(&status)?;
    let (tx, rx) = channel();
    let mut client = Client::dial(&path, move |st| { let _ = tx.send(st); })?;
    for (tick, success, release) in [(true, false, false), (false, true, false), (true, true, true), (true, true, false)] {
        let now = Instant::now();
        let (_stream, _) = asks(&mut g, "192.168.1.5", "Phone", now);
        let id = desk.list()[0].id;
        let mut msg = serde_json::json!({"cmd":"type_code","id":id,"code":"1234"});
        if tick { msg["allow"] = true.into(); }
        let cmd = serde_json::from_value::<Command>(msg.clone())?;
        assert_eq!(serde_json::to_value(&cmd)?, msg);
        client.send(&cmd)?;
        while g.typed(Instant::now()).is_none() {
            assert!(now.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(desk.allowing(Instant::now()).is_none());
        if success { g.typed_right(42); } else { g.typed_wrong(); }
        server.publish(&status)?;
        let result = loop {
            let st = rx.recv_timeout(Duration::from_secs(3))?.unwrap();
            if st.tried == id { break st; }
        };
        assert_eq!(result.tried_right, success);
        if !success || !tick {
            assert!(result.allowing.is_none() && desk.allowing(Instant::now()).is_none());
            continue;
        }
        let approval = result.allowing.unwrap();
        assert_eq!((approval.id, approval.device.as_str()), (id, "000000000000002a"));
        assert_eq!(desk.allowing(Instant::now()), Some((id, 42)));
        if release {
            let done = |n| serde_json::from_value(serde_json::json!({"cmd":"allow_done","id":id,"device":format!("{n:016x}")})).unwrap();
            client.send(&done(43))?;
            let barrier = Command::Seen;
            let version = desk.version();
            client.send(&barrier)?;
            while desk.version() == version {
                assert!(now.elapsed() < Duration::from_secs(3));
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(desk.allowing(Instant::now()), Some((id, 42)));
            client.send(&done(42))?;
            while desk.allowing(Instant::now()).is_some() {
                assert!(now.elapsed() < Duration::from_secs(3));
                thread::sleep(Duration::from_millis(5));
            }
        } else {
            assert!(desk.allowing(Instant::now() + Duration::from_secs(61)).is_none());
        }
    }
    Ok(())
}

/// A host whose disk or Keychain hangs: event 6 answers when the test says so.
static SAVE: std::sync::Mutex<Option<Receiver<i32>>> = std::sync::Mutex::new(None);
static SAVES: std::sync::Mutex<()> = std::sync::Mutex::new(());
extern "C" fn hangs(event: i32, _: *const c_char, _: u32) -> i32 {
    if event != 6 { return 1 }
    let answer = SAVE.lock().unwrap().take().unwrap();
    answer.recv().unwrap_or(-1)
}
/// Steps the session until `done`, and says the longest step.
fn steps(host: &mut Live, what: &str, mut done: impl FnMut(&mut Live) -> bool) -> Duration {
    let (start, mut longest) = (Instant::now(), Duration::ZERO);
    while !done(host) {
        assert!(start.elapsed() < Duration::from_secs(10), "{what}");
        let t = Instant::now();
        host.step().unwrap();
        longest = longest.max(t.elapsed());
        thread::sleep(Duration::from_millis(1));
    }
    longest
}
/// A session, and a second device whose code was typed while the save hangs.
fn hanging() -> (Live, String, Desk, Box<Settings>, Device, Sender<i32>) {
    let (mut host, addr, desk) = host();
    let mut hs = Box::new(settings(320, 240));
    paired(&mut host, &addr, &mut hs).unwrap();
    let (say, answer) = channel();
    *SAVE.lock().unwrap() = Some(answer);
    live_pairing(&mut host, Some(hangs), 0);
    let (second, codes) = device(&addr);
    steps(&mut host, "the request", |_| !desk.list().is_empty());
    assert!(desk.type_code(0, &shown(&codes)));
    steps(&mut host, "the save", |h| h.saving.coded() && SAVE.lock().unwrap().is_none());
    (host, addr, desk, hs, second, say)
}

#[test]
fn a_slow_save_holds_up_no_session() {
    let _one = SAVES.lock().unwrap_or_else(|e| e.into_inner());
    let (mut host, addr, desk, mut hs, second, say) = hanging();
    let start = Instant::now();
    let longest = steps(&mut host, "a second", |_| start.elapsed() > Duration::from_secs(1));
    assert!(longest < Duration::from_millis(300), "{longest:?}");
    // Nothing counts yet, here or there.
    assert!(!second.is_finished() && desk.tried().is_none_or(|(_, right)| right) && host.pairings.is_none());
    say.send(1).unwrap();
    // Now it is paired, and comes in the usual way.
    let end = loop {
        assert!(start.elapsed() < Duration::from_secs(10));
        if let Err(e) = host.step() { break e.to_string() }
        thread::sleep(Duration::from_millis(1));
    };
    assert_eq!((end.as_str(), wrong(&host)), ("another device took over", 0));
    assert!(desk.outcome().unwrap().1);
    let now = host.paired_now();
    live_close(&mut host);
    hs.store(&now).unwrap();
    host.connect(&addr, "", "", "", &mut hs).unwrap();
    let (opened, _, s) = second.join().unwrap();
    opened.unwrap();
    let id = serde_json::from_slice::<pair::Vault>(s.credentials().unwrap()).unwrap().viewer_id();
    assert!(serde_json::from_slice::<pair::Vault>(&now).unwrap().has(id));
}

/// The session ends before the save does. The device hears how it went from the host as it
/// waits for the next one, and the code isn't called wrong.
#[test]
fn a_save_outlasts_its_session() {
    let _one = SAVES.lock().unwrap_or_else(|e| e.into_inner());
    for kept in [1, -1] {
        let (mut host, addr, desk, mut hs, second, say) = hanging();
        live_close(&mut host);
        let stop = person(&addr, {
            let desk = desk.clone();
            move || {
                thread::sleep(Duration::from_millis(300));
                assert!(!second.is_finished() && !desk.unsaved());
                say.send(kept).unwrap();
                let (opened, _, s) = second.join().unwrap();
                (opened, s)
            }
        });
        // The paired device comes straight back. One that isn't on file doesn't.
        let opened = if kept == 1 {
            host.connect(&addr, "", "", "", &mut hs)
        } else {
            thread::scope(|scope| {
                scope.spawn(|| {
                    while !desk.unsaved() { thread::sleep(Duration::from_millis(5)); }
                    let _ = TcpStream::connect(&addr).unwrap().write_all(&[b'V'; 42]);
                });
                host.connect(&addr, "", "", "", &mut hs)
            })
        };
        let (device, s) = stop.join().unwrap();
        assert_eq!((opened.is_ok(), device.is_ok(), s.length > 0), (kept == 1, kept == 1, kept == 1), "{opened:?} {device:?}");
        assert_eq!((desk.outcome().unwrap().1, desk.unsaved(), wrong(&host)), (kept == 1, kept != 1, 0));
    }
}

/// The device gave up during the save. Its code was right all the same.
#[test]
fn a_device_that_left_during_its_save_had_the_right_code() {
    let _one = SAVES.lock().unwrap_or_else(|e| e.into_inner());
    let (mut host, _, desk, _, _second, say) = hanging();
    host.saving.hang_up();
    say.send(1).unwrap();
    steps(&mut host, "the end of the save", |h| !h.saving.coded());
    assert_eq!((desk.unsaved(), wrong(&host)), (true, 0));
}

/// Removed while its save was under way: it is off the list, so it isn't paired.
#[test]
fn a_device_removed_before_it_heard_is_not_paired() {
    let _one = SAVES.lock().unwrap_or_else(|e| e.into_inner());
    let (mut host, _, _, _, second, say) = hanging();
    let id = host.saving.device().unwrap();
    pair::GONE.lock().unwrap().push(id);
    say.send(1).unwrap();
    steps(&mut host, "its answer", |_| second.is_finished());
    let (opened, _, s) = second.join().unwrap();
    assert_eq!((opened.unwrap_err().as_str(), s.length), (pair::ASK_UNSAVED, 0));
    assert!(!serde_json::from_slice::<pair::Vault>(&host.paired_now()).unwrap().has(id));
}

/// Removing the connected device from another thread ends its session on the session's own.
#[test]
fn a_removal_from_another_thread_ends_the_session() {
    let (mut host, addr, _) = host();
    let mut hs = settings(320, 240);
    paired(&mut host, &addr, &mut hs).unwrap();
    let id = host.link.as_ref().unwrap().viewer;
    let removed = thread::spawn(move || {
        let id = std::ffi::CString::new(format!("{id:016x}")).unwrap();
        assert_eq!(unsafe { live_remove_viewer(&mut hs, id.as_ptr()) }, 1);
        live_removed(true);
    });
    let start = Instant::now();
    let e = loop {
        assert!(start.elapsed() < Duration::from_secs(5));
        if let Err(e) = host.step() { break e }
        thread::sleep(Duration::from_millis(1));
    };
    removed.join().unwrap();
    assert_eq!((e.to_string().as_str(), live_end(&mut host, -1), left(&e)), ("viewer removed", 3, 1));
    assert!(live_viewer_removed(&host));
}

/// The session ends while a new device's code is still being checked. The next wait goes on
/// with it, and meanwhile takes no other code.
#[test]
fn a_check_outlasts_its_session() {
    let _one = SAVES.lock().unwrap_or_else(|e| e.into_inner());
    let (mut host, addr, desk) = host();
    let mut hs = Box::new(settings(320, 240));
    paired(&mut host, &addr, &mut hs).unwrap();
    let (say, answer) = channel();
    *SAVE.lock().unwrap() = Some(answer);
    say.send(1).unwrap();
    live_pairing(&mut host, Some(hangs), 0);
    let (second, codes) = device(&addr);
    steps(&mut host, "the request", |_| !desk.list().is_empty());
    assert!(desk.type_code(0, &shown(&codes)));
    steps(&mut host, "the check", |h| h.saving.checking());
    live_close(&mut host);
    assert!(host.saving.coded() && !host.trying_here());
    host.connect(&addr, "", "", "", &mut hs).unwrap();
    let (opened, _, s) = second.join().unwrap();
    assert_eq!((opened.is_ok(), s.length > 0, desk.outcome().unwrap().1, wrong(&host)), (true, true, true, 0));
}

/// A failed check of one device never ends the turn of another's code.
#[test]
fn a_wrong_code_counts_for_its_own_device() {
    let _one = SAVES.lock().unwrap_or_else(|e| e.into_inner());
    let (mut host, addr, desk) = host();
    let mut hs = Box::new(settings(320, 240));
    paired(&mut host, &addr, &mut hs).unwrap();
    let (_second, codes) = device(&addr);
    steps(&mut host, "the request", |_| !desk.list().is_empty());
    assert!(desk.type_code(0, &other(&shown(&codes))));
    steps(&mut host, "the check", |h| h.saving.checking());
    live_close(&mut host);
    // It isn't over, so nothing is counted, and no other code is taken.
    assert!(host.saving.coded() && !host.trying_here() && host.gate.trying_code());
}

/// A check that ends without a word doesn't leave its code being tried for ever.
#[test]
fn a_check_that_breaks_off_is_over() {
    let (mut host, addr, desk) = host();
    paired(&mut host, &addr, &mut settings(320, 240)).unwrap();
    let (_second, codes) = device(&addr);
    steps(&mut host, "the request", |_| !desk.list().is_empty());
    assert!(desk.type_code(0, &shown(&codes)));
    let (ask, code) = host.gate.typed(Instant::now()).unwrap();
    host.saving.check(code, ask.from, ask.kind, |_| panic!("on purpose"));
    steps(&mut host, "its end", |h| !h.gate.trying_code());
    assert!(!host.saving.checking());
}
