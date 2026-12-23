//! A viewer for tests of the service, without a security chip: its second key is
//! an ordinary one in a file. So it is for test machines only.
//!
//!     look join HOST FILE          shows a code, then keeps keys and PC in FILE
//!     look HOST FILE FOLDER [ASK...]   writes each whole picture to FOLDER, says what comes
//!
//! ASK, in order: yes, no, wait SECONDS, screen (waits for one), gone (until it has
//! gone), text WORDS, enter WORDS (and Enter), key NAME, click X Y, late (a Yes for
//! the screen before), hold (says nothing more, but stays).
//! With NOT=1 in the environment no picture is kept, except one with a bright
//! magenta spot: a test paints the ordinary desktop so, and none may come.
use laminar_keeper::{JOIN, PORT};
use laminar_locked::{
    allow::Asking,
    hand::ALIVE,
    line::{Dial, Key, Line, MOST, frame, unframe},
    person::{Kind, Person, connecting},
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

fn join(host: &str, file: &str) -> Done {
    let (key, second) = (Key::new(), Key::new());
    // Any 32 random bytes will do for the other curve, nearly always.
    let mut kept = [&key.save()[..], &second.save()[32..]].concat();
    let chip = chip(&kept);
    let person = Person { kind: Kind::P256, public: chip.verifying_key().to_public_key_der()?.as_bytes().to_vec() };
    let code = std::env::var("CODE").unwrap_or_else(|_| laminar_code::code());
    let (asking, first) = Asking::new(&code, "Test viewer").map_err(|_| "a code of 4 digits")?;
    let mut wire = Wire::to(host, JOIN)?;
    wire.send(&first)?;
    println!("code {code}");
    let typed = asking.typed(&wire.must()?).map_err(|_| "not an answer")?;
    let agreed = sign(&chip, &typed.to_sign());
    let (waiting, sealed) = typed.keys(&key, person, agreed).map_err(|_| "keys")?;
    wire.send(&sealed)?;
    let pc = waiting.done(&wire.must()?).map_err(|_| "the PC knows another code")?;
    println!("let in by {} on port {}", pc.name, pc.port);
    kept.extend(pc.key);
    fs::write(file, kept)?;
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
fn look(host: &str, file: &str, folder: &Path, asks: &[&str]) -> Done {
    fs::create_dir_all(folder)?;
    let kept = fs::read(file)?;
    let (key, pc) = (Key::load(&kept[..64]).map_err(|_| "keys")?, kept[96..128].try_into()?);
    let start = Instant::now();
    let mut wire = Wire::to(host, PORT)?;
    let (dial, first) = Dial::new(&key, &pc).map_err(|_| "keys")?;
    wire.send(&first)?;
    let (line, mark) = dial.finish(&wire.must()?).map_err(|_| "not that PC")?;
    let mut l = Look { wire, line, folder, start, said: start, screen: None, before: 0, drawn: 0, part: 0, not: std::env::var_os("NOT").is_some() };
    l.say(Ask::Here)?;
    l.say(Ask::Agreed(sign(&chip(&kept), &connecting(&mark))))?;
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
fn main() -> Done {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match &args.iter().map(|s| &**s).collect::<Vec<_>>()[..] {
        ["join", host, file] => join(host, file),
        [host, file, folder, asks @ ..] => look(host, file, Path::new(folder), asks),
        _ => Err("look join HOST FILE | look HOST FILE FOLDER [ASK...]".into()),
    }
}
