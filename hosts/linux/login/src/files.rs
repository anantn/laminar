use crate::{Done, paired};
use laminar_keeper::KEY;
use laminar_locked::line::Key;
use std::{
    fs::{self, OpenOptions, Permissions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};
use zeroize::Zeroizing;
#[cfg(target_os = "linux")]
use {
    laminar_keeper::{PORT, remove_file},
    laminar_locked::allow::login,
    std::fs::File,
};

pub const VERSION: u32 = 1;

pub fn folder() -> &'static Path {
    Path::new("/var/lib/laminar/login")
}

fn root(path: &Path, create: bool) -> Done {
    for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if create && !dir.try_exists()? {
            fs::DirBuilder::new().mode(0o755).create(dir)?;
            fs::set_permissions(dir, Permissions::from_mode(0o755))?;
        }
        let m = dir.symlink_metadata()?;
        if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
            return Err("Unsafe login directory".into());
        }
    }
    Ok(())
}

pub fn check() -> Done {
    root(&folder().join("Paired"), false)
}

pub fn key() -> Done<Key> {
    let file =
        OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(folder().join(KEY))?;
    let m = file.metadata()?;
    if !m.is_file() || m.uid() != 0 || m.mode() & 0o7777 != 0o600 || m.nlink() != 1 || m.len() != 64 {
        return Err("Unsafe login key".into());
    }
    let mut bytes = Zeroizing::new(vec![]);
    file.take(65).read_to_end(&mut bytes)?;
    Key::load(&bytes).map_err(|_| "Invalid login key".into())
}

fn write(name: &str, bytes: &[u8], mode: u32) -> Done {
    let path = folder().join("writing");
    if path.try_exists()? {
        fs::remove_file(&path)?;
    }
    let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&path)?;
    file.write_all(bytes)?;
    file.set_permissions(Permissions::from_mode(mode))?;
    file.sync_all()?;
    fs::rename(path, folder().join(name))?;
    Ok(())
}

fn automatic(config: &str) -> bool {
    let mut section = String::new();
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line.to_ascii_lowercase();
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = value.trim().trim_matches(['"', '\'']);
        match key.trim().to_ascii_lowercase().as_str() {
            "automaticloginenable" | "timedloginenable" | "autologin-guest" | "relogin" => {
                if !matches!(&*value.to_ascii_lowercase(), "false" | "no" | "0" | "") {
                    return true;
                }
            }
            "user" if section == "[autologin]" && !value.is_empty() => return true,
            "autologin-user" if !value.is_empty() => return true,
            _ => {}
        }
    }
    false
}

pub fn manager() -> Done {
    let service = fs::canonicalize("/etc/systemd/system/display-manager.service").ok();
    let name = service.as_ref().and_then(|p| p.file_stem()).and_then(|s| s.to_str());
    let (files, dirs): (&[&str], &[&str]) = match name {
        Some("gdm" | "gdm3") => {
            (&["/etc/gdm/custom.conf", "/etc/gdm3/custom.conf", "/etc/gdm3/daemon.conf", "/run/gdm/custom.conf"], &[])
        }
        Some("sddm") => {
            (&["/etc/sddm.conf"], &["/usr/lib/sddm/sddm.conf.d", "/usr/local/lib/sddm/sddm.conf.d", "/etc/sddm.conf.d"])
        }
        Some("lightdm") => (
            &["/etc/lightdm/lightdm.conf"],
            &[
                "/usr/share/lightdm/lightdm.conf.d",
                "/usr/local/share/lightdm/lightdm.conf.d",
                "/etc/xdg/lightdm/lightdm.conf.d",
                "/etc/lightdm/lightdm.conf.d",
            ],
        ),
        _ => return Err("Sign in remotely needs GDM, SDDM or LightDM.".into()),
    };
    let mut paths: Vec<_> = files.iter().map(PathBuf::from).collect();
    for dir in dirs {
        if Path::new(dir).try_exists()? {
            for item in fs::read_dir(dir)? {
                let p = item?.path();
                if p.extension().is_some_and(|e| e == "conf") {
                    paths.push(p);
                }
            }
        }
    }
    for path in paths {
        if path.try_exists()? && automatic(&fs::read_to_string(path)?) {
            return Err("Turn off automatic sign-in first.".into());
        }
    }
    Ok(())
}

