//! Encode the full frame. The ownership map selects the receiver overlay.
//! Neither endpoint uses decoded video for tile prediction.
use crate::api::Result;
use crate::canvas::{Canvas, Grid, SIDE};
use crate::region::Rect;

pub const VIDEO: u32 = 1 << 28;
// The finest quality for the picture after a rejected one.
const RETRY_QP: usize = 40;

/// The finest quality at which a detailed new picture still arrives in about
/// a quarter of a second: 0.4 bits a pixel at QP 44, doubling every six steps.
fn cut_qp(pixels: usize, rate: u64) -> usize {
    let bits = rate as f64 * 8. / 4. / pixels as f64;
    (44. - 6. * (bits / 0.4).log2()).clamp(0., 51.) as usize
}

/// A sparse look at a picture, one pixel of 256: how bright each of 32 by 18
/// fields is, and how much neighbouring pixels differ where it changed.
#[derive(Default)]
struct Look {
    fields: Vec<u8>,
    detail: f32,
    /// How much the fields of the last pictures changed, on average.
    usual: f32,
    /// How much larger this encoder's pictures are than the estimate, in steps
    /// of twofold, learnt from the last cuts.
    off: f32,
    /// The same for other pages that answer a click.
    page_off: f32,
}
impl Look {
    /// Whether this picture shows something else than the one before it.
    fn cut(&mut self, g: Grid, p: &[u8], map: &[u8]) -> bool {
        const STEP: usize = 16;
        let mut sums = [(0u32, 0u32, false); 32 * 18];
        let (mut steps, mut n) = (0u32, 0u32);
        for y in (STEP / 2..g.h - 1).step_by(STEP) {
            for x in (STEP / 2..g.w - 1).step_by(STEP) {
                let at = (y * g.w + x) * 4 + 1;
                let field = &mut sums[y * 18 / g.h * 32 + x * 32 / g.w];
                field.0 += u32::from(p[at]);
                field.1 += 1;
                if selected(map, y / SIDE * g.w.div_ceil(SIDE) + x / SIDE) {
                    field.2 = true;
                    n += 1;
                    for next in [at + 4, at + g.w * 4] {
                        steps += u32::from(p[at].abs_diff(p[next]).min(64));
                    }
                }
            }
        }
        self.detail = steps as f32 / n.max(1) as f32;
        let fields: Vec<u8> = sums.iter().map(|f| (f.0 / f.1.max(1)) as u8).collect();
        let (mut change, mut n) = (0u32, 0u32);
        for ((new, old), sum) in fields.iter().zip(&self.fields).zip(&sums) {
            if sum.2 {
                change += u32::from(new.abs_diff(*old));
                n += 1;
            }
        }
        let known = !self.fields.is_empty();
        self.fields = fields;
        let change = change as f32 / n.max(1) as f32;
        let cut = known && change > 10. && change > 5. * self.usual;
        self.usual += (change - self.usual) / 4.;
        cut
    }

    /// The finest quality at which `pixels` of it take no more than `bytes`.
    /// At QP 38 a picture has 0.0156 bits a pixel for each step of detail, on
    /// practice pictures of films and games. Fine grain takes half of that.
    /// Six steps finer take 1.85 times as much.
    fn qp(&self, pixels: usize, bytes: f32) -> f32 {
        let wants = pixels as f32 * self.detail * 0.0156 / 8.;
        38. + 6. * ((wants / bytes).max(0.001).log2() + self.off) / 0.89
    }

    /// A cut took so many bytes at this quality. The next may differ.
    fn learn(&mut self, pixels: usize, bytes: usize, qp: f32) {
        let more = (qp - self.qp(pixels, bytes as f32)) * 0.89 / 6.;
        self.off = (self.off + more / 2.).clamp(-1., 2.);
    }
}

/// 17 and 51 in AV1 are as fine as 22 and 41 in HEVC.
fn in_av1(qp: f32) -> f32 {
    17. + (qp - 22.).max(0.) * 34. / 19.
}

// A still tile is finished once it is shown from a picture this fine.
const SHARP_QP: usize = 12;
/// AV1: moved and at least as fine as `SHARP_QP`, but still owed its exact text and icons.
const OWED: u8 = 4 * SHARP_QP as u8 + 1;

#[cfg(target_vendor = "apple")]
mod hardware {
    use super::*;
    use std::ffi::c_void;
    unsafe extern "C" {
        #[cfg(target_os = "macos")]
        fn layer_prepare(w: i32, h: i32) -> *mut c_void;
        fn layer_free(ptr: *mut c_void);
        #[cfg(target_os = "macos")]
        fn layer_encode(
            ptr: *mut *mut c_void,
            w: i32,
            h: i32,
            pixels: *const u8,
            stride: usize,
            rows: usize,
            settings: &VideoSettings,
            out: *mut u8,
            capacity: usize,
            qp: *mut u8,
        ) -> usize;
        #[cfg(target_os = "macos")]
        fn layer_first_of_two(ptr: *const c_void) -> usize;
        #[cfg(target_vendor = "apple")]
        fn layer_picture(ptr: *mut c_void) -> *mut c_void;
        fn layer_decode_checked(
            ptr: *mut *mut c_void,
            w: i32,
            h: i32,
            data: *const u8,
            n: usize,
            out: *mut u8,
            no_hevc: *mut bool,
        ) -> bool;
        fn layer_planes(ptr: *mut c_void, out: *mut isize) -> bool;
        fn layer_planes_done(ptr: *mut c_void);
        fn layer_keep(ptr: *mut c_void);
    }
    /// A decoded picture that stays where the graphics chip reads it.
    pub struct Picture(*mut c_void);
    impl Drop for Picture {
        fn drop(&mut self) {
            // Our own reference. The app and the decoder have theirs.
            unsafe { layer_free(self.0) }
        }
    }
    impl Picture {
        /// The same picture for the app, which releases it.
        pub fn share(&self) -> *mut c_void {
            unsafe { layer_keep(self.0) };
            self.0
        }
        /// Copies of some tiles in BGRA, as the viewer's shader would draw them.
        pub fn tiles(&self, g: Grid, wanted: &[usize]) -> Result<Vec<Vec<u8>>> {
            if wanted.is_empty() {
                return Ok(Vec::new());
            }
            let mut at = [0isize; 6];
            if !unsafe { layer_planes(self.0, at.as_mut_ptr()) } {
                return Err(-4);
            }
            let plane = |i: usize, rows: usize| unsafe {
                let row = at[2 * i + 1] as usize;
                (std::slice::from_raw_parts(at[2 * i] as *const u8, row * rows), row)
            };
            let from = Planes {
                size: g,
                light: plane(0, g.h),
                colour: plane(1, g.h / 2),
                middle: (at[4] != 0, at[5] != 0),
            };
            let tiles = wanted.iter().map(|&i| from.bgra(g.rect(i))).collect();
            unsafe { layer_planes_done(self.0) };
            Ok(tiles)
        }
    }
    #[derive(Default)]
    pub struct Session(*mut c_void);
    impl Drop for Session {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // Owned retained reference, never shared between endpoints.
                unsafe { layer_free(self.0) }
            }
        }
    }
    #[cfg(target_os = "macos")]
    impl SurfaceEncoder for Session {
        fn supports_scaling(&self) -> bool {
            true
        }
        fn first_of_two(&self) -> u64 {
            if self.0.is_null() {
                return 0;
            }
            unsafe { layer_first_of_two(self.0) as u64 }
        }
        fn encode(
            &mut self,
            w: usize,
            h: usize,
            av1: bool,
            settings: VideoSettings,
            pixels: &[u8],
            stride: usize,
        ) -> Result<(Vec<u8>, u8)> {
            if av1 || stride == 0 || stride < w * 4 || pixels.len() / stride < h {
                return Err(-3);
            }
            let mut out = vec![0; w * h * 4 + 65536];
            let mut qp = 0;
            // The shim copies the even interior and drains callbacks before returning.
            let n = unsafe {
                layer_encode(
                    &mut self.0,
                    w as _,
                    h as _,
                    pixels.as_ptr(),
                    stride,
                    pixels.len() / stride,
                    &settings,
                    out.as_mut_ptr(),
                    out.len(),
                    &mut qp,
                )
            };
            if n >= usize::MAX - 1 {
                return Ok((Vec::new(), u8::from(n < usize::MAX)));
            }
            if n == 0 || n > out.len() {
                return Err(-3);
            }
            out.truncate(n);
            Ok((out, qp))
        }
    }
    impl Session {
        #[cfg(target_os = "macos")]
        pub fn prepared(g: Grid) -> Self {
            // Same retained compressor and ownership as layer_encode.
            Self(unsafe { layer_prepare(g.w as _, g.h as _) })
        }
        #[cfg(target_vendor = "apple")]
        pub fn picture(&self) -> *mut c_void {
            if self.0.is_null() {
                return std::ptr::null_mut();
            }
            unsafe { layer_picture(self.0) }
        }
        fn decode_into(&mut self, g: Grid, data: &[u8], out: *mut u8) -> Result<()> {
            // A null destination selects a retained IOSurface in the VT shim.
            let mut no_hevc = false;
            let ok = unsafe {
                layer_decode_checked(
                    &mut self.0,
                    g.w as _,
                    g.h as _,
                    data.as_ptr(),
                    data.len(),
                    out,
                    &mut no_hevc,
                )
            };
            ok.then_some(()).ok_or(if no_hevc { crate::api::NO_HEVC } else { -4 })
        }
        #[cfg(target_vendor = "apple")]
        pub fn decode_surface(&mut self, g: Grid, data: &[u8]) -> Result<()> {
            self.decode_into(g, data, std::ptr::null_mut())
        }
        /// Decodes a picture and leaves it on the graphics chip.
        pub fn decode_kept(&mut self, g: Grid, data: &[u8]) -> Result<Picture> {
            self.decode_surface(g, data)?;
            let picture = self.picture();
            if picture.is_null() { Err(-4) } else { Ok(Picture(picture)) }
        }
        pub fn decode(&mut self, g: Grid, data: &[u8]) -> Result<Vec<u8>> {
            let mut out = vec![0; g.w * g.h * 4];
            self.decode_into(g, data, out.as_mut_ptr())?;
            Ok(out)
        }
    }
}
#[cfg(not(target_vendor = "apple"))]
mod hardware {
    use super::*;
    #[derive(Default)]
    pub struct Session(pub Option<Box<dyn super::VideoDecoder>>);
    impl Session {
        pub fn decode(&mut self, g: Grid, data: &[u8]) -> Result<Vec<u8>> {
            let mut bgra = vec![0; g.w * g.h * 4];
            self.0
                .as_mut()
                .ok_or(-4)?
                .decode(g.w, g.h, data, &mut bgra)
                .then_some(bgra)
                .ok_or(-4)
        }
    }
}
pub use hardware::Session;
#[cfg(target_vendor = "apple")]
pub use hardware::Picture;

/// An NV12 picture of even size, BT.709 in video range.
#[cfg(any(target_vendor = "apple", test))]
struct Planes<'a> {
    size: Grid,
    light: (&'a [u8], usize),
    colour: (&'a [u8], usize),
    /// A colour sample is in the middle of its four pixels, not at the first.
    middle: (bool, bool),
}
#[cfg(any(target_vendor = "apple", test))]
impl Planes<'_> {
    fn bgra(&self, (x, y, w, h): (usize, usize, usize, usize)) -> Vec<u8> {
        // Between which two colour samples a pixel is, and how many quarters
        // of the way to the second.
        let between = |at: usize, middle: bool, n: usize| {
            let quarters = (2 * at).saturating_sub(usize::from(middle));
            (quarters / 4, (quarters / 4 + 1).min(n - 1), (quarters % 4) as i32)
        };
        let across: Vec<_> =
            (x..x + w).map(|x| between(x, self.middle.0, self.size.w / 2)).collect();
        let mut out = Vec::with_capacity(w * h * 4);
        for y in y..y + h {
            let light = &self.light.0[y * self.light.1 + x..][..w];
            let (a, b, v) = between(y, self.middle.1, self.size.h / 2);
            let row = |i: usize| &self.colour.0[i * self.colour.1..][..self.size.w];
            let (a, b) = (row(a), row(b));
            for (&light, &(l, r, u)) in light.iter().zip(&across) {
                // Sixteenths of a sample.
                let mix = |k: usize| {
                    let line = |p: &[u8]| {
                        i32::from(p[2 * l + k]) * (4 - u) + i32::from(p[2 * r + k]) * u
                    };
                    line(a) * (4 - v) + line(b) * v - 128 * 16
                };
                let (light, cb, cr) = ((i32::from(light) - 16) * 76309 * 16 + (1 << 19), mix(0), mix(1));
                let byte = |v: i32| (v >> 20).clamp(0, 255) as u8;
                out.extend([
                    byte(light + 138438 * cb),
                    byte(light - 13975 * cb - 34925 * cr),
                    byte(light + 117489 * cr),
                    255,
                ]);
            }
        }
        out
    }
}

