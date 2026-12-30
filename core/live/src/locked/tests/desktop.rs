//! A hand and an ordinary receiver in memory. Neither has an OS input sink.
use super::*;
use crate::{Action, Live, SIM_TIME, caps::Capability::*, ffi::*};
use laminar_locked::hand::Window;

struct Pair {
    link: Locked,
    hand: Hand,
    live: Live,
    host: Live,
    now: u64,
}
impl Drop for Pair {
    fn drop(&mut self) { SIM_TIME.set(0); }
}
impl Pair {
    fn new() -> Self {
        SIM_TIME.set(1_000_000_000);
        let (kept, mut hand) = prompt(8795);
        let kept: Kept = serde_json::from_str(&kept).unwrap();
        let (key, pc) = kept.parts();
        let (mut view, first) = View::desk(&load(key).unwrap(), &pc.key, 0, true, 6).unwrap();
        hand.opened(1, 0);
        let Do::Send(_, reply) = hand.came(1, &first, 0).pop().unwrap() else { panic!() };
        let (Some(desk), Some(Show::Agree(mark))) = view.hear(&reply, 0).unwrap() else { panic!() };
        assert!(hand.came(1, &desk, 0).is_empty());
        let signature: Signature = chip().sign(&mark);
        let signed = view.agreed(signature.to_der().as_bytes().to_vec(), 0).unwrap();
        let ready = hand.came(1, &signed, 0);
        assert!(hand.desk());
        let link = locked();
        let mut live = Live::default();
        live.remote_windows = true;
        live.timing.controlling = true;
        live.timing.phone_session = true;
        for cap in [PhysicalKeys, ExtendedInput, MouseButtons, InputRepeat] { live.negotiated.insert(cap); }
        let host = Live { host: true, negotiated: live.negotiated, ..Default::default() };
        live_locked_control(&mut live, Some(&link));
        {
            let mut t = link.talk();
            t.view = Some(t.desk.start(true, view));
        }
        let mut p = Self { link, hand, live, host, now: 0 };
        p.hear(ready);
        p
    }
    fn hear(&mut self, done: Vec<Do>) -> Option<Show> {
        let mut last = None;
        for msg in done {
            let Do::Send(_, record) = msg else { assert!(matches!(msg, Do::Seated(_))); continue };
            let mut talk = self.link.talk();
            let Talk { view: Some(view), desk, .. } = &mut *talk else { panic!() };
            let (None, show) = view.hear(&record, self.now).unwrap() else { panic!() };
            last = desk.heard(view, show, self.now);
        }
        last
    }
    fn window(&mut self, front: u32, served: u32) {
        let done = self.hand.window(Window { front, served }, "Editor", true, false, self.now);
        self.hear(done);
    }
    fn arm(&mut self) -> Vec<Input> {
        let mut arm = vec![];
        while let Some(record) = self.link.talk().view.as_mut().unwrap().next_input(self.now).unwrap() {
            assert!(self.hand.receive(1, &record, self.now, |_, _, input| arm.push(input)).is_empty());
        }
        arm
    }
    fn ordinary(&mut self) -> Vec<Action> {
        self.live.route(None).unwrap();
        for msg in self.live.timing.pending.drain(..) { self.host.handle(msg).unwrap(); }
        self.host.inputs.drain(..).collect()
    }
    fn send(&mut self, mut a: Action) {
        assert_eq!(live_input(&mut self.live, &mut a), 1);
    }
    fn answer(&mut self, yes: bool) { self.answered(Act::Answer(yes), yes); }
    fn answered(&mut self, act: Act, stays: bool) {
        let done = self.hand.look(Some((Kind::Prompt, 1)), (640, 400), true, self.now);
        assert!(matches!(self.hear(done), Some(Show::Begin { kind: Kind::Prompt, .. })));
        let screen = self.hand.wants().unwrap();
        let done = self.hand.paint(screen, vec![(Rect(0, 0, 640, 400), PICTURE.to_vec())]);
        let Some(Show::Part { picture, .. }) = self.hear(done) else { panic!() };
        let mut talk = self.link.talk();
        let Talk { view: Some(view), desk, .. } = &mut *talk else { panic!() };
        assert!(desk.act(view, Act::Answer(true), self.now).unwrap().is_none());
        let drawn = view.shown(picture, self.now).unwrap().unwrap();
        self.hand.came(1, &drawn, self.now);
        self.now += laminar_locked::view::LOOK;
        let answer = desk.act(view, act, self.now).unwrap().unwrap();
        assert!(matches!(self.hand.came(1, &answer, self.now)[..], [Do::Input(_)]));
        drop(talk);
        let done = self.hand.look(None, (640, 400), true, self.now);
        assert_eq!(self.hear(done), Some(Show::Gone));
        assert_eq!(self.link.talk().desk.finished(self.now, true), !stays);
    }
}

