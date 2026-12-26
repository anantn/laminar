//! Runs the speech model for a host, in a process of its own: a fault in it or
//! in a graphics driver ends one dictation and not the session, and ending it
//! gives back every byte. The host starts itself again for this, and
//! `live_recognize` at the top of its main does the work.
use super::*;
use audio::HEARD;
use std::{
    env,
    ffi::{CStr, CString, OsStr, c_char, c_void},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, Sender, TryRecvError, channel},
    thread,
};

/// The first argument of the process that recognizes.
const FLAG: &str = "--recognize-speech";
const SECOND: usize = 16_000;
/// Sound without a word after one: the phrase is over.
const PAUSE: usize = SECOND * 6 / 10;
/// Time between looks at what is being said. More if one takes long.
const STEP: usize = SECOND * 3 / 10;
/// The longest phrase looked at as a whole.
const LONGEST: usize = SECOND * 15;
/// The model places a word later than it sounded. Splitting this much earlier
/// brought errors from 1.6% to 0.3%; at 80 ms words still went missing.
const LATE: usize = SECOND * 16 / 100;
/// Silence in front of what is heard. A lone "OK" or "stop" needs half a
/// second before and after it, or the model often hears nothing at all.
const LEAD: usize = SECOND / 2;
/// No microphone hears a voice this quietly.
const NOTHING: f32 = 0.0005;

const BEGIN: u8 = 1;
const SOUND: u8 = 2;
const FINISH: u8 = 3;
const FORGET: u8 = 4;

// ---- The host's end

/// Never blocks the session: threads start and end the process, read and write.
#[derive(Default)]
pub(super) struct Recognizer {
    program: PathBuf,
    library: PathBuf,
    /// Where `dictation_setup` puts the model.
    home: PathBuf,
    running: Option<Running>,
}
struct Running {
    /// Comes once the process has started. Starting and ending one takes
    /// milliseconds, so threads of their own do both.
    child: Receiver<Child>,
    to: Sender<Vec<u8>>,
    from: Receiver<(u32, i32, String)>,
    used: u64,
    // When the switch was last looked at.
    checked: u64,
    // An answer is due since then, and for which take.
    asked: Option<u64>,
    take: u32,
}
impl Drop for Running {
    fn drop(&mut self) {
        let child = std::mem::replace(&mut self.child, channel().1);
        thread::spawn(move || {
            if let Ok(mut child) = child.recv() {
                let _ = child.kill();
                let _ = child.wait();
            }
        });
    }
}

impl Recognizer {
    /// Dictation is on, and everything it needs is here.
    pub(super) fn ready(&self) -> bool {
        self.library.join(LIBRARY).exists() && model::ready(&self.home).is_some()
    }
    /// The process and the sound it holds go now, whatever it is doing.
    pub(super) fn end(&mut self) {
        self.running = None;
    }
    /// True once if someone turned dictation off while it runs. That ends it.
    pub(super) fn switched_off(&mut self, now: u64) -> bool {
        let Some(r) = &mut self.running else { return false };
        if now.saturating_sub(r.checked) < 1_000_000_000 {
            return false;
        }
        r.checked = now;
        let off = model::ready(&self.home).is_none();
        if off {
            self.end();
        }
        off
    }
    fn start(&self) -> Result<Running> {
        let mut command = Command::new(&self.program);
        let model = model::ready(&self.home).context("no model")?;
        command.arg(FLAG).arg(&self.library).arg(model);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(
            &mut command,
            0x0800_0000 | 0x0000_4000, // No console window, below normal priority.
        );
        let (to, queue) = channel::<Vec<u8>>();
        let (answer, from) = channel();
        let (started, child) = channel();
        thread::spawn(move || {
            let mut process = match command.spawn() {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("speech recognition: {e}");
                    let _ = answer.send((0, 4, crate::listed!("Dictation can’t start on this computer").into()));
                    return;
                }
            };
            let pipes = process.stdin.take().zip(process.stdout.take());
            let _ = started.send(process); // Drop waits for it, so it is never missed.
            let Some((mut stdin, mut stdout)) = pipes else { return };
            thread::spawn(move || {
                for bytes in queue {
                    if stdin.write_all(&bytes).is_err() {
                        break;
                    }
                }
            });
            let mut head = [0; 7];
            while stdout.read_exact(&mut head).is_ok() {
                let mut text = vec![0; u16::from_le_bytes([head[5], head[6]]).into()];
                if stdout.read_exact(&mut text).is_err() {
                    break;
                }
                let take = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
                let text = String::from_utf8_lossy(&text).into_owned();
                if answer.send((take, head[4].into(), text)).is_err() {
                    break;
                }
            }
        });
        let now = clock();
        Ok(Running { child, to, from, used: now, checked: now, asked: None, take: 0 })
    }
    pub(super) fn send(&mut self, take: u32, kind: u8, pcm: &[f32], now: u64) -> Result<()> {
        if self.running.is_none() {
            if kind != BEGIN {
                return Ok(());
            }
            self.running = Some(self.start()?);
        }
        let Some(r) = &mut self.running else { return Ok(()) };
        r.used = now;
        r.take = take;
        if matches!(kind, BEGIN | FINISH) {
            r.asked.get_or_insert(now);
        }
        let mut bytes = Vec::with_capacity(5 + pcm.len() * 4);
        bytes.push(kind);
        bytes.extend(take.to_le_bytes());
        bytes.extend(pcm.iter().flat_map(|x| x.to_le_bytes()));
        let _ = r.to.send(bytes); // A dead process is noticed below.
        Ok(())
    }
    pub(super) fn answer(&mut self, now: u64) -> Option<(u32, i32, String)> {
        let r = self.running.as_mut()?;
        let failed = match r.from.try_recv() {
            Ok(answer) => {
                r.asked = None;
                if answer.1 != 4 {
                    return Some(answer);
                }
                answer.2
            }
            Err(TryRecvError::Disconnected) => crate::listed!("Dictation stopped working").into(),
            // The first time a graphics card runs it can take a while.
            Err(_) if r.asked.is_some_and(|t| now.saturating_sub(t) > 60_000_000_000) => {
                crate::listed!("Dictation stopped: speech recognition isn’t answering").into()
            }
            Err(_) => {
                if now.saturating_sub(r.used) > 300_000_000_000 {
                    self.running = None;
                }
                return None;
            }
        };
        let take = r.take;
        self.running = None;
        Some((take, 4, failed))
    }
}

