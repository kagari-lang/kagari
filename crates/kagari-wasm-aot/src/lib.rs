//! Static Wasmtime admission. A trusted manifest pin must arrive outside
//! the deployment. Core Wasm validation cannot prove script semantics.
pub mod host;
mod validate;

use blake3::hash;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, native::bundle::wasm};
use kagari_exec::native_bundle::{
    BYTECODE_FILE, BodyIdentity, BundleIdentity, CHILD_FILE, MANIFEST_FILE, RUNTIME_FILE,
    UpdateMode, WasmBundleManifest, WasmDeployment,
};
use std::{fs, path::Path};
use wasmtime::{Config, Engine, Module, OptLevel, Result, ensure};

pub const BUILD_CONTRACT: &str = env!("KAGARI_WASM_BUILD_CONTRACT");

pub struct Bundle {
    pub bytecode: Vec<u8>,
    pub runtime: Vec<u8>,
    pub child: Vec<u8>,
    pub manifest: Vec<u8>,
}

fn engine() -> Result<Engine> {
    Engine::new(Config::new().cranelift_opt_level(OptLevel::None))
}

impl Bundle {
    pub fn read(directory: &Path) -> Result<Self> {
        Ok(Self {
            bytecode: fs::read(directory.join(BYTECODE_FILE))?,
            runtime: fs::read(directory.join(RUNTIME_FILE))?,
            child: fs::read(directory.join(CHILD_FILE))?,
            manifest: fs::read(directory.join(MANIFEST_FILE))?,
        })
    }

    /// Seal only final, validated outputs. The producer must establish
    /// correspondence of the supplied code with each selected body.
    pub fn seal(
        bytecode: Vec<u8>,
        runtime: Vec<u8>,
        child: Vec<u8>,
        bodies: Vec<BodyIdentity>,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let engine = engine()?;
        validate::child(&engine, &child, &bodies)?;
        validate::guest(&engine, &runtime)?;
        let metadata = WasmBundleManifest {
            identity: BundleIdentity::new(
                BUILD_CONTRACT,
                UpdateMode::Static,
                *hash(&bytecode).as_bytes(),
                bodies,
            ),
            deployment: WasmDeployment::new(*hash(&child).as_bytes(), *hash(&runtime).as_bytes()),
        };
        let manifest = wasm::encode(&metadata, BUILD_CONTRACT)?;
        let product = CompactArtifact::from_bytes(&bytecode, cancel)?
            .into_parts()
            .0;
        wasm::verify_bodies(&metadata, product, cancel)?;
        Ok(Self {
            bytecode,
            runtime,
            child,
            manifest,
        })
    }

    fn verify(
        &self,
        trusted: [u8; 32],
        cancel: &CancellationToken,
    ) -> Result<(WasmBundleManifest, Module, Module)> {
        ensure!(
            hash(&self.manifest).as_bytes() == &trusted,
            "untrusted manifest"
        );
        let m = wasm::decode(&self.manifest, BUILD_CONTRACT)?;
        ensure!(
            hash(&self.bytecode).as_bytes() == &m.identity.bytecode_digest,
            "bytecode digest mismatch"
        );
        ensure!(
            hash(&self.child).as_bytes() == &m.deployment.image_digest,
            "child digest mismatch"
        );
        ensure!(
            hash(&self.runtime).as_bytes() == &m.deployment.runtime_digest,
            "Runtime digest mismatch"
        );
        let product = CompactArtifact::from_bytes(&self.bytecode, cancel)?
            .into_parts()
            .0;
        wasm::verify_bodies(&m, product, cancel)?;
        let engine = engine()?;
        let child = validate::child(&engine, &self.child, &m.identity.bodies)?;
        let guest = validate::guest(&engine, &self.runtime)?;
        ensure!(cancel.check().is_ok(), "admission cancelled");
        Ok((m, child, guest))
    }
}
