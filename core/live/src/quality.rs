//! Opt-in native mirror tap. Keep compression and file IO off the session pump.
//! Each record is capture ns, generation (zero at source), scene, compressed
//! length (little endian), then one zstd BGRA picture. Only native 1080p.
use anyhow::{Result, ensure};
use std::{
    fs::File,
    io::Write,
    sync::mpsc::{SyncSender, sync_channel},
};

type Picture = (u64, u32, u32, Vec<u8>, Vec<u8>);
pub struct Tap(SyncSender<Picture>, std::thread::JoinHandle<std::io::Result<()>>);

fn composite(base: &mut [u8], overlay: &[u8]) {
    for (b, v) in base.as_chunks_mut::<4>().0.iter_mut().zip(overlay.as_chunks::<4>().0) {
        // Native overlays have binary alpha, sampled at pixel centres.
        if v[3] != 0 {
            *b = *v;
        }
    }
}
impl Tap {
    pub fn start(path: &str) -> Result<Self> {
        let mut file = File::create_new(path)?;
        let (tx, rx) = sync_channel::<Picture>(24);
        let worker = std::thread::spawn(move || -> std::io::Result<()> {
            for (t, g, scene, mut pixels, movie) in rx {
                composite(&mut pixels, &movie);
                let data = zstd::bulk::compress(&pixels, 1)?;
                file.write_all(&t.to_le_bytes())?;
                for value in [g, scene, data.len() as u32] {
                    file.write_all(&value.to_le_bytes())?;
                }
                file.write_all(&data)?;
            }
            Ok(())
        });
        Ok(Self(tx, worker))
    }
    pub fn finish(self) -> Result<()> {
        drop(self.0);
        self.1.join().map_err(|_| anyhow::anyhow!("quality writer failed"))??;
        Ok(())
    }
    pub fn push(&self, t: u64, g: u32, scene: u32, base: &[u8], movie: &[u8]) -> Result<()> {
        ensure!(movie.is_empty() || movie.len() == base.len());
        self.0
            .try_send((t, g, scene, base.to_vec(), movie.to_vec()))
            .map_err(|_| anyhow::anyhow!("quality tap saturated or closed"))
    }
}

#[test]
fn native_overlay() {
    let mut p = [10; 8];
    composite(&mut p, &[0, 0, 0, 0, 4, 5, 6, 255]);
    assert_eq!(p, [10, 10, 10, 10, 4, 5, 6, 255]);
}
