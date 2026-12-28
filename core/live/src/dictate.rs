//! Dictation recognized on the host. The viewer sends speech on the control
//! channel, so nothing is lost and it keeps its place among keys and clicks.
//! The host's recognizer (`live_speech`, `live_words`) turns it into text, and
//! this file decides when each word and each held key is typed.
use super::*;
use audio::{Capture, Ear, Format, HEARD};
use recognize::Recognizer;

const MS: u64 = 1_000_000;
/// The longest a key or click waits for the words spoken before it.
const PATIENCE: u64 = 1500 * MS;
/// Sound without words before dictation stops, in 20 ms frames.
const SILENCE: usize = 1500;
/// Mean square of a quiet room, about -40 dBFS.
const QUIET: f32 = 1e-4;
/// Stands for a space only if the text before needs one. Never typed.
const SPACE: u16 = 0;
/// After End, what was just said gets this long to be recognized, and words
/// this long to be typed. Nobody watches any more, so it is short.
const LAST_WORDS: u64 = 300 * MS;
const LAST_TYPED: u64 = 1000 * MS;
/// Characters left of the caret that are remembered while someone dictates.
const KNOWN: usize = 200;
/// Input handed on at once. The host refuses a burst of 256.
const BURST: usize = 64;

pub(super) const OFF: u8 = 0;
pub(super) const PREPARING: u8 = 1;
pub(super) const LISTENING: u8 = 2;

const NOTHING_TYPED: &str = ". Nothing you said was typed"; // English
const TOO_SLOW: &str = crate::listed!("Dictation stopped: the computer can’t keep up");
const LOCKED: &str = crate::listed!("Can’t dictate while the computer is locked");
const NO_CONTROL: &str = crate::listed!("Can’t dictate without control of the computer");
const UNAVAILABLE: &str = crate::listed!("Dictation is no longer available on the computer");
pub(super) const START_FAILED: &str = crate::listed!("Couldn’t start dictation on the computer");
pub(super) const NO_RESPONSE: &str = crate::listed!("Dictation stopped: the computer didn’t respond");
pub(super) const FAILED: &str = crate::listed!("Dictation failed on the computer");
pub(super) const LOST_CONTROL: &str = crate::listed!("Dictation stopped: this device isn’t in control");

// Older computers send the previous English keys, sometimes with a second sentence.
// Only an OFF message carries a reason. Captions are the person's own words.
fn stop_reason(text: &str) -> String {
    let reason = text.strip_suffix(NOTHING_TYPED).unwrap_or(text);
    let key = match reason {
        "Dictation stopped: speech recognition can’t keep up" => TOO_SLOW, // English
        "Can’t dictate: the computer is locked" => LOCKED, // English
        "Can’t dictate: the computer isn’t allowing control" => NO_CONTROL, // English
        "Dictation was turned off on that computer" => UNAVAILABLE, // English
        "Dictation can’t start on this computer" => START_FAILED, // English
        "Dictation stopped: speech recognition isn’t answering" => NO_RESPONSE, // English
        "This computer can’t run speech recognition" => FAILED, // English
        "Dictation stopped: the computer isn’t allowing control" => LOST_CONTROL, // English
        other => other,
    };
    let mut shown = crate::texts::said(key);
    if reason != text {
        shown.push_str(NOTHING_TYPED);
    }
    shown
}

fn loud(pcm: &[f32]) -> bool {
    pcm.iter().map(|x| x * x).sum::<f32>() > QUIET * pcm.len() as f32
}

#[derive(Default)]
pub(super) struct Dictation {
    /// Host: a recognizer is ready to use. Set before each open.
    pub offered: bool,
    run: u32,
    voice: Option<Voice>,
    /// Viewer: when speech last sounded, so keys know whether to wait for it.
    voiced: u64,
    heard: Option<(u8, String)>,
    pub(super) desk: Desk,
    pub(super) recognizer: Option<Recognizer>,
}

impl Dictation {
    /// Looked up for each viewer, so turning it on needs no restart.
    pub(super) fn offers(&self) -> bool {
        self.offered || self.recognizer.as_ref().is_some_and(Recognizer::ready)
    }
    /// The session is over, or another begins: words, sound and the model go.
    /// Take numbers go on, so an answer that comes late belongs to no one.
    pub(super) fn reset(&mut self) {
        self.desk.lose_place();
        let mut recognizer = self.recognizer.take();
        if let Some(r) = &mut recognizer {
            r.end();
        }
        let events = self.desk.takes().filter(|t| !t.done).map(|t| Event::Drop(t.id)).collect();
        let ids = self.desk.ids;
        let desk = Desk { ids, dropped: ids, events, ..Default::default() };
        *self =
            Self { offered: self.offered, run: self.run, desk, recognizer, ..Default::default() };
    }
}

/// Viewer: speech on its way to the host.
struct Voice {
    encoder: Capture,
    queue: VecDeque<(bool, Vec<u8>)>,
}

/// One recognizer runs from one cut to the next. Finishing it settles its
/// words; asking a live one to settle early loses some.
struct Take {
    id: u32,
    words: VecDeque<u16>,
    done: bool,
    due: u64,
}
enum Slot {
    Take(Take),
    Input(Action),
}
enum Event {
    Open(u32),
    Sound(u32, Box<[f32; HEARD]>),
    Finish(u32),
    Drop(u32),
}

/// Host: what still has to be typed, in the order it happened. While dictating
/// the last slot is the open take, so it holds nothing up.
#[derive(Default)]
pub(super) struct Desk {
    on: bool,
    run: u32,
    ids: u32,
    /// Takes up to this one were dropped: their words must never be typed.
    dropped: u32,
    ear: Option<Ear>,
    line: VecDeque<Slot>,
    events: VecDeque<Event>,
    out: VecDeque<(u8, String)>,
    caption: String,
    // Frames of sound since the last words, and of voice among them.
    quiet: usize,
    loud: usize,
    voiced: u64,
    /// While the recognizer loads: whether the person has spoken yet.
    loading: Option<bool>,
    // The last cut brought no words: a fan, not a voice. Trust only captions.
    noise: bool,
    due: u64,
    /// The text left of the caret, as far back as that is certain. It may be
    /// something private, so it is kept only while someone dictates, never
    /// past a line break or a lock, and never logged.
    before: String,
    /// All that is known otherwise: words typed here need a space first.
    space: bool,
    /// The person deleted some of it, so what comes next goes on from there.
    cut: bool,
    /// Since when a physical Backspace is down.
    erasing: Option<u64>,
    // Physical modifiers the person holds, and those lifted to type words.
    held: u8,
    lifted: u8,
    pointer: Option<Action>,
    /// Since when words wait to hear whether the host is locked.
    unsure: Option<u64>,
}

