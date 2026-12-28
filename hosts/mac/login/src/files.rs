//! Nothing is installed from a path the signed-in person can still change.
use crate::{Done, login_session, login_version};
use laminar_keeper::{KEY, LIST};
use laminar_locked::{allow::List, line::Key};
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions, Permissions},
    io::{self, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::Command,
};
use zeroize::Zeroizing;

pub const VERSION: i32 = 2;
const DEVICES: &str = "devices.json";
const FOLDER: &str = "/Library/Application Support/Laminar/Login";
const AGENTS: &str = "/Library/LaunchAgents";
const LABEL: &str = "in.kix.laminar.login";
const APP: &str = "Laminar Login.bundle";
const LOGIN: &str = "Contents/MacOS/laminar-login";
const DOOR: &str = "Contents/MacOS/laminar-door";

fn folder() -> &'static Path {
    Path::new(FOLDER)
}
fn app() -> PathBuf {
    folder().join(APP)
}
fn agent() -> PathBuf {
    Path::new(AGENTS).join(format!("{LABEL}.plist"))
}
pub fn door() -> PathBuf {
    app().join(DOOR)
}

// Check each directory before using it. Never follow a link out of the tree.
fn check(root: &Path, path: &Path, uid: u32, create: bool) -> Done {
    let rest = path.strip_prefix(root)?;
    if rest.iter().any(|part| part == "..") {
        return Err("Invalid directory".into());
    }
    for at in path.ancestors().take(rest.iter().count() + 1).collect::<Vec<_>>().into_iter().rev() {
        if create && !at.try_exists()? {
            match fs::DirBuilder::new().mode(0o755).create(at) {
                Ok(()) => fs::set_permissions(at, Permissions::from_mode(0o755))?,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e.into()),
            }
        }
        let m = at.symlink_metadata()?;
        if !m.is_dir() || m.uid() != uid || m.mode() & 0o022 != 0 {
            return Err(format!("Unsafe directory: {}", at.display()).into());
        }
    }
    Ok(())
}

enum Lock {
    Install,
    Change,
    Repair,
}

fn lock(why: Lock) -> Done<File> {
    check(Path::new("/"), folder(), 0, matches!(why, Lock::Install))?;
    let path = folder().join("allowed.lock");
    let turn =
        OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&path)?;
    if matches!(why, Lock::Repair) {
        // Never hold up the hand for a file only the settings page uses.
        turn.try_lock()?;
    } else {
        turn.lock()?;
    }
    if turn.metadata()?.ino() != path.symlink_metadata()?.ino() {
        return Err("The folder was removed".into());
    }
    Ok(turn)
}

fn read(name: &str) -> Done<Vec<u8>> {
    check(Path::new("/"), folder(), 0, false)?;
    let path = folder().join(name);
    let m = path.symlink_metadata()?;
    if !m.is_file() || m.uid() != 0 || m.mode() & 0o777 != 0o600 {
        return Err(format!("Unsafe file: {name}").into());
    }
    Ok(fs::read(path)?)
}

pub fn key() -> Done<Key> {
    Key::load(&Zeroizing::new(read(KEY)?)).map_err(|_| "The key can't be read".into())
}
pub fn bytes() -> Done<Vec<u8>> {
    read(LIST)
}
pub fn list() -> Done<List> {
    List::read(&bytes()?).map_err(|_| "The list can't be read".into())
}

fn owner(file: &File, mode: u32) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // Safety: this is a new file we hold open.
    if unsafe { libc::fchown(file.as_raw_fd(), 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    file.set_permissions(Permissions::from_mode(mode))
}

fn write(path: &Path, bytes: &[u8], mode: u32) -> Done {
    let new = folder().join("writing");
    if new.try_exists()? {
        fs::remove_file(&new)?;
    }
    let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&new)?;
    file.write_all(bytes)?;
    owner(&file, mode)?;
    file.sync_all()?;
    fs::rename(new, path)?;
    Ok(())
}

