//! The format-1 target field selects this extension. There are no
//! Windows sizes, native addresses or stack claims in a memory32 row.
use super::{BundleError as Error, Input, encode_header, validate_identity, verify_identity};
use crate::{native::jit::project, verify::VerifiedCompactProgram};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    layout::TargetLayout,
    native_bundle::{BodyIdentity, UpdateMode, WasmBundleManifest, WasmDeployment},
};

const ROW: usize = 12;

fn check(manifest: &WasmBundleManifest, build: &str) -> Result<(), Error> {
    validate_identity(&manifest.identity, build, |b| *b)?;
    let d = &manifest.deployment;
    if manifest.identity.updates != UpdateMode::Static
        || manifest.identity.cancellation != EXECUTION_CANCELLATION
        || *d != WasmDeployment::new(d.image_digest, d.runtime_digest)
    {
        return Err(Error::Wasm);
    }
    Ok(())
}

pub fn encode(manifest: &WasmBundleManifest, build: &str) -> Result<Vec<u8>, Error> {
    check(manifest, build)?;
    let d = &manifest.deployment;
    let id = &manifest.identity;
    let mut bytes = encode_header(
        id,
        &d.target,
        &d.image_digest,
        ROW,
        32 + 16 + 8 + d.slot_contract.len(),
    )?;
    bytes.extend(d.runtime_digest);
    for value in [
        d.features,
        d.memory_min_pages,
        d.table_min_entries,
        d.context_bytes,
    ] {
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend((d.slot_contract.len() as u64).to_le_bytes());
    bytes.extend(d.slot_contract.as_bytes());
    bytes.extend((id.bodies.len() as u64).to_le_bytes());
    for row in &id.bodies {
        for value in [row.function, row.module, row.entry_pc] {
            bytes.extend(value.to_le_bytes());
        }
    }
    Ok(bytes)
}

pub fn decode(bytes: &[u8], build: &str) -> Result<WasmBundleManifest, Error> {
    let mut input = Input(bytes);
    let (mut identity, target, image_digest) = input.header()?;
    let deployment = WasmDeployment {
        target,
        image_digest,
        runtime_digest: input.take()?,
        features: input.word()?,
        memory_min_pages: input.word()?,
        table_min_entries: input.word()?,
        context_bytes: input.word()?,
        slot_contract: input.text()?,
    };
    let count = input.count(ROW)?;
    identity
        .bodies
        .try_reserve_exact(count)
        .map_err(|_| Error::Size)?;
    for _ in 0..count {
        identity.bodies.push(BodyIdentity {
            function: input.word()?,
            module: input.word()?,
            entry_pc: input.word()?,
        });
    }
    let manifest = WasmBundleManifest {
        identity,
        deployment,
    };
    check(&manifest, build)?;
    Ok(manifest)
}

/// Consume the independent seal. Foreign placement cannot subsequently
/// reach the host linker. Only listed rows need a synchronous projection.
pub fn verify_bodies(
    manifest: &WasmBundleManifest,
    mut product: VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    product
        .retarget(TargetLayout::WASM32, cancel)
        .map_err(|_| Error::Cancelled)?;
    for &row in &manifest.identity.bodies {
        cancel.check().map_err(|_| Error::Cancelled)?;
        let id = verify_identity(row, &product)?;
        project(&product, id, cancel).map_err(|source| Error::Projection {
            function: row.function,
            source,
        })?;
    }
    Ok(())
}
