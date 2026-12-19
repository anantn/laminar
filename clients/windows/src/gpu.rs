use anyhow::{Result, ensure};
#[cfg(not(windows))]
use laminar_live::viewer::Viewer;
use laminar_live::viewer::{Movie, VideoDecoder};
use sdl3::render::{FRect, WindowCanvas};
use std::{cell::Cell, ffi::c_void, rc::Rc};
#[cfg(not(windows))]
use std::{sync::mpsc, time::Duration};

unsafe extern "C" {
    #[cfg(not(any(windows, target_vendor = "apple")))]
    fn desk_slow_gl(r: *mut c_void) -> bool;
    fn desk_vblank_track(r: *mut c_void) -> bool;
    fn desk_vblank_next() -> i64;
    fn desk_shown(r: *mut c_void, queued: *mut u32, shown: *mut u32, ago: *mut i64) -> bool;
    fn desk_create(renderer: *mut c_void) -> *mut c_void;
    fn desk_free(d: *mut c_void);
    fn desk_parts(c: *mut u32);
    #[cfg(windows)]
    fn desk_movie(d: *mut c_void, data: *const u8, n: i32, dims: *const u32, sparse: bool) -> bool;
    #[cfg(not(windows))]
    fn desk_ready(d: *mut c_void);
    #[cfg(not(windows))]
    fn desk_unit(d: *mut c_void, data: *const u8, n: i32, dims: *const u32) -> bool;
    #[cfg(not(windows))]
    fn desk_finish(d: *mut c_void, dims: *const u32, sparse: bool) -> bool;
    fn desk_rect(d: *mut c_void, x: u32, y: u32, w: u32, h: u32, bytes: *const u8);
    #[cfg(windows)]
    fn desk_card_av1(d: *mut c_void) -> bool;
    #[cfg(windows)]
    fn desk_soft(d: *mut c_void) -> bool;
    #[cfg(not(windows))]
    fn desk_patches(d: *mut c_void, areas: *const [u32; 4], data: *const *const u8, n: i32) -> bool;
    fn desk_draw(d: *mut c_void, x: f32, y: f32, w: f32, h: f32, linear: bool) -> bool;
}

struct Plane {
    handle: *mut c_void,
    count: Cell<u64>,
    failed: Cell<bool>,
    #[cfg(not(windows))]
    beside: Beside,
}
impl Drop for Plane {
    fn drop(&mut self) {
        #[cfg(not(windows))]
        self.beside.end();
        unsafe { desk_free(self.handle) }
    }
}

/// Decodes on a thread of its own, one picture at a time. Waiting for it took 4 to 12 ms
/// of every picture, and keys and the mouse waited with it.
#[cfg(not(windows))]
struct Beside {
    ask: Option<mpsc::Sender<(Vec<u8>, [u32; 8])>>,
    done: mpsc::Receiver<Option<u64>>,
    thread: Option<std::thread::JoinHandle<()>>,
    picture: std::cell::RefCell<Option<Picture>>,
    /// When pictures were handed over and when they were done, until somebody asks.
    times: std::cell::RefCell<Vec<(u64, u64)>>,
}
/// What is drawn once it is decoded.
#[cfg(not(windows))]
struct Picture {
    asked: u64,
    dims: [u32; 8],
    selected: Vec<u8>,
    patches: Vec<([u32; 4], std::sync::Arc<Vec<u8>>)>,
}
#[cfg(not(windows))]
impl Beside {
    fn new(plane: *mut c_void) -> Result<Self> {
        let (ask, asked) = mpsc::channel::<(Vec<u8>, [u32; 8])>();
        let (tell, done) = mpsc::channel();
        // The renderer's thread leaves the decoder alone until it hears of the
        // picture, and frees it only after this thread has ended.
        let plane = plane as usize;
        let thread = std::thread::Builder::new().name("decode".into()).spawn(move || {
            for (unit, dims) in asked {
                let ok = unsafe { desk_unit(plane as _, unit.as_ptr(), unit.len() as _, dims.as_ptr()) };
                if tell.send(ok.then(Viewer::now)).is_err() {
                    return;
                }
            }
        })?;
        Ok(Self { ask: Some(ask), done, thread: Some(thread), picture: Default::default(), times: Default::default() })
    }
    fn end(&mut self) {
        self.ask = None;
        let _ = self.thread.take().map(|t| t.join());
    }
}

