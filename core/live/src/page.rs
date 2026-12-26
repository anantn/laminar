//! The web client's page, served by the host itself while `--page PORT` is on.
//!
//! It follows where the host listens (listen.rs). On Tailscale the page needs
//! https, because browsers give their decoder to nothing less, so Tailscale's
//! own `serve` stands in front with its certificate and says which account is
//! asking. Only this computer's own account is answered. The page has a port
//! of its own: the computer's main address belongs to whatever its owner runs
//! there, and a port that is already served there is never taken.
//!
//! `tailscale serve` runs in the foreground as our child, so its entry goes
//! when the host does, however that ends.
use crate::{listen::tailnet_addresses, share::Page};
use anyhow::{Context, Result, bail, ensure};
use laminar_web::{Door, Site};
use serde_json::Value;
use std::{
    io::Read,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// The usual port, on every kind of host.
const PORT: u16 = 8790;
const CHECK: Duration = Duration::from_secs(1);
/// After something failed.
const AGAIN: Duration = Duration::from_secs(30);
/// To notice a new name or account while the page is up. Another account
/// mostly comes with another address, which is noticed at once.
const STILL: Duration = Duration::from_secs(300);

/// Serves the page until the host is gone, on a thread of its own. `tell`
/// gets each change, and says no once nobody listens.
pub fn follow(
    bound: Arc<Mutex<Vec<SocketAddr>>>,
    name: String,
    port: u16,
    tell: impl Fn(Page) -> bool + Send + 'static,
) -> Result<()> {
    follow_from(tailnet_addresses, bound, name, port, tell)
}
fn follow_from(
    tailnet: fn() -> Vec<Ipv4Addr>,
    bound: Arc<Mutex<Vec<SocketAddr>>>,
    name: String,
    port: u16,
    tell: impl Fn(Page) -> bool + Send + 'static,
) -> Result<()> {
    let port = if port == 0 { PORT } else { port };
    std::thread::Builder::new().name("page".into()).spawn(move || {
        let mut front: Option<Front> = None;
        let (mut last, mut tried) = (None, None::<(Option<SocketAddr>, Instant)>);
        let mut now = Page { on: true, port, ..Page::default() };
        while Arc::strong_count(&bound) > 1 {
            let at = {
                let all = bound.lock().map(|b| b.clone()).unwrap_or_default();
                let own = tailnet();
                all.into_iter().find(|a| matches!(a.ip(), IpAddr::V4(ip) if own.contains(&ip)))
            };
            if front.as_mut().is_some_and(|f| !f.up() || Some(f.host) != at) {
                (front, tried) = (None, None);
            }
            let wait = if front.is_some() { STILL } else { AGAIN };
            if tried.is_none_or(|(to, when)| to != at || when.elapsed() > wait) {
                now = Page { on: true, port, ..Page::default() };
                match at.context(Why::Tailscale).and_then(|at| {
                    let own = Own::ask();
                    if front.as_ref().is_some_and(|f| f.stays(&own)) {
                        return Ok(());
                    }
                    front = None; // Its port must be free again first.
                    front = Some(Front::open(own?, at, &name, port)?);
                    Ok(())
                }) {
                    Ok(()) => now.url = front.as_ref().unwrap().url(port),
                    Err(e) => {
                        front = None;
                        let why = e.downcast_ref::<Why>().cloned().unwrap_or(Why::Failed);
                        if why == Why::Failed {
                            eprintln!("page: {e:#}");
                        }
                        (now.why, now.link) = why.text();
                        now.say = why.say(port);
                    }
                }
                tried = Some((at, Instant::now()));
            }
            if last.as_ref() != Some(&now) {
                last = Some(now.clone());
                if !tell(now.clone()) {
                    return;
                }
            }
            std::thread::sleep(CHECK);
        }
    })?;
    Ok(())
}

/// The web client's page for a host without the app (see live_share_page): its
/// address goes to the log.
#[unsafe(no_mangle)]
pub extern "C" fn live_page(l: &crate::Live, port: u16) -> i32 {
    crate::ffi::status(|| {
        let name = l.computer.to_string_lossy().into_owned();
        follow(crate::reach::At::of(&l.listener).bound, name, port, |p| {
            eprintln!("Page for browsers: {}{} {}", p.url, p.say, p.link);
            true
        })?;
        Ok(1)
    })
}

#[derive(Clone, Debug, PartialEq)]
enum Why {
    Tailscale,
    Missing,
    Https(String),
    Account,
    Port,
    Permission,
    Build,
    Failed,
}
impl Why {
    fn text(&self) -> (String, String) {
        let (why, link) = match self {
            Self::Tailscale => ("tailscale", ""),
            Self::Missing => ("missing", ""),
            Self::Https(link) => ("https", &link[..]),
            Self::Account => ("account", ""),
            Self::Port => ("port", ""),
            Self::Permission => ("permission", ""),
            Self::Build => ("build", ""),
            Self::Failed => ("failed", ""),
        };
        (why.into(), link.into())
    }
}
impl Why {
    fn say(&self, port: u16) -> String {
        match self {
            Self::Tailscale => "Tailscale isn\u{2019}t running on this computer, or sharing doesn\u{2019}t use it. Browsers reach this computer only through Tailscale.".into(), // English
            Self::Missing => "Tailscale isn\u{2019}t installed on this computer. Browsers reach it only through Tailscale.".into(), // English
            Self::Https(_) => "Your Tailscale network has no https certificates yet. Turn on MagicDNS and HTTPS in Tailscale\u{2019}s admin console, under DNS.".into(), // English
            Self::Account => "This computer is signed in to Tailscale with a tag, not as a person, so there is no account to let in.".into(), // English
            Self::Port => format!("Something else on this computer uses port {port}. Choose another port."), // English
            Self::Permission if cfg!(target_os = "linux") => "Tailscale needs permission once. Run this on the computer: sudo tailscale set --operator=$USER".into(), // English
            Self::Permission => "Tailscale doesn\u{2019}t let this user open a page.".into(), // English
            Self::Build => "This copy of Laminar was built without the page for browsers.".into(), // English
            Self::Failed => "Tailscale didn\u{2019}t open the page. Trying again.".into(), // English
        }
    }
}
impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.text().0)
    }
}
impl std::error::Error for Why {}

