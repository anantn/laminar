//! The Sessions page's side of `History`: one request in, one reply out, both
//! JSON. The page puts what the browser kept into `/logs` before it asks.
use crate::history::{Column, History, Session};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::path::Path;

pub(super) const DIR: &str = "/logs";

#[derive(Default)]
struct Book {
    history: Option<History>,
    input: Vec<u8>,
    output: Vec<u8>,
}
impl Book {
    fn answer(&mut self) -> Result<Value> {
        let q: Value = serde_json::from_slice(&self.input)?;
        let id = || q["id"].as_str().and_then(|s| s.parse().ok()).context("id");
        let time = |key: &str| q[key].as_f64().context(key.to_owned());
        if q["op"] == "open" {
            let saved: Vec<u8> = serde_json::from_value(q["vault"].clone())?;
            self.history = Some(History::open(Path::new(DIR), crate::pair::peer(&saved)?));
            return Ok(json!({}));
        }
        if q["op"] == "texts" {
            return Ok(json!({"set": crate::texts::set(&q["all"].to_string())}));
        }
        let h = self.history.as_mut().context("closed")?;
        match q["op"].as_str() {
            // Newest first. Tries that never showed a picture stay out.
            Some("list") => {
                h.refresh();
                let all: Vec<_> = h.sessions().iter().rev().filter(|s| !s.empty()).cloned().collect();
                let all = all.iter().map(|s| describe(h, s)).collect::<Result<Vec<_>>>()?;
                Ok(json!({"sessions": all}))
            }
            Some("part") => {
                let (id, from, to) = (id()?, time("from")?, time("to")?);
                let n = q["columns"].as_u64().context("columns")?.clamp(1, 4096) as usize;
                let mut all = vec![Column::default(); n];
                h.columns(id, from, to, &mut all)?;
                let mut total = [Column::default()];
                h.columns(id, from, to, &mut total)?;
                let total = total[0];
                let list = |f: fn(&Column) -> f32| all.iter().map(f).collect::<Vec<_>>();
                Ok(json!({
                    "load": if total.seconds > 0 {
                        [total.host_cpu, total.host_gpu, total.host_app, total.app]
                    } else {
                        [-1.; 4]
                    },
                    "from": from, "to": to, "verdict": h.verdict(id, from, to)?.json(),
                    "marks": all.iter().map(mark).collect::<Vec<_>>(),
                    "kbps": list(|c| c.kbps), "pictures": list(|c| c.pictures),
                    "delay": list(|c| c.delay), "wait": list(|c| c.wait), "loss": list(|c| c.loss),
                }))
            }
            Some("delete") => {
                h.delete(id()?)?;
                Ok(json!({}))
            }
            _ => anyhow::bail!("unknown request"),
        }
    }
}
fn describe(h: &mut History, s: &Session) -> Result<Value> {
    let (from, to) = (s.kept(), s.end.max(s.kept() + 1));
    let mut marks = vec![Column::default(); 240];
    h.columns(s.id, from.into(), to.into(), &mut marks)?;
    let marks: Vec<_> = marks.iter().map(mark).collect();
    let mut about = s.about();
    let more = json!({
        // As text: JavaScript's numbers would round it.
        "id": s.id.to_string(), "from": s.start, "kept": from, "to": to, "bytes": s.bytes(),
        "live": s.live(), "marks": marks,
        "verdict": h.verdict(s.id, from.into(), to.into())?.json(),
    });
    if let (Some(all), Value::Object(more)) = (about.as_object_mut(), more) {
        all.extend(more);
    }
    Ok(about)
}
/// `health`, or 3 where nothing was connected and nothing was lost.
fn mark(c: &Column) -> u32 {
    if c.seconds == 0 && c.health != 0 { 3 } else { c.health }
}

#[unsafe(no_mangle)]
extern "C" fn book_new() -> *mut Book {
    Box::into_raw(Box::default())
}
/// Room for a request.
#[unsafe(no_mangle)]
extern "C" fn book_input(b: &mut Book, n: usize) -> *mut u8 {
    b.input = vec![0; n];
    b.input.as_mut_ptr()
}
/// The reply, `{"error"}` if it failed.
#[unsafe(no_mangle)]
extern "C" fn book_ask(b: &mut Book) -> *const u8 {
    let reply = b.answer().unwrap_or_else(|e| json!({"error": format!("{e:#}")}));
    b.output = reply.to_string().into_bytes();
    b.output.as_ptr()
}
#[unsafe(no_mangle)]
extern "C" fn book_length(b: &Book) -> usize {
    b.output.len()
}
