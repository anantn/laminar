//! Live session hooks. The harness continues to return flattened BGRA.
use super::*;

/// Shared clients/apple/replay adapter. The engine accounts cumulative ACKs once.
#[derive(Default)]
pub struct Delivery;
impl Delivery {
    pub fn feedback(&mut self, tx: &mut Tx, t: u64, data: &[u8], costs: &mut Costs) -> Result<()> {
        tx.packet(t, data, 0, costs)
    }
}

#[derive(Default)]
pub struct Picture {
    pub codec: &'static str,
    pub qp: u8,
    pub size: (usize, usize),
    pub estimate_bps: u64,
    pub min_rtt: u64,
    /// Layer's encoder_ns, text_ns and convert_ns for this picture.
    pub encoder_ns: u64,
    pub text_ns: u64,
    pub convert_ns: u64,
    /// Tiles (canvas::SIDE pixels) this capture changed, and the box around
    /// them in tiles: x, y, width, height. Never pixels.
    pub tiles: u32,
    pub area: [u16; 4],
    /// Pixels the content moved down (up if negative) since the capture
    /// before, for a scroll the engine recognised; else 0.
    pub shift: i32,
    /// The rate the video encoder was told, below what was measured or allowed
    /// while a limit or a refused picture is paid for.
    pub told_bps: u64,
    /// All of the look for exact text beside the encoder, and how far it went
    /// (region::Kept::depth).
    pub search_ns: u64,
    pub searched: u8,
}

impl Picture {
    fn with_area(mut self, changed: impl IntoIterator<Item = bool>, cols: usize) -> Self {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for (i, _) in changed.into_iter().enumerate().filter(|(_, c)| *c) {
            let (x, y) = (i % cols.max(1), i / cols.max(1));
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            self.tiles += 1;
        }
        if self.tiles > 0 {
            let n = |v: usize| v.min(usize::from(u16::MAX)) as u16;
            self.area = [n(x0), n(y0), n(x1 - x0 + 1), n(y1 - y0 + 1)];
        }
        self
    }
}

impl Tx {
    pub fn set_max_bps(&mut self, bps: u32) {
        self.controller.cap = u64::from(bps).div_ceil(8);
        self.encoder.layer.limited = bps != 0;
    }

    /// `n` bytes went out that the engine didn't send, all headers included.
    pub fn sent_beside(&mut self, now: u64, n: u64) {
        self.controller.beside(now, n);
    }

    /// How long until all that was sent is paid for at the user's limit. A
    /// picture waits for it, so whatever else goes out must let it come down.
    pub fn ahead(&self, now: u64) -> u64 {
        self.controller.paid.saturating_sub(now)
    }

    /// Start a fresh measurement epoch without changing picture dependencies.
    pub fn path_changed(&mut self, previous: u64) {
        self.controller.reset(self.next, previous);
        self.loss_ppm = 0;
        self.padding.count = 0;
    }

    pub fn stable_rate(&self) -> Option<(u64, u64)> {
        self.controller.stable_rate()
    }

    /// Replace a reservation timestamp with the pacer's actual socket write.
    /// Late reports for retired fragments carry no delivery credit.
    pub fn released(&mut self, due: u64, at: u64) {
        if self.padding.count != 0 {
            if self.padding.first == due {
                self.padding.first = at.max(due);
            }
            if self.padding.last == due {
                self.padding.last = at.max(due);
            }
        }
        if let Some(packet) = self.flight.iter_mut().find(|p| p.sent == due) {
            packet.sent = at.max(due);
            if !packet.retried {
                packet.stamp.sent = packet.sent;
            }
        }
    }

