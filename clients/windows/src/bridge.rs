//! `--bridge`: the Windows app's link to saved computers, without a window.
//!
//! The app writes one JSON request per line on stdin and reads one JSON reply
//! per line on stdout. Pairing secrets never leave this process: `list` gives
//! only names and addresses. Streams run in their own `--session` process.
//!
//! Requests and replies:
//! - `{"op":"list"}` → `{"op":"list","computers":[{"address","name"}]}`
//! - `{"op":"invite"}` → `invite` replies with state `blocked`, `code` (side and
//!   squares, row-major 1 for dark), `waiting`, `phone` (phone), `over`, `failed`
//!   or `done` (by, names, failed as [name, reason] pairs), then `list` on success.
//!   Echoes an optional request number `ask`. Replaces the previous invite.
//! - `{"op":"invite-stop"}` → closes the listener. An answer in flight still
//!   updates `list` without an `invite` reply.
//! - `{"op":"probe","address"}` → `{"op":"probe","address","up":0|1,"ms"}`
//!   (answers arrive in any order; probes run in parallel)
//! - `{"op":"find","address"}` → `{"op":"find","address","found"}`: the address
//!   to use for what someone typed (`viewer::find`)
//! - `{"op":"choices","address"}` → `{"op":"choices","address","rows","login"}`: its page's rows
//!   in order (`shell::rows`), each a `{"what","title","note"}` with `"on"` for a switch,
//!   or `"all":[[name,value]],"now":place` for a list. `"ask":true` also asks the
//!   computer what it can start in and show now, and replies again once it has answered
//! - `{"op":"choose","address","what","name","value"}` → the new `choices`; a switch has
//!   only a value, 0 or 1
//! - login is {"value","note"}.
//! - `{"op":"adopt","address","options"}` → the new `choices`, after taking over what
//!   an app before 2026-12-23 kept for it in app.json
//! - `{"op":"forget","address"}` → the new `list`
//! - `{"op":"import","file"}` → the new `list`, after adding the pairings in
//!   another credentials file beside the exe (an older viewer profile such as
//!   `computers-steam.dpapi`) that this list lacks
//! - `{"op":"history","address"}`, `history_range`, `history_logs` and
//!   `history_delete` → past sessions with that computer (see `past::answer`);
//!   each reply repeats `op`, `address` and `ask`, and has `error` if it failed
use super::{computers_path, load, locked, mic, past, past::Past, storage, shell, shell::Kind};
use locked::System;
use anyhow::{Context, Result};
use laminar_live::viewer::Viewer;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::Path;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

pub fn probe(address: &str) -> (i32, u64) {
    let start = Instant::now();
    let up = Viewer::reachable(address);
    (up, start.elapsed().as_millis().max(1) as u64)
}

fn send(reply: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{reply}");
    let _ = out.flush();
}

fn list() -> Result<Value> {
    Ok(listed(&load(&computers_path()?)?))
}

fn listed(hosts: &[super::Computer]) -> Value {
    let computers: Vec<Value> = hosts
        .iter()
        .map(|c| json!({"address": c.address, "name": c.name}))
        .collect();
    json!({"op": "list", "computers": computers})
}

#[derive(Default)]
struct Invite {
    number: u64,
    pipe: Option<ChildStdin>,
    saving: usize,
}

impl Invite {
    fn stop(&mut self) {
        self.number += 1;
        self.pipe = None;
    }
}

#[derive(Default)]
struct Invites {
    current: Mutex<Invite>,
    saved: Condvar,
}

impl Invites {
    fn shutdown(&self) {
        let mut active = self.current.lock().unwrap();
        active.stop();
        while active.saving != 0 {
            active = self.saved.wait(active).unwrap();
        }
    }
}

