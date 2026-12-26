//! Identify the module bindings changed by the actual rename edits.

use super::EditSet;
use crate::ide::{
    highlight::occurrences::Symbol,
    imports::conflicts::{Export, destinations, pattern_names, scope_has_name},
    references::target::{Scope, Target},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_hir::imports::ImportKind;
use kagari_sema::{analysis::error::AnalysisError, db::ProjectView, declarations::DeclarationId};

pub(super) fn captures(
    view: &ProjectView,
    scope: &Scope,
    target: &Target,
    old: &str,
    new: &str,
    edits: &EditSet,
    cancel: &CancellationToken,
) -> Result<bool, AnalysisError> {
    let Scope::Visible { owner, visibility } = scope else {
        return Ok(false);
    };
    let member = match &target.symbol {
        Symbol::Declaration(DeclarationId::Definition(id))
            if id.parent().is_some_and(|parent| !parent.is_root()) =>
        {
            Some(id)
        }
        _ => None,
    };
    let variant = member.filter(|id| id.kind() == Some(DefinitionKind::Variant));
    if target.alias.is_none()
        && let Some(id) = member
        && matches!(
            id.kind(),
            Some(DefinitionKind::Variant | DefinitionKind::Const)
        )
        && view
            .aggregates(cancel)?
            .scope(cancel)?
            .associated_value_name_in_use(id, new, cancel)?
            != Some(false)
    {
        // Flag::make(0) must not silently switch from an inherent call
        // to the renamed tuple variant.
        return Ok(true);
    }

    // An associated item's alias lives in a module even when its
    // declaration does not. A named import is also a root in its own right.
    let mut pending = Vec::new();
    if member.is_none() || target.alias.is_some() || variant.is_some() {
        pending.push(Export {
            owner,
            visibility: *visibility,
            enumeration: variant
                .filter(|_| target.alias.is_none())
                .and_then(DefinitionId::parent),
        });
    }

    // Only an edited, unaliased terminal changes its local spelling. An
    // explicit alias stays put unless that alias is itself the starting scope.
    let files = edits.keys().map(|key| key.0);
    for module in view.modules_for_files(files, cancel)? {
        for directive in &module.names().imports.directives {
            cancel.check()?;
            if matches!(directive.kind, ImportKind::Named { alias: None })
                && directive.path.terminal() == Some(old)
                && let Some(leaf) = directive.span
                && edits
                    .range((leaf.file, leaf.range.start, 0)..(leaf.file, leaf.range.end, 0))
                    .next()
                    .is_some()
            {
                pending.push(Export {
                    owner: module.identity(),
                    visibility: directive.visibility,
                    enumeration: None,
                });
            }
        }
    }

    let Some(modules) = destinations(view, pending, cancel)? else {
        return Ok(true);
    };
    for module in modules {
        cancel.check()?;
        // An existing type import can start binding a value under its alias.
        if scope_has_name(module, new) {
            return Ok(true);
        }
        if variant.is_some() {
            for binding in pattern_names(module, cancel) {
                if binding? == new {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}
