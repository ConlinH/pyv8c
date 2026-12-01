use sha2::{Digest, Sha256};
use std::fs;

fn main() {
    println!("cargo:rerun-if-changed=src/dom");
    let mut paths: Vec<_> = fs::read_dir("src/dom")
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|s| s == "rs"))
        .collect();
    paths.sort();
    let mut digest = Sha256::new();
    for path in paths {
        digest.update(path.file_name().unwrap().to_str().unwrap().as_bytes());
        digest.update([0]);
        digest.update(Sha256::digest(fs::read(path).unwrap()));
    }
    println!("cargo:rustc-env=DOM_SOURCE_SHA256={:x}", digest.finalize());
}
