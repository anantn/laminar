//! This computer. Only the package on a Linux desktop can start sharing.
use laminar_live::share::{Command, Device, Dictation, Page, Status};
use std::{
    path::Path,
    process::{Command as Run, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

const PROGRAM: &str = "/usr/bin/laminar";
pub const LICENCE: &str = "https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/";

pub fn browser_note(page: &Page) -> Option<String> {
    if !page.url.is_empty() { return None; }
    Some(match page.why.as_str() {
        "" => return None,
        "missing" => tr!("Install Tailscale on this computer.").into(),
        "tailscale" => tr!("Sign in to Tailscale and share over Tailscale.").into(),
        "https" => tr!("Turn on HTTPS certificates in Tailscale settings.").into(),
        "account" => tr!("Can’t identify this computer’s Tailscale account.").into(),
        "port" => tr!("Port {port} isn’t available on this computer.", port = page.port),
        _ => tr!("Can’t open the page over Tailscale. Retrying…").into(),
    })
}

pub fn browser_link(page: &Page) -> bool {
    page.url.is_empty() && !page.why.is_empty() && page.link.starts_with("https://login.tailscale.com/")
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choices {
    pub lan: bool,
    pub browser: bool,
    pub login: Option<bool>,
}

fn choices(line: &str) -> Option<Choices> {
    let mut fields = line.split_whitespace();
    let lan = match fields.next()? { "all" => true, "tailscale" => false, _ => return None };
    let browser = match fields.next()? { "on" => true, "off" => false, _ => return None };
    let login = match fields.next()? { "on" => Some(true), "off" => Some(false), "-" => None, _ => return None };
    fields.next().is_none().then_some(Choices { lan, browser, login })
}

#[derive(Clone, Copy)]
pub enum Change {
    Networks(bool),
    Browser(bool),
    Login(bool),
    Ask,
}

impl Change {
    fn args(self) -> Vec<&'static str> {
        match self {
            Self::Networks(lan) => vec!["networks", if lan { "all" } else { "tailscale" }],
            Self::Browser(on) => vec!["browser", if on { "on" } else { "off" }],
            Self::Login(on) => vec!["sign-in", if on { "on" } else { "off" }],
            Self::Ask => vec!["ask"],
        }
    }
}

pub fn dictation_note(d: &Dictation) -> String {
    let mb = |bytes: u64| tr!("{size} MB", size = bytes.saturating_add(500_000) / 1_000_000);
    let size = mb(if d.total > 0 { d.total } else { 541_000_000 });
    match d.state.as_str() {
        "downloading" => tr!("Downloading speech model: {have} of {size}", have = mb(d.have), size = size),
        "ready" => tr!("Recordings are never saved.").into(),
        "failed" if !d.why.is_empty() => laminar_live::texts::said(&d.why),
        "failed" => format!("{} {}", tr!("Couldn’t download the speech model."), tr!("Turn dictation on to try again.")),
        _ if d.total > 0 && d.have >= d.total => tr!("The speech model is still on this computer ({size}).", size = size),
        _ => tr!("Downloads a {size} speech model from NVIDIA ([license]).", size = size),
    }
}

fn ago(days: i64, d: sdl3::sys::time::SDL_DateTime, twelve: bool) -> String {
    let hour = if twelve { (d.hour + 11) % 12 + 1 } else { d.hour };
    let time = format!("{hour}:{:02}", d.minute);
    let time = match (twelve, d.hour < 12) {
        (true, true) => tr!("{time} AM", time = time),
        (true, false) => tr!("{time} PM", time = time),
        _ => time,
    };
    match days {
        0 => tr!("Today at {t}", t = time),
        1 => tr!("Yesterday at {t}", t = time),
        _ => {
            let months = [
                tr!("Jan"), tr!("Feb"), tr!("Mar"), tr!("Apr"), tr!("May"), tr!("Jun"),
                tr!("Jul"), tr!("Aug"), tr!("Sep"), tr!("Oct"), tr!("Nov"), tr!("Dec"),
            ];
            let date = format!("{} {}", d.day, months[d.month as usize - 1]);
            tr!("{mmm} at {t}", mmm = date, t = time)
        }
    }
}

fn full_package(program: bool, flatpak: bool) -> bool {
    program && !flatpak
}

#[derive(Debug, PartialEq)]
enum Service { Off, Enabled, Running }

/// Why the host says nothing yet, from its own log.
#[derive(Clone, Debug, PartialEq)]
pub enum Quiet { Starting, Asking, Refused, Tailscale, Failed(String) }

/// `failed`: it stopped by itself, and may be about to start again.
fn quiet(log: &str, failed: bool) -> Quiet {
    if failed {
        if log.trim_end().ends_with("refused at the computer") { return Quiet::Refused; }
        return Quiet::Failed(log.lines().rfind(|l| !l.trim().is_empty() && !l.starts_with("laminar-source")).unwrap_or_default().trim().into());
    }
    if !log.contains("listening on") {
        if log.contains("Waiting for a yes") { return Quiet::Asking; }
        if log.contains("Waiting for Tailscale") || log.contains("Can't listen on 100.") { return Quiet::Tailscale; }
    }
    Quiet::Starting
}

fn service_state(properties: &str) -> Service {
    let mut state = Service::Off;
    for line in properties.lines() {
        match line {
            "ActiveState=active" | "ActiveState=reloading" => return Service::Running,
            "UnitFileState=enabled" | "UnitFileState=enabled-runtime" | "ActiveState=activating" => state = Service::Enabled,
            _ => {}
        }
    }
    state
}

fn value<'a>(properties: &'a str, key: &str) -> &'a str {
    properties.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).unwrap_or_default()
}

