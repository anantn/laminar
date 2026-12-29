use super::keys::{Map, Pause, code};
use laminar_locked::say::{Key, Why};
use std::{
    ffi::c_char,
    time::{Duration, Instant},
};

unsafe extern "C" {
    fn eligible(
        first: *const c_char,
        active: *const c_char,
        kind: *const c_char,
        backend: *const c_char,
        remote: i32,
        uid: u32,
        minimum: u32,
        name: *const c_char,
        shell: *const c_char,
    ) -> bool;
    fn next_picture(bytes: *const u8, n: isize, flags: i32) -> bool;
}

#[test]
fn only_the_same_local_greeter() {
    let accepts = |active: &std::ffi::CStr, remote, uid| unsafe {
        eligible(
            c"/c1".as_ptr(),
            active.as_ptr(),
            c"greeter".as_ptr(),
            c"wayland".as_ptr(),
            remote,
            uid,
            1000,
            c"gdm".as_ptr(),
            c"/bin/bash".as_ptr(),
        )
    };
    assert!(accepts(c"/c1", 0, 120));
    assert!(!accepts(c"/c1", 0, 1000));
    assert!(!accepts(c"/c1", 0, 0));
    assert!(!accepts(c"/c1", 1, 120));
    assert!(!accepts(c"/c2", 0, 120));
    assert!(!unsafe {
        eligible(
            c"".as_ptr(),
            c"/c1".as_ptr(),
            c"greeter".as_ptr(),
            c"x11".as_ptr(),
            0,
            501,
            1000,
            c"person".as_ptr(),
            c"/bin/sh".as_ptr(),
        )
    });
}

#[test]
fn greeter_accounts() {
    let accepts = |uid, minimum, name: &std::ffi::CStr, shell| unsafe {
        eligible(
            c"/c1".as_ptr(),
            c"/c1".as_ptr(),
            c"greeter".as_ptr(),
            c"wayland".as_ptr(),
            0,
            uid,
            minimum,
            name.as_ptr(),
            shell,
        )
    };
    let missing = std::ptr::null();
    let disabled = c"/usr/sbin/nologin".as_ptr();
    assert!(!accepts(60577, 1000, c"gdm-greeter", disabled));
    assert!(accepts(60578, 1000, c"gdm-greeter", missing));
    assert!(accepts(60705, 1000, c"gdm-greeter-2", missing));
    assert!(!accepts(60706, 1000, c"gdm-greeter-2", disabled));
    assert!(!accepts(1001, 1000, c"gdm-greeter", disabled));
    for name in [c"gdm-greeter-", c"gdm-greeterx", c"gdm-greeter-2x", c"tester"] {
        assert!(!accepts(60600, 1000, name, disabled), "{name:?}");
        assert!(!accepts(120, 1000, name, missing), "{name:?}");
    }
    assert!(!accepts(60600, 1000, c"gdm", disabled));
    assert!(!accepts(60600, 65000, c"gdm", disabled));
    assert!(accepts(120, 1000, c"gdm", missing));
    assert!(accepts(120, 1000, c"gdm-greeter-12", missing));
    assert!(accepts(120, 1000, c"tester", disabled));
}

#[test]
fn fetch_takes_exactly_one_byte_and_no_descriptors() {
    for byte in 0..=255u8 {
        for n in [-1, 0, 1, 2] {
            assert_eq!(unsafe { next_picture(&byte, n, 0) }, byte == 1 && n == 1);
        }
    }
    for flag in [libc::MSG_TRUNC, libc::MSG_CTRUNC] {
        assert!(!unsafe { next_picture(&1, 1, flag) });
    }
}

#[test]
fn enter_blocks_every_key_for_a_second() {
    let now = Instant::now();
    let mut pause = Pause::default();
    assert!(!pause.drops(now));
    pause.enter(now);
    assert!(pause.drops(now + Duration::from_millis(999)));
    assert!(!pause.drops(now + Duration::from_secs(1)));
    for key in [Key::Home, Key::End, Key::BackTab] {
        assert_eq!(code(key), None);
    }
}

