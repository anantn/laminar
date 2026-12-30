//! The desktop list. Only the reader waits for a stream, including its last line.
use super::{App, Computer, deck, session};
use anyhow::Result;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};

pub fn desktop() -> bool {
    cfg!(target_os = "linux") && !deck() && session().is_none()
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Launch {
    connect: Vec<String>,
    named: Option<String>,
    pub code: Option<String>,
    token: Option<String>,
}

impl Launch {
    pub fn new() -> Self {
        let args: Vec<_> = std::env::args().skip(1).collect();
        // An explicit address wins over a launcher's bare --computer.
        let named = session().or_else(|| {
            args.iter().find_map(|s| s.strip_prefix("--computer=").or(s.strip_prefix("--studio=")).map(str::to_owned))
                .or_else(|| args.iter().any(|s| s == "--computer" || s == "--studio").then(String::new))
        });
        Self {
            connect: args.iter().filter_map(|s| s.strip_prefix("--connect=")).flat_map(|s| s.split(',').map(str::to_owned)).collect(),
            named,
            code: args.iter().find_map(|s| s.strip_prefix("--code=").map(str::to_owned)),
            token: std::env::var("XDG_ACTIVATION_TOKEN").ok(),
        }
    }

    pub fn address(&self, hosts: &[Computer]) -> Option<String> {
        match self.named.as_deref()? {
            "" => Some(hosts.first()?.address.clone()),
            name => Some(name.into()),
        }
    }
}

#[derive(serde::Deserialize, Debug)]
#[serde(tag = "event", rename_all = "lowercase")]
enum Report {
    Connecting,
    Waking,
    Reconnecting,
    Connected,
    Login,
    #[serde(rename = "signed-in")]
    SignedIn,
    Code { code: String, seconds: u32 },
    Front,
    Behind,
    Ended { error: Option<String>, #[serde(default)] pair: bool },
}

#[derive(Default, PartialEq, Debug)]
pub enum State {
    #[default]
    Connecting,
    Waking,
    Streaming,
    Reconnecting,
    Code(String, Instant),
}

impl State {
    pub fn word(&self) -> &str {
        match self {
            Self::Connecting => tr!("Connecting…"),
            Self::Waking => tr!("Waking up… This may take a minute."),
            Self::Streaming => tr!("Connected"),
            Self::Reconnecting => tr!("Reconnecting…"),
            Self::Code(code, until) if *until > Instant::now() => code,
            Self::Code(..) => tr!("Connecting…"),
        }
    }

    pub fn button(&self) -> &'static str {
        match self {
            Self::Streaming | Self::Code(..) => tr!("Show session"),
            Self::Waking => tr!("Stop"),
            Self::Reconnecting => tr!("Reconnecting…"),
            Self::Connecting => tr!("Connecting…"),
        }
    }
}

#[derive(Default)]
struct Order(Vec<String>);
impl Order {
    fn focus(&mut self, address: &str) {
        self.0.retain(|a| a != address);
        self.0.push(address.into());
    }

    fn ended(&mut self, address: &str) -> bool {
        let was = self.last() == Some(address);
        self.0.retain(|a| a != address);
        was
    }

    fn last(&self) -> Option<&str> {
        self.0.last().map(String::as_str)
    }
}

struct Live {
    state: State,
    send: Sender<String>,
    pairing: bool,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    child: Option<Arc<Mutex<Child>>>,
}

enum News {
    Line(String, Report),
    Found(String),
}

pub enum Change {
    Refresh,
    Pair(String),
    Failed(String, String),
}

pub struct List {
    live: HashMap<String, Live>,
    order: Order,
    releasing: Option<String>,
    tx: Sender<News>,
    rx: Receiver<News>,
    pub errors: HashMap<String, String>,
}

impl Default for List {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { live: HashMap::new(), order: Order::default(), releasing: None, tx, rx, errors: HashMap::new() }
    }
}

impl App {
    // A closed list still passes focus between its streams. Keep pumping SDL
    // while hidden so the desktop can tell us about changes and ping the window.
    pub fn closed_list(&mut self) -> Option<Launch> {
        #[cfg(target_os = "linux")]
        if self.owner.is_some() && !self.streams.live.is_empty() {
            self.canvas.window_mut().hide();
            while !self.streams.live.is_empty() {
                while self.event().is_some() {}
                if super::instance::stopping() {
                    self.streams.close_all(Duration::from_secs(3));
                    break;
                }
                if let Some(next) = self.reopen() { return Some(next); }
                if let Ok(News::Line(address, event)) = self.streams.rx.recv_timeout(Duration::from_millis(100)) {
                    self.streams.line(address, event);
                }
            }
        }
        None
    }

