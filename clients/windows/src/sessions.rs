//! One computer's sessions on Linux and the Deck: a list, and a closer look at
//! one of them. The order and words are the same on every viewer. All of it works from a controller, a keyboard, a
//! mouse or fingers.
use super::{Key, past::Gist, past::Past, shell::fit, ui::*};
use anyhow::Result;
use laminar_live::texts::number;
use laminar_live::history::{Column, Session, Verdict, bound};
use sdl3::gamepad::Button;
use sdl3::pixels::{Color, FColor};
use sdl3::render::{BlendMode, FPoint, FRect, Vertex, VertexIndices, WindowCanvas};
use std::cell::Cell;
use std::time::{Duration, Instant};

const WELL: Color = Color::RGB(0x3F, 0xB2, 0x7F);
const ROUGH: Color = Color::RGB(0xE0, 0xA3, 0x3A);
const TROUBLE: Color = Color::RGB(0xE5, 0x60, 0x5A);
/// Milliseconds a finished frame waited, before it counts as a stutter.
const STUTTER: f32 = 250.;
const COLUMNS: usize = 360;
/// The closest look, in seconds.
const CLOSEST: f64 = 20.;

#[derive(Clone, Copy)]
pub enum Tap {
    Row(usize),
    /// A row of "Worth a look".
    Item(usize),
    /// Back to the whole session.
    Whole,
    About,
    /// The switch in Settings, too. The shell keeps it.
    Logs,
    Back,
}
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Nothing,
    Delete,
}
/// A row of "Worth a look", and what choosing it does.
struct Item {
    time: String,
    text: String,
    go: Go,
}
#[derive(Clone, Copy, PartialEq)]
enum Go {
    /// Show this part of the session.
    To(f64, f64),
    /// List every rough stretch; again for fewer.
    Every,
}
struct Open {
    session: Session,
    /// The part that shows.
    view: (f64, f64),
    columns: Vec<Column>,
    verdict: Verdict,
    sum: Column,
    items: Vec<Item>,
    /// All the rough stretches are listed, not only the worst.
    every: bool,
    /// The chosen row, or none while Left and Right move along the charts.
    item: Option<usize>,
    /// The moment the card is about.
    at: Option<f64>,
    /// How far down the pointer is, for the card beside it.
    down: Option<f32>,
    /// Where a mouse button went down, and the part dragged across since.
    pressed: Option<(f32, Option<(f64, f64)>)>,
    /// What it ran on, in place of the charts.
    about: bool,
}
pub struct Sessions {
    past: Past,
    name: String,
    all: Vec<(Session, Gist)>,
    row: usize,
    open: Option<Open>,
    ask: Ask,
    checked: Instant,
    /// Why the last delete failed, shown over the list until the next action.
    problem: String,
    /// Where the bar and the charts were drawn, for the pointer.
    bar: Cell<FRect>,
    plot: Cell<FRect>,
    fingers: Vec<(u64, f32)>,
}

fn span(s: &Session) -> (f64, f64) {
    (s.kept().into(), s.end.max(s.kept() + 1).into())
}
fn ink(health: u8) -> Color {
    [TROUBLE, ROUGH, WELL].get(usize::from(health)).copied().unwrap_or(HAZE)
}

impl Sessions {
    pub fn new(name: String, past: Past) -> Self {
        let checked = Instant::now();
        let mut s = Self { past, name, all: vec![], row: 0, open: None, ask: Ask::Nothing, checked, problem: String::new(), bar: Cell::new(FRect::new(0., 0., 0., 0.)), plot: Cell::new(FRect::new(0., 0., 0., 0.)), fingers: vec![] };
        s.read();
        s
    }
    fn read(&mut self) {
        self.checked = Instant::now();
        let chosen = self.all.get(self.row).map(|s| s.0.id);
        let sessions = self.past.sessions();
        self.all = sessions
            .into_iter()
            .map(|s| {
                let gist = self.past.gist(&s).unwrap_or_default();
                (s, gist)
            })
            .collect();
        // A new session moves the rows. Stay on the chosen one, so that a
        // question about deleting it can't end up with its neighbour.
        match self.all.iter().position(|s| Some(s.0.id) == chosen) {
            Some(row) => self.row = row,
            None => {
                self.row = self.row.min(self.all.len().max(1) - 1);
                if self.ask == Ask::Delete {
                    self.ask = Ask::Nothing;
                }
            }
        }
    }
    /// A running session grows while it is looked at.
    pub fn tick(&mut self) {
        let live = self.open.as_ref().map_or(self.all.iter().any(|s| s.0.live()), |o| o.session.live());
        if !live || self.checked.elapsed() < Duration::from_secs(5) {
            return;
        }
        self.read();
        if let Some(o) = &mut self.open
            && let Some((new, _)) = self.all.iter().find(|s| s.0.id == o.session.id)
        {
            let grown = span(new).1 - span(&o.session).1;
            if o.view == span(&o.session) {
                o.view = span(new);
            } else if o.view.1 >= span(&o.session).1 {
                o.view = (o.view.0 + grown, o.view.1 + grown);
            }
            o.session = new.clone();
            self.load();
        }
    }
    fn load(&mut self) {
        let Some(o) = &mut self.open else { return };
        let (id, (from, to)) = (o.session.id, o.view);
        o.columns = self.past.columns(id, from, to, COLUMNS).unwrap_or_default();
        o.sum = self.past.columns(id, from, to, 1).unwrap_or_default().first().copied().unwrap_or_default();
        o.verdict = self.past.verdict(id, from, to).unwrap_or_default();
        o.list();
    }
    fn show(&mut self, i: usize) {
        let Some((s, gist)) = self.all.get(i) else { return };
        let session = s.clone();
        // The card starts at the worst of it, or in the middle.
        let ranks = gist.verdict.ranks();
        let worst = ranks.iter().position(|r| *r == 0).map(|i| f64::from(gist.verdict.rough[i].from));
        let view = span(&session);
        self.row = i;
        self.ask = Ask::Nothing;
        self.open = Some(Open {
            view,
            session,
            columns: vec![],
            verdict: Verdict::default(),
            sum: Column::default(),
            items: vec![],
            every: false,
            item: None,
            at: Some(worst.unwrap_or((view.0 + view.1) / 2.)),
            down: None,
            pressed: None,
            about: false,
        });
        self.load();
    }

