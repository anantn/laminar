//! The other device for clients/apple/takeover_test.sh: pair with a host
//! that pairs automatically, hold its session, and print how it ended.
//! Usage: hold ADDRESS VAULT SECONDS [PIPE]
//! With PIPE (the trial host's --trial-pipe) it pairs first: it asks the
//! host for a code and reads the code the host writes there.
#[cfg(target_vendor = "apple")]
fn main() -> anyhow::Result<()> {
    use anyhow::Context;
    use std::{io::Write, time::{Duration, Instant}};
    extern "C" fn agree(_: i32, _: *const std::ffi::c_char, _: u32) -> i32 {
        1
    }
    let mut args = std::env::args().skip(1);
    let addr = args.next().context("address")?;
    let vault = args.next().context("vault")?;
    let seconds: u64 = args.next().context("seconds")?.parse()?;
    let code = match args.next() {
        Some(pipe) => {
            // The host may still be ending the last session: ask again.
            let start = Instant::now();
            while laminar_live::viewer::Viewer::knock(&addr) != 1 {
                anyhow::ensure!(start.elapsed() < Duration::from_secs(8), "host showed no code");
                std::thread::sleep(Duration::from_millis(500));
            }
            std::fs::read_to_string(pipe)?.trim().to_string()
        }
        None => String::new(),
    };
    let mut saved = std::fs::read(&vault).unwrap_or_default();
    // A person's own connect, like a tap in the list: it takes over.
    // A session still starting answers busy; a person's retry takes over
    // once it can, as the app's does.
    let start = Instant::now();
    let mut viewer = loop {
        match laminar_live::viewer::Viewer::connect(
            &addr, &code, &mut saved, None, 1, false, 0, None, true, agree,
        ) {
            Err(e) if e.to_string() == laminar_live::BUSY && start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(500));
            }
            other => break other?,
        }
    };
    std::fs::write(&vault, &saved)?;
    println!("holding");
    std::io::stdout().flush()?;
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        if let Err(e) = viewer.step() {
            println!("ended: {e:#}");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    println!("held");
    Ok(())
}
#[cfg(not(target_vendor = "apple"))]
fn main() {}
