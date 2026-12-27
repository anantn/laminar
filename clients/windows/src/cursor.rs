//! SDL has one cursor for the process. Only the stream under the mouse wears a shape.
use laminar_live::Sprite;
use sdl3::{mouse::{Cursor, MouseUtil}, pixels::PixelFormat, render::FRect, surface::Surface};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Visible,
    Hidden,
    Held,
}

pub fn shape(m: Sprite, pixels: &[u8]) -> Shape {
    if pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 0) {
        Shape::Visible
    } else if (m.width, m.height) == (1, 1) {
        Shape::Held
    } else {
        Shape::Hidden
    }
}

// Like HostCursor.edge on the Mac. Windows sends its inverting text bar
// as plain white. Give single-tone greys an outline against either background.
pub fn edge(m: &mut Sprite, pixels: &mut Vec<u8>) {
    let (w, h) = (m.width as usize, m.height as usize);
    let src = pixels.as_chunks::<4>().0;
    let (mut light, mut dark, mut border) = (false, false, false);
    for (i, &[b, g, r, a]) in src.iter().enumerate() {
        if a <= 128 { continue }
        if b.max(g).max(r) - b.min(g).min(r) > 40 { return }
        let y = (b as u32 + 2 * g as u32 + r as u32) * 255 / (4 * a as u32);
        light |= y > 160;
        dark |= y < 96;
        border |= i % w == 0 || i % w == w - 1 || i / w == 0 || i / w == h - 1;
    }
    if light == dark { return }
    let ink = if light { [0, 0, 0, 255] } else { [255; 4] };
    let pad = usize::from(border);
    let stride = w + 2 * pad;
    let mut out = vec![0; 4 * stride * (h + 2 * pad)];
    let dst = out.as_chunks_mut::<4>().0;
    let at = |i: usize| (i / w + pad) * stride + i % w + pad;
    for (i, &p) in src.iter().enumerate() {
        dst[at(i)] = p;
    }
    // Every solid pixel now has room for all eight neighbours.
    for (i, p) in src.iter().enumerate() {
        if p[3] <= 128 { continue }
        let j = at(i);
        for row in [j - stride, j, j + stride] {
            for q in &mut dst[row - 1..=row + 1] {
                if q[3] <= 128 { *q = ink }
            }
        }
    }
    m.width = stride as u32;
    m.height += 2 * pad as u32;
    m.hot_x += pad as u32;
    m.hot_y += pad as u32;
    *pixels = out;
}

pub fn inside(r: FRect, (x, y): (f32, f32)) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

// Both the texture and SDL colour cursor take straight BGRA.
pub fn straight(pixels: &mut [u8]) {
    for px in pixels.as_chunks_mut::<4>().0 {
        let alpha = px[3].max(1) as u16;
        for c in &mut px[..3] {
            *c = (*c as u16 * 255 / alpha).min(255) as u8;
        }
    }
}

type Point = (f32, f32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Arrow,
    Hidden,
    Worn,
    Draw(Point),
}

impl Place {
    pub fn drawn(self) -> Option<Point> {
        if let Self::Draw(p) = self { Some(p) } else { None }
    }

    // Switch to or from the system cursor only with the frame that
    // removes or adds the drawn one, even when a present is deferred.
    pub fn ready(self, last_drawn: Option<Point>) -> bool {
        self.drawn().is_some() == last_drawn.is_some()
    }
}

// A locked mouse has no local position, just like one outside the window.
pub fn place(shape: Shape, steering: bool, local: Option<Point>, host: Option<Point>, wear: impl FnOnce() -> bool) -> Place {
    if shape != Shape::Visible {
        Place::Hidden
    } else if steering && let Some(p) = local {
        if wear() { Place::Worn } else { Place::Draw(p) }
    } else {
        host.map_or(Place::Hidden, Place::Draw)
    }
}

// SDL takes window units. Windows already counts physical pixels at 200%.
// On a dense Wayland surface the output can be twice the window size.
fn size(m: Sprite, picture: f32, density: f32) -> (u32, u32) {
    let k = picture / density / m.desktop_w as f32;
    let axis = |n| (n as f32 * k).round().max(1.) as u32;
    (axis(m.width), axis(m.height))
}

