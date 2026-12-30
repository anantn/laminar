//! What viewer and hand say, and its bytes.
//!
//! Everything the viewer says has the same length, so a listener can't tell a
//! click from a password. What the hand reads is as strict as it can be: any
//! byte out of place ends the connection.
use crate::{Bad, Result, allow, person::SIGNATURE, sure};
use zeroize::{Zeroize, Zeroizing};

/// Bytes in everything the viewer says, before sealing.
pub const UP: usize = 512;
/// The longest text in one go, in bytes. Passwords fit.
pub const TEXT: usize = 400;
/// The most devices' screens can measure, either way.
pub const SIDE: u16 = 16384;
/// The most pixels: 8K has 33 million.
pub const AREA: u32 = 40_000_000;
/// The most wheel steps at once.
pub const STEPS: u8 = 10;

/// Which appearance of the protected desktop, counted by the hand.
pub type Screen = u32;
/// Which picture of it.
pub type Picture = u32;

/// Keys that aren't characters. There are no others: no Windows key, no
/// Ctrl, no Alt.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Key {
    Enter = 1,
    Tab,
    BackTab,
    Escape,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}
const KEYS: [Key; 12] = {
    use Key::*;
    [Enter, Tab, BackTab, Escape, Backspace, Delete, Left, Right, Up, Down, Home, End]
};
impl Key {
    pub fn read(b: u8) -> Result<Key> {
        KEYS.get((b as usize).wrapping_sub(1)).copied().ok_or(Bad)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spot {
    pub picture: Picture,
    pub x: u16,
    pub y: u16,
}

/// What the person typed, which may be a password. It never prints, so it can't
/// end up in a log by accident, and it is wiped when it's done with.
#[derive(Clone, PartialEq)]
pub struct Text(pub String);
impl Drop for Text {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}
impl std::fmt::Debug for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Text")
    }
}

/// Buttons as bits from the left button on, USB keys in press order.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Down {
    pub buttons: u8,
    pub keys: Vec<u8>,
}

/// On the ordinary desktop. Modifiers from bit zero: Windows, Alt, Ctrl, Shift.
#[derive(Clone, PartialEq, Debug)]
pub enum Input {
    /// Fractions of the shared display, 0 to 65535, or pixels from here.
    Place(u16, u16),
    Step(i16, i16),
    Button { button: u8, down: bool, modifiers: u8 },
    Wheel { x: i16, y: i16, phase: u8, momentum: u8, modifiers: u8 },
    Text(Text, u8),
    /// A virtual key as in the ordinary stream's action 9.
    Key { key: u8, modifiers: u8 },
    /// USB page 7. Modifiers go down and up as keys of their own.
    Physical { key: u8, down: bool, modifiers: u8 },
    Held(Down),
}

fn physical(key: u8) -> bool {
    // Keys with both a physical key and a Windows scan code in live/input.
    key != 101 && crate::keys::windows_scan(key.into()) != 0
}
impl Input {
    pub(crate) fn valid(&self) -> bool {
        let near = |x: i16, y: i16| x.unsigned_abs().max(y.unsigned_abs()) <= SIDE;
        match *self {
            Self::Place(..) => true,
            Self::Step(x, y) => near(x, y) && (x, y) != (0, 0),
            Self::Button { button, modifiers, .. } => button < 5 && modifiers < 16,
            Self::Wheel { x, y, phase, momentum, modifiers } => near(x, y) && modifiers < 16
                && matches!((phase, momentum), (1 | 2 | 4, 0) | (0, 1..=3)),
            Self::Text(Text(ref text), modifiers) => !text.is_empty() && typable(text) && modifiers < 16,
            Self::Key { key, modifiers } => modifiers < 16
                && crate::keys::virtual_usage(key.into()).is_some(),
            Self::Physical { key, modifiers, .. } => physical(key) && modifiers < 16,
            Self::Held(ref down) => down.buttons < 32 && down.keys.iter().enumerate()
                .all(|(i, &k)| physical(k) && !down.keys[..i].contains(&k)),
        }
    }
}