impl Desk {
    fn start(&mut self, run: u32) -> Result<()> {
        if self.on {
            self.finish(clock());
        }
        self.ear = Some(Ear::new()?);
        (self.on, self.run) = (true, run);
        (self.quiet, self.loud, self.noise) = (0, 0, false);
        // Words from just before may still wait for the same recognizer.
        self.loading = Some(self.loading == Some(true));
        self.caption.clear();
        self.open();
        self.out.push_back((PREPARING, String::new()));
        Ok(())
    }
    fn open(&mut self) {
        self.ids += 1;
        let id = self.ids;
        self.events.push_back(Event::Open(id));
        self.line.push_back(Slot::Take(Take {
            id,
            words: VecDeque::new(),
            done: false,
            due: u64::MAX,
        }));
    }
    fn takes(&mut self) -> impl Iterator<Item = &mut Take> {
        self.line.iter_mut().filter_map(|s| if let Slot::Take(t) = s { Some(t) } else { None })
    }
    /// Settle everything said so far.
    fn finish(&mut self, now: u64) {
        let Some(take) = self.takes().last().filter(|t| t.due == u64::MAX) else { return };
        take.due = now + PATIENCE;
        let id = take.id;
        self.events.push_back(Event::Finish(id));
        self.caption.clear();
        self.loud = 0;
    }
    fn stop(&mut self, now: u64, why: &str) {
        if self.on {
            self.on = false;
            self.finish(now);
            self.out.push_back((OFF, why.into()));
        }
    }
    /// The person ended the session. True if there are words to type first.
    pub(super) fn leave(&mut self, now: u64) -> bool {
        self.stop(now, "");
        self.takes().for_each(|t| t.due = t.due.min(now + LAST_WORDS));
        self.typing()
    }
    fn typing(&mut self) -> bool {
        self.takes().next().is_some()
    }
    /// The host locked, or the recognizer failed: unsent words go nowhere.
    pub(super) fn cancel(&mut self, why: &str) {
        self.lose_place();
        self.dropped = self.ids;
        let open: Vec<_> = self.takes().filter(|t| !t.done).map(|t| t.id).collect();
        // The viewer said "Listening" all along, so say that it was for nothing.
        // Also when the person stopped before the recognizer was ready.
        let lost = self.loading.take() == Some(true);
        if !self.on && !lost && self.takes().next().is_none() {
            return;
        }
        let why = if self.on || lost || self.takes().any(|t| !t.words.is_empty()) { why } else { "" };
        self.events.retain(|e| !matches!(e, Event::Sound(..)));
        self.events.extend(open.into_iter().map(Event::Drop));
        self.line.retain(|s| matches!(s, Slot::Input(_)));
        // The person still holds what was lifted for the words.
        keys(11, self.lifted & self.held, &mut |a| self.line.push_front(Slot::Input(a)));
        (self.lifted, self.unsure) = (0, None);
        self.on = false;
        self.caption.clear();
        self.out.push_back((OFF, format!("{why}{}", if lost { NOTHING_TYPED } else { "" })));
    }
    fn hear(&mut self, now: u64, packets: &[u8]) {
        let mut rest = packets;
        while self.on
            && let Some((n, tail)) = rest.split_first_chunk::<2>()
            && let Some((packet, tail)) = tail.split_at_checked(u16::from_le_bytes(*n) as usize)
        {
            rest = tail;
            let Some(pcm) = self.ear.as_mut().and_then(|e| e.hear(packet)) else { continue };
            self.quiet += 1;
            if loud(&pcm) {
                self.loud += 1;
                self.voiced = now;
                self.loading = self.loading.map(|_| true);
            }
            self.events.push_back(Event::Sound(self.ids, Box::new(pcm)));
            if self.quiet > SILENCE {
                self.stop(now, crate::listed!("Dictation stopped after 30 seconds without words"));
            } else if self.events.len() > 2 * SILENCE {
                self.cancel(TOO_SLOW);
            }
        }
    }
    /// Words may still come for something the person just said.
    fn unsettled(&self, now: u64) -> bool {
        !self.caption.is_empty()
            || (!self.noise && self.loud >= 12 && now.saturating_sub(self.voiced) < 2000 * MS)
    }
    /// Every action the person makes passes here. True means it has to wait
    /// for words spoken before it.
    fn hold(&mut self, a: Action, now: u64) -> bool {
        let mut waiting = self.line.iter().filter_map(|s| match s {
            Slot::Input(a) => Some(a),
            Slot::Take(_) => None,
        });
        if matches!(a.kind, 1 | 8) {
            // The pointer never waits, except to keep the shape of a held drag.
            let held = waiting.by_ref().fold(0u16, |held, a| match a.kind {
                6 => held | 1 << a.key,
                7 => held & !(1 << a.key),
                _ => held,
            });
            if held == 0 {
                if a.kind == 8 {
                    self.pointer = Some(a);
                }
                return false;
            }
            if a.kind == 8
                && let Some(Slot::Input(old)) =
                    self.line.iter_mut().rfind(|s| matches!(s, Slot::Input(_)))
                && old.kind == 8
            {
                *old = a;
                return true;
            }
            self.wait(a);
            return true;
        }
        let behind = waiting.next().is_some();
        let follows = matches!(a.kind, 2 | 4 | 5 | 6 | 9 | 10 | 11);
        if !behind {
            if !follows {
                self.note(a, now);
                return false;
            }
            let pending = self.takes().any(|t| t.due != u64::MAX || !t.words.is_empty());
            if self.on && self.unsettled(now) {
                self.finish(now);
                self.open();
            } else if !pending {
                self.note(a, now);
                return false;
            }
        }
        // A click lands where the pointer was, not where it has gone since.
        if matches!(a.kind, 2 | 5 | 6)
            && let Some(p) = self.pointer
        {
            self.wait(Action { input_seq: 0, ..p });
        }
        self.wait(a);
        true
    }
    /// Behind what was said before it, ahead of whatever is said next.
    fn wait(&mut self, a: Action) {
        let open = matches!(self.line.back(), Some(Slot::Take(t)) if t.due == u64::MAX && t.words.is_empty());
        self.line.insert(self.line.len() - usize::from(open), Slot::Input(a));
        if self.line.len() > 512 {
            self.takes().filter(|t| t.due != u64::MAX).for_each(|t| t.due = 0);
        }
    }
    /// The text left of the caret after this input, when that is certain.
    fn note(&mut self, a: Action, now: u64) {
        if let (11 | 12, 224..=231) = (a.kind, a.key) {
            let bit = 1 << (a.key - 224);
            self.held = if a.kind == 11 { self.held | bit } else { self.held & !bit };
        }
        const BACKSPACE: u16 = 42;
        let plain = a.modifiers & 7 == 0;
        match a.kind {
            12 if a.key == BACKSPACE => {
                // Held long enough for the host to repeat it by itself.
                if self.erasing.take().is_some_and(|t| now.saturating_sub(t) > 200 * MS) {
                    self.lose_place();
                }
            }
            1 | 3 | 7 | 8 | 12 => {}
            4 if plain && a.key == 8 => self.erase(),
            11 if a.key == BACKSPACE && self.erasing.is_none() => {
                self.erasing = Some(now);
                self.erase();
            }
            4 if plain => self.typed(a.key),
            _ => self.lose_place(),
        }
    }
    /// This went in at the caret. A line break or a tab may go anywhere.
    fn typed(&mut self, key: u16) {
        let Some(c) = char::from_u32(key.into()).filter(|c| !c.is_control()) else {
            return self.lose_place();
        };
        self.space = wants_space(c);
        if !self.on && !self.typing() {
            return self.forget();
        }
        // Never more than this, so the text is never copied elsewhere.
        self.before.reserve_exact((KNOWN + 1) * 4 - self.before.len());
        self.before.push(c);
        if self.before.chars().count() > KNOWN {
            self.before.remove(0);
        }
    }
    /// Drop the text itself, and wipe it.
    fn forget(&mut self) {
        let mut old = std::mem::take(&mut self.before).into_bytes();
        old.clear();
        old.resize(old.capacity(), 0);
        std::hint::black_box(&old);
        self.cut = false;
    }
    pub(super) fn lose_place(&mut self) {
        self.forget();
        self.space = false;
    }
    /// One Delete. With Control, Option or Command held it takes a word or
    /// more. A line break, a tab or an accent of its own may not be all it takes.
    fn erase(&mut self) {
        const SHIFTS: u8 = 1 << 1 | 1 << 5;
        let gone = self.before.pop().filter(|c| (' '..'\u{250}').contains(c));
        if gone.is_none() || self.held & !SHIFTS != 0 || self.before.is_empty() {
            return self.lose_place();
        }
        self.cut = true;
        self.space = self.before.chars().next_back().is_some_and(wants_space);
    }
    /// The next words go on in a sentence the person just deleted from, so the
    /// capital their recognizer gave them is wrong.
    fn mid_sentence(&self) -> bool {
        let end = self.before.trim_end_matches(' ').chars().next_back();
        self.cut && end.is_some_and(|c| !c.is_control() && !".?!…:".contains(c))
    }
    fn words(&mut self, id: u32, kind: i32, text: &str, now: u64) {
        if id <= self.dropped || id > self.ids {
            return;
        }
        let known = self.takes().any(|t| t.id == id);
        let current = self.on && id == self.ids;
        match kind {
            0 => {
                self.loading = None; // also when the person has stopped by now
                if current {
                    self.out.push_back((LISTENING, self.caption.clone()));
                }
            }
            1 | 2 => {
                let text = clean(text);
                let any = text.contains(|c: char| c.is_alphanumeric());
                if any {
                    (self.quiet, self.loud, self.noise) = (0, 0, false);
                }
                if current {
                    let caption = if kind == 1 { text.as_str() } else { "" };
                    let tail = caption.chars().count().saturating_sub(200);
                    let caption: String = caption.chars().skip(tail).collect();
                    if caption != self.caption {
                        self.out.push_back((LISTENING, caption.clone()));
                        self.caption = caption;
                    }
                }
                if kind == 2 && any {
                    // Late words still belong to the person. Dropped takes don't.
                    if !known {
                        self.line.push_front(Slot::Take(Take {
                            id,
                            words: VecDeque::new(),
                            done: true,
                            due: now,
                        }));
                    }
                    if let Some(t) = self.takes().find(|t| t.id == id) {
                        // Whether a sentence needs a space first is known
                        // only when it is typed.
                        t.words.push_back(SPACE);
                        t.words.extend(text.encode_utf16());
                    }
                }
            }
            3 if known => {
                let mut empty = false;
                if let Some(t) = self.takes().find(|t| t.id == id) {
                    t.done = true;
                    empty = t.words.is_empty() && t.due != u64::MAX;
                }
                self.noise |= empty;
                if current {
                    self.stop(now, crate::listed!("Dictation stopped"));
                }
            }
            4 if known || self.loading == Some(true) => self.cancel(if text.is_empty() { crate::listed!("Dictation stopped") } else { text }),
            _ => {}
        }
    }
    /// What to type now, about 500 characters a second.
    fn next(&mut self, now: u64) -> Vec<Action> {
        let mut out = vec![];
        let mut emit = |a| out.push(a);
        for _ in 0..BURST {
            let mut small = self.mid_sentence();
            let Some(slot) = self.line.front_mut() else { break };
            match slot {
                Slot::Input(a) => {
                    let a = *a;
                    self.line.pop_front();
                    emit(a);
                    self.note(a, now);
                    // Put the pointer back where the person has moved it.
                    let more = self.line.iter().any(|s| matches!(s, Slot::Input(_)));
                    if !more
                        && matches!(a.kind, 2 | 5 | 7)
                        && let Some(p) = self.pointer
                    {
                        emit(Action { input_seq: 0, ..p });
                    }
                }
                Slot::Take(t) if t.words.is_empty() => {
                    if self.lifted & self.held != 0 {
                        keys(11, self.lifted & self.held, &mut emit);
                    }
                    self.lifted = 0;
                    if !t.done && now < t.due {
                        break;
                    }
                    self.line.pop_front();
                }
                Slot::Take(_) => {
                    if now < self.due || self.unsure.is_some() {
                        break;
                    }
                    self.due = now + 16 * MS;
                    // Words must never become a shortcut.
                    if self.held & !self.lifted != 0 {
                        keys(12, self.held & !self.lifted, &mut emit);
                        self.lifted |= self.held;
                    }
                    for _ in 0..8 {
                        let Some(Slot::Take(t)) = self.line.front_mut() else { break };
                        let Some(mut key) = t.words.pop_front() else { break };
                        if key == SPACE {
                            if small {
                                uncapital(&mut t.words);
                            }
                            let next = t.words.front().copied();
                            (small, self.cut) = (false, false);
                            if !self.space || unspaced(next) {
                                continue;
                            }
                            key = b' ' as u16;
                        }
                        emit(Action { kind: 4, key, ..Default::default() });
                        self.typed(key);
                    }
                }
            }
        }
        if !self.on && !self.typing() {
            self.forget();
        }
        out
    }
}

