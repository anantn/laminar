use super::*;
use crate::{Live, ice, live_close, live_controlling, tests::settings, viewer};
use std::{
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    thread,
    time::Instant,
};

/// A host and a viewer over loopback, each on a thread of its own as in
/// life, with a clipboard each. `net` says for a time whether the link is cut
/// and how many datagrams in a thousand are lost.
pub struct Pair {
    pub host: Clip,
    pub viewer: Clip,
    /// What the host's session pressed.
    pub typed: Arc<Mutex<Vec<crate::Action>>>,
    /// What the viewer's person is to do.
    pub does: Arc<Mutex<Vec<crate::Action>>>,
    pub(super) stop: Arc<AtomicBool>,
    threads: Vec<thread::JoinHandle<()>>,
}
pub fn pair(controlled: bool, net: fn(f64) -> (bool, u32)) -> Pair {
    pair_with(controlled, net, Duration::ZERO)
}
/// `busy`: for so long the host starts its encoder, once it lets the viewer control
/// it and has said so.
fn pair_with(controlled: bool, net: fn(f64) -> (bool, u32), busy: Duration) -> Pair {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let (host, viewer) = (Clip::default(), Clip::default());
    let stop = Arc::new(AtomicBool::new(false));
    let (typed, does) = (Arc::<Mutex<Vec<_>>>::default(), Arc::<Mutex<Vec<_>>>::default());
    let run = move |mut l: Live, stop: Arc<AtomicBool>, pressed: Arc<Mutex<Vec<_>>>| {
        let begun = Instant::now();
        while !stop.load(SeqCst) {
            let (cut, loss) = net(begun.elapsed().as_secs_f64());
            ice::GAP.set(cut);
            ice::LOSS.set(loss);
            if l.step().is_err() {
                break;
            }
            if l.host {
                pressed.lock().unwrap().extend(std::iter::from_fn(|| l.next_input()));
            } else {
                // What the viewer's person does.
                for a in pressed.lock().unwrap().drain(..) {
                    l.send_input(a).unwrap();
                }
            }
            thread::sleep(Duration::from_micros(500));
        }
        ice::GAP.set(false);
        ice::LOSS.set(0);
        live_close(&mut l);
    };
    let threads = vec![
        thread::spawn({
            let (addr, clip, stop, typed) = (addr.clone(), host.clone(), stop.clone(), typed.clone());
            move || {
                let mut l = Live::new(true);
                l.gate.ui.automatic = true;
                l.listener.set(listener);
                l.clip = Some(clip);
                l.connect(&addr, "12345678", "", "", &mut settings(320, 240)).unwrap();
                l.negotiated.insert(crate::PhysicalKeys);
                while !busy.is_zero() && l.step().unwrap() <= 0 {
                    thread::sleep(Duration::from_micros(500));
                }
                assert!(live_controlling(&mut l, i32::from(controlled)) >= 0);
                if !busy.is_zero() {
                    // The first sound or picture takes it along.
                    l.flush().unwrap();
                    thread::sleep(busy);
                }
                run(l, stop, typed);
            }
        }),
        thread::spawn({
            let (clip, stop, does) = (viewer.clone(), stop.clone(), does.clone());
            move || {
                let mut l = viewer::desktop();
                l.clip = Some(clip);
                l.connect(&addr, "12345678", "", "", &mut settings(320, 240)).unwrap();
                run(l, stop, does);
            }
        }),
    ];
    Pair { host, viewer, typed, does, stop, threads }
}
impl Pair {
    /// Both sides may share now.
    pub fn ready(self) -> Self {
        let begun = Instant::now();
        while !(self.host.state().open.is_some() && self.viewer.state().open.is_some()) {
            assert!(begun.elapsed() < LONG, "never opened");
            thread::sleep(Duration::from_millis(1));
        }
        self
    }
    pub fn end(self) {
        self.stop.store(true, SeqCst);
        for t in self.threads {
            t.join().unwrap();
        }
    }
}
pub fn calm(_: f64) -> (bool, u32) {
    (false, 0)
}
pub const LONG: Duration = Duration::from_secs(10);
pub const SHORT: Duration = Duration::from_millis(400);
pub fn text(t: &str) -> Copied {
    Copied { text: Some(t.into()), ..Default::default() }
}
pub fn theirs(clip: &Clip) -> Theirs {
    match clip.next(LONG) {
        Some(News::Copied(t)) => t,
        other => panic!("{other:?}"),
    }
}
/// Bytes that no two places share.
pub fn noise(n: usize) -> Vec<u8> {
    let mut x = n as u64 + 1;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
            (x >> 40) as u8
        })
        .collect()
}

#[test]
fn text_goes_both_ways_and_never_comes_back() {
    let p = pair(true, calm).ready();
    p.viewer.copied(text("from the viewer ✓"));
    assert_eq!(theirs(&p.host).text.as_deref(), Some("from the viewer ✓"));
    p.host.copied(text("from the host"));
    assert_eq!(theirs(&p.viewer).text.as_deref(), Some("from the host"));
    let long: String = (0..400_000).map(|n| char::from(b'a' + (n % 23) as u8)).collect();
    p.host.copied(text(&long));
    assert_eq!(theirs(&p.viewer).text.unwrap(), long);
    // The latest wins, and something private or empty sends nothing.
    for n in 0..50 {
        p.viewer.copied(text(&format!("copy {n}")));
    }
    let mut last = theirs(&p.host);
    while let Some(News::Copied(t)) = p.host.next(SHORT) {
        last = t;
    }
    assert_eq!(last.text.as_deref(), Some("copy 49"));
    p.viewer.copied(Copied::default());
    assert_eq!(p.host.next(SHORT), None);
    assert_eq!(p.viewer.next(Duration::ZERO), None);
    p.end();
}

