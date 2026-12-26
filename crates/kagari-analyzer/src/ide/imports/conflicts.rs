//! Module bindings affected by a new spelling, including downstream globs.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::{
    hir::pattern::PatternKind,
    imports::{ImportKind, NamespaceId, ResolvedTarget},
};
use kagari_sema::db::{ModuleView, ProjectView};
use kagari_types::{names::NameNamespace, visibility::Visibility};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::ide) struct Export<'a> {
    pub(in crate::ide) owner: &'a ModuleIdentity,
    pub(in crate::ide) visibility: Visibility,
    // A variant starts in the enum namespace, not its containing module.
    pub(in crate::ide) enumeration: Option<&'a DefinitionId>,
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

/// Ambiguous module graphs have no reverse index. Require a qualified
/// insertion or withhold the rename if we cannot enumerate destinations.
pub(in crate::ide) fn destinations<'a: 'e, 'e>(
    view: &'a ProjectView,
    mut pending: Vec<Export<'e>>,
    cancel: &CancellationToken,
) -> Result<Option<Vec<ModuleView<'a>>>, Cancelled> {
    let mut affected = Vec::new();
    let mut visited = HashSet::new();
    while let Some(export) = pending.pop() {
        cancel.check()?;
        if !visited.insert(export) {
            continue;
        }
        if export.enumeration.is_none()
            && let Some(module) = view.module_by_identity(export.owner)
        {
            affected.push(module);
        }

        // A stronger binding can hide the old spelling in an intermediate
        // facade. Follow the glob itself, even if it has no hit for old.
        let Some(readers) = view.module_graph().binding_readers(export.owner) else {
            return Ok(None);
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
    Ok(Some(affected))
}

pub(in crate::ide) fn scope_has_name(module: ModuleView<'_>, name: &str) -> bool {
    NameNamespace::ALL.into_iter().any(|namespace| {
        module
            .names()
            .imports
            .scope
            .candidates(name, namespace)
            .is_some()
    })
}

/// A bare variant can silently turn an existing binding into a test.
pub(in crate::ide) fn pattern_names<'a, 'c>(
    module: ModuleView<'a>,
    cancel: &'c CancellationToken,
) -> impl Iterator<Item = Result<&'a str, Cancelled>> + use<'a, 'c> {
    let nodes = &module.lowered().module.nodes;
    nodes.patterns().filter_map(move |(_, pattern)| {
        if let Err(error) = cancel.check() {
            return Some(Err(error));
        }
        match pattern.kind {
            PatternKind::Name { local } => Some(Ok(nodes.local(local).name)),
            _ => None,
        }
    })
}

/// One completion or quick-fix query can offer many private named imports.
/// All have the same downstream scopes. Only variants need pattern names.
pub(super) struct PrivateImports<'a> {
    scopes: Option<Vec<ModuleView<'a>>>,
    patterns: Option<HashSet<&'a str>>,
}

impl<'a> PrivateImports<'a> {
    pub(super) fn new(
        view: &'a ProjectView,
        importer: ModuleView<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let root = Export {
            owner: importer.identity(),
            visibility: Visibility::Private,
            enumeration: None,
        };
        Ok(Self {
            scopes: destinations(view, vec![root], cancel)?,
            patterns: None,
        })
    }

    pub(super) fn captures(
        &mut self,
        name: &str,
        variant: bool,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let Some(scopes) = &self.scopes else {
            return Ok(true);
        };
        // The caller has already checked lookup in the importing module.
        for &module in scopes.iter().skip(1) {
            cancel.check()?;
            if scope_has_name(module, name) {
                return Ok(true);
            }
        }
        if !variant {
            return Ok(false);
        }
        let names = match &self.patterns {
            Some(names) => names,
            None => self.patterns.insert(
                scopes
                    .iter()
                    .flat_map(|&scope| pattern_names(scope, cancel))
                    .collect::<Result<_, _>>()?,
            ),
        };
        Ok(names.contains(name))
    }
}