fn keys(kind: i32, bits: u8, emit: &mut impl FnMut(Action)) {
    for i in (0..8).filter(|i| bits & (1 << i) != 0) {
        emit(Action { kind, key: 224 + i, ..Default::default() });
    }
}
/// Text only: a spoken line break must not press Return in a chat box.
fn clean(text: &str) -> String {
    text.split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
/// The first word without its capital, unless it is one that keeps it: "I",
/// "I'm", "NASA". A name can't be told from any other word here.
fn uncapital(words: &mut VecDeque<u16>) {
    let first: Vec<u16> =
        words.iter().copied().take_while(|&c| c != SPACE && c != b' ' as u16).collect();
    let Ok(word) = String::from_utf16(&first) else { return };
    let mut rest = word.chars();
    let Some(capital) = rest.next().filter(|c| c.is_uppercase()) else { return };
    let mine = capital == 'I' && rest.clone().next().is_none_or(|c| !c.is_alphabetic());
    let mut small = capital.to_lowercase();
    if let (false, false, Some(c), None) =
        (mine, rest.any(char::is_uppercase), small.next(), small.next())
        && c.len_utf16() == 1
        && capital.len_utf16() == 1
    {
        words[0] = c as u16;
    }
}
fn wants_space(before: char) -> bool {
    !before.is_whitespace() && !"([{\"'/@#".contains(before)
}
fn unspaced(next: Option<u16>) -> bool {
    next.is_some_and(|c| matches!(c, 0x0e00..=0x0e7f | 0x2e80..=0x9fff | 0xff00..=0xffef))
}

impl Live {
    /// Viewer: begin, or settle the last words and end.
    pub fn dictate(&mut self, on: bool) -> Result<bool> {
        ensure!(!self.host);
        if on == self.dictation.voice.is_some() || (on && !self.negotiated.has(HostDictation)) {
            return Ok(false);
        }
        if on {
            self.dictation.run += 1;
            self.dictation.voice =
                Some(Voice { encoder: Capture::new(Format::Voice)?, queue: VecDeque::new() });
            self.dictation.heard = Some((PREPARING, String::new()));
        } else if let Some(mut v) = self.dictation.voice.take() {
            self.dictation.heard = Some((OFF, String::new()));
            // The last partial packet.
            v.encoder.push(&[0.; audio::FRAME], |_, p| v.queue.push_back((false, p.to_vec())))?;
            self.send_packets(&mut v.queue, true)?;
        }
        self.control(Message::Dictate(self.dictation.run, on))?;
        Ok(true)
    }
    /// Viewer: mono 48 kHz while dictating.
    pub fn say(&mut self, pcm: &[f32]) -> Result<()> {
        let Some(v) = &mut self.dictation.voice else { return Ok(()) };
        let voiced = loud(pcm);
        if voiced {
            self.dictation.voiced = clock();
        }
        let queue = &mut v.queue;
        v.encoder.push(pcm, |_, p| queue.push_back((voiced, p.to_vec())))?;
        self.speech_waits()
    }
    /// The same, 20 ms in Opus already.
    #[cfg(target_family = "wasm")]
    pub fn say_packet(&mut self, voiced: bool, packet: Vec<u8>) -> Result<()> {
        let Some(v) = &mut self.dictation.voice else { return Ok(()) };
        if voiced {
            self.dictation.voiced = clock();
        }
        v.queue.push_back((voiced, packet));
        self.speech_waits()
    }
    fn speech_waits(&mut self) -> Result<()> {
        if self.dictation.voice.as_ref().is_some_and(|v| v.queue.len() > SILENCE) {
            // What waits here is dropped. Its words would be typed much later.
            self.dictation.voice = None;
            self.dictation.heard =
                Some((OFF, crate::tr!("Dictation stopped: the connection is too slow").into()));
            self.control(Message::Dictate(self.dictation.run, false))?;
        }
        Ok(())
    }
    /// Viewer: the host's caption when it changed, or why it stopped.
    pub fn heard_words(&mut self) -> Option<(u8, String)> {
        self.dictation.heard.take()
    }
    /// Viewer: speech goes out every 100 ms, and only while the channel is
    /// nearly empty, so a key never queues behind more than a packet or two.
    pub(super) fn send_speech(&mut self, all: bool) -> Result<()> {
        let Some(mut v) = self.dictation.voice.take() else { return Ok(()) };
        let sent = self.send_packets(&mut v.queue, all);
        self.dictation.voice = Some(v);
        sent
    }
    fn send_packets(&mut self, queue: &mut VecDeque<(bool, Vec<u8>)>, all: bool) -> Result<()> {
        while !queue.is_empty() && (all || (queue.len() >= 5 && self.control_backlog() <= 1000)) {
            let mut packets = vec![];
            while let Some((_, p)) = queue.front()
                && (packets.is_empty() || packets.len() + 2 + p.len() <= 750)
            {
                packets.extend((p.len() as u16).to_le_bytes());
                packets.extend(p);
                queue.pop_front();
            }
            self.control(Message::Speech(self.dictation.run, packets))?;
        }
        Ok(())
    }
    /// Viewer: words spoken before a key or click go out ahead of it. Silence
    /// doesn't, and neither does a backlog the host would stop waiting for.
    pub(super) fn speech_before_input(&mut self) -> Result<()> {
        if let Some(v) = &self.dictation.voice
            && v.queue.len() < 75
            && v.queue.iter().any(|(voiced, _)| *voiced)
        {
            self.send_speech(true)?;
        }
        Ok(())
    }
    /// Viewer: a fast copy of input would overtake speech still under way:
    /// spoken within 3 s, or since then never confirmed (an outage).
    pub(super) fn speech_under_way(&mut self) -> bool {
        let spoken = self.dictation.voiced;
        if spoken == 0 || clock().saturating_sub(spoken) < 3000 * MS {
            return spoken != 0;
        }
        if self.control_backlog() == 0 {
            self.dictation.voiced = 0;
        }
        self.dictation.voiced != 0
    }
    pub(super) fn handle_dictation(&mut self, msg: Message) -> Result<()> {
        if !self.negotiated.has(HostDictation) {
            return Ok(());
        }
        let now = clock();
        let desk = &mut self.dictation.desk;
        match msg {
            Message::Dictate(run, true) if self.host => {
                let locked =
                    self.timing.locked || self.adapter.locked.is_some_and(|locked| locked());
                if locked || !self.timing.controlling {
                    let why = match locked {
                        true => LOCKED,
                        false => NO_CONTROL,
                    };
                    return self.control(Message::Heard(run, OFF, why.into()));
                }
                desk.start(run)?;
            }
            Message::Dictate(run, false) if self.host && run == desk.run => desk.stop(now, ""),
            Message::Speech(run, packets) if self.host && run == desk.run => {
                desk.hear(now, &packets)
            }
            // Once the person has stopped, only why their words were lost.
            Message::Heard(run, state, text)
                if !self.host
                    && run == self.dictation.run
                    && (self.dictation.voice.is_some() || state == OFF && !text.is_empty()) =>
            {
                if state == OFF {
                    self.dictation.voice = None;
                }
                // Why it stopped is in English on the way here.
                let text = if state == OFF { stop_reason(&text) } else { text };
                self.dictation.heard = Some((state, text));
            }
            _ => {}
        }
        Ok(())
    }
    /// Host: true when this input now waits for words spoken before it.
    pub(super) fn hold_for_words(&mut self, a: Action) -> bool {
        self.host && self.dictation.desk.hold(a, clock())
    }
    fn recognize(&mut self, now: u64) -> Result<()> {
        let Dictation { recognizer: Some(r), desk, .. } = &mut self.dictation else {
            return Ok(());
        };
        if r.switched_off(now) {
            desk.cancel(UNAVAILABLE);
        }
        while let Some(event) = desk.events.pop_front() {
            let sent = match event {
                Event::Open(id) => r.send(id, 1, &[], now),
                Event::Sound(id, pcm) => r.send(id, 2, &*pcm, now),
                Event::Finish(id) => r.send(id, 3, &[], now),
                Event::Drop(id) => r.send(id, 4, &[], now),
            };
            if sent.is_err() {
                desk.cancel(START_FAILED);
                break;
            }
        }
        while let Some((take, kind, text)) = r.answer(now) {
            desk.words(take, kind, &text, now);
        }
        Ok(())
    }
    /// Host: the person pressed End. True while words said before that are
    /// still being typed. A connection that drops never gets here.
    pub(super) fn last_words(&mut self) -> bool {
        let now = clock();
        if self.leaving.is_none() && self.dictation.desk.leave(now) {
            self.leaving = Some(now + LAST_TYPED);
            // Nobody holds a key any more. Ending would let go of it only then.
            for key in std::mem::take(&mut self.down) {
                let _ = self.enqueue_input(Action { kind: 12, key, ..Default::default() });
            }
        }
        self.leaving.is_some_and(|until| {
            now < until && (self.dictation.desk.typing() || !self.inputs.is_empty())
        })
    }
    /// Host: type what is due and tell the viewer what was heard.
    pub(super) fn type_words(&mut self) -> Result<()> {
        let now = clock();
        self.recognize(now)?;
        let desk = &mut self.dictation.desk;
        if now >= desk.due && desk.takes().any(|t| !t.words.is_empty()) {
            let sure = self.adapter.sure.is_none_or(|sure| sure());
            if self.timing.locked || self.adapter.locked.is_some_and(|locked| locked()) {
                desk.cancel(crate::listed!("Dictation stopped: the computer is locked"));
            } else if sure {
                desk.unsure = None;
            } else if now - *desk.unsure.get_or_insert(now) > 2000 * MS {
                desk.cancel(crate::listed!("Dictation stopped: can’t tell whether the computer is locked"));
            }
        }
        if self.inputs.len() < 128 && !self.dictation.desk.line.is_empty() {
            for a in self.dictation.desk.next(now) {
                self.queue_input(a)?;
            }
        }
        if self.leaving.is_some() {
            self.dictation.desk.out.clear(); // nobody is there to read it
        }
        while let Some((state, text)) = self.dictation.desk.out.pop_front() {
            self.control(Message::Heard(self.dictation.desk.run, state, text))?;
        }
        Ok(())
    }
}

/// Whether the host recognizes speech. Pass -1 to read: 1 when both ends can
/// use it. `live_recognizer` is all a host needs. 1 and 0 before an open are
/// for a stand-in that answers through `live_speech` and `live_words`.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_dictation(l: &mut Live, on: i32) -> i32 {
    if l.host && l.link.is_none() && matches!(on, 0 | 1) {
        l.dictation.offered = on == 1;
    }
    i32::from(l.negotiated.has(HostDictation))
}
/// Viewer: 1 begins, 0 settles the last words and ends. Returns 0 if nothing changed.
#[unsafe(no_mangle)]
extern "C" fn live_dictate(l: &mut Live, on: i32) -> i32 {
    status(|| Ok(l.dictate(on != 0)?.into()))
}
/// Viewer: mono 48 kHz sound to recognize. Separate from `live_capture`, and
/// never heard by the host's virtual microphone. Returns 0 if this session is not
/// dictating, or no longer: live_heard has the reason.
#[unsafe(no_mangle)]
unsafe extern "C" fn live_say(l: &mut Live, p: *const f32, frames: usize) -> i32 {
    status(|| {
        ensure!(!l.host && !p.is_null() && frames <= 4800);
        l.say(unsafe { std::slice::from_raw_parts(p, frames) })?;
        Ok(l.dictation.voice.is_some().into())
    })
}
/// Viewer: 0 unchanged, 1 getting ready, 2 listening, 3 off. Text is what was
/// heard and not typed yet, or why it ended. Output needs 1024 bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn live_heard(l: &mut Live, out: *mut c_char) -> i32 {
    status(|| {
        ensure!(!out.is_null());
        let Some((state, text)) = l.heard_words() else { return Ok(0) };
        let mut n = text.len().min(1023);
        while !text.is_char_boundary(n) {
            n -= 1;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), n);
            *out.add(n) = 0;
        }
        Ok(if state == OFF { 3 } else { state.into() })
    })
}
/// Host recognizer: 0 nothing, 1 begin a take, 2 sound for it (320 mono
/// samples at 16 kHz), 3 settle its words and finish it, 4 forget it.
#[unsafe(no_mangle)]
unsafe extern "C" fn live_speech(l: &mut Live, take: &mut u32, pcm: *mut f32) -> i32 {
    status(|| {
        ensure!(l.host && !pcm.is_null());
        let (id, kind) = match l.dictation.desk.events.pop_front() {
            None => return Ok(0),
            Some(Event::Open(id)) => (id, 1),
            Some(Event::Sound(id, sound)) => {
                unsafe { std::ptr::copy_nonoverlapping(sound.as_ptr(), pcm, HEARD) };
                (id, 2)
            }
            Some(Event::Finish(id)) => (id, 3),
            Some(Event::Drop(id)) => (id, 4),
        };
        *take = id;
        Ok(kind)
    })
}
/// Host recognizer, about one take: 0 it listens, 1 words that may still
/// change (all of them each time), 2 settled words, once, 3 it finished, 4 it
/// failed and the text says why.
#[unsafe(no_mangle)]
unsafe extern "C" fn live_words(l: &mut Live, take: u32, kind: i32, text: *const c_char) -> i32 {
    status(|| {
        ensure!(l.host && (0..=4).contains(&kind) && !text.is_null());
        let text = unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy();
        l.dictation.desk.words(take, kind, &text, clock());
        Ok(1)
    })
}

