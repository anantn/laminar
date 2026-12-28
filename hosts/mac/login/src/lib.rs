//! Only the login window. The ordinary host has no way to give this one orders.
#![cfg(target_os = "macos")]

mod door;
mod files;
mod hand;
mod window;

use laminar_keeper::join::Done;
use std::ffi::{CString, c_char, c_void};

unsafe extern "C" {
    fn login_note(message: *const c_char);
    fn login_console() -> i64;
    fn login_person() -> i64;
    fn login_session() -> u32;
    fn login_version(app: *const c_char, verify: bool) -> i32;
    fn login_page(
        head: *const c_char,
        note: *const c_char,
        from: *const c_char,
        no: *const c_char,
        yes: *const c_char,
        digits: bool,
    );
    fn login_watch(on: bool);
    fn login_screen(picture: *mut c_void) -> u64;
    fn login_input(
        stream: u64,
        key: u8,
        x: f64,
        y: f64,
        steps: i8,
        right: bool,
        twice: bool,
        text: *const c_char,
        enter: bool,
    ) -> bool;
}

fn note(message: &str) {
    if let Ok(s) = CString::new(message) {
        // Safety: Swift copies the message before returning.
        unsafe { login_note(s.as_ptr()) }
    }
}

fn run(args: &[&str]) -> Done {
    match args {
        ["allow", "version"] => println!("{}", files::VERSION),
        _ if unsafe { libc::geteuid() } != 0 => return Err("An administrator is needed".into()),
        ["hand"] => hand::run()?,
        ["allow", "install"] => files::install(false)?,
        ["allow", "let"] => window::open()?,
        ["allow", "list"] => {
            for d in files::list()?.devices() {
                println!("{}\t{}", d.id, d.name);
            }
        }
        ["allow", "off", id] => files::off(id.parse()?)?,
        ["allow", "remove"] => files::remove()?,
        _ => return Err("laminar-login hand | allow install | let | list | off ID | remove | version".into()),
    }
    Ok(())
}

#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn login_run() -> i32 {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        note(&e.to_string());
        eprintln!("{e}");
        if args == ["allow", "let"] {
            window::error(e.to_string());
        }
        return 1;
    }
    0
}
