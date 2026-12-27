use super::*;
use std::ptr::null_mut;

const MS: u64 = 1_000_000;
const SIZE: (u32, u32) = (1920, 1080);

fn pad() -> Pad {
    Pad { caps: 7, kind: 3, ..Pad::default() }
}

impl DeskPad {
    fn ready() -> Self {
        let mut d = Self::default();
        for i in 0..SLOTS {
            assert!(d.send(Pad { index: i as u8, ..pad() }, 0).is_empty());
        }
        d
    }

    fn send(&mut self, mut p: Pad, ms: u64) -> Vec<Action> {
        self.sample(&mut p, true, ms * MS, SIZE);
        assert!(self.out.len() <= 16 && self.out.iter().all(|a| a.valid()));
        self.out.drain(..).collect()
    }
}

fn keys(a: &[Action]) -> Vec<(i32, u16, u16)> {
    a.iter().map(|a| (a.kind, a.key, a.modifiers)).collect()
}

#[test]
fn desktop_keys_modifiers_and_repeat() {
    let mut d = DeskPad::ready();
    let mut p = Pad { buttons: 0xffff_ffff, gyro: [1, 2, 3], accel: [4, 5, 6], ..pad() };
    let rest = Pad { buttons: 0xfc0f_f0c4, ..p };
    d.sample(&mut p, true, MS, SIZE);
    assert_eq!(p, rest);
    let down = keys(&d.out.drain(..).collect::<Vec<_>>());
    assert_eq!(
        down,
        [
            (11, 224, 4),
            (11, 226, 6),
            (11, 40, 6),
            (11, 41, 6),
            (11, 44, 6),
            (11, 82, 6),
            (11, 81, 6),
            (11, 80, 6),
            (11, 79, 6),
            (6, 0, 6),
            (6, 1, 6)
        ]
    );
    let up = d.send(pad(), 2);
    assert_eq!(keys(&up[7..9]), [(12, 226, 4), (12, 224, 0)]);
    let p = Pad { buttons: 1 << 8 | 1 << 4, ..pad() };
    d.send(p, 10);
    assert!(d.send(p, 449).is_empty());
    for ms in [450, 486] {
        assert_eq!(keys(&d.send(p, ms)), [(11, 82, 4)]);
    }
    assert_eq!(keys(&d.send(pad(), 530)), [(12, 82, 4), (12, 224, 0)]);
    assert!(d.send(pad(), 800).is_empty());
}

#[test]
fn radial_sticks_keep_fractions_at_both_rates() {
    let travel = |hz, x, y, w| {
        let mut d = DeskPad::ready();
        for i in 1..=hz {
            let mut p = Pad { rx: x, ry: y, ..pad() };
            d.sample(&mut p, true, i * 1_000_000_000 / hz, (w, 1080));
            assert_eq!(p, pad());
        }
        d.out.iter().fold((0, 0), |(x, y), a| {
            assert_eq!(a.kind, 1);
            (x + a.x, y + a.y)
        })
    };
    for hz in [60u64, 143] {
        assert_eq!(travel(hz, 4900, 0, 1920), (0, 0));
        assert_eq!(travel(hz, 6553, 0, 1920), (6, 0));
        assert_eq!(travel(hz, 32767, 0, 1920), (1600, 0));
        assert_eq!(travel(hz, 0, 32767, 3840), (0, -3200));
        assert_eq!(travel(hz, 32767, 32767, 1920), (1131, -1131));
    }
    assert_eq!(travel(1, 32767, 0, 1920), (80, 0));
}

#[test]
fn triggers_drag_and_scroll_has_one_begin_and_end() {
    let mut d = DeskPad::ready();
    let mut p = Pad { lt: 120, rt: 120, lx: 6500, ..pad() };
    assert!(d.send(p, 10).is_empty());
    (p.lt, p.rt, p.rx, p.ly) = (121, 121, 32767, 32767);
    let a = d.send(p, 20);
    assert_eq!(keys(&a), [(6, 0, 0), (6, 1, 0), (1, 0, 0), (3, 0, 0), (3, 0, 0)]);
    assert_eq!((a[2].x, a[3].phase, a[4].phase), (16, 1, 2));
    assert!(a[4].x < 0 && a[4].y > 0);
    (p.lt, p.rt, p.lx, p.ly) = (60, 60, -32767, 0);
    let a = d.send(p, 30);
    assert_eq!(keys(&a), [(1, 0, 0), (3, 0, 0)]);
    assert_eq!((a[1].x, a[1].phase), (16, 2));
    let a = d.send(Pad { lt: 59, rt: 59, ..pad() }, 40);
    assert_eq!(keys(&a), [(7, 0, 0), (7, 1, 0), (3, 0, 0)]);
    assert_eq!(a[2].phase, 4);
    assert!(d.send(pad(), 50).is_empty());
}

