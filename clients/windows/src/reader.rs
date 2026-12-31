//! Read the shell's own layout, only while a screen reader is listening.
use crate::{shell::Hit, ui::Font};
use accesskit::{Action, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Live, Node, NodeId, Rect, Role, TreeId, TreeInfo, TreeUpdate};
use sdl3::render::FRect;
use std::{cell::{Cell, RefCell}, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering::Relaxed}}};

#[derive(Clone, Default)]
struct Handler {
    active: Arc<AtomicBool>,
    last: Arc<Mutex<Option<TreeUpdate>>>,
    actions: Arc<Mutex<Vec<(Action, usize)>>>,
}

impl ActivationHandler for Handler {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.active.store(true, Relaxed);
        self.last.lock().unwrap().clone()
    }
}
impl DeactivationHandler for Handler {
    fn deactivate_accessibility(&mut self) {
        self.active.store(false, Relaxed);
        self.actions.lock().unwrap().clear();
    }
}
impl ActionHandler for Handler {
    fn do_action(&mut self, request: ActionRequest) {
        let id = request.target_node.0;
        if id % 2 == 1 && matches!(request.action, Action::Click | Action::Focus) {
            self.actions.lock().unwrap().push((request.action, (id / 2) as usize));
        }
    }
}

#[derive(Default)]
pub struct Reader {
    handler: Handler,
    #[cfg(target_os = "linux")]
    adapter: Option<accesskit_unix::Adapter>,
}

impl Reader {
    #[cfg(target_os = "linux")]
    pub fn attach(&mut self, window: &sdl3::video::Window) {
        let h = &self.handler;
        self.adapter = Some(accesskit_unix::Adapter::new(h.clone(), h.clone(), h.clone()));
        self.window(window, window.has_input_focus());
    }

    #[cfg(target_os = "linux")]
    pub fn window(&mut self, window: &sdl3::video::Window, focused: bool) {
        let Some(adapter) = &mut self.adapter else { return };
        let (x, y) = window.position();
        let (w, h) = window.size_in_pixels();
        let inner = Rect::from_origin_size((x as f64, y as f64), (w as f64, h as f64));
        let (t, l, b, r) = window.border_size().unwrap_or_default();
        adapter.set_root_window_bounds(Rect::new(inner.x0 - l as f64, inner.y0 - t as f64,
            inner.x1 + r as f64, inner.y1 + b as f64), inner);
        adapter.update_window_focus_state(focused);
    }

    pub fn actions(&self) -> Vec<(Action, usize)> {
        if !self.handler.active.load(Relaxed) { return vec![]; }
        std::mem::take(&mut *self.handler.actions.lock().unwrap())
    }

    pub fn begin(&self) { ON.set(self.handler.active.load(Relaxed)); }

    pub fn finish(&mut self, hits: &[(FRect, Hit)], pick: Option<usize>, window: FRect, scale: f32) {
        if !ON.replace(false) { return; }
        let tree = PAGE.take().tree(hits, pick, window, scale);
        let mut last = self.handler.last.lock().unwrap();
        if last.as_ref() == Some(&tree) { return; }
        *last = Some(tree.clone());
        drop(last);
        #[cfg(target_os = "linux")]
        if let Some(adapter) = &mut self.adapter { adapter.update_if_active(|| tree); }
    }
}

#[derive(Default)]
struct Page { marks: Vec<(FRect, Node)>, rows: Vec<(usize, FRect)> }

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static PAGE: RefCell<Page> = RefCell::default();
}

fn record(f: impl FnOnce(&mut Page)) { if ON.get() { PAGE.with_borrow_mut(f); } }
pub fn clear() { record(|p| *p = Page::default()); }
pub fn row(index: usize, r: FRect) { record(|p| p.rows.push((index, r))); }
pub fn live() { record(|p| if let Some((_, n)) = p.marks.last_mut() { n.set_live(Live::Polite); }); }

