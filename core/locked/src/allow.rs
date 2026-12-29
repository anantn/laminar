//! Letting a device in, and the list of those that are.
//!
//! The device shows four digits. The person types them into a window that an
//! administrator opened on the PC, and that has a port of its own only as long as
//! it is open. The two then swap keys directly (docs/pairing.md has the rules for
//! such codes). Windows also keeps a separate snapshot of prompt grants.
use crate::{
    Bad, Result,
    line::{Key, Public},
    person::{self, Person},
    sure,
};
use laminar_code::{HALF, Half, Keys, TAG, derive};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// The port of the PC's window, open only while a device is let in.
pub const JOIN: u16 = 8796;
/// The longest name, in bytes.
pub const NAME: usize = 120;
/// The longest record either side sends while a device is let in.
pub const RECORD: usize = 4096;
/// Devices on the list.
pub const MOST: usize = 8;
const PC: &[u8] = b"laminar/locked/1/pc";

fn device(name: &str) -> Vec<u8> {
    [&b"laminar/locked/1/device/"[..], name.as_bytes()].concat()
}
/// A name that fits, out of whatever the device is called.
pub fn name(like: &str) -> String {
    let mut name: String = like.chars().filter(|c| !c.is_control()).collect();
    name.truncate((0..=NAME).rev().find(|&n| name.is_char_boundary(n)).unwrap_or(0));
    if name.is_empty() { "A device".into() } else { name }
}
/// A name to show, once its device is let in: no character that can't be seen
/// or that turns the text around it.
pub fn shown(name: &str) -> String {
    let unseen = |c: char| matches!(c, '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}');
    let name: String = name.chars().filter(|&c| c == ' ' || c == '\u{2019}' || c.is_ascii_graphic() || c.is_alphanumeric() && !unseen(c)).collect();
    if name.trim().is_empty() { "A device".into() } else { name.trim().into() }
}
fn named(name: &str) -> bool {
    (1..=NAME).contains(&name.len()) && !name.chars().any(char::is_control)
}

#[derive(Serialize, Deserialize)]
struct Mine {
    key: Public,
    person: Person,
    agreed: Vec<u8>,
}
/// What the device keeps of the PC. It never takes another key for it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Pc {
    pub key: Public,
    pub name: String,
    pub port: u16,
}
fn seal<T: Serialize>(record: laminar_code::Record, what: &T) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(what).map_err(|_| Bad)?;
    sure(bytes.len() + TAG <= RECORD)?;
    Ok(record.seal(bytes))
}
fn open<T: DeserializeOwned>(record: laminar_code::Record, sealed: &[u8]) -> Result<T> {
    sure(sealed.len() <= RECORD)?;
    serde_json::from_slice(&record.open(sealed.to_vec()).map_err(|_| Bad)?).map_err(|_| Bad)
}

/// The device, while it shows its code. One code is for one try.
pub struct Asking(Half);
impl Asking {
    /// The first record: half an exchange, and the name in clear.
    pub fn new(code: &str, name: &str) -> Result<(Asking, Vec<u8>)> {
        sure(named(name) && laminar_code::valid(code))?;
        let (half, message) = laminar_code::begin(code.as_bytes(), false, &device(name), PC);
        Ok((Asking(half), [&message[..], name.as_bytes()].concat()))
    }
    /// The PC's half has come: someone typed a code there. The person at the
    /// device has to agree to what is given here, then [Typed::keys].
    pub fn typed(self, half: &[u8]) -> Result<Typed> {
        sure(half.len() == HALF)?;
        Ok(Typed(derive(&self.0.finish(half).map_err(|_| Bad)?, false)))
    }
}
pub struct Typed(Keys);
impl Typed {
    pub fn to_sign(&self) -> Vec<u8> {
        person::joining(&self.0.secret)
    }
    /// The device's keys, sealed. Only the PC where the right code was typed can
    /// open them.
    pub fn keys(self, key: &Key, person: Person, agreed: Vec<u8>) -> Result<(Waiting, Vec<u8>)> {
        let sealed = seal(self.0.tx, &Mine { key: key.public, person, agreed })?;
        Ok((Waiting(self.0.rx), sealed))
    }
}
pub struct Waiting(laminar_code::Record);
impl Waiting {
    /// The PC wrote the device down and says who it is.
    pub fn done(self, sealed: &[u8]) -> Result<Pc> {
        let pc: Pc = open(self.0, sealed)?;
        sure(named(&pc.name) && pc.port != 0)?;
        Ok(pc)
    }
}

