//! The hand judges the processes. The arm compares the numbers again.
use laminar_locked::{
    hand::{Target, Window},
    say::{Input, Screen, UP, Word},
};

pub type Display = [i32; 4];
pub fn display(bytes: &[u8; 48], key: &[u8; 32]) -> Option<Display> {
    if bytes[..32] != *key { return None; }
    let edges = std::array::from_fn(|i| i32::from_le_bytes(bytes[32+i*4..36+i*4].try_into().unwrap()));
    let [x, y, right, bottom] = edges;
    (right.checked_sub(x)? > 0 && bottom.checked_sub(y)? > 0).then_some(edges)
}

pub struct Process {
    pub session: u32,
    pub level: u32,
    pub path: String,
}

impl Process {
    fn name(&self, session: u32) -> Option<&str> {
        let name = self.path.rsplit('\\').next()?;
        if self.session != session || self.level == 0 || name.eq_ignore_ascii_case("consent.exe")
            || name.is_empty() || self.level > 0x3000 { return None; }
        Some(match name.rsplit_once('.') {
            Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") => stem,
            _ => name,
        })
    }
}

pub fn window(session: u32, [front, over]: [u32; 2], read: impl Fn(u32) -> Option<Process>) -> Option<(Window, String)> {
    if front == 0 { return None; }
    let first = read(front)?;
    let name = first.name(session)?;
    if first.level > 0x2000 { return Some((Window { front, served: front }, name.into())); }
    if over == 0 || over == front { return None; }
    let under = read(over)?;
    (under.level > 0x2000).then_some(())?;
    Some((Window { front, served: over }, under.name(session)?.into()))
}

pub fn release(i: &Input) -> bool {
    matches!(i, Input::Button { down: false, .. } | Input::Physical { down: false, .. })
}

pub fn accepts(target: Target, front: u32, over: u32, dragging: bool) -> bool {
    match target {
        Target::Front(id) => id != 0 && id == front,
        Target::Over(id) => id != 0 && id == over,
        Target::Drag => dragging,
    }
}

/// Match the ordinary host, including monitors left of the primary.
pub fn place(input: &Input, old: Option<[i32; 2]>, [l, t, r, b]: Display) -> Option<[i32; 2]> {
    let at = |x: u16, from: i32, end: i32| from + ((i64::from(x) * i64::from(end - from - 1) + 32767) / 65535) as i32;
    let [x, y] = match *input {
        Input::Place(x, y) => [at(x, l, r), at(y, t, b)],
        Input::Step(dx, dy) => [
            old?[0].saturating_add(i32::from(dx)).clamp(l, r-1),
            old?[1].saturating_add(i32::from(dy)).clamp(t, b-1),
        ],
        _ => old?,
    };
    ((l..r).contains(&x) && (t..b).contains(&y)).then_some([x, y])
}

pub fn turn(scrolling: &mut bool, phase: u8, x: i16, y: i16) -> [i32; 2] {
    let step = phase == 2 && !*scrolling;
    *scrolling = phase == 1 || *scrolling && phase != 4;
    [i32::from(y), -i32::from(x)].map(|n| {
        let delta = n * 3;
        if step { delta.signum() * delta.abs().max(120) } else { delta }
    })
}

// Two private pipes. An all-zero order ends the current number.
// Input uses the same checked, fixed-size record as on the wire.
pub const SIZE: usize = 21 + UP;
pub struct Order(pub Screen, pub Target, pub Input, pub Display);
impl Order {
    pub fn write(self) -> [u8; SIZE] {
        let mut b = [0; SIZE];
        let (kind, id) = match self.1 {
            Target::Front(id) => (1, id),
            Target::Over(id) => (2, id),
            Target::Drag => (3, 0),
        };
        b[0] = kind;
        b[1..5].copy_from_slice(&id.to_le_bytes());
        for (to, n) in b[5..21].as_chunks_mut::<4>().0.iter_mut().zip(self.3) { to.copy_from_slice(&n.to_le_bytes()); }
        b[21..].copy_from_slice(&Word::Input(self.0, self.2).write().expect("checked input"));
        b
    }

