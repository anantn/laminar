//! Same letterbox transform for drawing and hit testing.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct XY {
    pub x: f32,
    pub y: f32,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ViewTransform {
    pub focus: XY,
    fit: XY,
    pub zoom: f32,
    /// The share of the window's height that an on-screen keyboard covers. The
    /// picture's foot can be moved up above it.
    foot: f32,
}
#[unsafe(no_mangle)]
pub extern "C" fn live_view() -> ViewTransform {
    ViewTransform { focus: XY { x: 0.5, y: 0.5 }, fit: XY { x: 1., y: 1. }, zoom: 1., foot: 0. }
}
#[unsafe(no_mangle)]
pub extern "C" fn live_scale(v: ViewTransform) -> XY {
    XY { x: v.fit.x * v.zoom, y: v.fit.y * v.zoom }
}
#[unsafe(no_mangle)]
pub extern "C" fn live_resize(v: &mut ViewTransform, ratio: f32) -> bool {
    let fit = XY { x: (1. / ratio).min(1.), y: ratio.min(1.) };
    if fit == v.fit {
        return false;
    }
    v.fit = fit;
    live_pan(v, v.focus);
    true
}
/// Desktop viewers: show `canvas` at the largest whole-pixel scale that fits
/// `window` (both in physical pixels), else letterbox. Returns whether the
/// image is pixel exact.
pub fn live_fit_exact(v: &mut ViewTransform, window: XY, canvas: XY, dirty: &mut bool) -> bool {
    let k = (window.x / canvas.x).min(window.y / canvas.y).floor();
    if k < 1. {
        *dirty |= live_resize(v, window.x * canvas.y / (window.y * canvas.x));
        return false;
    }
    let fit = XY { x: k * canvas.x / window.x, y: k * canvas.y / window.y };
    if fit != v.fit {
        v.fit = fit;
        live_pan(v, v.focus);
        *dirty = true;
    }
    true
}
#[unsafe(no_mangle)]
pub extern "C" fn live_remote(v: ViewTransform, p: XY) -> XY {
    let s = live_scale(v);
    XY { x: (p.x - 0.5) / s.x + v.focus.x, y: (p.y - 0.5) / s.y + v.focus.y }
}
#[unsafe(no_mangle)]
pub extern "C" fn live_touch(v: ViewTransform, p: &mut XY, size: XY) -> bool {
    *p = live_remote(v, *p);
    let s = live_scale(v);
    for (q, length) in [(&mut p.x, s.x * size.x), (&mut p.y, s.y * size.y)] {
        if !(0.0..=1.).contains(q) {
            return false;
        }
        let edge = 1. / length;
        if *q <= edge {
            *q = 0.
        }
        if *q >= 1. - edge {
            *q = 1.
        }
    }
    true
}
#[unsafe(no_mangle)]
pub extern "C" fn live_pan(v: &mut ViewTransform, p: XY) {
    let s = live_scale(*v);
    let bound = |x: f32, scale: f32, foot: f32| {
        let m = (0.5 / scale).min(0.5);
        x.clamp(m, (1. - m).max(1. - (0.5 - foot) / scale))
    };
    v.focus = XY { x: bound(p.x, s.x, 0.), y: bound(p.y, s.y, v.foot) };
}
#[unsafe(no_mangle)]
pub extern "C" fn live_pinch(v: &mut ViewTransform, factor: f32, p: XY, anchor: XY) {
    v.zoom = (v.zoom * factor).clamp(1., 8.);
    let s = live_scale(*v);
    live_pan(v, XY { x: anchor.x - (p.x - 0.5) / s.x, y: anchor.y - (p.y - 0.5) / s.y })
}
/// Zoomed in, the picture follows the pointer gently: the pointer moves freely
/// over the middle half of the screen; past that the picture eases after it,
/// a share of the way at each move, so it starts slowly and keeps up only near
/// the edge, where the pointer is never let out (1:1 with the pointer past 70%
/// of the screen felt far too fast).
const FOLLOW_FREE: f32 = 0.25;
const FOLLOW_EDGE: f32 = 0.42;
const FOLLOW_EASE: f32 = 0.12;
#[unsafe(no_mangle)]
pub extern "C" fn live_follow(v: &mut ViewTransform, p: XY) {
    let s = live_scale(*v);
    let follow = |c: f32, q: f32, scale: f32| {
        let (free, edge) = (FOLLOW_FREE / scale, FOLLOW_EDGE / scale);
        let off = q - c;
        let past = off.abs() - free;
        let eased = if past > 0. { c + off.signum() * past * FOLLOW_EASE } else { c };
        eased.clamp(q - edge, q + edge)
    };
    // Over a keyboard, the middle is that of what is left.
    let y = follow(v.focus.y, p.y + v.foot / 2. / s.y, s.y / (1. - v.foot));
    live_pan(v, XY { x: follow(v.focus.x, p.x, s.x), y })
}
/// A keyboard covers `overlap` of the window's `height`, or none any more. What
/// is at (x, y) in the picture comes to the middle of what is left.
#[unsafe(no_mangle)]
pub extern "C" fn live_focus_view(
    v: &mut ViewTransform,
    x: f32,
    y: f32,
    overlap: f32,
    height: f32,
) {
    v.foot = if overlap > 0. && height > 0. { (overlap / height).min(0.9) } else { 0. };
    let to = match () {
        () if v.foot > 0. && y >= 0. => XY { x, y: y + v.foot / 2. / live_scale(*v).y },
        () if v.zoom == 1. => live_view().focus,
        () => v.focus,
    };
    live_pan(v, to);
}
#[unsafe(no_mangle)]
pub extern "C" fn live_view_reset(v: &mut ViewTransform) {
    v.zoom = 1.;
    v.focus = live_view().focus
}