// Map pixel centres, using the actual rounded size on each axis.
fn pixel(i: u32, from: u32, to: u32) -> u32 {
    (2 * i + 1) * to / (2 * from)
}

const MAX_SIZE: u32 = 256;

// Use the same hotspot and avoid filtering twice. The Deck and extreme
// zoom keep the original texture and let SDL scale it.
pub fn target(m: Sprite, (x, y): Point, picture: f32, deck: bool) -> ((u32, u32), FRect) {
    let (w, h) = size(m, picture, 1.);
    if deck || w.max(h) > MAX_SIZE {
        let k = picture / m.desktop_w as f32;
        return ((m.width, m.height), FRect::new(
            x - k * m.hot_x as f32, y - k * m.hot_y as f32, k * m.width as f32, k * m.height as f32,
        ));
    }
    let left = x.round() - pixel(m.hot_x, m.width, w) as f32;
    let top = y.round() - pixel(m.hot_y, m.height, h) as f32;
    ((w, h), FRect::new(left, top, w as f32, h as f32))
}

// A box one source pixel wide gives linear interpolation between centres.
// When shrinking, average the whole footprint of the destination pixel.
fn weights(i: u32, from: u32, to: u32) -> impl Iterator<Item = (usize, f32)> {
    let step = from as f32 / to as f32;
    let width = step.max(1.);
    let left = (i as f32 + 0.5) * step - 0.5 * width;
    let right = left + width;
    (left.floor() as i32..right.ceil() as i32).map(move |j| {
        let overlap = right.min(j as f32 + 1.) - left.max(j as f32);
        (j.clamp(0, from as i32 - 1) as usize, overlap / width)
    })
}

pub fn resize(m: Sprite, pixels: &[u8], (w, h): (u32, u32)) -> Vec<u8> {
    if (w, h) == (m.width, m.height) {
        return pixels.to_vec();
    }
    let src = pixels.as_chunks::<4>().0;
    let mut out = vec![0; (w * h * 4) as usize];
    for (i, p) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let mut sum = [0.; 4];
        for (y, wy) in weights(i as u32 / w, m.height, h) {
            for (x, wx) in weights(i as u32 % w, m.width, w) {
                let sample = src[y * m.width as usize + x];
                for c in 0..4 {
                    sum[c] += sample[c] as f32 * wx * wy;
                }
            }
        }
        *p = sum.map(|v| v.round() as u8);
    }
    out
}

fn make(m: Sprite, pixels: &[u8], (w, h): (u32, u32)) -> Option<Cursor> {
    // Draw very large zoomed shapes at their full size instead of cropping them.
    if w.max(h) > MAX_SIZE {
        return None;
    }
    let mut out = resize(m, pixels, (w, h));
    straight(&mut out);
    let surface = Surface::from_data(&mut out, w, h, 4 * w, PixelFormat::BGRA32).ok()?;
    Cursor::from_surface(surface, pixel(m.hot_x, m.width, w) as i32, pixel(m.hot_y, m.height, h) as i32).ok()
}

struct Entry {
    meta: Sprite,
    pixels: Vec<u8>,
    size: (u32, u32),
    cursor: Option<Cursor>,
}

pub struct System {
    mouse: MouseUtil,
    cache: VecDeque<Entry>,
    current: bool,
}

impl System {
    pub fn new(mouse: MouseUtil) -> Self {
        Self { mouse, cache: VecDeque::new(), current: false }
    }

    pub fn changed(&mut self) {
        self.current = false;
    }

    // Compare content only on a shape or size change. Keep animation frames,
    // including failed creations, so a still picture does no work.
    pub fn wear(&mut self, (m, pixels): &(Sprite, Vec<u8>), width: f32, density: f32) -> bool {
        let meta = *m;
        let size = size(meta, width, density);
        if !self.current || self.cache[0].size != size {
            let entry = match self.cache.iter().position(|e| e.meta == meta && e.size == size && e.pixels == *pixels) {
                Some(i) => self.cache.remove(i).unwrap(),
                None => Entry { meta, pixels: pixels.to_vec(), size, cursor: make(meta, pixels, size) },
            };
            self.cache.push_front(entry);
            self.cache.truncate(64);
            self.current = true;
        }
        self.cache[0].cursor.is_some()
    }

