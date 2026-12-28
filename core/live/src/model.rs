//! The speech model on a host: off until someone turns dictation on, then
//! downloaded once, checked, and removable. The files are the only record, so
//! a setup window and the host may be different processes.
use super::ffi::status;
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CStr, c_char},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct File {
    name: &'static str,
    size: u64,
    sha256: &'static str,
    /// An archive: only what is in it stays, in this folder, which is of no use
    /// without the file named second.
    folder: Option<(&'static str, &'static str)>,
    /// Where it comes from, if not from the others' place.
    url: Option<&'static str>,
}
struct Source<'a> {
    url: &'a str,
    files: &'a [File],
}
/// transcribe.cpp 0.6.0 for Windows with its licences, as `tools/speech.sh` packs it.
/// The installer goes without it: 57 MB that only a PC with dictation needs.
#[cfg(any(windows, test))]
const LIBRARY: File = File {
    name: "transcribe-native-0.6.0-windows-x86_64-cpu-vulkan.tar.gz",
    size: 18_044_508,
    sha256: "d30604227513b5b6545544940806379b5d4e2349efd47265d4db6611cdab453f",
    folder: Some(("speech-0.6.0", "transcribe.dll")), // PACKED and LIBRARY in recognize.rs
    url: Some("https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0/"),
};
// NVIDIA's parakeet-unified-en-0.6b, converted by the authors of
// transcribe.cpp and pinned to one revision. The licence and notice come with it.
const PARAKEET: Source = Source {
    url: "https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf/resolve/843b1b175ace04f5a89d379c79e2518c0d065b25/",
    files: &[LICENCE, NOTICE, MODEL],
};
/// The same with the library first, for a host that has none beside it.
#[cfg(windows)]
const BOTH: Source = Source { url: PARAKEET.url, files: &[LIBRARY, LICENCE, NOTICE, MODEL] };
const LICENCE: File = File {
    name: "LICENSE",
    size: 10_597,
    sha256: "99d771ff4869fcddca4907a360e04d4c0a4627dcdc0d74f6618acabe64da5e75",
    folder: None,
    url: None,
};
const NOTICE: File = File {
    name: "NOTICE",
    size: 472,
    sha256: "7ba185c5fee7bce29bf44ced41a7baa5bdd4393a6f394cd1d11bada44956b3a2",
    folder: None,
    url: None,
};
const MODEL: File = File {
    name: "parakeet-unified-en-0.6b-Q5_K_M.gguf",
    size: 540_795_264,
    sha256: "f9def6f9b4e83ab7d006df3e1b676dfa1f973a3b6da232a9c99fcaa66bcd2836",
    folder: None,
    url: None,
};
/// What this computer needs.
fn needed() -> &'static Source<'static> {
    #[cfg(windows)]
    if !super::recognize::beside() {
        return &BOTH;
    }
    &PARAKEET
}
/// The model's file, if dictation is on and it is all here.
pub(super) fn ready(dir: &Path) -> Option<PathBuf> {
    (dir.join(ON).exists() && needed().complete(dir)).then(|| dir.join(MODEL.name))
}
/// Exists while dictation is turned on.
pub(super) const ON: &str = "on";

const OFF: i32 = 0;
const DOWNLOADING: i32 = 1;
const READY: i32 = 2;
const FAILED: i32 = 3;

struct Work {
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    failure: Arc<Mutex<Option<String>>>,
    /// It takes the model away. Otherwise it downloads it.
    removing: bool,
}
impl Work {
    fn new(dir: &Path, removing: bool) -> Self {
        let (stop, done, failure) = Default::default();
        Work { dir: dir.into(), stop, done, failure, removing }
    }
}
static WORK: Mutex<Option<Work>> = Mutex::new(None);