#[test]
fn what_is_dropped_is_pasted_once_the_host_has_it() {
    let p = pair(true, calm).ready();
    let from = tempfile::tempdir().unwrap();
    let files = tree(from.path());
    p.viewer.paste(copied(files.clone()));
    let t = theirs(&p.host);
    assert!(t.count == 2);
    thread::sleep(SHORT); // told, but its clipboard hasn't it yet
    assert!(p.typed.lock().unwrap().is_empty());
    p.host.given(&t);
    let begun = Instant::now();
    while p.typed.lock().unwrap().is_empty() {
        assert!(begun.elapsed() < LONG);
        thread::sleep(Duration::from_millis(1));
    }
    // A copy is not pasted.
    p.viewer.copied(copied(files));
    p.host.given(&theirs(&p.host));
    thread::sleep(SHORT);
    let typed = p.typed.lock().unwrap().clone();
    assert!(matches!(typed[..], [a] if a.kind == 4 && a.key == u16::from(b'v')), "{}", typed.len());
    p.end();
}
/// Told first or given first, late, or for another offer.
/// A program that waits less long than an image takes would paste nothing.
#[test]
fn paste_keys_wait_until_the_image_is_here() {
    let p = pair(true, calm).ready();
    p.host.fetches();
    let typed = || p.typed.lock().unwrap().iter().map(|a| (a.kind, a.key)).collect::<Vec<_>>();
    let until = |n: usize| {
        let begun = Instant::now();
        while typed().len() < n {
            assert!(begun.elapsed() < LONG, "{:?}", typed());
            thread::sleep(Duration::from_millis(1));
        }
        begun.elapsed()
    };
    let key = |kind, key, modifiers| crate::Action { kind, key, modifiers, ..Default::default() };
    // From a phone: the host's own paste key, and what is typed after it.
    p.viewer.paste(Copied { image: Some(noise(300_000)), ..Default::default() });
    let t = theirs(&p.host);
    p.host.given(&t);
    let Some(News::Wanted(wanted)) = p.host.next(LONG) else { panic!() };
    assert_eq!(wanted, t);
    p.does.lock().unwrap().push(key(4, b'x'.into(), 0));
    thread::sleep(SHORT);
    assert!(typed().is_empty(), "{:?}", typed());
    assert!(p.host.image(&t).unwrap() == noise(300_000));
    p.host.ready(t.id);
    until(2);
    let paste = (4, u16::from(b'v'));
    assert_eq!(typed(), [paste, (4, b'x'.into())]);
    // Copied elsewhere and pasted with the person's keys. Nobody fetches it here,
    // so the keys go on by themselves. The second time they don't wait.
    p.typed.lock().unwrap().clear();
    p.viewer.copied(Copied { image: Some(noise(200_000)), ..Default::default() });
    p.host.given(&theirs(&p.host));
    p.does.lock().unwrap().push(key(4, b'v'.into(), crate::PASTES));
    assert!((2..6).contains(&until(1).as_secs()));
    assert!(matches!(p.host.next(Duration::ZERO), Some(News::Wanted(_))));
    p.does.lock().unwrap().push(key(4, b'v'.into(), crate::PASTES));
    assert!(until(2) < SHORT);
    // On a keyboard, with Ctrl or Command let go at once.
    p.typed.lock().unwrap().clear();
    p.viewer.copied(Copied { image: Some(noise(100_000)), ..Default::default() });
    let t = theirs(&p.host);
    p.host.given(&t);
    let hold = if crate::PASTES == 1 { 227 } else { 224 };
    p.does.lock().unwrap().extend([key(11, hold, 0), key(11, 25, 0), key(12, 25, 0), key(12, hold, 0), key(11, 40, 0), key(12, 40, 0)]);
    assert!(matches!(p.host.next(LONG), Some(News::Wanted(_))));
    thread::sleep(SHORT);
    assert_eq!(typed(), [(11, hold)]);
    p.host.ready(t.id);
    until(6);
    assert_eq!(typed(), [(11, hold), (11, 25), (12, 25), (12, hold), (11, 40), (12, 40)]);
    // A key that repeats while the mouse moves doesn't fill the queue.
    p.typed.lock().unwrap().clear();
    p.viewer.copied(Copied { image: Some(noise(90_000)), ..Default::default() });
    p.host.given(&theirs(&p.host));
    p.does.lock().unwrap().push(key(4, b'v'.into(), crate::PASTES));
    for n in 0..400 {
        let to = crate::Action { x: n, ..key(8, 0, 0) };
        p.does.lock().unwrap().extend([key(4, b'x'.into(), 0), to]);
        thread::sleep(Duration::from_millis(1));
    }
    assert!(until(801) < Duration::from_secs(2));
    assert!(matches!(p.host.next(Duration::ZERO), Some(News::Wanted(_))));
    // Somebody copies something else while the keys wait, here or there. They
    // paste neither that nor, at the host, what may be a password.
    for n in 0..3 {
        p.typed.lock().unwrap().clear();
        p.viewer.copied(Copied { image: Some(noise(70_000 + n)), ..Default::default() });
        let t = theirs(&p.host);
        p.host.given(&t);
        // Pressed twice, as nothing came, unless the next is for what is copied there.
        let pastes = if n < 2 { 2 } else { 1 };
        p.does.lock().unwrap().extend(vec![key(4, b'v'.into(), crate::PASTES); pastes]);
        p.does.lock().unwrap().push(key(4, b'x'.into(), 0));
        assert!(matches!(p.host.next(LONG), Some(News::Wanted(_))));
        thread::sleep(SHORT);
        match n {
            0 => p.host.copied(text("the host's own")),
            1 => p.host.copied(Copied::default()),
            _ => {
                p.viewer.copied(Copied { image: Some(noise(60_000)), ..Default::default() });
                p.host.given(&theirs(&p.host));
            }
        }
        p.host.ready(t.id);
        assert!(until(1) < SHORT);
        thread::sleep(SHORT);
        assert_eq!(typed(), [(4, b'x'.into())], "{n}");
    }
    // The newer one pastes with the next keys, after it was fetched.
    p.typed.lock().unwrap().clear();
    p.does.lock().unwrap().push(key(4, b'v'.into(), crate::PASTES));
    let Some(News::Wanted(t)) = p.host.next(LONG) else { panic!() };
    assert!(p.host.image(&t).unwrap() == noise(60_000));
    p.host.ready(t.id);
    until(1);
    // In a game the same keys may do something else.
    p.typed.lock().unwrap().clear();
    p.viewer.copied(Copied { image: Some(noise(80_000)), ..Default::default() });
    p.host.given(&theirs(&p.host));
    let by = crate::Action { x: 3, ..key(1, 0, 0) };
    p.does.lock().unwrap().extend([by, key(4, b'v'.into(), crate::PASTES)]);
    assert!(until(2) < SHORT);
    // Text is there with its offer.
    p.typed.lock().unwrap().clear();
    p.viewer.copied(text("words"));
    p.host.given(&theirs(&p.host));
    p.does.lock().unwrap().push(key(4, b'v'.into(), crate::PASTES));
    assert!(until(1) < SHORT);
    p.end();
}
/// "Stop copying", on either side, while the keys wait: the program there never
/// gets them, so it doesn't ask for the same once more. A later paste does.
#[test]
fn a_stopped_copy_is_not_begun_again() {
    for by_host in [false, true] {
        let p = pair(true, calm).ready();
        p.host.fetches();
        let key = |kind, key, modifiers| crate::Action { kind, key, modifiers, ..Default::default() };
        let typed = || p.typed.lock().unwrap().iter().map(|a| (a.kind, a.key)).collect::<Vec<_>>();
        p.viewer.copied(Copied { image: Some(vec![7; 40_000_000]), ..Default::default() });
        p.host.given(&theirs(&p.host));
        // Pressed twice, as nothing came.
        let paste = key(4, b'v'.into(), crate::PASTES);
        p.does.lock().unwrap().extend([paste, paste, key(4, b'x'.into(), 0)]);
        let Some(News::Wanted(t)) = p.host.next(LONG) else { panic!() };
        let host = p.host.clone();
        let fetched = thread::spawn(move || {
            let got = host.image(&t);
            host.ready(t.id);
            got
        });
        let begun = Instant::now();
        while p.host.progress().is_none_or(|p| p.done == 0) || p.viewer.progress().is_none() {
            assert!(begun.elapsed() < LONG);
            thread::sleep(Duration::from_millis(1));
        }
        if by_host { p.host.cancel() } else { p.viewer.cancel() }
        assert_eq!(fetched.join().unwrap().unwrap_err().to_string(), CANCELLED);
        thread::sleep(SHORT);
        assert_eq!(typed(), [(4, b'x'.into())]);
        assert_eq!(p.host.next(Duration::ZERO), None);
        p.does.lock().unwrap().push(paste);
        assert!(matches!(p.host.next(LONG), Some(News::Wanted(_))));
        p.end();
    }
}
/// Neither a game nor a session's last keys wait for an image.
#[test]
fn paste_keys_wait_only_at_a_desk() {
    let begin = |change: fn(&mut Live)| {
        let mut l = Live::new(true);
        let clip = Clip::default();
        clip.fetches();
        let t = Theirs { id: 1, text: None, image: Some(9), files: vec![], count: 0, session: 0 };
        {
            let mut s = clip.state();
            (s.given, s.session, s.theirs) = (Some(1), t.session, Some(t));
        }
        l.clip = Some(clip);
        l.negotiated.insert(crate::Clipboard);
        l.negotiated.insert(crate::Playing);
        (l.timing.controlling, l.timing.pad_idle) = (true, true);
        change(&mut l);
        l.inputs.push_back(crate::Action { kind: 4, key: b'v'.into(), modifiers: crate::PASTES, ..Default::default() });
        l.next_input().is_some()
    };
    assert!(!begin(|_| ()));
    assert!(begin(|l| l.timing.pad_idle = false));
    assert!(begin(|l| l.leaving = Some(1)));
}
#[test]
fn only_the_dropped_offer_is_pasted() {
    let host = Clip::default();
    host.open(1, true, true);
    let offer = |id| {
        host.handle(1, &message(OFFER, id, br#"{"files":["a"],"count":1}"#)).unwrap();
        theirs(&host)
    };
    let one = offer(1);
    host.given(&one);
    assert!(!host.pressing(uptime(), FOCUS));
    host.press(1);
    // Not before the window that was clicked has the keyboard.
    assert!(!host.pressing(uptime(), FOCUS - 1));
    assert!(host.pressing(uptime(), FOCUS) && !host.pressing(uptime(), FOCUS));
    host.press(2);
    assert!(!host.pressing(uptime(), FOCUS));
    let two = offer(2);
    host.given(&two);
    assert!(host.pressing(uptime(), FOCUS) && !host.pressing(uptime(), FOCUS));
    // Something else was copied since.
    host.press(2);
    host.given(&offer(3));
    assert!(!host.pressing(uptime(), FOCUS));
    // It comes too late.
    host.given(&two);
    assert!(!host.pressing(uptime() + DROPPED + 1, FOCUS) && host.state().due.is_none());
    // Somebody at the host copied something, even a password, in between.
    for n in [text("the host's own"), Copied::default()] {
        host.given(&offer(4));
        host.copied(n);
        host.press(4);
        assert!(!host.pressing(uptime(), FOCUS));
    }
    // The next session has the same numbers.
    host.press(3);
    host.open(2, true, true);
    host.given(&two);
    assert!(!host.pressing(uptime(), FOCUS));
}
/// The viewer learns only of a drag that began while it held the button, once it
/// asks, and no clipboard changes.
#[test]
fn only_a_drag_of_this_viewer_goes_out() {
    static NOW: Mutex<(isize, Vec<PathBuf>)> = Mutex::new((0, vec![]));
    let now = |n: isize, files: &[&Path]| *NOW.lock().unwrap() = (n, files.iter().map(|f| f.to_path_buf()).collect());
    let (host, viewer) = (Clip::default(), Clip::default());
    host.state().drags = Some(|files| {
        let n = NOW.lock().unwrap();
        (n.0, if files { n.1.clone() } else { vec![] })
    });
    // Looks, and waits for the thread that reads the files.
    let drag = |t: u64| {
        host.drag(t, true) || {
            while Arc::strong_count(&host.0) > 1 {
                thread::sleep(Duration::from_millis(1));
            }
            host.drag(t, true)
        }
    };
    assert!(host.drags(true) && !viewer.drags(false));
    viewer.can_drag();
    assert!(viewer.drags(false));
    host.open(1, true, true);
    viewer.open(1, true, false);
    let pass = || {
        for (a, b) in [(&viewer, &host), (&host, &viewer)] {
            while let Some(m) = a.message(PART).unwrap() {
                b.handle(1, &m).unwrap();
            }
        }
    };
    let home = tempfile::tempdir().unwrap();
    let (file, folder) = (home.path().join("a file.txt"), home.path().join("a folder"));
    fs::write(&file, "x").unwrap();
    fs::create_dir(&folder).unwrap();
    // What somebody dragged there before, with and without the button down.
    now(5, &[&file]);
    for down in [false, true] {
        host.button(down);
        viewer.drag_out();
        pass();
        assert!(!drag(uptime()));
        assert!(!drag(uptime() + DRAGGING) && !drag(uptime() + 2 * DRAGGING));
        assert!(host.state().asked.is_none());
    }
    // The drag begins after the question.
    viewer.drag_out();
    pass();
    // One time for both looks: a busy computer can take longer than LOOK between them.
    let asked = uptime();
    assert!(!drag(asked));
    let (link, same) = (home.path().join("link"), folder.join("A file.txt"));
    fs::write(&same, "y").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&file, &link).unwrap();
    now(6, &[&file, &link, &folder, &same]);
    assert!(!drag(asked), "asked again at once");
    assert!(drag(uptime() + LOOK) && !drag(uptime() + 2 * LOOK));
    pass();
    let got = viewer.dragged().unwrap();
    assert_eq!((got.count, got.files.join("|").as_str()), (3, "a file.txt|a folder/|A file 2.txt"));
    let list = host.state().mine[0].list().unwrap().iter().map(|e| e.1.path.clone()).collect::<Vec<_>>();
    assert_eq!(list, ["a file.txt", "a folder", "a folder/A file.txt", "A file 2.txt"]);
    assert!(viewer.dragged().is_none() && viewer.waiting().is_none() && viewer.next(Duration::ZERO).is_none());
    // Text, or a file that is only promised.
    now(7, &[]);
    viewer.drag_out();
    pass();
    assert!(!drag(uptime()));
    // The button is up again.
    now(8, &[&file]);
    host.button(false);
    viewer.drag_out();
    pass();
    assert!(!drag(uptime()));
    // An answer to an older question.
    host.button(true);
    now(9, &[&file]);
    viewer.drag_out();
    pass();
    assert!(drag(uptime()));
    viewer.drag_out();
    pass();
    assert!(viewer.dragged().is_none());
    // The button goes up between the offer and Esc.
    host.button(true);
    now(10, &[&file]);
    viewer.drag_out();
    pass();
    assert!(!host.drag(uptime(), true));
    while Arc::strong_count(&host.0) > 1 {
        thread::sleep(Duration::from_millis(1));
    }
    host.button(false);
    assert!(!host.drag(uptime(), true) && !host.state().ending);
    // Or its release only waits to be injected.
    host.button(true);
    now(11, &[&file]);
    viewer.drag_out();
    pass();
    assert!(!host.drag(uptime(), true));
    while Arc::strong_count(&host.0) > 1 {
        thread::sleep(Duration::from_millis(1));
    }
    assert!(host.state().ending && !host.drag(uptime(), false) && !host.drag(uptime(), true));
    // The pointer leaves twice with the button held: one Esc and one offer.
    host.button(true);
    now(12, &[&file]);
    viewer.drag_out();
    pass();
    assert!(drag(uptime()));
    pass();
    assert!(viewer.dragged().is_some());
    viewer.drag_out();
    pass();
    assert!(!drag(uptime()) && !drag(uptime() + LOOK));
    pass();
    assert!(viewer.dragged().is_none());
    // Names that don't fit in a message, and drag after drag.
    let long = |n: usize| home.path().join(format!("{n:04}{}", "\u{1}".repeat(180)));
    let many: Vec<_> = (0..DRAGGED).map(long).collect();
    many.iter().for_each(|f| fs::write(f, "").unwrap());
    let many: Vec<_> = many.iter().map(|f| f.as_path()).collect();
    host.button(true);
    now(13, &many);
    viewer.drag_out();
    pass();
    assert!(!drag(uptime()) && host.state().out.is_empty());
    for n in 20..40 {
        host.button(true);
        now(n, &[&file]);
        viewer.drag_out();
        pass();
        assert!(drag(uptime()));
        pass();
        assert!(viewer.dragged().is_some());
    }
    assert_eq!(host.state().mine.len(), 4);
}
/// Through a session: Esc ends the host's drag, and the files arrive whole.
#[test]
fn dragged_files_arrive_whole() {
    static DRAG: Mutex<(isize, Vec<PathBuf>)> = Mutex::new((1, vec![]));
    let p = pair(true, |_| (false, 0)).ready();
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::create_dir(from.path().join("in")).unwrap();
    let bytes: Vec<u8> = (0..3_000_000u32).map(|n| (n.wrapping_mul(n) >> 7) as u8).collect();
    fs::write(from.path().join("in/large.bin"), &bytes).unwrap();
    p.host.state().drags = Some(|_| { let d = DRAG.lock().unwrap(); (d.0, d.1.clone()) });
    p.does.lock().unwrap().push(crate::Action { kind: 6, ..Default::default() });
    let begun = Instant::now();
    while p.typed.lock().unwrap().is_empty() {
        assert!(begun.elapsed() < LONG, "no button");
        thread::sleep(Duration::from_millis(1));
    }
    p.host.button(true); // as inject_all does
    *DRAG.lock().unwrap() = (2, vec![from.path().join("in")]);
    p.viewer.drag_out();
    let begun = Instant::now();
    let got = loop {
        if let Some(got) = p.viewer.dragged() {
            break got;
        }
        assert!(begun.elapsed() < LONG, "no answer");
        thread::sleep(Duration::from_millis(1));
    };
    p.viewer.save(&got, to.path(), |_, _| true).unwrap();
    assert!(fs::read(to.path().join("in/large.bin")).unwrap() == bytes);
    let typed = p.typed.lock().unwrap().clone();
    assert!(matches!(typed[..], [b, a] if b.kind == 6 && a.kind == 4 && a.key == 27), "{}", typed.len());
    p.end();
}
/// The next session gets what the person copied last, not what they dropped.
#[test]
fn a_drop_is_for_its_own_session() {
    let c = Clip::default();
    let offers = |c: &Clip| {
        let mut all = vec![];
        while let Some(m) = c.message(1000).unwrap() {
            if m[0] == OFFER {
                all.push(String::from_utf8_lossy(&m[5..]).into_owned());
            }
        }
        all
    };
    assert!(!c.paste(copied(vec!["/before".into()])));
    c.open(1, true, false);
    assert_eq!((offers(&c), c.state().press), (vec![], None));
    c.copied(text("mine"));
    assert_eq!(offers(&c).len(), 1);
    for n in 0..5 {
        assert!(c.paste(copied(vec![format!("/drop{n}").into()])));
        assert!(offers(&c)[0].contains("drop"));
        assert!(c.state().press.take().is_some());
    }
    c.paste(copied(vec!["/late".into()]));
    c.open(2, true, false);
    let again = offers(&c);
    assert!(again.len() == 1 && again[0].contains("text"), "{again:?}");
    assert_eq!(c.state().press, None);
}
#[test]
fn a_text_copied_twice_arrives() {
    let c = Clip::default();
    c.open(1, true, false);
    let long = "x".repeat(100_000);
    c.copied(text(&long));
    for _ in 0..3 {
        c.message(1000).unwrap();
    }
    c.copied(text(&long));
    let mut got = 0;
    while let Some(m) = c.message(1000).unwrap() {
        got += m.len();
    }
    assert!(got >= 90_000, "{got}");
}
#[test]
fn a_text_copied_again_after_an_image_arrives() {
    let p = pair(true, calm).ready();
    p.viewer.copied(text("a"));
    assert!(theirs(&p.host).text.is_some());
    p.viewer.copied(Copied { image: Some(vec![1; 99]), ..Default::default() });
    assert!(theirs(&p.host).image.is_some());
    p.viewer.copied(text("a"));
    assert_eq!(theirs(&p.host).text.as_deref(), Some("a"));
    p.end();
}
#[test]
fn computers_that_control_each_other_pass_a_text_round_once() {
    let (ab, ba) = (pair(true, calm).ready(), pair(true, calm).ready());
    // What a program of ours puts on a computer's clipboard, the other one there sees.
    let rounds = Arc::new(AtomicUsize::new(0));
    let relays = [(&ab.viewer, &ba.host), (&ba.host, &ab.viewer), (&ab.host, &ba.viewer), (&ba.viewer, &ab.host)];
    let relays = relays.map(|(from, to)| {
        let (from, to, rounds) = (from.clone(), to.clone(), rounds.clone());
        thread::spawn(move || {
            let begun = Instant::now();
            while begun.elapsed() < Duration::from_secs(1) {
                if let Some(News::Copied(t)) = from.next(SHORT) {
                    rounds.fetch_add(1, SeqCst);
                    to.copied(text(&t.text.unwrap()));
                }
            }
        })
    });
    ab.viewer.copied(text("round"));
    relays.into_iter().for_each(|r| r.join().unwrap());
    assert_eq!(rounds.load(SeqCst), 2);
}
#[test]
fn what_was_copied_before_goes_from_the_viewer_only() {
    let p = pair(true, calm);
    let (host, viewer) = (p.host.clone(), p.viewer.clone());
    // Before either connected.
    host.copied(text("the host's own"));
    viewer.copied(text("brought along"));
    assert_eq!(theirs(&host).text.as_deref(), Some("brought along"));
    p.end();
}

/// The viewer's clipboard is there before the host's next step then.
#[test]
fn what_was_copied_before_reaches_a_host_that_is_busy_at_the_start() {
    let p = pair_with(true, calm, Duration::from_millis(300));
    p.viewer.copied(text("theirs"));
    assert_eq!(theirs(&p.host).text.as_deref(), Some("theirs"));
    p.end();
}

#[test]
fn nothing_goes_without_control() {
    let p = pair(false, calm);
    thread::sleep(Duration::from_secs(1));
    p.viewer.copied(text("secret"));
    p.host.copied(text("secret"));
    assert_eq!(p.host.next(SHORT), None);
    assert_eq!(p.viewer.next(SHORT), None);
    p.end();
}

pub fn tree(at: &Path) -> Vec<PathBuf> {
    fs::create_dir_all(at.join("album/empty")).unwrap();
    fs::write(at.join("album/one.bin"), noise(3_000_000)).unwrap();
    fs::write(at.join("album/nothing"), b"").unwrap();
    fs::write(at.join("notes.txt"), b"hello").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/hosts", at.join("album/link")).unwrap();
    vec![at.join("album"), at.join("notes.txt")]
}
pub fn copied(files: Vec<PathBuf>) -> Copied {
    Copied { files, ..Default::default() }
}
fn names(folder: &Path) -> Vec<String> {
    let mut all: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    all.sort();
    all
}

#[test]
fn an_image_and_files_come_when_pasted() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let p = pair(true, calm).ready();
    let image = noise(2_500_000);
    p.host.copied(Copied { image: Some(image.clone()), ..Default::default() });
    let t = theirs(&p.viewer);
    assert_eq!(t.image, Some(image.len()));
    assert!(p.viewer.image(&t).unwrap() == image);

    p.viewer.copied(copied(tree(from.path())));
    let t = theirs(&p.host);
    assert_eq!(t.files, ["album", "notes.txt"]);
    assert_eq!(p.host.waiting(), Some(t.clone()));
    assert_eq!(p.host.chosen(t.id).unwrap(), t);
    assert_eq!(t.says("desk"), "2 files copied on desk");
    fs::write(to.path().join("notes.txt"), b"mine").unwrap();
    for _ in 0..2 {
        p.host.save(&t, to.path(), |_, _| true).unwrap();
    }
    // Nothing overwritten, links left out, nothing else left behind.
    assert_eq!(names(to.path()), ["album", "album 2", "notes 2.txt", "notes 3.txt", "notes.txt"]);
    assert_eq!(names(&to.path().join("album")), ["empty", "nothing", "one.bin"]);
    assert_eq!(fs::read(to.path().join("notes.txt")).unwrap(), b"mine");
    assert_eq!(fs::read(to.path().join("notes 2.txt")).unwrap(), b"hello");
    assert!(fs::read(to.path().join("album 2/one.bin")).unwrap() == noise(3_000_000));
    // From the middle, as a program may ask.
    let mut some = vec![];
    p.host.files(&t, 2_999_990, 15).unwrap().read_to_end(&mut some).unwrap();
    assert_eq!(some, [&noise(3_000_000)[2_999_990..], b"hello"].concat());
    let long = Theirs { count: 1, files: vec!["Übersicht aller Rechnungen 2026.xlsx".into()], ..t.clone() };
    assert_eq!(long.says("desk"), "Übersicht aller…en 2026.xlsx copied on desk");
    // Other files copied there since: what the person saw is no longer to be had.
    p.viewer.copied(copied(vec![from.path().join("notes.txt")]));
    let later = theirs(&p.host);
    let refused = p.host.chosen(t.id).unwrap_err().to_string();
    assert!(later.id != t.id && refused.contains("no longer"), "{refused}");
    assert_eq!(p.host.chosen(later.id).unwrap(), later);
    // Something copied here takes their place.
    p.host.copied(Copied { text: Some("later".into()), ..Default::default() });
    assert!(p.host.waiting().is_none() && p.host.chosen(later.id).is_err());
    p.end();
}