#[cfg(test)]
impl Desk {
    pub(super) fn begin(&mut self, run: u32) {
        self.start(run).unwrap();
    }
}
#[cfg(test)]
impl Live {
    /// One turn of the host: what it would type now.
    pub(super) fn dictated(&mut self) -> String {
        let now = clock();
        self.recognize(now).unwrap();
        let typed = self.dictation.desk.next(now);
        typed.iter().filter(|a| a.kind == 4).filter_map(|a| char::from_u32(a.key.into())).collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_dictation_reasons_use_the_current_keys() {
        let old = "Dictation can’t start on this computer";
        assert_eq!(stop_reason(old), stop_reason(START_FAILED));
        assert_eq!(stop_reason(&format!("{old}{NOTHING_TYPED}")), format!("{START_FAILED}{NOTHING_TYPED}"));
        assert_eq!(stop_reason("Other reason"), "Other reason");
    }

    fn desk() -> Desk {
        let mut d = Desk::default();
        d.start(1).unwrap();
        d
    }
    fn key(c: char) -> Action {
        Action { kind: 4, key: c as u16, ..Default::default() }
    }
    fn at(kind: i32, x: i32) -> Action {
        Action { kind, x, ..Default::default() }
    }
    /// Run the clock and write down what gets typed.
    fn typed(d: &mut Desk, from: u64, to: u64) -> String {
        let mut text = String::new();
        for now in (from..=to).step_by(16) {
            for a in d.next(now * MS) {
                match a.kind {
                    4 => text.push(char::from_u32(a.key.into()).unwrap()),
                    k => text += &format!("<{k}:{}>", if k < 9 { a.x } else { a.key.into() }),
                }
            }
        }
        text
    }

    #[test]
    fn words_and_keys_keep_their_order() {
        let mut d = desk();
        let first = d.ids;
        // Nobody has spoken: nothing waits, and the pointer never does.
        assert!(!d.hold(key('a'), 0) && !d.hold(at(8, 5), 0) && !d.hold(at(2, 0), 0));
        assert!(!d.hold(key('.'), 0));
        d.words(first, 1, "hello wor", MS);
        assert!(!d.hold(at(8, 7), 2 * MS));
        assert!(d.hold(key('\r'), 2 * MS)); // Return follows the sentence
        assert!(d.hold(key('x'), 3 * MS));
        assert_eq!(typed(&mut d, 3, 1000), "");
        d.words(first, 2, "Hello\nworld.\t", 1000 * MS);
        d.words(first, 3, "", 1000 * MS);
        d.words(first + 1, 2, "Next / one", 1000 * MS);
        assert_eq!(typed(&mut d, 1000, 2000), " Hello world.\rx Next / one");
        // Words typed and nothing said since: keys pass again.
        assert!(!d.hold(key('y'), 2000 * MS));
    }

    #[test]
    fn delete_goes_on_in_the_same_sentence() {
        // What is typed, how many Deletes, and what the next words become.
        let next = |first: &str, deletes: usize, then: &str| {
            let mut d = desk();
            d.words(1, 2, first, 0);
            d.words(1, 3, "", 0);
            d.start(2).unwrap();
            assert_eq!(typed(&mut d, 0, 1000), first);
            for _ in 0..deletes {
                assert!(!d.hold(key('\u{8}'), 1000 * MS));
            }
            d.words(2, 2, then, 1000 * MS);
            typed(&mut d, 1000, 2000)
        };
        assert_eq!(next("The meeting", 1, "Moved to Tuesday afternoon."), " moved to Tuesday afternoon.");
        assert_eq!(next("The meeting.", 1, "Moved."), " moved."); // only the full stop
        assert_eq!(next("The big one", 3, "Dog."), "dog."); // a space is there
        assert_eq!(next("It works. So", 2, "Then we go."), "Then we go."); // a new sentence
        assert_eq!(next("The meeting", 0, "Moved."), " Moved."); // nothing deleted
        assert_eq!(next("The meeting", 1, "I'm late."), " I'm late.");
        assert_eq!(next("The meeting", 1, "NASA called."), " NASA called.");
        assert_eq!(next("The meeting", 1, "A dog."), " a dog.");
        // All of it, or more than we know of: nothing is certain.
        assert_eq!(next("Word", 4, "Moved."), "Moved.");
        assert_eq!(next("Word", 9, "Moved."), "Moved.");

        // Anything that may move the caret or take more than one character.
        let ctrl = Action { modifiers: 1, ..key('\u{8}') };
        for other in [at(2, 0), at(9, 0), Action { kind: 11, key: 80, ..key('a') }, ctrl] {
            let mut d = desk();
            d.words(1, 2, "The meeting", 0);
            typed(&mut d, 0, 1000);
            d.hold(key('\u{8}'), 1000 * MS);
            d.hold(other, 1000 * MS);
            d.words(1, 2, "Moved.", 1000 * MS);
            assert!(typed(&mut d, 1000, 2000).starts_with('M'), "{other:?}");
        }
        // A physical Backspace: a tap counts, held down it may repeat by itself.
        for (held, then) in [(50, " moved."), (400, "Moved.")] {
            let mut d = desk();
            let back = |kind| Action { kind, key: 42, ..Default::default() };
            d.words(1, 2, "The meeting", 0);
            typed(&mut d, 0, 1000);
            d.hold(back(11), 1000 * MS);
            d.hold(back(12), (1000 + held) * MS);
            d.words(1, 2, "Moved.", 1500 * MS);
            assert_eq!(typed(&mut d, 1500, 2000), then);
        }
    }

    // What someone types may be a password.
    #[test]
    fn typed_text_is_remembered_only_while_dictating() {
        // Not before dictation, and not once its last words are typed.
        let mut d = Desk::default();
        let secret = |d: &mut Desk| "hunter2".chars().for_each(|c| assert!(!d.hold(key(c), 0)));
        secret(&mut d);
        assert_eq!((d.before.as_str(), d.before.capacity(), d.space), ("", 0, true));
        d.start(1).unwrap();
        d.words(1, 2, "Hello there.", 0);
        assert_eq!(typed(&mut d, 0, 100), " Hello there."); // the space is still right
        assert_eq!(d.before, " Hello there.");
        d.stop(100 * MS, "");
        d.words(1, 2, "Last.", 100 * MS);
        d.words(1, 3, "", 100 * MS);
        assert_eq!(typed(&mut d, 100, 300), " Last.");
        assert_eq!((d.before.as_str(), d.before.capacity()), ("", 0));
        secret(&mut d);
        assert_eq!(d.before, "");
        // Dictating again goes on with a space.
        d.start(2).unwrap();
        d.words(2, 2, "Again.", 300 * MS);
        assert_eq!(typed(&mut d, 300, 500), " Again.");
    }

    #[test]
    fn return_and_a_lock_forget_everything() {
        for end in ['\r', '\n', '\t'] {
            let mut d = desk();
            "hunter2".chars().for_each(|c| assert!(!d.hold(key(c), 0)));
            assert_eq!(d.before, "hunter2");
            assert!(!d.hold(key(end), 0));
            assert_eq!((d.before.as_str(), d.before.capacity(), d.space), ("", 0, false));
        }
        let back = Action { kind: 11, key: 40, ..Default::default() }; // a physical Return
        let mut d = desk();
        d.hold(key('x'), 0);
        d.hold(back, 0);
        assert_eq!(d.before, "");
        // The lock is told to a viewer, but nothing is remembered without one either.
        for dictating in [true, false] {
            let mut l = Live::new(true);
            if dictating {
                l.dictation.desk.begin(1);
            }
            l.dictation.desk.hold(key('x'), 0);
            assert_eq!(l.dictation.desk.before, if dictating { "x" } else { "" });
            ffi::live_locked(&mut l, true, None);
            assert_eq!((l.dictation.desk.before.as_str(), l.dictation.desk.space), ("", false));
        }
    }

    #[test]
    fn only_the_last_characters_are_remembered() {
        let mut d = desk();
        d.hold(key('a'), 0);
        let room = d.before.capacity();
        for i in 0..1000u32 {
            d.hold(key(char::from_u32(0x4e00 + i).unwrap()), 0);
        }
        assert_eq!(d.before.chars().count(), KNOWN);
        assert!(d.before.ends_with(char::from_u32(0x4e00 + 999).unwrap()));
        assert_eq!(d.before.capacity(), room, "the text was copied elsewhere");
        // Deleting further back than that: nothing is certain.
        (0..KNOWN).for_each(|_| assert!(!d.hold(key('\u{8}'), 0)));
        assert_eq!(d.before, "");
    }

    #[test]
    fn end_lets_go_of_held_keys_at_once() -> Result<()> {
        let mut l = Live::new(true);
        l.dictation.desk.begin(1);
        for a in [(11, 26), (11, 225), (11, 4), (12, 4)] {
            l.queue_input(Action { kind: a.0, key: a.1, ..Default::default() })?;
        }
        l.inputs.clear();
        l.dictation.desk.words(1, 1, "last words", clock());
        l.negotiated.insert(caps::Capability::PhysicalKeys);
        assert!(l.last_words());
        let up: Vec<_> = l.inputs.iter().map(|a| (a.kind, a.key)).collect();
        assert_eq!(up, [(12, 26), (12, 225)]);
        Ok(())
    }

    #[test]
    fn end_leaves_a_moment_for_the_last_words() {
        // Settled before End: typed. Settled soon after: typed too.
        let mut d = desk();
        d.words(1, 2, "Hello world.", 0);
        d.words(1, 1, "and more", 0);
        assert!(d.leave(0));
        assert_eq!(typed(&mut d, 0, 100), "Hello world.");
        d.words(1, 2, "And more.", 100 * MS);
        d.words(1, 3, "", 100 * MS);
        assert_eq!(typed(&mut d, 100, 200), " And more.");
        assert!(!d.typing());
        // The recognizer takes too long.
        let mut d = desk();
        d.words(1, 1, "slow", 0);
        assert!(d.leave(0));
        assert_eq!(typed(&mut d, 0, 280), "");
        assert!(d.typing());
        assert_eq!(typed(&mut d, 300, 320), "");
        assert!(!d.typing());
        // Nothing was being dictated: End is as quick as ever.
        assert!(!Desk::default().leave(0));
    }

    #[test]
    fn a_click_lands_where_it_was_made() {
        let mut d = desk();
        d.words(1, 1, "word", 0);
        assert!(!d.hold(at(8, 10), 0));
        assert!(d.hold(at(2, 0), MS));
        assert!(!d.hold(at(8, 90), 2 * MS)); // the pointer goes on meanwhile
        d.words(1, 2, "word", 3 * MS);
        d.words(1, 3, "", 3 * MS);
        assert_eq!(typed(&mut d, 3, 200), "word<8:10><2:0><8:90>");
    }

    #[test]
    fn nothing_waits_longer_than_the_cap() {
        let mut d = desk();
        d.words(1, 1, "slow", 0);
        assert!(d.hold(key('a'), 0));
        assert_eq!(typed(&mut d, 0, 1480), "");
        assert_eq!(typed(&mut d, 1500, 1520), "a");
        // Words that come later are still typed, and never twice.
        d.words(1, 2, "slow", 1600 * MS);
        d.words(1, 3, "", 1600 * MS);
        assert_eq!(typed(&mut d, 1600, 1800), " slow");
    }

    #[test]
    fn a_long_wait_never_floods_the_host() {
        let mut d = desk();
        d.words(1, 1, "word", 0);
        for _ in 0..2000 {
            d.hold(key('k'), 0);
        }
        let mut total = 0;
        for now in 0..200 {
            let n = d.next(now * MS).len();
            assert!(n <= 2 * BURST);
            total += n;
        }
        assert_eq!(total, 2000);
    }

    #[test]
    fn cancel_drops_words_and_keeps_input() {
        let mut d = desk();
        d.words(1, 1, "secret", 0);
        assert!(d.hold(key('a'), 0));
        d.words(1, 2, "secret", 0);
        d.cancel("locked");
        assert!(!d.on);
        assert_eq!(typed(&mut d, 0, 2000), "a");
        d.words(1, 2, "secret", 0); // too late: the run is over
        assert_eq!(typed(&mut d, 2000, 4000), "");
        assert_eq!(d.out.back().unwrap(), &(OFF, "locked".into()));
    }

    #[test]
    fn a_failed_start_says_that_words_were_lost() {
        let why = |spoke: bool, ready: bool| {
            let mut d = Desk::default();
            d.start(1).unwrap();
            if spoke {
                let mut e = Capture::new(Format::Voice).unwrap();
                let tone: Vec<f32> = (0..9600).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
                let mut packets = vec![];
                e.push(&tone, |_, p| {
                    packets.extend((p.len() as u16).to_le_bytes());
                    packets.extend(p);
                })
                .unwrap();
                d.hear(0, &packets);
            }
            if ready {
                d.words(1, 0, "", 0);
            }
            d.words(1, 4, "It can’t start", 0);
            d.out.pop_back().unwrap()
        };
        assert_eq!(why(false, false), (OFF, "It can’t start".into()));
        assert_eq!(why(true, true), (OFF, "It can’t start".into()));
        assert_eq!(why(true, false), (OFF, "It can’t start. Nothing you said was typed".into()));
        // Stopped while it loaded, and it fails after the wait for the words.
        let mut d = desk();
        d.loading = Some(true);
        d.stop(0, "");
        d.next(PATIENCE + 1);
        assert!(!d.typing());
        d.out.clear();
        d.words(1, 4, "It can’t start", 0);
        assert_eq!(d.out.pop_back().unwrap(), (OFF, "It can’t start. Nothing you said was typed".into()));
        // Stopped without a word: nothing to say.
        let mut d = desk();
        d.stop(0, "");
        d.words(1, 4, "It can’t start", 0);
        assert_eq!(d.out.pop_back().unwrap(), (OFF, "".into()));
        // Stopped while it loaded, and some of the words were typed since.
        let mut d = desk();
        d.loading = Some(true);
        d.stop(0, "");
        d.words(1, 0, "", 0);
        d.words(1, 2, "some", 0);
        d.cancel("locked");
        assert_eq!(d.out.pop_back().unwrap(), (OFF, "locked".into()));
    }

    #[test]
    fn cancel_presses_lifted_modifiers_again() {
        let mut d = desk();
        let ctrl = |kind| Action { kind, key: 224, ..Default::default() };
        assert!(!d.hold(ctrl(11), 0));
        d.words(1, 2, "a long sentence", 0);
        assert_eq!(typed(&mut d, 0, 0), "<12:224>a long ");
        d.cancel("Dictation stopped");
        assert_eq!(typed(&mut d, 16, 100), "<11:224>");
        // Let go while words were being typed: it stays up.
        let mut d = desk();
        assert!(!d.hold(ctrl(11), 0));
        d.words(1, 2, "a long sentence", 0);
        assert_eq!(typed(&mut d, 0, 0), "<12:224>a long ");
        assert!(d.hold(ctrl(11), MS) && !d.line.is_empty());
        d.hold(ctrl(12), MS);
        d.cancel("Dictation stopped");
        assert!(typed(&mut d, 16, 100).ends_with("<12:224>"));
        assert_eq!(d.held, 0);
    }

    // A host that has to ask whether it's locked: no word before the answer,
    // none at all if it is, and nobody waits for ever.
    #[test]
    fn words_wait_for_a_current_answer() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        static SURE: AtomicBool = AtomicBool::new(false);
        static LOCKED: AtomicBool = AtomicBool::new(false);
        extern "C" fn sure() -> bool {
            SURE.load(SeqCst)
        }
        extern "C" fn locked() -> bool {
            LOCKED.load(SeqCst)
        }
        let start = |text: &str| {
            let mut l = Live::new(true);
            l.adapter.sure = Some(sure);
            l.adapter.locked = Some(locked);
            l.dictation.desk.begin(1);
            // An empty sentence first: the words behind it wait too.
            l.dictation.desk.words(1, 3, "", 0);
            l.dictation.desk.begin(1);
            l.dictation.desk.words(2, 2, text, 0);
            l
        };
        let step = |l: &mut Live| -> Result<String> {
            l.dictation.desk.due = 0;
            l.dictation.desk.out.clear(); // no viewer is connected to tell
            l.type_words()?;
            Ok(l.inputs.drain(..).filter_map(|a| char::from_u32(a.key.into())).collect())
        };
        let mut l = start("hello");
        assert_eq!(step(&mut l)?, "");
        SURE.store(true, SeqCst);
        assert_eq!(step(&mut l)?, "hello");
        SURE.store(false, SeqCst);
        let mut l = start("secret");
        assert_eq!(step(&mut l)?, "");
        LOCKED.store(true, SeqCst);
        SURE.store(true, SeqCst);
        assert!(step(&mut l).is_err() || l.inputs.is_empty()); // tells the viewer, who isn't there
        assert!(l.dictation.desk.takes().next().is_none() && l.inputs.is_empty());
        LOCKED.store(false, SeqCst);
        SURE.store(false, SeqCst);
        let mut l = start("secret");
        assert_eq!(step(&mut l)?, "");
        l.dictation.desk.unsure = Some(clock() - 2001 * MS);
        let _ = step(&mut l);
        assert!(l.dictation.desk.takes().next().is_none() && l.inputs.is_empty());
        Ok(())
    }

