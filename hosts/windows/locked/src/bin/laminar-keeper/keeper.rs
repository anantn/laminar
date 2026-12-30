//! The keeper: starts the door and the hand, and starts them anew whenever who
//! uses the PC changes, prompt approvals change, or one of them ends. It reads nothing
//! that comes from outside.
use laminar_keeper::{
    KEY, PORT, SERVICE, VERSION,
    win::{Handle, home, note},
};
use laminar_locked::{allow::{PROMPTS, login}, line::Key};
use std::{net::TcpListener, os::windows::{io::AsRawSocket, fs::OpenOptionsExt}, io::Write};
use std::{
    ffi::c_void,
    fs,
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HANDLE_FLAG_INHERIT, NO_ERROR, SetHandleInformation, WAIT_TIMEOUT},
        Security::{
            CreateRestrictedToken, CreateWellKnownSid, DISABLE_MAX_PRIVILEGE, DuplicateTokenEx, LOGON32_LOGON_SERVICE,
            LOGON32_PROVIDER_WINNT50, LogonUserW, PSID, SID_AND_ATTRIBUTES, SecurityImpersonation, SetTokenInformation,
            TOKEN_ALL_ACCESS, TOKEN_MANDATORY_LABEL, TokenIntegrityLevel, TokenPrimary, TokenSessionId, WinLowLabelSid,
        },
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FindCloseChangeNotification,
            FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::{
            JobObjects::{
                CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
            },
            Pipes::CreatePipe,
            RemoteDesktop::WTSGetActiveConsoleSessionId,
            Services::{
                RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SESSIONCHANGE, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
                SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SESSIONCHANGE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP,
                SERVICE_RUNNING, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE, SERVICE_STOPPED,
                SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus, StartServiceCtrlDispatcherW,
            },
            SystemServices::SE_GROUP_INTEGRITY,
            Threading::{
                CREATE_NO_WINDOW, CreateEventW, CreateProcessAsUserW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
                GetCurrentProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcessToken,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY,
                PROCESS_INFORMATION, STARTUPINFOEXW, STARTUPINFOW, SetEvent, UpdateProcThreadAttribute, WaitForMultipleObjects, WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::{WTS_CONSOLE_CONNECT, WTS_CONSOLE_DISCONNECT, WTS_SESSION_LOGOFF, WTS_SESSION_LOGON},
    },
    core::{HSTRING, PCWSTR, PWSTR, Result, w},
};

/// Set whenever something has changed. An event that Windows clears itself.
static CHANGED: OnceLock<usize> = OnceLock::new();
static STOP: AtomicBool = AtomicBool::new(false);
fn changed() -> HANDLE {
    // Safety: made once, and never closed.
    HANDLE(*CHANGED.get_or_init(|| unsafe { CreateEventW(None, false, false, None) }.map_or(0, |h| h.0 as usize)) as *mut c_void)
}

pub fn service() -> i32 {
    let mut name: Vec<u16> = SERVICE.encode_utf16().chain([0]).collect();
    let table = [SERVICE_TABLE_ENTRYW { lpServiceName: PWSTR(name.as_mut_ptr()), lpServiceProc: Some(start) }, Default::default()];
    // Safety: the table and the name outlive the call, which returns when the
    // service has stopped. Started by a person, it fails at once.
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }.map_or(1, |_| 0)
}
extern "system" fn start(_: u32, _: *mut PWSTR) {
    // Safety: the handler lives as long as the program.
    let Ok(status) = (unsafe { RegisterServiceCtrlHandlerExW(&HSTRING::from(SERVICE), Some(told), None) }) else { return };
    tell(status, SERVICE_RUNNING);
    keep();
    tell(status, SERVICE_STOPPED);
}
fn tell(to: SERVICE_STATUS_HANDLE, state: SERVICE_STATUS_CURRENT_STATE) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE,
        ..Default::default()
    };
    // Safety: a plain record.
    unsafe { drop(SetServiceStatus(to, &status)) }
}
extern "system" fn told(control: u32, event: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    let wake = match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            STOP.store(true, Ordering::SeqCst);
            true
        }
        // Locking and unlocking stay in the same session, and the hand sees those itself.
        SERVICE_CONTROL_SESSIONCHANGE => {
            matches!(event, WTS_CONSOLE_CONNECT | WTS_CONSOLE_DISCONNECT | WTS_SESSION_LOGON | WTS_SESSION_LOGOFF)
        }
        SERVICE_CONTROL_INTERROGATE => false,
        _ => return 120, // ERROR_CALL_NOT_IMPLEMENTED
    };
    if wake {
        // Safety: the event is never closed.
        unsafe { drop(SetEvent(changed())) };
    }
    NO_ERROR.0
}