/// This computer's name on the tailnet, and whose it is.
#[derive(Clone, Debug, PartialEq)]
struct Own {
    name: String,
    login: String,
}
impl Own {
    fn ask() -> Result<Self> {
        Self::read(&serde_json::from_slice(&run(&["status", "--json", "--peers=false"])?)?)
    }
    fn read(status: &Value) -> Result<Self> {
        ensure!(status["BackendState"] == "Running", Why::Tailscale);
        let own = &status["Self"];
        ensure!(own["Tags"].as_array().is_none_or(|t| t.is_empty()), Why::Account);
        let name = own["DNSName"].as_str().unwrap_or_default().trim_end_matches('.');
        let certified = status["CertDomains"].as_array().is_some_and(|d| d.iter().any(|d| d == name));
        ensure!(!name.is_empty() && certified, Why::Https(String::new()));
        let login = status["User"][own["UserID"].to_string()]["LoginName"].as_str();
        let login = login.filter(|l| l.contains('@')).context(Why::Account)?;
        Ok(Self { name: name.into(), login: login.into() })
    }
}

/// The page on this computer's own address, and Tailscale's https before it.
struct Front {
    own: Own,
    host: SocketAddr,
    serve: Serve,
    _door: Door,
}
impl Front {
    fn open(own: Own, host: SocketAddr, name: &str, port: u16) -> Result<Self> {
        ensure!(laminar_web::built() || cfg!(test), Why::Build);
        // Entries of this very page may be left from a host that was killed.
        let target = format!("http://127.0.0.1:{port}");
        ensure!(free(&serde_json::from_slice(&run(&["serve", "status", "--json"])?)?, port, &target), Why::Port);
        let door = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok().context(Why::Port)?;
        let door = Door::open(
            door,
            Site {
                names: vec![format!("{}:{port}", own.name)],
                users: vec![own.login.clone()],
                page: None,
                // The host's own tailnet address, so it counts guesses at the
                // code as Tailscale's, and offers the page this address.
                hosts: vec![(name.replace(['\r', '\n'], " "), host.to_string())],
            },
        )?;
        let mut serve = Serve::start(port, &target)?;
        serve.wait(port, &target)?;
        Ok(Self { own, host, serve, _door: door })
    }
    fn up(&mut self) -> bool {
        matches!(self.serve.child.try_wait(), Ok(None))
    }
    /// Only a real answer that differs ends a page that works. No answer, as
    /// from a busy computer, says nothing.
    fn stays(&self, own: &Result<Own>) -> bool {
        match own {
            Ok(own) => *own == self.own,
            Err(e) => !e.is::<Why>(),
        }
    }
    fn url(&self, port: u16) -> String {
        format!("https://{}:{port}", self.own.name)
    }
}