    /// Show a part of the session, or all of it.
    fn look(&mut self, part: Option<(f64, f64)>) {
        let Some(o) = &mut self.open else { return };
        let all = span(&o.session);
        o.view = part.map_or(all, |(a, b)| {
            let long = (b - a).max(CLOSEST);
            place((a + b - long) / 2., long, all)
        });
        (o.item, o.pressed) = (None, None);
        if let Some(at) = &mut o.at
            && !(o.view.0..=o.view.1).contains(at)
        {
            *at = (o.view.0 + o.view.1) / 2.;
        }
        self.ask = Ask::Nothing;
        self.load();
    }
    /// Closer around the moment `t`, or further away.
    fn zoom(&mut self, t: f64, by: f64) {
        let Some(o) = &self.open else { return };
        let (a, b) = o.view;
        let by = by.max(CLOSEST / (b - a));
        self.look(Some((t - (t - a) * by, t + (b - t) * by)));
    }
    /// Left and Right move the card along.
    fn slide(&mut self, by: f64) {
        let Some(o) = &mut self.open else { return };
        let (a, b) = o.view;
        let all = span(&o.session);
        let at = (o.at.unwrap_or((a + b) / 2.) + by * (b - a) / 120.).clamp(all.0, all.1);
        (o.at, o.item, o.down) = (Some(at), None, None);
        // What shows moves along when the card would leave it.
        if !(a..=b).contains(&at) {
            o.view = place(at - (b - a) / 2., b - a, all);
            self.load();
        }
    }
    /// To the next rough stretch, or the one before.
    fn jump(&mut self, on: bool) {
        let Some(o) = &mut self.open else { return };
        let now = o.at.unwrap_or(o.view.0);
        let mut all = o.verdict.rough.iter().map(|r| f64::from(r.from));
        let next = if on { all.find(|t| *t > now + 0.5) } else { all.rfind(|t| *t < now - 0.5) };
        if next.is_some() {
            (o.at, o.item) = (next, None);
        }
    }
    fn choose(&mut self, i: usize) {
        let Some(o) = &mut self.open else { return };
        let Some(item) = o.items.get(i) else { return };
        match item.go {
            Go::To(a, b) => {
                o.at = Some((a + b) / 2.);
                return self.look(Some((a, b)));
            }
            Go::Every => o.every = !o.every,
        }
        o.list();
    }
    fn act(&mut self) {
        match (self.ask, &self.open) {
            (Ask::Delete, _) => {
                self.problem.clear();
                if let Some((s, _)) = self.all.get(self.row)
                    && let Err(e) = self.past.delete(s.id)
                {
                    self.problem = tr!("Couldn’t delete that session: {why}", why = format!("{e:#}"));
                }
                self.ask = Ask::Nothing;
                self.read();
            }
            (_, Some(_)) => {}
            (_, None) => self.show(self.row),
        }
    }
    fn about(&mut self) {
        if let Some(o) = &mut self.open {
            o.about = !o.about;
        }
    }
    /// One step back. True leaves the sessions.
    fn back(&mut self) -> bool {
        let part = self.open.as_ref().is_some_and(|o| o.view != span(&o.session));
        if self.ask == Ask::Delete {
            self.ask = Ask::Nothing;
        } else if let Some(o) = self.open.as_mut().filter(|o| o.about) {
            o.about = false;
        } else if part {
            self.look(None);
        } else if self.open.take().is_none() {
            return true;
        }
        self.ask = Ask::Nothing;
        false
    }

    pub fn asking(&self) -> bool {
        self.ask != Ask::Nothing
    }

    /// The list shows, and asks nothing.
    pub fn listing(&self) -> bool {
        self.open.is_none() && self.ask == Ask::Nothing
    }
    // Each returns true to leave.
    pub fn pad(&mut self, button: Button) -> bool {
        use Button as B;
        match button {
            B::East => return self.back(),
            B::South => match (self.ask, &self.open) {
                (Ask::Nothing, Some(o)) => match (o.about, o.item, o.at) {
                    (true, ..) => {}
                    (_, Some(i), _) => self.choose(i),
                    (_, _, Some(t)) => self.zoom(t, 0.25),
                    _ => {}
                },
                _ => self.act(),
            },
            _ if self.ask == Ask::Delete => {}
            _ if self.open.is_some() => {
                self.ask = Ask::Nothing;
                let Some(o) = &mut self.open else { return false };
                match button {
                    B::North => self.about(),
                    _ if o.about => {}
                    B::LeftShoulder => self.jump(false),
                    B::RightShoulder => self.jump(true),
                    B::DPadLeft => self.slide(-1.),
                    B::DPadRight => self.slide(1.),
                    B::DPadUp => o.item = o.item.and_then(|i| i.checked_sub(1)),
                    B::DPadDown if !o.items.is_empty() => {
                        o.item = Some(o.item.map_or(0, |i| (i + 1).min(o.items.len() - 1)));
                    }
                    _ => {}
                }
            }
            B::DPadUp => self.row = self.row.saturating_sub(1),
            B::DPadDown => self.row = (self.row + 1).min(self.all.len().max(1) - 1),
            B::West if self.all.get(self.row).is_some_and(|s| !s.0.live()) => self.ask = Ask::Delete,
            _ => {}
        }
        false
    }
    pub fn key(&mut self, key: Key) -> bool {
        self.pad(match key {
            Key::Escape => Button::East,
            Key::Return => Button::South,
            Key::Up => Button::DPadUp,
            Key::Down => Button::DPadDown,
            Key::Left => Button::DPadLeft,
            Key::Right => Button::DPadRight,
            Key::PageUp => Button::LeftShoulder,
            Key::PageDown => Button::RightShoulder,
            Key::Delete => Button::West,
            _ => return false,
        })
    }
    pub fn tap(&mut self, tap: Tap) -> bool {
        match tap {
            Tap::Row(i) => self.show(i),
            Tap::About => self.about(),
            Tap::Logs => {}
            Tap::Back => return self.back(),
            Tap::Item(i) => self.choose(i),
            Tap::Whole => self.look(None),
        }
        false
    }
    // ---- The mouse and fingers, in the same units as the drawing