    pub fn read(b: &[u8; SIZE]) -> Option<Self> {
        let n = |i: usize| u32::from_le_bytes(b[i..i+4].try_into().unwrap());
        let target = match (b[0], n(1)) {
            (1, id @ 1..) => Target::Front(id),
            (2, id @ 1..) => Target::Over(id),
            (3, 0) => Target::Drag,
            _ => return None,
        };
        let Word::Input(screen, input) = Word::read(&b[21..]).ok()? else { return None };
        Some(Self(screen, target, input, std::array::from_fn(|i| n(5+i*4) as i32)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrong_key_or_impossible_display() {
        for edges in [[0; 4], [0, 10, 1, 9], [i32::MIN, 0, 1, 1]] {
            assert_eq!(display(&laminar_locked::allow::session(&[1; 32], edges), &[1; 32]), None);
        }
        let edges = [-1024, -32, 0, 736];
        let b = laminar_locked::allow::session(&[1; 32], edges);
        assert_eq!(display(&b, &[2; 32]), None);
        assert_eq!(display(&b, &[1; 32]), Some(edges));
    }

    #[test]
    fn unreadable_or_unreachable_in_front_never_falls_through() {
        let ask = |front: Option<(u32, u32, &str)>, over| window(4, [1, 2], |pid| {
            let (session, level, path) = if pid == 1 { front? } else { (4, over, "Behind.exe") };
            Some(Process { session, level, path: path.into() })
        });
        for f in [None, Some((4, 0, "x")), Some((5, 0x3000, "x")), Some((4, 0x3001, "x")), Some((4, 0x3000, r"C:\ConSent.ExE"))] {
            assert_eq!(ask(f, 0x3000), None);
        }
        let low = Some((4, 0x2000, "x"));
        assert_eq!(ask(low, 0x2000), None);
        assert_eq!(ask(low, 0x3001), None);
        assert_eq!(ask(low, 0x2001), Some((Window { front: 1, served: 2 }, "Behind".into())));
        assert_eq!(ask(Some((4, 0x3000, r"C:\A.B.EXE")), 0x3000), Some((Window { front: 1, served: 1 }, "A.B".into())));
    }

    #[test]
    fn only_on_the_shared_monitor() {
        let edges = [-1024, 0, 0, 768];
        let down = Input::Button { button: 0, down: true, modifiers: 0 };
        assert_eq!(place(&down, None, edges), None);
        assert_eq!(place(&down, Some([0, 0]), edges), None);
        assert_eq!(place(&Input::Step(1, 2), None, edges), None);
        assert_eq!(place(&Input::Step(10, -9), Some([-2, 4]), edges), Some([-1, 0]));
        assert_eq!(place(&Input::Place(0, 65535), None, edges), Some([-1024, 767]));
        assert_eq!(place(&Input::Place(65535, 0), None, edges), Some([-1, 0]));
    }

    #[test]
    fn wheel_and_trackpad() {
        let mut ongoing = false;
        assert_eq!(turn(&mut ongoing, 2, 1, 0), [0, -120]);
        assert_eq!(turn(&mut ongoing, 1, 0, 1), [3, 0]);
        assert_eq!(turn(&mut ongoing, 2, -3, 4), [12, 9]);
        assert_eq!(turn(&mut ongoing, 4, 0, 0), [0, 0]);
        assert_eq!(turn(&mut ongoing, 0, 1, 1), [3, -3]);
        assert_eq!(turn(&mut ongoing, 2, 0, -50), [-150, 0]);
    }

    #[test]
    fn target_and_pipe() {
        assert!(!accepts(Target::Front(2), 1, 2, true));
        assert!(!accepts(Target::Over(1), 1, 2, true));
        assert!(!accepts(Target::Drag, 1, 2, false));
        assert!(Order::read(&[0; SIZE]).is_none());
        let edges = [-100, 0, 0, 600];
        for target in [Target::Front(1), Target::Over(2), Target::Drag] {
            assert!(accepts(target, 1, 2, true));
            for down in [true, false] {
                let input = Input::Button { button: 4, down, modifiers: 0 };
                assert_eq!(release(&input), !down);
                let mut bytes = Order(37, target, input.clone(), edges).write();
                let Order(s, t, i, e) = Order::read(&bytes).unwrap();
                assert_eq!((s, t, i, e), (37, target, input, edges));
                bytes[SIZE-1] = 1;
                assert!(Order::read(&bytes).is_none());
            }
        }
    }
}
