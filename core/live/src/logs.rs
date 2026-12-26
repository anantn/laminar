//! The one limit on what Laminar's logs may keep on a machine, those from
//! viewing and those from sharing together (`homes`).
//!
//! Every log file starts with its session's id (a viewer's flight folder,
//! `frames-ID`, `session-ID` and `ID.ROLE.*`), so a session's files go
//! together. Past the budget, the oldest sessions lose their frame detail
//! first, then go whole. The running sessions always stay. Checked when a log opens, every hour
//! while it runs, and so also after a crash.
use std::path::{Path, PathBuf};

/// All of Laminar's logs on one machine. One number to tune. A browser
/// has no frame files, and 64 MB of seconds is a week without a pause.
pub const BUDGET: u64 = if cfg!(target_family = "wasm") { 64 << 20 } else { 1 << 30 };
/// Leave this much of the disk free.
const FREE: u64 = 2 << 30;

/// The session a file of ours belongs to, by its exact name only:
/// `session-ID.{csv,txt,pending,host.csv}`, `frames-ID.{host,viewer}.csv`
/// and `ID.{host,viewer}.{H.frames.zst,seconds,events}`, ID being 16
/// digits. Anything else in the folder is not ours and is never touched.
fn id(name: &str) -> Option<u64> {
    let digits = |s: &str| s.len() == 16 && s.bytes().all(|b| b.is_ascii_digit());
    let (id, rest) = if let Some(r) = name.strip_prefix("session-") {
        let (id, rest) = r.split_at_checked(16)?;
        (id, ["csv", "txt", "pending", "host.csv"].contains(&rest.strip_prefix('.')?).then_some(())?)
    } else if let Some(r) = name.strip_prefix("frames-") {
        let (id, rest) = r.split_at_checked(16)?;
        (id, [".host.csv", ".viewer.csv"].contains(&rest).then_some(())?)
    } else {
        let (id, rest) = name.split_at_checked(16)?;
        let rest = rest.strip_prefix(".host.").or_else(|| rest.strip_prefix(".viewer."))?;
        let ok = rest == "seconds"
            || rest == "events"
            || rest
                .strip_suffix(".frames.zst")
                .is_some_and(|h| !h.is_empty() && h.len() < 6 && h.bytes().all(|b| b.is_ascii_digit()));
        (id, ok.then_some(())?)
    };
    let () = rest;
    digits(id).then(|| id.parse().ok())?
}
/// What a viewer's flight folder holds (clients/apple/Flight.swift). With anything
/// else in it the folder is somebody's own, and stays.
const FLIGHT: [&str; 4] = ["network.csv", "frames.csv", "build.txt", "drawing.txt"];
/// A viewer's flight folder (Apple: a UUID folder holding FLIGHT files),
/// dated by the last change of any of them.
fn flight(path: &Path, name: &str) -> Option<u64> {
    let uuid = name.len() == 36
        && name.char_indices().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) { c == '-' } else { c.is_ascii_hexdigit() }
        });
    uuid.then_some(())?;
    newest(path, &FLIGHT)
}

const ROWS: [&str; 2] = ["frames.csv", ".frame-ranges.json"];

fn newest(path: &Path, files: &[&str]) -> Option<u64> {
    let mut newest = None;
    for e in std::fs::read_dir(path).ok()? {
        let e = e.ok()?;
        let ours = e.file_type().ok()?.is_file() && files.iter().any(|f| e.file_name() == *f);
        ours.then_some(())?;
        newest = newest.max(Some(e.metadata().ok()?.modified().ok()?));
    }
    let t = newest?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_micros() as u64)
}
/// Only our files, and the folder if nothing else is in it.
fn remove_folder(folder: &Path, files: &[&str]) -> std::io::Result<()> {
    for file in files {
        let _ = std::fs::remove_file(folder.join(file));
    }
    std::fs::remove_dir(folder)
}
fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}
fn detail(name: &str) -> bool {
    name.ends_with(".frames.zst") || name.starts_with("frames-")
}
fn size(path: &Path) -> u64 {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => {
            std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| size(&e.path())).sum()
        }
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

/// Free bytes on the disk that holds `dir`, if the system says.
fn free(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        (unsafe { libc::statvfs(path.as_ptr(), &mut s) } == 0)
            .then(|| s.f_bavail as u64 * s.f_frsize as u64)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let (mut free, null) = (0, std::ptr::null_mut());
        let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(path.as_ptr(), &mut free, null, null) };
        (ok != 0).then_some(free)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = dir;
        None
    }
}

