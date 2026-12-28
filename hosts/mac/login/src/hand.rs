//! One hand per login window. No connection survives a change of console.
use crate::{Done, door::Door, files, login_console, login_input, login_screen, login_watch, note};
use laminar_keeper::{parts, pipes};
use laminar_locked::{
    allow::List,
    door::Pass,
    hand::{Do, Hand},
    line::Key,
    say::{AREA, Ask, Kind, SIDE, Spot},
    stage::Rect,
};
use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::RecvTimeoutError,
    },
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}
#[unsafe(no_mangle)]
pub extern "C" fn login_stopping() -> bool {
    STOP.load(Ordering::Relaxed)
}
fn front() -> bool {
    !login_stopping() && unsafe { login_console() } == 0
}

#[derive(Default)]
struct Allowed {
    program: Option<u64>,
    last: Option<Vec<u8>>,
    list: List,
    paired: crate::paired::Paired,
}
impl Allowed {
    fn update(&mut self, bytes: Vec<u8>) -> laminar_locked::Result<bool> {
        if self.last.as_ref() == Some(&bytes) {
            return Ok(false);
        }
        let list = List::read(&bytes);
        self.last = Some(bytes);
        match list {
            Ok(list) => {
                self.list = list;
                Ok(true)
            }
            Err(e) => {
                self.list = List::default();
                Err(e)
            }
        }
    }
    fn refresh(&mut self) -> bool {
        if files::installed() != self.program {
            note("Laminar was updated or removed here");
            STOP.store(true, Ordering::Relaxed); // launchd starts the new one
        }
        files::repair();
        let changed = self.paired.refresh();
        changed | self.update(files::bytes().unwrap_or_default()).unwrap_or_else(|_| {
            note("Ignoring unreadable list of devices allowed by code");
            true
        })
    }
    fn any(&self) -> bool {
        self.paired.any() || !self.list.devices().is_empty()
    }
    fn apply(&self, hand: &mut Hand) -> Vec<Do> {
        hand.allow_login(self.list.here(None), self.paired.devices())
    }
    fn name(&self, id: u32) -> &str {
        self.list.devices().iter().find(|d| d.id == id).map_or_else(|| self.paired.name(id).unwrap_or("?"), |d| &d.name)
    }
}

#[derive(Default)]
struct Picture {
    stream: u64,
    size: (u16, u16),
    points: (f64, f64),
    pixels: Vec<u8>,
    sent: Vec<u8>,
    waiting: Vec<Rect>,
}
impl Picture {
    fn point(&self, at: Spot) -> (f64, f64) {
        let axis = |v: u16, pixels: u16, points: f64| (f64::from(v) * points / f64::from(pixels)).min(points - 1.);
        (axis(at.x, self.size.0, self.points.0), axis(at.y, self.size.1, self.points.1))
    }
    fn act(&self, ask: Ask) -> bool {
        if self.sent.is_empty() || !front() {
            return false;
        }
        let stream = self.stream;
        let none = std::ptr::null();
        // Safety: Swift finishes the action before returning. No text outlives the call.
        unsafe {
            match ask {
                Ask::Click { at, right, twice, .. } => {
                    let (x, y) = self.point(at);
                    login_input(stream, 0, x, y, 0, right, twice, none, false)
                }
                Ask::Turn { at, steps, .. } => {
                    let (x, y) = self.point(at);
                    login_input(stream, 0, x, y, steps, false, false, none, false)
                }
                Ask::Press(_, key) => login_input(stream, key as u8, 0., 0., 0, false, false, none, false),
                Ask::Type(_, text, enter) => {
                    let mut bytes = Zeroizing::new(Vec::with_capacity(text.0.len() + 1));
                    bytes.extend_from_slice(text.0.as_bytes());
                    bytes.push(0);
                    login_input(stream, 0, 0., 0., 0, false, false, bytes.as_ptr().cast(), enter)
                }
                _ => false,
            }
        }
    }
}

// Called only inside login_screen, with a locked BGRA buffer.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn login_pixels(picture: *mut c_void, bgra: *const u8, stride: i32, w: i32, h: i32, wide: f64, high: f64) {
    if !(1..=2560).contains(&w)
        || !(1..=i32::from(SIDE)).contains(&h)
        || w * h > AREA as i32
        || stride < w * 4
        || wide < 1.
        || high < 1.
    {
        return;
    }
    // Safety: the caller holds both the picture and the image for the whole copy.
    let p = unsafe { &mut *picture.cast::<Picture>() };
    p.size = (w as u16, h as u16);
    p.points = (wide, high);
    p.pixels.resize((w * h * 4) as usize, 0);
    for (y, row) in p.pixels.chunks_exact_mut(w as usize * 4).enumerate() {
        row.copy_from_slice(unsafe { std::slice::from_raw_parts(bgra.add(y * stride as usize), row.len()) });
    }
    p.waiting = parts::changed(&p.sent, &p.pixels, p.size.0, p.size.1);
}

