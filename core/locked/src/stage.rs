//! Which screen and which picture an input was meant for.
//!
//! The person clicks on what they see, and that is already a little old. If
//! something else is there by now, the input does nothing: an Enter for one
//! prompt never answers the next.
use crate::say::{Ask, Kind, Picture, Screen, Spot};
use std::collections::VecDeque;

/// A changed part of a picture: left, top, width, height.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect(pub u16, pub u16, pub u16, pub u16);
/// How far around a click nothing may have changed.
const NEAR: u32 = 4;
/// Changes that are remembered. A click on something older does nothing.
const KEPT: usize = 64;

/// What is there now. A new screen begins at every switch to the protected
/// desktop, and also without one when another program is asking: `asker` is what
/// tells them apart (the process that shows the prompt).
#[derive(Default)]
pub struct Stage {
    screen: Screen,
    now: Option<(Kind, u64)>,
    picture: Picture,
    drawn: Picture,
    /// The last picture before this screen began.
    before: Picture,
    changes: VecDeque<(Picture, Rect)>,
    /// The same, but not in any picture yet.
    unsent: Vec<Rect>,
}
impl Stage {
    /// Looks again. Gives the new screen's number if one has begun. Every
    /// `switched` counts, also when the same thing is back.
    pub fn look(&mut self, there: Option<(Kind, u64)>, switched: bool) -> Option<Screen> {
        if there == self.now && !switched {
            return None;
        }
        self.now = there;
        self.screen = self.screen.checked_add(1).expect("a few a minute");
        self.changes.clear();
        self.unsent.clear();
        self.drawn = self.picture;
        self.before = self.picture;
        there.map(|_| self.screen)
    }
    pub fn unsent(&mut self, parts: Vec<Rect>) {
        self.unsent = parts;
    }
    /// Another picture is about to go out, with these parts changed.
    pub fn paint(&mut self, parts: &[Rect]) -> (Screen, Picture) {
        self.picture = self.picture.checked_add(1).expect("30 a second");
        self.unsent.clear();
        self.changes.extend(parts.iter().map(|&r| (self.picture, r)));
        while self.changes.len() > KEPT {
            self.changes.pop_front();
        }
        (self.screen, self.picture)
    }
    pub fn shows(&self) -> bool {
        self.now.is_some()
    }
    pub fn window(&self) -> Option<Screen> {
        self.now.filter(|(kind, _)| kind.window()).map(|_| self.screen)
    }
    /// The screen the next picture is of, once the last one is drawn.
    pub fn wants(&self) -> Option<Screen> {
        (self.shows() && self.window().is_none() && self.caught_up()).then_some(self.screen)
    }
    /// The viewer has shown everything that went out.
    fn caught_up(&self) -> bool {
        self.drawn == self.picture
    }
    /// May this still be done? Also keeps what the viewer has drawn.
    pub fn takes(&mut self, ask: &Ask) -> bool {
        // Nobody can mean a screen of which they have seen no picture.
        let seen = self.window().is_none() && self.drawn > self.before;
        let here = |screen: &Screen| self.now.is_some() && *screen == self.screen && seen;
        match ask {
            Ask::Paired | Ask::Here | Ask::Still | Ask::Agreed(_) => false,
            Ask::Drawn(picture) => {
                if (self.drawn..=self.picture).contains(picture) {
                    self.drawn = *picture;
                }
                false
            }
            Ask::Press(screen, _) | Ask::Type(screen, ..) => here(screen),
            Ask::Answer(screen, _) => here(screen) && matches!(self.now, Some((Kind::Prompt, _))),
            Ask::Click { screen, at, .. } | Ask::Turn { screen, at, .. } => here(screen) && self.same(at),
        }
    }
    /// Has nothing changed around there since that picture?
    fn same(&self, at: &Spot) -> bool {
        // Older than what is remembered: nobody can say.
        let known = self.changes.len() < KEPT || self.changes.front().is_some_and(|(p, _)| *p <= at.picture);
        let near = |r: &Rect| {
            let within = |v: u16, from: u16, size: u16| {
                let (v, from) = (v as u32, from as u32);
                v + NEAR >= from && v < from + size as u32 + NEAR
            };
            within(at.x, r.0, r.2) && within(at.y, r.1, r.3)
        };
        at.picture <= self.picture && known && !self.unsent.iter().any(near) && !self.changes.iter().any(|(p, r)| *p > at.picture && near(r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::say::{Key, Text};

    const PROMPT: Option<(Kind, u64)> = Some((Kind::Prompt, 100));
    /// A new screen, and the viewer has seen it.
    fn seen(stage: &mut Stage, there: Option<(Kind, u64)>, switched: bool) -> Screen {
        let screen = stage.look(there, switched).unwrap();
        let (_, picture) = stage.paint(&[]);
        stage.takes(&Ask::Drawn(picture));
        screen
    }
    fn click(screen: Screen, picture: Picture, x: u16, y: u16) -> Ask {
        Ask::Click { screen, at: Spot { picture, x, y }, right: false, twice: false }
    }

    #[test]
    fn an_answer_is_for_one_prompt() {
        let mut stage = Stage::default();
        let first = seen(&mut stage, PROMPT, true);
        assert_eq!(stage.look(PROMPT, false), None);
        assert!(stage.takes(&Ask::Answer(first, true)));
        // Another program asks, and the desktop never switched.
        let second = seen(&mut stage, Some((Kind::Prompt, 101)), false);
        for late in [Ask::Answer(first, true), Ask::Press(first, Key::Enter), Ask::Type(first, Text("pw".into()), true)] {
            assert!(!stage.takes(&late));
        }
        assert!(stage.takes(&Ask::Answer(second, true)));
        // The same program again, after a switch.
        let third = seen(&mut stage, Some((Kind::Prompt, 101)), true);
        assert!(!stage.takes(&Ask::Answer(second, true)) && stage.takes(&Ask::Answer(third, false)));
        // The ordinary desktop: nothing at all, whatever number it says.
        assert_eq!(stage.look(None, true), None);
        assert!((0..10).all(|n| !stage.takes(&Ask::Press(n, Key::Enter))));
    }

    #[test]
    fn yes_and_no_are_for_prompts_only() {
        let mut stage = Stage::default();
        let lock = seen(&mut stage, Some((Kind::Lock, 1)), true);
        assert!(!stage.takes(&Ask::Answer(lock, true)));
        assert!(stage.takes(&Ask::Type(lock, Text("pw".into()), true)));
    }

    #[test]
    fn a_click_is_for_what_was_there() {
        let mut stage = Stage::default();
        let screen = stage.look(PROMPT, true).unwrap();
        let (_, first) = stage.paint(&[Rect(0, 0, 1000, 800)]);
        stage.takes(&Ask::Drawn(first));
        assert!(stage.takes(&click(screen, first, 500, 500)));
        let (_, second) = stage.paint(&[Rect(400, 400, 200, 200)]);
        assert!(!stage.takes(&click(screen, first, 500, 500)));
        assert!(!stage.takes(&click(screen, first, 396, 500)) && stage.takes(&click(screen, first, 395, 500)));
        assert!(!stage.takes(&click(screen, first, 603, 500)) && stage.takes(&click(screen, first, 604, 500)));
        assert!(stage.takes(&click(screen, second, 500, 500)));
        // A picture that never was.
        assert!(!stage.takes(&click(screen, second + 1, 500, 500)));
        // So much changed since that nobody remembers all of it.
        for _ in 0..KEPT {
            stage.paint(&[Rect(0, 0, 1, 1)]);
        }
        assert!(!stage.takes(&click(screen, second, 500, 500)));
    }

    #[test]
    fn nothing_for_a_screen_nobody_has_seen() {
        let mut stage = Stage::default();
        seen(&mut stage, PROMPT, true);
        let (_, old) = stage.paint(&[]);
        let next = stage.look(Some((Kind::Prompt, 101)), true).unwrap();
        let asks = [
            Ask::Answer(next, true),
            Ask::Press(next, Key::Enter),
            Ask::Type(next, Text("pw".into()), true),
            click(next, old, 5, 5),
        ];
        let none = |stage: &mut Stage| asks.iter().all(|ask| !stage.takes(ask));
        assert!(none(&mut stage));
        // Not after the last picture of the screen before, and not while the
        // first of this one is on its way.
        stage.takes(&Ask::Drawn(old));
        assert!(none(&mut stage));
        let (_, first) = stage.paint(&[]);
        stage.takes(&Ask::Drawn(old));
        assert!(none(&mut stage));
        stage.takes(&Ask::Drawn(first));
        assert!(asks.iter().all(|ask| stage.takes(ask)));
    }

    #[test]
    fn one_picture_at_a_time() {
        let mut stage = Stage::default();
        stage.look(PROMPT, true);
        assert!(stage.caught_up());
        let (_, picture) = stage.paint(&[]);
        assert!(!stage.caught_up());
        stage.takes(&Ask::Drawn(picture + 1));
        assert!(!stage.caught_up());
        stage.takes(&Ask::Drawn(picture));
        assert!(stage.caught_up());
        // Going back isn't possible, and a new screen starts afresh.
        stage.takes(&Ask::Drawn(0));
        assert!(stage.caught_up());
        stage.paint(&[]);
        stage.look(PROMPT, true);
        assert!(stage.caught_up());
    }
}
