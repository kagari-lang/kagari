//! Identify the module bindings changed by the actual rename edits.

use super::EditSet;
use crate::ide::{
    highlight::occurrences::Symbol,
    imports::conflicts::{Export, constructor_sensitive_names, destinations, scope_has_name},
    references::target::{Scope, Target},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_hir::imports::{BindingCandidate, BindingOrigin, ImportKind, ResolvedTarget};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
};
use kagari_types::names::NameNamespace;
use std::collections::HashSet;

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
    let mut renamed_imports = HashSet::new();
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
                renamed_imports.insert(directive.id);
                pending.push(Export {
                    owner: module.identity(),
                    visibility: directive.visibility,
                    enumeration: None,
                });
            }
        }
    }

    // Check the binding being renamed, not just the declaration kind. A
    // facade can forward a struct's Type and a different item's Value.
    let constructor = match &target.symbol {
        Symbol::Declaration(DeclarationId::Definition(id))
            if id.kind() == Some(DefinitionKind::Struct) =>
        {
            view.module_by_identity(owner).is_some_and(|module| {
                let names = module.names();
                let value = names
                    .items
                    .lookup(old, NameNamespace::Value)
                    .and_then(|hit| hit.target());
                matches!(value, Some(ResolvedTarget::UnitConstructor(source))
                        if names.catalog.source_definition(&source) == Some(id))
            })
        }
        _ => variant.is_some(),
    };
    let Some(modules) = destinations(view, pending, |_| true, cancel)? else {
        return Ok(true);
    };
    // A surviving strong Value blocks both lookup and propagation through
    // later globs. An edited import is itself a root, not a blocker.
    let unmasked = |reader: ModuleView<'_>| {
        let Some(entry) = reader.names().items.entry(old, NameNamespace::Value) else {
            return true;
        };
        entry.strong.iter().all(|binding| match binding.origin {
            BindingOrigin::Declaration(_) => target.alias.is_none() && reader.identity() == owner,
            BindingOrigin::NamedImport(id) => {
                renamed_imports.contains(&id)
                    || target
                        .alias
                        .is_some_and(|alias| binding.location == Some(alias))
            }
            _ => false,
        })
    };
    let mut revealed = Vec::new();
    for module in modules {
        cancel.check()?;
        // An existing type import can start binding a value under its alias.
        if scope_has_name(module, new) {
            return Ok(true);
        }
        if constructor {
            if captures_lexical(module, new, cancel)? {
                return Ok(true);
            }
            continue;
        }

        // A revealed constructor can have wider visibility than the old binding.
        if !unmasked(module) {
            continue;
        }
        for candidate in fallback_values(module, old, &target.symbol) {
            cancel.check()?;
            if candidate
                .resolution
                .target()
                .is_some_and(ResolvedTarget::is_pattern_constructor)
            {
                revealed.push(Export {
                    owner: module.identity(),
                    visibility: candidate.visibility,
                    enumeration: None,
                });
            }
        }
    }

    let Some(readers) = destinations(view, revealed, unmasked, cancel)? else {
        return Ok(true);
    };
    for reader in readers {
        if captures_lexical(reader, old, cancel)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn captures_lexical(
    module: ModuleView<'_>,
    name: &str,
    cancel: &CancellationToken,
) -> Result<bool, AnalysisError> {
    for binding in constructor_sensitive_names(module, cancel) {
        if binding? == name {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Only a displaced Value can expose the next tier. In particular, a Type
/// namesake or an unrelated strong binding in a glob reader stays put.
fn fallback_values<'a>(
    module: ModuleView<'a>,
    old: &str,
    symbol: &Symbol,
) -> &'a [BindingCandidate] {
    let Symbol::Declaration(DeclarationId::Definition(id)) = symbol else {
        return &[];
    };
    let names = module.names();
    let Some(entry) = names.items.entry(old, NameNamespace::Value) else {
        return &[];
    };
    let next = if !entry.strong.is_empty() && !entry.globs.is_empty() {
        &entry.globs
    } else {
        &entry.implicit
    };
    if !next.is_empty()
        && let Some(ResolvedTarget::Source(source)) = names
            .items
            .lookup(old, NameNamespace::Value)
            .and_then(|hit| hit.target())
        && names.catalog.source_definition(&source) == Some(id)
    {
        return next;
    }
    &[]
}
