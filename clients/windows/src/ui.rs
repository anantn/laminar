//! UI v1 ("Still water"): tokens, text, shapes and the flow-mark.
//! Layout works in logical pixels; the painter scales by the display.
use anyhow::Result;
use sdl3::{
    pixels::{Color, FColor, PixelFormat},
    render::{BlendMode, FPoint, FRect, Texture, TextureCreator, Vertex, VertexIndices, WindowCanvas},
    video::WindowContext,
};
use std::collections::HashMap;

pub const ABYSS: Color = Color::RGB(0x05, 0x0E, 0x26);
pub const SURFACE: Color = Color::RGB(0x0C, 0x18, 0x33);
pub const RAISED: Color = Color::RGB(0x13, 0x21, 0x3F);
pub const LINE: Color = Color::RGB(0x22, 0x32, 0x5A);
pub const MIST: Color = Color::RGB(0xE6, 0xEE, 0xF7);
pub const HAZE: Color = Color::RGB(0x93, 0xA3, 0xC2);
pub const FLOW: Color = Color::RGB(0x3E, 0xE6, 0xDA);
pub const AMBER: Color = Color::RGB(0xF5, 0xB9, 0x4A);
pub const CORAL: Color = Color::RGB(0xFF, 0x7A, 0x6B);
pub const OVERLAY: Color = Color::RGBA(5, 14, 38, 184);
pub const OVERLAY_STRONG: Color = Color::RGBA(12, 24, 51, 235);