    // While the socket drains a previous picture, use its last few ms
    // to compress the latest capture. This never advances a capture slot.
    pub fn overlap(&mut self, now: u64, c: &mut Costs) -> Result<bool> {
        let due = self.controller.due;
        if due > now
            && due - now <= 12 * MS
            && self.queue.is_empty()
            && self.room()
            && self.repairs.is_empty()
            && self.encoder.ready
            && now >= self.encoder.opens()
            && self.timeout() > due
            && self.check_at.unwrap_or(NONE) > due
        {
            self.prepare(now, c)?;
            return Ok(true);
        }
        Ok(false)
    }
    // Reserve up to 12 ms of already encoded traffic. A queued unit
    // continues to drain on the UDP thread during the next encode.
    // Never advance the clock for timeout, repair or capture decisions.
    pub fn release_time(&self, now: u64) -> u64 {
        let due = self.controller.due;
        if !self.queue.is_empty()
            && self.room()
            && due > now
            && due - now <= 12 * MS
            && self.repairs.is_empty()
            && due < self.timeout()
            && due < self.check_at.unwrap_or(NONE)
        {
            due
        } else {
            now
        }
    }
    /// Already encoded fragments that can enter the pacer without
    /// waiting for a new ACK or starting another encode.
    pub fn can_drain(&self, now: u64) -> bool {
        !self.queue.is_empty() && self.room() && self.controller.due <= self.release_time(now)
    }
    pub fn frame_reason(&self) -> &'static str {
        self.encoder.reason
    }
    /// See canvas::Encoder::moving.
    pub fn frame_moving(&self) -> bool {
        self.encoder.moving()
    }
    /// Capacity decreases since the last call, with their evidence.
    pub fn take_cuts(&mut self) -> Vec<rate::Cut> {
        std::mem::take(&mut self.controller.cuts)
    }
    /// Snapshot before the first fragment leaves. The rate estimate and
    /// the encoder budget are distinct, particularly on sparse desktops.
    pub fn telemetry(&self, video: bool, out: &mut impl std::io::Write) -> std::io::Result<()> {
        let c = &self.controller;
        let layer = &self.encoder.layer;
        let (w, h) = if video { layer.dimensions } else { (0, 0) };
        writeln!(
            out,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            c.capacity * 8,
            self.encoder.rate * 8,
            c.delivered * 8,
            c.rtt,
            if c.min_rtt == NONE { 0 } else { c.min_rtt },
            self.loss_ppm,
            self.retries,
            self.stats.retransmit,
            self.stats.fec,
            self.flight.len(),
            if video { layer.bytes } else { 0 },
            if video { layer.target_bps } else { 0 },
            w,
            h,
            if video { layer.max_qp } else { 0 }
        )
    }
    pub fn estimate_bps(&self) -> u64 {
        self.controller.capacity * 8
    }
    /// The picture just encoded, for the timing log. It goes through all squares, so
    /// once a picture and not once a packet.
    pub fn picture(&self) -> Picture {
        let layer = &self.encoder.layer;
        // The first packet has left, so the bytes no longer tell.
        let video = self.encoder.reason.starts_with("video-");
        Picture {
            codec: match (video, layer.av1) {
                (false, _) => "tiles",
                (_, true) => "av1",
                _ if layer.h264 => "h264",
                _ => "hevc",
            },
            qp: if video { layer.qp } else { 0 },
            size: if video { layer.dimensions } else { (0, 0) },
            estimate_bps: self.estimate_bps(),
            min_rtt: if self.controller.min_rtt == NONE {
                0
            } else {
                self.controller.min_rtt
            },
            encoder_ns: if video { layer.encoder_ns } else { 0 },
            text_ns: if video { layer.text_ns } else { 0 },
            told_bps: if video { layer.told } else { 0 },
            search_ns: if video { layer.search_ns } else { 0 },
            searched: if video { layer.kept.depth } else { 0 },
            convert_ns: if video { layer.convert_ns } else { 0 },
            tiles: 0,
            area: [0; 4],
            shift: self.encoder.scrolled,
        }
        // The layer's own list is cleared as it encodes; the capture
        // times say what the latest capture changed.
        .with_area(self.encoder.changed_by_latest(), self.encoder.canvas.grid.w.div_ceil(crate::canvas::SIDE))
    }
    /// Prioritize a capture-space rectangle when link service is scarce.
    pub fn reading_region(&mut self, region: Option<Rect>) {
        self.encoder.reading = region;
    }
    /// The next frame's pixels are used where they are, without a copy.
    /// # Safety
    /// They must stay as they are until the frame after it has returned, or `keep_lent`.
    pub unsafe fn lend_next(&mut self) {
        self.encoder.lent = true;
    }
    /// To call after that frame. If it wasn't taken in, the one before is still used,
    /// and is copied while its memory is there.
    pub fn lent(&mut self) {
        if std::mem::take(&mut self.encoder.lent) {
            self.keep_lent();
        }
    }
    /// Copies what is still used of a lent frame, before its memory goes.
    pub fn keep_lent(&mut self) {
        self.encoder.latest.settle();
    }
    /// Last submitted BGRA, before lossless prediction or video masking.
    pub fn source_pixels(&self) -> &[u8] {
        &self.encoder.latest
    }
    /// The CRC-32 of `source_pixels`, without reading them all again. 0 while a game or a
    /// film plays: ask once more when it has stopped.
    pub fn source_sum(&mut self, now: u64) -> u32 {
        self.encoder.sum(now)
    }
    pub fn foreground_input(&mut self, now: u64) {
        self.encoder.interaction_until = now.saturating_add(600 * MS);
    }
    pub fn keyboard_input(&mut self, now: u64) {
        self.encoder.typing_until = now.saturating_add(EDIT_WINDOW);
    }
    /// Start or resume the same video and progressive canvas policy in live and replay.
    pub fn start_stream(
        &mut self,
        width: u32,
        height: u32,
        regions: bool,
        batch: bool,
        native: bool,
    ) {
        self.progressive();
        self.encoder.layer.regions = regions;
        self.encoder.batch = batch;
        self.encoder.atomic = batch;
        let g = canvas::Grid {
            w: width as usize,
            h: height as usize,
        };
        // Earlier viewers require tag 3 on these canvases. They can
        // always read exact tiles, never send them unrecognised video.
        self.encoder.tiles_only = !batch && !native && video::legacy_padded(g);
        self.encoder.layer.prepare(g);
    }
    pub fn atomic_refinements(&mut self, enabled: bool) {
        self.encoder.atomic = self.encoder.batch && enabled;
    }
    pub fn planar_batches(&mut self, enabled: bool) {
        self.encoder.planar = enabled;
    }
    /// The viewer can take a page's exact text as the last one, moved.
    pub fn moved_text(&mut self, enabled: bool) {
        self.encoder.layer.kept = Default::default();
        self.encoder.layer.kept.on = enabled;
    }
    /// Exact text over moving pictures (both peers must agree).
    pub fn glyphs(&mut self, enabled: bool) {
        self.encoder.glyphs = enabled.then(Default::default);
    }
    pub fn av1_capabilities(&mut self, supported: bool) {
        self.encoder.layer.av1 =
            self.encoder.layer.regions && supported && !cfg!(target_os = "macos");
    }
    /// For a browser without HEVC, or a host whose processor encodes. A Mac's
    /// encoder knows both. Two at once know only HEVC.
    pub fn h264(&mut self, only: bool) {
        self.encoder.layer.h264 = only;
        self.encoder.layer.two_parts &= !only;
    }
    /// The viewer keeps spare packets until their group is there. For one that
    /// doesn't, most would come at the wrong moment.
    pub fn spare_packets(&mut self, viewer: bool) {
        self.controller.spares = viewer;
    }
    pub fn two_parts(&mut self, viewer: bool) {
        self.encoder.layer.two_parts = viewer;
    }
    pub fn surface_encoder(&mut self, encoder: Box<dyn video::SurfaceEncoder>, allow_av1: bool) {
        let layer = &mut self.encoder.layer;
        layer.surface = Some(encoder);
        layer.av1 &= allow_av1;
    }
    pub fn surface_format(&self, width: u32, height: u32) -> (u32, u32, bool) {
        (width & !1, height & !1, self.encoder.layer.av1)
    }
    pub fn start_with_surface(&mut self) -> bool {
        self.encoder.surface_start = !self.encoder.tiles_only
            && self.generation() == 0
            && self.encoder.layer.surface.is_some();
        self.encoder.surface_start
    }
    pub(super) fn progressive(&mut self) {
        self.encoder.progressive = self.generation() == 0;
    }
    pub fn acknowledged(&self) -> u32 {
        self.acked
    }
    /// The sequence number of the next new packet. Right after an encode, this
    /// is the picture's first, though packets of the one before may still wait.
    pub fn next_sequence(&self) -> u32 {
        self.next
    }
    pub fn generation(&self) -> u32 {
        self.encoder.canvas.generation
    }
    /// Re-establish a prediction boundary without resending confirmed tiles.
    pub fn resume(&mut self, inventory: &[u8]) -> Result<()> {
        let canvas = &self.encoder.canvas;
        if self.generation() == 0 || inventory.len() != canvas.grid.len() * 8 {
            return Err(-1);
        }
        let mut missing = Vec::new();
        for (page, records) in inventory.chunks(PAGE * 8).enumerate() {
            missing.extend(canvas.differences(page * PAGE, records)?);
        }
        // A tile inventory does not certify any codec reference.
        #[cfg(target_os = "macos")]
        self.surface_encoder(Box::new(video::Session::default()), false);
        self.acked = self.generation();
        self.supersede(&missing);
        self.path_changed(0);
        self.parity = None;
        Ok(())
    }
}
impl Rx {
    pub fn fill_missing(&self, base: &mut [u8], underlay: &[u8]) -> usize {
        let mut count = 0;
        let grid = self.canvas.grid;
        for (i, &v) in self.canvas.versions.iter().enumerate() {
            if v == 0
                && self.frame.overlay.get(i).is_none_or(Option::is_none)
                && !self
                    .groups
                    .values()
                    .any(|g| g.tiles.iter().any(|t| t.0 == i))
            {
                grid.write(base, i, &grid.read(underlay, i));
                count += 1;
            }
        }
        count
    }
    /// The generation of what the tile at a pixel shows. 0 if not known.
    pub fn shown(&self, x: u32, y: u32) -> u32 {
        let cols = self.canvas.grid.w.div_ceil(canvas::SIDE);
        let i = y as usize / canvas::SIDE * cols + x as usize / canvas::SIDE;
        self.frame.shown(&self.canvas, i)
    }
    pub fn inventory(&self) -> Vec<u8> {
        (0..self.canvas.grid.len())
            .step_by(PAGE)
            .flat_map(|i| self.canvas.inventory(i))
            .collect()
    }
    pub fn legacy_video(&mut self) {
        let g = self.canvas.grid;
        self.frame.half = video::legacy_padded(g);
    }
    #[cfg(target_vendor = "apple")]
    pub fn metal(&mut self, enabled: bool) {
        self.frame.metal = enabled;
    }
    #[cfg(target_vendor = "apple")]
    pub fn picture(&self) -> *mut std::ffi::c_void {
        if self
            .frame
            .picture
            .as_ref()
            .is_some_and(|(_, p)| p.is_empty())
            && self.groups.is_empty()
        {
            return self.frame.decoder.picture();
        }
        if let Some(picture) = &self.frame.chip {
            return picture.share();
        }
        std::ptr::null_mut()
    }
    #[cfg(not(target_vendor = "apple"))]
    pub fn set_decoder(&mut self, decoder: Box<dyn video::VideoDecoder>) {
        self.frame.decoder.0 = Some(decoder);
    }
    pub fn direct_video(&mut self) {
        self.frame.direct = true;
    }
    /// Exact text over moving pictures (both peers must agree).
    pub fn glyphs(&mut self, enabled: bool) {
        self.frame.glyphs = enabled.then(Default::default);
    }
    pub(crate) fn holds_glyphs(&self) -> bool {
        self.frame.glyphs.as_ref().is_some_and(|glyphs| {
            (self.frame.overlay.iter().enumerate()).any(|(i, slot)| slot.is_some() && glyphs.has(i))
        })
    }
    // Paint each video-owned tile's text over the picture it came with.
    pub(crate) fn paint_glyphs(&self, out: &mut [u8], stride: usize) {
        let g = self.canvas.grid;
        if let Some(glyphs) = &self.frame.glyphs
            && !self.frame.half
        {
            for (i, slot) in self.frame.overlay.iter().enumerate() {
                if slot.is_some() && glyphs.has(i) {
                    glyphs.paint(g, i, out, stride);
                }
            }
        }
    }
    pub fn opaque_movie(&self) -> bool {
        if self.frame.picture.is_some() {
            return self.groups.is_empty();
        }
        // Over a picture on the graphics chip, words and tiles with pixels of
        // their own are painted into `base`, so it must be drawn.
        if self.on_chip()
            && (self.holds_glyphs() || self.frame.overlay.iter().flatten().any(|t| !t.is_empty()))
        {
            return false;
        }
        !self.frame.half
            && self.groups.is_empty()
            && !self.frame.overlay.is_empty()
            && self.frame.overlay.iter().all(Option::is_some)
    }
    /// The video is not in `layers`' second buffer: `base` has holes for it.
    pub fn on_chip(&self) -> bool {
        self.frame.on_chip()
    }
    pub fn movie_size(&self) -> (usize, usize) {
        if let Some((size, _)) = &self.frame.picture {
            return (size.w, size.h);
        }
        let g = self.canvas.grid;
        #[cfg(not(target_vendor = "apple"))]
        if self.frame.decoder.0.as_ref().is_some_and(|d| d.gpu())
            && self.frame.overlay.iter().any(Option::is_some)
        {
            return (g.w, g.h);
        }
        if !self.frame.overlay.iter().any(Option::is_some) {
            return (0, 0);
        }
        let size = if self.frame.half { video::half(g) } else { g };
        (size.w, size.h)
    }
    /// From now on `layers` always gets the same `base`, with a decoder on the
    /// GPU, and only writes the tiles that changed. Copying a 4K desktop for
    /// each picture takes longer than a picture may at 120 a second.
    pub fn keep_base(&mut self) {
        let n = self.canvas.grid.len();
        self.kept = Some(Kept { holds: vec![0; n], changed: vec![true; n], compares: false });
    }
    /// Fewer tiles to upload, for a comparison of those that are painted each time.
    pub fn compare_base(&mut self) {
        self.kept.iter_mut().for_each(|k| k.compares = true);
    }
    pub fn keeps_base(&self) -> bool {
        self.kept.is_some()
    }
    /// The caller changed these pixels of its base.
    pub fn painted(&mut self, x: usize, y: usize, w: usize, h: usize) {
        let columns = self.canvas.grid.w.div_ceil(canvas::SIDE);
        if let Some(k) = &mut self.kept {
            for row in y / canvas::SIDE..(y + h).div_ceil(canvas::SIDE) {
                for i in x / canvas::SIDE..(x + w).div_ceil(canvas::SIDE).min(columns) {
                    if let Some(c) = k.changed.get_mut(row * columns + i) {
                        *c = true;
                        k.holds[row * columns + i] = 0;
                    }
                }
            }
        }
    }
    /// The tiles of `base` that changed since the last call, as x, y, w, h.
    pub fn take_changed(&mut self) -> Vec<(usize, usize, usize, usize)> {
        let g = self.canvas.grid;
        let Some(k) = &mut self.kept else { return vec![] };
        let changed = k.changed.iter_mut().enumerate();
        changed.filter_map(|(i, c)| std::mem::take(c).then(|| g.rect(i))).collect()
    }
    #[cfg(not(target_vendor = "apple"))]
    fn repaint(&mut self, base: &mut [u8]) {
        let g = self.canvas.grid;
        let k = self.kept.as_mut().unwrap();
        let groups: std::collections::BTreeSet<usize> =
            self.groups.values().flat_map(|group| group.tiles.iter().map(|t| t.0)).collect();
        let glyphs = self.frame.glyphs.as_ref().filter(|_| !self.frame.half);
        let mut plain = vec![false; g.len()];
        // Painted each time, and most often the same as before: words over a film.
        let mut again = Vec::new();
        let line = |i: usize, row: usize| {
            let (x, y, w, _) = g.rect(i);
            ((y + row) * g.w + x) * 4..((y + row) * g.w + x + w) * 4
        };
        for i in 0..g.len() {
            let video = self.frame.overlay.get(i).is_some_and(Option::is_some);
            let words = video && glyphs.is_some_and(|w| w.has(i));
            // 0: something else is on it, so it is painted each time.
            let want = if groups.contains(&i) || words || self.frame.holds(i) {
                0
            } else if video {
                u64::MAX
            } else {
                self.canvas.versions[i].into()
            };
            if want != 0 && k.holds[i] == want {
                continue;
            }
            k.holds[i] = want;
            if want == 0 && k.compares {
                again.push((i, (0..g.rect(i).3).map(|row| &base[line(i, row)]).collect::<Vec<_>>().concat()));
            } else {
                k.changed[i] = true;
            }
            if want != 0 && !video {
                plain[i] = true;
                continue;
            }
            let (x, y, w, h) = g.rect(i);
            for row in y..y + h {
                let line = (row * g.w + x) * 4..(row * g.w + x + w) * 4;
                if video {
                    base[line].fill(0);
                } else {
                    base[line.clone()].copy_from_slice(&self.canvas.pixels[line]);
                }
            }
            if !video {
                self.frame.restore_held_tile(g, i, base, g.w * 4);
            }
            if words && let Some(glyphs) = glyphs {
                glyphs.paint(g, i, base, g.w * 4);
            }
        }
        // On a few threads, when it's a page and not a letter.
        let (across, page) = (g.w.div_ceil(canvas::SIDE), &self.canvas.pixels);
        let rows = |n: usize, out: &mut [u8]| {
            for i in (n * across..(n + 1) * across).filter(|&i| plain[i]) {
                let (x, y, w, h) = g.rect(i);
                for row in 0..h {
                    let from = ((y + row) * g.w + x) * 4;
                    out[(row * g.w + x) * 4..][..w * 4].copy_from_slice(&page[from..from + w * 4]);
                }
            }
        };
        let size = g.w * 4 * canvas::SIDE;
        if plain.iter().filter(|&&p| p).count() > 128 {
            crate::crew::parts(&mut self.frame.crew, base, size, &rows);
        } else {
            base.chunks_mut(size).enumerate().for_each(|(n, out)| rows(n, out));
        }
        for group in self.groups.values() {
            for (i, tile) in &group.tiles {
                g.write(base, *i, tile);
            }
        }
        for (i, old) in again {
            let mut rows = old.chunks(g.rect(i).2 * 4).enumerate();
            k.changed[i] |= rows.any(|(row, old)| base[line(i, row)] != *old);
        }
    }
    /// Video is a sparse BGRA overlay. Transparent texels select the canvas.
    pub fn layers(&mut self, t: u64, base: &mut [u8], video: &mut [u8]) -> Result<bool> {
        let g = self.canvas.grid;
        if base.len() != self.canvas.pixels.len() || video.len() != base.len() {
            return Err(-1);
        }
        self.last_present = t;
        let owed = !self.lean && std::mem::take(&mut self.owed);
        if !self.whole() || !std::mem::take(&mut self.changed) && !owed {
            return Ok(false);
        }
        if let Some((_, p)) = &self.frame.picture
            && self.groups.is_empty()
        {
            video[..p.len()].copy_from_slice(p);
            return Ok(true);
        }
        #[cfg(not(target_vendor = "apple"))]
        if self.kept.is_some() && self.frame.decoder.0.as_ref().is_some_and(|d| d.gpu()) {
            self.repaint(base);
            return Ok(true);
        }
        if self.lean && self.on_chip() && self.opaque_movie() {
            self.owed = true;
            return Ok(true);
        }
        self.owed = false;
        self.painted(0, 0, g.w, g.h);
        let chip = self.on_chip();
        let mut crew = std::mem::take(&mut self.frame.crew);
        let overlay = if chip { &self.frame.overlay[..] } else { &[] };
        compose(&mut crew, g, &self.canvas.pixels, self.frame.held(), overlay, base);
        self.frame.crew = crew;
        if chip {
            self.paint_glyphs(base, g.w * 4);
            for group in self.groups.values() {
                for (i, tile) in &group.tiles {
                    g.write(base, *i, tile);
                }
            }
            return Ok(true);
        }
        let (width, height) = self.movie_size();
        if width == 0 && !self.frame.half {
            video.fill(0);
        }
        let video = &mut video[..width * height * 4];
        if !self.opaque_movie() {
            video.fill(0);
        }
        let half = self.frame.half;
        let side = if half { canvas::SIDE / 2 } else { canvas::SIDE };
        if width > 0 {
            let mut crew = std::mem::take(&mut self.frame.crew);
            let overlay = &self.frame.overlay;
            crate::crew::parts(&mut crew, video, width * 4 * side, &|n, out| {
                let across = g.w.div_ceil(canvas::SIDE);
                for i in n * across..(n + 1) * across {
                    let Some(Some(tile)) = overlay.get(i) else { continue };
                    let (x, _, w, h) = g.movie_rect(i, half);
                    for j in 0..h {
                        let a = (j * width + x) * 4;
                        out[a..a + w * 4].copy_from_slice(&tile[j * w * 4..(j + 1) * w * 4]);
                    }
                }
            });
            self.frame.crew = crew;
        }
        if width == g.w && height == g.h {
            self.paint_glyphs(video, g.w * 4);
        }
        for group in self.groups.values() {
            for (i, tile) in &group.tiles {
                g.write(base, *i, tile);
                if width == 0 {
                    continue;
                }
                let (x, y, w, h) = g.movie_rect(*i, self.frame.half);
                for j in y..y + h {
                    video[(j * width + x) * 4..(j * width + x + w) * 4].fill(0);
                }
            }
        }
        Ok(true)
    }
}

