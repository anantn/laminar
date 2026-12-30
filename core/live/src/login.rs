//! The ordinary host publishes this account's paired devices.
use crate::{Settings, locked, pair::Vault};
use anyhow::{Result, ensure};
use laminar_locked::allow;
use serde_json::{Value, json};
use std::{
    ffi::c_char,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, atomic::{AtomicBool, Ordering}},
};

#[cfg(any(target_os = "macos",target_os = "linux"))]
use std::{fs::OpenOptions, os::unix::fs::{MetadataExt, OpenOptionsExt}};

#[cfg(any(windows, test))]
mod pc;
#[cfg(windows)]
mod seat;
#[cfg(windows)]
use pc::account;
#[cfg(windows)]
pub(crate) use pc::{offer, prompts};

#[cfg(target_os = "linux")]
const LOGIN: &str = "/var/lib/laminar/login";
#[cfg(target_os = "linux")]
const OFFER: &str = "linux.json";
#[cfg(target_os = "macos")]
const OFFER: &str = "mac.json";
#[cfg(target_os = "macos")]
const LOGIN: &str = "/Library/Application Support/Laminar/Login";
static CONTROL: AtomicBool = AtomicBool::new(false);

#[cfg(any(target_os = "macos",target_os = "linux"))]
fn checked(root: &Path, dir: &Path, owner: u32) -> Result<()> {
    let count = dir.strip_prefix(root)?.components().count();
    for at in dir.ancestors().take(count + 1).collect::<Vec<_>>().into_iter().rev() {
        let m = at.symlink_metadata()?;
        ensure!(m.is_dir() && m.uid() == owner && m.mode() & 0o022 == 0, "unsafe login directory");
    }
    Ok(())
}

#[cfg(any(target_os = "macos",target_os = "linux"))]
fn read_offer(root: &Path, dir: &Path, owner: u32) -> Result<Value> {
    checked(root, dir, owner)?;
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(OFFER))?;
    read_public(file, owner)
}

#[cfg(any(target_os = "macos",target_os = "linux"))]
fn read_public(file: fs::File, owner: u32) -> Result<Value> {
    let m = file.metadata()?;
    ensure!(m.is_file() && m.uid() == owner && m.mode() & 0o022 == 0 && m.nlink() == 1 && m.len() <= 1024, "unsafe login offer");
    let mut bytes = vec![];
    file.take(1025).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1024, "large login offer");
    let mac: locked::LoginOffer = serde_json::from_slice(&bytes)?;
    ensure!(mac.public().is_some(), "invalid login offer");
    Ok(serde_json::to_value(mac)?)
}

#[cfg(any(target_os = "macos",target_os = "linux"))]
fn account() -> Result<PathBuf> {
    let paired = Path::new(LOGIN).join("Paired");
    checked(Path::new("/"), &paired, 0)?;
    let uid = unsafe { libc::geteuid() };
    let dir = paired.join(uid.to_string());
    let m = dir.symlink_metadata()?;
    ensure!(uid != 0 && m.is_dir() && m.uid() == uid && m.mode() & 0o777 == 0o700, "unsafe login account");
    Ok(dir)
}

#[cfg(any(target_os = "macos",target_os = "linux"))]
pub(crate) fn offer() -> Option<Value> {
    if !CONTROL.load(Ordering::Acquire) { return None; }
    account().ok()?;
    read_offer(Path::new("/"), Path::new(LOGIN), 0).ok()
}

#[derive(Default)]
struct Published {
    file: Option<(u64, i64, i64)>,
    bytes: Vec<u8>,
}

#[cfg(windows)]
type Status = crate::share::Login;
#[cfg(not(windows))]
type Status = Vec<String>;

fn pairing(device: &crate::pair::Contact, name: &str, people: bool) -> Result<Value> {
    let mut record = json!({"key": device.login_key, "name": allow::shown(&allow::name(name))});
    if people { record["person"] = serde_json::to_value(&device.person)?; }
    Ok(record)
}

fn paired(devices: &[Value]) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&json!({"devices": devices}))?)
}

impl Published {
    fn sync(&mut self, dir: &Path, saved: &[u8], control: bool) -> Result<Status> {
        let mut pending = Status::default();
        let mut devices = vec![];
        // Publish person keys once the installed service supports prompt grants.
        #[cfg(windows)]
        let supports = dir.parent().and_then(Path::parent)
            .and_then(|home| fs::read(home.join(allow::PROMPTS)).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|list| list["prompts"].is_array());
        #[cfg(not(windows))]
        let supports = false;
        if let Ok(vault) = serde_json::from_slice::<Vault>(saved) {
            #[cfg(windows)]
            if control { pending = pc::status(&vault); }
            for device in vault.contacts() {
                let name = if device.name.is_empty() { "Older device" } else { &device.name };
                if locked::public(&device.login_key).is_none() {
                    #[cfg(not(windows))]
                    pending.push(name.to_owned());
                } else if control {
                    devices.push(pairing(device, name, supports)?);
                }
            }
        }
        let bytes = paired(&devices)?;
        let path = dir.join("paired.json");
        #[cfg(windows)]
        let stamp = || {
            use std::os::windows::fs::MetadataExt;
            path.symlink_metadata().ok().map(|m| (m.creation_time(), m.last_write_time() as i64, m.file_size() as i64))
        };
        #[cfg(any(target_os = "macos",target_os = "linux"))]
        let stamp = || path.symlink_metadata().ok().map(|m| (m.ino(), m.ctime(), m.ctime_nsec()));
        // The switch can recreate the folder without changing a single pairing.
        if self.file.is_none() || self.file != stamp() || self.bytes != bytes {
            let write = || -> Result<()> {
                ensure!(devices.len() <= 16 && bytes.len() <= 16384, "too many login devices");
                let mut temp = tempfile::NamedTempFile::new_in(dir)?;
                temp.write_all(&bytes)?;
                temp.persist(&path)?;
                Ok(())
            };
            if let Err(e) = write() {
                // Never leave a device on the list after revocation.
                let _ = fs::remove_file(&path);
                return Err(e);
            }
            self.file = stamp();
            self.bytes = bytes;
        }
        Ok(pending)
    }
}

