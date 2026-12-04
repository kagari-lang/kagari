//! Language-owned async declaration identities, independent of installed storage.

use crate::{
    declarations::Declarations,
    types::{NominalType, TypeId},
};
use kagari_common::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::{declaration::native::language_type, language::binding};

pub(super) fn future_type(
    declarations: &Declarations,
    output: TypeId,
    cancel: &CancellationToken,
) -> Option<TypeId> {
    Some(TypeId::NativeObject(NominalType {
        declaration: declarations.language_native(&binding::future_declaration(), cancel)?,
        arguments: vec![output],
        associated_types: Default::default(),
    }))
}

pub(super) fn future_output<'a>(declarations: &Declarations, ty: &'a TypeId) -> Option<&'a TypeId> {
    storage_output(ty, |id| {
        binding::matches(id, &binding::future_declaration())
            && declarations.canonical_source_name(id).is_some()
    })
}

pub(super) fn await_output<'a>(declarations: &Declarations, ty: &'a TypeId) -> Option<&'a TypeId> {
    future_output(declarations, ty).or_else(|| {
        storage_output(ty, |id| {
            language_type(id, "kagari-core", "task", "Task")
                && declarations.canonical_source_name(id).is_some()
        })
    })
}

fn storage_output(ty: &TypeId, matches: impl FnOnce(&DefinitionId) -> bool) -> Option<&TypeId> {
    let TypeId::NativeObject(nominal) = ty else {
        return None;
    };
    (nominal.arguments.len() == 1
        && nominal.associated_types.is_empty()
        && matches(&nominal.declaration))
    .then(|| &nominal.arguments[0])
}
