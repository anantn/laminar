use std::{fs, path::Path};

pub fn add(hash: &mut u64, path: &Path) {
    if path.is_dir() {
        let mut all: Vec<_> = fs::read_dir(path).unwrap().map(|f| f.unwrap().path()).collect();
        all.sort();
        for child in all {
            add(hash, &child);
        }
        return;
    }
    let name = path.file_name().unwrap().to_str().unwrap().bytes();
    // A checkout on Windows may have other line ends.
    for byte in name.chain(fs::read(path).unwrap().into_iter().filter(|&b| b != b'\r')) {
        *hash = (*hash ^ byte as u64).wrapping_mul(0x100_0000_01b3);
    }
}
