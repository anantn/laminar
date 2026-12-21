//! A page only sends speech. Hosts recognize it.
use anyhow::Result;

#[derive(Default)]
pub(super) struct Recognizer;
impl Recognizer {
    pub(super) fn ready(&self) -> bool {
        false
    }
    pub(super) fn end(&mut self) {}
    pub(super) fn switched_off(&mut self, _: u64) -> bool {
        false
    }
    pub(super) fn send(&mut self, _: u32, _: u8, _: &[f32], _: u64) -> Result<()> {
        Ok(())
    }
    pub(super) fn answer(&mut self, _: u64) -> Option<(u32, i32, String)> {
        None
    }
}
pub extern "C" fn live_recognize() -> i32 {
    -1
}