    #[cfg(target_os = "linux")]
    pub fn reopen(&mut self) -> Option<Launch> {
        let mut launch = self.owner.as_ref()?.next()?;
        self.quit = false;
        let window = self.canvas.window_mut();
        window.show();
        if window.is_minimized() { window.restore(); }
        if launch.named.is_none() && launch.connect.is_empty()
            && !self.activation.as_ref().is_some_and(|d| d.activate(launch.token.take().unwrap_or_default()))
        {
            window.raise();
        }
        Some(launch)
    }

    pub fn launch(&mut self, hosts: &mut Vec<Computer>, selected: &mut usize, launch: Launch) {
        for name in &launch.connect {
            if let Some(i) = hosts.iter().position(|h| &h.address == name) {
                *selected = i;
                self.open(hosts, name, None);
            }
        }
        if let Some(address) = launch.address(hosts) {
            self.open(hosts, &address, launch.code.as_deref());
            *selected = hosts.iter().position(|h| h.address == address).unwrap_or(0);
        }
    }

    pub fn open(&mut self, hosts: &mut Vec<Computer>, address: &str, mut code: Option<&str>) {
        #[cfg(target_os = "linux")]
        if super::instance::stopping() { return; }
        if !hosts.iter().any(|h| h.address == address) {
            hosts.push(Computer { address: address.into(), ..Default::default() });
            code = code.or(Some(laminar_live::NEW_CODE));
        }
        #[cfg(target_os = "linux")]
        let token = self.activation.as_mut().and_then(|d| d.token());
        #[cfg(not(target_os = "linux"))]
        let token = None;
        if let Err(message) = self.streams.open(address, code, token) {
            self.streams.errors.insert(address.into(), tr!("Couldn’t connect: {message}", message = message));
        }
    }
}

impl List {
    pub fn state(&self, address: &str) -> Option<&State> {
        Some(&self.live.get(address)?.state)
    }

    pub fn find(&self, typed: String) {
        let tx = self.tx.clone();
        std::thread::spawn(move || { let _ = tx.send(News::Found(laminar_live::viewer::find(&typed))); });
    }

    fn open(&mut self, address: &str, code: Option<&str>, token: Option<String>) -> Result<()> {
        if let Some(live) = self.live.get(address) {
            let line = match live.state {
                State::Waking => "close".into(),
                _ => token.map_or_else(|| "show".into(), |t| format!("show {t}")),
            };
            let _ = live.send.send(line);
            return Ok(());
        }
        self.errors.remove(address);
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.arg(format!("--session={address}")).env("LAMINAR_LIST", "1");
        cmd.args(std::env::args().skip(1).filter(|a| {
            !matches!(a.as_str(), "--computer" | "--studio") && !["--computer=", "--studio=", "--connect=", "--code="].iter().any(|o| a.starts_with(o))
        }));
        if let Some(code) = code {
            cmd.arg(format!("--code={code}"));
        }
        cmd.env_remove("XDG_ACTIVATION_TOKEN");
        if let Some(token) = token {
            cmd.env("XDG_ACTIVATION_TOKEN", token);
        }
        let child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        self.follow(address, code.is_some(), child);
        Ok(())
    }

