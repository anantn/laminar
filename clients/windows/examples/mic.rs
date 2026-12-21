//! The viewer's own microphone code, from a real input device through the real
//! transport to a host in this process. A generated 440 Hz tone must already be
//! playing into the input named on the command line, which should be virtual:
//! never one that hears a room. Nothing is kept or played.
//!   mic NAME      (about 7 s)
#[macro_use]
extern crate laminar_live;
#[path = "../src/mic.rs"]
mod mic;
use anyhow::{Context, Result, ensure};
use laminar_live::viewer::Viewer;
#[cfg(not(target_vendor = "apple"))]
use laminar_live::viewer::{Movie, VideoDecoder};
use std::{
    ffi::{c_char, c_void},
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    time::{Duration, Instant},
};

#[repr(C)]
#[derive(Default)]
struct Stamp(f64, [u64; 4]);
unsafe extern "C" {
    fn live_new(host: i32) -> *mut c_void;
    fn live_free(l: *mut c_void);
    fn live_pairing(l: *mut c_void, prompt: *const c_void, automatic: i32);
    fn live_microphone(l: *mut c_void, on: i32) -> i32;
    fn live_open(l: *mut c_void, a: *const c_char, code: *const c_char, stun: *const c_char, r: *const c_char, s: *mut u64) -> i32;
    fn live_step(l: *mut c_void) -> i32;
    fn live_render(l: *mut c_void, pcm: *mut f32, s: *mut Stamp) -> i32;
}
const ADDRESS: &std::ffi::CStr = c"127.0.0.1:49897";
static DONE: AtomicBool = AtomicBool::new(false);
extern "C" fn yes(_: i32, _: *const c_char, _: u32) -> i32 {
    1
}

/// What a host's virtual microphone would play: one 10 ms block at a time.
fn host() -> Result<Vec<(Instant, [f32; 480], [u64; 4])>> {
    let mut heard = vec![];
    unsafe {
        let l = live_new(1);
        live_pairing(l, std::ptr::null(), 1);
        live_microphone(l, 1);
        let mut settings = [0u64; 1100];
        ensure!(live_open(l, ADDRESS.as_ptr(), c"12345678".as_ptr(), c"".as_ptr(), c"".as_ptr(), settings.as_mut_ptr()) > 0, "host");
        let mut due = Instant::now();
        while !DONE.load(SeqCst) && live_step(l) >= 0 {
            while Instant::now() >= due {
                due += Duration::from_millis(10);
                let (mut pcm, mut stamp) = ([0.; 480], Stamp::default());
                if live_render(l, pcm.as_mut_ptr(), &mut stamp) == 1 {
                    heard.push((Instant::now(), pcm, stamp.1));
                }
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        live_free(l);
    }
    Ok(heard)
}

/// This host sends no picture.
#[cfg(not(target_vendor = "apple"))]
struct Blind;
#[cfg(not(target_vendor = "apple"))]
impl VideoDecoder for Blind {
    fn av1(&self) -> bool {
        false
    }
    fn movie(&mut self, _: Movie<'_>) -> bool {
        false
    }
    fn decode(&mut self, _w: usize, _h: usize, _unit: &[u8], _bgra: &mut [u8]) -> bool {
        false
    }
}

fn main() -> Result<()> {
    let name = std::env::args().nth(1).context("which input?")?;
    let sdl = sdl3::init()?;
    let host = std::thread::spawn(host);
    std::thread::sleep(Duration::from_millis(300));
    let mut viewer = Viewer::connect(
        ADDRESS.to_str()?, "12345678", &mut vec![], None, 0, true, 0, None, false, yes,
        #[cfg(not(target_vendor = "apple"))]
        Box::new(Blind),
    )?;
    ensure!(viewer.microphone(), "the host offered no microphone");
    // On 3 s, off 1 s, on 1 s, off 1 s.
    let start = Instant::now() + Duration::from_millis(500);
    let at = |ms| start + Duration::from_millis(ms);
    let (mut input, mut opened) = (None::<mic::Mic>, vec![]);
    while Instant::now() < at(6000) {
        viewer.step()?;
        let now = Instant::now();
        let on = (now >= at(0) && now < at(3000)) || (now >= at(4000) && now < at(5000));
        if on && input.is_none() {
            input = Some(mic::Mic::open(&sdl, Some(&name))?);
            input.as_ref().unwrap().clear()?; // as after a reconnect
            opened.push(now.elapsed());
        } else if !on && input.take().is_some() {
            viewer.speak(&[])?;
        }
        if let Some(m) = &mut input {
            m.send(&mut viewer, true, false)?;
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    DONE.store(true, SeqCst);
    let heard = host.join().unwrap()?;
    let loud = |b: &[f32; 480]| b.iter().any(|v| v.abs() > 0.02);
    let ms = |t: Instant, from: u64| t.saturating_duration_since(at(from)).as_millis();
    let first = heard.iter().find(|b| loud(&b.1)).context("FAIL: nothing heard")?.0;
    let quiet = heard.iter().filter(|b| b.0 < at(3900) && loud(&b.1)).next_back().context("none")?.0;
    let again = heard.iter().find(|b| b.0 > at(4000) && loud(&b.1)).context("FAIL: silent the second time")?.0;
    let last = heard.iter().rfind(|b| loud(&b.1)).context("none")?.0;
    let middle: Vec<_> = heard.iter().filter(|b| b.0 > at(1000) && b.0 < at(2900)).collect();
    let silent = middle.iter().filter(|b| !loud(&b.1)).count();
    // 20 ms windows, so that clock corrections can't hide the tone.
    let (mut tone, mut energy) = (0., 0.);
    for w in middle.chunks_exact(2) {
        let (mut re, mut im) = (0f64, 0f64);
        for (i, v) in w.iter().flat_map(|b| b.1).enumerate() {
            let a = i as f64 * std::f64::consts::TAU * 440. / 48000.;
            re += f64::from(v) * a.cos();
            im += f64::from(v) * a.sin();
            energy += f64::from(v) * f64::from(v);
        }
        tone += 2. * (re * re + im * im) / 960.;
    }
    let share = 100. * tone / energy.max(1e-9);
    println!("device opened in {opened:?}; heard {} ms after on, {} ms the second time", ms(first, 0), ms(again, 4000));
    println!("sound after off {} and {} ms; {silent} of {} blocks silent, {share:.0}% of the energy is the tone",
        ms(quiet, 3000), ms(last, 5000), middle.len());
    // decoded, concealed, underruns, late: tells a gap on the way from one in the input.
    for i in (1..middle.len()).filter(|&i| !loud(&middle[i].1)) {
        println!("gap at {} ms, {} ms after the block before; counters {:?} then {:?}",
            ms(middle[i].0, 0), (middle[i].0 - middle[i - 1].0).as_millis(), middle[i - 1].2, middle[i].2);
    }
    // Concealing a lost packet carries a steady tone on, so count those too.
    let [_, concealed, ..] = heard.last().context("none")?.2;
    println!("{concealed} packets concealed");
    let pass = first >= at(0) && ms(quiet, 3000) < 250 && ms(last, 5000) < 250 && middle.len() > 150 && silent == 0 && share > 90. && concealed < 20;
    println!("{}", if pass { "PASS" } else { "FAIL" });
    std::process::exit(i32::from(!pass))
}