#[cfg(not(target_vendor = "apple"))]
pub trait VideoDecoder {
    fn av1(&self) -> bool;
    // A surface decoder owns a persistent, full-resolution GPU movie plane.
    // Only selected 64px tiles may replace previous video. Exact patches
    // within those tiles are applied before committing the replacement.
    fn gpu(&self) -> bool {
        false
    }
    fn movie(&mut self, _frame: Movie<'_>) -> bool {
        false
    }
    /// `movie` returns before the picture is decoded. Its patches may come after it,
    /// with `text`.
    fn later(&self) -> bool {
        false
    }
    fn text(&mut self, _patches: &[crate::region::Patch]) -> bool {
        false
    }
    fn decode(&mut self, w: usize, h: usize, unit: &[u8], bgra: &mut [u8]) -> bool;
}
#[cfg(not(target_vendor = "apple"))]
pub struct Movie<'a> {
    pub canvas: [usize; 2],
    pub coded: [usize; 2],
    pub destination: [usize; 4],
    pub selected: &'a [u8],
    pub unit: &'a [u8],
    pub patches: &'a [crate::region::Patch],
}
impl Session {
    pub fn region_decode(&mut self, g: Grid, data: &[u8], av1: bool) -> Result<Vec<u8>> {
        if av1 && !matches!(data.first(), Some(0 | 3)) {
            return Err(-1);
        }
        self.decode(g, data)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VideoSettings {
    pub frame_limit: usize,
    pub max_qp: usize,
    pub refresh: bool,
    pub pts: u64,
    pub hz: usize,
    pub bps: usize,
    pub reset: bool,
    pub generation: u32,
    pub acked: u32,
    pub min_qp: usize,
    pub vbv_bits: usize,
    /// 2: two encoders share the picture, side by side (3: one above the
    /// other). The unit then starts with a 4 and how many pixels at the cut
    /// both of them code (u16, top bit set if side by side), and the length of
    /// the first part (u32). Two whole units follow.
    pub parts: usize,
    /// Two parts will be wanted soon, at this many bits a second. Otherwise 0.
    pub two_bps: usize,
    /// The picture moves and the link has room to spare: the encoder may
    /// spend a little more data to finish sooner.
    pub quick: bool,
    /// Code H.264 instead of HEVC. Only a Mac's encoder is asked to.
    pub h264: bool,
}

// Frozen mean call times from 359 inter frames per size, rounded up to
// the existing 12 ns encode / 6 ns decode cost units.
pub fn charge(g: Grid, encode: bool) -> u64 {
    let (e, d) = if g.h <= 720 {
        (6_729_452u64, 2_391_845u64)
    } else {
        (7_395_375, 2_299_618)
    };
    if encode {
        e.div_ceil(12)
    } else {
        d.div_ceil(6)
    }
}

/// An encoder that fails for this long without a picture ends the session,
/// and the viewer dials again.
const FAILING: u64 = 1000 * crate::MS;

/// Synchronous full-frame encoding. Use the borrowed BGRA capture or the
/// platform's matching GPU surface. Return a framed unit and average QP.
pub trait SurfaceEncoder {
    // Only opt in if the full capture can be transferred to a smaller
    // coded size. External surface callbacks negotiate a fixed size.
    fn supports_scaling(&self) -> bool {
        false
    }

    /// Once two parts were asked for: the bytes that a key picture from both
    /// encoders takes. 0 while that isn't known.
    fn first_of_two(&self) -> u64 {
        0
    }

    /// A unit and its quantizer. An empty unit is a skipped picture, and a
    /// quantizer of 1 then asks for a key picture next.
    fn encode(
        &mut self,
        width: usize,
        height: usize,
        av1: bool,
        settings: VideoSettings,
        pixels: &[u8],
        stride: usize,
    ) -> Result<(Vec<u8>, u8)>;
}
/// Apple's encoder refuses a picture when the last ones took more than their
/// share. Half of them can go missing for good then: each one that's coded takes
/// twice its share, so that the next has no room. For a while after that shows
/// this sets the quality step, so that all of them fit, and the encoder is told
/// a higher rate, so that it has no reason to refuse any. A single refusal, as
/// after a new scene, costs one picture, and coarser ones would cost more.
#[derive(Default)]
struct Refused {
    /// Four for each refusal lately, one less for each picture that came.
    often: u8,
    /// The finest step allowed.
    least: u8,
    /// Until then. After that the encoder's own rate control decides again.
    until: u64,
    /// How long it lasts. Twice as long each time it comes back soon.
    wait: u64,
    /// The rate it's told, in halves of the real one.
    halves: usize,
}
impl Refused {
    fn credit(&self, t: u64) -> usize {
        if t < self.until { self.halves } else { 2 }
    }
    fn least(&self, t: u64) -> usize {
        if t < self.until { self.least.into() } else { 0 }
    }
    /// The encoder refused a picture. `used`: what the last one took, in bits a second.
    fn again(&mut self, t: u64, qp: u8, scale: u8, used: usize, bps: usize) {
        self.often = (self.often + 4).min(16);
        let on = t < self.until;
        if !on && self.often < 10 {
            return;
        }
        let most = 51 * scale;
        // Already as coarse as it gets. Fewer pictures go then, but at even
        // distances, because the sender takes the next one when it can.
        self.halves = if on && self.least == most { (self.halves * 2).min(16) } else { 3 };
        // Six steps halve a picture.
        let more = (6. * (used as f32 / bps.max(1) as f32).max(1.).log2()).ceil().max(1.) as u8;
        self.least = qp.max(self.least(t) as u8).saturating_add(more.min(51) * scale).min(most);
        let soon = t < self.until + self.wait;
        self.wait = if soon { (self.wait * 2).min(2_000_000_000) } else { 500_000_000 };
        self.until = t + self.wait;
    }
    /// `saving`: the lead over the user's limit has to come back. What the
    /// encoder is told doesn't do that now, so the quality step must.
    fn coded(&mut self, t: u64, qp: u8, scale: u8, used: usize, bps: usize, saving: bool) {
        self.often = self.often.saturating_sub(1);
        if t >= self.until {
            return;
        }
        let (bps, most) = if saving { (bps * 7 / 8, 10) } else { (bps, 11) };
        if used * 10 > bps * most {
            self.least = self.least.max(qp).saturating_add(scale).min(51 * scale);
        } else if used * 5 < bps * 4 {
            // Half of the way: the next picture may be larger again.
            let finer = (3. * (bps as f32 / used.max(1) as f32).log2()).clamp(1., 51.) as u8;
            self.least = self.least.saturating_sub(finer * scale);
        }
    }
}

/// Something small that moves between a game's pictures. The encoder shares its rate out
/// over the game's own (`came`), so what it makes of the others comes on top, and what it
/// saves with them it gives to the next one.
#[derive(Default)]
struct Between {
    since: u64,
    /// In this second: bytes made and bytes meant, pictures of the game and small ones.
    made: usize,
    meant: usize,
    large: usize,
    small: usize,
    /// So many eighths less than the limit is what the encoder is told.
    less: usize,
}
impl Between {
    fn coded(&mut self, t: u64, small: bool, made: usize, share: usize) {
        if t > self.since + 2_000_000_000 {
            *self = Self { since: t, ..Self::default() };
        }
        self.made += made;
        if small {
            self.small += 1;
        } else {
            self.large += 1;
            self.meant += share;
        }
        if t < self.since + 1_000_000_000 {
            return;
        }
        // By itself an encoder that makes a little more says nothing about this.
        let over = if self.small * 20 > self.large && self.made > self.meant { 8. - 8. * self.meant as f32 / self.made as f32 } else { 0. };
        if (over - self.less as f32).abs() > 0.7 {
            self.less = (over.round() as usize).min(4);
        }
        *self = Self { since: t, less: self.less, ..Self::default() };
    }
}

#[derive(Default)]
pub struct Layer {
    pub surface: Option<Box<dyn SurfaceEncoder>>,
    /// Time of the last encode, for the frame log: in the hardware
    /// encoder call, waiting after that for the text (finding the letters,
    /// then protect_text, which both run beside it), and converting
    /// before the encoder where the engine does it. 0 when not measured.
    pub encoder_ns: u64,
    pub text_ns: u64,
    /// All of the look for text and letters, beside the encoder. `text_ns` is only
    /// what it took longer than the encoder.
    pub search_ns: u64,
    /// The rate the encoder was told for the last picture, in bits a second.
    pub told: u64,
    /// The words found while the last picture was coded. None if that failed.
    pub found: Option<crate::glyph::Update>,
    /// A failure in the text step has been logged.
    text_failed: bool,
    pub convert_ns: u64,
    pub qp: u8,
    /// The highest qp the last encode was allowed, for the frame log.
    pub max_qp: u8,
    pub generation: u32,
    pub acked: u32,
    pub swap: bool,
    /// The answer to a click left its text out.
    owes_text: bool,
    pub regions: bool,
    /// The viewer can put a picture together from two parts.
    pub two_parts: bool,
    split: bool,
    /// The quality before two encoders took over in motion, and for how many
    /// pictures more to keep near it.
    before_two: (u8, u8),
    /// The encoders for two parts were asked for.
    ready: bool,
    /// The next picture is for nobody to see: a good one to change to two parts.
    pub quiet: bool,
    /// Motion without a pause, waiting for two parts: its first and latest picture.
    crowded: Option<(u64, u64)>,
    /// When this layer coded its first picture.
    began: u64,
    /// It took over from one of another size, so it isn't a session's beginning.
    /// Each size of a window being dragged would cost two key pictures at once.
    pub reshaped: bool,
    /// Two encoders were in use, and one took over again.
    went_back: bool,
    pub av1: bool,
    pub h264: bool,
    pub active: Vec<bool>,
    // Quantizer of the picture each active tile is shown from: 0 where
    // text was sent exactly beside it, 255 from a reduced picture. A tile
    // above SHARP_QP is owed a better picture until it is shown one.
    pub shown: Vec<u8>,
    // Text sent exactly with the latest picture.
    exact: Vec<Rect>,
    pub kept: crate::region::Kept,
    /// The finest quality for the video under exact text that moves, where the
    /// link has no room for both.
    under: Option<usize>,
    /// The latest picture left no room for its text.
    tight: bool,
    /// Most of the screen moves.
    most: bool,
    /// The user set a limit on the data. Then all of it may be used.
    pub limited: bool,
    look: Look,
    crew: crate::crew::Crew,
    /// One thread, for the text beside the encoder.
    aside: crate::crew::Crew,
    // When to code an unchanged screen again for the tiles still owed.
    pub still_at: u64,
    // How long the link takes to carry the last repeat of a still screen.
    pub still_wire: u64,
    // The last frame repeated an unchanged screen.
    pub still: bool,
    // The last picture was such a repeat.
    repeated: bool,
    wait: u64,
    pub changed: Vec<bool>,
    pub hz: usize,
    pub reset: bool,
    pub bytes: usize,
    refused: Refused,
    pub attempted: bool,
    pub target_bps: usize,
    pub dimensions: (usize, usize),
    anchored: bool,
    pub streak: u8,
    pub rejections: u8,
    /// When the encoder began to fail without a picture in between.
    failing: Option<u64>,
    pub next_pts: u64,
    interval: u64,
    /// The usual gap between two changes of the screen, in ns, and so many
    /// come a second, give or take a tenth.
    gap: u64,
    coming: usize,
    /// How far pictures are ahead of the user's limit, in percent of the most.
    pub lead: usize,
    /// The most bytes a picture that a slow viewer decodes in time, 0 for any.
    pub bearable: usize,
    /// What may go beside a picture ahead of that limit.
    pub credit: usize,
    /// Told a little less than the limit until enough of the lead is back.
    saving: bool,
    between: Between,
    shift: u8,
    adaptation: Adaptation,
    need_bps: usize,
    /// The link has far more room than the picture needs.
    roomy: bool,
    pub(crate) last_area: usize,
    /// The last four pictures of something that moves in which each tile was.
    moved: Vec<[u64; 4]>,
    /// What the last picture of a capture took, in bytes.
    spent: usize,
    /// The last picture of most of the screen: when, its tiles, bytes and quality.
    large: Option<(u64, usize, usize, u8)>,
    /// How long it has been since then, as far as only something small moved.
    waited: u64,
    text_reference: bool,
    pub recovering: bool,
    pub admission: Option<usize>,
    pub text_burst: bool,
    /// The viewer already has most of this picture's pixels exactly.
    pub text_known: bool,
}

#[derive(Default)]
struct Adaptation {
    last: u64,
    constrained: Option<u64>,
    shortage: Option<u64>,
    recovery: Option<u64>,
    reduced: bool,
}

impl Adaptation {
    fn update(&mut self, pts: u64, motion: bool, rate: u64, hz: usize) -> (u8, usize) {
        use crate::MS;
        if !motion || pts.saturating_sub(self.last) > 500 * MS {
            *self = Self::default();
        }
        self.last = pts;
        if !motion {
            return (0, hz);
        }
        // Prices are post-overhead payload bytes/s. First let QP absorb
        // pressure, then shed cadence. Even 400 kbps stays native.
        let mut cadence = hz;
        if rate < hz as u64 * 2048 {
            if pts - *self.constrained.get_or_insert(pts) >= 500 * MS {
                cadence = hz.min(if rate < 60_000 { 15 } else { 24 });
            }
        } else {
            self.constrained = None;
        }
        if rate < 30_000 {
            if pts - *self.shortage.get_or_insert(pts) >= 9_000 * MS {
                self.reduced = true;
            }
        } else {
            self.shortage = None;
        }
        if rate >= 45_000 {
            if pts - *self.recovery.get_or_insert(pts) >= 3_000 * MS {
                self.reduced = false;
            }
        } else {
            self.recovery = None;
        }
        (u8::from(self.reduced), cadence)
    }
}

/// The bytes a second from which two encoders share a very large picture.
const TWO_FROM: u64 = 4_000_000;

pub fn selected(map: &[u8], i: usize) -> bool {
    map[i / 8] & (1 << (i % 8)) != 0
}

// Subsample a colour histogram. Text and window chrome typically have
// repeated flat backgrounds even with antialiased glyphs.
fn texture(g: Grid, p: &[u8], i: usize) -> (usize, usize, usize, usize) {
    let mut edges = 0;
    let mut coarse = [0u64; 64];
    let (x, y, w, h) = g.rect(i);
    let mut bins = [0u16; 1024];
    let (mut distinct, mut peak) = (0, 0);
    for row in (y..y + h).step_by(4) {
        for col in (x..x + w).step_by(4) {
            let off = (row * g.w + col) * 4;
            if col > x && p[off + 1].abs_diff(p[off - 15]) >= 32 {
                edges += 1;
            }
            let key = u32::from_le_bytes(p[off..off + 4].try_into().unwrap());
            let id = ((key & 240) >> 4 | (key >> 8) & 240 | (key >> 12) & 3840) as usize;
            coarse[id / 64] |= 1 << (id % 64);
            let slot = &mut bins[(key.wrapping_mul(0x9e3779b1) >> 22) as usize];
            distinct += usize::from(*slot == 0);
            *slot += 1;
            peak = peak.max(*slot as usize);
        }
    }
    (
        distinct,
        coarse.iter().map(|n| n.count_ones() as usize).sum(),
        edges * 100 / (w.div_ceil(4) * h.div_ceil(4)),
        peak * 100 / (w.div_ceil(4) * h.div_ceil(4)),
    )
}

// In dithered ramps most tiles span only a few coarse colours but
// lack a dominant value. Test the whole surface, not a single flat
// patch in a photograph.
pub(crate) fn gradient(g: Grid, p: &[u8]) -> bool {
    (0..g.len())
        .filter(|&i| {
            let (colors, coarse, _, peak) = texture(g, p, i);
            colors > 4 && coarse <= 8 && peak < 35
        })
        .count()
        * 3
        > g.len() * 2
}

// A gradient may have very few coarse colours, but lacks a dominant
// background. Require repeated strokes for mixed text and wallpaper.
pub(crate) fn ui(g: Grid, p: &[u8], i: usize) -> bool {
    let (colors, _, edges, peak) = texture(g, p, i);
    if colors <= 4
        || peak >= 60
        || (peak >= 16 && edges >= 2)
        || (peak >= 10 && colors < 95 && strokes(g, p, i))
    {
        return true;
    }
    // Text in decoded media has ringing. Look for a run of glyphs on
    // a common baseline and include the adjacent descending row.
    let line = |j| {
        let (x, y, w, h) = g.rect(j);
        let mut bins = [0u16; 512];
        for row in (y..y + h).step_by(4) {
            for col in (x..x + w).step_by(4) {
                let px = &p[(row * g.w + col) * 4..];
                bins[(px[0] >> 5) as usize
                    + 8 * (px[1] >> 5) as usize
                    + 64 * (px[2] >> 5) as usize] += 1;
            }
        }
        bins.into_iter().max().unwrap() >= 55 && transitions(g, p, j, 80) >= 2
    };
    let cols = g.w.div_ceil(SIDE);
    [Some(i), i.checked_sub(cols)]
        .into_iter()
        .flatten()
        .any(|j| line(j) && ((j % cols > 0 && line(j - 1)) || (j % cols + 1 < cols && line(j + 1))))
}

/// Whether a tile holds nothing but a photo. On a photo's edge one side of the tile
/// is page, mostly of one colour, and may hold a part of a line of text.
pub(crate) fn photo(g: Grid, p: &[u8], i: usize) -> bool {
    const BAND: usize = 8;
    if ui(g, p, i) {
        return false;
    }
    let (x, y, w, h) = g.rect(i);
    let (across, down) = (w.min(BAND), h.min(BAND));
    let sides = [(x, y, w, down), (x, y + h - down, w, down), (x, y, across, h), (x + w - across, y, across, h)];
    !sides.into_iter().any(|(x, y, w, h)| {
        let mut bins = [0u16; 256];
        for row in (y..y + h).step_by(2) {
            for col in (x..x + w).step_by(2) {
                let k = 4 * (row * g.w + col);
                let key = u32::from_le_bytes(p[k..k + 4].try_into().unwrap());
                bins[(key.wrapping_mul(0x9e3779b1) >> 24) as usize] += 1;
            }
        }
        2 * *bins.iter().max().unwrap() as usize >= w.div_ceil(2) * h.div_ceil(2)
    })
}

/// A quiet UI tile is worth sending exact only if it has hard edges or is a
/// single colour. Exact smooth gradients beside lossy neighbours show seams.
pub(crate) fn exact_worthy(g: Grid, p: &[u8], i: usize) -> bool {
    if !ui(g, p, i) {
        return false;
    }
    let (x, y, w, h) = g.rect(i);
    let mut solid = true;
    // A quantized dark gradient can have a dominant bin even at 90%.
    // Test actual adjacent RGB steps, including vertical and chroma edges.
    for row in y..y + h {
        for col in x..x + w {
            let k = 4 * (row * g.w + col);
            for c in k..k + 3 {
                let dx = if col > x { p[c].abs_diff(p[c - 4]) } else { 0 };
                let dy = if row > y {
                    p[c].abs_diff(p[c - 4 * g.w])
                } else {
                    0
                };
                if dx.max(dy) >= 12 {
                    return true;
                }
                solid &= dx.max(dy) == 0;
            }
        }
    }
    solid
}

pub(crate) fn estimate(g: Grid, p: &[u8], i: usize) -> usize {
    let (colors, _, edges, peak) = texture(g, p, i);
    if colors <= 1 {
        12
    } else if peak >= 50 {
        96 + edges * 32
    } else {
        colors * 40
    }
}

pub(crate) fn strokes(g: Grid, p: &[u8], i: usize) -> bool {
    transitions(g, p, i, 32) > 0
}

fn transitions(g: Grid, p: &[u8], i: usize, threshold: u8) -> usize {
    let (x, y, w, h) = g.rect(i);
    (y..y + h)
        .step_by(2)
        .filter(|&j| {
            let row = &p[4 * (j * g.w + x)..][..4 * w];
            row.windows(9)
                .skip(1)
                .step_by(8)
                .filter(|v| v[0].abs_diff(v[8]) >= threshold)
                .take(4)
                .count()
                == 4
        })
        .take(2)
        .count()
}

fn even(g: Grid) -> Grid {
    Grid {
        w: g.w & !1,
        h: g.h & !1,
    }
}
pub fn scaled(g: Grid, shift: u8) -> Grid {
    // Do not quarter an already small image on a marginal link.
    let divisor = if g.h < 640 {
        match shift {
            1 => 3,
            2 => 2,
            _ => 1,
        }
    } else {
        1 << shift
    };
    let numerator = if shift == 1 && g.h < 640 { 2 } else { 1 };
    even(Grid {
        w: g.w * numerator / divisor,
        h: g.h * numerator / divisor,
    })
}

// Legacy receive geometry only. Older viewers expect this layout even
// when they could otherwise decode a full-size picture.
pub fn legacy_padded(g: Grid) -> bool {
    reduce(g) || g.w * g.h > 1920 * 1080
}
pub fn half(g: Grid) -> Grid {
    Grid {
        w: g.w.div_ceil(4) * 2,
        h: g.h.div_ceil(4) * 2,
    }
}
pub fn reduce(g: Grid) -> bool {
    (g.w | g.h) & 1 != 0
}

fn expand(size: Grid, src: &[u8], g: Grid) -> Vec<u8> {
    // Bilinear sampling at pixel centres before compositing exact tiles.
    let weights = |from: usize, to: usize| {
        (0..to)
            .map(|x| {
                let pos = ((2 * x + 1) * from * 128 / to).saturating_sub(128);
                (pos / 256, (pos / 256 + 1).min(from - 1), (pos % 256) as u32)
            })
            .collect::<Vec<_>>()
    };
    let cols = weights(size.w, g.w);
    // Each reduced row contributes to several output rows. Filter it
    // horizontally once and keep full precision until the vertical pass.
    let mut filtered = vec![0u16; size.h * g.w * 4];
    for (row, input) in filtered
        .chunks_exact_mut(g.w * 4)
        .zip(src.chunks_exact(size.w * 4))
    {
        for (dst, &(l, r, u)) in row.as_chunks_mut::<4>().0.iter_mut().zip(&cols) {
            for (k, channel) in dst.iter_mut().enumerate() {
                *channel = (u32::from(input[l * 4 + k]) * (256 - u)
                    + u32::from(input[r * 4 + k]) * u) as u16;
            }
        }
    }
    let mut out = vec![0; g.w * g.h * 4];
    for (row, (a, b, v)) in out.chunks_exact_mut(4 * g.w).zip(weights(size.h, g.h)) {
        let top = &filtered[a * g.w * 4..][..row.len()];
        let bottom = &filtered[b * g.w * 4..][..row.len()];
        for ((dst, &x), &y) in row.iter_mut().zip(top).zip(bottom) {
            *dst = ((u32::from(x) * (256 - v) + u32::from(y) * v + 32768) >> 16) as u8;
        }
    }
    out
}

pub fn decode(codec: &mut Session, g: Grid, data: &[u8]) -> Result<Vec<u8>> {
    let shift = data.first().ok_or(-1)? >> 6;
    if shift > 2 {
        return Err(-1);
    }
    let size = scaled(g, shift);
    if size.w == 0 || size.h == 0 {
        return Err(-1);
    }
    if shift != 0 {
        // A reduced picture never comes in two parts.
        if data[0] & 15 == 4 {
            return Err(-1);
        }
        let mut unit = data.to_vec();
        let av1 = unit[0] & crate::region::AV1 != 0;
        unit[0] &= 63 ^ crate::region::AV1;
        return Ok(expand(size, &codec.region_decode(size, &unit, av1)?, g));
    }
    let mut pixels = codec.decode(size, data)?;
    if size.w != g.w || size.h != g.h {
        pixels.resize(g.w * g.h * 4, 0);
        for y in (0..size.h).rev() {
            pixels.copy_within(y * size.w * 4..(y + 1) * size.w * 4, y * g.w * 4);
        }
    }
    Ok(pixels)
}
impl Layer {
    pub fn prepare(&mut self, _g: Grid) {
        #[cfg(target_os = "macos")]
        {
            self.surface = Some(Box::new(Session::prepared(even(_g))));
        }
    }

    pub fn picture_hz(&self) -> usize {
        if self.hz == 0 { 30 } else { self.hz }
    }

    /// The screen changed again after `gap` ns. That is the source's own pace:
    /// pictures left out for a slow link must not make the others larger.
    /// `now`: when, with `tiles` changed.
    pub fn came(&mut self, gap: u64, tiles: usize, now: u64) {
        // Nor must something small that moves beside a film: it takes next to
        // nothing, and the film's pictures would get half of the room each.
        if self.beside(tiles, now) {
            self.waited += gap;
            return;
        }
        let gap = gap + std::mem::take(&mut self.waited);
        // A pause says nothing about it.
        if (1..100_000_000).contains(&gap) {
            self.gap = if self.gap == 0 { gap } else { (self.gap * 7 + gap) / 8 };
            let now = (1_000_000_000 / self.gap) as usize;
            // A new number costs the encoder its state, so small moves wait.
            if now * 10 < self.coming * 9 || now * 10 > self.coming * 11 {
                self.coming = now;
            }
        }
    }
    /// Whether so few tiles change between two pictures of most of the screen.
    fn beside(&self, tiles: usize, now: u64) -> bool {
        self.large.is_some_and(|(at, area, ..)| tiles * 4 <= area && now < at + 200_000_000)
    }
    /// How many moving pictures a second really come. `hz` is what the screen
    /// could show: a film or a busy game misses refreshes, 46 of 60, and an
    /// encoder that shares out the rate over 60 leaves a quarter of it unused.
    /// Never far below `hz`: a burst of them must still fit.
    fn pace(&self, hz: usize) -> usize {
        if self.coming == 0 { hz } else { self.coming.clamp(hz.div_ceil(2), hz) }
    }

    // The sender keeps one replaceable capture until the sampling slot.
    // It opens half a period early, as capture times jitter.
    pub fn slot(&self) -> u64 {
        self.next_pts.saturating_sub(self.interval / 2)
    }
    pub fn due(&self, pts: u64) -> bool {
        self.reset || pts >= self.slot()
    }

    /// Two encoders are made, and wait for a quiet moment.
    pub fn wants_two(&self, rate: u64) -> bool {
        self.ready && !self.split && self.two_parts && rate >= TWO_FROM
    }

    /// Still tiles shown below the target.
    pub fn owed(&self) -> impl Iterator<Item = usize> {
        let target = self.scale() * SHARP_QP;
        let tiles = self.active.iter().zip(&self.changed).zip(&self.shown);
        tiles
            .enumerate()
            .filter(move |&(_, ((&active, &changed), &qp))| {
                active && !changed && usize::from(qp) > target
            })
            .map(|(i, _)| i)
    }

    /// How many times finer than QP 41 a tile is shown, in steps of six,
    /// each of which halves the error. At most three.
    pub fn fineness(&self, i: usize) -> usize {
        46usize
            .saturating_sub(usize::from(self.shown[i]) / self.scale())
            .div_euclid(6)
            .min(3)
    }

    /// Shown from a picture so fine that a photo looks like the source.
    pub fn fine(&self, i: usize) -> bool {
        self.shown[i] <= if self.av1 { 17 * 4 } else { 22 }
    }

    /// A tile looks no finer than the motion beside it, within a step of six.
    pub fn behind(&self, i: usize) -> bool {
        usize::from(self.shown[i]) + 6 * self.scale() > usize::from(self.qp)
    }

    /// The last repeat of an unchanged screen gained nothing.
    pub fn stalled(&self) -> bool {
        self.wait > self.interval
    }

    fn scale(&self) -> usize {
        if self.av1 { 4 } else { 1 }
    }

    fn quality(&self, g: Grid, i: usize) -> u8 {
        let (x, y, w, h) = g.rect(i);
        if self.shift > 0 {
            255
        } else if self.exact.iter().any(|r| r.contains(Rect { x, y, w, h })) {
            0
        } else if self.av1 && !self.still {
            // AV1's 8 is only as fine as 17 in HEVC: a film goes there, and where it stops
            // it's still owed the exact text and icons.
            self.qp.max(OWED)
        } else {
            self.qp
        }
    }

    /// Every picture codes the whole display, but the viewer replaces only
    /// the tiles in its map. Add the owed ones it now holds in better
    /// quality than the picture they are shown from. This costs no bytes.
    pub fn reveal(&mut self, g: Grid, map: &mut [u8]) {
        for i in self.owed().collect::<Vec<_>>() {
            let quality = self.quality(g, i);
            // What AV1 last moved is as fine as a repeat, or finer: that one only settles it.
            if self.av1 && self.shown[i] == OWED && quality > 0 {
                self.shown[i] = self.shown[i].min(quality);
            } else if quality < self.shown[i] {
                map[i / 8] |= 1 << (i % 8);
                self.shown[i] = quality;
            }
        }
    }

    /// Code the capture. An empty map repeats an unchanged screen for the
    /// tiles still owed. It teaches the rate and cadence nothing.
    #[cfg(test)]
    pub fn encode(&mut self, g: Grid, p: &[u8], pts: u64, rate: u64, map: &[u8]) -> Result<Vec<u8>> {
        self.encode_beside(g, p, pts, rate, map, None, None)
    }

    /// `canvas` has what the viewer holds exactly, up to a generation it confirmed.
    /// `find` runs while the encoder works, and leaves its words in `found`.
    pub fn encode_beside(
        &mut self,
        g: Grid,
        p: &[u8],
        pts: u64,
        rate: u64,
        map: &[u8],
        canvas: Option<(&Canvas, u32)>,
        find: Option<&crate::glyph::Find>,
    ) -> Result<Vec<u8>> {
        self.found = None;
        let count = (0..g.len()).filter(|&i| selected(map, i)).count();
        let still = count == 0;
        let first = self.dimensions == (0, 0);
        let active = !first
            && !still
            && (!self.swap || self.streak >= 2)
            && (count * 4 >= g.len() || self.streak >= 2)
            && (rate < (self.picture_hz() as u64 * 2048).max(45_000) || self.shift > 0);
        let motion = active
            && !(0..g.len())
                .filter(|&i| selected(map, i))
                .step_by(8)
                .any(|i| ui(g, p, i));
        // UI overlays must prevent downscaling, but do not make each
        // picture cheaper. Keep the cadence clock running through them.
        let (shift, hz) = self.adaptation.update(pts, active, rate, self.picture_hz());
        let coming = self.pace(hz);
        if !motion {
            self.adaptation.shortage = None;
            self.adaptation.reduced = false;
        }
        // TEXT2 can also see a surface that refuses every native encode.
        // Keep its emergency retry separate from bandwidth adaptation.
        let refused = self.rejections >= 15
            && self.streak >= 2
            && !(0..g.len())
                .step_by(8)
                .any(|i| ui(g, p, i) && strokes(g, p, i));
        // Apple's H.264 encoder codes 3840x2160 and refuses 4096x2304. A larger
        // screen moves at half its size, and what stands still is exact.
        let large = self.h264 && (g.w * g.h > 3840 * 2160 || g.w.max(g.h) > 3840);
        self.shift = if (refused || large || (motion && shift != 0))
            && !self.av1
            && !reduce(g)
            && g.h >= 640
            && self.surface.as_ref().is_some_and(|s| s.supports_scaling())
        {
            1
        } else {
            0
        };
        let size = scaled(g, self.shift);
        // One encoder is too slow for motion on a very large picture, however
        // much of it moves. Changing over takes a key picture. Both encoders have
        // coded one that nobody sees, so its size is known: change in motion if
        // the link carries it within two pictures. A page of small text takes
        // 1.2 MB, a pause of 0.1 s. That waits for a quiet moment, for a key
        // picture that is due anyway, or for up to ten seconds of motion. Each has half
        // the rate: with 6 Mb/s for a film in its half, one skipped every fourth
        // picture. Such a skip needs a key picture too, so that is when to go
        // back on a short link. Not before, as the measured rate can dip for a
        // moment.
        let quiet = std::mem::take(&mut self.quiet);
        let able = self.two_parts
            && !self.av1
            && self.shift == 0
            && size.w * size.h > 3_500_000
            && if self.split { rate >= 3_000_000 || !self.reset } else { rate >= TWO_FROM };
        if first {
            self.began = pts;
        }
        if !able || first {
            self.crowded = None;
        } else if count * 16 >= g.len() {
            let from = match self.crowded {
                Some((from, last)) if pts.saturating_sub(last) < 250 * crate::MS => from,
                _ => pts,
            };
            self.crowded = Some((from, pts));
        }
        let key = match &self.surface {
            Some(s) if self.ready && !self.split => s.first_of_two(),
            _ => 0,
        };
        let light = key > 0 && key * 1000 <= rate * 35;
        // Half a second for a pause of 35 ms, four times as long for twice the
        // pause, at most ten seconds. With a fixed step, a film whose key picture
        // was just over it stayed at 38 pictures a second.
        let pause = if key > 0 { (key * 1000 / rate.max(1)).clamp(35, 1000) } else { 1000 };
        // A session that went back to one waits the ten seconds: a link around the
        // limit must not pay for it over and over.
        // In its first second a session's picture is still getting sharp, which
        // hides the change. A game must not begin with half a second at 80 a second.
        let early = !self.reshaped && pts.saturating_sub(self.began) < 1000 * crate::MS;
        let wait = if self.went_back {
            10_000
        } else if pause <= 70 && early {
            0
        } else {
            500 * pause * pause / (35 * 35)
        };
        let patience = wait.min(10_000) * crate::MS;
        // They are made at the first large change, and used later.
        let split = able
            && (self.split
                || self.ready
                    && (quiet
                        || !still
                            && (self.reset && key > 0
                                || (self.crowded).is_some_and(|(from, last)| last - from >= patience))));
        if quiet && !split {
            return Ok(Vec::new());
        }
        self.ready = able && (self.ready || self.crowded.is_some());
        let changed = std::mem::replace(&mut self.split, split) != split;
        self.went_back |= changed && !split;
        let resized = !first && (changed || self.dimensions != (size.w, size.h));
        // New encoders come back to a film's quality in steps, which shows as a
        // soft moment. Where the link has room, stay near it from the start.
        self.before_two.1 = self.before_two.1.saturating_sub(1);
        if changed {
            self.before_two = (self.qp, if split && light && !quiet && !still { 5 } else { 0 });
        }
        // The hidden picture was coded at 32: as fine as one picture's time carries.
        let begin = if self.before_two.1 == 5 {
            let more = 6. * ((rate as f32 * 0.017) / key as f32).log2();
            (32. - more).clamp(f32::from(self.before_two.0.clamp(17, 32)), 32.) as usize
        } else {
            32
        };
        // Encoders reset rate control when the target changes (NVENC
        // reconfigures, VT re-arms its data-rate limits), so hold the coded
        // rate until the link estimate moves by more than a fifth. Quality
        // flattens well below a LAN's capacity: never code above
        // 12 bits a pixel a second, 24-50 Mbps, just to fill the link.
        let cap = (size.w * size.h * 12).clamp(24_000_000, 50_000_000);
        // Enter at twice the cap and leave at one and a half, because a change
        // of the encoder's speed resets its rate control.
        self.roomy = rate as usize * 8 >= if self.roomy { cap * 3 / 2 } else { cap * 2 };
        // For inter pictures start with the fraction actually damaged.
        // Keep room for prediction overhead and raise demand on complex
        // pictures whose last measured QP missed the quality target.
        let ceiling = (rate as usize * 8).min(cap);
        let ceiling = if first && size.w * size.h > 1920 * 1080 && rate < 100_000 {
            ceiling.min(480_000)
        } else {
            ceiling
        };
        let ceiling = self
            .admission
            .map_or(ceiling, |bytes| ceiling.min(bytes * 16));
        // A new page may take the viewer longer, once.
        let ceiling = if self.bearable == 0 || first || still || self.swap || self.reset {
            ceiling
        } else {
            ceiling.min(self.bearable * 8 * coming)
        };
        let demand = if first || still || resized || self.swap || self.reset {
            cap
        } else {
            let area = cap * count / g.len();
            (area + (cap - area) / 8).max(self.need_bps)
        };
        let wanted = ceiling.min(demand);
        let held = self.target_bps;
        let bps = if held > 0 && !resized && wanted * 5 >= held * 4 && wanted * 4 <= held * 5 {
            held.min(ceiling)
        } else {
            wanted
        };
        // Six pictures of credit across codecs. The per-unit guard is
        // independent of the codec's credit after an idle or a reset.
        // A reference or the retry after a hardware refusal must fit
        // through the platform shim too. Give it the output buffer size.
        let reset = std::mem::take(&mut self.reset) || resized;
        let vbv_bits = (bps * 6).div_ceil(coming);
        // Something small that moves between two pictures of a film says nothing about
        // the next one of the film. Until 23 Dec 2026 each of those came 9 steps coarser:
        // a quarter of a film's pictures, with a small sign moving beside it.
        let (area, spent, quality) = match self.large {
            Some((at, area, spent, quality)) if count * 4 > self.last_area * 5 && count * 4 <= area * 5 && pts < at + 200_000_000 => (area, spent, quality),
            _ => (self.last_area, self.spent, self.qp),
        };
        // A local gesture revealing a whole page of high contrast type
        // needs a legible reference. Allow one larger intra/inter burst
        // when the whole surface replaces a small moving region.
        let page = self.admission.is_none()
            && !self.av1
            && ((self.recovering && bps < 3_000_000 && area * 3 < g.len())
                || (bps > 7_000_000 && (self.swap || area * 4 < 3 * g.len())))
            && !first
            && !reset;
        let page = page
            && count * 10 >= 9 * g.len()
            && (0..g.len())
                .step_by(8)
                .filter(|&i| ui(g, p, i) && strokes(g, p, i))
                .count()
                * 32
                > g.len();
        // Preserve the quality of that reference while the page scrolls.
        self.text_reference = page
            || self.text_reference
                && !reset
                && !self.swap
                && count * 4 >= g.len() * 3
                && count * 10 < g.len() * 9
                && bps > 7_000_000;
        // VT can hold a page at the requested QP within the unit cap.
        // On NVENC fixing both ends of the QP range defeats VBV on a
        // scene cut. Leave the cut under VBR control, then protect the
        // cheaper predicted scroll pictures once there is a reference.
        let fixed_page =
            page && cfg!(target_vendor = "apple") && (self.recovering || bps > 8_000_000);
        // An idle hardware VBV can otherwise overspend on an entire
        // page, refuse it, then starve the retry of useful detail.
        let constrained_page = page
            && !cfg!(target_vendor = "apple")
            && bps < 12_000_000
            && area * 2 < g.len()
            && self.rejections == 0
            && !self.recovering;
        let page_qp = if self.recovering && bps < 3_000_000 {
            42
        } else {
            32
        };
        let frame_limit = if !self.anchored || reset || self.rejections != 0 {
            size.w * size.h * 4 + 65536
        } else if page && bps > 7_000_000 {
            256_000
        } else {
            // Give a scene cut up to two VBV windows before paying
            // for a reset, still bounded by the same hard limit.
            let windows = if count * 4 > 3 * g.len() { 2 } else { 1 };
            // Rejecting a prediction forces a keyframe that costs several
            // times more, so it only pays when the picture itself cannot
            // arrive in time. Ship anything the link carries within a
            // quarter second; the codec's VBV repays the overshoot. The
            // admission limit below still covers measured slow delivery.
            (vbv_bits * windows / 8)
                .clamp(48_000, 256_000)
                .max(rate as usize / 4)
        };
        let frame_limit = if self.anchored && !reset && self.rejections == 0 {
            frame_limit.min(self.admission.unwrap_or(usize::MAX))
        } else {
            frame_limit
        };
        // While a small area moves, the still picture round it gets no pictures
        // of its own to sharpen, so these are coded finely. In AV1 below 10 Mb/s
        // scrolling code and a playing video lose more by it than others gain.
        let detail = !still
            && !first
            && !reset
            && self.admission.is_none()
            && self.rejections == 0
            && count * 2 < g.len()
            && rate >= if self.av1 { 1_200_000 } else { 80_000 };
        // The finest quality at which a picture like the last one takes four
        // fifths of its share of the rate: half left a game at 20 Mb/s 5 points
        // of 100 worse, and more brings its pictures later. Quality halves in
        // size about every six steps.
        // A game at 22 keeps the fine texture that it loses at 26, for 40% more
        // data. At 20 it takes 15 points more and gains little. Beside a small
        // moving area the still tiles come first, and all under exact text it's wasted.
        // Not one that moved four times in a second and stands still for a moment: a film in a
        // window always has some that are the same for a picture or two, and each kept all
        // of it at 26. But when far more of them stand still than move, it's a page that stopped
        // beside something small, and its text comes first. So does a new page's: it moved once or twice.
        self.moved.resize(g.len(), [0; 4]);
        let mut resting = 0;
        let waiting = detail
            && self.owed().any(|i| {
                let [first, .., last] = self.moved[i];
                resting += 1;
                let calm = if last > first + 1_000_000_000 { 100_000_000 } else { 250_000_000 };
                resting > 4 * count || pts > last + calm
            });
        if !still {
            for i in (0..g.len()).filter(|&i| selected(map, i)) {
                self.moved[i].rotate_left(1);
                self.moved[i][3] = pts;
            }
        }
        // AV1's step 22 is coarser than HEVC's: when most of the screen moves, as
        // in a film or a game, it goes to 17, which is as fine as 22 there. Not
        // back and forth where the moving area is about half of the screen, and
        // not after text that found no room beside the picture. A film takes up
        // to 2.5 times the data at 17. A direct stream of one has about a tenth
        // of a bit a pixel: only a picture below that gets finer than 22, and
        // only as far as that goes. Four steps finer take up to twice as much.
        // Below 10 Mb/s it costs more pictures than it's worth. (1.11 MB/s are what is
        // left of a limit of 10 Mb/s for pictures.)
        if !still {
            let most = self.most || area > self.last_area;
            self.most = count * 2 >= g.len() && (most || count * 5 >= g.len() * 3);
        }
        // Under a limit that the user set, a finer picture is what the room is
        // for, as long as it gains more than a point per 10 Mb/s. Beside exact
        // text that moves only a part of it, and none where text hides it all.
        let text = !self.exact.is_empty();
        // Count what shows: the text's boxes also lie on margins that never move.
        // A photo that scrolls in is a narrow strip at first.
        let shows = || (0..g.len()).filter(|&i| selected(map, i)).map(|i| {
            let (x, y, w, h) = g.rect(i);
            let tile = Rect { x, y, w, h };
            w * h - self.exact.iter().filter_map(|r| r.overlap(tile)).map(|r| r.w * r.h).sum::<usize>()
        }).sum::<usize>();
        let hidden = text && shows() * 64 < count * SIDE * SIDE;
        // In a window too, but nothing smaller than a quarter of the screen: an advert or a
        // small video beside text isn't worth twice the data.
        let large = self.most || area * 4 >= g.len();
        let finest = match !hidden && !waiting {
            true if self.limited && !text && !self.tight && rate >= 1_100_000 => match self.av1 {
                true => 8.,
                // Finer than 17 only from about 20 Mb/s: at 10 a film's next cut
                // then stood still for 50 ms longer.
                false if rate >= 2_500_000 => 14.,
                false => 17.,
            },
            // From 18 on, HEVC smooths the edges of every square, also of those that
            // only moved. A photo in a scrolling page lost its grain that way.
            // AV1 gets there where a limit has room for it, a few steps lower.
            true if (large && !text || !self.av1 || self.limited) && !self.tight && rate >= 1_100_000 => {
                let least = if self.av1 && !self.most && self.limited { SHARP_QP as f32 + 1. } else { 17. };
                let direct = (area * SIDE * SIDE / 80).max(1) as f32;
                // At that a game had 12 Mb/s and 77 points on a link that could do ten times
                // as much, and 81 at 20 Mb/s. So up to twice that, but no more than a third of
                // the link: a wrong guess or a radio's bad moment must not cost pictures. A film
                // has 24 or 30 pictures a second and stays at what a direct stream of it costs,
                // also with the mouse moving over it, which makes the screen's own rate 60.
                let ample = (rate as f32 / hz.max(60) as f32 / 3.).min(direct * 2.);
                let fine = !text && !self.limited && large && ample > direct && coming >= 36;
                let direct = match text {
                    true => direct.min(rate as f32 / hz.max(60) as f32 / 4.),
                    false if fine => ample,
                    false => direct,
                };
                let more = 4. * (direct / spent.max(1) as f32).log2();
                // AV1's 8 is as fine as HEVC's 17. Stopped at 14, a film over the whole screen
                // had 78 points without a limit and 84 with one of 50 Mb/s.
                let floor = match fine {
                    _ if self.av1 && !self.limited => 8.,
                    true => least - 3.,
                    false => least,
                };
                (f32::from(quality) / self.scale() as f32 - more).ceil().clamp(floor, least + 5.)
            }
            true => 22.,
            false => 26.,
        };
        // A link below 2 Mb/s takes finer pictures for a sign of more room, and
        // then tests itself again and again.
        let share = (bps / coming / if rate < 250_000 { 16 } else { 10 }).max(1) as f32;
        // Encoders make a few percent more than they're asked to. In a busy game
        // that used up the lead over the user's limit, and then every picture
        // waited for the limit's pace. A little smaller, they pay it back.
        let share = share * (1. - self.lead as f32 / 800.);
        let affordable = if spent == 0 || reset || self.swap || count * 4 > area * 5 {
            usize::MAX
        } else {
            let more = 6. * (share / spent as f32).log2();
            // In AV1 the encoder goes to a new finest step at once, and what it makes finer
            // costs far more than the pictures after it: from 17 to 8 a film took 150 kB, and the
            // next ones waited 50 ms at 20 Mb/s. So on such a link it goes there in steps,
            // each about half a refresh long. Full HD takes about 16 kB for one step.
            let step = rate as f32 / 120. / (area * SIDE * SIDE).max(1) as f32 / 0.008;
            let finest = if self.av1 { finest.max((f32::from(quality) / 4. - step.max(1.)).min(22.)) } else { finest };
            (f32::from(quality) / self.scale() as f32 - more).clamp(finest, 51.) as usize
        };
        // Four times 51 is only as coarse in AV1 as 41 in HEVC. There a new page
        // takes about a byte for 14 pixels, too much for a slow link. Six steps
        // halve it: go as far as it needs to arrive in a sixth of a second. 64
        // is the coarsest there is.
        let slow = (size.w * size.h / 14 * 6) as f32 / rate.max(1) as f32;
        let coarse = (51. + 6. * slow.log2()).clamp(51., 64.) as usize;
        // A new page in the middle of motion.
        let cut = !still && count * 4 > g.len() * 3 && area * 4 < g.len() * 3;
        // A film or a game cuts to another scene. The first picture of it took
        // six times as long to send as the others and held them up by 60 ms. The
        // next ones make it finer, before anybody has looked. Give it 45 ms of
        // the rate, from 50 kB on 30: at 50 Mb/s 210 kB still held up the next one.
        // But don't make it so coarse that one sees it.
        let fresh = if still || p.len() < g.w * g.h * 4 {
            false
        } else {
            // Look at each, to know what is usual.
            self.look.cut(g, p, map)
        };
        // Dark and even parts of a film look like a page's margins: up to a third of
        // its tiles. Of a page with photos it's three quarters.
        let pages = || (0..g.len()).step_by(8).filter(|&i| selected(map, i) && ui(g, p, i)).count() * 16 >= count;
        let fresh = fresh
            && !first
            && !reset
            && !self.swap
            && !page
            && self.streak >= 2
            && count * 4 >= g.len()
            && area * 2 >= count
            && !pages();
        let brief = if fresh {
            let rate = rate as f32;
            let bytes = (rate * 0.045).min(50_000.).max(rate * 0.03);
            let qp = self.look.qp(count * SIDE * SIDE, bytes).min(40.);
            if self.av1 { in_av1(qp) } else { qp.max(0.) }
        } else {
            0.
        } as usize;
        // Someone may wait for this picture as the answer to a click. Of a page of
        // text it took 240 kB, on their way for 15 ms, and was thrown away 40 ms later
        // for the exact text, a third of that. So no more than 64 kB or 12 ms, but not
        // so coarse that one can't read it.
        // Not a film or a game that begins, which lost 2 points of its quality that way.
        let click = self.swap && p.len() >= g.w * g.h * 4 && pages();
        let answer = click && !still && !first && !reset;
        let mut alone = false;
        let short = if answer {
            let rate = rate as f32;
            let bytes = (rate * 0.045).min(64_000.).max(rate * 0.012);
            self.look.off = std::mem::replace(&mut self.look.page_off, self.look.off);
            // One over the limit for a picture is thrown away, and a key picture at 45 to 51
            // follows 30 ms later: a wide table of numbers did that at each click.
            let fits = self.look.qp(count * SIDE * SIDE, frame_limit as f32 * 0.7).min(RETRY_QP as f32);
            let qp = self.look.qp(count * SIDE * SIDE, bytes).clamp(0., 36.).max(fits);
            self.look.off = std::mem::replace(&mut self.look.page_off, self.look.off);
            // Then it has no room for text either: don't look for any.
            alone = qp > 26.;
            if self.av1 { in_av1(qp) as usize } else { qp as usize }
        } else {
            0
        };
        let brief = brief.max(short);
        let page_qp = page_qp.max(short);
        let credit = self.refused.credit(pts);
        // An encoder that takes all of its rate, or a little more, keeps the lead
        // over the user's limit used up for good. Then each large picture leaves
        // at the limit's pace, and makes the next ones late too. In two steps
        // only, because a new rate resets the encoder's rate control.
        self.saving = !still && self.lead >= if self.saving { 35 } else { 70 };
        let less = self.between.less + usize::from(self.saving);
        let told = bps * (8 - less) / 8;
        self.told = (told * credit / 2) as u64;
        let mut settings = VideoSettings {
            frame_limit,
            // A hardware VBV can be refilled by an idle or reset. Limit
            // that first burst at the codec too, especially on native HD.
            min_qp: {
                let floor: usize = match bps {
                    ..=600_000 => 48,
                    ..=1_500_000 => 44,
                    ..=3_000_000 => 39,
                    ..=6_000_000 => 34,

                    _ => 26,
                };
                // Avoid paying for an even larger IDR after a rejected
                // burst. Let the retry through regardless of its size.
                let floor = if quiet || changed && split {
                    page_qp.min(begin)
                } else if still {
                    SHARP_QP
                } else if first && (600_001..=800_000).contains(&bps) {
                    46
                } else if detail && floor == 26 {
                    // A film in a window on a wide screen is less than half of it.
                    floor.min(affordable).max(brief)
                } else if detail {
                    floor.min(30)
                } else if constrained_page {
                    42
                } else if fixed_page {
                    page_qp
                } else if self.repeated && count * 2 >= g.len() {
                    // Repeats leave the encoder's own rate control at a far
                    // finer quality than motion can have.
                    floor.max(cut_qp(count * SIDE * SIDE, rate))
                } else if hz < self.picture_hz() && !self.av1 && bps >= 2048 * 8 * hz {
                    floor.saturating_sub(2)
                } else if self.rejections > 0 {
                    floor.max(RETRY_QP)
                } else {
                    floor.min(affordable).max(brief)
                };
                match self.under {
                    _ if still || quiet || reset => floor,
                    // Nobody sees it. In a scrolled spreadsheet it took half of the data.
                    _ if hidden => floor.max(36),
                    Some(qp) => floor.max(qp),
                    None => floor,
                }
                .min(51)
                    * self.scale()
            },
            vbv_bits: vbv_bits * credit / 2,
            max_qp: if detail {
                let most = brief.max(if rate >= 500_000 { 31 } else { 36 });
                // The codec sharpens the whole screen to this, whatever moved.
                // In a game one picture with little change then takes as much as
                // ten others. Without room for that, come back in steps.
                let tight = (rate as usize) < size.w * size.h * 5 / 4;
                if tight && self.saving && self.kept.on && rate >= 800_000 && !self.kept.slid {
                    // A film where it changes most needs more than the limit at any such
                    // quality, and lost every second picture there. A page that scrolls
                    // doesn't get smaller this way, only worse.
                    let last = (usize::from(self.qp) / self.scale()).min(51);
                    most.max(last).max((last + 4).min(40))
                } else if tight {
                    most.max(usize::from(self.qp).saturating_sub(3 * self.scale()) / self.scale()).min(51)
                } else {
                    most
                }
            } else if fixed_page {
                page_qp
            } else if constrained_page {
                44
            } else if page
                && !cfg!(target_vendor = "apple")
                && self.rejections == 0
                && !self.recovering
            {
                40
            } else if self.text_reference && !page && self.rejections == 0 {
                // Below half a bit per pixel across the six-picture
                // window, forcing every scroll update to QP 32 drains
                // the whole window and starves subsequent pictures.
                if vbv_bits * 2 < size.w * size.h {
                    // A six-step QP jump after an expensive cut can
                    // spend another entire VBV on the very next inter.
                    // Restore detail in half steps as prediction catches up.
                    usize::from(self.qp.saturating_sub(3)).clamp(36, 42)
                } else {
                    32
                }
            } else if hz < self.picture_hz() && bps >= 2048 * 8 * hz && !self.av1 {
                // Once shedding cadence buys back the minimum picture
                // budget, spend some of it on fine moving detail.
                49
            } else if self.av1 && !first && (reset || self.swap || cut) {
                coarse
            } else if self.av1 {
                // Come back in steps, or the next picture is as large again.
                usize::from(self.qp / 4).saturating_sub(3).clamp(51, 64)
            } else if (1..5).contains(&self.before_two.1) && !cut && !still && self.rejections == 0 {
                usize::from(self.before_two.0 + 3).clamp(28, 51)
            } else {
                51
            },
            refresh: false,
            pts,
            hz: coming,
            bps: self.told as usize,
            reset,
            generation: self.generation,
            acked: self.acked,
            parts: if split { 2 } else { 1 },
            two_bps: if able && !split && self.ready { ceiling } else { 0 },
            quick: !still && self.roomy,
            h264: self.h264,
        };
        // Coarse under exact text: an encoder refuses a finest step coarser than
        // the coarsest.
        settings.max_qp = settings.max_qp.max(settings.min_qp.div_ceil(self.scale()));
        // A page of text may not get that coarse.
        let least = self.refused.least(pts).min(settings.max_qp * self.scale());
        settings.min_qp = settings.min_qp.max(least);
        // Where the link has room, about 4 bits a pixel a second, never hold a
        // picture back below 83 a second, which is where the encoder's step of
        // 60 ends. The source's rate is a median of a few gaps: uneven ones made
        // it 30, and then half the pictures waited. Without room, fewer and
        // finer pictures read better.
        let room = rate as usize * 8 >= size.w * size.h * 4;
        let limit = if hz < self.picture_hz() {
            hz
        } else if room {
            hz.max(83)
        } else {
            hz.max(30)
        };
        let interval = 1_000_000_000 / limit as u64;
        self.next_pts = if still {
            // A new capture keeps its slot.
            self.next_pts
        } else {
            // Limit the average rate, not each gap: a source at our rate
            // must never wait, whatever its phase or jitter. Allow 2% more
            // than the target, as many games run a little above 60 a second.
            // A new rate starts afresh.
            let from = if interval == self.interval {
                self.next_pts.max(pts)
            } else {
                pts
            };
            from + interval * 50 / 51
        };
        self.interval = interval;
        self.attempted = true;
        let before = self.spent;
        if !still {
            self.last_area = count;
            self.spent = 0;
        }
        self.repeated = still;
        let timer = std::time::Instant::now();
        self.target_bps = bps;
        self.dimensions = (size.w, size.h);
        let av1 = self.av1;
        // Native 4:2:0 loses coloured strokes even at low QP. When
        // one frame has room, carry one RGB text region in that same
        // access unit. No canvas writes or scroll references.
        // Price partial text updates over at most 100 ms of
        // delivery, including the compressed video underneath.
        let partial = self.text_burst && count * 2 < g.len();
        // The first picture of a scroll looks like the answer to a click as well. Its text
        // is large once, and then only moves. So the picture after it brings that text, or
        // the whole scroll stays soft, and what it ends on is sharp 0.5 s late.
        let start = self.swap || !still && std::mem::take(&mut self.owes_text);
        let whole = partial || rate >= 5_000_000 || start && rate >= 1_000_000;
        // A typed letter changes a few tiles, and some more far away, as in the
        // status bar. The box around them is most of the page: searching and
        // packing it held each letter up by 11 ms and cost ten times its data.
        let changed = Rect::around(g, (0..g.len()).filter(|&i| selected(map, i)));
        let sparse = count < 64 && count * 4 * SIDE * SIDE < changed.w * changed.h;
        let text = self.shift == 0
            && self.regions
            && self.admission.is_none()
            && !self.text_known
            && !reduce(g)
            // Text that only moved costs little.
            && (whole || self.kept.on && rate >= 800_000)
            && count >= 12
            && !sparse;
        let budget = if start {
            (rate as usize * 12 / 100).min(256_000)
        } else if partial {
            (rate as usize / 10).min(192_000)
        } else {
            // A full page of text fits. A faster link is no reason
            // to spend more.
            (rate as usize / hz.max(30)).min(1_000_000)
        }
        .min(settings.frame_limit);
        // Someone may wait for the first picture as the answer to a click. A dense
        // page's text made it 170 kB, and it came 17 ms later for that. Text that
        // only moved is small.
        let new = if click { budget.min(if alone { 0 } else { 64_000 }) } else { budget };
        // What the picture leaves, if it's like the last one.
        let room = budget.saturating_sub(before).max(budget / 4);
        let surface = self.surface.as_mut().ok_or(-3)?;
        if settings.reset {
            self.kept.clear();
        }
        let find = find.filter(|_| !alone);
        let (kept, crew) = (&mut self.kept, &mut self.crew);
        // Either takes about 7 ms for a page of code at 1080p. One after the
        // other they held it below 45 pictures a second. Finding the words
        // before both cost a page of small text 20 ms at 3456x2168.
        let mut packed = None;
        let beside = text || find.is_some();
        let pack = || {
            // Neither may fail the picture: the encoder already keeps
            // it as a reference.
            let mut failed = Vec::new();
            let found = find.and_then(|find| {
                let found = find(crew);
                found.map_err(|e| failed.push(("finding letters", e))).ok()
            });
            // Words the viewer paints itself go as their fill.
            let erase = found.as_ref().map_or(&[][..], |f| f.rows());
            let packed = match text {
                true => crate::region::protect_text(g, p, erase, changed, (new, room, whole), canvas, kept, crew),
                false => Ok(None),
            };
            let packed = packed.map_err(|e| failed.push(("the exact text", e)));
            (found, packed.unwrap_or_default(), failed, timer.elapsed().as_nanos() as u64)
        };
        // Beside the host's input, which goes on meanwhile (beside.rs), also while
        // the text takes longer than the picture: a key waited up to 8 ms for it.
        let (coded, encoder_ns) = crate::beside::encode(|| {
            let mut encode = |wait: &dyn Fn()| {
                let coded = surface.encode(size.w, size.h, av1, settings, p, g.w * 4);
                let took = timer.elapsed().as_nanos() as u64;
                wait();
                (coded, took)
            };
            if !beside {
                return encode(&|| ());
            }
            let pack = || packed = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(pack)));
            self.aside.beside(pack, encode)
        });
        self.encoder_ns = encoder_ns;
        self.text_ns = timer.elapsed().as_nanos() as u64 - self.encoder_ns;
        let (mut unit, qp) = match coded {
            Ok(coded) => {
                self.failing = None;
                coded
            }
            // The host already tried a new encoder. A busy machine may have
            // none for a moment: go on as after a refused picture.
            Err(e) => {
                if pts.saturating_sub(*self.failing.get_or_insert(pts)) >= FAILING {
                    return Err(e);
                }
                eprintln!("video: the encoder failed; next frame is a keyframe");
                // A second encoder may not be there to have. One will do.
                self.two_parts &= !split;
                self.reset = true;
                self.acked = 0;
                self.rejections = self.rejections.saturating_add(u8::from(!still));
                self.still_at = pts + self.interval;
                self.bytes = 0;
                return Ok(Vec::new());
            }
        };
        let (found, packed, failed, search_ns) = match packed {
            Some(Ok(done)) => done,
            Some(Err(_)) => (None, None, vec![("the text step panicked", 0)], 0),
            None => Default::default(),
        };
        self.search_ns = search_ns;
        if !text {
            self.kept.depth = 0;
        }
        if !failed.is_empty() && !std::mem::replace(&mut self.text_failed, true) {
            crate::diag::line(&format!(
                "video: failed beside the encoder, first time this session: {failed:?}, {}x{}; the picture goes without it",
                g.w, g.h
            ));
        }
        self.found = found;
        // An idle codec may bank seconds of credit and spend it on a
        // single scene cut. Keep the initial reference, but reject later
        // bursts above the per-unit limit before they enter the pacer.
        // The decoder never sees this reference, so retry independently.
        // Never reject the reset picture itself or twice in a row: at high
        // resolution the forced keyframe can exceed the burst window too,
        // and rejecting it re-arms another reset, a freeze of many seconds.
        // A picture as coarse as the retry would be spent no banked credit,
        // and the retry, a key picture, can only be larger.
        if self.anchored
            && usize::from(qp) < RETRY_QP * self.scale()
            && !still
            && !settings.reset
            && self.rejections == 0
            && unit.len() > settings.frame_limit
        {
            if std::env::var_os("LAMINAR_LEDGER").is_some() {
                crate::diag::line(&format!(
                    "reject,{},{},{},qp={qp}",
                    self.generation,
                    unit.len(),
                    settings.frame_limit
                ));
            }
            self.reset = true;
            self.acked = 0;
            self.rejections = self.rejections.saturating_add(1);
            crate::diag::line(&format!(
                "video: rejected a {} byte frame over the {} byte frame limit; next frame is a keyframe",
                unit.len(),
                settings.frame_limit
            ));
            self.bytes = 0;
            return Ok(Vec::new());
        }
        if !still {
            self.spent = unit.len();
            if self.most && !unit.is_empty() {
                self.large = Some((pts, count, unit.len(), qp));
            }
        }
        if fresh && !unit.is_empty() {
            let qp = f32::from(qp) / self.scale() as f32;
            let qp = if self.av1 { 22. + (qp - 17.) * 19. / 34. } else { qp };
            self.look.learn(count * SIDE * SIDE, unit.len(), qp);
        }
        if click && !still {
            self.owes_text = text && packed.is_none();
        }
        if answer && !unit.is_empty() {
            let qp = f32::from(qp) / self.scale() as f32;
            let qp = if self.av1 { 22. + (qp - 17.) * 19. / 34. } else { qp };
            self.look.off = std::mem::replace(&mut self.look.page_off, self.look.off);
            self.look.learn(count * SIDE * SIDE, unit.len(), qp);
            self.look.off = std::mem::replace(&mut self.look.page_off, self.look.off);
        }
        if !first && !still && !resized && !self.swap && !settings.reset && !unit.is_empty() {
            let actual = unit.len() * 8 * hz;
            let need = if usize::from(qp) > 28 * self.scale() {
                actual.max(bps) * 3 / 2
            } else {
                actual * 5 / 4
            };
            self.need_bps = (3 * self.need_bps + need.min(cap)) / 4;
        }
        // Repeat an unchanged screen once a capture has missed its slot,
        // on at most half the link. Wait longer after each repeat that
        // gained nothing: VideoToolbox skips pictures when its rate moves.
        let gained = !unit.is_empty() && (resized || qp < self.qp);
        self.wait = if !still || gained {
            self.interval
        } else {
            (self.wait * 5 / 4).min(1_000_000_000)
        };
        let wire = unit.len() as u64 * 1_000_000_000 / rate.max(1);
        if still && !unit.is_empty() {
            self.still_wire = wire;
        }
        self.still_at = if still { pts } else { self.next_pts } + self.wait.max(2 * wire);
        if !unit.is_empty() {
            self.qp = qp;
            self.max_qp = settings.max_qp.min(255) as u8;
        }
        if std::env::var_os("LAMINAR_LEDGER").is_some() {
            crate::diag::line(&format!(
                "codec,{},{},{},{},{},{},max_qp={},qp={},bytes={},count={}",
                self.generation,
                size.w,
                size.h,
                settings.hz,
                settings.bps,
                timer.elapsed().as_nanos(),
                settings.max_qp,
                qp,
                unit.len(),
                count
            ));
        }
        if unit.is_empty() {
            self.rejections = self.rejections.saturating_add(u8::from(!still));
            if !still && !settings.reset {
                self.refused.again(pts, self.qp, self.scale() as u8, self.spent * 8 * coming, bps);
            }
            crate::diag::line(if qp != 1 {
                "video: the encoder returned an empty frame"
            } else {
                "video: one of two encoders returned an empty frame; next frame is a keyframe"
            });
            self.reset = settings.reset || qp == 1;
            // Not even the key picture came through whole. Go on with one.
            self.two_parts &= !(qp == 1 && settings.reset);
            self.bytes = 0;
            return Ok(unit);
        }
        self.anchored = true;
        self.rejections = 0;
        self.exact.clear();
        if !still {
            self.between.coded(pts, self.beside(count, pts), unit.len(), told / 8 / coming.max(1));
        }
        self.refused.coded(pts, qp, self.scale() as u8, unit.len() * 8 * coming, bps, self.saving);
        self.tight = false;
        let under = self.under.take();
        self.active.resize(g.len(), false);
        for (i, active) in self.active.iter_mut().enumerate() {
            *active |= selected(map, i);
        }
        if self.shift > 0 {
            unit[0] |= self.shift << 6;
        } else if self.regions {
            unit = crate::region::wrap(size, av1, unit);
            if let Some(text) = packed
                && (whole || self.kept.carried || unit.len() < rate as usize / hz.max(60))
            {
                let budget = if text.moved { budget } else { new };
                self.exact = text.attach(&mut unit, budget, &mut self.kept).unwrap_or_default();
                self.tight = self.exact.is_empty();
                // Most of the video lies under the text, or will. Finer, it
                // would only take the room that the text needs.
                let area: usize = self.exact.iter().map(|r| r.w * r.h).sum();
                if self.kept.carried && !whole && !hidden && (area * 6 >= count * SIDE * SIDE || self.tight) {
                    let qp = usize::from(qp) / self.scale();
                    let before = under.unwrap_or(qp);
                    self.under = Some(match unit.len() {
                        n if n > budget => qp + (6. * (n as f32 / budget as f32).log2()).ceil() as usize,
                        n if n * 3 > budget * 2 => qp,
                        // A photo comes into view: it was seen to sharpen.
                        n if n * 6 < budget => qp.max(before).saturating_sub(6),
                        _ => qp.max(before).saturating_sub(1),
                    });
                }
            }
        }
        if self.exact.is_empty() && self.kept.on {
            // The unit of a scaled picture has no place for it.
            match self.shift == 0 && self.regions {
                true => self.kept.stay(&mut unit),
                false => self.kept.clear(),
            }
        }
        self.bytes = unit.len();
        self.shown.resize(g.len(), 255);
        for i in (0..g.len()).filter(|&i| selected(map, i)) {
            self.shown[i] = self.quality(g, i);
        }
        Ok(unit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What VideoToolbox's decoder says about a picture this Mac coded.
    #[cfg(target_os = "macos")]
    fn label(g: Grid, key: &std::ffi::CStr) -> String {
        use std::ffi::c_void;
        #[link(name = "CoreVideo", kind = "framework")]
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CVBufferCopyAttachment(b: *mut c_void, key: *const c_void, mode: *mut u32) -> *const c_void;
            fn CFStringCreateWithCString(a: *const c_void, s: *const i8, encoding: u32) -> *const c_void;
            fn CFStringGetCString(s: *const c_void, out: *mut i8, n: isize, encoding: u32) -> bool;
            fn CFRelease(p: *const c_void);
        }
        let settings = VideoSettings {
            frame_limit: 1_000_000,
            max_qp: 26,
            min_qp: 12,
            refresh: false,
            pts: 1_000_000_000,
            hz: 60,
            bps: 20_000_000,
            reset: true,
            generation: 1,
            acked: 0,
            vbv_bits: 2_000_000,
            parts: 1,
            two_bps: 0,
            quick: false,
            h264: false,
        };
        let pixels = [40, 40, 255, 255].repeat(g.w * g.h);
        let (unit, _) = Session::default().encode(g.w, g.h, false, settings, &pixels, g.w * 4).unwrap();
        let mut viewer = Session::default();
        viewer.decode_surface(g, &unit).unwrap();
        let mut text = [0i8; 64];
        const UTF8: u32 = 0x0800_0100;
        // Owned references, released here once each.
        unsafe {
            let image = viewer.picture();
            let key = CFStringCreateWithCString(std::ptr::null(), key.as_ptr(), UTF8);
            let value = CVBufferCopyAttachment(image, key, std::ptr::null_mut());
            if !value.is_null() {
                assert!(CFStringGetCString(value, text.as_mut_ptr(), 64, UTF8));
                CFRelease(value);
            }
            CFRelease(key);
            CFRelease(image);
        }
        text.iter().take_while(|c| **c != 0).map(|c| *c as u8 as char).collect()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_stream_says_where_its_colour_samples_are() {
        // VideoToolbox takes the first of each four pixels.
        for g in [Grid { w: 640, h: 360 }, Grid { w: 1920, h: 1080 }] {
            assert_eq!(label(g, c"CVImageBufferChromaLocationTopField"), "TopLeft");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_viewer_without_hevc_gets_h264_only() {
        // The encoder made before the viewer was known codes HEVC, and it is
        // used for whole pictures and for regions of any size.
        let g = Grid { w: 1280, h: 720 };
        let mut encoder = Session::prepared(g);
        let mut at = 0;
        let mut unit = |encoder: &mut Session, h264, reset, g: Grid| {
            at += 1;
            let settings = VideoSettings {
                frame_limit: 1_000_000,
                max_qp: 40,
                min_qp: 12,
                refresh: false,
                pts: u64::from(at) * 16_000_000,
                hz: 60,
                bps: 20_000_000,
                reset,
                generation: at,
                acked: 0,
                vbv_bits: 2_000_000,
                parts: 1,
                two_bps: 0,
                quick: false,
                h264,
            };
            let pixels = [40, at as u8, 255, 255].repeat(g.w * g.h);
            encoder.encode(g.w, g.h, false, settings, &pixels, g.w * 4).unwrap().0
        };
        let mut viewer = Session::default();
        for (g, reset, tag) in [
            (g, true, 1),
            (g, false, 0),
            (Grid { w: 640, h: 352 }, true, 1),
            (Grid { w: 2160, h: 3840 }, true, 1),
            (g, true, 1),
        ] {
            let unit = unit(&mut encoder, true, reset, g);
            assert_eq!(unit[0], tag);
            viewer.decode(g, &unit).unwrap();
        }
        assert_eq!(unit(&mut Session::prepared(g), false, true, g)[0], 2, "others still get HEVC");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn h264_of_a_very_large_screen_is_half_its_size() {
        for (g, half) in [
            (Grid { w: 3840, h: 2160 }, false),
            (Grid { w: 2160, h: 3840 }, false),
            (Grid { w: 4096, h: 2304 }, true),
            (Grid { w: 5120, h: 1440 }, true),
            (Grid { w: 5120, h: 2880 }, true),
        ] {
            let mut layer = Layer {
                h264: true,
                surface: Some(Box::new(Session::prepared(g))),
                ..Default::default()
            };
            let pixels = [40, 90, 200, 255].repeat(g.w * g.h);
            let all = vec![255; g.len().div_ceil(8)];
            let unit = layer.encode(g, &pixels, 1_000_000_000, 50_000_000, &all).unwrap();
            assert_eq!(unit[0] >> 6, u8::from(half), "{}x{}", g.w, g.h);
            decode(&mut Session::default(), g, &unit).unwrap();
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn small_pictures_keep_their_colours() {
        // Every host codes BT.709, whatever the size.
        for g in [Grid { w: 480, h: 270 }, Grid { w: 640, h: 360 }, Grid { w: 1920, h: 1080 }] {
            assert_eq!(label(g, c"CVImageBufferYCbCrMatrix"), "ITU_R_709_2");
        }
    }

    #[test]
    fn repeated_motion_refusals_retry_a_smaller_anchor() {
        struct Limited;
        impl SurfaceEncoder for Limited {
            fn supports_scaling(&self) -> bool {
                true
            }
            fn encode(
                &mut self,
                w: usize,
                h: usize,
                _: bool,
                s: VideoSettings,
                _: &[u8],
                stride: usize,
            ) -> Result<(Vec<u8>, u8)> {
                assert_eq!(stride, 1280 * 4);
                if w == 1280 {
                    return Ok((Vec::new(), 50));
                }
                assert_eq!((w, h), (640, 360));
                assert!(s.reset);
                Ok((vec![2, 3, 4], 30))
            }
        }
        let g = Grid { w: 1280, h: 720 };
        let mut layer = Layer {
            dimensions: (g.w, g.h),
            surface: Some(Box::new(Limited)),
            streak: 3,
            ..Default::default()
        };
        let pixels = vec![0; g.w * g.h * 4];
        let map = vec![255; g.len().div_ceil(8)];
        for n in 1..=16 {
            let unit = layer
                .encode(g, &pixels, n * 33_333_333, 250_000, &map)
                .unwrap();
            if n <= 15 {
                assert!(unit.is_empty());
            } else {
                assert_eq!(unit[0] >> 6, 1);
                assert_eq!(layer.rejections, 0);
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn surface_encodes_unselected_pixels_with_the_capture_stride() {
        let g = Grid { w: 321, h: 259 };
        let mut layer = Layer::default();
        layer.prepare(g);
        let mut pixels = [32, 32, 32, 255].repeat(g.w * g.h);
        for row in pixels.chunks_exact_mut(g.w * 4) {
            row[160 * 4..].fill(224);
        }
        // Only the top left tile will be shown. Decode the complete HEVC
        // unit to check both halves of an unselected row near the bottom.
        let mut map = vec![0; g.len().div_ceil(8)];
        map[0] = 1;
        let packet = layer.encode(g, &pixels, 0, 2_000_000, &map).unwrap();
        assert_eq!(packet[0], 2);
        let frame = Session::default().decode(even(g), &packet).unwrap();
        let row = &frame[240 * 320 * 4..];
        assert!(row[120 * 4].abs_diff(32) < 10);
        assert!(row[200 * 4].abs_diff(224) < 10);
    }

    #[test]
    fn tiles_above_and_below_exact_text_stay_owed() {
        // One column of four tiles. The text sent exactly is in the second.
        let g = Grid { w: 64, h: 256 };
        let mut layer = Layer {
            qp: 30,
            active: vec![true; 4],
            changed: vec![false; 4],
            shown: vec![30; 4],
            exact: vec![Rect { x: 0, y: 64, w: 64, h: 64 }],
            ..Default::default()
        };
        let mut map = vec![0; 1];
        layer.reveal(g, &mut map);
        assert_eq!(map, [0b10]);
        assert_eq!(layer.owed().collect::<Vec<_>>(), [0, 2, 3]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn live_rate_changes_preserve_native_size() {
        let g = Grid { w: 640, h: 384 };
        let map = vec![255; g.len().div_ceil(8)];
        let mut layer = Layer {
            surface: Some(Box::new(Session::default())),
            regions: true,
            hz: 60,
            ..Default::default()
        };
        let mut decoder = Session::default();
        let pixels = [64, 80, 100, 255].repeat(g.w * g.h);
        for (n, rate) in [2_000_000, 85_000, 24_000, 42_000, 300_000]
            .into_iter()
            .enumerate()
        {
            let t = n as u64 * 200_000_000;
            let unit = layer.encode(g, &pixels, t, rate, &map).unwrap();
            assert_eq!(unit[0] >> 6, 0);
            let decoded = if unit[0] & crate::region::REGION != 0 {
                crate::region::Patches::default()
                    .decode(&mut decoder, g, &unit, &crate::canvas::Canvas::default())
                    .unwrap()
            } else {
                decode(&mut decoder, g, &unit).unwrap()
            };
            assert_eq!(decoded.len(), pixels.len());
            assert!(decoded[1].abs_diff(80) < 12);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reference_survives_a_lost_frame_and_rate_change() {
        let g = Grid { w: 640, h: 400 };
        let mut layer = Layer {
            surface: Some(Box::new(Session::default())),
            hz: 30,
            active: vec![false; g.len()],
            ..Layer::default()
        };
        let mut decoder = Session::default();
        let map = vec![255; g.len().div_ceil(8)];
        for n in 1..=8 {
            let pixels = [n * 10, 70, 120, 255].repeat(g.w * g.h);
            layer.generation = n.into();
            layer.acked = if n == 4 { 2 } else { u32::from(n) - 1 };
            layer.reset = n == 4;
            let rate = if n < 6 { 2_000_000 } else { 40_000 };
            let unit = layer
                .encode(g, &pixels, u64::from(n) * 33_333_333, rate, &map)
                .unwrap();
            assert!(!unit.is_empty());
            if n == 3 {
                continue;
            }
            if n == 4 {
                assert_eq!(unit[0], 0);
            }
            let decoded = decode(&mut decoder, g, &unit).unwrap();
            // Its own colour or, at the starved rate, the picture before's.
            let near = |n: u8| decoded[0].abs_diff(n * 10) <= 5;
            assert!(near(n) || n > 6 && near(n - 1), "n={n} got={}", decoded[0]);
        }
    }

    #[test]
    fn codec_charges_cover_hardware_time() {
        let g = Grid { w: 1280, h: 800 };
        assert!(charge(g, true) * 12 >= 7_395_375);
        assert!(charge(g, false) * 6 >= 2_299_618);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn odd_drawable_keeps_the_native_interior() {
        let g = Grid { w: 321, h: 259 };
        let mut layer = Layer {
            surface: Some(Box::new(Session::default())),
            hz: 30,
            changed: vec![true; g.len()],
            active: vec![false; g.len()],
            ..Layer::default()
        };
        let mut seed = 13u32;
        let pixels: Vec<_> = (0..g.w * g.h)
            .flat_map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed | 0xff000000).to_le_bytes()
            })
            .collect();
        let map = vec![255; g.len().div_ceil(8)];
        assert!((0..g.len()).all(|i| selected(&map, i)));
        let packet = layer.encode(g, &pixels, 0, 2_000_000, &map).unwrap();
        assert_eq!(packet[0] >> 6, 0);
        let frame = Session::default().decode(even(g), &packet).unwrap();
        assert_eq!(frame.len(), 320 * 258 * 4);
        assert!(frame.iter().any(|&x| x != 0));
    }
}

#[test]
fn motion_sheds_cadence_before_resolution_and_restores_on_settle() {
    use crate::MS;
    let mut policy = Adaptation::default();
    let g = Grid { w: 1920, h: 1080 };
    for tick in 0..=90 {
        let (shift, hz) = policy.update(tick * 100 * MS, true, 24_000, 60);
        assert_eq!(hz, if tick < 5 { 60 } else { 15 });
        assert_eq!(shift, u8::from(tick == 90));
        let size = scaled(g, shift);
        assert!(size.w >= 960 && size.h >= 540);
    }
    for tick in 91..=121 {
        assert_eq!(
            policy.update(tick * 100 * MS, true, 200_000, 60).0,
            u8::from(tick < 121)
        );
    }
    for tick in 122..=220 {
        policy.update(tick * 100 * MS, true, 24_000, 60);
    }
    assert_eq!(policy.update(22100 * MS, false, 24_000, 60), (0, 60));
    for tick in 222..=3222 {
        assert_eq!(policy.update(tick * 100 * MS, true, 33_000, 60).0, 0);
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn two_encoders_begin_a_film_near_its_quality() {
        use std::cell::RefCell;
        use std::rc::Rc;
        type Seen = Rc<RefCell<Vec<(usize, usize, usize)>>>;
        // The size of the hidden picture, and the quality of every other one.
        struct Film(Seen, u64, u8);
        impl SurfaceEncoder for Film {
            fn first_of_two(&self) -> u64 {
                self.1
            }
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                s: VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                self.0.borrow_mut().push((s.parts, s.min_qp, s.max_qp));
                Ok((vec![0; 50_000], self.2))
            }
        }
        let g = Grid { w: 3456, h: 2168 };
        let pixels = &vec![90; g.w * g.h * 4];
        let all = vec![255; g.len().div_ceil(8)];
        let film = |hidden, qp| {
            let seen = Seen::default();
            let mut layer = Layer {
                surface: Some(Box::new(Film(seen.clone(), hidden, qp))),
                hz: 60,
                changed: vec![true; g.len()],
                active: vec![false; g.len()],
                two_parts: true,
                ..Layer::default()
            };
            for i in 1..60 {
                layer.generation += 1;
                layer.encode(g, pixels, i * 16 * crate::MS, 8_000_000, &all).unwrap();
            }
            let seen = seen.borrow();
            let at = seen.iter().position(|s| s.0 == 2).unwrap();
            (seen[at].1, seen[at + 1..at + 6].iter().map(|s| s.2).collect::<Vec<_>>())
        };
        // Its first picture takes one picture's time on the link, 136 kB, or less.
        assert_eq!(film(30_000, 22), (22, vec![28, 28, 28, 28, 51]));
        assert_eq!(film(20_000, 17).0, 17);
        assert_eq!(film(30_000, 17).0, 18);
        assert_eq!(film(100_000, 22).0, 29);
        assert_eq!(film(200_000, 22).0, 32);
        // Never finer than the film was.
        assert_eq!(film(30_000, 29), (29, vec![32, 32, 32, 32, 51]));
        assert_eq!(film(30_000, 40), (32, vec![43, 43, 43, 43, 51]));
    }
    #[test]
    fn two_parts_begin_where_a_key_picture_is_due() {
        use std::cell::RefCell;
        use std::rc::Rc;
        type Seen = Rc<RefCell<(usize, bool, bool)>>;
        // 0: works. 1: no two encoders to be had. 2: one of the two always skips.
        // 3: one skips when the link is slow. 4: the key picture is known to be small.
        // 5: it isn't coded yet.
        struct Asked(Seen, u8);
        impl SurfaceEncoder for Asked {
            fn first_of_two(&self) -> u64 {
                match self.1 {
                    4 => 200_000,
                    5 => 0,
                    _ => 1_200_000,
                }
            }
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                s: VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                *self.0.borrow_mut() = (s.parts, s.reset, s.two_bps > 0);
                match (s.parts, self.1) {
                    (2, 1) => Err(-3),
                    (2, 2) => Ok((Vec::new(), 1)),
                    (2, 3) if s.bps < 20_000_000 => Ok((Vec::new(), 1)),
                    _ => Ok((vec![0; 2_000], 30)),
                }
            }
        }
        const FAST: u64 = 6_000_000;
        let g = Grid { w: 3456, h: 2168 };
        let pixels = &vec![90; g.w * g.h * 4];
        let area = |n: usize| {
            let mut map = vec![0; g.len().div_ceil(8)];
            (0..n).for_each(|i| map[i / 8] |= 1 << (i % 8));
            map
        };
        let (some, half, all) = (area(40), area(g.len() / 2), area(g.len()));
        let start = |two_parts, how| {
            let seen = Seen::default();
            let mut layer = Layer {
                surface: Some(Box::new(Asked(seen.clone(), how))),
                hz: 60,
                changed: vec![true; g.len()],
                active: vec![false; g.len()],
                two_parts,
                ..Layer::default()
            };
            let mut pts = 0;
            let mut code = move |map: &[u8], rate, wait: u64, change: fn(&mut Layer)| {
                change(&mut layer);
                pts += wait * crate::MS;
                layer.generation += 1;
                layer.encode(g, pixels, pts, rate, map).unwrap();
                *seen.borrow()
            };
            code(&half, FAST, 16, |_| ());
            code
        };
        // A quiet moment, after the first large change has asked for the encoders.
        let none = area(0);
        let mut code = start(true, 0);
        assert_eq!(code(&some, FAST, 16, |_| ()), (1, false, false));
        assert_eq!(code(&none, FAST, 16, |l| l.quiet = true), (1, false, false));
        assert_eq!(code(&all, FAST, 16, |_| ()), (1, false, true));
        assert_eq!(code(&all, FAST, 16, |_| ()), (1, false, true));
        assert_eq!(code(&none, FAST, 16, |_| ()), (1, false, true));
        assert_eq!(code(&none, FAST, 16, |l| l.quiet = l.wants_two(FAST)), (2, true, false));
        assert_eq!(code(&none, FAST, 16, |l| l.quiet = l.wants_two(FAST)), (2, false, false));
        assert_eq!(code(&some, FAST, 16, |_| ()), (2, false, false));
        // A rate that dips costs no key picture. One that is due goes back to one.
        assert_eq!(code(&half, 2_000_000, 16, |_| ()), (2, false, false));
        assert_eq!(code(&none, 2_000_000, 16, |_| ()), (2, false, false));
        assert_eq!(code(&half, FAST, 16, |_| ()), (2, false, false));
        assert_eq!(code(&half, 3_500_000, 16, |l| l.reset = true), (2, true, false));
        assert_eq!(code(&half, 2_000_000, 16, |l| l.reset = true), (1, true, false));
        assert_eq!(code(&half, 2_000_000, 16, |_| ()), (1, false, false));
        // A link that got slow gets no picture that nobody sees.
        let mut code = start(true, 0);
        assert_eq!(code(&half, FAST, 16, |_| ()), (1, false, true));
        assert_eq!(code(&none, 2_000_000, 16, |l| l.quiet = l.wants_two(2_000_000)), (1, false, false));
        assert_eq!(code(&half, FAST, 16, |_| ()), (1, false, true));
        assert_eq!(code(&none, 2_000_000, 16, |l| { l.quiet = true; l.generation = 99; }), (1, false, true));
        // A picture that has to start afresh anyway.
        let mut code = start(true, 0);
        assert_eq!(code(&some, FAST, 16, |l| l.reset = true), (1, true, false));
        assert_eq!(code(&half, FAST, 16, |_| ()), (1, false, true));
        assert_eq!(code(&some, FAST, 16, |l| l.reset = true), (2, true, false));
        // The two encoders aren't there yet, so it goes to the one.
        let mut code = start(true, 5);
        assert_eq!(code(&half, FAST, 16, |_| ()), (1, false, true));
        assert_eq!(code(&some, FAST, 16, |l| l.reset = true), (1, true, true));
        // Motion that never pauses waits for ten seconds.
        let mut code = start(true, 0);
        for _ in 0..500 {
            assert_eq!(code(&half, FAST, 16, |_| ()), (1, false, true));
        }
        assert_eq!(code(&half, FAST, 400, |_| ()).0, 1);
        let later = (0..700).position(|_| code(&half, FAST, 16, |_| ()).0 == 2);
        assert_eq!(later, Some(624));
        // A session that begins with motion changes as soon as they are there.
        let mut code = start(true, 4);
        let later = (0..700).position(|_| code(&half, FAST, 16, |_| ()).0 == 2);
        assert_eq!(later, Some(1));
        let mut code = start(true, 0);
        let later = (0..60).position(|_| code(&half, FAST, 16, |_| ()).0 == 2);
        assert_eq!(later, None);
        // A new size isn't a beginning.
        let mut code = start(true, 4);
        code(&half, FAST, 16, |l| l.reshaped = true);
        let later = (0..700).position(|_| code(&half, FAST, 16, |_| ()).0 == 2);
        assert_eq!(later, Some(31));
        // Half a second is enough if the link carries the key picture at once.
        let mut code = start(true, 4);
        code(&none, FAST, 1000, |_| ());
        let later = (0..700).position(|_| code(&half, FAST, 16, |_| ()).0 == 2);
        assert_eq!(later, Some(32));
        let mut code = start(true, 4);
        code(&none, FAST, 1000, |_| ());
        let later = (0..700).position(|_| code(&half, 5_000_000, 16, |_| ()).0 == 2);
        // Not much longer if it takes a little more.
        assert_eq!(later, Some(41));
        let mut code = start(true, 4);
        code(&none, FAST, 1000, |_| ());
        let later = (0..700).position(|_| code(&half, 4_000_000, 16, |_| ()).0 == 2);
        assert_eq!(later, Some(64));
        // Back to one on a link that got slow, the next time takes ten seconds.
        let mut code = start(true, 4);
        while code(&half, FAST, 16, |_| ()).0 == 1 {}
        assert_eq!(code(&half, 2_000_000, 16, |l| l.reset = true).0, 1);
        let later = (0..700).position(|_| code(&half, FAST, 16, |_| ()).0 == 2);
        assert_eq!(later, Some(625));
        // No second encoder to be had: one goes on, with a key picture.
        let mut code = start(true, 1);
        assert_eq!(code(&half, FAST, 16, |_| ()).0, 1);
        assert_eq!(code(&none, FAST, 16, |l| l.quiet = true).0, 2);
        assert_eq!(code(&all, FAST, 16, |_| ()), (1, true, false));
        assert_eq!(code(&all, FAST, 16, |_| ()), (1, false, false));
        // A half of the key picture skipped: one goes on.
        let mut code = start(true, 2);
        assert_eq!(code(&half, FAST, 16, |_| ()).0, 1);
        assert_eq!(code(&none, FAST, 16, |l| l.quiet = true), (2, true, false));
        assert_eq!(code(&half, FAST, 16, |_| ()), (1, true, false));
        // One skipped later, on a link that got slow: back to one.
        let mut code = start(true, 3);
        assert_eq!(code(&half, FAST, 16, |_| ()).0, 1);
        assert_eq!(code(&none, FAST, 16, |l| l.quiet = true), (2, true, false));
        assert_eq!(code(&half, 2_000_000, 16, |_| ()), (2, false, false));
        assert_eq!(code(&half, 2_000_000, 16, |_| ()), (1, true, false));
        // An older viewer, or a slow link, never gets two.
        let mut code = start(false, 0);
        assert_eq!(code(&half, FAST, 16, |_| ()), (1, false, false));
        assert_eq!(code(&all, FAST, 16, |l| l.reset = true), (1, true, false));
        let mut code = start(true, 0);
        assert_eq!(code(&half, 3_500_000, 16, |_| ()), (1, false, false));
        assert_eq!(
            code(&all, 3_500_000, 16, |l| l.reset = true),
            (1, true, false)
        );
    }

    struct Stub(Vec<usize>);
    impl SurfaceEncoder for Stub {
        fn encode(
            &mut self,
            _: usize,
            _: usize,
            _: bool,
            s: VideoSettings,
            _: &[u8],
            _: usize,
        ) -> Result<(Vec<u8>, u8)> {
            assert_eq!(s.vbv_bits, (s.bps * 6).div_ceil(s.hz));
            let n = self.0.remove(0);
            if s.reset || n == 300_001 {
                assert!(s.frame_limit >= n);
            } else if n == 300_000 {
                assert!(s.frame_limit < n);
            }
            Ok((vec![0; n], if n == 50_051 { 51 } else { 26 }))
        }
    }

    #[test]
    fn picture_need_limits_coding_and_the_burst_tracks_cadence() {
        let g = Grid { w: 1920, h: 1080 };
        let mut layer = Layer {
            surface: Some(Box::new(Stub(vec![1000; 3]))),
            hz: 60,
            ..Default::default()
        };
        let full = vec![255; g.len().div_ceil(8)];
        let mut small = vec![0; full.len()];
        small[0] = 1;
        layer.encode(g, &[], 0, 25_000_000, &full).unwrap();
        assert_eq!(layer.target_bps, 1920 * 1080 * 12);
        layer.hz = 120;
        layer
            .encode(g, &[], 20_000_000, 25_000_000, &small)
            .unwrap();
        assert!(layer.target_bps < 4_000_000);
        layer
            .encode(g, &vec![0; g.w * g.h * 4], 40_000_000, 200_000, &full)
            .unwrap();
        assert_eq!(layer.target_bps, 1_600_000);
    }

    #[test]
    fn pictures_that_come_less_often_get_the_room_of_the_missing_ones() {
        struct Asked(std::rc::Rc<std::cell::RefCell<Vec<usize>>>);
        impl SurfaceEncoder for Asked {
            fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
                self.0.borrow_mut().push(s.hz);
                Ok((vec![0; 1000], 40))
            }
        }
        let asked = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
        let mut layer = Layer { surface: Some(Box::new(Asked(asked.clone()))), hz: 60, ..Default::default() };
        let g = Grid { w: 1920, h: 1080 };
        let map = vec![255; g.len().div_ceil(8)];
        let mut pts = 0;
        let mut film = |gaps: &[u64]| {
            for i in 0..60 {
                let gap = gaps[i % gaps.len()] * 1_000_000;
                pts += gap;
                layer.came(gap, g.len(), pts);
                layer.encode(g, &[], pts, 1_100_000, &map).unwrap();
            }
            std::mem::take(&mut *asked.borrow_mut())
        };
        // Every screen refresh, give or take, is 60 and stays so.
        assert!(film(&[16, 17, 17, 15, 18]).iter().all(|n| *n == 60));
        // Three of four refreshes: 45, without a change at every picture.
        let some = film(&[17, 16, 34]);
        assert!(some[30..].iter().all(|n| (40..=50).contains(n)), "{some:?}");
        assert!(some[30..].windows(2).filter(|w| w[0] != w[1]).count() <= 1, "{some:?}");
        // One pause changes nothing, and a faster source is believed soon.
        assert!(film(&[400, 17, 16, 34, 17, 16, 34, 17, 16, 34, 17, 16, 34])[30..].iter().all(|n| (40..=52).contains(n)));
        assert!(film(&[16, 17])[20..].iter().all(|n| *n >= 55));
    }

    #[test]
    fn something_small_beside_a_film_takes_no_room_from_its_pictures() {
        let mut layer = Layer { hz: 60, ..Default::default() };
        let mut now = 0;
        for i in 0..120 {
            now += 16_700_000;
            let film = i % 2 == 0;
            layer.came(16_700_000, if film { 500 } else { 4 }, now);
            if film {
                layer.large = Some((now, 500, 50_000, 17));
            }
        }
        assert!((29..=31).contains(&layer.coming), "{}", layer.coming);
        // The film ends, and the small one goes on by itself.
        for _ in 0..60 {
            now += 16_700_000;
            layer.came(16_700_000, 4, now);
        }
        assert!(layer.coming >= 55, "{}", layer.coming);
    }

    #[test]
    fn a_small_moving_area_is_as_fine_in_av1_as_in_hevc() {
        // Icons round a small moving window were 8 points softer in AV1.
        #[derive(Default)]
        struct Asked(std::rc::Rc<std::cell::Cell<(usize, usize)>>);
        impl SurfaceEncoder for Asked {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                s: VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                self.0.set((s.min_qp, s.max_qp));
                Ok((vec![0; 1000], 26))
            }
        }
        let g = Grid { w: 1920, h: 1080 };
        let full = vec![255; g.len().div_ceil(8)];
        let mut small = vec![0; full.len()];
        small[0] = 1;
        let asked = |av1, rate, under| {
            let seen = Asked::default();
            let last = seen.0.clone();
            let mut layer = Layer {
                surface: Some(Box::new(seen)),
                hz: 60,
                av1,
                ..Default::default()
            };
            for (i, map) in [&full, &small].into_iter().enumerate() {
                layer.under = under;
                layer.encode(g, &[], i as u64 * 20_000_000, rate, map).unwrap();
            }
            let (min, max) = last.get();
            // The hosts scale the upper one.
            (min / layer.scale(), max)
        };
        for rate in [1_200_000, 3_000_000, 25_000_000] {
            assert_eq!(asked(true, rate, None), asked(false, rate, None), "{rate} bytes/s");
            assert_eq!(asked(true, rate, None).1, 31);
            // Coarser than that under exact text, but never a range that ends
            // before it starts: Apple's encoder gave no picture then.
            for av1 in [false, true] {
                assert_eq!(asked(av1, rate, Some(45)), (45, 45));
            }
        }
        assert!(asked(true, 1_100_000, None).1 > 36);
    }

    #[test]
    fn moving_text_is_exact_wherever_it_arrives_within_100_ms() {
        // Until 22 Dec 2026 it needed 6.8 Mb/s: moving code scored 30 of 100
        // at 6 Mb/s and 96 at 9.
        let g = Grid { w: 640, h: 384 };
        let mut pixels = vec![255; g.w * g.h * 4];
        for y in (0..64).filter(|y| y % 16 < 8) {
            for x in (0..512).step_by(12) {
                pixels[(y * g.w + x) * 4..][..8].fill(0);
            }
        }
        let full = vec![255; g.len().div_ceil(8)];
        let mut line = vec![0; full.len()];
        (0..12).for_each(|i| line[i / 8] |= 1 << (i % 8));
        for (rate, exact) in [(100_000, false), (200_000, true), (600_000, true), (3_000_000, true)] {
            let mut layer = Layer {
                surface: Some(Box::new(Stub(vec![1000; 2]))),
                hz: 60,
                regions: true,
                text_burst: true,
                ..Default::default()
            };
            layer.encode(g, &pixels, 0, rate, &full).unwrap();
            layer.encode(g, &pixels, 20_000_000, rate, &line).unwrap();
            assert_eq!(!layer.exact.is_empty(), exact, "{rate} bytes/s");
        }
    }

    #[test]
    fn a_typed_letter_is_not_held_up_by_the_page_around_it() {
        let g = Grid { w: 1920, h: 1088 };
        let mut pixels = vec![255; g.w * g.h * 4];
        for y in (0..g.h).filter(|y| y % 16 < 8) {
            for x in (0..g.w).step_by(48) {
                pixels[(y * g.w + x) * 4..][..8].fill(0);
            }
        }
        let map = |tiles: &[std::ops::Range<usize>]| {
            let mut map = vec![0; g.len().div_ceil(8)];
            tiles.iter().cloned().flatten().for_each(|i| map[i / 8] |= 1 << (i % 8));
            map
        };
        // A line, and the same with the status bar at the other end.
        for (tiles, exact) in [(map(&[0..28]), true), (map(&[0..25, 507..510]), false), (map(&[0..510]), true)] {
            let mut layer = Layer { surface: Some(Box::new(Stub(vec![1000; 2]))), hz: 60, regions: true, ..Default::default() };
            layer.kept.on = true;
            layer.encode(g, &pixels, 0, 12_000_000, &map(&[0..510])).unwrap();
            layer.encode(g, &pixels, 20_000_000, 12_000_000, &tiles).unwrap();
            assert_eq!(!layer.exact.is_empty(), exact);
        }
    }

    #[test]
    fn a_new_page_in_av1_may_be_coded_as_coarsely_as_a_slow_link_needs() {
        // Until 22 Dec 2026 the coarsest was 51 times 4, only 41 in HEVC. A new
        // page was then 184 kB and held up a 1.5 Mb/s link for 1.1 s.
        #[derive(Default)]
        struct Asked(std::rc::Rc<std::cell::RefCell<Vec<usize>>>);
        impl SurfaceEncoder for Asked {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                s: VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                self.0.borrow_mut().push(s.max_qp);
                Ok((vec![0; 1000], (s.max_qp * 4).min(255) as u8))
            }
        }
        let g = Grid { w: 1920, h: 1080 };
        let full = vec![255; g.len().div_ceil(8)];
        let mut most = vec![0; full.len()];
        most[..full.len() / 2 + 4].fill(255);
        // A picture of most of the screen, then a new page and motion.
        let limits = |av1, rate| {
            let seen = Asked::default();
            let all = seen.0.clone();
            let mut layer = Layer {
                surface: Some(Box::new(seen)),
                hz: 60,
                av1,
                ..Default::default()
            };
            for (i, map) in [&full, &most, &full, &full, &full].into_iter().enumerate() {
                layer.encode(g, &[], i as u64 * 20_000_000, rate, map).unwrap();
            }
            let all = all.borrow().clone();
            all
        };
        assert_eq!(limits(true, 180_000), [51, 51, 64, 60, 57]);
        assert_eq!(limits(true, 500_000), [51, 51, 55, 52, 51]);
        assert_eq!(limits(true, 1_200_000), [51; 5]);
        assert_eq!(limits(false, 180_000), [51; 5]);
    }

    #[test]
    fn behind_the_limit_a_film_gets_coarser_but_a_page_that_scrolls_does_not() {
        // It takes the coarsest it may, as a film did at 10 Mb/s.
        struct Coarse(std::rc::Rc<std::cell::RefCell<Vec<usize>>>);
        impl SurfaceEncoder for Coarse {
            fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
                self.0.borrow_mut().push(s.max_qp);
                Ok((vec![0; 20_000], s.max_qp as u8))
            }
        }
        let g = Grid { w: 3440, h: 1440 };
        let full = vec![255; g.len().div_ceil(8)];
        let mut part = vec![0; full.len()];
        part[..full.len() / 4].fill(255);
        for (page, steps) in [(false, [31, 31, 35, 39, 40, 37, 34, 31]), (true, [31; 8])] {
            let all = std::rc::Rc::<std::cell::RefCell<Vec<usize>>>::default();
            let mut layer = Layer { surface: Some(Box::new(Coarse(all.clone()))), hz: 60, ..Default::default() };
            layer.kept.on = true;
            for (i, lead) in [0, 0, 0, 0, 0, 0, 0, 0, 0, 80, 80, 80, 30, 30, 30].into_iter().enumerate() {
                layer.lead = lead;
                layer.kept.slid = page;
                layer.encode(g, &[], i as u64 * 16_666_667, 1_110_000, if i == 0 { &full } else { &part }).unwrap();
            }
            assert_eq!(all.borrow()[7..], steps, "page {page}");
        }
    }

    #[test]
    fn a_quiet_moment_in_a_game_does_not_sharpen_the_whole_screen_at_once() {
        // 23 Dec 2026, a game to a handheld at 10 Mb/s: one picture with an
        // eighth of the screen moving took 157 kB after some of 25, and held
        // the next one up for 116 ms.
        #[derive(Default)]
        struct Game(std::rc::Rc<std::cell::RefCell<Vec<usize>>>, usize);
        impl SurfaceEncoder for Game {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                av1: bool,
                s: VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                self.0.borrow_mut().push(s.max_qp);
                self.1 += 1;
                let qp = if self.1 < 3 { 40 } else { s.max_qp };
                Ok((vec![0; 20_000], (qp * if av1 { 4 } else { 1 }) as u8))
            }
        }
        let g = Grid { w: 3440, h: 1440 };
        let full = vec![255; g.len().div_ceil(8)];
        let mut part = vec![0; full.len()];
        part[..full.len() / 8].fill(255);
        for av1 in [false, true] {
            for (rate, most) in [(1_250_000, [37, 34, 31, 31]), (12_500_000, [31; 4])] {
                let seen = Game::default();
                let all = seen.0.clone();
                let mut layer = Layer {
                    surface: Some(Box::new(seen)),
                    hz: 60,
                    av1,
                    ..Default::default()
                };
                for (i, map) in [&full, &full, &part, &part, &part, &part].into_iter().enumerate() {
                    layer.encode(g, &[], i as u64 * 20_000_000, rate, map).unwrap();
                }
                assert_eq!(all.borrow()[2..], most, "{av1} {rate}");
            }
        }
    }

    #[test]
    fn motion_that_costs_little_is_coded_as_finely_as_the_link_allows() {
        // Until 22 Dec 2026 a table by speed alone set the finest quality: a
        // playing video took 0.3 of 5.5 Mb/s and scored 8 of 100, then 52.
        #[derive(Default)]
        struct Asked(std::rc::Rc<std::cell::Cell<usize>>, usize);
        impl SurfaceEncoder for Asked {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                s: VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                self.0.set(s.min_qp);
                // Six steps finer take twice the bytes.
                let bytes = self.1 as f32 * 2f32.powf((34. - s.min_qp as f32) / 6.);
                Ok((vec![0; bytes as usize], s.min_qp as u8))
            }
        }
        let g = Grid { w: 1920, h: 1080 };
        let map = vec![255; g.len().div_ceil(8)];
        // What a picture takes at 34, and the finest quality it then gets.
        let under = |limited, bytes, rate| {
            let seen = Asked(Default::default(), bytes);
            let last = seen.0.clone();
            let mut layer = Layer {
                surface: Some(Box::new(seen)),
                hz: 60,
                limited,
                ..Default::default()
            };
            for i in 0..20 {
                layer.encode(g, &[], i * 20_000_000, rate, &map).unwrap();
            }
            last.get()
        };
        let finest = |bytes, rate| under(false, bytes, rate);
        assert_eq!(finest(700, 700_000), 22);
        assert!((25..=28).contains(&finest(4000, 700_000)));
        assert_eq!(finest(12_000, 700_000), 34);
        // A little below what a direct stream of it takes: a little finer.
        assert_eq!(finest(5000, 3_000_000), 21);
        assert_eq!(finest(8000, 3_000_000), 22);
        // Less room brings it back to 26.
        assert!((23..=25).contains(&finest(12_000, 3_000_000)));
        assert_eq!(finest(16_000, 3_000_000), 26);
        assert!((24..=26).contains(&finest(5000, 1_000_000)));
        // Under a limit the room is there to be used.
        assert_eq!(under(true, 5000, 6_000_000), 15);
        assert!((23..=26).contains(&under(true, 16_000, 6_000_000)));
        // A page that only moves costs next to nothing, and at 17 its photos keep
        // their grain. Also beside exact text, unless that hides all of it.
        assert_eq!(finest(1500, 3_000_000), 17);
        let beside = |rows| {
            let seen = Asked(Default::default(), 1500);
            let last = seen.0.clone();
            let mut layer = Layer { surface: Some(Box::new(seen)), hz: 60, ..Default::default() };
            for i in 0..20 {
                layer.exact = vec![Rect { x: 0, y: 0, w: g.w, h: g.h * rows / 16 }];
                layer.encode(g, &[], i * 20_000_000, 3_000_000, &map).unwrap();
            }
            last.get()
        };
        assert_eq!((beside(12), beside(16)), (17, 36));
    }

    /// Codes in AV1 at the finest step it may, at so many bytes at 22.
    struct Finest(std::rc::Rc<std::cell::Cell<usize>>, usize);
    impl SurfaceEncoder for Finest {
        fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
            self.0.set(s.min_qp / 4);
            let bytes = self.1 as f32 * 2f32.powf((88. - s.min_qp as f32) / 24.);
            Ok((vec![0; bytes as usize], s.min_qp as u8))
        }
    }

    #[test]
    fn a_film_in_av1_is_finer_in_a_window_too_but_not_in_a_small_one() {
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut layer = Layer {
            surface: Some(Box::new(Finest(asked.clone(), 4_000))),
            av1: true,
            hz: 60,
            ..Default::default()
        };
        let g = Grid { w: 1920, h: 1080 };
        let mut pts = 0;
        let mut after = |tenths: usize| {
            let mut map = vec![0; g.len().div_ceil(8)];
            (0..g.len() * tenths / 10).for_each(|i| map[i / 8] |= 1 << (i % 8));
            for _ in 0..10 {
                layer.encode(g, &[], pts, 12_500_000, &map).unwrap();
                pts += 20_000_000;
            }
            asked.get()
        };
        assert_eq!(after(10), 8);
        assert_eq!(after(4), 8);
        assert!(after(2) > 14);
        assert!(after(3) < 14);
    }

    #[test]
    fn a_film_in_av1_gets_finer_in_steps_that_the_link_can_carry() {
        let steps = |rate| {
            let asked = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut layer =
                Layer { surface: Some(Box::new(Finest(asked.clone(), 4_000))), av1: true, hz: 60, ..Default::default() };
            let g = Grid { w: 1920, h: 1080 };
            let map = vec![255; g.len().div_ceil(8)];
            let mut steps = vec![];
            for i in 0..30 {
                layer.encode(g, &[], i * 16_700_000, rate, &map).unwrap();
                steps.push(asked.get());
            }
            steps.into_iter().skip_while(|&n| n > 22).collect::<Vec<_>>()
        };
        // It went from 17 to 8 in one, and at 20 Mb/s the next pictures came 50 ms later.
        let slow = steps(2_500_000);
        assert!(slow.windows(2).all(|w| w[0] <= w[1] + 2), "{slow:?}");
        assert_eq!(slow.last(), Some(&8), "{slow:?}");
        // At 100 Mb/s it's there after a few.
        let quick = steps(12_500_000);
        assert!(quick.iter().position(|&n| n == 8).is_some_and(|n| n <= 6), "{quick:?}");
    }

    #[test]
    fn a_game_in_a_window_goes_as_fine_in_av1_as_a_limit_allows_and_what_stops_is_still_owed() {
        for tenths in [4, 10] {
            let asked = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut layer =
                Layer { surface: Some(Box::new(Finest(asked.clone(), 500))), av1: true, hz: 60, limited: true, ..Default::default() };
            let g = Grid { w: 1920, h: 1080 };
            let moves = g.len() * tenths / 10;
            let mut map = vec![0; g.len().div_ceil(8)];
            (0..moves).for_each(|i| map[i / 8] |= 1 << (i % 8));
            for i in 0..30 {
                layer.encode(g, &[], i * 16_700_000, 6_000_000, &map).unwrap();
            }
            assert_eq!(asked.get(), 8);
            layer.active = (0..g.len()).map(|i| i < moves).collect();
            layer.changed = vec![false; g.len()];
            assert_eq!(layer.owed().count(), moves);
            // The repeat of the still screen is coarser than what stopped. It settles the
            // tiles, and the viewer keeps the finer picture.
            layer.still = true;
            layer.qp = 4 * SHARP_QP as u8;
            let mut repeat = vec![0; g.len().div_ceil(8)];
            layer.reveal(g, &mut repeat);
            assert_eq!((repeat.iter().any(|&b| b != 0), layer.owed().count()), (false, 0));
            // Tiles from a coarser picture do take it.
            layer.shown.fill(60);
            layer.reveal(g, &mut repeat);
            assert_eq!(repeat.iter().map(|b| b.count_ones() as usize).sum::<usize>(), moves);
            assert_eq!(layer.owed().count(), 0);
        }
    }

    #[test]
    fn something_small_between_two_pictures_of_a_film_leaves_it_as_fine() {
        // What a film with a small sign moving beside it gets, and after a pause.
        let film = |small: bool, bytes| {
            let asked = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut layer = Layer {
                surface: Some(Box::new(Finest(asked.clone(), bytes))),
                av1: true,
                hz: 60,
                ..Default::default()
            };
            let g = Grid { w: 1920, h: 1080 };
            let whole = vec![255; g.len().div_ceil(8)];
            let mut sign = vec![0; g.len().div_ceil(8)];
            sign[20] = 3;
            let mut steps = vec![];
            for i in 0..30 {
                layer.encode(g, &[], i * 33_300_000, 12_500_000, &whole).unwrap();
                steps.push(asked.get());
                if small {
                    layer.surface = Some(Box::new(Finest(asked.clone(), 400)));
                    layer.encode(g, &[], i * 33_300_000 + 16_600_000, 12_500_000, &sign).unwrap();
                    layer.surface = Some(Box::new(Finest(asked.clone(), bytes)));
                }
            }
            // After half a second nothing is known of the next picture.
            layer.encode(g, &[], 1_500_000_000, 12_500_000, &sign).unwrap();
            layer.encode(g, &[], 1_520_000_000, 12_500_000, &whole).unwrap();
            assert_eq!(asked.get(), 26);
            steps.split_off(20)
        };
        for bytes in [4_000, 12_000, 40_000] {
            assert_eq!(film(true, bytes), film(false, bytes), "{bytes}");
        }
        assert_eq!(film(true, 4_000), vec![8; 10]);
    }

    #[test]
    fn a_game_gets_more_than_a_direct_stream_where_the_link_has_room() {
        let game = |bytes, rate| {
            let asked = std::rc::Rc::new(std::cell::Cell::new(0));
            let surface: Option<Box<dyn SurfaceEncoder>> = Some(Box::new(Finest(asked.clone(), bytes)));
            let mut layer = Layer { surface, av1: true, hz: 60, ..Default::default() };
            let g = Grid { w: 1920, h: 1080 };
            for i in 0..30 {
                layer.encode(g, &vec![0; g.w * g.h * 4], i * 16_700_000, rate, &vec![255; g.len().div_ceil(8)]).unwrap();
            }
            asked.get()
        };
        // 100 Mb/s for pictures of 27 kB, a little more than a direct stream, as in the game of the comparison.
        assert!(game(27_000, 12_500_000) <= 18, "{}", game(27_000, 12_500_000));
        // Nothing changes at 30 Mb/s.
        assert!(game(27_000, 3_750_000) >= 19);
        // What costs little is as fine as under a limit.
        assert_eq!(game(4_000, 12_500_000), 8);
        assert_eq!(game(4_000, 3_750_000), 8);
    }

    #[test]
    fn a_film_under_a_moving_mouse_is_no_game() {
        let film = |mouse: bool| {
            let asked = std::rc::Rc::new(std::cell::Cell::new(0));
            let surface: Option<Box<dyn SurfaceEncoder>> = Some(Box::new(Finest(asked.clone(), 27_000)));
            let g = Grid { w: 1920, h: 1080 };
            // The mouse makes the screen change at every refresh.
            let mut layer = Layer { surface, av1: true, hz: if mouse { 60 } else { 30 }, ..Default::default() };
            for i in 0..60 {
                let now = i * 33_400_000;
                if mouse {
                    layer.came(16_700_000, 2, now - 16_700_000 * (i > 0) as u64);
                }
                layer.came(if mouse { 16_700_000 } else { 33_400_000 }, g.len(), now);
                layer.encode(g, &vec![0; g.w * g.h * 4], now, 12_500_000, &vec![255; g.len().div_ceil(8)]).unwrap();
            }
            asked.get()
        };
        assert_eq!(film(true), film(false));
    }

    #[test]
    fn so_does_a_game_in_a_window() {
        struct Coded(std::rc::Rc<std::cell::Cell<usize>>, f32);
        impl SurfaceEncoder for Coded {
            fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
                self.0.set(s.min_qp);
                // So much at step 20, and twice as much six steps finer.
                Ok((vec![0; (self.1 * 2f32.powf((20. - s.min_qp as f32) / 6.)) as usize], s.min_qp as u8))
            }
        }
        let beside = |(w, h): (usize, usize), rate| {
            let asked = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut layer = Layer { surface: Some(Box::new(Coded(asked.clone(), (w * h / 90) as f32))), hz: 60, ..Default::default() };
            let g = Grid { w: 3440, h: 1440 };
            let mut map = vec![0; g.len().div_ceil(8)];
            (0..g.len()).filter(|&i| g.rect(i).0 < w && g.rect(i).1 < h).for_each(|i| map[i / 8] |= 1 << (i % 8));
            for i in 0..30 {
                layer.encode(g, &vec![0; g.w * g.h * 4], i * 16_700_000, rate, &map).unwrap();
            }
            asked.get()
        };
        // 1920x1080 on a screen of 3440x1440, less than half of it.
        let game = |rate| beside((1920, 1080), rate);
        assert!(game(6_000_000) < game(4_000_000), "{} {}", game(6_000_000), game(4_000_000));
        // A video of a tenth of the screen beside a page stays as it was.
        assert!(beside((960, 540), 12_000_000) >= 17);
        assert!(beside((1920, 1080), 12_000_000) < 17);
    }

    #[test]
    fn a_film_costs_no_more_than_a_direct_stream_of_it() {
        // At 24 pictures a second, with far more room on the link.
        let film = |bytes, rate| {
            let asked = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut layer = Layer {
                surface: Some(Box::new(Finest(asked.clone(), bytes))),
                av1: true,
                hz: 24,
                ..Default::default()
            };
            let g = Grid { w: 1920, h: 1080 };
            let map = vec![255; g.len().div_ceil(8)];
            let mut took = vec![];
            for i in 0..24 {
                took.push(layer.encode(g, &[], i * 41_700_000, rate, &map).unwrap().len());
            }
            assert!(took[12..].iter().all(|n| *n <= 27_000.max(bytes)), "{took:?}");
            asked.get()
        };
        assert_eq!(film(8_000, 12_500_000), 13);
        assert!((19..=21).contains(&film(20_000, 12_500_000)));
        assert_eq!(film(40_000, 12_500_000), 22);
        assert_eq!(film(4_000, 1_000_000), 22);
    }

    #[test]
    fn a_photo_in_a_scrolling_page_is_fine_in_av1_where_a_limit_has_room() {
        // Two fifths of the screen move, most of it exact text.
        let photo = |limited, bytes, rate| {
            let asked = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut layer =
                Layer { surface: Some(Box::new(Finest(asked.clone(), bytes))), av1: true, hz: 60, limited, ..Default::default() };
            let g = Grid { w: 1920, h: 1080 };
            let mut map = vec![0; g.len().div_ceil(8)];
            (0..g.len() * 2 / 5).for_each(|i| map[i / 8] |= 1 << (i % 8));
            for i in 0..20 {
                layer.exact = vec![Rect { x: 0, y: 0, w: g.w, h: g.h / 4 }];
                layer.encode(g, &[], i * 16_700_000, rate, &map).unwrap();
            }
            asked.get()
        };
        assert_eq!(photo(true, 500, 2_200_000), SHARP_QP + 1);
        assert_eq!(photo(true, 8_000, 2_200_000), SHARP_QP + 6);
        assert_eq!(photo(false, 500, 2_200_000), 22);
        assert_eq!(photo(true, 500, 1_000_000), 22);
    }

    #[test]
    fn a_film_in_a_window_is_as_fine_when_a_part_of_it_stands_still() {
        // A film on two fifths of the screen, in HEVC under a limit with room.
        let film = |skips: bool, outside: bool| {
            let asked = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut layer = Layer { surface: Some(Box::new(Finest(asked.clone(), 1_000))), hz: 60, limited: true, ..Default::default() };
            let g = Grid { w: 3440, h: 1440 };
            let all = vec![255; g.len().div_ceil(8)];
            layer.encode(g, &[], 0, 2_200_000, &all).unwrap();
            layer.changed = vec![false; g.len()];
            let tiles: Vec<_> = (0..g.len())
                .filter(|&i| {
                    let (x, y, ..) = g.rect(i);
                    x < 1920 && y < 1080
                })
                .collect();
            // The rest of the screen: as sharp as it gets, or still coarse.
            for i in (0..g.len()).filter(|i| !tiles.contains(i)) {
                (layer.active[i], layer.shown[i]) = (true, if outside { 40 } else { 0 });
            }
            for i in 1..30 {
                let mut map = vec![0; g.len().div_ceil(8)];
                for (n, &t) in tiles.iter().enumerate() {
                    if !skips || n % 7 != i as usize % 7 {
                        map[t / 8] |= 1 << (t % 8);
                    }
                }
                layer.changed = (0..g.len()).map(|i| selected(&map, i)).collect();
                layer.encode(g, &[], i * 16_700_000, 2_600_000, &map).unwrap();
            }
            asked.get() * 4
        };
        assert_eq!(film(false, false), 12);
        assert_eq!(film(true, false), 12);
        assert_eq!(film(true, true), 24, "the still rest comes first");
    }

    #[test]
    fn a_page_that_stops_beside_something_small_keeps_its_claim_to_exact_text() {
        for av1 in [false, true] {
            let asked = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut layer = Layer { surface: Some(Box::new(Finest(asked.clone(), 1_000))), av1, hz: 60, limited: true, ..Default::default() };
            let g = Grid { w: 3440, h: 1440 };
            layer.encode(g, &[], 0, 2_200_000, &vec![255; g.len().div_ceil(8)]).unwrap();
            let map = |w: usize, h: usize| {
                let mut map = vec![0; g.len().div_ceil(8)];
                for i in (0..g.len()).filter(|&i| g.rect(i).0 < w && g.rect(i).1 < h) {
                    map[i / 8] |= 1 << (i % 8);
                }
                map
            };
            layer.changed = vec![false; g.len()];
            layer.active = (0..g.len()).map(|i| g.rect(i).0 < 1920 && g.rect(i).1 < 1080).collect();
            // It scrolls for a second and stops. Something small goes on.
            for i in 1..90 {
                let map = if i < 60 { map(1920, 1080) } else { map(300, 100) };
                layer.changed = (0..g.len()).map(|i| selected(&map, i)).collect();
                layer.encode(g, &[], i * 16_700_000, 2_600_000, &map).unwrap();
                if i < 60 {
                    continue;
                }
                assert_eq!(asked.get() * 4 / if av1 { 4 } else { 1 }, if av1 { 26 } else { 24 }, "{av1} {i}");
            }
            assert!(layer.owed().count() > 100, "{av1}: nobody would send the text exactly");
        }
    }

    #[test]
    fn a_cut_learns_how_large_this_encoder_makes_pictures() {
        // This one takes three times the estimate.
        let mut look = Look { detail: 5., ..Default::default() };
        let (pixels, want) = (1920 * 1080, 80_000.);
        let took = |qp: f32| (pixels as f32 * 5. * 0.0156 / 8. * 2f32.powf((38. - qp) * 0.89 / 6.) * 3.) as usize;
        assert!(took(look.qp(pixels, want)) > 230_000);
        for _ in 0..4 {
            let qp = look.qp(pixels, want);
            look.learn(pixels, took(qp), qp);
        }
        assert!((75_000..95_000).contains(&took(look.qp(pixels, want))));
    }

    #[test]
    fn a_cut_in_a_film_is_coarser_for_one_picture() {
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut layer = Layer {
            surface: Some(Box::new(Finest(asked.clone(), 30_000))),
            av1: true,
            hz: 60,
            streak: 7,
            ..Default::default()
        };
        let g = Grid { w: 1920, h: 1080 };
        let map = vec![255; g.len().div_ceil(8)];
        // Noise of some brightness, moving a little: a scene of its own.
        let scene = |light: u8, i: u32| {
            let mut seed = 7 + i;
            let mut noise = move || {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                light + (seed >> 28) as u8
            };
            (0..g.w * g.h * 4).map(|_| noise()).collect::<Vec<u8>>()
        };
        let steps: Vec<usize> = (0..24)
            .map(|i| {
                let light = if i < 12 { 40 } else { 120 };
                layer.encode(g, &scene(light, i), u64::from(i) * 16_700_000, 2_500_000, &map).unwrap();
                asked.get()
            })
            .collect();
        assert!(steps[12] >= steps[11] + 5, "{steps:?}");
        assert!(steps[13] <= steps[11] + 2, "{steps:?}");
    }

    #[test]
    fn a_cut_in_a_window_on_a_wide_screen_is_coarser_too() {
        // The film covers 42% of the screen, on a page that stands still.
        let g = Grid { w: 3440, h: 1440 };
        let cols = g.w.div_ceil(SIDE);
        let mut map = vec![0; g.len().div_ceil(8)];
        for i in (0..g.len()).filter(|i| (11..42).contains(&(i % cols)) && i / cols < 17) {
            map[i / 8] |= 1 << (i % 8);
        }
        let scene = |light: u8, seed: u32| {
            let mut seed = seed;
            (0..g.w * g.h)
                .flat_map(|n| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let film = (11 * SIDE..42 * SIDE).contains(&(n % g.w)) && n / g.w < 17 * SIDE;
                    let dark = n / g.w < 5 * SIDE; // a third of it, as in many films
                    [if film && dark { light / 8 } else if film { light + (seed >> 27) as u8 } else { 255 }; 4]
                })
                .collect::<Vec<u8>>()
        };
        for av1 in [false, true] {
            let asked = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut layer = Layer {
                surface: Some(Box::new(Finest(asked.clone(), 15_000))),
                av1,
                hz: 60,
                streak: 7,
                ..Default::default()
            };
            let steps: Vec<usize> = (0..16)
                .map(|i| {
                    let light = if i < 12 { 40 } else { 160 };
                    layer.encode(g, &scene(light, 7 + i), u64::from(i) * 16_700_000, 1_111_000, &map).unwrap();
                    asked.get()
                })
                .collect();
            // The surface keeps a quarter of the step it is asked for.
            let coarser = if av1 { 5 } else { 2 };
            assert!(steps[12] >= steps[11] + coarser, "{av1} {steps:?}");
        }
    }

    #[test]
    fn a_finer_film_leaves_room_for_the_text_over_it() {
        let g = Grid { w: 1920, h: 1080 };
        let mut p = vec![255u8; g.w * g.h * 4];
        let mut seed = 1u32;
        for px in p.chunks_exact_mut(4).take(g.w * 880).step_by(7) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            if seed >> 29 == 0 {
                px[..3].fill(0);
            }
        }
        let map = vec![255; g.len().div_ceil(8)];
        let rate = 5_000_000;
        let budget = rate as usize / 60;
        // At 22 the picture and the text just fit, at 17 they don't.
        let mut crew = crate::crew::Crew::default();
        let all = Rect { x: 0, y: 0, w: g.w, h: g.h };
        let text = crate::region::protect_text(g, &p, &[], all, (usize::MAX, usize::MAX, true), None, &mut Default::default(), &mut crew).unwrap().unwrap();
        let mut unit = vec![0; 10];
        text.attach(&mut unit, usize::MAX, &mut Default::default()).unwrap();
        let room = budget - unit.len();
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut layer = Layer {
            surface: Some(Box::new(Finest(asked.clone(), room * 8 / 10))),
            av1: true,
            regions: true,
            hz: 60,
            ..Default::default()
        };
        let film = vec![128; p.len()];
        let exact = (0..30)
            .filter(|&i| {
                let p = if i < 10 { &film } else { &p };
                layer.encode(g, p, i * 20_000_000, rate, &map).unwrap();
                assert!(i != 9 || asked.get() < 22, "{}", asked.get());
                !layer.exact.is_empty()
            })
            .count();
        assert!(exact >= 18, "{exact} of 20 pictures with exact text");
    }

    #[test]
    fn an_encoder_that_refuses_pictures_gets_coarser_ones_that_fit() {
        /// Like Apple's at 4 Mb/s: its own control stops at step 40, where a
        /// picture takes twice its share, and refuses each that has no room.
        #[derive(Default)]
        struct Apple {
            debt: isize,
            refused: std::rc::Rc<std::cell::Cell<usize>>,
        }
        impl SurfaceEncoder for Apple {
            fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
                assert!(s.min_qp <= s.max_qp);
                let share = (s.bps / 8 / s.hz.max(1)) as isize;
                self.debt = (self.debt - share).max(-share);
                if self.debt > 0 {
                    self.refused.set(self.refused.get() + 1);
                    return Ok((Vec::new(), 0));
                }
                let qp = s.min_qp.clamp(40, 51);
                let size = (17_000. * 2f32.powf((40. - qp as f32) / 6.)) as usize;
                self.debt += size as isize;
                Ok((vec![0; size], qp as u8))
            }
        }
        let refused = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut layer =
            Layer { surface: Some(Box::new(Apple { refused: refused.clone(), ..Default::default() })), hz: 60, ..Default::default() };
        let g = Grid { w: 1920, h: 1080 };
        let map = vec![255; g.len().div_ceil(8)];
        let (mut half, mut sent) = (0, 0);
        for i in 0..600 {
            if i == 300 {
                half = refused.get();
            }
            let unit = layer.encode(g, &[], i * 16_666_667, 500_000, &map).unwrap();
            sent += if i < 300 { 0 } else { unit.len() };
        }
        // Half of them were.
        assert!(refused.get() - half < 15, "{} of 300 refused", refused.get() - half);
        assert!((1_500_000..2_900_000).contains(&sent), "{sent} bytes in five seconds of 500 kB");
        // A page of text may not get that coarse.
        layer.refused.least = 51;
        layer.refused.until = 700 * 16_666_667;
        let mut few = vec![0; map.len()];
        few[0] = 255;
        layer.encode(g, &[], 601 * 16_666_667, 500_000, &few).unwrap();
    }