fn invite(invites: Arc<Invites>, ask: Option<u64>) -> Result<()> {
    let path = computers_path()?;
    let mut host = Command::new(std::env::current_exe()?.with_file_name("laminar-host.exe"));
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut host, 0x08000000); // CREATE_NO_WINDOW
    let mut child = host.arg("--invite").arg(laminar_live::viewer::device_name())
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let lines = std::io::BufReader::new(child.stdout.take().unwrap());
    let number = {
        let mut active = invites.current.lock().unwrap();
        active.pipe = child.stdin.take();
        active.number
    };
    std::thread::spawn(move || {
        invited(lines, &invites, number, ask, &path, shell::Pairing::new, send);
        let _ = child.wait();
    });
    Ok(())
}

// Never forward a host line. In particular, answer contains private keys.
#[derive(serde::Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum HostLine {
    Code { side: usize, squares: String },
    Waiting,
    Phone { phone: String },
    Done { answer: Value },
    Blocked,
    Over,
    Failed,
}

fn invited(
    lines: impl BufRead, invites: &Invites, number: u64, ask: Option<u64>, path: &Path,
    mut probe: impl FnMut(laminar_live::viewer::GrantedHost) -> Option<shell::Pairing>,
    mut reply: impl FnMut(Value),
) {
    use HostLine::*;
    let mut lines = lines.lines();
    loop {
        let raw = lines.next().and_then(Result::ok);
        // Register a valid answer under the same lock that shutdown checks.
        let mut active = invites.current.lock().unwrap();
        let line = raw.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Failed);
        let mut list = None;
        let mut message = match line {
            Code { side, squares } if (1..=128).contains(&side) && squares.len() == side * side
                && squares.bytes().all(|b| matches!(b, b'0' | b'1')) =>
                json!({"state":"code", "side":side, "squares":squares}),
            Waiting => json!({"state":"waiting"}),
            Phone { phone } => json!({"state":"phone", "phone":phone}),
            Blocked => json!({"state":"blocked"}),
            Over => json!({"state":"over"}),
            Done { answer } if let Some(all) = laminar_live::viewer::granted(&answer.to_string()) => {
                // The computers already let us in. Stop can close the pipe while we probe.
                active.saving += 1;
                drop(active);
                let pairings: Vec<_> = all.added.into_iter().filter_map(&mut probe).collect();
                active = invites.current.lock().unwrap();
                let mut names = vec![];
                let saved = storage::computers(path, |hosts| {
                    for p in pairings { names.push(p.insert(hosts)); }
                });
                active.saving -= 1;
                invites.saved.notify_one();
                match saved {
                    Ok(hosts) => {
                        list = Some(listed(&hosts));
                        json!({"state":"done", "by":all.by, "names":names, "failed":all.failed})
                    }
                    Err(_) => json!({"state":"failed"}),
                }
            }
            _ => json!({"state":"failed"}),
        };
        let more = matches!(message["state"].as_str(), Some("code" | "waiting" | "phone"));
        if active.number == number {
            message["op"] = json!("invite");
            message["ask"] = json!(ask);
            reply(message);
            if !more { active.stop(); }
        }
        if let Some(list) = list { reply(list); }
        if !more { return; }
    }
}

// Only for the computer's page. The session still checks each key separately.
pub fn login(system: System, saved: &[u8], name: &str) -> (&'static str, String) {
    use laminar_live::locked::{mac_login, prompts};
    let on = (tr!("On"), String::new());
    let off = tr!("Off");
    let windows = system == System::Windows;
    match mac_login(saved) {
        Err(_) => (off, locked::changed(name)),
        Ok(Some(_)) if !windows => on,
        Ok(Some(_)) => match prompts(saved) {
            Ok(Some(Some(_))) => on,
            Err(_) => (on.0, tr!("Can’t answer permission prompts. Remove {name} here, pair again, and allow administrator access.", name = name)),
            _ => (on.0, tr!("Can’t answer permission prompts yet. Choose “Allow administrator access” on {name}.", name = name)),
        },
        // Only some Linux computers have the switch, and they don't say.
        Ok(None) if system == System::Other => (off, tr!("If Laminar on {name} has this setting, turn it on there, then connect once.", name = name)),
        Ok(None) => (off, tr!("Turn on “Sign in remotely” on {name}, then connect once.", name = name)),
    }
}

