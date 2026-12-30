//! The hand: in the session that is on the screen, on Winlogon's desktop and
//! no other. laminar_locked::hand decides, this does.
use crate::{
    input,
    screen::{self, Asker, Cards, Screen},
};
use laminar_keeper::{
    KEY, grants, pipes, win, desk::{self, Display, Order, Process},
    win::{Handle, Person, home, note, person},
};
use laminar_locked::{
    door::Pass,
    hand::{Do, Hand},
    line::Key,
    say::{Input, Kind},
};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle},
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

pub fn run(keeper: &str, from: &str, to: &str, request: &str, reply: &str) -> i32 {
    let (Some(request), Some(reply)) = (take(keeper, request), take(keeper, reply)) else { return 2 };
    let (Some(from), Some(to)) = (take(keeper, from), take(keeper, to)) else { return 2 };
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
    let Some(key) = fs::read(home().join(KEY)).ok().and_then(|k| Key::load(&k).ok()) else {
        note("The key can't be read");
        return 5;
    };
    let Ok(list) = grants(&home()) else {
        note("Can't read prompt approvals");
        return 5;
    };
    let person = person(session);
    let sid = match &person {
        Person::Nobody => None,
        Person::This(who) => Some(who.clone()),
        Person::Unknown => {
            note("Windows doesn't say who is signed in, so nobody is let in");
            return 6;
        }
    };
    let mut hand = Hand::new(key);
    hand.windows(&list, sid.as_deref(), laminar_keeper::paired::devices(&person).unwrap_or_default());
    let names = list.entries().map(|(id, name)| (id, name.to_owned())).collect();

    let (out, told) = pipes::connect(from, to);
    let mut watch = Watch {
        hand, out, names, desk, session, person, screen: None, cards: Cards::default(),
        blind: None, which: None, viewer: String::new(), seated: false, start: Instant::now(),
        request, reply, arm: None, retry: 0, serving: None, noted: HashSet::new(),
    };
    let mut ticked = Instant::now();
    loop {
        match told.recv_timeout(if watch.seated { LOOK } else { Duration::from_millis(500) }) {
            Ok(pass) => {
                if !watch.hand.desk() { watch.same(); }
                watch.look();
                if watch.seated && let Some(screen) = &watch.screen {
                    watch.hand.unsent(screen.waiting());
                }
                let now = watch.now();
                let mut order = None;
                let out = match pass {
                    Pass::Record(conn, record) => watch.hand.receive(conn, &record, now,
                        |s, t, i| order = Some((s, t, i))),
                    other => pipes::hear(&mut watch.hand, other, now),
                };
                watch.carry(out);
                if let Some((s, t, i)) = order { watch.send(s, t, i); }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // The door has gone, or said something no door of ours says.
            Err(mpsc::RecvTimeoutError::Disconnected) => watch.over(),
        }
        if ticked.elapsed() > Duration::from_secs(1) {
            ticked = Instant::now();
            watch.same();
            let paired = laminar_keeper::paired::devices(&watch.person).unwrap_or_default();
            let out = watch.hand.windows(&list, sid.as_deref(), paired);
            watch.carry(out);
            let out = watch.hand.tick(watch.now());
            watch.carry(out);
        }
        watch.paint();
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

struct Watch {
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
    viewer: String,
    seated: bool,
    start: Instant,
    request: File,
    reply: File,
    retry: u64,
    arm: Option<Arm>,
    serving: Option<(u32, String)>,
    /// The programs that the event log already names for this connection.
    noted: HashSet<String>,
}
impl Watch {
    fn over(&self) -> ! {
        if self.seated { note(&format!("{} left", self.viewer)); }
        std::process::exit(0)
    }
    /// Another session on the screen, or another person in this one: over. The
    /// keeper starts a new hand for them.
    fn same(&self) {
        // Safety: it only reads a number.
        if unsafe { WTSGetActiveConsoleSessionId() } != self.session || win::person(self.session) != self.person {
            self.over();
        }
    }
    fn approved(&self, grant: &laminar_locked::allow::Prompt) {
        self.same();
        // The keeper also watches prompts.json, but its notification can be late.
        let folder = home();
        if !grants(&folder).is_ok_and(|list| list.prompts().contains(grant))
            || !laminar_keeper::paired::snapshot(&folder, &grant.owner)
                .is_ok_and(|list| list.iter().any(|p| p.key == grant.key)) {
            self.over();
        }
    }
    fn safe(&self) -> bool {
        if let Some(grant) = self.hand.prompt() {
            self.approved(grant);
            return self.same_prompt();
        }
        if !self.hand.paired() { return false; }
        self.same();
        screen::login(self.session, self.person != Person::Nobody, self.which)
    }
    fn same_prompt(&self) -> bool {
        screen::protected() && screen::asker(self.desk, true).is_some_and(|a| {
            a.kind == Kind::Prompt && self.which == Some((a.window.0 as usize, a.process))
        })
    }
    fn awake(&self) -> bool {
        !self.hand.paired() || self.which.is_some_and(|(window, _)| screen::awake(window))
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
        if self.hand.desk() && screen::active("Default") {
            self.screen = None;
            self.which = None;
            self.blind = None;
            self.ordinary();
            return None;
        }
        // Discard the duplication before sampling if a prompt has begun.
        if self.screen.is_some() && !self.safe() { self.screen = None; }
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
        if self.seated && self.hand.paired() && asker.is_some_and(|a| a.kind == Kind::Lock) && !screen::clear(self.session) {
            let n = screen::decline_waiting(self.session);
            if n > 0 { note(&format!("{} opened the lock screen. {n} permission prompt(s) waiting behind it were declined", self.viewer)); }
        }
        if self.hand.paired() && !screen::login(self.session, self.person != Person::Nobody, asker.map(|a| (a.window.0 as usize, a.process))) {
            asker = None;
        }
        // Keep the actual protected kind for seat arbitration, but never
        // open a lock picture for a prompt or Desk seat.
        let protected = asker;
        if self.hand.prompt().is_some() {
            asker = asker.filter(|a| a.kind == Kind::Prompt);
        }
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
        let there = asker.or(protected.filter(|a| self.hand.desk() && a.kind != Kind::Prompt))
            .map(|a| (a.kind, a.process as u64));
        let size = self.screen.as_ref().map_or((1, 1), |s| s.size());
        let now = self.now();
        let out = self.hand.look(there, size, switched, now);
        self.change("");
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
            // Checked after the picture was taken and before it is sealed:
            // a sealed record can't be dropped without a gap. A prompt that
            // closes just now ends its picture, not the connection.
            if !self.safe() {
                self.screen = None;
                return;
            }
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
                    // Its name is in a file that the person's own programs can write.
                    self.viewer = if self.hand.paired() { "A paired device".into() } else { format!("\"{}\" (device {id})", self.name(id)) };
                    self.seated = true;
                    self.noted.clear();
                    if self.hand.desk() {
                        self.retry = 0;
                        note(&format!("{} connected for administrator access", self.viewer));
                    } else { note(&format!("{} watches the protected desktop", self.viewer)); }
                }
                Do::Left(_) => {
                    self.change("");
                    self.arm = None;
                    (self.seated, self.screen, self.cards) = (false, None, Cards::default());
                    note(&format!("{} left", self.viewer));
                }
                Do::Input(ask) => {
                    let at = self.screen.as_ref().map_or(RECT::default(), |s| s.at);
                    let prompt = !self.hand.paired() && self.same_prompt();
                    let answer = if prompt {
                        self.which.and_then(|(_, pid)| screen::answer(pid, &ask, at))
                    } else { None };
                    let sent = self.screen.is_some() && input::act(&ask, at, || self.awake(), || self.safe() && (!prompt || self.same_prompt()));
                    if let Some(answer) = answer {
                        let how = if sent { "sent" } else { "tried to send" };
                        note(&format!("{} {how} {answer} in a permission prompt", self.viewer));
                    }
                    if !sent {
                        // A failed last check invalidates even a screen that came straight back.
                        if self.hand.paired() {
                            self.screen = None;
                            let gone = self.hand.look(None, (1, 1), true, self.now());
                            self.carry(gone);
                        }
                        let out = self.hand.refused();
                        self.carry(out);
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

struct Arm {
    from: File,
    to: File,
    processes: [u32; 2],
    display: Option<Display>,
    checked: Option<u64>,
}

impl Arm {
    fn report(&mut self) -> laminar_keeper::Done<Option<u32>> {
        let mut b = [0; 8];
        self.from.read_exact(&mut b)?;
        let (front, over) = b.split_at(4);
        let pair = [u32::from_le_bytes(front.try_into()?), u32::from_le_bytes(over.try_into()?)];
        if pair[0] == u32::MAX { return Ok(Some(pair[1])); }
        self.processes = pair;
        Ok(None)
    }
    fn reports(&mut self) -> laminar_keeper::Done {
        use windows::Win32::System::Pipes::PeekNamedPipe;
        let mut n = 0;
        unsafe { PeekNamedPipe(HANDLE(self.from.as_raw_handle()), None, 0, None, Some(&mut n), None)? };
        for _ in 0..n / 8 { self.report()?; }
        Ok(())
    }
    // Only one checked order in flight. Never build up a queue of presses
    // that might still run after the host has withdrawn control.
    fn send(&mut self, order: Order) -> laminar_keeper::Done<bool> {
        let number = order.0;
        self.to.write_all(&order.write())?;
        loop {
            if let Some(sent) = self.report()? { return Ok(sent == number); }
        }
    }
}

impl Watch {
    fn start_arm(&mut self) -> Option<Arm> {
        use windows::Win32::System::Threading::SetEvent;
        let mut b = [0; 16];
        // The keeper, not the arm, put these handles in this process.
        unsafe { SetEvent(HANDLE(self.request.as_raw_handle())) }.ok()?;
        self.reply.read_exact(&mut b).ok()?;
        let end = |bytes: &[u8]| {
            let raw = u64::from_le_bytes(bytes.try_into().ok()?);
            (raw != 0).then(|| unsafe { File::from_raw_handle(raw as _) })
        };
        Some(Arm { from: end(&b[..8])?, to: end(&b[8..])?, processes: [0; 2], display: None, checked: None })
    }

    fn ordinary(&mut self) {
        let now = self.now();
        let Some(grant) = self.hand.prompt() else { return };
        let check = self.arm.as_ref().and_then(|a| a.checked).is_none_or(|at| now >= at + 250);
        let mut display = self.arm.as_ref().and_then(|a| a.display);
        if check {
            self.approved(grant);
            display = laminar_keeper::paired::session(&home(), grant).ok();
        }
        if display.is_none() { self.arm = None; }
        if self.arm.is_none() && display.is_some() && now >= self.retry {
            self.retry = now + 1000;
            self.arm = self.start_arm();
            // Creation can take time. No cached check from before it.
            if self.arm.is_some() { return; }
        }
        if let Some(arm) = &mut self.arm && arm.reports().is_err() { self.arm = None; }
        let mut switched = false;
        let mut found = None;
        if let Some(arm) = &mut self.arm {
            switched = arm.display != display;
            arm.display = display;
            if check { arm.checked = Some(now); }
            if display.is_some() { found = desk::window(self.session, arm.processes, process); }
        }
        let name = found.as_ref().map_or("", |(_, n)| n.as_str());
        let control = display.is_some() && self.arm.is_some();
        let out = self.hand.window(found.as_ref().map(|p| p.0), name, control, switched, self.now());
        self.change(name);
        self.carry(out);
    }

    fn change(&mut self, name: &str) {
        let next = self.hand.serving().map(|(n, _)| n);
        if next == self.serving.as_ref().map(|s| s.0) { return; }
        if self.serving.take().is_some() {
            if let Some(arm) = &mut self.arm {
                let _ = arm.to.write_all(&[0; desk::SIZE]);
                arm.checked = None;
            }
        }
        self.serving = next.map(|n| (n, laminar_locked::allow::shown(&laminar_locked::allow::name(name))));
    }

    fn send(&mut self, number: u32, target: laminar_locked::hand::Target, input: Input) {
        // Hand has already counted this word. In particular it has counted
        // the last up. Don't change windows until that up has gone out.
        let Some(grant) = self.hand.prompt() else { return };
        let display = self.arm.as_ref().and_then(|a| a.display);
        let acts = !matches!(input, Input::Place(..) | Input::Step(..) | Input::Held(_)) && !desk::release(&input);
        if !matches!(input, Input::Place(..) | Input::Step(..)) {
            self.approved(grant);
            if laminar_keeper::paired::session(&home(), grant).ok() != display {
                let out = self.hand.window(None, "", false, true, self.now());
                self.change("");
                self.carry(out);
                return;
            }
        }
        if let (Some(arm), Some(display)) = (&mut self.arm, display)
            && self.hand.serving().is_some_and(|(s, _)| s == number)
            && (desk::release(&input) || screen::active("Default"))
            && arm.send(Order(number, target, input, display)).unwrap_or(false) {
            if acts && let Some((_, name)) = &self.serving && !self.noted.contains(name) {
                note(&format!("{} controls {name}", self.viewer));
                self.noted.insert(name.clone());
            }
            return;
        }
        let out = self.hand.refused();
        self.carry(out);
    }
}

fn process(pid: u32) -> Option<Process> {
    use windows::{core::PWSTR, Win32::{
        Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation,
            TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel, TokenSessionId},
        System::Threading::{OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    }};
    // Read the image path and both token properties from this process
    // handle. Never open the image or load its resources as SYSTEM.
    unsafe {
        let p = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut token = HANDLE::default();
        OpenProcessToken(p.0, TOKEN_QUERY, &mut token).ok()?;
        let token = Handle(token);
        let (mut session, mut n) = (0u32, 0);
        GetTokenInformation(token.0, TokenSessionId, Some((&raw mut session).cast()), 4, &mut n).ok()?;
        let mut buf = [0u64; 32];
        GetTokenInformation(token.0, TokenIntegrityLevel, Some(buf.as_mut_ptr().cast()), size_of_val(&buf) as u32, &mut n).ok()?;
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let level = *GetSidSubAuthority(sid, (*GetSidSubAuthorityCount(sid)).checked_sub(1)?.into());
        let mut path = [0u16; 1024];
        n = path.len() as u32;
        QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut n).ok()?;
        Some(Process { session, level, path: String::from_utf16(&path[..n as usize]).ok()? })
    }
}
