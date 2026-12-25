//! What the screen shows. Everything is drawn here, from a page of our own text and from
//! arithmetic, so it is the same for every build and belongs to nobody else.
use fontdue::{Font, FontSettings};
use std::{collections::HashMap, ops::Range};

pub const W: usize = 1920;
pub const H: usize = 1080;
const FONT: &[u8] = include_bytes!("../../../clients/windows/ui/fonts/NotoSans-Laminar.ttf");
const TEXT: &str = include_str!("../page.txt");
/// Ticks of 1/60 s until something happens. The connection has settled by then.
pub const START: usize = 60;
pub const NAMES: [&str; 6] = ["typing", "pages", "scroll", "drag", "film", "game"];
pub type Area = [usize; 4]; // x, y, width, height

/// Pixels as blue, green, red and 255.
pub struct Picture {
    w: usize,
    h: usize,
    pixels: Vec<u8>,
}
impl Picture {
    fn new(w: usize, h: usize, c: [u8; 3]) -> Self {
        Self { w, h, pixels: [c[0], c[1], c[2], 255].repeat(w * h) }
    }
    fn fill(&mut self, [x, y, w, h]: Area, c: [u8; 3]) {
        for row in y..(y + h).min(self.h) {
            for p in self.pixels[4 * (row * self.w + x)..][..4 * w].chunks_exact_mut(4) {
                p[..3].copy_from_slice(&c);
            }
        }
    }
    /// A part of `from`, starting at u, v.
    fn copy(&mut self, [x, y, w, h]: Area, from: &Picture, u: usize, v: usize) {
        for row in 0..h {
            let a = 4 * ((v + row) * from.w + u);
            self.pixels[4 * ((y + row) * self.w + x)..][..4 * w].copy_from_slice(&from.pixels[a..a + 4 * w]);
        }
    }
}

struct Type {
    font: Font,
    size: f32,
    glyphs: HashMap<char, (fontdue::Metrics, Vec<u8>)>,
}
impl Type {
    fn new(size: f32) -> Self {
        Self { font: Font::from_bytes(FONT, FontSettings::default()).expect("font"), size, glyphs: HashMap::new() }
    }
    /// Writes one line and says where it ends. `y` is the line that the letters stand on.
    fn write(&mut self, to: &mut Picture, mut x: usize, y: usize, line: &str, ink: impl Fn(usize) -> [u8; 3]) -> usize {
        for (word, c) in line.chars().scan(0, |n, c| { *n += usize::from(c == ' '); Some((*n, c)) }) {
            let (font, size) = (&self.font, self.size);
            let (m, cover) = self.glyphs.entry(c).or_insert_with(|| font.rasterize(c, size));
            let ink = ink(word);
            let top = y as isize - m.height as isize - m.ymin as isize;
            for (i, &a) in cover.iter().enumerate().filter(|(_, a)| **a > 0) {
                let (px, py) = (x as isize + m.xmin as isize + (i % m.width) as isize, top + (i / m.width) as isize);
                if px < 0 || py < 0 || px >= to.w as isize || py >= to.h as isize {
                    continue;
                }
                let p = &mut to.pixels[4 * (py as usize * to.w + px as usize)..][..3];
                for (p, &ink) in p.iter_mut().zip(&ink) {
                    *p = ((*p as u32 * (255 - a as u32) + ink as u32 * a as u32 + 127) / 255) as u8;
                }
            }
            x += m.advance_width.round() as usize;
        }
        x
    }
}