/// Main host only. Sync the account's list and return pending names as JSON.
/// Call on startup, on pairing changes and while watching the switch.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_login_sync(settings: &Settings, control: bool, out: *mut c_char, room: usize) -> i32 {
    static LAST: Mutex<Published> = Mutex::new(Published { file: None, bytes: vec![] });
    CONTROL.store(control, Ordering::Release);
    crate::ffi::status(|| {
        let dir = account();
        #[cfg(windows)]
        pc::refresh(dir.as_deref().ok(), settings.credentials().ok(), control);
        let pending = match dir {
            Ok(dir) => LAST.lock().unwrap().sync(&dir, settings.credentials()?, control)?,
            Err(_) => Status::default(),
        };
        let bytes = serde_json::to_vec(&pending)?;
        ensure!(!out.is_null() && bytes.len() < room, "pending names buffer");
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast(), bytes.len());
            *out.add(bytes.len()) = 0;
        }
        Ok(1)
    })
}

#[cfg(all(test, any(target_os = "macos",target_os = "linux")))]
mod tests {
    use super::*;
    use base64ct::{Base64, Encoding};
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn only_a_trusted_mac_file_is_offered() -> Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path();
        let dir = root.join("Login");
        let path = dir.join(OFFER);
        let uid = unsafe { libc::geteuid() };
        let read = || read_offer(root, &dir, uid);
        fs::create_dir(&dir)?;
        let key = Base64::encode_string(&laminar_locked::line::Key::new().public);
        let good = json!({"key": key, "port": 8795});
        fs::write(&path, good.to_string())?;
        assert_eq!(read()?, good);
        assert!(read_offer(root, &dir, uid + 1).is_err());
        assert!(read_public(fs::File::open(&path)?, uid + 1).is_err());
        for at in [root, &dir, &path] {
            let mode = at.metadata()?.permissions().mode();
            for write in [0o002, 0o020] {
                fs::set_permissions(at, fs::Permissions::from_mode(mode | write))?;
                assert!(read().is_err());
            }
            fs::set_permissions(at, fs::Permissions::from_mode(mode))?;
        }
        let copy = root.join("copy");
        fs::rename(&path, &copy)?;
        symlink(&copy, &path)?;
        assert!(read().is_err());
        fs::remove_file(&path)?;
        fs::hard_link(&copy, &path)?;
        assert!(read().is_err());
        fs::remove_file(&path)?;
        for bad in ["{".into(), format!("{good}{}", " ".repeat(1024)),
                    json!({"key": Base64::encode_string(&[0; 32]), "port":8795}).to_string(),
                    json!({"key":key,"port":0}).to_string()] {
            fs::write(&path, bad)?;
            assert!(read().is_err());
        }
        Ok(())
    }

    #[test]
    fn only_the_current_pairings_with_control_are_published() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("paired.json");
        let mut last = Published::default();
        let key = Base64::encode_string(&laminar_locked::line::Key::new().public);
        let vault = json!({"key":[], "cert":[], "pin":"a", "secret":[], "name":"Phone", "login_key":key,
                           "others":[{"pin":"b", "name":"Tablet", "secret":[]}]});
        let saved = serde_json::to_vec(&vault)?;
        let sync = |last: &mut Published, control| last.sync(dir.path(), &saved, control);
        let read = || -> Result<Value> { Ok(serde_json::from_slice(&fs::read(&path)?)?) };
        let good = json!({"devices":[{"name":"Phone", "key":key}]});
        fs::write(&path, br#"{"devices":[{"name":"Other"}]}"#)?;
        assert_eq!(sync(&mut last, true)?, ["Tablet"]);
        assert_eq!(read()?, good);
        assert_eq!(path.metadata()?.mode() & 0o777, 0o600);
        let ino = path.metadata()?.ino();
        sync(&mut last, true)?;
        assert_eq!(path.metadata()?.ino(), ino);
        fs::remove_file(&path)?;
        sync(&mut last, true)?;
        assert_eq!(read()?, good);
        sync(&mut last, false)?;
        assert_eq!(read()?, json!({"devices":[]}));
        sync(&mut last, true)?;
        last.sync(dir.path(), &[], true)?;
        assert_eq!(read()?, json!({"devices":[]}));
        Ok(())
    }
}
