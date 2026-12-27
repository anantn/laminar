//! A made-up desktop for viewer tests. It captures no screen, injects no input
//! and listens where it's told, so it can run beside a real host.
//!
//!     desk 127.0.0.1:49880 FONT OUT [CODE]
//!
//! A new device that shows its own code gets in once that code is in OUT/type.
//! A paired phone (examples/phone) may let one in too.
//! FONT holds 95 grey 12x24 glyphs from space on. OUT/vault keeps pairings.
//! After 300 ms without a change, OUT/frame.bgra holds the exact picture as
//! width, height and pixels. F2 toggles a movie, F3 one that fills the desktop
//! at 120 pictures a second (or MOVIE_HZ), with BARS=1 from the start flat bars that move, which
//! the engine sends partly as video and partly as exact pages. Each input prints one line,
//! and each redrawn page prints a sum of its pixels.
//!
//! It has a microphone and dictation. It prints the viewer's switch and the pitch of what it hears, and
//! "recognizes" half a second of speech as `hello there`. With LOADS=MS its recognizer loads
//! that long at every start. With MIC_USE=1 it says when
//! an app listens to the microphone: while there is a file OUT/listens.
//!
//! It is locked while there is a file OUT/locked, and a permission prompt is up while there is OUT/asks.
//! OUT/admin_front puts an administrator window in front.
//! A viewer may only watch while there is a file OUT/watch.
//!
//! With MONITORS it starts itself again, `--beside MONITOR` in place of CODE, for one more
//! monitor beside a session.
//!
//! PASTEBOARD=NAME shares that Mac pasteboard, never the person's own. Then a line
//! of input copies something there: `text WORDS`, `image PNG` or `files PATH|PATH`,
//! and `save FOLDER` saves the files that the viewer copied.
// The C interface below comes from here.
use laminar_live::{clip, viewer};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    fs,
    path::{Path, PathBuf},
    ptr::null,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
};

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct Action {
    kind: i32,
    x: i32,
    y: i32,
    phase: i32,
    momentum: i32,
    key: u16,
    modifiers: u16,
    seq: u64,
}
/// As in core/live/src/game.rs.
#[repr(C)]
struct Pad {
    index: u8,
    caps: u8,
    kind: u8,
    lt: u8,
    rt: u8,
    buttons: u32,
    sticks: [i16; 4],
    touch: [[u16; 3]; 2],
    motion: [i16; 6],
}
#[repr(C)]
struct Feel {
    index: u8,
    kind: u8,
    length: u8,
    data: [u8; 24],
}
#[repr(C)]
struct Adapter {
    inject: Option<extern "C" fn(*mut c_void, Action) -> bool>,
    controller: Option<extern "C" fn(*mut c_void, Pad)>,
    cursor: Option<extern "C" fn(*mut c_void, bool)>,
    locked: Option<extern "C" fn() -> bool>,
    sure: Option<extern "C" fn() -> bool>,
    playing: Option<extern "C" fn() -> bool>,
    poll: *const c_void,
    surface: *const c_void,
    asking: Option<extern "C" fn() -> bool>,
    admin_front: Option<extern "C" fn() -> bool>,
}
#[repr(C)]
struct Settings {
    width: u32,
    height: u32,
    scale: u32,
    relay: u32,
    mirror: u32,
    saved: [u8; 8192],
    length: usize,
    pc_screen: u32,
    phone_session: u32,
}
type Yes = extern "C" fn(*mut c_void) -> bool;
unsafe extern "C" {
    fn live_new(host: i32) -> *mut c_void;
    fn live_feel(l: *mut c_void, f: *mut Feel) -> i32;
    fn live_close(l: *mut c_void);
    fn live_end(l: *mut c_void, why: i32) -> i32;
    fn live_controlling(l: *mut c_void, enabled: i32) -> i32;
    fn live_adapter(l: *mut c_void, a: Adapter);
    fn live_set_computer(l: *mut c_void, name: *const c_char) -> i32;
    #[cfg(target_os = "macos")]
    fn live_clipboard(l: *mut c_void, display: *const c_char) -> i32;
    fn live_pairing(
        l: *mut c_void,
        ui: Option<extern "C" fn(i32, *const c_char, u32) -> i32>,
        automatic: i32,
    );
    fn live_desk(l: *const c_void) -> *const c_void;
    fn live_monitors(list: extern "C" fn(*mut c_char, usize) -> usize);
    fn live_beside(arguments: *const c_char, on_file: Option<extern "C" fn(&mut Settings) -> bool>);
    fn live_beside_serve(l: *mut c_void, s: &mut Settings, end: extern "C" fn()) -> i32;
    fn live_listening(l: *const c_void) -> i32;
    fn live_screens(l: *mut c_void, choices: i32) -> i32;
    fn live_showing(l: *const c_void, out: *mut c_char);
    fn live_add_viewer(s: &mut Settings, added: *const c_char) -> i32;
    fn live_desk_type(d: *const c_void, id: u32, code: *const c_char) -> i32;
    fn live_open(
        l: *mut c_void,
        at: *const c_char,
        code: *const c_char,
        stun: *const c_char,
        rendezvous: *const c_char,
        s: &mut Settings,
    ) -> i32;
    fn live_host_run(
        l: *mut c_void,
        ctx: *mut c_void,
        running: Yes,
        ready: Yes,
        service: extern "C" fn(*mut c_void, u64, u64) -> i32,
    );
    fn live_frame(l: *mut c_void, p: *const u8, stride: usize, t: u64, scene: u32) -> i32;
    fn live_capture(l: *mut c_void, p: *const f32, frames: usize) -> i32;
    fn live_microphone(l: *mut c_void, on: i32) -> i32;
    fn live_mic_use(l: *mut c_void, on: i32) -> i32;
    fn live_mic_wanted(l: *mut c_void) -> i32;
    fn live_render(l: *mut c_void, p: *mut f32, s: &mut [f64; 5]) -> i32;
    fn live_dictation(l: *mut c_void, on: i32) -> i32;
    fn live_speech(l: *mut c_void, take: &mut u32, pcm: *mut f32) -> i32;
    fn live_words(l: *mut c_void, take: u32, kind: i32, text: *const c_char) -> i32;
    fn live_pointer(l: *mut c_void, x: f32, y: f32) -> i32;
    fn live_sprite(l: *mut c_void, s: &mut [u32; 6], pixels: *mut u8) -> i32;
}