fn mix(a: u32, b: u32) -> u32 {
    let n = (a.wrapping_mul(7919) ^ b.wrapping_mul(104_729)).wrapping_mul(1_274_126_177);
    (n ^ n >> 15).wrapping_mul(2_246_822_519) >> 8
}
/// Light and dark patches of all sizes, as in nature, from 0 to 1.
fn cloud(x: f32, y: f32, seed: u32) -> f32 {
    let (mut sum, mut all, mut scale, mut weight) = (0., 0., 1. / 256., 1.);
    for octave in 0..7 {
        let (u, v) = (x * scale, y * scale);
        let (i, j) = (u.floor(), v.floor());
        let ease = |t: f32| t * t * (3. - 2. * t);
        let (fu, fv) = (ease(u - i), ease(v - j));
        let at = |a: f32, b: f32| (mix((i + a) as i32 as u32 ^ seed << 8, (j + b) as i32 as u32 ^ octave << 20) & 0xffff) as f32 / 65535.;
        let (top, low) = (at(0., 0.) * (1. - fu) + at(1., 0.) * fu, at(0., 1.) * (1. - fu) + at(1., 1.) * fu);
        sum += weight * (top * (1. - fv) + low * fv);
        all += weight;
        scale *= 2.;
        weight *= 0.55;
    }
    sum / all
}
/// Hills under a sky, with the fine structure of a real photograph.
fn photo(w: usize, h: usize, seed: u32) -> Picture {
    let mut p = Picture::new(w, h, [0; 3]);
    let ridge: Vec<[f32; 3]> = (0..w)
        .map(|x| [0, 1, 2].map(|k| h as f32 * (0.3 + 0.2 * k as f32 + 0.3 * cloud(x as f32 / (1. + k as f32 * 0.4), 40. * k as f32, seed + k) - 0.15)))
        .collect();
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32, y as f32);
            let near = (0..3).rev().find(|&k| fy > ridge[x][k]);
            let light = cloud(fx * 1.5, fy * 1.5, seed + 9);
            let c = match near {
                None => [235. - 60. * light, 190. - 30. * light, 120. + 110. * light],
                Some(k) => {
                    let (haze, bright) = (0.75 - 0.25 * k as f32, 0.35 + light);
                    [60. + 110. * haze, 75. + 80. * haze, 45. + 75. * haze].map(|c| c * bright)
                }
            };
            for (p, c) in p.pixels[4 * (y * w + x)..].iter_mut().zip(c) {
                *p = c.clamp(0., 255.) as u8;
            }
        }
    }
    p
}
/// Earth, grass and stones, seen from above.
fn ground(n: usize) -> Picture {
    let mut p = Picture::new(n, n, [0; 3]);
    for (i, q) in p.pixels.chunks_exact_mut(4).enumerate() {
        let (x, y) = ((i % n) as f32, (i / n) as f32);
        let (rough, grass) = (cloud(x * 4., y * 4., 41), cloud(x, y, 42));
        let stone = cloud(x * 2., y * 2., 43) > 0.6;
        let c = match (stone, grass > 0.5) {
            (true, _) => [150., 155., 160.],
            (_, true) => [50., 120., 80.],
            _ => [70., 100., 130.],
        };
        for (q, c) in q.iter_mut().zip(c) {
            *q = (c * (0.2 + 1.6 * rough)).clamp(0., 255.) as u8;
        }
    }
    p
}
const PAPER: [u8; 3] = [252, 251, 250];
const DARK: [u8; 3] = [40, 32, 28];
const LINE: usize = 24;
/// The whole text as one long page, on paper or in six colours on a dark ground.
fn page(w: usize, dark: bool) -> Picture {
    const INK: [[u8; 3]; 6] = [[220, 215, 210], [220, 215, 210], [140, 200, 120], [240, 180, 100], [110, 170, 250], [230, 140, 220]];
    let lines: Vec<_> = TEXT.lines().collect();
    let mut p = Picture::new(w, lines.len() * LINE, if dark { DARK } else { PAPER });
    let mut font = Type::new(16.);
    for (i, line) in lines.iter().enumerate() {
        font.write(&mut p, 28, i * LINE + 17, line, |word| if dark { INK[mix(word as u32, i as u32) as usize % 6] } else { [36, 30, 30] });
    }
    p
}