#[test]
fn pastes_both_ways_under_the_same_numbers() {
    let p = pair(true, calm).ready();
    let (one, two) = (noise(3_000_000), noise(2_999_999));
    p.host.copied(Copied { image: Some(one.clone()), ..Default::default() });
    let theirs_there = theirs(&p.viewer);
    p.viewer.copied(Copied { image: Some(two.clone()), ..Default::default() });
    let theirs_here = theirs(&p.host);
    for round in 0..6 {
        for c in [&p.host, &p.viewer] {
            c.state().numbers = 1000 * (round + 1);
        }
        thread::scope(|s| {
            s.spawn(|| assert!(p.viewer.image(&theirs_there).unwrap() == one));
            s.spawn(|| assert!(p.host.image(&theirs_here).unwrap() == two));
            // One that is given up says nothing about the other's.
            s.spawn(|| drop(p.host.get(&theirs_here, What::Image, 0, u64::MAX, 0)));
        });
    }
    p.end();
}

#[test]
fn thousands_of_files_are_a_short_offer() {
    let from = tempfile::tempdir().unwrap();
    let files: Vec<_> = (0..12_000).map(|n| from.path().join(format!("a rather long name {n:0100}"))).collect();
    files.iter().for_each(|f| fs::write(f, b"x").unwrap());
    let p = pair(true, calm).ready();
    p.viewer.copied(copied(files));
    let t = theirs(&p.host);
    assert_eq!((t.files.len(), t.count), (NAMES, 12_000));
    assert_eq!(p.host.list(&t).unwrap().len(), 12_000);
    p.end();
}

