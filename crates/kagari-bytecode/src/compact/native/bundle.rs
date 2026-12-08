//! Compact interpretation of the address-free native bundle wire record.
//!
//! The record is shared with legacy deployment, but the coordinates are not:
//! the function slot is global to the product and the points are word PCs.
use super::{MetadataError, validate};
use crate::{compact::verify::VerifiedCompactProgram, program::ModuleRef};
use bincode::{DefaultOptions, Error as CodecError, Options};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{
        native::{BackendId, BackendTarget, ExecutableEntryPoint, ExecutableTrap},
        native_call::JIT_POLL_EXECUTION_SYMBOL,
        version::{KAGARI_RUNTIME_ABI_VERSION, KAGARI_RUNTIME_HELPER_ABI_VERSION},
    },
    decode_limits::{MAX_FUNCTIONS, MAX_INSTRUCTIONS, MAX_MODULES},
    ids::FunctionRef,
    native::{
        ExecutableFunctionArtifact, ExecutableSafepoint, ExecutableSafepointKind,
        ExecutableStackMap,
    },
    native_bundle::{MAX_MANIFEST_BYTES, NativeBundleManifest, TARGET},
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BundleError {
    #[error("native manifest exceeds its byte limit")]
    Size,
    #[error("invalid native manifest encoding: {0}")]
    Encoding(#[from] CodecError),
    #[error("incompatible native format/build contract")]
    Build,
    #[error("incompatible native ABI")]
    Abi,
    #[error("unsupported native backend/target/CPU contract")]
    Target,
    #[error("invalid native manifest entry, backend options or word-PC bounds")]
    Bounds,
    #[error("native entry does not name the selected verified Compact export and owner")]
    Entry,
    #[error(transparent)]
    Metadata(#[from] MetadataError),
}

/// The single symbol in a Compact scalar AOT image, named by its global body slot.
pub fn symbol(function: FunctionRef) -> String {
    format!("kagari_compact_{}", function.index())
}

/// Decode the bounded manifest using Compact coordinate rules, not legacy MIR
/// origin-index rules. This does not establish bytecode or image correspondence.
pub fn decode_manifest(
    bytes: &[u8],
    build_contract: &str,
) -> Result<NativeBundleManifest, BundleError> {
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(BundleError::Size);
    }
    let manifest = codec().deserialize(bytes)?;
    validate_manifest(&manifest, build_contract)?;
    Ok(manifest)
}

/// Encode a manifest for the Compact route, rejecting invalid contracts and
/// coordinate bounds. The producer must independently check the selected body.
pub fn encode_manifest(
    manifest: &NativeBundleManifest,
    build_contract: &str,
) -> Result<Vec<u8>, BundleError> {
    validate_manifest(manifest, build_contract)?;
    Ok(codec().serialize(manifest)?)
}

fn codec() -> impl Options {
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
        .reject_trailing_bytes()
        .with_limit(MAX_MANIFEST_BYTES)
}

/// Check the Compact wire contract before linking; the loader must still
/// validate the digests and admit the descriptor against the sealed body.
pub fn validate_manifest(
    manifest: &NativeBundleManifest,
    build_contract: &str,
) -> Result<(), BundleError> {
    if manifest.magic != *b"KGAO"
        || manifest.format != 1
        || manifest.build_contract.len() != 64
        || manifest.build_contract != build_contract
    {
        return Err(BundleError::Build);
    }
    if manifest.runtime_abi != KAGARI_RUNTIME_ABI_VERSION
        || manifest.helper_abi != KAGARI_RUNTIME_HELPER_ABI_VERSION
    {
        return Err(BundleError::Abi);
    }
    if manifest.backend != "cranelift"
        || manifest.target != TARGET
        || manifest.pointer_width != 64
        || manifest.cpu_features != ["sse2"]
    {
        return Err(BundleError::Target);
    }
    if manifest.module as usize >= MAX_MODULES
        || manifest.function as usize >= MAX_FUNCTIONS
        || manifest
            .export
            .as_ref()
            .is_some_and(|path| path.is_empty() || path.len() > 4096)
        || manifest.symbol != symbol(FunctionRef::new(manifest.function as usize))
        || manifest.backend_options.is_empty()
        || manifest.backend_options.len() > 64
        || manifest
            .backend_options
            .iter()
            .enumerate()
            .any(|(index, (key, value))| {
                key.is_empty()
                    || key.len() > 256
                    || value.len() > 16384
                    || manifest.backend_options[..index]
                        .iter()
                        .any(|(other, _)| key == other)
            })
        || manifest.safepoints.is_empty()
        || !ordered_word_pcs(&manifest.safepoints)
        || !ordered_word_pcs(&manifest.overflow_points)
        || manifest.overflow_points.len() > manifest.safepoints.len()
    {
        return Err(BundleError::Bounds);
    }
    Ok(())
}

fn ordered_word_pcs(points: &[u32]) -> bool {
    points.len() <= MAX_INSTRUCTIONS
        && points
            .last()
            .is_none_or(|pc| (*pc as usize) < MAX_INSTRUCTIONS)
        && points.windows(2).all(|pair| pair[0] < pair[1])
}

/// Check the decoded manifest's entry and descriptor against the exact seal.
/// Returns a symbolic descriptor only; neither hashes nor export/point checks
/// authenticate machine code. The bundle loader must check both content digests.
pub fn verify_entry(
    manifest: &NativeBundleManifest,
    program: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<ExecutableFunctionArtifact, BundleError> {
    cancel.check().map_err(|_| MetadataError::Cancelled)?;
    let function = FunctionRef::new(manifest.function as usize);
    let owner = ModuleRef::new(manifest.module as usize);
    let draft = program.program();
    let root = &draft.modules[draft.root.index()].identity;
    let declaration = match manifest.export.as_deref() {
        Some(path) => draft.exports.function(root, path),
        None => draft.exports.entry.clone(),
    }
    .ok_or(BundleError::Entry)?;
    let body = program.function(function).ok_or(BundleError::Entry)?;
    if program.owner_module(function) != Some(owner)
        || !body.identity.arguments.is_empty()
        || body.identity.generated.is_some()
        || body.identity.named_declaration() != Some(&declaration)
    {
        return Err(BundleError::Entry);
    }
    let artifact = descriptor(manifest, function);
    validate(program, function, &artifact, cancel)?;
    Ok(artifact)
}

fn descriptor(
    manifest: &NativeBundleManifest,
    function: FunctionRef,
) -> ExecutableFunctionArtifact {
    let mut target = BackendTarget::new(&manifest.target, manifest.pointer_width);
    target.features.clone_from(&manifest.cpu_features);
    let mut artifact =
        ExecutableFunctionArtifact::new(BackendId::new(&manifest.backend), target, function);
    artifact.code.entry = ExecutableEntryPoint::Symbol(manifest.symbol.clone());
    artifact.safepoints = manifest
        .safepoints
        .iter()
        .map(|&pc| ExecutableSafepoint {
            instruction_offset: pc as usize,
            kind: ExecutableSafepointKind::RuntimeHelperCall {
                helper: JIT_POLL_EXECUTION_SYMBOL.into(),
            },
            stack_map: ExecutableStackMap::empty(),
        })
        .collect();
    artifact.code.traps = manifest
        .overflow_points
        .iter()
        .map(|&pc| ExecutableTrap {
            instruction_offset: pc as usize,
            reason: "integer overflow".into(),
        })
        .collect();
    artifact
}