/// Where Laminar's programs keep their logs on this machine: viewing and
/// sharing are two programs with a folder each, and one limit. Only these are
/// ever looked at besides a program's own folder, and none by a trial.
fn homes() -> Vec<PathBuf> {
    if std::env::var_os("LAMINAR_TRIAL").is_some_and(|v| !v.is_empty()) {
        return vec![];
    }
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    #[cfg(target_os = "macos")]
    return var("HOME").map_or(vec![], |home| {
        // Share.logs and viewerDirectory in clients/apple, by both names of the app.
        ["Library/Logs/laminar-host", "Library/Caches/com.dreambard.laminar", "Library/Caches/in.kix.laminar.live"].map(|p| home.join(p)).into()
    });
    #[cfg(target_os = "linux")]
    return var("HOME").map_or(vec![], |home| {
        let data = var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        // The Flatpak's too. From inside it only its own is there.
        let flatpak = home.join(".var/app/com.dreambard.laminar/data");
        vec![home.join(".laminar"), data.join("Laminar/Desktop"), flatpak.join("Laminar/Desktop")]
    });
    #[cfg(windows)]
    {
        let app = var("LOCALAPPDATA").map(|d| d.join("Laminar"));
        let both = app.map(|d| [d.join("Share"), d.join("Viewer")]).into_iter().flatten();
        // A viewer that isn't installed writes beside the programs, the host's too.
        both.chain(std::env::current_exe().ok().and_then(|e| Some(e.parent()?.to_owned()))).collect()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    vec![] // One program, one folder.
}
/// The folders that share the limit with `dir`, itself first. A folder that is
/// none of `homes` is a test's or a trial's, and stands alone.
fn together(dir: &Path, homes: &[PathBuf]) -> Vec<PathBuf> {
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    let mut all = vec![dir.to_owned()];
    let Some(own) = real(dir) else { return all };
    let mut seen = vec![own];
    let homes: Vec<_> = homes.iter().filter_map(|h| real(h)).collect();
    if homes.contains(&seen[0]) {
        for home in homes {
            if !seen.contains(&home) {
                seen.push(home.clone());
                all.push(home);
            }
        }
    }
    all
}

/// What to delete, oldest first: (order, bytes, path).
fn plan(dir: &Path) -> Vec<(u8, u64, u64, PathBuf)> {
    let mut all = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        // Neither is a link: what it points to is somebody else's.
        let Ok(kind) = e.file_type() else { continue };
        if let Some(id) = id(&name).filter(|_| kind.is_file()) {
            all.push((if detail(&name) { 0 } else { 1 }, id, size(&path), path));
        } else if let Some(t) = flight(&path, &name).filter(|_| kind.is_dir()) {
            all.push((1, t, size(&path), path));
        } else if name == "rows" && kind.is_dir() {
            // Mac viewer: a hash per computer and monitor. Count the CSV
            // and its journal as one piece of frame detail.
            for row in std::fs::read_dir(path).into_iter().flatten().flatten() {
                let hash = row.file_name();
                let hash = hash.to_string_lossy();
                if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                    && row.file_type().is_ok_and(|t| t.is_dir())
                    && let Some(t) = newest(&row.path(), &ROWS)
                {
                    all.push((0, t, size(&row.path()), row.path()));
                }
            }
        }
    }
    all.sort_by_key(|a| (a.0, a.1));
    all
}

/// A Mac host's own output in the same folder: kept to its newest part, enough
/// for recent sessions. Nowhere else: on an iPhone the folder also holds the files that
/// the person received, and one of those may have such a name.
const TAILS: &[&str] = if cfg!(target_os = "macos") { &["host.err", "host.out", "ledger.csv"] } else { &[] };
const TAIL_MAX: u64 = 64 << 20;
const TAIL_KEEP: u64 = 32 << 20;
/// Keep the last `keep` bytes from a line start. The writer must append
/// (O_APPEND), so its next line lands at the new end.
fn trim_tail(path: &Path, max: u64, keep: u64) {
    use std::io::{Read, Seek, SeekFrom, Write};
    let Ok(mut f) = std::fs::OpenOptions::new().read(true).write(true).open(path) else { return };
    let Ok(len) = f.metadata().map(|m| m.len()) else { return };
    if len <= max {
        return;
    }
    let mut tail = vec![];
    if f.seek(SeekFrom::Start(len - keep)).is_err() || Read::by_ref(&mut f).take(keep).read_to_end(&mut tail).is_err() {
        return;
    }
    let start = tail.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1);
    let note = format!("[laminar: older lines trimmed to keep the newest {} MB]\n", keep >> 20);
    if f.set_len(0).is_ok() && f.seek(SeekFrom::Start(0)).is_ok() {
        let _ = f.write_all(note.as_bytes()).and_then(|()| f.write_all(&tail[start..]));
    }
}