    #[test]
    fn a_failed_search_for_letters_keeps_the_picture() {
        struct Coded;
        impl SurfaceEncoder for Coded {
            fn encode(&mut self, _: usize, _: usize, _: bool, _: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
                Ok((vec![0; 4000], 30))
            }
        }
        let mut layer = Layer { surface: Some(Box::new(Coded)), hz: 60, ..Default::default() };
        let g = Grid { w: 1920, h: 1080 };
        let map = vec![255; g.len().div_ceil(8)];
        let unit = layer.encode_beside(g, &[], 0, 5_000_000, &map, None, Some(&|_| Err(-2))).unwrap();
        assert!(!unit.is_empty());
        assert!(layer.found.is_none() && layer.text_failed);
        let unit = layer.encode_beside(g, &[], 16_666_667, 5_000_000, &map, None, Some(&|_| panic!("on purpose"))).unwrap();
        assert!(!unit.is_empty());
        assert!(layer.found.is_none());
    }

    #[test]
    fn input_is_taken_while_the_letters_take_longer_than_the_picture() {
        let mut layer = Layer { surface: Some(Box::new(Stub(vec![4000]))), hz: 60, ..Default::default() };
        let g = Grid { w: 1920, h: 1080 };
        let map = vec![255; g.len().div_ceil(8)];
        let began = std::time::Instant::now();
        let mut last = std::time::Duration::ZERO;
        let slow = |_: &mut _| {
            std::thread::sleep(std::time::Duration::from_millis(40));
            Err(-2)
        };
        let unit = crate::beside::lend(&mut || last = began.elapsed(), || {
            layer.encode_beside(g, &[], 0, 5_000_000, &map, None, Some(&slow)).unwrap()
        });
        assert!(!unit.is_empty() && layer.text_ns > 30_000_000, "{}", layer.text_ns);
        assert!(last.as_millis() >= 30, "nothing taken after {last:?}");
    }

