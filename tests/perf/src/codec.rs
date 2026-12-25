//! The Linux host's own H.264 on the processor, and a decoder for it (codec.cpp).
use laminar_laminar::{SurfaceEncoder, VideoDecoder, VideoSettings, api};
use std::{ffi::c_void, time::Instant};
#[allow(dead_code)]
#[path = "../../../hosts/windows/units.rs"]
mod units;

unsafe extern "C" {
    fn perf_encoder(w: u32, h: u32) -> *mut c_void;
    fn perf_encoder_free(p: *mut c_void);
    fn perf_encode(p: *mut c_void, pixels: *const u8, stride: usize, w: u32, s: *const VideoSettings, out: *mut u8, cap: usize, qp: *mut u8) -> usize;
    fn perf_decoder() -> *mut c_void;
    fn perf_decoder_free(p: *mut c_void);
    fn perf_decode(p: *mut c_void, data: *const u8, n: i32, w: i32, h: i32, out: *mut u8) -> bool;
}

pub struct Encoder(*mut c_void, usize, usize);
impl Encoder {
    pub fn new(w: usize, h: usize) -> anyhow::Result<Self> {
        let p = unsafe { perf_encoder(w as u32, h as u32) };
        anyhow::ensure!(!p.is_null(), "no encoder: install OpenH264 (libopenh264-7 on Ubuntu 24.04)");
        Ok(Self(p, w, h))
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { perf_encoder_free(self.0) }
    }
}
impl SurfaceEncoder for Encoder {
    fn encode(&mut self, w: usize, h: usize, _: bool, s: VideoSettings, pixels: &[u8], stride: usize) -> api::Result<(Vec<u8>, u8)> {
        if (w, h) != (self.1, self.2) || pixels.len() < stride * h {
            return Err(-3);
        }
        let (mut out, mut qp) = (vec![0; w * h * 4], 0);
        let n = unsafe { perf_encode(self.0, pixels.as_ptr(), stride, w as u32, &s, out.as_mut_ptr(), out.len(), &mut qp) };
        match n {
            0 => Err(-3),
            // Too large for the link, as the hosts say it.
            usize::MAX => Ok((vec![], qp)),
            n if s.frame_limit > 0 && n > s.frame_limit => Ok((vec![], qp)),
            n => units::nal(&out[..n]).map(|unit| (unit, qp)).ok_or(-3),
        }
    }
}

pub struct Decoder(*mut c_void);
impl Decoder {
    pub fn new() -> Self {
        Self(unsafe { perf_decoder() })
    }
}
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { perf_decoder_free(self.0) }
    }
}
impl VideoDecoder for Decoder {
    fn av1(&self) -> bool {
        false
    }
    fn decode(&mut self, w: usize, h: usize, unit: &[u8], out: &mut [u8]) -> bool {
        let begin = Instant::now();
        let Some(data) = start_codes(unit) else { return false };
        let ok = !self.0.is_null()
            && out.len() >= 4 * w * h
            && unsafe { perf_decode(self.0, data.as_ptr(), data.len() as i32, w as i32, h as i32, out.as_mut_ptr()) };
        super::DECODING.with(|d| d.set(d.get() + begin.elapsed().as_nanos() as u64));
        ok
    }
}
/// The unit as the decoder wants it: the sets of a key picture (avcC), then every part, each
/// behind a start code instead of its length.
fn start_codes(unit: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(unit.len() + 64);
    let mut add = |nal: &[u8]| {
        out.extend([0, 0, 0, 1]);
        out.extend(nal);
    };
    let short = |b: &[u8]| Some(u16::from_be_bytes(b.get(..2)?.try_into().ok()?) as usize);
    let mut rest = unit.get(1..)?;
    if unit[0] == 1 {
        let n = short(rest)?;
        let config = rest.get(2..2 + n)?;
        let sps = short(config.get(6..)?)?;
        let mut set = config.get(8..8 + sps)?.to_vec();
        // OpenH264 keeps the pictures of a High profile back, as if others could come before
        // them. Under this name it reads the same fields and shows each picture at once.
        if set.get(1) == Some(&100) {
            set[1] = 83;
        }
        add(&set);
        let pps = config.get(9 + sps..)?;
        add(pps.get(2..2 + short(pps)?)?);
        rest = &rest[2 + n..];
    } else if unit[0] != 0 {
        return None;
    }
    while !rest.is_empty() {
        let n = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        add(rest.get(4..4 + n)?);
        rest = &rest[4 + n..];
    }
    Some(out)
}