fn choices(set: &shell::Settings, address: &str) -> Value {
    let rows = shell::rows(set, address, mic::lacking(None)).into_iter().map(|r| {
        let mut row = json!({"what": r.what, "title": r.title, "note": r.note});
        match r.kind {
            Kind::Switch(on) => row["on"] = json!(on),
            Kind::Pick(what) => {
                let (all, now) = shell::options(set, address, &shell::short(address), what);
                row["now"] = json!(all.iter().position(|o| o.1 == now).unwrap_or(0));
                row["all"] = json!(all);
            }
        }
        row
    });
    let system = set.system(address);
    let hosts = computers_path().and_then(|path| load(&path)).unwrap_or_default();
    let saved = hosts.iter().find(|c| c.address == address).map_or(&[][..], |c| &c.saved[..]);
    let (value, note) = login(system, saved, "{name}");
    let login = json!({"value": value, "note": note});
    json!({"op": "choices", "address": address, "rows": rows.collect::<Vec<_>>(), "login": login})
}

/// What a request asks for. A value can be a place in a list that has changed since:
/// the name counts.
fn pick(set: &mut shell::Settings, address: &str, request: &Value) {
    let Some(row) = shell::rows(set, address, None).into_iter().find(|r| request["what"] == r.what) else { return };
    match row.kind {
        Kind::Switch(_) => shell::turn(set, address, row.what, request["value"] == 1),
        Kind::Pick(what) => {
            let all = shell::options(set, address, &shell::short(address), what).0;
            let named = || all.iter().filter(|o| request["name"] == o.0);
            if let Some(o) = named().find(|o| request["value"] == o.1).or_else(|| named().next()) {
                shell::choose(set, address, what, o.1);
            }
        }
    }
}

/// Only what someone had changed: the rest is every viewer's default.
fn adopt(set: &mut shell::Settings, address: &str, old: &Value) {
    if old["HostScreen"] == true {
        shell::choose(set, address, 0, 1);
    }
    if let Some(m) = old["MaxMbps"].as_u64().filter(|m| *m > 0) {
        shell::choose(set, address, 1, m as u32);
    }
    if old["Mute"] == false { // English
        shell::turn(set, address, "mute", false);
    }
    if let Ok(all) = serde_json::from_value::<Vec<(String, String)>>(old["Launchers"].clone()) { // English
        set.launchers.entry(address.into()).or_insert(all);
    }
    if let Some(id) = old["StartIn"].as_str().filter(|id| !id.is_empty()) {
        set.start_in.insert(address.into(), id.into());
    }
}

/// Changes the settings and says what they are now.
fn change(address: &str, f: impl FnOnce(&mut shell::Settings)) {
    let set = shell::change(f).unwrap_or_else(|_| shell::settings());
    send(choices(&set, address));
}

fn history(open: &mut HashMap<String, Past>, address: &str, request: &Value) -> Result<Value> {
    if !open.contains_key(address) {
        let hosts = load(&computers_path()?)?;
        let host = hosts.iter().find(|c| c.address == address).context("no such computer")?;
        open.insert(address.to_owned(), Past::open(past::root()?, &host.saved)?);
    }
    past::answer(open.get_mut(address).unwrap(), request)
}

pub fn run() -> Result<()> {
    let invites = Arc::new(Invites::default());
    let result = requests(&invites);
    invites.shutdown();
    result
}

