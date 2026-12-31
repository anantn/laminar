//! The list of computers this phone has paired with.
use anyhow::{Result, anyhow};
use laminar_live::{monitors::Monitor, tr};
use serde::{Deserialize, Serialize};
use std::{fs, io::{ErrorKind, Write}, path::{Path, PathBuf}, sync::Mutex};

/// A computer this phone has paired with, newest first in computers.json.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Computer {
    pub address: String,
    pub name: String,
    /// What the person calls it, if not that.
    pub nickname: String,
    pub saved: Vec<u8>,
    /// What its page in Kotlin sets. No screen chosen is the shared default.
    pub screen: Option<u32>,
    pub speakers: bool,
    /// Its sound doesn't play here. It does unless turned off.
    pub quiet: bool,
    /// Mb/s, 0 for automatic.
    pub limit: u32,
    /// The screens it offered when last connected, as bits, 0 for not known.
    pub screens: u32,
    /// Its own monitors then, and the id of the one to show, empty for the main one.
    pub monitors: Vec<Monitor>,
    pub monitor: String,
    /// The launchers it had then or when last asked, as id and name, and the id of the one to
    /// start in, empty for the desktop.
    pub launchers: Vec<(String, String)>,
    pub start: String,
    /// Up to four other addresses it has answered at, newest last. `address`
    /// stays the one it was paired at.
    pub worked: Vec<String>,
    /// A Mac, where a hardware keyboard's Ctrl is Command unless `control`.
    pub mac: bool,
    pub control: bool,
    /// Windows, whose lock screen this phone can be let into (Locked.kt).
    pub windows: bool,
    /// Its apps may open this microphone while they listen.
    pub microphone: bool,
}
fn read(dir: &Path) -> Result<Vec<Computer>> {
    match fs::read(dir.join("computers.json")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}
/// To look something up. Changes go through `change`.
pub fn load(dir: &Path) -> Vec<Computer> {
    read(dir).unwrap_or_default()
}

/// Every change of the list, a session's and a page's: made to what is saved now, one at a
/// time, so that none undoes another. A list that can't be read is an error, as it would be
/// written over. One that is broken is put aside as well, as Kotlin does with those it can't
/// read itself. The next try then starts a new list, and none put aside before is written over.
fn change<T>(dir: &Path, edit: impl FnOnce(&mut Vec<Computer>) -> T) -> Result<T> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let file = dir.join("computers.json");
    let mut all = read(dir).map_err(|e| {
        if e.is::<serde_json::Error>() {
            let names = (0..).map(|i| dir.join(if i == 0 { "computers.bad".into() } else { format!("computers.bad{i}") }));
            let _ = fs::rename(&file, names.into_iter().find(|f| !f.exists()).unwrap());
        }
        anyhow!(tr!("Couldn’t read your paired computers. Quit Laminar and open it again."))
    })?;
    let before = serde_json::to_vec(&all)?;
    let done = edit(&mut all);
    let after = serde_json::to_vec(&all)?;
    if after != before {
        let new = dir.join("computers.new");
        let mut out = fs::File::create(&new)?;
        out.write_all(&after)?;
        out.sync_all()?; // or the new name may stand on an empty file after a crash
        fs::rename(new, file)?;
    }
    Ok(done)
}

/// A page sets one thing of a computer.
pub fn set(dir: &Path, address: &str, key: &str, value: serde_json::Value) -> Result<()> {
    change(dir, |all| {
        // Removed since: nothing to set.
        let Some(c) = all.iter_mut().find(|c| c.address == address) else { return Ok(()) };
        let mut json = serde_json::to_value(&*c)?;
        json[key] = value;
        *c = serde_json::from_value(json)?;
        Ok(())
    })?
}
pub fn forget(dir: &Path, address: &str) -> Result<()> {
    change(dir, |all| all.retain(|c| c.address != address))
}

