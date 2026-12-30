//! The hand's connections: from a stranger's first byte to an input that is
//! done. It says what to do and does nothing itself.
//!
//! A paired device proves it is present with a sealed request. A prompt or
//! administrator window can require a second proof from the person's key.
use crate::{
    held::Held,
    line::{self, Key, Line, Mark, Public},
    person,
    say::{Ask, Input, Kind, Screen, Tell, UP, Why, Word, program},
    stage::{Rect, Stage},
};
use std::collections::BTreeMap;

/// Connections at once, whoever they are.
pub const CROWD: usize = 8;
/// Milliseconds for each step in which no person is asked.
pub const SOON: u64 = 5_000;
/// And for the person to look at the phone or put a finger down.
pub const PERSON: u64 = 60_000;
/// A viewer with the place says something at least this often.
pub const ALIVE: u64 = 5_000;
/// After this long without a word it is gone, and others may have the place.
pub const SILENT: u64 = 15_000;
/// One agreement covers prompts that follow each other. Once the protected
/// desktop has been gone for this long, the next needs a new one.
pub const AWAY: u64 = 5 * 60_000;
/// The longest record a viewer ever sends.
pub const RECORD: usize = UP + 16;

#[derive(Clone, PartialEq)]
pub struct PairedDevice {
    pub key: Public,
}

/// A paired key for the Mac login window or Linux greeter.
#[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "mac-login"))]
#[derive(Clone, PartialEq)]
pub struct LoginDevice {
    pub id: u32,
    pub key: Public,
}

#[derive(Clone, PartialEq)]
enum Entry {
    Prompt(crate::allow::Prompt),
    Paired(PairedDevice),
    #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "mac-login"))]
    Login(LoginDevice),
}
impl Entry {
    fn id(&self) -> u32 {
        match self {
            Self::Prompt(d) => d.id,
            Self::Paired(_) => 0,
            #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "mac-login"))]
            Self::Login(d) => d.id,
        }
    }
    fn key(&self) -> Public {
        match self {
            Self::Prompt(d) => d.key,
            Self::Paired(d) => d.key,
            #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "mac-login"))]
            Self::Login(d) => d.key,
        }
    }
}

pub type Conn = u32;
#[derive(PartialEq, Debug)]
pub enum Do {
    Send(Conn, Vec<u8>),
    /// `blame`: it did something no viewer of ours does. The door counts those.
    Close {
        conn: Conn,
        blame: bool,
    },
    /// This device has the place now: write it down, start to copy the screen.
    Seated(u32),
    /// And now it doesn't: stop.
    Left(u32),
    /// Press or click this. It was meant for what is there now.
    Input(Ask),
}

enum Step {
    Stranger,
    Known(Line, Mark),
    Asking(Line, Mark, bool),
    Seated(Line, Option<Desk>),
}
struct Desk {
    signed: Option<u64>,
    input: u64,
    /// It got the seat while a protected screen was up, and that is still up.
    holds: bool,
}
impl Desk {
    fn over(&self, now: u64, prompt: bool) -> bool {
        now >= self.input + AWAY || prompt && self.signed.is_some_and(|at| now > at + AWAY)
    }
}

/// Process numbers. When they differ only the pointer is over the served window.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Window {
    pub front: u32,
    pub served: u32,
}

/// What the arm must check on the ordinary desktop. Drag includes the last
/// up, never the first down. Alt and the Windows key count as a drag too.
/// Apart from releases the arm must still hold it itself in case the first
/// down failed or timed out.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    Front(u32),
    Over(u32),
    Drag,
}
struct One {
    step: Step,
    device: Option<Entry>,
    /// When the step has to be over. The last one goes on with every word.
    until: u64,
}

pub struct Hand {
    key: Key,
    devices: Vec<Entry>,
    open: BTreeMap<Conn, One>,
    stage: Stage,
    there: Option<(Kind, u64)>,
    protected: Option<Kind>,
    window: Option<Window>,
    held: Held,
    layout: String,
    size: (u16, u16),
    /// Since when neither anything was there nor anyone newly agreed.
    idle: u64,
}
impl Hand {
    pub fn new(key: Key) -> Hand {
        Hand {
            key, devices: vec![], open: BTreeMap::new(), stage: Stage::default(), there: None,
            protected: None, window: None, held: Held::default(), layout: String::new(), size: (1, 1), idle: 0,
        }
    }
    fn seat(&self) -> Option<(Conn, u32)> {
        self.open
            .iter()
            .find(|(_, one)| matches!(one.step, Step::Seated(..)))
            .and_then(|(conn, one)| Some((*conn, one.device.as_ref()?.id())))
    }

    /// Only a Desk seat can start the arm. A change of number, including
    /// to None, ends everything held on the old window.
    pub fn desk(&self) -> bool {
        self.open.values().any(|o| matches!(o.step, Step::Seated(_, Some(_))))
    }
    pub fn serving(&self) -> Option<(Screen, Window)> {
        self.desk().then_some(())?;
        Some((self.stage.window()?, self.window?))
    }
    pub fn opened(&mut self, conn: Conn, now: u64) -> Vec<Do> {
        if self.open.len() >= CROWD || self.open.contains_key(&conn) {
            return self.close(conn, false);
        }
        self.open.insert(conn, One { step: Step::Stranger, device: None, until: now + SOON });
        vec![]
    }
    pub fn closed(&mut self, conn: Conn) -> Vec<Do> {
        let mut out = self.close(conn, false);
        out.retain(|what| !matches!(what, Do::Close { .. }));
        out
    }
    fn close(&mut self, conn: Conn, blame: bool) -> Vec<Do> {
        let mut out = vec![Do::Close { conn, blame }];
        if let Some(One { step: Step::Seated(..), device: Some(device), .. }) = self.open.remove(&conn) {
            self.held = Held::default();
            out.push(Do::Left(device.id()));
        }
        out
    }
    fn expired(&self, one: &One, now: u64) -> bool {
        now >= one.until || matches!(&one.step, Step::Seated(_, Some(d)) if d.over(now, self.protected == Some(Kind::Prompt)))
    }
    /// Call it about once a second.
    pub fn tick(&mut self, now: u64) -> Vec<Do> {
        let late: Vec<_> = self
            .open
            .iter()
            .filter(|(_, one)| self.expired(one, now) ||
                matches!(one.step, Step::Seated(_, None)) && self.there.is_none() && now >= self.idle + AWAY)
            // Only a stranger is to blame. A person may take their time.
            .map(|(conn, one)| (*conn, matches!(one.step, Step::Stranger | Step::Known(..))))
            .collect();
        late.into_iter().flat_map(|(conn, blame)| self.close(conn, blame)).collect()
    }
    #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "mac-login"))]
    pub fn allow_login(&mut self, paired: Vec<LoginDevice>) -> Vec<Do> {
        self.replace(paired.into_iter().map(Entry::Login).collect())
    }
    pub fn windows(&mut self, list: &crate::allow::Grants, sid: Option<&str>, paired: Vec<PairedDevice>) -> Vec<Do> {
        let prompts = list.prompts().iter().filter(|d| {
            Some(d.owner.as_str()) == sid && paired.iter().any(|p| p.key == d.key)
        }).cloned().map(Entry::Prompt);
        let mut devices: Vec<_> = prompts.collect();
        devices.extend(paired.into_iter().map(Entry::Paired));
        self.replace(devices)
    }
    pub fn prompt(&self) -> Option<&crate::allow::Prompt> {
        let (conn, _) = self.seat()?;
        match self.open[&conn].device.as_ref()? {
            Entry::Prompt(d) => Some(d),
            _ => None,
        }
    }
    pub fn paired(&self) -> bool {
        self.open.values().any(|o| matches!(o.step, Step::Seated(..)) && matches!(o.device, Some(Entry::Paired(_))))
    }
    fn replace(&mut self, devices: Vec<Entry>) -> Vec<Do> {
        let stays = |one: &One| one.device.as_ref().is_none_or(|d| devices.contains(d));
        let gone: Vec<_> = self.open.iter().filter(|(_, one)| !stays(one)).map(|(conn, _)| *conn).collect();
        self.devices = devices;
        gone.into_iter().flat_map(|conn| self.close(conn, false)).collect()
    }

