//! Windows calls that more than one of the programs needs.
use crate::SERVICE;
use std::{
    ffi::OsString,
    net::TcpListener,
    os::windows::{ffi::OsStringExt, io::FromRawSocket},
    path::PathBuf,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_NO_TOKEN, HANDLE, HLOCAL, LocalFree},
        Networking::WinSock::{
            AF_INET, INVALID_SOCKET, IPPROTO_TCP, SO_EXCLUSIVEADDRUSE, SOCK_STREAM, SOCKADDR, SOCKADDR_IN, SOL_SOCKET, SOMAXCONN,
            WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED, WSADATA, WSASocketW, WSAStartup, bind, setsockopt,
        },
        Security::{
            Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
            GetTokenInformation, LookupAccountNameW, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SID_NAME_USE, TOKEN_USER, TokenUser,
        },
        System::{
            EventLog::{DeregisterEventSource, EVENTLOG_INFORMATION_TYPE, RegisterEventSourceW, ReportEventW},
            RemoteDesktop::{WTS_INFO_CLASS, WTSDomainName, WTSFreeMemory, WTSQuerySessionInformationW, WTSQueryUserToken, WTSUserName},
            SystemInformation::GetSystemDirectoryW,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, Result},
};

/// Closed when it is dropped.
pub struct Handle(pub HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // Safety: it is ours, and nobody has it after this.
        unsafe { drop(CloseHandle(self.0)) }
    }
}

/// See lib.rs. Rust's own can't ask for the port alone.
pub fn listen(port: u16) -> std::io::Result<TcpListener> {
    let last = std::io::Error::last_os_error;
    let at = SOCKADDR_IN { sin_family: AF_INET, sin_port: port.to_be(), ..Default::default() };
    // Safety: everything that is pointed to outlives the calls, and the socket is
    // the listener's as soon as it exists.
    unsafe {
        let start = WSAStartup(0x202, &mut WSADATA::default());
        if start != 0 {
            return Err(std::io::Error::from_raw_os_error(start));
        }
        let it = WSASocketW(AF_INET.0 as i32, SOCK_STREAM.0, IPPROTO_TCP.0, None, 0, WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT)?;
        if it == INVALID_SOCKET {
            return Err(last());
        }
        let listener = TcpListener::from_raw_socket(it.0 as _);
        if setsockopt(it, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, Some(&1u32.to_ne_bytes())) != 0
            || bind(it, (&raw const at).cast::<SOCKADDR>(), size_of::<SOCKADDR_IN>() as i32) != 0
            || windows::Win32::Networking::WinSock::listen(it, SOMAXCONN as i32) != 0
        {
            return Err(last());
        }
        Ok(listener)
    }
}

/// The folder that this program is in, and that only administrators can change.
pub fn home() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| Some(p.parent()?.to_path_buf())).expect("a program is in a folder")
}

/// One line in Windows' event log. Never what was typed or shown.
pub fn note(text: &str) {
    let text = HSTRING::from(text);
    // Safety: the strings outlive the call.
    unsafe {
        let Ok(log) = RegisterEventSourceW(None, &HSTRING::from(SERVICE)) else { return };
        let _ = ReportEventW(log, EVENTLOG_INFORMATION_TYPE, 0, 1, None, 0, Some(&[PCWSTR(text.as_ptr())]), None);
        let _ = DeregisterEventSource(log);
    }
}

fn asked(session: u32, what: WTS_INFO_CLASS) -> Option<HSTRING> {
    let (mut text, mut bytes) = (PWSTR::null(), 0);
    // Safety: Windows gives a string that ends with zero, and we free it.
    unsafe {
        WTSQuerySessionInformationW(None, session, what, &mut text, &mut bytes).ok()?;
        let copy = HSTRING::from_wide(text.as_wide());
        WTSFreeMemory(text.0.cast());
        (!copy.is_empty()).then_some(copy)
    }
}
/// Windows' own folder of programs. Not from the environment, which others can set.
pub fn system32() -> PathBuf {
    let mut path = [0u16; 260];
    // Safety: a buffer of the size that is given.
    let n = unsafe { GetSystemDirectoryW(Some(&mut path)) } as usize;
    assert!(n > 0 && n < path.len(), "Windows has a folder");
    text(&path).into()
}

/// Whose session this is.
#[derive(Clone, PartialEq)]
pub enum Person {
    /// Nobody has signed in there: the sign-in screen after a restart.
    Nobody,
    /// This account, as a SID.
    This(String),
    /// Windows didn't say. Then nobody may be let in.
    Unknown,
}
/// Only LocalSystem may ask this. It needs no name and no other computer.
pub fn person(session: u32) -> Person {
    let mut token = HANDLE::default();
    // Safety: the buffer has the size that is given, and Windows puts the SID into it.
    unsafe {
        match WTSQueryUserToken(session, &mut token) {
            Err(e) if e.code() == ERROR_NO_TOKEN.to_hresult() => return Person::Nobody,
            Err(_) => return Person::Unknown,
            Ok(()) => {}
        }
        let token = Handle(token);
        let (mut about, mut n) = ([0u64; 32], 0);
        if GetTokenInformation(token.0, TokenUser, Some(about.as_mut_ptr().cast()), size_of_val(&about) as u32, &mut n).is_err() {
            return Person::Unknown;
        }
        let sid = (*about.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        written(sid).map_or(Person::Unknown, Person::This)
    }
}
/// A SID as text.
///
/// # Safety
/// It has to be a whole one.
pub(crate) unsafe fn written(sid: PSID) -> Option<String> {
    let mut text = PWSTR::null();
    // Safety: Windows gives a string that ends with zero, and we free it.
    unsafe {
        ConvertSidToStringSidW(sid, &mut text).ok()?;
        let copy = text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        copy
    }
}
/// The same for an administrator's program, which may only ask for the name.
/// None: nobody, or Windows can't say.
pub fn owner(session: u32) -> Option<String> {
    let name = asked(session, WTSUserName)?;
    let full = match asked(session, WTSDomainName) {
        Some(domain) => HSTRING::from(format!("{domain}\\{name}")),
        None => name,
    };
    let (mut sid, mut n) = ([0u64; 9], 72);
    let (mut domain, mut m, mut kind) = ([0u16; 256], 256, SID_NAME_USE(0));
    let id = PSID(sid.as_mut_ptr().cast());
    // Safety: both buffers have the sizes that are given.
    unsafe {
        LookupAccountNameW(None, &full, Some(id), &mut n, Some(PWSTR(domain.as_mut_ptr())), &mut m, &mut kind).ok()?;
        written(id)
    }
}

/// Who may do what with something new, in Windows' own notation (SDDL).
pub struct Rights(PSECURITY_DESCRIPTOR);
impl Rights {
    pub fn new(sddl: &str) -> Result<Rights> {
        let mut made = PSECURITY_DESCRIPTOR::default();
        // Safety: freed when it is dropped.
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut made, None)? };
        Ok(Rights(made))
    }
    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.0,
            bInheritHandle: false.into(),
        }
    }
}
impl Drop for Rights {
    fn drop(&mut self) {
        // Safety: it came from the call above.
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

pub fn text(wide: &[u16]) -> String {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    OsString::from_wide(&wide[..end]).to_string_lossy().into_owned()
}