/// Only the old requests can ever reach the protected desktop's input code.
#[derive(Clone, PartialEq, Debug)]
pub enum Word {
    Ask(Ask),
    Desk,
    Input(Screen, Input),
}
impl From<Ask> for Word {
    fn from(ask: Ask) -> Self { Self::Ask(ask) }
}

/// The viewer to the hand.
#[derive(Clone, PartialEq, Debug)]
pub enum Ask {
    /// First for Mac login or a Windows prompt. The handshake alone could be a replay.
    Here,
    /// A Windows pairing requests only the lock and sign-in screens.
    Paired,
    /// A Windows prompt with a registered person key requires this after Here or Desk.
    Agreed(Vec<u8>),
    /// Nothing new, but still there: every [crate::hand::ALIVE] while nothing
    /// else is said.
    Still,
    /// This picture is on the viewer's screen: the hand may send the next.
    Drawn(Picture),
    Press(Screen, Key),
    /// Characters, and then Enter if it says so. One press, or a password whole.
    Type(Screen, Text, bool),
    /// The viewer's own Yes and No for a permission prompt.
    Answer(Screen, bool),
    Click { screen: Screen, at: Spot, right: bool, twice: bool },
    /// Wheel steps, up is positive.
    Turn { screen: Screen, at: Spot, steps: i8 },
}

/// What the protected desktop shows.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Kind {
    /// A program asks for administrator rights.
    Prompt = 1,
    /// Someone is signed in, and the PC is locked.
    Lock,
    /// Nobody is signed in.
    SignIn,
    /// A graphical greeter with keys only.
    Keyboard,
    /// A served window in front, or only under the pointer.
    Front,
    Over,
}
impl Kind {
    pub fn window(self) -> bool {
        matches!(self, Self::Front | Self::Over)
    }
    pub fn takes(self, input: &Input) -> bool {
        self == Self::Front || self == Self::Over && match input {
            Input::Place(..) | Input::Step(..) |
            Input::Button { modifiers: 0, .. } | Input::Wheel { modifiers: 0, .. } => true,
            Input::Held(down) => down.keys.is_empty(),
            _ => false,
        }
    }
}
/// Why nothing happens.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Why {
    /// It was meant for a screen or a picture that has changed since.
    Late = 1,
    /// Windows refused it.
    Refused,
    /// Something is there, but this PC can't make a picture of it.
    Unseen,
    Layout,
    CapsLock,
}
/// The hand to the viewer.
#[derive(Clone, PartialEq, Debug)]
pub enum Tell {
    /// This device has the place now.
    Ready,
    /// Another allowed device has it.
    Busy,
    /// A new screen begins. Everything about the one before is over.
    /// For a window the size is zero and `layout` is the program name.
    Begin { screen: Screen, kind: Kind, width: u16, height: u16, layout: String },
    /// A part of a picture, as JPEG. The picture is whole after its last part.
    Part { screen: Screen, picture: Picture, x: u16, y: u16, last: bool, jpeg: Vec<u8> },
    /// The ordinary desktop is back: today's host has it.
    Gone,
    Nothing(Why),
    /// The answer to [Ask::Still]: the PC is still there too.
    Still,
}

