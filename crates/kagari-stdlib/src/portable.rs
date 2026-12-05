//! Source-free installation of the optional standard providers.
use crate::{io::OutputBindings, namespaces, source};
use kagari_common::cancellation::CancellationToken;
use kagari_runtime::native::{
    binding::NativeResult, bundled::installation::OptionalImage, catalog::DeclarationCatalog,
    installation::NativeInstallation,
};

const IMAGE: &[u8] = include_bytes!("../image/standard.kbc");
const BINDING_MAP: &str = include_str!("../image/standard.map");

/// Read checked Core and standard nominal contracts for authoring custom Native modules.
/// This does not install callbacks, storage or the optional `std::io` provider.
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
    let adapters =
        source::bindings().chain(output.map(|entries| (owner, source::output_bindings(entries))));
    image.install(adapters, cancel)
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
