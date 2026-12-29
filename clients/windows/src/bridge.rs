//! `--bridge`: the Windows app's link to saved computers, without a window.
//!
//! The app writes one JSON request per line on stdin and reads one JSON reply
//! per line on stdout. Pairing secrets never leave this process: `list` gives
//! only names and addresses. Streams run in their own `--session` process.
//!
//! Requests and replies:
//! - `{"op":"list"}` → `{"op":"list","computers":[{"address","name"}]}`
//! - `{"op":"probe","address"}` → `{"op":"probe","address","up":0|1,"ms"}`
//!   (answers arrive in any order; probes run in parallel)
//! - `{"op":"find","address"}` → `{"op":"find","address","found"}`: the address
//!   to use for what someone typed (`viewer::find`)
//! - `{"op":"choices","address"}` → `{"op":"choices","address","rows","locked","mac"}`: its page's rows
//!   in order (`shell::rows`), each a `{"what","title","note"}` with `"on"` for a switch,
//!   or `"all":[[name,value]],"now":place` for a list. `"ask":true` also asks the
//!   computer what it can start in and show now, and replies again once it has answered
//! - `{"op":"choose","address","what","name","value"}` → the new `choices`; a switch has
//!   only a value, 0 or 1
//! - locked in choices: 0 unavailable, 1 can be set up, 2 already set up.
//!   Mac login window: 2 allowed by code, 3 off, 4 on by pairing, 5 changed.
//! - `{"op":"join","address"}` → `{"op":"join","address","code"}` with the 4 digits to type
//!   there, and once `{"op":"join","address","end"}`: joined, wrong, unreachable, slow,
//!   disagreed, stopped or lost. `{"op":"join-stop"}` ends it, `{"op":"unjoin","address"}`
//!   takes this PC's side of it away and answers with the `choices`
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
use laminar_live::locked::{Locked, LockedEnd, live_locked_stop};
use anyhow::{Context, Result};
use laminar_live::viewer::Viewer;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Instant;

fn send(reply: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{reply}");
    let _ = out.flush();
}

fn list() -> Result<Value> {
    let computers: Vec<Value> = load(&computers_path()?)?
        .iter()
        .map(|c| json!({"address": c.address, "name": c.name}))
        .collect();
    Ok(json!({"op": "list", "computers": computers}))
}

fn reach(system: locked::System, mac: impl FnOnce() -> u8, access: impl FnOnce() -> Option<bool>) -> u8 {
    if system == locked::System::Mac { return mac(); }
    if !system.sign_in() { return 0 }
    match access() {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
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
    let locked = reach(system, || locked::mac_row(address), || locked::possible().then(|| locked::allowed(address)));
    let prompts = if system == locked::System::Windows { locked::prompt_row(address) } else { None };
    let locked = prompts.unwrap_or(locked);
    let login = if system == locked::System::Windows { locked::pc_row(address) } else { 0 };
    json!({"op": "choices", "address": address, "rows": rows.collect::<Vec<_>>(), "login": login, "locked": locked, "switch": prompts.is_some(), "mac": system == locked::System::Mac})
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

/// Lets this PC into another one's locked screens, for as long as it takes.
fn join(address: String, link: Arc<Locked>) {
    std::thread::spawn(move || {
        let end = locked::join(&address, &link, |code| send(json!({"op": "join", "address": address, "code": code})));
        let end = match end {
            LockedEnd::Joined => "joined",
            LockedEnd::WrongCode => "wrong",
            LockedEnd::Unreachable => "unreachable",
            LockedEnd::Slow => "slow",
            LockedEnd::Disagreed => "disagreed",
            LockedEnd::Stopped => "stopped",
            _ => "lost",
        };
        send(json!({"op": "join", "address": address, "end": end}));
        change(&address, |_| ());
    });
}

pub fn run() -> Result<()> {
    let mut open = HashMap::new();
    let mut joining: Option<Arc<Locked>> = None;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let Ok(request) = serde_json::from_str::<Value>(&line) else { continue };
        let address = request["address"].as_str().unwrap_or_default().to_owned();
        // The name the app shows (its nickname too), for the words it gets back.
        if let Some(title) = request["title"].as_str() {
            shell::called(&address, title);
        }
        match request["op"].as_str() {
            Some("list") => {
                send(list().unwrap_or_else(|e| json!({"op": "error", "error": format!("{e:#}")})))
            }
            Some("probe") => {
                std::thread::spawn(move || {
                    let start = Instant::now();
                    let up = Viewer::reachable(&address);
                    let ms = start.elapsed().as_millis().max(1) as u64;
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
            Some("join" | "join-stop") => {
                joining.take().iter().for_each(|link| live_locked_stop(link));
                if request["op"] == "join" && shell::settings().system(&address) == locked::System::Windows {
                    join(address, joining.insert(Arc::default()).clone());
                }
            }
            Some("unjoin") => {
                let _ = locked::forget(&address);
                change(&address, |_| ());
            }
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
fn a_mac_only_answers_before_sign_in() {
    use locked::System;
    let mut set: shell::Settings = serde_json::from_value(json!({"windows": ["pc"]})).unwrap();
    let pc = set.system("pc");
    assert!(pc.in_session() && pc.sign_in());
    assert_eq!(reach(set.system("new"), || panic!(), || panic!()), 0);
    set.set_system("pc", System::of(true, false));
    let saved: shell::Settings = serde_json::from_value(serde_json::to_value(set).unwrap()).unwrap();
    let mac = saved.system("pc");
    assert_eq!(mac, System::Mac);
    assert!(saved.windows.is_empty());
    assert_eq!(choices(&saved, "pc")["mac"], true);
    for row in [2, 3, 4, 5] {
        assert_eq!(reach(mac, || row, || panic!("No Windows Hello for a Mac")), row);
    }
    assert_eq!(reach(pc, || panic!(), || None), 0);
    assert_eq!(reach(pc, || panic!(), || Some(false)), 1);
    assert_eq!(reach(pc, || panic!(), || Some(true)), 2);
    assert!(!mac.in_session() && mac.sign_in());
    assert!(locked::signed_in(mac) > Instant::now() + std::time::Duration::from_secs(60));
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
