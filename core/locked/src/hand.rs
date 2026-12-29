//! The hand's connections: from a stranger's first byte to an input that is
//! done. It says what to do and does nothing itself.
//!
//! A connection goes through three steps. A stranger has a few seconds to show
//! the first message of a device on the list. Then it has as long again to prove
//! that it is that device and no repetition ([Ask::Here]). Then its person has a
//! minute to agree ([Ask::Agreed]). A paired login has its own restricted seat.
use crate::{
    line::{self, Key, Line, Mark, Public},
    person::{self, Person},
    say::{Ask, Kind, Screen, Tell, UP, Why},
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

/// A device that may use this session's protected desktop.
#[derive(Clone, PartialEq)]
pub struct Device {
    /// Its number on the list, for the event log.
    pub id: u32,
    pub key: Public,
    pub person: Person,
}

#[cfg(all(feature = "win-login", any(windows, test)))]
#[derive(Clone, PartialEq)]
pub struct PairedDevice {
    pub key: Public,
}

/// Only the login window can use an ordinary pairing.
#[cfg(all(target_os = "macos", feature = "mac-login"))]
#[derive(Clone, PartialEq)]
pub struct LoginDevice {
    pub id: u32,
    pub key: Public,
}

#[derive(Clone, PartialEq)]
enum Entry {
    Signed(Device),
    #[cfg(all(feature = "win-login", any(windows, test)))]
    Prompt(crate::allow::Prompt),
    #[cfg(all(feature = "win-login", any(windows, test)))]
    Paired(PairedDevice),
    #[cfg(all(target_os = "macos", feature = "mac-login"))]
    Login(LoginDevice),
}
impl Entry {
    fn id(&self) -> u32 {
        match self {
            Self::Signed(d) => d.id,
            #[cfg(all(feature = "win-login", any(windows, test)))]
            Self::Prompt(d) => d.id,
            #[cfg(all(feature = "win-login", any(windows, test)))]
            Self::Paired(_) => 0,
            #[cfg(all(target_os = "macos", feature = "mac-login"))]
            Self::Login(d) => d.id,
        }
    }
    fn key(&self) -> Public {
        match self {
            Self::Signed(d) => d.key,
            #[cfg(all(feature = "win-login", any(windows, test)))]
            Self::Prompt(d) => d.key,
            #[cfg(all(feature = "win-login", any(windows, test)))]
            Self::Paired(d) => d.key,
            #[cfg(all(target_os = "macos", feature = "mac-login"))]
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
    Asking(Line, Mark),
    Seated(Line),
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
    size: (u16, u16),
    /// Since when neither anything was there nor anyone newly agreed.
    idle: u64,
}
impl Hand {
    pub fn new(key: Key, devices: Vec<Device>) -> Hand {
        let devices = devices.into_iter().map(Entry::Signed).collect();
        Hand { key, devices, open: BTreeMap::new(), stage: Stage::default(), there: None, size: (1, 1), idle: 0 }
    }
    fn seat(&self) -> Option<(Conn, u32)> {
        self.open
            .iter()
            .find(|(_, one)| matches!(one.step, Step::Seated(_)))
            .and_then(|(conn, one)| Some((*conn, one.device.as_ref()?.id())))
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
        if let Some(One { step: Step::Seated(_), device: Some(device), .. }) = self.open.remove(&conn) {
            out.push(Do::Left(device.id()));
        }
        out
    }
    /// Call it about once a second.
    pub fn tick(&mut self, now: u64) -> Vec<Do> {
        let late: Vec<_> = self
            .open
            .iter()
            .filter(|(_, one)| {
                let over = matches!(one.step, Step::Seated(_)) && self.there.is_none() && now >= self.idle + AWAY;
                now >= one.until || over
            })
            // Only a stranger is to blame. A person may take their time.
            .map(|(conn, one)| (*conn, matches!(one.step, Step::Stranger | Step::Known(..))))
            .collect();
        late.into_iter().flat_map(|(conn, blame)| self.close(conn, blame)).collect()
    }
    /// The list has changed. Whoever isn't on it any more is gone at once.
    pub fn allow(&mut self, devices: Vec<Device>) -> Vec<Do> {
        self.replace(devices.into_iter().map(Entry::Signed).collect())
    }
    #[cfg(all(target_os = "macos", feature = "mac-login"))]
    pub fn allow_login(&mut self, signed: Vec<Device>, paired: Vec<LoginDevice>) -> Vec<Do> {
        // If a key appears twice, always ask for the signature.
        let mut devices: Vec<_> = paired.into_iter()
            .filter(|p| !signed.iter().any(|d| d.key == p.key))
            .map(Entry::Login).collect();
        devices.extend(signed.into_iter().map(Entry::Signed));
        self.replace(devices)
    }
    #[cfg(all(feature = "win-login", any(windows, test)))]
    pub fn allow_windows(&mut self, code: Vec<Device>, paired: Vec<PairedDevice>) -> Vec<Do> {
        self.replace(code.into_iter().map(Entry::Signed).chain(paired.into_iter().map(Entry::Paired)).collect())
    }
    #[cfg(all(feature = "win-login", any(windows, test)))]
    pub fn windows(&mut self, list: &crate::allow::List, sid: Option<&str>, paired: Vec<PairedDevice>) -> Vec<Do> {
        let code = list.here(sid).into_iter().map(Entry::Signed);
        let prompts = list.prompts().iter().filter(|d| {
            Some(d.owner.as_str()) == sid && paired.iter().any(|p| p.key == d.key)
        }).cloned().map(Entry::Prompt);
        let mut devices: Vec<_> = code.chain(prompts).collect();
        devices.extend(paired.into_iter().map(Entry::Paired));
        self.replace(devices)
    }
    #[cfg(all(feature = "win-login", any(windows, test)))]
    pub fn prompt(&self) -> Option<&crate::allow::Prompt> {
        let (conn, _) = self.seat()?;
        match self.open[&conn].device.as_ref()? {
            Entry::Prompt(d) => Some(d),
            _ => None,
        }
    }
    #[cfg(all(feature = "win-login", any(windows, test)))]
    pub fn paired(&self) -> bool {
        self.open.values().any(|o| matches!(o.step, Step::Seated(_)) && matches!(o.device, Some(Entry::Paired(_))))
    }
    fn replace(&mut self, devices: Vec<Entry>) -> Vec<Do> {
        let stays = |one: &One| one.device.as_ref().is_none_or(|d| devices.contains(d));
        let gone: Vec<_> = self.open.iter().filter(|(_, one)| !stays(one)).map(|(conn, _)| *conn).collect();
        self.devices = devices;
        gone.into_iter().flat_map(|conn| self.close(conn, false)).collect()
    }

    /// A record from this connection.
    pub fn came(&mut self, conn: Conn, record: &[u8], now: u64) -> Vec<Do> {
        let Some(one) = self.open.remove(&conn) else { return vec![] };
        let blame = vec![Do::Close { conn, blame: true }];
        if now >= one.until {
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
                #[cfg(all(feature = "win-login", any(windows, test)))]
                if matches!(request, Ok(Ask::Paired)) {
                    // A key in both lists must explicitly choose the restricted seat.
                    let Some(first) = &one.device else { return blame };
                    let Some(device) = self.devices.iter().find(|d| matches!(d, Entry::Paired(_)) && d.key() == first.key())
                        else { return blame };
                    return self.admit(conn, device.clone(), line, now);
                }
                if !matches!(request, Ok(Ask::Here)) { return blame; }
                #[cfg(all(feature = "win-login", any(windows, test)))]
                if matches!(one.device, Some(Entry::Paired(_))) { return blame; }
                #[cfg(all(target_os = "macos", feature = "mac-login"))]
                if let Some(device @ Entry::Login(_)) = one.device {
                    return self.admit(conn, device, line, now);
                }
                #[cfg(all(feature = "win-login", any(windows, test)))]
                if let Some(Entry::Prompt(d)) = &one.device && d.person == person::Offer::Bare {
                    return self.admit(conn, Entry::Prompt(d.clone()), line, now);
                }
                // It is that device, so an older try of its own is over.
                let id = one.device.as_ref().map(Entry::id);
                let older: Vec<_> = self
                    .open
                    .iter()
                    .filter(|(_, o)| matches!(o.step, Step::Asking(..)) && o.device.as_ref().map(Entry::id) == id)
                    .map(|(conn, _)| *conn)
                    .collect();
                self.open.insert(conn, One { step: Step::Asking(line, mark), device: one.device, until: now + PERSON });
                older.into_iter().flat_map(|conn| self.close(conn, false)).collect()
            }
            Step::Asking(mut line, mark) => {
                let Ok(Ask::Agreed(signature)) = hear(&mut line, record) else { return blame };
                let Some(device) = one.device else { return blame };
                let signer = match &device {
                    Entry::Signed(d) => d.person.clone(),
                    #[cfg(all(feature = "win-login", any(windows, test)))]
                    Entry::Prompt(d) => match d.person.person() {
                        Ok(Some(person)) => person,
                        _ => return blame,
                    },
                    #[cfg(any(all(feature = "win-login", any(windows, test)), all(target_os = "macos", feature = "mac-login")))]
                    _ => return blame,
                };
                if signer.agreed(&person::connecting(&mark), &signature).is_err() {
                    return blame;
                }
                self.admit(conn, device, line, now)
            }
            Step::Seated(mut line) => {
                let heard = hear(&mut line, record);
                let id = one.device.as_ref().map(Entry::id);
                let ask = match heard {
                    Ok(Ask::Here | Ask::Paired | Ask::Agreed(_)) | Err(_) => {
                        let mut out = blame;
                        out.extend(id.map(Do::Left));
                        return out;
                    }
                    Ok(ask) => ask,
                };
                self.open.insert(conn, One { step: Step::Seated(line), until: now + SILENT, ..one });
                let (w, h) = self.size;
                let outside = matches!(&ask, Ask::Click { at, .. } | Ask::Turn { at, .. } if at.x >= w || at.y >= h);
                #[cfg(all(feature = "win-login", any(windows, test)))]
                if self.paired() && matches!(ask, Ask::Answer(..)) {
                    return self.refused();
                }
                if !outside && self.stage.takes(&ask) {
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

    fn admit(&mut self, conn: Conn, device: Entry, mut line: Line, now: u64) -> Vec<Do> {
        let mut out = vec![];
        match self.seat() {
            // Its own old connection, which may not know yet that it is dead.
            Some((old, _)) if self.open[&old].device.as_ref() == Some(&device) => out = self.close(old, false),
            Some(_) => {
                let sealed = Tell::Busy.write().and_then(|said| line.seal(&said));
                out.extend(sealed.map(|sealed| Do::Send(conn, sealed)));
                out.push(Do::Close { conn, blame: false });
                return out;
            }
            None => {}
        }
        out.push(Do::Seated(device.id()));
        self.open.insert(conn, One { step: Step::Seated(line), device: Some(device), until: now + SILENT });
        self.idle = now;
        out.extend(self.tell(&Tell::Ready));
        // Whatever is there begins anew for this one, at the next look.
        self.there = None;
        self.stage.look(None, true);
        out
    }

    /// What Windows shows now, looked at again: at every switch, and before
    /// every picture and every input.
    pub fn look(&mut self, there: Option<(Kind, u64)>, size: (u16, u16), switched: bool, now: u64) -> Vec<Do> {
        if self.there.is_some() {
            self.idle = now;
        }
        #[cfg(all(feature = "win-login", any(windows, test)))]
        let there = there.filter(|(kind, _)| !self.paired() || matches!(kind, Kind::Lock | Kind::SignIn));
        #[cfg(all(feature = "win-login", any(windows, test)))]
        let there = there.filter(|(kind, _)| self.prompt().is_none() || *kind == Kind::Prompt);
        let grown = size != self.size;
        (self.there, self.size) = (there, size);
        self.begin(switched || grown)
    }
    fn begin(&mut self, anew: bool) -> Vec<Do> {
        let before = self.stage.shows();
        match (self.stage.look(self.there, anew), self.there) {
            (Some(screen), Some((kind, _))) => {
                self.tell(&Tell::Begin { screen, kind, width: self.size.0, height: self.size.1 })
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
        let Some(One { step: Step::Seated(line), .. }) = self.open.get_mut(&conn) else { return vec![] };
        match what.write().and_then(|said| line.seal(&said)) {
            Ok(sealed) => vec![Do::Send(conn, sealed)],
            Err(_) => self.close(conn, false),
        }
    }
}
fn hear(line: &mut Line, record: &[u8]) -> crate::Result<Ask> {
    Ask::read(&line.open(record)?)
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
        pub fn device(&self, id: u32) -> Device {
            Device { id, key: self.key.public, person: self.chip.person() }
        }
        pub fn first(&mut self, conn: Conn, pc: &Public) -> Vec<u8> {
            let (dial, first) = Dial::new(&self.key, pc).unwrap();
            (self.conn, self.dial, self.line, self.told) = (conn, Some(dial), None, vec![]);
            first.to_vec()
        }
        pub fn say(&mut self, ask: Ask) -> Vec<u8> {
            self.line.as_mut().unwrap().0.seal(&ask.write().unwrap()).unwrap()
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
        let devices = viewers.iter().zip(1..).map(|(v, id)| v.device(id)).collect();
        Hand::new(Key::new(), devices)
    }

    #[cfg(feature = "win-login")]
    #[test]
    fn paired_cannot_follow_a_prompt_or_survive_removal() {
        let mut v = Viewer::new(1);
        let mut h = hand(&[&v]);
        let paired = PairedDevice { key: v.key.public };
        h.allow_windows(vec![], vec![paired.clone()]);
        h.opened(3, 0);
        let first = v.first(3, &h.key.public);
        v.hear(&h.came(3, &first, 0));
        assert_eq!(h.came(3, &v.say(Ask::Here), 0), closed(3, true));
        h.allow_windows(vec![v.device(1)], vec![paired.clone()]);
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
        assert_eq!(h.allow_windows(vec![v.device(1)], vec![]), [Do::Close {conn: 2, blame: false}, Do::Left(0)]);
    }

    #[cfg(feature = "win-login")]
    #[test]
    fn a_prompt_needs_the_admin_snapshot_and_the_current_pairing_for_this_account() {
        use crate::allow::{List, login::{Change, Pairing}};
        use base64ct::{Base64, Encoding};
        for sign in [false, true] {
            let (mut v, mut later) = (Viewer::new(1), Viewer::new(2));
            let person = if sign { person::Offer::P256(Base64::encode_string(&v.chip.person().public)) }
                         else { person::Offer::Bare };
            let mut list = List::default();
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
        let Tell::Begin { screen, kind: Kind::Prompt, width: 1280, height: 800 } = v.told[1] else { panic!("{:?}", v.told) };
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
        assert_eq!(hand.allow(vec![a.device(1), b.device(2)]), []);
        assert_eq!(hand.allow(vec![b.device(2)]), [Do::Close { conn: 1, blame: false }, Do::Left(1)]);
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