thread_local! {
    /// The desktop is light, and one of the app's own pages is drawn. What lies over a stream stays dark.
    static LIGHT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn light(on: bool) {
    LIGHT.set(on);
}

/// The colour for a light desktop, where it differs.
pub fn themed(c: Color) -> Color {
    if !LIGHT.get() { return c; }
    let to = match (c.r, c.g, c.b) {
        (0x05, 0x0E, 0x26) => (0xF4, 0xF6, 0xFA), // ABYSS
        (0x0C, 0x18, 0x33) => (0xFF, 0xFF, 0xFF), // SURFACE
        (0x13, 0x21, 0x3F) => (0xE6, 0xEA, 0xF1), // RAISED
        (0x22, 0x32, 0x5A) => (0xDC, 0xE1, 0xEA), // LINE
        (0xE6, 0xEE, 0xF7) => (0x0C, 0x18, 0x33), // MIST
        (0x93, 0xA3, 0xC2) => (0x56, 0x64, 0x7E), // HAZE
        (0x3E, 0xE6, 0xDA) => (0x0B, 0x8C, 0x99), // FLOW
        (0xF5, 0xB9, 0x4A) | (0xE0, 0xA3, 0x3A) => (0xB7, 0x79, 0x0F), // AMBER, ROUGH
        (0xFF, 0x7A, 0x6B) => (0xD9, 0x48, 0x38), // CORAL
        (0x3F, 0xB2, 0x7F) => (0x1F, 0x8A, 0x5B), // WELL
        (0xE5, 0x60, 0x5A) => (0xC9, 0x2A, 0x1E), // TROUBLE
        same => same,
    };
    Color::RGBA(to.0, to.1, to.2, c.a)
}

pub fn alpha(c: Color, a: f32) -> Color {
    Color::RGBA(c.r, c.g, c.b, (c.a as f32 * a) as u8)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Ready,
    Connecting,
    Streaming,
    Adapting,
    Reconnecting,
    Lost,
    Asleep,
}
impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Ready => tr!("Ready"),
            State::Connecting => tr!("Connecting…"),
            State::Streaming => tr!("Connected"),
            State::Adapting => tr!("Adapting"),
            State::Reconnecting => tr!("Reconnecting…"),
            State::Lost => tr!("Lost"),
            State::Asleep => tr!("Asleep"),
        }
    }
    /// Only Connected is written in flow; every other word is haze.
    pub fn word_color(self) -> Color {
        if self == State::Streaming { FLOW } else { HAZE }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Font {
    Ui(u16),
    Semi(u16),
    Mono(u16),
}

/// What a cached shape is: any numbers that tell it from the others.
pub type Named = [u32; 5];

/// The outline of frosted glass.
#[derive(Clone, Copy)]
pub enum Cut {
    /// A rounded rectangle, by its corner.
    Corner(f32),
    /// The space between two circles, by their radii; between two directions
    /// (radians from straight up, clockwise, to the middles of its round
    /// ends), or all round.
    Ring(f32, f32, Option<(f32, f32)>),
}

pub struct Painter<'a> {
    creator: &'a TextureCreator<WindowContext>,
    cache: HashMap<(String, Font), (Texture<'a>, f32, f32)>,
    /// Flow-mark texture and per-wave coverage, by pixel height.
    marks: HashMap<u32, (Texture<'a>, [Vec<u8>; 4])>,
    /// Bar icons (clients/icons, shared with every client), by name and pixel size.
    icons: HashMap<(&'static str, u32), Texture<'a>>,
    /// Frosted-glass textures, by pixel size.
    frost: HashMap<(u32, u32), (Texture<'a>, (i32, i32, u32), f32)>,
    /// Smooth shapes that aren't rounded rectangles, by name: the texture and
    /// where it lies from the shape's middle, in pixels.
    shapes: HashMap<Named, (Texture<'a>, i32, i32)>,
    /// Time spent on frosted glass in the last draw, in microseconds.
    pub frost_us: u64,
    pub k: f32,
    pub t: f32,
}

impl<'a> Painter<'a> {
    pub fn new(creator: &'a TextureCreator<WindowContext>, k: f32) -> Self {
        Self { creator, cache: HashMap::new(), marks: HashMap::new(), icons: HashMap::new(), frost: HashMap::new(), shapes: HashMap::new(), frost_us: 0, k, t: 0. }
    }

    fn ensure(&mut self, s: &str, f: Font) -> Result<Option<(String, Font)>> {
        if s.is_empty() {
            return Ok(None);
        }
        let key = (s.to_owned(), f);
        if !self.cache.contains_key(&key) {
            if self.cache.len() > 400 {
                self.cache.clear();
            }
            let Some((pixels, w, h)) = raster(s, f, self.k) else { return Ok(None) };
            let mut t = self.creator.create_texture_static(PixelFormat::ARGB8888, w, h)?;
            t.update(None, &pixels, 4 * w as usize)?;
            t.set_blend_mode(BlendMode::Blend);
            self.cache.insert(key.clone(), (t, w as f32 / self.k, h as f32 / self.k));
        }
        Ok(Some(key))
    }

    /// Width and line height of `s`, in logical pixels.
    pub fn measure(&mut self, s: &str, f: Font) -> Result<(f32, f32)> {
        Ok(match self.ensure(s, f)? {
            Some(key) => {
                let g = &self.cache[&key];
                (g.1, g.2)
            }
            None => fallback_size(s, f),
        })
    }

    /// Draws `s` with its top-left at (x, y); returns its width.
    pub fn text(
        &mut self,
        c: &mut WindowCanvas,
        s: &str,
        x: f32,
        y: f32,
        f: Font,
        color: Color,
    ) -> Result<f32> {
        let k = self.k;
        // Every platform rasterises real text (a Noto Sans subset ships for
        // machines without system fonts); nothing to draw means an empty string.
        let Some(key) = self.ensure(s, f)? else { return Ok(0.) };
        let (t, w, h) = self.cache.get_mut(&key).unwrap();
        super::reader::text(FRect::new(x, y, *w, *h), s, f);
        let color = themed(color);
        t.set_color_mod(color.r, color.g, color.b);
        t.set_alpha_mod(color.a);
        c.copy(t, None, FRect::new((x * k).round(), (y * k).round(), *w * k, *h * k))?;
        Ok(*w)
    }

    pub fn center_text(
        &mut self,
        c: &mut WindowCanvas,
        s: &str,
        cx: f32,
        y: f32,
        f: Font,
        color: Color,
    ) -> Result<()> {
        let (w, _) = self.measure(s, f)?;
        self.text(c, s, cx - w / 2., y, f, color)?;
        Ok(())
    }

    pub fn fill(&self, c: &mut WindowCanvas, pts: &[(f32, f32)], color: Color) -> Result<()> {
        let k = self.k;
        let fc: FColor = themed(color).into();
        let (sx, sy) = pts.iter().fold((0., 0.), |a, p| (a.0 + p.0, a.1 + p.1));
        let n = pts.len() as f32;
        let mut v = vec![Vertex {
            position: FPoint::new(sx / n * k, sy / n * k),
            color: fc,
            tex_coord: FPoint::new(0., 0.),
        }];
        v.extend(pts.iter().map(|p| Vertex {
            position: FPoint::new(p.0 * k, p.1 * k),
            color: fc,
            tex_coord: FPoint::new(0., 0.),
        }));
        let m = pts.len() as u32;
        let idx: Vec<u32> = (0..m).flat_map(|i| [0, 1 + i, 1 + (i + 1) % m]).collect();
        c.set_blend_mode(BlendMode::Blend);
        c.render_geometry(&v, None, VertexIndices::U32(&idx))?;
        Ok(())
    }

    /// A tick `size` wide, its middle at `y`.
    pub fn tick(&self, c: &mut WindowCanvas, x: f32, y: f32, size: f32, color: Color) -> Result<()> {
        let (t, s) = (size * 0.13, size / 2.);
        let (a, b, d) = ((x, y), (x + s * 0.7, y + s * 0.7), (x + size, y - s * 0.75));
        for ((ax, ay), (bx, by)) in [(a, b), (b, d)] {
            let l = (bx - ax).hypot(by - ay);
            let (nx, ny) = ((by - ay) / l * t / 2., (ax - bx) / l * t / 2.);
            self.fill(c, &[(ax + nx, ay + ny), (bx + nx, by + ny), (bx - nx, by - ny), (ax - nx, ay - ny)], color)?;
        }
        self.circle(c, b.0, b.1, t / 2., color)
    }
    pub fn rrect(&self, c: &mut WindowCanvas, r: FRect, radius: f32, color: Color) -> Result<()> {
        let rad = radius.min(r.w / 2.).min(r.h / 2.);
        let mut pts = vec![];
        let corners = [
            (r.x + r.w - rad, r.y + rad, -90f32),
            (r.x + r.w - rad, r.y + r.h - rad, 0.),
            (r.x + rad, r.y + r.h - rad, 90.),
            (r.x + rad, r.y + rad, 180.),
        ];
        for (cx, cy, start) in corners {
            for i in 0..=8 {
                let a = (start + i as f32 * 90. / 8.).to_radians();
                pts.push((cx + rad * a.cos(), cy + rad * a.sin()));
            }
        }
        self.fill(c, &pts, color)
    }

    /// The outline of a rounded rectangle, `width` thick, inside `r`.
    pub fn ring(&self, c: &mut WindowCanvas, r: FRect, radius: f32, width: f32, color: Color) -> Result<()> {
        let path = |r: FRect, radius: f32| {
            let rad = radius.min(r.w / 2.).min(r.h / 2.).max(0.);
            let corners = [
                (r.x + r.w - rad, r.y + rad, -90f32),
                (r.x + r.w - rad, r.y + r.h - rad, 0.),
                (r.x + rad, r.y + r.h - rad, 90.),
                (r.x + rad, r.y + rad, 180.),
            ];
            let mut pts = vec![];
            for (cx, cy, start) in corners {
                for i in 0..=8 {
                    let a = (start + i as f32 * 90. / 8.).to_radians();
                    pts.push((cx + rad * a.cos(), cy + rad * a.sin()));
                }
            }
            pts
        };
        let outer = path(r, radius);
        let inner = path(FRect::new(r.x + width, r.y + width, r.w - 2. * width, r.h - 2. * width), radius - width);
        let k = self.k;
        let fc: FColor = themed(color).into();
        let vert = |p: &(f32, f32)| Vertex { position: FPoint::new(p.0 * k, p.1 * k), color: fc, tex_coord: FPoint::new(0., 0.) };
        let mut v: Vec<Vertex> = outer.iter().map(vert).collect();
        v.extend(inner.iter().map(vert));
        let m = outer.len() as u32;
        // One triangle of each piece, then the other: SDL 3.4.2 without a graphics
        // card crashes on two in a row that form a rectangle and have no texture.
        let next = |i| (i + 1) % m;
        let outside = (0..m).flat_map(|i| [i, next(i), m + i]);
        let idx: Vec<u32> = outside.chain((0..m).flat_map(|i| [next(i), m + next(i), m + i])).collect();
        c.set_blend_mode(BlendMode::Blend);
        c.render_geometry(&v, None, VertexIndices::U32(&idx))?;
        Ok(())
    }

    /// A rounded rectangle with a 1 px border.
    pub fn card(
        &self,
        c: &mut WindowCanvas,
        r: FRect,
        radius: f32,
        fill: Color,
        border: Color,
    ) -> Result<()> {
        self.rrect(c, r, radius, border)?;
        let b = 1.;
        self.rrect(c, FRect::new(r.x + b, r.y + b, r.w - 2. * b, r.h - 2. * b), radius - b, fill)
    }

    pub fn circle(&self, c: &mut WindowCanvas, x: f32, y: f32, r: f32, color: Color) -> Result<()> {
        let pts: Vec<_> = (0..32)
            .map(|i| {
                let a = i as f32 / 32. * std::f32::consts::TAU;
                (x + r * a.cos(), y + r * a.sin())
            })
            .collect();
        self.fill(c, &pts, color)
    }

    /// The flow-mark: the icon's four filled waves in a 40x30 box, `height` tall.
    /// Frosted glass like the phone strip's: the picture under `r`, blurred
    /// and darkened, inside a rounded shape with a fine light rim (brighter at
    /// the top and bottom), every edge antialiased. Reads back only this small
    /// area. Returns false if the picture can't be read; draw flat glass then.
    pub fn frosted(&mut self, c: &mut WindowCanvas, r: FRect, cut: Cut, fade: f32) -> Result<bool> {
        let t0 = std::time::Instant::now();
        let k = self.k;
        let (ow, oh) = c.output_size()?;
        let (bx0, by0, bx1, by1) = (r.x, r.y, r.x + r.w, r.y + r.h);
        let x0 = (bx0 * k).floor().max(0.) as i32;
        let y0 = (by0 * k).floor().max(0.) as i32;
        let x1 = (bx1 * k).ceil().min(ow as f32) as i32;
        let y1 = (by1 * k).ceil().min(oh as f32) as i32;
        let (w, h) = ((x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32);
        // The picture under the glass is read at most 15 times a second: the
        // blur hides the difference, and each read waits for the card.
        let fresh = (x0, y0, (fade * 1000.) as u32 + if matches!(cut, Cut::Ring(..)) { 1 << 16 } else { 0 });
        if let Some((t, at, when)) = self.frost.get(&(w, h))
            && *at == fresh
            && self.t - *when < 1. / 15.
            && self.t >= *when
        {
            c.copy(t, None, FRect::new(x0 as f32, y0 as f32, w as f32, h as f32))?;
            return Ok(true);
        }
        let Ok(shot) = c.read_pixels(Some(sdl3::rect::Rect::new(x0, y0, w, h))) else { return Ok(false) };
        let Ok(shot) = shot.convert_format(PixelFormat::ABGR8888) else { return Ok(false) };
        let pitch = shot.pitch() as usize;
        let src: Vec<[f32; 3]> = shot.with_lock(|b| {
            (0..(w * h) as usize)
                .map(|i| {
                    let (x, y) = (i % w as usize, i / w as usize);
                    let o = y * pitch + x * 4;
                    [b[o] as f32, b[o + 1] as f32, b[o + 2] as f32]
                })
                .collect()
        });
        // Blur: a quarter-size copy, box-blurred twice, read back bilinearly.
        let q = 4usize;
        let (sw, sh) = ((w as usize).div_ceil(q).max(1), (h as usize).div_ceil(q).max(1));
        let mut small = vec![[0f32; 3]; sw * sh];
        let mut count = vec![0f32; sw * sh];
        for (i, px) in src.iter().enumerate() {
            let (x, y) = (i % w as usize / q, i / w as usize / q);
            let j = y * sw + x;
            for ch in 0..3 {
                small[j][ch] += px[ch];
            }
            count[j] += 1.;
        }
        for (px, n) in small.iter_mut().zip(&count) {
            for v in px.iter_mut() {
                *v /= n.max(1.);
            }
        }
        for _ in 0..2 {
            let mut out = small.clone();
            for y in 0..sh {
                for x in 0..sw {
                    let mut acc = [0f32; 3];
                    let mut n = 0.;
                    for dy in -2i32..=2 {
                        for dx in -2i32..=2 {
                            let (sx, sy) = ((x as i32 + dx).clamp(0, sw as i32 - 1), (y as i32 + dy).clamp(0, sh as i32 - 1));
                            let p = small[sy as usize * sw + sx as usize];
                            for ch in 0..3 {
                                acc[ch] += p[ch];
                            }
                            n += 1.;
                        }
                    }
                    out[y * sw + x] = [acc[0] / n, acc[1] / n, acc[2] / n];
                }
            }
            small = out;
        }
        let sample = |fx: f32, fy: f32| -> [f32; 3] {
            let fx = (fx / q as f32 - 0.5).clamp(0., sw as f32 - 1.);
            let fy = (fy / q as f32 - 0.5).clamp(0., sh as f32 - 1.);
            let (ix, iy) = (fx.floor() as usize, fy.floor() as usize);
            let (jx, jy) = ((ix + 1).min(sw - 1), (iy + 1).min(sh - 1));
            let (ax, ay) = (fx - ix as f32, fy - iy as f32);
            let mut o = [0f32; 3];
            for ch in 0..3 {
                let top = small[iy * sw + ix][ch] * (1. - ax) + small[iy * sw + jx][ch] * ax;
                let bot = small[jy * sw + ix][ch] * (1. - ax) + small[jy * sw + jx][ch] * ax;
                o[ch] = top * (1. - ay) + bot * ay;
            }
            o
        };
        // Shape: in device pixels, with coverage.
        let (rx, ry, rw, rh) = (r.x * k - x0 as f32, r.y * k - y0 as f32, r.w * k, r.h * k);
        let rad = match cut {
            Cut::Corner(radius) => (radius * k).min(rw / 2.).min(rh / 2.),
            Cut::Ring(..) => 0.,
        };
        let sdf = |px: f32, py: f32, inset: f32| -> f32 {
            let (cx, cy) = (rx + rw / 2., ry + rh / 2.);
            if let Cut::Ring(inner, outer, ends) = cut {
                let (x, y, mid, half) = (px - cx, py - cy, (inner + outer) / 2. * k, (outer - inner) / 2. * k);
                let on = |a: f32| (x - mid * a.sin()).hypot(y + mid * a.cos());
                let off = match ends {
                    Some((a, b)) if (x.atan2(-y) - a).rem_euclid(std::f32::consts::TAU) > b - a => on(a).min(on(b)),
                    _ => (x.hypot(y) - mid).abs(),
                };
                return off - half + inset;
            }
            let (hx, hy) = (rw / 2., rh / 2.);
            let qx = (px - cx).abs() - (hx - rad);
            let qy = (py - cy).abs() - (hy - rad);
            let outside = (qx.max(0.).powi(2) + qy.max(0.).powi(2)).sqrt();
            let body = outside + qx.max(qy).min(0.) - rad;
            body + inset
        };
        let line = k.max(1.);
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let d = sdf(px, py, 0.);
                let cover = (0.5 - d).clamp(0., 1.);
                if cover <= 0. {
                    continue;
                }
                let b = sample(px, py);
                // Darkened, a little desaturated: dark glass.
                let lum = 0.3 * b[0] + 0.59 * b[1] + 0.11 * b[2];
                let mut col = [0f32; 3];
                for ch in 0..3 {
                    col[ch] = (b[ch] * 0.7 + lum * 0.3) * 0.34 + 26.;
                }
                // The rim: a fine light edge, brighter where it faces up or down.
                let ring = ((0.5 - d).clamp(0., 1.) - (0.5 - sdf(px, py, line)).clamp(0., 1.)).max(0.);
                let vertical = ((py - (ry + rh / 2.)).abs() / (rh / 2.)).clamp(0., 1.);
                let rim = ring * (0.10 + 0.22 * vertical * vertical);
                for ch in 0..3 {
                    col[ch] = col[ch] * (1. - rim) + 255. * rim;
                }
                let i = (y * w as usize + x) * 4;
                pixels[i] = col[0].min(255.) as u8;
                pixels[i + 1] = col[1].min(255.) as u8;
                pixels[i + 2] = col[2].min(255.) as u8;
                pixels[i + 3] = (cover * fade * 255.) as u8;
            }
        }
        if !self.frost.contains_key(&(w, h)) {
            if self.frost.len() > 16 {
                self.frost.clear();
            }
            let mut t = self.creator.create_texture_streaming(PixelFormat::ABGR8888, w, h)?;
            t.set_blend_mode(BlendMode::Blend);
            self.frost.insert((w, h), (t, fresh, self.t));
        }
        let now = self.t;
        let (t, at, when) = self.frost.get_mut(&(w, h)).unwrap();
        (*at, *when) = (fresh, now);
        t.update(None, &pixels, 4 * w as usize)?;
        c.copy(t, None, FRect::new(x0 as f32, y0 as f32, w as f32, h as f32))?;
        self.frost_us += t0.elapsed().as_micros() as u64;
        Ok(true)
    }

    /// Polygons as one shape round (x, y), every edge smooth. Where they
    /// overlap is outside. `name` tells the shape from others.
    pub fn shape(&mut self, c: &mut WindowCanvas, name: Named, polys: impl FnOnce() -> Vec<Vec<(f32, f32)>>, (x, y): (f32, f32), color: Color) -> Result<()> {
        let k = self.k;
        if !self.shapes.contains_key(&name) {
            let lines: Vec<[f32; 4]> = polys()
                .iter()
                .flat_map(|p| (0..p.len()).map(|i| (p[i], p[(i + 1) % p.len()])))
                .map(|(a, b)| [a.0 * k, a.1 * k, b.0 * k, b.1 * k])
                .collect();
            let end = |i: usize, f: fn(f32, f32) -> f32| lines.iter().map(|l| l[i]).reduce(f).unwrap_or(0.);
            let (x0, y0) = (end(0, f32::min).floor() as i32 - 1, end(1, f32::min).floor() as i32 - 1);
            let (w, h) = ((end(0, f32::max).ceil() as i32 + 1 - x0).max(1), (end(1, f32::max).ceil() as i32 + 1 - y0).max(1));
            let mut pixels = vec![255u8; (w * h * 4) as usize];
            for j in 0..h {
                for i in 0..w {
                    let (px, py) = ((x0 + i) as f32 + 0.5, (y0 + j) as f32 + 0.5);
                    let (mut near, mut inside) = (f32::MAX, false);
                    for &[ax, ay, bx, by] in &lines {
                        let (dx, dy) = (bx - ax, by - ay);
                        let t = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy).max(1e-9)).clamp(0., 1.);
                        near = near.min((px - ax - t * dx).powi(2) + (py - ay - t * dy).powi(2));
                        if (ay > py) != (by > py) && px < ax + (py - ay) / dy * dx {
                            inside = !inside;
                        }
                    }
                    let d = near.sqrt();
                    pixels[((j * w + i) * 4 + 3) as usize] = ((if inside { 0.5 + d } else { 0.5 - d }).clamp(0., 1.) * 255.) as u8;
                }
            }
            let mut t = self.creator.create_texture_static(PixelFormat::ABGR8888, w as u32, h as u32)?;
            t.update(None, &pixels, 4 * w as usize)?;
            t.set_blend_mode(BlendMode::Blend);
            if self.shapes.len() > 160 {
                self.shapes.clear();
            }
            self.shapes.insert(name, (t, x0, y0));
        }
        let (t, x0, y0) = self.shapes.get_mut(&name).unwrap();
        let color = themed(color);
        t.set_color_mod(color.r, color.g, color.b);
        t.set_alpha_mod(color.a);
        let (w, h) = (t.width() as f32, t.height() as f32);
        c.copy(t, None, FRect::new((x * k).round() + *x0 as f32, (y * k).round() + *y0 as f32, w, h))?;
        Ok(())
    }

    /// One of the shared bar icons, `size` logical pixels square, centred on (x, y).
    pub fn icon(&mut self, c: &mut WindowCanvas, name: &'static str, x: f32, y: f32, size: f32, color: Color) -> Result<()> {
        let px = (size * self.k).round().max(4.) as u32;
        if !self.icons.contains_key(&(name, px)) {
            let pixels = icon_pixels(name, px);
            let mut t = self.creator.create_texture_static(PixelFormat::ABGR8888, px, px)?;
            t.update(None, &pixels, 4 * px as usize)?;
            t.set_blend_mode(BlendMode::Blend);
            self.icons.insert((name, px), t);
        }
        let t = self.icons.get_mut(&(name, px)).unwrap();
        let color = themed(color);
        t.set_color_mod(color.r, color.g, color.b);
        t.set_alpha_mod(color.a);
        let (cx, cy) = ((x * self.k).round(), (y * self.k).round());
        c.copy(t, None, FRect::new(cx - (px / 2) as f32, cy - (px / 2) as f32, px as f32, px as f32))?;
        Ok(())
    }

    pub fn mark(&mut self, c: &mut WindowCanvas, x: f32, y: f32, height: f32, state: State) -> Result<()> {
        let h = (height * self.k).round().max(4.) as u32;
        let w = (h as f32 * 4. / 3.).ceil() as u32;
        if !self.marks.contains_key(&h) {
            let mut t = self.creator.create_texture_static(PixelFormat::ARGB8888, w, h)?;
            t.set_blend_mode(BlendMode::Blend);
            self.marks.insert(h, (t, mark_masks(w, h)));
        }
        let t = if reduce_motion() { None } else { Some(self.t) };
        let pixels = mark_pixels(w, h, &self.marks[&h].1, state, t);
        let (tex, _) = self.marks.get_mut(&h).unwrap();
        tex.update(None, &pixels, 4 * w as usize)?;
        c.copy(tex, None, FRect::new((x * self.k).round(), (y * self.k).round(), w as f32, h as f32))?;
        Ok(())
    }
}

fn fallback_size(s: &str, f: Font) -> (f32, f32) {
    let n = match f {
        Font::Ui(n) | Font::Semi(n) | Font::Mono(n) => n as f32,
    };
    let h = (n / 8.).round().max(1.) * 8.;
    (s.chars().count() as f32 * h, h)
}

fn frac(v: f32) -> f32 {
    v - v.floor()
}

/// Coverage (0–255) of each wave over a w x h pixel grid, 4x4 samples a pixel.
fn mark_masks(w: u32, h: u32) -> [Vec<u8>; 4] {
    let s = h as f32 / 30.;
    let n = 4u32;
    std::array::from_fn(|i| {
        let poly: Vec<(f32, f32)> = super::flowmark::WAVES[i].iter().map(|&(x, y)| (x * s, y * s)).collect();
        let mut cov = vec![0u32; (w * h) as usize];
        for py in 0..h {
            for sy in 0..n {
                let yy = py as f32 + (sy as f32 + 0.5) / n as f32;
                // Even-odd crossings of this sample row.
                let mut xs: Vec<f32> = vec![];
                for k in 0..poly.len() {
                    let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
                    if (a.1 <= yy) != (b.1 <= yy) {
                        xs.push(a.0 + (yy - a.1) / (b.1 - a.1) * (b.0 - a.0));
                    }
                }
                xs.sort_by(|a, b| a.total_cmp(b));
                for span in xs.chunks(2) {
                    let [x0, x1] = span else { continue };
                    for px in (x0.floor().max(0.) as u32)..(x1.ceil().min(w as f32) as u32) {
                        for sx in 0..n {
                            let xx = px as f32 + (sx as f32 + 0.5) / n as f32;
                            if xx >= *x0 && xx < *x1 {
                                cov[(py * w + px) as usize] += 1;
                            }
                        }
                    }
                }
            }
        }
        cov.iter().map(|&c| (c * 255 / (n * n)).min(255) as u8).collect()
    })
}

/// One frame of the mark (ARGB8888, straight alpha). `t` is None with Reduce Motion.
fn mark_pixels(w: u32, h: u32, masks: &[Vec<u8>; 4], state: State, t: Option<f32>) -> Vec<u8> {
    let gradient = matches!(state, State::Connecting | State::Streaming);
    let solid = match state {
        State::Ready | State::Asleep => HAZE,
        State::Adapting => AMBER,
        State::Reconnecting => MIST,
        State::Lost => CORAL,
        _ => FLOW,
    };
    let solid = themed(solid);
    let dim = if state == State::Asleep { 0.5 } else { 1. };
    // Per-wave opacity: Adapting dims the bottom wave; Reconnecting breathes them in turn.
    let opacity: [f32; 4] = std::array::from_fn(|i| {
        dim * match (state, t) {
            (State::Adapting, _) if i == 3 => 0.35,
            (State::Reconnecting, Some(t)) => {
                let p = frac((t - 0.15 * i as f32) / 1.6);
                0.25 + 0.65 * (0.5 - 0.5 * (p * std::f32::consts::TAU).cos())
            }
            (State::Reconnecting, None) => 0.9,
            _ => 1.,
        }
    });
    // Sheen centre in viewBox x, or None while resting.
    let sweep = |period: f32, moving: f32| {
        t.and_then(|t| {
            let p = frac(t / period);
            (p < moving).then(|| -16. + 70. * p / moving)
        })
    };
    let sheen = if h < 14 {
        None
    } else {
        match state {
            State::Connecting => sweep(1.6, 1.),
            State::Streaming => sweep(2.8, 0.65),
            State::Adapting => sweep(4.5, 1.),
            _ => None,
        }
    };
    let skew = 24f32.to_radians().tan();
    let stops = [(0x1B, 0xB8, 0xC6), (0x3E, 0xE6, 0xDA), (0x8C, 0xF8, 0xEF)];
    let lerp = |a: f32, b: f32, u: f32| a + (b - a) * u;
    let s = 30. / h as f32;
    let mut out = vec![0u8; (w * h * 4) as usize];
    for py in 0..h {
        for px in 0..w {
            let o = (py * w + px) as usize;
            let a: f32 = (0..4).map(|i| masks[i][o] as f32 / 255. * opacity[i]).sum();
            if a <= 0. {
                continue;
            }
            let (vx, vy) = ((px as f32 + 0.5) * s, (py as f32 + 0.5) * s);
            let (mut r, mut g, mut b) = if gradient {
                // Bottom-left to top-right.
                let u = ((vx / 40. + 1. - vy / 30.) / 2.).clamp(0., 1.);
                let (lo, hi, v) =
                    if u < 0.5 { (stops[0], stops[1], u * 2.) } else { (stops[1], stops[2], u * 2. - 1.) };
                (
                    lerp(lo.0 as f32, hi.0 as f32, v),
                    lerp(lo.1 as f32, hi.1 as f32, v),
                    lerp(lo.2 as f32, hi.2 as f32, v),
                )
            } else {
                (solid.r as f32, solid.g as f32, solid.b as f32)
            };
            if let Some(cx) = sheen {
                // A band 12 units wide, skewed -24 degrees, peaking at 75% white.
                let d = ((vx + (vy - 15.) * skew) - cx).abs() / 6.;
                if d < 1. {
                    let k = 0.75 * (0.5 + 0.5 * (d * std::f32::consts::PI).cos());
                    r = lerp(r, 255., k);
                    g = lerp(g, 255., k);
                    b = lerp(b, 255., k);
                }
            }
            out[o * 4..o * 4 + 4].copy_from_slice(&[b as u8, g as u8, r as u8, (a.min(1.) * 255.) as u8]);
        }
    }
    out
}

fn reduce_motion() -> bool {
    std::env::args().any(|a| a == "--reduce-motion")
}


/// White text on transparent, as ARGB8888 rows.
#[cfg(windows)]
fn raster(s: &str, f: Font, k: f32) -> Option<(Vec<u8>, u32, u32)> {
    use windows_sys::Win32::Graphics::Gdi::*;
    let (size, weight, face) = match f {
        Font::Ui(n) => (n, 400, if n >= 20 { "Segoe UI Variable Display" } else { "Segoe UI Variable Text" }),
        Font::Semi(n) => (n, 600, if n >= 20 { "Segoe UI Variable Display" } else { "Segoe UI Variable Text" }),
        Font::Mono(n) => (n, 500, "Cascadia Mono"),
    };
    let px = (size as f32 * k).round() as i32;
    let wide: Vec<u16> = s.encode_utf16().collect();
    let name: Vec<u16> = face.encode_utf16().chain([0]).collect();
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let font = CreateFontW(
            -px, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_TT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32, ANTIALIASED_QUALITY as u32, DEFAULT_PITCH as u32,
            name.as_ptr(),
        );
        let old_font = SelectObject(dc, font as _);
        let mut size = std::mem::zeroed();
        GetTextExtentPoint32W(dc, wide.as_ptr(), wide.len() as i32, &mut size);
        // The capitals in the middle of the line box (see the other raster).
        let mut tm: TEXTMETRICW = std::mem::zeroed();
        GetTextMetricsW(dc, &mut tm);
        let mut otm: OUTLINETEXTMETRICW = std::mem::zeroed();
        otm.otmSize = size_of::<OUTLINETEXTMETRICW>() as u32;
        let cap = if GetOutlineTextMetricsW(dc, otm.otmSize, &mut otm) != 0 { otm.otmsCapEmHeight as i32 } else { tm.tmAscent * 7 / 10 };
        let lift = tm.tmAscent - ((size.cy as f32 / 2. + cap as f32 / 2.).round() as i32);
        let (w, h) = ((size.cx + 2).max(1), (size.cy + 2).max(1));
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        let old_bmp = SelectObject(dc, bmp as _);
        SetBkMode(dc, OPAQUE as _);
        SetBkColor(dc, 0);
        SetTextColor(dc, 0x00FF_FFFF);
        TextOutW(dc, 1, 1 - lift, wide.as_ptr(), wide.len() as i32);
        GdiFlush();
        let src = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
        let mut out = vec![255u8; src.len()];
        for (o, i) in out.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            o[3] = i[0].max(i[1]).max(i[2]);
        }
        SelectObject(dc, old_bmp);
        SelectObject(dc, old_font);
        DeleteObject(bmp as _);
        DeleteObject(font as _);
        DeleteDC(dc);
        Some((out, w as u32, h as u32))
    }
}

