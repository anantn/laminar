//! Fingers on the page: `touch.rs`, the same code as on the phones.
use super::*;
use crate::{gestures::*, touch::Feel, viewport::*};

/// The window in the page's units, its screen's density, and how much of its
/// foot an on-screen keyboard covers.
#[unsafe(no_mangle)]
extern "C" fn web_window(w: &mut Web, width: f32, height: f32, ratio: f32, covered: f32) {
    w.window = [width.max(1.) * ratio, height.max(1.) * ratio];
    w.touch.resize(XY { x: width, y: height }, covered);
}
/// The search there opens now: see `Touch::look_at_search`.
#[unsafe(no_mangle)]
extern "C" fn web_look_at_search(w: &mut Web) {
    w.touch.look_at_search();
}
/// Kinds as in `live_gesture_feed`. Input: each finger as two f64. Returns the
/// buttons that were clicked, one byte each.
#[unsafe(no_mangle)]
extern "C" fn web_touch(w: &mut Web, kind: i32, time: f64, direct: bool, mods: u32) -> i32 {
    w.run(|w| {
        let (words, _) = w.input.as_chunks::<8>();
        let (points, _) = words.as_chunks::<2>();
        let word = |b| f64::from_le_bytes(b);
        let points: Vec<_> =
            points.iter().map(|p| TouchPoint { x: word(p[0]), y: word(p[1]) }).collect();
        w.input.clear();
        if direct != w.touch.direct {
            w.touch.feed(&mut w.live, 3, &[], time)?;
            w.touch.direct = direct;
        }
        w.touch.set_modifiers(client::Modifiers { active: mods as u16, ..Default::default() });
        let pulses = w.touch.feed(&mut w.live, kind, &points, time)?;
        w.output = pulses.iter().filter(|p| p.feel == Feel::Tap).map(|p| p.button as u8).collect();
        Ok(1)
    })
}
/// When to send the next tick, or a negative number.
#[unsafe(no_mangle)]
extern "C" fn web_touch_next(w: &Web, time: f64) -> f64 {
    w.touch.next(time)
}
/// Where the picture and the pointer belong, when that changed. Eight f32: the
/// picture's left, top, width and height as parts of the window, the pointer
/// or -1 as parts of the picture, and whether a button is held or it's zoomed.
#[unsafe(no_mangle)]
extern "C" fn web_view(w: &mut Web) -> i32 {
    w.touch.follow(&w.live);
    let canvas = XY { x: w.live.w as f32, y: w.live.h as f32 };
    let t = &mut w.touch;
    let physical = XY { x: w.window[0].round(), y: w.window[1].round() };
    live_fit_exact(&mut t.view, physical, canvas, &mut false);
    let s = live_scale(t.view);
    let p = t.pointer.unwrap_or(XY { x: -1., y: -1. });
    let now = [
        0.5 - t.view.focus.x * s.x,
        0.5 - t.view.focus.y * s.y,
        s.x,
        s.y,
        p.x,
        p.y,
        f32::from(t.held),
        f32::from(t.view.zoom > 1.),
    ];
    if now == w.placed {
        return 0;
    }
    w.placed = now;
    w.output = now.iter().flat_map(|v| v.to_le_bytes()).collect();
    1
}