fn key(kind: i32, key: u16) -> Action { Action { kind, key, ..Default::default() } }
fn physical(key: u8, down: bool, modifiers: u8) -> Input { Input::Physical { key, down, modifiers } }
fn button(button: u8, down: bool, modifiers: u8) -> Input { Input::Button { button, down, modifiers } }
fn codes(actions: Vec<Action>) -> Vec<(i32, u16)> { actions.iter().map(|a| (a.kind, a.key)).collect() }

#[test]
fn only_our_yes_and_only_the_next_minute_on_this_connection() {
    for (yes, ms, take) in [(true, 60_000, true), (true, 61_000, false), (false, 1, false)] {
        let mut p = Pair::new();
        p.answer(yes);
        let end = p.now + ms;
        while p.now < end {
            p.now = (p.now + 500).min(end);
            let record = p.link.talk().view.as_mut().unwrap().tick(p.now).unwrap();
            if let Some(record) = record {
                let done = p.hand.came(1, &record, p.now);
                p.hear(done);
            }
        }
        assert_eq!(p.link.talk().desk.finished(p.now, false), yes && !take);
        p.window(1, 1);
        assert_eq!(p.link.window(), Some(take.then(|| "Editor".into())));
    }
    // A click in the picture could be No. It keeps the connection for the tap.
    let mut p = Pair::new();
    p.answered(Act::Click { x: 1, y: 1, right: false, twice: false }, true);
    p.window(1, 1);
    assert_eq!(p.link.window(), Some(None));
    live_locked_tap(&p.link);
    assert_eq!(p.link.window(), Some(Some("Editor".into())));
    let mut p = Pair::new();
    p.answer(true);
    p.window(1, 2); // Only under the pointer.
    assert_eq!(p.link.window(), Some(None));
    p.answer(false);
    p.window(2, 2);
    assert_eq!(p.link.window(), Some(None));
    p.answer(true);
    p.link.close(LockedEnd::Lost);
    let mut next = Pair::new();
    next.window(1, 1);
    assert_eq!(next.link.window(), Some(None));
}

#[test]
fn a_prompt_outlives_its_session_and_nothing_else_does() {
    let mut p = Pair::new();
    p.window(1, 1);
    live_locked_tap(&p.link);
    assert_eq!(p.link.window(), Some(Some("Editor".into())));
    let done = p.hand.look(Some((Kind::Prompt, 1)), (640, 400), true, p.now);
    assert!(matches!(p.hear(done), Some(Show::Begin { kind: Kind::Prompt, .. })));
    live_close(&mut p.live);
    assert!(!p.link.stopped() && p.live.locked.is_none());
    assert!(!p.link.talk().desk.finished(p.now, false));
    // Yes opens a window. Without the session nobody controls it.
    let done = p.hand.look(None, (640, 400), true, p.now);
    p.hear(done);
    assert!(p.link.talk().desk.finished(p.now, false));
    // No prompt: it ends with the session.
    let mut p = Pair::new();
    p.window(1, 1);
    live_locked_tap(&p.link);
    live_close(&mut p.live);
    assert!(p.link.stopped());
    assert_eq!(p.link.window(), None);
}