    fn follow(&mut self, address: &str, pairing: bool, mut child: Child) {
        let mut input = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in lines {
                if writeln!(input, "{line}").is_err() { break; }
            }
        });
        let child = Arc::new(Mutex::new(child));
        self.live.insert(address.into(), Live { state: State::Connecting, send, pairing, child: Some(child.clone()) });
        let (tx, address) = (self.tx.clone(), address.to_owned());
        std::thread::spawn(move || {
            let mut end = None;
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                match serde_json::from_str(&line) {
                    Ok(e @ Report::Ended { .. }) => end = Some(e),
                    Ok(e) => { let _ = tx.send(News::Line(address.clone(), e)); }
                    Err(_) => {}
                }
            }
            // Even after stdout closes, leave the child available to close_all.
            // Kill and reap through the same handle so a reused PID is safe.
            let ok = loop {
                let status = child.lock().unwrap().try_wait();
                match status {
                    Ok(Some(s)) => break s.success(),
                    Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                    Err(_) => break false,
                }
            };
            let _ = tx.send(News::Line(address, end.unwrap_or_else(|| Report::Ended {
                error: (!ok).then(|| tr!("Couldn’t connect").into()), pair: false,
            })));
        });
    }

    #[cfg(target_os = "linux")]
    fn close_all(&mut self, grace: Duration) {
        // Give every viewer time to send Leave. The reader reports Ended only
        // after the process exits. Ignore focus, pairing and new launches now.
        let until = Instant::now() + grace;
        for live in self.live.values() {
            let _ = live.send.send("close".into());
        }
        while !self.live.is_empty() && Instant::now() < until {
            let left = until.saturating_duration_since(Instant::now());
            if let Ok(News::Line(address, Report::Ended { .. })) = self.rx.recv_timeout(left) {
                self.live.remove(&address);
            }
        }
        for child in self.live.values().filter_map(|live| live.child.as_ref()) {
            let _ = child.lock().unwrap().kill();
        }
    }

    // The two pipes have independent readers. Give the latest window its turn
    // only once the old one has closed the mic and stopped sharing local copies.
    fn grant(&mut self) {
        self.releasing = None;
        if let Some(next) = self.order.last() {
            let _ = self.live[next].send.send("front".into());
        }
    }

    fn line(&mut self, address: String, event: Report) -> Option<Change> {
        match event {
            // The session verified the PC's first login key after connecting.
            Report::Login => return Some(Change::Refresh),
            Report::Front => {
                if self.order.last() == Some(&address) { return None; }
                if self.releasing.is_none() && let Some(prev) = self.order.last() {
                    self.releasing = Some(prev.into());
                    let _ = self.live[prev].send.send("behind".into());
                }
                self.order.focus(&address);
                if self.releasing.is_none() { self.grant(); }
            }
            Report::Behind => {
                if self.releasing.as_ref() == Some(&address) { self.grant(); }
            }
            Report::Ended { error, pair } => {
                let live = self.live.remove(&address)?;
                let front = self.order.ended(&address);
                if self.releasing.as_ref() == Some(&address) || front && self.releasing.is_none() {
                    self.grant();
                }
                if pair { return Some(Change::Pair(address)); }
                if let Some(error) = error {
                    if live.pairing { return Some(Change::Failed(address, error)); }
                    self.errors.insert(address, error);
                }
                return Some(Change::Refresh);
            }
            other => {
                let live = self.live.get_mut(&address)?;
                live.state = match other {
                    Report::Connecting | Report::Reconnecting if live.state == State::Waking => State::Waking,
                    // The greeter answered. The computer is already awake.
                    Report::Connecting | Report::SignedIn => State::Connecting,
                    Report::Reconnecting => State::Reconnecting,
                    Report::Waking => State::Waking,
                    Report::Code { code, seconds } => State::Code(code, Instant::now() + Duration::from_secs(seconds.into())),
                    Report::Connected => {
                        live.state = State::Streaming;
                        live.pairing = false;
                        return Some(Change::Refresh);
                    }
                    _ => unreachable!(),
                };
            }
        }
        None
    }

    pub fn poll(&mut self) -> Option<Change> {
        while let Ok(news) = self.rx.try_recv() {
            match news {
                News::Found(address) => return Some(Change::Pair(address)),
                News::Line(address, event) => if let Some(change) = self.line(address, event) { return Some(change); },
            }
        }
        None
    }

    pub fn refresh(&self, hosts: &mut Vec<Computer>, path: &std::path::Path, selected: &mut usize) -> Result<()> {
        let mut saved = super::load(path)?;
        let at = hosts.get(*selected);
        // Keep rows still under the pointer, including other computers still pairing.
        for h in hosts.iter() {
            if self.live.contains_key(&h.address) && !saved.iter().any(|c| c.address == h.address) {
                saved.push(h.clone());
            }
        }
        saved.sort_by_key(|h| hosts.iter().position(|old| old.address == h.address).unwrap_or(usize::MAX));
        *selected = saved.iter().position(|h| at.is_some_and(|old| old.address == h.address)).unwrap_or(0);
        *hosts = saved;
        Ok(())
    }

    pub fn preview(&mut self, hosts: &[Computer], screen: &str) {
        for (i, h) in hosts.iter().enumerate() {
            let state = match (screen, i) {
                ("streaming", 0 | 1) => State::Streaming,
                ("connecting", 0) => State::Connecting,
                ("waking", 0) => State::Waking,
                _ => continue,
            };
            self.live.insert(h.address.clone(), Live { state, send: mpsc::channel().0, pairing: false, child: None });
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn stopping_closes_every_stream_and_kills_only_the_one_that_stays() -> Result<()> {
    use std::os::unix::process::ExitStatusExt;
    let mut list = List::default();
    let mut start = |address, script: &str| -> Result<_> {
        let child = Command::new("sh").args(["-c", script]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        list.follow(address, false, child);
        Ok(list.live[address].child.clone().unwrap())
    };
    let streaming = start("a", r#"read line && test "$line" = close"#)?;
    let connecting = start("b", r#"read line && test "$line" = close"#)?;
    // Even an Ended line and EOF aren't proof that the process exited.
    let stuck = start("c", r#"echo '{"event":"ended"}'; exec sleep 5 >&-"#)?;
    list.line("a".into(), Report::Connected);
    list.close_all(Duration::from_millis(500));
    assert!(streaming.lock().unwrap().wait()?.success());
    assert!(connecting.lock().unwrap().wait()?.success());
    assert_eq!(stuck.lock().unwrap().wait()?.signal(), Some(libc::SIGKILL));
    Ok(())
}

#[test]
fn a_verified_login_key_refreshes_the_computer_page() {
    let event = serde_json::from_str(r#"{"event":"login","address":"pc"}"#).unwrap();
    assert!(matches!(List::default().line("pc".into(), event), Some(Change::Refresh)));
}

#[test]
fn focus_and_retries_follow_the_lines_from_each_process() {
    let mut list = List::default();
    let mut add = |a: &str| {
        let (send, rx) = mpsc::channel();
        list.live.insert(a.into(), Live { send, state: State::Connecting, pairing: false, child: None });
        rx
    };
    let (a, b, c) = (add("a"), add("b"), add("c"));
    let mut line = |a: &str, text: &str| {
        list.line(a.into(), serde_json::from_str(text).unwrap());
        list.state(a).map(|s| s.word().to_owned()).unwrap_or_default()
    };
    assert_eq!(line("a", r#"{"event":"code","code":"0123","seconds":180,"ssh":{}}"#), "0123");
    line("a", r#"{"event":"connecting"}"#);
    let waking = line("a", r#"{"event":"waking"}"#);
    assert_eq!(line("a", r#"{"event":"reconnecting","cause":"silent"}"#), waking);
    assert_eq!(line("a", r#"{"event":"signed-in"}"#), tr!("Connecting…"));
    assert_eq!(line("a", r#"{"event":"connected","name":"a"}"#), "Connected"); // English
    line("a", r#"{"event":"front"}"#);
    for (old, next) in [("a", "b"), ("b", "a"), ("a", "c")] {
        line(next, r#"{"event":"front"}"#);
        line(next, r#"{"event":"front"}"#);
        line(old, r#"{"event":"behind"}"#);
    }
    line("b", r#"{"event":"ended","error":"lost"}"#);
    line("c", r#"{"event":"ended","error":null,"pair":false}"#);
    assert_eq!(a.try_iter().collect::<Vec<_>>(), ["front", "behind", "front", "behind", "front"]);
    assert_eq!(b.try_iter().collect::<Vec<_>>(), ["front", "behind"]);
    assert_eq!(c.try_iter().collect::<Vec<_>>(), ["front"]);
    assert_eq!(list.errors["b"], "lost");
}

#[test]
fn showing_or_stopping_a_stream_never_opens_another() {
    let mut list = List::default();
    let (send, rx) = mpsc::channel();
    list.live.insert("one".into(), Live { send, state: State::Streaming, pairing: false, child: None });
    list.open("one", None, Some("token".into())).unwrap();
    list.open("one", None, None).unwrap();
    list.line("one".into(), Report::Waking);
    list.open("one", None, None).unwrap();
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["show token", "show", "close"]);
    assert_eq!(list.live.len(), 1);
    let end = serde_json::from_str(r#"{"event":"ended","pair":true,"error":"forgotten"}"#).unwrap();
    assert!(matches!(list.line("one".into(), end), Some(Change::Pair(a)) if a == "one"));
    assert!(list.live.is_empty());
}

#[test]
fn only_the_latest_window_gets_the_mic_after_release_or_exit() {
    let mut list = List::default();
    let mut add = |address: &str| {
        let (send, rx) = mpsc::channel();
        list.live.insert(address.into(), Live { send, state: State::Streaming, pairing: false, child: None });
        rx
    };
    let (a, b, c) = (add("a"), add("b"), add("c"));
    for address in ["a", "b", "c"] { list.line(address.into(), Report::Front); }
    assert_eq!(a.try_iter().collect::<Vec<_>>(), ["front", "behind"]);
    assert!(b.try_recv().is_err() && c.try_recv().is_err());
    list.line("a".into(), Report::Behind);
    assert_eq!(c.try_recv().unwrap(), "front");
    list.line("b".into(), Report::Front);
    assert_eq!(c.try_recv().unwrap(), "behind");
    assert!(b.try_recv().is_err());
    list.line("c".into(), Report::Ended { error: None, pair: false });
    assert_eq!(b.try_recv().unwrap(), "front");
}