pub struct Scene {
    pub ticks: usize,
    /// The tick at which each picture is taken. Pictures differ from one to the next.
    pub shots: Vec<usize>,
    /// While something moves.
    pub moving: Range<usize>,
    /// The ticks after which the screen stands still for a while.
    pub rests: Vec<usize>,
    /// The picture in which each letter first stands, and where.
    pub keys: Vec<(usize, Area)>,
    /// Where the picture is looked at closely.
    pub crops: Vec<Area>,
    /// The same once it stands still.
    pub still: Vec<Area>,
    draw: Box<dyn Fn(usize) -> Picture + Send + Sync>,
}
impl Scene {
    pub fn draw(&self, id: usize) -> Vec<u8> {
        (self.draw)(self.shots[id]).pixels
    }
    /// The newest picture at a tick.
    pub fn shot(&self, tick: usize) -> usize {
        self.shots.partition_point(|&t| t <= tick) - 1
    }
    fn new(ticks: usize, shots: impl IntoIterator<Item = usize>, draw: impl Fn(usize) -> Picture + Send + Sync + 'static) -> Self {
        let mut shots: Vec<_> = shots.into_iter().filter(|&t| t < ticks).collect();
        shots.insert(0, 0);
        shots.dedup();
        let crops = vec![[320, 300, 640, 360], [1080, 420, 640, 360]];
        Self { ticks, shots, moving: START..ticks, rests: vec![], keys: vec![], still: crops.clone(), crops, draw: Box::new(draw) }
    }
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "typing" => typing(),
            "pages" => pages(),
            "scroll" => scroll(),
            "drag" => drag(),
            "film" => film(),
            "window" => window(),
            "game" => game(),
            _ => return None,
        })
    }
}

/// A sentence typed into an editor, ten letters a second, then a second of nothing but the caret.
fn typing() -> Scene {
    const EVERY: usize = 6;
    const SENTENCE: &str = "Every letter has to be there at once.";
    let (code, photo) = (page(1400, true), photo(W, H, 3));
    let mut desk = photo;
    desk.fill([200, 60, 1400, 960], DARK);
    desk.copy([200, 60, 1400, 480], &code, 0, 170 * LINE);
    desk.copy([200, 580, 1400, 440], &code, 0, 200 * LINE);
    let mut font = Type::new(16.);
    let (y, mut x) = (565, 228);
    let mut steps = vec![(desk.pixels.clone(), x)];
    let mut keys = vec![];
    for (i, c) in SENTENCE.chars().enumerate() {
        let from = x;
        x = font.write(&mut desk, x, y, c.encode_utf8(&mut [0; 4]), |_| [220, 215, 210]);
        steps.push((desk.pixels.clone(), x));
        if c != ' ' {
            keys.push((i, [from, y - 16, x - from, 20]));
        }
    }
    let end = START + EVERY * SENTENCE.len();
    let blinks = [30, 60, 90].map(|t| end + t);
    let shots = (START..end).step_by(EVERY).chain(blinks);
    let mut s = Scene::new(end + 120, shots, move |t| {
        let n = if t < START { 0 } else { ((t - START) / EVERY + 1).min(steps.len() - 1) };
        let (pixels, x) = &steps[n];
        let mut p = Picture { w: W, h: H, pixels: pixels.clone() };
        if t < end || (t - end) / 30 % 2 == 0 {
            p.fill([x + 1, y - 16, 2, 20], [240, 240, 240]);
        }
        p
    });
    s.keys = keys.into_iter().map(|(i, a)| (i + 1, a)).collect();
    s.moving = START..end;
    s.rests = vec![s.ticks - 1];
    s.crops = vec![[210, 300, 640, 360], [210, 640, 640, 360]];
    s.still = s.crops.clone();
    s
}

/// A new screen every second: light and dark text, pictures between text, a photograph.
fn pages() -> Scene {
    let (light, dark) = (page(W, false), page(W, true));
    let (a, b) = (photo(860, 420, 11), photo(W, H, 12));
    let mut mixed = Picture::new(W, H, PAPER);
    mixed.copy([0, 0, 960, H], &light, 0, 60 * LINE);
    mixed.copy([1000, 60, 860, 420], &a, 0, 0);
    mixed.copy([1000, 520, 900, 540], &light, 0, 110 * LINE);
    let mut first = Picture::new(W, H, PAPER);
    first.copy([0, 0, W, H], &light, 0, 0);
    let mut second = Picture::new(W, H, DARK);
    second.copy([0, 0, W, H], &dark, 0, 175 * LINE);
    let all = [first, second, mixed, b].map(|p| p.pixels);
    let ticks = START + 4 * 60;
    let mut s = Scene::new(ticks, (START..ticks).step_by(60), move |t| {
        let n = if t < START { 0 } else { (t - START) / 60 + 1 };
        Picture { w: W, h: H, pixels: all[n % 4].clone() }
    });
    s.rests = (1..=4).map(|k| START + 60 * k - 1).collect();
    s
}