fn requests(invites: &Arc<Invites>) -> Result<()> {
    let mut open = HashMap::new();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let Ok(request) = serde_json::from_str::<Value>(&line) else { continue };
        let address = request["address"].as_str().unwrap_or_default().to_owned();
        // The name the app shows (its nickname too), for the words it gets back.
        if let Some(title) = request["title"].as_str() {
            shell::called(&address, title);
        }
        match request["op"].as_str() {
            Some("invite" | "invite-stop") => {
                invites.current.lock().unwrap().stop();
                let ask = request["ask"].as_u64();
                if request["op"] == "invite" && invite(invites.clone(), ask).is_err() {
                    send(json!({"op":"invite", "ask":ask, "state":"failed"}));
                }
            }
            Some("list") => {
                send(list().unwrap_or_else(|e| json!({"op": "error", "error": format!("{e:#}")})))
            }
            Some("probe") => {
                std::thread::spawn(move || {
                    let (up, ms) = probe(&address);
                    send(json!({"op": "probe", "address": address, "up": up, "ms": ms}));
                });
            }
            Some("find") => {
                std::thread::spawn(move || {
                    let found = laminar_live::viewer::find(&address);
                    send(json!({"op": "find", "address": address, "found": found}));
                });
            }
            Some("choices") => {
                change(&address, |_| ());
                let hosts = load(&computers_path()?)?;
                let host = hosts.into_iter().find(|c| c.address == address && !c.saved.is_empty());
                let Some(host) = host.filter(|_| request["ask"] == true) else { continue };
                std::thread::spawn(move || {
                    if let Some((launchers, monitors)) = Viewer::offer(&address, &host.saved) {
                        change(&address, |set| _ = shell::offered(set, &address, launchers, monitors));
                    }
                });
            }
            Some("choose") => change(&address, |set| pick(set, &address, &request)),
            Some("adopt") => change(&address, |set| adopt(set, &address, &request["options"])),
            Some(op) if op.starts_with("history") => {
                let mut reply = history(&mut open, &address, &request)
                    .unwrap_or_else(|e| json!({"error": format!("{e:#}")}));
                reply["op"] = json!(op);
                reply["address"] = json!(address);
                reply["ask"] = request["ask"].clone();
                send(reply);
            }
            Some("forget") => {
                open.remove(&address);
                let path = computers_path()?;
                storage::computers(&path, |hosts| hosts.retain(|c| c.address != address))?;
                shell::forget_access(&address);
                send(list()?);
            }
            Some("import") => {
                let file = request["file"].as_str().unwrap_or_default();
                // Only a sibling credentials file, never a path elsewhere.
                if file.contains(['/', '\\'])
                    || !file.ends_with(".dpapi") && !file.ends_with(".json")
                {
                    send(
                        json!({"op": "error", "error": "import takes a file name beside the app"}),
                    );
                    continue;
                }
                let path = computers_path()?;
                let other = load(&path.with_file_name(file))?;
                storage::computers(&path, |hosts| {
                    for c in other {
                        if !hosts.iter().any(|h| h.address == c.address) {
                            hosts.push(c);
                        }
                    }
                })?;
                send(list()?);
            }
            _ => send(json!({"op": "error", "error": "unknown request"})),
        }
    }
    Ok(())
}

#[test]
fn invite_saves_late_answers_and_replies_without_secrets() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("computers.json");
    let invites = Invites::default();
    let lines = br#"{"state":"code","side":2,"squares":"0110","saved":"private"}
{"state":"waiting"}
{"state":"phone","phone":"mobile","answer":"private"}
{"state":"done","answer":{"by":"mobile","added":[{"name":"desk","addresses":["127.0.0.1:0"],"saved":"c2VjcmV0"}],"failed":[{"name":"away","why":"offline","saved":"private"}]}}
"#;
    let done = lines.split(|&c| c == b'\n').nth(3).unwrap();
    invites.current.lock().unwrap().stop();
    let mut replies = vec![];
    invited(&lines[..], &invites, 0, Some(7), &path, shell::Pairing::new, |m| replies.push(m));
    assert_eq!(replies, [json!({"op":"list","computers":[{"address":"127.0.0.1:0","name":"desk"}]})]);
    assert_eq!(load(&path)?[0].saved, b"secret");
    replies.clear();
    invited(&lines[..], &invites, 1, Some(8), &path, shell::Pairing::new, |m| replies.push(m));
    assert_eq!(replies, [
        json!({"op":"invite","ask":8,"state":"code","side":2,"squares":"0110"}),
        json!({"op":"invite","ask":8,"state":"waiting"}),
        json!({"op":"invite","ask":8,"state":"phone","phone":"mobile"}),
        json!({"op":"invite","ask":8,"state":"done","by":"mobile","names":["desk"],"failed":[["away","offline"]]}),
        json!({"op":"list","computers":[{"address":"127.0.0.1:0","name":"desk"}]}),
    ]);
    assert_eq!(load(&path)?[0].saved, b"secret");
    invited(b"broken".as_slice(), &invites, 1, Some(8), &path, shell::Pairing::new, |_| panic!("late reply"));
    std::fs::write(&path, b"unreadable")?;
    replies.clear();
    invited(done, &invites, 2, Some(9), &path, shell::Pairing::new, |m| replies.push(m));
    assert_eq!(replies, [json!({"op":"invite","ask":9,"state":"failed"})]);
    assert_eq!(std::fs::read(&path)?, b"unreadable");
    Ok(())
}