fn tried(device: &Path) -> bool {
    const TRIED: &[&str] = &["virtio_gpu"];
    let driver = |p: &Path| fs::read_link(p.join("driver")).ok()?.file_name()?.to_str().map(str::to_owned);
    let Some(name) = driver(device) else { return false };
    if name != "virtio-pci" {
        return TRIED.contains(&name.as_str());
    }
    // virtgpu registers the DRM card on the PCI parent. Check the actual
    // virtio child, never accept a card on the strength of its transport.
    let Ok(children) = fs::read_dir(device) else { return false };
    children.flatten().any(|child| {
        child
            .file_name()
            .to_string_lossy()
            .strip_prefix("virtio")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            && driver(&child.path()).is_some_and(|s| TRIED.contains(&s.as_str()))
    })
}

// A second card could put the greeter on a different seat.
pub fn card() -> Done<PathBuf> {
    let mut found = None;
    for item in fs::read_dir("/sys/class/drm")? {
        let p = item?.path();
        let name = p.file_name().unwrap().to_string_lossy();
        if !name.strip_prefix("card").is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        if found.is_some() || !tried(&p.join("device")) {
            return Err("Sign in remotely hasn’t been tested with this graphics card.".into());
        }
        found = Some(Path::new("/dev/dri").join(&*name));
    }
    found.ok_or_else(|| "No graphics card found for remote sign-in.".into())
}

fn service(action: &str) -> Done {
    let mut command = Command::new("/usr/bin/systemctl");
    command.env_clear().arg(action);
    if action == "enable" || Path::new("/run/systemd/system").exists() {
        command.arg("--now");
    }
    if !command.args(["--quiet", "laminar-login.service"]).status()?.success() {
        return Err("Couldn’t change the remote sign-in service.".into());
    }
    Ok(())
}

fn off(name: &str) -> PathBuf {
    folder().join(format!("off-{name}"))
}

pub fn enabled(uid: u32) -> Option<u32> {
    (matches!(off(&uid.to_string()).try_exists(), Ok(false)) && paired::account(uid)).then_some(uid)
}

// A mount can reappear between umount2 and open. Pin the underlying directory
// as in paired::read, including for cleanup after the rename.
#[cfg(target_os = "linux")]
fn account_dir(dir: &Path) -> Done<Option<File>> {
    use std::{
        ffi::CString,
        io,
        os::fd::{AsRawFd, FromRawFd},
    };
    let path = CString::new(dir.as_os_str().as_encoded_bytes())?;
    for _ in 0..32 {
        if unsafe { libc::umount2(path.as_ptr(), libc::MNT_DETACH | libc::UMOUNT_NOFOLLOW) } == 0 {
            continue;
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::ENOENT) => return Ok(None),
            Some(libc::EINVAL) => break,
            _ => return Err(e.into()),
        }
    }
    let parent = File::open(dir.parent().unwrap())?;
    let name = CString::new(dir.file_name().unwrap().as_encoded_bytes())?;
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_DIRECTORY | libc::O_CLOEXEC) as u64;
    how.resolve = libc::RESOLVE_NO_XDEV | libc::RESOLVE_NO_SYMLINKS;
    let fd = unsafe {
        libc::syscall(libc::SYS_openat2, parent.as_raw_fd(), name.as_ptr(), &how, std::mem::size_of_val(&how))
    };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(Some(unsafe { File::from_raw_fd(fd as i32) }))
}

