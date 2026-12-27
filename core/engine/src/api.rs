//! Shared frame and endpoint types for capture and replay.
use serde::{Deserialize, Serialize};
pub const MAX: usize = 1200;
pub const BGRA8: u32 = 1;
pub const SRGB: u32 = 1;
pub const P3: u32 = 2;
pub const NONE: u64 = u64::MAX;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Stream {
    pub width: u32,
    pub height: u32,
    pub surface_id: u32,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}
#[derive(Default, Clone, Copy)]
pub struct Cursor {
    pub visible: u8,
    pub x: i32,
    pub y: i32,
    pub hotspot_x: u32,
    pub hotspot_y: u32,
    pub shape_id: u64,
    pub width: u32,
    pub height: u32,
}
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub format: u32,
    pub colour: u32,
    pub cursor: Cursor,
    pub capture_ns: u64,
}
#[derive(Default, Clone, Copy, Serialize, Deserialize)]
pub struct Stats {
    pub video: u64,
    pub tiles: u64,
    pub copy: u64,
    pub refine: u64,
    pub fec: u64,
    pub retransmit: u64,
    pub audio: u64,
    pub input: u64,
    pub feedback: u64,
    pub other: u64,
}
impl Stats {
    pub fn payload(&self) -> u128 {
        [
            self.video,
            self.tiles,
            self.copy,
            self.refine,
            self.fec,
            self.retransmit,
            self.audio,
            self.input,
            self.feedback,
            self.other,
        ]
        .into_iter()
        .map(u128::from)
        .sum()
    }
}
#[derive(Default, Clone, Copy, Serialize, Deserialize)]
pub struct Op {
    pub op_id: u32,
    pub units: u64,
}
#[derive(Default)]
pub struct Costs {
    pub ops: Vec<Op>,
}
impl Costs {
    pub fn add(&mut self, op_id: u32, units: u64) {
        self.ops.push(Op { op_id, units });
    }
}
pub struct Capture<'a> {
    pub info: &'a Frame,
    pub pixels: &'a [u8],
    /// Every pixel that differs from the last capture lies in one of these.
    pub dirty: &'a [Rect],
}
pub type Result<T> = std::result::Result<T, i32>;
/// An HEVC decoder could not be opened because the hardware lacks one.
pub const NO_HEVC: i32 = -5;
pub trait Endpoint {
    fn packet(&mut self, _t: u64, _data: &[u8], _ecn: u8, _cost: &mut Costs) -> Result<()> {
        Ok(())
    }
    fn resize(&mut self, _t: u64, _w: u32, _h: u32, _epoch: u64, _cost: &mut Costs) -> Result<()> {
        Err(-1)
    }
    fn poll(&mut self, _t: u64, _buf: &mut [u8], _cost: &mut Costs) -> Result<usize> {
        Ok(0)
    }
    fn next_wakeup(&self, _cost: &mut Costs) -> u64 {
        NONE
    }
    fn stats(&self, _cost: &mut Costs) -> Stats {
        Stats::default()
    }
}
pub trait Sender: Endpoint {
    fn create(params: &[u8], cost: &mut Costs) -> Result<Self>
    where
        Self: Sized;
    fn frame(&mut self, t: u64, frame: Capture<'_>, cost: &mut Costs) -> Result<()>;
}
pub trait Receiver: Endpoint {
    fn generation(&self) -> u32 {
        0
    }
    fn create(stream: Stream, cost: &mut Costs) -> Result<Self>
    where
        Self: Sized;
    /// Return the updated colour space, or None to reuse the previous frame.
    fn present(
        &mut self,
        t: u64,
        bgra: &mut [u8],
        stride: usize,
        cost: &mut Costs,
    ) -> Result<Option<u32>>;
}
