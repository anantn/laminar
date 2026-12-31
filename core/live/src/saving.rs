//! Host: a new device is saved on a thread of its own. A slow disk or Keychain then holds
//! up neither the pictures nor another device's session. One at a time, so that each is
//! added to the list with the one before. Nothing is paired, and the new device hears
//! nothing, until the host has said that it is on file. That can be after the session it
//! asked in: the next live_open goes on with it.
use crate::{Live, ask::DIGITS, gate::Opener, pair};
use anyhow::{Context, Result};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// Who waits for the answer.
enum Who {
    /// It showed a code, which a person typed here.
    Coded(pair::BusyPaired),
    /// The same with a test's own code. The next live_open may save it.
    Tested(pair::BusyPaired),
    /// A paired device let it in.
    Vouched(pair::vouch::Vouched),
}
struct Save {
    /// The new device, as the host gets it (event 6).
    added: String,
    who: Who,
    kept: Receiver<Kept>,
}
/// What the host answered to event 6, and why its list refused the device, if it did.
type Kept = (i32, Option<String>);
/// A device whose check ended during a session: how, from where and with which code.
pub(crate) type Paired = (Result<pair::BusyPaired>, std::net::IpAddr, Opener, String);

struct Check {
    code: String,
    source: std::net::IpAddr,
    kind: Opener,
    done: Receiver<Result<pair::BusyPaired>>,
}
#[derive(Default)]
pub(crate) struct Saving {
    now: Option<Save>,
    /// The list as the save under way began.
    list: Vec<u8>,
    /// The check of a new device's code under way beside a session, which it can outlast.
    check: Option<Check>,
    /// Checked, and not yet begun.
    paired: std::collections::VecDeque<Paired>,
}
pub(crate) enum Next {
    Kept(Kept),
    Paired(Paired),
    Vouched(pair::vouch::Vouched),
}
impl Saving {
    /// A code typed here still waits for how it went: the gate mustn't call it wrong.
    pub fn coded(&self) -> bool {
        matches!(self.now, Some(Save { who: Who::Coded(_), .. }))
            || self.check.iter().map(|c| &c.code).chain(self.paired.iter().map(|p| &p.3)).any(|code| code.len() == DIGITS)
    }
    /// One check at a time: the guess limits only know about finished ones.
    pub fn checking(&self) -> bool {
        self.check.is_some()
    }
    pub fn check(&mut self, code: String, source: std::net::IpAddr, kind: Opener, run: impl FnOnce(&str) -> Result<pair::BusyPaired> + Send + 'static) {
        let (tx, done) = channel();
        self.check = Some(Check { code: code.clone(), source, kind, done });
        std::thread::spawn(move || tx.send(run(&code)));
    }
    #[cfg(test)]
    pub fn hang_up(&self) {
        let Some(Save { who: Who::Coded(done), .. }) = &self.now else { panic!("no code") };
        done.tcp.shutdown(std::net::Shutdown::Both).unwrap();
    }
    #[cfg(test)]
    pub fn device(&self) -> Option<u64> {
        Some(serde_json::from_str::<pair::vouch::Added>(&self.now.as_ref()?.added).ok()?.id())
    }
    fn begin(&mut self, ui: crate::gate::Ui, added: &pair::vouch::Added, who: Who) {
        let added = serde_json::to_string(added).unwrap_or_default();
        let (tx, kept) = channel();
        let text = added.clone();
        // Without the thread nobody answers, which counts as not saved.
        let _ = std::thread::Builder::new().name("pairing-save".into()).spawn(move || {
            let kept = ui.told(6, &text);
            tx.send((kept, pair::vouch::REFUSED.take()))
        });
        self.now = Some(Save { added, who, kept });
    }
    fn next(&mut self, vouches: &mut pair::vouch::Checks) -> Option<Next> {
        let checked = self.check.as_ref().and_then(|c| match c.done.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!("the check ended without a word"))),
            Err(TryRecvError::Empty) => None,
        });
        if let Some(result) = checked {
            let c = self.check.take().unwrap();
            let failed = result.is_err();
            self.paired.push_back((result, c.source, c.kind, c.code));
            // It has nothing to save, so it needn't wait for another's save.
            if failed { return self.paired.pop_back().map(Next::Paired); }
        }
        if let Some(save) = &self.now {
            return match save.kept.try_recv() {
                Ok(kept) => Some(Next::Kept(kept)),
                Err(TryRecvError::Disconnected) => Some(Next::Kept((-1, None))),
                Err(TryRecvError::Empty) => None,
            };
        }
        self.paired.pop_front().map(Next::Paired).or_else(|| vouches.next().map(Next::Vouched))
    }
}
impl Live {
    /// Call often: what there is to do for new devices, to give to `saving`.
    pub(crate) fn saves(&mut self) -> Option<Next> {
        self.saving.next(&mut self.gate.vouches)
    }
    /// The list with the new device, once it is on file. `current` is the one now, and
    /// `keep` takes the new one before the device hears that it is paired, so that its
    /// next dial finds it.
    pub(crate) fn saving(&mut self, next: Next, current: &[u8], keep: impl FnMut(&[u8]) -> Result<()>) -> Option<Vec<u8>> {
        if !matches!(next, Next::Kept(_)) {
            self.saving.list = current.to_vec();
        }
        match next {
            Next::Kept(kept) => return self.saved(kept, current, keep),
            Next::Paired(paired) => self.paired_here(paired),
            Next::Vouched(mut asks) => match asks.admit(current) {
                Ok((_, added)) => {
                    asks.lets_in();
                    self.saving.begin(self.gate.ui, &added, Who::Vouched(asks));
                }
                Err(e) => self.answer(asks, &e.to_string()),
            },
        }
        None
    }
    /// Pairings made during a session: a wrong code counts as at the door. A right one is
    /// saved and doesn't touch the session. The new device takes over by dialling.
    fn paired_here(&mut self, (result, source, _, code): Paired) {
        // The code it used must still be open: not closed, used by another device or
        // locked while the check ran. One typed here was this device's alone.
        let typed = code.len() == DIGITS;
        let open = typed || self.gate.expires.is_some_and(|t| std::time::Instant::now() < t) && self.gate.code == code;
        match result {
            Ok(_) if !open => eprintln!("pairing refused: its code closed meanwhile"),
            Ok(done) => {
                self.gate.clear();
                match pair::vouch::Added::coded(&done.saved, done.id) {
                    Ok(added) => self.saving.begin(self.gate.ui, &added, if typed { Who::Coded(done) } else { Who::Tested(done) }),
                    Err(e) => {
                        if typed { self.gate.typed_wrong(); }
                        eprintln!("pairing made while busy dropped: {e:#}");
                    }
                }
            }
            // A right code from a viewer too old to pair here heard busy.
            Err(e) if e.to_string() == pair::BUSY => { if typed { self.gate.typed_wrong(); } }
            Err(_) if typed => {
                self.gate.typed_wrong();
            }
            Err(_) => {
                self.gate.failed(source, std::time::Instant::now());
            }
        }
    }
    fn saved(&mut self, (kept, refused): Kept, current: &[u8], mut keep: impl FnMut(&[u8]) -> Result<()>) -> Option<Vec<u8>> {
        let Save { added, who, .. } = self.saving.now.take()?;
        // Into the list as it is now, not as it was when the save began: whoever was removed
        // meanwhile stays removed, also this very device.
        let mut listed = || -> Result<(Vec<u8>, pair::vouch::Added)> {
            let new = || serde_json::from_str::<pair::vouch::Added>(&added);
            let one = new()?;
            anyhow::ensure!(!pair::GONE.lock().unwrap().contains(&one.id()), pair::ASK_UNSAVED);
            let list = new()?.put(current)?;
            keep(&list).ok().context(pair::ASK_UNSAVED)?;
            Ok((list, one))
        };
        let typed = matches!(who, Who::Coded(_));
        match who {
            Who::Vouched(asks) => {
                if kept != 1 { asks.let_nobody_in(); }
                let listed = match kept {
                    1 => listed(),
                    0 => Err(anyhow::anyhow!(refused.unwrap_or_else(|| pair::ASK_OFF.into()))),
                    _ => Err(anyhow::anyhow!(pair::ASK_UNSAVED)),
                };
                let why = listed.as_ref().map_or_else(|e| e.to_string(), |_| String::new());
                if let Ok((_, one)) = &listed {
                    eprintln!("a paired device let a new one in"); // no names in a log
                    self.gate.let_in(&one.name, &one.by);
                }
                self.answer(asks, &why);
                listed.ok().map(|(list, _)| list)
            }
            Who::Tested(done) if kept == 0 => {
                // The next open adds it to the host's Settings; until then live_pairings
                // keeps it, and it may take over.
                let list = pair::Vault::adopt(current, &done.saved, &[done.id]).and_then(|l| keep(&l).map(|_| l));
                let list = list.inspect_err(|e| eprintln!("pairing made while busy dropped: {e:#}")).ok()?;
                let mut ids = self.busy_paired.take().map(|(_, ids)| ids).unwrap_or_default();
                ids.push(done.id);
                self.busy_paired = Some((list.clone(), ids));
                if let Err(e) = done.answer(true) { eprintln!("pairing answer: {e:#}"); }
                Some(list)
            }
            Who::Coded(done) | Who::Tested(done) => {
                let id = done.id;
                let listed = if kept == 1 { listed() } else { Err(anyhow::anyhow!("it couldn't be saved")) };
                let (list, _) = match listed {
                    Ok(l) => l,
                    Err(e) => {
                        if typed { self.gate.typed_unsaved(); }
                        let _ = done.answer(false);
                        eprintln!("pairing made while busy refused: {e:#}");
                        return None;
                    }
                };
                eprintln!("paired a new device while busy");
                match done.answer(true) {
                    Ok(()) if typed => self.gate.typed_right(id),
                    Ok(()) => {}
                    // It gave up during a slow save. The code was right all the same.
                    Err(e) => {
                        if typed { self.gate.typed_unsaved(); }
                        eprintln!("pairing answer: {e:#}");
                    }
                }
                Some(list)
            }
        }
    }
    /// The host quits. A device whose save is nearly through still hears how it went.
    pub(crate) fn finish_saving(&mut self, most: std::time::Duration) {
        let Some(save) = &self.saving.now else { return };
        let Ok(kept) = save.kept.recv_timeout(most) else { return };
        let current = std::mem::take(&mut self.saving.list);
        self.saving(Next::Kept(kept), &current, |_| Ok(()));
    }
    fn answer(&self, asks: pair::vouch::Vouched, why: &str) {
        let name = self.computer.to_string_lossy().into_owned();
        if let Err(e) = asks.answer(why, &name, crate::reach::addresses(&self.listener)) {
            eprintln!("answer to a device that asked: {e:#}");
        }
    }
    /// A code typed here is being tried by the device that this open brought, and not by one
    /// that paired during a session.
    pub(crate) fn trying_here(&self) -> bool {
        self.gate.trying_code() && !self.saving.coded()
    }
}