    /// A record from this connection.
    pub fn came(&mut self, conn: Conn, record: &[u8], now: u64) -> Vec<Do> {
        self.receive(conn, record, now, |_, _, _| {})
    }
    /// Like came, with a separate destination for the ordinary desktop.
    pub fn receive(&mut self, conn: Conn, record: &[u8], now: u64, arm: impl FnOnce(Screen, Target, Input)) -> Vec<Do> {
        let Some(one) = self.open.remove(&conn) else { return vec![] };
        let blame = vec![Do::Close { conn, blame: true }];
        if self.expired(&one, now) {
            // Too late, even if nobody has looked at the clock since.
            let blame = matches!(one.step, Step::Stranger | Step::Known(..));
            self.open.insert(conn, one);
            return self.close(conn, blame);
        }
        match one.step {
            Step::Stranger => {
                let keys: Vec<_> = self.devices.iter().map(Entry::key).collect();
                let Ok((i, back, line, mark)) = line::answer(record, &self.key, &keys) else { return blame };
                let device = Some(self.devices[i].clone());
                self.open.insert(conn, One { step: Step::Known(line, mark), device, until: now + SOON });
                vec![Do::Send(conn, back.to_vec())]
            }
            Step::Known(mut line, mark) => {
                let request = hear(&mut line, record);
                if matches!(request, Ok(Word::Ask(Ask::Paired))) {
                    // A key approved for prompts still has to ask explicitly for sign-in.
                    let Some(first) = &one.device else { return blame };
                    let Some(device) = self.devices.iter().find(|d| matches!(d, Entry::Paired(_)) && d.key() == first.key())
                        else { return blame };
                    return self.admit(conn, device.clone(), line, false, now);
                }
                let desk = matches!(request, Ok(Word::Desk));
                if !desk && !matches!(request, Ok(Word::Ask(Ask::Here))) { return blame; }
                if matches!(one.device, Some(Entry::Paired(_))) { return blame; }
                #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "mac-login"))]
                if let Some(device @ Entry::Login(_)) = one.device {
                    if desk { return blame; }
                    return self.admit(conn, device, line, false, now);
                }
                if let Some(Entry::Prompt(d)) = &one.device && d.person == person::Offer::Bare {
                    return self.admit(conn, Entry::Prompt(d.clone()), line, desk, now);
                }
                let Some(device) = one.device else { return blame };
                let older = self.stop_asking(device.key());
                self.open.insert(conn, One { step: Step::Asking(line, mark, desk), device: Some(device), until: now + PERSON });
                older
            }
            Step::Asking(mut line, mark, desk) => {
                let Ok(Word::Ask(Ask::Agreed(signature))) = hear(&mut line, record) else { return blame };
                let Some(device) = one.device else { return blame };
                let Entry::Prompt(grant) = &device else { return blame };
                let Ok(Some(signer)) = grant.person.person() else { return blame };
                if signer.agreed(&person::connecting(&mark), &signature).is_err() {
                    return blame;
                }
                self.admit(conn, device, line, desk, now)
            }
            Step::Seated(mut line, desk) => {
                let heard = hear(&mut line, record);
                self.open.insert(conn, One { step: Step::Seated(line, desk), until: now + SILENT, ..one });
                let ask = match heard {
                    Ok(Word::Input(screen, input)) => {
                        let Some((number, window)) = self.serving() else { return self.nothing(Why::Late) };
                        if number != screen || !self.there.is_some_and(|(kind, _)| kind.takes(&input)) {
                            return self.nothing(Why::Late);
                        }
                        let report = matches!(input, Input::Held(_));
                        let target = if self.held.keeps(now) {
                            Target::Drag
                        } else if window.front == window.served {
                            Target::Front(window.served)
                        } else {
                            Target::Over(window.served)
                        };
                        self.held.note(&input, now);
                        arm(screen, target, input);
                        if report { return self.tell(&Tell::Still); }
                        self.input(conn, now);
                        return vec![];
                    }
                    Ok(Word::Desk | Word::Ask(Ask::Here | Ask::Paired | Ask::Agreed(_))) | Err(_) => return self.close(conn, true),
                    Ok(Word::Ask(ask)) => ask,
                };
                let (w, h) = self.size;
                if matches!(self.there, Some((Kind::Keyboard, _))) && matches!(ask, Ask::Click { .. } | Ask::Turn { .. }) {
                    return vec![];
                }
                let outside = matches!(&ask, Ask::Click { at, .. } | Ask::Turn { at, .. } if at.x >= w || at.y >= h);
                if self.paired() && matches!(ask, Ask::Answer(..)) {
                    return self.refused();
                }
                if !outside && self.stage.takes(&ask) {
                    self.input(conn, now);
                    vec![Do::Input(ask)]
                } else if ask == Ask::Still {
                    self.tell(&Tell::Still)
                } else if matches!(ask, Ask::Drawn(_)) {
                    vec![]
                } else {
                    self.tell(&Tell::Nothing(Why::Late))
                }
            }
        }
    }

    fn stop_asking(&mut self, key: Public) -> Vec<Do> {
        let older = self.open.iter().find(|(_, o)| matches!(o.step, Step::Asking(..))
            && o.device.as_ref().is_some_and(|d| d.key() == key));
        let Some((&conn, _)) = older else { return vec![] };
        self.close(conn, false)
    }
    fn input(&mut self, conn: Conn, now: u64) {
        if let Step::Seated(_, Some(desk)) = &mut self.open.get_mut(&conn).unwrap().step {
            desk.input = now;
        }
    }
    fn admit(&mut self, conn: Conn, device: Entry, mut line: Line, desk: bool, now: u64) -> Vec<Do> {
        let mut out = vec![];
        if let Some((old, _)) = self.seat() {
            let one = &self.open[&old];
            let own = one.device.as_ref().is_some_and(|d| d.key() == device.key());
            let protected = matches!((&device, self.protected),
                (Entry::Prompt(_), Some(Kind::Prompt)) | (Entry::Paired(_), Some(Kind::Lock | Kind::SignIn)));
            let yields = matches!(&one.step, Step::Seated(_, Some(d)) if protected && !d.holds && now >= d.input + SOON);
            if own || yields || self.expired(one, now) {
                out = self.close(old, false);
            } else {
                let sealed = Tell::Busy.write().and_then(|said| line.seal(&said));
                out.extend(sealed.map(|sealed| Do::Send(conn, sealed)));
                out.push(Do::Close { conn, blame: false });
                return out;
            }
        }
        out.extend(self.stop_asking(device.key()));
        let signed = matches!(&device, Entry::Prompt(d) if d.person != person::Offer::Bare).then_some(now);
        let desk = desk.then_some(Desk { signed, input: now, holds: self.protected == Some(Kind::Prompt) });
        out.push(Do::Seated(device.id()));
        self.open.insert(conn, One { step: Step::Seated(line, desk), device: Some(device), until: now + SILENT });
        self.idle = now;
        out.extend(self.tell(&Tell::Ready));
        // Whatever is there begins anew for this one, at the next look.
        self.there = None;
        self.window = None;
        self.stage.look(None, true);
        out
    }

