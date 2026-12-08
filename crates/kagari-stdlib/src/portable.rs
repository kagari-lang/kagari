//! Source-free installation of the optional standard providers.
use crate::{io::OutputBindings, namespaces, source};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::native::{
    binding::NativeResult,
    bundled::{
        CompactProviders,
        installation::{
            OptionalImage,
            compact::{self, StandardImage},
        },
    },
    catalog::DeclarationCatalog,
    installation::NativeInstallation,
};

const IMAGE: &[u8] = include_bytes!("../image/standard.kbc");
const BINDING_MAP: &str = include_str!("../image/standard.map");

/// Read Core and Alloc contracts and standard source headers for pre-seal authoring.
/// Use the `checked_*` queries for standard types and traits. The catalog is not
/// an executable dependency for structured registration and installs no callbacks or storage.
/// The optional `std::io` provider is omitted.
pub fn catalog(cancel: &CancellationToken) -> NativeResult<DeclarationCatalog> {
    let mut image = OptionalImage::load(IMAGE, BINDING_MAP, cancel)?;
    image.omit(&namespaces::module("std", "io").expect("bundled I/O owner"));
    image.catalog(cancel)
}

/// Seal the optional standard providers alongside runtime's built-in core and alloc.
/// `None` leaves `std::io` uninstalled; supplied sink callbacks belong to this installation.
pub fn installation(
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

/// Cold Compact installer for the staged pairs. The legacy portable entry is unchanged.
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
    use super::{BINDING_MAP, IMAGE, namespaces, source};
    use kagari_runtime::{error::RuntimeErrorKind, native::bundled::installation::OptionalImage};

    #[test]
    fn portable_image_rejects_stale_adapter_callable_requirements() {
        let cancel = Default::default();
        let mut image = OptionalImage::load(IMAGE, BINDING_MAP, &cancel).unwrap();
        image.omit(&namespaces::module("std", "io").unwrap());
        let mut adapters: Vec<_> = source::bindings().collect();
        let comparison = adapters
            .iter_mut()
            .flat_map(|(_, bindings)| bindings)
            .find(|binding| binding.requirements.is_some())
            .expect("collection comparison");
        comparison.requirements = None;
        let error = image.install(adapters, &cancel).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(
            error.to_string().contains("callable requirements mismatch"),
            "{error}"
        );
    }
}