// Viewer and presenter are serial owners on the SDL thread. The canvas
// outlives both; no AVFrame, patch or packet pointer escapes the callback.
#[derive(Clone)]
pub struct Decoder(Rc<Plane>);
impl Decoder {
    pub fn new(canvas: &WindowCanvas) -> Result<Self> {
        let handle = unsafe { desk_create(canvas.raw().cast()) };
        ensure!(!handle.is_null(), "D3D11 video device unavailable");
        Ok(Self(Rc::new(Plane {
            handle,
            count: Cell::new(0),
            failed: Cell::new(false),
            #[cfg(not(windows))]
            beside: Beside::new(handle)?,
        })))
    }
    pub fn count(&self) -> u64 {
        self.0.count.get()
    }
    #[cfg(windows)]
    pub fn failed(&self) -> bool {
        self.0.failed.get()
    }
    /// A picture couldn't be decoded or drawn. Said once.
    #[cfg(target_os = "linux")]
    pub fn failed(&self) -> bool {
        self.0.failed.take()
    }
    /// Whether a picture is still being decoded, after `most` of waiting for it.
    #[cfg(not(windows))]
    pub fn busy(&self, most: Duration) -> bool {
        let beside = &self.0.beside;
        if beside.picture.borrow().is_none() {
            return false;
        }
        let decoded = match beside.done.recv_timeout(most) {
            Err(mpsc::RecvTimeoutError::Timeout) => return true,
            done => done.unwrap_or(None),
        };
        let p = beside.picture.take().unwrap();
        if let Some(done) = decoded {
            beside.times.borrow_mut().push((p.asked, done));
        }
        if decoded.is_some() && self.finish(&p) {
            self.0.count.set(self.count() + 1);
        } else {
            self.0.failed.set(true);
        }
        false
    }
    /// When each picture was handed over and when it was done, since the last call.
    #[cfg(target_os = "linux")]
    pub fn times(&self) -> Vec<(u64, u64)> {
        self.0.beside.times.take()
    }
    /// Onto the plane, with its exact parts.
    #[cfg(not(windows))]
    fn finish(&self, p: &Picture) -> bool {
        let d = self.0.handle;
        let [w, h] = [p.dims[0], p.dims[1]].map(|n| n as usize);
        let Some(tiles) = super::coverage::Tiles::new(w, h, &p.selected) else { return false };
        let sparse = !tiles.full();
        unsafe {
            if !desk_finish(d, p.dims.as_ptr(), sparse) {
                return false;
            }
            let (areas, data): (Vec<_>, Vec<_>) = p.patches.iter().map(|(area, data)| (*area, data.as_ptr())).unzip();
            if areas.is_empty() || !desk_patches(d, areas.as_ptr(), data.as_ptr(), areas.len() as _) {
                for ([x, y, w, h], data) in areas.iter().zip(data) {
                    desk_rect(d, *x, *y, *w, *h, data);
                }
            }
            if sparse {
                tiles.spans(|x, y, w, h| desk_rect(d, x, y, w, h, std::ptr::null()));
            }
        }
        true
    }
    pub fn draw(&self, a: FRect, linear: bool) -> Result<()> {
        #[cfg(not(windows))]
        while self.busy(Duration::from_secs(1)) {}
        ensure!(
            unsafe { desk_draw(self.0.handle, a.x, a.y, a.w, a.h, linear) },
            "D3D11 present failed"
        );
        Ok(())
    }
}

