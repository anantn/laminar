//! Names from pairings and the administrator's snapshot for Windows prompts.
use crate::{Bad, Result, line::Public, person, sure};
use serde::{Deserialize, Serialize};

pub const PROMPTS: &str = "prompts.json";
/// The longest name, in bytes.
pub const NAME: usize = 120;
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

/// An administrator approved this paired key for permission prompts.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Prompt {
    pub id: u32,
    pub name: String,
    pub key: Public,
    pub owner: String,
    pub person: person::Offer,
}
/// The file that only administrators can write.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Grants {
    /// The next number. None is ever used twice, so the event log stays clear.
    next: u32,
    prompts: Vec<Prompt>,
}
impl Grants {
    /// A file that can't be read lets nobody in.
    pub fn read(bytes: &[u8]) -> Result<Grants> {
        let list: Grants = serde_json::from_slice(bytes).map_err(|_| Bad)?;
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
    pub fn prompts(&self) -> &[Prompt] { &self.prompts }
    pub fn entries(&self) -> impl Iterator<Item = (u32, &str)> {
        self.prompts.iter().map(|d| (d.id, d.name.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

#[cfg(any(all(any(target_os = "macos", target_os = "linux"), feature = "mac-login"), feature = "win-login"))]
pub mod login {
    use super::*;
    #[cfg(all(test, feature = "win-login"))]
    use crate::line::Key;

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
    impl Grants {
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
        use crate::person::tests::Chip;
        use base64ct::{Base64, Encoding};
        use person::Offer;
        let mut list = Grants::default();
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
        list = Grants::read(&list.write()).unwrap();
        list.update(Change::Clean, |_| Some(vec![device(b, Offer::Bare)])).unwrap();
        assert_eq!(list.prompts().len(), 1);
        assert_eq!(list.prompts()[0].key, b);
        list.update(Change::On("B"), |sid| Some(vec![device(if sid == "B" { c } else { b }, Offer::Bare)])).unwrap();
        list.update(Change::Off("A"), |sid| { assert_eq!(sid, "B"); Some(vec![device(c, Offer::Bare)]) }).unwrap();
        assert_eq!(list.prompts().len(), 1);
        assert_eq!(list.prompts()[0].owner, "B");
        list.update(Change::Off("B"), |_| panic!()).unwrap();
        assert!(list.prompts().is_empty());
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

/// The current controlling pairing, with the edges of the shared monitor
/// in physical pixels. One fixed-size write, no paths or names.
pub const SESSION: &str = "session";
pub fn session(key: &Public, edges: [i32; 4]) -> [u8; 48] {
    let mut bytes = [0; 48];
    bytes[..32].copy_from_slice(key);
    for (to, n) in bytes[32..].as_chunks_mut::<4>().0.iter_mut().zip(edges) { to.copy_from_slice(&n.to_le_bytes()); }
    bytes
}