/// Linux and the Steam Deck: the system's Noto Sans (SteamOS ships it), with
/// symbol and DejaVu fallbacks per character, rasterised with fontdue.
/// `LAMINAR_FONT_DIR` adds a folder to search first. A bundled Latin subset of
/// Noto Sans (ui/fonts, SIL OFL 1.1) is the last fallback, so a machine without
/// those fonts still gets readable text rather than a blank screen.
#[cfg(not(windows))]
fn raster(s: &str, f: Font, k: f32) -> Option<(Vec<u8>, u32, u32)> {
    use fontdue::{Font as Face, FontSettings};
    use std::sync::OnceLock;
    struct Faces {
        ui: Vec<Face>,
        semi: Vec<Face>,
        mono: Vec<Face>,
    }
    static FACES: OnceLock<Option<Faces>> = OnceLock::new();
    let faces = FACES.get_or_init(|| {
        let mut dirs: Vec<String> = std::env::var("LAMINAR_FONT_DIR").into_iter().collect();
        dirs.extend(
            ["/usr/share/fonts/noto", "/usr/share/fonts/truetype/noto", "/usr/share/fonts/TTF", "/usr/share/fonts/truetype/dejavu"]
                .map(str::to_owned),
        );
        let load = |names: &[&str]| -> Vec<Face> {
            let mut out = vec![];
            for name in names {
                if let Some(bytes) = dirs.iter().find_map(|d| std::fs::read(format!("{d}/{name}")).ok())
                    && let Ok(face) = Face::from_bytes(bytes, FontSettings::default())
                {
                    out.push(face);
                }
            }
            out
        };
        let fallback = load(&["NotoSansSymbols2-Regular.ttf", "NotoSansSymbols-Regular.ttf", "DejaVuSans.ttf"]);
        let bundled = || Face::from_bytes(&include_bytes!("../ui/fonts/NotoSans-Laminar.ttf")[..], FontSettings::default()).ok();
        // The first face found is the main one; then symbols, then the bundled subset.
        let with = |first: &[&str]| -> Vec<Face> {
            let mut faces: Vec<Face> = load(first).into_iter().take(1).collect();
            faces.extend(fallback.iter().cloned());
            faces.extend(bundled());
            if faces.len() == fallback.len() + 1 {
                faces.rotate_right(1); // No system face: the bundled one leads.
            }
            faces
        };
        let ui = with(&["NotoSans-Regular.ttf"]);
        let semi = with(&["NotoSans-SemiBold.ttf", "NotoSans-Medium.ttf", "NotoSans-Bold.ttf", "NotoSans-Regular.ttf"]);
        let mono = with(&["NotoSansMono-Medium.ttf", "NotoSansMono-Regular.ttf", "DejaVuSansMono.ttf", "NotoSans-Regular.ttf"]);
        if ui.is_empty() {
            eprintln!("No usable font: install Noto Sans, or set LAMINAR_FONT_DIR");
        }
        (!ui.is_empty()).then_some(Faces { ui, semi, mono })
    });
    let faces = faces.as_ref()?;
    let (size, list) = match f {
        Font::Ui(n) => (n, &faces.ui),
        Font::Semi(n) => (n, &faces.semi),
        Font::Mono(n) => (n, &faces.mono),
    };
    let px = size as f32 * k;
    let main = &list[0];
    let lm = main.horizontal_line_metrics(px)?;
    let height = (lm.ascent - lm.descent).ceil();
    // The capitals sit in the middle of the line box, so text centred by its
    // box looks centred to the eye (the box's own middle is lower, between
    // the capitals' and the descenders'). Fits: Noto's capitals and descent
    // together are shorter than its ascent.
    let cap = main.metrics('H', px).bounds.height;
    let ascent = (height / 2. + cap / 2.).round();
    // Lay out: the first face with the glyph, kerning within the main face.
    let mut glyphs = vec![];
    let mut pen = 1f32;
    let mut prev: Option<char> = None;
    for ch in s.chars() {
        let face = list.iter().find(|f| f.lookup_glyph_index(ch) != 0).unwrap_or(main);
        if let Some(p) = prev
            && std::ptr::eq(face, main)
        {
            pen += main.horizontal_kern(p, ch, px).unwrap_or(0.);
        }
        let (m, bitmap) = face.rasterize(ch, px);
        glyphs.push((pen, m, bitmap));
        pen += m.advance_width;
        prev = Some(ch);
    }
    let (w, h) = ((pen.ceil() as u32 + 2).max(1), (height as u32 + 2).max(1));
    let mut out = vec![0u8; (w * h * 4) as usize];
    for (x0, m, bitmap) in glyphs {
        let gx = (x0 + m.xmin as f32).round() as i32;
        let gy = 1 + (ascent as i32) - m.height as i32 - m.ymin;
        for row in 0..m.height {
            for col in 0..m.width {
                let (x, y) = (gx + col as i32, gy + row as i32);
                if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
                    continue;
                }
                let o = ((y as u32 * w + x as u32) * 4) as usize;
                let a = bitmap[row * m.width + col];
                out[o..o + 3].copy_from_slice(&[255, 255, 255]);
                out[o + 3] = out[o + 3].max(a);
            }
        }
    }
    Some((out, w, h))
}

