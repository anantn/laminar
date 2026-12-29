//! For an administrator: sets the service up, lets a device in, takes one off
//! the list. It needs a permission prompt, and everything it writes can only be
//! written by administrators.
#[cfg(not(windows))]
fn main() {
    eprintln!("This is for Windows");
}
#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match &args.iter().map(|s| &**s).collect::<Vec<_>>()[..] {
        ["setup"] => setup::setup(),
        [] | ["add"] => setup::add(),
        ["let"] => setup::let_in(),
        ["ask"] => setup::ask(),
        ["list"] => setup::list(),
        [op @ ("on" | "off"), sid] if sid.starts_with("S-1-") => setup::switch(op, sid, ""),
        ["prompts", sid, key] => setup::switch("prompts", sid, key),
        ["off", id] => setup::off(id),
        ["clear"] => setup::clear(),
        ["remove"] => setup::remove(),
        ["version"] => {
            println!("{}", laminar_keeper::VERSION);
            Ok(())
        }
        _ => Err("laminar-allow setup | add | let | list | on SID | off SID | prompts SID KEY | off NUMBER | clear | remove | version".into()),
    };
    if let Err(e) = done {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod window;

#[cfg(windows)]
mod setup {
    use laminar_keeper::{
        JOIN, KEY, LIST, PORT, SERVICE, VERSION,
        join::{self, Done, Now},
        win::{Handle, Rights, home, owner, system32},
    };
    use laminar_locked::{allow::{List, login::{self, Change}}, line::Key};
    use laminar_keeper::{paired, win::note};
    use crate::window::{self, Did, Page, Window};
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
        os::windows::{fs::OpenOptionsExt, io::{AsRawHandle, FromRawHandle}, process::CommandExt},
        path::{Path, PathBuf},
        process::{Command, Stdio},
        sync::mpsc::{Receiver, RecvTimeoutError, channel},
        time::Duration,
    };
    use windows::{
        Win32::{
            Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, HANDLE, WAIT_OBJECT_0},
            Security::{DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SetKernelObjectSecurity},
            Storage::FileSystem::{
                CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE,
                FILE_SHARE_MODE, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW, WRITE_DAC,
            },
            System::{
                Com::CoTaskMemFree,
                RemoteDesktop::WTSGetActiveConsoleSessionId,
                Services::{
                    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
                    SC_STATUS_PROCESS_INFO, SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS, SERVICE_STATUS, SERVICE_STATUS_PROCESS,
                    SERVICE_STOP,
                },
                SystemInformation::{ComputerNamePhysicalDnsHostname, GetComputerNameExW},
                Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
            },
            UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
        },
        core::{HSTRING, PWSTR},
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
    /// For the app, in a window of its own: a device is let in, and before that
    /// the service comes, or is made as new as this program.
    pub fn let_in() -> Done {
        Ok(window::open(Page { head: "Getting ready…".into(), ..Page::default() }, |window, did| {
            if let Err(e) = through(window, &did) {
                window.show(Page { head: "Laminar couldn’t allow this device".into(), note: e.to_string(), yes: "Close", ..Page::default() });
                let _ = did.recv();
            }
        })?)
    }
    /// Ends when a device is in, or somebody has had enough.
    fn through(window: Window, did: &Receiver<Did>) -> Done {
        let to = programs()?;
        if version(&to) < VERSION {
            place()?;
        } else if !runs() {
            // As new as this one or newer, so it stays.
            Command::new(to.join(PROGRAMS[2])).arg("setup").output()?;
        }
        let before = ids();
        // The firewall knows that one, and the key and the list are beside it.
        let mut asks = Command::new(to.join(PROGRAMS[2])).arg("ask").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let mut words = asks.stdin.take().ok_or("no way to it")?;
        let said = BufReader::new(asks.stdout.take().ok_or("no way from it")?);
        let (tell, told) = channel();
        std::thread::spawn(move || {
            for line in said.lines().map_while(Result::ok) {
                if tell.send(line).is_err() {
                    break;
                }
            }
        });
        let pc = name()?;
        // Which device is asking, once its digits may be typed, and what was said to it.
        let (mut kind, mut asked, mut answered) = (String::new(), false, false);
        let done = 'all: loop {
            match told.recv_timeout(Duration::from_millis(50)) {
                Err(RecvTimeoutError::Disconnected) => break Err("Try again".into()),
                Err(RecvTimeoutError::Timeout) => {}
                Ok(line) => {
                    let (what, more, from) = Page::read(&line);
                    (asked, answered) = (what == "asks", false);
                    if asked {
                        kind = more.into();
                    }
                    if what == "in" {
                        break Ok(());
                    }
                    let page = match Page::show(what, more, from, &pc) {
                        Ok(page) => page,
                        Err(e) => break Err(e),
                    };
                    // Nobody meant the page that comes now with what they did before.
                    while let Ok(d) = did.try_recv() {
                        if d == Did::Closed {
                            break 'all Ok(());
                        }
                    }
                    window.show(page);
                }
            }
            match did.try_recv() {
                Err(_) => {}
                Ok(Did::Closed) => break Ok(()),
                // One answer for each device.
                Ok(_) if answered => {}
                Ok(did) if asked => {
                    answered = true;
                    // No is only for this device: the next one may be the right one.
                    let word = if let Did::Yes(digits) = did { digits } else { "no".into() };
                    // It can't be told any more: then its lines end as well.
                    let _ = writeln!(words, "{word}");
                }
                Ok(_) => break Ok(()),
            }
        };
        let _ = asks.kill();
        let _ = asks.wait();
        // Also when somebody pressed Cancel at that moment: nobody gets in unseen.
        if ids().iter().any(|id| !before.contains(id)) {
            while did.try_recv().is_ok() {}
            window.show(Page::show("in", &kind, "", &pc)?);
            let _ = did.recv();
            return Ok(());
        }
        done
    }
    /// The devices that are allowed. No number is ever used twice.
    fn ids() -> Vec<u32> {
        read().map_or(vec![], |list| list.devices().iter().map(|d| d.id).collect())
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
    pub fn setup() -> Done {
        place()?;
        change(|_| Ok(()))?;
        println!("Ready. Let a device in with: laminar-allow add");
        Ok(())
    }
    /// Puts the programs it brings where only administrators can change them.
    fn place() -> Done {
        let to = programs()?;
        fs::create_dir_all(&to)?;
        let new = fs::canonicalize(home())? != fs::canonicalize(&to)?;
        let brought = match BROUGHT {
            Some(all) if new => all,
            None if new => return Err("This copy can't set it up. Use the one that comes with the app".into()),
            _ => [&[][..]; 3],
        };
        // An old copy of the app would bring back faults that are repaired here.
        if new && version(&to) > VERSION {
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
        let there = stop()?;
        let mut moved = vec![];
        let done = (|| -> Done {
            for name in PROGRAMS.into_iter().filter(|_| new) {
                if to.join(name).exists() {
                    fs::rename(to.join(name), as_old(name))?;
                    moved.push(name);
                }
                fs::rename(as_new(name), to.join(name))?;
            }
            begin(&to, there)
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
        {
            let turn = fs::File::create(to.join(LOCK))?;
            turn.lock()?;
            let list = if to.join(LIST).try_exists()? { read()? } else { List::default() };
            // Publish the new reader's format even on an upgrade with no grants.
            save(to, &list)?;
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
        let _ = windows("netsh.exe", &format!(r#"advfirewall firewall delete rule name="{}""#, PROGRAMS[1]));
        for (name, port) in [(PROGRAMS[0], PORT), (PROGRAMS[2], JOIN)] {
            let _ = windows("netsh.exe", &format!(r#"advfirewall firewall delete rule name="{name}""#));
            windows(
                "netsh.exe",
                &format!(
                    r#"advfirewall firewall add rule name="{name}" dir=in action=allow protocol=TCP localport={port} program="{}" remoteip=LocalSubnet,100.64.0.0/10"#,
                    to.join(name).display()
                ),
            )?;
        }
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
        Ok(root.try_exists()? && fs::read_dir(root)?.filter_map(Result::ok).any(|d| open(&d.path())))
    }
    /// A file that a program holds open can stop a folder's removal, but not this.
    fn close(account: &Path) -> Done {
        if account.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) { return Ok(()); }
        rights(account, "D:P(A;;0x110000;;;BA)")
    }
    /// A closed account's folder. False: a program has a file in it open, and it stays closed.
    fn clean(to: &Path, account: &Path) -> bool {
        let gone = to.join(format!("removing-{}-{}", std::process::id(), account.file_name().unwrap_or_default().display()));
        if account.symlink_metadata().is_ok() && fs::rename(account, &gone).is_err() { return false; }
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
        if op == "off" && !to.join(LIST).try_exists()? && !open(&account) { return Ok(()); }
        if op == "prompts" && !open(&account) { return Err("Sign-in is off".into()); }
        // What an earlier switch-off left is an old list. A new one starts empty.
        if op == "on" && !open(&account) && !clean(&to, &account) {
            return Err("Another program is using Laminar's files. Restart this PC and try again".into());
        }
        let installed = version(&to);
        if installed > VERSION { return Err("Update Laminar first".into()); }
        if op != "off" && (installed < VERSION || !runs()) { place()?; }
        let turn = fs::File::create(to.join(LOCK))?;
        turn.lock()?;
        check()?;
        directory(&root, "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a0;;;BU)")?;
        if op == "on" {
            // Add files, never subdirectories or reparses on the account directory itself.
            directory(&account, &format!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200ab;;;{sid})(A;OIIO;0x1301bf;;;{sid})"))?;
            // Wait only for the name. Never retry a read, even a bad one.
            let until = std::time::Instant::now() + Duration::from_secs(5);
            let path = account.join("paired.json");
            while path.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let written = (|| -> Done<List> {
            let before = read()?;
            let mut list = before.clone();
            list.update(change, |who| paired::snapshot(&to, who).ok()).map_err(|_| "Device isn't ready or paired")?;
            check()?;
            commit(&to, &before, &list)?;
            Ok(list)
        })();
        if op != "off" { return written.map(|_| ()); }
        // The rights to answer prompts are gone. Now the rest, also if the list couldn't be read.
        close(&account)?;
        if !clean(&to, &account) { note("Sign in remotely is off. A program still has a file of that account open, so its closed folder stays"); }
        if written?.empty() && !any_open(&root)? { return uninstall(true); }
        Ok(())
    }

    pub fn remove() -> Done { uninstall(false) }
    fn uninstall(keep: bool) -> Done {
        let removed = (!keep).then(|| read().ok()).flatten();
        // Gone already if an earlier try broke off after this.
        if stop()? {
            windows("sc.exe", &format!("delete {SERVICE}"))?;
        }
        for name in &PROGRAMS {
            let _ = windows("netsh.exe", &format!(r#"advfirewall firewall delete rule name="{name}""#));
        }
        if let Some(list) = removed { log_change(&list, &List::default()); }
        let _ = windows("reg.exe", &format!(r#"delete "{NOTES}" /f"#));
        let to = programs()?;
        // First the rights, so that nothing which stays behind can count again.
        if to.join(LIST).try_exists()? && fs::remove_file(to.join(LIST)).is_err() { save(&to, &List::default())?; }
        let paired = to.join("Paired");
        if paired.try_exists()? {
            for account in fs::read_dir(&paired)? {
                let account = account?.path();
                close(&account)?;
                if !clean(&to, &account) { note("A program still has a file of an account open, so its closed folder stays"); }
            }
            let _ = fs::remove_dir(paired);
        }
        let programs = PROGRAMS.iter().flat_map(|name| ["", ".new", ".old"].map(|end| format!("{name}{end}")));
        let others = [KEY, "locked.new", LIST, "allowed.new", LOCK].map(String::from);
        for path in programs.chain(others).filter(|name| !keep || name != KEY && name != LOCK).map(|name| to.join(name)) {
            if path.exists() && fs::remove_file(&path).is_err() {
                // In use, as this program may be itself. Windows removes it at the
                // next restart, by its name. So it gets one that no setup until
                // then uses, or its new file would go as well.
                let gone = to.join(format!("{}.gone{}", path.file_name().unwrap_or_default().display(), std::process::id()));
                fs::rename(&path, &gone).map_err(|e| format!("{} is in use. Close its program and try again ({e})", path.display()))?;
                later(&gone)?;
            }
        }
        if keep { return Ok(()); }
        // Only if nothing of anybody else's is in it, now or at the restart.
        if fs::remove_dir(&to).is_err() {
            later(&to)?;
        }
        println!("The service is gone, with its key and the list of devices. What is still in use goes at the next restart.");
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
    fn save(folder: &Path, list: &List) -> Done {
        let new = folder.join("allowed.new");
        fs::write(&new, list.write())?;
        Ok(fs::rename(new, folder.join(LIST))?)
    }
    fn log_change(before: &List, after: &List) {
        for (a, b, verb) in [(before, after, "Removed"), (after, before, "Allowed")] {
            for (id, name) in a.entries() {
                if !b.entries().any(|(other, _)| other == id) {
                    note(&format!("{verb} \"{name}\" (device {id})"));
                }
            }
        }
    }
    fn commit(folder: &Path, before: &List, list: &List) -> Done {
        if before != list {
            save(folder, list)?;
            log_change(before, list);
        }
        Ok(())
    }
    fn read() -> Done<List> {
        List::read(&fs::read(programs()?.join(LIST))?).map_err(|_| "The list can't be read".into())
    }
    pub fn list() -> Done {
        for d in read()?.devices() {
            println!("{}  {}", d.id, d.name);
        }
        Ok(())
    }
    /// Reads the service's list, whichever copy of this program it is, changes it and writes it, one window after the other.
    fn change<T>(what: impl FnOnce(&mut List) -> Done<T>) -> Done<T> {
        let folder = programs()?;
        let turn = fs::File::create(folder.join(LOCK))?;
        turn.lock()?;
        let before = read()?;
        let mut list = before.clone();
        list.update(Change::Clean, |who| paired::snapshot(&folder, who).ok()).map_err(|_| "Invalid list")?;
        let done = what(&mut list)?;
        commit(&folder, &before, &list)?;
        Ok(done)
    }
    fn retire_if_unused() -> Done {
        let to = programs()?;
        let turn = fs::File::create(to.join(LOCK))?;
        turn.lock()?;
        if read()?.empty() && !any_open(&to.join("Paired"))? {
            uninstall(true)?;
        }
        Ok(())
    }
    pub fn clear() -> Done {
        let to = programs()?;
        let turn = fs::File::create(to.join(LOCK))?;
        turn.lock()?;
        // Keep the original Remove all recovery for a damaged file. A read
        // error alone must never erase anyone's switch entries.
        match List::read(&fs::read(to.join(LIST))?) {
            Ok(before) => {
                let mut list = before.clone();
                list.update(Change::Clean, |who| paired::snapshot(&to, who).ok()).map_err(|_| "Invalid list")?;
                list.clear_codes();
                commit(&to, &before, &list)?;
            }
            Err(_) => {
                save(&to, &List::default())?;
                note("Removed an unreadable list of devices");
            }
        }
        drop(turn);
        retire_if_unused()
    }
    pub fn off(id: &str) -> Done {
        let id = id.parse()?;
        change(|list| {
            if !list.devices().iter().any(|d| d.id == id) {
                return Err("There is no device with that number".into());
            }
            list.remove(id);
            Ok(())
        })?;
        retire_if_unused()
    }

    /// At a console.
    pub fn add() -> Done {
        let (said, words) = channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                let _ = said.send(line);
            }
        });
        wait(&words, |now| match now {
            Now::Waits => println!("On the other device, choose this PC in Laminar and set up \"Use it when it's locked\".\nWaiting for it. Close this window to stop."),
            Now::Again(why) => println!("That didn't work: {why}.\nWaiting for the next try."),
            Now::Asks(kind, from) => {
                print!("\n{kind} at {from} asks. Type the 4-digit code it shows: ");
                let _ = std::io::stdout().flush();
            }
            Now::Agrees => {}
            Now::In(kind) => println!("{kind} may now use this PC's locked screens."),
        })
    }
    /// For the window: a line for each thing, and the digits come as a line.
    pub fn ask() -> Done {
        let (said, words) = channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                let _ = said.send(line);
            }
            // The window has gone, and nobody would see what we ask.
            std::process::exit(0);
        });
        let done = wait(&words, |now| println!("{}", now.line("This PC")));
        if let Err(e) = &done {
            println!("error\t{e}");
        }
        done
    }
    /// This PC's name as it was written, and not in capitals as in COMPUTERNAME.
    fn name() -> Done<String> {
        let (mut text, mut n) = ([0u16; 256], 256);
        // Safety: a buffer of ours and its size.
        unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, Some(PWSTR(text.as_mut_ptr())), &mut n)? };
        Ok(String::from_utf16_lossy(&text[..n as usize]))
    }
    fn wait(words: &Receiver<String>, tell: impl Fn(Now)) -> Done {
        // The one whose session this is, not the administrator who allowed it.
        // Safety: it only reads a number.
        let person = owner(unsafe { WTSGetActiveConsoleSessionId() }).ok_or("Nobody is signed in on this PC's screen")?;
        let key = Key::load(&fs::read(programs()?.join(KEY))?).map_err(|_| "The key can't be read")?;
        join::wait(&key, words, tell, |joined| {
            change(|list| join::add(list, joined, &person))?;
            name()
        })
    }
}
