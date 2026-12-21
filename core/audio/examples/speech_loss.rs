//! Speech after the live microphone path, for scoring a recognizer.
//! speech_loss IN.f32 OUT.f32 LOSS_PERCENT BURST_PACKETS COPIES(0|1)
//! 48 kHz mono f32. LOSS 0 with COPIES 0 is what a resent stream delivers.
use audio::{BLOCK, Capture, FRAME, Format, Playout};
use std::{env, fs};

fn main() {
    let a: Vec<_> = env::args().collect();
    let pcm: Vec<f32> = fs::read(&a[1])
        .unwrap()
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    let (loss, burst): (f64, f64) = (a[3].parse::<f64>().unwrap() / 100., a[4].parse().unwrap());
    let copies = a[5] == "1";
    let mut seed = 7u64;
    let mut random = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as f64 / (1u64 << 31) as f64
    };
    let mut packets = vec![];
    let mut tx = Capture::new(Format::Voice).unwrap();
    tx.push(&pcm, |t, p| packets.push((t, p.to_vec()))).unwrap();
    // Two states: everything passes, or everything is lost for `burst` on average.
    let mut bad = false;
    let mut lost = || {
        let p = if bad { 1. / burst } else { loss / (1. - loss) / burst };
        if random() < p {
            bad = !bad
        }
        bad
    };
    let mut rx = Playout::new(Format::Voice).unwrap();
    let (mut out, mut block) = (vec![], [0.; BLOCK]);
    const MS: u64 = 1_000_000;
    for i in 0..(pcm.len() / BLOCK + 20) as u64 {
        let now = MS + i * 10 * MS;
        let n = (i / 2) as usize;
        if i % 2 == 0 && n < packets.len() {
            // As sound.rs sends it: a frame, then a copy of the one before.
            if !lost() {
                rx.receive(now, packets[n].0, &packets[n].1);
            }
            if copies && n > 0 && !lost() {
                rx.receive(now, packets[n - 1].0, &packets[n - 1].1);
            }
        }
        rx.render(now, &mut block);
        out.extend_from_slice(&block);
    }
    let bytes: usize = packets.iter().map(|p| p.1.len()).sum();
    let s = rx.stats;
    eprintln!(
        "{} s, {} bytes, decoded {} concealed {} empty {}",
        packets.len() * FRAME / 48000,
        bytes,
        s.decoded,
        s.concealed,
        s.underruns
    );
    fs::write(&a[2], out.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()).unwrap();
}
