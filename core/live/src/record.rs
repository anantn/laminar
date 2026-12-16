//! Optional paired replay of precisely the changed BGRA images submitted live.
use anyhow::{Result, ensure};
use std::{
    sync::mpsc::{SyncSender, sync_channel},
    thread::{self, JoinHandle},
};
pub struct Recorder {
    frames: SyncSender<(u64, Vec<u8>)>,
    worker: JoinHandle<Result<()>>,
}
impl Recorder {
    pub fn start(path: &str, w: u32, h: u32, scale: u32) -> Result<Self> {
        let mut writer = laminar_trace::Writer::create(path, w, h, scale as f64, 60)?;
        let (frames, rx) = sync_channel::<(u64, Vec<u8>)>(8);
        let worker = thread::spawn(move || {
            let mut start = None;
            for (t, pixels) in rx {
                let base = *start.get_or_insert(t);
                if pixels.is_empty() {
                    writer.finish(t.saturating_sub(base) + 1)?;
                    return Ok(());
                }
                writer.push(t - base, &pixels)?;
            }
            anyhow::bail!("incomplete trace")
        });
        Ok(Self { frames, worker })
    }
    pub fn push(&self, t: u64, pixels: &[u8]) -> Result<()> {
        ensure!(self.frames.send((t, pixels.to_vec())).is_ok(), "trace worker stopped");
        Ok(())
    }
    pub fn finish(self, t: u64) -> Result<()> {
        let _ = self.frames.send((t, Vec::new()));
        self.worker.join().map_err(|_| anyhow::anyhow!("trace worker failed"))?
    }
}