const WORDS: &str = "pictures arrive as exact tiles while moving areas come over video \
    each line differs from every other so nothing repeats when it scrolls past";
/// The words of one line. Its number picks them.
fn line(n: i32) -> String {
    let words: Vec<_> = WORDS.split_whitespace().collect();
    let mut text = format!("{n:4} ");
    let mut r = n as u32;
    while text.len() < 200 {
        r = r.wrapping_mul(1664525).wrapping_add(1013904223);
        text.extend([" ", words[(r >> 16) as usize % words.len()]]);
    }
    text
}
struct Desk {
    live: *mut c_void,
    font: Vec<u8>,
    out: PathBuf,
    w: usize,
    h: usize,
    pixels: Vec<u8>,
    typed: String,
    scroll: i32,
    pointer: (i32, i32),
    held: bool,
    movie: bool,
    // Two times the desktop's width, for a picture that moves by copying.
    film: Option<Vec<u8>>,
    hz: u64,
    dirty: bool,
    changed: u64,
    dumped: bool,
    scene: u32,
    next: u64,
    sound: u64,
    rumble: Option<u8>,
    wanted: bool,
    watch: bool,
    voice: Pitch,
    speech: (Pitch, usize),
    /// The take whose recognizer still loads, and until when.
    loads: Option<(u32, u64)>,
}
/// Counts a tone's waves.
#[derive(Default)]
struct Pitch {
    waves: usize,
    heard: usize,
    up: bool,
}
impl Pitch {
    /// Its pitch every half second, 0 for silence.
    fn hear(&mut self, pcm: &[f32], rate: usize) -> Option<usize> {
        for v in pcm {
            if v.abs() > 0.01 && self.up != (*v > 0.) {
                self.up = !self.up;
                self.waves += usize::from(self.up);
            }
        }
        self.heard += pcm.len();
        (self.heard >= rate / 2).then(|| std::mem::take(self).waves * 2)
    }
}
impl Desk {
    fn fill(&mut self, [x, y, w, h]: [usize; 4], [r, g, b]: [u8; 3]) {
        for y in y..(y + h).min(self.h) {
            for x in x..(x + w).min(self.w) {
                let k = (y * self.w + x) * 4;
                self.pixels[k..k + 4].copy_from_slice(&[b, g, r, 255]);
            }
        }
    }
    fn text(&mut self, x: usize, y: usize, s: &str) {
        for (i, c) in s.bytes().enumerate() {
            let glyph = usize::from(c.clamp(32, 126) - 32) * 12 * 24;
            for (n, ink) in self.font[glyph..glyph + 288].iter().enumerate() {
                let (px, py) = (x + i * 12 + n % 12, y + n / 12);
                if px < self.w && py < self.h {
                    let k = (py * self.w + px) * 4;
                    for c in &mut self.pixels[k..k + 3] {
                        *c = (u32::from(*c) * (255 - u32::from(*ink)) / 255) as u8;
                    }
                }
            }
        }
    }
    fn draw(&mut self, t: u64) {
        let (w, h) = (self.w, self.h);
        for y in 0..h {
            self.fill([0, y, w, 1], [40, 60 + (y * 60 / h) as u8, 110]);
        }
        let page = [40, 40, w * 6 / 10, h - 160];
        self.fill(page, [252, 252, 250]);
        for row in 0..(page[3] - 24) / 28 {
            let text = line(row as i32 + self.scroll / 28);
            self.text(56, 52 + row * 28, &text[..page[2] / 12 - 2]);
        }
        self.fill([40, h - 90, w - 80, 48], [255, 255, 255]);
        let typed = self.typed.clone();
        self.text(56, h - 78, &typed);
        let shade = if self.held { [220, 60, 60] } else { [80, 170, 90] };
        let (x, y) = self.pointer;
        self.fill([(x - 12).max(0) as usize, (y - 12).max(0) as usize, 24, 24], shade);
        self.play(t);
        println!("page {}", self.sum(page));
    }
    /// The same sum the link test takes of what the browser shows.
    fn sum(&self, [x, y, w, h]: [usize; 4]) -> u32 {
        let mut sum = 0u32;
        for y in y..y + h {
            for p in self.pixels[(y * self.w + x) * 4..][..w * 4].chunks_exact(4) {
                let color = u32::from_le_bytes([p[2], p[1], p[0], 0]);
                sum = (sum ^ color).wrapping_mul(16777619);
            }
        }
        sum
    }
    /// Bars 128 wide every 256, 37 further each time: where they are says which of 256 pictures it is.
    /// The last 128 stand still, so that every other picture changes less than half of the screen.
    fn bars(&mut self) {
        let row: Vec<u8> = (0..self.w)
            .flat_map(|x| if x + 128 < self.w && (x + 256 - self.scene as usize * 37 % 256) % 256 < 128 { [96, 160, 208, 255] } else { [64, 48, 32, 255] })
            .collect();
        self.pixels.chunks_exact_mut(self.w * 4).for_each(|line| line.copy_from_slice(&row));
        self.film = Some(vec![]);
    }
    fn film(&mut self, t: u64) {
        if std::env::var_os("BARS").is_some() {
            return self.bars();
        }
        let (w, h) = (self.w, self.h);
        let film = self.film.take().filter(|f| !f.is_empty()).unwrap_or_else(|| {
            let waves = |x: usize, y: usize, a: f32, b: f32| ((x as f32 * a + y as f32 * b).sin() * 50.) as i32;
            (0..h * w * 2)
                .flat_map(|i| {
                    let (x, y) = (i % (w * 2), i / (w * 2));
                    let grain = (x * 7 ^ y * 13) as i32 % 24;
                    let v = waves(x, y, 0.021, 0.013) + waves(x, y, -0.007, 0.03);
                    [128 + v, 120 + v / 2 + grain, 110 - v + grain, 255].map(|c| c as u8)
                })
                .collect()
        });
        let at = (t / 4_000_000) as usize % w;
        for y in 0..h {
            self.pixels[y * w * 4..][..w * 4].copy_from_slice(&film[(y * w * 2 + at) * 4..][..w * 4]);
        }
        self.film = Some(film);
    }
    fn play(&mut self, t: u64) {
        if !self.movie {
            return;
        }
        let (x0, y0) = (70 + self.w * 6 / 10, 64);
        // The clock counts from the start of the computer. After three days an
        // f32 of its seconds has 32 steps a second, and half the pictures were equal.
        let time = (t % 600_000_000_000) as f32 / 1e9;
        let wave = |i: usize, speed: f32| ((i as f32 / 40. + time * speed).sin() * 60.) as i32;
        let across: Vec<_> = (0..(self.w - x0 - 30).min(640)).map(|x| wave(x, 3.)).collect();
        for y in 0..(self.h - 220).min(360) {
            let down = wave(y, -2.);
            for (x, a) in across.iter().enumerate() {
                let k = ((y0 + y) * self.w + x0 + x) * 4;
                let grain = (x * 7 ^ y * 13) as i32 % 24;
                self.pixels[k] = (128 + a + down) as u8;
                self.pixels[k + 1] = (128 + a - down / 2 + grain) as u8;
                self.pixels[k + 2] = (120 + down + grain) as u8;
            }
        }
    }
    fn dump(&self) -> std::io::Result<()> {
        if BESIDE.get().is_some() {
            return Ok(());
        }
        let mut b = [self.w as u32, self.h as u32].map(u32::to_le_bytes).concat();
        b.extend(&self.pixels);
        fs::write(self.out.join("frame.new"), b)?;
        fs::rename(self.out.join("frame.new"), self.out.join("frame.bgra"))
    }
}
extern "C" fn yes(_: *mut c_void) -> bool {
    true
}
/// The one more monitor that this process shows beside another's session.
static BESIDE: OnceLock<String> = OnceLock::new();
static OVER: AtomicBool = AtomicBool::new(false);
extern "C" fn over() {
    println!("over");
    OVER.store(true, SeqCst);
}
extern "C" fn on(_: *mut c_void) -> bool {
    !OVER.load(SeqCst)
}
/// The pairings on file, which a paired device adds to while the host runs.
static VAULT: OnceLock<PathBuf> = OnceLock::new();
fn saved() -> Settings {
    let mut s = Settings {
        width: 0,
        height: 0,
        scale: 1,
        relay: 0,
        mirror: 0,
        saved: [0; 8192],
        length: 0,
        pc_screen: 0,
        phone_session: 0,
    };
    if let Ok(saved) = fs::read(VAULT.get().unwrap()) {
        s.saved[..saved.len()].copy_from_slice(&saved);
        s.length = saved.len();
    }
    s
}
fn save(s: &Settings) {
    if BESIDE.get().is_some() {
        return;
    }
    fs::write(VAULT.get().unwrap(), &s.saved[..s.length]).unwrap();
}
/// Prints who waits. What event 6 brings holds a secret.
extern "C" fn prompt(event: i32, text: *const c_char, _: u32) -> i32 {
    let print = |what: &str| println!("{what} {}", unsafe { CStr::from_ptr(text) }.to_string_lossy());
    match event {
        1 => print("code"),
        2 => print("words"),
        4 => print("id"),
        5 => println!("waiting {}", unsafe { CStr::from_ptr(text) }.to_string_lossy()),
        6 => {
            let mut s = saved();
            if unsafe { live_add_viewer(&mut s, text) } <= 0 {
                return 0;
            }
            save(&s);
        }
        _ => {}
    }
    1
}
/// MONITORS: the ones it says it has, in live_monitors' lines.
extern "C" fn monitors(out: *mut c_char, size: usize) -> usize {
    let text = std::env::var("MONITORS").unwrap_or_default();
    if text.len() < size {
        unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), text.len()) };
    }
    text.len()
}
/// OUT/locked and OUT/asks: files that are there while it is locked, or has a prompt up.
fn there(name: &str) -> bool {
    VAULT.get().is_some_and(|v| v.with_file_name(name).exists())
}
extern "C" fn locked() -> bool {
    there("locked") || there("asks")
}
extern "C" fn admin_front() -> bool {
    there("admin_front")
}
extern "C" fn asks() -> bool {
    there("asks")
}
/// Says what came. The south button makes the controller rumble.
extern "C" fn pad(ctx: *mut c_void, p: Pad) {
    let d = unsafe { &mut *ctx.cast::<Desk>() };
    println!("pad {} {} {} {:x} {:?} {} {}", p.index, p.caps, p.kind, p.buttons, p.sticks, p.lt, p.rt);
    d.rumble = (p.buttons & 1 != 0).then_some(p.index);
}
extern "C" fn inject(ctx: *mut c_void, a: Action) -> bool {
    let d = unsafe { &mut *ctx.cast::<Desk>() };
    println!("input {} {} {} {} {} {}", a.kind, a.x, a.y, a.phase, a.key, a.modifiers);
    match a.kind {
        1 => d.pointer = (d.pointer.0 + a.x, d.pointer.1 + a.y),
        3 => d.scroll = (d.scroll - a.y).max(0),
        6 | 7 => d.held = a.kind == 6,
        8 => d.pointer = (a.x * d.w as i32 / 65536, a.y * d.h as i32 / 65536),
        11 => match a.key {
            4..=29 => {
                let base = if a.modifiers & 8 != 0 { b'A' } else { b'a' };
                d.typed.push((base + a.key as u8 - 4) as char)
            }
            44 => d.typed.push(' '),
            42 => drop(d.typed.pop()),
            59 => d.movie = !d.movie,
            60 if d.film.take().is_none() => d.film = Some(vec![]),
            _ => {}
        },
        _ => {}
    }
    d.pointer.0 = d.pointer.0.clamp(0, d.w as i32 - 1);
    d.pointer.1 = d.pointer.1.clamp(0, d.h as i32 - 1);
    d.dirty = true;
    if matches!(a.kind, 1 | 8) {
        cursor(ctx, true);
    }
    true
}
extern "C" fn cursor(ctx: *mut c_void, _: bool) {
    let d = unsafe { &*ctx.cast::<Desk>() };
    let mut shape = [16, 16, 8, 8, d.w as u32, d.h as u32];
    let mut pixels: Vec<u8> = (0..256u32)
        .flat_map(|i| if i % 16 / 2 == 4 || i / 32 == 4 { [0, 0, 0, 255] } else { [0; 4] })
        .collect();
    // A game holds the mouse there: one clear pixel.
    if d.out.join("held").exists() {
        shape = [1, 1, 0, 0, d.w as u32, d.h as u32];
        pixels = vec![0; 4];
    }
    unsafe {
        live_sprite(d.live, &mut shape, pixels.as_mut_ptr());
        live_pointer(d.live, d.pointer.0 as f32 / d.w as f32, d.pointer.1 as f32 / d.h as f32);
    }
}
extern "C" fn service(ctx: *mut c_void, now: u64, elapsed: u64) -> i32 {
    let d = unsafe { &mut *ctx.cast::<Desk>() };
    unsafe { live_mic_use(d.live, i32::from(d.out.join("listens").exists())) };
    if there("watch") != d.watch {
        d.watch = !d.watch;
        unsafe { live_controlling(d.live, i32::from(!d.watch)) };
    }
    let wanted = unsafe { live_mic_wanted(d.live) } == 1;
    if wanted != d.wanted {
        d.wanted = wanted;
        println!("microphone switch {}", i32::from(wanted));
    }
    while d.sound < elapsed + 10_000_000 {
        // 440 Hz on the left, 660 Hz on the right.
        let at = d.sound * 48 / 1_000_000;
        let wave = |i: u64, hz: f32| {
            (((at + i) % 48000) as f32 * hz * std::f32::consts::TAU / 48000.).sin() * 0.1
        };
        let pcm: Vec<f32> = (0..480).flat_map(|i| [wave(i, 440.), wave(i, 660.)]).collect();
        unsafe { live_capture(d.live, pcm.as_ptr(), 480) };
        d.sound += 10_000_000;
        let mut pcm = [0.; 480];
        if unsafe { live_render(d.live, pcm.as_mut_ptr(), &mut [0.; 5]) } == 1
            && let Some(hz) = d.voice.hear(&pcm, 48000)
        {
            println!("voice {hz}");
        }
    }
    let (mut take, mut pcm) = (0, [0.; 320]);
    loop {
        let what = unsafe { live_speech(d.live, &mut take, pcm.as_mut_ptr()) };
        let words = |kind, text: &std::ffi::CStr| unsafe { live_words(d.live, take, kind, text.as_ptr()) };
        match what {
            1 => {
                d.speech = Default::default();
                let ms = std::env::var("LOADS").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                d.loads = Some((take, elapsed + ms * 1_000_000));
            }
            2 => {
                if d.loads.is_none()
                    && let Some(hz) = d.speech.0.hear(&pcm, 16000)
                {
                    println!("speech {hz}");
                    d.speech.1 += usize::from(hz > 0);
                    match d.speech.1 {
                        1 => words(1, c"hello"),
                        2 => words(2, c"hello there"),
                        _ => 0,
                    };
                }
            }
            3 => {
                d.loads = None;
                words(3, c"");
            }
            4 => d.loads = None,
            _ => break,
        }
    }
    if let Some((take, _)) = d.loads.take_if(|l| elapsed >= l.1) {
        unsafe { live_words(d.live, take, 0, c"".as_ptr()) };
    }
    if let Some(index) = d.rumble.take() {
        let mut f = Feel { index, kind: 1, length: 5, data: [0; 24] };
        f.data[..5].copy_from_slice(&[200, 100, 0, 0, 50]);
        unsafe { live_feel(d.live, &mut f) };
    }
    // As on a real screen, a move makes no picture of its own beside a movie.
    let plays = d.movie || d.film.is_some();
    // Windows takes that long after a change of size, on a bad day.
    let late = elapsed < 14_000_000_000 && d.out.join("late").exists();
    if !late && ((d.dirty && !plays) || (plays && now >= d.next)) {
        let step = if d.film.is_some() { 1_000_000_000 / d.hz } else { 16_000_000 };
        d.next = if now > d.next + step { now + step } else { d.next + step };
        if d.film.is_some() {
            d.film(now);
        } else if d.dirty {
            d.draw(now);
        } else {
            d.play(now);
        }
        (d.dirty, d.dumped, d.changed) = (false, false, now);
        d.scene += 1;
        if unsafe { live_frame(d.live, d.pixels.as_ptr(), d.w * 4, now, d.scene) } < 0 {
            return -1;
        }
    } else if !d.dumped && now > d.changed + 300_000_000 {
        d.dumped = d.dump().is_ok();
    }
    500
}