/// What a program asks a clipboard, without a session's threads.
fn ask(clip: &Clip, transfer: u32, offer: u32) {
    let want = Want { offer, what: What::Files, from: 0, length: u64::MAX };
    clip.handle(1, &message(WANT, transfer, &serde_json::to_vec(&want).unwrap())).unwrap();
}
fn said(clip: &Clip) -> Vec<Vec<u8>> {
    let begun = Instant::now();
    let mut all = vec![];
    while begun.elapsed() < SHORT {
        match clip.message(1 << 20).unwrap() {
            Some(m) => all.push(m),
            None => thread::sleep(Duration::from_millis(1)),
        }
    }
    all
}

#[test]
fn a_session_gets_only_what_it_was_offered() {
    let from = tempfile::tempdir().unwrap();
    let file = |name: &str, byte: u8| {
        fs::write(from.path().join(name), vec![byte; 5_000_000]).unwrap();
        copied(vec![from.path().join(name)])
    };
    let host = Clip::default();
    host.copied(file("before", 1));
    let before = host.state().mine[0].id;
    host.open(1, true, true);
    // The host's own from before was never offered.
    ask(&host, 1, before);
    assert!(said(&host).iter().all(|m| m[0] == END && m.len() > 5));
    host.copied(file("first", 2));
    let first = host.state().mine[0].id;
    assert!(said(&host).iter().any(|m| m[0] == OFFER));
    ask(&host, 7, first);
    // Its reader fills up and waits, while the session ends and the next
    // one's viewer asks under the same number.
    let begun = Instant::now();
    while host.state().sending[&7].queued < WINDOW / 2 {
        assert!(begun.elapsed() < LONG);
        thread::sleep(Duration::from_millis(1));
    }
    host.open(1, false, true);
    host.open(1, true, true);
    ask(&host, 8, first);
    host.copied(file("second", 3));
    let second = host.state().mine[0].id;
    host.message(1000).unwrap();
    while host.message(1000).unwrap().is_some() {}
    ask(&host, 7, second);
    let all = said(&host);
    assert!(all.iter().any(|m| m[0] == DATA));
    assert!(all.iter().filter(|m| m[0] == DATA).all(|m| m[1..5] == 7u32.to_le_bytes() && m[5..].iter().all(|b| *b == 3)));
    // And what came in the session before can't be fetched in this one.
    let old = Theirs { id: 1, text: None, image: Some(9), files: vec![], count: 0, session: 1 };
    assert_eq!(host.image(&old).unwrap_err().to_string(), ENDED);
}

#[test]
fn only_the_front_viewer_announces_the_latest_copy() {
    let (viewer, host) = (Clip::default(), Clip::default());
    let connect = |live| {
        viewer.open(live, true, false);
        host.open(live, true, true);
    };
    let quiet = || assert_eq!(viewer.message(PART).unwrap(), None);
    let pass = |live, from: &Clip, to: &Clip, expected: &str| {
        assert_eq!(from.state().open, Some(live));
        for kind in [OFFER, TEXT] {
            let m = from.message(PART).unwrap().unwrap();
            assert_eq!(m[0], kind);
            to.handle(live, &m).unwrap();
        }
        let got = theirs(to);
        assert_eq!(got.text.as_deref(), Some(expected));
        to.given(&got);
        assert_eq!(from.message(PART).unwrap(), None);
    };
    viewer.front(false);
    viewer.copied(text("before"));
    connect(1);
    quiet();
    viewer.copied(text("replaced"));
    quiet();
    viewer.copied(text("newest"));
    quiet();
    viewer.front(true);
    pass(1, &viewer, &host, "newest");
    viewer.front(false);
    viewer.front(true);
    quiet();

    viewer.front(false);
    viewer.copied(text("also replaced"));
    viewer.copied(text("newest")); // the host has this already
    viewer.front(true);
    quiet();
    viewer.front(false);
    viewer.copied(text("before a password"));
    viewer.copied(Copied::default());
    viewer.front(true);
    quiet();

    viewer.front(false);
    viewer.copied(text("before redial"));
    connect(2);
    quiet();
    viewer.front(true);
    pass(2, &viewer, &host, "before redial");
    viewer.front(false);
    viewer.copied(text("superseded here"));
    host.copied(text("from the host"));
    pass(2, &host, &viewer, "from the host");
    viewer.front(true);
    quiet();
}

