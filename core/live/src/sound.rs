use super::ahead::Ahead;
use super::{AudioRoute, Live, Message, MicOnUse, MicSwitch, Microphone, clock, status};
use anyhow::{Context, Result, ensure};
#[cfg(target_family = "wasm")]
use super::audio;
use audio::{BLOCK, Capture, Format, Playout};
use std::{collections::VecDeque, slice, time::Instant};

pub(super) struct Duplex {
    tx: Capture,
    pub(crate) enabled: bool,
    sound_until: u64,
    pub rx: Option<Playout>,
    outgoing: VecDeque<(u32, Vec<u8>)>,
    last: u64,
    origin: u64,
    start: bool,
    // Resend the previous frame after each packet while the viewer reports loss.
    previous: Option<(u32, Vec<u8>)>,
    redundant_until: u64,
    // Frames kept while the session loop is busy: whoever pauses then reads all
    // it missed at once. Voice has 200 ms, as the host's buffer grows to cover
    // that. Sound from the host has 160 ms.
    room: usize,
    /// For the session logs: frames sent, and dropped while the queue was full.
    pub sent: u64,
    pub dropped: u64,
    /// Viewer: how much the app keeps ready, and when sound last came.
    pub ahead: Ahead,
    heard: (u64, u64),
}
impl Duplex {
    pub fn new(host: bool) -> Result<Self> {
        let (up, down) = (Format::Voice, Format::Stereo);
        Ok(Self {
            enabled: true,
            sound_until: 0,
            tx: Capture::new(if host { down } else { up })?,
            rx: if host { Some(Playout::new(up)?) } else { None },
            outgoing: VecDeque::new(),
            last: 0,
            origin: 0,
            start: true,
            previous: None,
            redundant_until: 0,
            room: if host { 8 } else { 10 },
            sent: 0,
            dropped: 0,
            ahead: Ahead::default(),
            heard: (0, 0),
        })
    }
    /// The app is about to top up its speakers: the milliseconds to keep ready.
    pub fn ahead(&mut self, now: u64, kept: u32) -> u32 {
        let decoded = self.rx.as_ref().map_or(0, |r| r.stats.decoded);
        let ms = self.ahead.pass(now, kept, self.heard.1 > 0);
        if decoded != self.heard.0 {
            self.heard = (decoded, now);
        } else if now.saturating_sub(self.heard.1) > 100_000_000 {
            self.heard.1 = 0; // silence
        }
        ms
    }
    pub(super) fn transmit(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.last = 0;
        self.sound_until = 0;
        self.outgoing.clear();
        self.previous = None;
    }
    fn capture(&mut self, now: u64, pcm: &[f32]) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        // Ignore digital silence (including sub-LSB dither). Flush the
        // partial frame and Opus lookahead before pausing RTP.
        if pcm.iter().any(|x| x.abs() >= 1. / 32768.) {
            self.sound_until = now + 60_000_000;
        } else if now >= self.sound_until {
            self.last = 0;
            return Ok(());
        }
        if self.last == 0 || now.saturating_sub(self.last) > 100_000_000 {
            if self.origin == 0 {
                self.origin = now;
            }
            self.tx.restart(((now - self.origin) * 48 / 1_000_000) as u32)?;
            self.start = true;
            self.outgoing.clear();
            self.previous = None;
        }
        self.last = now;
        self.tx.push(pcm, |t, p| {
            if self.outgoing.len() == self.room {
                self.outgoing.pop_front();
                self.dropped += 1;
            }
            self.outgoing.push_back((t, p.to_vec()));
        })?;
        Ok(())
    }
}
impl Live {
    // Drain every queued frame: one per step drops audio whenever a large
    // video frame (e.g. a game at 3440x1440) makes a step slower than 20 ms.
    pub(super) fn send_audio(&mut self) -> Result<()> {
        while let Some(a) = &mut self.audio
            && let Some((timestamp, data)) = a.outgoing.pop_front()
        {
            let peer = &mut self.link.as_mut().context("closed")?.peer;
            let now = Instant::now();
            peer.send_audio(now, timestamp, &data, a.start)?;
            a.start = false;
            a.sent += 1;
            // A lost frame costs nothing when its copy follows 20 ms later. The
            // playout already ignores duplicates. Only while loss is recent.
            if self.timing.loss > 0 {
                a.redundant_until = clock() + 10_000_000_000;
            }
            if let Some((t, p)) = a.previous.take()
                && clock() < a.redundant_until
            {
                peer.send_audio(now, t, &p, false)?;
            }
            a.previous = Some((timestamp, data));
            self.flush()?;
        }
        Ok(())
    }
}