#[test]
fn both_crossings_wait_for_neutral_and_release_all_slots() {
    let mut d = DeskPad::ready();
    let p = Pad {
        buttons: 5 | RIGHT | LEFT,
        touch: [[10, 20, 0], [3, 4, 8000]],
        lx: -20000,
        ry: 9000,
        lt: 200,
        rt: 255,
        ..pad()
    };
    let rest = Pad { buttons: 4, ..pad() };
    d.send(p, 10);
    let other = Pad { index: 1, buttons: 2, ..pad() };
    d.send(other, 11);
    for raw in [p, other] {
        let mut game = raw;
        d.sample(&mut game, false, 12 * MS, SIZE);
        if raw == p {
            assert_eq!(game, rest);
            assert_eq!(
                keys(&d.out.drain(..).collect::<Vec<_>>()),
                [(12, 41, 0), (12, 40, 0), (7, 0, 0), (7, 1, 0), (3, 0, 0)]
            );
        } else {
            assert_eq!(game.buttons, 0);
        }
    }
    d.sample(&mut pad(), false, 13 * MS, SIZE);
    let mut game = p;
    d.sample(&mut game, false, 14 * MS, SIZE);
    assert_eq!(game, p);
    d.sample(&mut game, true, 15 * MS, SIZE);
    assert_eq!(game, rest);
    assert!(d.send(Pad { buttons: p.buttons | LEFT_CLICK, ..p }, 25).is_empty());
    assert!(d.send(pad(), 35).is_empty());
    assert!(!d.send(p, 45).is_empty());
}

#[test]
fn only_the_last_controller_releases_a_hold() {
    let mut d = DeskPad::ready();
    let a = Pad { buttons: 1, rt: 255, ..pad() };
    let b = Pad { index: 1, ..pad() };
    assert_eq!(keys(&d.send(a, 10)), [(11, 40, 0), (6, 0, 0)]);
    assert!(d.send(b, 11).is_empty());
    assert!(d.send(Pad { buttons: 1 | RIGHT_CLICK, ..b }, 12).is_empty());
    assert!(d.send(Pad::default(), 13).is_empty());
    assert_eq!(keys(&d.send(b, 14)), [(12, 40, 0), (7, 0, 0)]);
    d.send(a, 15);
    assert_eq!(keys(&d.send(Pad::default(), 16)), [(12, 40, 0), (7, 0, 0)]);
}

#[test]
fn ffi_old_host_consent_pause_and_short_buffers() {
    let mut l = Live::new(false);
    let held = Pad { buttons: 1, rt: 255, ..pad() };
    let mut out = Action::default();
    let mut p = held;
    unsafe {
        assert_eq!(live_pad_desk(null_mut(), &mut p, &mut out, 1, false), 0);
        assert_eq!(live_pad_desk(&mut l, null_mut(), &mut out, 1, false), 0);
        l.timing.controlling = true;
        assert_eq!(live_pad_desk(&mut l, &mut p, &mut out, 1, false), 0);
        assert_eq!(p, held);
        l.timing.pad_idle = true;
        assert_eq!(live_pad_desk(&mut l, &mut p, &mut out, 1, false), 0);
        assert_eq!(p, held);
        l.timing.pad_idle = false;
        l.negotiated.insert(crate::PhysicalKeys);
        assert_eq!(live_pad_desk(&mut l, &mut p, &mut out, 1, false), 0);
        assert_eq!(p, held);
        l.timing.pad_idle = true;
        l.timing.controlling = false;
        assert_eq!(live_pad_desk(&mut l, &mut p, &mut out, 1, false), 0);
        assert_eq!(p, held);
        l.timing.controlling = true;
        assert_eq!(live_pad_desk(&mut l, &mut pad(), &mut out, 1, false), 0);
        assert_eq!(live_pad_desk(&mut l, &mut p, null_mut(), 1, false), 0);
        assert_eq!(p, pad());
        assert_eq!(live_pad_desk(&mut l, &mut p, &mut out, 0, true), 0);
        for (kind, key) in [(11, 40), (6, 0), (12, 40), (7, 0)] {
            assert_eq!(live_pad_desk(&mut l, &mut p, &mut out, 1, true), 1);
            assert_eq!((out.kind, out.key), (kind, key));
        }
        p = held;
        assert_eq!(live_pad_desk(&mut l, &mut p, &mut out, 1, false), 0);
        assert_eq!(p, pad());
    }
}