/// The programs' own small logs beside them. Each keeps itself short, so they
/// only count. No more than they can be, as on an iPhone a file that the person
/// received may have such a name.
const SMALL: [&str; 7] =
    ["laminar.log", "laminar.log.1", "attempts.events", "attempts.events.1", "viewer.log", "viewer.log.old", "app.log"];
const SMALL_MAX: u64 = 8 << 20;

/// A session whose files changed this recently may still be running, in
/// this process or another: two viewers share one folder on the Windows PC, and each
/// knows only its own sessions.
const LIVE: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Whether a session's logs are being written, by any process: a file of
/// it changed within the last 5 minutes (or, on Windows, is open). Times come
/// from each file, not the folder listing, which Windows leaves old while a
/// file is open.
pub fn in_use(dir: &Path, id: u64) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| super::logs::id(&e.file_name().to_string_lossy()) == Some(id))
        .any(|e| live(&e.path()))
}

/// A file another process may be writing: changed within LIVE, or (Windows,
/// where an open file's time is updated late) open in any process.
fn live(path: &Path) -> bool {
    let recent = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        // Up to a day ahead: the clock was put back while a session was running.
        .is_some_and(|t| t.elapsed().map_or_else(|e| e.duration() < std::time::Duration::from_secs(86400), |age| age < LIVE));
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Without sharing, the open fails while anyone holds the file.
        const SHARING_VIOLATION: i32 = 32;
        let open = std::fs::OpenOptions::new().read(true).share_mode(0).open(path);
        if open.is_err_and(|e| e.raw_os_error() == Some(SHARING_VIOLATION)) {
            return true;
        }
    }
    recent
}

/// Bring `dir`, and the other folders of Laminar's on this machine, within the
/// budget. `running` lists this process's sessions; any session whose files are
/// live is kept too, whoever writes it.
pub fn prune_except(dir: &Path, running: &[u64]) {
    prune_together(dir, &homes(), running, free(dir).map_or(0, |f| FREE.saturating_sub(f)));
}
/// `short` is what the disk that holds `dir` lacks. Another folder may be on
/// another disk, so only `dir`'s own files go for it.
fn prune_together(dir: &Path, homes: &[PathBuf], running: &[u64], mut short: u64) {
    for name in TAILS {
        trim_tail(&dir.join(name), TAIL_MAX, TAIL_KEEP);
    }
    let dirs = together(dir, homes);
    // One program at a time: on Windows a file that the other is just deleting looks
    // like one in use, and the next oldest would go instead. The other does it for both.
    let _one = match dirs.iter().filter_map(|d| std::fs::canonicalize(d).ok()).min().filter(|_| dirs.len() > 1) {
        Some(first) => match std::fs::File::options().write(true).create(true).truncate(false).open(first.join("clean-up.lock")) {
            Ok(lock) if matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)) => return,
            lock => lock.ok(),
        },
        None => None,
    };
    let mut plan: Vec<_> = dirs.iter().flat_map(|d| plan(d)).collect();
    plan.sort_by_key(|a| (a.0, a.1));
    let small = |d: &PathBuf| -> u64 {
        let tails: u64 = TAILS.iter().map(|n| size(&d.join(n))).sum();
        tails + SMALL.iter().map(|n| size(&d.join(n)).min(SMALL_MAX)).sum::<u64>()
    };
    let mut logs = plan.iter().map(|p| p.2).sum::<u64>() + dirs.iter().map(small).sum::<u64>();
    let keep: std::collections::HashSet<u64> = plan
        .iter()
        .filter(|p| !p.3.is_dir() && (running.contains(&p.1) || live(&p.3)))
        .map(|p| p.1)
        .collect();
    for (order, id, bytes, path) in plan {
        let rows = order == 0 && path.is_dir();
        let own = if rows { path.parent().and_then(Path::parent) } else { path.parent() } == Some(dir);
        if logs <= BUDGET && (short == 0 || !own) {
            continue;
        }
        // A flight folder is dated by its last change: one changed in the
        // last hour may be a session the viewer has not said is running.
        if keep.contains(&id) || path.is_dir() && now_us().saturating_sub(id) < 3_600_000_000 {
            continue;
        }
        let gone = if path.is_dir() {
            remove_folder(&path, if rows { &ROWS } else { &FLIGHT })
        } else {
            std::fs::remove_file(&path)
        };
        // The other program may be at it too: what it took is gone as well.
        if gone.is_ok() || gone.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            logs = logs.saturating_sub(bytes);
            if own {
                short = short.saturating_sub(bytes);
            }
        }
    }
}

