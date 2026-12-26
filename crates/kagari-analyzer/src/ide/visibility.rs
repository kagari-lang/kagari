//! Visibility of named components in checked editor types.

use crate::documentation::type_definition;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_sema::db::ModuleView;
use kagari_types::ty::Ty;
use std::collections::HashSet;

/// Replace inaccessible components only for display. The original type still
/// participates in cross-project comparisons.
pub(crate) fn redacted(ty: &Ty, hidden: &HashSet<DefinitionId>) -> Ty {
    if hidden.is_empty() {
        return ty.clone();
    }
    ty.substitute_once(|part| {
        type_definition(part)
            .filter(|id| hidden.contains(*id))
            .map(|_| Ty::unknown())
    })
}

/// Check all displayed types together. A public re-export can make a type
/// accessible even when its original module path cannot be written here.
pub(crate) fn hidden_types<'a>(
    module: ModuleView<'_>,
    types: impl IntoIterator<Item = &'a Ty>,
    cancel: &CancellationToken,
) -> Result<HashSet<DefinitionId>, Cancelled> {
    let mut hidden = HashSet::new();
    for ty in types {
        cancel.check()?;
        ty.any_component(|part| {
            if let Some(id) = type_definition(part)
                && id.module() != module.identity()
            {
                hidden.insert(id.clone());
            }
            cancel.check().is_err()
        });
    }
    cancel.check()?;
    retain_hidden(module, &mut hidden, cancel)?;
    Ok(hidden)
}

pub(super) fn retain_hidden(
    module: ModuleView<'_>,
    hidden: &mut HashSet<DefinitionId>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let names = module.names();
    let scope = &names.imports.scope;
    if let Some(importer) = scope.source_unit() {
        hidden.retain(|id| {
            !names
                .catalog
                .directly_reaches_type(importer, id, cancel)
                .unwrap_or(false)
        });
        cancel.check()?;
    }
    if !hidden.is_empty() {
        names.catalog.any_exposed_type_definition(
            scope,
            |id| {
                hidden.remove(id);
                hidden.is_empty()
            },
            cancel,
        )?;
    }
    Ok(())
}