#[test]
fn zoomed_view_follows_the_pointer_gently() {
    let mut v = live_view();
    live_pinch(&mut v, 4., XY { x: 0.5, y: 0.5 }, XY { x: 0.5, y: 0.5 });
    let s = live_scale(v).x;
    // Inside the middle half nothing moves.
    live_follow(&mut v, XY { x: 0.5 + 0.2 / s, y: 0.5 });
    assert_eq!(v.focus.x, 0.5);
    // A pointer stepping right moves the picture less than itself at first...
    let (mut x, mut last, mut first_step) = (0.5 + 0.2 / s, 0.5, None);
    for _ in 0..40 {
        x += 0.01 / s;
        live_follow(&mut v, XY { x, y: 0.5 });
        first_step.get_or_insert(v.focus.x - last);
        last = v.focus.x;
        // ...and never lets it leave the screen.
        assert!((x - v.focus.x) * s <= FOLLOW_EDGE + 1e-4);
    }
    assert!(first_step.unwrap() < 0.01 / s / 2.);
    assert!(v.focus.x > 0.5);
    // A jump far away is held at the edge at once.
    live_follow(&mut v, XY { x: 0.95, y: 0.5 });
    assert!((0.95 - v.focus.x) * s <= FOLLOW_EDGE + 1e-4);
}
#[test]
fn what_is_typed_into_stays_above_the_keyboard() {
    // Where a place in the picture is in the window, from 0 at its top.
    let at = |v: ViewTransform, y: f32| 0.5 + (y - v.focus.y) * live_scale(v).y;
    for zoom in [1., 2.] {
        for y in [0., 0.25, 0.5, 0.95] {
            let mut v = live_view();
            v.zoom = zoom;
            live_focus_view(&mut v, 0.5, y, 600., 1000.); // 0.4 is left
            assert!((-1e-4..=0.4001).contains(&at(v, y)), "{zoom} {y}: {}", at(v, y));
            // By hand to both ends, and no further.
            live_pan(&mut v, XY { x: 0.5, y: 9. });
            assert!((at(v, 1.) - 0.4).abs() < 1e-4);
            live_pan(&mut v, XY { x: 0.5, y: -9. });
            assert!(at(v, 0.).abs() < 1e-4);
            // A pointer that leaves takes the picture along.
            for step in 0..200 {
                live_follow(&mut v, XY { x: 0.5, y: step as f32 / 200. });
                assert!((-1e-3..=0.401).contains(&at(v, step as f32 / 200.)));
            }
            live_focus_view(&mut v, 0.5, y, 0., 1000.);
            assert!(at(v, 1.) > 0.9999 && at(v, 0.) < 0.0001);
        }
    }
}
#[test]
fn viewport_golden() {
    let mut v = live_view();
    assert!(live_resize(&mut v, 2.));
    let mut p = XY { x: 0.2, y: 0.5 };
    assert!(!live_touch(v, &mut p, XY { x: 800., y: 400. }));
    let p = XY { x: 0.5, y: 0.75 };
    let anchor = live_remote(v, p);
    live_pinch(&mut v, 2., p, anchor);
    assert!(live_remote(v, p) == anchor);
    assert_eq!((v.zoom, v.focus.x, v.focus.y), (2., 0.5, 0.625));
    live_pan(&mut v, XY { x: 0., y: 1. });
    assert_eq!((v.focus.x, v.focus.y), (0.5, 0.75));
    live_view_reset(&mut v);
    assert_eq!((v.zoom, live_scale(v).x, v.focus.y), (1., 0.5, 0.5));
}