impl Source<'_> {
    fn total(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
    /// Only checked files get their final name, so the size is enough here.
    fn has(&self, dir: &Path, f: &File) -> bool {
        if let Some((folder, library)) = f.folder {
            return dir.join(folder).join(library).exists();
        }
        fs::metadata(dir.join(f.name)).is_ok_and(|m| m.len() == f.size)
    }
    fn complete(&self, dir: &Path) -> bool {
        self.files.iter().all(|f| self.has(dir, f))
    }
    fn have(&self, dir: &Path) -> u64 {
        let size = |f: &File| {
            if self.has(dir, f) {
                return f.size;
            }
            fs::metadata(part(dir, f)).map_or(0, |m| m.len().min(f.size))
        };
        self.files.iter().map(size).sum()
    }
    fn fetch(&self, dir: &Path, stop: &AtomicBool) -> Result<()> {
        fs::create_dir_all(dir)?;
        for f in self.files {
            if self.has(dir, f) {
                continue;
            }
            let part = part(dir, f);
            // A bad copy is thrown away once, then it is the server's fault.
            for again in [true, false] {
                let have = fs::metadata(&part).map_or(0, |m| m.len());
                if have > f.size {
                    fs::remove_file(&part)?;
                }
                if have != f.size {
                    curl(&format!("{}{}", f.url.unwrap_or(self.url), f.name), &part, stop)?;
                    // curl calls a missing file a success when it resumes.
                    ensure!(part.exists(), crate::listed!("The download failed. Try again."));
                }
                if checksum(&part, stop)? == f.sha256 {
                    break;
                }
                fs::remove_file(&part)?;
                ensure!(again, crate::listed!("The downloaded file was damaged. Try again."));
            }
            match f.folder {
                None => fs::rename(&part, dir.join(f.name))?,
                Some((folder, _)) => {
                    unpack(dir, &part, folder)?;
                    fs::remove_file(&part)?;
                }
            }
        }
        Ok(())
    }
}
fn part(dir: &Path, f: &File) -> PathBuf {
    dir.join(format!("{}.part", f.name))
}
/// The checked archive's files in this folder of `dir`, which is there only once
/// all of them are. Windows 10 and later have tar, as macOS and Linux do.
fn unpack(dir: &Path, archive: &Path, folder: &str) -> Result<()> {
    let to = dir.join(folder);
    let new = to.with_extension("new");
    clear(&new)?;
    fs::create_dir_all(&new)?;
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let root = std::env::var_os("SystemRoot").context("SystemRoot")?;
        let mut c = Command::new(Path::new(&root).join("System32\\tar.exe"));
        c.creation_flags(0x0800_0000); // no console window
        c
    };
    #[cfg(not(windows))]
    let mut command = Command::new("tar");
    // Names only: Windows' tar may not read a path with letters of another script.
    let name = |p: &Path| p.file_name().map(|n| n.to_owned()).unwrap_or_default();
    command.current_dir(dir).arg("-xzf").arg(name(archive)).arg("-C").arg(name(&new));
    // The names in there start with a folder of their own.
    command.args(["--strip-components", "1"]);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let done = command.status()?;
    ensure!(done.success(), crate::listed!("Couldn’t save the download. Make sure there’s enough disk space."));
    clear(&to)?; // one that lost its library
    Ok(fs::rename(&new, to)?)
}
fn clear(folder: &Path) -> Result<()> {
    match fs::remove_dir_all(folder) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
fn checksum(path: &Path, stop: &AtomicBool) -> Result<String> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let (mut hash, mut buffer) = (Sha256::new(), vec![0; 1 << 20]);
    loop {
        ensure!(!stop.load(Ordering::Relaxed), "stopped");
        match file.read(&mut buffer)? {
            0 => return Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect()),
            n => hash.update(&buffer[..n]),
        }
    }
}
/// Adds what is missing to `to`. A lost connection is tried again three times.
fn curl(url: &str, to: &Path, stop: &AtomicBool) -> Result<()> {
    let mut wait = 1;
    loop {
        let code = curl_once(url, to, stop)?;
        match code {
            Some(0) => return Ok(()),
            Some(5..=7 | 18 | 22 | 28 | 35 | 52 | 56) if wait < 8 => {
                for _ in 0..wait * 20 {
                    ensure!(!stop.load(Ordering::Relaxed), "stopped");
                    thread::sleep(Duration::from_millis(50));
                }
                wait *= 2;
            }
            Some(23) => {
                bail!(crate::listed!("Couldn’t save the download. Make sure there’s enough disk space."))
            }
            Some(5..=7 | 18 | 28 | 35 | 52 | 56) => {
                bail!(crate::listed!("Couldn’t reach the download server. Check your internet connection and try again."))
            }
            code => {
                eprintln!("speech model: curl ended with {}", code.unwrap_or(-1));
                bail!(crate::listed!("The download failed. Try again."))
            }
        }
    }
}
/// macOS, Windows 10 and later, and the Deck all have curl. It uses the
/// system's certificates and proxy. It hands the bytes to this process, which
/// writes them: so it ends with this process, and never writes to a file that
/// the next host goes on with.
fn curl_once(url: &str, to: &Path, stop: &AtomicBool) -> Result<Option<i32>> {
    let mut file = fs::OpenOptions::new().create(true).append(true).open(to)?;
    let from = file.metadata()?.len().to_string();
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let root = std::env::var_os("SystemRoot").context("SystemRoot")?;
        let mut c = Command::new(Path::new(&root).join("System32\\curl.exe"));
        c.creation_flags(0x0800_0000); // no console window
        c
    };
    #[cfg(target_os = "macos")]
    let mut command = Command::new("/usr/bin/curl");
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut command = Command::new("curl");
    let scheme = if cfg!(test) { "=file" } else { "=https" };
    let mut child = command
        .args([
            "-q",
            "--fail",
            "--location",
            "--silent",
            "--proto",
            scheme,
            "--proto-redir",
            scheme,
        ])
        .args(["--connect-timeout", "20", "--speed-limit", "1000", "--speed-time", "60"])
        .args(["--no-buffer", "--continue-at", &from])
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context(crate::listed!("The download needs curl. Install it and try again."))?;
    let mut bytes = child.stdout.take().context("curl")?;
    // Ends with curl. If the disk is full, curl ends with it.
    let writer = thread::spawn(move || std::io::copy(&mut bytes, &mut file).is_ok());
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if stop.load(Ordering::Relaxed) {
            child.kill()?;
            child.wait()?;
            _ = writer.join();
            bail!("stopped");
        }
        thread::sleep(Duration::from_millis(50));
    };
    Ok(if writer.join().unwrap_or(false) { status.code() } else { Some(23) })
}