/// A session's own computer in the list.
pub struct Own {
    dir: PathBuf,
    address: String,
    /// Its pairing on file, None before the first.
    was: Option<Vec<u8>>,
}
/// The computer at `address`, new or saved, and the others, for a session.
pub fn take(dir: &Path, address: &str) -> Result<(Computer, Vec<Computer>, Own)> {
    let mut all = change(dir, |all| all.clone())?;
    let one = all.iter().position(|c| c.address == address).map(|i| all.remove(i));
    let own = Own { dir: dir.into(), address: address.into(), was: one.as_ref().map(|c| c.saved.clone()) };
    Ok((one.unwrap_or_else(|| Computer { address: address.into(), ..Default::default() }), all, own))
}
impl Own {
    /// Saves only what `edit` changes, and `saved`, its pairing: a page may have changed the
    /// rest. First in the list. A computer that was removed meanwhile stays removed, and
    /// a newer pairing stays unless this one is new too.
    pub fn save(&mut self, saved: &[u8], edit: impl FnOnce(&mut Computer)) -> Result<()> {
        let was = self.was.as_deref();
        let wrote = change(&self.dir, |all| {
            let mut c = match all.iter().position(|c| c.address == self.address) {
                Some(i) => all.remove(i),
                None if was.is_some() => return false,
                None => Computer { address: self.address.clone(), ..Default::default() },
            };
            if was != Some(saved) || c.saved.is_empty() {
                c.saved = saved.into();
            }
            edit(&mut c);
            all.insert(0, c);
            true
        })?;
        if wrote {
            self.was = Some(saved.into());
        }
        Ok(())
    }
}

#[test]
fn a_list_that_cannot_be_read_is_never_written_over() -> Result<()> {
    // What a session does with the list, from its start to the first picture.
    let connect = |dir: &Path, address: &str| -> Result<()> {
        take(dir, address)?.2.save(&[1], |_| ())
    };
    let dir = tempfile::tempdir()?;
    let (dir, file) = (dir.path(), dir.path().join("computers.json"));
    connect(dir, "one")?;
    connect(dir, "two")?;
    assert_eq!(load(dir).iter().map(|c| c.address.as_str()).collect::<Vec<_>>(), ["two", "one"]);
    let whole = fs::read(&file)?;
    let all: [&[u8]; 4] = [&whole[..whole.len() / 2], b"", &[0; 40], br#"[{"address":"one","limit":"much"}]"#];
    for (broken, aside) in all.into_iter().zip(["computers.bad", "computers.bad1", "computers.bad2", "computers.bad3"]) {
        fs::write(&file, broken)?;
        assert!(connect(dir, "three").is_err(), "a session went on without the list");
        assert_eq!(fs::read(dir.join(aside))?, broken);
        connect(dir, "three")?; // The phone can pair again.
    }
    fs::write(&file, b"[{")?;
    assert!(forget(dir, "three").is_err() && fs::read(dir.join("computers.bad4"))? == b"[{");
    // There, but not to be opened as a file.
    fs::create_dir(&file)?;
    assert!(take(dir, "three").is_err() && set(dir, "three", "limit", 5.into()).is_err() && file.exists());
    Ok(())
}

#[test]
fn a_page_and_an_ending_session_keep_each_others_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let dir = dir.path();
    let find = |address: &str| load(dir).into_iter().find(|c| c.address == address);
    for address in ["one", "two", "three"] {
        take(dir, address)?.2.save(&[1], |c| c.name = address.into())?;
    }
    let (_, _, mut session) = take(dir, "one")?;
    set(dir, "one", "nickname", "Study".into())?;
    forget(dir, "two")?;
    session.save(&[1], |c| c.microphone = true)?;
    let one = find("one").unwrap();
    assert_eq!((one.name.as_str(), one.nickname.as_str(), one.microphone), ("one", "Study", true));
    assert!(find("two").is_none(), "a removed computer came back");
    assert_eq!(load(dir)[0].address, "one");

    // Its own computer is removed, or paired again, while it ends.
    forget(dir, "one")?;
    session.save(&[1, 2], |c| c.quiet = true)?;
    assert!(find("one").is_none());
    take(dir, "one")?.2.save(&[3], |_| ())?;
    session.save(&[1], |c| c.quiet = true)?;
    assert_eq!(find("one").unwrap().saved, [3]);

    // A value that isn't one changes nothing, and neither does a computer that is gone.
    assert!(set(dir, "one", "limit", "much".into()).is_err());
    set(dir, "two", "limit", 5.into())?;
    assert_eq!(load(dir).len(), 2);

    // Many at once.
    std::thread::scope(|s| {
        s.spawn(|| for i in 0..100 { set(dir, "three", "limit", i.into()).unwrap() });
        s.spawn(|| for i in 0..100 { take(dir, &format!("new{i}")).unwrap().2.save(&[1], |_| ()).unwrap() });
        for _ in 0..500 { assert!(read(dir).is_ok()); }
    });
    assert_eq!((load(dir).len(), find("three").unwrap().limit), (102, 99));
    Ok(())
}
