pub mod accounting;
mod calibration;
mod engine;
pub mod network;
pub mod probes;
pub mod profile;
mod raw;
pub mod runner;
pub mod source;

use rand_chacha::ChaCha8Rng;
use rand_core::SeedableRng;
pub const MS: u64 = 1_000_000;
pub const SECOND: u64 = 1_000 * MS;
pub const OVERHEAD: u64 = 80;

pub fn hash(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}
pub fn stream(seed: u64, name: &str) -> ChaCha8Rng {
    let mut h = blake3::Hasher::new();
    h.update(&seed.to_le_bytes()).update(name.as_bytes());
    ChaCha8Rng::from_seed(*h.finalize().as_bytes())
}

mod media;
mod metrics;
mod reference;
mod scoring;
mod transport;
pub mod viewer;
