use super::*;
impl Live {
    pub(super) fn layers(
        &mut self,
        base: &mut [u8],
        video: &mut [u8],
        s: &mut Sample,
    ) -> Result<i32> {
        let g = self.rx.generation();
        s.takes_copies = self.takes_copies().into();
        let timing = &mut self.timing;
        s.controlling = u32::from(timing.controlling);
        s.locked = if timing.locked { 1 + u32::from(timing.asking) } else { 0 };
        s.admin_front = u32::from(!timing.locked && timing.admin_front == Some(true));
        s.bytes = timing.bytes;
        s.pointer_seq = timing.pointer_seq;
        s.input_ack = timing.input_ack;
        (s.pointer_x, s.pointer_y) = timing.pointer.unwrap_or((-1., -1.));
        (s.focus_x, s.focus_y) = timing.focus.unwrap_or((-1., -1.));
        s.tailnet = u32::from(timing.tailnet);
        s.rtt = timing.rtt;
        s.offset = timing.offset;
        s.loss = timing.loss;
        s.rough = self.frames.felt.rough(clock()).into();
        // Edits and previews are painted into `base`, so those need all of it.
        self.rx.lean = self.lean && timing.edits.is_empty() && timing.preview.is_none() && self.tap.is_none();
        let mut changed = engine(self.rx.layers(clock(), base, video))?;
        let mut stamp = timing.stamps.get(&g).copied().unwrap_or_default();
        // An older generation can replace both staging buffers before
        // we discard its presentation. Keep absolute edits until the
        // ordered canvas catches up, then retire them in capture order.
        // The host may send a tile later than the rest. While a newer edit
        // is shown too, keep an edit until its tile has come. It never comes
        // if the tile is again as it was, so don't wait long.
        if changed {
            let behind = timing.edits.back().is_some_and(|e| e.stamp.id > stamp.id);
            timing.edits.retain(|e| {
                let from = |g: u32| timing.stamps.get(&g).map_or(0, |s| s.id);
                e.stamp.id > stamp.id
                    || behind
                        && stamp.capture.saturating_sub(e.stamp.capture) < 250_000_000
                        && from(self.rx.shown(e.area.x, e.area.y)) < e.stamp.id
            });
        }
        let edit =
            timing.edits.back().filter(|e| timing.presented > 0 && e.stamp.id > timing.presented);
        if let Some(e) = edit {
            stamp = e.stamp;
            changed = true;
        }
        let preview = timing.preview.take();
        let thumbnail = preview.as_ref().is_some_and(|p| !changed || p.stamp.id > stamp.id);
        // A late fragment from a superseded view can advance prediction,
        // but must not replace a more recent displayed preview. If only an
        // edit is newer, the picture is shown with the edit still on top.
        let late = !thumbnail && changed && stamp.id != 0 && stamp.id < timing.presented;
        if late && stamp.id < timing.pictured {
            return Ok(0);
        }
        if let Some(p) = preview.filter(|_| thumbnail) {
            p.paint(base, self.w as usize, self.h as usize);
            self.rx.painted(0, 0, self.w as usize, self.h as usize);
            timing.underlay = base.to_vec();
            stamp = p.stamp;
        } else if !changed {
            return Ok(0);
        } else if !timing.underlay.is_empty()
            && (self.rx.opaque_movie() || self.rx.fill_missing(base, &timing.underlay) == 0)
        {
            timing.underlay.clear();
        }
        let edited = !thumbnail && !timing.edits.is_empty();
        let (mw, mh) = if thumbnail { (0, 0) } else { self.rx.movie_size() };
        s.generation = if thumbnail {
            u32::MAX.wrapping_sub(stamp.id as u32)
        } else {
            if edited {
                for patch in &timing.edits {
                    patch.paint(base, self.w as usize, video, mw);
                    let r = &patch.area;
                    self.rx.painted(r.x as usize, r.y as usize, r.width as usize, r.height as usize);
                }
            }
            if edit.is_some() { 0x8000_0000 | stamp.id as u32 } else { g }
        };
        if let Some(tap) = &self.tap
            && stamp.id > 0
        {
            tap.push(stamp.capture, s.generation, stamp.scene, base, &video[..mw * mh * 4])?;
        }
        s.opaque_movie = u32::from(!thumbnail && !edited && self.rx.opaque_movie());
        s.movie_width = mw as u32;
        s.movie_height = mh as u32;
        timing.presented = timing.presented.max(stamp.id);
        if edit.is_none() {
            timing.pictured = timing.pictured.max(stamp.id);
        }
        s.id = stamp.id;
        s.capture = stamp.capture;
        s.arrival = timing.arrival;
        s.decoded = timing.decoded;
        s.scene = stamp.scene;
        s.x_height = stamp.x_height;
        s.focus_exact = u32::from(
            !thumbnail
                && s.opaque_movie == 0
                && stamp.reading.is_some_and(|r| {
                    r.measure(
                        self.w,
                        self.h,
                        base,
                        (mw != 0 && !self.rx.on_chip()).then_some((video as &[u8], mw as u32)),
                    )
                    .is_some_and(|observed| observed.crc == r.crc)
                }),
        );
        // A hash of the whole picture would undo what keeping the base saves.
        s.exact = u32::from(
            !edited && !thumbnail && mw == 0 && !self.rx.keeps_base() && crc32fast::hash(base) == stamp.crc,
        );
        Ok(1)
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Modifiers {
    pub active: u16,
    pub locked: u16,
}
/// A zero bit consumes the one-shot keys, or clears everything on reset.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_modifiers(m: &mut Modifiers, bit: u16, double_or_reset: bool) {
    if bit == 0 {
        if double_or_reset {
            m.locked = 0
        }
        m.active = m.locked;
    } else if double_or_reset {
        m.locked |= bit;
        m.active |= bit;
    } else {
        m.locked &= !bit;
        m.active ^= bit;
    }
}
