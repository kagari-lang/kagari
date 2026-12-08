//! Source-free installation of the optional standard providers.
use crate::{io::OutputBindings, namespaces, source};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::artifact::{CompactArtifact, provider};
use kagari_core_image::PAIR as CORE_PAIR;
use kagari_exec::declarations::executable::ExecutableModule;
#[cfg(test)]
use kagari_runtime::native::{
    bundled::installation::OptionalImage, installation::NativeInstallation,
};
use kagari_runtime::{
    error::{
        RuntimeError,
        reason::{CancellationReason, ErrorReason},
    },
    native::{
        binding::NativeResult,
        bundled::{
            CompactProviders,
            installation::compact::{self, StandardImage},
        },
    },
};
use std::sync::LazyLock;

const IMAGE: &[u8] = include_bytes!("../image/standard.kbc");
const BINDING_MAP: &str = include_str!("../image/standard.map");

/// Trusted embedded Std image and its binding selector map.
#[doc(hidden)]
pub const PAIR: (&[u8], &str) = (IMAGE, BINDING_MAP);

/// Callback-free Std contracts for source compilation. Linking separately checks
/// these contracts against the callbacks installed by the host.
pub fn evidence(cancel: &CancellationToken) -> NativeResult<&'static [ExecutableModule]> {
    static EVIDENCE: LazyLock<NativeResult<Vec<ExecutableModule>>> = LazyLock::new(|| {
        let cancel = CancellationToken::default();
        let artifact = CompactArtifact::from_bytes(IMAGE, &cancel)
            .map_err(|error| RuntimeError::module_validation(error.to_string()))?;
        if artifact.source_package().is_some() {
            return Err(RuntimeError::module_validation(
                "bundled Std image must not carry source text",
            ));
        }
        let verified = artifact.program();
        let owners = verified
            .program()
            .modules
            .iter()
            .map(|module| &module.identity)
            .filter(|owner| owner.package().as_str() == "kagari-std");
        provider::project(verified, owners, &cancel)
            .map_err(|error| RuntimeError::module_validation(error.to_string()))
    });
    let check_cancel = || {
        cancel.check().map_err(|_| {
            RuntimeError::new(ErrorReason::Cancelled(
                CancellationReason::DeclarationCorrespondenceCancelled,
            ))
        })
    };
    check_cancel()?;
    let evidence = EVIDENCE.as_ref().map_err(Clone::clone)?;
    check_cancel()?;
    Ok(evidence)
}

/// Seal the optional standard providers alongside runtime's built-in core and alloc.
/// `None` leaves `std::io` uninstalled; supplied sink callbacks belong to this installation.
pub fn installation(
    output: Option<OutputBindings>,
    cancel: &CancellationToken,
) -> NativeResult<CompactProviders> {
    compact_installation(CORE_PAIR, PAIR, output, cancel)
}

#[cfg(test)]
pub(crate) fn legacy_installation(
    output: Option<OutputBindings>,
    cancel: &CancellationToken,
) -> NativeResult<NativeInstallation> {
    let mut image = OptionalImage::load(IMAGE, BINDING_MAP, cancel)?;
    let owner = namespaces::module("std", "io").expect("bundled I/O owner");
    if output.is_none() {
        image.omit(&owner);
    }
    let adapters = source::bindings().chain(output.map(|entries| (owner, Vec::from(entries))));
    image.install(adapters, cancel)
}

/// Install independently supplied provider pairs for image generation tests.
#[doc(hidden)]
pub fn compact_installation(
    core: (&[u8], &str),
    standard: (&[u8], &str),
    output: Option<OutputBindings>,
    cancel: &CancellationToken,
) -> NativeResult<CompactProviders> {
    let omit_output = output.is_none();
    let adapters = source::bindings().chain(output.map(|entries| {
        (
            namespaces::module("std", "io").expect("bundled I/O owner"),
            Vec::from(entries),
        )
    }));
    compact::install(
        core,
        Some(StandardImage {
            pair: standard,
            adapters: adapters.collect(),
            omit_output,
        }),
        cancel,
    )
}

#[cfg(test)]
mod tests {
    use super::{CORE_PAIR, PAIR, StandardImage, compact, source};
    use kagari_runtime::error::RuntimeErrorKind;

    #[test]
    fn portable_image_rejects_stale_adapter_callable_requirements() {
        let cancel = Default::default();
        let mut adapters: Vec<_> = source::bindings().collect();
        let comparison = adapters
            .iter_mut()
            .flat_map(|(_, bindings)| bindings)
            .find(|binding| binding.requirements.is_some())
            .expect("collection comparison");
        comparison.requirements = None;
        let standard = StandardImage {
            pair: PAIR,
            adapters,
            omit_output: true,
        };
        let Err(error) = compact::install(CORE_PAIR, Some(standard), &cancel) else {
            panic!("accepted stale callable requirements");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(
            error.to_string().contains("callable requirements mismatch"),
            "{error}"
        );
    }
}
