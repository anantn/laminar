//! Nothing is installed from a path the signed-in person can still change.
use crate::{Done, login_session, login_version};
use laminar_keeper::{KEY, OLD_LIST, remove_file};
use laminar_locked::line::Key;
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

pub const VERSION: i32 = 4;
const DEVICES: &str = "devices.json";
const FOLDER: &str = "/Library/Application Support/Laminar/Login";
const AGENTS: &str = "/Library/LaunchAgents";
const LABEL: &str = "in.kix.laminar.login";
const APP: &str = "Laminar Login.bundle";
const LOGIN: &str = "Contents/MacOS/laminar-login";
const DOOR: &str = "Contents/MacOS/laminar-door";

pub fn folder() -> &'static Path {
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
}

fn lock(why: Lock) -> Done<File> {
    check(Path::new("/"), folder(), 0, matches!(why, Lock::Install))?;
    let path = folder().join("allowed.lock");
    let turn =
        OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&path)?;
    turn.lock()?;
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

// Both files are obsolete. Remove even a broken link without opening its target.
pub(super) fn clear_old(dir: &Path) -> Done {
    remove_file(&dir.join(OLD_LIST))?;
    remove_file(&dir.join(DEVICES))?;
    Ok(())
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

pub fn person() -> Done<u32> {
    u32::try_from(unsafe { crate::login_person() }).ok()
        .filter(|&uid| crate::paired::account(uid)).ok_or_else(|| "Nobody is signed in".into())
}

fn ensure_key(dir: &Path, write: impl FnOnce(&Path, &[u8], u32) -> Done) -> Done {
    let path = dir.join(KEY);
    if !path.try_exists()? {
        write(&path, &*Key::new().save(), 0o600)?;
    }
    Ok(())
}

pub fn install(on: Option<u32>) -> Done {
    let _turn = lock(Lock::Install)?;
    install_program(on.is_some())?;
    let Some(uid) = on else { return Ok(()) };
    if person()? != uid { return Err("The signed-in account changed".into()); }
    let paired = folder().join("Paired");
    check(folder(), &paired, 0, true)?;
    retry(folder())?;
    let dir = paired.join(uid.to_string());
    let new = !dir.try_exists()?;
    if new {
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        if let Err(e) = std::os::unix::fs::chown(&dir, Some(uid), None) {
            let _ = fs::remove_dir(&dir);
            return Err(e.into());
        }
    }
    let enable = || -> Done {
        let meta = dir.symlink_metadata()?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
            return Err("Unsafe account directory".into());
        }
        let public = laminar_locked::allow::login::encode(&key()?.public);
        let mac = format!(r#"{{"key":"{public}","port":{}}}"#, laminar_keeper::PORT);
        write(&folder().join("mac.json"), mac.as_bytes(), 0o644)
    };
    let result = enable();
    if new && result.is_err() { revoke(folder(), &dir)?; }
    result
}

fn install_program(if_older: bool) -> Done {
    check(Path::new("/"), Path::new(AGENTS), 0, true)?;
    let old = app().try_exists()?;
    let installed = if old && app().join(LOGIN).is_file() && door().is_file() { version(&app(), false) } else { 0 };
    if !if_older && installed > VERSION {
        return Err("Update Laminar first".into());
    }
    ensure_key(folder(), write)?;
    key()?;
    clear_old(folder())?;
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

// A writer may still hold the directory. Work relative to it, even after a rename.
fn empty(dir: File, depth: usize) -> io::Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
    if depth > 64 { return Err(io::Error::other("Too many directories")); }
    let device = dir.metadata()?.dev();
    let fd = dir.as_raw_fd();
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() { return Err(io::Error::last_os_error()); }
    let _ = dir.into_raw_fd(); // closed by closedir
    let clean = || -> io::Result<()> {
        loop {
            let item = unsafe { libc::readdir(stream) };
            if item.is_null() { return Ok(()); }
            let child = unsafe { std::ffi::CStr::from_ptr((*item).d_name.as_ptr()) };
            if matches!(child.to_bytes(), b"." | b"..") { continue; }
            let name = child.as_ptr();
            // Never open a link's target or wait on a pipe.
            let flags = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
            let raw = unsafe { libc::openat(fd, name, flags) };
            let mut how = 0;
            if raw >= 0 {
                let file = unsafe { File::from_raw_fd(raw) };
                let m = file.metadata()?;
                if m.dev() != device { return Err(io::Error::other("Mounted volume")); }
                // A hard link could share its flags with a file outside this tree.
                if m.is_dir() || m.is_file() && m.nlink() == 1 {
                    unsafe { libc::fchflags(raw, 0); }
                }
                if m.is_dir() {
                    empty(file, depth + 1)?;
                    how = libc::AT_REMOVEDIR;
                }
            }
            if unsafe { libc::unlinkat(fd, name, how) } != 0 { return Err(io::Error::last_os_error()); }
        }
    };
    let result = clean();
    unsafe { libc::closedir(stream); }
    result
}

fn discard(path: &Path) {
    let remove = || -> io::Result<()> {
        let file = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY).open(path)?;
        if file.metadata()?.dev() != path.parent().unwrap().metadata()?.dev() {
            return Err(io::Error::other("Mounted volume"));
        }
        use std::os::fd::AsRawFd;
        unsafe { libc::fchflags(file.as_raw_fd(), 0); }
        empty(file, 0)?;
        fs::remove_dir(path)
    };
    if let Err(e) = remove() {
        let message = format!("Couldn't remove {}: {e}", path.display());
        #[cfg(not(test))]
        crate::note(&message);
        #[cfg(test)]
        eprintln!("{message}");
    }
}

