//! Module bindings affected by a new spelling, including downstream globs.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::{
    hir::item::function::{FunctionImplementation, FunctionKind},
    imports::{ImportKind, NamespaceId, ResolvedTarget, catalog::LookupContext},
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
            | ResolvedTarget::Source(source)
            | ResolvedTarget::UnitConstructor(source) => {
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
    follow_glob: impl Fn(ModuleView<'a>) -> bool,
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
            if !follow_glob(module) {
                continue;
            }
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

/// A changed Value constructor can reinterpret a bare leaf or invalidate a
/// name-only binding. HIR locals include closure parameters and every written
/// leaf (even shorthand and non-first alternatives), not just canonical binders.
pub(in crate::ide) fn constructor_sensitive_names<'a, 'c>(
    module: ModuleView<'a>,
    cancel: &'c CancellationToken,
) -> impl Iterator<Item = Result<&'a str, Cancelled>> + use<'a, 'c> {
    let items = module.items();
    let locals = module
        .lowered()
        .module
        .nodes
        .locals()
        .map(|(_, local)| local.name);
    let functions = items.functions.iter().flat_map(|function| {
        let local =
            matches!(function.kind, FunctionKind::Local { .. }).then_some(function.name.as_str());
        let params = (function.implementation == FunctionImplementation::Script)
            .then_some(&function.params)
            .into_iter()
            .flatten()
            .map(|param| param.name.as_str());
        local.into_iter().chain(params)
    });
    let statics = items
        .statics
        .iter()
        .filter_map(|item| item.owner.map(|_| item.name.as_str()));
    locals
        .chain(functions)
        .chain(statics)
        .map(move |name| cancel.check().map(|()| name))
}

/// Candidates at one import site share the same visibility and downstream
/// scopes. Only constructor changes need the lexical names.
pub(super) struct NamedImports<'a> {
    scopes: Option<Vec<ModuleView<'a>>>,
    lexical_names: Option<HashSet<&'a str>>,
    named_reads: HashSet<&'a str>,
}

impl<'a> NamedImports<'a> {
    pub(super) fn prepare<'s>(
        slot: &'s mut Option<Self>,
        view: &'a ProjectView,
        importer: ModuleView<'_>,
        visibility: Visibility,
        cancel: &CancellationToken,
    ) -> Result<&'s mut Self, Cancelled> {
        if let Some(checks) = slot {
            return Ok(checks);
        }
        let root = Export {
            owner: importer.identity(),
            visibility,
            enumeration: None,
        };
        let scopes = destinations(view, vec![root], |_| true, cancel)?;
        let mut named_reads = HashSet::new();
        if let Some(scopes) = &scopes {
            // A missing leaf has no binding yet. Its syntactic dependencies
            // still include the parent. Once filled, even `as _` may put a
            // trait into scope. Qualify rather than rewriting that import graph.
            let owners: HashSet<_> = scopes.iter().map(ModuleView::identity).collect();
            let mut visited = HashSet::new();
            for owner in &owners {
                for &file in view.module_graph().dependents(owner).unwrap_or_default() {
                    cancel.check()?;
                    if !visited.insert(file) {
                        continue;
                    }
                    let Some(reader) = view.module(file) else {
                        continue;
                    };
                    let names = reader.names();
                    for directive in &names.imports.directives {
                        cancel.check()?;
                        if !matches!(directive.kind, ImportKind::Named { .. }) {
                            continue;
                        }
                        let segments = directive.path.segments();
                        let Some((name, parent)) = segments.split_last() else {
                            continue;
                        };
                        let context = LookupContext::new(&directive.id.unit)
                            .excluding(directive.id, NameNamespace::Type);
                        if let Some(hit) = names
                            .catalog
                            .absolute(&context, parent, NameNamespace::Type, cancel)?
                            .hit()
                            && let ResolvedTarget::Namespace(ns) = hit.target
                            && names
                                .catalog
                                .module_for_namespace(&ns)
                                .is_some_and(|id| owners.contains(id))
                        {
                            named_reads.insert(*name);
                        }
                    }
                }
            }
        }
        Ok(slot.insert(Self {
            scopes,
            lexical_names: None,
            named_reads,
        }))
    }

    pub(super) fn scopes(&self) -> Option<&[ModuleView<'a>]> {
        self.scopes.as_deref()
    }

    pub(super) fn captures(
        &mut self,
        name: &str,
        pattern_constructor: bool,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let Some(scopes) = &self.scopes else {
            return Ok(true);
        };
        if self.named_reads.contains(name) {
            return Ok(true);
        }
        // The caller has already checked lookup in the importing module.
        for &module in scopes.iter().skip(1) {
            cancel.check()?;
            if scope_has_name(module, name) {
                return Ok(true);
            }
        }
        if !pattern_constructor {
            return Ok(false);
        }
        let names = match &self.lexical_names {
            Some(names) => names,
            None => self.lexical_names.insert(
                scopes
                    .iter()
                    .flat_map(|&scope| constructor_sensitive_names(scope, cancel))
                    .collect::<Result<_, _>>()?,
            ),
        };
        Ok(names.contains(name))
    }
}
