//! Administrator commands for remote sign-in and permission prompts.
#[cfg(not(windows))]
fn main() {
    eprintln!("This is for Windows");
}
#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match &args.iter().map(|s| &**s).collect::<Vec<_>>()[..] {
        ["setup"] => setup::setup(),
        [op @ ("on" | "off"), sid] if sid.starts_with("S-1-") => setup::switch(op, sid, ""),
        ["prompts", sid, key] => setup::switch("prompts", sid, key),
        ["clear"] => setup::clear(),
        ["remove"] => setup::remove(),
        ["version"] => {
            println!("{}", laminar_keeper::VERSION);
            Ok(())
        }
        _ => Err("laminar-allow setup | on SID | off SID | prompts SID KEY | clear | remove | version".into()),
    };
    if let Err(e) = done {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

// On an upgrade the old paired.json can still be there, without person keys.
// Wait for the host to publish after prompts.json appeared. Only the single
// checked snapshot below is ever read for approval.
#[cfg(any(windows, test))]
fn waiting(modified: std::io::Result<std::time::SystemTime>, since: Option<std::time::SystemTime>) -> bool {
    match modified {
        Ok(at) => since.is_some_and(|start| at < start),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

#[test]
fn update_waits_for_the_first_list_with_person_keys() {
    use std::{io::ErrorKind, time::{Duration, SystemTime}};
    let old = SystemTime::UNIX_EPOCH;
    let new = old + Duration::from_secs(1);
    assert!(waiting(Err(ErrorKind::NotFound.into()), None));
    assert!(waiting(Ok(old), Some(new)));
    assert!(!waiting(Ok(new), Some(new)));
    assert!(!waiting(Ok(old), None));
    assert!(!waiting(Err(ErrorKind::PermissionDenied.into()), Some(new)));
}

#[cfg(windows)]
mod setup {
    use laminar_keeper::{
        Done, KEY, OLD_LIST, PORT, SERVICE, VERSION, grants, paired,
        win::{Handle, Rights, home, note, owner, system32},
    };
    use laminar_locked::{allow::{Grants, PROMPTS, login::{self, Change}}, line::Key};
    use std::{
        fs,
        io::{self, Write},
        os::windows::{fs::OpenOptionsExt, io::{AsRawHandle, FromRawHandle}, process::CommandExt},
        path::{Path, PathBuf},
        process::Command,
        time::Duration,
    };
    use windows::{
        Win32::{
            Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, HANDLE, WAIT_OBJECT_0},
            Security::{DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SetKernelObjectSecurity},
            Storage::FileSystem::{
                BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS,
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE, FILE_SHARE_MODE, GetFileInformationByHandle,
                MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW, WRITE_DAC,
            },
            System::{
                Com::CoTaskMemFree,
                RemoteDesktop::WTSGetActiveConsoleSessionId,
                Services::{
                    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
                    SC_STATUS_PROCESS_INFO, SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS, SERVICE_STATUS, SERVICE_STATUS_PROCESS,
                    SERVICE_STOP,
                },
                Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
            },
            UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
        },
        core::HSTRING,
    };

    const LOCK: &str = "allowed.lock";
    const NOTES: &str = r"HKLM\SYSTEM\CurrentControlSet\Services\EventLog\Application\LaminarKeeper";
    const PROGRAMS: [&str; 3] = ["laminar-keeper.exe", "laminar-door.exe", "laminar-allow.exe"];
    /// What the setup writes, as it was built, in the copy that comes with the app.
    /// Never the files beside that copy: every program of the person can write there,
    /// and these will run as Windows itself. The installed copy has nothing to bring.
    #[cfg(brings)]
    const BROUGHT: Option<[&[u8]; 3]> = Some([
        include_bytes!(concat!(env!("LAMINAR_PROGRAMS"), "/laminar-keeper.exe")),
        include_bytes!(concat!(env!("LAMINAR_PROGRAMS"), "/laminar-door.exe")),
        include_bytes!(concat!(env!("LAMINAR_PROGRAMS"), "/laminar-allow.exe")),
    ]);
    #[cfg(not(brings))]
    const BROUGHT: Option<[&[u8]; 3]> = None;

    /// One of Windows' own programs, by its full path, with these words as they are.
    fn windows(program: &str, words: &str) -> Done {
        let done = Command::new(system32().join(program)).raw_arg(words).output()?;
        if done.status.success() {
            return Ok(());
        }
        Err(format!("{program} {words}: {}", String::from_utf8_lossy(&done.stdout).trim()).into())
    }
    fn programs() -> Done<PathBuf> {
        // Safety: Windows gives a string that ends with zero, and we free it.
        unsafe {
            let path = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)?;
            let copy = path.to_string();
            CoTaskMemFree(Some(path.0.cast()));
            Ok(PathBuf::from(copy?).join("Laminar"))
        }
    }
    /// Stops the service and waits until its program has ended. False: there is none.
    fn stop() -> Done<bool> {
        // Safety: plain records, and the handles are closed.
        unsafe {
            let all = OpenSCManagerW(None, None, SC_MANAGER_CONNECT)?;
            let it = OpenServiceW(all, &HSTRING::from(SERVICE), SERVICE_QUERY_STATUS | SERVICE_STOP);
            let _ = CloseServiceHandle(all);
            let it = match it {
                Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => return Ok(false),
                it => it?,
            };
            let (mut now, mut n) = (SERVICE_STATUS_PROCESS::default(), 0);
            let room = |now: &mut SERVICE_STATUS_PROCESS| {
                std::slice::from_raw_parts_mut((now as *mut SERVICE_STATUS_PROCESS).cast::<u8>(), size_of::<SERVICE_STATUS_PROCESS>())
            };
            let asked = QueryServiceStatusEx(it, SC_STATUS_PROCESS_INFO, Some(room(&mut now)), &mut n);
            // Held before it stops, so the number can't become another program's.
            let program = (now.dwProcessId != 0).then(|| OpenProcess(PROCESS_SYNCHRONIZE, false, now.dwProcessId)).transpose();
            // An error here only means that it doesn't run, which the waiting shows.
            let _ = ControlService(it, SERVICE_CONTROL_STOP, &mut SERVICE_STATUS::default());
            let _ = CloseServiceHandle(it);
            asked?;
            if let Some(program) = program? {
                let program = Handle(program);
                if WaitForSingleObject(program.0, 30_000) != WAIT_OBJECT_0 {
                    return Err("Couldn't stop the service, so nothing was changed. Restart this PC and try again".into());
                }
            }
            Ok(true)
        }
    }
    /// Which service is in this folder. 0: none, or one from before they had numbers.
    fn version(folder: &Path) -> u32 {
        let told = Command::new(folder.join(PROGRAMS[2])).arg("version").output();
        told.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(0)
    }
    fn runs() -> bool {
        // The words it prints for a state are the same in every language.
        Command::new(system32().join("sc.exe")).args(["query", SERVICE]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("RUNNING"))
    }
    fn identity(file: &fs::File) -> io::Result<(u32, u32, u32)> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)? };
        Ok((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
    }
    fn lock(to: &Path) -> Done<fs::File> {
        let path = to.join(LOCK);
        let take = || -> io::Result<fs::File> {
            fs::create_dir_all(to)?;
            let turn = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path)?;
            turn.lock()?;
            // Uninstall may have removed our lock while we waited.
            if identity(&turn)? != identity(&fs::File::open(&path)?)? {
                return Err(io::ErrorKind::NotFound.into());
            }
            Ok(turn)
        };
        // Windows denies access to a name while deleting it. Drop the old handle before retrying.
        for _ in 0..60 {
            match take() {
                Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                result => return Ok(result?),
            }
        }
        Ok(take()?)
    }
    pub fn setup() -> Done {
        let to = programs()?;
        let _turn = lock(&to)?;
        place(&to)?;
        update(&to, Change::Clean, || Ok(()))?;
        println!("Ready");
        Ok(())
    }
    /// Called under the same lock as the account change.
    fn place(to: &Path) -> Done {
        let new = fs::canonicalize(home())? != fs::canonicalize(to)?;
        let brought = match BROUGHT {
            Some(all) if new => all,
            None if new => return Err("This copy can't set it up. Use the one that comes with the app".into()),
            _ => [&[][..]; 3],
        };
        // An old copy of the app would bring back faults that are repaired here.
        if new && version(to) > VERSION {
            return Err("This PC already has a newer version. Update Laminar first".into());
        }
        let as_new = |name: &str| to.join(format!("{name}.new"));
        let as_old = |name: &str| to.join(format!("{name}.old"));
        // Everything is there before the old one stops, and nothing older is left
        // that could come back in its place.
        for name in PROGRAMS {
            if as_old(name).exists() && fs::remove_file(as_old(name)).is_err() {
                return Err("Another Laminar setup window is still open. Close it and try again".into());
            }
        }
        for (name, bytes) in PROGRAMS.into_iter().zip(brought).filter(|_| new) {
            fs::write(as_new(name), bytes)?;
        }
        let there = stop_and_clear(to)?;
        let mut moved = vec![];
        let done = (|| -> Done {
            for name in PROGRAMS.into_iter().filter(|_| new) {
                if to.join(name).exists() {
                    fs::rename(to.join(name), as_old(name))?;
                    moved.push(name);
                }
                fs::rename(as_new(name), to.join(name))?;
            }
            begin(to, there)
        })();
        if done.is_err() && there && new {
            // The version before goes on.
            let _ = stop();
            for name in moved {
                let _ = fs::remove_file(to.join(name));
                let _ = fs::rename(as_old(name), to.join(name));
            }
            let _ = windows("net.exe", &format!("start {SERVICE}"));
        }
        done?;
        for name in PROGRAMS {
            let _ = fs::remove_file(as_old(name));
        }
        Ok(())
    }
    fn begin(to: &Path, there: bool) -> Done {
        if !to.join(KEY).exists() {
            secret(&to.join(KEY), &*Key::new().save())?;
        }
        Key::load(&fs::read(to.join(KEY))?).map_err(|_| "The key in the folder can't be used")?;
        if !to.join(PROMPTS).try_exists()? {
            save(to, &Grants::default())?;
        }
        if !there {
            let program = to.join(PROGRAMS[0]);
            windows("sc.exe", &format!(r#"create {SERVICE} binPath= "\"{}\"" start= auto DisplayName= "Laminar on locked screens""#, program.display()))?;
        }
        // So that Windows can show the notes: this one's messages are just their text.
        windows("reg.exe", &format!(r#"add "{NOTES}" /v EventMessageFile /t REG_EXPAND_SZ /d %SystemRoot%\System32\EventCreate.exe /f"#))?;
        windows("reg.exe", &format!(r#"add "{NOTES}" /v TypesSupported /t REG_DWORD /d 7 /f"#))?;
        windows("sc.exe", &format!("failureflag {SERVICE} 1"))?;
        windows("sc.exe", &format!("failure {SERVICE} reset= 86400 actions= restart/5000/restart/60000/restart/60000"))?;
        for name in PROGRAMS {
            let _ = windows("netsh.exe", &format!(r#"advfirewall firewall delete rule name="{name}""#));
        }
        let name = PROGRAMS[0];
        windows(
            "netsh.exe",
            &format!(
                r#"advfirewall firewall add rule name="{name}" dir=in action=allow protocol=TCP localport={PORT} program="{}" remoteip=LocalSubnet,100.64.0.0/10"#,
                to.join(name).display()
            ),
        )?;
        windows("net.exe", &format!("start {SERVICE}"))
    }
    fn directory(path: &Path, acl: &str) -> Done {
        use windows::Win32::Storage::FileSystem::CreateDirectoryW;
        use std::os::windows::fs::MetadataExt;
        if !path.try_exists()? {
            let rights = Rights::new(acl)?;
            unsafe { CreateDirectoryW(&HSTRING::from(path), Some(&rights.attributes()))? };
        }
        let info = path.symlink_metadata()?;
        if !info.is_dir() || info.file_attributes() & 0x400 != 0 { return Err("Unsafe folder".into()); }
        Ok(())
    }

    /// The object itself, never what a link points to and never what is in it.
    fn rights(path: &Path, acl: &str) -> Done {
        let file = fs::OpenOptions::new().access_mode(WRITE_DAC.0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0).open(path)?;
        let rights = Rights::new(acl)?;
        // Safety: both outlive the call.
        Ok(unsafe {
            SetKernelObjectSecurity(HANDLE(file.as_raw_handle()), DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                PSECURITY_DESCRIPTOR(rights.attributes().lpSecurityDescriptor))?
        })
    }
    /// Nobody can read a closed account's folder, not even Windows itself, so the hand passes it over.
    fn open(account: &Path) -> bool {
        use std::io::ErrorKind::{NotFound, PermissionDenied};
        fs::read_dir(account).map_or_else(|e| !matches!(e.kind(), NotFound | PermissionDenied), |_| true)
    }
    fn any_open(root: &Path) -> Done<bool> {
        if root.try_exists()? {
            for entry in fs::read_dir(root)? {
                if open(&entry?.path()) { return Ok(true); }
            }
        }
        Ok(false)
    }
    /// A program holding a file open can prevent deletion, but not this. False if absent.
    fn close(path: &Path) -> Done<bool> {
        if path.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) { return Ok(false); }
        // Delete, and write attributes: without that one Windows can't delete it at the restart.
        rights(path, "D:P(A;;0x110100;;;BA)")?;
        Ok(true)
    }
    fn clear_old(to: &Path) -> Done {
        for name in [OLD_LIST, "allowed.new"] {
            let path = to.join(name);
            if close(&path)? && fs::remove_file(&path).is_err() {
                note(&format!("Closed {name}. Windows can remove it at the next restart"));
                let _ = later(&path);
            }
        }
        Ok(())
    }
    /// Never bring a list back, even if program replacement rolls back.
    fn stop_and_clear(to: &Path) -> Done<bool> {
        let there = stop()?;
        if let Err(e) = clear_old(to) {
            if there { let _ = windows("net.exe", &format!("start {SERVICE}")); }
            return Err(e);
        }
        Ok(there)
    }
    /// A closed account's folder. False: a program has a file in it open, and it stays closed.
    fn clean(to: &Path, account: &Path) -> bool {
        let gone = to.join(format!("removing-{}-{}", std::process::id(), account.file_name().unwrap_or_default().display()));
        // The host looks for a closed folder once a second. Give it time
        // to close the session file, even when it missed the first look.
        for attempt in 0..=60 {
            if account.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                || fs::rename(account, &gone).is_ok() { break; }
            if attempt == 60 { return false; }
            std::thread::sleep(Duration::from_millis(50));
        }
        // Out of the hand's sight. Also those that an earlier try has left.
        for old in fs::read_dir(to).into_iter().flatten().filter_map(Result::ok).filter(|d| d.file_name().to_string_lossy().starts_with("removing-")) {
            let _ = rights(&old.path(), "D:P(A;;FA;;;BA)").and_then(|_| Ok(fs::remove_dir_all(old.path())?));
        }
        true
    }

    pub fn switch(op: &str, sid: &str, key: &str) -> Done {
        let change = match op {
            "on" => Change::On(sid),
            "off" => Change::Off(sid),
            _ => Change::One(sid, login::decode(key).map_err(|_| "Invalid device key")?),
        };
        let session = unsafe { WTSGetActiveConsoleSessionId() };
        let check = || -> Done {
            let mut here = 0;
            unsafe { windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut here)? };
            if session != here || unsafe { WTSGetActiveConsoleSessionId() } != session || owner(session).as_deref() != Some(sid) {
                return Err("The person at this PC changed".into());
            }
            Ok(())
        };
        check()?;
        let to = programs()?;
        let root = to.join("Paired");
        let account = root.join(sid);
        if op == "off" && !to.try_exists()? { return Ok(()); }
        let _turn = lock(&to)?;
        check()?;
        let installed = version(&to);
        if installed > VERSION { return Err("Update Laminar first".into()); }
        if op == "off" {
            // Revoke prompts first. Even a damaged snapshot mustn't prevent
            // closing the account, or retiring the last installation.
            check()?;
            let written = if installed >= VERSION || to.join(PROMPTS).exists() {
                update(&to, change, check)
            } else {
                Ok(())
            };
            close(&account)?;
            if !clean(&to, &account) { note("Sign in remotely is off. A program still has a file of that account open, so its closed folder stays"); }
            if !any_open(&root)? { return uninstall(&to); }
            clear_old(&to)?;
            if installed < VERSION { place(&to)?; }
            return written;
        }
        if op == "prompts" && !open(&account) { return Err("Sign-in is off".into()); }
        if op == "on" && !open(&account) && !clean(&to, &account) {
            return Err("Another program is using Laminar's files. Restart this PC and try again".into());
        }
        let first_prompts = op == "on" && !to.join(PROMPTS).try_exists()?;
        if !runs() { place(&to)?; } else { upgrade_or_clear(&to, installed)?; }
        check()?;
        directory(&root, "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a0;;;BU)")?;
        if op == "on" {
            // Add files, never subdirectories or reparses on the account directory itself.
            directory(&account, &format!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200ab;;;{sid})(A;OIIO;0x1301bf;;;{sid})"))?;
            let since = if first_prompts { Some(to.join(PROMPTS).symlink_metadata()?.modified()?) } else { None };
            let until = std::time::Instant::now() + Duration::from_secs(5);
            let path = account.join("paired.json");
            while super::waiting(path.symlink_metadata().and_then(|m| m.modified()), since) && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        update(&to, change, check)
    }

    pub fn clear() -> Done {
        let to = programs()?;
        if !to.try_exists()? { return Ok(()); }
        let _turn = lock(&to)?;
        let installed = version(&to);
        if installed > VERSION { return Err("Update Laminar first".into()); }
        if !any_open(&to.join("Paired"))? { return uninstall(&to); }
        upgrade_or_clear(&to, installed)
    }

    fn upgrade_or_clear(to: &Path, installed: u32) -> Done {
        if installed < VERSION { place(to) } else { clear_old(to) }
    }

    pub fn remove() -> Done {
        let to = programs()?;
        let _turn = if to.try_exists()? { Some(lock(&to)?) } else { None };
        uninstall(&to)
    }
    fn uninstall(to: &Path) -> Done {
        let removed = grants(to).ok();
        // Gone already if an earlier try broke off after this.
        if stop_and_clear(to)? {
            windows("sc.exe", &format!("delete {SERVICE}"))?;
        }
        for name in &PROGRAMS {
            let _ = windows("netsh.exe", &format!(r#"advfirewall firewall delete rule name="{name}""#));
        }
        if let Some(list) = removed { log_change(&list, &Grants::default()); }
        let _ = windows("reg.exe", &format!(r#"delete "{NOTES}" /f"#));
        let paired = to.join("Paired");
        if paired.try_exists()? {
            for account in fs::read_dir(&paired)? {
                let account = account?.path();
                close(&account)?;
                if !clean(to, &account) { note("A program still has a file of an account open, so its closed folder stays"); }
            }
            let _ = fs::remove_dir(paired);
        }
        let programs = PROGRAMS.iter().flat_map(|name| ["", ".new", ".old"].map(|end| format!("{name}{end}")));
        let others = [KEY, "locked.new", PROMPTS, "prompts.new", "pc.json"].map(String::from);
        for path in others.into_iter().chain(programs).map(|name| to.join(name)) {
            if path.exists() && fs::remove_file(&path).is_err() {
                // In use, as this program may be itself. Windows removes it at the
                // next restart, by its name. So it gets one that no setup until
                // then uses, or its new file would go as well.
                let gone = to.join(format!("{}.gone{}", path.file_name().unwrap_or_default().display(), std::process::id()));
                fs::rename(&path, &gone).map_err(|e| format!("{} is in use. Close its program and try again ({e})", path.display()))?;
                later(&gone)?;
            }
        }
        laminar_keeper::remove_file(&to.join(LOCK))?;
        // Only if nothing of anybody else's is in it, now or at the restart.
        if to.try_exists()? && fs::remove_dir(to).is_err() {
            later(to)?;
        }
        println!("The service is gone, with its key and prompt approvals. What is still in use goes at the next restart.");
        Ok(())
    }
    fn later(path: &Path) -> Done {
        // Safety: the path outlives the call.
        Ok(unsafe { MoveFileExW(&HSTRING::from(path), None, MOVEFILE_DELAY_UNTIL_REBOOT)? })
    }
    /// A new file that only Windows itself and administrators can read.
    fn secret(path: &Path, bytes: &[u8]) -> Done {
        // Beside it first, so there is never half a key under its name.
        let new = path.with_extension("new");
        let _ = fs::remove_file(&new);
        let rights = Rights::new("O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)")?;
        // Safety: everything that is pointed to outlives the calls.
        unsafe {
            let file = CreateFileW(
                &HSTRING::from(new.as_path()), FILE_GENERIC_WRITE.0, FILE_SHARE_MODE(0), Some(&rights.attributes()), CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL, None,
            )?;
            let mut file = fs::File::from_raw_handle(file.0);
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        Ok(fs::rename(new, path)?)
    }
    fn save(folder: &Path, list: &Grants) -> Done {
        let new = folder.join("prompts.new");
        fs::write(&new, list.write())?;
        Ok(fs::rename(new, folder.join(PROMPTS))?)
    }
    fn log_change(before: &Grants, after: &Grants) {
        for (a, b, verb) in [(before, after, "Removed"), (after, before, "Allowed")] {
            for (id, name) in a.entries() {
                if !b.entries().any(|(other, _)| other == id) {
                    note(&format!("{verb} \"{name}\" (device {id})"));
                }
            }
        }
    }
    fn update(folder: &Path, change: Change, check: impl FnOnce() -> Done) -> Done {
        let before = grants(folder)?;
        let mut list = before.clone();
        list.update(change, |who| paired::snapshot(folder, who).ok()).map_err(|_| "Device isn't ready or paired")?;
        check()?;
        if before != list {
            save(folder, &list)?;
            log_change(&before, &list);
        }
        Ok(())
    }
}
