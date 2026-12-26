//! Reports use the pinned control stream. The append-only CSV is the viewer's
//! outbox. Only ranges and receipts need to survive a new transport.
use crate::{batch, report};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_MESSAGES: usize = 64; // viewer drains at up to 50/s
const SECOND: u64 = 1_000_000_000;

#[derive(Debug)]
struct InboxLimit;
impl std::fmt::Display for InboxLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("report inbox limit exceeded")
    }
}
impl std::error::Error for InboxLimit {}

const DRAIN: u8 = 16;
const ACK: u8 = 1;
const DATA: u8 = 2;
const END: u8 = 3;
const PROBE: u8 = 4;
const DONE: u8 = 5;
const MISSING: u8 = 6;
const ENERGY: u8 = 7;
const HEADER: usize = 17;
const WIRE_ALLOWANCE: u64 = 200;
const FINAL_ALLOWANCE: u64 = 8192;
const MAX_READ: u64 = 16384;

fn packet(kind: u8, id: u64, offset: u64) -> Vec<u8> {
    let mut p = vec![kind];
    p.extend(id.to_le_bytes());
    p.extend(offset.to_le_bytes());
    p
}
fn number(p: &[u8]) -> Result<u64> {
    Ok(u64::from_le_bytes(p.first_chunk().context("short report")?.to_owned()))
}
fn replace(path: &Path, data: &[u8]) -> Result<()> {
    publish(path, |file| Ok(file.write_all(data)?))
}
fn publish<T>(path: &Path, write: impl FnOnce(&mut BufWriter<File>) -> Result<T>) -> Result<T> {
    let tmp = path.with_extension(format!("{}.tmp", rand::random::<u64>()));
    let mut file = BufWriter::new(File::create_new(&tmp)?);
    let result = (|| {
        let value = write(&mut file)?;
        file.flush()?;
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(value)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[derive(Serialize, Deserialize)]
struct Range {
    pin: String,
    id: u64,
    start: u64,
    end: Option<u64>,
    down: u64,
    cost: u64,
    batches: u64,
}

#[derive(Default)]
pub struct Outbox {
    ranges: Vec<Range>,
    journal: PathBuf,
    csv: PathBuf,
    pin: String,
    current: u64,
    offset: u64,
    probe: bool,
    flight: Option<(u64, bool)>,
    next: u64,
    last: u64,
    pub draining: bool,
    spent: u64,
    final_budget: u64,
    skipped: usize,
}

impl Outbox {
    fn save(&self) -> Result<()> {
        replace(&self.journal, &serde_json::to_vec(&self.ranges)?)
    }
    fn index(&self) -> Option<usize> {
        self.ranges
            .iter()
            .enumerate()
            .skip(self.skipped)
            .find(|(_, r)| r.pin == self.pin)
            .map(|(i, _)| i)
    }
    pub fn open(dir: &Path, pin: String, id: u64) -> Result<Self> {
        let journal = dir.join(".frame-ranges.json");
        let csv = dir.join("frames.csv");
        let start = OpenOptions::new().create(true).append(true).open(&csv)?.metadata()?.len();
        let mut ranges: Vec<Range> =
            if journal.exists() { serde_json::from_slice(&fs::read(&journal)?)? } else { vec![] };
        // A killed viewer never ran close. Seal its range before *any*
        // new host (including a legacy peer) can append to the same CSV.
        for r in &mut ranges {
            r.end.get_or_insert(start);
        }
        ranges.retain(|r| r.end.is_some_and(|end| end >= r.start && end <= start));
        let probe = ranges.iter().any(|r| r.pin == pin);
        if id != 0 {
            ranges.push(Range {
                pin: pin.clone(),
                id,
                start,
                end: None,
                down: 0,
                cost: 0,
                batches: 0,
            });
        }
        let out = Self { ranges, journal, csv, pin, current: id, probe, ..Default::default() };
        out.save()?;
        Ok(out)
    }
    pub fn defer_until(&mut self, now: u64) {
        self.next = now;
    }
    pub fn seal(&mut self, down: u64) -> Result<()> {
        if !self.draining {
            self.draining = true;
            self.final_budget = down / 105 + FINAL_ALLOWANCE;
            if let Some(r) = self.ranges.last_mut().filter(|r| r.id == self.current) {
                r.end = Some(fs::File::open(&self.csv)?.metadata()?.len());
                r.down = down;
                self.save()?;
            }
        }
        Ok(())
    }
    pub fn done(&self) -> bool {
        self.current == 0
            || self.index().is_none()
            || (self.draining && self.spent >= self.final_budget && self.flight.is_none())
    }
    fn ack(&mut self, kind: u8, id: u64, offset: u64) -> Result<()> {
        let i = self.index().context("unexpected receipt")?;
        ensure!(self.ranges[i].id == id);
        let (expected, end) = self.flight.context("no upload")?;
        ensure!(self.probe || offset == expected);
        if kind == DONE || kind == MISSING {
            if kind == MISSING {
                // A different --report-dir must not block the new session.
                // Retain this range for a later visit to the original directory.
                ensure!(self.probe);
                self.skipped = i + 1;
            } else {
                ensure!(end || self.probe);
                ensure!(self.ranges[i].end == self.ranges[i].start.checked_add(offset));
                self.ranges.remove(i);
            }
            self.save()?;
            self.offset = 0;
            self.probe = self.index().is_some_and(|i| self.ranges[i].id != self.current);
        } else {
            ensure!(kind == ACK && !end);
            self.offset = offset;
            self.probe = false;
        }
        self.flight = None;
        Ok(())
    }

    // One outstanding message. Charge both application headers and an
    // allowance for two separate IPv4/DTLS/SCTP datagrams. No accumulating
    // burst credit: even a large backlog is paced on the next connection.
    pub fn send(&mut self, now: u64, down: u64, write: impl FnOnce(&[u8]) -> bool) -> Result<()> {
        if self.current == 0 || self.flight.is_some() || now < self.next {
            return Ok(());
        }
        self.next = now + 100_000_000;
        let Some(i) = self.index() else { return Ok(()) };
        let r = &self.ranges[i];
        let mut p = packet(PROBE, r.id, self.offset);
        let mut used = 0;
        if !self.probe {
            let mut f = File::open(&self.csv)?;
            let end = r.end.unwrap_or(f.metadata()?.len());
            let len = end.checked_sub(r.start).context("truncated CSV")?;
            ensure!(self.offset <= len);
            if len == self.offset && r.end.is_none() {
                return Ok(());
            }
            let remaining = len - self.offset;
            if remaining > 0 {
                if r.end.is_none() && remaining < 3600 && now < self.last + 2_000_000_000 {
                    return Ok(());
                }
                f.seek(SeekFrom::Start(r.start + self.offset))?;
                let mut text = String::new();
                (&mut f).take(remaining.min(MAX_READ)).read_to_string(&mut text)?;
                let (b, n) = batch::encode(&text)?;
                if n == 0 {
                    return Ok(());
                }
                p[0] = DATA;
                p.extend(b);
                used = n as u64;
            }
            if r.end.is_some() && used == remaining && p.len() < 940 {
                f.seek(SeekFrom::Start(r.start))?;
                let stats = report::stream(
                    BufReader::new(f.take(len)),
                    None::<&[u8]>,
                    &mut std::io::sink(),
                )?;
                let summary = stats.last;
                let down = if r.down == 0 { stats.down } else { r.down };
                p[0] = END;
                let tail = p.split_off(HEADER);
                p.extend(down.to_le_bytes());
                p.extend(r.cost.to_le_bytes());
                p.extend(r.batches.to_le_bytes());
                p.extend(stats.crc.to_le_bytes());
                p.push(summary.len().try_into()?);
                p.extend(summary.as_bytes());
                p.extend(tail);
            }
        }
        let cost = (p.len() + HEADER) as u64;
        let charge = cost + WIRE_ALLOWANCE;
        // Allow a bounded tail after presentation and input have stopped.
        let allowance = if self.draining { self.final_budget } else { down / 105 };
        if self.spent + charge > allowance {
            if self.draining {
                self.final_budget = self.spent;
            }
            return Ok(());
        }
        let end = p[0] == END;
        if self.draining {
            p[0] |= DRAIN;
        }
        if write(&p) {
            self.flight = Some((self.offset + used, end));
            self.spent += charge;
            self.last = now;
            self.next = now + if self.draining { 20_000_000 } else { 200_000_000 };
            self.ranges[i].cost += cost;
            self.ranges[i].batches += 1;
            // Checkpoint the meter too, including an unacknowledged write.
            self.save()?;
        }
        Ok(())
    }
}
pub struct Inbox {
    pub draining: bool,
    arrivals: VecDeque<u64>,
    dir: PathBuf,
    current: u64,
}
impl Inbox {
    pub fn open(dir: &Path, current: u64) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let s = Self { dir: dir.to_owned(), draining: false, arrivals: VecDeque::new(), current };
        File::create_new(s.path(current, "csv"))?;
        File::create_new(s.path(current, "pending"))?;
        Ok(s)
    }
    fn path(&self, id: u64, ext: &str) -> PathBuf {
        self.dir.join(format!("session-{id}.{ext}"))
    }
    fn admit(&mut self, now: u64) -> Result<()> {
        while self.arrivals.front().is_some_and(|&t| now.saturating_sub(t) >= SECOND) {
            self.arrivals.pop_front();
        }
        ensure!(self.arrivals.len() < MAX_MESSAGES, InboxLimit);
        self.arrivals.push_back(now);
        Ok(())
    }
    fn event(&self, line: &str) -> Result<()> {
        self.append_event(self.current, line)
    }
    fn append_event(&self, id: u64, line: &str) -> Result<()> {
        let mut f = OpenOptions::new().append(true).open(self.path(id, "pending"))?;
        ensure!(f.metadata()?.len().saturating_add(line.len() as u64) < MAX_FILE, InboxLimit);
        writeln!(f, "{line}")?;
        Ok(())
    }
    pub fn close(&self) -> Result<()> {
        if self.path(self.current, "pending").exists() {
            self.render(self.current, None)?;
        }
        Ok(())
    }
    fn render(&self, id: u64, end: Option<&[u8]>) -> Result<()> {
        let path = self.path(id, "csv");
        let log = self.path(id, "pending");
        let input = |path: &Path| -> Result<_> {
            let file = File::open(path)?;
            ensure!(file.metadata()?.len() <= MAX_FILE, InboxLimit);
            Ok(BufReader::new(file))
        };
        let last = publish(&self.path(id, "txt"), |out| {
            if end.is_none() {
                writeln!(out, "Partial session, awaiting resume.")?;
            }
            let report::Summary { last, count, crc, .. } =
                report::stream(input(&path)?, Some(input(&log)?), out)?;
            if let Some(end) = end {
                ensure!(end.len() >= 28 && end[24..28] == crc.to_le_bytes());
                ensure!(
                    end.len() >= 29
                        && end[29..].starts_with(last.as_bytes())
                        && usize::from(end[28]) == last.len(),
                    "viewer summary differs"
                );
                let down = number(end)?;
                let cost = number(&end[8..])?
                    .checked_add((2 * HEADER + end.len()) as u64)
                    .context("report size")?;
                let batches = number(&end[16..])?.checked_add(1).context("batch count")?;
                let pct = 100. / down.max(1) as f64;
                println!(
                    "report {} rows={} batches={batches} control={cost} downstream={down} overhead={:.3}% estimated_wire={:.3}%",
                    path.display(),
                    count,
                    cost as f64 * pct,
                    (cost as f64 + WIRE_ALLOWANCE as f64 * batches as f64) * pct
                );
            }
            writeln!(
                out,
                "Host decisions in {id}.host.H.frames.zst (tools: frames::expand), rows starting d,."
            )?;
            Ok(if end.is_none() && count == 0 { "no records yet".to_owned() } else { last })
        })?;
        if end.is_some() {
            fs::remove_file(log)?;
        }
        println!(
            "last session {last}{}",
            if end.is_some() { "" } else { " (partial, awaiting resume)" }
        );
        Ok(())
    }
    fn receive(&self, kind: u8, id: u64, offset: u64, data: &[u8]) -> Result<Vec<u8>> {
        let path = self.path(id, "csv");
        if kind == PROBE && !path.try_exists()? {
            return Ok(packet(MISSING, id, 0));
        }
        // By handle: on Windows a path's size lags while the file is open
        // for writing elsewhere.
        let len = fs::File::open(&path)?.metadata()?.len();
        ensure!(len <= MAX_FILE, InboxLimit);
        if !self.path(id, "pending").exists() {
            ensure!(kind == PROBE && self.path(id, "txt").exists());
            return Ok(packet(DONE, id, len));
        }
        if kind == PROBE {
            return Ok(packet(ACK, id, len));
        }
        ensure!(offset == len, "unexpected report offset");
        // Battery readings from an older phone: acknowledged, never kept.
        if kind == ENERGY {
            return Ok(packet(ACK, id, len));
        }
        let rows = match kind {
            DATA => data,
            END => {
                let n = usize::from(*data.get(28).context("missing summary")?);
                data.get(29 + n..).context("short summary")?
            }
            _ => anyhow::bail!("invalid report type"),
        };
        let text = batch::decode(rows)?;
        ensure!(kind == END || !text.is_empty(), "empty report batch");
        ensure!(len + text.len() as u64 <= MAX_FILE, InboxLimit);
        // Not append: on Windows an append-only handle may not cut the
        // file back (set_len), and a refused END must leave no trace.
        let mut file = OpenOptions::new().write(true).open(path)?;
        file.seek(SeekFrom::Start(len))?;
        if let Err(e) = file.write_all(text.as_bytes()) {
            file.set_len(len)?;
            return Err(e.into());
        }
        if kind == END {
            if let Err(e) = self.render(id, Some(data)) {
                file.set_len(len)?;
                return Err(e);
            }
            return Ok(packet(DONE, id, len + text.len() as u64));
        }
        Ok(packet(ACK, id, len + text.len() as u64))
    }
}

#[derive(Default)]
pub struct Reports {
    /// The host's decisions go into its frame log, as rows that start `d,`.
    pub log: Option<std::sync::mpsc::SyncSender<String>>,
    /// Decision rows dropped because the writer's queue was full.
    pub lost: u64,
    pub desktop: bool,
    pub host_id: u64,
    pub dir: Option<PathBuf>,
    pub rows: Option<PathBuf>,
    pub inbox: Option<Inbox>,
    pub outbox: Option<Outbox>,
    pub quiet_until: u64,
}
impl Reports {
    pub fn open_outbox(&self, dir: &Path, pin: String, id: u64, fresh_only: bool) -> Result<Outbox> {
        let Some(rows) = &self.rows else { return Outbox::open(dir, pin, id) };
        fs::create_dir_all(rows)?;
        // The viewer opens its writer after the handshake. Roll both files
        // before recording the new range, never under an open writer: a
        // fresh-only dial runs beside the session that writes there.
        let csv = rows.join("frames.csv");
        let journal = rows.join(".frame-ranges.json");
        if !fresh_only && [&csv, &journal].iter().any(|p| fs::metadata(p).is_ok_and(|m| m.len() > 16 << 20)) {
            for path in [journal, csv] {
                if path.try_exists()? {
                    fs::remove_file(path)?;
                }
            }
        }
        Outbox::open(rows, pin, id)
    }

    /// Decisions the frame rows don't hold. Never waits: a full queue
    /// drops the row. Columns as before (time_ns,event,... 22 in all).
    fn record(&mut self, write: impl FnOnce(&mut Vec<u8>) -> std::io::Result<()>) {
        let Some(log) = &self.log else { return };
        let mut row = b"d,".to_vec();
        if write(&mut row).is_ok() {
            if self.lost > 0 && log.try_send(format!("lost,{}\n", self.lost)).is_ok() {
                self.lost = 0;
            }
            self.lost += u64::from(log.try_send(String::from_utf8_lossy(&row).into_owned()).is_err());
        }
    }
    /// Datagrams are counted in the frame rows and each second's row.
    pub fn datagram(&mut self, _t: u64, _direction: &str, _n: usize, _v6: bool) {}
    pub fn path(&mut self, t: u64, path: &str) {
        let label = path.replace(", ", "-").replace(' ', "-");
        self.record(|out| writeln!(out, "{t},path-{label},,,,,,,,,,,,,,,,,,,,"));
    }
    /// A capacity decrease. Columns are reused: estimate = new capacity,
    /// pacer = previous capacity, delivery = the sample behind the cut,
    /// srtt/min_rtt = the last train's receive and send spans, loss =
    /// the round's lost packets per million, retries/inflight = lost and
    /// sent packets in the round, video_bytes/budget = queue and jitter (ns).
    pub fn cut(&mut self, c: &laminar_laminar::Cut) {
        let ppm = u64::from(c.lost) * 1_000_000 / u64::from(c.packets.max(1));
        self.record(|out| {
            writeln!(
                out,
                "{},cut-{},,,,,,,{},{},{},{},{},{ppm},{},,,{},{},{},,",
                c.at,
                c.cause,
                c.to * 8,
                c.from * 8,
                c.measured * 8,
                c.receive_span,
                c.send_span,
                c.lost,
                c.packets,
                c.queue,
                c.jitter
            )
        });
    }
    /// Captures that changed the picture but gave way to a newer one before
    /// they were encoded, logged with the capture that took their place.
    pub fn replaced(&mut self, t: u64, n: u64, capture: u64, g: u32) {
        self.record(|out| writeln!(out, "{t},replaced-{n},,,,,{capture},{g},,,,,,,,,,,,,,"));
    }
    /// How long before its capture a picture was drawn, in µs, or `found` by a
    /// timer, which can't tell. Rows stay in the order of their own times.
    pub fn drawn(&mut self, t: u64, capture: u64, drawn: u64, looks: u32) {
        self.record(|out| match drawn {
            0 => writeln!(out, "{t},found,,,,,{capture},,,,,,,,,,,,,,,"),
            _ => writeln!(out, "{t},drawn-{}/{looks},,,,,{capture},,,,,,,,,,,,,,,", capture.saturating_sub(drawn) / 1000),
        });
    }
    /// A session end or a host's trouble, by name only: `end-UDP-consent-expired`.
    pub fn note(&mut self, t: u64, what: &str) {
        self.record(|out| writeln!(out, "{t},{what},,,,,,,,,,,,,,,,,,,,"));
    }
    pub fn receipt(&mut self, t: u64, high: u64, received: u64) {
        self.record(|out| writeln!(out, "{t},receipt,,,{high},{received},,,,,,,,,,,,,,,,"));
    }
    /// Encoded frames are in the frame rows with these columns; only a
    /// preview, which has no frame row, is written here.
    pub fn frame(&mut self, t: u64, capture: u64, g: u32, reason: &str, tx: &laminar_laminar::Tx) {
        if !reason.starts_with("preview") {
            return;
        }
        self.record(|out| {
            write!(out, "{t},{reason},,,,,{capture},{g},")?;
            // The decision rows keep their 22 columns: leave out max_qp.
            let mut row = vec![];
            tx.telemetry(reason.starts_with("video-"), &mut row)?;
            let row = String::from_utf8_lossy(&row);
            let row = row.trim_end();
            writeln!(out, "{}", row.rsplit_once(',').map_or(row, |r| r.0))
        });
    }

    fn check_limit<T>(&mut self, result: Result<T>) -> Result<T> {
        if result.as_ref().is_err_and(|e| e.is::<InboxLimit>()) {
            self.inbox = None;
        }
        result
    }
    pub fn event(&mut self, line: &str) {
        if let Some(host) = &self.inbox {
            let result = host.event(line);
            if let Err(e) = self.check_limit(result) {
                eprintln!("report input: {e}");
            }
        }
    }
    pub fn handle(&mut self, p: &[u8], now: u64) -> Result<Option<Vec<u8>>> {
        if let Some(host) = &mut self.inbox {
            let result = host.admit(now);
            self.check_limit(result)?;
        } else if self.outbox.is_none() {
            return Ok(None);
        }
        ensure!((HEADER..=1100).contains(&p.len()));
        let id = number(&p[1..])?;
        let offset = number(&p[9..])?;
        if let Some(host) = &mut self.inbox {
            let result = host.receive(p[0] & !DRAIN, id, offset, &p[HEADER..]);
            if result.is_ok() {
                host.draining |= p[0] & DRAIN != 0;
            }
            return self.check_limit(result).map(Some);
        }
        self.outbox.as_mut().context("unexpected report")?.ack(p[0], id, offset)?;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(n: u64) -> String {
        (1..=n)
            .map(|i| {
                let t = i * 20_000_000;
                format!(
                    "1,{i},{i},{t},{},{},-25,10,{},1,0,{},1,1,27.00,26.844727,1\n",
                    t + 125,
                    t + 250,
                    i * 5000,
                    t + 375
                )
            })
            .collect()
    }

    fn send(q: &mut Outbox) -> Result<Vec<u8>> {
        let mut data = vec![];
        q.send(q.next + 3_000_000_000, 1_000_000, |p| {
            data.extend(p);
            true
        })?;
        ensure!(!data.is_empty());
        Ok(data)
    }

    #[test]
    fn csv_limit_includes_decoded_tail_on_resume() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let old = Inbox::open(dir.path(), 1)?;
        let csv = old.path(1, "csv");
        let mut host = Reports { inbox: Some(Inbox::open(dir.path(), 2)?), ..Default::default() };
        let row = rows(1);
        let start = MAX_FILE - row.len() as u64;
        File::options().write(true).open(&csv)?.set_len(start)?;
        let batch = batch::encode(&row)?.0;
        let mut msg = packet(DATA, 1, start);
        msg.extend(&batch);
        assert_eq!(host.handle(&msg, 0)?, Some(packet(ACK, 1, MAX_FILE)));
        let mut end = packet(END, 1, MAX_FILE);
        end.extend([0; 29]);
        end.extend(batch);
        assert!(host.handle(&end, 1).unwrap_err().is::<InboxLimit>());
        assert_eq!(fs::metadata(&csv)?.len(), MAX_FILE);
        assert!(host.inbox.is_none());
        assert_eq!(host.handle(&packet(PROBE, 2, 0), SECOND)?, None);
        Ok(())
    }

    #[test]
    fn pending_limit_counts_newline_and_disables_upload() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let inbox = Inbox::open(dir.path(), 1)?;
        let log = inbox.path(1, "pending");
        let mut host = Reports { inbox: Some(inbox), ..Default::default() };
        let line = "input,1,2";
        File::options().write(true).open(&log)?.set_len(MAX_FILE - line.len() as u64 - 1)?;
        host.event(line);
        assert!(host.inbox.is_some());
        host.event(line);
        assert!(host.inbox.is_none());
        host.event(line);
        assert_eq!(fs::metadata(log)?.len(), MAX_FILE);
        assert_eq!(host.handle(&packet(PROBE, 1, 0), SECOND)?, None);
        Ok(())
    }

    #[test]
    fn report_rate_is_rolling_and_session_scoped() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut host = Reports { inbox: Some(Inbox::open(dir.path(), 1)?), ..Default::default() };
        let probe = packet(PROBE, 1, 0);
        assert!(host.handle(&[], 0).is_err());
        for _ in 1..MAX_MESSAGES {
            assert!(host.handle(&probe, SECOND - 1)?.is_some());
        }
        assert!(host.handle(&probe, SECOND)?.is_some());
        assert!(host.handle(&probe, SECOND + 1).unwrap_err().is::<InboxLimit>());
        assert!(host.inbox.is_none());
        assert_eq!(host.handle(&probe, 3 * SECOND)?, None);
        host.inbox = Some(Inbox::open(dir.path(), 2)?);
        assert_eq!(host.handle(&probe, 3 * SECOND)?, Some(packet(ACK, 1, 0)));
        Ok(())
    }

    #[test]
    fn an_older_phones_battery_readings_are_dropped() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut host = Reports { inbox: Some(Inbox::open(dir.path(), 1)?), ..Default::default() };
        let mut p = packet(ENERGY, 1, 0);
        p.extend(br#"[{"ms":0,"level":90,"power":1,"thermal":0,"brightness":50,"low":0}]"#);
        assert_eq!(host.handle(&p, 0)?, Some(packet(ACK, 1, 0)));
        host.inbox.take().unwrap().close()?;
        for f in fs::read_dir(dir.path())? {
            let text = fs::read(f?.path()).unwrap_or_default();
            assert!(!String::from_utf8_lossy(&text).contains("energy"));
        }
        Ok(())
    }

    #[test]
    fn separate_rows_keep_the_log_folder_and_roll_with_their_journal() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let mut viewer = crate::Live::new(false);
        viewer.reports.dir = Some(dir.into());
        let open = |l: &crate::Live, id| l.reports.open_outbox(dir, "pin".into(), id, l.fresh_only);
        assert_eq!(open(&viewer, 1)?.csv, dir.join("frames.csv"));
        let select = |l: &mut crate::Live, name: &str| {
            let path = std::ffi::CString::new(dir.join("rows").join(name).to_str().unwrap()).unwrap();
            assert_eq!(unsafe { crate::ffi::live_rows(l, path.as_ptr()) }, 1);
            assert_eq!(l.reports.dir.as_deref(), Some(dir));
        };
        select(&mut viewer, "first");
        let a = open(&viewer, 2)?;
        File::options().write(true).open(&a.csv)?.set_len((16 << 20) + 1)?;
        select(&mut viewer, "second");
        let b = open(&viewer, 3)?;
        fs::write(&b.csv, "second")?;
        assert_ne!(a.journal, b.journal);
        select(&mut viewer, "first");
        viewer.fresh_only = true;
        let beside = open(&viewer, 5)?;
        assert_eq!(fs::metadata(&beside.csv)?.len(), (16 << 20) + 1);
        assert_eq!(beside.ranges.iter().map(|r| r.id).collect::<Vec<_>>(), [2, 5]);
        viewer.fresh_only = false;
        let rolled = open(&viewer, 4)?;
        assert_eq!(fs::metadata(&rolled.csv)?.len(), 0);
        assert_eq!(rolled.ranges.len(), 1);
        assert_eq!(rolled.ranges[0].id, 4);
        assert_eq!(fs::read_to_string(&b.csv)?, "second");
        Ok(())
    }

    #[test]
    fn lost_receipts_and_restart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let mut host = Reports { inbox: Some(Inbox::open(path, 1)?), ..Default::default() };
        let mut q = Outbox::open(path, "a".into(), 1)?;
        let text = rows(70);
        fs::write(&q.csv, &text)?;
        let first = send(&mut q)?;
        let ack = host.handle(&first, 0)?.unwrap();
        assert_eq!(ack[0], ACK);
        assert!(host.handle(&first, 0).is_err());
        let h = host.inbox.take().unwrap();
        h.event("dispatch,100,1")?;
        h.event("input,100,200")?;
        h.close()?;
        assert!(h.path(1, "pending").exists());
        assert!(text.starts_with(&fs::read_to_string(h.path(1, "csv"))?));
        // The app was killed before it could seal the range or see the ACK.
        let mut other = Outbox::open(path, "b".into(), 2)?;
        other.seal(1)?;
        assert_eq!(number(&send(&mut other)?[1..])?, 2);
        host.inbox = Some(Inbox::open(path, 3)?);
        let mut q = Outbox::open(path, "a".into(), 3)?;
        let probe = send(&mut q)?;
        assert_eq!(probe[0], PROBE);
        assert_eq!(host.handle(&probe, 0)?.unwrap(), ack);
        q.ack(ACK, 1, number(&ack[9..])?)?;
        let end = send(&mut q)?;
        assert_eq!(end[0], END);
        let mut corrupt = end.clone();
        corrupt[HEADER + 24] ^= 1;
        assert!(host.handle(&corrupt, 0).is_err());
        let done = host.handle(&end, 0)?.unwrap();
        assert_eq!(done[0], DONE);
        assert_eq!(fs::read_to_string(h.path(1, "csv"))?, text);
        let expected = report::render(&text, Some("dispatch,100,1\ninput,100,200\n"))?;
        let report = fs::read_to_string(h.path(1, "txt"))?;
        assert!(report.starts_with(&expected.0));
        assert!(report.contains("1.host.H.frames.zst"));
        assert!(expected.1.starts_with("terminal p50/p95"));
        assert!(!h.path(1, "pending").exists());
        // Lose the final receipt too. Never append another copy.
        let mut q = Outbox::open(path, "a".into(), 4)?;
        assert_eq!(host.handle(&send(&mut q)?, 0)?.unwrap(), done);
        q.ack(DONE, 1, text.len() as u64)?;
        assert_eq!(number(&send(&mut q)?[1..])?, 3);
        Ok(())
    }

    #[test]
    fn hangup_allowance_is_fixed_even_as_downstream_grows() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut q = Outbox::open(dir.path(), "a".into(), 1)?;
        fs::write(&q.csv, rows(3000))?;
        q.seal(10500)?;
        for _ in 0..100 {
            if q.done() {
                break;
            }
            q.send(q.next + 1, 100_000_000, |_| true)?;
            if let Some((end, complete)) = q.flight {
                assert!(!complete);
                q.ack(ACK, 1, end)?;
            }
        }
        assert!(q.done());
        assert!(q.spent > 7000 && q.spent <= 100 + FINAL_ALLOWANCE);
        assert_eq!(q.ranges.len(), 1);
        Ok(())
    }

    #[test]
    fn budget_backpressure_and_directory_change() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let mut q = Outbox::open(path, "a".into(), 1)?;
        fs::write(&q.csv, rows(100))?;
        q.send(1, 1, |_| panic!("no credit"))?;
        q.send(q.next, 1_000_000, |_| false)?;
        assert_eq!(q.spent, 0);
        let p = send(&mut q)?;
        assert_eq!(q.spent, (p.len() + HEADER + 200) as u64);
        q.send(q.next, 1_000_000, |_| panic!("still in flight"))?;
        let mut q = Outbox::open(path, "a".into(), 2)?;
        let mut host = Reports { inbox: Some(Inbox::open(path, 2)?), ..Default::default() };
        let missing = host.handle(&send(&mut q)?, 0)?.unwrap();
        assert_eq!(missing[0], MISSING);
        q.ack(MISSING, 1, 0)?;
        q.seal(10000)?;
        let end = send(&mut q)?;
        assert_eq!(end[0], END | DRAIN);
        let done = host.handle(&end, 0)?.unwrap();
        assert!(host.inbox.unwrap().draining);
        q.ack(done[0], 2, 0)?;
        assert!(q.done());
        let mut q = Outbox::open(path, "a".into(), 3)?;
        assert_eq!(number(&send(&mut q)?[1..])?, 1);
        Ok(())
    }
}