/// Host: offer dictation to each viewer that connects while `dictation_setup`
/// says it is on and ready. Call once, before the first open. `library` is the
/// folder with transcribe.cpp, or NULL for the one packed with the host. On
/// Windows, where none is packed, `dictation_setup` brings it. The model loads
/// when someone first dictates. It is gone when the session ends, or 5 minutes
/// after its last use.
#[unsafe(no_mangle)]
unsafe extern "C" fn live_recognizer(l: &mut Live, library: *const c_char) -> i32 {
    ffi::status(|| {
        ensure!(l.host && l.link.is_none());
        let program = env::current_exe()?;
        let library = match library.is_null() {
            true if beside() || !cfg!(windows) => program.parent().context("no folder")?.join(PACKED),
            // dictation_setup brings it with the model.
            true => model::home()?.join(PACKED),
            // Windows loads libraries only from a full path.
            false => std::path::absolute(unsafe { CStr::from_ptr(library) }.to_str()?)?,
        };
        let r = Recognizer { program, library, home: model::home()?, running: None };
        let ready = r.ready();
        l.dictation.recognizer = Some(r);
        Ok(ready.into())
    })
}
/// The first line of every host's main. Returns -1 to carry on as the host.
/// Otherwise this process recognized speech for a host, or changed the switch
/// for `--dictation`, and ends with the code returned.
#[unsafe(no_mangle)]
pub extern "C" fn live_recognize() -> i32 {
    let mut args = env::args_os().skip(1);
    let first = args.next();
    if first.as_deref() == Some(OsStr::new("--dictation")) {
        let word = args.next().map(|w| w.to_string_lossy().into_owned());
        return match model::command(word.as_deref()) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e:#}");
                1
            }
        };
    }
    if first.as_deref() != Some(OsStr::new(FLAG)) {
        return -1;
    }
    let (Some(library), Some(model)) = (args.next(), args.next()) else { return 2 };
    match work(Path::new(&library), Path::new(&model)) {
        Ok(()) => 0,
        Err(e) => {
            // Nobody reads this but a person running it by hand.
            eprintln!("{e:#}");
            say(u32::MAX, 4, crate::listed!("This computer can’t run speech recognition"));
            1
        }
    }
}
// ---- The recognizing process

fn say(take: u32, kind: u8, text: &str) -> bool {
    let end = text.floor_char_boundary(u16::MAX.into());
    let mut bytes = take.to_le_bytes().to_vec();
    bytes.push(kind);
    bytes.extend((end as u16).to_le_bytes());
    bytes.extend(&text.as_bytes()[..end]);
    let mut out = std::io::stdout().lock();
    out.write_all(&bytes).and_then(|()| out.flush()).is_ok()
}

