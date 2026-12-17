//! Controllers, which the page reads: its worker can't.
use super::*;
use crate::game::{self, Pad};
use std::ffi::c_void;

/// That there is an entry makes this viewer offer controllers.
pub(super) extern "C" fn poll(_: *mut c_void, _: *mut Live) {}

/// One slot's state from now on. `caps` 0: nothing is plugged in there.
#[unsafe(no_mangle)]
extern "C" fn web_pad(
    w: &mut Web,
    index: usize,
    caps: u8,
    kind: u8,
    buttons: u32,
    lt: u8,
    rt: u8,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
) {
    if let Some(pad) = w.pads.get_mut(index) {
        *pad = Pad { index: index as u8, caps, kind, buttons, lt, rt, lx, ly, rx, ry, ..Default::default() };
    }
}
/// Send what is due, and return what games answered: for each, the slot, how
/// strong the slow and the fast motor and the two triggers are, and for how long
/// in milliseconds.
#[unsafe(no_mangle)]
extern "C" fn web_pads(w: &mut Web) -> i32 {
    w.output.clear();
    for pad in &mut w.pads {
        let i = pad.index;
        let mut pad = *pad;
        if game::live_pad(&mut w.live, &mut pad) < 0 {
            return -1;
        }
        let pulse = game::live_rumble(&mut w.live, i, 0, 0);
        if pulse > 0 {
            let strength = (pulse >> 8) as u8;
            w.output.extend([i, strength, strength, 0, 0, pulse as u8]);
        }
        let mut feel = game::Feel { index: i, ..Default::default() };
        while game::live_feel(&mut w.live, &mut feel) > 0 {
            if feel.kind == 1 {
                w.output.push(i);
                w.output.extend(&feel.data[..5]);
            }
        }
    }
    i32::from(!w.output.is_empty())
}