struct Out(Vec<u8>);
impl Out {
    fn u8(mut self, v: u8) -> Self {
        self.0.push(v);
        self
    }
    fn u16(mut self, v: u16) -> Self {
        self.0.extend(v.to_be_bytes());
        self
    }
    fn u32(mut self, v: u32) -> Self {
        self.0.extend(v.to_be_bytes());
        self
    }
    fn long(self, v: &[u8]) -> Self {
        let mut out = self.u16(u16::try_from(v.len()).expect("short enough"));
        out.0.extend(v);
        out
    }
    fn at(self, v: &Spot) -> Result<Self> {
        sure(v.x < SIDE && v.y < SIDE)?;
        Ok(self.u32(v.picture).u16(v.x).u16(v.y))
    }
}
struct In<'a>(&'a [u8]);
impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (now, rest) = self.0.split_at_checked(n).ok_or(Bad)?;
        self.0 = rest;
        Ok(now)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().expect("2")))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().expect("4")))
    }
    fn bool(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Bad),
        }
    }
    fn side(&mut self) -> Result<u16> {
        let v = self.u16()?;
        sure(v < SIDE)?;
        Ok(v)
    }
    fn at(&mut self) -> Result<Spot> {
        Ok(Spot { picture: self.u32()?, x: self.side()?, y: self.side()? })
    }
    fn long(&mut self, most: usize) -> Result<&'a [u8]> {
        let n = self.u16()? as usize;
        sure(n <= most)?;
        self.take(n)
    }
}

impl Word {
    pub fn write(&self) -> Result<Zeroizing<Vec<u8>>> {
        let out = |kind| Out(Vec::with_capacity(UP)).u8(kind);
        let mut all = match self {
            Word::Ask(ask) => return ask.write(),
            Word::Desk => out(11),
            Word::Input(screen, input) => {
                sure(*screen != 0 && input.valid())?;
                let word = |kind| out(kind).u32(*screen);
                match *input {
                    Input::Place(x, y) => word(12).u16(x).u16(y),
                    Input::Step(x, y) => word(13).u16(x as u16).u16(y as u16),
                    Input::Button { button, down, modifiers } => word(14).u8(button).u8(down as u8).u8(modifiers),
                    Input::Wheel { x, y, phase, momentum, modifiers } =>
                        word(15).u16(x as u16).u16(y as u16).u8(phase).u8(momentum).u8(modifiers),
                    Input::Text(Text(ref text), modifiers) => word(16).u8(modifiers).long(text.as_bytes()),
                    Input::Key { key, modifiers } => word(17).u8(key).u8(modifiers),
                    Input::Physical { key, down, modifiers } => word(18).u8(key).u8(down as u8).u8(modifiers),
                    Input::Held(ref down) => word(19).u8(down.buttons).long(&down.keys),
                }
            }
        }.0;
        all.resize(UP, 0);
        Ok(Zeroizing::new(all))
    }
    pub fn read(bytes: &[u8]) -> Result<Word> {
        sure(bytes.len() == UP)?;
        let mut from = In(bytes);
        let word = match from.u8()? {
            11 => Word::Desk,
            kind @ 12..=19 => {
                let screen = from.u32()?;
                let input = match kind {
                    12 => Input::Place(from.u16()?, from.u16()?),
                    13 => Input::Step(from.u16()? as i16, from.u16()? as i16),
                    14 => Input::Button { button: from.u8()?, down: from.bool()?, modifiers: from.u8()? },
                    15 => Input::Wheel {
                        x: from.u16()? as i16, y: from.u16()? as i16,
                        phase: from.u8()?, momentum: from.u8()?, modifiers: from.u8()?,
                    },
                    16 => {
                        let modifiers = from.u8()?;
                        let text = std::str::from_utf8(from.long(TEXT)?).map_err(|_| Bad)?;
                        Input::Text(Text(text.into()), modifiers)
                    }
                    17 => Input::Key { key: from.u8()?, modifiers: from.u8()? },
                    18 => Input::Physical { key: from.u8()?, down: from.bool()?, modifiers: from.u8()? },
                    _ => Input::Held(Down { buttons: from.u8()?, keys: from.long(128)?.to_vec() }),
                };
                sure(screen != 0 && input.valid())?;
                Word::Input(screen, input)
            }
            _ => return Ask::read(bytes).map(Word::Ask),
        };
        sure(from.0.iter().all(|&b| b == 0))?;
        Ok(word)
    }
}

