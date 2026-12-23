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
        ["off", id] => setup::off(id),
        ["remove"] => setup::remove(),
        ["version"] => {
            println!("{}", laminar_keeper::VERSION);
            Ok(())
        }
        _ => Err("laminar-allow setup | add | let | list | off NUMBER | remove | version".into()),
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
        JOIN, KEY, LIST, PORT, SERVICE, VERSION, listen, near,
        typed::{DECLINED, typed},
        win::{Handle, Rights, home, owner, system32},
    };
    use laminar_locked::{
        allow::{List, Pc, RECORD, Request},
        line::{Key, frame, unframe},
    };
    use crate::window::{self, Did, Page, Window};
    use std::{
        fs,
        io::{BufRead, BufReader, Read, Write},
        net::{IpAddr, TcpStream},
        os::windows::{io::FromRawHandle, process::CommandExt},
        path::{Path, PathBuf},
        process::{Command, Stdio},
        sync::mpsc::{Receiver, RecvTimeoutError, channel},
        time::{Duration, Instant},
    };
    use windows::{
        Win32::{
            Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, WAIT_OBJECT_0},
            Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_MODE, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW},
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

    type Done<T = ()> = Result<T, Box<dyn std::error::Error>>;
    const LOCK: &str = "allowed.lock";
    const NOTES: &str = r"HKLM\SYSTEM\CurrentControlSet\Services\EventLog\Application\LaminarKeeper";
    const WRONG: &str = "the code was wrong";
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
                    return Err("The service doesn't stop, so nothing was changed. Restart the PC and try again".into());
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
                window.show(Page { head: "That didn’t work".into(), note: e.to_string(), yes: "Close", ..Page::default() });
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
                    let (what, more) = line.split_once('\t').unwrap_or((&line, ""));
                    let (more, from) = more.split_once('\t').unwrap_or((more, ""));
                    (asked, answered) = (what == "asks", false);
                    if asked {
                        kind = more.into();
                    }
                    let page = match what {
                        "waits" | "again" => Page {
                            head: if more.is_empty() { "Waiting for the other device" } else { more }.into(),
                            note: format!("Open Laminar on it and set up “Reach {pc} when it’s locked”."),
                            no: "Cancel",
                            ..Page::default()
                        },
                        "asks" => Page {
                            head: format!("{more} wants to use this PC when it’s locked"),
                            note: "Type the 4 digits on its screen.".into(),
                            digits: true,
                            from: from.into(),
                            no: "Decline",
                            yes: "Let in",
                        },
                        "agrees" => Page { head: "Confirm on the other device".into(), no: "Cancel", ..Page::default() },
                        "in" => break Ok(()),
                        _ => break Err(more.into()),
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
            window.show(Page { head: format!("{kind} can now use this PC when it’s locked"), yes: "Done", ..Page::default() });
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
            return Err("This PC has a newer one already. Update Laminar first".into());
        }
        let as_new = |name: &str| to.join(format!("{name}.new"));
        let as_old = |name: &str| to.join(format!("{name}.old"));
        // Everything is there before the old one stops, and nothing older is left
        // that could come back in its place.
        for name in PROGRAMS {
            if as_old(name).exists() && fs::remove_file(as_old(name)).is_err() {
                return Err("Another window of this program is still open. Close it and try again".into());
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
        if !to.join(LIST).exists() {
            save(to, &List::default())?;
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
        for (name, port) in [(PROGRAMS[1], PORT), (PROGRAMS[2], JOIN)] {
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
    pub fn remove() -> Done {
        // Gone already if an earlier try broke off after this.
        if stop()? {
            windows("sc.exe", &format!("delete {SERVICE}"))?;
        }
        for name in &PROGRAMS[1..] {
            let _ = windows("netsh.exe", &format!(r#"advfirewall firewall delete rule name="{name}""#));
        }
        let _ = windows("reg.exe", &format!(r#"delete "{NOTES}" /f"#));
        let to = programs()?;
        let programs = PROGRAMS.iter().flat_map(|name| ["", ".new", ".old"].map(|end| format!("{name}{end}")));
        let others = [KEY, "locked.new", LIST, "allowed.new", LOCK].map(String::from);
        for path in programs.chain(others).map(|name| to.join(name)) {
            if path.exists() && fs::remove_file(&path).is_err() {
                // In use, as this program may be itself. Windows removes it at the
                // next restart, by its name. So it gets one that no setup until
                // then uses, or its new file would go as well.
                let gone = to.join(format!("{}.gone{}", path.file_name().unwrap_or_default().display(), std::process::id()));
                fs::rename(&path, &gone).map_err(|e| format!("{} is in use. Close its program and try again ({e})", path.display()))?;
                later(&gone)?;
            }
        }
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
        let mut list = read()?;
        let done = what(&mut list)?;
        save(&folder, &list)?;
        Ok(done)
    }
    pub fn off(id: &str) -> Done {
        let id = id.parse()?;
        change(|list| {
            if !list.devices().iter().any(|d| d.id == id) {
                return Err("There is no device with that number".into());
            }
            list.remove(id);
            Ok(())
        })
    }

    /// One limit for the whole record, however slowly it comes.
    fn take(stream: &mut TcpStream, got: &mut Vec<u8>, most: u64) -> Done<Vec<u8>> {
        let until = Instant::now() + Duration::from_secs(most);
        let mut buf = [0; 4096];
        loop {
            if let Some(record) = unframe(got, RECORD).map_err(|_| "not a Laminar device")? {
                return Ok(record);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the device took too long".into());
            }
            stream.set_read_timeout(Some(left))?;
            match stream.read(&mut buf)? {
                0 => return Err("the device went away".into()),
                n => got.extend(&buf[..n]),
            }
        }
    }
    /// What happens while a device is let in.
    enum Now<'a> {
        Waits,
        Again(&'a str),
        Asks(&'a str, IpAddr),
        Agrees,
        In(&'a str),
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
            Now::Waits => println!("On the other device, choose this PC in Laminar and set up \"Reach it when it's locked\".\nWaiting for it. Close this window to stop."),
            Now::Again(why) => println!("That didn't work: {why}.\nWaiting for the next try."),
            Now::Asks(kind, from) => {
                print!("\n{kind} at {from} asks. Type the 4 digits it shows: ");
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
        let done = wait(&words, |now| match now {
            Now::Waits => println!("waits"),
            Now::Again(why) if why == DECLINED => println!("waits"),
            Now::Again(why) if why == WRONG => println!("again\tThe digits didn’t match"),
            Now::Again(_) => println!("again\tThat didn’t work"),
            Now::Asks(kind, from) => println!("asks\t{kind}\t{from} · {}", way(from)),
            Now::Agrees => println!("agrees"),
            Now::In(kind) => println!("in\t{kind}"),
        });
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
    fn way(from: IpAddr) -> &'static str {
        match from {
            IpAddr::V4(ip) if ip.is_loopback() => "This PC",
            IpAddr::V4(ip) if ip.octets()[0] == 100 => "Tailscale",
            _ => "This network",
        }
    }
    /// Waits for a device, asks for its code, and writes it down.
    fn wait(words: &Receiver<String>, tell: impl Fn(Now)) -> Done {
        // The one whose session this is, not the administrator who allowed it.
        // Safety: it only reads a number.
        let person = owner(unsafe { WTSGetActiveConsoleSessionId() }).ok_or("Nobody is signed in on this PC's screen")?;
        let key = Key::load(&fs::read(programs()?.join(KEY))?).map_err(|_| "The key can't be read")?;
        let listener = listen(JOIN).map_err(|e| match e.raw_os_error() {
            Some(10048 | 10013) => format!("Another window like this one is open, or a program uses port {JOIN}"),
            _ => format!("Port {JOIN} can't be used ({e})"),
        })?;
        let mut wrong = 0;
        tell(Now::Waits);
        loop {
            let (mut stream, from) = listener.accept()?;
            if !near(from.ip()) {
                continue;
            }
            stream.set_write_timeout(Some(Duration::from_secs(10)))?;
            match one(&mut stream, from.ip().to_canonical(), &key, &person, words, &tell) {
                Ok(name) => {
                    tell(Now::In(&name));
                    return Ok(());
                }
                Err(e) => {
                    // Each try is one guess at the code, for somebody who isn't who they say.
                    wrong += e.to_string().contains(WRONG) as u32;
                    if wrong == 5 {
                        return Err("Five wrong codes. Start this again to go on".into());
                    }
                    tell(Now::Again(&e.to_string()));
                }
            }
        }
    }
    fn one(stream: &mut TcpStream, from: IpAddr, key: &Key, person: &str, words: &Receiver<String>, tell: &impl Fn(Now)) -> Done<String> {
        let mut got = vec![];
        let asked = Request::read(&take(stream, &mut got, 5)?).map_err(|_| "not a Laminar device")?;
        // Its own words may be the digits it wants typed, so none of them is shown.
        let kind = laminar_code::kind(&asked.name);
        let code = typed(stream, words, || tell(Now::Asks(kind, from)))?;
        let (answered, half) = asked.typed(code.trim()).map_err(|_| "that isn't a code of 4 digits")?;
        stream.write_all(&frame(&half))?;
        // Its person has to agree there first.
        tell(Now::Agrees);
        let joined = answered.keys(&take(stream, &mut got, 90)?).map_err(|_| WRONG)?;
        change(|list| Ok(list.add(&joined, person).map_err(|_| "the list is full, take a device off first")?))?;
        let pc = Pc { key: key.public, name: name()?, port: PORT };
        stream.write_all(&frame(&joined.done(&pc).map_err(|_| "no answer")?))?;
        Ok(kind.into())
    }
}