    pub fn show(&self, place: Place) {
        use sdl3::sys::mouse::{SDL_GetCursor, SDL_GetDefaultCursor, SDL_SetCursor};
        let visible = matches!(place, Place::Arrow | Place::Worn);
        if visible {
            // SDL owns the default cursor. Wrapping it in Cursor would free it.
            unsafe {
                let wanted = if place == Place::Worn { self.cache[0].cursor.as_ref().unwrap().raw() } else { SDL_GetDefaultCursor() };
                if SDL_GetCursor() != wanted {
                    SDL_SetCursor(wanted);
                }
            }
        }
        if self.mouse.is_cursor_showing() != visible {
            self.mouse.show_cursor(visible);
        }
    }
}

impl Drop for System {
    fn drop(&mut self) {
        self.show(Place::Arrow);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap(width: u32, height: u32) -> Sprite {
        Sprite { width, height, hot_x: 0, hot_y: 0, desktop_w: 1920, desktop_h: 1080 }
    }

    #[test]
    fn only_clear_one_by_one_holds() {
        assert_eq!(shape(bitmap(1, 1), &[0; 4]), Shape::Held);
        assert_eq!(shape(bitmap(1, 2), &[0; 8]), Shape::Hidden);
        assert_eq!(shape(bitmap(1, 1), &[0, 0, 0, 1]), Shape::Visible);
    }

    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const WHITE: [u8; 4] = [255; 4];
    const CLEAR: [u8; 4] = [0; 4];

    #[test]
    fn white_bar_gets_room_for_black_neighbours() {
        let mut m = bitmap(3, 2);
        m.hot_x = 1;
        let mut p = [CLEAR, WHITE, CLEAR, CLEAR, WHITE, CLEAR].concat();
        edge(&mut m, &mut p);
        assert_eq!((m.width, m.height, m.hot_x, m.hot_y), (5, 4, 2, 1));
        for (y, row) in p.as_chunks::<4>().0.chunks(5).enumerate() {
            let centre = if y == 1 || y == 2 { WHITE } else { BLACK };
            assert_eq!(row, [CLEAR, BLACK, centre, BLACK, CLEAR]);
        }
    }

    #[test]
    fn dark_shape_with_room_keeps_its_hotspot() {
        let mut m = bitmap(3, 3);
        let mut p = vec![0; 36];
        p[16..20].copy_from_slice(&BLACK);
        edge(&mut m, &mut p);
        assert!(m == bitmap(3, 3));
        assert_eq!(p.as_chunks::<4>().0, [WHITE, WHITE, WHITE, WHITE, BLACK, WHITE, WHITE, WHITE, WHITE]);
    }

    #[test]
    fn two_tone_arrow_and_colour_keep_their_pixels() {
        for original in [
            [BLACK, CLEAR, CLEAR, BLACK, WHITE, CLEAR, BLACK, BLACK, BLACK],
            [CLEAR, CLEAR, CLEAR, CLEAR, [0, 0, 255, 255], CLEAR, CLEAR, CLEAR, CLEAR],
        ] {
            let mut m = bitmap(3, 3);
            let mut p = original.concat();
            edge(&mut m, &mut p);
            assert!(m == bitmap(3, 3));
            assert_eq!(p.as_chunks::<4>().0, original);
        }
    }

    #[test]
    fn interpolate_before_removing_alpha() {
        let p = [WHITE, CLEAR, CLEAR, CLEAR].concat();
        let m = bitmap(2, 2);
        assert_eq!(resize(m, &p, (2, 2)), p);
        let mut out = resize(m, &p, (3, 3));
        assert_eq!(&out[16..20], &[64; 4]);
        straight(&mut out);
        assert_eq!(&out[16..20], &[255, 255, 255, 64]);
        let line = [BLACK, BLACK, CLEAR, CLEAR].concat();
        let alpha = |w| resize(bitmap(4, 1), &line, (w, 1)).into_iter().skip(3).step_by(4).collect::<Vec<_>>();
        assert_eq!(alpha(5), [255, 255, 128, 0, 0]);
        assert_eq!(alpha(8), [255, 255, 255, 191, 64, 0, 0, 0]);
    }

    #[test]
    fn shrink_averages_even_a_one_pixel_stroke() {
        let p = [CLEAR, WHITE, CLEAR, CLEAR, CLEAR].concat();
        assert_eq!(resize(bitmap(5, 1), &p, (2, 1)), [[102; 4], CLEAR].concat());
        assert_eq!(resize(bitmap(5, 1), &p, (1, 1)), [51; 4]);
    }

    #[test]
    fn straight_alpha() {
        let mut p = [0, 32, 64, 128, 25, 40, 200, 255];
        straight(&mut p);
        assert_eq!(p, [0, 63, 127, 128, 25, 40, 200, 255]);
    }

    #[test]
    fn picture_size_and_density() {
        let m = Sprite { width: 32, height: 24, hot_x: 3, hot_y: 1, desktop_w: 1920, desktop_h: 1080 };
        assert_eq!(size(m, 1920., 1.), (32, 24));
        assert_eq!(size(m, 2880., 1.), (48, 36));
        assert_eq!(size(m, 3840., 2.), (32, 24));
        assert_eq!(size(m, 640., 1.), (11, 8));
        assert_eq!(size(m, 3840., 1.), (64, 48));
        assert_eq!(size(m, 7680., 2.), (64, 48));
        let (dims, r) = target(m, (100., 100.), 3840., false);
        assert_eq!(dims, (64, 48));
        assert_eq!((r.x, r.y, r.w, r.h), (93., 97., 64., 48.));
        let (dims, r) = target(m, (100., 100.), 3840., true);
        assert_eq!(dims, (32, 24));
        assert_eq!((r.x, r.y, r.w, r.h), (94., 98., 64., 48.));
    }

    #[test]
    fn hotspot_stays_on_its_pixel() {
        assert_eq!(pixel(3, 32, 32), 3);
        assert_eq!(pixel(3, 32, 64), 7);
        assert_eq!(pixel(31, 32, 11), 10);
        assert_eq!(pixel(0, 32, 1), 0);
        for n in 32..=256 {
            for i in 0..32 {
                assert_eq!(pixel(pixel(i, 32, n), n, 32), i);
            }
        }
    }

    #[test]
    fn picture_edges_and_controls() {
        let picture = FRect::new(0., 40., 1280., 720.);
        assert!(!inside(picture, (400., 39.)));
        assert!(inside(picture, (400., 40.)));
        assert!(!inside(picture, (400., 760.)));
        let mut hud = crate::hud::Hud::new();
        hud.dictating = Some(true);
        assert!(!hud.over((1252., 28.), 1280.));
        hud.mic = Some(true);
        assert!(hud.over((1252., 28.), 1280.));
        assert!(!hud.over((640., 360.), 1280.));
    }

    #[test]
    fn leaving_and_entering_wait_for_the_picture() {
        let outside = place(Shape::Visible, true, None, Some((8., 9.)), || unreachable!());
        assert_eq!(outside, Place::Draw((8., 9.)));
        assert!(!outside.ready(None));
        assert!(outside.ready(outside.drawn()));
        assert!(!Place::Worn.ready(outside.drawn()));
        assert!(Place::Worn.ready(None));
    }

    #[test]
    fn worn_or_drawn() {
        let here = (12., 15.);
        let there = (58., 76.);
        for steering in [true, false] {
            for local in [Some(here), None] {
                for hidden in [Shape::Held, Shape::Hidden] {
                    assert_eq!(place(hidden, steering, local, Some(there), || unreachable!()), Place::Hidden);
                }
                if steering && local.is_some() {
                    assert_eq!(place(Shape::Visible, steering, local, Some(there), || true), Place::Worn);
                    assert_eq!(place(Shape::Visible, steering, local, None, || false), Place::Draw(here));
                } else {
                    assert_eq!(place(Shape::Visible, steering, local, Some(there), || unreachable!()), Place::Draw(there));
                }
            }
        }
    }
}