#[test]
fn invite_stopped_during_probing_saves_and_only_sends_the_list() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("computers.json");
    let invites = Invites::default();
    let done = json!({"state":"done","answer":{"by":"mobile","added":[
        {"name":"desk","addresses":["127.0.0.1:0"],"saved":"c2VjcmV0"},
        {"name":"away","addresses":["127.0.0.2:0"],"saved":"YWxzbw=="}
    ],"failed":[]}}).to_string();
    let mut replies = vec![];
    std::thread::scope(|scope| {
        invited(done.as_bytes(), &invites, 0, Some(7), &path, |c| {
            if c.name == "desk" {
                invites.current.try_lock().unwrap().stop();
                scope.spawn(|| {
                    invites.shutdown();
                    assert!(path.exists());
                });
                // Let EOF stop the listener too before the first probe returns.
                while invites.current.lock().unwrap().number == 1 { std::thread::yield_now(); }
            }
            shell::Pairing::new(c)
        }, |m| replies.push(m));
    });
    assert_eq!(replies, [json!({"op":"list","computers":[
        {"address":"127.0.0.2:0","name":"away"}, {"address":"127.0.0.1:0","name":"desk"}
    ]})]);
    let hosts = load(&path)?;
    assert_eq!(hosts[0].saved, b"also");
    assert_eq!(hosts[1].saved, b"secret");
    Ok(())
}