    #[test]
    fn held_modifiers_never_make_a_shortcut() {
        let mut d = desk();
        let hold = |kind| Action { kind, key: 227, ..Default::default() };
        assert!(!d.hold(hold(11), 0));
        d.words(1, 2, "ab", 0);
        assert_eq!(typed(&mut d, 0, 100), "<12:227>ab<11:227>");
        assert!(!d.hold(hold(12), 100 * MS));
        d.words(1, 2, "c", 100 * MS);
        assert_eq!(typed(&mut d, 100, 200), " c");
    }

    #[test]
    fn a_late_answer_never_belongs_to_the_next_session() {
        let mut l = Live::new(true);
        l.dictation.desk.begin(1);
        l.dictation.reset();
        // Whoever recognizes is told to forget the open take.
        assert!(matches!(l.dictation.desk.events.make_contiguous(), [Event::Drop(1)]));
        l.dictation.desk.begin(1);
        assert_eq!(l.dictation.desk.ids, 2);
        l.dictation.desk.words(1, 2, "secret", 0);
        assert_eq!(typed(&mut l.dictation.desk, 0, 2000), "");
        l.dictation.desk.words(2, 2, "mine", 2000 * MS);
        assert_eq!(typed(&mut l.dictation.desk, 2000, 3000), "mine");
    }