/// So many tries follow each other in a second each, then it takes its time.
const QUICK: u32 = 10;
fn keep() {
    let home = home();
    // Safety: a folder that exists. Closed below.
    let files = unsafe {
        FindFirstChangeNotificationW(&HSTRING::from(home.as_path()), false, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE)
    };
    let Ok(files) = files else { broken("The folder can't be watched") };
    // Retain the exclusive socket even while there is no console session.
    let path = home.join("pc.json");
    let _ = fs::remove_file(&path);
    let mut reported = false;
    let listener = loop {
        match laminar_keeper::listen(PORT) {
            Ok(socket) => break socket,
            Err(_) if !reported => {
                note(&format!("Can't hold port {PORT}. Remote sign-in is unavailable"));
                reported = true;
            }
            Err(_) => {}
        }
        unsafe { WaitForMultipleObjects(&[changed()], false, 1000) };
        if STOP.load(Ordering::SeqCst) { return; }
    };
    let _offer = publish(&path).unwrap_or_else(|_| broken("Can't publish the PC's public key"));
    let mut pause = Duration::ZERO;
    let mut failed = 0;
    // Outlive a hand replaced during a prompt. Its pipe closes, but the
    // arm can still owe releases when Default comes back.
    let mut arms: Vec<(u32, Handle, Handle)> = vec![];
    while !STOP.load(Ordering::SeqCst) {
        let list = fs::read(home.join(PROMPTS)).unwrap_or_default();
        let pair = match Pair::start(&home, &listener) {
            Ok(pair) => {
                failed = 0;
                Some(pair)
            }
            // While people change, Windows starts nothing in the new session
            // for a moment. That is no news.
            Err(e) => {
                failed += 1;
                if failed == QUICK {
                    note(&format!("Could not start: {e}"));
                }
                None
            }
        };
        let began = Instant::now();
        let mut waits = vec![changed(), files];
        waits.extend(pair.iter().flat_map(|p| [p.door.0, p.hand.0, p.request.0]));
        // A failed start is tried again.
        let most = match failed {
            _ if pair.is_some() => u32::MAX,
            ..QUICK => 1000,
            _ => 10_000,
        };

        loop {
            // Safety: all of them are open.
            let which = unsafe { WaitForMultipleObjects(&waits, false, most) };
            if which.0 == 4 && let Some(pair) = &pair {
                let mut ends = [0; 16];
                // At most one per session. A disconnected console may
                // still be waiting to release its keys after a user switch.
                arms.retain(|(_, p, _)| unsafe { WaitForSingleObject(p.0, 0) } == WAIT_TIMEOUT);
                if !arms.iter().any(|(s, ..)| *s == pair.session) {
                    match pair.arm(&mut ends) {
                        Ok((p, job)) => arms.push((pair.session, p, job)),
                        Err(e) => {
                            note(&format!("Could not start the arm: {e}"));
                            ends.fill(0);
                        }
                    }
                }
                if (&pair.reply).write_all(&ends).is_err() { break; }
                continue;
            }
            if which.0 == 1 {
                // Safety: the same.
                if unsafe { FindNextChangeNotification(files) }.is_err() {
                    broken("The folder can't be watched any more");
                }
                // Something else in the folder, or it is still being written.
                std::thread::sleep(Duration::from_millis(100));
                if fs::read(home.join(PROMPTS)).unwrap_or_default() == list {
                    continue;
                }
            }
            // One of the two ended by itself: again, but not in a hurry.
            pause = if which.0 >= 2 && which != WAIT_TIMEOUT && began.elapsed() < Duration::from_secs(60) {
                (pause * 2).clamp(Duration::from_secs(1), Duration::from_secs(60))
            } else {
                Duration::ZERO
            };
            break;
        }
        if let Some(pair) = pair {
            // Close the door first. Give the hand time to log the end
            // and close its arm pipes before its own job goes away.
            let [door, _hand] = pair.jobs;
            drop(door);
            unsafe { WaitForSingleObject(pair.hand.0, 250) };
        }
        // Stopping, or new approvals, doesn't wait for the end of this.
        // Safety: both are open.
        unsafe { WaitForMultipleObjects(&[changed(), files], false, pause.as_millis() as u32) };
    }
    for (_, p, _job) in arms { unsafe { WaitForSingleObject(p.0, 250) }; }
    // Safety: no longer used.
    unsafe { drop(FindCloseChangeNotification(files)) };
}