impl Ask {
    /// Always [UP] bytes. Text or a signature that is too long is refused here,
    /// at the viewer, and not cut.
    pub fn write(&self) -> Result<Zeroizing<Vec<u8>>> {
        let out = |kind| Out(Vec::with_capacity(UP)).u8(kind);
        let mut all = match self {
            Ask::Here => out(8),
            Ask::Paired => out(10),
            Ask::Still => out(9),
            Ask::Agreed(signature) => {
                sure(signature.len() <= SIGNATURE)?;
                out(1).long(signature)
            }
            Ask::Drawn(picture) => out(2).u32(*picture),
            Ask::Press(screen, key) => out(3).u32(*screen).u8(*key as u8),
            Ask::Type(screen, Text(text), enter) => {
                sure(typable(text))?;
                out(4).u32(*screen).u8(*enter as u8).long(text.as_bytes())
            }
            Ask::Answer(screen, yes) => out(5).u32(*screen).u8(*yes as u8),
            Ask::Click { screen, at, right, twice } => out(6).u32(*screen).at(at)?.u8(*right as u8).u8(*twice as u8),
            Ask::Turn { screen, at, steps } => {
                sure(turns(*steps))?;
                out(7).u32(*screen).at(at)?.u8(*steps as u8)
            }
        }
        .0;
        all.resize(UP, 0);
        Ok(Zeroizing::new(all))
    }
    pub fn read(bytes: &[u8]) -> Result<Ask> {
        sure(bytes.len() == UP)?;
        let mut from = In(bytes);
        let ask = match from.u8()? {
            1 => Ask::Agreed(from.long(SIGNATURE)?.to_vec()),
            2 => Ask::Drawn(from.u32()?),
            3 => Ask::Press(from.u32()?, Key::read(from.u8()?)?),
            4 => {
                let (screen, enter) = (from.u32()?, from.bool()?);
                let text = std::str::from_utf8(from.long(TEXT)?).map_err(|_| Bad)?;
                sure(typable(text))?;
                Ask::Type(screen, Text(text.into()), enter)
            }
            5 => Ask::Answer(from.u32()?, from.bool()?),
            6 => Ask::Click { screen: from.u32()?, at: from.at()?, right: from.bool()?, twice: from.bool()? },
            7 => {
                let (screen, at, steps) = (from.u32()?, from.at()?, from.u8()? as i8);
                sure(turns(steps))?;
                Ask::Turn { screen, at, steps }
            }
            8 => Ask::Here,
            10 => Ask::Paired,
            9 => Ask::Still,
            _ => return Err(Bad),
        };
        // Nothing hides behind it.
        sure(from.0.iter().all(|&b| b == 0))?;
        Ok(ask)
    }
}
fn turns(steps: i8) -> bool {
    (1..=STEPS).contains(&steps.unsigned_abs())
}
fn sized(width: u16, height: u16) -> bool {
    (1..=SIDE).contains(&width) && (1..=SIDE).contains(&height) && width as u32 * height as u32 <= AREA
}
/// Characters only. Enter, Tab and the like are keys of their own.
pub fn typable(text: &str) -> bool {
    text.len() <= TEXT && !text.chars().any(char::is_control)
}