#[test]
fn every_action_takes_one_way_and_only_ordinary_letters_repeat() {
    let mut p = Pair::new();
    p.window(1, 1);
    let mut name = [0; 121];
    let status = |l: &Locked, name: &mut [c_char]| unsafe { live_locked_window(l, name.as_mut_ptr(), name.len()) };
    assert_eq!(status(&p.link, &mut name), 1);
    let actions = [
        Action { x: 65535, y: 2, input_seq: 1, ..key(8, 0) },
        Action { modifiers: 4, ..key(2, 0) }, key(5, 0),
        Action { x: 3, y: -4, input_seq: 2, ..key(1, 0) },
        Action { modifiers: 8, ..key(6, 4) }, key(7, 4),
        Action { phase: 2, x: 1, y: -3, modifiers: 2, ..key(3, 0) },
        Action { momentum: 3, y: 5, ..key(3, 0) },
        Action { modifiers: 4, ..key(4, 99) }, key(4, 0xd83d), key(4, 0xde03),
        Action { modifiers: 8, ..key(9, 123) }, key(4, 8), key(4, 13),
        key(11, 4), key(12, 4),
    ];
    for a in actions { p.send(a); }
    assert_eq!(serde_json::to_value(p.ordinary()).unwrap(), serde_json::to_value(actions).unwrap());
    assert!(p.arm().is_empty());
    let repeats = p.live.timing.unconfirmed.len();
    live_locked_tap(&p.link);
    assert_eq!(status(&p.link, &mut name), 2);
    assert_eq!(unsafe { CStr::from_ptr(name.as_ptr()) }.to_bytes(), b"Editor");
    for mut a in actions {
        a.input_seq += 10;
        p.send(a);
    }
    assert_eq!(p.live.timing.pending_input, 2);
    assert_eq!(p.live.timing.unconfirmed.len(), repeats);
    assert!(p.ordinary().is_empty());
    assert_eq!(p.arm(), [Input::Place(65535, 2), button(0, true, 4), button(0, false, 4),
        button(1, true, 0), button(1, false, 0)]);
    p.now += 8;
    assert_eq!(p.arm(), [
        Input::Step(3, -4), button(4, true, 8), button(4, false, 0),
        Input::Wheel { x: 1, y: -3, phase: 2, momentum: 0, modifiers: 2 },
        Input::Wheel { x: 0, y: 5, phase: 0, momentum: 3, modifiers: 0 },
        Input::Text(Text("c".into()), 4), Input::Text(Text("😃".into()), 0),
        Input::Key { key: 123, modifiers: 8 }, physical(42, true, 0), physical(42, false, 0),
        physical(40, true, 0), physical(40, false, 0), physical(4, true, 0), physical(4, false, 0),
    ]);
    p.send(key(11, 229));
    p.send(Action { modifiers: 8, ..key(4, 13) });
    p.send(key(12, 229));
    assert_eq!(p.arm(), [physical(229, true, 0), physical(40, true, 8), physical(40, false, 8), physical(229, false, 0)]);
    p.send(key(10, 0));
    p.window(0, 0);
    p.send(key(4, 98));
    assert_eq!(codes(p.ordinary()), [(10, 0), (4, 98)]);
    assert_eq!(p.live.timing.unconfirmed.len(), repeats + 2);
}

#[test]
fn all_key_entry_points_and_keys_up() {
    let mut p = Pair::new();
    p.window(1, 1);
    for sealed in [false, true] {
        if sealed { live_locked_tap(&p.link); }
        let l = &mut p.live;
        assert_eq!(live_key_hold(l, 53, true, 0), 1);
        assert_eq!(live_mac_key(l, 0, true, 0), 1);
        assert_eq!(live_hid_key(l, 5, true, 0), 1);
        let combo = [224, 6];
        assert_eq!(unsafe { live_combo(l, combo.as_ptr(), combo.len()) }, 1);
        assert_eq!(live_keys_up(l), 3);
        let expected = [(11, 41), (11, 4), (11, 5), (11, 224), (11, 6), (12, 6), (12, 224), (12, 5), (12, 4), (12, 41)];
        if sealed {
            assert_eq!(p.arm(), expected.map(|(kind, k)| physical(k as u8, kind == 11, if (kind == 11 && k == 224) || k == 6 { 4 } else { 0 })));
            assert!(p.ordinary().is_empty());
        } else {
            assert_eq!(codes(p.ordinary()), expected);
            assert!(p.arm().is_empty());
        }
    }
}

