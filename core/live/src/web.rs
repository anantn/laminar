//! The viewer as a WebAssembly module. The page (clients/web) owns the
//! connection, the hardware decoder, the display and the sound. It moves
//! messages through one input buffer and one output buffer. This file is only
//! the seam: pairing, repair, picture rules and input are the shared code.
use super::*;
use clip::{
    Clip,
    page::{Page, Say},
};
use laminar_laminar::{Movie, VideoDecoder};
use std::{cell::RefCell, rc::Rc};

mod history;
mod pads;
mod touch;

/// Coded pictures on their way to the page's decoder, which draws them into
/// one persistent full-size plane exactly as the Windows viewer does.
struct Plane {
    units: Rc<RefCell<VecDeque<Vec<u8>>>>,
    av1: bool,
}
impl VideoDecoder for Plane {
    fn av1(&self) -> bool {
        self.av1
    }
    fn gpu(&self) -> bool {
        true
    }
    fn decode(&mut self, _: usize, _: usize, _: &[u8], _: &mut [u8]) -> bool {
        false
    }
    /// Nine words (coded size, destination, map bytes, patches, unit bytes),
    /// then the tile map, each patch as four words and BGRA, and the unit.
    fn movie(&mut self, f: Movie<'_>) -> bool {
        let mut b = Vec::with_capacity(f.unit.len() + 512);
        let head = f.coded.iter().chain(&f.destination).copied();
        let sizes = [f.selected.len(), f.patches.len(), f.unit.len()];
        for n in head.chain(sizes) {
            b.extend((n as u32).to_le_bytes());
        }
        b.extend(f.selected);
        for (r, pixels) in f.patches {
            for n in [r.x, r.y, r.w, r.h] {
                b.extend((n as u32).to_le_bytes());
            }
            b.extend(pixels.iter());
        }
        b.extend(f.unit);
        self.units.borrow_mut().push_back(b);
        true
    }
}

pub struct Web {
    live: Live,
    /// Whether this browser decodes HEVC.
    hevc: bool,
    settings: Box<Settings>,
    dial: Option<pair::Dial>,
    units: Rc<RefCell<VecDeque<Vec<u8>>>>,
    outbound: VecDeque<(bool, Vec<u8>)>,
    input: Vec<u8>,
    output: Vec<u8>,
    base: Vec<u8>,
    video: Vec<u8>,
    sample: Sample,
    confirmed: bool,
    presented: u64,
    pads: [game::Pad; 4],
    touch: crate::touch::Touch,
    page: Page,
    // In the screen's own pixels.
    window: [f32; 2],
    placed: [f32; 8],
}

impl Web {
    fn run(&mut self, f: impl FnOnce(&mut Self) -> Result<i32>) -> i32 {
        f(self).unwrap_or_else(|e| {
            self.output = texts::said(&format!("{e:#}")).into_bytes();
            -1
        })
    }
    fn answer(&mut self, record: Vec<u8>) -> Result<i32> {
        let mut dial = self.dial.take().context("no exchange")?;
        let (remote, saved) = match dial.answer(record)? {
            pair::Answer::Open(remote, saved) => (remote, saved),
            pair::Answer::Again(saved) => {
                self.output = saved;
                return Ok(0);
            }
        };
        let live = &mut self.live;
        let caps = offers(live, self.hevc);
        live.configure(&mut self.settings, 0, caps, &remote)?;
        live.audio = Some(sound::Duplex::new(false)?);
        live.link = Some(Pair {
            peer: Default::default(),
            media: Default::default(),
            strict: false,
            viewer: 0,
            saved,
            pairing: dial.pairing,
            local_session: 0,
        });
        live.consent = clock();
        let n = live.w as usize * live.h as usize * 4;
        (self.base, self.video) = (vec![0; n], vec![0; n]);
        live.rx.keep_base();
        self.output = remote.sdp.into_bytes();
        Ok(1)
    }
    // Upload only what changed: an echoed key is one or two tiles.
    fn changes(&mut self) {
        self.output.clear();
        let mut run: Option<[usize; 4]> = None;
        for (x, y, w, h) in self.live.rx.take_changed() {
            match &mut run {
                Some(r) if r[1] == y && r[0] + r[2] == x => r[2] += w,
                _ => {
                    self.output.extend(run.into_iter().flatten().flat_map(|n| (n as u32).to_le_bytes()));
                    run = Some([x, y, w, h]);
                }
            }
        }
        self.output.extend(run.into_iter().flatten().flat_map(|n| (n as u32).to_le_bytes()));
    }
}