struct Arm {
    door: Door,
    hand: Hand,
    viewer: Option<String>,
    picture: Picture,
    began: Instant,
    blind: Option<Instant>,
}
impl Arm {
    fn now(&self) -> u64 {
        self.began.elapsed().as_millis() as u64
    }
    fn leave(&mut self) {
        if let Some(who) = self.viewer.take() {
            note(&format!("{who} left"));
            unsafe { login_watch(false) };
        }
        self.picture = Picture::default();
    }
    fn carry(&mut self, out: Vec<Do>, allowed: &Allowed) -> Done {
        for what in out {
            let pass = match what {
                Do::Send(conn, record) => Pass::Record(conn, record),
                Do::Close { conn, blame } => Pass::Closed(conn, blame),
                Do::Seated(id) => {
                    let who = format!("\"{}\" (device {id})", allowed.name(id));
                    note(&format!("{who} watches the login window"));
                    self.viewer = Some(who);
                    self.blind = Some(Instant::now());
                    if front() {
                        unsafe { login_watch(true) }
                    }
                    continue;
                }
                Do::Left(_) => {
                    self.leave();
                    continue;
                }
                Do::Input(ask) => {
                    if !self.picture.act(ask) {
                        let out = self.hand.refused();
                        self.carry(out, allowed)?;
                    }
                    continue;
                }
            };
            self.door.out.try_send(pass).map_err(|_| "The door stopped reading")?;
        }
        Ok(())
    }

    fn look(&mut self, allowed: &Allowed) -> Done {
        if self.viewer.is_none() {
            return Ok(());
        }
        // Safety: only this call may fill the picture, on the main thread.
        let stream = unsafe { login_screen((&raw mut self.picture).cast()) };
        let changed = self.picture.stream != stream;
        if changed {
            if stream == 0 {
                self.picture = Picture::default();
            } else {
                self.picture.stream = stream;
                self.picture.sent.clear();
                let (w, h) = self.picture.size;
                self.picture.waiting = vec![Rect(0, 0, w, h)];
            }
            self.blind.get_or_insert(Instant::now());
        }
        if self.picture.size.0 == 0 || stream == 0 {
            if self.blind.is_some_and(|t| t.elapsed() >= Duration::from_secs(6)) {
                self.blind = None;
                note("This display can't be shown");
                let out = self.hand.unseen();
                self.carry(out, allowed)?;
            }
            return Ok(());
        }
        self.blind = None;
        let out = self.hand.look(Some((Kind::SignIn, 1)), self.picture.size, changed, self.now());
        self.carry(out, allowed)?;
        self.hand.unsent(self.picture.waiting.clone());
        Ok(())
    }

    fn paint(&mut self, allowed: &Allowed) -> Done {
        let Some(number) = self.hand.wants() else { return Ok(()) };
        let p = &mut self.picture;
        if p.waiting.is_empty() || p.stream == 0 {
            return Ok(());
        }
        let mut packed = vec![];
        for r in p.waiting.drain(..) {
            if login_stopping() {
                return Ok(());
            }
            parts::pack(&p.pixels, p.size.0, r, &mut packed);
        }
        // Encoding may have taken us across a switch.
        if !front() || unsafe { login_screen(std::ptr::null_mut()) } != p.stream {
            return Ok(());
        }
        p.sent.clone_from(&p.pixels);
        let out = self.hand.paint(number, packed);
        self.carry(out, allowed)
    }