#[repr(C)]
struct AudioStamp {
    first: f64,
    decoded: u64,
    concealed: u64,
    underruns: u64,
    late: u64,
}
#[unsafe(no_mangle)]
extern "C" fn live_audio_route(l: &mut Live, listen: i32) -> i32 {
    status(|| {
        l.audio_route(listen != 0)?;
        Ok(1)
    })
}
/// Viewer microphone to a virtual input device on the host. A host sets 1
/// before each open while it has such a device, 2 if it will also say when an
/// app listens to it (live_mic_use), else 0. A viewer says on every pass
/// whether the person has it switched on, 1 or 0, and only a change is sent.
/// Either passes -1 to read. Returns 1 when the connected host takes the
/// viewer's microphone.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_microphone(l: &mut Live, on: i32) -> i32 {
    if l.host && l.link.is_none() && matches!(on, 0..=2) {
        l.microphone = on > 0;
        l.mic_on_use = on == 2;
    }
    if !l.host && matches!(on, 0 | 1) && l.negotiated.has(MicSwitch) && l.timing.mic_switch != (on == 1) {
        // A failed send leaves the old state here, so the next pass tries again.
        if status(|| l.control(Message::MicSwitch(on == 1)).map(|()| 1)) == 1 {
            l.timing.mic_switch = on == 1;
        }
    }
    i32::from(l.negotiated.has(Microphone))
}
/// Host: 1 while the connected viewer has its microphone switched on, so that
/// the virtual input can be the default one meanwhile. 0 when it is off, no
/// viewer is connected or this one can't tell.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_mic_wanted(l: &mut Live) -> i32 {
    i32::from(l.host && l.link.is_some() && l.negotiated.has(MicSwitch) && l.timing.mic_switch)
}
/// How long a viewer believes the host's last word that an app is listening
/// without hearing from it: twice its usual 2 s between pings.
const LISTENING_NS: u64 = 4_000_000_000;
/// Whether an app on the host is listening to the viewer's microphone. The
/// host says so on every pass, 1 or 0, and only a change is sent. Pass -1 to
/// read: 1 listening, 0 nobody (also while the host is silent), -1 this host
/// can't tell. A viewer opens its microphone for a listening app only if the
/// person asked for that, and closes it as soon as this is no longer 1.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_mic_use(l: &mut Live, on: i32) -> i32 {
    if !l.negotiated.has(MicOnUse) {
        return -1;
    }
    if l.host && matches!(on, 0 | 1) && l.timing.listening != (on == 1) {
        // A failed send leaves the old state here, so the next pass tries again.
        if status(|| l.control(Message::Listening(on == 1)).map(|()| 1)) == 1 {
            l.timing.listening = on == 1;
        }
    }
    i32::from(l.listened())
}
impl Live {
    fn listened(&self) -> bool {
        self.timing.listening
            && (self.host || clock().saturating_sub(self.last_control) < LISTENING_NS)
    }
    /// Viewer: the host says whether an app there listens.
    pub(super) fn listening(&mut self, on: bool) {
        self.timing.listening = on;
        if let Some(a) = self.audio.as_mut().filter(|_| !on) {
            a.transmit(true); // nobody is left to hear what waits here
        }
    }
    /// Mono 48 kHz from the viewer's microphone. Empty means switched off:
    /// whatever was captured but not sent yet is dropped. Goes nowhere while
    /// the host says that no app there listens.
    pub(super) fn speak(&mut self, pcm: &[f32]) -> Result<()> {
        ensure!(!self.host);
        let on = self.negotiated.has(Microphone)
            && (!self.negotiated.has(MicOnUse) || self.listened());
        let a = self.audio.as_mut().context("closed")?;
        if pcm.is_empty() {
            a.transmit(true);
        } else if on {
            a.capture(clock(), pcm)?;
        }
        Ok(())
    }
    pub(super) fn audio_route(&mut self, listen: bool) -> Result<()> {
        ensure!(!self.host);
        let a = self.audio.as_mut().context("closed")?;
        a.transmit(true); // discard pre-route voice, independent of playback
        if a.rx.is_some() != listen {
            let rx = if listen { Some(Playout::stereo(true)?) } else { None };
            if self.negotiated.has(AudioRoute) {
                self.control(Message::Listen(listen))?;
            }
            let a = self.audio.as_mut().unwrap();
            a.rx = rx;
            a.ahead.pause();
        }
        Ok(())
    }
}
/// 48 kHz interleaved PCM, stereo from host and mono from viewer. A viewer's
/// microphone goes nowhere unless the host offered `microphone`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn live_capture(l: &mut Live, p: *const f32, frames: usize) -> i32 {
    status(|| {
        // A host that was busy hands over all it missed at once.
        ensure!(!p.is_null() && frames <= 48_000);
        let samples = unsafe { slice::from_raw_parts(p, frames * if l.host { 2 } else { 1 }) };
        if l.host {
            l.audio.as_mut().context("closed")?.capture(clock(), samples)?;
            // The picture comes next and can take 50 ms: send the sound first.
            // The next step meets a link that has failed and ends the session.
            if l.link.as_ref().is_some_and(|k| k.peer.media_ready())
                && let Err(e) = l.send_audio()
            {
                eprintln!("sound: {e:#}");
            }
        } else {
            l.speak(samples)?;
        }
        Ok(1)
    })
}
/// Viewer: the milliseconds of sound to keep ready for the speakers. Ask on every
/// pass, right before live_render fills them up: it goes by the time since the last.
/// `kept`: what was ready after the last pass, if the app keeps more than asked, else 0.
#[unsafe(no_mangle)]
extern "C" fn live_sound_ahead(l: &mut Live, kept: u32) -> i32 {
    l.audio.as_mut().map_or(20, |a| a.ahead(clock(), kept) as i32)
}
/// Write 480 frames per sink tick, stereo on viewer and mono on host. Zero during pre-roll.
#[unsafe(no_mangle)]
unsafe extern "C" fn live_render(l: &mut Live, p: *mut f32, s: &mut AudioStamp) -> i32 {
    status(|| {
        ensure!(!p.is_null());
        let samples = unsafe { slice::from_raw_parts_mut(p, BLOCK * if l.host { 1 } else { 2 }) };
        let rx = l.audio.as_mut().context("closed")?.rx.as_mut().context("playback disabled")?;
        let Some(first) = rx.render(clock(), samples) else {
            return Ok(0);
        };
        let stats = rx.stats;
        *s = AudioStamp {
            first,
            decoded: stats.decoded,
            concealed: stats.concealed,
            underruns: stats.underruns,
            late: stats.late,
        };
        Ok(1)
    })
}