    #[test]
    fn a_link_with_room_to_spare_asks_for_the_quick_encoder() {
        struct Asked(std::rc::Rc<std::cell::Cell<bool>>);
        impl SurfaceEncoder for Asked {
            fn encode(&mut self, _: usize, _: usize, _: bool, s: VideoSettings, _: &[u8], _: usize) -> Result<(Vec<u8>, u8)> {
                self.0.set(s.quick);
                Ok((vec![0; 4000], 30))
            }
        }
        let asked = std::rc::Rc::new(std::cell::Cell::new(false));
        let mut layer = Layer { surface: Some(Box::new(Asked(asked.clone()))), hz: 60, ..Default::default() };
        let g = Grid { w: 1920, h: 1080 };
        let map = vec![255; g.len().div_ceil(8)];
        // 1080p needs 25 Mb/s at most: in at 50, out below 37.
        for (i, (rate, quick)) in [(20, false), (45, false), (60, true), (45, true), (30, false)].into_iter().enumerate() {
            layer.encode(g, &[], i as u64 * 20_000_000, rate * 125_000, &map).unwrap();
            assert_eq!(asked.get(), quick, "{rate} Mb/s");
        }
    }

    #[test]
    fn sustained_motion_samples_at_display_rate_after_skipped_captures() {
        let g = Grid { w: 1920, h: 1080 };
        let mut layer = Layer {
            surface: Some(Box::new(Stub(vec![4000; 2]))),
            hz: 60,
            streak: 3,
            ..Default::default()
        };
        let full = vec![255; g.len().div_ceil(8)];
        let pixels = vec![0; g.w * g.h * 4];
        layer.encode(g, &pixels, 0, 3_000_000, &full).unwrap(); // 24 Mb/s
        // A measured 30 Hz period (from skipped captures) must not slow
        // the sampling slot, or the measurement would hold itself there.
        layer.hz = 30;
        let pts = 33_333_333;
        layer.encode(g, &pixels, pts, 3_000_000, &full).unwrap();
        assert!(layer.next_pts - pts <= 16_666_667, "{}", layer.next_pts - pts);
    }