#[test]
fn whole_text_or_nothing() {
    let mut map = Map([[0; 128]; 4]);
    map.0[0][30] = 'a' as u32;
    map.0[1][30] = 'A' as u32;
    map.0[2][16] = '@' as u32;
    assert_eq!(map.check("aA@", false), Ok(()));
    assert_eq!(map.strokes("aA@").collect::<Vec<_>>(), [(30, 0), (30, 1), (16, 2)]);
    assert_eq!(map.check("aA@💡", false), Err(Why::Layout));
    assert_eq!(map.check("aA@", true), Err(Why::CapsLock));
}

#[cfg(target_os = "linux")]
#[test]
fn real_xkb_layouts() {
    use std::ffi::CStr;
    unsafe extern "C" {
        fn keymap(
            layout: *const c_char,
            variant: *const c_char,
            model: *const c_char,
            options: *const c_char,
            map: *mut u32,
        ) -> i32;
    }
    let make = |layout: &CStr| {
        let mut map = Map([[0; 128]; 4]);
        assert_eq!(
            unsafe { keymap(layout.as_ptr(), c"".as_ptr(), c"pc105".as_ptr(), c"".as_ptr(), map.0[0].as_mut_ptr()) },
            0
        );
        map
    };
    let us = make(c"us");
    let de = make(c"de");
    let fr = make(c"fr");
    assert_eq!(us.strokes("yZ@").collect::<Vec<_>>(), [(21, 0), (44, 1), (3, 1)]);
    assert_eq!(de.strokes("yz@ü").collect::<Vec<_>>(), [(44, 0), (21, 0), (16, 2), (26, 0)]);
    assert_eq!(fr.strokes("azé1").collect::<Vec<_>>(), [(16, 0), (17, 0), (3, 0), (2, 1)]);
    assert_eq!(de.0[0][41], 0); // dead circumflex
    assert_eq!(fr.0[0][26], 0);
    assert_eq!(us.check("firsté", false), Err(Why::Layout));
}

#[test]
fn keyboard_screen_only_accepts_keys_after_the_picture() {
    use laminar_locked::{
        hand::{Do, Hand, LoginDevice},
        line::Key as Pairing,
        say::{Ask, Kind},
        stage::Rect,
        view::{Act, Show, View},
    };
    let (host, device) = (Pairing::new(), Pairing::new());
    let (mut view, first) = View::login(&device, &host.public, 0).unwrap();
    let mut hand = Hand::new(host);
    hand.allow_login(vec![LoginDevice { id: 5, key: device.public }]);
    hand.opened(7, 0);
    let receive = |view: &mut View, work: Vec<Do>| {
        let Some(Do::Send(7, bytes)) = work.last() else { panic!("{work:?}") };
        view.hear(bytes, 1).unwrap()
    };
    let (here, _) = receive(&mut view, hand.came(7, &first, 1));
    assert_eq!(receive(&mut view, hand.came(7, &here.unwrap(), 1)).1, Some(Show::Ready));
    assert_eq!(
        receive(&mut view, hand.keyboard("de", (64, 64), 2, 1)).1,
        Some(Show::Begin { kind: Kind::Keyboard, width: 64, height: 64, layout: "de".into() })
    );
    let mut parts = vec![];
    laminar_keeper::parts::pack(&vec![0; 64 * 64 * 4], 64, Rect(0, 0, 64, 64), &mut parts);
    let Some(Show::Part { picture, last: true, .. }) = receive(&mut view, hand.paint(hand.wants().unwrap(), parts)).1
    else {
        panic!()
    };
    assert_eq!(view.act(Act::Press(Key::Tab), 2).unwrap(), None);
    let drawn = view.shown(picture, 3).unwrap().unwrap();
    assert!(hand.came(7, &drawn, 4).is_empty());
    for mouse in [Act::Click { x: 1, y: 1, right: false, twice: false }, Act::Turn { x: 1, y: 1, steps: 1 }] {
        assert_eq!(view.act(mouse, 1000).unwrap(), None);
    }
    let press = view.act(Act::Press(Key::Tab), 1000).unwrap().unwrap();
    assert!(matches!(&hand.came(7, &press, 1001)[..], [Do::Input(Ask::Press(_, Key::Tab))]));
    for why in [Why::CapsLock, Why::Layout, Why::Unseen] {
        assert_eq!(receive(&mut view, hand.nothing(why)).1, Some(Show::Nothing(why)));
    }
}
