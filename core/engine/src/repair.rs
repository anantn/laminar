//! CRC binds packets to a resize epoch. A cumulative sequence cut rides
//! on every fragment, so even a lost replacement header is recoverable.
use crate::api::Result;
use crate::canvas::{Canvas, word};

pub const CUT: u8 = 4;
pub const CHECK: u8 = 8;
pub const INVENTORY: u32 = u32::MAX;
pub const PAGE: usize = 128;

fn checksum(epoch: u64, body: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(&epoch.to_le_bytes());
    h.update(body);
    h.finalize()
}
pub fn seal(epoch: u64, b: &mut [u8]) {
    let crc = checksum(epoch, &b[4..]);
    b[..4].copy_from_slice(&crc.to_le_bytes());
}
pub fn valid(epoch: u64, b: &[u8]) -> bool {
    b.len() >= 13 && b[..4] == checksum(epoch, &b[4..]).to_le_bytes()
}

impl Canvas {
    fn fingerprint(&self, i: usize) -> u32 {
        let (x, y, w, h) = self.grid.rect(i);
        let mut crc = crc32fast::Hasher::new();
        for row in y..y + h {
            let offset = 4 * (row * self.grid.w + x);
            crc.update(&self.pixels[offset..offset + 4 * w]);
        }
        crc.finalize()
    }
    fn page(&self, start: usize) -> std::ops::Range<usize> {
        start..(start + PAGE).min(self.grid.len())
    }
    pub fn inventory(&self, start: usize) -> Vec<u8> {
        let mut records = Vec::new();
        for i in self.page(start) {
            records.extend(self.versions[i].to_le_bytes());
            records.extend(self.fingerprint(i).to_le_bytes());
        }
        records
    }
    pub fn differences(&self, start: usize, mut records: &[u8]) -> Result<Vec<usize>> {
        let mut missing = Vec::new();
        for i in self.page(start) {
            let version = word(&mut records)?;
            let crc = word(&mut records)?;
            if version != self.versions[i] || crc != self.fingerprint(i) {
                missing.push(i);
            }
        }
        if !records.is_empty() {
            return Err(-1);
        }
        Ok(missing)
    }
}

pub fn xor(dst: &mut [u8], src: &[u8]) {
    for (x, y) in dst.iter_mut().zip(src) {
        *x ^= y
    }
}