/// The canvas with the tiles it holds back, and over it the exact pixels that lie
/// on a picture on the graphics chip, with holes where only that shows. Row by
/// row of tiles on a few threads: one needed 1.2 ms at 2560x1440.
fn compose(
    crew: &mut crate::crew::Crew,
    g: canvas::Grid,
    page: &[u8],
    held: &std::collections::BTreeMap<usize, Vec<u8>>,
    overlay: &[Option<Vec<u8>>],
    base: &mut [u8],
) {
    let (across, size) = (g.w.div_ceil(canvas::SIDE), g.w * 4 * canvas::SIDE);
    crate::crew::parts(crew, base, size, &|n, out| {
        out.copy_from_slice(&page[n * size..][..out.len()]);
        for i in n * across..(n + 1) * across {
            let (x, _, w, h) = g.rect(i);
            let line = |row: usize| (row * g.w + x) * 4..(row * g.w + x + w) * 4;
            if let Some(old) = held.get(&i) {
                old.chunks_exact(w * 4).enumerate().for_each(|(row, old)| out[line(row)].copy_from_slice(old));
            }
            let Some(Some(tile)) = overlay.get(i) else { continue };
            for row in 0..h {
                let line = &mut out[line(row)];
                if tile.is_empty() {
                    line.fill(0);
                    continue;
                }
                // A part of the screen coded alone can end inside a tile.
                for (to, from) in line.as_chunks_mut::<4>().0.iter_mut().zip(tile[row * w * 4..].as_chunks::<4>().0) {
                    if from[3] != 0 {
                        *to = *from;
                    }
                }
            }
        }
    });
}

