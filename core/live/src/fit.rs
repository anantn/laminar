//! The desktop a viewer without a keyboard and mouse asks a host for: a
//! phone, a tablet, a folding phone, the Steam Deck or a TV. One rule for all
//! of them, so every host draws the same desktop for the same screen.
//!
//! Keep the viewer's own shape, so the picture fills it with no black bars,
//! and grow it until the short side has at least 768 points and the long side
//! at least 1,024, enough for a real desktop. Never grow past 2× the viewer's
//! own points (1.5× with "Larger text"), or text gets too small to read. The
//! host draws it at 2× pixels when the viewer's screen is that sharp.
//!
//! When the screen's shape is within 6% of a common desktop size (16:10,
//! 16:9, 4:3 or 5:4, either way up), ask for that size instead: every host
//! has it as a mode, games list it, and the black it costs is a thin band.
//! A Duo then asks for the same size folded and open, so folding it keeps the
//! session as it is (snap to a reasonable resolution).
//!
//! The answer goes in the offer's existing width, height and scale: width and
//! height in pixels, scale in pixels per point, so points are width / scale.
//! Older hosts that ignore scale still get the right shape and fewer pixels.

/// The desktop to ask for, in pixels, and its pixels per point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Desktop {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
}

const SHORT: f64 = 768.0;
const LONG: f64 = 1024.0;
/// Area the offer allows (3840×2160).
const AREA: f64 = 3840.0 * 2160.0;
const SIDE: f64 = 3840.0;

/// Common desktop sizes, landscape, all in steps of 8.
const COMMON: [(f64, f64); 12] = [
    (1024.0, 768.0), (1280.0, 720.0), (1280.0, 800.0), (1280.0, 960.0), (1280.0, 1024.0),
    (1360.0, 768.0), (1600.0, 1200.0), (1920.0, 1080.0), (1920.0, 1200.0), (2560.0, 1440.0),
    (2560.0, 1600.0), (3840.0, 2160.0),
];
/// The most of the screen a common size may leave black.
const LOSS: f64 = 0.06;

/// The common size nearest the grown desktop `w` x `h` (points), turned the
/// same way: its shape within LOSS of the screen's, not smaller than the rule
/// asks (768 and 1,024, or the screen's own size when that is less), and at
/// most 5% past the growth ceiling. None when no common size fits.
fn common(w: f64, h: f64, own_w: f64, own_h: f64, ceiling: f64) -> Option<(f64, f64)> {
    let (r, short, long) = (w / h, w.min(h), w.max(h));
    let mut best: Option<(f64, f64, (f64, f64))> = None;
    for (a, b) in COMMON {
        let (cw, ch) = if w >= h { (a, b) } else { (b, a) };
        let loss = 1.0 - (cw / ch / r).min(r * ch / cw);
        let fits = cw.min(ch) >= SHORT.min(short) - 0.5 && cw.max(ch) >= LONG.min(long) - 0.5;
        let near = cw <= own_w * ceiling * 1.05 + 0.5 && ch <= own_h * ceiling * 1.05 + 0.5;
        if loss > LOSS || !fits || !near {
            continue;
        }
        // The closest shape first, then the size nearest the grown one.
        // in steps of half a percent, so a rounding doesn't pick a far size.
        let key = ((loss * 200.0).round(), ((cw * ch) / (w * h)).ln().abs());
        if best.is_none_or(|(_, _, k)| key < k) {
            best = Some((cw, ch, key));
        }
    }
    best.map(|(cw, ch, _)| (cw, ch))
}

