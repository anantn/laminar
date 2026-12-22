//! Detail lines (per input, per frame, per controller sample, the display
//! steps) go to one capped file beside the session logs, never to the
//! console: `laminar.log`, at most `CAP` bytes, then `laminar.log.1`, so two
//! files at most. Under the session logs' off switch: with logs off, or before
//! the app names the folder, detail lines are dropped. The console keeps a
//! start line, a viewer coming and going, and errors.
//! The file sits in the host's report folder: beside host.err on a Mac, in
//! ~/.laminar on Linux, in the working folder on Windows.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const CAP: u64 = 8 << 20;
const NAME: &str = "laminar.log";

struct Log {
    dir: PathBuf,
    file: Option<std::io::BufWriter<std::fs::File>>,
    size: u64,
    flushed: std::time::Instant,
}

static LOG: Mutex<Option<Log>> = Mutex::new(None);

/// Where detail lines go, or None to drop them (logs off).
pub fn folder(dir: Option<&Path>) {
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = log.as_mut()
        && let Some(f) = l.file.as_mut()
    {
        let _ = f.flush();
    }
    *log = dir.map(|d| Log {
        dir: d.to_owned(),
        file: None,
        size: 0,
        flushed: std::time::Instant::now(),
    });
}

/// One detail line; free text gets the wall time in milliseconds in front.
pub fn line(text: &str) {
    let mut guard = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let Some(log) = guard.as_mut() else { return };
    let path = log.dir.join(NAME);
    if log.file.is_none() {
        let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else {
            return;
        };
        log.size = f.metadata().map(|m| m.len()).unwrap_or(0);
        log.file = Some(std::io::BufWriter::new(f));
    }
    if log.size >= CAP {
        log.file = None;
        let _ = std::fs::rename(&path, log.dir.join(format!("{NAME}.1")));
        let Ok(f) = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&path)
        else {
            return;
        };
        log.size = 0;
        log.file = Some(std::io::BufWriter::new(f));
    }
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    // Rows of the ledger ("dispatch,…", "prepared,…") carry their own clock
    // and stay as they were, so tools that read them need no change.
    let tagged = text.split_once(',').is_some_and(|(tag, _)| {
        !tag.is_empty() && tag.bytes().all(|b| b.is_ascii_lowercase())
    });
    let row = if tagged { format!("{text}\n") } else { format!("{ms} {text}\n") };
    if let Some(f) = log.file.as_mut() {
        if f.write_all(row.as_bytes()).is_ok() {
            log.size += row.len() as u64;
        }
        // Free text is rare and read by tests as it happens; ledger rows are
        // many, so they reach the file within a second of the next one.
        if !tagged || log.flushed.elapsed().as_secs() >= 1 {
            let _ = f.flush();
            log.flushed = std::time::Instant::now();
        }
    }
}

/// A ledger row ("dispatch,…", "prepared,…", "input,…"): to the file, and
/// with LAMINAR_LEDGER set also to the console as before, where
/// a script can read whether someone is using a host.
pub fn ledger(text: &str) {
    line(text);
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("LAMINAR_LEDGER").is_some()) {
        eprintln!("{text}");
    }
}

/// Write what is buffered (at the end of a session).
pub fn flush() {
    let mut guard = LOG.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = guard.as_mut().and_then(|l| l.file.as_mut()) {
        let _ = f.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Detail stays under two capped files, and nothing is written with
    // logs off.
    #[test]
    fn detail_is_capped_and_follows_the_switch() {
        let dir = std::env::temp_dir().join(format!("diag-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        folder(None);
        line("dropped");
        assert!(!dir.join(NAME).exists());
        folder(Some(&dir));
        let row = "x".repeat(1000);
        for _ in 0..(CAP / 1000 * 2 + 50) {
            line(&row);
        }
        flush();
        let a = std::fs::metadata(dir.join(NAME)).unwrap().len();
        let b = std::fs::metadata(dir.join(format!("{NAME}.1"))).unwrap().len();
        assert!(a <= CAP + 2000 && b <= CAP + 2000, "{a} {b}");
        folder(None);
        std::fs::remove_dir_all(&dir).ok();
    }
}