// Only these two fields may be read without an administrator.
pub(super) fn devices(list: &List) -> String {
    use std::fmt::Write;
    let mut json = String::from("[");
    for (i, d) in list.devices().iter().enumerate() {
        if i != 0 {
            json.push(',');
        }
        write!(json, r#"{{"id":{},"name":""#, d.id).unwrap();
        for c in d.name.chars() {
            match c {
                '"' => json.push_str("\\\""),
                '\\' => json.push_str("\\\\"),
                '\0'..='\x1f' => write!(json, "\\u{:04x}", c as u32).unwrap(),
                _ => json.push(c),
            }
        }
        json.push_str("\"}");
    }
    json.push(']');
    json
}

fn write_devices(dir: &Path, list: &List, write: impl FnOnce(&Path, &[u8], u32) -> Done) -> Done {
    let path = dir.join(DEVICES);
    if let Err(e) = write(&path, devices(list).as_bytes(), 0o644) {
        // Never show the old names after a failed write.
        if let Err(remove) = fs::remove_file(path)
            && remove.kind() != io::ErrorKind::NotFound
        {
            return Err(format!("{e}. Couldn't remove {DEVICES}: {remove}").into());
        }
        return Err(e);
    }
    Ok(())
}

fn show(list: &List) {
    // The private list has already changed.
    if let Err(e) = write_devices(folder(), list, write) {
        crate::note(&format!("Couldn't write {DEVICES}: {e}"));
    }
}

pub fn repair() {
    let path = folder().join(DEVICES);
    // Check again under the lock. An administrator may just have made a change.
    if !path.exists()
        && let Ok(_turn) = lock(Lock::Repair)
        && !path.exists()
        && let Ok(list) = list()
    {
        show(&list);
    }
}

pub fn change(what: impl FnOnce(&mut List) -> Done) -> Done {
    let _turn = lock(Lock::Change)?;
    let mut list = list()?;
    what(&mut list)?;
    write(&folder().join(LIST), &list.write(), 0o600)?;
    show(&list);
    Ok(())
}
pub fn off(id: u32) -> Done {
    change(|list| {
        if !list.devices().iter().any(|d| d.id == id) {
            return Err("There is no device with that number".into());
        }
        list.remove(id);
        Ok(())
    })
}

/// Which program is installed now. After an update macOS gives the old one no picture any more.
pub fn installed() -> Option<u64> {
    app().join(LOGIN).symlink_metadata().ok().map(|m| m.ino())
}

pub fn register() -> Done {
    let _turn = lock(Lock::Change)?;
    let exe = app().join(LOGIN);
    check(Path::new("/"), exe.parent().unwrap(), 0, false)?;
    for file in [&exe, &door()] {
        let m = file.symlink_metadata()?;
        if !m.is_file() || m.uid() != 0 || m.mode() & 0o022 != 0 {
            return Err("Unsafe program".into());
        }
    }
    if std::env::current_exe()? != exe {
        return Err("Start the installed copy".into());
    }
    // launchctl needs this login window's audit session to remove the agent.
    let session = unsafe { login_session() };
    if session == 0 {
        return Err("No login session".into());
    }
    write(&folder().join("session"), session.to_string().as_bytes(), 0o600)
}

fn name(path: &Path) -> CString {
    CString::new(path.as_os_str().as_bytes()).expect("file name")
}
fn version(path: &Path, verify: bool) -> i32 {
    // Safety: the path lasts through the check.
    unsafe { login_version(name(path).as_ptr(), verify) }
}

// Copy only plain files into a private directory. No links, ACLs or extra programs.
fn copy(to: &Path) -> Done {
    let exe = std::env::current_exe()?;
    let source = exe.ancestors().nth(3).filter(|a| a.join(LOGIN) == exe).ok_or("Use the copy in the app")?;
    for dir in ["", "Contents", "Contents/MacOS", "Contents/Resources", "Contents/_CodeSignature"] {
        let path = to.join(dir);
        fs::create_dir(&path)?;
        owner(&File::open(path)?, 0o755)?;
    }
    for file in [LOGIN, DOOR, "Contents/Info.plist", "Contents/Resources/Laminar.icns", "Contents/_CodeSignature/CodeResources"] {
        let mut input =
            OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK).open(source.join(file))?;
        if !input.metadata()?.is_file() {
            return Err("Expected a regular file".into());
        }
        let mut output = File::create_new(to.join(file))?;
        io::copy(&mut input, &mut output)?;
        owner(&output, if matches!(file, LOGIN | DOOR) { 0o755 } else { 0o644 })?;
        output.sync_all()?;
    }
    if version(to, true) != VERSION {
        return Err("The copy of Laminar Login didn't pass its signature or version check".into());
    }
    Ok(())
}

