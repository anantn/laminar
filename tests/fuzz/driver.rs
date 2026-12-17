use std::{
    env, fs,
    panic::{AssertUnwindSafe, catch_unwind},
    time::{Duration, Instant},
};

pub fn run(seeds: &[&[u8]], mut exercise: impl FnMut(&[u8])) {
    if let Ok(path) = env::var("FUZZ_FILE") {
        exercise(&fs::read(path).unwrap());
        return;
    }
    let mut state = 0x7c1d_45bb_c208_60e9u64;
    let mut pick = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize % n
    };
    let start = Instant::now();
    let duration = env::var("FUZZ_SECONDS").unwrap_or("600".into());
    let seconds = duration.parse().unwrap();
    let mut count = 0u64;
    let mut data = vec![];
    let thread = std::thread::current();
    let name = thread.name().unwrap();
    while start.elapsed() < Duration::from_secs(seconds) {
        data.clear();
        if pick(5) == 0 {
            let n = pick(if pick_limit(count) { 2049 } else { 97 });
            data.extend((0..n).map(|_| pick(256) as u8));
        } else {
            data.extend_from_slice(seeds[pick(seeds.len())]);
            for _ in 0..pick(6) {
                let i = pick(data.len() + 1);
                let b = pick(256) as u8;
                match pick(10) {
                    0 => data.truncate(i),
                    1 => data.insert(i, b),
                    2 if i < data.len() => {
                        data.remove(i);
                    }
                    3 => data[i..]
                        .iter_mut()
                        .take(1 + pick(8))
                        .for_each(|v| *v = if b & 1 == 0 { 0 } else { 255 }),
                    4..=6 if i < data.len() => data[i] ^= 1 << pick(8),
                    _ if i < data.len() => data[i] = b,
                    _ => data.push(b),
                }
            }
        }
        if let Err(e) = catch_unwind(AssertUnwindSafe(|| exercise(&data))) {
            fs::write(format!("{}.bin", name.replace("::", "-")), &data).unwrap();
            std::panic::resume_unwind(e);
        }
        count += 1;
    }
    eprintln!("{name} {count} inputs in {:?}", start.elapsed());
}

fn pick_limit(count: u64) -> bool {
    count.is_multiple_of(8)
}