/// The service, its run, and why that run is quiet. `silent`: the host doesn't answer.
type Checked = (Service, String, Quiet, Option<Choices>);
fn service(turn: Option<bool>, silent: bool, page: bool, previous: Option<String>) -> Option<Checked> {
    if let Some(on) = turn {
        let output = Run::new(PROGRAM).arg(if on { "on" } else { "off" }).output();
        return output.ok()?.status.success().then_some((if on { Service::Enabled } else { Service::Off }, String::new(), Quiet::Starting, None));
    }
    let output = Run::new("systemctl")
        .args(["--user", "show", "-p", "UnitFileState,ActiveState,SubState,InvocationID", "laminar.service"]).output().ok()?;
    if !output.status.success() { return None; }
    let said = String::from_utf8_lossy(&output.stdout);
    let state = service_state(&said);
    let run = value(&said, "InvocationID").to_owned();
    let failed = state != Service::Off && (value(&said, "ActiveState") == "failed" || value(&said, "SubState") == "auto-restart");
    let why = if (failed || silent) && !run.is_empty() {
        let log = Run::new("journalctl")
            .args(["--user", "-o", "cat", "-n", "50", &format!("_SYSTEMD_INVOCATION_ID={run}")]).output().ok()?;
        quiet(&String::from_utf8_lossy(&log.stdout), failed)
    } else { Quiet::Starting };
    // Source the user's shell settings once per visit and when sharing restarts.
    let settings = if page && previous.as_ref() != Some(&run) {
        Run::new(PROGRAM).arg("--choices").output().ok().filter(|o| o.status.success())
            .and_then(|o| choices(&String::from_utf8_lossy(&o.stdout)))
    } else { None };
    Some((state, run, why, settings))
}

// Each connection has its own queues. Never send a code to a replacement host.
struct Link {
    send: Sender<Command>,
    read: Receiver<Option<Status>>,
}

impl Link {
    fn dial() -> Self {
        let (send, commands) = mpsc::channel();
        let (post, read) = mpsc::channel();
        thread::spawn(move || {
            #[cfg(unix)]
            {
                use laminar_live::share::{Client, default_path};
                let Ok(path) = default_path() else { return };
                let Ok(mut client) = Client::dial(&path, move |st| { let _ = post.send(st); }) else { return };
                for command in commands {
                    if client.send(&command).is_err() { break; }
                }
            }
            #[cfg(not(unix))]
            drop((post, commands));
        });
        Self { send, read }
    }
}

/// Whether this host has the switch for new devices. Older ones say only that they are ready.
pub fn settles(st: &Status) -> bool {
    !st.name.is_empty()
}

/// On and reachable, and nothing has ever paired: the page says how it goes on.
pub fn first(st: &Status) -> bool {
    st.devices.is_empty() && st.requests.is_empty() && !st.addresses.is_empty() && (st.allow_pairing || !settles(st))
}

