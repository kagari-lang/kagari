//! Source-free installation of the optional standard providers.
#[cfg(feature = "log")]
use crate::log::Sink;
use crate::{
    io::OutputBindings,
    selection::{Selection, StdModule},
    source,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::{CompactArtifact, CompactArtifactError};
use kagari_core_image::{self as core_image, PAIR as CORE_PAIR};
use kagari_exec::declarations::executable::{ExecutableModule, bundled};
use kagari_runtime::{
    error::RuntimeError,
    native::bundled::{
        CompactProviders, NativeResult,
        installation::compact::{self, StandardImage},
    },
};
#[cfg(feature = "log")]
use std::sync::Arc;
use std::sync::LazyLock;

/// Embedded provider product and its exact selector map.
#[doc(hidden)]
pub fn pair(group: StdModule) -> (&'static [u8], &'static str) {
    let (_, bytes, map) = group.embedded();
    (bytes, map)
}

/// Each selected installation shares verified immutable bytes, never callbacks.
#[doc(hidden)]
pub fn verified(
    group: StdModule,
    cancel: &CancellationToken,
) -> NativeResult<&'static CompactArtifact> {
    checked_image(cancel, || group.embedded().0.verified(cancel))
}

/// Read the selected group's checked Debug documents for source projection.
#[cfg(feature = "source")]
#[doc(hidden)]
pub fn source_image(
    group: StdModule,
    cancel: &CancellationToken,
) -> NativeResult<core_image::SourceImage<'static>> {
    checked_image(cancel, || group.embedded().0.source(cancel))
}

/// Callback-free evidence for compilers using all available Std groups.
pub fn evidence(cancel: &CancellationToken) -> NativeResult<&'static [ExecutableModule]> {
    static EVIDENCE: LazyLock<NativeResult<Vec<ExecutableModule>>> = LazyLock::new(|| {
        let cancel = CancellationToken::default();
        let mut evidence = Vec::new();
        for group in Selection::all().iter() {
            let artifact = verified(group, &cancel)?;
            if artifact.source_package().is_some() {
                return Err(RuntimeError::module_validation(
                    "bundled Std image must not carry source text",
                ));
            }
            let projected = bundled::read(
                pair(group).1,
                artifact
                    .executable_fingerprint(&cancel)
                    .map_err(|error| RuntimeError::module_validation(error.to_string()))?,
                &group.owners(),
                &cancel,
            )
            .map_err(|error| RuntimeError::module_validation(error.to_string()))?;
            evidence.extend(projected);
        }
        Ok(evidence)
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
    /// Overrides stdout for selected I/O, or opts direct Runtime clients into I/O.
    pub output: Option<OutputBindings>,
    /// Independent from the Actor's managed heap and stack quotas.
    pub json: JsonLimits,
    /// Explicit structured event destination for the log group.
    #[cfg(feature = "log")]
    pub log: Option<Arc<dyn Sink>>,
}

/// Install the standard profile for direct Runtime clients. I/O is opt-in here.
pub fn installation(
    options: InstallationOptions,
    cancel: &CancellationToken,
) -> NativeResult<CompactProviders> {
    let groups = Selection::standard()
        .iter()
        .filter(|group| group.name() != "io" || options.output.is_some());
    #[cfg(feature = "log")]
    let groups = groups.chain(options.log.as_ref().map(|_| StdModule::Log));
    install(groups.collect(), options, cancel)
}

/// Install exactly the selected, dependency-closed groups. Explicit I/O
/// selection defaults to stdout when no custom output binding is supplied.
pub fn install(
    selection: Selection,
    mut options: InstallationOptions,
    cancel: &CancellationToken,
) -> NativeResult<CompactProviders> {
    let core = checked_image(cancel, || core_image::verified(cancel))?;
    #[cfg(feature = "log")]
    if selection.contains(StdModule::Log) != options.log.is_some() {
        return Err(RuntimeError::module_validation(
            "std::log requires a selected group and an installed sink",
        ));
    }
    let mut images = Vec::new();
    for group in selection.iter() {
        let image = verified(group, cancel)?;
        images.push(standard_image(group, (image, pair(group).1), &mut options)?);
    }
    if options.output.is_some() {
        return Err(RuntimeError::module_validation("output requires std::io"));
    }
    compact::install((core, CORE_PAIR.1), images, cancel)
}

fn standard_image<'a>(
    group: StdModule,
    pair: (&'a CompactArtifact, &'a str),
    options: &mut InstallationOptions,
) -> NativeResult<StandardImage<'a>> {
    Ok(StandardImage {
        pair,
        modules: vec![source::registration(group, options)?],
        owners: group.owners(),
        dependencies: group
            .selection()
            .iter()
            .filter(|&other| other != group)
            .flat_map(StdModule::owners)
            .collect(),
    })
}

