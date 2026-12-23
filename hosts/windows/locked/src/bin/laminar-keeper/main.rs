//! The service, and the hand it starts. Both run as LocalSystem, neither has a
//! socket.
#![windows_subsystem = "windows"]
#[cfg(windows)]
mod hand;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod keeper;
#[cfg(windows)]
mod screen;

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match &args.iter().map(|s| &**s).collect::<Vec<_>>()[..] {
        [] => keeper::service(),
        ["hand", keeper, from, to] => hand::run(keeper, from, to),
        _ => 2,
    };
    std::process::exit(code);
}
#[cfg(not(windows))]
fn main() {
    eprintln!("This is a Windows service");
}
