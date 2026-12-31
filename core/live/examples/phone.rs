//! Plays the paired phone that scans a new device's QR code, for tests of the
//! screens that show it. It pairs with a computer (examples/desk) first, and
//! looks for the new device on this computer only.
//!
//!     phone 'QR TEXT' HOST:PORT CODE [SECONDS before it allows]
//!     phone 'QR TEXT' HOST:PORT @FILE     with the pairing that newcomer kept in FILE
//!     phone 'QR TEXT' HOST:PORT CODE SECONDS LATER     asks the computer once more, that many seconds later
use laminar_live::{viewer::Viewer, vouch::Vouch};
use std::{ffi::c_char, net::Ipv4Addr, thread::sleep, time::Duration};

extern "C" fn agree(_: i32, _: *const c_char, _: u32) -> i32 {
    1
}
fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, qr, host, code, seconds @ ..] = &args[..] else { anyhow::bail!("phone QR HOST:PORT CODE [SECONDS]") };
    laminar_live::viewer::call_me("Test phone");
    let mut saved = Vec::new();
    if let Some(file) = code.strip_prefix('@') {
        saved = std::fs::read(file)?;
    } else {
        drop(Viewer::dial(host, code, &mut saved, None, 1, false, 0, None, true, "", "", agree, false)?);
        println!("paired with {host}");
    }
    let device = Vouch::open_at(qr, "Test phone", Ipv4Addr::LOCALHOST)?;
    println!("found {}", device.name);
    sleep(Duration::from_secs(seconds.first().map_or(Ok(3), |s| s.parse())?));
    println!("desk: {:?}", device.add(&saved, host, "Desk"));
    if let Some(later) = seconds.get(1) {
        sleep(Duration::from_secs(later.parse()?));
        println!("again: {:?}", device.add(&saved, host, "Desk"));
    }
    // One that can't work, so the page shows why.
    println!("away: {:?}", device.add(&saved, "127.0.0.1:9", "Away"));
    println!("the device has them: {}", device.finish());
    Ok(())
}