/// `width` and `height` are the viewer's picture area in its own points,
/// `device_scale` its pixels per point (3 on an iPhone, 1 on the Deck).
pub fn desktop(width: f64, height: f64, device_scale: f64, larger_text: bool) -> Desktop {
    let (w, h) = (width.max(1.0), height.max(1.0));
    let (short, long) = (w.min(h), w.max(h));
    let ceiling = if larger_text { 1.5 } else { 2.0 };
    let grow = (SHORT / short).max(LONG / long).clamp(1.0, ceiling);
    let mut scale: u32 = if device_scale >= 2.0 { 2 } else { 1 };
    // Only a desktop that has to grow anyway: a screen large enough by
    // itself (an iPad Pro) keeps its own size, pixel for pixel.
    let snapped = if grow > 1.0 { common(w * grow, h * grow, w, h, ceiling) } else { None };
    let (w, h, grow) = match snapped {
        Some((cw, ch)) => (cw, ch, 1.0),
        None => (w, h, grow),
    };
    loop {
        // Pixel sizes in steps of 8, which every host's modes accept.
        let step = 8.0 / scale as f64;
        let pw = ((w * grow / step).round() * step).max(step);
        let ph = ((h * grow / step).round() * step).max(step);
        let (px, py) = (pw * scale as f64, ph * scale as f64);
        if scale == 1 || (px * py <= AREA && px.max(py) <= SIDE) {
            let fit = (AREA / (px * py)).sqrt().min(SIDE / px.max(py)).min(1.0);
            let snap = |v: f64| (((v * fit) / 8.0).floor() * 8.0).max(8.0) as u32;
            return Desktop { width: snap(px), height: snap(py), scale };
        }
        scale = 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn points(d: Desktop) -> (u32, u32) {
        (d.width / d.scale, d.height / d.scale)
    }
    // The viewer's picture area in points: the screen less a 17 pt margin at
    // the top and sides and the bar's strip at the bottom (67 pt to the edge).
    const CASES: [(&str, f64, f64, f64, u32, u32); 12] = [
        ("Duo closed, upright", 432.0, 594.0, 3.0, 768, 1024),
        ("Duo closed, sideways", 644.0, 382.0, 3.0, 1280, 800),
        ("Duo open, upright", 635.0, 867.0, 3.0, 768, 1024),
        ("Duo open, sideways", 917.0, 585.0, 3.0, 1280, 800),
        ("Duo half open, laptop", 635.0, 391.0, 3.0, 1280, 800),
        ("Duo half open, book", 441.0, 585.0, 3.0, 768, 1024),
        ("iPhone 18 Pro, sideways", 840.0, 318.0, 3.0, 1680, 636),
        ("iPhone 18 Pro, upright", 368.0, 790.0, 3.0, 736, 1580),
        ("Pixel 10, sideways", 889.0, 328.0, 2.625, 1780, 656),
        ("Galaxy S25, upright", 326.0, 696.0, 3.0, 652, 1392),
        ("Steam Deck", 1280.0, 800.0, 1.0, 1280, 800),
        ("Apple TV", 1920.0, 1080.0, 1.0, 1920, 1080),
    ];
    #[test]
    fn table() {
        for (name, w, h, s, pw, ph) in CASES {
            let d = desktop(w, h, s, false);
            assert_eq!(points(d), (pw, ph), "{name}: {d:?}");
            assert_eq!(d.scale, if s >= 2.0 { 2 } else { 1 }, "{name}");
            assert!(d.width % 8 == 0 && d.height % 8 == 0, "{name}: {d:?}");
            let (pw, ph) = (pw as f64, ph as f64);
            let snapped = COMMON.iter().any(|&(a, b)| (a, b) == (pw, ph) || (b, a) == (pw, ph));
            let shape = (pw / ph) / (w / h);
            let loss = 1.0 - shape.min(1.0 / shape);
            assert!(loss < if snapped { LOSS } else { 0.012 }, "{name}: shape off by {shape}");
        }
    }
    #[test]
    fn folding_keeps_the_size() {
        // The Duo asks for the same desktop folded and open, each way up.
        assert_eq!(desktop(644.0, 382.0, 3.0, false), desktop(917.0, 585.0, 3.0, false));
        assert_eq!(desktop(432.0, 594.0, 3.0, false), desktop(635.0, 867.0, 3.0, false));
    }
    #[test]
    fn a_large_enough_screen_keeps_its_own_size() {
        // An iPad Pro, sideways, after the margin and the strip: near 4:3, but
        // it needs no growing, so no common size stretches it.
        assert_eq!(points(desktop(1342.0, 948.0, 2.0, false)), (1344, 948));
    }
    #[test]
    fn larger_text_grows_less() {
        for (name, w, h, s, _, _) in CASES {
            let (big, normal) = (desktop(w, h, s, true), desktop(w, h, s, false));
            assert!(points(big).0 <= points(normal).0, "{name}");
            assert!(points(big).0 as f64 <= (w * 1.5).max(w) + 8.0, "{name}: {big:?}");
        }
        assert_eq!(points(desktop(951.0, 635.0, 3.0, true)), (1152, 768));
        assert_eq!(points(desktop(594.0, 432.0, 3.0, true)), (892, 648));
    }
    #[test]
    fn within_the_offer() {
        for (w, h) in [(2000.0, 1200.0), (100.0, 3000.0), (3840.0, 2160.0)] {
            let d = desktop(w, h, 3.0, false);
            assert!(d.width as u64 * d.height as u64 <= 3840 * 2160 && d.width.max(d.height) <= 3840, "{d:?}");
        }
    }
}
