//! One gate per host, surviving failed TCP connections. A new device shows
//! four digits that someone types here (ask.rs); the ledger makes wrong ones
//! wait, kept on disk across addresses and restarts.
//!
//! The computer's own eight digits are the way before that. No person sees
//! them any more and nothing from the network opens them: only a test host
//! has them, from the program that starts it.
use anyhow::{Context, Result, ensure};
use rand::Rng;
use std::{
    collections::HashMap,
    ffi::{CString, c_char},
    net::IpAddr,
    time::{Duration, Instant},
};

const TTL: Duration = Duration::from_secs(120);
const LOCK: Duration = Duration::from_secs(30);
const LIMIT: u32 = 5;
/// Wrong codes typed at the host before the next has to wait.
pub(crate) const FREE: u32 = 3;
/// The longest wait between wrong codes.
const LONGEST: u64 = 3600;
pub type Prompt = Option<extern "C" fn(i32, *const c_char, u32) -> i32>;
#[derive(Default, Clone, Copy)]
pub struct Ui {
    pub prompt: Prompt,
    pub automatic: bool,
}
impl Ui {
    /// What the prompt itself returns, 0 without one.
    #[cfg(not(target_family = "wasm"))]
    pub fn told(self, event: i32, text: &str) -> i32 {
        match (self.prompt, CString::new(text)) {
            (Some(prompt), Ok(text)) => prompt(event, text.as_ptr(), 0),
            _ => 0,
        }
    }
    pub fn show(self, event: i32, text: &str, seconds: u32) -> Result<()> {
        let text = CString::new(text)?;
        let prompt = self.prompt.context("pairing needs a local display")?;
        ensure!(prompt(event, text.as_ptr(), seconds) == 1, "pairing declined");
        Ok(())
    }
    pub fn compare(self, host: bool, words: &str, expires: Option<Instant>) -> Result<()> {
        if host {
            let until = expires.context("missing code expiry")?;
            let seconds = until.saturating_duration_since(Instant::now()).as_secs().min(60) as u32;
            ensure!(seconds > 0, "pairing expired");
            if !self.automatic {
                self.show(2, words, seconds)?;
            }
            ensure!(Instant::now() < until, "pairing expired");
        } else if self.prompt.is_some() {
            self.show(2, words, 60)?;
        }
        Ok(())
    }
    pub fn hide(self) {
        let _ = self.show(0, "", 0);
    }
}
/// Devices let in by a paired one that the notice still names.
const NEWS: usize = 20;
#[derive(Default)]
pub struct Gate {
    pub ui: Ui,
    pub requested: bool,
    /// Only viewers paired already get in, and only to stream: no codes, no questions
    /// (beside.rs).
    pub alone: bool,
    pub expires: Option<Instant>,
    pub code: String,
    failures: HashMap<IpAddr, (u32, Instant)>,
    attempts: u32,
    locked: Option<Instant>,
    pub ledger: Ledger,
    /// Devices that show a code of their own and wait for it to be typed.
    pub asks: crate::ask::Asks,
    /// Paired devices that ask to let another in.
    #[cfg(not(target_family = "wasm"))]
    pub vouches: crate::pair::vouch::Checks,
}

/// Who opened a code, or where a guess came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Opener {
    Local,
    Tailnet,
}
impl Opener {
    /// Tailscale only when both ends are on the tailnet, whichever listener
    /// took the connection; anything else counts as the local network.
    pub fn of(peer: IpAddr, local: IpAddr) -> Self {
        let tail = |ip: IpAddr| match ip {
            IpAddr::V4(v) => v.octets()[0] == 100 && v.octets()[1] & 0xC0 == 64,
            IpAddr::V6(_) => false,
        };
        if tail(peer) && tail(local) { Self::Tailnet } else { Self::Local }
    }
}

/// Wrong codes of one day.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Count {
    pub wrong: u32,
    /// Unix seconds before which no guess is taken.
    pub next: u64,
}

