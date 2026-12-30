//! What the arm must let go of, even if it has to wait for the desktop to come back.
use crate::say::{Down, Input};

impl Down {
    pub fn empty(&self) -> bool {
        self.buttons == 0 && self.keys.is_empty()
    }
    pub(crate) fn note(&mut self, input: &Input) {
        match *input {
            Input::Button { button, down, .. } => {
                if down { self.buttons |= 1 << button; } else { self.buttons &= !(1 << button); }
            }
            Input::Physical { key, down, .. } => {
                if !down { self.keys.retain(|&k| k != key); }
                else if !self.keys.contains(&key) { self.keys.push(key); }
            }
            Input::Held(ref still) => {
                self.buttons &= still.buttons;
                self.keys.retain(|k| still.keys.contains(k));
            }
            _ => {}
        }
    }
    /// Release everything, but press only modifiers again.
    pub(crate) fn presses(&self, down: bool) -> Vec<Input> {
        let mut all = vec![];
        let mut modifiers = 0;
        for &key in &self.keys {
            let bit = match key {
                227 | 231 => 1,
                226 | 230 => 2,
                224 | 228 => 4,
                225 | 229 => 8,
                _ => 0,
            };
            if down && bit == 0 { continue; }
            let before = modifiers;
            modifiers |= bit;
            all.push(Input::Physical { key, down, modifiers: if down { modifiers } else { before } });
        }
        if down { return all; }
        for button in 0..5 {
            if self.buttons & (1 << button) != 0 {
                all.push(Input::Button { button, down, modifiers: 0 });
            }
        }
        all.reverse();
        all
    }
}

#[derive(Default)]
pub struct Held {
    down: Down,
    last: u64,
}
impl Held {
    fn silent(&self, now: u64) -> bool {
        now.saturating_sub(self.last) >= 3_000
    }
    pub fn keys_down(&self) -> bool { !self.down.keys.is_empty() }
    /// The window in front may change under these: a drag, and Alt or the
    /// Windows key, which keep a switcher open until they go up.
    pub fn keeps(&self, now: u64) -> bool {
        (self.down.buttons != 0 || self.down.keys.iter().any(|k| matches!(k, 226 | 227 | 230 | 231))) && !self.silent(now)
    }
    pub fn dragging(&self, now: u64) -> bool {
        self.down.buttons != 0 && !self.silent(now)
    }
    /// The hand follows the same presses as the arm, but sends no releases itself.
    pub(crate) fn note(&mut self, input: &Input, now: u64) {
        if self.silent(now) { self.down = Down::default(); }
        self.last = now;
        self.down.note(input);
    }
    /// A checked word from the hand. Even an up whose down came the other way counts.
    pub fn take(&mut self, input: Input, now: u64) -> Vec<Input> {
        let mut out = self.tick(now);
        if let Input::Held(still) = &input {
            // A report can lift a missed release, never start a new press.
            let mut gone = self.down.clone();
            gone.buttons &= !still.buttons;
            gone.keys.retain(|k| !still.keys.contains(k));
            self.note(&input, now);
            out.extend(gone.presses(false));
        } else {
            self.note(&input, now);
            out.push(input);
        }
        out
    }
    pub fn tick(&mut self, now: u64) -> Vec<Input> {
        if self.silent(now) { self.end() } else { vec![] }
    }
    /// At each change of number, Gone and disconnect. Keep unsent releases for retry.
    pub fn end(&mut self) -> Vec<Input> {
        std::mem::take(&mut self.down).presses(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(down: bool) -> Input {
        Input::Physical { key: 5, down, modifiers: 0 }
    }
    fn button(down: bool) -> Input {
        Input::Button { button: 4, down, modifiers: 0 }
    }
    #[test]
    fn only_the_eight_modifiers_go_down_again() {
        let held = Down { buttons: 31, keys: vec![4, 40, 224, 225, 226, 227, 228, 229, 230, 231] };
        let mut again = Down::default();
        for input in held.presses(true) { again.note(&input); }
        assert_eq!(again, Down { buttons: 0, keys: (224..=231).collect() });
        let mut left = held.clone();
        for input in held.presses(false) { left.note(&input); }
        assert!(left.empty());
    }
    #[test]
    fn a_late_report_cannot_revive_a_drag() {
        let mut held = Held::default();
        held.note(&button(true), 0);
        assert!(held.dragging(2_999));
        assert!(!held.dragging(3_000));
        held.note(&Input::Held(Down { buttons: 16, keys: vec![] }), 3_000);
        assert!(!held.dragging(3_001));
    }
    #[test]
    fn any_up_and_only_one_release_for_a_repeat() {
        let mut held = Held::default();
        for input in [key(false), button(false), key(true), key(true), button(true)] {
            assert_eq!(held.take(input.clone(), 0), [input]);
        }
        assert_eq!(held.end(), [button(false), key(false)]);
        assert!(held.end().is_empty());
    }
    #[test]
    fn a_report_can_only_let_go() {
        let mut held = Held::default();
        held.take(key(true), 0);
        held.take(button(true), 1);
        let report = Input::Held(Down { buttons: 1, keys: vec![5, 6] });
        assert_eq!(held.take(report.clone(), 2_999), [button(false)]);
        assert!(held.tick(5_998).is_empty());
        assert_eq!(held.tick(5_999), [key(false)]);
        assert!(held.take(report.clone(), 6_000).is_empty());
        held.take(key(true), 6_001);
        assert_eq!(held.take(report, 9_001), [key(false)]);
        assert!(held.end().is_empty());
    }
}