/// Code scrolled with three flicks, each slowing down, then a rest to read.
fn scroll() -> Scene {
    let code = page(W - 260, true);
    let mut at = vec![0; START];
    let (mut y, mut v) = (0f32, 0f32);
    for t in 0..180 {
        if t % 60 == 0 {
            v = 70. + 20. * (t / 60) as f32;
        }
        y += v;
        v *= 0.94;
        at.push(y as usize);
    }
    at.resize(at.len() + 60, y as usize);
    let shots: Vec<_> = (1..at.len()).filter(|&t| at[t] != at[t - 1]).collect();
    let mut side = Picture::new(260, H, [56, 48, 44]);
    let mut font = Type::new(15.);
    for i in 0..40 {
        font.write(&mut side, 20, 30 + 26 * i, &format!("part_{:02}.rs", i * 7 % 40), |_| [190, 180, 170]);
    }
    let mut s = Scene::new(at.len(), shots, move |t| {
        let mut p = Picture::new(W, H, DARK);
        p.copy([0, 0, 260, H], &side, 0, 0);
        p.copy([260, 0, W - 260, H], &code, 0, at[t]);
        p
    });
    s.moving = START..START + 180;
    s.rests = vec![s.ticks - 1];
    s
}

/// A window of text carried around over a photograph, then let go.
fn drag() -> Scene {
    let (text, back) = (page(1100, false), photo(W, H, 5));
    let place = |t: usize| {
        let a = t.clamp(START, START + 180) - START;
        let a = a as f32 / 180. * std::f32::consts::TAU;
        ((410. + 330. * (a * 1.5).sin()) as usize, (140. - 90. * a.cos() + 40. * (a * 3.).sin()) as usize)
    };
    let shots: Vec<_> = (1..START + 240).filter(|&t| place(t) != place(t - 1)).collect();
    let mut s = Scene::new(START + 240, shots, move |t| {
        let (x, y) = place(t);
        let mut p = Picture { w: W, h: H, pixels: back.pixels.clone() };
        p.fill([x, y, 1100, 40], [200, 190, 185]);
        p.copy([x, y + 40, 1100, 700], &text, 0, 20 * LINE);
        p
    });
    s.moving = START..START + 180;
    s.rests = vec![s.ticks - 1];
    s
}

/// 24 pictures a second over the whole screen: slow pans with film grain, and two hard cuts.
/// From the first cut to the second a small sign moves over it at a pace of its own.
fn film() -> Scene {
    let sign = |t: usize| (100..200).contains(&t).then(|| t / 3 * 3);
    let film: Vec<_> = (0..200).map(|i| i * 5 / 2).collect();
    let mut shots: Vec<_> = film.iter().copied().chain((0..500).filter(|&t| sign(t) == Some(t))).collect();
    shots.sort();
    let views = [21, 22, 23].map(|s| photo(W + 480, H + 120, s));
    let grain: Vec<i8> = (0..1 << 20).map(|i| (mix(i, 77) % 13) as i8 - 6).collect();
    let mut s = Scene::new(START + 240, shots, move |now| {
        let t = film[film.partition_point(|&t| t <= now) - 1];
        let (part, k) = (t / 100 % 3, t % 100);
        let mut p = Picture::new(W, H, [0; 3]);
        p.copy([0, 0, W, H], &views[part], if part == 1 { 400 - 4 * k } else { 4 * k }, k);
        // Somebody walks through.
        let x = 200 + 12 * k;
        for y in 300..H {
            let half = if y < 420 { 50 } else { 90 + (y - 420) / 12 };
            for p in p.pixels[4 * (y * W + x - half + 100)..][..8 * half].chunks_exact_mut(4) {
                for (c, d) in p.iter_mut().zip([50, 44, 70]) {
                    *c = (*c / 6).saturating_add(d);
                }
            }
        }
        let mut at = mix(t as u32, 5) as usize;
        for row in p.pixels.chunks_exact_mut(4 * W) {
            at = (at * 31 + 17) % ((1 << 20) - W);
            for (p, &g) in row.chunks_exact_mut(4).zip(&grain[at..]) {
                p[..3].iter_mut().for_each(|c| *c = c.saturating_add_signed(g));
            }
        }
        if let Some(t) = sign(now) {
            p.fill([1500 + 2 * (t - 100), 80, 120, 40], [60, 200, 250]);
        }
        p
    });
    s.moving = START..s.ticks;
    s
}

