//! The account can replace anything below its directory while we read it.
use crate::Done;
use laminar_locked::{allow::login, hand::LoginDevice, line::Public};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::{fd::{AsRawFd, FromRawFd}, unix::fs::{MetadataExt, OpenOptionsExt}},
    path::Path,
};

pub fn account(uid: u32) -> bool {
    // We only need to know whether this account still exists.
    uid > 0 && uid < u32::MAX - 1 && unsafe { !libc::getpwuid(uid).is_null() }
}

fn open(parent: &File, name: &str, directory: bool) -> io::Result<File> {
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    let name = CString::new(name)?;
    // Safety: one component, relative to a directory we still hold.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags | if directory { libc::O_DIRECTORY } else { 0 }) };
    if fd < 0 { return Err(io::Error::last_os_error()); }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn read(root: &File, name: &str, uid: u32) -> Done<Vec<(Public, String)>> {
    let folder = open(root, name, true)?;
    let meta = folder.metadata()?;
    if meta.dev() != root.metadata()?.dev() || !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
        return Err("Unsafe account directory".into());
    }
    let file = match open(&folder, "paired.json", false) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        file => file?,
    };
    read_file(file, uid)
}

fn read_file(file: File, uid: u32) -> Done<Vec<(Public, String)>> {
    let meta = file.metadata()?;
    const LIMIT: u64 = 16 * 1024;
    if !meta.is_file() || meta.uid() != uid || meta.nlink() != 1 || meta.mode() & 0o777 != 0o600 || meta.len() > LIMIT {
        return Err("Unsafe device list".into());
    }
    let mut bytes = vec![];
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT as usize { return Err("Device list too large".into()); }
    login::read(&bytes).map_err(|_| "Bad device list".into())
}

#[derive(Default)]
pub struct Paired {
    devices: BTreeMap<Public, (u32, String)>,
    bad: BTreeSet<String>,
    next: u32,
}
impl Paired {
    pub fn devices(&self) -> Vec<LoginDevice> {
        self.devices.iter().map(|(&key, &(id, _))| LoginDevice { key, id }).collect()
    }
    pub fn name(&self, id: u32) -> Option<&str> {
        self.devices.values().find(|d| d.0 == id).map(|d| d.1.as_str())
    }
    pub fn any(&self) -> bool {
        !self.devices.is_empty()
    }
    pub fn refresh(&mut self) -> bool {
        self.scan(&crate::files::folder().join("Paired"), 0, |uid| account(uid).then_some(uid), crate::note)
    }
    fn scan(&mut self, path: &Path, owner: u32, account: impl Fn(u32) -> Option<u32>, log: impl Fn(&str)) -> bool {
        let mut found = BTreeMap::new();
        let mut bad = BTreeSet::new();
        let mut scan = || -> Done {
            let root = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW_ANY | libc::O_DIRECTORY).open(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                file => file?,
            };
            let meta = root.metadata()?;
            if meta.uid() != owner || meta.mode() & 0o022 != 0 { return Err("Unsafe Paired directory".into()); }
            for item in fs::read_dir(path)? {
                let name = item?.file_name().into_string().unwrap_or_default();
                let Some(uid) = name.parse::<u32>().ok().filter(|u| u.to_string() == name).and_then(&account) else {
                    bad.insert("unknown account".into());
                    continue;
                };
                let Ok(list) = read(&root, &name, uid) else {
                    bad.insert(name);
                    continue;
                };
                for (key, name) in list {
                    // A list changing order mustn't end a connection.
                    let id = self.devices.get(&key).map(|d| d.0).unwrap_or_else(|| {
                        self.next = self.next.wrapping_sub(1);
                        self.next
                    });
                    found.insert(key, (id, name));
                }
            }
            Ok(())
        };
        if scan().is_err() { bad.insert("Paired".into()); }
        for name in bad.difference(&self.bad) {
            log(&format!("Ignoring unreadable device list ({name})"));
        }
        self.bad = bad;
        let changed = self.devices != found;
        self.devices = found;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laminar_locked::{hand::{Do, Hand}, line::Key, view::View};
    use std::{cell::Cell, fs::Permissions, os::unix::{ffi::OsStrExt, fs::{PermissionsExt, symlink}}};