impl VideoDecoder for Decoder {
    fn gpu(&self) -> bool {
        true
    }
    fn av1(&self) -> bool {
        // The Deck's VAAPI has no AV1 decoder; HEVC is the better codec there.
        #[cfg(not(windows))]
        return false;
        #[cfg(windows)]
        unsafe {
            desk_card_av1(self.0.handle)
        }
    }
    fn decode(&mut self, _: usize, _: usize, _: &[u8], _: &mut [u8]) -> bool {
        false
    }
    #[cfg(not(windows))]
    fn later(&self) -> bool {
        true
    }
    #[cfg(not(windows))]
    fn text(&mut self, patches: &[laminar_live::viewer::Patch]) -> bool {
        let mut picture = self.0.beside.picture.borrow_mut();
        let Some(p) = &mut *picture else { return false };
        let [w, h] = [p.dims[0], p.dims[1]].map(|n| n as usize);
        if patches.iter().any(|(r, data)| r.x + r.w > w || r.y + r.h > h || data.len() != r.w * r.h * 4) {
            return false;
        }
        p.patches = patches.iter().map(|(r, data)| ([r.x, r.y, r.w, r.h].map(|n| n as u32), data.clone())).collect();
        true
    }
    fn movie(&mut self, f: Movie<'_>) -> bool {
        let [w, h] = f.canvas;
        let [cw, ch] = f.coded;
        let [x, y, rw, rh] = f.destination;
        let dims = [w, h, cw, ch, x, y, rw, rh];
        if dims.iter().any(|&n| n > 3840)
            || x + rw > w
            || y + rh > h
            || f.unit.len() > i32::MAX as usize
        {
            return false;
        }
        let Some(tiles) = super::coverage::Tiles::new(w, h, f.selected) else {
            return false;
        };
        #[cfg(not(windows))]
        {
            let _ = tiles;
            if f.patches.iter().any(|(r, data)| r.x + r.w > w || r.y + r.h > h || data.len() != r.w * r.h * 4) {
                return false;
            }
            while self.busy(Duration::from_secs(1)) {}
            // The one before it failed: the session ends as if this one had.
            if self.0.failed.take() {
                return false;
            }
            unsafe { desk_ready(self.0.handle) };
            let dims = dims.map(|n| n as u32);
            let now = Viewer::now();
            let asked = self.0.beside.ask.as_ref().is_some_and(|a| a.send((f.unit.to_vec(), dims)).is_ok());
            if asked {
                let selected = f.selected.to_vec();
                let patches = f.patches.iter().map(|(r, data)| ([r.x, r.y, r.w, r.h].map(|n| n as u32), data.clone())).collect();
                *self.0.beside.picture.borrow_mut() = Some(Picture { asked: now, dims, selected, patches });
            }
            asked
        }
        #[cfg(windows)]
        self.movie_now(f, dims, tiles)
    }
}
#[cfg(windows)]
impl Decoder {
    fn movie_now(&self, f: Movie<'_>, dims: [usize; 8], tiles: super::coverage::Tiles<'_>) -> bool {
        let [w, h] = f.canvas;
        let sparse = !tiles.full();
        let d = self.0.handle;
        unsafe {
            if !desk_movie(
                d,
                f.unit.as_ptr(),
                f.unit.len() as _,
                dims.map(|n| n as u32).as_ptr(),
                sparse,
            ) {
                self.0.failed.set(true);
                return false;
            }
            for (r, data) in f.patches {
                if r.x + r.w > w || r.y + r.h > h || data.len() != r.w * r.h * 4 {
                    return false;
                }
                desk_rect(d, r.x as _, r.y as _, r.w as _, r.h as _, data.as_ptr());
            }
            if sparse {
                tiles.spans(|x, y, w, h| desk_rect(d, x, y, w, h, std::ptr::null()));
            }
        }
        if self.count() == 0 && unsafe { desk_soft(d) } {
            super::trace("No hardware decoder for these pictures: the processor decodes them");
        }
        self.0.count.set(self.count() + 1);
        true
    }
}

