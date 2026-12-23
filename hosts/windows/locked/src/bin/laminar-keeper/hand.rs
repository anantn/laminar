//! The hand: in the session that is on the screen, on Winlogon's desktop and
//! no other. laminar_locked::hand decides, this does.
use crate::{
    input,
    screen::{self, Asker, Cards, Screen},
};
use laminar_keeper::{
    KEY, LIST, win,
    win::{Handle, Person, home, note, person},
};
use laminar_locked::{
    allow::List,
    door::Pass,
    hand::{Do, Hand, RECORD},
    line::Key,
    say::Ask,
};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Read, Write},
    os::windows::io::FromRawHandle,
    sync::mpsc,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, E_NOTIMPL, HANDLE, HWND, RECT},
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx},
            RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
            StationsAndDesktops::{DESKTOP_CONTROL_FLAGS, HDESK, OpenDesktopW, SetThreadDesktop},
            Threading::{GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE},
        },
        UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
    },
    core::w,
};

/// Between two looks at the screen while a viewer watches.
const LOOK: Duration = Duration::from_millis(15);

pub fn run(keeper: &str, from: &str, to: &str) -> i32 {
    let (Some(mut from), Some(mut to)) = (take(keeper, from), take(keeper, to)) else { return 2 };
    let mut session = 0;
    // Safety: plain calls. The thread has no windows yet, so it can change desktops.
    let desk = unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if ProcessIdToSessionId(std::process::id(), &mut session).is_err() {
            return 3;
        }
        const ALL: u32 = 0x1ff;
        match OpenDesktopW(w!("Winlogon"), DESKTOP_CONTROL_FLAGS(0), false, ALL) {
            Ok(desk) if SetThreadDesktop(desk).is_ok() => desk,
            _ => {
                note("Winlogon's desktop can't be opened");
                return 4;
            }
        }
    };
    let read = |name| fs::read(home().join(name)).map_err(|_| laminar_locked::Bad);
    let (Ok(key), Ok(list)) = (read(KEY).and_then(|k| Key::load(&k)), read(LIST).and_then(|l| List::read(&l))) else {
        note("The key or the list of devices can't be read");
        return 5;
    };
    let person = person(session);
    let allowed = match &person {
        Person::Nobody => list.here(None),
        Person::This(who) => list.here(Some(who)),
        Person::Unknown => {
            note("Windows doesn't say who is signed in, so nobody is let in");
            return 6;
        }
    };
    let hand = Hand::new(key, allowed);
    let names = list.devices().iter().map(|d| (d.id, d.name.clone())).collect();

    // What goes out has a thread of its own, so a viewer that takes nothing
    // can't stop the looking. It waits for a few pictures at most, see `pass`.
    let (out, going) = mpsc::sync_channel::<Pass>(1024);
    std::thread::spawn(move || {
        for pass in going {
            // The door has gone: the reading side ends this process.
            let _ = to.write_all(&pass.write());
        }
    });
    let (tell, told) = mpsc::sync_channel(64);
    std::thread::spawn(move || {
        let (mut got, mut buf) = (Vec::new(), [0; 4096]);
        loop {
            match from.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => got.extend(&buf[..n]),
            }
            loop {
                match Pass::read(&mut got, RECORD) {
                    Ok(Some(pass)) => {
                        if tell.send(pass).is_err() {
                            return;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => return,
                }
            }
        }
    });
    let mut arm = Arm { hand, out, names, desk, session, person, screen: None, cards: Cards::default(), blind: None, which: None, seated: false, start: Instant::now() };
    let mut ticked = Instant::now();
    loop {
        match told.recv_timeout(if arm.seated { LOOK } else { Duration::from_millis(500) }) {
            Ok(pass) => {
                arm.same();
                arm.look();
                if arm.seated && let Some(screen) = &arm.screen {
                    arm.hand.unsent(screen.waiting());
                }
                let now = arm.now();
                let out = match pass {
                    Pass::Opened(conn) => arm.hand.opened(conn, now),
                    Pass::Record(conn, record) => arm.hand.came(conn, &record, now),
                    Pass::Closed(conn, _) => arm.hand.closed(conn),
                };
                arm.carry(out);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // The door has gone, or said something no door of ours says.
            Err(mpsc::RecvTimeoutError::Disconnected) => return 0,
        }
        if ticked.elapsed() > Duration::from_secs(1) {
            ticked = Instant::now();
            arm.same();
            let out = arm.hand.tick(arm.now());
            arm.carry(out);
        }
        arm.paint();
    }
}

/// A window on a display of which there is no picture: when to try again.
struct Blind {
    at: HWND,
    pause: Duration,
    next: Instant,
    told: bool,
}
const SHORT: Duration = Duration::from_millis(50);
const LONG: Duration = Duration::from_secs(5);

/// One of the keeper's pipe ends, taken over from its process.
fn take(keeper: &str, end: &str) -> Option<File> {
    let (keeper, end) = (keeper.parse().ok()?, end.parse::<usize>().ok()?);
    let mut mine = HANDLE::default();
    // Safety: the keeper is the only one that starts this, and keeps both open
    // as long as this process lives. The copy is ours alone.
    unsafe {
        let keeper = Handle(OpenProcess(PROCESS_DUP_HANDLE, false, keeper).ok()?);
        DuplicateHandle(keeper.0, HANDLE(end as _), GetCurrentProcess(), &mut mine, 0, false, DUPLICATE_SAME_ACCESS).ok()?;
        Some(File::from_raw_handle(mine.0))
    }
}

struct Arm {
    hand: Hand,
    out: mpsc::SyncSender<Pass>,
    names: HashMap<u32, String>,
    desk: HDESK,
    session: u32,
    person: Person,
    screen: Option<Screen>,
    cards: Cards,
    blind: Option<Blind>,
    /// The window and the process at the last look.
    which: Option<(usize, u32)>,
    seated: bool,
    start: Instant,
}
impl Arm {
    /// Another session on the screen, or another person in this one: over. The
    /// keeper starts a new hand for them.
    fn same(&self) {
        // Safety: it only reads a number.
        if unsafe { WTSGetActiveConsoleSessionId() } != self.session || win::person(self.session) != self.person {
            std::process::exit(0);
        }
    }
    fn name(&self, id: u32) -> &str {
        self.names.get(&id).map_or("?", |n| n)
    }
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    /// What is there now. While somebody watches, the display's picture is open,
    /// and Windows ends that at each switch, so none can be missed in between.
    fn look(&mut self) -> Option<Asker> {
        if !self.seated {
            self.screen = None;
        }
        let mut switched = false;
        match self.screen.as_mut().map(|s| s.look()) {
            Some(Err(e)) => {
                (self.screen, switched) = (None, true);
                // Nothing to wait for if it had shown a picture: that was a switch.
                self.failed(if e.code() == E_NOTIMPL { LONG } else { SHORT });
            }
            _ if self.screen.as_ref().is_some_and(Screen::seen) => self.blind = None,
            _ => {}
        }
        let mut asker = screen::protected().then(|| screen::asker(self.desk, self.person != Person::Nobody)).flatten();
        if let (true, Some(who)) = (self.seated, &asker) {
            if self.screen.as_ref().is_some_and(|s| !s.shows(who)) {
                (self.screen, switched) = (None, true);
            }
            if self.screen.is_none() {
                self.screen = self.open(who);
                switched |= self.screen.is_some();
            }
            // Open, and still protected: so it began on this side of any switch.
            if self.screen.is_none() || !screen::protected() {
                (self.screen, asker) = (None, None);
            }
        }
        if asker.is_none() && self.screen.take().is_some() {
            switched = true;
        }
        if asker.is_none() && self.screen.is_none() && !screen::protected() {
            self.blind = None;
        }
        // Another prompt without a switch in between: the picture is still of
        // the one before, so it begins anew.
        let which = asker.map(|a| (a.window.0 as usize, a.process));
        if let (Some(who), true) = (&asker, self.screen.is_some() && which != self.which) {
            if self.which.is_some() && !switched {
                self.screen = None;
                self.screen = self.open(who);
                switched = true;
                if self.screen.is_none() {
                    asker = None;
                }
            }
        }
        self.which = which;
        let there = asker.map(|a| (a.kind, a.process as u64));
        let size = self.screen.as_ref().map_or((1, 1), |s| s.size());
        let now = self.now();
        let out = self.hand.look(there, size, switched, now);
        // A new screen begins with its whole picture.
        if let (false, Some(screen)) = (out.is_empty(), &mut self.screen) {
            screen.anew();
        }
        self.carry(out);
        asker
    }
    /// The picture of the display where this is. After a failure not again at once.
    fn open(&mut self, who: &Asker) -> Option<Screen> {
        if self.blind.as_ref().is_some_and(|b| b.at == who.window && Instant::now() < b.next) {
            return None;
        }
        if self.blind.as_ref().is_none_or(|b| b.at != who.window) {
            self.blind = Some(Blind { at: who.window, pause: SHORT, next: Instant::now(), told: false });
        }
        let screen = Screen::open(who, &mut self.cards).ok().flatten();
        if screen.is_none() {
            self.failed(SHORT);
        }
        screen
    }
    fn failed(&mut self, least: Duration) {
        let Some(blind) = &mut self.blind else { return };
        blind.pause = (blind.pause * 2).clamp(least, LONG);
        blind.next = Instant::now() + blind.pause;
        // Just after a switch it can fail a few times, which is nobody's business.
        if blind.pause > Duration::from_millis(500) && !std::mem::replace(&mut blind.told, true) {
            note("This display can't be shown");
            let out = self.hand.unseen();
            self.carry(out);
        }
    }
    fn paint(&mut self) {
        if !self.seated {
            return;
        }
        self.look();
        let (Some(number), Some(screen)) = (self.hand.wants(), &mut self.screen) else { return };
        let parts = screen.changes();
        if parts.is_empty() {
            return;
        }
        // Still there, with no switch since: then it was drawn on this side.
        self.same();
        self.look();
        if self.screen.is_some() && self.hand.wants() == Some(number) {
            let out = self.hand.paint(number, parts);
            self.carry(out);
        }
    }
    fn carry(&mut self, out: Vec<Do>) {
        for what in out {
            match what {
                Do::Send(conn, record) => self.pass(Pass::Record(conn, record)),
                Do::Close { conn, blame } => self.pass(Pass::Closed(conn, blame)),
                Do::Seated(id) => {
                    self.seated = true;
                    note(&format!("\"{}\" (device {id}) watches the protected desktop", self.name(id)));
                }
                Do::Left(id) => {
                    (self.seated, self.screen, self.cards) = (false, None, Cards::default());
                    note(&format!("\"{}\" (device {id}) left", self.name(id)));
                }
                Do::Input(ask) => {
                    let at = self.screen.as_ref().map_or(RECT::default(), |s| s.at);
                    if self.screen.is_none() || !input::act(&ask, at) {
                        let out = self.hand.refused();
                        self.carry(out);
                    } else if let Ask::Answer(_, yes) = ask {
                        note(if yes { "The viewer pressed Yes in a permission prompt" } else { "The viewer pressed No in a permission prompt" });
                    }
                }
            }
        }
    }
    fn pass(&mut self, pass: Pass) {
        // The door gives up on a viewer after 10 seconds. So this full means that
        // something is wrong with the door, and both start anew.
        if self.out.try_send(pass).is_err() {
            note("The door takes nothing any more");
            std::process::exit(7);
        }
    }
}
