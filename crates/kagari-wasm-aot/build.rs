//! Target-independent fingerprint of the unpublished execution contract.
//! The loader never builds or links a source compiler or script producer.
use blake3::Hasher;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn sources(dir: &Path, paths: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    for entry in fs::read_dir(dir).unwrap() {
        let file = entry.unwrap().path();
        if file.is_dir() {
            sources(&file, paths);
        } else if file.extension().is_some_and(|e| e == "rs") {
            paths.push(file);
        }
    }
}

fn main() {
    let mut paths = vec![
        PathBuf::from("../../Cargo.lock"),
        PathBuf::from("../kagari-core-image/core.map"),
        PathBuf::from("../kagari-wasm-aot/build.rs"),
    ];
    for name in [
        "base",
        "types",
        "exec",
        "bytecode",
        "runtime",
        "wasm-runtime",
        "wasm-aot",
    ] {
        let root = PathBuf::from(format!("../kagari-{name}"));
        paths.push(root.join("Cargo.toml"));
        sources(&root.join("src"), &mut paths);
    }
    paths.sort();
    let mut hash = Hasher::new_derive_key("kagari unpublished wasm build contract");
    for file in paths {
        println!("cargo:rerun-if-changed={}", file.display());
        let source = fs::read_to_string(&file).unwrap().replace("\r\n", "\n");
        let name = file.to_string_lossy().replace('\\', "/");
        for field in [name.as_bytes(), source.as_bytes()] {
            hash.update(&(field.len() as u64).to_le_bytes());
            hash.update(field);
        }
    }
    println!(
        "cargo:rustc-env=KAGARI_WASM_BUILD_CONTRACT={}",
        hash.finalize().to_hex()
    );
}
