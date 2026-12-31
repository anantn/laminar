#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

#[cfg(unix)]
type Done<T = ()> = Result<T, Box<dyn std::error::Error>>;
#[cfg(unix)]
fn note(text: &str) {
    eprintln!("{text}")
}

#[cfg(unix)]
mod files;
#[cfg(target_os = "linux")]
mod hand;
#[cfg(target_os = "linux")]
mod keep;
#[cfg(unix)]
mod keys;
#[cfg(unix)]
#[path = "../../../login/paired.rs"]
#[cfg_attr(target_os = "linux", expect(dead_code, reason = "Linux uses scan with a revocation check instead of refresh"))]
mod paired;

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn current(first: *const libc::c_char, path: *mut libc::c_char) -> bool;
    fn restrict_child(door: i32) -> i32;
}

#[cfg(target_os = "linux")]
fn run() -> Done {
    use std::{fs::File, net::TcpListener, os::fd::FromRawFd};
    let args: Vec<_> = std::env::args().skip(1).collect();
    let root = unsafe { libc::geteuid() } == 0;
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["possible"] => files::card().map(|_| ()),
        ["allow", action] if root => files::allow(action),
        ["keep"] if root => keep::run(),
        ["hand"] if !root => hand::run(),
        ["door"] if !root => {
            let socket = std::env::var("LISTENER")?.parse::<i32>()?;
            if socket < 3 || unsafe { restrict_child(1) } != 0 {
                return Err("door sandbox".into());
            }
            // Only the keeper supplies these descriptors. The door owns them until exit.
            unsafe {
                laminar_keeper::door::serve(
                    TcpListener::from_raw_fd(socket),
                    File::from_raw_fd(0),
                    File::from_raw_fd(1),
                );
            }
            Ok(())
        }
        _ => Err("Expected an administrator for remote sign-in.".into()),
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[cfg(all(test, unix))]
mod tests;