/// The PC's window: a device asks. Its name is only what it says.
pub struct Request {
    pub name: String,
    half: Vec<u8>,
}
impl Request {
    pub fn read(first: &[u8]) -> Result<Request> {
        let (half, name) = first.split_at_checked(HALF).ok_or(Bad)?;
        let name = std::str::from_utf8(name).map_err(|_| Bad)?;
        sure(named(name))?;
        Ok(Request { name: name.into(), half: half.into() })
    }
    /// The person typed this. It is one try, whatever comes of it.
    pub fn typed(self, code: &str) -> Result<(Answered, Vec<u8>)> {
        sure(laminar_code::valid(code))?;
        let (half, message) = laminar_code::begin(code.as_bytes(), true, &device(&self.name), PC);
        let keys = derive(&half.finish(&self.half).map_err(|_| Bad)?, true);
        Ok((Answered { name: self.name, keys }, message))
    }
}
pub struct Answered {
    name: String,
    keys: Keys,
}
impl Answered {
    /// The device's keys. If they don't open, the code was wrong. Write the
    /// device down first, then send what [Joined::done] gives.
    pub fn keys(self, sealed: &[u8]) -> Result<Joined> {
        let mine: Mine = open(self.keys.rx, sealed)?;
        mine.person.sound()?;
        mine.person.agreed(&person::joining(&self.keys.secret), &mine.agreed)?;
        Ok(Joined { name: self.name, key: mine.key, person: mine.person, tx: self.keys.tx })
    }
}
pub struct Joined {
    pub name: String,
    pub key: Public,
    pub person: Person,
    tx: laminar_code::Record,
}
impl Joined {
    pub fn done(self, pc: &Pc) -> Result<Vec<u8>> {
        seal(self.tx, pc)
    }
}

