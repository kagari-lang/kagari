//! Source-free installation of the optional standard providers.
use crate::{io::OutputBindings, source};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::{CompactArtifact, CompactArtifactError, provider};
use kagari_core_image::{self as core_image, EmbeddedImage, PAIR as CORE_PAIR};
use kagari_exec::declarations::executable::ExecutableModule;
use kagari_runtime::{
    error::RuntimeError,
    native::bundled::{
        CompactProviders, NativeResult,
        installation::compact::{self, StandardImage},
    },
};
use std::sync::LazyLock;

/// Trusted embedded Std image and its binding selector map.
#[doc(hidden)]
pub const PAIR: (&[u8], &str) = (
    include_bytes!("../image/standard.kbc"),
    include_str!("../image/standard.map"),
);

/// The official Std image, independently verified once per process.
/// Caller cancellation is checked on each access, not retained by the image.
#[doc(hidden)]
pub fn verified(cancel: &CancellationToken) -> NativeResult<&'static CompactArtifact> {
    static IMAGE: EmbeddedImage = EmbeddedImage::new(PAIR.0);
    checked_image(cancel, || IMAGE.verified(cancel))
}

/// Callback-free Std contracts for source compilation. Linking separately checks
/// these contracts against the callbacks installed by the host.
pub fn evidence(cancel: &CancellationToken) -> NativeResult<&'static [ExecutableModule]> {
    static EVIDENCE: LazyLock<NativeResult<Vec<ExecutableModule>>> = LazyLock::new(|| {
        let cancel = CancellationToken::default();
        let artifact = verified(&cancel)?;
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
    check_cancel(cancel)?;
    let evidence = EVIDENCE.as_deref();
    check_cancel(cancel)?;
    evidence.map_err(Clone::clone)
}

/// Byte ceilings for one Std installation. `None` leaves that direction uncapped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JsonLimits {
    pub max_input_bytes: Option<u64>,
    pub max_output_bytes: Option<u64>,
}

/// Host-selected options shared by all programs linked with this Std installation.
#[derive(Default)]
pub struct InstallationOptions {
    /// `None` leaves `std::io` uninstalled.
    pub output: Option<OutputBindings>,
    /// Independent from the Actor's managed heap and stack quotas.
    pub json: JsonLimits,
}

/// Seal the optional standard providers alongside Runtime's built-in Core and Alloc.
pub fn installation(
    options: InstallationOptions,
    cancel: &CancellationToken,
) -> NativeResult<CompactProviders> {
    let core = checked_image(cancel, || core_image::verified(cancel))?;
    let standard = verified(cancel)?;
    install((core, CORE_PAIR.1), (standard, PAIR.1), options, cancel)
}

/// Install independently supplied provider pairs for image generation tests.
#[doc(hidden)]
pub fn compact_installation(
    (core_bytes, core_map): (&[u8], &str),
    (bytes, map): (&[u8], &str),
    output: Option<OutputBindings>,
    cancel: &CancellationToken,
) -> NativeResult<CompactProviders> {
    let core = checked_image(cancel, || CompactArtifact::from_bytes(core_bytes, cancel))?;
    let standard = checked_image(cancel, || CompactArtifact::from_bytes(bytes, cancel))?;
    install(
        (&core, core_map),
        (&standard, map),
        InstallationOptions {
            output,
            ..InstallationOptions::default()
        },
        cancel,
    )
}

fn install(
    core: (&CompactArtifact, &str),
    pair: (&CompactArtifact, &str),
    options: InstallationOptions,
    cancel: &CancellationToken,
) -> NativeResult<CompactProviders> {
    let omit_output = options.output.is_none();
    let inventory = source::inventory(options);
    compact::install(
        core,
        Some(StandardImage {
            pair,
            modules: inventory,
            omit_output,
        }),
        cancel,
    )
}

fn checked_image<T>(
    cancel: &CancellationToken,
    load: impl FnOnce() -> Result<T, CompactArtifactError>,
) -> NativeResult<T> {
    check_cancel(cancel)?;
    let image = load();
    check_cancel(cancel)?;
    image
        .map_err(|error| RuntimeError::module_validation(format!("bundled Compact image: {error}")))
}

fn check_cancel(cancel: &CancellationToken) -> NativeResult<()> {
    cancel.check().map_err(|_| RuntimeError::cancelled())
}

#[cfg(test)]
mod tests {
    use super::{
        CORE_PAIR, PAIR, StandardImage, compact, compact_installation, core_image, installation,
        source, verified,
    };
    use crate::identity::trait_id;
    use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
    use kagari_runtime::{error::RuntimeErrorKind, native::bundled::Target};
    use kagari_types::{language::operation::NativeCallableRequirement, ty::NominalTy};

    #[test]
    fn portable_image_rejects_stale_adapter_callable_requirements() {
        let cancel = Default::default();
        let mut inventory = source::inventory(Default::default());
        let gcd = inventory
            .iter_mut()
            .flat_map(|(_, module)| &mut module.bindings)
            .find(|binding| matches!(&binding.target, Target::Function(name) if name == "gcd"))
            .expect("std::math::gcd");
        // The closed adapter claims a real callback absent from the checked declaration.
        gcd.requirements = Some(Box::new(|signature, _| {
            let hash = trait_id("Hash");
            Ok(vec![NativeCallableRequirement {
                receiver: signature.params[0].ty.clone(),
                member: hash.child(DefinitionKind::Method, "hash", 0).unwrap(),
                interface: NominalTy {
                    declaration: hash,
                    arguments: vec![],
                    associated_types: Default::default(),
                },
                arguments: vec![],
            }])
        }));
        let standard = StandardImage {
            pair: (verified(&cancel).unwrap(), PAIR.1),
            modules: inventory,
            omit_output: true,
        };
        let core = core_image::verified(&cancel).unwrap();
        let Err(error) = compact::install((core, CORE_PAIR.1), Some(standard), &cancel) else {
            panic!("accepted stale callable requirements");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(
            error.to_string().contains("callable requirements mismatch"),
            "{error}"
        );
    }

    #[test]
    fn warm_installation_still_checks_cancellation_maps_and_supplied_bytes() {
        let cancel = CancellationToken::default();
        installation(Default::default(), &cancel).unwrap();

        let cancelled = CancellationToken::default();
        cancelled.cancel();
        let error = installation(Default::default(), &cancelled)
            .err()
            .expect("cancelled install");
        assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);

        let core = core_image::verified(&cancel).unwrap();
        let error = compact::install((core, PAIR.1), None, &cancel)
            .err()
            .expect("embedded Core with Std map");
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(error.to_string().contains("different image"), "{error}");

        let mut tampered = PAIR.0.to_vec();
        tampered[0] ^= 1;
        let error = compact_installation(CORE_PAIR, (&tampered, PAIR.1), None, &cancel)
            .err()
            .expect("tampered supplied Std image");
        assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    }
}