// Bounded playback of a signed-fixture recording for process-scoped GPU
// counters. No pairing, network sockets, keyboard grab or desktop capture.
#[cfg(windows)]
pub fn probe(canvas: &mut WindowCanvas, pump: &mut sdl3::EventPump) -> Result<()> {
    use std::{
        io::{Read, Write},
        time::{Duration, Instant},
    };
    let dir = super::windows::directory()?;
    let mut output = std::fs::File::create_new(dir.join("probe.csv"))?;
    writeln!(output, "pid,d3d11_frames,submit_us,sparse")?;
    let mut decoder = Decoder::new(canvas)?;
    let mut clip = std::fs::File::open(dir.join("probe.bin"))?;
    let start = Instant::now();
    let mut map = [255; 64]; // 30 x 17 tiles
    for i in 0..480 {
        if pump.poll_iter().any(|e| matches!(e, sdl3::event::Event::Quit { .. })) {
            break;
        }
        ensure!(start.elapsed() < Duration::from_secs(14), "probe timed out");
        let mut len = [0; 4];
        clip.read_exact(&mut len)?;
        let n = u32::from_le_bytes(len) as usize;
        ensure!((2..=4_194_304).contains(&n));
        let mut unit = vec![0; n];
        clip.read_exact(&mut unit)?;
        let sparse = i % 2 != 0;
        map[0] = if sparse { 0 } else { 255 };
        ensure!(
            decoder.movie(Movie {
                canvas: [1920, 1080],
                coded: [1920, 1080],
                destination: [0, 0, 1920, 1080],
                selected: &map,
                unit: &unit,
                patches: &[]
            }),
            "probe decode failed"
        );
        decoder.draw(FRect::new(0., 0., 1280., 720.), true)?;
        ensure!(canvas.present(), "probe present failed");
        writeln!(
            output,
            "{},{},{},{}",
            std::process::id(),
            decoder.count(),
            start.elapsed().as_micros(),
            u8::from(sparse)
        )?;
        std::thread::sleep(
            Duration::from_micros(decoder.count() * 1_000_000 / 60).saturating_sub(start.elapsed()),
        );
    }
    ensure!(decoder.count() == 480, "probe interrupted");
    Ok(())
}

/// Paced presents (`--paced`): follow the window's output's vblanks.
#[cfg(not(any(windows, target_vendor = "apple")))]
pub fn slow_gl(canvas: &WindowCanvas) -> bool {
    unsafe { desk_slow_gl(canvas.raw().cast()) }
}
pub fn vblank_track(canvas: &sdl3::render::WindowCanvas) -> bool {
    unsafe { desk_vblank_track(canvas.raw() as *mut c_void) }
}
/// Microseconds to the next vblank, if the clock is running.
pub fn vblank_next() -> Option<i64> {
    let us = unsafe { desk_vblank_next() };
    (us >= 0).then_some(us)
}
static PRESENTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Present, and count it. Linux names a present by this count.
pub fn present(canvas: &mut sdl3::render::WindowCanvas) -> bool {
    PRESENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    #[cfg(windows)]
    return unsafe { desk_present(canvas.raw().cast()) };
    #[cfg(not(windows))]
    canvas.present()
}