/// The same film in a window on a page of text, beside something small that turns. Then it is paused.
fn window() -> Scene {
    const FILM: Area = [60, 180, 1200, 675];
    let (film, text) = (film(), page(W, false));
    let playing = START + 180;
    let shots = film.shots.iter().copied().filter(|&t| t < playing).chain((0..playing).step_by(6));
    let mut shots: Vec<_> = shots.collect();
    shots.sort();
    let mut s = Scene::new(playing + 60, shots, move |t| {
        let full = Picture { w: W, h: H, pixels: film.draw(film.shot(t)) };
        let mut p = Picture::new(W, H, PAPER);
        p.copy([0, 0, W, 170], &text, 0, 5 * LINE);
        p.copy([1280, 180, 640, 780], &text, 0, 30 * LINE);
        p.copy(FILM, &full, 360, 260);
        for i in 0..8 {
            let (sin, cos) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
            let c = if i == t / 6 % 8 { 40 } else { 190 };
            p.fill([(1600. + 18. * cos) as usize, (1000. + 18. * sin) as usize, 8, 8], [c; 3]);
        }
        p
    });
    s.moving = START..playing;
    s.rests = vec![playing - 1, s.ticks - 1];
    s.crops = vec![[340, 300, 640, 360]];
    s.still = vec![[1280, 200, 640, 360], [1280, 560, 640, 360]];
    s
}

/// A drive over open ground at 60 pictures a second, with a gauge that stands still.
fn game() -> Scene {
    const SKY: usize = 420;
    let (ground, sky) = (ground(2048), photo(2 * W, 2 * SKY, 32));
    let mut font = Type::new(30.);
    let mut gauge = Picture::new(300, 90, [30, 30, 30]);
    font.write(&mut gauge, 20, 36, "SPEED 214", |_| [90, 230, 250]);
    font.write(&mut gauge, 20, 76, "LAP 2 OF 3", |_| [240, 240, 240]);
    // Every second time the ground is mirrored, so it has no seams.
    let inside = |v: f32| if v as usize & 2048 > 0 { 2047 - (v as usize & 2047) } else { v as usize & 2047 };
    let ticks = START + 240;
    let mut s = Scene::new(ticks, 1..ticks, move |t| {
        let f = t as f32;
        let turn = 0.5 * (f / 50.).sin();
        let mut p = Picture::new(W, H, [0; 3]);
        p.copy([0, 0, W, SKY], &sky, (W as f32 / 2. + 700. * turn) as usize, 100);
        let (sin, cos) = turn.sin_cos();
        for y in SKY..H {
            let far = 90_000. / (y - SKY + 12) as f32;
            let side = far / 900.;
            let (mut u, mut v) = (far * sin - 960. * side * cos, f * 22. + far * cos + 960. * side * sin);
            u += 4096.;
            v += 4096.;
            let shade = (256. - far / 40.).max(60.) as u32;
            for q in p.pixels[4 * y * W..][..4 * W].chunks_exact_mut(4) {
                let a = 4 * (inside(v) * 2048 + inside(u));
                for (q, &c) in q.iter_mut().zip(&ground.pixels[a..a + 3]) {
                    *q = (c as u32 * shade >> 8) as u8;
                }
                u += side * cos;
                v -= side * sin;
            }
        }
        p.copy([60, 940, 300, 90], &gauge, 0, 0);
        p
    });
    s.moving = START..s.ticks;
    s
}