#[test]
fn a_few_threads_compose_what_one_does() {
    // Sizes that end inside a tile, too.
    for (w, h) in [(640, 384), (1000, 700), (100, 1090)] {
        let g = canvas::Grid { w, h };
        let noise = |i: usize, seed: usize| ((i + 1) * (2 * seed + 3)).wrapping_mul(2_654_435_761) >> 11;
        let pixels = |n: usize, seed| (0..n).map(|i| noise(i, seed) as u8).collect::<Vec<u8>>();
        let page = pixels(w * h * 4, 0);
        let size = |i| (g.rect(i).2 * g.rect(i).3 * 4, i + 1);
        let held: std::collections::BTreeMap<_, _> =
            (0..g.len()).filter(|i| i % 5 == 1).map(|i| (i, pixels(size(i).0, i + 1))).collect();
        // None, holes, and exact pixels with and without holes of their own.
        let overlay: Vec<_> = (0..g.len())
            .map(|i| match i % 4 {
                0 => None,
                1 => Some(Vec::new()),
                n => {
                    let mut tile = pixels(size(i).0, i + 9);
                    tile.as_chunks_mut::<4>().0.iter_mut().enumerate().for_each(|(k, px)| px[3] = if n == 2 && k % 3 == 0 { 0 } else { 255 });
                    Some(tile)
                }
            })
            .collect();
        for overlay in [&overlay[..], &[]] {
            let (mut base, mut one) = (vec![7; page.len()], page.clone());
            compose(&mut Default::default(), g, &page, &held, overlay, &mut base);
            for i in 0..g.len() {
                if let Some(old) = held.get(&i) {
                    g.write(&mut one, i, old);
                }
                let Some(Some(tile)) = overlay.get(i) else { continue };
                let mut under = g.read(&one, i);
                match tile.is_empty() {
                    true => under.fill(0),
                    false => (0..under.len()).filter(|k| tile[k | 3] != 0).for_each(|k| under[k] = tile[k]),
                }
                g.write(&mut one, i, &under);
            }
            assert!(base == one, "{w}x{h}");
        }
    }
}