    #[test]
    fn slow_delivery_overrides_held_target_and_frame_credit() {
        let g = Grid { w: 1920, h: 1080 };
        let mut layer = Layer {
            surface: Some(Box::new(Stub(vec![1000, 156_357, 40000]))),
            hz: 60,
            ..Default::default()
        };
        let map = vec![255; g.len().div_ceil(8)];
        let pixels = vec![0; g.w * g.h * 4];
        layer.encode(g, &pixels, 0, 3_000_000, &map).unwrap();
        layer.admission = Some(32_000);
        let refused = layer
            .encode(g, &pixels, 20_000_000, 3_000_000, &map)
            .unwrap();
        assert!(refused.is_empty());
        assert!(layer.target_bps <= 512_000);
        assert_eq!(
            layer
                .encode(g, &pixels, 40_000_000, 3_000_000, &map)
                .unwrap()
                .len(),
            40_000
        );
    }

    #[test]
    fn a_picture_the_link_carries_quickly_is_never_rejected() {
        // A 400 kB scene cut at 30 Mb/s leaves in 107 ms. Rejecting it
        // would force a keyframe several times larger.
        let g = Grid { w: 1920, h: 1080 };
        let mut layer = Layer {
            surface: Some(Box::new(Stub(vec![1000, 400_000, 2000]))),
            hz: 60,
            ..Default::default()
        };
        let map = vec![255; g.len().div_ceil(8)];
        for (i, expected) in [1000, 400_000, 2000].into_iter().enumerate() {
            let frame = layer
                .encode(g, &[], i as u64 * 20_000_000, 3_750_000, &map)
                .unwrap();
            assert_eq!(frame.len(), expected);
            assert!(!layer.reset);
            assert_eq!(layer.rejections, 0);
        }
    }

