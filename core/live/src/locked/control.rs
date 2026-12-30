//! The ordinary session owns Live. The second connection never calls it:
//! releases wait here for the next session step or input, whichever is first.
use super::*;
use crate::{Action, Live};
use laminar_locked::Result as Checked;

#[derive(Default)]
pub(super) struct Desk {
    enabled: bool,
    tapped: bool,
    prompt: bool,
    front: bool,
    /// After an answer: how long to wait for a window, and whether it was a Yes.
    until: Option<(u64, bool)>,
    /// Its session is over. Only the prompt that was up can still be answered.
    left: bool,
    high: Option<(u16, u8)>,
    before: Vec<Action>,
}
impl Desk {
    pub(super) fn start(&mut self, enabled: bool, mut view: View) -> View {
        self.enabled = enabled;
        if enabled {
            for a in std::mem::take(&mut self.before) {
                // Nothing is up yet. Remember what went by the ordinary host.
                let _ = self.input(&mut view, a, &[]);
            }
            if self.tapped { view.tap(); }
        }
        view
    }
    pub(super) fn act(&mut self, view: &mut View, act: Act, now: u64) -> Checked<Option<Vec<u8>>> {
        let answer = match act {
            Act::Answer(false) => { self.until = None; None }
            Act::Answer(true) => Some(true),
            // A click in the picture might be No. The window still needs a
            // tap, but no new connection or key.
            Act::Click { .. } => Some(false),
            _ => None,
        };
        let record = view.act(act, now)?;
        if record.is_some() && !self.left && let Some(yes) = answer {
            self.until = Some((now + 60_000, yes));
        }
        Ok(record)
    }
    pub(super) fn heard(&mut self, view: &mut View, show: Option<Show>, now: u64) -> Option<Show> {
        if !self.enabled { return show; }
        match &show {
            Some(Show::Begin { kind, .. }) => {
                self.high = None;
                self.front = *kind == Kind::Front;
                let prompt = std::mem::replace(&mut self.prompt, *kind == Kind::Prompt);
                if kind.window() {
                    if *kind == Kind::Front && self.until.is_some_and(|(end, yes)| yes && now <= end) {
                        self.tapped = true;
                        view.tap();
                    }
                    // A window has no picture. Close a preceding prompt even
                    // when the service went straight from Prompt to Front.
                    return prompt.then_some(Show::Gone);
                }
                self.until = None;
            }
            Some(Show::Gone) => {
                self.high = None;
                self.front = false;
                if !std::mem::take(&mut self.prompt) { return None; }
            }
            Some(Show::Nothing(_)) if self.prompt => self.until = None,
            _ => {}
        }
        show
    }
    pub(super) fn finished(&self, now: u64, gone: bool) -> bool {
        self.enabled && !self.tapped && !self.prompt && (self.left || self.until.map_or(gone, |(end, _)| now > end))
    }
    /// Without its session nothing here reaches a window. Whether a prompt keeps it open.
    pub(super) fn leave(&mut self) -> bool {
        (self.tapped, self.until, self.left) = (false, None, true);
        self.prompt
    }

    fn input(&mut self, view: &mut View, a: Action, held: &[Action]) -> Checked<bool> {
        let (x, y, key, modifiers) = (a.x as i16, a.y as i16, a.key as u8, a.modifiers as u8);
        let input = match a.kind {
            // A zero step is the ordinary host's drag heartbeat. View::tick
            // reports the buttons held through the arm independently.
            1 if (x, y) != (0, 0) => Input::Step(x, y),
            8 => Input::Place(a.x as u16, a.y as u16),
            2 | 5 | 6 | 7 => {
                let button = if a.kind == 5 { 1 } else { key };
                let button = |down| Input::Button { button, down, modifiers };
                let taken = view.input(button(a.kind != 7))?;
                if matches!(a.kind, 2 | 5) { view.input(button(false))?; }
                return Ok(taken);
            }
            3 => Input::Wheel { x, y, phase: a.phase as u8, momentum: a.momentum as u8, modifiers },
            4 => {
                let high = self.high.take();
                match a.key {
                    0xd800..=0xdfff => {
                        // Both original UTF-16 units pass through on the ordinary
                        // path. Never join units from two different windows.
                        if self.prompt { return Ok(true); }
                        if !self.front || !matches!(view.control(), Control::InControl(_)) { return Ok(false); }
                        if a.key < 0xdc00 {
                            self.high = Some((a.key, modifiers));
                            return Ok(true);
                        }
                        let Some((first, mods)) = high else { return Ok(true) };
                        let text = String::from_utf16(&[first, a.key]).map_err(|_| Bad)?;
                        Input::Text(Text(text), modifiers | mods)
                    }
                    unit => {
                        let ch = char::from_u32(unit.into()).ok_or(Bad)?;
                        if ch.is_control() {
                            let Some(usage) = laminar_locked::keys::usage(unit, &mut 0) else { return Ok(false) };
                            let mut keys = crate::input::Holds::default();
                            // A typed Shift+Enter must leave either physical Shift down.
                            for key in held.iter().filter(|a| a.kind == 11) { keys.put(key.key, true); }
                            let mut taken = false;
                            for down in [true, false] {
                                for press in keys.lend(usage, down, a.modifiers) {
                                    if press.kind == 12 && held.iter().any(|a| a.kind == 11 && a.key == press.key) {
                                        continue;
                                    }
                                    taken |= self.input(view, press, &[])?;
                                }
                            }
                            return Ok(taken);
                        }
                        Input::Text(Text(ch.into()), modifiers)
                    }
                }
            }
            9 => Input::Key { key, modifiers },
            11 | 12 if crate::input::windows_scan(a.key) != 0 =>
                Input::Physical { key, down: a.kind == 11, modifiers },
            _ => return Ok(false),
        };
        view.input(input)
    }
}