// Windows removes the offer even on a crash. Readers must share deletion.
fn publish(path: &Path) -> std::io::Result<fs::File> {
    use windows::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
    let key = Key::load(&fs::read(home().join(KEY))?).map_err(|_| std::io::ErrorKind::InvalidData)?;
    let mut file = fs::OpenOptions::new().create_new(true).write(true)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0).open(path)?;
    write!(file, r#"{{"key":"{}","port":{PORT},"version":{VERSION}}}"#, login::encode(&key.public))?;
    file.flush()?;
    Ok(file)
}
/// Ends without a word to Windows, which counts as a crash: then it starts the
/// service again, as it was told at the setup. The jobs end the other two.
fn broken(why: &str) -> ! {
    note(why);
    std::process::exit(5)
}

/// The door and the hand. Dropping it ends both, as does the keeper's own end.
struct Pair {
    door: Handle,
    hand: Handle,
    jobs: [Handle; 2],
    /// The hand's ends of the pipes. It copies them out of this process.
    _ends: [Handle; 3],
    request: Handle,
    reply: fs::File,
    session: u32,
}
impl Pair {
    fn start(home: &Path, listener: &TcpListener) -> Result<Pair> {
        let ((hand_in, door_out), (door_in, hand_out)) = (pipe()?, pipe()?);
        let jobs = [job()?, job()?];
        let session = unsafe { WTSGetActiveConsoleSessionId() };
        let request = Handle(unsafe { CreateEventW(None, false, false, None)? });
        let (answer, reply) = pipe()?;
        // As before the hand copies its ends from us. It can ring for an
        // arm, but can't specify the session, token, program or handles.
        let line = format!("hand {} {} {} {} {}", std::process::id(), hand_in.0.0 as usize,
            hand_out.0.0 as usize, request.0.0 as usize, answer.0.0 as usize);
        let hand = start_as(&system(session)?, &home.join("laminar-keeper.exe"), &line, &[], &jobs[1], "winsta0\\winlogon", HAND)?;
        let socket = HANDLE(listener.as_raw_socket() as _);
        let line = format!("{} {} {}", door_in.0.0 as usize, door_out.0.0 as usize, socket.0 as usize);
        let door = start_as(&nobody()?, &home.join("laminar-door.exe"), &line, &[door_in.0, door_out.0, socket], &jobs[0], "", DOOR)?;
        use std::os::windows::io::FromRawHandle;
        let reply = unsafe { fs::File::from_raw_handle(std::mem::ManuallyDrop::new(reply).0.0) };
        Ok(Pair { door, hand, jobs, _ends: [hand_in, hand_out, answer], request, reply, session })
    }

    fn arm(&self, ends: &mut [u8; 16]) -> Result<(Handle, Handle)> {
        use windows::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, ERROR_NO_TOKEN};
        let ((from, send), (receive, to)) = (pipe()?, pipe()?);
        let job = job()?;
        let token = restricted(self.session)?;
        if unsafe { WTSGetActiveConsoleSessionId() } != self.session { return Err(ERROR_NO_TOKEN.into()); }
        // Only these two ends are inherited. In particular the arm cannot
        // duplicate handles from either of the SYSTEM processes.
        let line = format!("arm {} {}", from.0.0 as usize, to.0.0 as usize);
        let process = start_as(&token, &home().join("laminar-keeper.exe"), &line, &[from.0, to.0],
            &job, r"winsta0\default", HAND | 1 << 36)?;
        for (end, bytes) in [receive, send].iter().zip(ends.as_chunks_mut::<8>().0) {
            let mut copy = HANDLE::default();
            unsafe { DuplicateHandle(GetCurrentProcess(), end.0, self.hand.0, &mut copy, 0, false, DUPLICATE_SAME_ACCESS)? };
            bytes.copy_from_slice(&(copy.0 as u64).to_le_bytes());
        }
        Ok((process, job))
    }
}
/// What the door can't do even if it is taken over, beside starting programs.
/// The bits are PROCESS_CREATION_MITIGATION_POLICY_* in WinBase.h.
const DOOR: u64 = HAND
    | 1 << 36 // no code made while it runs
    | 1 << 28; // no calls to the graphics part of the kernel