pub fn text(r: FRect, s: &str, font: Font) {
    if !ON.get() { return; }
    let heading = matches!(font, Font::Semi(20..));
    let mut n = Node::new(if heading { Role::Heading } else { Role::Label });
    if heading { n.set_label(s); } else { n.set_value(s); }
    PAGE.with_borrow_mut(|p| p.marks.push((r, n)));
}

pub fn switch(r: FRect, on: bool) {
    if !ON.get() { return; }
    let mut n = Node::new(Role::Switch);
    n.set_toggled(on.into());
    PAGE.with_borrow_mut(|p| p.marks.push((r, n)));
}

pub fn field(hits: &mut Vec<(FRect, Hit)>, r: FRect, label: &'static str, value: &str) {
    if ON.get() { hits.push((r, Hit::Field(label, value.into()))); }
}

pub fn scroll(left: f32, by: f32) {
    record(|p| {
        for (r, _) in &mut p.marks { if r.x >= left { r.y -= by; } }
        for (_, r) in &mut p.rows { if r.x >= left { r.y -= by; } }
    });
}

impl Page {
    fn tree(mut self, hits: &[(FRect, Hit)], pick: Option<usize>, window: FRect, scale: f32) -> TreeUpdate {
        let bounds = |r: FRect| {
            let px = |v: f32| (v * scale) as f64;
            Rect::new(px(r.x), px(r.y), px(r.x + r.w), px(r.y + r.h))
        };
        let mut root = Node::new(Role::Window);
        root.set_label("Laminar");
        root.set_bounds(bounds(window));
        let mut nodes = Vec::with_capacity(hits.len() + self.marks.len() + 1);
        let hit_id = |i: usize| NodeId(2 * i as u64 + 1);
        let focus = pick.map_or(NodeId(0), hit_id);
        self.marks.sort_by_key(|(r, _)| r.y.round() as i32);
        for line in self.marks.chunk_by_mut(|a, b| (a.0.y - b.0.y).abs() < 4.) {
            line.sort_by_key(|(r, _)| r.x.round() as i32);
        }
        // Odd IDs follow the hit list, even IDs the remaining text. Numbers can change freely.
        for (i, (r, hit)) in hits.iter().enumerate() {
            if matches!(hit, Hit::Close) { continue; }
            let area = self.rows.iter().find(|row| row.0 == i).map_or(*r, |row| row.1);
            let mut n = Node::new(Role::Button);
            let mut label = String::new();
            for (_, mark) in self.marks.extract_if(.., |(b, _)| {
                let (x, y) = (b.x + b.w / 2., b.y + b.h / 2.);
                x >= area.x && x < area.x + area.w && y >= area.y && y < area.y + area.h
            }) {
                if let Some(on) = mark.toggled() { n.set_role(Role::Switch); n.set_toggled(on); }
                if let Some(s) = mark.value().or(mark.label()) {
                    if !label.is_empty() { label.push_str(", "); }
                    label.push_str(s);
                }
                if mark.live().is_some() { n.set_live(Live::Polite); }
            }
            match hit {
                Hit::Field(name, value) => { n.set_role(Role::TextInput); n.set_label(*name); n.set_value(value.as_str()); }
                Hit::Code(_) => {
                    n.set_role(Role::TextInput);
                    n.set_label(tr!("Code"));
                    n.set_value(label.strip_suffix('|').unwrap_or_default()); // "0000" without a cursor is the hint.
                }
                Hit::Copy(_) if label.is_empty() => n.set_label(tr!("Copy")),
                Hit::Digit('⌫') => n.set_label(tr!("Delete")),
                Hit::Past(crate::sessions::Tap::Back) if label == "‹" => n.set_label(tr!("Back")),
                _ => n.set_label(label),
            }
            n.add_action(Action::Click);
            n.add_action(Action::Focus);
            n.set_bounds(bounds(*r));
            nodes.push((hit_id(i), n));
        }
        for (i, (r, mut n)) in self.marks.into_iter().enumerate() {
            if n.role() == Role::Switch { continue; }
            n.set_bounds(bounds(r));
            nodes.push((NodeId(2 * i as u64 + 2), n));
        }
        nodes.sort_by_key(|(_, n)| n.bounds().map(|b| (b.y0 as i32, b.x0 as i32)));
        root.set_children(nodes.iter().map(|n| n.0).collect::<Vec<_>>());
        nodes.push((NodeId(0), root));
        TreeUpdate { nodes, tree: Some(TreeInfo::new(NodeId(0))), tree_id: TreeId::ROOT, focus }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(y: f32) -> FRect { FRect::new(0., y, 240., 40.) }

    #[test]
    fn rows_and_actions() {
        let mut reader = Reader::default();
        assert!(reader.handler.request_initial_tree().is_none());
        let control = FRect::new(180., 0., 60., 40.);
        let hits = [(control, Hit::Logs), (line(40.), Hit::Connect), (line(80.), Hit::Copy(String::new()))];
        let mut frame = |status| {
            reader.begin();
            text(FRect::new(90., 10., 40., 18.), "Logs", Font::Ui(14));
            text(FRect::new(10., 10., 40., 18.), "Keep", Font::Ui(14));
            switch(control, true);
            row(0, line(0.));
            text(line(40.), "Connect", Font::Ui(14));
            text(line(120.), status, Font::Ui(12));
            live();
            reader.finish(&hits, Some(1), FRect::new(0., 0., 240., 160.), 2.);
            reader.handler.request_initial_tree().unwrap()
        };
        let tree = frame("Wait 10 s");
        assert_eq!(tree, frame("Wait 10 s"));
        assert_eq!(tree.nodes[3].0, frame("Wait 9 s").nodes[3].0);
        let [(_, toggle), (id, button), (_, copy), (_, note), (_, root)] = &tree.nodes[..] else { panic!() };
        assert_eq!((toggle.role(), toggle.label(), toggle.toggled()), (Role::Switch, Some("Keep, Logs"), Some(true.into())));
        assert_eq!((button.role(), button.label(), tree.focus), (Role::Button, Some("Connect"), *id));
        assert_eq!(copy.label(), Some(tr!("Copy")));
        assert_eq!((note.role(), note.value(), note.live()), (Role::Label, Some("Wait 10 s"), Some(Live::Polite)));
        assert_eq!(root.bounds().unwrap().width(), 480.);
        for action in [Action::Focus, Action::Click] {
            reader.handler.do_action(ActionRequest { action, target_tree: TreeId::ROOT, target_node: *id, data: None });
        }
        assert_eq!(reader.actions(), [(Action::Focus, 1), (Action::Click, 1)]);
        reader.handler.deactivate_accessibility();
        reader.begin();
        assert!(!ON.get());
    }

    #[test]
    fn only_the_open_list() {
        ON.set(true);
        text(line(40.), "Behind", Font::Ui(14));
        switch(line(0.), false);
        clear();
        text(line(0.), "Cancel", Font::Ui(14));
        let tree = PAGE.take().tree(&[(line(0.), Hit::Cancel), (line(0.), Hit::Close)], None, line(0.), 1.);
        ON.set(false);
        let [(_, item), (id, root)] = &tree.nodes[..] else { panic!() };
        assert_eq!((item.role(), item.label()), (Role::Button, Some("Cancel")));
        assert_eq!((tree.focus, root.role()), (*id, Role::Window));
    }

    #[test]
    fn fields_read_the_whole_value_without_the_cursor() {
        ON.set(true);
        text(line(0.), "12|", Font::Mono(24));
        text(line(40.), "me|", Font::Ui(14));
        let mut hits = vec![(line(0.), Hit::Code(1))];
        field(&mut hits, line(40.), "Name", "Full name");
        let tree = PAGE.take().tree(&hits, None, line(0.), 1.);
        ON.set(false);
        assert_eq!(tree.nodes[0].1.value(), Some("12"));
        assert_eq!((tree.nodes[1].1.role(), tree.nodes[1].1.value()), (Role::TextInput, Some("Full name")));
    }
}
