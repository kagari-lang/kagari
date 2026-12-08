//! Prepare immutable built-ins and optional providers through the same installation checks.

#[doc(hidden)]
pub mod compact;
#[cfg(any(test, feature = "legacy-test-support"))]
use super::{
    Binding,
    core::bindings,
    image::{ImageMap, conflict},
};
use crate::native::{
    binding::NativeResult, catalog::DeclarationCatalog,
    installation::source::NativeStorageRegistrations, storage::NativeStorage,
};
#[cfg(any(test, feature = "legacy-test-support"))]
use crate::{
    error::RuntimeError,
    native::{
        catalog::source::check_cancel,
        installation::{NativeInstallation, source::SourceRegistrations},
    },
};
#[cfg(any(test, feature = "legacy-test-support"))]
use kagari_base::cancellation::CancellationToken;
use kagari_base::identity::ModuleIdentity;
#[cfg(any(test, feature = "legacy-test-support"))]
use kagari_bytecode::{artifact::KbcArtifact, program::verified::VerifiedBytecodeProgram};
#[cfg(any(test, feature = "legacy-test-support"))]
use kagari_core_image as core_image;
#[cfg(any(test, feature = "legacy-test-support"))]
use std::{fmt::Display, sync::LazyLock};

#[cfg(any(test, feature = "legacy-test-support"))]
pub(crate) fn builtin() -> NativeResult<&'static NativeInstallation> {
    static CORE: LazyLock<NativeResult<NativeInstallation>> = LazyLock::new(prepare_core);
    CORE.as_ref().map_err(Clone::clone)
}

#[cfg(any(test, feature = "legacy-test-support"))]
fn prepare_core() -> NativeResult<NativeInstallation> {
    let cancel = CancellationToken::default();
    let image = core_image::verified().map_err(RuntimeError::module_validation)?;
    let (fingerprint, map) = ImageMap::parse(core_image::BINDING_MAP)?;
    if fingerprint != image.fingerprint {
        return Err(conflict("core selector map does not match its image"));
    }
    let (catalog, targets) = DeclarationCatalog::from_verified_provider_modules(
        &image.program,
        &map.providers,
        &cancel,
    )?;
    let pure_owners = image.program.program().modules.iter().filter_map(|module| {
        (core_image::owns(&module.identity) && !map.providers.contains(&module.identity))
            .then_some(&module.identity)
    });
    let mut catalog = catalog.with_verified_modules(&image.program, pure_owners)?;
    catalog.retain_builtin_source_types(&image.program, &map.providers)?;
    let selected = map.select(bindings(), targets, &catalog, &cancel)?;
    let storage = core_storage(&catalog)?;
    NativeInstallation::seal_checked_source(
        Default::default(),
        catalog,
        selected,
        SourceRegistrations {
            storage,
            ..Default::default()
        },
        &cancel,
    )
    .map(NativeInstallation::without_provider_evidence)
}

pub(crate) fn core_storage(
    catalog: &DeclarationCatalog,
) -> NativeResult<NativeStorageRegistrations> {
    let owner = ModuleIdentity::new("kagari-core", ["task"]).expect("bundled task owner");
    Ok(NativeStorageRegistrations {
        types: vec![
            (
                catalog.checked_named_type(&owner, "Task")?,
                NativeStorage::task(),
            ),
            (
                catalog.checked_named_type(&owner, "TaskScope")?,
                NativeStorage::task_scope(),
            ),
        ],
    })
}

/// A dedicated image of optional Native providers checked against its selector inventory.
/// Application products must not be used as provider images.
#[cfg(any(test, feature = "legacy-test-support"))]
#[doc(hidden)]
pub struct OptionalImage {
    program: VerifiedBytecodeProgram,
    map: ImageMap,
}

#[cfg(any(test, feature = "legacy-test-support"))]
impl OptionalImage {
    pub fn load(bytes: &[u8], map: &str, cancel: &CancellationToken) -> NativeResult<Self> {
        check_cancel(cancel)?;
        let (fingerprint, map) = ImageMap::parse(map)?;
        if map.providers.iter().any(core_image::owns) {
            return Err(conflict("optional image claims a built-in package owner"));
        }
        let invalid = |error: &dyn Display| {
            check_cancel(cancel).err().unwrap_or_else(|| {
                RuntimeError::module_validation(format!("bundled provider image: {error}"))
            })
        };
        let artifact = KbcArtifact::from_bytes(bytes).map_err(|error| invalid(&error))?;
        if artifact.header.content_hash.0 != fingerprint {
            return Err(conflict("binding map was generated for a different image"));
        }
        let program = artifact
            .into_verified(&Default::default(), cancel)
            .map_err(|error| invalid(&error))?
            .into_bytecode();
        Ok(Self { program, map })
    }

    pub fn omit(&mut self, owner: &ModuleIdentity) {
        self.map.omit(owner);
    }

    pub fn catalog(&self, cancel: &CancellationToken) -> NativeResult<DeclarationCatalog> {
        let (catalog, _) = DeclarationCatalog::from_verified_provider_modules(
            &self.program,
            &self.map.providers,
            cancel,
        )?;
        catalog.with_builtin_core(cancel)
    }

    pub fn install(
        self,
        adapters: impl IntoIterator<Item = (ModuleIdentity, Vec<Binding>)>,
        cancel: &CancellationToken,
    ) -> NativeResult<NativeInstallation> {
        let (catalog, targets) = DeclarationCatalog::from_verified_provider_modules(
            &self.program,
            &self.map.providers,
            cancel,
        )?;
        let configuration_catalog = catalog.clone().with_builtin_core(cancel)?;
        let selected = self
            .map
            .select(adapters, targets, &configuration_catalog, cancel)?;
        NativeInstallation::prepare_checked_source(
            &[],
            catalog,
            selected,
            SourceRegistrations::default(),
            cancel,
        )
    }
}