/// Whether the page may use `port`: nothing is served there, or only `target`.
fn free(served: &Value, port: u16, target: &str) -> bool {
    parts(served).all(|part| {
        part["TCP"].get(port.to_string()).is_none() || {
            let mut sites = part["Web"].as_object().into_iter().flatten();
            let end = format!(":{port}");
            sites.any(|(name, _)| name.ends_with(&end)) && leads(part, port, target)
        }
    })
}
/// Everything served at `port` goes to `target`, and there is something.
fn leads(part: &Value, port: u16, target: &str) -> bool {
    let end = format!(":{port}");
    let mut at = part["Web"].as_object().into_iter().flatten().filter(|(name, _)| name.ends_with(&end)).peekable();
    at.peek().is_some()
        && at.all(|(_, site)| {
            let ways = site["Handlers"].as_object();
            ways.is_some_and(|w| w.len() == 1 && w.get("/").is_some_and(|h| h["Proxy"] == target)) // English
        })
}
/// What runs in the background, and what each foreground command added.
fn parts(served: &Value) -> impl Iterator<Item = &Value> {
    let more = served["Foreground"].as_object().into_iter().flat_map(|f| f.values()); // English
    std::iter::once(served).chain(more)
}

/// `tailscale serve` in the foreground. It must not outlive this program: a
/// pipe that closes, or on Windows a job, ends it even after a crash.
struct Serve {
    child: Child,
    said: Arc<Mutex<String>>,
    #[cfg(windows)]
    _job: job::Job,
}
impl Serve {
    fn start(port: u16, target: &str) -> Result<Self> {
        let tool = tool()?;
        let https = format!("--https={port}");
        #[cfg(unix)]
        let mut c = {
            // `cat` returns when our end of the pipe is gone.
            let script = r#"exec 3<&0; "$@" </dev/null 3<&- & c=$!
                (cat <&3; kill $c) >/dev/null 2>&1 & exec 3<&-; wait $c"#;
            let mut c = Command::new("/bin/sh");
            c.args(["-c", script, "page"]).arg(&tool);
            c
        };
        #[cfg(windows)]
        let mut c = quiet(&tool);
        c.args(["serve", "--yes", &https, target]).env("TAILSCALE_BE_CLI", "1");
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        #[cfg(windows)]
        let _job = match job::Job::holding(&child) {
            Ok(job) => job,
            Err(e) => {
                // Nothing else would end it.
                let _ = child.kill();
                let _ = child.wait();
                bail!("job: {e}");
            }
        };
        let said = Arc::new(Mutex::new(String::new()));
        for pipe in [
            child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>),
            child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>),
        ] {
            let (mut pipe, said) = (pipe.context("pipe")?, said.clone());
            std::thread::spawn(move || {
                let mut b = [0; 1024];
                while let Ok(n @ 1..) = pipe.read(&mut b) {
                    let mut said = said.lock().unwrap();
                    if said.len() < 8192 {
                        said.push_str(&String::from_utf8_lossy(&b[..n]));
                    }
                }
            });
        }
        Ok(Self {
            child,
            said,
            #[cfg(windows)]
            _job,
        })
    }
    /// Until Tailscale serves it, or says why not.
    fn wait(&mut self, port: u16, target: &str) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let ended = self.child.try_wait()?.is_some();
            if ended {
                std::thread::sleep(Duration::from_millis(100)); // its last words
            }
            let said = self.said.lock().unwrap().clone();
            if let Some(why) = refusal(&said) {
                bail!(why);
            }
            ensure!(!ended, "tailscale serve ended: {}", said.trim());
            let served = serde_json::from_slice(&run(&["serve", "status", "--json"])?)?;
            if parts(&served).any(|p| leads(p, port, target)) {
                return Ok(());
            }
            ensure!(Instant::now() < end, "tailscale serve didn't start: {}", said.trim());
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}
impl Drop for Serve {
    fn drop(&mut self) {
        drop(self.child.stdin.take()); // Ends it on a Mac and Linux.
        #[cfg(windows)]
        let _ = self.child.kill();
        let end = Instant::now() + Duration::from_secs(3);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What `tailscale serve` prints when it won't.
fn refusal(said: &str) -> Option<Why> {
    // Only Tailscale's own page is ever offered as a link.
    let link = said.split_whitespace().find(|w| w.starts_with("https://login.tailscale.com/"));
    if let Some(link) = link {
        return Some(Why::Https(link.into()));
    }
    let said = said.to_lowercase();
    if ["access denied", "permission denied", "--operator"].iter().any(|s| said.contains(s)) {
        Some(Why::Permission)
    } else if ["already", "in use"].iter().any(|s| said.contains(s)) {
        Some(Why::Port)
    } else {
        None
    }
}

/// Tailscale's command. A host started at login has no search path to speak of.
fn tool() -> Result<PathBuf> {
    #[cfg(test)]
    let known = tests::TOOL.get().cloned();
    #[cfg(all(windows, not(test)))]
    let known = [std::env::var_os("ProgramFiles")
        .map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from)
        .join(r"Tailscale\tailscale.exe")];
    #[cfg(all(target_os = "macos", not(test)))]
    let known = [
        "/opt/homebrew/bin/tailscale",
        "/usr/local/bin/tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ]
    .map(PathBuf::from);
    #[cfg(all(unix, not(target_os = "macos"), not(test)))]
    let known = ["/usr/bin/tailscale", "/usr/local/bin/tailscale", "/usr/sbin/tailscale"].map(PathBuf::from);
    known.into_iter().find(|p| p.is_file()).context(Why::Missing)
}
fn quiet(tool: &std::path::Path) -> Command {
    let mut c = Command::new(tool);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no console window
    c.env("TAILSCALE_BE_CLI", "1");
    c
}
/// One short question to it.
fn run(args: &[&str]) -> Result<Vec<u8>> {
    let mut c = quiet(&tool()?);
    let mut child = c.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let mut out = child.stdout.take().context("pipe")?;
    let reader = std::thread::spawn(move || {
        let mut all = Vec::new();
        out.read_to_end(&mut all).map(|_| all)
    });
    let end = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            bail!("tailscale {} didn't answer", args[0]);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let all = reader.join().ok().context("reader")??;
    ensure!(status.success() || !all.is_empty(), "tailscale {} failed", args[0]);
    Ok(all)
}

#[cfg(windows)]
mod job {
    use std::{io, os::windows::io::AsRawHandle, process::Child, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::JobObjects::*,
    };
    /// Windows ends what is in it when its last handle closes, and it closes
    /// ours when this program ends.
    pub struct Job(HANDLE);
    unsafe impl Send for Job {}
    impl Job {
        pub fn holding(child: &Child) -> io::Result<Self> {
            unsafe {
                let job = Self(CreateJobObjectW(ptr::null(), ptr::null()));
                let mut limit: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = !job.0.is_null()
                    && SetInformationJobObject(
                        job.0,
                        JobObjectExtendedLimitInformation,
                        (&raw const limit).cast(),
                        size_of_val(&limit) as u32,
                    ) != 0
                    && AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) != 0;
                if ok { Ok(job) } else { Err(io::Error::last_os_error()) }
            }
        }
    }
    impl Drop for Job {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseHandle(self.0) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    /// A stand-in for Tailscale's command. Tests never touch the real one.
    pub static TOOL: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

    #[cfg(unix)]
    #[test]
    fn the_page_comes_and_goes_with_the_host() -> Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt, sync::mpsc};
        let dir = tempfile::tempdir()?;
        let (tool, served) = (dir.path().join("tailscale"), dir.path().join("served"));
        fs::write(&tool, format!(r#"#!/bin/sh
d={}
case "$1 $2" in
"status --json") echo '{{"BackendState":"Running","CertDomains":["desk.example.ts.net"],"Self":{{"DNSName":"desk.example.ts.net.","UserID":7}},"User":{{"7":{{"LoginName":"me@example"}}}}}}';;
"serve status") cat $d/served 2>/dev/null || echo '{{}}';;
"serve --yes")
  p=${{3#--https=}}
  trap 'rm -f $d/served; exit 0' TERM
  echo "{{\"Foreground\":{{\"a\":{{\"TCP\":{{\"$p\":{{\"HTTPS\":true}}}},\"Web\":{{\"desk.example.ts.net:$p\":{{\"Handlers\":{{\"/\":{{\"Proxy\":\"$4\"}}}}}}}}}}}}}}" >$d/new
  mv $d/new $d/served
  while :; do sleep 0.05; done;;
esac
"#, dir.path().display()))?;
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755))?;
        TOOL.set(tool).unwrap();
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let target = format!("http://127.0.0.1:{port}");
        let gone = |what: &str| {
            let end = Instant::now() + Duration::from_secs(5);
            while served.exists() {
                assert!(Instant::now() < end, "still served after {what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        // The host was killed: nothing runs our clean-up, the pipe just closes.
        let mut serve = Serve::start(port, &target)?;
        serve.wait(port, &target)?;
        drop(serve.child.stdin.take());
        gone("a crash");
        drop(serve);

        let front = |login: &str| Own { name: "desk.example.ts.net".into(), login: login.into() };
        let up = Front::open(front("me@example"), "100.64.100.1:49761".parse()?, "Desk", port)?;
        assert!(up.stays(&Ok(front("me@example"))) && !up.stays(&Ok(front("you@example"))));
        assert!(up.stays(&Err(anyhow::anyhow!("no answer"))) && !up.stays(&Err(Why::Tailscale.into())));
        drop(up);
        gone("it was closed");

        let (tx, rx) = mpsc::channel();
        let bound = Arc::new(Mutex::new(vec!["127.0.0.1:9".parse()?]));
        let tell = move |p: Page| tx.send(p).is_ok();
        follow_from(|| vec![[100, 64, 100, 1].into()], bound.clone(), "Desk".into(), port, tell)?;
        let next = || rx.recv_timeout(Duration::from_secs(10));
        let first = next()?;
        assert_eq!(first.why, "tailscale"); // It listens here only.
        assert!(first.say.starts_with("Tailscale isn"));
        assert!(!served.exists());
        bound.lock().unwrap().push("100.64.100.1:49761".parse()?);
        let page = next()?;
        assert_eq!((page.url, page.why), (format!("https://desk.example.ts.net:{port}"), String::new()));
        assert!(served.exists());
        let mut local = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        local.set_read_timeout(Some(Duration::from_secs(3)))?;
        std::io::Write::write_all(&mut local, format!("GET / HTTP/1.1\r\nHost: desk.example.ts.net:{port}\r\nTailscale-User-Login: me@example\r\n\r\n").as_bytes())?;
        let mut body = String::new();
        local.read_to_string(&mut body)?;
        assert!(body.starts_with("HTTP/1.1 200") && body.contains("<title>"));
        bound.lock().unwrap().pop();
        assert_eq!(next()?.why, "tailscale");
        gone("the address went");
        bound.lock().unwrap().push("100.64.100.1:49761".parse()?);
        assert!(!next()?.url.is_empty());
        drop(bound);
        gone("the host ended");
        // Our own port goes last, so nobody else has it while Tailscale leads there.
        let end = Instant::now() + Duration::from_secs(5);
        while TcpListener::bind(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "still listening");
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    #[test]
    fn only_a_person_with_https_gets_a_page() {
        let good = json!({
            "BackendState": "Running", "CertDomains": ["desk.example.ts.net"],
            "Self": { "DNSName": "desk.example.ts.net.", "UserID": 7 },
            "User": { "7": { "LoginName": "me@example" }, "8": { "LoginName": "you@example" } },
        });
        let own = Own::read(&good).unwrap();
        assert_eq!((&own.name[..], &own.login[..]), ("desk.example.ts.net", "me@example"));
        let why = |f: &dyn Fn(&mut Value)| {
            let mut s = good.clone();
            f(&mut s);
            Own::read(&s).unwrap_err().downcast::<Why>().unwrap()
        };
        assert_eq!(why(&|s| s["BackendState"] = "Stopped".into()), Why::Tailscale);
        assert_eq!(why(&|s| s["CertDomains"] = Value::Null), Why::Https(String::new()));
        assert_eq!(why(&|s| s["Self"]["Tags"] = json!(["tag:server"])), Why::Account);
        assert_eq!(why(&|s| s["Self"]["UserID"] = 9.into()), Why::Account);
        assert_eq!(why(&|s| s["User"]["7"]["LoginName"] = "tagged-devices".into()), Why::Account);
    }

    #[test]
    fn a_port_in_use_is_never_taken() {
        let to = "http://127.0.0.1:8790";
        let at = |port: &str, proxy: &str| {
            json!({ "TCP": { port: { "HTTPS": true } },
                "Web": { format!("desk.example.ts.net:{port}"): { "Handlers": { "/": { "Proxy": proxy } } } } })
        };
        assert!(free(&json!({}), 8790, to));
        assert!(free(&at("443", "http://127.0.0.1:3000"), 8790, to));
        assert!(!free(&at("8790", "http://127.0.0.1:3000"), 8790, to));
        assert!(free(&at("8790", to), 8790, to)); // ours, left behind
        assert!(!free(&json!({ "TCP": { "8790": { "TCPForward": "127.0.0.1:22" } } }), 8790, to));
        assert!(!free(&json!({ "Foreground": { "a": at("8790", "http://127.0.0.1:3000") } }), 8790, to));
        let mut more = at("8790", to);
        more["Web"]["desk.example.ts.net:8790"]["Handlers"]["/x"] = json!({ "Path": "/home" });
        assert!(!free(&more, 8790, to));
        let up = json!({ "Foreground": { "a": at("8790", to) } });
        assert!(parts(&up).any(|p| leads(p, 8790, to)) && !parts(&json!({})).any(|p| leads(p, 8790, to)));
    }

    #[test]
    fn what_tailscale_says_becomes_a_reason() {
        let off = "Serve is not enabled on your tailnet.\nTo enable, visit:\n\n   https://login.tailscale.com/f/serve?node=abc\n";
        assert_eq!(refusal(off), Some(Why::Https("https://login.tailscale.com/f/serve?node=abc".into())));
        assert_eq!(refusal("visit https://evil.example/"), None);
        assert_eq!(refusal("sending serve config: Access denied: serve config denied"), Some(Why::Permission));
        // Tailscale 1.106's words, over an entry in the foreground or background.
        let taken = "sending serve config: updating config: listener already exists for port 8792";
        assert_eq!(refusal(taken), Some(Why::Port));
        if cfg!(target_os = "linux") {
            assert!(Why::Permission.say(8790).contains("sudo tailscale set --operator=$USER"));
        }
        assert_eq!(refusal("Available within your tailnet:"), None);
    }
}