// The viewer can already be holding keys when it opens the second connection.
// Desktop and touch viewers supply their own physical actions, too.
fn remember(held: &mut Vec<Action>, a: Action) {
    match a.kind {
        1 if (a.x, a.y) != (0, 0) => held.retain(|old| old.kind != 8),
        8 => {
            held.retain(|old| old.kind != 8);
            held.push(a);
        }
        6 | 7 | 11 | 12 => {
            let down = if a.kind <= 7 { 6 } else { 11 };
            held.retain(|old| old.kind != down || old.key != a.key);
            if a.kind == down { held.push(a); }
        }
        _ => {}
    }
}

impl Live {
    pub(crate) fn route(&mut self, action: Option<Action>) -> Result<bool> {
        let action = action.filter(|a| a.valid());
        if let Some(a) = action && self.remote_windows {
            remember(&mut self.timing.desktop_input, a);
        }
        let Some(link) = &self.locked else { return Ok(false) };
        let mut talk = link.talk();
        let mut taken = false;
        if let Some(a) = action {
            let Talk { view, desk, .. } = &mut *talk;
            if let Some(view) = view {
                match desk.input(view, a, &self.timing.desktop_input) {
                    Ok(sent) => taken = sent,
                    Err(_) => {
                        // Never repeat a partly queued press on the other path.
                        talk.end();
                        taken = true;
                    }
                }
                if taken { link.wake.notify_one(); }
            } else {
                remember(&mut desk.before, a);
            }
        }
        let mut ordinary = std::mem::take(&mut talk.ordinary);
        if let Some(view) = &mut talk.view { ordinary.extend(view.ordinary()); }
        drop(talk);
        for input in ordinary {
            let (kind, key, modifiers) = match input {
                Input::Physical { key, down, modifiers } => (if down { 11 } else { 12 }, key, modifiers),
                Input::Button { button, down, modifiers } => (if down { 6 } else { 7 }, button, modifiers),
                _ => unreachable!("only releases and modifiers"),
            };
            self.send_input(Action { kind, key: key.into(), modifiers: modifiers.into(), ..Default::default() })?;
        }
        Ok(taken)
    }
}

/// Windows service 6 or later in this saved pairing, even without access.
/// Take control needs both this hint and a 1 from live_locked_prompt.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_locked_desk(saved: *const u8, length: usize) -> bool {
    !saved.is_null() && length <= crate::pair::MOST && desk(unsafe { std::slice::from_raw_parts(saved, length) })
}

/// Session thread. Attach the prompt connection for this session, even
/// before open. Null detaches it: an open prompt can still be answered, and
/// then it ends. Without one it ends at once. Never attach it again.
/// 1 on success, -1 on stream error.
#[unsafe(no_mangle)]
pub extern "C" fn live_locked_control(live: &mut Live, link: Option<&Locked>) -> i32 {
    crate::ffi::status(|| {
        if let Some(old) = &live.locked {
            if link.is_some_and(|new| Arc::ptr_eq(&old.talk, &new.talk)) { return Ok(1); }
            old.leave();
            let sent = live.route(None);
            live.locked = None;
            sent?;
        }
        if let Some(link) = link {
            let mut talk = link.talk();
            let Talk { view, desk, .. } = &mut *talk;
            if let Some(view) = view {
                if !desk.prompt && !matches!(view.control(), Control::InControl(_)) {
                    for &a in &live.timing.desktop_input { let _ = desk.input(view, a, &[]); }
                }
            } else {
                desk.before.clone_from(&live.timing.desktop_input);
            }
            live.locked = Some(link.clone());
        }
        Ok(1)
    })
}

/// The person chose Take control. May precede live_locked_open.
#[unsafe(no_mangle)]
pub extern "C" fn live_locked_tap(link: &Locked) {
    let mut talk = link.talk();
    talk.desk.tapped = true;
    if let Some(view) = &mut talk.view { view.tap(); }
    link.wake.notify_one();
}

impl Locked {
    /// None, a window waiting for a tap, or the program under control.
    pub fn window(&self) -> Option<Option<String>> {
        match self.talk().view.as_ref()?.control() {
            Control::Gone => None,
            Control::Tap => Some(None),
            Control::InControl(name) => Some(Some(name.into())),
        }
    }
}

/// Poll alongside the picture. 0 nothing, 1 offer Take control, 2 in
/// control with the NUL-terminated UTF-8 program name (121 bytes suffice).
/// -1 if the name does not fit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn live_locked_window(link: &Locked, out: *mut c_char, room: usize) -> i32 {
    if !out.is_null() && room > 0 { unsafe { *out = 0 }; }
    match link.window() {
        None => 0,
        Some(None) => 1,
        Some(Some(name)) => {
            if out.is_null() || name.len() >= room { return -1; }
            unsafe { crate::ffi::write_text(&name, out, room) };
            2
        }
    }
}