/// The shared icon masks: 256 x 256 coverage, one byte a pixel, drawn by
/// tools/ui/icons.py from clients/icons/icons.json.
fn icon_source(name: &str) -> &'static [u8] {
    match name {
        "dictate" => include_bytes!("../../icons/dictate.a8"),
        "windows" => include_bytes!("../../icons/windows.a8"),
        "return" => include_bytes!("../../icons/return.a8"),
        "escape" => include_bytes!("../../icons/escape.a8"),
        "fullScreen" => include_bytes!("../../icons/fullScreen.a8"),
        "lockMouse" => include_bytes!("../../icons/lockMouse.a8"),
        "sc.command" => include_bytes!("../../icons/sc.command.a8"),
        "sc.search" => include_bytes!("../../icons/sc.search.a8"),
        "sc.sparkle" => include_bytes!("../../icons/sc.sparkle.a8"),
        "sc.voice" => include_bytes!("../../icons/sc.voice.a8"),
        "sc.terminal" => include_bytes!("../../icons/sc.terminal.a8"),
        "sc.play" => include_bytes!("../../icons/sc.play.a8"),
        "sc.camera" => include_bytes!("../../icons/sc.camera.a8"),
        "sc.lock" => include_bytes!("../../icons/sc.lock.a8"),
        "sc.grid" => include_bytes!("../../icons/sc.grid.a8"),
        "sc.window" => include_bytes!("../../icons/sc.window.a8"),
        "sc.moon" => include_bytes!("../../icons/sc.moon.a8"),
        "sc.bolt" => include_bytes!("../../icons/sc.bolt.a8"),
        "sc.star" => include_bytes!("../../icons/sc.star.a8"),
        "sc.undo" => include_bytes!("../../icons/sc.undo.a8"),
        "sc.copy" => include_bytes!("../../icons/sc.copy.a8"),
        "sc.key" => include_bytes!("../../icons/sc.key.a8"),
        "shield" => include_bytes!("../../icons/shield.a8"),
        "arrow.up" => include_bytes!("../../icons/arrow.up.a8"),
        "display" => include_bytes!("../../icons/display.a8"),
        _ => include_bytes!("../../icons/xmark.a8"),
    }
}

