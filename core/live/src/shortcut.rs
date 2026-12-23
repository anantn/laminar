//! Shortcuts: buttons of the person's own on the bar that press keys
//! together on the computer (Command Space to start a voice app). What one
//! is and how the bar is arranged, for the SDL viewer on Windows, Linux and
//! the Deck; the Apple and Android viewers, and the web client
//! (shortcuts.js), keep the same fields in their own languages. Each viewer
//! remembers its own bar. The keys go through `Viewer::combo`.
use serde::{Deserialize, Serialize};

/// One shortcut: its name, its keys as USB usages with the modifiers first,
/// and one icon from [ICONS].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    pub id: String,
    pub name: String,
    pub keys: Vec<u16>,
    #[serde(default = "command")]
    pub icon: String,
}
fn command() -> String {
    "command".into()
}

/// The icons a shortcut can show, as icons.json "shortcuts" lists them; each
/// is drawn as the shared icon "sc.NAME". "key" is a key cap with the
/// shortcut's last key written in it.
pub const ICONS: [&str; 16] = [
    "command", "search", "sparkle", "voice", "terminal", "play", "camera", "lock", "grid", "window", "moon", "bolt",
    "star", "undo", "copy", "key",
];

/// Modifiers in their usual order, with how a Mac and a PC write them.
// Looked up with `said` in `spell`.
pub const MODIFIERS: [(u16, &str, &str); 4] = [(224, "⌃", crate::listed!("Ctrl")), (226, "⌥", crate::listed!("Alt")), (225, "⇧", crate::listed!("Shift")), (227, "⌘", crate::listed!("Win"))];

pub fn is_modifier(u: u16) -> bool {
    (224..=231).contains(&u)
}

/// A key a shortcut can end in, by name.
pub fn key_name(u: u16) -> String {
    match u {
        44 => crate::tr!("Space").into(),
        40 => crate::tr!("Return").into(),
        41 => crate::tr!("Esc").into(),
        43 => crate::tr!("Tab").into(),
        42 => crate::tr!("Delete").into(),
        4..=29 => char::from(b'A' + (u - 4) as u8).to_string(),
        30..=38 => char::from(b'1' + (u - 30) as u8).to_string(),
        39 => "0".into(),
        58..=69 => format!("F{}", u - 57),
        80 => "←".into(),
        79 => "→".into(),
        82 => "↑".into(),
        81 => "↓".into(),
        _ => "?".into(),
    }
}

/// The keys a shortcut can end in, in the order a picker shows them.
pub fn keys() -> Vec<u16> {
    let mut k = vec![44, 40, 41, 43, 42];
    k.extend(4..=29);
    k.extend(30..=39);
    k.extend(58..=69);
    k.extend([80, 79, 82, 81]);
    k
}

/// The key as a key cap writes it, short enough for the bar.
pub fn cap_name(u: u16) -> String {
    match u {
        44 => "␣".into(),
        40 => "↩".into(),
        41 => "esc".into(),
        43 => "⇥".into(),
        42 => "⌫".into(),
        _ => key_name(u),
    }
}

/// The keys in words: "⇧⌘ 4" for a Mac, "Shift+Win+4" for a PC.
pub fn spell(keys: &[u16], pc: bool) -> String {
    let mods: Vec<_> = MODIFIERS.iter().filter(|m| keys.contains(&m.0)).collect();
    let rest: Vec<String> = keys.iter().filter(|&&u| !is_modifier(u)).map(|&u| key_name(u)).collect();
    if pc {
        return mods.iter().map(|m| crate::texts::said(m.2)).chain(rest).collect::<Vec<_>>().join("+");
    }
    let m: String = mods.iter().map(|m| m.1).collect();
    match (m.is_empty(), rest.is_empty()) {
        (_, true) => m,
        (true, false) => rest.join(" "),
        _ => format!("{m} {}", rest.join(" ")),
    }
}

impl Shortcut {
    /// Its name, or its keys when it has none.
    pub fn title(&self, pc: bool) -> String {
        if self.name.trim().is_empty() { spell(&self.keys, pc) } else { self.name.clone() }
    }
}

/// The bar as the person arranged it on this device: what it shows, in
/// order (built-in ids and shortcuts' ids), and their shortcuts. The logo,
/// More, always follows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    /// None: the viewer's built-in buttons in their usual order.
    #[serde(default)]
    pub shown: Option<Vec<String>>,
    #[serde(default)]
    pub shortcuts: Vec<Shortcut>,
    /// The spots of the quick menu (ring.rs) in order, built-in ids and
    /// shortcuts'. None: the viewer's own, with the shortcuts `shown` had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menu: Option<Vec<String>>,
}