#[cfg(windows)]
unsafe extern "C" {
    fn desk_present(r: *mut c_void) -> bool;
    fn desk_present_mode(r: *mut c_void, mode: i32);
    fn desk_tear_counts(c: *mut u32);
    fn desk_pending(r: *mut c_void) -> bool;
    fn desk_buffers(r: *mut c_void) -> u32;
}
/// Buffers in the window's swap chain.
#[cfg(windows)]
pub fn buffers(canvas: &sdl3::render::WindowCanvas) -> u32 {
    unsafe { desk_buffers(canvas.raw().cast()) }
}
/// A present still waits for its refresh.
#[cfg(windows)]
pub fn pending(canvas: &sdl3::render::WindowCanvas) -> bool {
    unsafe { desk_pending(canvas.raw().cast()) }
}
/// How pictures reach the screen on Windows.
#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Show {
    /// At once, tearing where the window owns the screen.
    Tear,
    /// At the next refresh, the newest picture replacing any still waiting.
    Next,
    /// At the next refresh, one picture queued, the present blocking.
    Vsync,
    /// Vsync, presented just before each refresh.
    Paced,
}
#[cfg(windows)]
impl Show {
    pub const ALL: [Show; 4] = [Show::Tear, Show::Next, Show::Vsync, Show::Paced];
    pub fn name(self) -> &'static str {
        match self {
            Show::Tear => "tear",
            Show::Next => "next",
            Show::Vsync => "vsync",
            Show::Paced => "paced",
        }
    }
    pub fn describe(self) -> &'static str {
        match self {
            Show::Tear => "Pictures: at once (may tear)",
            Show::Next => "Pictures: next refresh, newest only (no tearing)",
            Show::Vsync => "Pictures: vsync, one queued (no tearing)",
            Show::Paced => "Pictures: paced vsync (no tearing)",
        }
    }
    /// From `--present=NAME`, else `--paced` or `--vsync`; None: the default.
    pub fn from_args() -> Option<Show> {
        let args: Vec<String> = std::env::args().collect();
        if let Some(name) = args.iter().find_map(|a| a.strip_prefix("--present=")) {
            if let Some(&m) = Show::ALL.iter().find(|m| m.name() == name) {
                return Some(m);
            }
            eprintln!("--present={name}: unknown, using the default");
        }
        if args.iter().any(|a| a == "--paced") {
            Some(Show::Paced)
        } else if args.iter().any(|a| a == "--vsync") {
            Some(Show::Vsync)
        } else {
            None
        }
    }
    /// The default for a screen refreshing `hz` times a second: the next
    /// refresh, without tearing, on every screen. With three buffers it costs
    /// 11 ms at 60 Hz and 5 ms at 120 Hz (decoded to shown, p50, measured on
    /// a Windows PC), against 33 and 6 ms waiting for vsync.
    pub fn default_for(_hz: f32) -> Show {
        Show::Next
    }
    pub fn following(self) -> Show {
        Show::ALL[(Show::ALL.iter().position(|&m| m == self).unwrap_or(0) + 1) % Show::ALL.len()]
    }
}
#[cfg(windows)]
static SHOW: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
#[cfg(windows)]
pub fn set_show(canvas: &sdl3::render::WindowCanvas, m: Show) {
    SHOW.store(m as u8, std::sync::atomic::Ordering::Relaxed);
    unsafe { desk_present_mode(canvas.raw().cast(), m as i32) }
}
#[cfg(windows)]
pub fn show() -> Show {
    Show::ALL[SHOW.load(std::sync::atomic::Ordering::Relaxed) as usize]
}
/// Presents since the last call: total, outside vertical blank, torn on
/// screen, composed by the DWM, not composed, composition unknown, and the
/// highest and lowest scanline a tear fell on.
#[cfg(windows)]
pub fn tear_counts() -> [u32; 8] {
    let mut c = [0; 8];
    unsafe { desk_tear_counts(c.as_mut_ptr()) };
    c
}
/// Pictures decoded whole and in two parts since the last call.
#[cfg(windows)]
pub fn parts() -> [u32; 2] {
    let mut c = [0; 2];
    unsafe { desk_parts(c.as_mut_ptr()) };
    c
}
/// Whether a present waits for the refresh after the one before it. On Windows
/// only in `Show::Next`.
#[cfg(any(windows, target_os = "linux"))]
pub fn turns(canvas: &sdl3::render::WindowCanvas, on: bool) -> bool {
    unsafe { desk_turns(canvas.raw().cast(), on) }
}
#[cfg(any(windows, target_os = "linux"))]
unsafe extern "C" {
    fn desk_turns(r: *mut c_void, on: bool) -> bool;
}
/// The count of the newest present.
pub fn queued(canvas: &sdl3::render::WindowCanvas) -> Option<u32> {
    if cfg!(windows) {
        return shown(canvas).map(|s| s.0);
    }
    Some(PRESENTS.load(std::sync::atomic::Ordering::Relaxed))
}
/// Presents queued, the newest shown (0: none yet), and how many nanoseconds
/// ago it was shown, if known.
pub fn shown(canvas: &sdl3::render::WindowCanvas) -> Option<(u32, u32, Option<u64>)> {
    let (mut queued, mut shown, mut ago) = (0, 0, -1);
    unsafe { desk_shown(canvas.raw() as *mut c_void, &mut queued, &mut shown, &mut ago) }
        .then_some((queued, shown, u64::try_from(ago).ok()))
}