#[test]
fn host_decisions_go_to_the_frame_log_not_the_viewer_csv() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (log, rows) = std::sync::mpsc::sync_channel(16);
    let mut reports =
        Reports { inbox: Some(Inbox::open(dir.path(), 42)?), log: Some(log), ..Default::default() };
    reports.path(0, "internet, direct");
    reports.datagram(1, "out", 1232, true);
    reports.receipt(2, 99, 97);
    reports.note(2, "end-UDP-consent-expired");
    reports.frame(3, 1, 2, "exact-focus", &laminar_laminar::Tx::default());
    reports.frame(3, 1, 2, "preview-start", &laminar_laminar::Tx::default());
    drop(reports);
    let rows: Vec<String> = rows.iter().collect();
    assert_eq!(rows.len(), 4, "{rows:?}");
    for row in &rows {
        assert!(row.starts_with("d,"));
        assert_eq!(row.trim_end().split(',').count(), 23, "{row}");
    }
    assert!(rows[0].contains("path-internet-direct"));
    assert!(rows[1].contains("receipt,,,99,97"));
    assert!(rows[2].contains("2,end-UDP-consent-expired,"));
    assert!(!dir.path().join("session-42.host.csv").exists());
    assert_eq!(fs::metadata(dir.path().join("session-42.csv"))?.len(), 0);
    Ok(())
}