fn swap(new: &Path, old: &Path) -> io::Result<()> {
    // Safety: two paths on the same volume, both inside the locked directory.
    if unsafe { libc::renamex_np(name(new).as_ptr(), name(old).as_ptr(), libc::RENAME_SWAP) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn install(if_older: bool) -> Done {
    let _turn = lock(Lock::Install)?;
    check(Path::new("/"), Path::new(AGENTS), 0, true)?;
    let old = app().try_exists()?;
    let installed = if old && app().join(LOGIN).is_file() && door().is_file() { version(&app(), false) } else { 0 };
    if !if_older && installed > VERSION {
        return Err("Update Laminar first".into());
    }
    if !folder().join(KEY).try_exists()? {
        write(&folder().join(KEY), &*Key::new().save(), 0o600)?;
    }
    key()?;
    if !folder().join(LIST).try_exists()? {
        write(&folder().join(LIST), &List::default().write(), 0o600)?;
    }
    show(&list()?);
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array><string>{FOLDER}/{APP}/{LOGIN}</string><string>hand</string></array>
<key>LimitLoadToSessionType</key><string>LoginWindow</string>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><true/>
<key>ProcessType</key><string>Interactive</string>
</dict></plist>"#
    );
    let publish = || write(&agent(), plist.as_bytes(), 0o644);
    if if_older && installed >= VERSION {
        return if agent().try_exists()? { Ok(()) } else { publish() };
    }
    let work = folder().join(format!("installing-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&work)?;
    let new = work.join(APP);
    if let Err(e) = copy(&new) {
        let _ = fs::remove_dir_all(work);
        return Err(e);
    }
    replace(&new, &app(), publish)?;
    let _ = fs::remove_dir_all(work);
    Ok(())
}

// On a failed rollback leave the staging directory alone.
fn replace(new: &Path, to: &Path, publish: impl FnOnce() -> Done) -> Done {
    let old = to.try_exists()?;
    let exchange = |from: &Path, to: &Path| if old { swap(from, to) } else { fs::rename(from, to) };
    exchange(new, to)?;
    if let Err(e) = publish() {
        if let Err(rollback) = exchange(to, new) {
            return Err(format!("{e}. Check {} ({rollback})", new.display()).into());
        }
        return Err(e);
    }
    Ok(())
}

pub fn remove() -> Done {
    check(Path::new("/"), Path::new(AGENTS), 0, false)?;
    let _turn = if folder().try_exists()? { Some(lock(Lock::Change)?) } else { None };
    if agent().try_exists()? {
        fs::remove_file(agent())?;
    }
    if let Ok(session) = read("session") {
        let id: u32 = std::str::from_utf8(&session)?.parse()?;
        let target = format!("login/{id}/{LABEL}");
        let launch = |op: &str| Command::new("/bin/launchctl").env_clear().args([op, &target]).output();
        if !launch("bootout")?.status.success() && launch("print")?.status.success() {
            return Err("The login agent is still running".into());
        }
    }
    if _turn.is_some() {
        fs::remove_dir_all(folder())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_failed_write_leaves_no_old_names() {
        let dir = std::env::current_dir().unwrap().join(format!("test-devices-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join(DEVICES);
        fs::write(&path, "old").unwrap();
        let failed = write_devices(&dir, &List::default(), |to, data, mode| {
            assert_eq!(to, path);
            assert_eq!(data, b"[]");
            assert_eq!(mode, 0o644);
            Err("out of space".into())
        });
        assert!(failed.is_err());
        assert!(!path.exists());
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn a_failed_agent_write_brings_the_previous_bundle_back() {
        let root = std::env::current_dir().unwrap().join(format!("test-swap-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let (new, old) = (root.join("new"), root.join("old"));
        fs::create_dir(&new).unwrap();
        fs::write(new.join("version"), "new").unwrap();
        let failed = || Err("couldn't write the agent".into());
        assert!(replace(&new, &old, failed).is_err());
        assert!(!old.exists());
        fs::create_dir(&old).unwrap();
        fs::write(old.join("version"), "old").unwrap();
        assert!(replace(&new, &old, failed).is_err());
        assert_eq!(fs::read_to_string(old.join("version")).unwrap(), "old");
        replace(&new, &old, || Ok(())).unwrap();
        assert_eq!(fs::read_to_string(old.join("version")).unwrap(), "new");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn every_directory_has_to_be_safe() {
        let root = std::env::current_dir().unwrap().join(format!("test-root-{}", std::process::id()));
        let parent = root.join("Laminar");
        let login = parent.join("Login");
        let me = unsafe { libc::geteuid() };
        check(&root, &login, me, true).unwrap();
        assert!(check(&root, &login, me + 1, false).is_err());
        for at in [&root, &parent, &login] {
            for mode in [0o775, 0o757] {
                fs::set_permissions(at, Permissions::from_mode(mode)).unwrap();
                assert!(check(&root, &login, me, false).is_err());
            }
            fs::set_permissions(at, Permissions::from_mode(0o755)).unwrap();
        }
        check(&root, &login, me, false).unwrap();
        let link = root.join("elsewhere");
        symlink(&parent, &link).unwrap();
        assert!(check(&root, &link.join("Login"), me, false).is_err());
        assert!(check(&root, &parent.join("../Laminar"), me, false).is_err());
        assert!(check(&root, root.parent().unwrap(), me, false).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
