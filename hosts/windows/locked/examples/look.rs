//! A viewer for tests of the service, without a security chip: its second key is
//! an ordinary one in a file. So it is for test machines only.
//! FILE holds a paired viewer key (64 bytes), its test signing key (32)
//! and the public key of the paired PC (32).
//!
//!     look make FILE PC_KEY   make a test device for pc.json's key and print its public keys
//!     look desk HOST FILE [bare]   read commands on stdin, for a version 6 test PC
//!     look session DIR PUBLIC_KEY LEFT TOP RIGHT BOTTOM   test host until Enter
//!     look page HOST FILE FOLDER [MS ACTION ...]   exercise the viewer core on one VM prompt
//!     look paired HOST FILE FOLDER [ASK...]   sign in with the pairing alone
//!     look mac HOST FILE FOLDER [ASK...]      the same at a Mac's login window
//!     look HOST FILE FOLDER [ASK...]   sign for prompts, write each picture to FOLDER
//!
//! Page actions: click X Y, twice X Y, turn X Y, type (four dummy letters), gone.
//! queued-twice simulates a second click queued before pending socket events.
//! Example after FOLDER: 500 click 538 547 100 twice 538 547 3000 gone
//!
//! ASK, in order: yes, no, wait SECONDS, screen (waits for one), gone (until it has
//! gone), text WORDS, enter WORDS (and Enter), key NAME, click X Y, late (a Yes for
//! the screen before), hold (says nothing more, but stays).
//! With NOT=1 in the environment no picture is kept, except one with a bright
//! magenta spot: a test paints the ordinary desktop so, and none may come.
#[path = "look/desk.rs"]
mod desk;
#[cfg(windows)]
#[path = "../../../../core/live/src/login/seat.rs"]
mod seat;
use laminar_keeper::PORT;
use laminar_locked::{
    allow::login,
    hand::ALIVE,
    line::{Dial, Key, Line, MOST, frame, unframe},
    person::connecting,
    say::{self, Ask, Picture, Screen, Spot, Tell, Text},
};
use p256::{
    ecdsa::{Signature, SigningKey, signature::Signer},
    pkcs8::EncodePublicKey,
};
use std::{
    error::Error,
    fs,
    io::{ErrorKind, Read, Write},
    net::TcpStream,
    path::Path,
    time::{Duration, Instant},
};

