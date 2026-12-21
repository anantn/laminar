//! The browser's own audio track carries sound.
use anyhow::Result;
pub const BLOCK: usize = 480;
pub const FRAME: usize = 960;
#[derive(Clone, Copy)]
pub enum Format {
    Voice,
    Stereo,
}
#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub decoded: u64,
    pub concealed: u64,
    pub late: u64,
    pub underruns: u64,
}
pub struct Capture;
impl Capture {
    pub fn new(_: Format) -> Result<Self> {
        Ok(Self)
    }
    pub fn restart(&mut self, _: u32) -> Result<()> {
        Ok(())
    }
    pub fn push(&mut self, _: &[f32], _: impl FnMut(u32, &[u8])) -> Result<()> {
        Ok(())
    }
}
#[derive(Default)]
pub struct Playout {
    pub stats: Stats,
}
impl Playout {
    pub fn new(_: Format) -> Result<Self> {
        Ok(Self::default())
    }
    pub fn stereo(_: bool) -> Result<Self> {
        Ok(Self::default())
    }
    pub fn receive(&mut self, _: u64, _: u32, _: &[u8]) {}
    pub fn render(&mut self, _: u64, _: &mut [f32]) -> Option<f64> {
        None
    }
}
/// 20 ms of speech for a recognizer.
pub const HEARD: usize = 320;
pub struct Ear;
impl Ear {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }
    pub fn hear(&mut self, _: &[u8]) -> Option<[f32; HEARD]> {
        None
    }
}
