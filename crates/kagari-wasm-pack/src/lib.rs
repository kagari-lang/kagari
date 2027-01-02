//! Offline producer. Project against memory32 even on a native64 build host.
use blake3::hash;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, native::jit::project_for_target};
use kagari_codegen_wasm::emit_banked;
use kagari_exec::{
    ids::FunctionRef,
    layout::TargetLayout,
    native_bundle::{BYTECODE_FILE, BodyIdentity, CHILD_FILE, MANIFEST_FILE, RUNTIME_FILE},
};
use kagari_wasm_aot::Bundle;
use std::{error::Error, fs, path::Path, process::Command};
use tempfile::tempdir_in;

pub fn publish(
    bytecode: Vec<u8>,
    runtime: Vec<u8>,
    directory: &Path,
    optimizer: Option<&Path>,
    omit: Option<usize>,
    cancel: &CancellationToken,
) -> Result<String, Box<dyn Error>> {
    if directory.exists() {
        return Err("output already exists".into());
    }
    let artifact = CompactArtifact::from_bytes(&bytecode, cancel)?;
    let program = artifact.program();
    let mut coordinates = Vec::new();
    for i in 0..program.body_count() {
        let id = FunctionRef::new(i);
        coordinates.push(BodyIdentity {
            function: u32::try_from(i)?,
            module: u32::try_from(program.owner_module(id).ok_or("missing owner")?.index())?,
            entry_pc: u32::try_from(program.closure_entry(id).map_or(0, |e| e.entry_pc()))?,
        });
    }
    let mut bodies = project_for_target(artifact.into_parts().0, TargetLayout::WASM32, cancel)?;
    if let Some(index) = omit {
        *bodies.get_mut(index).ok_or("unknown omitted wire")? = None;
    }
    let image = emit_banked(&bodies, cancel).map_err(|e| format!("{e:?}"))?;
    let rows = coordinates
        .into_iter()
        .zip(image.entries)
        .filter_map(|(row, name)| name.map(|_| row))
        .collect();
    let parent = directory
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = tempdir_in(parent)?;
    let child = if let Some(tool) = optimizer {
        let input = staging.path().join("input.wasm");
        let output = staging.path().join(CHILD_FILE);
        fs::write(&input, image.bytes)?;
        // Local simplifications retain the required fixed imports.
        let status = Command::new(tool)
            .arg(&input)
            .args([
                "--enable-multivalue",
                "--enable-sign-ext",
                "--enable-nontrapping-float-to-int",
                "--enable-bulk-memory",
                "--enable-reference-types",
                "--optimize-instructions",
                "--vacuum",
                "-o",
            ])
            .arg(&output)
            .status()?;
        if !status.success() {
            return Err("wasm-opt failed".into());
        }
        fs::remove_file(input)?;
        fs::read(output)?
    } else {
        image.bytes
    };
    let bundle = Bundle::seal(bytecode, runtime, child, rows, cancel).map_err(|e| e.to_string())?;
    let pin = hash(&bundle.manifest).to_hex().to_string();
    for (name, bytes) in [
        (MANIFEST_FILE, bundle.manifest),
        (BYTECODE_FILE, bundle.bytecode),
        (CHILD_FILE, bundle.child),
        (RUNTIME_FILE, bundle.runtime),
    ] {
        fs::write(staging.path().join(name), bytes)?;
    }
    cancel.check().map_err(|_| "publication cancelled")?;
    fs::rename(staging.path(), directory)?;
    Ok(pin)
}
