//! Validate the selector's owner before asking HIR for the checked signature.

use super::{
    BindingError,
    target::{OwnedTarget, SelectedTarget},
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_hir::hir::item::function::FunctionImplementation;
use kagari_sema::{
    compile_input::{native::checked_native_signature, program::SourceInputError},
    db::ModuleView,
    resolver::resolved::ResolvedName,
};
use kagari_types::declaration::FnSignatureCore;

pub(super) fn project(
    file: ModuleView<'_>,
    target: &OwnedTarget,
    selected: &SelectedTarget,
    cancel: &CancellationToken,
) -> Result<(DefinitionId, FnSignatureCore), BindingError> {
    let owner = file.source().module_identity();
    let invalid = || target.invalid_signature(owner);
    let header = file
        .lowered()
        .module
        .headers
        .functions
        .get(selected.function.index())
        .filter(|header| header.id == selected.function)
        .ok_or_else(invalid)?;
    let id = file
        .signature_declarations(cancel)?
        .definition(ResolvedName::Function(selected.function))
        .ok_or_else(invalid)?;
    if id.parent() != Some(&selected.parent) {
        return Err(invalid());
    }
    if !matches!(header.implementation, FunctionImplementation::Native) {
        return Err(BindingError::NotNative {
            module: owner.clone(),
            target: target.to_string(),
        });
    }
    let header = checked_native_signature(file, id, cancel).map_err(|error| match error {
        SourceInputError::Cancelled => BindingError::Cancelled,
        SourceInputError::Preparation(error) => BindingError::Analysis(error),
        error => BindingError::CheckedSignature {
            module: owner.clone(),
            target: target.to_string(),
            error: Box::new(error),
        },
    })?;
    Ok((id.clone(), header.signature))
}