/// Stop this process's download, if it has one, and wait for it.
fn halt(work: &mut Option<Work>) {
    if let Some(w) = work.take() {
        w.stop.store(true, Ordering::Relaxed);
        while !w.done.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(5));
        }
    }
}
fn gone(name: &Path) -> Result<()> {
    match fs::remove_file(name) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
/// Everything of the model that can go, and an error if something had to stay.
fn remove(source: &Source, dir: &Path) -> Result<()> {
    let mut all = Ok(());
    for f in source.files {
        all = all.and(gone(&part(dir, f)));
        all = all.and(match f.folder {
            Some((folder, _)) => put_away(&dir.join(folder)),
            None => gone(&dir.join(f.name)),
        });
    }
    all
}
/// Counts for nothing from the first moment, also while files in it are in use.
fn put_away(folder: &Path) -> Result<()> {
    let new = folder.with_extension("new");
    clear(&new)?;
    if folder.exists() {
        fs::rename(folder, &new)?;
        clear(&new)?;
    }
    Ok(())
}
fn setup(source: &'static Source, dir: &Path, action: i32) -> Result<(i32, u64, String)> {
    let mut work = WORK.lock().unwrap();
    match action {
        0 => {}
        1 => {
            fs::create_dir_all(dir)?;
            fs::write(dir.join(ON), "")?;
            if work.as_ref().is_some_and(|w| w.removing) {
                halt(&mut work);
            }
            let busy =
                work.as_ref().is_some_and(|w| w.dir == dir && !w.done.load(Ordering::Acquire));
            if !busy && !source.complete(dir) {
                halt(&mut work);
                let w = Work::new(dir, false);
                let (to, stop, done, failure) =
                    (w.dir.clone(), w.stop.clone(), w.done.clone(), w.failure.clone());
                thread::spawn(move || {
                    if let Err(e) = source.fetch(&to, &stop) {
                        *failure.lock().unwrap() = Some(e.to_string());
                    }
                    done.store(true, Ordering::Release);
                });
                *work = Some(w);
            }
        }
        2 | 3 => {
            // Nobody else would finish a removal.
            if action == 3 || work.as_ref().is_some_and(|w| !w.removing) {
                halt(&mut work);
            }
            gone(&dir.join(ON))?;
            // Windows keeps what a recognizer still uses, and one that listens notices the switch only
            // after a second (switched_off). So whatever is left then goes a little later.
            if action == 3 && remove(source, dir).is_err() {
                let w = Work::new(dir, true);
                let (to, stop, done, failure) =
                    (w.dir.clone(), w.stop.clone(), w.done.clone(), w.failure.clone());
                thread::spawn(move || {
                    let began = Instant::now();
                    // Another process may have turned it on again.
                    while !stop.load(Ordering::Relaxed) && !to.join(ON).exists() {
                        if remove(source, &to).is_ok() {
                            break;
                        }
                        if began.elapsed() > Duration::from_secs(10) {
                            *failure.lock().unwrap() =
                                Some(crate::listed!("Couldn’t delete all the files. Try again later.").into());
                            break;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    done.store(true, Ordering::Release);
                });
                *work = Some(w);
            }
        }
        _ => bail!("unknown action"),
    }
    // Nobody asks again after a removal, so what is about to go is gone already.
    let going = work
        .as_ref()
        .is_some_and(|w| w.removing && w.dir == dir && !w.done.load(Ordering::Acquire));
    let have = if going { 0 } else { source.have(dir) };
    if !dir.join(ON).exists() {
        return Ok((OFF, have, String::new()));
    }
    if source.complete(dir) {
        return Ok((READY, have, String::new()));
    }
    let failure =
        work.as_ref().filter(|w| w.dir == dir).and_then(|w| w.failure.lock().unwrap().clone());
    Ok(match failure {
        Some(why) => (FAILED, have, why),
        None => (DOWNLOADING, have, String::new()),
    })
}

/// Where the model lives, for the host and its setup window alike.
pub(super) fn home() -> Result<PathBuf> {
    let var = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    #[cfg(target_os = "macos")]
    let base = var("HOME").map(|p| p.join("Library/Application Support/Laminar"));
    #[cfg(windows)]
    let base = var("LOCALAPPDATA").map(|p| p.join("Laminar"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = var("XDG_DATA_HOME")
        .or_else(|| var("HOME").map(|p| p.join(".local/share")))
        .map(|p| p.join("laminar"));
    Ok(base.context("no home folder")?.join("Dictation"))
}
/// `host --dictation [on | off | remove]`: the same switch without a window.
pub(super) fn command(word: Option<&str>) -> Result<()> {
    let action = match word {
        None => 0,
        Some("on") => 1,
        Some("off") => 2,
        Some("remove") => 3,
        Some(_) => bail!("--dictation [on | off | remove]"),
    };
    let dir = home()?;
    let mut now = setup(needed(), &dir, action)?;
    while action == 1 && now.0 == DOWNLOADING {
        eprint!("\r{} of {} MB ", now.1 / 1_000_000, needed().total() / 1_000_000);
        thread::sleep(Duration::from_millis(500));
        now = setup(needed(), &dir, 0)?;
    }
    // A removal would end with this process.
    while action == 3 {
        if let Some(w) = &*WORK.lock().unwrap() {
            if w.done.load(Ordering::Acquire) {
                match w.failure.lock().unwrap().take() {
                    Some(why) => bail!(why),
                    None => break,
                }
            }
        } else {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    match now.0 {
        OFF => println!("Dictation is off."),
        READY => println!("Dictation is on. The licence is in {}", dir.display()),
        DOWNLOADING => println!("Dictation is on, but its model isn’t all here. Turn it on again."),
        _ => bail!(now.2),
    }
    Ok(())
}

/// Dictation on this host. `dir` is where the model lives.
#[repr(C)]
pub(super) struct DictationModel {
    /// Bytes here, and in all. `total` is known before anything is downloaded.
    have: u64,
    total: u64,
    /// Why it failed, for the person. Empty otherwise.
    why: [u8; 256],
}
/// `dir` is NULL except in tests. Actions: 0 look, 1 turn on (downloads what is missing, or carries on), 2
/// turn off (keeps the model), 3 turn off and remove the model. Returns 0 off,
/// 1 downloading, 2 on and ready, 3 failed (1 tries again), -1 error. Returns
/// at once, so a setup window can look a few times a second. A host notices by
/// itself when the next viewer connects.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn dictation_setup(
    dir: *const c_char,
    action: i32,
    out: &mut DictationModel,
) -> i32 {
    status(|| {
        let dir = match dir.is_null() {
            true => home()?,
            false => PathBuf::from(unsafe { CStr::from_ptr(dir) }.to_str()?),
        };
        ensure!(dir.is_absolute(), "model directory");
        let (state, have, why) = setup(needed(), &dir, action)?;
        *out = DictationModel { have, total: needed().total(), why: [0; 256] };
        let mut n = why.len().min(255);
        while !why.is_char_boundary(n) {
            n -= 1;
        }
        out.why[..n].copy_from_slice(&why.as_bytes()[..n]);
        Ok(state)
    })
}

/// Files of the right size, for tests that never open them.
#[cfg(test)]
pub(super) fn pretend(dir: &Path) {
    fs::write(dir.join(ON), "").unwrap();
    for f in needed().files {
        fs::File::create(dir.join(f.name)).unwrap().set_len(f.size).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(source: &'static Source, dir: &Path) -> (i32, u64, String) {
        for _ in 0..1000 {
            let now = setup(source, dir, 0).unwrap();
            if now.0 != DOWNLOADING {
                return now;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("still downloading");
    }

    // One test, because a process has one download at a time.
    #[test]
    fn turn_on_download_resume_and_remove() -> Result<()> {
        let (server, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let dir = home.path().join("dictation");
        let body = vec![7u8; 300_000];
        let sha: String = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
        let files = vec![File { name: "model", size: 300_000, sha256: sha.leak(), folder: None, url: None }];
        let url = format!("file://{}/", server.path().display());
        let source: &'static Source =
            Box::leak(Box::new(Source { url: url.leak(), files: files.leak() }));

        // Looking never creates or downloads anything.
        assert_eq!(setup(source, &dir, 0)?, (OFF, 0, String::new()));
        assert!(!dir.exists());
        // Nothing there yet: it fails, says so, and can be tried again.
        setup(source, &dir, 1)?;
        let (state, _, why) = wait(source, &dir);
        assert_eq!(state, FAILED);
        assert!(why.starts_with("The download failed"), "{why}");
        // A damaged file is never used.
        fs::write(server.path().join("model"), vec![8u8; 300_000])?;
        setup(source, &dir, 1)?;
        assert_eq!(wait(source, &dir).2, "The downloaded file was damaged. Try again.");
        assert!(!dir.join("model").exists() && !dir.join("model.part").exists());
        // The rest of a partial download is enough.
        fs::write(server.path().join("model"), &body)?;
        fs::write(dir.join("model.part"), &body[..100_000])?;
        assert_eq!(setup(source, &dir, 0)?.1, 100_000);
        setup(source, &dir, 1)?;
        assert_eq!(wait(source, &dir), (READY, 300_000, String::new()));
        assert_eq!(fs::read(dir.join("model"))?, body);
        // Off keeps the model, so on again is instant. Remove frees it.
        assert_eq!(setup(source, &dir, 2)?, (OFF, 300_000, String::new()));
        assert_eq!(setup(source, &dir, 1)?.0, READY);
        assert_eq!(setup(source, &dir, 3)?, (OFF, 0, String::new()));
        assert_eq!(fs::read_dir(&dir)?.count(), 0);

        // An archive is here once all of it is unpacked, and goes as a whole.
        fs::create_dir_all(server.path().join("made/licenses"))?;
        fs::write(server.path().join("made/library"), "code")?;
        fs::write(server.path().join("made/licenses/MIT"), "words")?;
        let mut tar = Command::new("tar");
        tar.arg("-czf").arg(server.path().join("lib.tar.gz")).arg("-C").arg(server.path()).arg("made");
        ensure!(tar.status()?.success());
        let body = fs::read(server.path().join("lib.tar.gz"))?;
        let sha: String = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
        let size = body.len() as u64;
        let archive = File { name: "lib.tar.gz", size, sha256: sha.leak(), folder: Some(("lib-1.0", "library")), url: Some(source.url) };
        let source: &'static Source =
            Box::leak(Box::new(Source { url: "file:///nowhere/", files: vec![archive].leak() }));
        fs::create_dir_all(dir.join("lib-1.new"))?; // cut off while it unpacked
        fs::write(dir.join("lib-1.new/library"), "co")?;
        setup(source, &dir, 1)?;
        assert_eq!(wait(source, &dir), (READY, size, String::new()));
        assert_eq!(fs::read(dir.join("lib-1.0/library"))?, b"code");
        assert_eq!(fs::read(dir.join("lib-1.0/licenses/MIT"))?, b"words");
        assert_eq!(fs::read_dir(&dir)?.count(), 2, "the switch and the folder, no archive");
        // Without its library the folder counts for nothing, and all of it comes again.
        fs::remove_file(dir.join("lib-1.0/library"))?;
        assert_eq!(setup(source, &dir, 0)?, (DOWNLOADING, 0, String::new()));
        setup(source, &dir, 1)?;
        assert_eq!(wait(source, &dir), (READY, size, String::new()));
        assert_eq!(fs::read(dir.join("lib-1.0/library"))?, b"code");
        // Removing takes along what an earlier try left, with the folder or without.
        fs::create_dir_all(dir.join("lib-1.new/licenses"))?;
        assert_eq!(setup(source, &dir, 3)?, (OFF, 0, String::new()));
        assert_eq!(fs::read_dir(&dir)?.count(), 0);
        fs::create_dir_all(dir.join("lib-1.new/licenses"))?;
        assert_eq!(setup(source, &dir, 3)?, (OFF, 0, String::new()));
        assert_eq!(fs::read_dir(&dir)?.count(), 0);

        // What is still in use counts for nothing at once, and goes as soon as it can.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let keep = |mode| fs::set_permissions(dir.join("lib-1.new/licenses"), fs::Permissions::from_mode(mode));
            for on_again in [false, true] {
                setup(source, &dir, 1)?;
                assert_eq!(wait(source, &dir), (READY, size, String::new()));
                fs::set_permissions(dir.join("lib-1.0/licenses"), fs::Permissions::from_mode(0o500))?;
                if fs::write(dir.join("lib-1.0/licenses/x"), "").is_ok() {
                    return Ok(()); // root may write anywhere
                }
                assert_eq!(setup(source, &dir, 3)?, (OFF, 0, String::new()));
                assert!(dir.join("lib-1.new/licenses/MIT").exists());
                // Off once more doesn't stop it.
                assert_eq!(setup(source, &dir, 2)?, (OFF, 0, String::new()));
                keep(0o700)?;
                if on_again {
                    setup(source, &dir, 1)?;
                    assert_eq!(wait(source, &dir), (READY, size, String::new()));
                    assert_eq!(setup(source, &dir, 3)?, (OFF, 0, String::new()));
                }
                let began = Instant::now();
                while fs::read_dir(&dir)?.count() > 0 {
                    ensure!(began.elapsed() < Duration::from_secs(5), "it stayed");
                    thread::sleep(Duration::from_millis(20));
                }
            }
            // It leaves alone what another process turned on in the meantime.
            setup(source, &dir, 1)?;
            assert_eq!(wait(source, &dir), (READY, size, String::new()));
            fs::set_permissions(dir.join("lib-1.0/licenses"), fs::Permissions::from_mode(0o500))?;
            setup(source, &dir, 3)?;
            fs::write(dir.join(ON), "")?;
            thread::sleep(Duration::from_millis(300));
            keep(0o700)?;
            thread::sleep(Duration::from_millis(300));
            assert!(dir.join("lib-1.new/licenses/MIT").exists());
        }
        Ok(())
    }
    /// A host brings the same library that others are packed with.
    #[test]
    fn the_library_is_the_one_that_other_builds_pack() {
        let packs = include_str!("../../../tools/speech.sh");
        assert!(packs.contains(&format!("name=windows-x86_64-cpu-vulkan sum={}", LIBRARY.sha256)));
        assert_eq!(LIBRARY.folder, Some(("speech-0.6.0", "transcribe.dll")));
    }
}