    /// The moment under a pointer on the bar or the charts.
    fn moment(&self, x: f32, y: f32, anywhere: bool) -> Option<f64> {
        let o = self.open.as_ref().filter(|o| !o.about)?;
        let on = |r: FRect| x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h;
        let r = self.plot.get();
        (anywhere || on(r) || on(self.bar.get())).then(|| {
            o.view.0 + f64::from(((x - r.x) / r.w.max(1.)).clamp(0., 1.)) * (o.view.1 - o.view.0)
        })
    }
    pub fn hover(&mut self, x: f32, y: f32) {
        let held = self.open.as_ref().and_then(|o| o.pressed).map(|p| p.0);
        let Some(t) = self.moment(x, y, held.is_some()) else {
            if let Some(o) = self.open.as_mut().filter(|o| !o.about) {
                (o.at, o.down) = (None, None);
            }
            return;
        };
        let part = held.filter(|from| (x - from).abs() >= 6.).and_then(|from| self.moment(from, 0., true));
        let Some(o) = &mut self.open else { return };
        (o.at, o.down) = (Some(t), Some(y));
        if let (Some(p), Some(from)) = (&mut o.pressed, part) {
            p.1 = Some((from.min(t), from.max(t)));
        }
    }
    /// A mouse button went down here. A double click shows the whole session.
    pub fn press(&mut self, x: f32, y: f32, clicks: u8) -> bool {
        let Some(t) = self.moment(x, y, false) else { return false };
        if clicks > 1 {
            self.look(None);
        } else if let Some(o) = &mut self.open {
            (o.at, o.item, o.pressed) = (Some(t), None, Some((x, None)));
        }
        true
    }
    pub fn release(&mut self) {
        if let Some((_, Some(part))) = self.open.as_mut().and_then(|o| o.pressed.take()) {
            self.look(Some(part));
        }
    }
    /// Turns of the wheel: up is closer, sideways moves along.
    pub fn wheel(&mut self, x: f32, y: f32, along: f32, turns: f32) {
        let Some(t) = self.moment(x, y, false) else { return };
        let Some((a, b)) = self.open.as_ref().map(|o| o.view) else { return };
        if along != 0. {
            let by = f64::from(along) * (b - a) / 10.;
            self.look(Some((a + by, b + by)));
        }
        if turns != 0. {
            self.zoom(t, 0.8f64.powf(turns.into()));
        }
    }
    /// A finger at `x`, or lifted. One moves the card, two pinch. True while
    /// it is the charts' own.
    pub fn finger(&mut self, id: u64, at: Option<(f32, f32)>) -> bool {
        let known = self.fingers.iter().position(|f| f.0 == id);
        let Some((x, y)) = at else {
            known.map(|i| self.fingers.remove(i));
            return known.is_some();
        };
        let Some(i) = known else {
            let Some(t) = self.moment(x, y, false) else { return false };
            self.fingers.push((id, x));
            if let Some(o) = &mut self.open {
                (o.at, o.item) = (Some(t), None);
            }
            return true;
        };
        let before = self.fingers.clone();
        self.fingers[i].1 = x;
        if let ([a, b], [c, d]) = (&before[..], &self.fingers[..]) {
            // The moments under both fingers stay under them.
            let r = self.plot.get();
            if let (Some(t), Some(u)) = (self.moment(a.1, 0., true), self.moment(b.1, 0., true))
                && (a.1 - b.1).abs() >= 20.
                && (c.1 - d.1) * (a.1 - b.1) > 0.
            {
                let scale = (u - t) / f64::from(d.1 - c.1);
                let from = t - f64::from(c.1 - r.x) * scale;
                self.look(Some((from, from + f64::from(r.w) * scale)));
            }
        } else {
            let t = self.moment(x, 0., true);
            if let Some(o) = &mut self.open {
                o.at = t;
            }
        }
        true
    }

    /// What the controller's buttons do now.
    pub fn hints(&self) -> Vec<(&'static str, &'static str)> {
        match (self.ask, &self.open) {
            (Ask::Delete, _) => vec![("A", tr!("Delete")), ("B", tr!("Keep"))],
            (_, Some(o)) if o.about => vec![("Y", tr!("Charts")), ("B", tr!("Back"))],
            (_, Some(o)) => match (o.item.is_some(), o.view != span(&o.session)) {
                (true, false) => vec![("Up/Down", tr!("Choose")), ("A", tr!("Look closer")), ("Y", tr!("Hardware")), ("B", tr!("Back"))],
                (true, true) => vec![("Up/Down", tr!("Choose")), ("A", tr!("Look closer")), ("B", tr!("Reset zoom"))],
                (false, false) => vec![("Left/Right", tr!("Move")), ("L1/R1", tr!("Rough moments")), ("A", tr!("Zoom")), ("Y", tr!("Hardware")), ("B", tr!("Back"))],
                (false, true) => vec![("Left/Right", tr!("Move")), ("L1/R1", tr!("Rough moments")), ("A", tr!("Zoom")), ("B", tr!("Reset zoom"))],
            },
            (_, None) if self.all.is_empty() => vec![("Y", tr!("Logging")), ("B", tr!("Back"))],
            (_, None) => vec![("D-pad", tr!("Choose")), ("A", tr!("Open")), ("X", tr!("Delete")), ("Y", tr!("Logging")), ("B", tr!("Back"))],
        }
    }

    // ---- Drawing