/// An icon at exactly `px` square: the mask averaged over each pixel's area
/// (many samples a pixel at the bar's sizes), white with coverage alpha.
fn icon_pixels(name: &str, px: u32) -> Vec<u8> {
    let src = icon_source(name);
    let n = 256usize;
    let scale = n as f32 / px as f32;
    let mut out = vec![0u8; (px * px * 4) as usize];
    for y in 0..px as usize {
        for x in 0..px as usize {
            let (x0, x1) = (x as f32 * scale, (x + 1) as f32 * scale);
            let (y0, y1) = (y as f32 * scale, (y + 1) as f32 * scale);
            let (mut sum, mut area) = (0f32, 0f32);
            for sy in y0.floor() as usize..(y1.ceil() as usize).min(n) {
                let wy = (y1.min(sy as f32 + 1.) - y0.max(sy as f32)).max(0.);
                for sx in x0.floor() as usize..(x1.ceil() as usize).min(n) {
                    let wx = (x1.min(sx as f32 + 1.) - x0.max(sx as f32)).max(0.);
                    sum += src[sy * n + sx] as f32 * wx * wy;
                    area += wx * wy;
                }
            }
            let i = (y * px as usize + x) * 4;
            out[i..i + 3].copy_from_slice(&[255, 255, 255]);
            out[i + 3] = (sum / area.max(1e-6)).round() as u8;
        }
    }
    out
}

#[cfg(all(test, not(windows)))]
mod tests {
    /// Text centred by its box looks centred: the space above the capitals
    /// and below them differ by at most a pixel, at every size and scale.
    #[test]
    fn capitals_centred() {
        for k in [1f32, 1.25, 1.5, 2.] {
            for f in [super::Font::Ui(12), super::Font::Ui(14), super::Font::Semi(13), super::Font::Semi(15), super::Font::Ui(20), super::Font::Mono(11)] {
                let Some((px, w, h)) = super::raster("HELLO 0123", f, k) else { continue };
                let ink = |y: u32| (0..w).any(|x| px[((y * w + x) * 4 + 3) as usize] > 96);
                let top = (0..h).find(|&y| ink(y)).unwrap();
                let bottom = (0..h).rev().find(|&y| ink(y)).unwrap();
                let (above, below) = (top as i32, h as i32 - 1 - bottom as i32);
                assert!((above - below).abs() <= 1, "{f:?} at {k}: {above} above the capitals, {below} below");
            }
        }
    }
}