fn work(library: &Path, model: &Path) -> Result<()> {
    // A game and the host itself come first. On Windows start() sees to it, and
    // on a Mac this uses the graphics card.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::nice(5);
    }
    let (to, from) = channel();
    thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        let mut head = [0; 5];
        while input.read_exact(&mut head).is_ok() {
            let mut bytes = vec![0; if head[0] == SOUND { HEARD * 4 } else { 0 }];
            if input.read_exact(&mut bytes).is_err() {
                break;
            }
            let pcm: Vec<f32> =
                bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            let take = u32::from_le_bytes([head[1], head[2], head[3], head[4]]);
            if to.send((head[0], take, pcm)).is_err() {
                break;
            }
        }
    });
    let mut model = best(library, model)?;
    let mut phrase = Phrase::default();
    let mut take = 0;
    while let Ok(first) = from.recv() {
        // Everything that arrived meanwhile, then one look at it.
        for (kind, id, pcm) in std::iter::once(first).chain(from.try_iter()) {
            match kind {
                BEGIN => {
                    (take, phrase) = (id, Phrase { cost: phrase.cost, ..Default::default() });
                    say(take, 0, "");
                }
                SOUND if id == take => phrase.pcm.extend(pcm),
                FINISH if id == take => {
                    if let Some(words) = phrase.finish(&mut |pcm| model.hear(pcm))? {
                        say(take, 2, &words);
                    }
                    say(take, 3, "");
                }
                FORGET if id == take => phrase.drop_to(usize::MAX),
                _ => {}
            }
        }
        for (kind, words) in phrase.look(&mut |pcm| model.hear(pcm))? {
            say(take, kind, &words);
        }
    }
    Ok(())
}

/// A word and the samples it spans.
#[derive(Clone, Debug)]
struct Word {
    text: String,
    from: usize,
    to: usize,
}
type Hear<'a> = &'a mut dyn FnMut(&[f32]) -> Result<Vec<Word>>;

/// What was said and isn't settled. The model hears all of it each time, which
/// is how it is most accurate, and its own word times say where a pause is. A
/// loudness threshold would fail with a fan or a poor microphone.
#[derive(Default)]
struct Phrase {
    pcm: Vec<f32>,
    /// Samples at the last look, and how many went by during it.
    seen: usize,
    cost: usize,
    /// The words of the last look.
    last: Vec<String>,
    /// Where they ended, if quiet followed.
    ended: Option<usize>,
    /// The last text heard with a full stop at its end.
    stopped: String,
}
impl Phrase {
    fn silent(&self) -> bool {
        self.pcm
            .chunks(HEARD)
            .all(|c| c.iter().map(|x| x * x).sum::<f32>() < NOTHING * NOTHING * c.len() as f32)
    }
    /// Much quieter now than the phrase was. Only a hint to look soon: with a
    /// loud fan it never comes, and looks keep their usual pace.
    fn hushed(&self) -> bool {
        let power = |s: &[f32]| s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32;
        let now = self.pcm.len().saturating_sub(PAUSE / 2);
        power(&self.pcm[now..]) * 16.0 < power(&self.pcm)
    }
    fn drop_to(&mut self, at: usize) {
        self.pcm.drain(..at.min(self.pcm.len()));
        self.seen = self.pcm.len();
        self.last.clear();
        self.ended = None;
    }
    /// How many words are a finished sentence with a pause after it, which the
    /// last look heard the same way. Settling it early keeps looks quick.
    fn sentence(&self, words: &[Word]) -> Option<usize> {
        let end = |i: &usize| {
            words[i - 1].text.ends_with(['.', '?', '!'])
                && words[*i].from >= words[i - 1].to + SECOND / 5
        };
        let same = words.iter().zip(&self.last).take_while(|(a, b)| a.text.trim() == *b).count();
        (1..(same + 1).min(words.len().saturating_sub(2))).rev().find(end)
    }
    fn hear(&mut self, hear: Hear) -> Result<Vec<Word>> {
        self.seen = self.pcm.len();
        if self.silent() {
            return Ok(vec![]);
        }
        let began = clock();
        let mut led = vec![0.0; LEAD];
        led.extend(&self.pcm);
        let mut words = hear(&led)?;
        for w in &mut words {
            (w.from, w.to) = (w.from.saturating_sub(LEAD), w.to.saturating_sub(LEAD));
        }
        let text = join(&words);
        if stops(&text) {
            self.stopped = text;
        }
        self.cost = ((clock() - began) / 1000 * SECOND as u64 / 1_000_000) as usize;
        Ok(words)
    }
    /// The model gives a sentence its full stop in one look and not the next.
    /// One look that heard as many words, ending in the same one, is enough.
    fn settle(&mut self, mut text: String) -> String {
        let stopped = std::mem::take(&mut self.stopped);
        let end = |s: &str| {
            let last = s.split(' ').next_back().unwrap_or("").to_lowercase();
            (s.split(' ').count(), last.replace(|c: char| !c.is_alphanumeric(), ""))
        };
        if !stops(&text) && end(&text) == end(&stopped) {
            text = text.trim_end_matches(',').into();
            text.extend(stopped.chars().next_back());
        }
        text
    }
    fn look(&mut self, hear: Hear) -> Result<Vec<(u8, String)>> {
        // At most a third of the time goes into looking, but the pause that
        // ends a phrase isn't kept waiting on a busy computer.
        let wait = if self.hushed() { STEP } else { STEP.max(self.cost * 3) };
        if self.pcm.len() < self.seen + wait {
            return Ok(vec![]);
        }
        let words = self.hear(hear)?;
        let Some(last) = words.last() else {
            // A word with silence after it was a word, even if this look
            // missed it. One at the very end may be made of noise.
            if let Some(end) = self.ended {
                let text = self.settle(self.last.join(" "));
                self.drop_to(end + SECOND / 5);
                return Ok(vec![(2, text)]);
            }
            // Keep a moment, since a word may have just begun.
            self.drop_to(self.pcm.len().saturating_sub(SECOND));
            return Ok(vec![(1, String::new())]);
        };
        if self.pcm.len() >= last.to + PAUSE {
            let at = (last.to + PAUSE / 2).min(self.pcm.len());
            let text = self.settle(join(&words));
            self.drop_to(at);
            return Ok(vec![(2, text)]);
        }
        let mut cut = self.sentence(&words);
        if cut.is_none() && self.pcm.len() > LONGEST && words.len() > 4 {
            // No pause for long: up to the widest gap in the later half.
            let gap = |i: &usize| words[*i].from.saturating_sub(words[i - 1].to);
            cut = (words.len() / 2..words.len() - 1).max_by_key(gap);
        }
        if let Some(i) = cut {
            let gap = words[i].from.saturating_sub(words[i - 1].to);
            self.drop_to((words[i - 1].to + gap / 2).saturating_sub(LATE));
            return Ok(vec![(2, join(&words[..i])), (1, join(&words[i..]))]);
        }
        self.ended = (self.pcm.len() >= last.to + SECOND / 5).then_some(last.to);
        self.last = words.iter().map(|w| w.text.trim().into()).collect();
        Ok(vec![(1, join(&words))])
    }
    fn finish(&mut self, hear: Hear) -> Result<Option<String>> {
        // Room after the last word, or the model may miss its end.
        self.pcm.extend([0.0; SECOND * 3 / 10]);
        let words = self.hear(hear)?;
        self.drop_to(self.pcm.len());
        Ok((!words.is_empty()).then(|| self.settle(join(&words))))
    }
}
fn stops(text: &str) -> bool {
    text.ends_with(['.', '?', '!'])
}
fn join(words: &[Word]) -> String {
    let words: Vec<_> = words.iter().map(|w| w.text.trim()).collect();
    words.join(" ")
}