pub struct Share {
    pub desktop: bool,
    pub full: bool,
    pub update: Option<String>,
    updates: Receiver<Option<String>>,
    pub status: Option<Status>,
    pub received: Instant,
    pub error: &'static str,
    pub changing: Option<bool>,
    pub choices: Option<Choices>,
    applying: Option<(Change, thread::JoinHandle<Option<i32>>)>,
    disconnecting: Option<(Instant, bool)>,
    pub restarting: Option<(Instant, Status)>,
    pub code: Option<(u32, String)>,
    pub copied: Option<(String, Instant)>,
    preview: bool,
    open: bool,
    service: Service,
    run: String,
    pub quiet: Quiet,
    check: Option<thread::JoinHandle<Option<Checked>>>,
    check_failed: bool,
    look: Instant,
    retry: Instant,
    link: Option<Link>,
}

impl Share {
    pub fn new() -> Self {
        let screen = std::env::args().find_map(|a| a.strip_prefix("--ui-screen=").map(str::to_owned)).unwrap_or_default();
        let preview = super::screenshot() || screen.starts_with("share-") || screen == "settings-update";
        let desktop = super::streams::desktop() || (preview && !super::deck() && super::session().is_none());
        let full = desktop && if preview { screen != "share-package" }
            else { full_package(Path::new(PROGRAM).is_file(), Path::new("/.flatpak-info").exists()) };
        let (send, updates) = mpsc::channel();
        if full && !preview && !cfg!(test) && std::env::var_os("FLATPAK_ID").is_none()
            && std::env::var_os("LAMINAR_NO_UPDATE_CHECK").is_none_or(|v| v.is_empty())
            && Path::new("/usr/lib/laminar/version").is_file()
        {
            // The package reads laminar.conf and compares the feed with its own version.
            thread::spawn(move || loop {
                if let Ok(out) = Run::new(PROGRAM).arg("--newer").output() && out.status.success() {
                    let version = String::from_utf8_lossy(&out.stdout);
                    let version = version.trim();
                    if send.send((!version.is_empty()).then(|| version.to_owned())).is_err() { break; }
                }
                thread::sleep(Duration::from_hours(24));
            });
        }
        let now = Instant::now();
        let mut page = Self {
            update: None, updates,
            desktop, full, preview, open: false, status: None, received: now, error: "", changing: None,
            choices: None, applying: None, disconnecting: None, restarting: None,
            code: None, copied: None, service: Service::Off,
            run: String::new(), quiet: Quiet::Starting, check: None, check_failed: false, look: now, retry: now, link: None,
        };
        if desktop && preview { page.example(&screen); }
        // The first page depends on whether this computer is shared: a few milliseconds, or go on without.
        if full && !preview && !cfg!(test) {
            let first = thread::spawn(|| service(None, false, false, None));
            while !first.is_finished() && now.elapsed().as_millis() < 300 { thread::sleep(Duration::from_millis(1)); }
            page.check = Some(first);
        }
        page
    }

    pub fn on(&self) -> bool {
        self.changing.unwrap_or(self.service != Service::Off || self.status.is_some())
    }

    pub fn summary(&self) -> String {
        match &self.status {
            Some(Status { viewer: Some(v), .. }) => tr!("Sharing with {device}", device = v),
            Some(st) if st.addresses.is_empty() => tr!("Unreachable").into(),
            Some(_) => tr!("Sharing").into(),
            None if self.tailscale_wait() => tr!("Unreachable").into(),
            None if self.on() && matches!(self.quiet, Quiet::Refused | Quiet::Failed(_)) => tr!("Couldn’t start").into(),
            None if self.on() => tr!("Starting…").into(),
            None => tr!("Not sharing").into(),
        }
    }

    /// The line under the switch.
    pub fn line(&self) -> String {
        if self.restarting.is_some() { return tr!("Restarting sharing…").into(); }
        if matches!(self.applying, Some((Change::Login(_), _))) { return tr!("Waiting for permission…").into(); }
        if self.tailscale_wait() { return tr!("Start Tailscale or share on local networks.").into(); }
        match &self.status {
            Some(Status { viewer: Some(v), stats, .. }) if stats.is_empty() => v.clone(),
            Some(Status { viewer: Some(v), stats, .. }) => format!("{v} · {stats}"),
            Some(st) if st.addresses.is_empty() => tr!("Connect this computer to a network.").into(),
            Some(_) => tr!("No device connected").into(),
            None if self.on() && matches!(self.quiet, Quiet::Refused | Quiet::Failed(_)) => tr!("Couldn’t start").into(),
            None if self.on() => tr!("Starting…").into(),
            None => tr!("Use this computer from other devices.").into(),
        }
    }