/// One device that may use the protected desktop.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Allowed {
    pub id: u32,
    pub name: String,
    pub key: Public,
    pub person: Person,
    /// Whose sessions it may use: that person's Windows account (a SID).
    pub owner: String,
}
/// Only the Windows switch makes these. Older readers see just the code list.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Prompt {
    pub id: u32,
    pub name: String,
    pub key: Public,
    pub owner: String,
    pub person: person::Offer,
}
/// The file that only administrators can write.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
pub struct List {
    /// The next number. None is ever used twice, so the event log stays clear.
    next: u32,
    devices: Vec<Allowed>,
    // Even an empty array tells a Windows host the installed reader accepts person keys.
    #[serde(default)]
    #[cfg_attr(not(feature = "win-login"), serde(skip_serializing_if = "Vec::is_empty"))]
    prompts: Vec<Prompt>,
}
#[derive(Debug, PartialEq)]
pub struct Full;
impl List {
    /// A file that can't be read lets nobody in.
    pub fn read(bytes: &[u8]) -> Result<List> {
        let list: List = serde_json::from_slice(bytes).map_err(|_| Bad)?;
        sure(list.devices.len() <= MOST)?;
        sure(list.devices.iter().all(|d| d.id < list.next && !d.owner.is_empty() && d.person.sound().is_ok()))?;
        let mut seen = std::collections::BTreeSet::new();
        for d in &list.prompts {
            sure(d.id < list.next && !d.owner.is_empty() && named(&d.name) && shown(&d.name) == d.name)?;
            sure(crate::line::sound(&d.key) && seen.insert((&d.owner, d.key)))?;
            d.person.person()?;
        }
        Ok(list)
    }
    pub fn write(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).expect("plain data")
    }
    pub fn devices(&self) -> &[Allowed] {
        &self.devices
    }
    pub fn prompts(&self) -> &[Prompt] { &self.prompts }
    pub fn empty(&self) -> bool { self.devices.is_empty() && self.prompts.is_empty() }
    pub fn clear_codes(&mut self) { self.devices.clear(); }
    pub fn entries(&self) -> impl Iterator<Item = (u32, &str)> {
        self.devices.iter().map(|d| (d.id, d.name.as_str()))
            .chain(self.prompts.iter().map(|d| (d.id, d.name.as_str())))
    }
    /// The same key again takes its old line's place. Names decide nothing:
    /// every iPhone may call itself "iPhone".
    pub fn add(&mut self, joined: &Joined, owner: &str) -> std::result::Result<u32, Full> {
        self.devices.retain(|d| d.key != joined.key);
        if self.devices.len() >= MOST || self.next == u32::MAX {
            return Err(Full);
        }
        let id = self.next;
        self.next += 1;
        let (name, key, person) = (shown(&joined.name), joined.key, joined.person.clone());
        self.devices.push(Allowed { id, name, key, person, owner: owner.into() });
        Ok(id)
    }
    pub fn remove(&mut self, id: u32) {
        self.devices.retain(|d| d.id != id);
    }
    /// Those that may use what the console shows now: with nobody signed in
    /// all of them, otherwise only those of the person whose session it is.
    pub fn here(&self, signed_in: Option<&str>) -> Vec<crate::hand::Device> {
        self.devices
            .iter()
            .filter(|d| signed_in.is_none_or(|who| who == d.owner))
            .map(|d| crate::hand::Device { id: d.id, key: d.key, person: d.person.clone() })
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::person::tests::Chip;

    fn pc() -> Pc {
        Pc { key: [5; 32], name: "desk".into(), port: 47111 }
    }
    fn join(shown: &str, typed: &str, key: &Key, chip: &Chip) -> Result<(Joined, Waiting)> {
        let (asking, first) = Asking::new(shown, "Sam's Duo")?;
        let (answered, half) = Request::read(&first)?.typed(typed)?;
        let device = asking.typed(&half)?;
        let agreed = chip.sign(&device.to_sign());
        let (waiting, sealed) = device.keys(key, chip.person(), agreed)?;
        Ok((answered.keys(&sealed)?, waiting))
    }

    #[test]
    fn a_device_is_let_in_with_its_code() {
        let (key, chip) = (Key::new(), Chip::new(1));
        let (joined, waiting) = join("0482", "0482", &key, &chip).unwrap();
        assert_eq!((&joined.name[..], joined.key, &joined.person), ("Sam's Duo", key.public, &chip.person()));
        assert_eq!(waiting.done(&joined.done(&pc()).unwrap()), Ok(pc()));
        assert!(join("0482", "0483", &key, &chip).is_err());
        assert!(join("0482", "482", &key, &chip).is_err());
    }

    #[test]
    fn a_name_that_was_changed_on_the_way_opens_nothing() {
        let (asking, mut first) = Asking::new("0482", "Sam's Duo").unwrap();
        *first.last_mut().unwrap() = b'x';
        let (answered, half) = Request::read(&first).unwrap().typed("0482").unwrap();
        let device = asking.typed(&half).unwrap();
        let agreed = Chip::new(1).sign(&device.to_sign());
        let (_, sealed) = device.keys(&Key::new(), Chip::new(1).person(), agreed).unwrap();
        assert!(answered.keys(&sealed).is_err());
    }

    #[test]
    fn a_device_whose_person_did_not_agree_stays_out() {
        let (asking, first) = Asking::new("0482", "Duo").unwrap();
        let (answered, half) = Request::read(&first).unwrap().typed("0482").unwrap();
        let device = asking.typed(&half).unwrap();
        let agreed = Chip::new(2).sign(&device.to_sign());
        let (_, sealed) = device.keys(&Key::new(), Chip::new(1).person(), agreed).unwrap();
        assert!(answered.keys(&sealed).is_err());
    }

    #[test]
    fn requests_that_make_no_sense() {
        let (_, first) = Asking::new("0482", "Duo").unwrap();
        for bad in [&first[..HALF - 1], &first[..HALF], &[&first[..], b"\n"].concat(), &[&first[..], &[b'x'; NAME]].concat()] {
            assert!(Request::read(bad).is_err());
        }
        assert!(Asking::new("0482", "").is_err() && Asking::new("48x2", "Duo").is_err());
    }

    pub fn list() -> List {
        let mut list = List::default();
        for (seed, owner) in [(1, "S-1-5-21-1"), (2, "S-1-5-21-2")] {
            let (mut joined, _) = join("0482", "0482", &Key::new(), &Chip::new(seed)).unwrap();
            joined.name = format!("Device {seed}");
            list.add(&joined, owner).unwrap();
        }
        list
    }

    #[test]
    fn a_device_is_for_one_persons_sessions() {
        let list = list();
        let ids = |who| list.here(who).iter().map(|d| d.id).collect::<Vec<_>>();
        assert_eq!((ids(None), ids(Some("S-1-5-21-2")), ids(Some("S-1-5-21-3"))), (vec![0, 1], vec![1], vec![]));
    }

    #[test]
    fn a_device_allowed_by_code_cannot_take_the_mac_shortcut() {
        use crate::{hand::{Do, Hand, PERSON}, view::View};
        let (pc, key) = (Key::new(), Key::new());
        let (joined, _) = join("0482", "0482", &key, &Chip::new(1)).unwrap();
        let mut list = List::default();
        list.add(&joined, "S-1").unwrap();
        let (mut view, first) = View::login(&key, &pc.public, 0).unwrap();
        let mut hand = Hand::new(pc, list.here(Some("S-1")));
        #[cfg(all(target_os = "macos", feature = "mac-login"))]
        hand.allow_login(list.here(None), vec![crate::hand::LoginDevice { id: 7, key: key.public }]);
        hand.opened(1, 0);
        let out = hand.came(1, &first, 0);
        let [Do::Send(1, answer)] = &out[..] else { panic!() };
        let (here, _) = view.hear(answer, 0).unwrap();
        assert!(hand.came(1, &here.unwrap(), 0).is_empty());
        assert_eq!(hand.tick(PERSON), [Do::Close { conn: 1, blame: false }]);
    }

    #[test]
    fn every_entry_needs_a_person_who_can_sign() {
        let mut file = serde_json::to_value(list()).unwrap();
        file["devices"][0]["person"]["public"] = serde_json::json!([]);
        assert!(List::read(&serde_json::to_vec(&file).unwrap()).is_err());
        file["devices"][0].as_object_mut().unwrap().remove("person");
        assert!(List::read(&serde_json::to_vec(&file).unwrap()).is_err());
    }

    #[test]
    fn the_list_is_kept_and_a_spoiled_one_lets_nobody_in() {
        let mut list = list();
        assert_eq!(List::read(&list.write()), Ok(list.clone()));
        let text = String::from_utf8(list.write()).unwrap();
        for bad in ["", "{}", &text[..text.len() - 9], &text.replace("S-1-5-21-1", ""), &text.replace("\"next\": 2", "\"next\": 1")] {
            assert!(List::read(bad.as_bytes()).is_err(), "{bad}");
        }
        // Another device of the same name stands beside the first. The same key
        // again replaces its line, and no number comes back.
        let (mut joined, _) = join("0482", "0482", &Key::new(), &Chip::new(3)).unwrap();
        joined.name = "Device 1".into();
        let ids = |list: &List| list.devices().iter().map(|d| d.id).collect::<Vec<_>>();
        assert_eq!((list.add(&joined, "S-1-5-21-1"), ids(&list)), (Ok(2), vec![0, 1, 2]));
        assert_eq!((list.add(&joined, "S-1-5-21-1"), ids(&list)), (Ok(3), vec![0, 1, 3]));
        (0..3).for_each(|id| list.remove(id));
        assert_eq!(ids(&list), [3]);
        for i in 0..MOST {
            joined.name = format!("More {i}");
            joined.key = [i as u8; 32];
            assert_eq!(list.add(&joined, "S-1-5-21-1").is_ok(), i < MOST - 1);
        }
    }
    #[test]
    fn any_name_is_made_to_fit() {
        for like in ["", "\n", "Duo", &"é".repeat(100), &format!("{}é", "x".repeat(NAME - 1)), &"x".repeat(500)] {
            assert!(named(&name(like)), "{like}");
        }
        assert_eq!((name("Duo").as_str(), name("a\tb").as_str(), name("é").len()), ("Duo", "ab", 2));
        assert_eq!(name(&"é".repeat(100)).len(), NAME);
    }
    #[test]
    fn a_name_in_the_list_has_nothing_unseen() {
        for (like, is) in [("Sam's Duo", "Sam's Duo"), ("Zoë’s Mac", "Zoë’s Mac"), ("a\u{202E}b\u{200B}c\u{2066}", "abc"), ("\u{200B}\u{3164} ", "A device"), ("书房", "书房")] {
            assert_eq!(shown(like), is);
        }
    }
}