// ---- transcribe.cpp 0.6, loaded when needed

const GRAPHICS: i32 = if cfg!(target_os = "macos") { 2 } else { 3 }; // Metal or Vulkan.
const PROCESSOR: i32 = 1;

/// The graphics card on a Mac. Elsewhere it belongs to the game and our video
/// encoder: with a full card, dictating on it made the slowest frames take twice
/// as long. On the processor it cost under 2% of the frame rate
/// (docs/dictation.md). So there the processor comes first, unless it's too
/// slow to keep up with speech and the graphics card is faster.
fn best(library: &Path, model: &Path) -> Result<Parakeet> {
    let mac = cfg!(target_os = "macos");
    let mut first = Parakeet::load(library, model, if mac { GRAPHICS } else { PROCESSOR });
    let mut took = u64::MAX;
    if let Ok(m) = &mut first {
        took = m.warm(&[1, 2, 3, 6])?;
        if mac || took < 600_000_000 {
            return first;
        }
    }
    // An Intel chip of 2019 took 2.1 s where the four cores beside it took 1.0 to
    // 1.4 s. Its first run of each length includes the driver's preparation.
    let second = Parakeet::load(library, model, if mac { PROCESSOR } else { GRAPHICS });
    match second.and_then(|mut m| {
        ensure!(m.warm(&[6, 6])? < took, "slower");
        m.warm(&[1, 2, 3])?;
        Ok(m)
    }) {
        Ok(m) => Ok(m),
        Err(_) => first,
    }
}

#[cfg(target_os = "macos")]
const LIBRARY: &str = "libtranscribe.dylib";
// In the app, where signed libraries go. Elsewhere, beside the host, under
// its version, so that installing a host or going back never replaces it.
#[cfg(target_os = "macos")]
const PACKED: &str = "../Frameworks";
#[cfg(not(target_os = "macos"))]
const PACKED: &str = "speech-0.6.0";
/// Whether this program came with the library. The Windows installer goes without it.
pub(super) fn beside() -> bool {
    env::current_exe().is_ok_and(|p| p.with_file_name(PACKED).join(LIBRARY).exists())
}
#[cfg(all(unix, not(target_os = "macos")))]
const LIBRARY: &str = "libtranscribe.so";
#[cfg(windows)]
const LIBRARY: &str = "transcribe.dll";