/// Install independently supplied provider pairs for image generation tests.
#[doc(hidden)]
pub fn compact_installation(
    (core_bytes, core_map): (&[u8], &str),
    groups: &[(StdModule, (&[u8], &str))],
    output: Option<OutputBindings>,
    cancel: &CancellationToken,
) -> NativeResult<CompactProviders> {
    let core = checked_image(cancel, || CompactArtifact::from_bytes(core_bytes, cancel))?;
    let mut options = InstallationOptions {
        output,
        ..Default::default()
    };
    let mut artifacts = Vec::new();
    for &(group, (bytes, map)) in groups {
        let artifact = checked_image(cancel, || CompactArtifact::from_bytes(bytes, cancel))?;
        artifacts.push((group, artifact, map));
    }
    let images = artifacts
        .iter()
        .map(|(group, artifact, map)| standard_image(*group, (artifact, map), &mut options))
        .collect::<NativeResult<Vec<_>>>()?;
    compact::install((&core, core_map), images, cancel)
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

#[cfg(all(test, feature = "math"))]
mod tests {
    use super::{
        CORE_PAIR, StdModule, compact, compact_installation, core_image, installation, pair,
        standard_image, verified,
    };
    use crate::identity::trait_id;
    use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
    use kagari_bytecode::artifact::CompactArtifact;
    use kagari_runtime::{error::RuntimeErrorKind, native::bundled::Target};
    use kagari_types::{language::operation::NativeCallableRequirement, ty::NominalTy};

    #[test]
    fn portable_image_rejects_stale_adapter_callable_requirements() {
        let cancel = Default::default();
        let math = StdModule::Math;
        let mut standard = standard_image(
            math,
            (verified(math, &cancel).unwrap(), pair(math).1),
            &mut Default::default(),
        )
        .unwrap();
        let gcd = standard
            .modules
            .iter_mut()
            .flat_map(|(_, module)| &mut module.bindings)
            .find(|binding| matches!(&binding.target, Target::Function(name) if name == "gcd"))
            .expect("std::math::gcd");
        // The closed adapter claims a real callback absent from the checked declaration.
        gcd.requirements = Some(Box::new(|signature| {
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
    fn a_selected_group_must_supply_all_its_adapters() {
        let cancel = CancellationToken::default();
        let math = StdModule::Math;
        let mut group = standard_image(
            math,
            (verified(math, &cancel).unwrap(), pair(math).1),
            &mut Default::default(),
        )
        .unwrap();
        group.modules[0]
            .1
            .bindings
            .pop()
            .expect("registered adapter");
        let core = core_image::verified(&cancel).unwrap();
        let error = compact::install((core, CORE_PAIR.1), [group], &cancel)
            .err()
            .expect("incomplete math installation");
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(
            error
                .to_string()
                .contains("unmatched selectors or checked Native targets"),
            "{error}"
        );
    }

    #[cfg(feature = "json")]
    #[test]
    fn a_dependency_in_the_image_cannot_authorize_itself() {
        let cancel = CancellationToken::default();
        let error = compact_installation(
            CORE_PAIR,
            &[(StdModule::Json, pair(StdModule::Json))],
            None,
            &cancel,
        )
        .err()
        .expect("JSON cannot supply collections adapters");
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(
            error.to_string().contains("unmatched Std dependency"),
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
        let (bytes, map) = pair(StdModule::Math);
        let math = verified(StdModule::Math, &cancel).unwrap();
        for artifact in [core, math] {
            let program = artifact.program();
            assert!(program.lazy_diagnostics().is_none());
            assert!(program.program().source_manifest.is_none());
            assert!(
                program
                    .program()
                    .functions
                    .iter()
                    .all(|body| body.debug.origins.is_empty() && body.debug.locals.is_empty())
            );
        }
        let full = CompactArtifact::from_bytes(bytes, &cancel).unwrap();
        assert!(full.program().program().source_manifest.is_some());
        assert_eq!(
            math.executable_fingerprint(&cancel).unwrap(),
            full.executable_fingerprint(&cancel).unwrap()
        );
        let error = compact::install((core, map), None, &cancel)
            .err()
            .expect("embedded Core with Std map");
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(error.to_string().contains("different image"), "{error}");

        let mut tampered = bytes.to_vec();
        tampered[0] ^= 1;
        let error = compact_installation(
            CORE_PAIR,
            &[(StdModule::Math, (&tampered, map))],
            None,
            &cancel,
        )
        .err()
        .expect("tampered supplied Std image");
        assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    }
}
