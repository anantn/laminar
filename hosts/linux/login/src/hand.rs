use crate::{Done, current, keys, restrict_child};
use laminar_keeper::{parts, pipes};
use laminar_locked::{
    door::Pass,
    hand::{Do, Hand, LoginDevice},
    line::Key,
    say::{Ask, Key as Press, Why},
};
use std::{
    ffi::CString,
    fs::File,
    io::Read,
    os::fd::FromRawFd,
    sync::mpsc::{RecvTimeoutError, SyncSender},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

unsafe extern "C" {
    fn keyboard(fd: i32) -> i32;
    fn caps_lock(fd: i32) -> i32;
    fn stroke(fd: i32, key: u32, level: u32) -> bool;
    fn picture(sock: i32, w: *mut u16, h: *mut u16, crtc: *mut u32) -> *mut u8;
}

struct Seat {
    path: CString,
    ui: i32,
    sock: i32,
    layout: Option<(String, keys::Map)>,
    pause: keys::Pause,
    hand: Hand,
    out: SyncSender<Pass>,
    watching: bool,
    blind: bool,
    sent: Vec<u8>,
    output: (u16, u16, u32),
}

impl Seat {
    fn check(&self) -> Done {
        if !unsafe { current(self.path.as_ptr(), [0; 256].as_mut_ptr()) } {
            return Err("Greeter changed".into());
        }
        Ok(())
    }

    fn input(&mut self, ask: Ask) -> Done<Option<Why>> {
        if self.pause.drops(Instant::now()) {
            return Ok(None);
        }
        if self.blind || self.sent.is_empty() {
            return Ok(Some(Why::Unseen));
        }
        let Some((_, map)) = &self.layout else { return Ok(Some(Why::Layout)) };
        let (text, last) = match &ask {
            Ask::Press(_, key) => ("", Some(*key)),
            Ask::Type(_, text, enter) => (text.0.as_str(), enter.then_some(Press::Enter)),
            _ => return Ok(None),
        };
        if last.is_some_and(|k| keys::code(k).is_none()) {
            return Ok(Some(Why::Refused));
        }
        if let Err(why) = map.check(text, unsafe { caps_lock(self.ui) } != 0) {
            return Ok(Some(why));
        }
        let end = last.and_then(keys::code).map(|k| (k, 0));
        for (key, level) in map.strokes(text).chain(end) {
            self.check()?;
            if unsafe { caps_lock(self.ui) } != 0 {
                return Ok(Some(Why::CapsLock));
            }
            if !unsafe { stroke(self.ui, key, level) } {
                return Err("Keyboard stopped".into());
            }
        }
        if last == Some(Press::Enter) {
            self.pause.enter(Instant::now());
        }
        Ok(None)
    }

    fn carry(&mut self, work: Vec<Do>) -> Done {
        for item in work {
            let pass = match item {
                Do::Send(conn, record) => Pass::Record(conn, record),
                Do::Close { conn, blame } => Pass::Closed(conn, blame),
                Do::Seated(_) | Do::Left(_) => {
                    self.watching = matches!(item, Do::Seated(_));
                    self.blind = false;
                    self.sent.clear();
                    continue;
                }
                Do::Input(ask) => {
                    if let Some(why) = self.input(ask)? {
                        let out = self.hand.nothing(why);
                        self.carry(out)?;
                    }
                    continue;
                }
            };
            self.out.try_send(pass).map_err(|_| "Door blocked")?;
        }
        Ok(())
    }

    fn look(&mut self, now: u64) -> Done {
        self.check()?;
        let (mut w, mut h, mut crtc) = (0, 0, 0);
        let data = unsafe { picture(self.sock, &mut w, &mut h, &mut crtc) };
        // C bounds the dimensions and closes both dma-bufs before returning.
        let pixels = if data.is_null() {
            vec![]
        } else {
            unsafe {
                let copy = std::slice::from_raw_parts(data, w as usize * h as usize * 4).to_vec();
                libc::free(data.cast());
                copy
            }
        };
        self.check()?;
        if pixels.is_empty() {
            if !self.blind {
                self.blind = true;
                self.sent.clear();
                let out = self.hand.unseen();
                self.carry(out)?;
                // Any recovery must start with a new, acknowledged picture.
                let out = self.hand.look(None, (1, 1), true, now);
                self.carry(out)?;
            }
            return Ok(());
        }
        if self.blind || self.output != (w, h, crtc) {
            self.sent.clear();
            self.output = (w, h, crtc);
        }
        self.blind = false;
        let name = self.layout.as_ref().map_or("unknown", |(name, _)| name);
        let out = self.hand.keyboard(name, (w, h), crtc, now);
        self.carry(out)?;
        let Some(screen) = self.hand.wants() else { return Ok(()) };
        let mut packed = vec![];
        for rect in parts::changed(&self.sent, &pixels, w, h) {
            parts::pack(&pixels, w, rect, &mut packed);
        }
        if !packed.is_empty() {
            let out = self.hand.paint(screen, packed);
            self.check()?;
            self.carry(out)?;
            self.sent = pixels;
        }
        Ok(())
    }
}

pub fn run() -> Done {
    let fd = |name| -> Done<i32> {
        let n = std::env::var(name)?.parse()?;
        if n < 3 || unsafe { libc::fcntl(n, libc::F_GETFD) } < 0 {
            return Err("Missing descriptor".into());
        }
        Ok(n)
    };
    let path = CString::new(std::env::var("SESSION_PATH")?)?;
    let (ui, sock, snapshot) = (fd("KEYBOARD")?, fd("PICTURE")?, fd("SNAPSHOT")?);
    if path.is_empty() || !unsafe { current(path.as_ptr(), [0; 256].as_mut_ptr()) } {
        return Err("No greeter".into());
    }
    let layout = if unsafe { keyboard(ui) } == 0 { keys::layout() } else { None };
    if unsafe { restrict_child(0) } != 0 {
        return Err("Hand sandbox".into());
    }
    let mut bytes = Zeroizing::new(vec![]);
    unsafe { File::from_raw_fd(snapshot) }.read_to_end(&mut bytes)?;
    let mut hand = Hand::new(Key::load(bytes.get(..64).ok_or("Missing key")?).map_err(|_| "Bad key")?);
    let paired = bytes[64..]
        .chunks_exact(32)
        .enumerate()
        .map(|(id, key)| LoginDevice { id: id as u32, key: key.try_into().unwrap() })
        .collect();
    drop(bytes);
    hand.allow_login(paired);
    // Not std::io::stdout(), which keeps back what has no line end.
    let (out, told) = unsafe { pipes::connect(File::from_raw_fd(0), File::from_raw_fd(1)) };
    let mut seat = Seat {
        path,
        ui,
        sock,
        layout,
        pause: Default::default(),
        hand,
        out,
        watching: false,
        blind: false,
        sent: vec![],
        output: (0, 0, 0),
    };
    let start = Instant::now();
    let mut tick = start;
    let mut next = start;
    loop {
        let pass = told.recv_timeout(Duration::from_millis(if seat.watching { 30 } else { 100 }));
        seat.check()?;
        let now = start.elapsed().as_millis() as u64;
        if tick.elapsed() >= Duration::from_secs(1) {
            tick = Instant::now();
            let out = seat.hand.tick(now);
            seat.carry(out)?;
        }
        if seat.watching
            && (Instant::now() >= next || !seat.pause.drops(Instant::now()) && matches!(pass, Ok(Pass::Record(..))))
        {
            seat.look(now)?;
            next = Instant::now() + Duration::from_millis(if seat.blind { 500 } else { 60 });
        }
        match pass {
            Ok(p) => {
                let out = pipes::hear(&mut seat.hand, p, now);
                seat.carry(out)?;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("Door stopped".into()),
        }
    }
}