#[cfg(unix)]
unsafe fn open(path: &Path) -> *mut c_void {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else { return std::ptr::null_mut() };
    unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW) }
}
#[cfg(unix)]
unsafe fn symbol(library: *mut c_void, name: &CStr) -> *mut c_void {
    unsafe { libc::dlsym(library, name.as_ptr()) }
}
#[cfg(windows)]
unsafe extern "system" {
    fn LoadLibraryExW(path: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(library: *mut c_void, name: *const c_char) -> *mut c_void;
    fn AddDllDirectory(path: *const u16) -> *mut c_void;
}
#[cfg(windows)]
unsafe fn open(path: &Path) -> *mut c_void {
    use std::os::windows::ffi::OsStrExt;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    // Microsoft's runtime, which the installer leaves here on a PC without one. Only this process looks there.
    if let Ok(own) = env::current_exe().map(|p| p.with_file_name("runtime"))
        && own.is_dir()
    {
        unsafe { AddDllDirectory(wide(&own).as_ptr()) };
    }
    let path = wide(path);
    // Its own folder first, for the libraries beside it.
    unsafe { LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), 0x100 | 0x1000) }
}
#[cfg(windows)]
unsafe fn symbol(library: *mut c_void, name: &CStr) -> *mut c_void {
    unsafe { GetProcAddress(library, name.as_ptr()) }
}

/// A parameter block the library fills in. Larger than any of 0.6's, which are
/// at most 128 bytes, and only the leading fields are touched here.
#[repr(C)]
struct Block {
    size: u64,
    first: i32,
    second: i32,
    rest: [u64; 30],
}
#[repr(C)]
struct WordBlock {
    size: u64,
    from: i64,
    to: i64,
    counts: [i32; 3],
    text: *const c_char,
    rest: [u64; 8],
}
#[repr(C)]
struct TokenBlock {
    size: u64,
    id: i32,
    p: f32,
    from: i64,
    to: i64,
    counts: [i32; 2],
    text: *const c_char,
    rest: [u64; 8],
}
type Init = unsafe extern "C" fn(*mut Block);
type Object = *mut c_void;