#[test]
fn invite_stops_on_block_expiry_or_broken_pipe() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("computers.json");
    for (line, state) in [
        (r#"{"state":"blocked"}"#, "blocked"), (r#"{"state":"over"}"#, "over"),
        ("", "failed"), ("broken", "failed"), (r#"{"state":"done","answer":{}}"#, "failed"),
        (r#"{"state":"code","side":2,"squares":"1"}"#, "failed"),
    ] {
        let mut replies = vec![];
        invited(line.as_bytes(), &Invites::default(), 0, None, &path, shell::Pairing::new, |m| replies.push(m));
        assert_eq!(replies, [json!({"op":"invite","ask":null,"state":state})]);
        assert!(!path.exists());
    }
    Ok(())
}

#[test]
fn a_mac_only_answers_before_sign_in() {
    let mut set: shell::Settings = serde_json::from_value(json!({"windows": ["pc"]})).unwrap();
    let pc = set.system("pc");
    assert!(pc.in_session() && pc.sign_in());
    assert_eq!(choices(&set, "new")["login"]["value"], "Off"); // English
    set.set_system("pc", System::of(true, false));
    let saved: shell::Settings = serde_json::from_value(serde_json::to_value(set).unwrap()).unwrap();
    let mac = saved.system("pc");
    assert_eq!(mac, System::Greeter);
    assert!(saved.windows.is_empty());
    assert!(choices(&saved, "pc")["login"].is_object());
    assert!(!mac.in_session() && mac.sign_in());
    assert!(locked::signed_in(mac) > Instant::now() + std::time::Duration::from_secs(60));
}

#[test]
fn a_linux_greeter_is_known_by_its_paired_login_key() {
    let system = shell::Settings::default().system("linux");
    assert_eq!(system.with_login(b"{}"), System::Other);
    let mut saved = json!({
        "pin": "linux", "cert": [], "secret": [], "key": [],
        "login": {"mine": "", "changed": false, "mac": {"key": "first", "port": 8795}}
    });
    let greeter = system.with_login(&serde_json::to_vec(&saved).unwrap());
    assert_eq!(greeter, System::Greeter);
    assert!(greeter.sign_in() && !greeter.in_session());
    let wait = std::time::Duration::from_secs(90);
    let before = Instant::now();
    let until = locked::signed_in(greeter);
    assert!((before + wait..=Instant::now() + wait).contains(&until));
    saved["login"]["changed"] = true.into();
    assert_eq!(system.with_login(&serde_json::to_vec(&saved).unwrap()), greeter);
    saved["login"]["windows"] = true.into();
    assert_eq!(system.with_login(&serde_json::to_vec(&saved).unwrap()), System::Other);
}

#[test]
fn sign_in_on_the_computers_page() {
    let mut saved = json!({
        "pin": "desk", "cert": [], "secret": [], "key": [],
        "login": {"mine": format!("{}==", "A".repeat(86)), "changed": false, "windows": true,
            "mac": {"key": "CQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", "port": 8795}}
    });
    let row = |system, data: &Value| login(system, &serde_json::to_vec(data).unwrap(), "desk");
    let on = ("On", String::new()); // English
    let off = ("Off", "Turn on “Sign in remotely” on desk, then connect once.".into()); // English
    let changed = ("Off", "desk looks like a different computer. Remove it here and pair again.".into()); // English
    for granted in ["Sign", "Bare"] { // English
        saved["login"]["prompts"] = granted.into();
        assert_eq!(row(System::Windows, &saved), on);
    }
    for missing in [Value::Null, "Off".into()] { // English
        saved["login"]["prompts"] = missing;
        assert_eq!(row(System::Windows, &saved), ("On", "Can’t answer permission prompts yet. Choose “Allow administrator access” on desk.".into())); // English
    }
    saved["login"]["prompts"] = "Changed".into(); // English
    assert_eq!(row(System::Windows, &saved), ("On", "Can’t answer permission prompts. Remove desk here, pair again, and allow administrator access.".into())); // English
    for system in [System::Windows, System::Greeter, System::Other] {
        if system != System::Windows { assert_eq!(row(system, &saved), on); }
        saved["login"]["off"] = true.into();
        let maybe = ("Off", "If Laminar on desk has this setting, turn it on there, then connect once.".into()); // English
        assert_eq!(row(system, &saved), if system == System::Other { maybe } else { off.clone() });
        saved["login"]["changed"] = true.into();
        assert_eq!(row(system, &saved), changed);
        saved["login"]["changed"] = false.into();
        saved["login"]["off"] = false.into();
    }
}

#[test]
fn a_choice_goes_by_its_name() {
    let mut set = shell::Settings::default();
    let app = |id: &str, name: &str| (id.to_owned(), name.to_owned());
    set.launchers.insert("pc:1".into(), vec![app("a", "Steam"), app("b", "Notes"), app("c", "Notes")]); // English
    let row = |set: &shell::Settings, what: &str| choices(set, "pc:1")["rows"].as_array().unwrap().iter().find(|r| r["what"] == what).unwrap().clone();
    let screen = row(&set, "screen");
    assert_eq!(screen["all"][screen["now"].as_u64().unwrap() as usize][0], "Exclusive display"); // English
    assert_eq!((row(&set, "start")["now"].as_u64(), row(&set, "mute")["on"].as_bool()), (Some(0), Some(true)));
    assert_eq!(row(&set, "microphone")["on"], false, "off until somebody turns it on");
    let mut start = |name, value| {
        pick(&mut set, "pc:1", &json!({"what": "start", "name": name, "value": value}));
        row(&set, "start")["now"].as_u64().unwrap()
    };
    assert_eq!((start("Notes", 3), start("Notes", 1), start("gone", 1)), (3, 2, 2)); // English
    pick(&mut set, "pc:1", &json!({"what": "microphone", "value": 1}));
    pick(&mut set, "pc:1", &json!({"what": "mute", "value": 0}));
    assert_eq!((row(&set, "microphone")["on"].as_bool(), row(&set, "mute")["on"].as_bool()), (Some(true), Some(false)));
}