    #[test]
    fn a_page_after_a_sharpened_screen_costs_what_the_link_can_carry() {
        // At 3.3 Mb/s the encoder went on at QP 34 and spent 316 kB on the
        // next page. The link needed 0.8 s for it, and a retry as long.
        #[derive(Default)]
        struct Floor(std::rc::Rc<std::cell::Cell<usize>>);
        impl SurfaceEncoder for Floor {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                s: VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                self.0.set(s.min_qp);
                Ok((vec![0; 1000], 46))
            }
        }
        let g = Grid { w: 1920, h: 1080 };
        let p = vec![0; 4 * g.w * g.h];
        let (all, none) = (vec![255; g.len().div_ceil(8)], vec![0; g.len().div_ceil(8)]);
        for (rate, repeat, qp) in [
            (412_500, false, 31),
            (412_500, true, 44),
            (12_500_000, true, 26),
        ] {
            let floor = std::rc::Rc::default();
            let mut layer = Layer {
                surface: Some(Box::new(Floor(std::rc::Rc::clone(&floor)))),
                hz: 60,
                ..Default::default()
            };
            layer.encode(g, &p, 0, rate, &all).unwrap();
            if repeat {
                layer.encode(g, &p, 1_000_000_000, rate, &none).unwrap();
            }
            layer.encode(g, &p, 2_000_000_000, rate, &all).unwrap();
            assert_eq!(floor.get(), qp, "{rate} {repeat}");
        }
    }

    #[test]
    fn a_picture_as_coarse_as_its_retry_is_never_rejected() {
        // At 131 kb/s, a 12 kB picture at QP 51 was replaced by a 37 kB key
        // picture, which froze the screen for two seconds.
        let g = Grid { w: 1920, h: 1080 };
        for (n, sent) in [(50_050, false), (50_051, true)] {
            let mut layer = Layer {
                surface: Some(Box::new(Stub(vec![1000, n]))),
                hz: 60,
                ..Default::default()
            };
            let map = vec![255; g.len().div_ceil(8)];
            let p = vec![0; 4 * g.w * g.h];
            layer.encode(g, &p, 0, 16_000, &map).unwrap();
            layer.admission = Some(8192);
            let frame = layer.encode(g, &p, 1_000_000_000, 16_000, &map).unwrap();
            assert_eq!(!frame.is_empty(), sent);
            assert_eq!(layer.reset, !sent);
        }
    }

    #[test]
    fn a_failing_encoder_ends_the_session_only_after_a_second() {
        // Fails for the pictures in `bad`. After that it must get a reset.
        struct Flaky(std::ops::Range<u64>);
        impl SurfaceEncoder for Flaky {
            fn encode(
                &mut self,
                _: usize,
                _: usize,
                _: bool,
                s: VideoSettings,
                _: &[u8],
                _: usize,
            ) -> Result<(Vec<u8>, u8)> {
                let n = s.pts / (100 * crate::MS);
                if self.0.contains(&n) {
                    return Err(-3);
                }
                assert!(n != self.0.end || s.reset, "a lost picture is followed by a key picture");
                Ok((vec![0; 1000], 26))
            }
        }
        let g = Grid { w: 1920, h: 1080 };
        let p = vec![0; 4 * g.w * g.h];
        let map = vec![255; g.len().div_ceil(8)];
        for (bad, ends) in [(0..1, None), (3..4, None), (3..12, None), (3..60, Some(13))] {
            let mut layer =
                Layer { surface: Some(Box::new(Flaky(bad.clone()))), hz: 60, ..Default::default() };
            let ended = (0..50).find(|&n| {
                let unit = layer.encode(g, &p, n * 100 * crate::MS, 12_500_000, &map);
                assert!(unit.as_ref().is_err() || unit.as_ref().unwrap().is_empty() == bad.contains(&n));
                unit.is_err()
            });
            assert_eq!(ended, ends, "{bad:?}");
        }
    }

    #[test]
    fn oversized_reset_and_hardware_retry_bypass_both_size_guards() {
        let g = Grid { w: 1920, h: 1080 };
        let mut layer = Layer {
            surface: Some(Box::new(Stub(vec![1000, 300_000, 300_001, 0, 300_001]))),
            hz: 60,
            ..Default::default()
        };
        let map = vec![255; g.len().div_ceil(8)];
        for (i, expected) in [1000, 0, 300_001, 0, 300_001].into_iter().enumerate() {
            let frame = layer
                .encode(g, &[], i as u64 * 20_000_000, 400_000, &map)
                .unwrap();
            assert_eq!(frame.len(), expected);
            assert_eq!(layer.reset, i == 1);
            assert_eq!(layer.rejections, u8::from(expected == 0));
        }
    }
}