#[cfg(any(all(target_os = "macos", feature = "mac-login"), feature = "win-login"))]
pub mod login {
    use super::*;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct File {
        devices: Vec<Device>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Device {
        name: String,
        key: String,
    }

    pub fn read(bytes: &[u8]) -> Result<Vec<(Public, String)>> {
        sure(bytes.len() <= 16 * 1024)?;
        let mut seen = std::collections::BTreeSet::new();
        let file: File = serde_json::from_slice(bytes).map_err(|_| Bad)?;
        sure(file.devices.len() <= 16)?;
        file.devices.into_iter().map(|d| {
            sure(named(&d.name) && shown(&d.name) == d.name)?;
            let key = decode(&d.key)?;
            sure(crate::line::sound(&key) && seen.insert(key))?;
            Ok((key, d.name))
        }).collect()
    }

    // A different reader keeps the Mac file format strict even with both features.
    #[cfg(feature = "win-login")]
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct WindowsFile {
        devices: Vec<WindowsDevice>,
    }
    #[cfg(feature = "win-login")]
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct WindowsDevice {
        name: String,
        key: String,
        #[serde(default)]
        person: person::Offer,
    }
    #[cfg(feature = "win-login")]
    pub struct Pairing {
        pub name: String,
        pub key: Public,
        pub person: person::Offer,
    }

    #[cfg(feature = "win-login")]
    pub fn windows(bytes: &[u8]) -> Result<Vec<Pairing>> {
        sure(bytes.len() <= 16384)?;
        let file: WindowsFile = serde_json::from_slice(bytes).map_err(|_| Bad)?;
        sure(file.devices.len() <= 16)?;
        let mut seen = std::collections::BTreeSet::new();
        file.devices.into_iter().map(|d| {
            let key = decode(&d.key)?;
            sure(named(&d.name) && shown(&d.name) == d.name && crate::line::sound(&key) && seen.insert(key))?;
            if !d.person.pending() { d.person.person()?; }
            Ok(Pairing { key, name: d.name, person: d.person })
        }).collect()
    }

    #[cfg(feature = "win-login")]
    pub enum Change<'a> {
        On(&'a str),
        Off(&'a str),
        One(&'a str, Public),
        Clean,
    }

    #[cfg(feature = "win-login")]
    impl List {
        /// One snapshot per account, shared by pruning and copying. An unreadable
        /// file blocks use but isn't evidence that a person key should be forgotten.
        pub fn update(&mut self, change: Change, mut read: impl FnMut(&str) -> Option<Vec<Pairing>>) -> Result<()> {
            let mut owners = std::collections::BTreeSet::new();
            for d in &self.prompts { owners.insert(d.owner.clone()); }
            match change {
                Change::Off(sid) => {
                    owners.remove(sid);
                    self.prompts.retain(|d| d.owner != sid);
                }
                Change::On(sid) | Change::One(sid, _) => { owners.insert(sid.to_owned()); }
                Change::Clean => {}
            }
            for sid in owners {
                let only = match change {
                    Change::One(who, key) if who == sid => Some(key),
                    _ => None,
                };
                let Some(paired) = read(&sid) else { sure(only.is_none())?; continue };
                self.prompts.retain(|d| d.owner != sid || paired.iter().any(|p| p.key == d.key));
                if let Some(key) = only {
                    sure(paired.iter().filter(|p| p.key == key).count() == 1)?;
                } else if !matches!(change, Change::On(who) if who == sid) {
                    continue;
                }
                for p in paired {
                    if only.is_some_and(|key| key != p.key) { continue; }
                    if self.prompts.iter().any(|d| d.owner == sid && d.key == p.key) { continue; }
                    if p.person.pending() { sure(only.is_none())?; continue; }
                    p.person.person()?;
                    let id = self.next;
                    self.next = id.checked_add(1).ok_or(Bad)?;
                    self.prompts.push(Prompt { id, name: p.name, key: p.key, person: p.person, owner: sid.clone() });
                }
            }
            Ok(())
        }
    }

    #[cfg(feature = "win-login")]
    #[test]
    fn the_switch_copies_one_snapshot_and_never_edits_a_person() {
        use super::tests::list;
        use crate::person::tests::Chip;
        use base64ct::{Base64, Encoding};
        use person::Offer;
        let mut list = list();
        let codes = list.devices().to_vec();
        let (a, b, c) = (Key::new().public, Key::new().public, Key::new().public);
        let chip = |seed| Offer::P256(Base64::encode_string(&Chip::new(seed).person().public));
        let device = |key, person| Pairing { key, name: "Phone".into(), person };
        let mut reads = 0;
        list.update(Change::On("A"), |sid| {
            reads += 1;
            assert_eq!(sid, "A");
            Some(vec![device(a, chip(1)), device(b, Offer::Pending)])
        }).unwrap();
        assert_eq!(reads, 1);
        assert_eq!(list.prompts().len(), 1);
        let first = list.prompts()[0].clone();
        for change in [Offer::Bare, chip(2), Offer::Pending] {
            list.update(Change::One("A", a), |_| Some(vec![device(a, change.clone())])).unwrap();
            assert_eq!(list.prompts(), std::slice::from_ref(&first));
        }
        let now = |_: &str| Some(vec![device(a, Offer::Bare), device(b, Offer::Bare), device(c, Offer::Bare)]);
        list.update(Change::One("A", b), now).unwrap();
        assert_eq!(list.prompts().iter().map(|d| d.key).collect::<Vec<_>>(), [a, b]);
        assert_eq!(list.prompts()[0], first);
        assert!(list.clone().update(Change::One("A", c), |_| None).is_err());
        assert!(list.clone().update(Change::One("A", c), |_| Some(vec![])).is_err());
        assert!(list.clone().update(Change::One("A", c), |_| Some(vec![device(c, Offer::Bare), device(c, chip(2))])).is_err());
        list = List::read(&list.write()).unwrap();
        list.update(Change::Clean, |_| Some(vec![device(b, Offer::Bare)])).unwrap();
        assert_eq!(list.prompts().len(), 1);
        assert_eq!(list.prompts()[0].key, b);
        list.update(Change::On("B"), |sid| Some(vec![device(if sid == "B" { c } else { b }, Offer::Bare)])).unwrap();
        list.update(Change::Off("A"), |sid| { assert_eq!(sid, "B"); Some(vec![device(c, Offer::Bare)]) }).unwrap();
        assert_eq!(list.prompts().len(), 1);
        assert_eq!(list.prompts()[0].owner, "B");
        assert_eq!(list.devices(), codes);
        list.clear_codes();
        assert!(!list.empty() && list.devices().is_empty());
        list.update(Change::Off("B"), |_| panic!()).unwrap();
        assert!(list.empty());
    }

    #[cfg(feature = "win-login")]
    #[test]
    fn an_older_viewer_or_a_bad_chip_cannot_be_copied_as_bare() {
        use serde_json::json;
        let mut row = json!({"key":encode(&Key::new().public), "name":"Phone"});
        let file = |row: &serde_json::Value| json!({"devices":[row]}).to_string().into_bytes();
        assert!(windows(&file(&row)).unwrap()[0].person.pending());
        for invalid in [json!(null), json!({"P256":"AA=="}), json!({"Rsa":"A".repeat(540)}), json!("")] {
            row["person"] = invalid;
            assert!(windows(&file(&row)).is_err());
        }
        row["person"] = json!("Bare");
        assert!(windows(&file(&row)).is_ok());
        assert!(read(&file(&row)).is_err());
        assert!(windows(&json!({"devices":[row,row]}).to_string().into_bytes()).is_err());
    }

    #[test]
    fn accepts_only_whole_bounded_lists() {
        use serde_json::json;
        let device = || json!({"key": encode(&crate::line::Key::new().public), "name": "Phone"});
        let devices: Vec<_> = (0..17).map(|_| device()).collect();
        let list = |v: &[serde_json::Value]| json!({"devices": v}).to_string().into_bytes();
        assert_eq!(read(&list(&devices[..16])).unwrap().len(), 16);
        assert!(read(&list(&devices[..])).is_err());
        let mut large = list(&devices[..1]);
        large.resize(16385, b' ');
        assert!(read(&large).is_err());
        for invalid in [
            devices[0].clone(),
            json!({"key": encode(&[0; 32]), "name": "Zero"}),
            json!({"key": "bad", "name": "Bad"}),
            json!({"key": device()["key"], "name": "Bad\nname"}),
            json!({"key": device()["key"], "name": "Phone", "extra": true}),
        ] {
            assert!(read(&list(&[devices[0].clone(), invalid])).is_err());
        }
    }

    pub fn encode(key: &Public) -> String {
        let mut buf = [0; 44];
        let mut encoder = rsa::pkcs8::der::pem::Base64Encoder::new(&mut buf).unwrap();
        encoder.encode(key).unwrap();
        encoder.finish().unwrap().into()
    }

    pub fn decode(text: &str) -> Result<Public> {
        let mut key = [0; 32];
        let mut decoder = rsa::pkcs8::der::pem::Base64Decoder::new(text.as_bytes()).map_err(|_| Bad)?;
        decoder.decode(&mut key).map_err(|_| Bad)?;
        sure(decoder.is_finished() && encode(&key) == text)?;
        Ok(key)
    }
}