    /// Between `left` and `w`; `pad` says the controller's hints show.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, c: &mut WindowCanvas, p: &mut Painter, left: f32, w: f32, h: f32, pad: bool, hits: &mut Vec<(FRect, Tap)>) -> Result<()> {
        let (x, w) = (left + 24., w - left - 48.);
        hits.push((FRect::new(left + 8., 8., 160., 36.), Tap::Back));
        p.text(c, "‹", x, 11., Font::Semi(18), HAZE)?;
        let tail = fit(p, &format!(" / {}", tr!("Sessions")), Font::Ui(15), w / 2.)?;
        let room = w - 20. - p.measure(&tail, Font::Ui(15))?.0;
        let name = fit(p, &self.name, Font::Semi(15), room)?;
        let wide = p.text(c, &name, x + 20., 14., Font::Semi(15), MIST)?;
        p.text(c, &tail, x + 20. + wide, 14., Font::Ui(15), HAZE)?;
        match &self.open {
            Some(o) => self.session(c, p, o, x, w, h, pad, hits),
            None => self.list(c, p, x, w, h, hits),
        }
    }
    fn list(&self, c: &mut WindowCanvas, p: &mut Painter, left: f32, w: f32, h: f32, hits: &mut Vec<(FRect, Tap)>) -> Result<()> {
        let title = fit(p, &tr!("Sessions with {name}", name = self.name), Font::Semi(20), w)?;
        p.text(c, &title, left, 48., Font::Semi(20), MIST)?;
        let on = laminar_live::logs();
        let text = if on { tr!("Keep session logs: on") } else { tr!("Keep session logs: off") };
        let text = fit(p, text, Font::Ui(13), w)?;
        let tw = p.measure(&text, Font::Ui(13))?.0;
        let y = if p.measure(&title, Font::Semi(20))?.0 + tw + 24. > w { 76. } else { 54. };
        p.text(c, &text, left + w - tw, y, Font::Ui(13), if on { HAZE } else { AMBER })?;
        hits.push((FRect::new(left + w - tw - 12., y - 12., tw + 24., 40.), Tap::Logs));
        if !self.problem.is_empty() {
            p.text(c, &self.problem, left, h - 26., Font::Ui(13), CORAL)?;
        }
        if self.all.is_empty() {
            p.center_text(c, tr!("No sessions yet"), left + w / 2., h * 0.4, Font::Semi(20), MIST)?;
            let text = tr!("Connect to {name} to see your sessions here.", name = self.name);
            let text = fit(p, &text, Font::Ui(14), w)?;
            return p.center_text(c, &text, left + w / 2., h * 0.4 + 34., Font::Ui(14), HAZE);
        }
        let (tall, top) = (60., 104.);
        let fit = (((h - 30. - top) / tall) as usize).max(1);
        let first = (self.row + 1).saturating_sub(fit);
        let named = |s: &Session| if s.live() { tr!("Running now").into() } else { day(s.start.into()) };
        let timed = |s: &Session| format!("{} · {}", clock(s.start.into(), false), length(f64::from(s.end - s.start)));
        // As wide as the days need in this language.
        let mut days: f32 = 140.;
        for (s, _) in self.all.iter().skip(first).take(fit) {
            days = days.max(p.measure(&named(s), Font::Semi(14))?.0).max(p.measure(&timed(s), Font::Ui(12))?.0);
        }
        let days = days + 24.;
        for (i, (s, gist)) in self.all.iter().enumerate().skip(first).take(fit) {
            let r = FRect::new(left - 12., top + (i - first) as f32 * tall, w + 24., tall - 4.);
            if i == self.row {
                p.rrect(c, r, 10., RAISED)?;
            }
            if i == self.row && self.ask == Ask::Delete {
                p.text(c, tr!("Delete this session? This can’t be undone."), left, r.y + 18., Font::Ui(14), CORAL)?;
                continue;
            }
            hits.push((r, Tap::Row(i)));
            p.text(c, &named(s), left, r.y + 9., Font::Semi(14), if s.live() { FLOW } else { MIST })?;
            p.text(c, &timed(s), left, r.y + 30., Font::Ui(12), HAZE)?;
            let text = size(s.bytes() as f64);
            let (tw, _) = p.measure(&text, Font::Ui(12))?;
            p.text(c, &text, left + w - tw, r.y + 10., Font::Ui(12), HAZE)?;
            let (x, wide) = (left + days, w - days - 90.);
            let (word, colour) = gist.verdict.word();
            p.circle(c, x + 4., r.y + 18., 4., ink(colour))?;
            p.text(c, &word, x + 16., r.y + 8., Font::Ui(14), MIST)?;
            ribbon(c, p, FRect::new(x, r.y + 34., wide, 9.), &gist.marks)?;
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn session(&self, c: &mut WindowCanvas, p: &mut Painter, o: &Open, left: f32, w: f32, h: f32, pad: bool, hits: &mut Vec<(FRect, Tap)>) -> Result<()> {
        let s = &o.session;
        let ((from, to), all) = (o.view, span(s));
        let part = o.view != all;
        let today = if s.live() { tr!("Running now").into() } else { day(s.start.into()) };
        let fine = to - from < 120.;
        let (title, note) = if part {
            let time = length(to - from);
            let of = match ago(s.start.into()) {
                _ if s.live() => tr!("{time} of the current session", time = time),
                Some(0) => tr!("{time} of today’s session", time = time),
                Some(1) => tr!("{time} of yesterday’s session", time = time),
                _ => tr!("{time} of {day}", time = time, day = today),
            };
            (tr!("{from} to {to}", from = clock(from, fine), to = clock(to, fine)), of)
        } else {
            let when = if s.live() {
                tr!("Since {time}", time = clock(s.start.into(), false))
            } else {
                tr!("{from} to {to}", from = clock(s.start.into(), false), to = clock(s.end.into(), false))
            };
            let used = size(s.bytes() as f64);
            let used = if s.kept() > s.start { tr!("{size} used · earlier data deleted", size = used) } else { tr!("{size} used", size = used) };
            (today, format!("{when} · {} · {used}", length(f64::from(s.end - s.start))))
        };
        let x = left + p.text(c, &title, left, 42., Font::Semi(20), MIST)? + 12.;
        let x = x + p.text(c, &note, x, 49., Font::Ui(13), HAZE)? + 14.;
        if part && !pad {
            let wide = p.text(c, tr!("Reset zoom"), x, 49., Font::Ui(13), FLOW)?;
            hits.push((FRect::new(x - 6., 40., wide + 12., 32.), Tap::Whole));
        }

        // Without a controller, what it would do is on the page.
        if !pad {
            let r = FRect::new(left + w - 104., 8., 104., 32.);
            super::shell::button(p, c, r, if o.about { tr!("Charts") } else { tr!("Hardware") }, super::shell::Btn::Text)?;
            hits.push((r, Tap::About));
        }
        let mut y = 74.;

        // The verdict.
        let v = &o.verdict;
        let ((word, colour), line) = (v.word(), v.line());
        // Each number over its name, as wide as the wider of the two.
        let (mut columns, mut figures) = (vec![], 10.);
        for ((value, name), least) in v.figures().into_iter().zip([96., 98., 48.]) {
            let wide = p.measure(&value, Font::Semi(17))?.0.max(p.measure(&name, Font::Ui(12))?.0) + 6.;
            columns.push((value, name, figures));
            figures += wide.max(least);
        }
        let figures = f32::max(figures, 252.);
        let lines = wrap(p, &line, Font::Ui(13), w - 32. - figures)?;
        let card = FRect::new(left, y, w, 46. + 18. * lines.len().max(1) as f32);
        p.card(c, card, 14., SURFACE, LINE)?;
        let mut x = left + 16.;
        if colour < 4 {
            p.circle(c, x + 5., y + 21., 5., ink(colour))?;
            x += 18.;
        }
        p.text(c, &word, x, y + 9., Font::Semi(17), MIST)?;
        for (i, line) in lines.iter().enumerate() {
            p.text(c, line, left + 16., y + 34. + i as f32 * 18., Font::Ui(13), HAZE)?;
        }
        for (value, name, at) in &columns {
            let x = left + w - figures + at;
            p.text(c, value, x, y + 9., Font::Semi(17), MIST)?;
            p.text(c, name, x, y + 33., Font::Ui(12), HAZE)?;
        }
        y += card.h + 10.;
        if o.about {
            return self.ran_on(c, p, o, left, w, y);
        }

        // The bar, with the times below.
        let at = |t: f64| left + ((t - from) / (to - from)).clamp(0., 1.) as f32 * w;
        let bar_at = FRect::new(left, y + 10., w, 18.);
        self.bar.set(bar_at);
        let marks: Vec<u8> = o.columns.iter().map(Column::mark).collect();
        ribbon(c, p, bar_at, &marks)?;
        let (step, times) = steps(o.view, w);
        for t in times.iter().filter(|t| at(**t) > left + 28. && at(**t) < left + w - 28.) {
            p.center_text(c, &clock(*t, step < 60.), at(*t), y + 31., Font::Ui(12), HAZE)?;
        }
        y += 54.;

        // What stood out. The rows that don't fit come along with Down.
        if !o.items.is_empty() {
            // The charts keep at least 150.
            let tall = if h > 620. { 30. } else { 23. };
            let fit = o.items.len().min((((h - y - 184.) / tall) as usize).clamp(2, 7));
            let first = o.item.map_or(0, |i| (i + 1).saturating_sub(fit));
            p.text(c, tr!("Worth a look"), left, y, Font::Semi(13), HAZE)?;
            let more = o.items.len() - fit - first;
            if more > 0 {
                let text = tr!("{more} more below", more = more);
                let (tw, _) = p.measure(&text, Font::Ui(12))?;
                p.text(c, &text, left + w - tw, y, Font::Ui(12), HAZE)?;
            }
            y += 20.;
            for (i, item) in o.items.iter().enumerate().skip(first).take(fit) {
                let r = FRect::new(left - 10., y, w + 20., tall);
                if o.item == Some(i) {
                    p.rrect(c, r, 7., RAISED)?;
                } else {
                    bar(c, p.k, left, y, w, 1., alpha(LINE, 0.6));
                }
                let mid = y + (tall - 17.) / 2.;
                p.text(c, &item.time, left, mid, Font::Semi(13), MIST)?;
                let x = if item.time.is_empty() { left } else { left + 96. };
                let text = fitted(p, &item.text, Font::Ui(13), w - 116.)?;
                p.text(c, &text, x, mid, Font::Ui(13), if matches!(item.go, Go::To(..)) { HAZE } else { FLOW })?;
                hits.push((r, Tap::Item(i)));
                y += tall;
            }
            y += 8.;
        }
        self.lanes(c, p, o, FRect::new(left, y, w, h - y - 6.))
    }
    /// Delay, frame rate and bitrate on the same times, and the card.
    fn lanes(&self, c: &mut WindowCanvas, p: &mut Painter, o: &Open, r: FRect) -> Result<()> {
        type Value = fn(&Column) -> f32;
        let (from, to) = o.view;
        let at = |t: f64| r.x + ((t - from) / (to - from)).clamp(0., 1.) as f32 * r.w;
        let most = |f: Value, part: f32| {
            let mut all: Vec<f32> = o.columns.iter().filter(|c| c.seconds > 0).map(f).filter(|v| *v > 0.).collect();
            all.sort_by(f32::total_cmp);
            all.get(((all.len() as f32 * part) as usize).min(all.len().max(1) - 1)).copied().unwrap_or(0.)
        };
        let step = |all: &[f32], v: f32| all.iter().copied().find(|s| *s >= v).unwrap_or(*all.last().unwrap());
        let delay: Value = |c| if c.delay > 0. { c.delay } else { -1. };
        let ms = step(&[25., 50., 100., 200., 400., 800., 1600.], most(delay, 0.98) * 1.1);
        let fps = step(&[30., 60., 120., 240., 480.], most(|c| c.pictures, 1.));
        let mbps = nice((most(|c| c.kbps, 0.98) / 1000. * 1.1).max(0.01));
        let cut = most(|c| c.kbps, 1.) / 1000. > mbps;
        let mbits = short(mbps);
        let mbits = if cut { tr!("0 to {mbps} Mb/s, peaks cut off", mbps = mbits) } else { tr!("0 to {mbps} Mb/s", mbps = mbits) };
        let lanes: [(&str, String, f32, Value); 3] = [
            (tr!("Delay"), tr!("0 to {ms} ms", ms = ms), ms, delay),
            (tr!("Frame rate"), tr!("0 to {fps} fps", fps = fps), fps, |c| c.pictures),
            (tr!("Data rate"), mbits, mbps, |c| c.kbps / 1000.),
        ];
        const HEAD: f32 = 17.;
        const GAP: f32 = 8.;
        let high = ((r.h - GAP * 2.) / 3. - HEAD).clamp(20., 64.);
        let plot = |i: usize| FRect::new(r.x, r.y + i as f32 * (HEAD + high + GAP) + HEAD, r.w, high);
        let whole = FRect::new(r.x, r.y, r.w, plot(2).y + high - r.y);
        self.plot.set(whole);
        let (_, times) = steps(o.view, r.w);
        for (i, (name, scale, full, value)) in lanes.iter().enumerate() {
            let q = plot(i);
            let tw = p.text(c, name, r.x, q.y - HEAD - 1., Font::Semi(12), MIST)?;
            p.text(c, scale, r.x + tw + 8., q.y - HEAD - 1., Font::Ui(12), HAZE)?;
            for t in &times {
                bar(c, p.k, at(*t), q.y, 1., q.h, alpha(LINE, 0.5));
            }
            bar(c, p.k, q.x, q.y + q.h, q.w, 1., LINE);
            trace(c, p.k, q, &o.columns, |c| value(c) / full, MIST, Some(alpha(HAZE, 0.16)));
        }
        let q = plot(0);
        for (i, _) in o.columns.iter().enumerate().filter(|(_, c)| c.wait >= STUTTER) {
            bar(c, p.k, r.x + (i as f32 + 0.5) / COLUMNS as f32 * r.w - 1., q.y + q.h - 10., 2., 10., ROUGH);
        }
        if let Some((_, Some((a, b)))) = o.pressed {
            let (a, b) = (at(a), at(b));
            bar(c, p.k, a, whole.y, b - a, whole.h, alpha(MIST, 0.12));
            for x in [a, b - 1.5] {
                bar(c, p.k, x, whole.y, 1.5, whole.h, MIST);
            }
            return Ok(());
        }
        let Some(t) = o.at.filter(|t| (from..=to).contains(t)) else { return Ok(()) };
        let x = at(t);
        let ribbon = self.bar.get();
        for area in [ribbon, whole] {
            bar(c, p.k, x - 0.5, area.y, 1., area.h, alpha(MIST, 0.7));
        }
        let i = (((t - from) / (to - from) * COLUMNS as f64) as usize).min(COLUMNS - 1);
        let known = o.columns.get(i).filter(|c| c.seconds > 0);
        let mut lines: Vec<(String, String)> = vec![];
        if let Some(d) = known {
            for (n, (_, _, full, value)) in lanes.iter().enumerate() {
                let q = plot(n);
                if value(d) >= 0. {
                    p.circle(c, x, q.y + q.h * (1. - (value(d) / full).clamp(0., 1.)), 3.5, MIST)?;
                }
            }
            let timed = d.delay > 0.;
            let ms = |on: bool, v: f32| if on { tr!("{ms} ms", ms = v.round()) } else { "–".into() };
            lines.push((tr!("Delay").into(), ms(timed, d.delay)));
            lines.push((tr!("Frame rate").into(), tr!("{fps} fps", fps = d.pictures.round())));
            lines.push((tr!("Data rate").into(), rate(d.kbps)));
            lines.push((tr!("Longest wait").into(), ms(timed || d.wait > 0., d.wait)));
            lines.push((tr!("Lost").into(), tr!("{percent}%", percent = number(d.loss, 1))));
        } else {
            let gap = o.session.connections.windows(2).find(|c| f64::from(c[0].end) - 1. <= t && t <= f64::from(c[1].start));
            lines.push((gap.map_or(tr!("Not connected"), |c| c[0].why.text()).into(), String::new()));
            if let Some(c) = gap.filter(|c| c[1].start > c[0].end) {
                lines.push((tr!("Back after {time}", time = length(f64::from(c[1].start - c[0].end))), String::new()));
            }
        }
        // Beside the line, never under the pointer.
        let (mut wide, tall) = (178f32, 32. + 18. * lines.len() as f32);
        for (name, value) in &lines {
            wide = wide.max(p.measure(name, Font::Ui(12))?.0 + p.measure(value, Font::Ui(12))?.0 + 40.);
        }
        let left = if x + 12. + wide > r.x + r.w { x - 12. - wide } else { x + 12. };
        let free = whole.h - tall;
        let top = match o.down {
            // Over the bar, or in charts lower than the card, only beside it.
            Some(y) if y < whole.y || free < 0. => y - tall / 2.,
            Some(y) => (y - tall / 2.).clamp(whole.y, whole.y + free),
            None => whole.y + if free > 0. { free / 2. } else { free },
        };
        let card = FRect::new(left, top, wide, tall);
        p.card(c, card, 10., RAISED, alpha(HAZE, 0.5))?;
        p.text(c, &clock(t, to - from < 7200.), left + 12., top + 7., Font::Semi(13), MIST)?;
        for (i, (name, value)) in lines.iter().enumerate() {
            let y = top + 26. + i as f32 * 18.;
            p.text(c, name, left + 12., y, Font::Ui(12), HAZE)?;
            let (tw, _) = p.measure(value, Font::Ui(12))?;
            p.text(c, value, left + wide - 12. - tw, y, Font::Ui(12), MIST)?;
        }
        Ok(())
    }
    /// What both ran on, how busy they were on average, and what changed.
    fn ran_on(&self, c: &mut WindowCanvas, p: &mut Painter, o: &Open, left: f32, w: f32, top: f32) -> Result<()> {
        let (s, sum) = (&o.session, &o.sum);
        let half = w / 2.;
        let mut end = top;
        for (i, (name, host)) in [(tr!("{name} (sending)", name = self.name), true), (tr!("This device (receiving)").into(), false)].into_iter().enumerate() {
            let x = left + i as f32 * half;
            let name = fit(p, &name, Font::Semi(14), half - 12.)?;
            p.text(c, &name, x, top + 6., Font::Semi(14), MIST)?;
            let mut facts: Vec<(String, String)> = s.ran_on(host).iter().map(|f| (f.0.to_string(), f.1.to_string())).collect();
            let (cpu, gpu, app) = if host { (sum.host_cpu, sum.host_gpu, sum.host_app) } else { (sum.cpu, sum.gpu, sum.app) };
            let busy = sum.seconds > 0;
            for (name, value, one) in [(tr!("Processor use"), cpu, false), (tr!("Graphics use"), gpu, false), ("Laminar", app, true)] {
                if busy && value >= 0. {
                    facts.push((name.into(), if one { tr!("{percent}% of one core", percent = value.round()) } else { tr!("{percent}% on average", percent = value.round()) }));
                }
            }
            if facts.is_empty() {
                p.text(c, tr!("Not recorded for this session"), x, top + 30., Font::Ui(13), HAZE)?;
            }
            let mut names: f32 = 88.;
            for (name, _) in &facts {
                names = names.max(p.measure(name, Font::Ui(13))?.0);
            }
            for (n, (name, value)) in facts.iter().enumerate() {
                let y = top + 30. + n as f32 * 19.;
                p.text(c, name, x, y, Font::Ui(13), HAZE)?;
                let value = fitted(p, value, Font::Ui(13), half - names - 28.)?;
                p.text(c, &value, x + names + 12., y, Font::Ui(13), MIST)?;
                end = end.max(y + 19.);
            }
        }
        // The latest changes.
        for (i, (at, text)) in s.changes().iter().rev().take(3).enumerate() {
            p.text(c, &format!("{}  {text}", clock((*at).into(), true)), left, end + 10. + i as f32 * 19., Font::Ui(13), HAZE)?;
        }
        Ok(())
    }
}
impl Open {
    /// The rows of "Worth a look" for what shows.
    fn list(&mut self) {
        let (from, to) = self.view;
        let fine = to - from < 1200.;
        let inside = |t: u32| f64::from(t) >= from && f64::from(t) <= to;
        let around = |a: u32, b: u32, room: f64| Go::To(f64::from(a) - room, f64::from(b) + room);
        let rough = &self.verdict.rough;
        let mut all = vec![];
        for (r, rank) in rough.iter().zip(self.verdict.ranks()) {
            if self.every || rank < 3 {
                let room = (f64::from(r.to - r.from) * 0.15).max(30.);
                all.push(Item { time: clock(r.from.into(), fine), text: r.why(), go: around(r.from, r.to, room) });
            }
        }
        if rough.len() > 3 {
            let text = if self.every { tr!("Show the worst 3").into() } else { tr!("Show all {n}", n = rough.len()) };
            all.push(Item { time: String::new(), text, go: Go::Every });
        }
        let changes: Vec<_> = self.session.changes().into_iter().filter(|c| inside(c.0)).collect();
        if let (Some(a), Some(b)) = (changes.first(), changes.last()) {
            let text = match changes.len() {
                2 => tr!("Video mode changed twice. {codec}", codec = b.1),
                n => count!(n, "Video mode changed once. {codec}", "Video mode changed {n} times. {codec}", codec = b.1),
            };
            all.push(Item { time: clock(a.0.into(), fine), text, go: around(a.0, b.0, 60.) });
        }
        self.item = self.item.filter(|_| !all.is_empty()).map(|i| i.min(all.len() - 1));
        self.items = all;
    }
}

/// How each step of a session went, on a rounded bar. A second in a long day
/// still shows, and a lost connection stands out by its height, too.
fn ribbon(c: &mut WindowCanvas, p: &Painter, r: FRect, marks: &[u8]) -> Result<()> {
    if marks.is_empty() || r.w <= 0. {
        return Ok(());
    }
    let thin = (r.h / 5.).min(3.);
    let (y, h) = (r.y + thin, r.h - thin * 2.);
    p.rrect(c, FRect::new(r.x, y, r.w, h), h / 2., LINE)?;
    let step = r.w / marks.len() as f32;
    for kind in [2u8, 1, 0] {
        let mut a = 0;
        while a < marks.len() {
            let b = a + marks[a..].iter().take_while(|m| **m == marks[a]).count();
            if marks[a] == kind {
                let least = if kind == 2 { 0. } else { 2.5 };
                let w = ((b - a) as f32 * step).max(least);
                let x = (r.x + (a + b) as f32 / 2. * step - w / 2.).clamp(r.x, r.x + r.w - w);
                if kind == 0 {
                    bar(c, p.k, x, r.y, w, r.h, TROUBLE);
                } else {
                    // Round only at the bar's own ends.
                    let (first, last) = (a == 0, b == marks.len());
                    if (first || last) && w > h {
                        p.rrect(c, FRect::new(x, y, w, h), h / 2., ink(kind))?;
                        let half = h / 2.;
                        let from = if first { x + half } else { x };
                        let to = if last { x + w - half } else { x + w };
                        bar(c, p.k, from, y, to - from, h, ink(kind));
                    } else {
                        bar(c, p.k, x, y, w, h, ink(kind));
                    }
                }
            }
            a = b;
        }
    }
    Ok(())
}
/// Lines no wider than `room`, that don't part a number from its unit.
fn wrap(p: &mut Painter, text: &str, font: Font, room: f32) -> Result<Vec<String>> {
    let mut lines: Vec<String> = vec![];
    for word in bound(text).split(' ').map(|w| w.replace('\u{a0}', " ")) {
        if let Some(line) = lines.last_mut() {
            let longer = format!("{line} {word}");
            if p.measure(&longer, font)?.0 <= room {
                *line = longer;
                continue;
            }
        }
        lines.push(word);
    }
    Ok(lines)
}
/// The start of a text that is too long.
fn fitted(p: &mut Painter, text: &str, font: Font, room: f32) -> Result<String> {
    if p.measure(text, font)?.0 <= room {
        return Ok(text.into());
    }
    let mut n = text.chars().count();
    loop {
        n -= 1;
        let short = format!("{}…", text.chars().take(n).collect::<String>().trim_end());
        if n == 0 || p.measure(&short, font)?.0 <= room {
            return Ok(short);
        }
    }
}

/// `long` seconds from `at`, kept inside `all`.
fn place(at: f64, long: f64, all: (f64, f64)) -> (f64, f64) {
    let long = long.min(all.1 - all.0);
    let a = at.clamp(all.0, all.1 - long);
    (a, a + long)
}
fn nice(v: f32) -> f32 {
    let p = 10f32.powf(v.log10().floor());
    [1., 2., 3., 5., 10.].into_iter().find(|s| s * p >= v).unwrap_or(10.) * p
}
fn short(v: f32) -> String {
    if v == v.round() { format!("{v:.0}") } else { format!("{v}") }
}

/// A plain filled box, in logical pixels: a chart has thousands.
fn bar(c: &mut WindowCanvas, k: f32, x: f32, y: f32, w: f32, h: f32, ink: Color) {
    if w > 0. && h > 0. {
        c.set_blend_mode(BlendMode::Blend);
        c.set_draw_color(themed(ink));
        let _ = c.fill_rect(FRect::new(x * k, y * k, w * k, h * k));
    }
}
/// A line through each column that has seconds, broken where there was no
/// connection, with the area under it if asked. One draw call.
fn trace(c: &mut WindowCanvas, k: f32, r: FRect, all: &[Column], value: impl Fn(&Column) -> f32, ink: Color, area: Option<Color>) {
    let n = all.len().max(1) as f32;
    let at = |i: usize| {
        // On whole pixels, so the areas meet without a seam.
        let x = ((r.x + (i as f32 + 0.5) / n * r.w) * k).round() / k;
        (x, r.y + r.h * (1. - value(&all[i]).clamp(0., 1.)))
    };
    let (mut areas, mut lines) = (vec![], vec![]);
    // Below zero is a number nobody has.
    let known = |i: usize| all.get(i).is_some_and(|c| c.seconds > 0 && value(c) >= 0.);
    for i in (0..all.len()).filter(|i| known(*i)) {
        let a = at(i);
        // A lone column still shows, as a dot.
        let b = if known(i + 1) { at(i + 1) } else { (a.0 + 1., a.1) };
        let floor = r.y + r.h;
        areas.push([a, b, (b.0, floor), (a.0, floor)]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let half = 0.75 / dx.hypot(dy).max(0.01);
        let (x, y) = (-dy * half, dx * half);
        lines.push([(a.0 + x, a.1 + y), (b.0 + x, b.1 + y), (b.0 - x, b.1 - y), (a.0 - x, a.1 - y)]);
    }
    let areas = area.map(|ink| (areas, ink));
    for (quads, ink) in areas.into_iter().chain([(lines, ink)]) {
        let color: FColor = themed(ink).into();
        let points = quads.iter().flatten().map(|p| Vertex {
            position: FPoint::new(p.0 * k, p.1 * k),
            color,
            tex_coord: FPoint::new(0., 0.),
        });
        // In this order for SDL 3.4.2 (Painter::ring).
        let index: Vec<u32> = [[0, 1, 2], [0, 2, 3]].into_iter()
            .flat_map(|t| (0..quads.len() as u32).flat_map(move |q| t.map(|i| q * 4 + i))).collect();
        c.set_blend_mode(BlendMode::Blend);
        let _ = c.render_geometry(&points.collect::<Vec<_>>(), None, VertexIndices::U32(&index));
    }
}
/// Even times for the axis, and how far apart they are.
fn steps((from, to): (f64, f64), wide: f32) -> (f64, Vec<f64>) {
    let room = f64::from(wide / 100.).max(2.);
    let all = [5., 10., 15., 30., 60., 120., 300., 600., 900., 1800., 3600., 7200., 10800., 14400., 21600.];
    let step = all.into_iter().find(|s| (to - from) / s <= room).unwrap_or(43200.);
    let zone = local(from).map_or(0., |t| f64::from(t.utc_offset));
    let first = ((from + zone) / step).ceil() * step - zone;
    let count = ((to - first) / step).floor().max(-1.) as usize + 1;
    (step, (0..count).map(|i| first + i as f64 * step).collect())
}

// ---- Words

fn local(t: f64) -> Option<sdl3::sys::time::SDL_DateTime> {
    let mut out = Default::default();
    let ticks = (t * 1e9) as i64;
    unsafe { sdl3::sys::time::SDL_TimeToDateTime(ticks, &mut out, true) }.then_some(out)
}
fn clock(t: f64, seconds: bool) -> String {
    let Some(d) = local(t) else { return String::new() };
    let mut format = sdl3::sys::time::SDL_TIME_FORMAT_24HR;
    unsafe { sdl3::sys::time::SDL_GetDateTimeLocalePreferences(std::ptr::null_mut(), &mut format) };
    let twelve = format == sdl3::sys::time::SDL_TIME_FORMAT_12HR;
    let hour = if twelve { (d.hour + 11) % 12 + 1 } else { d.hour };
    let s = if seconds { format!(":{:02}", d.second) } else { String::new() };
    let time = format!("{hour}:{:02}{s}", d.minute);
    match (twelve, d.hour < 12) {
        (true, true) => tr!("{time} AM", time = time),
        (true, false) => tr!("{time} PM", time = time),
        _ => time,
    }
}
/// 0 for today, 1 for yesterday.
fn ago(t: f64) -> Option<u8> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0., |d| d.as_secs_f64());
    let date = |t: f64| local(t).map(|d| (d.year, d.month, d.day));
    [now, now - 86400.].iter().zip(0..).find(|(day, _)| date(t) == date(**day)).map(|(_, n)| n)
}
fn day(t: f64) -> String {
    let Some(d) = local(t) else { return String::new() };
    match ago(t) {
        Some(0) => tr!("Today").into(),
        Some(_) => tr!("Yesterday").into(),
        None => {
            let days = [tr!("Sun"), tr!("Mon"), tr!("Tue"), tr!("Wed"), tr!("Thu"), tr!("Fri"), tr!("Sat")];
            let months = [
                tr!("Jan"), tr!("Feb"), tr!("Mar"), tr!("Apr"), tr!("May"), tr!("Jun"),
                tr!("Jul"), tr!("Aug"), tr!("Sep"), tr!("Oct"), tr!("Nov"), tr!("Dec"),
            ];
            let (weekday, month) = (days[d.day_of_week as usize % 7], months[(d.month as usize + 11) % 12]);
            tr!("{weekday}, {month} {day}", weekday = weekday, month = month, day = d.day)
        }
    }
}
fn length(seconds: f64) -> String {
    let s = seconds.round() as u64;
    match s {
        0..60 => tr!("{s} s", s = s),
        60..600 if s % 60 > 0 => tr!("{min} min {s} s", min = s / 60, s = s % 60),
        60..3600 => tr!("{min} min", min = s / 60),
        _ if s % 3600 / 60 == 0 => tr!("{h} h", h = s / 3600),
        _ => tr!("{h} h {min} min", h = s / 3600, min = s % 3600 / 60),
    }
}
fn size(bytes: f64) -> String {
    match bytes {
        b if b < 1e6 => tr!("{size} kB", size = (b / 1e3).round()),
        b if b < 1e7 => tr!("{size} MB", size = number((b / 1e6) as f32, 1)),
        b if b < 1e9 => tr!("{size} MB", size = (b / 1e6).round()),
        b => tr!("{size} GB", size = number((b / 1e9) as f32, 1)),
    }
}
fn rate(kbps: f32) -> String {
    match kbps {
        k if k < 1000. => tr!("{kbps} kb/s", kbps = k.round()),
        k if k < 10000. => tr!("{mbps} Mb/s", mbps = number(k / 1000., 1)),
        k => tr!("{mbps} Mb/s", mbps = (k / 1000.).round()),
    }
}