/// The hand needs that, and a graphics driver, which may make code.
const HAND: u64 = 1 << 32 // no way to extend it
    | 1 << 52 // no libraries from other computers
    | 1 << 56; // and none marked as written by a program of low integrity

fn pipe() -> Result<(Handle, Handle)> {
    let (mut from, mut to) = (HANDLE::default(), HANDLE::default());
    // Safety: both are ours.
    unsafe { CreatePipe(&mut from, &mut to, None, 1 << 16)? };
    Ok((Handle(from), Handle(to)))
}
/// A box for one process, which ends with it.
fn job() -> Result<Handle> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    // Safety: a record of the size that is given.
    unsafe {
        let job = Handle(CreateJobObjectW(None, None)?);
        SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32)?;
        Ok(job)
    }
}
/// The keeper's own rights, but in the session that is on the screen.
fn system(session: u32) -> Result<Handle> {
    let (mut mine, mut there) = (HANDLE::default(), HANDLE::default());
    // Safety: plain records of the sizes that are given.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut mine)?;
        let mine = Handle(mine);
        DuplicateTokenEx(mine.0, TOKEN_ALL_ACCESS, None, SecurityImpersonation, TokenPrimary, &mut there)?;
        let there = Handle(there);
        SetTokenInformation(there.0, TokenSessionId, (&raw const session).cast(), 4)?;
        Ok(there)
    }
}
/// LocalService without its privileges, except the one that everybody has, and
/// of low integrity: it can write only where that is allowed.
fn nobody() -> Result<Handle> {
    let (mut service, mut less) = (HANDLE::default(), HANDLE::default());
    let (mut sid, mut n) = ([0u64; 9], 72);
    let id = PSID(sid.as_mut_ptr().cast());
    // Safety: the same. The label points to the SID, which outlives the call.
    unsafe {
        LogonUserW(w!("LocalService"), w!("NT AUTHORITY"), PCWSTR::null(), LOGON32_LOGON_SERVICE, LOGON32_PROVIDER_WINNT50, &mut service)?;
        let service = Handle(service);
        CreateRestrictedToken(service.0, DISABLE_MAX_PRIVILEGE, None, None, None, &mut less)?;
        let less = Handle(less);
        CreateWellKnownSid(WinLowLabelSid, None, Some(id), &mut n)?;
        let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: id, Attributes: SE_GROUP_INTEGRITY as u32 } };
        SetTokenInformation(less.0, TokenIntegrityLevel, (&raw const label).cast(), size_of_val(&label) as u32)?;
        Ok(less)
    }
}
struct More(LPPROC_THREAD_ATTRIBUTE_LIST);
impl Drop for More {
    fn drop(&mut self) {
        // Safety: it was set up, and the call that used it is over.
        unsafe { DeleteProcThreadAttributeList(self.0) };
    }
}
/// Starts `program` with these pipe ends, if any, and no other handle of ours.
fn start_as(token: &Handle, program: &Path, line: &str, ends: &[HANDLE], job: &Handle, desktop: &str, limits: u64) -> Result<Handle> {
    let line = format!("\"{}\" {line}", program.display());
    let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let mut desktop: Vec<u16> = desktop.encode_utf16().chain([0]).collect();
    let job = [job.0];
    // Safety: everything that is pointed to outlives the call.
    unsafe {
        for &end in ends {
            SetHandleInformation(end, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)?;
        }
        let mut size = 0;
        let _ = InitializeProcThreadAttributeList(None, 3, None, &mut size);
        let mut room = vec![0usize; size.div_ceil(size_of::<usize>())];
        let more = LPPROC_THREAD_ATTRIBUTE_LIST(room.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(more), 3, None, &mut size)?;
        let more = More(more);
        let set = |what: u32, value: *const c_void, size| UpdateProcThreadAttribute(more.0, 0, what as usize, Some(value), size, None, None);
        if !ends.is_empty() {
            set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, ends.as_ptr().cast(), size_of_val(&ends[..]))?;
        }
        set(PROC_THREAD_ATTRIBUTE_JOB_LIST, job.as_ptr().cast(), size_of_val(&job))?;
        set(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, (&raw const limits).cast(), 8)?;
        let start = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                lpDesktop: PWSTR(desktop.as_mut_ptr()),
                ..Default::default()
            },
            lpAttributeList: more.0,
        };
        let mut made = PROCESS_INFORMATION::default();
        CreateProcessAsUserW(
            Some(token.0),
            &HSTRING::from(program),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            !ends.is_empty(),
            EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
            None,
            None,
            &start.StartupInfo,
            &mut made,
        )?;
        drop(Handle(made.hThread));
        Ok(Handle(made.hProcess))
    }
}