    fn serve(&mut self, allowed: &mut Allowed) -> Done {
        let mut tick = Instant::now();
        while front() {
            let wait = if self.viewer.is_some() { 25 } else { 100 };
            let pass = self.door.told.recv_timeout(Duration::from_millis(wait));
            if !front() {
                break;
            }
            if tick.elapsed() >= Duration::from_secs(1) {
                tick = Instant::now();
                if allowed.refresh() {
                    let out = allowed.apply(&mut self.hand);
                    self.carry(out, allowed)?;
                    if !allowed.any() {
                        break;
                    }
                }
                let out = self.hand.tick(self.now());
                self.carry(out, allowed)?;
            }
            self.look(allowed)?;
            match pass {
                Ok(pass) => {
                    let now = self.now();
                    let out = pipes::hear(&mut self.hand, pass, now);
                    self.carry(out, allowed)?;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("The door stopped".into()),
            }
            if self.viewer.is_some() && front() {
                self.paint(allowed)?;
            }
        }
        let gone = self.hand.look(None, (1, 1), true, self.now());
        self.carry(gone, allowed)
    }
}

fn serve(key: &Key, allowed: &mut Allowed) -> Done {
    let mut hand = Hand::new(key.clone(), vec![]);
    allowed.apply(&mut hand);
    let mut arm = Arm {
        door: Door::start(&files::door())?,
        hand,
        viewer: None,
        picture: Picture::default(),
        began: Instant::now(),
        blind: None,
    };
    let result = arm.serve(allowed);
    arm.leave();
    arm.door.end()?;
    result
}

pub fn run() -> Done {
    // Safety: the handler only sets an atomic flag.
    unsafe {
        libc::signal(libc::SIGTERM, stop as *const () as libc::sighandler_t);
    }
    files::register()?;
    let key = files::key()?;
    let mut allowed = Allowed { program: files::installed(), ..Allowed::default() };
    let mut pause = Duration::ZERO;
    let mut next = Instant::now();
    while !STOP.load(Ordering::Relaxed) {
        if allowed.refresh() {
            next = Instant::now();
        }
        if allowed.any() && front() && Instant::now() >= next {
            let began = Instant::now();
            if let Err(e) = serve(&key, &mut allowed) {
                note(&e.to_string());
                pause = if began.elapsed().as_secs() >= 60 {
                    Duration::ZERO
                } else {
                    (pause * 2).clamp(Duration::from_secs(1), Duration::from_secs(60))
                };
                next = Instant::now() + pause;
            } else {
                pause = Duration::ZERO;
            }
            continue;
        }
        for _ in 0..10 {
            if STOP.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use laminar_locked::{
        allow::{Asking, Request},
        line::Dial,
        person::{self, Person},
    };
    use p256::{
        ecdsa::{Signature, SigningKey, signature::Signer},
        pkcs8::EncodePublicKey,
    };

    #[test]
    fn a_changed_list_takes_effect_even_with_a_connection_open() {
        let mut allowed = Allowed::default();
        let mut list = List::default();
        assert!(allowed.update(list.write()).unwrap());
        assert!(!allowed.any());
        let mac = Key::new();
        let device = Key::new();
        let chip = SigningKey::from_slice(&[1; 32]).unwrap();
        let person =
            Person { public: chip.verifying_key().to_public_key_der().unwrap().as_bytes().to_vec(), kind: person::Kind::P256 };
        let (asking, first) = Asking::new("4567", r#"Sam’s "Mac" \ 2"#).unwrap();
        let (answered, half) = Request::read(&first).unwrap().typed("4567").unwrap();
        let typed = asking.typed(&half).unwrap();
        let signature: Signature = chip.sign(&typed.to_sign());
        let (_, sealed) = typed.keys(&device, person, signature.to_der().as_bytes().into()).unwrap();
        let id = list.add(&answered.keys(&sealed).unwrap(), "502").unwrap();
        assert!(allowed.update(list.write()).unwrap());
        assert!(!allowed.update(list.write()).unwrap());
        assert!(allowed.any());
        assert_eq!(allowed.name(id), r#"Sam’s "Mac" \ 2"#);
        assert_eq!(files::devices(&list), r#"[{"id":0,"name":"Sam’s \"Mac\" \\ 2"}]"#);
        let (_, first) = Dial::new(&device, &mac.public).unwrap();
        let mut hand = Hand::new(mac, allowed.list.here(None));
        hand.opened(7, 0);
        assert!(matches!(hand.came(7, &first, 1)[..], [Do::Send(7, _)]));
        list.remove(id);
        assert_eq!(files::devices(&list), "[]");
        assert!(allowed.update(list.write()).unwrap());
        assert!(!allowed.any());
        assert_eq!(hand.allow(allowed.list.here(None)), [Do::Close { conn: 7, blame: false }]);
        assert!(allowed.update(b"not a list".to_vec()).is_err());
        assert!(!allowed.any());
        assert!(allowed.update(vec![]).is_err());
        assert!(!allowed.any());
    }

    #[test]
    fn pixels_are_mapped_to_display_points() {
        let mut p = Picture { size: (2560, 1440), points: (1920., 1080.), ..Picture::default() };
        let at = |x, y| Spot { x, y, picture: 1 };
        assert_eq!(p.point(at(0, 0)), (0., 0.));
        assert_eq!(p.point(at(1280, 720)), (960., 540.));
        assert_eq!(p.point(at(2559, 1439)), (1919., 1079.));
        p.points = (3840., 2160.);
        assert_eq!(p.point(at(1280, 720)), (1920., 1080.));
    }

    #[test]
    fn the_padding_at_the_end_of_each_row_is_left_out() {
        let mut p = Picture::default();
        let bytes = [1, 2, 3, 4, 0, 0, 0, 0, 5, 6, 7, 8, 0, 0, 0, 0];
        unsafe {
            login_pixels((&raw mut p).cast(), bytes.as_ptr(), 8, 1, 2, 1., 2.);
        }
        assert_eq!(p.pixels, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(p.waiting, [Rect(0, 0, 1, 2)]);
    }
}
