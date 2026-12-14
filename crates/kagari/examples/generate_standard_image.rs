//! Regenerate bundled Compact provider pairs from their authored sources.
//! With only the source feature, regenerate the Core pair alone.
//! Pass --check to compare the generated members without writing.

use kagari::engine::bundled_image::generate_compact;
use kagari_base::cancellation::CancellationToken;
use std::{env, error::Error, fs, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    let (mut check, mut core_only) = (false, false);
    for arg in env::args_os().skip(1) {
        match arg.to_str() {
            Some("--check") if !check => check = true,
            Some("--core-only") if !core_only => core_only = true,
            _ => return Err("usage: generate_standard_image [--check] [--core-only]".into()),
        }
    }

    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let images = generate_compact(
        core_only || !cfg!(feature = "stdlib"),
        &CancellationToken::default(),
    )?;
    for image in images {
        let directory = match image.stem {
            "core" => crates.join("kagari-core-image"),
            "collections" | "math" | "json" | "random" | "debug" | "io" => {
                crates.join("kagari-stdlib/image")
            }
            stem => return Err(format!("unexpected bundled image {stem}").into()),
        };
        for (extension, expected) in [
            ("kbc", image.bytes.as_slice()),
            ("map", image.map.as_bytes()),
        ] {
            let path = directory.join(format!("{}.{extension}", image.stem));
            if check {
                let actual =
                    fs::read(&path).map_err(|error| format!("read {}: {error}", path.display()))?;
                if actual != expected {
                    return Err(format!("stale {}", path.display()).into());
                }
            } else {
                fs::write(&path, expected)
                    .map_err(|error| format!("write {}: {error}", path.display()))?;
            }
        }
    }
    Ok(())
}