    #[test]
    fn old_lists_are_ignored_and_removed_even_when_unreadable() -> Done {
        use laminar_keeper::OLD_LIST;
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
        let names = dir.join("devices.json");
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
            crate::files::clear_old(&dir)?;
            assert!(!old.exists() && !names.exists());
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn one_bad_list_never_disables_another_account() {
        let path = std::env::current_dir().unwrap().join(format!("test-paired-{}", std::process::id()));
        let uid = unsafe { libc::geteuid() };
        let a = path.join("501/paired.json");
        let b = path.join("502/paired.json");
        let write = |file: &Path, bytes: &[u8]| {
            fs::write(file, bytes).unwrap();
            fs::set_permissions(file, Permissions::from_mode(0o600)).unwrap();
        };
        for file in [&a, &b] {
            let dir = file.parent().unwrap();
            fs::create_dir_all(dir).unwrap();
            fs::set_permissions(dir, Permissions::from_mode(0o700)).unwrap();
        }
        let device = Key::new();
        let other = Key::new();
        let entry = |key| format!(r#"{{"name":"Phone","key":"{}"}}"#, login::encode(key));
        let list = |entries| format!(r#"{{"devices":[{entries}]}}"#);
        let valid = list(entry(&device.public));
        write(&b, list(entry(&other.public)).as_bytes());
        let mut paired = Paired::default();
        let logs = Cell::new(0);
        let scan = |p: &mut Paired| p.scan(&path, uid, |_| Some(uid), |_| logs.set(logs.get() + 1));
        for problem in 0..10 {
            write(&a, valid.as_bytes());
            scan(&mut paired);
            assert_eq!(paired.devices.len(), 2);
            match problem {
                0 => {
                    fs::remove_file(&a).unwrap();
                    symlink(&b, &a).unwrap();
                }
                1 => {
                    fs::remove_file(&a).unwrap();
                    let name = CString::new(a.as_os_str().as_bytes()).unwrap();
                    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
                }
                2 => write(&a, format!("{valid}{}", " ".repeat(16384)).as_bytes()),
                3 => write(&a, b"{"),
                4 => fs::hard_link(&a, path.join("501/extra")).unwrap(),
                5 => write(&a, list(vec![entry(&device.public); 17].join(",")).as_bytes()),
                6 => write(&a, list(format!("{},{}", entry(&device.public), entry(&[0; 32]))).as_bytes()),
                7 => write(&a, valid.replace("Phone", "A\u{202e}B").as_bytes()),
                8 => fs::set_permissions(&a, Permissions::from_mode(0o666)).unwrap(),
                _ => write(&a, valid.replace(&login::encode(&device.public), "AA==").as_bytes()),
            }
            assert!(scan(&mut paired));
            assert!(!scan(&mut paired));
            assert_eq!(logs.get(), problem + 1);
            assert_eq!(paired.devices.keys().collect::<Vec<_>>(), [&other.public]);
            fs::remove_file(&a).unwrap();
        }
        write(&a, valid.as_bytes());
        assert!(read_file(File::open(&a).unwrap(), uid + 1).is_err());
        paired.scan(&path, uid, |n| Some(if n == 501 { uid + 1 } else { uid }), |_| {});
        assert_eq!(paired.devices.keys().collect::<Vec<_>>(), [&other.public]);
        let alias = path.join("0501");
        fs::rename(path.join("501"), &alias).unwrap();
        scan(&mut paired);
        assert_eq!(paired.devices.keys().collect::<Vec<_>>(), [&other.public]);
        fs::rename(alias, path.join("501")).unwrap();
        scan(&mut paired);
        let id = paired.devices[&device.public].0;
        let mac = Key::new();
        let (mut viewer, first) = View::login(&device, &mac.public, 0).unwrap();
        let mut hand = Hand::new(mac);
        hand.allow_login(paired.devices());
        hand.opened(7, 0);
        let out = hand.came(7, &first, 1);
        let [Do::Send(7, answer)] = &out[..] else { panic!() };
        let (here, show) = viewer.hear(answer, 2).unwrap();
        assert!(show.is_none());
        let out = hand.came(7, &here.unwrap(), 3);
        let [Do::Seated(seated), Do::Send(7, ready)] = &out[..] else { panic!() };
        assert_eq!(*seated, id);
        assert!(matches!(viewer.hear(ready, 4).unwrap(), (None, Some(laminar_locked::view::Show::Ready))));
        write(&a, br#"{"devices":[]}"#);
        assert!(scan(&mut paired));
        assert_eq!(hand.allow_login(paired.devices()), [Do::Close { conn: 7, blame: false }, Do::Left(id)]);
        fs::remove_dir_all(path).unwrap();
    }
}