#[cfg(test)]
#[test]
fn still_tiles_are_shown_from_the_best_picture_the_viewer_holds() {
    struct Movie(Vec<u8>);
    impl SurfaceEncoder for Movie {
        fn encode(
            &mut self,
            _: usize,
            _: usize,
            _: bool,
            _: VideoSettings,
            _: &[u8],
            _: usize,
        ) -> Result<(Vec<u8>, u8)> {
            Ok((vec![2; 100], self.0.remove(0)))
        }
    }
    // A Dock beside a game: tile 0 moves, the rest only ever hold still.
    let g = Grid { w: 256, h: 128 };
    let pixels = vec![0; g.w * g.h * 4];
    let mut layer = Layer {
        surface: Some(Box::new(Movie(vec![46, 40, 44, 26, 26]))),
        changed: vec![false; g.len()],
        ..Default::default()
    };
    let mut shown = Vec::new();
    for n in 0..5 {
        let mut map = vec![if n == 0 { 255 } else { 1 }];
        let pts = 20_000_000 * (n + 1);
        assert!(
            !layer
                .encode(g, &pixels, pts, 4_000_000, &map)
                .unwrap()
                .is_empty()
        );
        layer.changed[7] = n == 1; // damage still waiting for its own picture
        layer.reveal(g, &mut map);
        shown.push(map[0]);
    }
    // Shown again only when the picture improved.
    assert_eq!(shown, [255, 0b0111_1111, 0b1000_0001, 255, 1]);
}