static COPIES: std::sync::Once = std::sync::Once::new();
fn copies() {
    // The one of the name above: the process has only one.
    let clip = viewer::clipboard().unwrap();
    for line in std::io::stdin().lines().map_while(Result::ok) {
        let (what, rest) = line.split_once(' ').unwrap();
        let mut c = clip::Copied::default();
        match what {
            "text" => c.text = Some(rest.into()),
            "image" => c.image = Some(fs::read(rest).unwrap()),
            "files" => c.files = rest.split('|').map(Into::into).collect(),
            _ => {
                let saved = clip.waiting().map(|t| clip.save(&t, Path::new(rest), |_, _| true));
                println!("saved {saved:?}");
                continue;
            }
        }
        clip.copied(c);
        println!("copied {what}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, at, font, out, code @ ..] = &args[..] else { panic!("desk ADDRESS FONT OUT [CODE]") };
    let out = Path::new(out);
    VAULT.set(out.join("vault")).unwrap();
    let c = |s: &str| CString::new(s).unwrap();
    if let [flag, monitor] = code
        && flag == "--beside"
    {
        BESIDE.set(monitor.clone()).unwrap();
    } else if std::env::var_os("MONITORS").is_some() {
        let again = format!("%at\n{font}\n{}\n--beside\n%monitor", out.display());
        unsafe { live_beside(c(&again).as_ptr(), None) };
    }
    let beside = BESIDE.get().is_some();
    let mut code = c(if beside { "" } else { code.first().map_or("", |s| s) });
    // One for all sessions, as in the hosts: a dial between two waits in its listener.
    let live = unsafe { live_new(1) };
    loop {
        let mut s = saved();
        unsafe {
            if beside && live_beside_serve(live, &mut s, over) < 0 {
                return;
            }
            let adapter = Adapter {
                inject: Some(inject),
                controller: Some(pad),
                cursor: Some(cursor),
                locked: Some(locked),
                sure: None,
                playing: None,
                poll: null(),
                surface: null(),
                asking: Some(asks),
                admin_front: Some(admin_front),
            };
            live_adapter(live, adapter);
            live_set_computer(live, c("Made-up desktop").as_ptr());
            live_pairing(live, Some(prompt), 1);
            live_microphone(live, if std::env::var_os("MIC_USE").is_some() { 2 } else { 1 });
            live_monitors(monitors);
            live_screens(live, 7);
            live_dictation(live, 1);
            #[cfg(target_os = "macos")]
            if let Ok(name) = std::env::var("PASTEBOARD")
                && !beside
            {
                assert_eq!(live_clipboard(live, c(&name).as_ptr()), 1);
                COPIES.call_once(|| drop(std::thread::spawn(copies)));
            }
            let (desk, typed) = (live_desk(live) as usize, out.join("type"));
            let stop = std::sync::Arc::new(AtomicBool::new(false));
            let over = stop.clone();
            let typist = std::thread::spawn(move || {
                while !over.load(SeqCst) {
                    if !beside && let Ok(code) = fs::read_to_string(&typed) {
                        let _ = fs::remove_file(&typed);
                        let code = CString::new(code.trim()).unwrap();
                        println!("typed: {}", live_desk_type(desk as *const _, 0, code.as_ptr()));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            });
            if std::env::var_os("MONITORS").is_some() {
                // Its own screen or a separate display, as the viewer asks.
                (s.phone_session, s.width, s.height) = (1, 3440, 1440);
            }
            let empty = c"".as_ptr();
            while live_open(live, c(at).as_ptr(), code.as_ptr(), empty, empty, &mut s) < 0 {
                if beside && live_listening(live) == 0 {
                    return; // nobody came
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            // One code pairs one viewer. Later ones use what it saved.
            code = c("");
            save(&s);
            let (w, h) = (s.width as usize, s.height as usize);
            let mut shown = [0; 256];
            live_showing(live, shown.as_mut_ptr());
            println!("session {w} {h}");
            println!("shows {:?} {}", CStr::from_ptr(shown.as_ptr()), s.pc_screen);
            let mut d = Desk {
                live,
                font: fs::read(font).unwrap(),
                out: out.into(),
                w,
                h,
                pixels: vec![0; w * h * 4],
                typed: String::new(),
                scroll: 0,
                pointer: (200, 200),
                held: false,
                movie: false,
                film: std::env::var_os("BARS").map(|_| vec![]),
                hz: std::env::var("MOVIE_HZ").map_or(120, |v| v.parse().unwrap()),
                dirty: true,
                changed: 0,
                dumped: false,
                scene: 0,
                next: 0,
                sound: 0,
                wanted: false,
                watch: false,
                rumble: None,
                voice: Default::default(),
                speech: Default::default(),
                loads: None,
            };
            live_host_run(live, (&raw mut d).cast(), on, yes, service);
            stop.store(true, SeqCst);
            typist.join().unwrap();
            if beside {
                live_end(live, 2);
            }
            live_close(live);
            println!("ended");
            if beside {
                return; // the viewer asks for another
            }
        }
    }
}
