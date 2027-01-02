//! Track example discovery and build contracts for persisted code.
#[cfg(any(feature = "aot-load", feature = "source"))]
use blake3::Hasher;
#[cfg(any(feature = "aot-load", feature = "source"))]
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[cfg(any(feature = "aot-load", feature = "source"))]
fn collect(path: &Path, paths: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", path.display());
    for entry in fs::read_dir(path).expect("contract source directory") {
        let path = entry.expect("source entry").path();
        if path.is_dir() {
            collect(&path, paths);
        } else if path
            .extension()
            .is_some_and(|ext| ext == "rs" || ext == "s")
        {
            paths.push(path);
        }
    }
}

fn main() {
    #[cfg(feature = "source")]
    {
        let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest"));
        for relative in ["../../examples/syntax", "tests/fixtures/language"] {
            let directory = manifest.join(relative);
            if directory.is_dir() {
                // Explicit rerun rules replace the package scan; rustc tracks Rust sources.
                println!("cargo:rerun-if-changed=build.rs");
                println!("cargo:rerun-if-changed={}", directory.display());
            }
        }
    }
    // The host executable can be unrelated to the dynamically linked SDK.
    // Bind the compiler implementation at build time, independently of AOT.
    #[cfg(feature = "source")]
    fingerprint(
        "KAGARI_SOURCE_BUILD_CONTRACT",
        &[
            "kagari-source",
            "kagari-package",
            "kagari-syntax",
            "kagari-hir",
            "kagari-sema",
        ],
    );
    #[cfg(feature = "aot-load")]
    fingerprint(
        "KAGARI_NATIVE_BUILD_CONTRACT",
        &[
            "kagari-runtime",
            "kagari-codegen",
            "kagari-codegen-cranelift",
            "kagari-codegen-llvm",
        ],
    );
}

#[cfg(any(feature = "aot-load", feature = "source"))]
fn fingerprint(contract: &str, additional: &[&str]) {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest"));
    // Cargo normalizes the published manifest, including exact internal versions.
    // Registry consumers need neither a workspace nor the producer-only backends.
    let packaged = manifest.join("Cargo.toml.orig").is_file();
    let (root, mut paths) = if packaged {
        let mut paths = vec![manifest.join("Cargo.toml"), manifest.join("build.rs")];
        collect(&manifest.join("src"), &mut paths);
        (manifest.as_path(), paths)
    } else {
        let root = manifest
            .parent()
            .expect("crates")
            .parent()
            .expect("workspace");
        let mut paths = vec![
            root.join("Cargo.toml"),
            root.join("Cargo.lock"),
            root.join("crates/kagari-core-image/core.map"),
            manifest.join("build.rs"),
        ];
        for name in [
            "kagari-base",
            "kagari-exec",
            "kagari-types",
            "kagari-bytecode",
            "kagari-mir",
            "kagari-compiler",
            "kagari",
        ]
        .into_iter()
        .chain(additional.iter().copied())
        {
            let dir = root.join("crates").join(name);
            paths.push(dir.join("Cargo.toml"));
            collect(&dir.join("src"), &mut paths);
        }
        (root, paths)
    };
    paths.sort();
    let mut hash = if contract == "KAGARI_NATIVE_BUILD_CONTRACT" {
        Hasher::new_derive_key("kagari unpublished native build contract")
    } else {
        let mut hash = Hasher::new_derive_key(contract);
        hash.update(env::var("TARGET").expect("target triple").as_bytes());
        hash
    };
    if packaged {
        hash.update(b"kagari registry package\0");
        hash.update(env!("CARGO_PKG_VERSION").as_bytes());
    }
    for path in paths {
        println!("cargo:rerun-if-changed={}", path.display());
        let name = path
            .strip_prefix(root)
            .expect("workspace path")
            .to_string_lossy()
            .replace('\\', "/");
        let source = fs::read_to_string(&path)
            .expect("contract source")
            .replace("\r\n", "\n");
        for field in [name.as_bytes(), source.as_bytes()] {
            hash.update(&(field.len() as u64).to_le_bytes());
            hash.update(field);
        }
    }
    println!("cargo:rustc-env={contract}={}", hash.finalize().to_hex());
}
