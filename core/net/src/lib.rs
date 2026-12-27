//! WebRTC transport: str0m on native peers, the page's own stack in a browser.
#[cfg(target_family = "wasm")]
mod browser;
#[cfg(target_family = "wasm")]
pub use browser::*;
#[cfg(not(target_family = "wasm"))]
mod native;
#[cfg(not(target_family = "wasm"))]
pub use native::*;

/// The channel did not accept this write. It can be tried again.
#[derive(Debug)]
pub struct ControlFull;
impl std::fmt::Display for ControlFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("control congested")
    }
}
impl std::error::Error for ControlFull {}
