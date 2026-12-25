//! Follow changed bindings through the existing reverse import graph.
//! A glob can introduce a collision without spelling either identifier.

use super::{EditSet, scope_has_name};
use crate::ide::{
    highlight::occurrences::Symbol,
    references::target::{Scope, Target},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::{
    hir::pattern::PatternKind,
    imports::{ImportKind, NamespaceId, ResolvedTarget},
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
};
use kagari_types::visibility::Visibility;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Export<'a> {
    owner: &'a ModuleIdentity,
    visibility: Visibility,
    // A variant starts in the enum namespace, not its containing module.
    enumeration: Option<&'a DefinitionId>,
}

impl Export<'_> {
    fn imported_by(self, module: ModuleView<'_>, target: &ResolvedTarget) -> bool {
        let catalog = &module.names().catalog;
        match target {
            ResolvedTarget::Namespace(NamespaceId::Associated(source))
            | ResolvedTarget::Source(source) => {
                self.enumeration.is_some() && catalog.source_definition(source) == self.enumeration
            }
            ResolvedTarget::Namespace(namespace) => {
                self.enumeration.is_none()
                    && catalog.module_for_namespace(namespace) == Some(self.owner)
            }
        }
    }
}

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

    let mut visited = HashSet::new();
    while let Some(export) = pending.pop() {
        cancel.check()?;
        if !visited.insert(export) {
            continue;
        }
        if export.enumeration.is_none()
            && let Some(module) = view.module_by_identity(export.owner)
            // A use of an existing type can start importing a value
            // under its alias (or vice versa). Check both categories.
            && (scope_has_name(module, new)
                || variant.is_some() && captures_pattern(module, new, cancel)?)
        {
            return Ok(true);
        }

        // A stronger binding can hide the old spelling in an intermediate
        // facade. Follow the glob itself, even if it has no hit for old.
        let Some(readers) = view.module_graph().binding_readers(export.owner) else {
            return Ok(true);
        };
        for reader in readers
            .iter()
            .chain(export.enumeration.map(|_| export.owner))
        {
            cancel.check()?;
            if !export.visibility.allows(export.owner, reader) {
                continue;
            }
            let Some(module) = view.module_by_identity(reader) else {
                continue;
            };
            for directive in &module.names().imports.directives {
                cancel.check()?;
                if matches!(directive.kind, ImportKind::Glob)
                    && let Some(resolved) = directive.resolution.target()
                    && export.imported_by(module, resolved)
                {
                    pending.push(Export {
                        owner: reader,
                        visibility: directive.visibility,
                        enumeration: None,
                    });
                }
            }
        }
    }
    Ok(false)
}

/// A new bare variant can silently change an unconditional binding into a test.
fn captures_pattern(
    module: ModuleView<'_>,
    name: &str,
    cancel: &CancellationToken,
) -> Result<bool, AnalysisError> {
    let nodes = &module.lowered().module.nodes;
    for (_, pattern) in nodes.patterns() {
        cancel.check()?;
        if let PatternKind::Name { local } = pattern.kind
            && nodes.local(local).name == name
        {
            return Ok(true);
        }
    }
    Ok(false)
}