/// The largest JPEG in one [Tell::Part].
pub const JPEG: usize = crate::line::MOST - 16 - 16;
fn layout_name(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-+".contains(&b))
}
pub(crate) fn program(name: &str) -> String {
    allow::shown(&allow::name(name))
}
impl Tell {
    pub fn write(&self) -> Result<Vec<u8>> {
        let out = |kind| Out(Vec::new()).u8(kind);
        Ok(match self {
            Tell::Ready => out(1),
            Tell::Busy => out(2),
            Tell::Begin { screen, kind, width, height, layout } => {
                if kind.window() {
                    sure(*screen != 0 && (*width, *height) == (0, 0) && program(layout) == *layout)?;
                    return Ok(out(3).u32(*screen).u8(*kind as u8).long(layout.as_bytes()).0);
                }
                sure(sized(*width, *height))?;
                let begin = out(3).u32(*screen).u8(*kind as u8).u16(*width).u16(*height);
                if *kind == Kind::Keyboard {
                    sure(layout_name(layout))?;
                    begin.long(layout.as_bytes())
                } else {
                    sure(layout.is_empty())?;
                    begin
                }
            }
            Tell::Part { screen, picture, x, y, last, jpeg } => {
                sure(jpeg.len() <= JPEG && *x < SIDE && *y < SIDE)?;
                out(4).u32(*screen).u32(*picture).u16(*x).u16(*y).u8(*last as u8).long(jpeg)
            }
            Tell::Gone => out(5),
            Tell::Nothing(why) => out(6).u8(*why as u8),
            Tell::Still => out(7),
        }
        .0)
    }
    pub fn read(bytes: &[u8]) -> Result<Tell> {
        let mut from = In(bytes);
        let tell = match from.u8()? {
            1 => Tell::Ready,
            2 => Tell::Busy,
            3 => {
                let screen = from.u32()?;
                let kind = match from.u8()? {
                    1 => Kind::Prompt,
                    2 => Kind::Lock,
                    3 => Kind::SignIn,
                    4 => Kind::Keyboard,
                    5 => Kind::Front,
                    6 => Kind::Over,
                    _ => return Err(Bad),
                };
                let (width, height, layout) = if kind.window() {
                    let name = std::str::from_utf8(from.long(allow::NAME)?).map_err(|_| Bad)?;
                    sure(screen != 0 && program(name) == name)?;
                    (0, 0, name.to_owned())
                } else {
                    let (width, height) = (from.u16()?, from.u16()?);
                    sure(sized(width, height))?;
                    let layout = if kind == Kind::Keyboard {
                        let name = std::str::from_utf8(from.long(64)?).map_err(|_| Bad)?;
                        sure(layout_name(name))?;
                        name.to_owned()
                    } else { String::new() };
                    (width, height, layout)
                };
                Tell::Begin { screen, kind, width, height, layout }
            }
            4 => Tell::Part {
                screen: from.u32()?,
                picture: from.u32()?,
                x: from.side()?,
                y: from.side()?,
                last: from.bool()?,
                jpeg: from.long(JPEG)?.to_vec(),
            },
            5 => Tell::Gone,
            6 => Tell::Nothing(match from.u8()? {
                1 => Why::Late,
                2 => Why::Refused,
                3 => Why::Unseen,
                4 => Why::Layout,
                5 => Why::CapsLock,
                _ => return Err(Bad),
            }),
            7 => Tell::Still,
            _ => return Err(Bad),
        };
        sure(from.0.is_empty())?;
        Ok(tell)
    }
}

