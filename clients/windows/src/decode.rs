use laminar_live::viewer::VideoDecoder;
use std::ffi::c_void;
unsafe extern "C" {
    fn desk_av1() -> bool;
    fn desk_decode(
        slot: *mut *mut c_void,
        w: i32,
        h: i32,
        data: *const u8,
        len: i32,
        bgra: *mut u8,
    ) -> bool;
    fn desk_cpu_free(slot: *mut c_void);
}
#[derive(Default)]
pub struct Decoder(*mut c_void);
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { desk_cpu_free(self.0) }
    }
}
impl VideoDecoder for Decoder {
    fn av1(&self) -> bool {
        unsafe { desk_av1() }
    }
    fn decode(&mut self, w: usize, h: usize, unit: &[u8], bgra: &mut [u8]) -> bool {
        // One serial owner. FFmpeg copies the packet and checks decoded dimensions.
        w > 0
            && h > 0
            && w <= 3840
            && h <= 3840
            && bgra.len() == 4 * w * h
            && unit.len() <= i32::MAX as usize
            && unsafe {
                desk_decode(
                    &mut self.0,
                    w as _,
                    h as _,
                    unit.as_ptr(),
                    unit.len() as _,
                    bgra.as_mut_ptr(),
                )
            }
    }
}

#[test]
fn rejects_missing_and_truncated_descriptions() {
    let mut d = Decoder::default();
    for unit in [&[][..], &[0, 1], &[1], &[3, 0, 1, 0], &[2, 0xff, 0xff, 0, 0], &[4, 0, 1, 2, 3]] {
        assert!(!d.decode(2, 2, unit, &mut [0; 16]));
    }
}