#[test]
fn a_change_and_a_lost_drag_release_before_the_next_letter() {
    let mut p = Pair::new();
    // These were held before the session thread attached the open connection.
    p.live.locked = None;
    p.send(key(11, 224));
    p.send(key(11, 40));
    p.window(1, 1);
    assert_eq!(live_locked_control(&mut p.live, Some(&p.link)), 1);
    live_locked_tap(&p.link);
    p.send(key(4, 65));
    assert_eq!(codes(p.ordinary()), [(11, 224), (11, 40), (12, 40), (12, 224)]);
    assert_eq!(p.arm(), [physical(40, false, 4), physical(224, false, 0), physical(224, true, 4), Input::Text(Text("A".into()), 0)]);
    p.window(1, 2);
    p.send(key(4, 66));
    assert_eq!(codes(p.ordinary()), [(12, 40), (12, 224), (11, 224), (4, 66)]);
    p.send(Action { x: 15, y: 20, ..key(8, 0) });
    p.send(key(6, 0));
    assert_eq!(p.arm(), [Input::Place(15, 20), button(0, true, 0)]);
    p.send(key(7, 0));
    p.arm();
    p.window(2, 2);
    p.send(key(6, 1));
    p.send(key(11, 7));
    p.arm();
    p.ordinary();
    p.link.close(LockedEnd::Lost);
    p.send(key(4, 67));
    assert_eq!(codes(p.ordinary()), [(7, 1), (12, 7), (12, 40), (12, 224), (11, 224), (4, 67)]);
    assert_eq!(live_locked_control(&mut p.live, None), 1);
    assert!(p.ordinary().is_empty());
    assert_eq!(p.link.window(), None);
}

#[test]
fn a_last_move_and_a_held_key_need_no_more_input_or_session_steps() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (kept, mut hand) = prompt(listener.local_addr().unwrap().port());
    let mut kept: Kept = serde_json::from_str(&kept).unwrap();
    let Kept::Prompt { desk, .. } = &mut kept else { panic!() };
    *desk = true;
    let kept = serde_json::to_string(&kept).unwrap();
    let link = locked();
    let mut live = Live { remote_windows: true, ..Default::default() };
    live_locked_control(&mut live, Some(&link));
    live_locked_tap(&link);
    std::thread::scope(|scope| {
        let reader = scope.spawn(|| link.open(&kept, "127.0.0.1", &mut |show, out| {
            if show.what == LockedWhat::Sign { signed(&chip(), show, out) } else { 0 }
        }));
        let mut wire = accept(&listener);
        hand.opened(1, 0);
        while !hand.desk() {
            for what in hand.came(1, &must(&mut wire), 0) {
                if let Do::Send(_, record) = what { wire.stream.write_all(&frame(&record)).unwrap(); }
            }
        }
        for what in hand.window(Window { front: 1, served: 1 }, "Editor", true, false, 0) {
            if let Do::Send(_, record) = what { wire.stream.write_all(&frame(&record)).unwrap(); }
        }
        let start = Instant::now();
        while link.window().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
        // The key separates the two places, so they cannot coalesce.
        let place = |x| Action { x, ..key(8, 0) };
        for mut a in [place(7), key(11, 6), place(9)] {
            assert_eq!(live_input(&mut live, &mut a), 1);
        }
        let mut arm = vec![];
        for _ in 0..4 {
            hand.receive(1, &must(&mut wire), 1, |_, _, input| arm.push(input));
        }
        assert_eq!(arm, [Input::Place(7, 0), physical(6, true, 0), Input::Place(9, 0),
            Input::Held(laminar_locked::say::Down { keys: vec![6], buttons: 0 })]);
        drop(wire);
        assert_eq!(reader.join().unwrap(), LockedEnd::Lost);
        assert_eq!(link.window(), None);
    });
}