#[test]
fn mute_discards_partial_and_queued_voice() -> Result<()> {
    let mut l = Live::new(false);
    l.audio = Some(Duplex::new(false)?);
    let pcm = [0.1; 1440];
    // A host without a virtual microphone never receives any voice.
    assert_eq!(unsafe { live_capture(&mut l, pcm.as_ptr(), 1440) }, 1);
    assert!(l.audio.as_ref().unwrap().outgoing.is_empty());
    l.negotiated.insert(Microphone);
    assert_eq!(unsafe { live_capture(&mut l, pcm.as_ptr(), 1440) }, 1);
    assert_eq!(l.audio.as_ref().unwrap().outgoing.len(), 1);
    assert_eq!(live_audio_route(&mut l, 0), 1);
    assert_eq!(unsafe { live_capture(&mut l, pcm.as_ptr(), 480) }, 1);
    assert!(l.audio.unwrap().outgoing.is_empty());
    Ok(())
}

#[test]
fn playback_does_not_replay_audio_after_mute_or_disconnect() -> Result<()> {
    let mut l = Live::new(false);
    l.audio = Some(Duplex::new(false)?);
    assert!(l.audio.as_ref().unwrap().rx.is_none());
    assert_eq!(live_audio_route(&mut l, 1), 1);
    let rx = l.audio.as_mut().unwrap().rx.as_mut().unwrap();
    rx.receive(1, 0, &[0xf8, 0xff, 0xfe]);
    assert_eq!(live_audio_route(&mut l, 0), 1);
    assert!(l.audio.as_ref().unwrap().rx.is_none());
    assert_eq!(live_audio_route(&mut l, 1), 1);
    let mut samples = [1.; BLOCK * 2];
    assert!(
        l.audio.as_mut().unwrap().rx.as_mut().unwrap().render(50_000_000, &mut samples).is_none()
    );
    assert_eq!(samples, [0.; BLOCK * 2]);
    super::live_close(&mut l);
    assert!(l.audio.is_none());
    Ok(())
}