/// Whatever the pace of the pictures, a viewer isn't left with a host whose
/// encoder never works. Fast ones find out by themselves, and between slow
/// ones the engine sends exact tiles meanwhile.
#[test]
fn a_viewer_never_stays_with_a_host_that_has_no_encoder() {
    use crate::{Costs, Endpoint, MAX, MS, Receiver, Rx, Sender, Tx};
    struct Broken;
    impl SurfaceEncoder for Broken {
        fn encode(
            &mut self,
            _: usize,
            _: usize,
            _: bool,
            _: VideoSettings,
            _: &[u8],
            _: usize,
        ) -> Result<(Vec<u8>, u8)> {
            Err(-3)
        }
    }
    for every in [16, 200, 1000] {
        let c = &mut Costs::default();
        let screen = crate::Stream { width: 640, height: 384, surface_id: 1 };
        let (mut tx, mut rx) = (Tx::create(&[], c).unwrap(), Rx::create(screen, c).unwrap());
        tx.start_stream(640, 384, true, true, true);
        tx.surface_encoder(Box::new(Broken), false);
        assert!(tx.start_capture(true));
        let mut pixels = vec![0u8; 640 * 384 * 4];
        let (mut seed, mut b) = (7u32, [0; MAX]);
        let ended = (0..5000).find(|ms| {
            let now = (1000 + ms) * MS;
            if ms % every == 0 {
                for p in pixels.as_chunks_mut::<4>().0 {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *p = seed.to_le_bytes();
                }
                let info = crate::Frame {
                    width: 640,
                    height: 384,
                    stride: 2560,
                    format: crate::BGRA8,
                    colour: crate::SRGB,
                    capture_ns: now,
                    cursor: crate::Cursor::default(),
                };
                let dirty = [crate::Rect { x: 0, y: 0, width: 640, height: 384 }];
                tx.frame(now, crate::Capture { info: &info, pixels: &pixels, dirty: &dirty }, c).unwrap();
            }
            for _ in 0..50 {
                match tx.poll(now, &mut b, c) {
                    Ok(0) => break,
                    Ok(n) => rx.packet(now, &b[..n], 0, c).unwrap(),
                    Err(_) => return true,
                }
            }
            while let Ok(n @ 1..) = rx.poll(now, &mut b, c) {
                tx.packet(now, &b[..n], 0, c).unwrap();
            }
            false
        });
        assert!(ended.is_some_and(|ms| (900..1200).contains(&ms)), "a picture every {every} ms: {ended:?}");
    }
}