    /// What Windows shows now, looked at again: at every switch, and before
    /// every picture and every input.
    pub fn look(&mut self, there: Option<(Kind, u64)>, size: (u16, u16), switched: bool, now: u64) -> Vec<Do> {
        self.window = None;
        let there = there.filter(|(kind, _)| !kind.window());
        self.protected(there.map(|(kind, _)| kind));
        if self.there.is_some() {
            self.idle = now;
        }
        let there = there.filter(|(kind, _)| !self.paired() || matches!(kind, Kind::Lock | Kind::SignIn));
        let there = there.filter(|(kind, _)| self.prompt().is_none() || *kind == Kind::Prompt);
        if let Some(done) = self.expire_desk(now) {
            return done;
        }
        if !matches!(there, Some((Kind::Keyboard, _))) {
            self.layout.clear();
        }
        let grown = size != self.size;
        (self.there, self.size) = (there, size);
        self.begin(switched || grown)
    }
    fn protected(&mut self, kind: Option<Kind>) {
        self.protected = kind;
        if kind == Some(Kind::Prompt) { return; }
        for one in self.open.values_mut() {
            if let Step::Seated(_, Some(desk)) = &mut one.step { desk.holds = false; }
        }
    }
    fn expire_desk(&mut self, now: u64) -> Option<Vec<Do>> {
        let (conn, _) = self.seat()?;
        let one = &self.open[&conn];
        (matches!(one.step, Step::Seated(_, Some(_))) && self.expired(one, now)).then(|| self.close(conn, false))
    }
    /// Instead of look on the ordinary desktop. Check control for the key
    /// in prompt() before each input. Set switched if the display changed.
    /// Pass None for nothing served. On the protected desktop always use look.
    pub fn window(&mut self, window: impl Into<Option<Window>>, name: &str, control: bool, switched: bool, now: u64) -> Vec<Do> {
        self.protected(None);
        if let Some(done) = self.expire_desk(now) { return done; }
        if control && !switched && self.held.keeps(now) { return vec![]; }
        let Some(window) = window.into().filter(|w| control && self.desk() && w.front != 0 && w.served != 0) else {
            return self.look(None, self.size, switched, now);
        };
        let kind = if window.front == window.served { Kind::Front } else { Kind::Over };
        if self.window.is_none_or(|w| w.served != window.served) { self.layout = program(name); }
        self.window = Some(window);
        self.there = Some((kind, window.served.into()));
        self.size = (0, 0);
        self.begin(switched)
    }
    pub fn keyboard(&mut self, layout: &str, size: (u16, u16), output: u32, now: u64) -> Vec<Do> {
        let changed = self.layout != layout;
        if changed { self.layout = layout.to_owned(); }
        self.look(Some((Kind::Keyboard, output.into())), size, changed, now)
    }
    fn begin(&mut self, anew: bool) -> Vec<Do> {
        let before = self.stage.shows();
        let screen = self.stage.look(self.there, anew);
        if screen.is_some() || self.there.is_none() { self.held = Held::default(); }
        match (screen, self.there) {
            (Some(screen), Some((kind, _))) => {
                self.tell(&Tell::Begin { screen, kind, width: self.size.0, height: self.size.1, layout: self.layout.clone() })
            }
            _ if before && self.there.is_none() => self.tell(&Tell::Gone),
            _ => vec![],
        }
    }
    /// What has changed on the PC and hasn't gone out: a click there is late.
    pub fn unsent(&mut self, parts: Vec<Rect>) {
        self.stage.unsent(parts);
    }
    /// Which screen the next picture is of, if the viewer is ready for one.
    pub fn wants(&self) -> Option<Screen> {
        self.seat()?;
        self.stage.wants()
    }
    /// The parts that changed since the last picture. Nothing goes out if the
    /// screen has become another one while they were made.
    pub fn paint(&mut self, screen: Screen, parts: Vec<(Rect, Vec<u8>)>) -> Vec<Do> {
        if parts.is_empty() || self.wants() != Some(screen) {
            return vec![];
        }
        let rects: Vec<_> = parts.iter().map(|(rect, _)| *rect).collect();
        let (screen, picture) = self.stage.paint(&rects);
        let last = parts.len() - 1;
        parts
            .into_iter()
            .enumerate()
            .flat_map(|(i, (Rect(x, y, ..), jpeg))| self.tell(&Tell::Part { screen, picture, x, y, last: i == last, jpeg }))
            .collect()
    }
    pub fn nothing(&mut self, why: Why) -> Vec<Do> {
        self.tell(&Tell::Nothing(why))
    }
    /// Windows didn't take an input.
    pub fn refused(&mut self) -> Vec<Do> {
        self.tell(&Tell::Nothing(Why::Refused))
    }
    /// Something is there, but it can't be shown, so nothing about it can be done.
    pub fn unseen(&mut self) -> Vec<Do> {
        self.tell(&Tell::Nothing(Why::Unseen))
    }
    fn tell(&mut self, what: &Tell) -> Vec<Do> {
        let Some((conn, _)) = self.seat() else { return vec![] };
        let Some(One { step: Step::Seated(line, _), .. }) = self.open.get_mut(&conn) else { return vec![] };
        match what.write().and_then(|said| line.seal(&said)) {
            Ok(sealed) => vec![Do::Send(conn, sealed)],
            Err(_) => self.close(conn, false),
        }
    }
}
fn hear(line: &mut Line, record: &[u8]) -> crate::Result<Word> {
    Word::read(&line.open(record)?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        line::Dial,
        person::tests::Chip,
        say::{self, Spot},
    };

    /// A viewer as ours will be: everything it knows, and what it was told.
    pub struct Viewer {
        pub key: Key,
        pub chip: Chip,
        pub conn: Conn,
        dial: Option<Dial>,
        pub line: Option<(Line, Mark)>,
        pub told: Vec<Tell>,
    }
    impl Viewer {
        pub fn new(seed: u8) -> Viewer {
            Viewer { key: Key::new(), chip: Chip::new(seed), conn: 0, dial: None, line: None, told: vec![] }
        }
        pub fn first(&mut self, conn: Conn, pc: &Public) -> Vec<u8> {
            let (dial, first) = Dial::new(&self.key, pc).unwrap();
            (self.conn, self.dial, self.line, self.told) = (conn, Some(dial), None, vec![]);
            first.to_vec()
        }
        pub fn say(&mut self, ask: impl Into<Word>) -> Vec<u8> {
            self.line.as_mut().unwrap().0.seal(&ask.into().write().unwrap()).unwrap()
        }
        pub fn agree(&mut self) -> Vec<u8> {
            let signature = self.chip.sign(&person::connecting(&self.line.as_ref().unwrap().1));
            self.say(Ask::Agreed(signature))
        }
        /// Takes in what was sent to it.
        pub fn hear(&mut self, done: &[Do]) {
            for what in done {
                let Do::Send(conn, record) = what else { continue };
                if *conn != self.conn {
                    continue;
                }
                if let Some(dial) = self.dial.take() {
                    self.line = Some(dial.finish(record).unwrap());
                } else {
                    self.told.push(Tell::read(&self.line.as_mut().unwrap().0.open(record).unwrap()).unwrap());
                }
            }
        }
        /// All of it, up to the place.
        pub fn sit(&mut self, hand: &mut Hand, conn: Conn, now: u64) -> Vec<Do> {
            assert_eq!(hand.opened(conn, now), []);
            let first = self.first(conn, &hand.key.public);
            self.hear(&hand.came(conn, &first, now));
            let here = self.say(Ask::Here);
            hand.came(conn, &here, now);
            let agreed = self.agree();
            let (there, size) = (hand.there, hand.size);
            let mut done = hand.came(conn, &agreed, now);
            done.extend(hand.look(there, size, false, now));
            self.hear(&done);
            done
        }
    }
    const PROMPT: Option<(Kind, u64)> = Some((Kind::Prompt, 77));
    const SIZE: (u16, u16) = (1280, 800);
    fn closed(conn: Conn, blame: bool) -> Vec<Do> {
        vec![Do::Close { conn, blame }]
    }
    pub fn hand(viewers: &[&Viewer]) -> Hand {
        with_key(Key::new(), viewers)
    }
    pub fn with_key(key: Key, viewers: &[&Viewer]) -> Hand {
        let mut h = Hand::new(key);
        h.replace(viewers.iter().zip(1..).map(|(v, id)| prompt(id, v.key.public, &v.chip)).collect());
        h
    }

    fn prompt(id: u32, key: Public, chip: &Chip) -> Entry {
        use base64ct::{Base64, Encoding};
        Entry::Prompt(crate::allow::Prompt {
            id, key, name: "Phone".into(), owner: "A".into(),
            person: person::Offer::P256(Base64::encode_string(&chip.person().public)),
        })
    }

    const FRONT: Window = Window { front: 1, served: 1 };
    const OVER: Window = Window { front: 2, ..FRONT };

    fn request(h: &mut Hand, v: &mut Viewer, conn: Conn, ask: impl Into<Word>, now: u64) -> Vec<Do> {
        assert!(h.opened(conn, now).is_empty());
        let first = v.first(conn, &h.key.public);
        v.hear(&h.came(conn, &first, now));
        h.came(conn, &v.say(ask), now)
    }
    fn desk(h: &mut Hand, v: &mut Viewer, conn: Conn, now: u64) {
        assert!(request(h, v, conn, Word::Desk, now).is_empty());
        assert!(!h.desk());
        let agreed = v.agree();
        v.hear(&h.came(conn, &agreed, now));
        assert!(h.desk());
        assert_eq!(v.told, [Tell::Ready]);
    }
    fn late(h: &mut Hand, v: &mut Viewer, ask: impl Into<Word>) {
        let out = h.receive(v.conn, &v.say(ask), 1, |_, _, _| panic!("late input"));
        assert!(matches!(&out[..], [Do::Send(..)]));
        v.hear(&out);
        assert_eq!(v.told.pop(), Some(Tell::Nothing(Why::Late)));
    }

    #[test]
    fn desk_requires_prompt_approval_and_the_right_person() {
        let mut v = Viewer::new(1);
        let mut h = hand(&[]);
        h.windows(&Default::default(), Some("A"), vec![PairedDevice { key: v.key.public }]);
        assert_eq!(request(&mut h, &mut v, 1, Word::Desk, 0), closed(1, true));
        #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "mac-login"))]
        {
            h.allow_login(vec![LoginDevice { id: 1, key: v.key.public }]);
            assert_eq!(request(&mut h, &mut v, 2, Word::Desk, 0), closed(2, true));
        }
        let mut h = hand(&[&v]);
        for conn in 3..=4 {
            assert!(request(&mut h, &mut v, conn, Word::Desk, 0).is_empty());
            assert!(h.window(FRONT, "A", true, false, 0).is_empty());
            let wrong = Chip::new(9).sign(&person::connecting(&v.line.as_ref().unwrap().1));
            let ask = if conn == 3 { Word::Ask(Ask::Agreed(wrong)) } else { Word::Input(1, Input::Place(0, 0)) };
            assert_eq!(h.came(conn, &v.say(ask), 1), closed(conn, true));
            assert!(!h.desk());
        }
        desk(&mut h, &mut v, 5, 1);
        h.window(FRONT, "A", true, false, 1);
        assert_eq!(h.replace(vec![]), [Do::Close { conn: 5, blame: false }, Do::Left(1)]);
        assert!(h.serving().is_none());
    }

    #[test]
    fn no_window_without_desk_and_control() {
        let mut v = Viewer::new(1);
        let mut h = hand(&[&v]);
        v.sit(&mut h, 1, 0);
        for kind in [Kind::Front, Kind::Over] {
            assert!(h.look(Some((kind, 1)), SIZE, true, 0).is_empty());
        }
        assert!(h.window(FRONT, "A", true, false, 0).is_empty());
        h.closed(1);
        desk(&mut h, &mut v, 2, 0);
        assert!(h.window(FRONT, "A", false, false, 0).is_empty());
        assert!(h.window(Window { front: 0, ..FRONT }, "A", true, false, 0).is_empty());
        assert!(h.serving().is_none());
        v.hear(&h.window(FRONT, "A", true, false, 0));
        let (screen, _) = h.serving().unwrap();
        v.hear(&h.window(FRONT, "A", false, false, 1));
        assert_eq!(v.told.pop(), Some(Tell::Gone));
        late(&mut h, &mut v, Word::Input(screen, Input::Place(0, 0)));
        assert!(h.serving().is_none());
        assert!(h.look(Some((Kind::Lock, 1)), SIZE, true, 1).is_empty());
        assert_eq!(h.wants(), None);
    }

    #[test]
    fn only_this_window_and_only_its_input() {
        let mut v = Viewer::new(1);
        let mut h = hand(&[&v]);
        desk(&mut h, &mut v, 1, 0);
        let mut before = 0;
        for w in [FRONT, Window { front: 3, served: 3 }, FRONT, OVER, Window { served: 4, ..OVER }, OVER, OVER] {
            let name = format!("x\u{202e}\n{}", "é".repeat(100));
            let moved = h.window == Some(w);
            v.hear(&h.window(w, &name, true, moved, 1));
            let (screen, window) = h.serving().unwrap();
            assert_eq!(window, w);
            assert!(screen > before);
            let kind = if w.front == w.served { Kind::Front } else { Kind::Over };
            assert_eq!(v.told.pop(), Some(Tell::Begin {
                screen, kind, width: 0, height: 0, layout: format!("x{}", "é".repeat(58)),
            }));
            assert!(h.window(w, "other title", true, false, 1).is_empty());
            assert_eq!(h.serving(), Some((screen, w)));
            assert_eq!(h.layout, program(&name));
            if kind == Kind::Over {
                let other = Window { front: 9, ..w };
                assert!(h.window(other, &name, true, false, 1).is_empty());
                assert_eq!(h.serving(), Some((screen, other)));
                assert!(h.window(w, &name, true, false, 1).is_empty());
            }
            assert!(h.wants().is_none() && h.paint(screen, vec![(Rect(0,0,1,1), vec![1])]).is_empty());
            late(&mut h, &mut v, Ask::Answer(screen, true));
            late(&mut h, &mut v, Ask::Press(screen, say::Key::Enter));
            if before != 0 { late(&mut h, &mut v, Word::Input(before, Input::Place(0, 0))); }
            for input in say::tests::inputs().into_iter().chain([
                Input::Button { button: 3, down: false, modifiers: 0 },
                Input::Wheel { x: 0, y: -1, phase: 0, momentum: 2, modifiers: 0 },
                Input::Held(say::Down { buttons: 8, keys: vec![] }),
            ]) {
                let allowed = kind == Kind::Front || matches!(&input, Input::Place(..) | Input::Step(..)
                    | Input::Button { modifiers: 0, .. } | Input::Wheel { modifiers: 0, .. })
                    || matches!(&input, Input::Held(d) if d.keys.is_empty());
                let ask = Word::Input(screen, input);
                if allowed {
                    let mut got = None;
                    let out = h.receive(1, &v.say(ask.clone()), 1, |s, _, i| got = Some(Word::Input(s, i)));
                    assert_eq!(got, Some(ask));
                    v.hear(&out);
                } else {
                    late(&mut h, &mut v, ask);
                }
            }
            before = screen;
        }
        v.hear(&h.look(PROMPT, SIZE, true, 1));
        let screen = h.wants().unwrap();
        late(&mut h, &mut v, Word::Input(screen, Input::Place(0, 0)));
        late(&mut h, &mut v, Word::Input(before, Input::Place(0, 0)));
        late(&mut h, &mut v, Ask::Answer(screen, true));
    }

    fn send(h: &mut Hand, v: &mut Viewer, screen: Screen, input: Input, now: u64) -> Target {
        let mut got = None;
        let record = v.say(Word::Input(screen, input.clone()));
        v.hear(&h.receive(v.conn, &record, now, |s, target, i| {
            assert_eq!((s, i), (screen, input));
            got = Some(target);
        }));
        got.unwrap()
    }
    fn button(button: u8, down: bool) -> Input {
        Input::Button { button, down, modifiers: 0 }
    }

    #[test]
    fn a_drag_keeps_its_number_through_the_last_up() {
        for (w, target) in [(FRONT, Target::Front(1)), (OVER, Target::Over(1))] {
            let mut v = Viewer::new(1);
            let mut h = hand(&[&v]);
            desk(&mut h, &mut v, 1, 0);
            v.hear(&h.window(w, "A", true, false, 0));
            let (screen, _) = h.serving().unwrap();
            assert_eq!(send(&mut h, &mut v, screen, button(0, true), 1), target);
            let other = Window { front: 3, served: 3 };
            for new in [Some(other), Some(OVER), Some(FRONT), None] {
                assert!(h.window(new, "B", true, false, 2).is_empty());
                assert_eq!(h.serving(), Some((screen, w)));
                assert_eq!(h.layout, "A");
                assert_eq!(send(&mut h, &mut v, screen, Input::Step(2, 3), 2), Target::Drag);
            }
            let enter = Input::Physical { key: 40, down: true, modifiers: 0 };
            if w == FRONT {
                assert_eq!(send(&mut h, &mut v, screen, enter, 2), Target::Drag);
            } else {
                late(&mut h, &mut v, Word::Input(screen, enter));
            }
            assert_eq!(send(&mut h, &mut v, screen, button(4, true), 3), Target::Drag);
            assert_eq!(send(&mut h, &mut v, screen, button(0, false), 4), Target::Drag);
            assert!(h.window(None, "", true, false, 5).is_empty());
            assert_eq!(send(&mut h, &mut v, screen, button(4, false), 5), Target::Drag);
            assert_eq!(h.serving(), Some((screen, w)));
            v.hear(&h.window(other, "B", true, false, 6));
            let (next, _) = h.serving().unwrap();
            assert!(next > screen);
            assert_eq!(send(&mut h, &mut v, next, button(0, true), 6), Target::Front(3));
            v.hear(&h.window(None, "", true, false, 6));
            assert_eq!(send(&mut h, &mut v, next, button(0, false), 6), Target::Drag);
            v.hear(&h.window(None, "", true, false, 7));
            assert_eq!(v.told.pop(), Some(Tell::Gone));
        }
    }

    #[test]
    fn alt_and_the_windows_key_keep_a_switcher_open_and_shift_does_not() {
        let key = |key, down| Input::Physical { key, down, modifiers: 0 };
        for (held, keeps) in [(226, true), (230, true), (227, true), (231, true), (224, false), (225, false), (43, false)] {
            let mut v = Viewer::new(1);
            let mut h = hand(&[&v]);
            desk(&mut h, &mut v, 1, 0);
            v.hear(&h.window(FRONT, "A", true, false, 0));
            let (screen, _) = h.serving().unwrap();
            assert_eq!(send(&mut h, &mut v, screen, key(held, true), 1), Target::Front(1));
            v.hear(&h.window(None, "", true, false, 2));
            assert_eq!(h.serving().is_some(), keeps, "{held}");
            if !keeps { continue; }
            for down in [true, false] { assert_eq!(send(&mut h, &mut v, screen, key(43, down), 3), Target::Drag); }
            assert_eq!(send(&mut h, &mut v, screen, key(held, false), 4), Target::Drag);
            v.hear(&h.window(None, "", true, false, 5));
            assert_eq!((h.serving(), v.told.pop()), (None, Some(Tell::Gone)));
            // Without a word it ends as a drag does.
            v.hear(&h.window(FRONT, "A", true, false, 6));
            let (screen, _) = h.serving().unwrap();
            send(&mut h, &mut v, screen, key(held, true), 7);
            v.hear(&h.window(None, "", true, false, 3_007));
            assert_eq!(h.serving(), None);
        }
    }

    #[test]
    fn what_ends_a_drag_without_an_up() {
        for reason in ["control", "prompt", "lock", "closed", "display", "report", "silence"] {
            let mut v = Viewer::new(1);
            let mut h = hand(&[&v]);
            desk(&mut h, &mut v, 1, 0);
            v.hear(&h.window(FRONT, "A", true, false, 0));
            let (screen, _) = h.serving().unwrap();
            send(&mut h, &mut v, screen, button(0, true), 1);
            match reason {
                "control" => v.hear(&h.window(None, "", false, false, 2)),
                "prompt" => v.hear(&h.look(PROMPT, SIZE, false, 2)),
                "lock" => v.hear(&h.look(Some((Kind::Lock, 1)), SIZE, false, 2)),
                "closed" => assert_eq!(h.closed(1), [Do::Left(1)]),
                "display" => v.hear(&h.window(FRONT, "A", true, true, 2)),
                "report" => {
                    assert_eq!(send(&mut h, &mut v, screen, Input::Held(Default::default()), 2), Target::Drag);
                    v.hear(&h.window(None, "", true, false, 2));
                }
                "silence" => {
                    let held = Input::Held(say::Down { buttons: 1, keys: vec![] });
                    assert_eq!(send(&mut h, &mut v, screen, held, 3_000), Target::Drag);
                    assert!(h.window(OVER, "A", true, false, 5_999).is_empty());
                    v.hear(&h.window(OVER, "A", true, false, 6_000));
                }
                _ => unreachable!(),
            }
            assert_ne!(h.serving().map(|(s, _)| s), Some(screen), "{reason}");
            assert!(!h.held.dragging(6_000), "{reason}");
        }
    }

    #[test]
    fn a_quiet_desk_yields_only_for_the_screen_that_is_up() {
        let (mut a, mut b) = (Viewer::new(1), Viewer::new(2));
        for kind in [Kind::Prompt, Kind::Lock, Kind::SignIn] {
            let mut h = hand(&[&a, &b]);
            h.devices.push(Entry::Paired(PairedDevice { key: b.key.public }));
            desk(&mut h, &mut a, 1, 0);
            h.window(FRONT, "A", true, false, 0);
            let (screen, _) = h.serving().unwrap();
            h.came(1, &a.say(Word::Input(screen, Input::Place(0, 0))), 100);
            let mut try_seat = |h: &mut Hand, conn, now| {
                if kind != Kind::Prompt { return request(h, &mut b, conn, Ask::Paired, now); }
                assert!(request(h, &mut b, conn, Ask::Here, now).is_empty());
                h.came(conn, &b.agree(), now)
            };
            assert!(matches!(try_seat(&mut h, 2, SOON)[..], [Do::Send(..), Do::Close { .. }]));
            h.look(Some((kind, 1)), SIZE, true, SOON);
            assert!(matches!(try_seat(&mut h, 3, SOON + 99)[..], [Do::Send(..), Do::Close { .. }]));
            assert!(matches!(try_seat(&mut h, 4, SOON + 100)[..], [Do::Close { conn: 1, .. }, Do::Left(1), Do::Seated(_), _]));
            assert!(!h.desk());
        }
    }

    #[test]
    fn a_seat_given_for_a_prompt_holds_until_the_prompt_is_gone() {
        let (mut a, mut b) = (Viewer::new(1), Viewer::new(2));
        let mut h = hand(&[&a, &b]);
        desk(&mut h, &mut a, 1, 0);
        h.look(PROMPT, SIZE, true, 10_000);
        assert!(request(&mut h, &mut b, 2, Word::Desk, 10_100).is_empty());
        assert!(h.came(2, &b.agree(), 10_100).contains(&Do::Left(1)));
        for (conn, now) in [(3, 10_100 + SOON), (4, 10_100 + 2 * SOON)] {
            h.look(PROMPT, SIZE, true, now);
            assert!(request(&mut h, &mut a, conn, Word::Desk, now).is_empty());
            let out = h.came(conn, &a.agree(), now);
            assert!(matches!(out[..], [Do::Send(..), Do::Close { conn: c, blame: false }] if c == conn), "{out:?}");
        }
        // The next prompt finds a seat that was there before it.
        h.window(FRONT, "A", true, false, 21_000);
        h.look(PROMPT, SIZE, true, 22_000);
        assert!(request(&mut h, &mut a, 5, Word::Desk, 22_000).is_empty());
        assert!(h.came(5, &a.agree(), 22_000).contains(&Do::Left(2)));
    }

    #[test]
    fn a_seat_for_a_prompt_does_not_hold_the_lock_screen() {
        let (mut a, mut b) = (Viewer::new(1), Viewer::new(2));
        let mut h = hand(&[&a, &b]);
        h.devices.push(Entry::Paired(PairedDevice { key: b.key.public }));
        h.look(PROMPT, SIZE, true, 0);
        desk(&mut h, &mut a, 1, 0);
        h.look(Some((Kind::Lock, 1)), SIZE, true, 100);
        assert!(request(&mut h, &mut b, 2, Ask::Paired, SOON).contains(&Do::Left(1)));
    }

    #[test]
    fn one_key_can_change_its_request() {
        let (mut a, mut b) = (Viewer::new(1), Viewer::new(2));
        let mut h = hand(&[&a, &b]);
        h.devices.push(Entry::Paired(PairedDevice { key: a.key.public }));
        desk(&mut h, &mut a, 1, 0);
        h.window(FRONT, "A", true, false, 0);
        assert!(request(&mut h, &mut b, 2, Ask::Here, SOON).is_empty());
        assert!(matches!(h.came(2, &b.agree(), SOON)[..], [Do::Send(..), Do::Close { .. }]));
        assert!(matches!(request(&mut h, &mut a, 3, Ask::Paired, SOON)[..],
            [Do::Close { conn: 1, .. }, Do::Left(1), Do::Seated(0), _]));
        assert!(h.paired());
        assert!(h.window(FRONT, "A", true, false, SOON).is_empty());
        desk(&mut h, &mut a, 4, SOON);
        assert!(request(&mut h, &mut a, 5, Word::Desk, SOON).is_empty());
        let signature = a.agree();
        let out = request(&mut h, &mut a, 6, Ask::Paired, SOON);
        assert!(out.contains(&Do::Close { conn: 5, blame: false }));
        assert!(h.came(5, &signature, SOON).is_empty() && h.paired());
    }

    #[test]
    fn desk_input_and_agreement_expire_separately() {
        for (sign, active, already_up) in [(true, false, false), (true, true, false), (true, true, true), (false, true, false)] {
            let mut v = Viewer::new(1);
            let mut h = hand(&[&v]);
            if sign {
                desk(&mut h, &mut v, 1, 0);
            } else {
                let Entry::Prompt(d) = &mut h.devices[0] else { panic!() };
                d.person = person::Offer::Bare;
                assert_eq!(request(&mut h, &mut v, 1, Word::Desk, 0)[0], Do::Seated(1));
            }
            h.window(FRONT, "A", true, false, 0);
            let (screen, _) = h.serving().unwrap();
            for now in (ALIVE..AWAY).step_by(ALIVE as usize) {
                let input = if active { Input::Place(0, 0) } else { Input::Held(Default::default()) };
                let mut sent = false;
                h.receive(1, &v.say(Word::Input(screen, input)), now, |_, _, _| sent = true);
                assert!(sent);
                assert!(h.tick(now).is_empty());
            }
            let closed = [Do::Close { conn: 1, blame: false }, Do::Left(1)];
            if !active {
                assert_eq!(h.came(1, &v.say(Ask::Still), AWAY), closed);
                continue;
            }
            if already_up {
                h.look(PROMPT, SIZE, false, AWAY);
                assert!(h.wants().is_some());
                assert_eq!(h.tick(AWAY + 1), closed);
                continue;
            }
            assert!(h.tick(AWAY + 1).is_empty());
            let out = h.look(PROMPT, SIZE, false, AWAY + 1);
            if sign {
                assert_eq!(out, closed);
                assert!(h.wants().is_none());
            } else {
                assert!(h.wants().is_some());
            }
        }
    }

    #[cfg(feature = "win-login")]
    #[test]
    fn paired_cannot_follow_a_prompt_or_survive_removal() {
        let mut v = Viewer::new(1);
        let mut h = hand(&[&v]);
        let paired = PairedDevice { key: v.key.public };
        h.windows(&Default::default(), Some("A"), vec![paired.clone()]);
        h.opened(3, 0);
        let first = v.first(3, &h.key.public);
        v.hear(&h.came(3, &first, 0));
        assert_eq!(h.came(3, &v.say(Ask::Here), 0), closed(3, true));
        use crate::allow::login::{Change, Pairing};
        use base64ct::{Base64, Encoding};
        let mut list = crate::allow::Grants::default();
        list.update(Change::On("A"), |_| Some(vec![Pairing {
            name: "Phone".into(), key: v.key.public,
            person: person::Offer::P256(Base64::encode_string(&v.chip.person().public)),
        }])).unwrap();
        h.windows(&list, Some("A"), vec![paired]);
        v.sit(&mut h, 1, 0);
        assert!(!h.paired());
        h.closed(1);
        h.opened(2, 0);
        let first = v.first(2, &h.key.public);
        v.hear(&h.came(2, &first, 0));
        let here = v.say(Ask::Paired);
        v.hear(&h.came(2, &here, 0));
        assert!(h.paired());
        for kind in [Kind::SignIn, Kind::Lock] {
            h.look(Some((kind, 5)), SIZE, true, 1);
            let screen = h.wants().unwrap();
            h.look(PROMPT, SIZE, false, 1);
            assert_eq!(h.wants(), None);
            assert!(h.paint(screen, vec![(Rect(0,0,1,1), vec![1])]).is_empty());
            let out = h.came(2, &v.say(Ask::Press(screen, say::Key::Enter)), 2);
            assert!(!out.iter().any(|d| matches!(d, Do::Input(_))));
        }
        assert_eq!(h.windows(&list, Some("A"), vec![]), [Do::Close {conn: 2, blame: false}, Do::Left(0)]);
    }

    #[cfg(feature = "win-login")]
    #[test]
    fn a_prompt_needs_the_admin_snapshot_and_the_current_pairing_for_this_account() {
        use crate::allow::{Grants, login::{Change, Pairing}};
        use base64ct::{Base64, Encoding};
        for sign in [false, true] {
            let (mut v, mut later) = (Viewer::new(1), Viewer::new(2));
            let person = if sign { person::Offer::P256(Base64::encode_string(&v.chip.person().public)) }
                         else { person::Offer::Bare };
            let mut list = Grants::default();
            list.update(Change::On("A"), |_| Some(vec![Pairing {
                name: "Phone".into(), key: v.key.public, person: person.clone(),
            }])).unwrap();
            let mut h = hand(&[]);
            let a = PairedDevice { key: v.key.public };
            let b = PairedDevice { key: later.key.public };
            for (conn, sid, device) in [(1, Some("A"), &mut later), (2, Some("B"), &mut v)] {
                h.windows(&list, sid, vec![a.clone(), b.clone()]);
                h.opened(conn, 0);
                let first = device.first(conn, &h.key.public);
                device.hear(&h.came(conn, &first, 0));
                assert_eq!(h.came(conn, &device.say(Ask::Here), 0), closed(conn, true));
            }
            h.windows(&list, Some("A"), vec![a.clone(), b.clone()]);
            if sign {
                h.opened(4, 0);
                let first = v.first(4, &h.key.public);
                v.hear(&h.came(4, &first, 0));
                assert!(h.came(4, &v.say(Ask::Here), 0).is_empty());
                let wrong = later.chip.sign(&person::connecting(&v.line.as_ref().unwrap().1));
                assert_eq!(h.came(4, &v.say(Ask::Agreed(wrong)), 1), closed(4, true));
                assert!(h.seat().is_none());
            }
            h.opened(3, 0);
            let first = v.first(3, &h.key.public);
            v.hear(&h.came(3, &first, 0));
            let mut out = h.came(3, &v.say(Ask::Here), 0);
            if sign {
                assert!(out.is_empty() && h.seat().is_none());
                out = h.came(3, &v.agree(), 1);
            }
            assert!(matches!(out.first(), Some(Do::Seated(_))));
            h.look(Some((Kind::Lock, 0)), SIZE, true, 1);
            assert!(h.wants().is_none());
            h.look(PROMPT, SIZE, true, 2);
            let screen = h.wants().unwrap();
            assert!(matches!(h.windows(&list, Some("A"), vec![b])[..], [Do::Close { conn: 3, .. }, Do::Left(_)]));
            assert!(h.paint(screen, vec![(Rect(0, 0, 1, 1), vec![1])]).is_empty());
            assert!(h.came(3, &v.say(Ask::Answer(screen, true)), 3).is_empty());
        }
    }

    #[test]
    fn a_prompt_is_seen_and_answered() {
        let mut v = Viewer::new(1);
        let mut hand = hand(&[&v]);
        assert_eq!(hand.look(PROMPT, SIZE, true, 0), []);
        assert_eq!(hand.wants(), None);
        let done = v.sit(&mut hand, 5, 0);
        assert_eq!(done[0], Do::Seated(1));
        let Tell::Begin { screen, kind: Kind::Prompt, width: 1280, height: 800, .. } = v.told[1] else { panic!("{:?}", v.told) };
        assert_eq!(v.told[0], Tell::Ready);

        assert_eq!(hand.wants(), Some(screen));
        let parts = vec![(Rect(0, 0, 640, 800), vec![1; 100]), (Rect(640, 0, 640, 800), vec![2; 100])];
        v.hear(&hand.paint(screen, parts));
        let Tell::Part { picture, x: 640, last: true, .. } = v.told[3] else { panic!() };
        // The next picture waits until this one is drawn.
        assert_eq!(hand.wants(), None);
        let drawn = v.say(Ask::Drawn(picture));
        assert_eq!(hand.came(5, &drawn, 1), []);
        assert_eq!(hand.wants(), Some(screen));

        let click = Ask::Click { screen, at: Spot { picture, x: 9, y: 9 }, right: false, twice: false };
        for ask in [Ask::Answer(screen, true), Ask::Press(screen, say::Key::Tab), click] {
            let said = v.say(ask.clone());
            assert_eq!(hand.came(5, &said, 1), [Do::Input(ask)]);
        }
        // The prompt has gone. A late Yes does nothing and says so.
        v.hear(&hand.look(None, SIZE, true, 0));
        assert_eq!(v.told.pop(), Some(Tell::Gone));
        let said = v.say(Ask::Answer(screen, true));
        v.hear(&hand.came(5, &said, 1));
        assert_eq!(v.told.pop(), Some(Tell::Nothing(Why::Late)));
        assert_eq!((hand.wants(), hand.paint(screen, vec![(Rect(0, 0, 9, 9), vec![])])), (None, vec![]));
    }

    #[test]
    fn a_click_outside_or_on_something_new_does_nothing() {
        let mut v = Viewer::new(1);
        let mut hand = hand(&[&v]);
        hand.look(PROMPT, SIZE, true, 0);
        v.sit(&mut hand, 5, 0);
        let screen = hand.wants().unwrap();
        v.hear(&hand.paint(screen, vec![(Rect(0, 0, 1280, 800), vec![1])]));
        let Some(Tell::Part { picture, .. }) = v.told.pop() else { panic!() };
        let drawn = v.say(Ask::Drawn(picture));
        hand.came(5, &drawn, 0);
        let mut click = |hand: &mut Hand, x, y| {
            let said = v.say(Ask::Click { screen, at: Spot { picture, x, y }, right: false, twice: false });
            matches!(hand.came(5, &said, 0)[..], [Do::Input(_)])
        };
        assert!(click(&mut hand, 1279, 799) && !click(&mut hand, 1280, 9) && !click(&mut hand, 9, 800));
        // Changed on the PC, and the viewer can't know yet.
        hand.unsent(vec![Rect(100, 100, 50, 50)]);
        assert!(click(&mut hand, 9, 9) && !click(&mut hand, 120, 120));
        hand.unsent(vec![]);
        assert!(click(&mut hand, 120, 120));
    }

    #[test]
    fn a_word_that_comes_too_late_counts_for_nothing() {
        let mut v = Viewer::new(1);
        let mut hand = hand(&[&v]);
        v.sit(&mut hand, 5, 0);
        let still = v.say(Ask::Still);
        assert_eq!(hand.came(5, &still, SILENT), [Do::Close { conn: 5, blame: false }, Do::Left(1)]);
        hand.opened(6, 0);
        let first = v.first(6, &hand.key.public);
        assert_eq!(hand.came(6, &first, SOON), closed(6, true));
    }

    #[test]
    fn a_picture_that_was_begun_before_a_switch_stays_here() {
        let mut v = Viewer::new(1);
        let mut hand = hand(&[&v]);
        hand.look(PROMPT, SIZE, true, 0);
        v.sit(&mut hand, 1, 0);
        let screen = hand.wants().unwrap();
        hand.look(None, SIZE, true, 0);
        hand.look(PROMPT, SIZE, true, 0);
        assert_eq!(hand.paint(screen, vec![(Rect(0, 0, 9, 9), vec![1])]), []);
        assert_ne!(hand.wants(), Some(screen));
    }

    #[test]
    fn nothing_is_told_or_done_before_the_person_agreed() {
        let mut v = Viewer::new(1);
        let mut hand = hand(&[&v]);
        hand.look(PROMPT, SIZE, true, 0);
        // Each wrong turn at each step ends it, with the blame.
        type Turn = fn(&mut Viewer) -> Vec<u8>;
        let wrong: [(usize, Turn); 9] = [
            (0, |_| vec![0; 48]),
            (0, |_| vec![]),
            (1, |v| v.agree()),
            (1, |v| v.say(Ask::Answer(1, true))),
            (1, |_| vec![0; RECORD]),
            (2, |v| v.say(Ask::Here)),
            (2, |v| v.say(Ask::Answer(1, true))),
            (2, |v| v.say(Ask::Agreed(vec![]))),
            // Another person's finger.
            (2, |v| {
                let signature = Chip::new(9).sign(&person::connecting(&v.line.as_ref().unwrap().1));
                v.say(Ask::Agreed(signature))
            }),
        ];
        for (conn, (steps, turn)) in (10..).zip(wrong) {
            hand.opened(conn, 0);
            let first = v.first(conn, &hand.key.public);
            if steps > 0 {
                v.hear(&hand.came(conn, &first, 0));
            }
            if steps > 1 {
                let here = v.say(Ask::Here);
                assert_eq!(hand.came(conn, &here, 0), []);
            }
            assert_eq!((hand.look(None, SIZE, true, 0), hand.look(PROMPT, SIZE, true, 0)), (vec![], vec![]));
            let said = turn(&mut v);
            assert_eq!(hand.came(conn, &said, 0), closed(conn, true));
            assert_eq!(hand.came(conn, &said, 0), []);
        }
        assert!(hand.open.is_empty() && v.told.is_empty());
    }

    #[test]
    fn an_old_agreement_is_worth_nothing() {
        let mut v = Viewer::new(1);
        let mut hand = hand(&[&v]);
        hand.opened(1, 0);
        let first = v.first(1, &hand.key.public);
        v.hear(&hand.came(1, &first, 0));
        let (here, agreed) = (v.say(Ask::Here), v.agree());
        hand.came(1, &here, 0);
        assert_eq!(hand.came(1, &agreed, 0)[0], Do::Seated(1));
        // Everything that was recorded, once more.
        hand.opened(2, 0);
        assert!(matches!(hand.came(2, &first, 0)[..], [Do::Send(2, _)]));
        assert_eq!(hand.came(2, &here, 0), closed(2, true));
        assert_eq!(hand.seat(), Some((1, 1)));
    }

    #[test]
    fn strangers_take_no_place_and_go_soon() {
        let mut v = Viewer::new(1);
        let mut hand = hand(&[&v]);
        for conn in 0..CROWD as Conn {
            assert_eq!(hand.opened(conn, 0), []);
        }
        assert_eq!(hand.opened(99, 0), closed(99, false));
        assert_eq!(hand.tick(SOON - 1), []);
        assert_eq!(hand.tick(SOON).len(), CROWD);
        // Somebody repeats an old first message, all the time. Those go too.
        let first = v.first(1, &hand.key.public);
        for conn in 0..CROWD as Conn {
            hand.opened(conn, SOON);
            hand.came(conn, &first, SOON);
        }
        assert!(hand.tick(3 * SOON).iter().all(|d| matches!(d, Do::Close { blame: true, .. })));
        v.sit(&mut hand, 50, 3 * SOON);
        assert_eq!(hand.seat(), Some((50, 1)));
    }

    #[test]
    fn a_person_may_take_a_minute() {
        let mut v = Viewer::new(1);
        let mut hand = hand(&[&v]);
        for conn in [1, 2] {
            hand.opened(conn, 0);
            let first = v.first(conn, &hand.key.public);
            v.hear(&hand.came(conn, &first, 0));
            let here = v.say(Ask::Here);
            // A second try of the same device ends its first.
            assert_eq!(hand.came(conn, &here, 0), if conn == 1 { vec![] } else { closed(1, false) });
        }
        assert_eq!(hand.tick(PERSON - 1), []);
        assert_eq!(hand.tick(PERSON), closed(2, false));
    }

    #[test]
    fn the_place_goes_when_nobody_speaks() {
        let mut v = Viewer::new(1);
        let mut hand = hand(&[&v]);
        hand.look(PROMPT, SIZE, true, 0);
        v.sit(&mut hand, 1, 0);
        for now in (ALIVE..20 * SILENT).step_by(ALIVE as usize) {
            let still = v.say(Ask::Still);
            // It is told that the PC is there as well.
            v.hear(&hand.came(1, &still, now));
            assert_eq!((v.told.pop(), hand.tick(now)), (Some(Tell::Still), vec![]));
        }
        assert_eq!(hand.tick(21 * SILENT), [Do::Close { conn: 1, blame: false }, Do::Left(1)]);
    }

    #[test]
    fn a_prompt_much_later_needs_a_new_agreement() {
        let mut v = Viewer::new(1);
        let mut hand = hand(&[&v]);
        hand.look(PROMPT, SIZE, true, 0);
        v.sit(&mut hand, 1, 0);
        let mut last = 0u64;
        let mut still = |hand: &mut Hand, now: u64| {
            let mut done = vec![];
            while last < now && done.is_empty() {
                last = now.min(last + ALIVE);
                let still = v.say(Ask::Still);
                hand.came(1, &still, last);
                done = hand.tick(last);
            }
            assert_eq!(last, now);
            done
        };
        // A prompt that stays up for long is still the same one.
        assert_eq!(still(&mut hand, 2 * AWAY), []);
        hand.look(None, SIZE, true, 2 * AWAY);
        assert_eq!(still(&mut hand, 3 * AWAY - 1), []);
        // The next one within that time starts it anew.
        hand.look(PROMPT, SIZE, true, 3 * AWAY - 1);
        hand.look(None, SIZE, true, 3 * AWAY);
        assert_eq!(still(&mut hand, 4 * AWAY - 1), []);
        assert_eq!(still(&mut hand, 4 * AWAY), [Do::Close { conn: 1, blame: false }, Do::Left(1)]);
    }

    #[test]
    fn one_place() {
        let (mut a, mut b) = (Viewer::new(1), Viewer::new(2));
        let mut hand = hand(&[&a, &b]);
        a.sit(&mut hand, 1, 0);
        assert_eq!(b.sit(&mut hand, 2, 0).last(), Some(&Do::Close { conn: 2, blame: false }));
        assert_eq!(b.told, [Tell::Busy]);
        // The first again, after its network went away.
        let done = a.sit(&mut hand, 3, 0);
        assert_eq!(done[..3], [Do::Close { conn: 1, blame: false }, Do::Left(1), Do::Seated(1)]);
        assert_eq!(hand.closed(3), [Do::Left(1)]);
        assert_eq!(b.sit(&mut hand, 4, 0)[0], Do::Seated(2));
    }

    #[test]
    fn who_is_taken_off_the_list_is_gone_at_once() {
        let (mut a, b) = (Viewer::new(1), Viewer::new(2));
        let mut hand = hand(&[&a, &b]);
        a.sit(&mut hand, 1, 0);
        assert_eq!(hand.replace(hand.devices.clone()), []);
        assert_eq!(hand.replace(vec![prompt(2, b.key.public, &b.chip)]), [Do::Close { conn: 1, blame: false }, Do::Left(1)]);
        hand.opened(2, 0);
        let first = a.first(2, &hand.key.public);
        assert_eq!(hand.came(2, &first, 0), closed(2, true));
    }

    #[test]
    fn a_bad_record_ends_the_place() {
        let mut v = Viewer::new(1);
        for turn in [0, 1, 2] {
            let mut hand = hand(&[&v]);
            v.sit(&mut hand, 1, 0);
            let said = match turn {
                0 => vec![1; RECORD],
                1 => v.agree(),
                _ => v.line.as_mut().unwrap().0.seal(b"short").unwrap(),
            };
            assert_eq!(hand.came(1, &said, 0), [Do::Close { conn: 1, blame: true }, Do::Left(1)]);
        }
    }

    #[test]
    fn everything_a_viewer_says_looks_the_same() {
        let mut v = Viewer::new(1);
        let mut hand = hand(&[&v]);
        v.sit(&mut hand, 1, 0);
        let lengths: Vec<_> = say::tests::asks().into_iter().map(|ask| v.say(ask).len()).collect();
        assert!(lengths.iter().all(|&n| n == RECORD));
    }
}