#[test]
fn a_viewer_behind_still_serves_files_and_pastes() {
    let p = pair(true, calm).ready();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("here");
    fs::write(&file, "contents").unwrap();
    p.viewer.copied(copied(vec![file.clone()]));
    let offer = theirs(&p.host);
    p.viewer.front(false);
    p.viewer.copied(text("waiting"));
    let mut got = String::new();
    p.host.files(&offer, 0, 8).unwrap().read_to_string(&mut got).unwrap();
    assert_eq!(got, "contents");
    assert_eq!(p.host.next(SHORT), None);
    assert!(p.viewer.paste(copied(vec![file])));
    let drop = theirs(&p.host);
    assert_eq!(drop.files, ["here"]);
    p.host.given(&drop);
    assert_eq!(p.host.next(SHORT), None);
    p.viewer.front(true);
    assert_eq!(theirs(&p.host).text.as_deref(), Some("waiting"));
    p.viewer.front(false);
    assert!(p.viewer.paste(text("explicit")));
    p.viewer.copied(text("while pasting"));
    assert_eq!(theirs(&p.host).text.as_deref(), Some("explicit"));
    p.viewer.front(true);
    assert_eq!(theirs(&p.host).text.as_deref(), Some("while pasting"));
    p.viewer.front(false);
    p.viewer.front(true);
    assert_eq!(p.host.next(SHORT), None);
    p.end();
}

#[test]
fn a_redial_does_not_replace_the_hosts_copy_with_an_older_one() {
    let (viewer, host) = (Clip::default(), Clip::default());
    let connect = |live, open| {
        viewer.open(live, open, false);
        host.open(live, open, true);
    };
    let copy = |from: &Clip, to: &Clip, what: &str| {
        from.copied(text(what));
        while let Some(m) = from.message(PART).unwrap() {
            to.handle(1, &m).unwrap();
        }
        let got = theirs(to);
        assert_eq!(got.text.as_deref(), Some(what));
        to.given(&got);
    };
    connect(1, true);
    copy(&viewer, &host, "X");
    copy(&host, &viewer, "Y");
    connect(1, false);
    connect(2, true);
    assert_eq!(viewer.message(PART).unwrap(), None);
    assert_eq!(host.message(PART).unwrap(), None);
}

#[cfg(target_os = "macos")]
#[test]
fn two_windows_share_one_pasteboard() {
    use crate::{live_clipboard_front as front, live_clipboard_window, live_drop, live_free};
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypeString};
    use objc2_foundation::{NSArray, NSString, NSURL};

    let name = format!("in.kix.laminar.windows.{}", std::process::id());
    let board = NSPasteboard::pasteboardWithName(&NSString::from_str(&name));
    mac::TEST_BOARD.set(name).unwrap();
    let string = unsafe { NSPasteboardTypeString };
    let put = |value, mark: Option<&str>| {
        let item = NSPasteboardItem::new();
        item.setString_forType(&NSString::from_str(value), string);
        if let Some(mark) = mark {
            item.setString_forType(&NSString::from_str(""), &NSString::from_str(mark));
        }
        board.clearContents();
        assert!(board.writeObjects(&NSArray::from_retained_slice(&[ProtocolObject::from_retained(item)])));
    };
    let until = |done: &dyn Fn() -> bool| {
        let begun = Instant::now();
        while !done() {
            assert!(begun.elapsed() < LONG);
            thread::sleep(Duration::from_millis(5));
        }
    };
    let window = |id| {
        let mut l = Box::new(Live::new(false));
        assert_eq!(live_clipboard_window(&mut l, id), 1);
        l.timing.controlling = true;
        let clip = l.clip.clone().unwrap();
        clip.open(1, true, false);
        (l, clip)
    };
    let end = |l: Box<Live>| unsafe { live_free(Box::into_raw(l)) };
    let pass = |from: &Clip, to: &Clip| {
        while let Some(m) = from.message(PART).unwrap() {
            to.handle(1, &m).unwrap();
        }
    };
    let receive = |from: &Clip, to: &Clip| {
        until(&|| {
            pass(from, to);
            to.state().news.is_some()
        });
        let got = theirs(to);
        to.given(&got);
        got
    };
    let (a, b) = (Clip::default(), Clip::default());
    b.copied(text("already on B"));
    a.open(1, true, true);
    b.open(1, true, true);
    put("on the Mac", None);
    let (one, x) = window(1);
    let (two, y) = window(2);
    assert_eq!(receive(&x, &a).text.as_deref(), Some("on the Mac"));
    assert!(said(&y).is_empty() && said(&b).is_empty());
    front(2);
    assert_eq!(receive(&y, &b).text.as_deref(), Some("on the Mac"));
    front(1);
    assert!(said(&x).is_empty());

    // The host noticed the copy only after B came to the front.
    a.copied(text("late"));
    front(2);
    pass(&a, &x);
    assert_eq!(receive(&y, &b).text.as_deref(), Some("late"));
    assert_eq!(board.stringForType(string).unwrap().to_string(), "late");
    // Even after the short guard against a text making a round has expired.
    x.state().passed = None;
    y.state().passed = None;
    front(1);
    assert!(said(&x).is_empty());
    front(2);
    assert!(said(&y).is_empty());

    for mark in ["org.nspasteboard.ConcealedType", "org.nspasteboard.TransientType", "com.agilebits.onepassword"] {
        put("private", Some(mark));
        assert!(said(&y).is_empty());
        front(1);
        assert!(said(&x).is_empty());
        front(2);
    }

    // Text belongs to the pasteboard even when its window is gone.
    front(1);
    a.copied(text("after A"));
    pass(&a, &x);
    let reads = |value: &str| board.stringForType(string).is_some_and(|s| s.to_string() == value);
    until(&|| reads("after A"));
    let count = board.changeCount();
    let old = Arc::downgrade(&x.0);
    end(one);
    drop(x);
    until(&|| old.upgrade().is_none());
    assert!(reads("after A"));
    assert_eq!(board.changeCount(), count);
    front(2);
    assert_eq!(receive(&y, &b).text.as_deref(), Some("after A"));
    let (one, x) = window(1);
    front(1);
    assert!(said(&x).is_empty());

    // A redial removes a promised image but leaves its text and its origin.
    let png = unsafe { objc2_app_kit::NSPasteboardTypePNG };
    let promised = |kind: &objc2_app_kit::NSPasteboardType| board.types().is_some_and(|all| all.iter().any(|t| *t == *kind));
    a.copied(Copied { image: Some(noise(100)), ..text("with an image") });
    pass(&a, &x);
    until(&|| promised(png) && reads("with an image"));
    x.open(2, true, false);
    until(&|| !promised(png) && reads("with an image"));
    assert!(said(&x).is_empty());
    front(2);
    let got = receive(&y, &b);
    assert_eq!((got.text.as_deref(), got.image), (Some("with an image"), None));
    x.open(1, true, false);

    // A pastes the Mac's file in the background. Hold its transfer open
    // while the person drops a different file on B.
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("here");
    fs::write(&file, "hello").unwrap();
    let url = NSURL::fileURLWithPath(&NSString::from_str(file.to_str().unwrap()));
    board.clearContents();
    assert!(board.writeObjects(&NSArray::from_retained_slice(&[ProtocolObject::from_retained(url)])));
    front(1);
    let t = receive(&x, &a);
    assert_eq!(t.files, ["here"]);
    front(2);
    assert_eq!(receive(&y, &b).files, ["here"]);
    let mut get = a.files(&t, 0, 5).unwrap();
    pass(&a, &x);
    until(&|| x.progress().is_some());
    let path = std::ffi::CString::new(folder.path().join("drop").as_os_str().as_encoded_bytes()).unwrap();
    unsafe { live_drop(&two, &path.as_ptr(), 1) };
    let t = receive(&y, &b);
    assert_eq!(t.files, ["drop"]);
    b.press(y.state().press.take().unwrap());
    assert!(b.pressing(uptime(), FOCUS));
    y.state().pasting = false; // the pipe acknowledged the drop
    assert!(x.state().press.is_none() && y.progress().is_none());
    y.cancel();
    until(&|| {
        pass(&x, &a);
        a.progress().is_none()
    });
    let mut got = String::new();
    get.read_to_string(&mut got).unwrap();
    assert_eq!(got, "hello");
    assert_eq!(a.next(Duration::ZERO), None);

    // A redials behind B. Neither the old close nor the new open takes B's copy.
    b.copied(text("from B"));
    pass(&b, &y);
    until(&|| board.stringForType(string).is_some_and(|s| s.to_string() == "from B"));
    x.open(1, false, false);
    x.open(1, true, false);
    assert!(said(&x).is_empty());
    let (again, z) = window(1);
    end(one);
    assert!(said(&z).is_empty() && said(&y).is_empty());
    front(1);
    assert_eq!(receive(&z, &a).text.as_deref(), Some("from B"));

    let paste = |read: &dyn Fn()| {
        let done = AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                let begun = Instant::now();
                while !done.load(SeqCst) && begun.elapsed() < LONG {
                    pass(&z, &a);
                    pass(&a, &z);
                    pass(&y, &b);
                    pass(&b, &y);
                    thread::sleep(Duration::from_millis(1));
                }
            });
            read();
            done.store(true, SeqCst);
        });
    };
    // Before or after the switch, B gets the promise and A gets no questions.
    let kind = unsafe { NSPasteboardTypeFileURL };
    let files = tree(folder.path());
    let picture = noise(1_500_000);
    for late in [false, true] {
        for image in [true, false] {
            front(1);
            let offer = if image {
                Copied { image: Some(picture.clone()), ..text("also text") }
            } else {
                copied(files.clone())
            };
            a.copied(offer);
            let id = a.state().copy;
            if late {
                front(2);
            }
            pass(&a, &z);
            until(&|| z.state().given == id);
            assert!(promised(if image { png } else { kind }));
            if !late {
                assert!(y.message(PART).unwrap().is_none());
                front(2);
            }
            let t = receive(&y, &b);
            assert!(z.state().out.is_empty());
            assert!(z.state().getting.is_empty());
            assert!(a.state().mine[0].list.get().is_none());
            if image {
                assert_eq!((t.text.as_deref(), t.image), (Some("also text"), Some(picture.len())));
                paste(&|| assert!(b.image(&t).unwrap() == picture));
            } else {
                assert_eq!(t.files, ["album", "notes.txt"]);
                assert_eq!(t.count, 2);
                let to = tempfile::tempdir().unwrap();
                paste(&|| { b.save(&t, to.path(), |_, _| true).unwrap(); });
                assert!(fs::read(to.path().join("album/one.bin")).unwrap() == noise(3_000_000));
                assert_eq!(fs::read(to.path().join("notes.txt")).unwrap(), b"hello");
                assert!(to.path().join("album/empty").is_dir());
            }
            front(1);
            assert!(said(&z).iter().all(|m| m[0] == MORE));
        }
    }
    // A locally pasted picture can still be read after its session ends.
    a.copied(Copied { image: Some(noise(100)), ..Default::default() });
    pass(&a, &z);
    until(&|| promised(png));
    front(2);
    let cached = receive(&y, &b);
    paste(&|| assert_eq!(board.dataForType(png).unwrap().to_vec(), noise(100)));
    z.open(2, true, false);
    until(&|| !promised(png));
    paste(&|| assert_eq!(b.image(&cached).unwrap(), noise(100)));
    z.open(1, true, false);
    front(1);
    assert!(said(&z).is_empty());
    front(2);

    // A's promise stays on the pasteboard while B is in front and when B ends.
    a.copied(copied(vec![file]));
    pass(&a, &z);
    until(&|| promised(kind));
    assert_eq!(receive(&y, &b).files, ["here"]);
    assert!(z.state().out.is_empty());
    paste(&|| {
        let url = board.stringForType(kind).unwrap();
        let path = NSURL::URLWithString(&url).unwrap().path().unwrap();
        assert_eq!(fs::read(path.to_string()).unwrap(), b"hello");
    });
    end(two);
    thread::sleep(SHORT);
    assert!(promised(kind));
    front(1);
    end(again);
    until(&|| !promised(kind));

    // The window in front frees its only Live before the redial makes the next.
    let (last, w) = window(1);
    put("after the redial", None);
    assert_eq!(receive(&w, &a).text.as_deref(), Some("after the redial"));
    end(last);
    unsafe { let _: () = objc2::msg_send![&board, releaseGlobally]; }
}