// Feed the same stereo capture API as ScreenCaptureKit. A request to mute
// physical speakers must leave the independent viewer playback path intact.
#[test]
fn muted_host_still_streams_stereo_on_loopback() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?.to_string();
    let heard = AtomicBool::new(false);
    std::thread::scope(|scope| -> Result<()> {
        let server = scope.spawn(|| -> Result<()> {
            let mut host = Live::new(true);
            host.listener.set(listener);
            host.gate.ui.automatic = true;
            host.connect(&addr, "12345678", "", "", &mut crate::tests::settings(0, 0))?;
            assert_eq!(crate::game::live_speakers(&mut host, -1), 0);
            let tone: [f32; BLOCK * 2] =
                std::array::from_fn(|i| 0.2 * ((i / 2) as f32 * std::f32::consts::PI / 60.).sin());
            let start = Instant::now();
            let mut next = start;
            while !heard.load(Ordering::Relaxed) {
                ensure!(start.elapsed() < Duration::from_secs(5), "no stereo received");
                if host.step()? > 0 && Instant::now() >= next {
                    assert_eq!(unsafe { live_capture(&mut host, tone.as_ptr(), BLOCK) }, 1);
                    // Sent already: a slow picture before the next step can't hold it.
                    assert!(host.audio.as_ref().unwrap().outgoing.is_empty());
                    next = Instant::now() + Duration::from_millis(10);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        });
        let mut viewer = Live::new(false);
        viewer.connect(&addr, "12345678", "", "", &mut crate::tests::settings(320, 240))?;
        assert_eq!(live_audio_route(&mut viewer, 1), 1);
        let mut pcm = [0.; BLOCK * 2];
        let mut stamp = AudioStamp { first: 0., decoded: 0, concealed: 0, underruns: 0, late: 0 };
        while !server.is_finished() {
            viewer.step()?;
            if unsafe { live_render(&mut viewer, pcm.as_mut_ptr(), &mut stamp) } == 1
                && (0..2).all(|ch| pcm[ch..].iter().step_by(2).any(|v| v.abs() > 0.05))
            {
                heard.store(true, Ordering::Relaxed);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        server.join().unwrap()
    })
}

// On a scripted clock: pictures take 45 ms and one every two seconds takes 150,
// then the host reads all the sound it missed in one go.
#[test]
fn sound_survives_a_busy_host() -> Result<()> {
    let (mut host, mut rx) = (Duplex::new(true)?, Playout::stereo(true)?);
    let tone: [f32; BLOCK * 2] =
        std::array::from_fn(|i| 0.2 * ((i / 2) as f32 * std::f32::consts::PI / 60.).sin());
    let mut pcm = [0.; BLOCK * 2];
    let (mut captured, mut packets, mut next) = (0, 0, 0);
    for t in 1..=20_000u64 {
        let now = t * 1_000_000;
        if t >= next {
            let missed = ((t - captured) / 10) as usize;
            captured += missed as u64 * 10;
            host.capture(now, &tone.repeat(missed))?;
            for (timestamp, data) in host.outgoing.drain(..) {
                rx.receive(now, timestamp, &data);
                packets += 1;
            }
            next = t + if t % 2000 < 45 { 150 } else { 45 };
        }
        if t % 10 == 0 {
            rx.render(now, &mut pcm);
        }
    }
    // Sixty milliseconds of room lost a twentieth of the packets here.
    assert!(packets >= 980, "{packets} packets of 1000");
    assert!(rx.stats.concealed <= 10, "{} filled in", rx.stats.concealed);
    Ok(())
}

#[test]
fn playback_opt_in_silence_and_restart() -> Result<()> {
    let mut host = Live::new(true);
    host.negotiated.insert(AudioRoute);
    host.audio = Some(Duplex::new(true)?);
    let signal = [0.1; 1920];
    let quiet = [0.; 1920];
    let a = host.audio.as_mut().unwrap();
    a.capture(1, &quiet)?;
    assert!(a.outgoing.is_empty());
    a.capture(20_000_000, &signal)?;
    a.previous = a.outgoing.front().cloned();
    assert!(a.previous.is_some());
    host.handle(Message::Listen(false))?;
    let a = host.audio.as_mut().unwrap();
    a.capture(40_000_000, &signal)?;
    assert!(a.previous.is_none() && a.outgoing.is_empty());
    assert!(a.rx.is_some());
    host.handle(Message::Listen(true))?;
    let a = host.audio.as_mut().unwrap();
    a.capture(60_000_000, &signal)?;
    assert_eq!(a.outgoing.pop_front().unwrap().0, 1920);
    a.start = false;
    a.capture(80_000_000, &quiet)?;
    assert_eq!(a.outgoing.pop_front().unwrap().0, 2880);
    a.capture(140_000_000, &quiet)?;
    assert!(a.outgoing.is_empty());
    a.capture(520_000_000, &signal)?;
    assert!(a.start);
    assert_eq!(a.outgoing.pop_front().unwrap().0, 24000);
    Ok(())
}

// Loopback: the host hears the viewer's tone while the microphone is on and
// silence once it goes off, and a host without a virtual device hears nothing.
// Paced by what was sent, not by the clock, so a busy computer can't fail it;
// voice_survives_a_busy_viewer covers how much of the voice arrives.
#[test]
fn voice_reaches_the_host_only_while_on() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use std::time::Duration;

    let tone = voice();
    for offered in [1, 0] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let off = AtomicBool::new(false);
        std::thread::scope(|scope| -> Result<()> {
            let server = scope.spawn(|| -> Result<(usize, usize)> {
                let mut host = Live::new(true);
                host.listener.set(listener);
                host.gate.ui.automatic = true;
                live_microphone(&mut host, offered);
                host.connect(&addr, "12345678", "", "", &mut crate::tests::settings(0, 0))?;
                ensure!(live_microphone(&mut host, -1) == offered);
                let mut stamp =
                    AudioStamp { first: 0., decoded: 0, concealed: 0, underruns: 0, late: 0 };
                let (mut pcm, mut due) = ([0.; BLOCK], Instant::now());
                // Then half a second of silence, within three seconds of going off.
                let (mut on, mut after, mut quiet) = (0, 0, 0);
                while quiet < 50 && after < 300 {
                    host.step()?;
                    if Instant::now() >= due {
                        due += Duration::from_millis(10);
                        unsafe { live_render(&mut host, pcm.as_mut_ptr(), &mut stamp) };
                        let loud = pcm.iter().any(|v| v.abs() > 0.1);
                        on += usize::from(loud);
                        if off.load(SeqCst) {
                            after += 1;
                            quiet = if loud { 0 } else { quiet + 1 };
                        }
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok((on, quiet))
            });
            let mut viewer = Live::new(false);
            viewer.connect(&addr, "12345678", "", "", &mut crate::tests::settings(320, 240))?;
            assert_eq!(live_microphone(&mut viewer, 1), offered); // a viewer can't claim one
            let (mut due, mut sent) = (Instant::now(), 0);
            while !server.is_finished() && viewer.step().is_ok() {
                // One second on, then off.
                if sent < 100 && Instant::now() >= due {
                    due += Duration::from_millis(10);
                    assert_eq!(unsafe { live_capture(&mut viewer, tone.as_ptr(), BLOCK) }, 1);
                    sent += 1;
                } else if sent == 100 {
                    viewer.speak(&[])?;
                    off.store(true, SeqCst);
                    sent += 1;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let (on, quiet) = server.join().unwrap()?;
            assert_eq!(on > 20, offered == 1, "{on} loud blocks of 100");
            assert_eq!(quiet, 50, "still sounding after off");
            Ok(())
        })?;
    }
    Ok(())
}

#[cfg(test)]
fn voice() -> [f32; BLOCK] {
    std::array::from_fn(|i| 0.2 * (i as f32 * std::f32::consts::PI / 60.).sin())
}

// On a scripted clock: the viewer's loop stops for 120 ms twice a second, then
// reads everything the microphone heard meanwhile in one go.
#[test]
fn voice_survives_a_busy_viewer() -> Result<()> {
    let (mut viewer, mut host) = (Duplex::new(false)?, Duplex::new(true)?);
    let rx = host.rx.as_mut().unwrap();
    let (tone, mut pcm) = (voice(), [0.; BLOCK]);
    let (mut captured, mut packets, mut loud) = (0, 0, 0);
    for t in 1..=10_000u64 {
        let now = t * 1_000_000;
        if t % 500 >= 120 {
            while captured + 10 <= t {
                captured += 10;
                viewer.capture(now, &tone)?;
            }
            for (timestamp, data) in viewer.outgoing.drain(..) {
                rx.receive(now, timestamp, &data);
                packets += 1;
            }
        }
        if t % 10 == 0 {
            rx.render(now, &mut pcm);
            loud += usize::from(pcm.iter().any(|v| v.abs() > 0.1));
        }
    }
    // Each pause costs at most the half packet it cut. Sixty milliseconds of
    // room lost an eighth of the packets here and a tenth of the sound.
    assert!(packets >= 480, "{packets} packets of 500");
    assert!(loud >= 970, "{loud} loud blocks of 1000");
    Ok(())
}

// Loopback: a host that says when an app listens. Nothing of the voice leaves
// the viewer before that or after it, though the viewer never stops speaking,
// and a host gone silent counts as nobody listening.
#[test]
fn voice_leaves_only_while_an_app_listens() -> Result<()> {
    use std::sync::atomic::{AtomicI32, Ordering::SeqCst};
    let tone = voice();
    for ability in [2, 1] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let app = AtomicI32::new(0);
        std::thread::scope(|scope| -> Result<()> {
            let server = scope.spawn(|| -> Result<()> {
                let mut host = Live::new(true);
                host.listener.set(listener);
                host.gate.ui.automatic = true;
                live_microphone(&mut host, ability);
                host.connect(&addr, "12345678", "", "", &mut crate::tests::settings(0, 0))?;
                while app.load(SeqCst) >= 0 {
                    host.step()?;
                    let said = live_mic_use(&mut host, app.load(SeqCst).max(0));
                    ensure!((said >= 0) == (ability == 2));
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Ok(())
            });
            let mut viewer = Live::new(false);
            viewer.connect(&addr, "12345678", "", "", &mut crate::tests::settings(320, 240))?;
            // Speak for up to `ms`, or until `wanted` is what the host says.
            // How many packets left meanwhile.
            let run = |viewer: &mut Live, ms: u64, wanted: i32| -> Result<usize> {
                let (end, mut sent) = (clock() + ms * 1_000_000, 0);
                while clock() < end && live_mic_use(viewer, -1) != wanted {
                    assert_eq!(unsafe { live_capture(viewer, tone.as_ptr(), BLOCK) }, 1);
                    sent += viewer.audio.as_ref().unwrap().outgoing.len();
                    viewer.step()?;
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Ok(sent)
            };
            const NEVER: i32 = 9;
            if ability == 1 {
                assert_eq!(live_mic_use(&mut viewer, -1), -1);
                assert!(run(&mut viewer, 200, NEVER)? > 0); // as before
            } else {
                assert_eq!(live_mic_use(&mut viewer, 1), 0); // a viewer can't say so
                assert_eq!(live_mic_wanted(&mut viewer), 0);
                assert_eq!(run(&mut viewer, 300, NEVER)?, 0);
                for _ in 0..2 {
                    app.store(1, SeqCst);
                    assert_eq!(run(&mut viewer, 5000, 1)?, 0);
                    assert_eq!(live_mic_use(&mut viewer, -1), 1);
                    assert!(run(&mut viewer, 200, NEVER)? > 0);
                    app.store(0, SeqCst);
                    run(&mut viewer, 5000, 0)?;
                    assert_eq!(live_mic_use(&mut viewer, -1), 0);
                    assert!(viewer.audio.as_ref().unwrap().outgoing.is_empty());
                    assert_eq!(run(&mut viewer, 200, NEVER)?, 0);
                }
                // Still listening, as far as anyone said, but the host is silent.
                app.store(1, SeqCst);
                run(&mut viewer, 5000, 1)?;
                viewer.last_control = clock() - LISTENING_NS;
                assert_eq!(live_mic_use(&mut viewer, -1), 0);
                viewer.audio.as_mut().unwrap().transmit(true);
                assert_eq!(unsafe { live_capture(&mut viewer, tone.as_ptr(), BLOCK) }, 1);
                assert_eq!(unsafe { live_capture(&mut viewer, tone.as_ptr(), BLOCK) }, 1);
                assert!(viewer.audio.as_ref().unwrap().outgoing.is_empty());
            }
            app.store(-1, SeqCst);
            while !server.is_finished() && viewer.step().is_ok() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            server.join().unwrap()
        })?;
    }
    Ok(())
}

// The host learns of the viewer's switch and forgets it with the session. The
// switch alone sends no voice: that still waits for an app that listens.
#[test]
fn a_host_knows_the_microphone_switch() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use std::time::Duration;
    let tone = voice();
    for offered in [2, 0] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let [wanted, done, ready] = [const { AtomicBool::new(false) }; 3];
        std::thread::scope(|scope| -> Result<()> {
            let server = scope.spawn(|| -> Result<()> {
                let mut host = Live::new(true);
                host.listener.set(listener);
                host.gate.ui.automatic = true;
                live_microphone(&mut host, offered);
                host.connect(&addr, "12345678", "", "", &mut crate::tests::settings(0, 0))?;
                ensure!(live_mic_wanted(&mut host) == 0);
                ready.store(true, SeqCst);
                while !done.load(SeqCst) {
                    host.step()?;
                    live_mic_use(&mut host, 0);
                    wanted.store(live_mic_wanted(&mut host) == 1, SeqCst);
                    std::thread::sleep(Duration::from_millis(1));
                }
                // Left on: the session's end alone must clear it.
                ensure!(live_mic_wanted(&mut host) == i32::from(offered == 2));
                super::live_close(&mut host);
                ensure!(live_mic_wanted(&mut host) == 0);
                Ok(())
            });
            let mut viewer = Live::new(false);
            viewer.connect(&addr, "12345678", "", "", &mut crate::tests::settings(320, 240))?;
            // The viewer can be through before the host has looked.
            while !ready.load(SeqCst) && !server.is_finished() {
                viewer.step()?;
                std::thread::sleep(Duration::from_millis(1));
            }
            let mut run = |on: i32, ms: u64| -> Result<()> {
                let end = clock() + ms * 1_000_000;
                while clock() < end && (offered == 0 || wanted.load(SeqCst) != (on == 1)) {
                    live_microphone(&mut viewer, on);
                    assert_eq!(unsafe { live_capture(&mut viewer, tone.as_ptr(), BLOCK) }, 1);
                    ensure!(viewer.audio.as_ref().unwrap().outgoing.is_empty(), "voice nobody listens to");
                    viewer.step()?;
                    std::thread::sleep(Duration::from_millis(1));
                }
                ensure!(wanted.load(SeqCst) == (on == 1 && offered == 2), "the host heard {on} wrong");
                Ok(())
            };
            let result = (|| {
                for on in [1, 0, 1] {
                    run(on, if offered == 0 { 200 } else { 5000 })?;
                }
                Ok(())
            })();
            done.store(true, SeqCst);
            server.join().unwrap()?;
            result
        })?;
    }
    Ok(())
}
