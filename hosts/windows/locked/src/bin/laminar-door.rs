//! The door: takes connections and passes sealed records to the hand. It has no
//! key, so it can't read them. It ends as soon as the pipe to the hand does.
#![windows_subsystem = "windows"]
use std::fs::File;
#[cfg(not(windows))]
use laminar_keeper::{PORT, TAKEN, listen};
fn main() {
    let ends: Vec<File> = std::env::args().skip(1).take(2).filter_map(|a| pipe(&a)).collect();
    let Ok([from, to]) = <[File; 2]>::try_from(ends) else { std::process::exit(2) };
    #[cfg(windows)]
    let listener = {
        use std::os::windows::io::FromRawSocket;
        use windows::Win32::Networking::WinSock::{WSAStartup, WSADATA};
        let Some(socket) = std::env::args().nth(3).and_then(|v| v.parse().ok()) else { std::process::exit(2) };
        // Only the socket and two pipes came from the keeper.
        if unsafe { WSAStartup(0x202, &mut WSADATA::default()) } != 0 { std::process::exit(2); }
        unsafe { std::net::TcpListener::from_raw_socket(socket) }
    };
    #[cfg(not(windows))]
    let Ok(listener) = listen(PORT) else { std::process::exit(TAKEN as i32) };
    laminar_keeper::door::serve(listener, from, to);
}

/// A pipe's end that the keeper gave to this process and to no other.
#[cfg(windows)]
fn pipe(handle: &str) -> Option<File> {
    use std::os::windows::io::FromRawHandle;
    // Safety: the keeper put this handle into this process for it alone.
    handle.parse::<usize>().ok().map(|h| unsafe { File::from_raw_handle(h as _) })
}
/// For its test elsewhere: a file's number.
#[cfg(unix)]
fn pipe(handle: &str) -> Option<File> {
    use std::os::fd::FromRawFd;
    // Safety: the test made it for this process.
    handle.parse().ok().map(|h| unsafe { File::from_raw_fd(h) })
}