static RUNNING: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(vec![]);
/// A session that logs: its files are never pruned while it runs.
pub struct Running(u64);
impl Running {
    pub fn new(id: u64) -> Self {
        RUNNING.lock().unwrap_or_else(|e| e.into_inner()).push(id);
        Self(id)
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        let mut all = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = all.iter().position(|&id| id == self.0) {
            all.swap_remove(i);
        }
    }
}

/// Delete these sessions' logs, for the history page. A running session is
/// refused. Returns the ids deleted.
pub fn delete(dir: &Path, ids: &[u64]) -> Vec<u64> {
    let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut done = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        if path.is_dir() {
            continue; // see delete_flights
        }
        let Some(id) = id(&name).filter(|id| ids.contains(id) && !running.contains(id)) else {
            continue;
        };
        if std::fs::remove_file(path).is_ok() && !done.contains(&id) {
            done.push(id);
        }
    }
    done
}

/// Delete the flight folders last written between these two seconds, as a session's
/// from its start until a little after its end. One still being written stays.
pub fn delete_flights(dir: &Path, from: u32, to: u32) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let folder = e.file_type().is_ok_and(|t| t.is_dir());
        let Some(t) = flight(&e.path(), &e.file_name().to_string_lossy()).filter(|_| folder) else { continue };
        let s = t / 1_000_000;
        if (u64::from(from)..=u64::from(to)).contains(&s) && now_us().saturating_sub(t) > 10_000_000 {
            let _ = remove_folder(&e.path(), &FLIGHT);
        }
    }
}

static DIR: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// This app's log folder, once any session names it.
pub fn folder(dir: &Path) {
    *DIR.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir.to_owned());
}

/// How a connection attempt went: ids only, never names, addresses or keys.
pub struct Attempt<'a> {
    /// person, automatic or pairing.
    pub kind: &'a str,
    /// 16 hex digits, legacy or none.
    pub pairing: &'a str,
    /// picture, session, refused or failed.
    pub result: &'a str,
    pub reason: &'a str,
    pub ms: u64,
}
impl Attempt<'_> {
    pub fn line(&self) -> String {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let clean = |s: &str| s.replace([',', '\n', ' '], "-");
        format!(
            "attempt,{}.{:03},{},{},{},{},{}\n",
            ms / 1000,
            ms % 1000,
            clean(self.kind),
            clean(self.pairing),
            clean(self.result),
            clean(self.reason),
            self.ms
        )
    }
}
/// An attempt with no session id goes to attempts.events, which rolls to
/// attempts.events.1 at 256 KB.
pub fn attempt(a: &Attempt) {
    if !crate::logs() {
        return;
    }
    let Some(dir) = DIR.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return };
    attempt_in(&dir, a);
}
fn attempt_in(dir: &Path, a: &Attempt) {
    if dir.join("logs-off").exists() {
        return;
    }
    let path = dir.join("attempts.events");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 << 10) {
        let _ = std::fs::rename(&path, dir.join("attempts.events.1"));
    }
    use std::io::Write;
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| f.write_all(a.line().as_bytes()));
}

