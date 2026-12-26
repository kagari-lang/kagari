//! Language-owned async declaration identities, independent of installed storage.

use crate::declarations::Declarations;
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::{
    language::{binding, constructors::language_type},
    ty::{NominalTy, Ty, TyKind},
};

pub(super) fn future_type(
    declarations: &Declarations,
    output: Ty,
    cancel: &CancellationToken,
) -> Option<Ty> {
    Some(Ty::native_object(NominalTy {
        declaration: declarations.language_native(&binding::future_declaration(), cancel)?,
        arguments: vec![output],
        associated_types: Default::default(),
    }))
}

impl Declarations {
    /// Returns the result expected inside an async closure or block producing
    /// the language's `Future<T>`. A task can be awaited but is never created
    /// by either form.
    pub fn future_output<'a>(&self, ty: &'a Ty) -> Option<&'a Ty> {
        storage_output(ty, |id| {
            binding::matches(id, &binding::future_declaration())
                && self.canonical_source_name(id).is_some()
        })
    }

    /// Returns the completed type of a checked `Future<T>` or `Task<T>` in this scope.
    /// The caller determines whether the enclosing body permits suspension.
    pub fn await_output<'a>(&self, ty: &'a Ty) -> Option<&'a Ty> {
        self.future_output(ty).or_else(|| {
            storage_output(ty, |id| {
                language_type(id, "kagari-core", "task", "Task")
                    && self.canonical_source_name(id).is_some()
            })
        })
    }
}

fn storage_output(ty: &Ty, matches: impl FnOnce(&DefinitionId) -> bool) -> Option<&Ty> {
    let TyKind::NativeObject(nominal) = ty.kind() else {
        return None;
    };
    (nominal.arguments.len() == 1
        && nominal.associated_types.is_empty()
        && matches(&nominal.declaration))
    .then(|| &nominal.arguments[0])
}
