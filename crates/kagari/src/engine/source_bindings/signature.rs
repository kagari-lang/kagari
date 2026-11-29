//! Validate the selector's owner before asking HIR for the checked signature.

use super::{
    BindingError,
    target::{OwnedTarget, SelectedTarget},
};
use kagari_common::{cancellation::CancellationToken, identity::metadata::DefinitionMetadata};
use kagari_hir::{
    analysis::signatures::FileSignatures,
    compile_input::{native::checked_native_signature, program::AdmissionError},
    hir::item::function::FunctionImplementation,
    resolver::resolved::ResolvedName,
};
use kagari_types::declaration::FnDecl;

pub(super) fn project(
    file: &FileSignatures,
    target: &OwnedTarget,
    selected: &SelectedTarget,
    cancel: &CancellationToken,
) -> Result<DefinitionMetadata<FnDecl>, BindingError> {
    let owner = file.source().module_identity();
    let invalid = || target.invalid_signature(owner);
    let header = file
        .lowered()
        .module
        .functions
        .get(selected.function.index())
        .filter(|header| header.id == selected.function)
        .ok_or_else(invalid)?;
    let id = *file
        .declarations()
        .definition(ResolvedName::Function(selected.function))
        .ok_or_else(invalid)?;
    if file.definitions().parent(id).ok().flatten() != Some(selected.parent) {
        return Err(invalid());
    }
    if !matches!(header.implementation, FunctionImplementation::Native(_)) {
        return Err(BindingError::NotNative {
            module: owner.clone(),
            target: target.to_string(),
        });
    }
    checked_native_signature(file, id, cancel).map_err(|error| match error {
        AdmissionError::Cancelled => BindingError::Cancelled,
        error => BindingError::CheckedSignature {
            module: owner.clone(),
            target: target.to_string(),
            error: Box::new(error),
        },
    })
}