fn finger(x: u16, y: u16, force: u16) -> Pad {
    Pad { buttons: RIGHT, touch: [[0; 3], [x, y, force]], ..pad() }
}

#[test]
fn steam_swipe_ignores_duplicate_polls_and_starts_where_the_thumb_lands() {
    let mut d = DeskPad::ready();
    assert!(d.send(finger(1000, 50000, 0), 10).is_empty());
    let p = finger(7554, 46723, 0);
    let a = d.send(p, 25);
    assert_eq!((a[0].kind, a[0].x, a[0].y), (1, 97, -49));
    for ms in 26..60 {
        assert!(d.send(p, ms).is_empty());
    }
    assert!(d.send(pad(), 60).is_empty());
    assert!(d.send(finger(65000, 50000, 0), 75).is_empty());
    assert!(d.send(finger(0, 0, 0), 200).is_empty());
    let a = d.send(Pad { ry: 32767, ..finger(0, 0, 0) }, 215);
    assert_eq!((a[0].kind, a[0].x, a[0].y), (1, 0, -24));
}

#[test]
fn one_point_of_noise_and_a_small_deliberate_move() {
    let mut d = DeskPad::ready();
    let mut seed = 1u32;
    let mut noise = || {
        (0..12)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 16) as f64 / 65536. - 0.5
            })
            .sum::<f64>()
    };
    let mut x = 0;
    let mut y = 0;
    let mut moved = 0;
    d.send(finger(30000, 30000, 0), 0);
    for i in 1..=660 {
        let target = if i > 330 { 3 } else { 0 };
        let p = finger(
            (30000. + (noise() + target as f64) / WIDTH) as u16,
            (30000. + noise() / WIDTH) as u16,
            0,
        );
        for a in d.send(p, i * 15) {
            x += a.x;
            y += a.y;
            moved += a.x.abs() + a.y.abs();
        }
        if !(331..350).contains(&i) {
            assert!((x - target).abs() <= 2 && y.abs() <= 2);
        }
    }
    assert!(moved < 30, "{moved} pixels in ten seconds");
}

#[test]
fn pressure_and_click_bits_hold_through_a_drag() {
    let mut d = DeskPad::ready();
    assert!(d.send(finger(0, 0, 0), 10).is_empty());
    assert!(d.send(finger(100, 0, 6000), 25).is_empty());
    assert_eq!(keys(&d.send(finger(1500, 0, 6001), 40)), [(6, 0, 0)]);
    assert!(d.send(finger(2000, 0, 4001), 55).is_empty());
    let drag = d.send(finger(4000, 0, 5000), 70);
    assert_eq!(drag.len(), 1);
    assert!(drag[0].kind == 1 && drag[0].x > 20);
    assert_eq!(keys(&d.send(finger(4000, 0, 4000), 85)), [(7, 0, 0)]);
    let click = Pad { buttons: RIGHT | RIGHT_CLICK, ..finger(4000, 0, 0) };
    assert_eq!(keys(&d.send(click, 100)), [(6, 0, 0)]);
    assert_eq!(keys(&d.send(finger(3000, 0, 0), 115)), [(7, 0, 0)]);
    for ms in 116..400 {
        assert!(d.send(finger(2500, 0, 0), ms).is_empty());
    }
    assert!(d.send(finger(3000, 0, 0), 410)[0].x > 0);
}

#[test]
fn left_pad_scrolls_on_one_axis_and_a_press_ends_it() {
    for (x, y, dx, dy) in [(65535, 1000, -480, 0), (500, 65535, 0, -480)] {
        let mut d = DeskPad::ready();
        let mut p = Pad { buttons: LEFT, ..pad() };
        assert!(d.send(p, 1).is_empty());
        p.touch[0] = [500, 200, 0];
        assert!(d.send(p, 16).is_empty());
        p.touch[0] = [x, y, 0];
        let a = d.send(p, 31);
        assert_eq!((a[0].phase, a[1].phase, a[1].x, a[1].y), (1, 2, dx, dy));
        assert!(d.send(p, 38).is_empty());
        p.touch[0][2] = 7000;
        let a = d.send(p, 46);
        assert_eq!(keys(&a), [(6, 1, 0), (3, 0, 0)]);
        assert_eq!(a[1].phase, 4);
        assert!(d.send(p, 61).is_empty());
        p.touch[0][2] = 0;
        assert_eq!(keys(&d.send(p, 76)), [(7, 1, 0)]);
        assert!(d.send(pad(), 91).is_empty());
    }
}