// Both endpoints have the other side's authenticated old inventory. Project
// only whole, matching tiles into a fresh predictor. Reset all short-lived
// state, including video, tile history, pending fragments and cache slots.
fn overlap(old: &Canvas, peer: &[u8], w: usize, h: usize) -> Result<(Canvas, usize)> {
    let g = old.grid;
    if peer.len() != g.len() * 8 || w == 0 || h == 0 || w > 3840 || h > 3840 {
        return Err(-1);
    }
    let mut next = Canvas::new(w, h);
    next.generation = 1;
    next.colour = old.colour;
    let mut copied = 0;
    for start in (0..g.len()).step_by(PAGE) {
        let local = old.inventory(start);
        for (j, record) in local.as_chunks::<8>().0.iter().enumerate() {
            let i = start + j;
            let (x, y, a, b) = g.rect(i);
            if old.versions[i] == 0 || peer[8 * i..8 * i + 8] != *record || x >= w || y >= h {
                continue;
            }
            let k = y / canvas::SIDE * w.div_ceil(canvas::SIDE) + x / canvas::SIDE;
            if next.grid.rect(k) == (x, y, a, b) {
                next.apply(k, &g.read(&old.pixels, i), 1);
                copied += 1;
            }
        }
    }
    Ok((next, copied))
}
impl Tx {
    pub fn inventory(&self) -> Vec<u8> {
        (0..self.encoder.canvas.grid.len())
            .step_by(PAGE)
            .flat_map(|i| self.encoder.canvas.inventory(i))
            .collect()
    }
    pub fn reshape(&mut self, peer: &[u8], w: usize, h: usize) -> Result<usize> {
        let (canvas, n) = overlap(&self.encoder.canvas, peer, w, h)?;
        *self = Self {
            acked: 1,
            ..Self::default()
        };
        self.encoder.seed(canvas);
        self.encoder.layer.reshaped = true;
        Ok(n)
    }
}
impl Rx {
    /// Whether there is a whole picture to show. After a change of size not before
    /// the host's first one: until then, 4 s with a new display on Windows, old
    /// tiles at their old places stood beside black.
    pub(super) fn whole(&self) -> bool {
        self.canvas.generation > u32::from(self.reshaped)
    }
    pub fn reshape(&mut self, peer: &[u8], w: usize, h: usize) -> Result<usize> {
        let (canvas, n) = overlap(&self.canvas, peer, w, h)?;
        let keeps = self.kept.as_ref().map(|k| k.compares);
        #[cfg(target_vendor = "apple")]
        let metal = self.frame.metal;
        *self = Self {
            canvas,
            feedback: NONE,
            reshaped: true,
            ..Self::default()
        };
        #[cfg(target_vendor = "apple")]
        self.metal(metal);
        if let Some(compares) = keeps {
            self.keep_base();
            self.kept.iter_mut().for_each(|k| k.compares = compares);
        }
        Ok(n)
    }
}

