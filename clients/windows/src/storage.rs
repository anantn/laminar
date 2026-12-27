//! Lock the neighbour: replacing the data file changes the file a lock belongs to.
use anyhow::Result;
use serde::{Serialize, de::DeserializeOwned};
use std::{fs::{self, File}, io::{ErrorKind, Write}, path::Path};

pub fn lock(path: &Path) -> Result<File> {
    let file = File::options().read(true).write(true).create(true).truncate(false).open(path.with_extension("lock"))?;
    file.lock()?;
    Ok(file)
}

pub fn change<T: Default + DeserializeOwned + Serialize>(path: &Path, edit: impl FnOnce(&mut T)) -> Result<T> {
    let _lock = lock(path)?;
    let mut data = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == ErrorKind::NotFound => T::default(),
        Err(e) => return Err(e.into()),
    };
    let before = serde_json::to_vec(&data)?;
    edit(&mut data);
    let after = serde_json::to_vec(&data)?;
    if after != before {
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        file.write_all(&after)?;
        file.persist(path)?;
    }
    Ok(data)
}

pub fn computers(path: &Path, edit: impl FnOnce(&mut Vec<super::Computer>)) -> Result<Vec<super::Computer>> {
    let _lock = lock(path)?;
    let mut hosts = super::load(path)?;
    edit(&mut hosts);
    super::save(path, &hosts)?;
    Ok(hosts)
}

#[test]
fn two_processes_keep_both_computers() -> Result<()> {
    use super::{Computer, shell::{Settings, choose}};
    use std::{env, process::Command};
    if let Ok(dir) = env::var("LAMINAR_TEST_STORE") {
        let path = Path::new(&dir);
        for i in 0..25 {
            let address = format!("{}-{i}", std::process::id());
            let place: super::placement::Place = serde_json::from_value(serde_json::json!({
                "name": address, "monitor": [0, 0], "window": [i, i, 900, 600],
            }))?;
            change(&path.join("ui.json"), |set: &mut Settings| {
                choose(set, &address, 2, 1920);
                place.keep(set, &address, i % 2 == 0);
            })?;
            computers(&path.join("computers.json"), |all| {
                all.push(Computer { address, saved: vec![1], ..Default::default() });
            })?;
        }
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let start = || Command::new(env::current_exe()?).arg("storage::two_processes_keep_both_computers")
        .env("LAMINAR_TEST_STORE", dir.path()).spawn();
    let (mut a, mut b) = (start()?, start()?);
    assert!(a.wait()?.success() && b.wait()?.success());
    let set: Settings = serde_json::from_slice(&fs::read(dir.path().join("ui.json"))?)?;
    let hosts = super::load(&dir.path().join("computers.json"))?;
    assert_eq!((hosts.len(), set.sizes.len()), (50, 50));
    assert_eq!((set.places.len(), set.full_screen.len()), (50, 50));
    for (address, place) in &set.places {
        assert_eq!(serde_json::to_value(place)?["name"], *address);
        let (_, i) = address.split_once('-').unwrap();
        assert_eq!(set.full_screen[address], i.parse::<usize>()? % 2 == 0);
    }
    assert!(hosts.iter().all(|h| h.saved == [1] && super::shell::size(&set, &h.address) == 1920));
    Ok(())
}

#[test]
fn reconnect_cannot_restore_a_forgotten_or_replaced_pairing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("computers.json");
    let host = super::Computer { address: "one".into(), name: "desk".into(), saved: vec![1] };
    let mut cached = vec![];
    super::keep(&host, &mut cached, &path)?;
    computers(&path, |all| all.clear())?;
    for _ in 0..2 { super::keep(&host, &mut cached, &path)?; }
    assert!(super::load(&path)?.is_empty());
    computers(&path, |all| all.push(super::Computer { saved: vec![2], ..host.clone() }))?;
    for _ in 0..2 { super::keep(&host, &mut cached, &path)?; }
    assert_eq!(super::load(&path)?[0].saved, [2]);
    Ok(())
}
