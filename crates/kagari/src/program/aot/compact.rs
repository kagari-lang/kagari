use super::{AotBuild, Points};
use crate::aot::{AotError, BUILD_CONTRACT, check_cancel};
use blake3::hash;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{artifact::CompactArtifact, native::bundle};
use kagari_codegen::{BackendConfiguration, object::NativeObjectProduct};
use kagari_exec::{abi::native::ExecutableEntryPoint, native_bundle::NativeBundleManifest};

impl AotBuild {
    /// Prepare a source-free Compact bundle from a sealed artifact and a relocatable
    /// object for its normal entry. Checks the symbolic descriptor against that
    /// exact body before invoking any linker.
    /// These checks establish correspondence of metadata, not correctness of the
    /// native bytes; deployment still requires a trusted producer and linker.
    pub fn from_compact_object(
        artifact: CompactArtifact,
        configuration: BackendConfiguration,
        product: NativeObjectProduct,
        cancel: &CancellationToken,
    ) -> Result<Self, AotError> {
        check_cancel(cancel)?;
        let descriptor = &product.artifact;
        let code = &descriptor.code;
        if product.bytes.is_empty()
            || code.target != configuration.target
            || code.backend != configuration.backend
        {
            return Err(AotError(
                "object product differs from requested Compact backend configuration".into(),
            ));
        }
        let ExecutableEntryPoint::Symbol(symbol) = &code.entry else {
            return Err(AotError("Compact object entry must be symbolic".into()));
        };
        let program = artifact.program();
        let owner = program.owner_module(descriptor.function).ok_or_else(|| {
            AotError("Compact object has no owning module in this artifact".into())
        })?;
        let mut manifest = NativeBundleManifest {
            magic: *b"KGAO",
            format: 1,
            build_contract: BUILD_CONTRACT.into(),
            runtime_abi: code.runtime_abi_version.clone(),
            helper_abi: code.runtime_helper_abi_version.clone(),
            backend: configuration.backend.to_string(),
            target: configuration.target.triple,
            pointer_width: configuration.target.pointer_width,
            cpu_features: configuration.target.features,
            backend_options: configuration.options,
            bytecode_digest: [0; 32],
            image_digest: [0; 32],
            export: None,
            module: owner.index() as u32,
            function: descriptor.function.index() as u32,
            symbol: symbol.clone(),
            safepoints: word_pcs(
                descriptor
                    .safepoints
                    .iter()
                    .map(|point| point.instruction_offset),
            )?,
            overflow_points: word_pcs(code.traps.iter().map(|point| point.instruction_offset))?,
        };
        bundle::validate_manifest(&manifest, BUILD_CONTRACT)
            .map_err(|error| AotError(error.to_string()))?;
        let admitted = bundle::verify_entry(&manifest, program, cancel)
            .map_err(|error| AotError(error.to_string()))?;
        if &admitted != descriptor {
            return Err(AotError(
                "Compact object descriptor differs from its verified bundle metadata".into(),
            ));
        }
        let bytecode = artifact
            .without_source_package()
            .to_bytes(cancel)
            .map_err(|error| AotError(error.to_string()))?;
        manifest.bytecode_digest = *hash(&bytecode).as_bytes();
        check_cancel(cancel)?;
        Ok(Self {
            object: product.bytes,
            bytecode,
            manifest,
            points: Points::CompactWords,
        })
    }
}

fn word_pcs(points: impl Iterator<Item = usize>) -> Result<Vec<u32>, AotError> {
    points
        .map(|pc| {
            u32::try_from(pc)
                .map_err(|_| AotError("Compact object word PC exceeds manifest range".into()))
        })
        .collect()
}