    pub fn seen(&self, device: &Device) -> String {
        use sdl3::sys::time::*;
        if device.live { return tr!("Connected").into(); }
        let never = tr!("Not connected yet");
        let Some(then) = device.last_seen else { return never.into() };
        let now = if self.preview { 2 * 86400 } else {
            std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs())
        };
        let local = |seconds: u64| {
            let ticks = i64::try_from(seconds).ok()?.checked_mul(1_000_000_000)?;
            let mut d = SDL_DateTime::default();
            unsafe { SDL_TimeToDateTime(ticks, &mut d, !self.preview) }.then_some(d)
        };
        let (Some(today), Some(date)) = (local(now), local(then)) else { return never.into() };
        // The two midnights can have different UTC offsets.
        let day = |t: u64, d: &SDL_DateTime| (t as i64 + i64::from(d.utc_offset)).div_euclid(86400);
        let mut format = SDL_TIME_FORMAT_24HR;
        if !self.preview {
            unsafe { SDL_GetDateTimeLocalePreferences(std::ptr::null_mut(), &mut format) };
        }
        ago(day(now, &today) - day(then, &date), date, format == SDL_TIME_FORMAT_12HR)
    }

    pub fn turn(&mut self, on: bool) {
        if self.preview || !self.full || self.busy() { return; }
        self.error = "";
        self.check_failed = false;
        self.changing = Some(on);
        self.quiet = Quiet::Starting;
        self.check = Some(thread::spawn(move || service(Some(on), false, false, None)));
    }

    pub fn tailscale_wait(&self) -> bool {
        self.on() && match &self.status {
            Some(st) => st.addresses.is_empty() && (st.waiting == "tailscale" ||
                st.waiting == "address" && self.choices.is_some_and(|c| !c.lan)),
            None => self.quiet == Quiet::Tailscale && self.choices.is_some_and(|c| !c.lan),
        }
    }

    pub fn busy(&self) -> bool {
        self.changing.is_some() || self.applying.is_some() || self.disconnecting.is_some() || self.restarting.is_some()
    }

    pub fn login(&self) -> Option<bool> {
        let on = self.choices?.login?;
        Some(if let Some((Change::Login(turn), _)) = self.applying { turn } else { on })
    }

    pub fn change(&mut self, what: Change) {
        if self.preview || !self.full || self.busy() { return; }
        if !matches!(what, Change::Ask) {
            let Some(c) = self.choices else { return };
            if let Change::Networks(lan) = what
                && lan == c.lan
            {
                return;
            }
        }
        if let Change::Login(on) = what && self.status.as_ref().is_some_and(|st| st.viewer.is_some()) {
            self.send(Command::Disconnect);
            self.disconnecting = Some((Instant::now(), on));
            return;
        }
        self.error = "";
        self.check = None;
        if matches!(what, Change::Networks(_) | Change::Browser(_)) && self.service != Service::Off
        {
            self.restarting = self.status.clone().map(|st| (Instant::now(), st));
        }
        let job = thread::spawn(move || {
            Run::new(PROGRAM).args(what.args()).stdin(Stdio::null()).output().ok()?.status.code()
        });
        self.applying = Some((what, job));
    }

    // Check the service again once the launcher has finished.
    fn changed(&mut self, now: Instant) -> bool {
        if let Some((since, on)) = self.disconnecting {
            if self.status.is_none() || since.elapsed().as_secs() >= 5 {
                self.disconnecting = None;
            } else if self.status.as_ref().is_some_and(|st| st.viewer.is_none()) {
                self.disconnecting = None;
                self.change(Change::Login(on));
            }
        }
        if let Some((_, job)) = &self.applying {
            if !job.is_finished() { return false; }
            let (what, job) = self.applying.take().unwrap();
            self.error = match (what, job.join().ok().flatten()) {
                (Change::Login(_), Some(2)) => "",
                (Change::Ask, Some(77)) => "", // REFUSED in laminar-wayland
                (_, Some(0)) => {
                    match (what, &mut self.choices) {
                        (Change::Networks(lan), Some(c)) => c.lan = lan,
                        (Change::Browser(on), Some(c)) => c.browser = on,
                        (Change::Login(on), Some(c)) => c.login = Some(on),
                        // The prompt can stay open for minutes. Start timing the restart only now.
                        (Change::Ask, _) => {
                            self.restarting = self.status.take().map(|st| (now, st));
                        }
                        _ => {}
                    }
                    self.quiet = Quiet::Starting;
                    if self.restarting.is_some() {
                        self.link = None;
                        self.status = None;
                        self.code = None;
                        self.retry = now;
                    }
                    ""
                }
                (Change::Login(true), _) => tr!("Couldn’t turn on remote sign-in. Try again."),
                (Change::Login(false), _) => tr!("Couldn’t turn off remote sign-in. Try again."),
                (Change::Ask, _) => tr!("Couldn’t ask for control."),
                _ => {
                    self.choices = None;
                    tr!("Couldn’t start sharing.")
                }
            };
            self.look = now;
        }
        if self.restarting.as_ref().is_some_and(|(since, _)| self.status.is_some() || self.quiet != Quiet::Starting || since.elapsed().as_secs() >= 15) {
            self.restarting = None;
        }
        true
    }

    pub fn send(&self, command: Command) {
        if let Some(link) = &self.link { let _ = link.send.send(command); }
    }

    /// Someone types a digit: it is for the device that asks, if only one does.
    pub fn begin(&mut self) {
        if self.code.is_none() && let Some(st) = &self.status && let [only] = &st.requests[..] && (st.allow_pairing || !settles(st)) {
            self.code = Some((only.id, String::new()));
        }
    }

    pub fn pair(&mut self, id: u32) {
        if self.status.as_ref().is_some_and(|st| st.request_wait == 0 && st.requests.iter().any(|r| r.id == id))
            && self.code.as_ref().is_some_and(|c| c.0 == id && c.1.len() == 4)
            && let Some((_, code)) = self.code.take()
        {
            self.send(Command::TypeCode { id, code, allow: false });
        }
    }

    pub fn poll(&mut self, page: bool) {
        if !self.full || self.preview { return; }
        if let Ok(version) = self.updates.try_recv() { self.update = version; }
        let now = Instant::now();
        // Each visit asks for this computer's choices anew.
        if page && !self.open { self.look = now; }
        self.open = page;
        if !page {
            self.restarting = None;
            self.choices = None;
            self.disconnecting = None;
            self.code = None;
        }
        // On every page: the sidebar says who uses this computer.
        if self.link.is_none() && now >= self.retry && (page || self.service != Service::Off) {
            self.link = Some(Link::dial());
            self.look = now;
            self.retry = now + Duration::from_secs(2);
        }
        while let Some(link) = &self.link {
            match link.read.try_recv() {
                Ok(Some(st)) => {
                    self.quiet = Quiet::Starting;
                    self.received = now;
                    if settles(&st) && !st.allow_pairing || self.code.as_ref().is_some_and(|(id, _)| !st.requests.iter().any(|r| r.id == *id)) {
                        self.code = None;
                    }
                    self.status = Some(st);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                // The old host can close the link before `laminar ask` returns.
                _ if matches!(self.applying, Some((Change::Ask, _))) => break,
                _ => {
                    self.link = None;
                    if self.status.take().is_some() { self.look = now; }
                    self.code = None;
                }
            }
        }
        if !self.changed(now) { return; }
        if self.check.as_ref().is_some_and(|c| c.is_finished()) {
            let turn = self.changing.take();
            if let Some((service, run, quiet, settings)) = self.check.take().unwrap().join().ok().flatten() {
                self.service = service;
                if page && settings.is_some() { self.choices = settings; }
                // A host that fails is started again and again: its reason stays until a run lasts.
                let again = run != self.run && matches!(self.quiet, Quiet::Refused | Quiet::Failed(_));
                if self.status.is_none() && (quiet != Quiet::Starting || !again) { self.quiet = quiet; }
                self.run = run;
                if self.check_failed { self.error = ""; }
                self.check_failed = false;
                if turn.is_some() { self.retry = now; }
            } else {
                self.check_failed = turn.is_none();
                self.error = match turn {
                    Some(true) => tr!("Couldn’t start sharing."),
                    Some(false) => tr!("Couldn’t stop sharing."),
                    None => tr!("Couldn’t check sharing."),
                };
            }
            self.look = now + Duration::from_secs(if page { 2 } else { 15 });
        }
        if self.check.is_none() && now >= self.look {
            let silent = self.status.is_none();
            let previous = self.choices.map(|_| self.run.clone());
            self.check = Some(thread::spawn(move || service(None, silent, page, previous)));
        }
    }

    fn example(&mut self, screen: &str) {
        // The same states beside the first page.
        let screen = &screen.replace("empty-", "share-")[..];
        self.choices = (screen != "share-old").then_some(Choices {
            lan: screen != "share-waiting", browser: screen == "share-browser", login: Some(false),
        });
        match screen {
            "settings-update" => { self.update = Some("0.11".into()); return; }
            "share-waiting" => { self.service = Service::Running; self.quiet = Quiet::Tailscale; return; }
            "share-trying" => { self.service = Service::Enabled; self.quiet = Quiet::Asking; return; }
            "share-stopped" => {
                self.service = Service::Enabled;
                self.quiet = Quiet::Failed("The NVIDIA driver isn’t responding. Restart this computer. If that doesn’t help, update the driver.".into()); // English
                return;
            }
            "share-off" | "share-package" => return,
            _ if !screen.starts_with("share-") => return,
            _ => {}
        }
        let mut st = serde_json::json!({
            "name":"Workshop", "state":"ready", "allow_pairing":true, // English
            "addresses":[{"via":"network","address":"192.168.1.20"},{"via":"tailscale","address":"100.64.0.7"}],
            "devices":[{"id":"1","name":"Sam’s iPhone"},{"id":"2","name":"Living room"}] // English
        });
        if screen != "share-old" {
            st["login_possible"] = true.into();
            st["audio"] = true.into();
            st["dictation"] = serde_json::json!({"state":"off","total":540_795_264});
            st["devices"][0]["last_seen"] = (86400 + 14 * 3600 + 32 * 60).into();
        }
        match screen {
            "share-watch-only" => st["watch_only"] = true.into(),
            "share-browser" => {
                st["page"] = serde_json::json!({"on":true,"url":"https://workshop.example.ts.net:8790"});
            }
            "share-streaming" | "share-watching" => {
                st["viewer"] = st["devices"][0]["name"].clone();
                st["controlling"] = (screen == "share-streaming").into();
                st["stats"] = "2560×1440".into();
                st["devices"][0]["live"] = true.into();
                st["state"] = "streaming".into();
            }
            "share-first" => st["devices"] = serde_json::json!([]),
            "share-news" => {
                st["news"] = serde_json::json!([{"by":"Sam’s iPhone","name":"Living room","at":86400}]); // English
            }
            "share-dictation" => {
                st["dictation"]["state"] = "downloading".into();
                st["dictation"]["have"] = 135_198_816.into();
            }
            "share-dictation-ready" => {
                st["dictation"]["state"] = "ready".into();
                st["dictation"]["have"] = st["dictation"]["total"].clone();
            }
            "share-dictation-failed" => {
                st["dictation"]["state"] = "failed".into();
                st["dictation"]["have"] = 135_198_816.into();
            }
            "share-unsaved" => st["tried_unsaved"] = true.into(),
            "share-ask" | "share-code" => {
                if screen == "share-code" { self.code = Some((3, "12".into())); }
                st["requests"] = serde_json::json!([{"id":3,"name":"An Apple TV","address":"192.168.1.77","via":"network"}]); // English
            }
            _ => {}
        }
        self.status = Some(serde_json::from_value(st).unwrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_choices() {
        assert_eq!(choices("all off -\n"), Some(Choices { lan: true, browser: false, login: None }));
        assert_eq!(choices("tailscale on off"), Some(Choices { lan: false, browser: true, login: Some(false) }));
        assert_eq!(choices("all off on").unwrap().login, Some(true));
        assert_eq!(choices("unknown on off"), None);
        assert_eq!(Change::Networks(false).args(), ["networks", "tailscale"]);
        assert_eq!(Change::Networks(true).args(), ["networks", "all"]);
        assert_eq!(Change::Browser(true).args(), ["browser", "on"]);
        assert_eq!(Change::Login(false).args(), ["sign-in", "off"]);
        assert_eq!(Change::Ask.args(), ["ask"]);
    }

    #[test]
    fn asking_again_restarts_only_after_a_yes() {
        let mut page = Share::new();
        page.example("share-watch-only");
        let status = page.status.clone();
        for code in [77, 1, 0] {
            let (send, answer) = mpsc::channel();
            page.applying = Some((Change::Ask, thread::spawn(move || answer.recv().ok())));
            assert!(!page.changed(Instant::now()));
            assert!(page.busy() && page.restarting.is_none());
            assert_eq!(page.status, status);
            send.send(code).unwrap();
            let now = Instant::now();
            while !page.changed(now) {
                thread::yield_now();
            }
            assert_eq!(page.error, if code == 1 { "Couldn’t ask for control." } else { "" });
            if code == 0 {
                assert!(page.status.is_none());
                assert_eq!(page.restarting, Some((now, status.clone().unwrap())));
            } else {
                assert!(!page.busy());
                assert_eq!(page.status, status);
            }
        }
    }

    #[test]
    fn remote_sign_in_waits_for_permission() {
        let mut page = Share::new();
        page.choices = choices("all off off");
        for (code, expected) in [(2, false), (1, false), (0, true)] {
            page.applying = Some((Change::Login(true), thread::spawn(move || Some(code))));
            assert!(page.busy());
            assert_eq!(page.login(), Some(true));
            assert_eq!(page.line(), "Waiting for permission…");
            while !page.changed(Instant::now()) { thread::yield_now(); }
            assert_eq!(page.login(), Some(expected));
            assert_eq!(page.error.is_empty(), code != 1);
            assert!(!page.busy());
        }
    }

    #[test]
    fn browser_status() {
        let mut p = Page { on: true, port: 8790, ..Default::default() };
        assert_eq!(browser_note(&p), None);
        for (why, note) in [
            ("missing", "Install Tailscale on this computer."),
            ("tailscale", "Sign in to Tailscale and share over Tailscale."),
            ("port", "Port 8790 isn’t available on this computer."),
            ("account", "Can’t identify this computer’s Tailscale account."),
            ("failed", "Can’t open the page over Tailscale. Retrying…"),
            ("https", "Turn on HTTPS certificates in Tailscale settings."),
        ] {
            p.why = why.into();
            assert_eq!(browser_note(&p).as_deref(), Some(note));
        }
        p.link = "http://login.tailscale.com/".into();
        assert!(!browser_link(&p));
        p.link = "https://login.tailscale.com/f/serve?node=abc".into();
        assert!(browser_link(&p));
        p.url = "https://workshop.example.ts.net:8790".into();
        assert!(!browser_link(&p));
        assert_eq!(browser_note(&p), None);
    }

    #[test]
    fn speech_model_states() {
        let mut d = Dictation { state: "off".into(), ..Default::default() };
        assert_eq!(dictation_note(&d), "Downloads a 541 MB speech model from NVIDIA ([license]).");
        d.state = "downloading".into();
        d.have = 12_500_000;
        d.total = 99_499_999;
        assert_eq!(dictation_note(&d), "Downloading speech model: 13 MB of 99 MB");
        d.state = "failed".into();
        assert_eq!(dictation_note(&d), "Couldn’t download the speech model. Turn dictation on to try again.");
        d.why = "Connection lost.".into();
        assert_eq!(dictation_note(&d), d.why);
        d.have = d.total;
        d.state = "ready".into();
        assert_eq!(dictation_note(&d), "Recordings are never saved.");
        d.state = "off".into();
        assert_eq!(dictation_note(&d), "The speech model is still on this computer (99 MB).");
    }

    #[test]
    fn last_connection() {
        let mut d = sdl3::sys::time::SDL_DateTime { month: 12, day: 9, hour: 14, minute: 5, ..Default::default() };
        assert_eq!(ago(0, d, false), "Today at 14:05");
        assert_eq!(ago(1, d, true), "Yesterday at 2:05 PM");
        d.hour = 0;
        assert_eq!(ago(2, d, true), "9 Dec at 12:05 AM");
    }

    #[test]
    fn sharing_pictures() {
        let mut page = Share::new();
        page.example("settings-update");
        assert_eq!(page.update.as_deref(), Some("0.11"));
        page.preview = true;
        page.example("share-ready");
        assert_eq!(page.choices, choices("all off off"));
        let ready = page.status.take().unwrap();
        assert_eq!(ready.login_possible, Some(true));
        assert!(!ready.watch_only);
        page.example("share-watch-only");
        assert!(page.status.take().unwrap().watch_only);
        page.example("share-browser");
        assert!(page.choices.unwrap().browser);
        assert_eq!(page.status.take().unwrap().page.unwrap().url, "https://workshop.example.ts.net:8790");
        page.example("share-networks");
        assert!(page.status.take().unwrap().addresses.iter().any(|a| a.via == "tailscale"));
        page.example("share-waiting");
        assert!(!page.choices.unwrap().lan);
        assert_eq!(page.line(), "Start Tailscale or share on local networks.");
        assert_eq!(page.summary(), "Unreachable");
        page.status = Some(Status { waiting: "tailscale".into(), ..Default::default() });
        assert!(page.tailscale_wait());
        assert_eq!(page.seen(&ready.devices[0]), "Yesterday at 14:32");
        assert_eq!(page.seen(&ready.devices[1]), "Not connected yet");
        for screen in ["share-streaming", "share-watching"] {
            page.example(screen);
            let st = page.status.take().unwrap();
            assert_eq!(st.controlling, screen == "share-streaming");
            assert_eq!(page.seen(&st.devices[0]), "Connected");
        }
        page.example("share-news");
        assert_eq!(page.status.take().unwrap().news.len(), 1);
        assert!(!ready.tried_unsaved);
        page.example("share-unsaved");
        assert!(page.status.take().unwrap().tried_unsaved);
        for (screen, state) in [("share-dictation", "downloading"), ("share-dictation-ready", "ready"),
                                ("share-dictation-failed", "failed"), ("share-old", "")] {
            page.example(screen);
            assert_eq!(page.status.take().unwrap().dictation.state, state);
        }
    }

    #[test]
    fn only_a_full_installation_can_share() {
        assert!(full_package(true, false));
        assert!(!full_package(true, true));
        assert!(!full_package(false, false));
        assert!(!full_package(false, true));
    }

    #[test]
    fn enabled_or_running() {
        assert_eq!(service_state("UnitFileState=enabled\nActiveState=inactive\n"), Service::Enabled);
        assert_eq!(service_state("ActiveState=active\nUnitFileState=disabled\n"), Service::Running);
        assert_eq!(service_state("ActiveState=activating\n"), Service::Enabled);
        assert_eq!(service_state("ActiveState=inactive\nUnitFileState=disabled\n"), Service::Off);
        assert_eq!(service_state(""), Service::Off);
    }

    #[test]
    fn why_it_is_quiet() {
        assert_eq!(quiet("Waiting for Tailscale\n", false), Quiet::Tailscale);
        assert_eq!(quiet("Waiting for Tailscale\nSharing desk · listening on 100.64.0.7:8789", false), Quiet::Starting);
        let log = "laminar-source 1;\nWaiting for a yes at the computer: its desktop asks whether to share the screen\n";
        assert_eq!(quiet(log, false), Quiet::Asking);
        assert_eq!(quiet(&format!("{log}● Sharing me ready · listening on 1.2.3.4:8789\n"), false), Quiet::Starting);
        assert_eq!(quiet("laminar-source 1;\nNo encoder is ready\n\n", true), Quiet::Failed("No encoder is ready".into()));
        assert_eq!(quiet(&format!("{log}Start: refused at the computer\n"), true), Quiet::Refused);
        assert_eq!(quiet("laminar-source 1;\n", true), Quiet::Failed(String::new()));
        assert_eq!(value("SubState=auto-restart\nInvocationID=ab\n", "InvocationID"), "ab");
    }

    #[test]
    fn an_older_host_has_no_switch() {
        let old: Status = serde_json::from_str(r#"{"state":"ready"}"#).unwrap();
        assert!(!settles(&old));
        let new: Status = serde_json::from_str(r#"{"name":"workshop","allow_pairing":false,"state":"ready"}"#).unwrap();
        assert!(settles(&new));
    }
}
