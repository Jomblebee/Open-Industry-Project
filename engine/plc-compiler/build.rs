//! Names the compiler by its own source, so two modules built from the same compiler can tell
//! that one may run what the other compiled (source_build/codec.rs).
use std::{fs, path::Path};

fn files(dir: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, found);
        } else {
            found.push(path.to_str().unwrap().replace('\\', "/"));
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    let mut found = vec!["Cargo.toml".to_owned()];
    files(Path::new("src"), &mut found);
    found.sort();
    // FNV-1a over every path and text. A checkout may end its lines either way.
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut add = |bytes: &[u8]| {
        for &b in bytes.iter().filter(|&&b| b != b'\r').chain(&[0]) {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    };
    for path in &found {
        add(path.as_bytes());
        add(&fs::read(path).unwrap());
    }
    println!("cargo:rustc-env=OIP_PLC_COMPILER_SOURCE={hash:016x}");
}