/// Places of the left pad as a thumb on a real controller gave them, up positive.
fn thumb(d: &mut DeskPad, places: &[(i32, i32, u16)]) -> Vec<Action> {
    let mut all = vec![];
    for (i, &(x, y, force)) in places.iter().enumerate() {
        let at = [(x + 32768) as u16, (32767 - y) as u16, force];
        let p = Pad { buttons: LEFT, touch: [at, [0; 3]], ..pad() };
        all.extend(d.send(p, 100 + 15 * i as u64));
    }
    all
}

#[test]
fn a_thumb_that_lands_sideways_still_scrolls_down() {
    // A 2026 Steam Controller, 27 Dec: the landing alone went 2258 to the
    // right, and the swipe that followed straight down.
    let mut d = DeskPad::ready();
    let a = thumb(
        &mut d,
        &[
            (3410, -17126, 0),
            (5668, -17064, 0),
            (5000, -18800, 0),
            (4100, -20500, 0),
            (3582, -22152, 0),
        ],
    );
    let (x, y) = a.iter().filter(|a| a.phase == 2).fold((0, 0), |s, a| (s.0 + a.x, s.1 + a.y));
    assert!(y <= -30 && x.abs() < 20, "{x} {y}");
    assert_eq!(a.iter().filter(|a| a.phase == 1).count(), 1);
    // Then it goes on sideways, without lifting.
    let mut d = DeskPad::ready();
    let a = thumb(
        &mut d,
        &[(0, 0, 0), (0, -9000, 0), (0, -12000, 0), (6000, -12300, 0), (12000, -12500, 0)],
    );
    assert!(a.last().unwrap().x.abs() > 30 && a.last().unwrap().y == 0);
    // A slanted swipe keeps its axis.
    let mut d = DeskPad::ready();
    let places: Vec<_> = (0..12).map(|i| (i * 1000, i * -1500, 0)).collect();
    assert!(thumb(&mut d, &places).iter().all(|a| a.x == 0));
}

#[test]
fn a_press_that_slips_while_landing_is_a_click() {
    let mut d = DeskPad::ready();
    let a = thumb(
        &mut d,
        &[(-218, -9526, 400), (3000, -7000, 3000), (6554, -4888, 22102), (3058, -8066, 900)],
    );
    assert_eq!(a.iter().filter(|a| a.kind == 6 && a.key == 1).count(), 1);
    assert_eq!(a.iter().filter(|a| a.kind == 7 && a.key == 1).count(), 1);
}

fn swipe(ms: u64) -> Pad {
    Pad { buttons: LEFT, touch: [[0, 60000 - (ms * 200) as u16, 0], [0; 3]], ..pad() }
}

#[test]
fn glide_follows_elapsed_time_not_duplicate_polls() {
    let run = |report, poll| {
        let mut d = DeskPad::ready();
        let mut phases = vec![];
        let mut travel = 0;
        let mut end = 0;
        for ms in (0..=2000).step_by(poll) {
            let t = ms / report * report;
            let p = if t <= 240 { swipe(t) } else { pad() };
            for a in d.send(p, ms) {
                assert_eq!((a.kind, a.x), (3, 0));
                match a.phase {
                    2 => {
                        assert!(a.y > 0 && phases == [1]);
                        if t > 240 {
                            travel += a.y;
                        }
                    }
                    phase => {
                        phases.push(phase);
                        end = ms;
                    }
                }
            }
        }
        assert_eq!(phases, [1, 4]);
        (travel, end - (240 + report))
    };
    let (pixels, ms) = run(8, 4);
    assert!((400..=435).contains(&pixels) && (1040..=1100).contains(&ms));
    for (x, t) in [run(15, 4), run(8, 8), run(15, 5)] {
        assert!(x.abs_diff(pixels) < 12 && t.abs_diff(ms) < 30, "{pixels} {ms} vs {x} {t}");
    }
}

