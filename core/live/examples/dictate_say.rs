//! A viewer that speaks a sound file to a real host, which types the words into
//! whatever has the keyboard there. For checking dictation after an install.
//! Usage: dictate_say ADDRESS PAIRING FILE.wav [early]    (mono 48 kHz float)
//! With `early` it speaks at once, without waiting until the host listens.
//! PAIRING keeps the pairing. Without that file it asks the host to show a code
//! and reads it from stdin.
//! It prints `ready` once the host offers dictation and takes input. Open a window of your own
//! there, and only once that has the keyboard send `go`. `click` clicks in the
//! middle of the screen, for a window that isn't given the keyboard. Any other
//! line, or a closed stdin, ends it at once: do that if the window loses it.
//! It asks for the host's own screen, so monitors stay on, and never takes over
//! another session.
use anyhow::{Context, Result, ensure};
use laminar_live::{Action, Sample, viewer::Viewer};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

extern "C" fn agree(_: i32, _: *const std::ffi::c_char, _: u32) -> i32 {
    1
}
/// Pictures come and aren't looked at.
#[cfg(not(target_vendor = "apple"))]
struct Blind;
#[cfg(not(target_vendor = "apple"))]
impl laminar_live::viewer::VideoDecoder for Blind {
    fn av1(&self) -> bool {
        false
    }
    fn gpu(&self) -> bool {
        true
    }
    fn movie(&mut self, _: laminar_live::viewer::Movie<'_>) -> bool {
        true
    }
    fn decode(&mut self, _: usize, _: usize, _: &[u8], _: &mut [u8]) -> bool {
        true
    }
}

struct Session {
    viewer: Viewer,
    lines: Receiver<String>,
    go: bool,
    state: u8,
    pictures: u32,
    controlling: bool,
    buffers: [Vec<u8>; 2],
}
impl Session {
    /// Keep it running until `done`, or for as long as `time`. False at the end of `time`.
    fn run(&mut self, time: Duration, done: impl Fn(&Self) -> bool) -> Result<bool> {
        let begin = Instant::now();
        while !done(self) {
            if begin.elapsed() >= time {
                return Ok(false);
            }
            self.viewer.step()?;
            let (w, h) = self.viewer.size();
            let mut sample = Sample::default();
            let [base, video] = &mut self.buffers;
            base.resize(w as usize * h as usize * 4, 0);
            video.resize(base.len(), 0);
            self.pictures += u32::from(self.viewer.layers(base, video, &mut sample)?);
            self.controlling |= sample.controlling != 0;
            if let Some((state, words)) = self.viewer.heard() {
                if state != self.state || state == 0 {
                    println!("{} {words}", ["off", "getting ready", "listening"][usize::from(state.min(2))]);
                }
                self.state = state;
            }
            match self.lines.try_recv().as_deref() {
                Ok("go") => self.go = true,
                Ok("click") => {
                    for kind in [8, 6, 7] {
                        self.viewer.input(Action { kind, x: 32768, y: 32768, ..Default::default() })?;
                    }
                }
                Ok(_) => anyhow::bail!("told to stop"),
                Err(_) => {}
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        Ok(true)
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (Some(address), Some(pairing), Some(file)) = (args.first(), args.get(1), args.get(2)) else {
        anyhow::bail!("dictate_say ADDRESS PAIRING FILE.wav [early]")
    };
    let early = args.get(3).is_some_and(|a| a == "early");
    let wav = std::fs::read(file)?;
    let at = wav.windows(4).position(|w| w == b"data").context("no sound in the file")? + 8;
    let mut sound: Vec<f32> = wav[at..].chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
    sound.resize((sound.len() / 960 + 75) * 960, 0.); // 1.5 s of silence ends the last phrase

    let (send, lines) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            let _ = send.send(line.trim().to_string());
        }
        let _ = send.send("end".into());
    });
    let mut saved = std::fs::read(pairing).unwrap_or_default();
    let mut code = String::new();
    if saved.is_empty() {
        ensure!(Viewer::knock(address) == 1, "the host showed no code");
        println!("code?");
        code = lines.recv()?;
    }
    let viewer = Viewer::connect(
        address,
        &code,
        &mut saved,
        Some([1920, 1080, 1]),
        1,
        true,
        0,
        None,
        false,
        agree,
        #[cfg(not(target_vendor = "apple"))]
        Box::new(Blind),
    )?;
    std::fs::write(pairing, &saved)?;
    let mut s = Session { viewer, lines, go: false, state: 0, pictures: 0, controlling: false, buffers: Default::default() };
    s.run(Duration::from_secs(15), |s| s.viewer.dictation() && s.controlling)?;
    ensure!(s.viewer.dictation(), "the host doesn't offer dictation");
    ensure!(s.controlling, "the host doesn't allow control");
    println!("ready");
    ensure!(s.run(Duration::from_secs(40), |s| s.go)?, "nobody said go");
    let begin = Instant::now();
    s.viewer.dictate(true)?;
    if !early {
        ensure!(s.run(Duration::from_secs(40), |s| s.state == 2)?, "it never listened");
        println!("listening after {:.1} s", begin.elapsed().as_secs_f32());
    }
    let begin = Instant::now();
    for (i, sound) in sound.chunks(960).enumerate() {
        ensure!(s.state != 0 || early && i < 100, "it stopped listening");
        s.viewer.say(sound)?;
        s.run((Duration::from_millis(20) * (i as u32 + 1)).saturating_sub(begin.elapsed()), |_| false)?;
    }
    s.viewer.dictate(false)?;
    s.run(Duration::from_secs(15), |s| s.state == 0)?;
    s.run(Duration::from_secs(if early { 8 } else { 1 }), |_| false)?; // late words
    println!("spoken, {} pictures came", s.pictures);
    Ok(())
}