/// High, with administrators for denial only. SYSTEM alone must never
/// suffice to open anything: the second access check needs one of these
/// SIDs too. The logon SID is what lets this token use Default.
fn restricted(session: u32) -> Result<Handle> {
    use laminar_keeper::win::Rights;
    use windows::Win32::{
        Foundation::{ERROR_NO_TOKEN, HLOCAL, LocalFree},
        Security::{Authorization::ConvertStringSidToSidW, GetSecurityDescriptorDacl, GetTokenInformation,
            PSECURITY_DESCRIPTOR, TOKEN_DEFAULT_DACL, TOKEN_GROUPS, TokenDefaultDacl, TokenLogonSid},
        System::RemoteDesktop::WTSQueryUserToken,
    };
    const OWN: &str = "S-1-5-80-11-22-33-44-55";
    struct Sid(PSID);
    impl Drop for Sid {
        fn drop(&mut self) { unsafe { LocalFree(Some(HLOCAL(self.0.0))); } }
    }
    let sid = |s: &str| -> Result<Sid> {
        let mut id = PSID::default();
        unsafe { ConvertStringSidToSidW(&HSTRING::from(s), &mut id)? };
        Ok(Sid(id))
    };
    let group = |id| SID_AND_ATTRIBUTES { Sid: id, Attributes: 0 };
    let admin = sid("S-1-5-32-544")?;
    let ids = [sid("S-1-1-0")?, sid("S-1-5-32-545")?, sid("S-1-5-12")?, sid(OWN)?];
    let high = sid("S-1-16-12288")?;
    let rights = Rights::new(&format!("D:(A;;GA;;;SY)(A;;GA;;;{OWN})"))?;
    let system = system(session)?;
    // All SID buffers and the descriptor live until Windows has copied them.
    unsafe {
        let mut user = HANDLE::default();
        WTSQueryUserToken(session, &mut user)?;
        let user = Handle(user);
        let (mut buf, mut n) = ([0u64; 32], 0);
        GetTokenInformation(user.0, TokenLogonSid, Some(buf.as_mut_ptr().cast()), size_of_val(&buf) as u32, &mut n)?;
        let logon = &*buf.as_ptr().cast::<TOKEN_GROUPS>();
        if logon.GroupCount != 1 { return Err(ERROR_NO_TOKEN.into()); }
        let mut only = vec![group(logon.Groups[0].Sid)];
        only.extend(ids.iter().map(|s| group(s.0)));
        let mut token = HANDLE::default();
        CreateRestrictedToken(system.0, DISABLE_MAX_PRIVILEGE, Some(&[group(admin.0)]), None, Some(&only), &mut token)?;
        let token = Handle(token);
        let (mut present, mut acl, mut defaulted) = (false.into(), std::ptr::null_mut(), false.into());
        GetSecurityDescriptorDacl(PSECURITY_DESCRIPTOR(rights.attributes().lpSecurityDescriptor),
            &mut present, &mut acl, &mut defaulted)?;
        if !present.as_bool() || acl.is_null() { return Err(ERROR_NO_TOKEN.into()); }
        let dacl = TOKEN_DEFAULT_DACL { DefaultDacl: acl };
        SetTokenInformation(token.0, TokenDefaultDacl, (&raw const dacl).cast(), size_of_val(&dacl) as u32 + (*acl).AclSize as u32)?;
        let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: high.0, Attributes: SE_GROUP_INTEGRITY as u32 } };
        SetTokenInformation(token.0, TokenIntegrityLevel, (&raw const label).cast(), size_of_val(&label) as u32 + 12)?;
        Ok(token)
    }
}
