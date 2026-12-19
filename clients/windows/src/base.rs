use anyhow::Result;
#[cfg(target_os = "linux")]
use {anyhow::ensure, std::ffi::c_void};
use sdl3::render::{Texture, WindowCanvas};

/// The exact picture, which the texture takes without a copy by the processor where the
/// driver can (plane.c).
pub struct Base {
    pixels: *mut u8,
    len: usize,
    #[cfg(target_os = "linux")]
    lent: *mut c_void,
    /// Where the driver can't.
    _own: Vec<u8>,
}
#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn lent_create(r: *mut c_void, size: usize, pixels: *mut *mut u8) -> *mut c_void;
    fn lent_free(l: *mut c_void);
    fn lent_back(l: *mut c_void, most: u64) -> bool;
    fn lent_upload(l: *mut c_void, t: *mut c_void, width: i32, areas: *const [u32; 4], n: i32) -> bool;
}
impl Base {
    pub fn new(canvas: &WindowCanvas, len: usize) -> Self {
        #[cfg(target_os = "linux")]
        {
            let mut pixels = std::ptr::null_mut();
            let lent = unsafe { lent_create(canvas.raw().cast(), len, &mut pixels) };
            super::trace(if lent.is_null() { "exact picture: copied to the card" } else { "exact picture: read by the card itself" });
            if !lent.is_null() {
                return Self { pixels, len, lent, _own: Vec::new() };
            }
        }
        let _ = canvas;
        let mut own = vec![0; len];
        Self { pixels: own.as_mut_ptr(), len, _own: own, #[cfg(target_os = "linux")] lent: std::ptr::null_mut() }
    }
    /// The card reads it by itself.
    pub fn lent(&self) -> bool {
        #[cfg(target_os = "linux")]
        return !self.lent.is_null();
        #[cfg(not(target_os = "linux"))]
        false
    }
    /// Whether the card has read what was uploaded, after half a millisecond of waiting
    /// for it. A whole page takes it about one.
    #[cfg(target_os = "linux")]
    pub fn back(&self) -> bool {
        self.lent.is_null() || unsafe { lent_back(self.lent, 500_000) }
    }
    /// To change them. None while the card still reads.
    pub fn pixels(&mut self) -> Option<&mut [u8]> {
        #[cfg(target_os = "linux")]
        if !self.lent.is_null() && !unsafe { lent_back(self.lent, 0) } {
            return None;
        }
        Some(unsafe { std::slice::from_raw_parts_mut(self.pixels, self.len) })
    }
    /// These areas (x, y, w, h) of the picture, or all of it.
    pub fn upload(&self, texture: &mut Texture, areas: Option<&[[u32; 4]]>) -> Result<()> {
        let (w, h) = (texture.width(), texture.height());
        let all = [[0, 0, w, h]];
        let areas = areas.unwrap_or(&all);
        #[cfg(target_os = "linux")]
        if !self.lent.is_null() {
            let done = unsafe { lent_upload(self.lent, texture.raw().cast(), w as _, areas.as_ptr(), areas.len() as _) };
            ensure!(done, "the picture's texture is gone");
            return Ok(());
        }
        let pixels = unsafe { std::slice::from_raw_parts(self.pixels, self.len) };
        for &[x, y, tw, th] in areas {
            let area = sdl3::rect::Rect::new(x as i32, y as i32, tw, th);
            texture.update(area, &pixels[4 * (y * w + x) as usize..], (4 * w) as usize)?;
        }
        Ok(())
    }
}
#[cfg(target_os = "linux")]
impl Drop for Base {
    fn drop(&mut self) {
        if !self.lent.is_null() {
            unsafe { lent_free(self.lent) };
        }
    }
}
