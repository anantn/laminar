//! Clock- and socket-independent operations shared by the host and virtual runner.
use super::*;

impl Tx {
    /// After stream negotiation, before submitting the first capture.
    pub fn start_capture(&mut self, native_video: bool) -> bool {
        native_video && self.start_with_surface()
    }

    /// Compare to the last submission, even when the capture mailbox skips frames.
    pub fn desktop_damage(
        &mut self,
        width: u32,
        height: u32,
        pixels: &[u8],
        stride: usize,
        first: bool,
    ) -> Vec<Rect> {
        if first {
            return squares(width, height, |_| true);
        }
        let mut changed = self.encoder.compare(width as usize, pixels, stride).into_iter();
        squares(width, height, |_| changed.next().unwrap())
    }

    /// The same answer from a host that compared the pictures itself: one entry
    /// per square, nonzero where it differs from the picture captured at `since`.
    /// None if that picture is not the last submission, so compare here instead.
    pub fn mapped_damage(&self, width: u32, height: u32, since: u64, map: &[u32]) -> Option<Vec<Rect>> {
        let mut map = map.iter();
        (since != 0 && since == self.encoder.captured)
            .then(|| squares(width, height, |_| map.next().is_some_and(|&n| n != 0)))
    }

    /// Return the pacer deadline separately from the time spent preparing a packet.
    pub fn poll_desktop(
        &mut self,
        t: u64,
        paced: bool,
        buf: &mut [u8],
        c: &mut Costs,
    ) -> Result<(u64, usize)> {
        let release = if paced { self.release_time(t) } else { t };
        let n = if (paced && self.overlap(t, c)?) || self.next_wakeup(c) > release {
            0
        } else {
            self.poll(release, buf, c)?
        };
        Ok((release, n))
    }

    /// Let diagnostics observe codec units without replacing the prepared session.
    pub fn wrap_surface(
        &mut self,
        wrap: impl FnOnce(Box<dyn SurfaceEncoder>) -> Box<dyn SurfaceEncoder>,
    ) {
        let surface = &mut self.encoder.layer.surface;
        *surface = surface.take().map(wrap);
    }
}

/// The 64-pixel squares of a picture, row by row, that pass the test.
fn squares(width: u32, height: u32, mut changed: impl FnMut(&Rect) -> bool) -> Vec<Rect> {
    let mut dirty = Vec::new();
    for y in (0..height).step_by(64) {
        for x in (0..width).step_by(64) {
            let r = Rect { x, y, width: (width - x).min(64), height: (height - y).min(64) };
            if changed(&r) {
                dirty.push(r);
            }
        }
    }
    dirty
}
