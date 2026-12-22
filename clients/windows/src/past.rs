//! One computer's past and running sessions, from the viewer's own log
//! (core/live/src/history.rs). The Windows app asks for them through the
//! bridge; the Deck draws them itself.
use anyhow::{Context, Result};
use laminar_live::history::{Column, History, Session, Verdict};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf};

/// Everything this viewer writes: beside the exe on Windows.
#[cfg(not(target_os = "android"))]
pub fn root() -> Result<PathBuf> {
    #[cfg(windows)]
    return super::windows::directory();
    #[cfg(not(windows))]
    Ok(sdl3::filesystem::get_pref_path("Laminar", "Desktop")?) // English
}

/// Steps in a session's bar in the list.
const MARKS: usize = 240;
/// How a session went, for the list: its bar (`Column::mark`) and verdict.
#[derive(Clone, Default)]
pub struct Gist {
    pub end: u32,
    pub marks: Vec<u8>,
    pub verdict: Verdict,
}

pub struct Past {
    history: History,
    known: HashMap<u64, Gist>,
}
impl Past {
    /// The sessions with the computer these pairing credentials are for.
    pub fn open(root: PathBuf, saved: &[u8]) -> Result<Self> {
        let history = History::open(&root, laminar_live::viewer::peer(saved)?);
        Ok(Self { history, known: HashMap::new() })
    }
    #[cfg(test)]
    pub fn with(root: PathBuf, peer: u64) -> Self {
        Self { history: History::open(&root, peer), known: HashMap::new() }
    }
    /// Newest first. Our own tests, and tries that never showed anything, stay out.
    pub fn sessions(&mut self) -> Vec<Session> {
        self.history.refresh();
        let all = self.history.sessions().iter().rev();
        all.filter(|s| !s.empty() && !s.connections.iter().any(|c| c.trial)).cloned().collect()
    }
    pub fn columns(&mut self, id: u64, from: f64, to: f64, n: usize) -> Result<Vec<Column>> {
        let mut out = vec![Column::default(); n];
        self.history.columns(id, from, to, &mut out)?;
        Ok(out)
    }
    /// A long session's barely moves in a minute, so it is kept that long.
    pub fn gist(&mut self, s: &Session) -> Result<Gist> {
        let end = s.end.max(s.kept() + 1);
        if let Some(g) = self.known.get(&s.id).filter(|g| end - g.end.min(end) < 60 && (s.live() || g.end == end)) {
            return Ok(g.clone());
        }
        let (from, to) = (s.kept().into(), end.into());
        let marks = self.columns(s.id, from, to, MARKS)?.iter().map(Column::mark).collect();
        let g = Gist { end, marks, verdict: self.verdict(s.id, from, to)? };
        self.known.insert(s.id, g.clone());
        Ok(g)
    }
    /// How a part of a session went, and where it was rough.
    pub fn verdict(&mut self, id: u64, from: f64, to: f64) -> Result<Verdict> {
        self.history.verdict(id, from, to)
    }
    pub fn delete(&mut self, id: u64) -> Result<()> {
        self.history.delete(id)
    }
}
/// The bridge's side: one request in, one reply out.
pub fn answer(past: &mut Past, request: &Value) -> Result<Value> {
    let whole = |key: &str| request[key].as_u64().context(key.to_owned());
    let time = |key: &str| request[key].as_f64().context(key.to_owned());
    match request["op"].as_str() {
        Some("history") => {
            let sessions = past.sessions();
            let all: Result<Vec<_>> = sessions.iter().map(|s| describe(past, s)).collect();
            Ok(json!({"sessions": all?}))
        }
        Some("history_range") => {
            let n = whole("columns")?.clamp(1, 4096) as usize;
            let all = past.columns(whole("id")?, time("from")?, time("to")?, n)?;
            let list = |f: fn(&Column) -> f32| all.iter().map(f).collect::<Vec<_>>();
            Ok(json!({
                "from": time("from")?, "to": time("to")?,
                "seconds": all.iter().map(|c| c.seconds).collect::<Vec<_>>(),
                "kbps": list(|c| c.kbps), "peak": list(|c| c.peak),
                "frames": list(|c| c.pictures), "delay": list(|c| c.delay),
                "wait": list(|c| c.wait), "loss": list(|c| c.loss),
                "app": list(|c| c.app), "cpu": list(|c| c.cpu), "gpu": list(|c| c.gpu),
                "hostApp": list(|c| c.host_app), "hostCpu": list(|c| c.host_cpu),
                "hostGpu": list(|c| c.host_gpu),
                "marks": all.iter().map(Column::mark).collect::<Vec<_>>(),
            }))
        }
        Some("history_verdict") => {
            Ok(past.verdict(whole("id")?, time("from")?, time("to")?)?.json())
        }
        // Reads the setting, or sets it with "on".
        #[cfg(not(target_os = "android"))]
        Some("history_logs") => {
            let mut set = super::shell::settings();
            if let Some(on) = request["on"].as_bool() {
                set.no_logs = !on;
                super::shell::keep(&set)?;
            }
            Ok(json!({"on": !set.no_logs}))
        }
        Some("history_delete") => {
            // One that may still run stays, and doesn't hold up the others.
            let ids = request["ids"].as_array().context("ids")?;
            let kept = ids.iter().filter(|id| id.as_u64().is_none_or(|id| past.delete(id).is_err()));
            Ok(json!({"kept": kept.count()}))
        }
        _ => anyhow::bail!("unknown request"),
    }
}
fn describe(past: &mut Past, s: &Session) -> Result<Value> {
    let end = s.end.max(s.kept() + 1);
    let gist = past.gist(s)?;
    Ok(json!({
        "id": s.id, "start": s.start, "kept": s.kept(), "end": end,
        "bytes": s.bytes(), "live": s.live(),
        "about": s.about(),
        "marks": gist.marks, "verdict": gist.verdict.json(),
    }))
}
