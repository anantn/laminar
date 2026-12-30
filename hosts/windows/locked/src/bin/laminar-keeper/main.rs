//! The service, and the hand it starts. Only the door accepts connections.
#![windows_subsystem = "windows"]
#[cfg(windows)]
mod arm;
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
        ["hand", keeper, from, to, request, reply] => hand::run(keeper, from, to, request, reply),
        ["arm", from, to] => arm::run(from, to),
        _ => 2,
    };
    std::process::exit(code);
}
#[cfg(not(windows))]
fn main() {
    eprintln!("This is a Windows service");
}