/// The spot that opens More: always there, and always the last, which is at
/// the bottom of the ring.
pub const STAYS: &str = "laminar";

/// One button on the bar.
#[derive(Clone, Debug, PartialEq)]
pub enum Button<'a> {
    BuiltIn(&'a str),
    Shortcut(&'a Shortcut),
}

impl Bar {
    pub fn shortcut(&self, id: &str) -> Option<&Shortcut> {
        self.shortcuts.iter().find(|s| s.id == id)
    }
    /// The bar's buttons in order, given the viewer's built-in ones: ids
    /// this viewer doesn't have are left out.
    pub fn buttons<'a>(&'a self, built_in: &[&'a str]) -> Vec<Button<'a>> {
        let Some(shown) = &self.shown else { return built_in.iter().map(|&b| Button::BuiltIn(b)).collect() };
        shown
            .iter()
            .filter_map(|id| match built_in.iter().find(|&&b| b == id) {
                Some(&b) => Some(Button::BuiltIn(b)),
                None => self.shortcut(id).map(Button::Shortcut),
            })
            .collect()
    }
    /// The quick menu's spots: `first` until the person changes them. Ids that
    /// are neither in `all` nor a shortcut are left out, "laminar" never.
    pub fn spots(&self, first: &[&str], all: &[&str], most: usize) -> Vec<String> {
        let mut ids: Vec<String> = match &self.menu {
            Some(m) => m.clone(),
            None => {
                let own = self.shown.iter().flatten().filter(|&id| self.shortcut(id).is_some());
                first.iter().map(|s| s.to_string()).chain(own.cloned()).collect()
            }
        };
        let mut seen = std::collections::HashSet::new();
        ids.retain(|id| (all.contains(&&**id) || self.shortcut(id).is_some()) && seen.insert(id.clone()));
        ids.retain(|i| i != STAYS);
        ids.truncate(most.max(1) - 1);
        ids.push(STAYS.into());
        ids
    }
    /// Puts a spot on the menu, before "laminar", or takes it off.
    pub fn switch(&mut self, id: &str, spots: &[String]) {
        let mut ids = spots.to_vec();
        if let Some(i) = ids.iter().position(|x| x == id) {
            if id != STAYS {
                ids.remove(i);
            }
        } else {
            let at = ids.iter().position(|i| i == STAYS).unwrap_or(ids.len());
            ids.insert(at, id.into());
        }
        self.menu = Some(ids);
    }
    /// Moves a spot by `by` places.
    pub fn shift(&mut self, id: &str, by: i32, spots: &[String]) {
        let mut ids = spots.to_vec();
        let Some(i) = ids.iter().position(|x| x == id) else { return };
        let j = (i as i32 + by).clamp(0, ids.len() as i32 - 1) as usize;
        let x = ids.remove(i);
        ids.insert(j, x);
        self.menu = Some(ids);
    }
    /// What isn't on the bar, ready to add: built-in buttons, then shortcuts.
    pub fn tray<'a>(&'a self, built_in: &[&'a str]) -> Vec<Button<'a>> {
        let on = self.buttons(built_in);
        let mut out: Vec<Button<'a>> = built_in.iter().map(|&b| Button::BuiltIn(b)).collect();
        out.extend(self.shortcuts.iter().map(Button::Shortcut));
        out.retain(|b| !on.contains(b));
        out
    }
    fn ids(&self, built_in: &[&str]) -> Vec<String> {
        self.buttons(built_in)
            .iter()
            .map(|b| match b {
                Button::BuiltIn(id) => id.to_string(),
                Button::Shortcut(s) => s.id.clone(),
            })
            .collect()
    }
    /// Adds a shortcut, at the bar's end when `show`.
    pub fn add(&mut self, s: Shortcut, show: bool, built_in: &[&str]) {
        let mut ids = self.ids(built_in);
        if show {
            ids.push(s.id.clone());
        }
        self.shortcuts.push(s);
        self.shown = Some(ids);
    }
    /// Puts a button on the bar before `before` (the end when none), or
    /// moves it there.
    pub fn place(&mut self, id: &str, before: Option<&str>, built_in: &[&str]) {
        let mut ids = self.ids(built_in);
        ids.retain(|i| i != id);
        let at = before.and_then(|b| ids.iter().position(|i| i == b)).unwrap_or(ids.len());
        ids.insert(at, id.into());
        self.shown = Some(ids);
    }
    /// Moves a button on the bar by `by` places (keyboard and controller).
    pub fn nudge(&mut self, id: &str, by: i32, built_in: &[&str]) {
        let mut ids = self.ids(built_in);
        let Some(i) = ids.iter().position(|x| x == id) else { return };
        let j = (i as i32 + by).clamp(0, ids.len() as i32 - 1) as usize;
        let x = ids.remove(i);
        ids.insert(j, x);
        self.shown = Some(ids);
    }
    pub fn take_off(&mut self, id: &str, built_in: &[&str]) {
        let mut ids = self.ids(built_in);
        ids.retain(|i| i != id);
        self.shown = Some(ids);
    }
    pub fn remove(&mut self, id: &str, built_in: &[&str]) {
        self.take_off(id, built_in);
        self.shortcuts.retain(|s| s.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const DESK: [&str; 2] = ["dictate", "mic"];
    fn sky() -> Shortcut {
        Shortcut { id: "s1".into(), name: "Speaker".into(), keys: vec![227, 44], icon: "voice".into() }
    }

    #[test]
    fn arranging_the_bar() {
        let mut bar = Bar::default();
        assert_eq!(bar.buttons(&DESK), [Button::BuiltIn("dictate"), Button::BuiltIn("mic")]);
        bar.add(sky(), true, &DESK);
        let shot = Shortcut { id: "s2".into(), name: "".into(), keys: vec![225, 227, 33], icon: "camera".into() };
        bar.add(shot.clone(), false, &DESK);
        assert_eq!(bar.tray(&DESK), [Button::Shortcut(&shot)]);
        bar.place("s2", Some("mic"), &DESK);
        bar.nudge("s2", -1, &DESK);
        bar.take_off("mic", &DESK);
        assert_eq!(bar.shown.as_deref().unwrap(), ["s2", "dictate", "s1"]);
        assert_eq!(bar.tray(&DESK), [Button::BuiltIn("mic")]);
        // An id another viewer has, or a shortcut since removed, is skipped.
        bar.shown.as_mut().unwrap().insert(0, "keyboard".into());
        bar.remove("s1", &DESK);
        assert_eq!(bar.buttons(&DESK), [Button::Shortcut(&shot), Button::BuiltIn("dictate")]);
        // Kept as the Apple viewers keep theirs.
        let back: Bar = serde_json::from_str(&serde_json::to_string(&bar).unwrap()).unwrap();
        assert_eq!(back, bar);
    }

    #[test]
    fn the_menus_spots() {
        let (first, all) = (["return", "windows", "laminar"], ["windows", "search", "laminar", "return"]);
        let mut bar = Bar { shown: Some(vec!["dictate".into(), "s1".into()]), shortcuts: vec![sky()], menu: None };
        // The person's own come along from the bar. "laminar" is always last.
        let spots = bar.spots(&first, &all, 8);
        assert_eq!(spots, ["return", "windows", "s1", "laminar"]);
        bar.switch("search", &spots);
        bar.switch("windows", &bar.spots(&first, &all, 8).clone());
        assert_eq!(bar.spots(&first, &all, 8), ["return", "s1", "search", "laminar"]);
        bar.shift("search", -9, &bar.spots(&first, &all, 8).clone());
        bar.shift(STAYS, -2, &bar.spots(&first, &all, 8).clone());
        bar.switch(STAYS, &bar.spots(&first, &all, 8).clone());
        assert_eq!(bar.spots(&first, &all, 8), ["search", "return", "s1", "laminar"]);
        assert_eq!(bar.spots(&first, &all, 2), ["search", "laminar"]);
        bar.shortcuts.clear();
        bar.menu = Some(vec!["s1".into(), "pointer".into()]);
        assert_eq!(bar.spots(&first, &all, 8), ["laminar"]);
    }

    #[test]
    fn keys_in_words() {
        assert_eq!(spell(&[225, 227, 33], false), "⇧⌘ 4");
        assert_eq!(spell(&[227, 44], true), "Win+Space");
        assert_eq!(spell(&[41], false), "Esc");
        assert_eq!(sky().title(false), "Speaker");
        let all = keys();
        assert!(all.iter().all(|&u| key_name(u) != "?" && crate::input::physical_key(u).is_some()));
    }

    #[test]
    fn icons_match_the_shared_list() {
        let src: serde_json::Value =
            serde_json::from_str(include_str!("../../../clients/icons/icons.json")).unwrap();
        let listed: Vec<&str> = src["shortcuts"]["icons"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(listed, ICONS);
        for name in ICONS {
            assert!(src["icons"].get(format!("sc.{name}")).is_some(), "no icon sc.{name}");
        }
    }
}