#[test]
fn reshape_reuses_only_confirmed_whole_tiles() {
    let mut old = Canvas::new(192, 128);
    for i in 0..6 {
        old.apply(i, &vec![i as u8 + 1; 64 * 64 * 4], 3);
    }
    let mut records = old.inventory(0);
    records[12] ^= 1;
    let (next, n) = overlap(&old, &records, 150, 192).unwrap();
    assert_eq!(n, 3);
    assert_eq!(next.versions, [1, 0, 0, 1, 1, 0, 0, 0, 0]);
    assert_eq!(next.grid.read(&next.pixels, 4), vec![5; 64 * 64 * 4]);
    assert!(overlap(&old, &records[..8], 128, 64).is_err());
}

#[cfg(test)]
mod area_tests {
    use super::Picture;
    #[test]
    fn a_pictures_area_is_the_box_around_its_changed_tiles() {
        // 4 columns: tiles 5 (1,1) and 10 (2,2) changed.
        let mut changed = vec![false; 16];
        changed[5] = true;
        changed[10] = true;
        let p = Picture::default().with_area(changed, 4);
        assert_eq!((p.tiles, p.area), (2, [1, 1, 2, 2]));
        assert_eq!(Picture::default().with_area([false; 4], 2).area, [0; 4]);
    }
}