fn offers(live: &Live, hevc: bool) -> caps::Caps {
    let mut caps = live.capabilities(true, live.decoder.as_ref().is_some_and(|d| d.av1()));
    if !hevc {
        caps.insert(caps::Capability::H264);
    }
    caps
}
/// `screen`: 0 a separate display of this size, 1 the host's own, 2 only this one.
#[unsafe(no_mangle)]
extern "C" fn web_new(
    width: u32,
    height: u32,
    scale: u32,
    screen: u32,
    av1: bool,
    host_speakers: bool,
    max_bps: u32,
    hevc: bool,
) -> *mut Web {
    std::panic::set_hook(Box::new(|info| eprintln!("{info}")));
    let units = Rc::new(RefCell::new(VecDeque::new()));
    let mut live = Live::new(false);
    live.decoder = Some(Box::new(Plane { units: units.clone(), av1 }));
    live.reports.desktop = true;
    live.adapter.poll = Some(pads::poll);
    live.host_speakers = host_speakers;
    live.max_bps = max_bps;
    let page = Page::new(Clip::default());
    live.clip = Some(page.clip.clone());
    let settings = Box::new(Settings {
        width,
        height,
        scale,
        relay: 0,
        mirror: 0,
        saved: [0; 8192],
        length: 0,
        pc_screen: screen,
        phone_session: 0,
    });
    Box::into_raw(Box::new(Web {
        live,
        settings,
        dial: None,
        units,
        outbound: VecDeque::new(),
        input: vec![],
        output: vec![],
        base: vec![],
        video: vec![],
        sample: Sample::default(),
        confirmed: false,
        presented: 0,
        pads: std::array::from_fn(|i| game::Pad { index: i as u8, ..Default::default() }),
        touch: Default::default(),
        page,
        window: [1.; 2],
        placed: [0.; 8],
        hevc,
    }))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn web_free(w: *mut Web) {
    unsafe { drop(Box::from_raw(w)) }
}
/// Room for the next call's input.
#[unsafe(no_mangle)]
extern "C" fn web_input_buffer(w: &mut Web, n: usize) -> *mut u8 {
    w.input.clear();
    w.input.resize(n, 0);
    w.input.as_mut_ptr()
}
/// Input: the id of the host's monitor to show with screen 1, before web_start.
#[unsafe(no_mangle)]
extern "C" fn web_monitor(w: &mut Web) -> i32 {
    w.run(|w| {
        w.live.monitor = std::str::from_utf8(&w.input)?.into();
        Ok(1)
    })
}
/// The last call's output, or its error text after -1.
#[unsafe(no_mangle)]
extern "C" fn web_output(w: &Web) -> *const u8 {
    w.output.as_ptr()
}
#[unsafe(no_mangle)]
extern "C" fn web_output_length(w: &Web) -> usize {
    w.output.len()
}

// Signalling. Each step takes the host's last message and returns the next.
/// Input: saved credentials, then the code. `person`: someone asked for this
/// connection, so it may take over from another device.
#[unsafe(no_mangle)]
extern "C" fn web_start(w: &mut Web, saved: usize, person: bool) -> i32 {
    w.run(|w| {
        let (saved, code) = w.input.split_at_checked(saved).context("input")?;
        let (dial, first) = pair::Dial::start(saved, std::str::from_utf8(code)?, person)?;
        w.dial = Some(dial);
        w.live.takeover = person;
        w.output = first;
        Ok(1)
    })
}
/// Input: saved credentials. Asks for the monitor of web_monitor beside the session of
/// this browser's other window: then web_offer without an SDP, and web_port.
#[unsafe(no_mangle)]
extern "C" fn web_beside(w: &mut Web) -> i32 {
    w.run(|w| {
        let (dial, first) = pair::Dial::beside(&w.input)?;
        w.dial = Some(dial);
        w.output = first;
        Ok(1)
    })
}
/// Input: the host's sealed answer. Returns the port where that monitor waits.
#[unsafe(no_mangle)]
extern "C" fn web_port(w: &mut Web) -> i32 {
    w.run(|w| {
        let record = std::mem::take(&mut w.input);
        Ok(w.dial.take().context("no exchange")?.port(record)?.into())
    })
}
/// After a first message with a four-digit code: `said` is the host's first
/// byte. 1 if it asks for the code now, else a reason, and then
/// web_shows_its_own says if it is too old to and shows a code itself.
#[unsafe(no_mangle)]
extern "C" fn web_asked(w: &mut Web, said: u32) -> i32 {
    w.run(|_| pair::Dial::asked(said as u8).map(|()| 1))
}
/// The last error was that the host is too old for the page's own code.
#[unsafe(no_mangle)]
extern "C" fn web_shows_its_own(w: &Web) -> bool {
    w.output == pair::ASK_OLD.as_bytes()
}
/// Input: the host's 33 bytes, then the page's SDP offer. Returns the offer
/// record.
#[unsafe(no_mangle)]
extern "C" fn web_offer(w: &mut Web) -> i32 {
    w.run(|w| {
        let (msg, sdp) = w.input.split_at_checked(33).context("pairing EOF")?;
        let live = &w.live;
        let hello = if sdp.is_empty() {
            pair::Hello { revision: pair::Hello::REVISION, asks: true, beside: live.monitor.clone(), ..Default::default() }
        } else {
            let mut hello = live.hello(&w.settings, 1, offers(live, w.hevc))?;
            hello.computer = pair::PAGE.into();
            hello.sdp = std::str::from_utf8(sdp)?.to_owned();
            hello
        };
        w.output = w.dial.as_mut().context("no exchange")?.offer(msg, &hello)?;
        Ok(1)
    })
}
/// Input: the host's sealed answer. Returns its SDP, or 0 and credentials to
/// save and dial again with at once.
#[unsafe(no_mangle)]
extern "C" fn web_answer(w: &mut Web) -> i32 {
    w.run(|w| {
        let record = std::mem::take(&mut w.input);
        w.answer(record)
    })
}
/// The connection and both channels are open.
#[unsafe(no_mangle)]
extern "C" fn web_open(w: &mut Web) -> i32 {
    w.run(|w| {
        let link = w.live.link.as_mut().context("closed")?;
        link.peer.open();
        if link.pairing {
            w.live.control(Message::Paired)?;
        }
        w.live.audio_route(true)?;
        Ok(1)
    })
}
/// Returns the credentials once, when the host confirmed a new pairing.
#[unsafe(no_mangle)]
extern "C" fn web_credentials(w: &mut Web) -> i32 {
    w.run(|w| {
        let link = w.live.link.as_ref().context("closed")?;
        if w.confirmed || !link.pairing || !w.live.timing.paired {
            return Ok(0);
        }
        w.confirmed = true;
        w.output = link.saved.clone();
        Ok(1)
    })
}

/// Whether the last error was someone's choice, so the page must not dial
/// again by itself.
#[unsafe(no_mangle)]
extern "C" fn web_final(w: &Web) -> bool {
    matches!(
        std::str::from_utf8(&w.output),
        Ok(TAKEN_OVER | DISCONNECTED | REMOVED | FORGOTTEN | crate::NO_FURTHER)
    )
}

/// Input: one message, handled by the next step. `sequence` is the packet's
/// RTP number for pictures.
#[unsafe(no_mangle)]
extern "C" fn web_receive(w: &mut Web, reliable: bool, sequence: u32) -> i32 {
    w.run(|w| {
        let data = std::mem::take(&mut w.input);
        let peer = &mut w.live.link.as_mut().context("closed")?.peer;
        peer.arrived(reliable, sequence as u16, data);
        Ok(1)
    })
}
#[unsafe(no_mangle)]
extern "C" fn web_step(w: &mut Web, buffered: usize) -> i32 {
    w.run(|w| {
        w.live.link.as_mut().context("closed")?.peer.buffered = buffered;
        let r = w.live.step();
        if let Err(e) = &r {
            w.live.frames.ended(clock(), e);
        }
        r
    })
}
/// The next message to send: 0 none, 1 unreliable, 2 reliable.
#[unsafe(no_mangle)]
extern "C" fn web_send(w: &mut Web) -> i32 {
    if let Some(link) = &mut w.live.link {
        w.outbound.extend(link.peer.outbound.drain(..));
    }
    let Some((reliable, data)) = w.outbound.pop_front() else { return 0 };
    w.output = data;
    1 + i32::from(reliable)
}
/// Keep this session's numbers in /logs, unless they are switched off. Input:
/// what the page runs in, as `os=Chrome_143_on_macOS,cores=8`.
#[unsafe(no_mangle)]
extern "C" fn web_log(w: &mut Web) -> i32 {
    w.run(|w| {
        let about = std::str::from_utf8(&w.input)?;
        ensure!(about.len() <= 200 && !about.contains(char::is_whitespace), "about");
        let _ = seconds::MACHINE.set(about.into());
        let id = w.live.reports.host_id;
        w.live.log_frames(std::path::Path::new(history::DIR), id);
        Ok(1)
    })
}
/// The display has the picture of the last `web_frame`.
#[unsafe(no_mangle)]
extern "C" fn web_shown(w: &mut Web) {
    w.live.frames.shown(w.sample.generation, clock(), 0);
}
/// The session is over, so finish its log. `why`: 1 the host went quiet, 2 it
/// closed the connection, 0 someone here ended it or the log knows.
#[unsafe(no_mangle)]
extern "C" fn web_ended(w: &mut Web, why: i32) {
    if why > 0 {
        let why = if why == 1 { "UDP consent expired" } else { "peer ended session" };
        w.live.frames.ended(clock(), &anyhow::anyhow!(why));
    }
    w.live.frames = Default::default();
}

/// Milliseconds until the session has something to do without new input.
#[unsafe(no_mangle)]
extern "C" fn web_wait(w: &Web) -> f64 {
    let t = clock();
    let next = w.live.rx.next_wakeup(&mut Costs::default());
    let playing = w.pads.iter().any(|p| p.caps != 0);
    let soon = playing || w.live.timing.moves.active() || w.live.pipe.busy();
    let next = if soon { next.min(t + 4_000_000) } else { next };
    next.saturating_sub(t).min(50_000_000) as f64 / 1e6
}

/// The next picture for the decoder, as laid out in `Plane::movie`.
#[unsafe(no_mangle)]
extern "C" fn web_unit(w: &mut Web) -> i32 {
    let Some(unit) = w.units.borrow_mut().pop_front() else { return 0 };
    w.output = unit;
    1
}
/// Call only when every unit so far is decoded: the engine then holds back the
/// next picture, and the exact pixels returned here belong to this one.
/// Returns the changed rectangles as four words each.
#[unsafe(no_mangle)]
extern "C" fn web_frame(w: &mut Web) -> i32 {
    w.run(|w| {
        if w.live.layers(&mut w.base, &mut w.video, &mut w.sample)? == 0 {
            return Ok(0);
        }
        w.presented += 1;
        w.changes();
        Ok(1)
    })
}
#[unsafe(no_mangle)]
extern "C" fn web_base(w: &Web) -> *const u8 {
    w.base.as_ptr()
}
#[unsafe(no_mangle)]
extern "C" fn web_width(w: &Web) -> u32 {
    w.live.w
}
#[unsafe(no_mangle)]
extern "C" fn web_height(w: &Web) -> u32 {
    w.live.h
}

/// Same kinds as `Action`. A physical key carries the character it typed in
/// `x`, for hosts that take characters instead. Ignored until the host allows
/// control.
#[unsafe(no_mangle)]
extern "C" fn web_input(
    w: &mut Web,
    mut kind: i32,
    mut x: i32,
    y: i32,
    phase: i32,
    momentum: i32,
    mut key: u32,
    modifiers: u32,
) -> i32 {
    w.run(|w| {
        if !w.live.timing.controlling {
            return Ok(0);
        }
        if matches!(kind, 11 | 12) {
            let character = std::mem::take(&mut x) as u32;
            if !w.live.negotiated.has(PhysicalKeys) {
                (kind, key) = match (kind, key) {
                    (12, _) => return Ok(0),
                    (_, 40 | 88) => (4, 13),
                    (_, 41) => (4, 27),
                    (_, 42) => (4, 8),
                    (_, 43) => (4, 9),
                    _ if character != 0 => (4, character),
                    _ => match input::special_key(key as u16) {
                        Some(k) => (9, k.into()),
                        None => return Ok(0),
                    },
                };
            }
        }
        let (key, modifiers) = (key as u16, modifiers as u16);
        let a = Action { kind, x, y, phase, momentum, key, modifiers, input_seq: 0 };
        w.touch.send(&mut w.live, a)?;
        Ok(1)
    })
}
/// A key drawn on the page (USB usage) goes down or up, with the modifiers
/// latched for it: `Holds::lend`. All go up when the page lets go of them.
#[unsafe(no_mangle)]
extern "C" fn web_lend(w: &mut Web, usage: u32, down: bool, modifiers: u32) -> i32 {
    w.run(|w| {
        if !w.live.timing.controlling || !w.live.negotiated.has(PhysicalKeys) {
            return Ok(0);
        }
        w.touch.lend(&mut w.live, usage as u16, down, modifiers as u16).map(|()| 1)
    })
}
/// Whether the host's sound is played here.
#[unsafe(no_mangle)]
extern "C" fn web_listen(w: &mut Web, on: bool) -> i32 {
    w.run(|w| w.live.audio_route(on).map(|()| 1))
}
/// 1 begins dictation, 0 settles the last words: docs/dictation.md.
#[unsafe(no_mangle)]
extern "C" fn web_dictate(w: &mut Web, on: bool) -> i32 {
    w.run(|w| w.live.dictate(on).map(i32::from))
}
/// As `live_mic_use(-1)`: 1 while an app there listens to the microphone, 0
/// while none does, -1 for a host that can't tell. `on` is the person's switch.
#[unsafe(no_mangle)]
extern "C" fn web_mic_use(w: &mut Web, on: bool) -> i32 {
    sound::live_microphone(&mut w.live, on.into());
    sound::live_mic_use(&mut w.live, -1)
}
/// Input: 20 ms of speech in Opus. The host's own microphone never gets it.
#[unsafe(no_mangle)]
extern "C" fn web_say(w: &mut Web, voiced: bool) -> i32 {
    let packet = std::mem::take(&mut w.input);
    w.run(|w| w.live.say_packet(voiced, packet).map(|()| 1))
}
/// As `live_heard`.
#[unsafe(no_mangle)]
extern "C" fn web_heard(w: &mut Web) -> i32 {
    let Some((state, text)) = w.live.heard_words() else { return 0 };
    w.output = text.into_bytes();
    if state == dictate::OFF { 3 } else { state.into() }
}
/// Six words (size, hot spot, desktop size) and BGRA pixels.
#[unsafe(no_mangle)]
extern "C" fn web_cursor(w: &mut Web) -> i32 {
    let Some((s, pixels)) = w.live.timing.sprite.take() else { return 0 };
    w.output.clear();
    for n in [s.width, s.height, s.hot_x, s.hot_y, s.desktop_w, s.desktop_h] {
        w.output.extend(n.to_le_bytes());
    }
    w.output.extend(pixels);
    1
}
/// Session state as JSON, for the page's status line and the tests.
#[unsafe(no_mangle)]
extern "C" fn web_status(w: &mut Web) -> i32 {
    w.run(|w| {
        let (l, s) = (&w.live, &w.sample);
        let t = &l.timing;
        let (now, rtt) = (clock() as f64 / 1e9, t.rtt as f64 / 1e6);
        let health = 2 - u8::from(l.frames.felt.rough(clock()));
        let age = (clock() as i128 + i128::from(t.offset) - i128::from(s.capture)) as f64 / 1e6;
        w.output = serde_json::to_vec(&serde_json::json!({
            "computer": l.computer.to_str()?,
            "windows": l.remote_windows, "mac": l.remote_mac,
            "width": l.w, "height": l.h,
            "controlling": t.controlling, "locked": t.locked, "asking": t.locked && t.asking,
            "rtt": rtt, "loss": t.loss, "health": health,
            // More's Screen choices, and the ids behind those from 16 up.
            "screens": crate::monitors::choices(l.screens, &l.monitors, l.computer.to_str()?),
            "monitors": l.monitors.iter().map(|m| &m.id).collect::<Vec<_>>(),
            // Those that a window of their own can show beside this one.
            "further": l.further.iter().map(|m| (&m.id, &m.name)).collect::<Vec<_>>(),
            "pointer": t.pointer,
            "mic": l.negotiated.has(Microphone), "dictation": l.negotiated.has(HostDictation),
            "takesCopies": l.takes_copies(),
            "generation": l.rx.generation(), "presented": w.presented,
            "scene": s.scene, "age": age,
            "copying": w.page.clip.copying(l.computer.to_str()?),
            "waiting": w.page.clip.waiting().map(|t| (t.id, t.says(&l.computer.to_string_lossy()))),
        }))?;
        Ok(1)
    })
}

// The clipboard and files: docs/clipboard.md.
/// What the page is to do for it next, with `web_output`: 0 nothing, 1 copy
/// this text, 2 copy this PNG, 3 read a part of the files it offered (JSON),
/// 4 save a file of this name, 5 its next part, 6 that was all, with
/// pairs of words: a place in it, and what belongs there, 7 it failed.
#[unsafe(no_mangle)]
extern "C" fn web_clip(w: &mut Web) -> i32 {
    let (kind, output) = match w.page.next() {
        None => return 0,
        Some(Say::Text(text)) => (1, text.into_bytes()),
        Some(Say::Image(png)) => (2, png),
        Some(Say::Read(ask)) => (3, serde_json::to_vec(&ask).unwrap_or_default()),
        Some(Say::Save(name)) => (4, name.into_bytes()),
        Some(Say::Part(part)) => (5, part),
        Some(Say::Saved(sums)) => {
            let words = sums.into_iter().flat_map(|(at, sum)| [at, sum]);
            (6, words.flat_map(u32::to_le_bytes).collect())
        }
        Some(Say::Failed(why)) => (7, why.into_bytes()),
    };
    w.output = output;
    kind
}
/// Input: 1 text, 2 a PNG or 3 the list of files, for the host's clipboard. With
/// `paste` the host also pastes it. Returns the offer's number, or 0.
#[unsafe(no_mangle)]
extern "C" fn web_copied(w: &mut Web, kind: i32, paste: bool) -> u32 {
    let input = std::mem::take(&mut w.input);
    let mut c = clip::Copied::default();
    match kind {
        1 => c.text = String::from_utf8(input).ok(),
        2 => c.image = Some(input),
        _ => {
            let list = serde_json::from_slice(&input).unwrap_or_default();
            return w.page.clip.page_files(list, paste).unwrap_or(0);
        }
    }
    if paste {
        w.page.clip.paste(c);
    } else {
        w.page.clip.copied(c);
    }
    0
}
/// Input: what the page read, unless it couldn't.
#[unsafe(no_mangle)]
extern "C" fn web_read(w: &mut Web, mark: u32, ok: bool) {
    w.page.clip.answer(mark, ok.then_some(&w.input));
}
/// Save the files of this offer, whose number `web_status` gives.
#[unsafe(no_mangle)]
extern "C" fn web_save(w: &mut Web, id: u32) -> i32 {
    w.run(|w| w.page.save(id).map(|()| 1))
}
#[unsafe(no_mangle)]
extern "C" fn web_cancel(w: &mut Web) {
    w.page.clip.cancel();
}
/// `resizing`: the page dials again at once with another size, so a host that
/// can keeps the display for it.
#[unsafe(no_mangle)]
extern "C" fn web_close(w: &mut Web, resizing: bool) {
    let _ = w.live.dictate(false); // the last word's sound goes ahead of Leave
    let resizing = resizing && live_reconfigure(&mut w.live) != 0;
    let _ = w.live.control(if resizing { Message::Reconfigure } else { Message::Leave });
    // Gone before live_close, which would wait for the host's answer.
    if let Some(mut link) = w.live.link.take() {
        w.outbound.extend(link.peer.outbound.drain(..));
    }
    live_close(&mut w.live);
}
