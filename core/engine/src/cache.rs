//! Receiver slots are named explicitly on the wire. Only the sender
//! chooses victims. A pending PUT or USE pins its slot through commit.
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
pub const SLOTS: usize = 2048;
pub const PUT: u8 = 6;
pub const USE: u8 = 7;

struct Entry {
    pixels: Vec<u8>,
    key: u64,
    written: u32,
    pinned: u32,
}
#[derive(Default)]
pub struct Cache {
    entries: Vec<Entry>,
    index: HashMap<u64, usize>,
    hand: usize,
}
impl Cache {
    fn key(tile: &[u8]) -> u64 {
        let mut h = DefaultHasher::new();
        tile.hash(&mut h);
        h.finish()
    }
    pub fn lookup(&mut self, tile: &[u8], acked: u32, generation: u32) -> Option<u16> {
        let slot = *self.index.get(&Self::key(tile))?;
        let item = &mut self.entries[slot];
        if item.written > acked || item.pixels != tile {
            return None;
        }
        item.pinned = generation;
        Some(slot as u16)
    }
    pub fn put(&mut self, tile: &[u8], acked: u32, generation: u32) -> Option<u16> {
        let key = Self::key(tile);
        if self.index.contains_key(&key) {
            return None;
        }
        let entry = Entry {
            pixels: tile.to_vec(),
            key,
            written: generation,
            pinned: generation,
        };
        let slot = if self.entries.len() < SLOTS {
            self.entries.push(entry);
            self.entries.len() - 1
        } else {
            let slot = (0..SLOTS)
                .map(|i| (self.hand + i) % SLOTS)
                .find(|&i| self.entries[i].pinned <= acked)?;
            self.index.remove(&self.entries[slot].key);
            self.entries[slot] = entry;
            self.hand = (slot + 1) % SLOTS;
            slot
        };
        self.index.insert(key, slot);
        Some(slot as u16)
    }
}

#[test]
fn recycle_requires_ack() {
    let mut cache = Cache::default();
    for i in 0..SLOTS {
        assert_eq!(cache.put(&i.to_le_bytes(), 0, 1), Some(i as u16));
    }
    assert_eq!(cache.put(b"new", 0, 2), None);
    assert_eq!(cache.lookup(&0usize.to_le_bytes(), 0, 2), None);
    assert_eq!(cache.lookup(&0usize.to_le_bytes(), 1, 2), Some(0));
    assert_eq!(cache.put(b"new", 1, 2), Some(1));
    assert_eq!(cache.lookup(&1usize.to_le_bytes(), 2, 3), None);
    assert_eq!(cache.lookup(b"new", 2, 3), Some(1));
}
