//! The viewer's side of a connection: what comes becomes what to show, and what
//! the person does becomes records. No socket and no clock, like the hand.
//!
//! The PC isn't trusted here either. Whatever it sends, a viewer opens only
//! pictures of the size it announced, one at a time, answers only what it has
//! shown, and doesn't wait for a PC that has gone silent.
use crate::{
    Bad, Result,
    hand::{ALIVE, SILENT},
    jpeg,
    line::{Dial, Key, Line, Public},
    person,
    say::{Ask, Down, Input, Key as Press, Kind, Picture, STEPS, Screen, Spot, Tell, Text, Why, Word},
    sure,
};
use std::collections::VecDeque;

/// Milliseconds after a screen is first seen in which nothing answers it. A tap
/// meant for what was there before would land on it.
pub const LOOK: u64 = 500;
/// The PC has this long for each answer that needs no person.
pub const ANSWER: u64 = 10_000;

#[derive(PartialEq, Debug)]
pub enum Show {
    /// It is the right PC. The security chip has to sign this, for which the
    /// person shows a face or a finger. Then [View::agreed].
    Agree(Vec<u8>),
    /// The place is ours. Something may be up already, or later.
    Ready,
    Busy,
    /// Forget the screen before. For a window see View::control. Otherwise
    /// show this screen when its first picture is whole.
    Begin { kind: Kind, width: u16, height: u16, layout: String },
    /// Draw it over what is there. After the last part call [View::shown] with
    /// this picture, once it is on the screen.
    Part { picture: Picture, x: u16, y: u16, last: bool, jpeg: Vec<u8> },
    /// The ordinary desktop is back.
    Gone,
    Nothing(Why),
}
/// What the person does.
#[derive(Clone, PartialEq, Debug)]
pub enum Act {
    Answer(bool),
    Type(Text, bool),
    Press(Press),
    Click { x: u16, y: u16, right: bool, twice: bool },
    /// At most [STEPS] of them count.
    Turn { x: u16, y: u16, steps: i8 },
}

enum Step {
    /// Until then it has to have answered.
    Dialing(Dial, u64),
    Asking(Line),
    Asked(Line, u64),
    Seated(Line),
    Over,
}
struct Up {
    screen: Screen,
    kind: Kind,
    size: (u16, u16),
    /// The picture that comes now, and how many pixels of it have come.
    coming: Option<(Picture, u32)>,
    /// The last that came whole, and the last the person can see.
    whole: Option<Picture>,
    shown: Option<Picture>,
    since: u64,
    next_click: u64,
}
#[derive(Clone, Copy)]
enum Access {
    Login,
    Windows,
    Prompt { sign: bool },
}
#[derive(Debug, PartialEq)]
pub enum Control<'a> {
    Tap,
    InControl(&'a str),
    Gone,
}

#[derive(Default)]
struct Desk {
    program: String,
    control: bool,
    down: Down,
    sent: Down,
    arm_buttons: u8,
    place: Option<(u16, u16)>,
    host: Vec<Input>,
    queue: VecDeque<Input>,
    next_move: u64,
    report: u64,
}
impl Desk {
    /// Keys go another way only to and from Front and a prompt. Between an
    /// ordinary window and Over they and an ordinary drag go on untouched.
    fn turns(kind: Option<Kind>) -> bool {
        matches!(kind, Some(Kind::Front | Kind::Prompt))
    }
    fn change(&mut self, before: Option<Kind>, kind: Option<Kind>) {
        self.queue.clear();
        self.sent = Down::default();
        // The hand ends the old number independently.
        let arm = std::mem::take(&mut self.arm_buttons);
        if !Self::turns(before) && !Self::turns(kind) {
            self.host.extend(Down { buttons: arm, keys: vec![] }.presses(false));
            return;
        }
        // Release on both ways.
        let ups = self.down.presses(false);
        self.host.extend(ups.iter().cloned());
        if kind == Some(Kind::Prompt) {
            self.place = None;
            return;
        }
        let arm = kind.filter(|_| self.control);
        self.queue.extend(ups.into_iter().filter(|i| arm.is_some_and(|k| k.takes(i))));
        let modifiers = self.down.presses(true);
        if arm == Some(Kind::Front) {
            self.queue.extend(modifiers);
        } else {
            self.host.extend(modifiers);
        }
    }
    fn route(&mut self, kind: Option<Kind>, mut input: Input) -> Result<bool> {
        if kind == Some(Kind::Prompt) {
            if matches!(input, Input::Physical { down: false, .. } | Input::Button { down: false, .. }) {
                self.down.note(&input);
            }
            return Ok(true);
        }
        // Another button can still be down by the ordinary way.
        let ordinary = self.down.buttons & !self.arm_buttons != 0;
        self.down.note(&input);
        match input {
            Input::Place(x, y) => self.place = Some((x, y)),
            Input::Step(..) => self.place = None,
            _ => {}
        }
        if !self.control { return Ok(false); }
        if kind == Some(Kind::Over) {
            match &mut input {
                Input::Place(..) | Input::Step(..) if self.arm_buttons == 0 => return Ok(false),
                Input::Button { button, down: false, .. } if self.arm_buttons & (1 << *button) == 0 => return Ok(false),
                Input::Button { down: true, .. } | Input::Wheel { .. } if ordinary => return Ok(false),
                Input::Button { modifiers, .. } | Input::Wheel { modifiers, .. } => *modifiers = 0,
                _ => {}
            }
            // A press can overtake a move sent by the ordinary host.
            if matches!(input, Input::Button { down: true, .. } | Input::Wheel { .. })
                && let Some((x, y)) = self.place
            {
                self.push(Input::Place(x, y))?;
            }
        }
        if !kind.is_some_and(|k| k.takes(&input)) { return Ok(false); }
        if let Input::Button { button, down, .. } = input {
            if down { self.arm_buttons |= 1 << button; } else { self.arm_buttons &= !(1 << button); }
        }
        self.push(input)?;
        Ok(true)
    }
    fn push(&mut self, input: Input) -> Result<()> {
        // Only neighbours combine. A click must see the place before it.
        match (self.queue.back_mut(), &input) {
            (Some(last @ (Input::Place(..) | Input::Step(..))), Input::Place(..)) => {
                *last = input;
                return Ok(());
            }
            (Some(Input::Step(x, y)), Input::Step(dx, dy)) => {
                let step = Input::Step(x.saturating_add(*dx), y.saturating_add(*dy));
                if step == Input::Step(0, 0) || step.valid() {
                    self.queue.pop_back();
                    if step != Input::Step(0, 0) { self.queue.push_back(step); }
                    return Ok(());
                }
            }
            _ => {}
        }
        sure(self.queue.len() < 256)?;
        self.queue.push_back(input);
        Ok(())
    }
}