fn sliding() -> DeskPad {
    let mut d = DeskPad::ready();
    for ms in (0..=80).step_by(8) {
        d.send(swipe(ms), ms);
    }
    assert!(d.send(pad(), 88).is_empty());
    assert!(d.send(pad(), 92)[0].y > 0);
    d
}

#[test]
fn a_click_bit_without_a_touch_does_not_scroll() {
    let mut d = DeskPad::ready();
    for ms in (0..=80).step_by(8) {
        d.send(swipe(ms), ms);
    }
    let a = d.send(Pad { buttons: LEFT_CLICK, ..pad() }, 88);
    assert_eq!(keys(&a), [(6, 1, 0), (3, 0, 0)]);
    assert_eq!(a[1].phase, 4);
}

#[test]
fn resting_before_lift_ends_without_a_glide() {
    let mut d = DeskPad::ready();
    d.send(swipe(0), 0);
    d.send(swipe(40), 40);
    for ms in (44..=120).step_by(4) {
        assert!(d.send(swipe(40), ms).is_empty());
    }
    let end = d.send(pad(), 124);
    assert_eq!(keys(&end), [(3, 0, 0)]);
    assert_eq!(end[0].phase, 4);
    assert!(d.send(pad(), 128).is_empty());
}

#[test]
fn glide_ends_on_touch_click_trigger_stick_or_loss() {
    for p in [
        swipe(0),
        finger(0, 0, 0),
        Pad { buttons: LEFT_CLICK, ..pad() },
        Pad { buttons: RIGHT_CLICK, ..pad() },
        Pad { lt: 121, ..pad() },
        Pad { rt: 121, index: 1, ..pad() },
        Pad::default(),
    ] {
        let mut d = sliding();
        let a = d.send(p, 96);
        assert_eq!((a[0].kind, a[0].phase), (3, 4));
        assert_eq!(a.iter().filter(|a| a.kind == 3).count(), 1);
        assert!(d.send(pad(), 100).iter().all(|a| a.kind != 3));
    }
    let stick = Pad { lx: 32767, ..pad() };
    for p in [stick, Pad { rx: 32767, lt: 255, rt: 255, buttons: KEYS_MASK, ..stick }] {
        let mut d = sliding();
        let a = d.send(p, 96);
        assert_eq!(
            a.iter().filter(|a| a.kind == 3).map(|a| a.phase).collect::<Vec<_>>(),
            [4, 1, 2]
        );
        assert_eq!(d.send(pad(), 100).last().unwrap().phase, 4);
        assert!(d.send(pad(), 104).is_empty());
    }
}

#[test]
fn glide_ends_on_pause_or_leaving_the_desktop() {
    for paused in [true, false] {
        let mut l = Live::new(false);
        l.negotiated.insert(crate::PhysicalKeys);
        l.timing.controlling = true;
        l.timing.pad_idle = paused;
        l.timing.deskpad = sliding();
        let mut out = [Action::default(); 16];
        let mut p = Pad { index: 1, ..pad() };
        unsafe {
            assert_eq!(live_pad_desk(&mut l, &mut p, out.as_mut_ptr(), 16, paused), 1);
            assert_eq!((out[0].kind, out[0].phase), (3, 4));
            assert_eq!(live_pad_desk(&mut l, &mut p, out.as_mut_ptr(), 16, paused), 0);
        }
    }
}

#[test]
fn steam_pads_are_neutral_on_the_desktop_and_dualsense_fingers_pass_through() {
    let mut d = DeskPad::ready();
    let raw = Pad {
        buttons: LEFT | RIGHT | LEFT_CLICK | RIGHT_CLICK,
        touch: [[100, 200, 7000], [500, 400, 0]],
        gyro: [1, 2, 3],
        ..pad()
    };
    let mut p = raw;
    d.sample(&mut p, true, MS, SIZE);
    assert_eq!(p, Pad { gyro: raw.gyro, ..pad() });
    let mut game = DeskPad::default();
    let mut p = raw;
    game.sample(&mut p, false, MS, SIZE);
    assert_eq!(p, raw);
    let dual = Pad { kind: 2, buttons: LEFT | RIGHT | LEFT_CLICK, ..raw };
    let mut p = dual;
    let mut d = DeskPad::ready();
    d.sample(&mut p, true, MS, SIZE);
    assert_eq!(p, dual);
    assert!(d.out.is_empty());
}