struct Parakeet {
    session: Object,
    model: Object,
    free: [unsafe extern "C" fn(Object); 2],
    run: unsafe extern "C" fn(Object, *const f32, i32, *const Block) -> i32,
    count: unsafe extern "C" fn(Object) -> i32,
    word: unsafe extern "C" fn(Object, i32, *mut WordBlock) -> i32,
    word_init: unsafe extern "C" fn(*mut WordBlock),
    token: unsafe extern "C" fn(Object, i32, *mut TokenBlock) -> i32,
    token_init: unsafe extern "C" fn(*mut TokenBlock),
    params: Block,
}
// The library aborts at exit if a model is still loaded.
impl Drop for Parakeet {
    fn drop(&mut self) {
        unsafe {
            self.free[0](self.session);
            self.free[1](self.model);
        }
    }
}
impl Parakeet {
    fn load(dir: &Path, model: &Path, backend: i32) -> Result<Self> {
        let library = unsafe { open(&dir.join(LIBRARY)) };
        ensure!(!library.is_null(), "can’t load {}", dir.join(LIBRARY).display());
        macro_rules! get {
            ($name:literal as $t:ty) => {{
                let p = unsafe { symbol(library, $name) };
                ensure!(!p.is_null(), "{:?} is missing", $name); // English
                unsafe { std::mem::transmute::<*mut c_void, $t>(p) }
            }};
        }
        let version = get!(c"transcribe_version" as unsafe extern "C" fn() -> *const c_char);
        let version = unsafe { CStr::from_ptr(version()) }.to_string_lossy();
        ensure!(version.starts_with("0.6."), "made for transcribe.cpp 0.6, not {version}");
        let block = |init: Init| {
            let mut b = Block { size: 0, first: 0, second: 0, rest: [0; 30] };
            unsafe { init(&mut b) };
            b
        };
        let quiet = get!(
            c"transcribe_log_set"
                as unsafe extern "C" fn(extern "C" fn(i32, *const c_char, Object), Object)
        );
        extern "C" fn ignore(_: i32, _: *const c_char, _: Object) {}
        unsafe { quiet(ignore, std::ptr::null_mut()) };
        let text =
            |p: &Path| anyhow::Ok(CString::new(p.to_str().context("the path isn’t Unicode")?)?);
        let backends =
            get!(c"transcribe_init_backends" as unsafe extern "C" fn(*const c_char) -> i32);
        ensure!(unsafe { backends(text(dir)?.as_ptr()) } == 0, "nothing here can run it");
        let load = get!(
            c"transcribe_model_load_file"
                as unsafe extern "C" fn(*const c_char, *const Block, *mut Object) -> i32
        );
        let begin = get!(
            c"transcribe_session_init"
                as unsafe extern "C" fn(Object, *const Block, *mut Object) -> i32
        );
        let mut how = block(get!(c"transcribe_model_load_params_init" as Init));
        let mut threads = block(get!(c"transcribe_session_params_init" as Init));
        // The card does nearly all of it. More threads would mostly wait.
        threads.first = if backend == PROCESSOR { 4 } else { 1 };
        let mut params = block(get!(c"transcribe_run_params_init" as Init));
        params.second = 4; // Times for each token, and so for each word.
        let (mut object, mut session) = (std::ptr::null_mut(), std::ptr::null_mut());
        let model = text(model)?;
        how.first = backend;
        ensure!(unsafe { load(model.as_ptr(), &how, &mut object) } == 0, "can’t load the model");
        let session_free = get!(c"transcribe_session_free" as unsafe extern "C" fn(Object));
        let model_free = get!(c"transcribe_model_free" as unsafe extern "C" fn(Object));
        if unsafe { begin(object, &threads, &mut session) } != 0 {
            unsafe { model_free(object) };
        }
        ensure!(!session.is_null(), "can’t run the model");
        Ok(Self {
            session,
            model: object,
            free: [session_free, model_free],
            run: get!(
                c"transcribe_run"
                    as unsafe extern "C" fn(Object, *const f32, i32, *const Block) -> i32
            ),
            count: get!(c"transcribe_n_words" as unsafe extern "C" fn(Object) -> i32),
            word: get!(
                c"transcribe_get_word" as unsafe extern "C" fn(Object, i32, *mut WordBlock) -> i32
            ),
            word_init: get!(c"transcribe_word_init" as unsafe extern "C" fn(*mut WordBlock)),
            token: get!(
                c"transcribe_get_token"
                    as unsafe extern "C" fn(Object, i32, *mut TokenBlock) -> i32
            ),
            token_init: get!(c"transcribe_token_init" as unsafe extern "C" fn(*mut TokenBlock)),
            params,
        })
    }
    /// Graphics drivers prepare for each kind of length on its first run, so do
    /// that before listening. It took 8 to 17 s on an RTX 4090 with Linux, once:
    /// the driver keeps the result. Returns how long the last run took.
    fn warm(&mut self, lengths: &[usize]) -> Result<u64> {
        let mut began = 0;
        for seconds in lengths {
            began = clock();
            self.hear(&vec![0.0; seconds * SECOND])?;
        }
        Ok(clock() - began)
    }
    /// Where a token ends, in ms, unless it is only punctuation.
    fn letters_end(&self, i: i32) -> Option<i64> {
        let mut t = unsafe { std::mem::zeroed::<TokenBlock>() };
        unsafe { (self.token_init)(&mut t) };
        if unsafe { (self.token)(self.session, i, &mut t) } != 0 || t.text.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(t.text) }.to_string_lossy();
        text.contains(char::is_alphanumeric).then_some(t.to)
    }
    fn hear(&mut self, pcm: &[f32]) -> Result<Vec<Word>> {
        let rc = unsafe { (self.run)(self.session, pcm.as_ptr(), pcm.len() as i32, &self.params) };
        ensure!(rc == 0, "recognition failed ({rc})");
        let mut words = vec![];
        for i in 0..unsafe { (self.count)(self.session) } {
            let mut w = unsafe { std::mem::zeroed::<WordBlock>() };
            unsafe { (self.word_init)(&mut w) };
            if unsafe { (self.word)(self.session, i, &mut w) } != 0 || w.text.is_null() {
                continue;
            }
            let at = |ms: i64| ms.max(0) as usize * SECOND / 1000;
            let text = unsafe { CStr::from_ptr(w.text) }.to_string_lossy().into_owned();
            // The model often puts a full stop where the silence after it ends,
            // which would hide the pause. The word ends with its last letter.
            let [_, first, n] = w.counts;
            let to = (first..first + n).rev().find_map(|i| self.letters_end(i)).unwrap_or(w.to);
            words.push(Word { text, from: at(w.from), to: at(to) });
        }
        Ok(words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hears one word in each half second of sound, none in silence.
    fn hear(pcm: &[f32]) -> Result<Vec<Word>> {
        let half = SECOND / 2;
        let words = pcm.chunks(half).enumerate().filter(|(_, c)| c[0] > 0.1);
        Ok(words
            .map(|(i, c)| Word {
                text: format!("w{}", (c[0] * 100.0).round()),
                from: i * half,
                to: i * half + c.len() * 4 / 5,
            })
            .collect())
    }
    fn feed(p: &mut Phrase, level: f32, frames: usize) -> Vec<(u8, String)> {
        (0..frames)
            .flat_map(|_| {
                p.pcm.extend([level; HEARD]);
                p.look(&mut hear).unwrap()
            })
            .collect()
    }

    #[test]
    fn a_pause_settles_a_phrase_and_the_next_starts_clean() {
        let mut p = Phrase::default();
        let said = feed(&mut p, 0.2, 50);
        assert!(said.iter().all(|s| s.0 == 1) && said.last().unwrap().1 == "w20 w20", "{said:?}");
        let paused = feed(&mut p, 0.01, 60);
        assert_eq!(paused.iter().filter(|s| s.0 == 2).count(), 1, "{paused:?}");
        assert!(p.pcm.len() <= SECOND, "sound before the pause is gone");
        assert_eq!(feed(&mut p, 0.0, 200).iter().filter(|s| !s.1.is_empty()).count(), 0);
    }
    #[test]
    fn finishing_settles_at_once_and_only_once() {
        let mut p = Phrase::default();
        feed(&mut p, 0.2, 25);
        assert_eq!(p.finish(&mut hear).unwrap().as_deref(), Some("w20"));
        assert_eq!(p.finish(&mut hear).unwrap(), None);
    }
    #[test]
    fn a_full_stop_heard_once_is_kept() {
        let word = |text: &str| Word { text: text.into(), from: 0, to: SECOND / 2 };
        let mut p = Phrase::default();
        let mut said = vec![];
        for text in ["Over.", "over", "over"] {
            p.pcm.extend([0.1; STEP * 2]);
            said.extend(p.look(&mut |_| Ok(vec![word(text)])).unwrap());
        }
        assert!(said.contains(&(2, "Over.".into())), "{said:?}");
    }
    #[test]
    fn a_pause_is_seen_at_once_however_slow_the_last_look_was() {
        let mut p = Phrase::default();
        feed(&mut p, 0.2, 100);
        p.cost = SECOND;
        let paused = feed(&mut p, 0.01, 55);
        assert_eq!(paused.iter().filter(|s| s.0 == 2).count(), 1, "{paused:?}");
    }
    #[test]
    fn endless_speech_settles_in_parts_and_loses_nothing() {
        let mut p = Phrase::default();
        let mut settled = 0;
        let mut count = |said: &[(u8, String)]| {
            settled +=
                said.iter().filter(|s| s.0 == 2).map(|s| s.1.split(' ').count()).sum::<usize>();
        };
        count(&feed(&mut p, 0.2, 50 * 45));
        assert!(p.pcm.len() < LONGEST + SECOND);
        count(&[(2, p.finish(&mut hear).unwrap().unwrap())]);
        assert!((88..=95).contains(&settled), "{settled} of 90");
    }
    /// A stand-in model folder and a program that is not a recognizer.
    #[test]
    #[cfg(unix)]
    fn a_recognizer_that_dies_says_so_and_can_start_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Recognizer {
            program: "/usr/bin/true".into(),
            home: dir.path().into(),
            ..Default::default()
        };
        assert!(!r.ready());
        assert!(r.send(7, BEGIN, &[], clock()).is_err(), "it can't start without a model");
        model::pretend(dir.path());
        for _ in 0..2 {
            r.send(7, BEGIN, &[], clock()).unwrap();
            let answer = (0..500).find_map(|_| {
                thread::sleep(std::time::Duration::from_millis(10));
                r.answer(clock())
            });
            assert_eq!(answer, Some((7, 4, crate::listed!("Dictation stopped working").into())));
            assert!(r.running.is_none());
        }
    }
    /// Everything is here but nobody turned it on: not offered, nothing starts.
    #[test]
    #[cfg(unix)]
    fn off_offers_nothing_and_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = slow(dir.path());
        r.library = dir.path().into();
        std::fs::write(dir.path().join(LIBRARY), "").unwrap();
        assert!(r.ready(), "on");
        std::fs::remove_file(dir.path().join(model::ON)).unwrap();
        assert!(!r.ready());
        assert!(r.send(1, BEGIN, &[], clock()).is_err());
        assert!(r.running.is_none() && !dir.path().join("slow.sh.pid").exists());
    }
    /// Answers take 1 with settled words 300 ms after it starts, as a model
    /// still loading or behind would, then stays, as the real one does.
    #[cfg(unix)]
    fn slow(dir: &Path) -> Recognizer {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join("slow.sh");
        let script = "#!/bin/sh\necho $$ > \"$0.pid\"\nsleep 0.3\nprintf '\\001\\000\\000\\000\\002\\006\\000secret'\ncat >&2\n";
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        model::pretend(dir);
        Recognizer { program, home: dir.into(), ..Default::default() }
    }
    #[cfg(unix)]
    fn within(ms: u64, mut done: impl FnMut() -> bool) -> bool {
        (0..ms / 10).any(|_| {
            thread::sleep(std::time::Duration::from_millis(10));
            done()
        })
    }
    /// Whether the last process that slow() started still runs.
    #[cfg(unix)]
    fn runs(dir: &Path) -> bool {
        let pid = std::fs::read_to_string(dir.join("slow.sh.pid")).unwrap_or_default();
        pid.trim().parse().is_ok_and(|pid| unsafe { libc::kill(pid, 0) } == 0)
    }
    #[test]
    #[cfg(unix)]
    fn words_of_one_session_are_never_typed_in_the_next() {
        for dropped in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut host = Live::new(true);
            host.dictation.recognizer = Some(slow(dir.path()));
            host.dictation.desk.begin(1);
            host.dictated();
            if dropped {
                // The connection drops before the answer, and someone else dictates.
                host.dictation.reset();
                host.dictation.desk.begin(1);
            }
            let mut typed = String::new();
            within(if dropped { 1000 } else { 5000 }, || {
                typed += &host.dictated();
                !typed.is_empty()
            });
            assert_eq!(typed, if dropped { "" } else { "secret" });
        }
    }
    #[test]
    #[cfg(unix)]
    fn closing_or_turning_it_off_ends_the_process() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = Live::new(true);
        host.dictation.recognizer = Some(slow(dir.path()));
        for close in [true, false] {
            let _ = std::fs::remove_file(dir.path().join("slow.sh.pid"));
            host.dictation.desk.begin(1);
            host.dictated();
            assert!(within(5000, || runs(dir.path())), "it runs");
            if close {
                ffi::live_close(&mut host);
            } else {
                std::fs::remove_file(dir.path().join(model::ON)).unwrap();
            }
            assert!(within(3000, || {
                host.dictated();
                !runs(dir.path())
            }));
            assert!(host.dictation.recognizer.as_ref().unwrap().running.is_none());
        }
    }
    /// What the session's thread waits for: SPEECH_PROGRAM, SPEECH_LIBRARY and
    /// SPEECH_HOME, the folder with the model.
    #[test]
    #[ignore = "needs the model"]
    fn starting_and_ending_cost_the_session_nothing() {
        let path = |name| PathBuf::from(env::var(name).unwrap());
        for _ in 0..5 {
            let mut r = Recognizer {
                program: path("SPEECH_PROGRAM"),
                library: path("SPEECH_LIBRARY"),
                home: path("SPEECH_HOME"),
                running: None,
            };
            let t = clock();
            r.send(1, BEGIN, &[], t).unwrap();
            let start = clock() - t;
            assert!((0..20_000).any(|_| {
                thread::sleep(std::time::Duration::from_millis(1));
                r.answer(clock()).is_some_and(|a| a.1 == 0)
            }));
            let load = clock() - t;
            let t = clock();
            r.end();
            let end = clock() - t;
            println!(
                "start {} us, end {} us, ready in {} ms",
                start / 1000,
                end / 1000,
                load / 1_000_000
            );
        }
    }
    /// SPEECH_LIBRARY, SPEECH_MODEL and SPEECH (16 kHz mono float files).
    /// Plays each in real time to the real model and prints what was settled,
    /// how long after its words, and the share of time spent looking.
    #[test]
    #[ignore = "needs the model"]
    fn real_model() {
        let path = |name| PathBuf::from(env::var(name).unwrap());
        let mut model = best(&path("SPEECH_LIBRARY"), &path("SPEECH_MODEL")).unwrap();
        model.hear(&[0.0; SECOND]).unwrap();
        for file in env::var("SPEECH").unwrap().split(',') {
            let bytes = std::fs::read(file).unwrap();
            let pcm: Vec<f32> =
                bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            let (mut p, mut busy, mut looks) = (Phrase::default(), 0, 0);
            let mut words = vec![];
            for frame in pcm.chunks(HEARD) {
                p.pcm.extend(frame);
                let began = clock();
                let said = p.look(&mut |pcm| {
                    looks += 1;
                    model.hear(pcm)
                });
                busy += clock() - began;
                words.extend(said.unwrap().into_iter().filter(|s| s.0 == 2).map(|s| s.1));
            }
            words.extend(p.finish(&mut |pcm| model.hear(pcm)).unwrap());
            let seconds = pcm.len() as f64 / SECOND as f64;
            println!(
                "{file}: {seconds:.0} s, {looks} looks, busy {:.1}%",
                busy as f64 / 1e7 / seconds
            );
            println!("{}", words.join("\n"));
            std::fs::write(format!("{file}.txt"), words.join("\n")).unwrap();
        }
    }
}