pub struct View {
    step: Step,
    access: Access,
    desk: Option<Desk>,
    up: Option<Up>,
    /// The highest number a picture had, of any screen.
    last: Option<Picture>,
    /// When we last said something, asked if the PC is there, and heard it.
    said: u64,
    asked: u64,
    heard: u64,
}
impl View {
    fn new(key: &Key, pc: &Public, now: u64, access: Access) -> Result<(View, Vec<u8>)> {
        let (dial, first) = Dial::new(key, pc)?;
        let step = Step::Dialing(dial, now + ANSWER);
        Ok((View { step, access, desk: None, up: None, last: None, said: now, asked: now, heard: now }, first.to_vec()))
    }
    pub fn login(key: &Key, host: &Public, now: u64) -> Result<(View, Vec<u8>)> {
        Self::new(key, host, now, Access::Login)
    }
    pub fn paired(key: &Key, pc: &Public, now: u64) -> Result<(View, Vec<u8>)> {
        Self::new(key, pc, now, Access::Windows)
    }
    pub fn prompt(key: &Key, pc: &Public, now: u64, sign: bool) -> Result<(View, Vec<u8>)> {
        Self::new(key, pc, now, Access::Prompt { sign })
    }
    /// Use zero without a service hint. Older services get the prompt path unchanged.
    pub fn desk(key: &Key, pc: &Public, now: u64, sign: bool, version: u32) -> Result<(View, Vec<u8>)> {
        let (mut view, first) = Self::prompt(key, pc, now, sign)?;
        if version >= 6 { view.desk = Some(Desk::default()); }
        Ok((view, first))
    }
    fn say(&mut self, ask: impl Into<Word>, now: u64) -> Result<Vec<u8>> {
        let (Step::Asking(line) | Step::Asked(line, _) | Step::Seated(line)) = &mut self.step else { return Err(Bad) };
        self.said = now;
        line.seal(&ask.into().write()?)
    }
    /// A record from the PC. Gives a record to send, and what to show. After an
    /// error the connection is over.
    pub fn hear(&mut self, record: &[u8], now: u64) -> Result<(Option<Vec<u8>>, Option<Show>)> {
        let heard = self.take_in(record, now);
        if heard.is_err() {
            self.end();
        }
        heard
    }
    fn take_in(&mut self, record: &[u8], now: u64) -> Result<(Option<Vec<u8>>, Option<Show>)> {
        let mut line = match std::mem::replace(&mut self.step, Step::Over) {
            Step::Dialing(dial, _) => {
                let (line, mark) = dial.finish(record)?;
                let ask = match self.access {
                    Access::Windows => Word::Ask(Ask::Paired),
                    Access::Prompt { .. } if self.desk.is_some() => Word::Desk,
                    _ => Word::Ask(Ask::Here),
                };
                if !matches!(self.access, Access::Prompt { sign: true }) {
                    self.step = Step::Asked(line, now + ANSWER);
                    return Ok((Some(self.say(ask, now)?), None));
                }
                self.step = Step::Asking(line);
                let here = self.say(ask, now)?;
                return Ok((Some(here), Some(Show::Agree(person::connecting(&mark)))));
            }
            // Nothing is told to a person who hasn't agreed.
            Step::Asking(_) | Step::Over => return Err(Bad),
            Step::Asked(mut line, _) => {
                let tell = Tell::read(&line.open(record)?)?;
                let show = match tell {
                    Tell::Ready => {
                        self.step = Step::Seated(line);
                        (self.asked, self.heard) = (now, now);
                        Show::Ready
                    }
                    Tell::Busy => Show::Busy,
                    _ => return Err(Bad),
                };
                return Ok((None, Some(show)));
            }
            Step::Seated(line) => line,
        };
        let tell = Tell::read(&line.open(record)?)?;
        self.step = Step::Seated(line);
        self.heard = now;
        let show = match tell {
            Tell::Ready | Tell::Busy => return Err(Bad),
            Tell::Still => return Ok((None, None)),
            Tell::Begin { screen, kind, width, height, layout } => {
                sure(match self.access {
                    Access::Prompt { .. } => kind == Kind::Prompt || self.desk.is_some() && kind.window(),
                    Access::Login => matches!(kind, Kind::SignIn | Kind::Keyboard),
                    Access::Windows => matches!(kind, Kind::Lock | Kind::SignIn),
                })?;
                if let Some(desk) = &mut self.desk {
                    desk.program.clone_from(&layout);
                    desk.change(self.up.as_ref().map(|u| u.kind), Some(kind));
                }
                let size = (width, height);
                self.up = Some(Up { screen, kind, size, coming: None, whole: None, shown: None, since: 0, next_click: 0 });
                Show::Begin { kind, width, height, layout }
            }
            Tell::Part { screen, picture, x, y, last, jpeg } => {
                let up = self.up.as_mut().filter(|up| up.screen == screen && !up.kind.window()).ok_or(Bad)?;
                let come = match up.coming {
                    Some((it, come)) => sure(it == picture).map(|()| come)?,
                    // The next one, and only once the person sees the last.
                    None => {
                        sure(self.last.is_none_or(|last| picture > last) && up.whole == up.shown)?;
                        self.last = Some(picture);
                        0
                    }
                };
                let ((w, h), (width, height)) = (jpeg::size(&jpeg)?, up.size);
                sure(x as u32 + w as u32 <= width as u32 && y as u32 + h as u32 <= height as u32)?;
                // No pixel comes twice in one picture.
                let come = come + w as u32 * h as u32;
                sure(come <= width as u32 * height as u32)?;
                up.coming = (!last).then_some((picture, come));
                if last {
                    up.whole = Some(picture);
                }
                Show::Part { picture, x, y, last, jpeg }
            }
            Tell::Gone => {
                let before = self.up.take().map(|u| u.kind);
                if let Some(desk) = &mut self.desk { desk.change(before, None); }
                Show::Gone
            }
            Tell::Nothing(why) => Show::Nothing(why),
        };
        Ok((None, Some(show)))
    }
    /// The chip has signed.
    pub fn agreed(&mut self, signature: Vec<u8>, now: u64) -> Result<Vec<u8>> {
        sure(matches!(self.step, Step::Asking(_)))?;
        let record = self.say(Ask::Agreed(signature), now)?;
        if let Step::Asking(line) = std::mem::replace(&mut self.step, Step::Over) {
            self.step = Step::Asked(line, now + ANSWER);
        }
        Ok(record)
    }
    /// This picture is on the person's screen now. None: it isn't the last any more.
    pub fn shown(&mut self, picture: Picture, now: u64) -> Result<Option<Vec<u8>>> {
        let Some(up) = self.up.as_mut().filter(|up| up.whole == Some(picture)) else { return Ok(None) };
        if up.shown.is_none() {
            up.since = now;
        }
        up.shown = Some(picture);
        self.say(Ask::Drawn(picture), now).map(Some)
    }
    /// May the person answer yet? The buttons look as if not until then.
    pub fn ready(&self, now: u64) -> bool {
        self.up.as_ref().is_some_and(|up| up.shown.is_some() && now >= up.since + LOOK)
    }
    /// None: no screen, too soon, or a repeated prompt click.
    pub fn act(&mut self, act: Act, now: u64) -> Result<Option<Vec<u8>>> {
        if !self.ready(now) {
            return Ok(None);
        }
        let up = self.up.as_mut().ok_or(Bad)?;
        let (screen, picture) = (up.screen, up.shown.ok_or(Bad)?);
        let ((w, h), prompt) = (up.size, up.kind == Kind::Prompt);
        let ask = match act {
            Act::Click { .. } | Act::Turn { .. } if up.kind == Kind::Keyboard => return Ok(None),
            Act::Answer(_) if !prompt => return Ok(None),
            Act::Click { x, y, .. } | Act::Turn { x, y, .. } if x >= w || y >= h => return Ok(None),
            Act::Turn { steps: 0, .. } => return Ok(None),
            Act::Answer(yes) => Ask::Answer(screen, yes),
            Act::Type(text, enter) => Ask::Type(screen, text, enter),
            Act::Press(key) => Ask::Press(screen, key),
            Act::Click { x, y, right, twice } => {
                // The first click may already be taking Windows back to the desktop.
                if prompt {
                    if now < up.next_click {
                        return Ok(None);
                    }
                    up.next_click = now + LOOK;
                }
                Ask::Click { screen, at: Spot { picture, x, y }, right, twice: twice && !prompt }
            }
            Act::Turn { x, y, steps } => {
                let steps = steps.clamp(-(STEPS as i8), STEPS as i8);
                Ask::Turn { screen, at: Spot { picture, x, y }, steps }
            }
        };
        self.say(ask, now).map(Some)
    }
    pub fn control(&self) -> Control<'_> {
        let Some(desk) = &self.desk else { return Control::Gone };
        if !self.up.as_ref().is_some_and(|u| u.kind.window()) { return Control::Gone; }
        if desk.control { Control::InControl(&desk.program) } else { Control::Tap }
    }
    /// The person tapped, or the caller knows this follows their own Yes.
    pub fn tap(&mut self) {
        if let Some(desk) = &mut self.desk && !desk.control {
            desk.control = true;
            if let Some(up) = &self.up { desk.change(Some(up.kind), Some(up.kind)); }
        }
    }
    /// Send these by the ordinary host after Begin, Gone, tap or end, before more input.
    pub fn ordinary(&mut self) -> Vec<Input> {
        self.desk.as_mut().map_or_else(Vec::new, |d| std::mem::take(&mut d.host))
    }
    /// Feed both ways here. False means send it by the ordinary host. End on error.
    pub fn input(&mut self, input: Input) -> Result<bool> {
        let Some(desk) = &mut self.desk else { return Ok(false) };
        sure(input.valid() && !matches!(input, Input::Held(_)))?;
        let result = desk.route(self.up.as_ref().map(|u| u.kind), input);
        if result.is_err() { self.end(); }
        result
    }
    /// Drain until None. Retry in 8 ms for a waiting move.
    pub fn next_input(&mut self, now: u64) -> Result<Option<Vec<u8>>> {
        let (Some(desk), Some(up)) = (&mut self.desk, &self.up) else { return Ok(None) };
        if matches!(desk.queue.front(), Some(Input::Place(..) | Input::Step(..))) {
            let paired = up.kind == Kind::Over && matches!(desk.queue.front(), Some(Input::Place(..)))
                && matches!(desk.queue.get(1), Some(Input::Button { down: true, .. } | Input::Wheel { .. }));
            if now < desk.next_move && !paired { return Ok(None); }
            desk.next_move = now + 8;
        }
        let Some(input) = desk.queue.pop_front() else { return Ok(None) };
        desk.sent.note(&input);
        self.say(Word::Input(up.screen, input), now).map(Some)
    }
    /// Call this about every second. A word now and then keeps the place, and
    /// shows that the PC is there: it answers it. An error when it isn't.
    pub fn tick(&mut self, now: u64) -> Result<Option<Vec<u8>>> {
        let late = match self.step {
            Step::Dialing(_, until) | Step::Asked(_, until) => now >= until,
            Step::Seated(_) => now >= self.heard + SILENT,
            Step::Asking(_) => return Ok(None),
            Step::Over => true,
        };
        if late {
            self.end();
            return Err(Bad);
        }
        if let (Some(desk), Some(up)) = (&mut self.desk, &self.up)
            && now >= desk.report && !desk.sent.empty()
        {
            desk.report = now + 1_000;
            let ask = Word::Input(up.screen, Input::Held(desk.sent.clone()));
            return self.say(ask, now).map(Some);
        }
        let seated = matches!(self.step, Step::Seated(_));
        if seated && now >= self.asked + ALIVE && now >= self.said.min(self.heard) + ALIVE {
            self.asked = now;
            return self.say(Ask::Still, now).map(Some);
        }
        Ok(None)
    }
    pub fn end(&mut self) {
        self.step = Step::Over;
        let before = self.up.take().map(|u| u.kind);
        if let Some(desk) = &mut self.desk {
            // What waits for ordinary() stays: an error may have ended it already.
            desk.change(before, before.filter(|&k| k == Kind::Prompt));
            *desk = Desk { host: std::mem::take(&mut desk.host), ..Desk::default() };
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        hand::{Do, Hand, PairedDevice, tests::Viewer},
        jpeg::tests::jpeg,
        line,
        person::tests::Chip,
        stage::Rect,
    };

    const SIZE: (u16, u16) = (1280, 800);
    struct Pair {
        view: View,
        hand: Hand,
        chip: Chip,
        shows: Vec<Show>,
        now: u64,
    }
    impl Pair {
        fn new() -> Pair {
            Self::for_screen(Kind::Prompt)
        }
        fn for_screen(kind: Kind) -> Pair {
            let v = Viewer::new(3);
            let key = Key::new();
            let pc = key.public;
            let mut hand = crate::hand::tests::with_key(key, &[&v]);
            let (view, first) = if kind.window() {
                View::desk(&v.key, &pc, 1000, true, 6)
            } else if kind == Kind::Prompt {
                View::prompt(&v.key, &pc, 1000, true)
            } else {
                hand.windows(&Default::default(), None, vec![PairedDevice { key: v.key.public }]);
                View::paired(&v.key, &pc, 1000)
            }.unwrap();
            let mut p = Pair { view, hand, chip: v.chip, shows: vec![], now: 1000 };
            p.hand.opened(1, p.now);
            p.pass(first);
            p
        }
        /// To the hand, and what it answers back to the view.
        fn pass(&mut self, record: Vec<u8>) -> Vec<Ask> {
            let done = self.hand.came(1, &record, self.now);
            self.back(done)
        }
        fn back(&mut self, done: Vec<Do>) -> Vec<Ask> {
            let mut inputs = vec![];
            for what in done {
                match what {
                    Do::Send(1, record) => {
                        let (send, show) = self.view.hear(&record, self.now).unwrap();
                        self.shows.extend(show);
                        if let Some(record) = send {
                            inputs.extend(self.pass(record));
                        }
                    }
                    Do::Input(ask) => inputs.push(ask),
                    Do::Seated(_) => {}
                    other => panic!("{other:?}"),
                }
            }
            inputs
        }
        fn agree(&mut self) {
            let Some(Show::Agree(said)) = self.shows.pop() else { panic!() };
            let record = self.view.agreed(self.chip.sign(&said), self.now).unwrap();
            self.pass(record);
        }
        fn look(&mut self, there: Option<(Kind, u64)>) {
            let done = self.hand.look(there, SIZE, true, self.now);
            self.back(done);
        }
        fn paint(&mut self) -> Picture {
            let screen = self.hand.wants().unwrap();
            let done = self.hand.paint(screen, vec![(Rect(0, 0, 1280, 800), jpeg(1280, 800))]);
            self.back(done);
            let Some(Show::Part { picture, last: true, .. }) = self.shows.pop() else { panic!() };
            picture
        }
        fn act(&mut self, act: Act) -> Vec<Ask> {
            self.view.act(act, self.now).unwrap().map_or(vec![], |record| self.pass(record))
        }
    }

    #[test]
    fn only_version_six_gets_desk_and_only_desk_takes_windows() {
        let (mine, pc) = (Key::new(), Key::new());
        for (version, sign) in [(0, false), (5, true), (6, true), (7, false)] {
            let (mut view, first) = View::desk(&mine, &pc.public, 0, sign, version).unwrap();
            let (_, answer, mut line, _) = line::answer(&first, &pc, &[mine.public]).unwrap();
            let (first, show) = view.hear(&answer, 1).unwrap();
            let request = if version >= 6 { Word::Desk } else { Word::Ask(Ask::Here) };
            assert_eq!(Word::read(&line.open(&first.unwrap()).unwrap()), Ok(request));
            assert_eq!(matches!(show, Some(Show::Agree(_))), sign);
            if sign { view.agreed(vec![1], 1).unwrap(); }
            let mut pair = (view, line);
            tell(&mut pair, Tell::Ready).unwrap();
            let window = Tell::Begin { screen: 1, kind: Kind::Front, width: 0, height: 0, layout: "A".into() };
            assert_eq!(tell(&mut pair, window).is_ok(), version >= 6);
            if version >= 6 {
                assert_eq!(tell(&mut pair, part(1, 1, (0, 0, 1, 1), true)), Err(Bad));
                assert_eq!(pair.0.control(), Control::Gone);
            }
        }
    }

    impl Pair {
        fn window(&mut self, front: bool) {
            let served = 3;
            let front = if front { served } else { 5 };
            let done = self.hand.window(crate::hand::Window { front, served }, "A\u{202e}B", true, false, self.now);
            self.back(done);
        }
        fn arm(&mut self, record: Vec<u8>) -> Vec<Input> {
            let mut inputs = vec![];
            let out = self.hand.receive(1, &record, self.now, |_, _, i| inputs.push(i));
            assert!(self.back(out).is_empty());
            inputs
        }
        fn drain(&mut self) -> Vec<Input> {
            let mut inputs = vec![];
            while let Some(record) = self.view.next_input(self.now).unwrap() {
                inputs.extend(self.arm(record));
            }
            inputs
        }
    }
    fn key(down: bool) -> Input {
        Input::Physical { key: 9, down, modifiers: 0 }
    }
    fn button(down: bool) -> Input {
        Input::Button { button: 0, down, modifiers: 0 }
    }

    #[test]
    fn a_window_waits_for_a_tap_and_a_prompt_waits_for_a_picture() {
        let mut p = Pair::for_screen(Kind::Front);
        p.agree();
        p.window(true);
        assert_eq!(p.view.control(), Control::Tap);
        assert!(!p.view.input(Input::Place(1, 1)).unwrap());
        assert!(p.drain().is_empty() && !p.view.ready(p.now));
        p.view.tap();
        assert_eq!(p.view.control(), Control::InControl("AB"));
        assert!(p.view.input(key(true)).unwrap());
        p.look(Some((Kind::Prompt, 1)));
        assert!(p.drain().is_empty());
        assert_eq!(p.view.ordinary(), [key(false)]);
        assert_eq!(p.view.control(), Control::Gone);
        assert!(p.act(Act::Answer(true)).is_empty());
        let picture = p.paint();
        let shown = p.view.shown(picture, p.now).unwrap().unwrap();
        p.pass(shown);
        p.now += LOOK;
        assert!(matches!(p.act(Act::Answer(true))[..], [Ask::Answer(_, true)]));
        p.view.input(key(false)).unwrap();
        p.window(true);
        assert_eq!(p.view.control(), Control::InControl("AB"));
        assert!(p.view.input(button(true)).unwrap());
        assert_eq!(p.drain(), [button(true)]);
        p.view.end();
        assert_eq!(p.view.control(), Control::Gone);
        assert_eq!(p.view.ordinary(), [button(false)]);
        assert!(p.drain().is_empty());
    }

    #[test]
    fn closing_after_a_timeout_keeps_the_releases() {
        let mut p = Pair::for_screen(Kind::Front);
        p.agree();
        p.window(true);
        p.view.tap();
        p.view.input(button(true)).unwrap();
        p.view.input(key(true)).unwrap();
        p.drain();
        assert_eq!(p.view.tick(p.now + SILENT), Err(Bad));
        p.view.end();
        assert_eq!(p.view.ordinary(), [button(false), key(false)]);
        assert!(p.view.ordinary().is_empty());
    }

    #[test]
    fn an_ordinary_drag_crosses_a_window_untouched() {
        let win = |down| Input::Physical { key: 227, down, modifiers: down as u8 };
        let other = |down| Input::Button { button: 1, down, modifiers: 0 };
        let wheel = Input::Wheel { x: 0, y: 3, phase: 1, momentum: 0, modifiers: 0 };
        for tapped in [false, true] {
            let mut p = Pair::for_screen(Kind::Over);
            p.agree();
            if tapped { p.view.tap(); }
            for input in [button(true), key(true), win(true)] { assert!(!p.view.input(input).unwrap()); }
            for _ in 0..2 {
                p.window(false);
                for input in [Input::Step(1, 2), other(true), wheel.clone(), other(false)] {
                    assert!(!p.view.input(input).unwrap());
                }
                p.look(None);
            }
            p.window(false);
            assert!(!p.view.input(button(false)).unwrap());
            assert!(p.view.ordinary().is_empty() && p.drain().is_empty());
            assert_eq!(p.view.input(Input::Button { button: 0, down: true, modifiers: 8 }).unwrap(), tapped);
            assert_eq!(p.drain(), if tapped { vec![button(true)] } else { vec![] });
            // Only what went down through the arm is let go of, also when the connection ends.
            p.view.end();
            assert_eq!(p.view.ordinary(), if tapped { vec![button(false)] } else { vec![] });
        }
    }

    #[test]
    fn a_tap_in_front_lets_go_of_what_the_ordinary_host_pressed() {
        let mut p = Pair::for_screen(Kind::Front);
        p.agree();
        let ctrl = |down| Input::Physical { key: 224, down, modifiers: if down { 4 } else { 0 } };
        for input in [button(true), ctrl(true)] { assert!(!p.view.input(input).unwrap()); }
        p.window(true);
        assert!(p.drain().is_empty());
        p.view.tap();
        assert_eq!(p.drain(), [button(false), ctrl(false), ctrl(true)]);
    }

    #[test]
    fn starting_with_a_prompt_needs_a_tap_or_the_callers_word() {
        for yes in [false, true] {
            let mut p = Pair::for_screen(Kind::Front);
            p.agree();
            p.look(Some((Kind::Prompt, 1)));
            if yes { p.view.tap(); }
            p.look(None);
            p.window(true);
            if !yes {
                assert_eq!(p.view.control(), Control::Tap);
                assert!(!p.view.input(Input::Step(1, 1)).unwrap());
                p.view.tap();
            }
            assert_eq!(p.view.control(), Control::InControl("AB"));
            p.look(None);
            assert_eq!(p.view.control(), Control::Gone);
            p.window(false);
            assert_eq!(p.view.control(), Control::InControl("AB"));
            let other = crate::hand::Window { front: 7, served: 7 };
            let done = p.hand.window(other, "C", true, false, p.now);
            p.back(done);
            assert_eq!(p.view.control(), Control::InControl("C"));
            p.view.end();
            assert!(!p.view.desk.unwrap().control);
        }
    }

    #[test]
    fn a_change_releases_both_ways_and_only_repeats_modifiers() {
        let mut p = Pair::for_screen(Kind::Front);
        p.agree();
        p.view.tap();
        p.window(true);
        let enter = |down| Input::Physical { key: 40, down, modifiers: 0 };
        let ctrl = |down| Input::Physical { key: 224, down, modifiers: if down { 4 } else { 0 } };
        for input in [enter(true), ctrl(true), button(true)] { assert!(p.view.input(input).unwrap()); }
        assert_eq!(p.drain(), [enter(true), ctrl(true), button(true)]);
        p.window(false);
        assert!(p.view.ordinary().is_empty() && p.drain().is_empty());
        p.now += 3_000;
        p.window(false);
        assert_eq!(p.view.ordinary(), [button(false), ctrl(false), enter(false), ctrl(true)]);
        assert_eq!(p.drain(), [button(false)]);
        assert!(!p.view.input(Input::Step(1, 1)).unwrap());
        p.window(true);
        assert_eq!(p.view.ordinary(), [button(false), ctrl(false), enter(false)]);
        assert_eq!(p.drain(), [button(false), ctrl(false), enter(false), ctrl(true)]);
        for input in [button(false), enter(false)] { assert!(p.view.input(input).unwrap()); }
        assert_eq!(p.drain(), [button(false), enter(false)]);
        p.look(None);
        assert_eq!(p.view.ordinary(), [ctrl(false), ctrl(true)]);
        assert!(p.drain().is_empty());
        assert!(!p.view.input(ctrl(false)).unwrap());
        p.view.end();
        assert!(p.view.ordinary().is_empty());
    }

    #[test]
    fn over_sends_the_place_with_the_press_or_wheel_even_inside_eight_ms() {
        let mut p = Pair::for_screen(Kind::Over);
        p.agree();
        p.view.tap();
        let place = |x| Input::Place(x, x);
        let wheel = Input::Wheel { x: 2, y: 3, phase: 1, momentum: 0, modifiers: 0 };
        assert!(!p.view.input(place(1)).unwrap());
        p.window(false);
        assert!(!p.view.input(key(true)).unwrap());
        assert!(p.view.input(button(true)).unwrap());
        assert_eq!(p.drain(), [place(1), button(true)]);
        assert!(p.view.input(button(false)).unwrap());
        assert!(!p.view.input(place(2)).unwrap());
        assert!(p.view.input(wheel.clone()).unwrap());
        assert!(!p.view.input(place(3)).unwrap());
        assert!(p.view.input(button(true)).unwrap());
        assert_eq!(p.drain(), [button(false), place(2), wheel.clone(), place(3), button(true)]);
        assert!(!p.view.input(key(false)).unwrap());
        assert!(p.view.input(place(4)).unwrap());
        assert!(p.drain().is_empty());
        assert!(p.view.input(wheel.clone()).unwrap());
        assert_eq!(p.drain(), [place(4), wheel.clone()]);
        assert!(p.view.input(button(false)).unwrap());
        assert!(!p.view.input(Input::Step(1, 1)).unwrap());
        assert!(p.view.input(wheel.clone()).unwrap());
        assert_eq!(p.drain(), [button(false), wheel]);
    }

    #[test]
    fn an_over_drag_moves_through_the_arm_until_the_last_up() {
        let mut p = Pair::for_screen(Kind::Over);
        p.agree();
        p.view.tap();
        p.window(false);
        let step = Input::Step(2, 1);
        let other = |down| Input::Button { button: 2, down, modifiers: 0 };
        assert!(!p.view.input(step.clone()).unwrap());
        for input in [button(true), other(true), button(false), step.clone()] {
            assert!(p.view.input(input).unwrap());
        }
        assert_eq!(p.drain(), [button(true), other(true), button(false), step.clone()]);
        p.window(true);
        assert!(!p.view.input(key(true)).unwrap());
        assert!(p.view.input(Input::Place(4, 5)).unwrap());
        assert!(p.view.input(other(false)).unwrap());
        assert!(!p.view.input(step).unwrap());
        p.now += 8;
        assert_eq!(p.drain(), [Input::Place(4, 5), other(false)]);
        p.window(true);
        assert_eq!(p.view.ordinary(), [key(false)]);
        assert_eq!(p.drain(), [key(false)]);
    }

    #[test]
    fn no_move_crosses_a_press() {
        let mut p = Pair::for_screen(Kind::Front);
        p.agree();
        p.window(true);
        p.view.tap();
        let place = |x| Input::Place(x, x);
        for input in [place(0), place(1), button(true), place(2), place(3), key(true),
                      Input::Step(2, 3), Input::Step(-1, 2), key(false), button(false)] {
            assert!(p.view.input(input).unwrap());
        }
        assert_eq!(p.drain(), [place(1), button(true)]);
        p.now += 7;
        assert!(p.drain().is_empty());
        p.now += 1;
        assert_eq!(p.drain(), [place(3), key(true)]);
        p.now += 8;
        assert_eq!(p.drain(), [Input::Step(1, 5), key(false), button(false)]);
        let mut count = 0;
        for x in 0..1000 {
            p.now += 1;
            p.view.input(place(x)).unwrap();
            count += p.drain().len();
        }
        assert_eq!(count, 125);
    }

    #[test]
    fn what_has_really_gone_down_is_reported_each_second() {
        let mut p = Pair::for_screen(Kind::Front);
        p.agree();
        p.window(true);
        p.view.tap();
        p.view.input(key(true)).unwrap();
        p.drain();
        p.view.input(button(true)).unwrap();
        for _ in 0..20 {
            p.now += 1000;
            let record = p.view.tick(p.now).unwrap().unwrap();
            assert_eq!(p.arm(record), [Input::Held(Down { keys: vec![9], buttons: 0 })]);
            assert!(p.hand.tick(p.now).is_empty());
        }
        p.view.input(key(false)).unwrap();
        p.view.input(button(false)).unwrap();
        p.drain();
        p.now += 1000;
        assert!(p.view.tick(p.now).unwrap().is_none());
    }

    #[test]
    fn each_paired_request_accepts_only_its_own_screens() {
        let (mine, pc) = (Key::new(), Key::new());
        for (access, request, sign, allowed) in [
            (Access::Login, Ask::Here, false, vec![Kind::SignIn, Kind::Keyboard]),
            (Access::Windows, Ask::Paired, false, vec![Kind::Lock, Kind::SignIn]),
            (Access::Prompt { sign: false }, Ask::Here, false, vec![Kind::Prompt]),
            (Access::Prompt { sign: true }, Ask::Here, true, vec![Kind::Prompt]),
        ] {
            for kind in [Kind::Lock, Kind::SignIn, Kind::Prompt, Kind::Keyboard] {
                let (mut view, first) = View::new(&mine, &pc.public, 0, access).unwrap();
                let (_, answer, mut line, mark) = line::answer(&first, &pc, &[mine.public]).unwrap();
                let (record, ask) = view.hear(&answer, 0).unwrap();
                assert_eq!(Ask::read(&line.open(&record.unwrap()).unwrap()).unwrap(), request);
                if sign {
                    let said = person::connecting(&mark);
                    assert_eq!(ask, Some(Show::Agree(said.clone())));
                    let signed = Chip::new(1).sign(&said);
                    let record = view.agreed(signed.clone(), 1).unwrap();
                    assert_eq!(Ask::read(&line.open(&record).unwrap()), Ok(Ask::Agreed(signed)));
                } else {
                    assert_eq!(ask, None);
                }
                let mut pair = (view, line);
                assert_eq!(tell(&mut pair, Tell::Ready), Ok(Some(Show::Ready)));
                let layout = if kind == Kind::Keyboard { "de" } else { "" };
                let begin = Tell::Begin { screen: 1, kind, width: 640, height: 400, layout: layout.into() };
                assert_eq!(tell(&mut pair, begin).is_ok(), allowed.contains(&kind));
            }
        }
    }

    #[test]
    fn a_prompt_is_answered_after_half_a_second() {
        let mut p = Pair::new();
        p.agree();
        assert_eq!(p.shows, [Show::Ready]);
        p.look(Some((Kind::Prompt, 7)));
        assert_eq!(p.shows.pop(), Some(Show::Begin { kind: Kind::Prompt, width: 1280, height: 800, layout: String::new() }));
        let picture = p.paint();
        p.now += 10_000;
        // It came, but isn't on the screen yet: no time counts.
        assert_eq!(p.act(Act::Answer(true)), []);
        let record = p.view.shown(picture, p.now).unwrap().unwrap();
        p.pass(record);
        p.now += LOOK - 1;
        assert!(!p.view.ready(p.now) && p.act(Act::Answer(true)).is_empty());
        p.now += 1;
        assert!(matches!(p.act(Act::Answer(true))[..], [Ask::Answer(_, true)]));
        let click = |x, y| Act::Click { x, y, right: false, twice: false };
        assert_eq!((p.act(click(9, 9)).len(), p.act(click(1280, 9)).len(), p.act(click(9, 800)).len()), (1, 0, 0));
        // A second prompt takes nothing meant for the first.
        p.look(Some((Kind::Prompt, 8)));
        assert_eq!(p.act(Act::Answer(true)), []);
        let picture = p.paint();
        p.view.shown(picture, p.now).unwrap().unwrap();
        assert_eq!(p.act(Act::Answer(true)), []);
        p.look(None);
        assert_eq!((p.shows.pop(), p.act(Act::Answer(true))), (Some(Show::Gone), vec![]));
    }

    fn ready_page(kind: Kind) -> Pair {
        let mut p = Pair::for_screen(kind);
        if kind == Kind::Prompt { p.agree(); }
        p.look(Some((kind, 7)));
        let picture = p.paint();
        let record = p.view.shown(picture, p.now).unwrap().unwrap();
        p.pass(record);
        p.now += LOOK;
        p
    }

    fn click(right: bool, twice: bool) -> Act {
        Act::Click { x: 9, y: 9, right, twice }
    }

    #[test]
    fn a_double_click_on_a_prompt_goes_as_one() {
        for right in [false, true] {
            let mut p = ready_page(Kind::Prompt);
            assert!(matches!(p.act(click(right, true))[..], [Ask::Click { right: r, twice: false, .. }] if r == right));
        }
    }

    #[test]
    fn a_prompt_quietly_drops_either_button_for_half_a_second_but_takes_keys() {
        for right in [false, true] {
            let mut p = ready_page(Kind::Prompt);
            assert_eq!(p.act(click(right, false)).len(), 1);
            p.now += LOOK - 1;
            assert_eq!(p.view.act(click(right, true), p.now), Ok(None));
            assert_eq!(p.view.act(click(!right, false), p.now), Ok(None));
            for yes in [true, false] {
                assert!(matches!(p.act(Act::Answer(yes))[..], [Ask::Answer(_, y)] if y == yes));
            }
            p.now += 1;
            assert_eq!(p.act(click(!right, false)).len(), 1);
        }
    }

    #[test]
    fn only_the_late_click_is_reported_and_a_new_prompt_waits_its_own_half_second() {
        let mut p = ready_page(Kind::Prompt);
        p.hand.unsent(vec![Rect(0, 0, 20, 20)]);
        p.shows.clear();
        assert_eq!(p.act(click(false, false)), []);
        assert_eq!(p.act(click(false, true)), []);
        assert_eq!(p.shows, [Show::Nothing(Why::Late)]);

        p.look(Some((Kind::Prompt, 8)));
        let picture = p.paint();
        p.now += LOOK;
        let record = p.view.shown(picture, p.now).unwrap().unwrap();
        p.pass(record);
        p.now += LOOK - 1;
        assert_eq!(p.view.act(click(false, false), p.now), Ok(None));
        p.now += 1;
        assert_eq!(p.act(click(false, false)).len(), 1);
    }

    #[test]
    fn lock_and_sign_in_keep_double_and_repeated_clicks() {
        for kind in [Kind::Lock, Kind::SignIn] {
            let mut p = ready_page(kind);
            for right in [false, true] {
                assert!(matches!(p.act(click(right, true))[..], [Ask::Click { right: r, twice: true, .. }] if r == right));
            }
        }
    }

    #[test]
    fn a_password_goes_to_the_sign_in_screen_whole_and_yes_does_not() {
        let mut p = ready_page(Kind::SignIn);
        assert_eq!(p.act(Act::Answer(true)), []);
        let word = Text("not a real one".into());
        assert!(matches!(&p.act(Act::Type(word.clone(), true))[..], [Ask::Type(_, said, true)] if *said == word));
    }

    #[test]
    fn it_keeps_its_place_and_ends_at_nonsense() {
        let mut p = Pair::new();
        p.agree();
        assert_eq!(p.view.tick(p.now + ALIVE - 1).unwrap(), None);
        for _ in 0..20 {
            p.now += ALIVE;
            let record = p.view.tick(p.now).unwrap().unwrap();
            assert_eq!(p.pass(record), []);
            assert_eq!(p.hand.look(None, SIZE, false, p.now), []);
        }
        assert!(p.view.hear(&[1; 40], p.now).is_err());
        assert!(p.view.hear(&[], p.now).is_err() && p.view.act(Act::Answer(true), p.now).unwrap().is_none());
        // The PC goes away without a word, and nothing is answered any more.
        let mut p = Pair::for_screen(Kind::SignIn);
        p.look(Some((Kind::SignIn, 7)));
        let picture = p.paint();
        p.view.shown(picture, p.now).unwrap();
        p.now += SILENT - 1;
        assert!(p.view.tick(p.now).unwrap().is_some() && p.view.ready(p.now));
        assert!(p.view.tick(p.now + 1).is_err() && !p.view.ready(p.now + 1));
        // Something before the person agreed: also over.
        let mut p = Pair::new();
        assert!(p.view.hear(&[1; 40], p.now).is_err() && p.view.agreed(vec![1], p.now).is_err());
    }
    /// With the PC's end of the line, to say anything at all.
    pub fn seated() -> (View, Line) {
        let (mine, pc, chip) = (Key::new(), Key::new(), Chip::new(3));
        let (mut view, first) = View::prompt(&mine, &pc.public, 0, true).unwrap();
        let (_, answer, mut line, _) = line::answer(&first, &pc, &[mine.public]).unwrap();
        let Ok((_, Some(Show::Agree(said)))) = view.hear(&answer, 0) else { panic!() };
        view.agreed(chip.sign(&said), 0).unwrap();
        let ready = line.seal(&Tell::Ready.write().unwrap()).unwrap();
        assert_eq!(view.hear(&ready, 0), Ok((None, Some(Show::Ready))));
        (view, line)
    }
    fn tell((view, line): &mut (View, Line), tell: Tell) -> Result<Option<Show>> {
        let sealed = line.seal(&tell.write().unwrap()).unwrap();
        view.hear(&sealed, 0).map(|(_, show)| show)
    }
    fn begin(screen: Screen) -> Tell {
        Tell::Begin { screen, kind: Kind::Prompt, width: 640, height: 400, layout: String::new() }
    }
    fn part(screen: Screen, picture: Picture, (x, y, w, h): (u16, u16, u16, u16), last: bool) -> Tell {
        Tell::Part { screen, picture, x, y, last, jpeg: jpeg(w, h) }
    }

    #[test]
    fn a_picture_is_as_large_as_it_was_announced() {
        let (whole, left) = ((0, 0, 640, 400), (0, 0, 320, 400));
        for bad in [(0, 0, 641, 400), (0, 0, 640, 401), (1, 0, 640, 400), (639, 399, 1, 2), (0, 0, u16::MAX, u16::MAX)] {
            let mut v = seated();
            tell(&mut v, begin(1)).unwrap();
            assert_eq!(tell(&mut v, part(1, 1, bad, true)), Err(Bad), "{bad:?}");
        }
        // In parts it is fine, but not more than there is room for.
        let mut v = seated();
        tell(&mut v, begin(1)).unwrap();
        assert!(tell(&mut v, part(1, 1, left, false)).is_ok() && tell(&mut v, part(1, 1, (320, 0, 320, 400), false)).is_ok());
        assert_eq!(tell(&mut v, part(1, 1, (0, 0, 1, 1), true)), Err(Bad));
        // Not a picture, and not of this screen.
        for bad in [Tell::Part { screen: 1, picture: 1, x: 0, y: 0, last: true, jpeg: vec![1] }, part(2, 1, whole, true)] {
            let mut v = seated();
            tell(&mut v, begin(1)).unwrap();
            assert_eq!(tell(&mut v, bad), Err(Bad));
        }
    }

    #[test]
    fn one_picture_at_a_time_and_no_number_twice() {
        let whole = (0, 0, 640, 400);
        let shown = |numbers: &[(Screen, Picture)], next: (Screen, Picture)| {
            let (mut v, mut up) = (seated(), 0);
            for &(screen, picture) in numbers {
                if up != screen {
                    tell(&mut v, begin(screen)).unwrap();
                    up = screen;
                }
                tell(&mut v, part(screen, picture, whole, true)).unwrap();
                v.0.shown(picture, 0).unwrap().unwrap();
            }
            if up != next.0 {
                tell(&mut v, begin(next.0)).unwrap();
            }
            tell(&mut v, part(next.0, next.1, whole, true)).is_ok()
        };
        assert!(shown(&[(1, 1), (1, 2)], (1, 3)) && shown(&[(1, 1)], (3, 2)));
        assert!(!shown(&[(1, 5)], (1, 5)) && !shown(&[(1, 5)], (1, 4)) && !shown(&[(1, 5)], (3, 5)));
        // The next before the last is on the screen. A new screen doesn't wait.
        let mut v = seated();
        tell(&mut v, begin(1)).unwrap();
        tell(&mut v, part(1, 1, whole, true)).unwrap();
        tell(&mut v, begin(2)).unwrap();
        tell(&mut v, part(2, 2, whole, true)).unwrap();
        assert_eq!(v.0.shown(1, 0), Ok(None));
        assert_eq!(tell(&mut v, part(2, 3, whole, true)), Err(Bad));
        // Two pictures mixed.
        let mut v = seated();
        tell(&mut v, begin(1)).unwrap();
        tell(&mut v, part(1, 1, (0, 0, 9, 9), false)).unwrap();
        assert_eq!(tell(&mut v, part(1, 2, (9, 9, 9, 9), true)), Err(Bad));
    }

    #[test]
    fn a_silent_pc_is_not_waited_for() {
        let (mine, pc, chip) = (Key::new(), Key::new(), Chip::new(3));
        let (mut view, _) = View::prompt(&mine, &pc.public, 50, true).unwrap();
        assert!(view.tick(49 + ANSWER).is_ok() && view.tick(50 + ANSWER).is_err());
        let (mut view, first) = View::prompt(&mine, &pc.public, 50, true).unwrap();
        let (_, answer, ..) = line::answer(&first, &pc, &[mine.public]).unwrap();
        let Ok((_, Some(Show::Agree(said)))) = view.hear(&answer, 60) else { panic!() };
        // The person may take longer.
        assert_eq!(view.tick(60 + 3 * ANSWER), Ok(None));
        view.agreed(chip.sign(&said), 90_000).unwrap();
        assert!(view.tick(89_999 + ANSWER).is_ok() && view.tick(90_000 + ANSWER).is_err());
    }

    #[test]
    fn a_fast_wheel_turns_at_most_ten() {
        let mut p = Pair::new();
        p.agree();
        p.look(Some((Kind::Prompt, 7)));
        let picture = p.paint();
        let record = p.view.shown(picture, p.now).unwrap().unwrap();
        p.pass(record);
        p.now += LOOK;
        for (steps, sent) in [(3, Some(3)), (11, Some(10)), (i8::MIN, Some(-10)), (0, None)] {
            let got = p.act(Act::Turn { x: 9, y: 9, steps });
            assert_eq!(got.first().map(|ask| matches!(ask, Ask::Turn { steps, .. } if Some(*steps) == sent)), sent.map(|_| true));
        }
    }
}