    // Someone talks on while nothing gets through. What waits is bounded, then
    // dictation says why it stopped.
    #[test]
    fn a_stalled_connection_stops_dictation_with_a_reason() -> Result<()> {
        use std::time::Duration;
        extern "C" fn inject(_: *mut std::ffi::c_void, _: Action) -> bool {
            true
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let (stall, stalled) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|scope| -> Result<()> {
            let host = scope.spawn({
                let addr = &addr;
                move || -> Result<()> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    host.gate.ui.automatic = true;
                    host.adapter.inject = Some(inject);
                    live_dictation(&mut host, 1);
                    host.connect(addr, "12345678", "", "", &mut crate::tests::settings(0, 0))?;
                    ensure!(ffi::live_controlling(&mut host, 1) == 1);
                    while stalled.try_recv().is_err() {
                        host.step()?;
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    let _ = stalled.recv_timeout(Duration::from_secs(20)); // nothing is read
                    Ok(())
                }
            });
            let mut v = Live::new(false);
            v.connect(&addr, "12345678", "", "", &mut crate::tests::settings(320, 240))?;
            while !v.timing.controlling {
                v.step()?;
                std::thread::sleep(Duration::from_millis(1));
            }
            ensure!(v.dictate(true)?);
            stall.send(())?;
            let mut noise = 1u32;
            for i in 0.. {
                let pcm: [f32; 480] = std::array::from_fn(|_| {
                    noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                    (noise >> 16) as f32 / 65536.0 - 0.5
                });
                v.say(&pcm)?;
                if i % 10 == 0 {
                    v.send_speech(false)?;
                }
                let Some(voice) = &v.dictation.voice else { break };
                ensure!(voice.queue.len() <= SILENCE && i < 20 * SILENCE);
            }
            let (state, why) = v.heard_words().unwrap();
            assert_eq!(
                (state, why.as_str()),
                (OFF, "Dictation stopped: the connection is too slow")
            );
            ensure!(!v.dictate(false)?, "it has stopped already");
            stall.send(())?;
            host.join().unwrap()
        })
    }

