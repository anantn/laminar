//! The list of computers this phone has paired with.
use anyhow::{Result, anyhow};
use laminar_live::{monitors::Monitor, tr};
use serde::{Deserialize, Serialize};
use std::{fs, io::{ErrorKind, Write}, path::Path};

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
/// To look something up. What is saved afterwards starts from `take`.
pub fn load(dir: &Path) -> Vec<Computer> {
    read(dir).unwrap_or_default()
}

pub fn store(dir: &Path, list: &[Computer]) -> Result<()> {
    let new = dir.join("computers.new");
    let mut file = fs::File::create(&new)?;
    file.write_all(&serde_json::to_vec(list)?)?;
    file.sync_all()?; // or the new name may stand on an empty file after a crash
    Ok(fs::rename(new, dir.join("computers.json"))?)
}

/// The computer at `address`, new or saved, and the others. A session saves both,
/// so a list that can't be read is an error here: it would be written over. One that
/// is broken is put aside as well, as Kotlin does with those it can't read itself. The
/// next try then starts a new list, and none put aside before is written over.
pub fn take(dir: &Path, address: &str) -> Result<(Computer, Vec<Computer>)> {
    let mut all = read(dir).map_err(|e| {
        if e.is::<serde_json::Error>() {
            let names = (0..).map(|i| dir.join(if i == 0 { "computers.bad".into() } else { format!("computers.bad{i}") }));
            let _ = fs::rename(dir.join("computers.json"), names.into_iter().find(|f| !f.exists()).unwrap());
        }
        anyhow!(tr!("Couldn’t read your paired computers. Quit Laminar and open it again."))
    })?;
    let one = match all.iter().position(|c| c.address == address) {
        Some(i) => all.remove(i),
        None => Computer { address: address.into(), ..Default::default() },
    };
    Ok((one, all))
}

#[test]
fn a_list_that_cannot_be_read_is_never_written_over() -> Result<()> {
    // What a session does with the list, from its start to the first picture.
    let connect = |dir: &Path, address: &str| -> Result<()> {
        let (one, others) = take(dir, address)?;
        store(dir, &[&[one], &others[..]].concat())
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
    // There, but not to be opened as a file.
    fs::remove_file(&file)?;
    fs::create_dir(&file)?;
    assert!(take(dir, "three").is_err() && file.exists());
    Ok(())
}