#[cfg(test)]
#[path = "../../../tests/fuzz/driver.rs"]
mod driver;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn asks() -> Vec<Word> {
        let at = Spot { picture: 9, x: 640, y: SIDE - 1 };
        let mut all = vec![
            Ask::Here,
            Ask::Paired,
            Ask::Still,
            Ask::Agreed(vec![3; SIGNATURE]),
            Ask::Drawn(u32::MAX),
            Ask::Type(4, Text("Pässwörd 密码 ' or 1=1".into()), true),
            Ask::Type(4, Text("x".repeat(TEXT)), false),
            Ask::Answer(4, true),
            Ask::Click { screen: 4, at, right: false, twice: true },
            Ask::Turn { screen: 4, at, steps: -3 },
        ];
        all.extend(KEYS.map(|key| Ask::Press(4, key)));
        let mut all: Vec<_> = all.into_iter().map(Word::Ask).collect();
        all.push(Word::Desk);
        all.extend(inputs().map(|input| Word::Input(4, input)));
        all
    }
    pub fn inputs() -> [Input; 8] {
        [
            Input::Place(0, 65535),
            Input::Step(-16384, 16384),
            Input::Button { button: 4, down: true, modifiers: 15 },
            Input::Wheel { x: -2, y: 31, phase: 2, momentum: 0, modifiers: 1 },
            Input::Text(Text("密".repeat(TEXT / 3)), 8),
            Input::Key { key: 53, modifiers: 4 },
            Input::Physical { key: 231, down: false, modifiers: 0 },
            Input::Held(Down { buttons: 31, keys: vec![224, 4, 111] }),
        ]
    }
    pub fn tells() -> Vec<Tell> {
        vec![
            Tell::Ready,
            Tell::Busy,
            Tell::Begin { screen: 3, kind: Kind::Front, width: 0, height: 0, layout: "Task Manager".into() },
            Tell::Begin { screen: 4, kind: Kind::Over, width: 0, height: 0, layout: "书房".into() },
            Tell::Begin { screen: 1, kind: Kind::SignIn, width: 3840, height: 2160, layout: String::new() },
            Tell::Begin { screen: 1, kind: Kind::Keyboard, width: 1280, height: 720, layout: "de+nodeadkeys".into() },
            Tell::Nothing(Why::Layout),
            Tell::Nothing(Why::CapsLock),
            Tell::Part { screen: 1, picture: 2, x: 0, y: 256, last: true, jpeg: vec![7; JPEG] },
            Tell::Gone,
            Tell::Nothing(Why::Late),
            Tell::Nothing(Why::Refused),
            Tell::Nothing(Why::Unseen),
            Tell::Still,
        ]
    }

    #[test]
    fn bad_desktop_words() {
        for (i, at, byte) in [
            (1, 5, 0x80), (2, 5, 5), (2, 6, 2), (2, 7, 16),
            (3, 7, 65), (3, 9, 3), (3, 10, 1), (3, 11, 16),
            (4, 5, 16), (4, 8, 255), (5, 5, 54), (5, 6, 16),
            (6, 5, 72), (6, 5, 101), (6, 5, 232), (6, 6, 2), (6, 7, 16),
            (7, 5, 32), (7, 8, 0), (7, 9, 224), (7, 7, 129),
        ] {
            let mut bytes = Word::Input(1, inputs()[i].clone()).write().unwrap();
            bytes[at] = byte;
            assert_eq!(Word::read(&bytes), Err(Bad), "{i}, {at}");
        }
        for input in [Input::Step(0, 0), Input::Text(Text("a\nb".into()), 0),
                      Input::Text(Text("a".repeat(TEXT + 1)), 0)] {
            assert!(Word::Input(1, input).write().is_err());
        }
        for name in ["", " a", "x\u{202e}", &"é".repeat(61)] {
            let mut bytes = vec![3, 0, 0, 0, 1, 5, 0, name.len() as u8];
            bytes.extend(name.as_bytes());
            assert_eq!(Tell::read(&bytes), Err(Bad));
        }
    }

    #[test]
    #[ignore]
    fn fuzz_words() {
        let seeds: Vec<_> = asks().iter().map(|ask| ask.write().unwrap()).collect();
        driver::run(&seeds.iter().map(|s| &s[..]).collect::<Vec<_>>(), |p| {
            if let Ok(word) = Word::read(p) {
                assert_eq!(&word.write().unwrap()[..], p);
            }
        });
    }

    #[test]
    fn changing_any_byte_still_has_only_one_reading() {
        for word in asks().into_iter().filter(|a| matches!(a, Word::Desk | Word::Input(..))) {
            let mut bytes = word.write().unwrap();
            assert!(Ask::read(&bytes).is_err());
            assert!(Word::read(&bytes[1..]).is_err());
            assert!(Word::read(&[&bytes[..], &[0]].concat()).is_err());
            for i in 0..UP {
                bytes[i] ^= 255;
                if let Ok(read) = Word::read(&bytes) { assert_eq!(read.write().unwrap(), bytes); }
                bytes[i] ^= 255;
            }
        }
        for word in tells().into_iter().filter(|t| matches!(t, Tell::Begin { kind, .. } if kind.window())) {
            let mut bytes = word.write().unwrap();
            for i in 0..bytes.len() {
                bytes[i] ^= 255;
                if let Ok(read) = Tell::read(&bytes) { assert_eq!(read.write().unwrap(), bytes); }
                bytes[i] ^= 255;
            }
        }
    }

    #[test]
    fn what_is_said_arrives() {
        for ask in asks() {
            let bytes = ask.write().unwrap();
            assert_eq!(bytes.len(), UP);
            assert_eq!(Word::read(&bytes), Ok(ask));
        }
        for tell in tells() {
            let bytes = tell.write().unwrap();
            assert!(bytes.len() + 16 <= crate::line::MOST);
            assert_eq!(Tell::read(&bytes), Ok(tell));
        }
    }

    /// What one side is able to write, the other never takes for nonsense.
    #[test]
    fn whatever_can_be_written_can_be_read() {
        let mut wrote = 0;
        let mut same = |ask: Ask| {
            if let Ok(bytes) = ask.write() {
                assert_eq!(Ask::read(&bytes), Ok(ask));
                wrote += 1;
            }
        };
        for steps in i8::MIN..=i8::MAX {
            same(Ask::Turn { screen: 1, at: Spot { picture: 1, x: 1, y: 1 }, steps });
        }
        for v in [0, 1, SIDE - 1, SIDE, u16::MAX] {
            same(Ask::Click { screen: 1, at: Spot { picture: 1, x: v, y: 1 }, right: true, twice: false });
            same(Ask::Turn { screen: 1, at: Spot { picture: 1, x: 1, y: v }, steps: 1 });
        }
        for c in (0..=0x3000).filter_map(char::from_u32) {
            same(Ask::Type(1, Text(c.into()), false));
        }
        assert!(wrote > 0x2f00);
        for (width, height) in [(0, 1), (1, 0), (SIDE, SIDE), (SIDE, 1), (7680, 4320), (u16::MAX, 1)] {
            let tell = Tell::Begin { screen: 1, kind: Kind::Lock, width, height, layout: String::new() };
            assert_eq!(tell.write().is_ok(), matches!((width, height), (SIDE, 1) | (7680, 4320)));
            assert!(tell.write().is_err() || Tell::read(&tell.write().unwrap()) == Ok(tell));
        }
    }

    #[test]
    fn a_password_never_prints() {
        assert_eq!(format!("{:?}", Ask::Type(1, Text("hunter2".into()), true)), "Type(1, Text, true)");
    }

    #[test]
    fn nothing_that_does_not_belong() {
        assert!(Ask::Type(1, Text("a\nb".into()), false).write().is_err());
        assert!(Ask::Type(1, Text("x".repeat(TEXT + 1)), false).write().is_err());
        assert!(Ask::Agreed(vec![0; SIGNATURE + 1]).write().is_err());
        assert!(Tell::Part { screen: 1, picture: 1, x: 0, y: 0, last: true, jpeg: vec![0; JPEG + 1] }.write().is_err());
        // Something behind the message, a yes that is neither, a key we don't
        // have, a character that is a key, too short, too long.
        let set = |ask: Ask, at: usize, to: u8| {
            let mut bytes = ask.write().unwrap();
            bytes[at] = to;
            Ask::read(&bytes)
        };
        assert!(set(Ask::Drawn(1), UP - 1, 1).is_err());
        assert!(set(Ask::Answer(1, true), 5, 2).is_err());
        assert!(set(Ask::Press(1, Key::End), 5, 13).is_err());
        assert!(set(Ask::Press(1, Key::End), 5, 0).is_err());
        assert!(set(Ask::Type(1, Text("a".into()), false), 8, 0x1b).is_err());
        assert!(set(Ask::Type(1, Text("a".into()), false), 8, 0xff).is_err());
        assert!(Ask::read(&[2; UP - 1]).is_err() && Ask::read(&[2; UP + 1]).is_err() && Ask::read(&[]).is_err());
        assert!(Tell::read(&[1, 0]).is_err() && Tell::read(&[]).is_err());
    }
}