fn retry(dir: &Path) -> Done {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().as_bytes().starts_with(b"removing-") { discard(&entry.path()); }
    }
    Ok(())
}

fn revoke(dir: &Path, account: &Path) -> Done {
    // The parent belongs to root. Only the account directory can be immutable.
    let meta = account.symlink_metadata()?;
    if !meta.is_dir() || meta.dev() != dir.metadata()?.dev() { return Err("Unsafe account directory".into()); }
    unsafe { libc::lchflags(name(account).as_ptr(), 0); }
    let gone = dir.join(format!("removing-{}-{}", std::process::id(), meta.ino()));
    fs::rename(account, &gone)?;
    // The hand can no longer see it, even if cleanup has to wait.
    discard(&gone);
    Ok(())
}

fn clear(dir: &Path) -> Done {
    retry(dir)?;
    let paired = dir.join("Paired");
    if paired.try_exists()? {
        if !paired.symlink_metadata()?.is_dir() { return Err("Unsafe Paired directory".into()); }
        for account in fs::read_dir(&paired)? { revoke(dir, &account?.path())?; }
        fs::remove_dir(paired)?;
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name() == "allowed.lock"
            || entry.file_name().as_bytes().starts_with(b"removing-") { continue; }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    // A waiter on the old lock checks its inode before making a change.
    let lock = dir.join("allowed.lock");
    if lock.try_exists()? { fs::remove_file(lock)?; }
    Ok(())
}

fn disable(dir: &Path, uid: Option<u32>) -> Done<bool> {
    clear_old(dir)?;
    retry(dir)?;
    let paired = dir.join("Paired");
    if paired.try_exists()? {
        if let Some(uid) = uid {
            let account = paired.join(uid.to_string());
            if account.try_exists()? { revoke(dir, &account)?; }
        }
        if fs::read_dir(paired)?.next().is_some() { return Ok(false); }
    }
    remove_file(&dir.join("mac.json"))?;
    Ok(true)
}

/// With no UID, remove only the obsolete files and leave every switch alone.
pub fn off(uid: Option<u32>) -> Done {
    if !folder().try_exists()? { return Ok(()); }
    let _turn = lock(Lock::Change)?;
    if let Some(uid) = uid && person()? != uid { return Err("The signed-in account changed".into()); }
    if folder().join("Paired").try_exists()? { check(folder(), &folder().join("Paired"), 0, false)?; }
    if disable(folder(), uid)? {
        uninstall()?;
        clear(folder())?;
    } else if version(&app(), false) < VERSION {
        install_program(true)?;
    }
    Ok(())
}

pub fn remove() -> Done {
    let _turn = if folder().try_exists()? { Some(lock(Lock::Change)?) } else { None };
    uninstall()?;
    if _turn.is_some() { clear(folder())?; }
    Ok(())
}

fn uninstall() -> Done {
    check(Path::new("/"), Path::new(AGENTS), 0, false)?;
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn old_lists_are_ignored_and_removed_even_when_unreadable() -> Done {
        use crate::paired::Paired;
        use laminar_locked::{allow::login, hand::{Do, Hand}, view::View};
        let dir = std::env::current_dir()?.join(format!("test-old-{}", std::process::id()));
        let root = dir.join("Paired");
        fs::create_dir_all(&root)?;
        let key = Key::new();
        let mac = Key::new();
        let (_, first) = View::login(&key, &mac.public, 0).unwrap();
        let mut hand = Hand::new(mac);
        let mut paired = Paired::default();
        let uid = unsafe { libc::geteuid() };
        let old = dir.join(OLD_LIST);
        let names = dir.join(DEVICES);
        let rsa = include_bytes!("../../../../core/locked/tests/rsa.der");
        let legacy = format!(
            r#"{{"next":1,"devices":[{{"id":0,"name":"Phone","key":{:?},"person":{{"kind":"Rsa","public":{rsa:?}}},"owner":"501"}}]}}"#,
            key.public,
        );
        for bytes in [legacy.as_bytes(), &[0xff]] {
            assert!(login::read(bytes).is_err());
            fs::write(&old, bytes)?;
            fs::write(&names, bytes)?;
            paired.scan(&root, uid, Some, |_| panic!());
            assert!(!paired.any());
            hand.allow_login(paired.devices());
            hand.opened(1, 0);
            assert_eq!(hand.came(1, &first, 0), [Do::Close { conn: 1, blame: true }]);
            clear_old(&dir)?;
            assert!(!old.exists() && !names.exists());
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn immutable_entries_cannot_keep_login_on() {
        let dir = std::env::temp_dir().canonicalize().unwrap().join(format!("login-off-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mark = |path: &Path| assert_eq!(unsafe { libc::lchflags(name(path).as_ptr(), libc::UF_IMMUTABLE) }, 0);
        let outside = dir.with_extension("outside");
        fs::write(&outside, "untouched").unwrap();
        mark(&outside);
        for all in [false, true] {
            let folder = dir.join("Paired/501");
            fs::create_dir_all(&folder).unwrap();
            let file = folder.join("paired.json");
            fs::write(&file, "{}").unwrap();
            symlink(&outside, folder.join("link")).unwrap();
            mark(&file);
            mark(&folder);
            if all { clear(&dir).unwrap(); } else { assert!(disable(&dir, Some(501)).unwrap()); }
            assert!(!folder.exists());
            assert!(fs::read_dir(&dir).unwrap().all(|e| e.unwrap().file_name() == "Paired"));
            assert!(fs::remove_file(&outside).is_err());
        }
        assert_eq!(unsafe { libc::lchflags(name(&outside).as_ptr(), 0) }, 0);
        fs::remove_file(outside).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn a_leftover_is_revoked_and_retried() {
        let dir = std::env::temp_dir().canonicalize().unwrap().join(format!("login-retry-{}", std::process::id()));
        let folder = dir.join("Paired/501");
        fs::create_dir_all(&folder).unwrap();
        let outside = dir.with_extension("outside");
        fs::write(&outside, "untouched").unwrap();
        fs::hard_link(&outside, folder.join("paired.json")).unwrap();
        assert_eq!(unsafe { libc::lchflags(name(&outside).as_ptr(), libc::UF_IMMUTABLE) }, 0);
        fs::write(dir.join("mac.json"), "{}").unwrap();
        assert!(disable(&dir, Some(501)).unwrap());
        assert!(!folder.exists() && !dir.join("mac.json").exists());
        clear(&dir).unwrap();
        let gone = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        assert!(gone.file_name().unwrap().as_bytes().starts_with(b"removing-"));
        assert!(fs::remove_file(&outside).is_err());
        assert_eq!(unsafe { libc::lchflags(name(&outside).as_ptr(), 0) }, 0);
        assert!(disable(&dir, Some(501)).unwrap());
        assert!(!gone.exists());
        fs::remove_file(outside).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn only_last_off_removes_the_key() {
        let root = std::env::current_dir().unwrap().join(format!("test-key-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let on = || ensure_key(&root, |path, bytes, _| Ok(fs::write(path, bytes)?)).unwrap();
        on();
        let key = fs::read(root.join(KEY)).unwrap();
        fs::create_dir_all(root.join("Paired/501")).unwrap();
        fs::create_dir_all(root.join("Paired/502")).unwrap();
        fs::write(root.join("mac.json"), "{}").unwrap();
        fs::write(root.join(OLD_LIST), [0xff]).unwrap();
        fs::write(root.join(DEVICES), [0xff]).unwrap();
        assert!(!disable(&root, None).unwrap());
        assert!(root.join("Paired/501").exists() && root.join("Paired/502").exists());
        assert!(!root.join(OLD_LIST).exists() && !root.join(DEVICES).exists());
        assert!(!disable(&root, Some(501)).unwrap());
        assert!(root.join("mac.json").exists());
        assert_eq!(key, fs::read(root.join(KEY)).unwrap());
        assert!(disable(&root, Some(502)).unwrap());
        assert!(!root.join("mac.json").exists());
        clear(&root).unwrap();
        assert!(!root.join(KEY).exists());
        on();
        assert_ne!(key, fs::read(root.join(KEY)).unwrap());
        fs::remove_dir_all(root).unwrap();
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