pub fn prune(dir: &Path) {
    let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).clone();
    prune_except(dir, &running);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hosts_own_output_keeps_its_newest_lines() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host.err");
        let mut w = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
        for i in 0..2000 {
            writeln!(w, "line {i:05} of the host's output").unwrap();
        }
        trim_tail(&path, 10_000, 4_000);
        writeln!(w, "after").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("[laminar: older lines trimmed"));
        assert!(lines[1].starts_with("line ") && lines[1].len() == lines[2].len(), "{}", lines[1]);
        assert_eq!(lines[lines.len() - 2], "line 01999 of the host's output");
        assert_eq!(*lines.last().unwrap(), "after");
        assert!(text.len() < 4_200);
    }

    #[test]
    fn only_a_mac_hosts_output_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["host.err", "host.out", "ledger.csv", "notes.csv"] {
            let path = dir.path().join(name);
            std::fs::File::create(&path).unwrap().set_len(TAIL_MAX + 1).unwrap();
            prune_except(dir.path(), &[]);
            let cut = size(&path) <= TAIL_MAX;
            assert_eq!(cut, cfg!(target_os = "macos") && name != "notes.csv", "{name}");
        }
    }

    /// Make a file look an hour old, as a finished session's would.
    fn aged(path: &Path) {
        let then = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options().write(true).open(path).unwrap().set_modified(then).unwrap();
    }

    #[test]
    fn another_processs_running_session_is_never_pruned() {
        // Two viewers in one folder: this one knows only its own session,
        // the other's is being written.
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mb = 1 << 20;
        let file = |name: &str, n: u64| std::fs::File::create(d.join(name)).unwrap().set_len(n).unwrap();
        file("1797900000000101.viewer.1.frames.zst", 10 * mb);
        file("1797900000000102.viewer.0.frames.zst", 600 * mb);
        file("1797900000000001.viewer.0.frames.zst", 600 * mb);
        aged(&d.join("1797900000000001.viewer.0.frames.zst"));
        prune_except(d, &[1797900000000101]);
        assert!(d.join("1797900000000102.viewer.0.frames.zst").exists(), "the other viewer's live file");
        assert!(in_use(d, 1797900000000102) && !in_use(d, 1797900000000001));
        assert!(!d.join("1797900000000001.viewer.0.frames.zst").exists(), "an old session goes");
        // An hour later the other session is over: it may go.
        aged(&d.join("1797900000000102.viewer.0.frames.zst"));
        file("1797999999999999.viewer.0.frames.zst", 600 * mb);
        aged(&d.join("1797999999999999.viewer.0.frames.zst"));
        prune_except(d, &[1797900000000101]);
        assert!(!d.join("1797900000000102.viewer.0.frames.zst").exists());
    }

    #[test]
    fn a_flight_folder_is_pruned_by_whichever_file_it_still_has() {
        // An old folder past the budget goes whatever Flight.swift writes
        // into it, so pruning never rests on one file (an empty frames.csv).
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600);
        for file in FLIGHT {
            let dir = tempfile::tempdir().unwrap();
            let flight = dir.path().join("01234567-89AB-CDEF-0123-456789ABCDEF");
            std::fs::create_dir(&flight).unwrap();
            let f = std::fs::File::create(flight.join(file)).unwrap();
            f.set_len(BUDGET + 1).unwrap();
            f.set_modified(old).unwrap();
            prune_except(dir.path(), &[]);
            assert!(!flight.exists(), "kept with only {file}");
        }
        // The Apple viewer still writes at least one of them into each folder.
        let swift = include_str!("../../../clients/apple/Flight.swift");
        assert!(FLIGHT.iter().any(|f| swift.contains(&format!("create(\"{f}\")"))), "Flight.swift writes no FLIGHT file");
        // A UUID folder with none of them isn't ours, and stays.
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("01234567-89AB-CDEF-0123-456789ABCDEF");
        std::fs::create_dir(&other).unwrap();
        std::fs::File::create(other.join("notes.txt")).unwrap().set_len(BUDGET + 1).unwrap();
        prune_except(dir.path(), &[]);
        assert!(other.join("notes.txt").exists());
    }

    #[test]
    fn a_folder_with_anything_else_in_it_is_somebodys_own() {
        let dir = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        let make = |name: &str, files: &[&str]| {
            let folder = dir.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            for file in files {
                let f = std::fs::File::create(folder.join(file)).unwrap();
                f.set_len(BUDGET + 1).unwrap();
                f.set_modified(old).unwrap();
            }
            folder
        };
        let theirs = make("01234567-89AB-CDEF-0123-456789ABCDEF", &["build.txt", "photo.jpg"]);
        prune_except(dir.path(), &[]);
        let at = old.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as u32;
        delete_flights(dir.path(), at - 5, at + 5);
        assert!(theirs.join("photo.jpg").exists());
        // Deleting a session takes its own folder along, and no other session's.
        let ours = make("11234567-89AB-CDEF-0123-456789ABCDEF", &["network.csv", "frames.csv"]);
        delete_flights(dir.path(), at + 1, at + 5);
        assert!(ours.exists());
        delete_flights(dir.path(), at - 5, at + 5);
        assert!(!ours.exists() && theirs.exists());
    }

    #[test]
    fn row_folders_share_the_budget_and_only_our_old_files_go() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let rows = dir.join("rows");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        let make = |name: &str| {
            let folder = rows.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            for file in ROWS {
                let f = std::fs::File::create(folder.join(file)).unwrap();
                f.set_len(BUDGET / 2 + 1).unwrap();
                f.set_modified(old).unwrap();
            }
            folder
        };
        let stale = make(&"a".repeat(64));
        let active = make(&"b".repeat(64));
        std::fs::write(active.join("frames.csv"), "new").unwrap();
        let mixed = make(&"c".repeat(64));
        std::fs::write(mixed.join("notes"), "personal").unwrap();
        let other = make("other");
        prune_together(dir, &[], &[], 0);
        assert!(!stale.exists());
        for folder in [active, mixed, other] {
            assert!(ROWS.iter().all(|file| folder.join(file).exists()));
        }
    }

    #[test]
    fn a_flight_folder_changed_this_hour_is_kept_even_past_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let flight = dir.path().join("01234567-89AB-CDEF-0123-456789ABCDEF");
        std::fs::create_dir(&flight).unwrap();
        // Sparse: counts as past the budget without filling the disk.
        std::fs::File::create(flight.join("frames.csv")).unwrap().set_len(BUDGET + 1).unwrap();
        // The folder's own date is when the session began, and it may run for hours.
        #[cfg(not(windows))]
        let began = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 3600);
        // Windows opens no folder this way.
        #[cfg(not(windows))]
        std::fs::File::open(&flight).unwrap().set_modified(began).unwrap();
        prune_except(dir.path(), &[]);
        assert!(flight.join("frames.csv").exists());
    }

    #[test]
    fn an_attempt_is_one_line_of_seven_fields() {
        let dir = tempfile::tempdir().unwrap();
        let a = Attempt { kind: "person", pairing: "none", result: "refused", reason: "busy, 1.2.3.4", ms: 12 };
        attempt_in(dir.path(), &a);
        let line = std::fs::read_to_string(dir.path().join("attempts.events")).unwrap();
        assert!(line.starts_with("attempt,") && line.ends_with(",person,none,refused,busy--1.2.3.4,12\n"), "{line}");
        assert_eq!(line.split(',').count(), 7, "{line}");
    }

    #[test]
    fn frame_detail_goes_first_then_old_sessions_and_never_the_running_one() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let file = |name: &str, n: usize| std::fs::write(d.join(name), vec![0u8; n]).unwrap();
        let mb = 1 << 20;
        file("1797900000000001.host.0.frames.zst", 400 * mb);
        file("1797900000000001.host.seconds", mb);
        file("1797900000000002.host.0.frames.zst", 400 * mb);
        file("1797900000000002.host.seconds", 300 * mb);
        file("1797900000000003.host.0.frames.zst", 400 * mb);
        file("notes.txt", 10);
        for e in std::fs::read_dir(d).unwrap().flatten() {
            aged(&e.path());
        }
        prune_except(d, &[1797900000000003]);
        let _keep = Running::new(1797900000000003);
        assert_eq!(delete(d, &[1797900000000003, 1797900000000001]), vec![1797900000000001]);
        assert!(!d.join("1797900000000001.host.seconds").exists());
        let left = |name: &str| d.join(name).exists();
        // 1.5 GB: the oldest detail goes, then the next, never the running session.
        assert!(!left("1797900000000001.host.0.frames.zst"));
        assert!(!left("1797900000000002.host.0.frames.zst"));
        assert!(left("1797900000000003.host.0.frames.zst"));
        assert!(left("notes.txt"));
    }

    #[test]
    fn viewing_and_sharing_have_one_limit_together() {
        let root = tempfile::tempdir().unwrap();
        let [share, view, old, test] = ["share", "view", "share-tail", "test"].map(|n| {
            let d = root.path().join(n);
            std::fs::create_dir(&d).unwrap();
            d
        });
        let homes = [share.clone(), view.clone(), root.path().join("missing")];
        let file = |d: &Path, name: &str, mb: u64| {
            let path = d.join(name);
            std::fs::File::create(&path).unwrap().set_len(mb << 20).unwrap();
            aged(&path);
            path
        };
        let first = file(&view, "1797900000000001.viewer.0.frames.zst", 300);
        let summary = file(&view, "1797900000000001.viewer.seconds", 1);
        let second = file(&share, "1797900000000002.host.0.frames.zst", 300);
        let third = file(&view, "1797900000000003.viewer.0.frames.zst", 300);
        let fourth = file(&share, "1797900000000004.host.0.frames.zst", 300);
        let theirs = file(&view, "1797900000000001.viewer.photo", 300);
        // Neither of these is one of Laminar's folders.
        let tail = file(&old, "1797900000000000.host.0.frames.zst", 900);
        let trial = file(&test, "1797900000000000.host.0.frames.zst", 900);
        // Being written by the other program, so it stays though it's the oldest.
        std::fs::File::options().write(true).open(&first).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
        // Neither folder has 1 GB, but both do. A test's folder prunes no other.
        prune_together(&test, &homes, &[], 0);
        assert!([&first, &summary, &second, &third, &fourth, &trial].iter().all(|f| f.exists()));
        prune_together(&share, &homes, &[], 0);
        assert!(!second.exists() && [&first, &summary, &third, &fourth].iter().all(|f| f.exists()));
        // The other program's clean-up sees the same, with its own log counted.
        std::fs::File::create(view.join("viewer.log")).unwrap().set_len(5 << 30).unwrap();
        prune_together(&view, &homes, &[], 0);
        assert!(third.exists(), "a small log counts for no more than it can be");
        let last = file(&share, "1797900000000005.host.0.frames.zst", 200);
        prune_together(&view, &homes, &[], 0);
        assert!(!third.exists() && [&first, &summary, &fourth, &last].iter().all(|f| f.exists()));
        assert!([&theirs, &tail, &trial, &view.join("viewer.log")].iter().all(|f| f.exists()));
    }

    #[test]
    fn two_programs_at_once_delete_no_more_than_one() {
        for _ in 0..10 {
            let root = tempfile::tempdir().unwrap();
            let homes = ["share", "view"].map(|n| root.path().join(n));
            homes.iter().for_each(|d| std::fs::create_dir(d).unwrap());
            // 2 GB, half in each folder, by turns.
            let all: Vec<_> = (0..40)
                .map(|n| homes[n % 2].join(format!("17979000000001{n:02}.{}.0.frames.zst", ["host", "viewer"][n % 2])))
                .collect();
            for path in &all {
                std::fs::File::create(path).unwrap().set_len(50 << 20).unwrap();
                aged(path);
            }
            let photo = homes[0].join("photo.jpg");
            std::fs::File::create(&photo).unwrap().set_len(2 << 30).unwrap();
            let both = std::sync::Barrier::new(2);
            std::thread::scope(|s| {
                for dir in &homes {
                    s.spawn(|| {
                        both.wait();
                        prune_together(dir, &homes, &[], 0);
                    });
                }
            });
            // The newest 1,000 MB are left, and what isn't Laminar's.
            let left: Vec<_> = all.iter().map(|p| p.exists()).collect();
            assert_eq!(left, [[false; 20], [true; 20]].concat());
            assert!(photo.exists());
        }
    }

    #[test]
    fn a_full_disk_costs_only_the_programs_own_folder() {
        let root = tempfile::tempdir().unwrap();
        let [share, view] = ["share", "view"].map(|n| root.path().join(n));
        let file = |d: &Path, name: &str| {
            std::fs::create_dir_all(d).unwrap();
            let path = d.join(name);
            std::fs::File::create(&path).unwrap().set_len(10 << 20).unwrap();
            aged(&path);
            path
        };
        // The other's are the oldest, and may be on another disk.
        let theirs = file(&view, "1797900000000001.viewer.0.frames.zst");
        let own = ["1797900000000002.host.0.frames.zst", "1797900000000003.host.0.frames.zst"].map(|n| file(&share, n));
        let homes = [share.clone(), view.clone()];
        prune_together(&share, &homes, &[], 5 << 20);
        assert!(theirs.exists() && !own[0].exists() && own[1].exists());
        prune_together(&share, &homes, &[], 1 << 30);
        assert!(theirs.exists() && !own[1].exists());
    }

    #[test]
    #[cfg(unix)]
    fn a_link_and_what_it_points_to_stay() {
        let root = tempfile::tempdir().unwrap();
        let [share, view, theirs] = ["share", "view", "theirs"].map(|n| root.path().join(n));
        [&share, &view, &theirs].iter().for_each(|d| std::fs::create_dir(d).unwrap());
        std::fs::write(theirs.join("frames.csv"), "theirs").unwrap();
        std::fs::write(theirs.join("note"), "theirs").unwrap();
        let link = |to: &Path, at: PathBuf| std::os::unix::fs::symlink(to, at).unwrap();
        link(&theirs, view.join("session-1797900000000001.txt"));
        link(&theirs, view.join("0A1B2C3D-0000-4000-8000-00000000000A"));
        link(&theirs.join("note"), share.join("clean-up.lock"));
        let old = view.join("1797900000000002.viewer.0.frames.zst");
        std::fs::File::create(&old).unwrap().set_len(BUDGET + 1).unwrap();
        aged(&old);
        prune_together(&share, &[share.clone(), view.clone()], &[], 0);
        assert!(!old.exists() && view.join("session-1797900000000001.txt").exists());
        for file in ["frames.csv", "note"] {
            assert_eq!(std::fs::read_to_string(theirs.join(file)).unwrap(), "theirs");
        }
    }

    #[test]
    fn a_running_session_stays_when_the_clock_is_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = |id: &str, ahead: u64| {
            let path = dir.path().join(format!("{id}.viewer.0.frames.zst"));
            let f = std::fs::File::create(&path).unwrap();
            f.set_len(BUDGET).unwrap();
            f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(ahead)).unwrap();
            path
        };
        let (running, wrong) = (file("1797900000000001", 3600), file("1797900000000002", 400 * 86400));
        prune_together(dir.path(), &[], &[], 0);
        assert!(running.exists() && !wrong.exists());
    }

    #[test]
    fn one_folder_by_two_names_counts_once() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("logs");
        std::fs::create_dir(&dir).unwrap();
        let again = root.path().join("logs/../logs");
        assert_eq!(together(&dir, &[again.clone(), dir.clone()]), [dir.clone()]);
        assert_eq!(together(&dir, &[root.path().join("missing")]), [dir]);
    }

    #[test]
    fn names_carry_their_session() {
        assert_eq!(id("frames-1797900000000103.viewer.csv"), Some(1797900000000103));
        assert_eq!(id("session-1797900000000103.host.csv"), Some(1797900000000103));
        assert_eq!(id("1797900000000103.host.2.frames.zst"), Some(1797900000000103));
        assert_eq!(id("1797900000000103.viewer.events"), Some(1797900000000103));
        assert_eq!(id(".frame-ranges.json"), None);
    }

    #[test]
    fn files_that_are_not_ours_are_never_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let theirs = [
            "20261221_photo.jpg",
            "20261221-notes",
            "session-20261221-plan.txt",
            "1797900000000001.host.notes",
            "frames-1797900000000001.csv",
            "session-1797900000000001.csv.bak",
            "123456.host.seconds",
        ];
        for name in theirs {
            std::fs::write(d.join(name), vec![0u8; 1 << 20]).unwrap();
        }
        std::fs::create_dir(d.join("20261221-trip")).unwrap();
        std::fs::write(d.join("20261221-trip/a.jpg"), b"x").unwrap();
        // A folder named like a log is still not ours.
        std::fs::create_dir(d.join("1797900000000001.host.seconds.d")).unwrap();
        let ours = "1797900000000077.host.seconds";
        std::fs::write(d.join(ours), b"x").unwrap();
        // Everything goes that may: free space is short on any real disk.
        for name in theirs {
            assert_eq!(id(name), None, "{name}");
        }
        prune_except(d, &[]);
        let _ = delete(d, &[1797900000000001, 1797900000000077, 20261221]);
        for name in theirs {
            assert!(d.join(name).exists(), "{name}");
        }
        assert!(d.join("20261221-trip/a.jpg").exists());
        assert!(d.join("1797900000000001.host.seconds.d").exists());
        assert!(!d.join(ours).exists());
    }
}