    // Over a real connection, someone presses End, or the link is lost, in the
    // middle of a sentence. The recognizer needs 100 ms for its last words.
    #[test]
    fn end_types_the_last_words_and_a_lost_link_does_not() -> Result<()> {
        use std::time::Duration;
        extern "C" fn inject(_: *mut std::ffi::c_void, _: Action) -> bool {
            true
        }
        let tone: [f32; 480] =
            std::array::from_fn(|i| 0.2 * (i as f32 * std::f32::consts::PI / 60.).sin());
        for lost in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            let addr = listener.local_addr()?.to_string();
            std::thread::scope(|scope| -> Result<()> {
                let server = scope.spawn(|| -> Result<(String, String, Duration)> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    host.gate.ui.automatic = true;
                    host.adapter.inject = Some(inject);
                    live_dictation(&mut host, 1);
                    host.connect(&addr, "12345678", "", "", &mut crate::tests::settings(0, 0))?;
                    ensure!(ffi::live_controlling(&mut host, 1) == 1);
                    let (mut text, mut take, mut pcm) = (String::new(), 0, [0.; HEARD]);
                    let (mut heard, mut finish, mut ended) = (false, None, Instant::now());
                    let start = Instant::now();
                    let why = loop {
                        // The host would wait for the viewer to come back.
                        if lost && start.elapsed() > Duration::from_millis(2500) {
                            break "lost".into();
                        }
                        if let Err(e) = host.step() {
                            break e.to_string();
                        }
                        if host.leaving.is_none() {
                            ended = Instant::now();
                        }
                        while let Some(a) = host.inputs.pop_front() {
                            text.extend(char::from_u32(a.key.into()).filter(|_| a.kind == 4));
                        }
                        loop {
                            match unsafe { live_speech(&mut host, &mut take, pcm.as_mut_ptr()) } {
                                2 if !heard => {
                                    heard = true;
                                    host.dictation.desk.words(take, 2, "Hello there.", clock());
                                    host.dictation.desk.words(take, 1, "my friend", clock());
                                }
                                3 => finish = Some((take, Instant::now())),
                                0 => break,
                                _ => {}
                            }
                        }
                        if let Some((take, _)) =
                            finish.take_if(|(_, t)| t.elapsed() > Duration::from_millis(100))
                        {
                            host.dictation.desk.words(take, 2, "My friend.", clock());
                            host.dictation.desk.words(take, 3, "", clock());
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    };
                    ffi::live_close(&mut host);
                    ensure!(host.leaving.is_none() && !host.dictation.desk.typing());
                    Ok((text, why, ended.elapsed()))
                });
                let mut viewer = Live::new(false);
                viewer.connect(&addr, "12345678", "", "", &mut crate::tests::settings(320, 240))?;
                while !viewer.timing.controlling {
                    viewer.step()?;
                    std::thread::sleep(Duration::from_millis(1));
                }
                ensure!(viewer.dictate(true)?);
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(600) {
                    viewer.say(&tone)?;
                    viewer.step()?;
                    viewer.flush()?;
                    std::thread::sleep(Duration::from_millis(10));
                }
                viewer.abandon = lost;
                ffi::live_close(&mut viewer);
                drop(viewer);
                let (text, why, took) = server.join().unwrap()?;
                if lost {
                    assert_eq!(text, "Hello there.");
                    assert_ne!(why, pair::PEER_ENDED);
                } else {
                    assert_eq!((text.as_str(), why.as_str()), ("Hello there. My friend.", pair::PEER_ENDED));
                    assert!(took < Duration::from_millis(900), "{took:?}");
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    // Over a real connection with a recognizer that says one word per take:
    // sound arrives whole, words come before the key pressed after them, the
    // caption returns, and the virtual microphone hears nothing.
    #[test]
    fn speech_is_typed_on_the_host() -> Result<()> {
        use std::time::Duration;
        extern "C" fn inject(_: *mut std::ffi::c_void, _: Action) -> bool {
            true
        }
        let tone: [f32; 480] =
            std::array::from_fn(|i| 0.2 * (i as f32 * std::f32::consts::PI / 60.).sin());
        for offered in [1, 0] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            let addr = listener.local_addr()?.to_string();
            std::thread::scope(|scope| -> Result<()> {
                let server = scope.spawn(|| -> Result<(String, usize)> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    host.gate.ui.automatic = true;
                    host.adapter.inject = Some(inject);
                    live_dictation(&mut host, offered);
                    sound::live_microphone(&mut host, 1);
                    host.connect(&addr, "12345678", "", "", &mut crate::tests::settings(0, 0))?;
                    ensure!(live_dictation(&mut host, -1) == offered);
                    ensure!(ffi::live_controlling(&mut host, 1) == 1);
                    let (mut text, mut frames) = (String::new(), 0);
                    let (mut take, mut pcm, mut spoken) = (0, [0.; HEARD], 0);
                    let start = Instant::now();
                    while start.elapsed() < Duration::from_millis(2500) {
                        if host.step().is_err() {
                            break;
                        }
                        loop {
                            let kind =
                                unsafe { live_speech(&mut host, &mut take, pcm.as_mut_ptr()) };
                            let mut say = |kind, text: &std::ffi::CStr| unsafe {
                                live_words(&mut host, take, kind, text.as_ptr())
                            };
                            match kind {
                                1 => {
                                    spoken = 0;
                                    say(0, c"")
                                }
                                2 if loud(&pcm) => {
                                    (spoken, frames) = (spoken + 1, frames + 1);
                                    say(1, c"wor")
                                }
                                2 => 1,
                                3 => {
                                    if spoken > 5 {
                                        say(2, c"word");
                                    }
                                    say(3, c"")
                                }
                                _ => break,
                            };
                        }
                        while let Some(a) = host.inputs.pop_front() {
                            if a.kind == 4 {
                                text.push(char::from_u32(a.key.into()).unwrap());
                            }
                        }
                        let voice = host.audio.as_mut().unwrap().rx.as_mut();
                        ensure!(voice.is_none_or(|v| v.stats.decoded == 0), "virtual microphone");
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Ok((text, frames))
                });
                let mut viewer = Live::new(false);
                viewer.connect(&addr, "12345678", "", "", &mut crate::tests::settings(320, 240))?;
                ensure!(live_dictation(&mut viewer, 1) == offered); // a viewer can't claim it
                while !viewer.timing.controlling {
                    viewer.step()?;
                    std::thread::sleep(Duration::from_millis(1));
                }
                ensure!(viewer.dictate(true)? == (offered == 1));
                let start = Instant::now();
                let (mut sent, mut captions) = (0, vec![]);
                while !server.is_finished() {
                    if viewer.step().is_err() {
                        break;
                    }
                    if sent < 100 && start.elapsed() >= Duration::from_millis(10 * sent) {
                        viewer.say(&tone)?;
                        sent += 1;
                        if sent == 100 {
                            viewer.send_input(key('!'))?;
                            // It is repeated, marked with the words sent
                            // before it: the host types those first.
                            ensure!(viewer.timing.unconfirmed.len() == 1);
                            let said = viewer.timing.unconfirmed.last_said();
                            ensure!(said == Some(viewer.timing.said) && (offered == 0) == (said == Some(0)));
                            viewer.dictate(false)?;
                        }
                    }
                    captions.extend(viewer.heard_words());
                    viewer.flush()?;
                    std::thread::sleep(Duration::from_millis(1));
                }
                let (text, frames) = server.join().unwrap()?;
                if offered == 1 {
                    assert_eq!((text.as_str(), frames), ("word!", 51), "{captions:?}"); // one frame rings on
                    assert_eq!(captions.first(), Some(&(PREPARING, String::new())));
                    assert!(captions.contains(&(LISTENING, "wor".into())), "{captions:?}");
                    assert_eq!(captions.last(), Some(&(OFF, String::new())));
                } else {
                    assert_eq!((text.as_str(), frames, captions.len()), ("!", 0, 0));
                }
                Ok(())
            })?;
        }
        Ok(())
    }
    extern "C" fn proof_inject(_: *mut std::ffi::c_void, _: Action) -> bool {
        true
    }
    fn proof_tone() -> [f32; 480] {
        std::array::from_fn(|i| 0.2 * (i as f32 * std::f32::consts::PI / 60.).sin())
    }
    thread_local! { static CLOSE_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
    /// End while speaking on a poor link: how long the host stays busy, and
    /// how long live_close took, in ms.
    fn proof_end(group: u32, loss: f64, pause: u64, after: u64) -> Result<(u64, u64)> {
        let busy = proof_end_busy(group, loss, pause, after)?;
        Ok((busy, CLOSE_MS.with(|c| c.get())))
    }
    fn proof_end_busy(group: u32, loss: f64, pause: u64, after: u64) -> Result<u64> {
        use std::time::Duration;
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let closed = std::sync::Mutex::new(None::<Instant>);
        std::thread::scope(|scope| -> Result<u64> {
            let server = scope.spawn(|| -> Result<u64> {
                crate::nat::GROUP.set(Some(group));
                let mut host = Live::new(true);
                host.listener.set(listener);
                host.gate.ui.automatic = true;
                host.adapter.inject = Some(proof_inject);
                live_dictation(&mut host, 1);
                host.connect(&addr, "12345678", "", "", &mut crate::tests::settings(0, 0))?;
                ensure!(ffi::live_controlling(&mut host, 1) == 1);
                let (mut take, mut pcm) = (0, [0.; HEARD]);
                loop {
                    let at = closed.lock().unwrap().map(|t| t.elapsed().as_millis() as u64);
                    if host.step().is_err() || at.is_some_and(|t| t > 5000) {
                        return Ok(at.unwrap_or(0));
                    }
                    host.inputs.clear();
                    while let k @ 1.. = unsafe { live_speech(&mut host, &mut take, pcm.as_mut_ptr()) } {
                        if k == 3 {
                            host.dictation.desk.words(take, 3, "", clock());
                        }
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
            crate::nat::GROUP.set(Some(group));
            crate::caps::NO_REPEAT.set(std::env::var_os("PROOF_OLD").is_some_and(|v| !v.is_empty())); // a viewer from before
            let mut v = Live::new(false);
            v.connect(&addr, "12345678", "", "", &mut crate::tests::settings(320, 240))?;
            while !v.timing.controlling {
                v.step()?;
                std::thread::sleep(Duration::from_millis(1));
            }
            ensure!(v.dictate(true)?);
            crate::nat::impair(group, loss, 0);
            let talk = |v: &mut Live, ms: u64| -> Result<()> {
                let start = Instant::now();
                let mut said = 0;
                while start.elapsed() < Duration::from_millis(ms) {
                    while said < start.elapsed().as_millis() as u64 / 10 {
                        v.say(&proof_tone())?;
                        said += 1;
                    }
                    v.step()?;
                    v.flush()?;
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(())
            };
            talk(&mut v, 1000 + u64::from(group % 10) * 13)?;
            if pause > 0 {
                crate::nat::cut(group, true);
                talk(&mut v, pause)?;
                crate::nat::cut(group, false);
                talk(&mut v, after)?;
            }
            // From the press of End: how long the host stays busy, and how
            // long the viewer kept the link for the confirmation.
            *closed.lock().unwrap() = Some(Instant::now());
            let t = Instant::now();
            ffi::live_close(&mut v);
            CLOSE_MS.with(|c| c.set(t.elapsed().as_millis() as u64));
            drop(v);
            server.join().unwrap()
        })
    }
    #[test]
    #[ignore] // a measurement: cargo test --lib proof_end -- --ignored --nocapture
    fn proof_end_on_a_poor_link() -> Result<()> {
        let mut g = 8000;
        for (name, loss, pause, after) in [
            ("good link", 0., 0, 0),
            ("2% loss", 0.02, 0, 0),
            ("5% loss", 0.05, 0, 0),
            ("10% loss", 0.1, 0, 0),
            ("0.2 s after a 1 s pause", 0., 1000, 200),
            ("0.2 s after a 2.5 s pause", 0., 2500, 200),
            ("1 s after a 2.5 s pause", 0., 2500, 1000),
            ("2 s after a 2.5 s pause", 0., 2500, 2000),
        ] {
            let mut all = vec![];
            for _ in 0..4 {
                let runs: Vec<_> = (0..10).map(|i| std::thread::spawn(move || proof_end(g + i, loss, pause, after))).collect();
                g += 10;
                all.extend(runs.into_iter().filter_map(|r| r.join().unwrap().map_err(|e| eprintln!("PROOF trial failed: {e:#}")).ok()));
            }
            let mut close: Vec<u64> = all.iter().map(|a| a.1).collect();
            let mut all: Vec<u64> = all.iter().map(|a| a.0).collect();
            all.sort();
            close.sort();
            let missed = all.iter().filter(|t| **t > 5000).count();
            let n = all.len();
            eprintln!(
                "PROOF {name}: {missed} of {n} Ends never heard; host free after median {} ms, slowest {} ms; closing took median {} ms, slowest {} ms",
                all[(n - missed) / 2], all[(n - missed).max(1) - 1], close[n / 2], close[n - 1]
            );
        }
        Ok(())
    }
    // The ordinary Leave is lost and only the repeats get through: the host
    // still lets go at once, dictating or not, and also when a connect
    // (this window's or another's) hurries the close.
    #[test]
    fn a_lost_leave_is_repeated_until_heard() -> Result<()> {
        use std::time::Duration;
        for (name, offered, talk, hurry) in [
            ("no dictation on this host", 0, false, 0),
            ("dictation possible, not used", 1, false, 0),
            ("dictating", 1, true, 0),
            ("no dictation, another window connected earlier", 0, false, 1),
            ("no dictation, reconnect pressed 0.1 s after End", 0, false, 2),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            let addr = listener.local_addr()?.to_string();
            let closed = std::sync::Mutex::new(None::<Instant>);
            std::thread::scope(|scope| -> Result<()> {
                let server = scope.spawn(|| -> Result<(String, u64)> {
                    let mut host = Live::new(true);
                    host.listener.set(listener);
                    host.gate.ui.automatic = true;
                    host.adapter.inject = Some(proof_inject);
                    live_dictation(&mut host, offered);
                    host.connect(&addr, "12345678", "", "", &mut crate::tests::settings(0, 0))?;
                    ensure!(ffi::live_controlling(&mut host, 1) == 1);
                    let (mut take, mut pcm) = (0, [0.; HEARD]);
                    loop {
                        let at = closed.lock().unwrap().map(|t| t.elapsed().as_millis() as u64);
                        if let Err(e) = host.step() {
                            return Ok((e.to_string(), at.unwrap_or(0)));
                        }
                        if at.is_some_and(|t| t > 8000) {
                            return Ok(("STILL HELD after 8 s".into(), 8000));
                        }
                        host.inputs.clear();
                        while let k @ 1.. = unsafe { live_speech(&mut host, &mut take, pcm.as_mut_ptr()) } {
                            if k == 3 {
                                host.dictation.desk.words(take, 3, "", clock());
                            }
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                });
                let mut v = Live::new(false);
                ffi::live_hurry(); // as every Apple connect does
                v.connect(&addr, "12345678", "", "", &mut crate::tests::settings(320, 240))?;
                while !v.timing.controlling {
                    v.step()?;
                    std::thread::sleep(Duration::from_millis(1));
                }
                if talk {
                    ensure!(v.dictate(true)?);
                }
                for _ in 0..60 {
                    if talk {
                        v.say(&proof_tone())?;
                    }
                    v.step()?;
                    v.flush()?;
                    std::thread::sleep(Duration::from_millis(10));
                }
                if hurry == 1 {
                    ffi::live_hurry();
                }
                if hurry == 2 {
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(100));
                        ffi::live_hurry();
                    });
                }
                crate::ffi::PROOF_LOSE.set(true);
                *closed.lock().unwrap() = Some(Instant::now());
                let t = Instant::now();
                ffi::live_close(&mut v);
                crate::ffi::PROOF_LOSE.set(false);
                let took = t.elapsed();
                drop(v);
                let (end, free) = server.join().unwrap()?;
                ensure!(
                    end == "peer ended session" && free < 500 && took < Duration::from_millis(500),
                    "ordinary Leave lost, {name}: closing took {took:?}, host free after {free} ms ({end})"
                );
                Ok(())
            })?;
        }
        Ok(())
    }
}