#[test]
fn a_session_that_closes_late_leaves_the_next_alone() {
    let clip = Clip::default();
    clip.copied(text("mine"));
    clip.open(1, true, false);
    assert_eq!(said(&clip).len(), 2);
    clip.open(2, true, false); // dialed again: it gets the clipboard too
    assert_eq!(said(&clip).len(), 2);
    clip.open(1, false, false);
    assert!(clip.handle(1, &[]).is_err() && clip.state().open == Some(2));
    clip.handle(1, &message(OFFER, 1, br#"{"image":5}"#)).unwrap();
    assert_eq!(clip.next(Duration::ZERO), None);
    clip.handle(2, &message(OFFER, 1, br#"{"image":5}"#)).unwrap();
    assert!(matches!(clip.next(Duration::ZERO), Some(News::Copied(_))));
    clip.open(2, false, false);
    assert_eq!(clip.next(Duration::ZERO), Some(News::Gone));
}

#[test]
fn a_lost_link_leaves_nothing_behind() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::write(from.path().join("big"), vec![7; 300_000_000]).unwrap();
    let p = pair(true, calm).ready();
    p.viewer.copied(copied(vec![from.path().join("big")]));
    let t = theirs(&p.host);
    let stop = p.stop.clone();
    let failed = p.host.save(&t, to.path(), |done, _| {
        if done > 1_000_000 {
            stop.store(true, SeqCst);
        }
        true
    });
    assert_eq!(failed.unwrap_err().to_string(), ENDED);
    assert!(names(to.path()).is_empty());
    assert_eq!(p.host.next(LONG), Some(News::Gone));
    assert!(p.host.image(&t).is_err() && p.host.list(&t).is_err());
    p.end();
}

#[test]
fn a_cancelled_or_changed_copy_leaves_nothing_behind() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let big = from.path().join("big");
    fs::write(&big, vec![7; 8_000_000]).unwrap();
    let p = pair(true, calm).ready();
    p.host.copied(copied(vec![big.clone()]));
    let t = theirs(&p.viewer);
    let stopped = p.viewer.save(&t, to.path(), |done, _| done < 1_000_000);
    assert_eq!(stopped.unwrap_err().to_string(), "cancelled");
    let cut = p.viewer.save(&t, to.path(), |done, _| {
        if done == 0 {
            File::options().write(true).open(&big).unwrap().set_len(4_000_000).unwrap();
        }
        true
    });
    assert_eq!(cut.unwrap_err().to_string(), "a file changed while it was copied");
    assert!(names(to.path()).is_empty());
    // And the next one works.
    p.host.copied(copied(vec![big]));
    let t = theirs(&p.viewer);
    p.viewer.save(&t, to.path(), |_, _| true).unwrap();
    assert_eq!(names(to.path()), ["big"]);
    p.end();
}

#[test]
fn a_person_sees_how_far_it_is_and_can_stop_it() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::write(from.path().join("big"), vec![7; 20_000_000]).unwrap();
    let p = pair(true, calm).ready();
    // Each side stops it once: the one that gives and the one that gets.
    for by_host in [false, true] {
        p.viewer.copied(copied(vec![from.path().join("big")]));
        let t = theirs(&p.host);
        assert_eq!((p.viewer.progress(), p.host.progress()), (None, None));
        let mut seen = None;
        let stopped = p.host.save(&t, to.path(), |done, _| {
            if done > 2_000_000 && seen.is_none() {
                seen = Some((p.viewer.progress().unwrap(), p.host.progress().unwrap()));
                if by_host { p.host.cancel() } else { p.viewer.cancel() }
            }
            true
        });
        assert_eq!(stopped.unwrap_err().to_string(), CANCELLED);
        let (there, here) = seen.unwrap();
        assert!(!there.here && here.here && here.total == 20_000_000 && there.total == here.total);
        assert!(here.done > 2_000_000 && there.done >= here.done && there.done < 12_000_000);
        assert!(names(to.path()).is_empty());
        assert_eq!(p.host.progress(), None);
        let begun = std::time::Instant::now();
        while p.viewer.progress().is_some() {
            assert!(begun.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    // The clipboard still has it.
    p.viewer.copied(copied(vec![from.path().join("big")]));
    p.host.save(&theirs(&p.host), to.path(), |_, _| true).unwrap();
    assert_eq!(names(to.path()), ["big"]);
    p.end();
}

#[test]
fn files_survive_loss_and_a_gap() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::write(from.path().join("a"), noise(4_000_000)).unwrap();
    let p = pair(true, |t| ((1.5..3.).contains(&t), 20)).ready();
    p.viewer.copied(copied(vec![from.path().join("a")]));
    let t = theirs(&p.host);
    p.host.save(&t, to.path(), |_, _| true).unwrap();
    assert!(fs::read(to.path().join("a")).unwrap() == noise(4_000_000));
    p.end();
}

/// Real programs on two private displays, with a session between them. See
/// tests/conform/clipboard.sh, which starts them.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs two private X11 displays, see tests/conform/clipboard.sh"]
fn programs_copy_and_paste_between_displays() {
    use std::process::{Command, Stdio};
    let [here, there] = ["CLIP_VIEWER", "CLIP_HOST"].map(|n| std::env::var(n).unwrap());
    let copy = |display: &str, kind: &str, data: &[u8]| {
        let mut c = Command::new("xclip")
            .args(["-display", display, "-selection", "clipboard", "-t", kind, "-i"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(data).unwrap();
        assert!(c.wait().unwrap().success());
    };
    let paste = |display: &str, kind: &str| {
        let c = Command::new("timeout")
            // It hangs when the program it reads from closes meanwhile.
            .args(["4", "xclip", "-display", display, "-selection", "clipboard", "-t", kind, "-o"])
            .output()
            .unwrap();
        c.stdout
    };
    let until = |display: &str, kind: &str, want: &[u8]| {
        let begun = Instant::now();
        while paste(display, kind) != want {
            assert!(begun.elapsed() < LONG, "{kind} on {display}");
            thread::sleep(Duration::from_millis(20));
        }
        begun.elapsed()
    };
    let p = pair(true, calm).ready();
    x11::watch(p.viewer.clone(), Some(&here)).unwrap();
    x11::watch(p.host.clone(), Some(&there)).unwrap();
    let (utf8, png) = ("UTF8_STRING", "image/png");

    copy(&here, utf8, "from here ✓".as_bytes());
    println!("text there after {:?}", until(&there, utf8, "from here ✓".as_bytes()));
    copy(&there, utf8, b"from there");
    until(&here, utf8, b"from there");
    // Longer than one property holds, in both directions.
    let long = "0123456789".repeat(200_000);
    copy(&here, utf8, long.as_bytes());
    until(&there, utf8, long.as_bytes());
    let image = noise(9_000_000);
    copy(&there, png, &image);
    println!("an image of 9 MB here after {:?}", until(&here, png, &image));
    // A password stays where it is, and what was there before stays too.
    let manager = Clip::default();
    x11::watch(manager.clone(), Some(&there)).unwrap();
    // Another board of ours marks what has files the same way.
    let secret =
        Theirs { id: 1, text: Some("hunter2".into()), image: None, files: vec![], count: 1, session: 0 };
    manager.state().news = Some(News::Copied(secret));
    manager.0.changed.notify_all();
    until(&there, utf8, b"hunter2");
    thread::sleep(Duration::from_millis(500));
    assert!(paste(&here, png) == image && paste(&here, utf8).is_empty());
    // Files: named by the program that copies, fetched when one pastes.
    let from = tempfile::tempdir().unwrap();
    let list: String = tree(from.path()).iter().map(|p| format!("file://{}\r\n", p.display())).collect();
    copy(&here, "text/uri-list", list.as_bytes());
    thread::sleep(Duration::from_millis(500));
    let targets = String::from_utf8(paste(&there, "TARGETS")).unwrap();
    assert!(targets.contains("text/uri-list") && targets.contains("x-kde-passwordManagerHint"), "{targets}");
    let folder = PathBuf::from(std::env::var("XDG_CACHE_HOME").unwrap()).join("laminar");
    assert!(!folder.exists() || names(&folder).is_empty(), "fetched before a paste");
    let got = String::from_utf8(paste(&there, "text/uri-list")).unwrap();
    let got: Vec<_> = got.lines().map(|l| PathBuf::from(l.strip_prefix("file://").unwrap())).collect();
    assert_eq!(got.len(), 2);
    assert!(fs::read(got[0].join("one.bin")).unwrap() == noise(3_000_000));
    assert_eq!(fs::read(&got[1]).unwrap(), b"hello");
    assert!(paste(&there, "x-special/gnome-copied-files").starts_with(b"copy\nfile:///"));
    // The link goes: the promise of files goes too, and nothing hangs.
    copy(&here, png, &image);
    thread::sleep(Duration::from_millis(500));
    p.end();
    thread::sleep(Duration::from_millis(500));
    let begun = Instant::now();
    assert!(paste(&there, png).is_empty() && begun.elapsed() < Duration::from_secs(1));
}
#[test]
fn leftovers_of_a_crash_go_with_the_next_copy() {
    let to = tempfile::tempdir().unwrap();
    let dead = to.path().join(".laminar-0123456789abcdef");
    fs::create_dir_all(dead.join("files")).unwrap();
    fs::write(dead.join("lock"), b"").unwrap();
    fs::write(dead.join("files/half"), b"half").unwrap();
    let alive = Staging::new(to.path()).unwrap();
    assert!(!dead.exists());
    drop(Staging::new(to.path()).unwrap());
    assert!(alive.files.exists());
    drop(alive);
    assert!(names(to.path()).is_empty());
}
#[test]
fn a_save_takes_no_folder_of_the_persons() {
    let to = tempfile::tempdir().unwrap();
    // Theirs by the name, or by what is in it.
    let theirs = [".laminar-notes", ".laminar-0123", ".laminar-0123456789ABCDE0", ".laminar-0123456789abcdef"];
    for name in theirs {
        let folder = to.path().join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("lock"), b"").unwrap();
        fs::write(folder.join("diary"), b"dear").unwrap();
    }
    fs::remove_file(to.path().join(".laminar-notes/diary")).unwrap();
    drop(Staging::new(to.path()).unwrap());
    for name in theirs {
        assert!(to.path().join(name).join("lock").exists(), "{name}");
    }
}
/// The other computer may say anything: an end of the image that comes early,
/// and a time that no clock has.
#[test]
fn a_cut_image_or_a_wrong_time_does_no_harm() {
    let clip = Clip::default();
    clip.open(1, true, false);
    let answer = |parts: Vec<Vec<u8>>| {
        let clip = clip.clone();
        thread::spawn(move || {
            let mut parts = parts.into_iter();
            while parts.len() > 0 {
                let Some(m) = clip.message(1000).unwrap().filter(|m| m[0] == WANT) else { continue };
                let id = u32::from_le_bytes(m[1..5].try_into().unwrap());
                for part in [vec![], parts.next().unwrap()] {
                    clip.handle(1, &message(DATA, id, &part)).unwrap();
                }
                clip.handle(1, &message(END, id, b"")).unwrap();
            }
        })
    };
    let t = Theirs { id: 1, text: None, image: Some(9), files: vec![], count: 0, session: 1 };
    let other = answer(vec![vec![1; 5], vec![1; 9]]);
    assert!(clip.image(&t).is_err());
    assert_eq!(clip.image(&t).unwrap(), [1; 9]);
    other.join().unwrap();
    let to = tempfile::tempdir().unwrap();
    let list = [Entry { path: "a".into(), size: 1, folder: false, modified: u64::MAX }];
    let t = Theirs { image: None, files: vec!["a".into()], count: 1, ..t };
    let other = answer(vec![serde_json::to_vec(&list).unwrap(), vec![7]]);
    assert_eq!(fs::read(&clip.save(&t, to.path(), |_, _| true).unwrap()[0]).unwrap(), [7]);
    other.join().unwrap();
}

#[test]
fn no_name_leads_elsewhere() {
    for (from, to) in [
        ("..", "_"),
        (".", "_"),
        ("", "_"),
        ("../../etc/passwd", ".._.._etc_passwd"),
        ("C:\\x", "C__x"),
        ("a.txt:stream", "a.txt_stream"),
        ("con", "_con"),
        ("Com1.txt", "_Com1.txt"),
        ("COM10", "COM10"),
        ("trailing. . ", "trailing"),
        ("line\nbreak\0", "line_break_"),
        ("Grüße 😀.png", "Grüße 😀.png"),
        (".profile", ".profile"),
    ] {
        assert_eq!(clean(from), to);
    }
    assert!(clean(&"é".repeat(400)).len() <= 200);
    assert_eq!(numbered("a.tar.gz", 2), "a.tar 2.gz");
    assert_eq!(numbered(".profile", 3), ".profile 3");
    // A list from the other side is cleaned again here.
    let clip = Clip::default();
    clip.open(1, true, false);
    let evil = Entry { path: "a/../../b".into(), size: 1, folder: false, modified: 0 };
    let t = Theirs { id: 1, text: None, image: None, files: vec!["b".into()], count: 1, session: 1 };
    let answer = thread::spawn({
        let clip = clip.clone();
        move || {
            let m = loop {
                if let Some(m) = clip.message(1000).unwrap() {
                    break m;
                }
            };
            let id = u32::from_le_bytes(m[1..5].try_into().unwrap());
            clip.handle(1, &message(DATA, id, &serde_json::to_vec(&[evil]).unwrap())).unwrap();
            clip.handle(1, &message(END, id, b"")).unwrap();
        }
    });
    assert_eq!(clip.list(&t).unwrap()[0].path, "a/_/_/b");
    answer.join().unwrap();
}

proptest::proptest! {
    #[test]
    fn any_message_is_survived(m in proptest::collection::vec(0u8..=255, 0..60), kind in 0u8..9) {
        let clip = Clip::default();
        clip.open(1, true, false);
        let mut m = m;
        if let Some(first) = m.first_mut() {
            *first = kind;
        }
        let _ = clip.handle(1, &m);
    }
}

#[test]
fn an_offer_of_billions_of_files_is_refused() {
    let clip = Clip::default();
    clip.open(1, true, false);
    assert!(clip.handle(1, &message(OFFER, 1, br#"{"files":["a"],"count":4000000000}"#)).is_err());
    assert!(clip.state().theirs.is_none());
}

#[test]
fn a_copy_says_how_far_it_is() {
    let says = |done, ms, here| Progress { done, total: 10_000_000, ms, here }.says("desk");
    assert_eq!(says(0, 1500, false), "Copying to desk: 0%");
    assert_eq!(says(5_000_000, 4000, false), "Copying to desk: 50%, 4 s left");
    assert_eq!(says(1_000_000, 20_000, true), "Copying from desk: 10%, 3 min left, slower to keep the video smooth");
    assert_eq!(says(10_000_000, 9000, true), "Copying from desk: 100%, 0 s left");
}

/// Do what the web page does, until a save has ended.
fn page_until(page: &mut page::Page, blob: &[u8], end: impl Fn(&page::Say) -> bool) -> (String, Vec<u8>, page::Say) {
    use page::Say;
    let (begun, mut name, mut file) = (Instant::now(), String::new(), vec![]);
    loop {
        // Threads on the MacBook wake every 50 ms, so megabytes take a while there.
        assert!(begun.elapsed() < 6 * LONG, "the page never got there");
        match page.next() {
            Some(Say::Read(a)) => {
                let part = blob.get(a.from as usize..(a.from + a.length) as usize);
                page.clip.answer(a.mark, part);
            }
            Some(Say::Save(n)) => name = n,
            Some(Say::Part(b)) => file.extend(b),
            Some(say) if end(&say) => return (name, file, say),
            Some(say) => panic!("{say:?}"),
            None => thread::sleep(Duration::from_micros(500)),
        }
    }
}
#[test]
fn a_web_page_gives_and_saves_files() {
    use page::{Page, Say};
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let p = pair(true, calm).ready();
    let mut page = Page::new(p.viewer.clone());

    // From the page: a folder with a file, and one beside it.
    let entry = |path: &str, size, folder| Entry { path: path.into(), size, folder, modified: 1_700_000_000 };
    let list = vec![entry("album", 0, true), entry("album/one.bin", 3_000_000, false), entry("notes.txt", 5, false)];
    let blob = [noise(3_000_000), b"hello".to_vec()].concat();
    assert!(page.clip.page_files(list.clone(), false).is_some());
    let t = theirs(&p.host);
    assert_eq!(t.files, ["album", "notes.txt"]);
    thread::scope(|s| {
        let saved = s.spawn(|| p.host.save(&t, to.path(), |_, _| true).unwrap());
        while !saved.is_finished() {
            match page.next() {
                Some(Say::Read(a)) => page.clip.answer(a.mark, blob.get(a.from as usize..(a.from + a.length) as usize)),
                None => thread::sleep(Duration::from_micros(500)),
                say => panic!("{say:?}"),
            }
        }
    });
    assert!(fs::read(to.path().join("album/one.bin")).unwrap() == noise(3_000_000));
    assert_eq!(fs::read(to.path().join("notes.txt")).unwrap(), b"hello");

    // One it can no longer read leaves nothing behind.
    page.clip.page_files(list, false);
    let t = theirs(&p.host);
    thread::scope(|s| {
        let saved = s.spawn(|| p.host.save(&t, to.path(), |_, _| true));
        while !saved.is_finished() {
            if let Some(Say::Read(a)) = page.next() {
                page.clip.answer(a.mark, None);
            }
        }
        assert!(saved.join().unwrap().unwrap_err().to_string().contains("changed"));
    });
    assert_eq!(names(to.path()), ["album", "notes.txt"]);

    // To the page: text and an image at once, one file as it is, several as a ZIP.
    p.host.copied(Copied { text: Some("grüße 👋".into()), ..Default::default() });
    let (.., say) = page_until(&mut page, &[], |s| matches!(s, Say::Text(_)));
    assert_eq!(say, Say::Text("grüße 👋".into()));
    p.host.copied(Copied { image: Some(noise(2_500_000)), ..Default::default() });
    let (.., say) = page_until(&mut page, &[], |s| matches!(s, Say::Image(_)));
    assert!(say == Say::Image(noise(2_500_000)));

    let all = tree(from.path());
    for (files, what) in [(vec![from.path().join("notes.txt")], "notes.txt"), (all, "Files.zip")] {
        p.host.copied(copied(files));
        let begun = Instant::now();
        while page.clip.waiting().is_none_or(|t| (t.count == 1) != (what == "notes.txt")) {
            assert!(begun.elapsed() < LONG);
            assert_eq!(page.next(), None);
        }
        page.save(page.clip.waiting().unwrap().id).unwrap();
        let (name, mut file, say) = page_until(&mut page, &[], |s| matches!(s, Say::Saved(_) | Say::Failed(_)));
        assert_eq!(name, what);
        let Say::Saved(sums) = say else { panic!("{say:?}") };
        for (at, sum) in sums {
            file[at as usize..][..4].copy_from_slice(&sum.to_le_bytes());
        }
        if what == "notes.txt" {
            assert_eq!(file, b"hello");
            continue;
        }
        // As another program reads it.
        let zip = to.path().join(what);
        fs::write(&zip, file).unwrap();
        let ok = std::process::Command::new("python3")
            .args(["-I", "-c", "import sys,zipfile; z=zipfile.ZipFile(sys.argv[1]); assert z.testzip() is None; z.extractall(sys.argv[2])"])
            .args([&zip, &to.path().join("out")])
            .status()
            .unwrap();
        assert!(ok.success());
        assert!(fs::read(to.path().join("out/album/one.bin")).unwrap() == noise(3_000_000));
        assert_eq!(names(&to.path().join("out/album")), ["empty", "nothing", "one.bin"]);
    }
    // The one it showed is no longer there, and its session goes on.
    let shown = page.clip.waiting().unwrap().id;
    p.host.copied(copied(vec![from.path().join("notes.txt")]));
    let begun = Instant::now();
    while page.clip.waiting().is_none_or(|t| t.id == shown) {
        assert!(begun.elapsed() < LONG);
        assert_eq!(page.next(), None);
    }
    assert!(page.save(shown).unwrap_err().to_string().contains("no longer"));
    assert_eq!(page.next(), None);
    // A list that says too much, and a file's name with folders before it.
    assert_eq!(page.clip.page_files(vec![entry("a", u64::MAX, false), entry("b", 1, false)], false), None);
    assert_eq!(page::name(vec![entry("some/where/notes.txt", 5, false)]), "notes.txt");
    p.end();
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
static PUBLISH: Mutex<()> = Mutex::new(());

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[test]
fn a_paused_paste_between_processes_can_resume_or_stop() {
    let _lock = PUBLISH.lock().unwrap();
    let (a, b) = (pair(true, calm).ready(), pair(true, calm).ready());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("long");
    let bytes = noise(5 * WINDOW);
    fs::write(&file, &bytes).unwrap();
    a.host.copied(copied(vec![file]));
    let t = theirs(&a.viewer);
    let p = between::publish(&a.viewer, &t).unwrap();
    a.viewer.given(&t);
    b.viewer.local((Copied::default(), p.bytes.clone()), None);
    let t = theirs(&b.host);
    let until = |done: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(5));
        }
    };
    let paused = || {
        let mut get = b.host.files(&t, 0, bytes.len() as u64).unwrap();
        let mut first = vec![0; 100_000];
        get.read_exact(&mut first).unwrap();
        assert!(first == bytes[..first.len()]);
        until(&|| {
            let full = b.viewer.state().sending.values().any(|t| t.credit == 0 && t.queued >= WINDOW / 2);
            full && a.viewer.state().getting.values().any(|g| g.credit == 0)
        });
        get
    };
    let stopped = || a.viewer.state().getting.is_empty() && a.host.progress().is_none();
    let mut get = paused();
    thread::sleep(between::REQUEST * 3);
    let mut rest = vec![];
    get.read_to_end(&mut rest).unwrap();
    assert!(rest == bytes[100_000..]);
    drop(get);

    drop(paused());
    until(&stopped);
    for close in [false, true] {
        let mut get = paused();
        if close {
            a.stop.store(true, SeqCst);
        } else {
            a.viewer.cancel();
        }
        until(&stopped);
        assert!(io::copy(&mut get, &mut io::sink()).is_err());
    }
    a.end();
    b.end();
}

/// Only the small private format passes through the system clipboard.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[test]
fn a_promise_between_processes_is_for_one_copy_and_one_other_computer() {
    let _lock = PUBLISH.lock().unwrap();
    let (a, b) = (pair(true, calm).ready(), pair(true, calm).ready());
    let from = tempfile::tempdir().unwrap();
    let to = tempfile::tempdir().unwrap();
    let files = tree(from.path());
    let at = std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    for f in &files {
        fs::set_times(f, fs::FileTimes::new().set_modified(at)).unwrap();
    }
    let offer = |c| {
        a.host.copied(c);
        let t = theirs(&a.viewer);
        let p = between::publish(&a.viewer, &t).unwrap();
        a.viewer.given(&t);
        assert!(p.bytes.len() < between::MOST);
        let copy = || (Copied::default(), p.bytes.clone());
        let again = Clip::default();
        again.local(copy(), None);
        let source = a.viewer.state().peer;
        again.state().peer = source;
        for live in [1, 2] {
            again.open(live, true, false);
            assert!(again.message(PART).unwrap().is_none());
        }
        b.viewer.local(copy(), None);
        p
    };
    b.viewer.front(false);
    let p = offer(copied(files));
    assert_eq!(b.host.next(SHORT), None);
    b.viewer.front(true);
    let t = theirs(&b.host);
    assert_eq!(t.files, ["album", "notes.txt"]);
    assert_eq!(t.count, 2);
    assert!(a.host.state().mine[0].list.get().is_none());
    let mut bytes = vec![];
    b.host.files(&t, 2_999_990, 15).unwrap().read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, [&noise(3_000_000)[2_999_990..], b"hello"].concat());
    b.host.save(&t, to.path(), |_, _| true).unwrap();
    assert!(fs::read(to.path().join("album/one.bin")).unwrap() == noise(3_000_000));
    for name in ["album", "notes.txt"] {
        assert_eq!(fs::metadata(to.path().join(name)).unwrap().modified().unwrap(), at);
    }
    drop(p);
    let image = noise(1_200_000);
    let p = offer(Copied { image: Some(image.clone()), ..Default::default() });
    let picture = theirs(&b.host);
    assert_eq!(picture.image, Some(image.len()));
    assert!(b.host.list(&t).is_err()); // never substitute the latest
    assert!(b.host.image(&picture).unwrap() == image);
    drop(p);
    assert!(b.host.image(&picture).is_err());
    a.end();
    b.end();
}
