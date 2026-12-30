//! The second, very small way into a Windows PC: for its lock screen,
//! sign-in screen, permission prompts and administrator windows.
//!
//! The viewer talks to the hand, a program with system rights. In between is the
//! door, which has the socket and no rights, and passes on what it can't read.
//! This crate is what all of them say, and every decision the hand takes about
//! it. It has no socket, no clock and nothing of Windows, so all of it runs in
//! tests on any computer.
//!
//! - [line]: the handshake and the sealed records
//! - [person]: a person was there and agreed (Face ID, Windows Hello)
//! - [say]: what is said, and its bytes
//! - [stage]: which screen and picture an input was meant for
//! - [hand]: the hand's connections, from a stranger's first byte to an input
//! - [held]: keys and buttons to let go of on the ordinary desktop
//! - [door]: what the door and the hand say to each other, and the door's limits
//! - [jpeg]: how large a part of a picture really is
//! - [view]: the viewer's side: what to show, and when it may be answered
//! - [allow]: paired keys and Windows permission prompts
pub mod allow;
pub mod door;
pub mod hand;
pub mod held;
pub mod jpeg;
pub mod keys;
pub mod line;
pub mod person;
pub mod say;
pub mod stage;
pub mod view;

#[cfg(test)]
#[path = "../../../tests/fuzz/locked.rs"]
mod fuzz;

/// Something came that doesn't belong there. Whoever sent it is cut off, and
/// learns nothing about why.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Bad;
pub type Result<T> = std::result::Result<T, Bad>;

fn sure(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(Bad) }
}