#[test]
fn a_part_stays_inside_the_session() {
    assert_eq!(place(-5., 10., (0., 100.)), (0., 10.));
    assert_eq!(place(95., 10., (0., 100.)), (90., 100.));
    assert_eq!(place(20., 500., (0., 100.)), (0., 100.));
}
#[test]
fn words() {
    assert_eq!(length(33600.), tr!("9 h 20 min"));
    assert_eq!(length(489.), tr!("8 min 9 s"));
    assert_eq!((size(1.7e9), rate(425.), rate(61000.)), ("1.7 GB".into(), "425 kb/s".into(), tr!("61 Mb/s").into()));
    assert_eq!((nice(12.1), nice(0.21), short(0.4)), (20., 0.3, "0.4".into()));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session of `long` seconds that started at second `t`, and ended.
    fn log(dir: &std::path::Path, t: u64, long: u32) {
        let id = t * 1_000_000;
        let mut b = vec![0; 64];
        b[..4].copy_from_slice(b"LMS1");
        b[4..10].copy_from_slice(&[1, 0, 96, 0, 1, 0]);
        b[16..24].copy_from_slice(&id.to_le_bytes());
        b[24..32].copy_from_slice(&(t * 1000).to_le_bytes());
        b[56..64].copy_from_slice(&77u64.to_le_bytes());
        for s in 0..long {
            let mut row = [0; 96];
            row[..4].copy_from_slice(&s.to_le_bytes());
            row[4..10].copy_from_slice(&[0, 9, 0, 0, 60, 0]);
            b.extend(row);
        }
        b.extend([0xFF; 96]);
        std::fs::write(dir.join(format!("{id}.viewer.seconds")), b).unwrap();
    }

    #[test]
    fn a_closer_look_and_the_way_back() {
        let dir = std::env::temp_dir().join(format!("laminar-look-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        log(&dir, 1_750_000_000, 200);
        let mut s = Sessions::new("studio".into(), Past::with(dir.clone(), 77));
        s.pad(Button::South);
        s.plot.set(FRect::new(100., 300., 200., 150.));
        let view = |s: &Sessions| s.open.as_ref().map(|o| ((o.view.0 - 1.75e9).round(), (o.view.1 - 1.75e9).round()));
        assert_eq!(view(&s), Some((0., 200.)));
        // The card starts in the middle, and A looks closer around it.
        s.pad(Button::South);
        assert_eq!(view(&s), Some((75., 125.)));
        s.pad(Button::South);
        assert_eq!(view(&s), Some((90., 110.)), "no closer than 20 seconds");
        assert!(!s.pad(Button::East) && view(&s) == Some((0., 200.)));
        // Dragging across shows that part, and a double click all of it.
        assert!(s.press(120., 350., 1) && !s.press(20., 350., 1));
        s.hover(220., 350.);
        s.release();
        assert_eq!(view(&s), Some((20., 120.)));
        assert!(s.press(120., 350., 2) && view(&s) == Some((0., 200.)));
        // The moment under the wheel stays where it is, and fingers pinch.
        s.wheel(200., 350., 0., 1.);
        assert_eq!(view(&s), Some((20., 180.)));
        s.look(None);
        assert!(s.finger(1, Some((150., 350.))) && s.finger(2, Some((250., 350.))));
        s.finger(1, Some((100., 350.)));
        s.finger(2, Some((300., 350.)));
        assert_eq!(view(&s), Some((50., 150.)));
        assert!(s.finger(1, None) && s.finger(2, None) && !s.finger(2, None));
        // Back to the whole, the list, and out.
        assert!(!s.pad(Button::East) && !s.pad(Button::East) && s.listing() && s.pad(Button::East));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn deleting_means_the_session_it_asked_about() {
        let dir = std::env::temp_dir().join(format!("laminar-sessions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let t = 1_750_000_000;
        for i in 0..3 {
            log(&dir, t + i * 10_000, 10);
        }
        let mut s = Sessions::new("studio".into(), Past::with(dir.clone(), 77));
        let ids = |s: &Sessions| s.all.iter().map(|s| s.0.id / 1_000_000 - t).collect::<Vec<_>>();
        assert_eq!(ids(&s), [20_000, 10_000, 0]);
        s.pad(Button::DPadDown);
        s.pad(Button::West);
        // One starts elsewhere while it asks.
        log(&dir, t + 30_000, 10);
        s.read();
        s.pad(Button::South);
        assert_eq!(ids(&s), [30_000, 20_000, 0]);
        // The one it asks about is deleted elsewhere: the question goes too.
        s.pad(Button::West);
        let gone = s.all[s.row].0.id;
        std::fs::remove_file(dir.join(format!("{gone}.viewer.seconds"))).unwrap();
        s.read();
        assert!(s.listing() && s.all.len() == 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
