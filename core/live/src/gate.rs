//! One gate per host, surviving failed TCP connections. Only a local UI
//! sees the code. The listener checks time even when nobody connects.
//!
//! A knock from the network may open a code, so a stranger on the same
//! Wi-Fi could keep guessing. The ledger stops that: wrong codes back off
//! by doubling and stop for the day after [DAILY], kept on disk across
//! addresses and restarts, counted apart for Tailscale so a stranger can't
//! use up its share. Knocks open at most [KNOCKS] codes without a pairing.
//! A code opened at the host itself (menu, page, --pair) always works.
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
/// Wrong codes a day from each of the local network and Tailscale.
pub(crate) const DAILY: u32 = 20;
/// Codes knocks from the local network may open without a pairing.
pub(crate) const KNOCKS: u32 = 3;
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
    /// The live code was opened at the host, not by a knock.
    at_host: bool,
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
    Host,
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

/// Wrong codes for one kind of network, for one day.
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
    local: Count,
    tailnet: Count,
    /// Codes opened by local-network knocks since the last pairing or the
    /// last code opened at the host.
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
    /// Unreadable or unsaveable: local-network pairing needs a host code.
    Broken,
}

/// Wrong codes and knocks, saved before the connection that made them closes.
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
                Ok(saved) => self.saved = saved,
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
            eprintln!(
                "Pairing: couldn't save wrong-code counts; local-network pairing needs a code opened here."
            );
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
            self.saved = Saved { day, knocks: self.saved.knocks, news, ..Saved::default() };
        }
    }
    pub fn broken(&self) -> bool {
        matches!(self.store, Store::Broken)
    }
    pub fn count(&self, from: Opener) -> Count {
        if from == Opener::Tailnet { self.saved.tailnet } else { self.saved.local }
    }
    /// May a guess from here be taken now, against a code opened by a knock?
    fn open(&mut self, from: Opener, now: u64) -> bool {
        self.today(now);
        if from == Opener::Local && self.broken() {
            return false;
        }
        let c = self.count(from);
        // A clock set back must not stretch a wait past the longest one.
        c.wrong < DAILY && now >= c.next.min(now + LONGEST)
    }
    fn wrong(&mut self, from: Opener, now: u64) {
        self.today(now);
        let c =
            if from == Opener::Tailnet { &mut self.saved.tailnet } else { &mut self.saved.local };
        c.wrong += 1;
        c.next = now + (1u64 << (c.wrong - 1).min(12)).min(LONGEST);
        self.save();
    }
    /// A local-network knock wants a code. False after [KNOCKS] without a pairing.
    fn knock(&mut self, now: u64) -> bool {
        self.today(now);
        if self.broken() || self.saved.knocks >= KNOCKS {
            return false;
        }
        self.saved.knocks += 1;
        self.save();
        !self.broken()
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
    /// A pairing, or a code opened at the host: knocks may open codes again.
    fn reset_knocks(&mut self) {
        self.today(crate::pair::unix_time());
        if self.saved.knocks != 0 {
            self.saved.knocks = 0;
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
    pub fn refresh(&mut self, now: Instant, test_code: &str, by: Opener) -> Result<()> {
        let by = if test_code.is_empty() { by } else { Opener::Host };
        if by == Opener::Host {
            self.ledger.reset_knocks();
        }
        if self.locked.is_some_and(|until| now < until) {
            return Ok(());
        }
        self.locked = None;
        if self.expires.is_some_and(|t| now < t) {
            self.at_host |= by == Opener::Host;
            return Ok(());
        }
        // Knocks don't reopen a card again and again: after [KNOCKS] codes
        // with no pairing, only the host opens one.
        if by == Opener::Local && !self.ledger.knock(crate::pair::unix_time()) {
            return Ok(());
        }
        self.at_host = by == Opener::Host;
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
    /// Someone at this computer asked for its code.
    pub fn open_here(&mut self, now: Instant) {
        if let Err(e) = self.refresh(now, "", Opener::Host) {
            eprintln!("pairing code: {e:#}");
        }
    }
    pub fn allowed(&mut self, source: IpAddr, from: Opener, now: Instant) -> bool {
        self.expires.is_some_and(|t| now < t)
            && self.locked.is_none()
            && self.failures.get(&source).is_none_or(|(_, until)| now >= *until)
            && (self.at_host || self.ledger.open(from, crate::pair::unix_time()))
    }
    /// The viewer's offer didn't open: one wrong code, saved before the
    /// connection closes. A code opened at the host still counts it.
    pub fn wrong_code(&mut self, from: Opener) {
        self.ledger.wrong(from, crate::pair::unix_time());
    }
    /// A device paired: knocks may open codes again. The day's count stays.
    pub fn paired(&mut self) {
        self.ledger.reset_knocks();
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
        gate.refresh(Instant::now(), "", Opener::Host)?;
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
        g.refresh(t, "", Opener::Host)?;
        assert!(!g.allowed(a, Opener::Host, t + TTL));
        g.expire(t + TTL);
        assert!(g.code.is_empty() && g.deadline().is_none());
        t += TTL;
        g.refresh(t, "", Opener::Host)?;
        assert_eq!(g.expires, Some(t + TTL));
        let first = g.code.clone();
        for delay in [1, 2, 4, 8] {
            assert!(g.allowed(a, Opener::Host, t));
            g.failed(a, t);
            t += Duration::from_secs(delay);
            assert!(
                !g.allowed(a, Opener::Host, t - Duration::from_millis(1))
                    && g.allowed(b, Opener::Host, t)
            );
            g.refresh(t, "", Opener::Host)?;
            assert_eq!(first, g.code);
        }
        g.failed(b, t);
        g.refresh(t + LOCK - Duration::from_millis(1), "", Opener::Host)?;
        assert!(g.code.is_empty() && !g.allowed(a, Opener::Host, t));
        g.refresh(t + LOCK, "", Opener::Host)?;
        assert!(g.allowed(a, Opener::Host, t + LOCK) && g.code.len() == 8);
        Ok(())
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("laminar-gate-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("pairing-guesses.json")
    }

    #[test]
    fn wrong_codes_double_and_stop_for_the_day_kept_across_restarts() {
        let path = temp("daily");
        let day = 20_000 * 86_400;
        let mut l = Ledger::at(path.clone());
        let mut now = day + 100;
        let mut waits = vec![];
        for _ in 0..DAILY {
            assert!(l.open(Opener::Local, now));
            l.wrong(Opener::Local, now);
            let next = l.count(Opener::Local).next;
            assert!(!l.open(Opener::Local, next - 1));
            waits.push(next - now);
            now = next;
        }
        assert_eq!(&waits[..4], &[1, 2, 4, 8]);
        assert_eq!(*waits.last().unwrap(), LONGEST);
        // Capped, and a restart (a new ledger read from disk) keeps it.
        assert!(!l.open(Opener::Local, now + 10));
        let mut again = Ledger::at(path.clone());
        assert_eq!(again.count(Opener::Local).wrong, DAILY);
        assert!(!again.open(Opener::Local, now + 10));
        // Tailscale has its own count; a stranger can't use it up.
        assert!(again.open(Opener::Tailnet, now));
        // Setting the clock back resets nothing, and can't wait past the longest.
        assert!(!again.open(Opener::Local, day - 86_400));
        assert_eq!(again.count(Opener::Local).wrong, DAILY);
        // The next day starts again.
        assert!(again.open(Opener::Local, now + 86_400 * 2));
        assert_eq!(again.count(Opener::Local).wrong, 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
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
        assert!(!old.broken() && old.mistyped(now) == 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_unreadable_count_needs_a_code_opened_at_the_host() -> Result<()> {
        let path = temp("broken");
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, b"not json")?;
        let mut g = Gate { ledger: Ledger::at(path.clone()), ..Gate::default() };
        g.ui.prompt = Some(display);
        let a = "192.168.1.20".parse()?;
        let now = Instant::now();
        assert!(g.ledger.broken());
        g.refresh(now, "", Opener::Local)?;
        assert!(g.code.is_empty(), "a knock opens no code");
        g.refresh(now, "", Opener::Host)?;
        assert!(g.code.len() == 8 && g.allowed(a, Opener::Local, now));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        Ok(())
    }

    #[test]
    fn knocks_open_three_codes_then_only_the_host_does() -> Result<()> {
        let path = temp("knocks");
        let mut g = Gate { ledger: Ledger::at(path.clone()), ..Gate::default() };
        g.ui.prompt = Some(display);
        let a = "192.168.1.20".parse()?;
        let mut t = Instant::now();
        for _ in 0..KNOCKS {
            g.refresh(t, "", Opener::Local)?;
            assert_eq!(g.code.len(), 8);
            // Knocking again while it's open neither counts nor reopens it.
            g.refresh(t, "", Opener::Local)?;
            g.expire(t + TTL);
            t += TTL;
        }
        g.refresh(t, "", Opener::Local)?;
        assert!(g.code.is_empty() && !g.allowed(a, Opener::Local, t));
        // Kept across a restart.
        g.ledger = Ledger::at(path.clone());
        g.refresh(t, "", Opener::Local)?;
        assert!(g.code.is_empty());
        // Tailscale knocks aren't limited.
        g.refresh(t, "", Opener::Tailnet)?;
        assert_eq!(g.code.len(), 8);
        g.expire(t + TTL);
        t += TTL;
        // A code opened at the host, or a pairing, lets knocks open codes again.
        g.refresh(t, "", Opener::Host)?;
        g.expire(t + TTL);
        t += TTL;
        g.refresh(t, "", Opener::Local)?;
        assert_eq!(g.code.len(), 8);
        g.paired();
        assert_eq!(Ledger::at(path.clone()).saved.knocks, 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        Ok(())
    }

    #[test]
    fn a_code_opened_at_the_host_works_past_the_cap() -> Result<()> {
        let mut g = Gate::default();
        g.ui.prompt = Some(display);
        let a = "192.168.1.20".parse()?;
        let now = Instant::now();
        g.refresh(now, "", Opener::Local)?;
        for _ in 0..DAILY {
            g.wrong_code(Opener::Local);
        }
        assert!(!g.allowed(a, Opener::Local, now), "knock-opened code, cap reached");
        assert!(g.allowed(a, Opener::Tailnet, now), "Tailscale counts apart");
        g.refresh(now, "", Opener::Host)?;
        assert!(g.allowed(a, Opener::Local, now), "the host opened it");
        g.paired();
        assert_eq!(g.ledger.count(Opener::Local).wrong, DAILY, "pairing keeps the day's count");
        assert_eq!(Opener::of("100.64.70.2".parse()?, "100.64.80.2".parse()?), Opener::Tailnet);
        assert_eq!(Opener::of("100.64.70.2".parse()?, "192.168.1.5".parse()?), Opener::Local);
        assert_eq!(Opener::of("192.168.1.9".parse()?, "100.64.80.2".parse()?), Opener::Local);
        Ok(())
    }
}