#[derive(Default, Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
struct Saved {
    /// Unix day. Only a later day starts the counts again, so setting the
    /// clock back resets nothing.
    day: u64,
    /// Always zero: 0.10 and 0.11 can't read the file without these three.
    local: Count,
    tailnet: Count,
    knocks: u32,
    /// Wrong codes typed at this host for devices that showed one (ask.rs),
    /// whichever device they were for. A pairing starts it again.
    #[serde(default)]
    typed: Count,
    /// Devices let in by a paired one that nobody here has seen yet.
    #[serde(default)]
    news: Vec<News>,
}
/// A paired device let another one in.
#[derive(Default, Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct News {
    pub name: String,
    pub by: String,
    /// Unix seconds.
    pub at: u64,
}

#[derive(Default, Debug)]
enum Store {
    #[default]
    Unset,
    /// Tests: kept in memory only.
    Memory,
    File(std::path::PathBuf),
    /// Unreadable or unsaveable: wrong codes count until the host ends.
    Broken,
}

/// Wrong codes, saved before the connection that made them closes.
#[derive(Default, Debug)]
pub struct Ledger {
    store: Store,
    saved: Saved,
}
impl Ledger {
    #[cfg(test)]
    pub fn at(path: std::path::PathBuf) -> Self {
        let mut l = Self { store: Store::File(path), saved: Saved::default() };
        l.load();
        l
    }
    /// The per-user file, or $LAMINAR_PAIRING_LEDGER.
    fn default_path() -> Option<std::path::PathBuf> {
        use std::{env::var_os, path::PathBuf};
        if let Some(p) = var_os("LAMINAR_PAIRING_LEDGER") {
            return Some(PathBuf::from(p));
        }
        let dir = if cfg!(windows) {
            PathBuf::from(var_os("LOCALAPPDATA")?).join("Laminar")
        } else if cfg!(target_vendor = "apple") {
            PathBuf::from(var_os("HOME")?).join("Library/Application Support/Laminar")
        } else if let Some(state) = var_os("XDG_STATE_HOME") {
            PathBuf::from(state).join("laminar")
        } else {
            PathBuf::from(var_os("HOME")?).join(".local/state/laminar")
        };
        Some(dir.join("pairing-guesses.json"))
    }
    fn load(&mut self) {
        if let Store::Unset = self.store {
            self.store = if cfg!(test) {
                Store::Memory
            } else {
                Self::default_path().map_or(Store::Broken, Store::File)
            };
        }
        let Store::File(path) = &self.store else { return };
        match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(saved) => {
                    let none = Count::default();
                    self.saved = Saved { local: none, tailnet: none, knocks: 0, ..saved };
                }
                Err(_) => self.store = Store::Broken,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => self.store = Store::Broken,
        }
    }
    fn save(&mut self) {
        let Store::File(path) = &self.store else { return };
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, serde_json::to_vec(&self.saved)?)?;
            std::fs::rename(&tmp, path)
        };
        if write().is_err() {
            eprintln!("Pairing: couldn't save wrong-code counts.");
            self.store = Store::Broken;
        }
    }
    fn today(&mut self, now: u64) {
        if let Store::Unset = self.store {
            self.load();
        }
        let day = now / 86_400;
        if day > self.saved.day {
            // Who was let in stays until somebody has seen it.
            let news = std::mem::take(&mut self.saved.news);
            self.saved = Saved { day, news, ..Saved::default() };
        }
    }
    pub fn news(&mut self) -> Vec<News> {
        self.today(crate::pair::unix_time());
        self.saved.news.clone()
    }
    pub fn tell(&mut self, news: News) {
        self.today(news.at);
        self.saved.news.push(news);
        // Nobody has looked for long: the newest say enough.
        let old = self.saved.news.len().saturating_sub(NEWS);
        self.saved.news.drain(..old);
        self.save();
    }
    pub fn seen(&mut self) {
        self.saved.news.clear();
        self.save();
    }
    /// A wrong code typed at this host. How long until the next is taken: the
    /// first [FREE] cost nothing, then 10 s, doubling to an hour.
    pub fn mistyped(&mut self, now: u64) -> u64 {
        self.today(now);
        let c = &mut self.saved.typed;
        c.wrong += 1;
        let wait = match c.wrong.checked_sub(FREE + 1) {
            None => 0,
            Some(n) => (10u64 << n.min(12)).min(LONGEST),
        };
        c.next = now + wait;
        self.save();
        wait
    }
    /// Seconds until a typed code is taken again.
    pub fn typed_wait(&mut self, now: u64) -> u64 {
        self.today(now);
        self.saved.typed.next.saturating_sub(now).min(LONGEST)
    }
    #[cfg(test)]
    pub fn typed_wrong(&self) -> u32 {
        self.saved.typed.wrong
    }
    pub fn typed_right(&mut self, now: u64) {
        self.today(now);
        if self.saved.typed != Count::default() {
            self.saved.typed = Count::default();
            self.save();
        }
    }
}
impl Gate {
    pub fn deadline(&self) -> Option<Instant> {
        self.locked.or(self.expires)
    }
    pub fn clear(&mut self) {
        if self.expires.take().is_some() || self.locked.is_some() {
            self.ui.hide();
            self.code.clear();
        }
    }
    pub fn expire(&mut self, now: Instant) {
        if self.deadline().is_some_and(|t| now >= t) {
            self.clear();
            self.locked = None;
        }
    }
    #[cfg(test)]
    pub(crate) fn guesses(&self) -> (u32, usize) {
        (self.attempts, self.failures.len())
    }
    /// The code this host's own program gave it, if it did, opened again.
    pub fn refresh(&mut self, now: Instant, test_code: &str) -> Result<()> {
        if test_code.is_empty() { Ok(()) } else { self.open(now, test_code) }
    }
    /// Opens `test_code`, or one made here and told to the program.
    pub fn open(&mut self, now: Instant, test_code: &str) -> Result<()> {
        if self.locked.is_some_and(|until| now < until) {
            return Ok(());
        }
        self.locked = None;
        if self.expires.is_some_and(|t| now < t) {
            return Ok(());
        }
        self.attempts = 0;
        self.failures.clear();
        if test_code.is_empty() {
            let code = format!("{:08}", rand::rngs::OsRng.gen_range(0..100_000_000u32));
            self.ui.show(1, &code, 120)?;
            self.code = code;
        } else {
            // Dedicated file-only audio test supplies its secret over stdin.
            ensure!(self.ui.automatic && self.expires.is_none());
            self.code = test_code.to_owned();
        }
        self.expires = Some(now + TTL);
        Ok(())
    }
    pub fn allowed(&self, source: IpAddr, now: Instant) -> bool {
        self.expires.is_some_and(|t| now < t)
            && self.locked.is_none()
            && self.failures.get(&source).is_none_or(|(_, until)| now >= *until)
    }
    pub fn failed(&mut self, source: IpAddr, now: Instant) {
        let (n, until) = self.failures.entry(source).or_insert((0, now));
        *until = now + Duration::from_secs(1 << *n);
        *n += 1;
        self.attempts += 1;
        if self.attempts >= LIMIT {
            self.locked = Some(now + LOCK);
            self.code.clear();
            self.expires = None;
            eprintln!("Pairing locked for 30 seconds. Request a new code afterwards.");
            let _ = self.ui.show(3, "", 30);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern "C" fn display(event: i32, text: *const c_char, seconds: u32) -> i32 {
        if event == 1 {
            assert_eq!(seconds, 120);
            assert_eq!(unsafe { std::ffi::CStr::from_ptr(text) }.to_bytes().len(), 8);
        }
        if event == 3 {
            assert_eq!(seconds, 30);
        }
        1
    }
    #[test]
    fn win6_automatic_host_still_needs_a_live_code() -> Result<()> {
        // A code-only console cannot service any approval prompt.
        extern "C" fn code_only(event: i32, _: *const c_char, _: u32) -> i32 {
            i32::from(event == 1)
        }
        let mut gate = Gate::default();
        gate.ui = Ui { prompt: Some(code_only), automatic: true };
        assert!(gate.ui.compare(true, "words", None).is_err());
        gate.open(Instant::now(), "")?;
        assert_eq!(gate.code.len(), 8);
        assert!(gate.code.bytes().all(|c| c.is_ascii_digit()));
        gate.ui.compare(true, "words", gate.expires)?;
        assert!(gate.ui.compare(true, "words", Some(Instant::now())).is_err());
        gate.ui.automatic = false;
        assert!(gate.ui.compare(true, "words", gate.expires).is_err());
        Ok(())
    }

    #[test]
    fn expires_backs_off_and_locks_even_across_sources() -> Result<()> {
        let mut g = Gate::default();
        g.ui.prompt = Some(display);
        let mut t = Instant::now();
        let a = "127.0.0.1".parse()?;
        let b = "127.0.0.2".parse()?;
        g.open(t, "")?;
        assert!(!g.allowed(a, t + TTL));
        g.expire(t + TTL);
        assert!(g.code.is_empty() && g.deadline().is_none());
        t += TTL;
        g.open(t, "")?;
        assert_eq!(g.expires, Some(t + TTL));
        let first = g.code.clone();
        for delay in [1, 2, 4, 8] {
            assert!(g.allowed(a, t));
            g.failed(a, t);
            t += Duration::from_secs(delay);
            assert!(
                !g.allowed(a, t - Duration::from_millis(1))
                    && g.allowed(b, t)
            );
            g.open(t, "")?;
            assert_eq!(first, g.code);
        }
        g.failed(b, t);
        g.open(t + LOCK - Duration::from_millis(1), "")?;
        assert!(g.code.is_empty() && !g.allowed(a, t));
        g.open(t + LOCK, "")?;
        assert!(g.allowed(a, t + LOCK) && g.code.len() == 8);
        Ok(())
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("laminar-gate-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("pairing-guesses.json")
    }

    #[test]
    fn who_was_let_in_is_still_told_the_next_day() {
        let path = temp("news");
        let mut l = Ledger::at(path.clone());
        // Long ago, so asking for the news is on a later day.
        let news = News { name: "Phone".into(), by: "Laptop".into(), at: 20_000 * 86_400 };
        l.tell(news.clone());
        assert_eq!(l.news(), [news.clone()]);
        l.mistyped(crate::pair::unix_time());
        let mut again = Ledger::at(path.clone());
        assert_eq!(again.news(), [news]);
        again.seen();
        assert!(Ledger::at(path.clone()).news().is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn typed_codes_wait_longer_each_time_kept_across_restarts() {
        let path = temp("typed");
        let now = 20_000 * 86_400 + 100;
        let mut l = Ledger::at(path.clone());
        let waits: Vec<_> = (0..15).map(|_| l.mistyped(now)).collect();
        assert_eq!(&waits[..6], &[0, 0, 0, 10, 20, 40]);
        assert_eq!(*waits.last().unwrap(), LONGEST);
        let mut again = Ledger::at(path.clone());
        assert_eq!(again.typed_wait(now + 100), LONGEST - 100);
        again.typed_right(now);
        assert_eq!(Ledger::at(path.clone()).typed_wait(now), 0);
        // A file from before this has no count yet.
        std::fs::write(&path, br#"{"day":20000,"local":{"wrong":0,"next":0},"tailnet":{"wrong":0,"next":0},"knocks":0}"#).unwrap();
        let mut old = Ledger::at(path.clone());
        assert!(matches!(old.store, Store::File(_)) && old.mistyped(now) == 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn who_dials_over_tailscale() -> Result<()> {
        assert_eq!(Opener::of("100.64.70.2".parse()?, "100.64.80.2".parse()?), Opener::Tailnet);
        assert_eq!(Opener::of("100.64.70.2".parse()?, "192.168.1.5".parse()?), Opener::Local);
        assert_eq!(Opener::of("192.168.1.9".parse()?, "100.64.80.2".parse()?), Opener::Local);
        Ok(())
    }

    /// 0.10 and 0.11 share this file and take one without their counts for broken.
    #[test]
    fn the_file_stays_readable_for_older_versions() {
        let path = temp("older");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, br#"{"day":20000,"local":{"wrong":20,"next":9},"tailnet":{"wrong":1,"next":9},"knocks":3,"typed":{"wrong":4,"next":7}}"#).unwrap();
        let mut l = Ledger::at(path.clone());
        assert_eq!(l.mistyped(20_000 * 86_400), 20, "what was typed still counts");
        let now: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let none = serde_json::json!({"wrong": 0, "next": 0});
        assert_eq!((&now["local"], &now["tailnet"], &now["knocks"]), (&none, &none, &serde_json::json!(0)));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn only_the_program_opens_a_code() -> Result<()> {
        let mut g = Gate::default();
        g.ui.prompt = Some(display);
        let now = Instant::now();
        g.refresh(now, "")?;
        assert!(g.code.is_empty() && g.expires.is_none() && !g.allowed("127.0.0.1".parse()?, now));
        Ok(())
    }
}