type Done<T = ()> = Result<T, Box<dyn Error>>;
struct Wire(TcpStream, Vec<u8>);
impl Wire {
    fn to(host: &str, port: u16) -> Done<Wire> {
        let stream = TcpStream::connect((host, port))?;
        stream.set_nodelay(true)?;
        Ok(Wire(stream, vec![]))
    }
    fn send(&mut self, record: &[u8]) -> Done {
        Ok(self.0.write_all(&frame(record))?)
    }
    /// None: nothing came in that time.
    fn next(&mut self, most: Duration) -> Done<Option<Vec<u8>>> {
        let (until, mut buf) = (Instant::now() + most, vec![0; 1 << 16]);
        loop {
            if let Some(record) = unframe(&mut self.1, MOST).map_err(|_| "a record that is too long")? {
                return Ok(Some(record));
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            self.0.set_read_timeout(Some(left))?;
            match self.0.read(&mut buf) {
                Ok(0) => return Err("closed by the PC".into()),
                Ok(n) => self.1.extend(&buf[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
    }
    fn must(&mut self) -> Done<Vec<u8>> {
        self.next(Duration::from_secs(120))?.ok_or_else(|| "no answer".into())
    }
}
fn chip(bytes: &[u8]) -> SigningKey {
    SigningKey::from_slice(&bytes[64..96]).expect("a key")
}
fn sign(chip: &SigningKey, said: &[u8]) -> Vec<u8> {
    let signature: Signature = chip.sign(said);
    signature.to_der().as_bytes().to_vec()
}

fn make(file: &str, pc: &str) -> Done {
    let pc = login::decode(pc).map_err(|_| "bad PC key")?;
    let key = Key::new();
    let signing = loop {
        if let Ok(k) = SigningKey::from_slice(&Key::new().save()[32..]) {
            break k;
        }
    };
    let public = signing.verifying_key().to_public_key_der()?;
    fs::write(file, [&key.save()[..], &signing.to_bytes()[..], &pc].concat())?;
    println!(r#"{{"key":"{}","public":{:?}}}"#, login::encode(&key.public), public.as_bytes());
    Ok(())
}

struct Look<'a> {
    wire: Wire,
    line: Line,
    folder: &'a Path,
    start: Instant,
    said: Instant,
    screen: Option<Screen>,
    before: Screen,
    drawn: Picture,
    part: usize,
    not: bool,
}
impl Look<'_> {
    fn say(&mut self, ask: Ask) -> Done {
        self.said = Instant::now();
        let plain = ask.write().map_err(|_| "too long to say")?;
        let sealed = self.line.seal(&plain).map_err(|_| "over")?;
        self.wire.send(&sealed)
    }
    /// Takes in what comes for this long, or until `enough`.
    fn hear(&mut self, most: Duration, enough: fn(&Self) -> bool) -> Done<bool> {
        let until = Instant::now() + most;
        while !enough(self) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            if self.said.elapsed() > Duration::from_millis(ALIVE) {
                self.say(Ask::Still)?;
            }
            let Some(record) = self.wire.next(left.min(Duration::from_secs(1)))? else { continue };
            let tell = Tell::read(&self.line.open(&record).map_err(|_| "a record that doesn't open")?).map_err(|_| "nonsense")?;
            let ms = self.start.elapsed().as_millis();
            match tell {
                Tell::Part { screen, picture, x, y, last, jpeg } => {
                    println!("{ms:6} part of {screen}.{picture} at {x},{y}: {} bytes{}", jpeg.len(), if last { ", last" } else { "" });
                    let bad = self.not && magenta(&jpeg)?;
                    if bad {
                        println!("{ms:6} THE ORDINARY DESKTOP");
                    }
                    if bad || !self.not {
                        fs::write(self.folder.join(format!("{screen}-{picture:04}-{:03}-{x}-{y}.jpg", self.part)), jpeg)?;
                    }
                    self.part += 1;
                    if last {
                        (self.drawn, self.part) = (picture, 0);
                        self.say(Ask::Drawn(picture))?;
                    }
                }
                Tell::Begin { screen, .. } => {
                    println!("{ms:6} {tell:?}");
                    self.before = self.screen.unwrap_or(self.before);
                    (self.screen, self.drawn) = (Some(screen), 0);
                }
                other => {
                    println!("{ms:6} {other:?}");
                    if other == Tell::Gone {
                        self.drawn = 0;
                        self.before = self.screen.take().unwrap_or(self.before);
                    }
                }
            }
        }
        Ok(true)
    }
}
/// Windows shows a dimmed ordinary desktop behind a prompt, which is as it should be.
fn magenta(jpeg: &[u8]) -> Done<bool> {
    let mut decoder = jpeg_decoder::Decoder::new(jpeg);
    Ok(decoder.decode()?.chunks_exact(3).any(|p| p[0] > 230 && p[1] < 25 && p[2] > 230))
}
fn look(host: &str, file: &str, folder: &Path, asks: &[&str], mode: &str) -> Done {
    fs::create_dir_all(folder)?;
    let kept = fs::read(file)?;
    let (key, pc) = (Key::load(&kept[..64]).map_err(|_| "keys")?, kept[96..128].try_into()?);
    let start = Instant::now();
    let mut wire = Wire::to(host, PORT)?;
    let (dial, first) = Dial::new(&key, &pc).map_err(|_| "keys")?;
    wire.send(&first)?;
    let (line, mark) = dial.finish(&wire.must()?).map_err(|_| "not that PC")?;
    let mut l = Look { wire, line, folder, start, said: start, screen: None, before: 0, drawn: 0, part: 0, not: std::env::var_os("NOT").is_some() };
    l.say(if mode == "paired" { Ask::Paired } else { Ask::Here })?;
    if mode == "prompt" {
        l.say(Ask::Agreed(sign(&chip(&kept), &connecting(&mark))))?;
    }
    let mut asks = asks.iter();
    while let Some(ask) = asks.next() {
        let mut more = || asks.next().copied().ok_or("that needs another word");
        let on = l.screen.unwrap_or(l.before);
        println!("{:6} > {ask}", start.elapsed().as_millis());
        match *ask {
            "wait" => drop(l.hear(Duration::from_secs_f32(more()?.parse()?), |_| false)?),
            "screen" if !l.hear(Duration::from_secs(60), |l| l.drawn > 0)? => return Err("no screen came".into()),
            "gone" if !l.hear(Duration::from_secs(60), |l| l.screen.is_none())? => return Err("it didn't go".into()),
            "screen" | "gone" => {}
            "yes" => l.say(Ask::Answer(on, true))?,
            "no" => l.say(Ask::Answer(on, false))?,
            "late" => l.say(Ask::Answer(l.before, true))?,
            "hold" => {
                while l.wire.next(Duration::from_secs(60))?.is_some() {}
            }
            "text" => l.say(Ask::Type(on, Text(more()?.into()), false))?,
            "enter" => l.say(Ask::Type(on, Text(more()?.into()), true))?,
            "enter-file" => l.say(Ask::Type(on, Text(fs::read_to_string(more()?)?.trim().into()), true))?,
            "click" => {
                let at = Spot { picture: l.drawn, x: more()?.parse()?, y: more()?.parse()? };
                l.say(Ask::Click { screen: on, at, right: false, twice: false })?;
            }
            "key" => {
                let key = match more()? {
                    "enter" => say::Key::Enter,
                    "tab" => say::Key::Tab,
                    "escape" => say::Key::Escape,
                    "left" => say::Key::Left,
                    "right" => say::Key::Right,
                    _ => return Err("enter, tab, escape, left or right".into()),
                };
                l.say(Ask::Press(on, key))?;
            }
            _ => return Err(format!("what is {ask}?").into()),
        }
    }
    Ok(())
}
// VM tests only. Like the apps, acknowledge complete pictures, and let View
// decide which input goes out. Delays are relative to the first picture or
// the preceding action. A trailing delay keeps saving pictures for inspection.
fn page(host: &str, file: &str, folder: &Path, args: &[&str]) -> Done {
    use laminar_locked::view::{Act, Show, View};
    fs::create_dir_all(folder)?;
    let kept = fs::read(file)?;
    let key = Key::load(&kept[..64]).map_err(|_| "keys")?;
    let mut wire = Wire::to(host, PORT)?;
    let (mut view, first) = View::prompt(&key, &kept[96..128].try_into()?, 0, true).map_err(|_| "view")?;
    let start = Instant::now();
    let ms = || start.elapsed().as_millis() as u64;
    wire.send(&first)?;
    let mut actions = args.iter().copied();
    let mut next = actions.next().unwrap_or("5000").parse::<u64>()?;
    let mut shown: Option<u64> = None;
    let mut gone = false;
    let mut part = 0;
    loop {
        let now = ms();
        if now > 30000 {
            return Err("page timeout".into());
        }
        if let Some(at) = shown {
            if now >= at + next {
                let Some(action) = actions.next() else { return Ok(()) };
                let act = match action {
                    "click" | "twice" | "queued-twice" => Act::Click {
                        x: actions.next().ok_or("x")?.parse()?,
                        y: actions.next().ok_or("y")?.parse()?,
                        right: false,
                        twice: action != "click",
                    },
                    // A wheel step places the pointer without a button press.
                    "turn" => Act::Turn {
                        x: actions.next().ok_or("x")?.parse()?,
                        y: actions.next().ok_or("y")?.parse()?,
                        steps: 1,
                    },
                    "type" => Act::Type(Text("abcd".into()), false),
                    "gone" if gone => return Ok(()),
                    "gone" => return Err("still up".into()),
                    _ => return Err("expected click, twice, turn, type or gone".into()),
                };
                let record = view.act(act.clone(), now).map_err(|_| "act")?;
                println!("{now} +{} {act:?} sent={}", now - at, record.is_some());
                if let Some(record) = record {
                    wire.send(&record)?;
                }
                next = now - at + actions.next().unwrap_or("5000").parse::<u64>()?;
                continue;
            }
            if actions.clone().next() == Some("queued-twice") {
                std::thread::sleep(Duration::from_millis(at + next - now));
                continue;
            }
            if gone && actions.clone().next() == Some("gone") {
                return Ok(());
            }
        }
        if let Some(record) = view.tick(now).map_err(|_| "tick")? {
            wire.send(&record)?;
        }
        let wait = shown.map_or(500, |at| (at + next - now).min(500));
        let Some(record) = wire.next(Duration::from_millis(wait))? else { continue };
        let now = ms();
        let (reply, show) = view.hear(&record, now).map_err(|_| "hear")?;
        if let Some(record) = reply {
            wire.send(&record)?;
        }
        match show {
            Some(Show::Agree(bytes)) => wire.send(&view.agreed(sign(&chip(&kept), &bytes), now).map_err(|_| "agree")?)?,
            Some(Show::Part { picture, x, y, last, jpeg }) => {
                fs::write(folder.join(format!("{picture:04}-{part:03}-{x}-{y}.jpg")), jpeg)?;
                part += 1;
                if last {
                    let now = ms();
                    shown.get_or_insert(now);
                    println!("{now} shown {picture}");
                    wire.send(&view.shown(picture, now).map_err(|_| "shown")?.ok_or("old")?)?;
                    part = 0;
                }
            }
            Some(event) => {
                println!("{now} {event:?}");
                match event {
                    Show::Gone => gone = true,
                    Show::Begin { kind: say::Kind::Prompt, .. } => gone = false,
                    Show::Begin { .. } | Show::Busy => return Err("unexpected screen".into()),
                    _ => {}
                }
            }
            None => {}
        }
    }
}
fn main() -> Done {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match &args.iter().map(|s| &**s).collect::<Vec<_>>()[..] {
        ["make", file, pc] => make(file, pc),
        ["desk", host, file] => desk::run(host, file, true),
        ["desk", host, file, "bare"] => desk::run(host, file, false),
        #[cfg(windows)]
        ["session", dir, public, l, t, r, b] => {
            let key = login::decode(public).map_err(|_| "bad public key")?;
            let data = laminar_locked::allow::session(&key, [l.parse()?, t.parse()?, r.parse()?, b.parse()?]);
            let _file = seat::publish(&Path::new(dir).join(laminar_locked::allow::SESSION), &data)?;
            println!("In control until Enter");
            std::io::stdin().read_line(&mut String::new())?;
            Ok(())
        }
        ["desk" | "session", ..] => Err("look desk HOST FILE [bare] | look session DIR PUBLIC_KEY LEFT TOP RIGHT BOTTOM (Windows)".into()),
        ["page", host, file, folder, args @ ..] => page(host, file, Path::new(folder), args),
        [mode @ ("paired" | "mac"), host, file, folder, asks @ ..] => look(host, file, Path::new(folder), asks, mode),
        [host, file, folder, asks @ ..] => look(host, file, Path::new(folder), asks, "prompt"),
        _ => Err("look make FILE PC_KEY | look [paired|mac|page] HOST FILE FOLDER [ASK...]".into()),
    }
}