#[cfg(target_os = "linux")]
fn revoke(dir: &Path) -> Done {
    use std::os::fd::AsRawFd;
    // Keep the veto outside the account's control until its old list is out of the scan.
    let marker = off(dir.file_name().unwrap().to_str().ok_or("Invalid account")?);
    if let Err(e) = fs::write(&marker, []) {
        service("disable")?;
        return Err(e.into());
    }
    if let Some(account) = account_dir(dir)? {
        let old = folder().join(format!("removing-{}", account.metadata()?.ino()));
        fs::rename(dir, &old)?;
        unsafe { libc::unlinkat(account.as_raw_fd(), c"paired.json".as_ptr(), 0) };
        if fs::remove_dir(&old).is_err() {
            eprintln!("Left a nonempty account directory outside Paired");
        }
    }
    fs::remove_file(marker)?;
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn allow(action: &str) -> Done {
    if action == "version" {
        println!("{VERSION}");
        return Ok(());
    }
    let paired = folder().join("Paired");
    root(folder(), true)?;
    let lock = File::open(folder())?;
    lock.lock()?;
    let mut result = if action == "remove" { service("disable") } else { Ok(()) };
    root(&paired, true)?;
    let active = || -> Done<Vec<String>> {
        let mut names = vec![];
        for entry in fs::read_dir(&paired)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if !off(&name).try_exists()? {
                names.push(name);
            }
        }
        Ok(names)
    };
    if action == "list" {
        for name in active()? {
            println!("{name}");
        }
        return Ok(());
    }
    if action == "remove" {
        for entry in fs::read_dir(&paired)?.collect::<Vec<_>>() {
            let cleared = entry.map_err(Into::into).and_then(|e| revoke(&e.path()));
            result = result.and(cleared); // Keep the first error and try every account.
        }
    } else {
        let uid = std::env::var("PKEXEC_UID").or_else(|_| std::env::var("SUDO_UID"))?.parse::<u32>()?;
        if !paired::account(uid) {
            return Err("Sign in to your account first.".into());
        }
        let dir = paired.join(uid.to_string());
        match action {
            "on" => {
                manager()?;
                card()?;
                if !folder().join(KEY).try_exists()? {
                    write(KEY, &Key::new().save()[..], 0o600)?;
                }
                let public = login::encode(&key()?.public);
                if off(&uid.to_string()).try_exists()? {
                    revoke(&dir)?;
                }
                let account = account_dir(&dir)?;
                let new = account.is_none();
                if let Some(account) = account {
                    let m = account.metadata()?;
                    if m.uid() != uid || m.mode() & 0o777 != 0o700 {
                        return Err("Unsafe login account".into());
                    }
                } else {
                    // Root owns both directories until the final chown.
                    fs::DirBuilder::new().mode(0o700).create(&dir)?;
                    fs::set_permissions(&dir, Permissions::from_mode(0o700))?;
                    std::os::unix::fs::chown(&dir, Some(uid), None)?;
                }
                let json = format!(r#"{{"key":"{public}","port":{PORT}}}"#);
                result = write("linux.json", json.as_bytes(), 0o644).and_then(|_| service("enable"));
                if result.is_ok() || !new {
                    return result;
                }
                result = result.and(revoke(&dir));
            }
            "off" => result = revoke(&dir),
            _ => return Err("Unknown remote sign-in command.".into()),
        }
        if !active()?.is_empty() {
            return result;
        }
        result = result.and(service("disable"));
    }
    result.and(remove_file(&folder().join("linux.json")).map_err(Into::into))
}

#[cfg(test)]
mod tests {
    #[test]
    fn virtio_pci_needs_a_tested_child_driver() {
        use std::{fs, os::unix::fs::symlink};
        let p = std::env::current_dir().unwrap().join(format!("test-gpu-{}", std::process::id()));
        fs::create_dir(&p).unwrap();
        symlink("drivers/virtio-pci", p.join("driver")).unwrap();
        assert!(!super::tried(&p));
        fs::create_dir(p.join("virtio4")).unwrap();
        symlink("../drivers/virtio_gpu", p.join("virtio4/driver")).unwrap();
        assert!(super::tried(&p));
        fs::remove_file(p.join("driver")).unwrap();
        for name in ["nvidia", "i915", "xe", "amdgpu"] {
            symlink(name, p.join("driver")).unwrap();
            assert!(!super::tried(&p));
            fs::remove_file(p.join("driver")).unwrap();
        }
        fs::remove_dir_all(p).unwrap();
    }

    #[test]
    fn auto_login_and_timed_login_stay_out() {
        for config in [
            "[daemon]\nAutomaticLoginEnable = True",
            "TimedLoginEnable=1",
            "[Autologin]\nUser=tester",
            "[Seat:*]\nautologin-user=other",
        ] {
            assert!(super::automatic(config));
        }
        assert!(!super::automatic("#AutomaticLoginEnable=True\n[Last]\nUser=tester"));
    }
}
