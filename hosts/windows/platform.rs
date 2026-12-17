use super::Live;
use laminar_laminar::{SurfaceEncoder, VideoSettings};
use std::ffi::c_void;
#[path = "units.rs"]
mod units;

#[unsafe(no_mangle)]
extern "C" fn live_clock() -> u64 {
    super::clock()
}

use super::caps::Encode;
/// With the room for a unit: 20 MB at 3440x1440, and clearing that anew for each
/// picture took a tenth of a core.
struct Surface(*mut c_void, Encode, Vec<u8>);
impl SurfaceEncoder for Surface {
    fn supports_scaling(&self) -> bool {
        super::processor()
    }

    fn encode(
        &mut self,
        w: usize,
        h: usize,
        av1: bool,
        s: VideoSettings,
        _: &[u8],
        _: usize,
    ) -> laminar_laminar::api::Result<(Vec<u8>, u8)> {
        self.2.resize(w * h * 4 + 65536, 0);
        let data = &mut self.2;
        let mut qp = 0;
        // The serial owner holds the D3D or CUDA context until live_free and
        // the callback writes at most the supplied capacity.
        let n = unsafe {
            (self.1.unwrap())(
                self.0,
                w as _,
                h as _,
                av1,
                &s,
                data.as_mut_ptr(),
                data.len(),
                &mut qp,
            )
        };
        if n == usize::MAX || (s.frame_limit > 0 && n > s.frame_limit) {
            return Ok((Vec::new(), qp));
        }
        if n == 0 || n > data.len() {
            return Err(-3);
        }
        let data = &data[..n];
        let unit = if av1 { units::av1(data) } else { units::nal(data) };
        let Some(unit) = unit else {
            eprintln!("unexpected access unit {:02x?}", &data[..n.min(32)]);
            return Err(-3);
        };
        Ok((unit, qp))
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn live_surface(
    l: &mut Live,
    ctx: *mut c_void,
    av1: bool,
    width: &mut u32,
    height: &mut u32,
) -> bool {
    if l.adapter.surface.is_none() {
        return false;
    };
    l.tx.surface_encoder(Box::new(Surface(ctx, l.adapter.surface, Vec::new())), av1);
    let (w, h, codec) = l.tx.surface_format(l.w, l.h);
    *width = w;
    *height = h;
    codec
}
#[cfg(windows)]
#[unsafe(no_mangle)]
unsafe extern "C" fn live_unpack(data: *const u8, n: usize, dst: *mut u8) -> bool {
    let input = unsafe { std::slice::from_raw_parts(data, n) };
    let output = unsafe { std::slice::from_raw_parts_mut(dst, 1920 * 1080 * 4) };
    zstd::bulk::decompress_to_buffer(input, output).ok() == Some(output.len())
}
