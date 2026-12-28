//! A written import is one lookup in each namespace, even for `as _`.

use super::conflicts::NamedImports;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::imports::{
    BindingCandidate, BindingOrigin, DirectiveId, ImportDirective, ImportKind, NamespaceId,
    ResolvedTarget,
    catalog::{LookupContext, LookupHit, LookupResult},
    scope::NameTable,
};
use kagari_sema::{
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
};
use kagari_source::identity::{FileId, Revision};
use kagari_types::{names::NameNamespace, visibility::Visibility};
use std::slice;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Binding {
    Source(FileId, Revision, usize, usize, Option<DefinitionKind>),
    Logical(DefinitionId),
}

/// Cross-view identity of the two bindings actually introduced by a leaf.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Bindings([Option<Binding>; 2]);

pub(in crate::ide) struct Leaf {
    types: LookupResult,
    values: LookupResult,
}

impl Leaf {
    pub(in crate::ide) fn lookup(
        module: ModuleView<'_>,
        path: &[&str],
        editing: Option<DirectiveId>,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Cancelled> {
        let names = module.names();
        let Some(unit) = names.items.source_unit() else {
            return Ok(None);
        };
        let lookup = |namespace| {
            let mut context = LookupContext::new(unit);
            if let Some(id) = editing {
                context = context.excluding(id, namespace);
            }
            names.catalog.absolute(&context, path, namespace, cancel)
        };
        Ok(Some(Self {
            types: lookup(NameNamespace::Type)?,
            values: lookup(NameNamespace::Value)?,
        }))
    }

    pub(in crate::ide) fn hit(&self, namespace: NameNamespace) -> Option<&LookupHit> {
        let outcome = match namespace {
            NameNamespace::Type => &self.types,
            NameNamespace::Value => &self.values,
        };
        if let LookupResult::Found(hit) = outcome {
            Some(hit)
        } else {
            None
        }
    }

    /// Even a Type repair imports the leaf's Value winner, which may be
    /// a different declaration supplied by a glob behind a facade.
    pub(super) fn pattern_constructor(&self) -> bool {
        self.hit(NameNamespace::Value)
            .is_some_and(|hit| hit.target.is_pattern_constructor())
    }

    pub(super) fn bindings(
        &self,
        view: &ProjectView,
        importer: ModuleView<'_>,
        visibility: Visibility,
    ) -> Option<Bindings> {
        let catalog = &importer.names().catalog;
        let slot = |result: &LookupResult| {
            let hit = match result {
                LookupResult::Missing => return Some(None),
                LookupResult::Found(hit) => hit,
                _ => return None,
            };
            let id = match &hit.target {
                ResolvedTarget::Source(source)
                | ResolvedTarget::UnitConstructor(source)
                | ResolvedTarget::Namespace(NamespaceId::Associated(source)) => {
                    catalog.source_definition(source)?.clone()
                }
                ResolvedTarget::Namespace(NamespaceId::Module(unit)) => {
                    catalog.source_declarations(unit)?.root().clone()
                }
                ResolvedTarget::Namespace(ns) => {
                    DefinitionId::root(catalog.module_for_namespace(ns)?.clone()).ok()?
                }
            };
            if visibility != Visibility::Private && !exportable(importer, &id, hit, visibility) {
                return None;
            }
            let binding = match view.declaration(&DeclarationId::Definition(id.clone())) {
                Some(decl) => {
                    let site = decl.origin;
                    Binding::Source(
                        site.file,
                        site.revision,
                        site.range.start,
                        site.range.end,
                        id.kind(),
                    )
                }
                None => Binding::Logical(id),
            };
            Some(Some(binding))
        };
        let pair = [slot(&self.types)?, slot(&self.values)?];
        pair.iter().any(Option::is_some).then_some(Bindings(pair))
    }

    fn conflicts(&self, module: ModuleView<'_>, alias: &str, editing: Option<DirectiveId>) -> bool {
        alias != "_"
            && NameNamespace::ALL.into_iter().any(|ns| {
                let Some(entry) = module.names().items.entry(alias, ns) else {
                    return false;
                };
                self.hit(ns).is_some() && entry.strong.iter().any(|binding| {
                    !matches!(binding.origin, BindingOrigin::NamedImport(id) if Some(id) == editing)
                })
            })
    }
}

// The same constructor can cease to be visible to readers when a private
// named import displaces a public glob. Equal glob targets share their reach.
type PatternBinding = (ResolvedTarget, Visibility);

fn wider(module: ModuleView<'_>, a: Visibility, b: Visibility) -> Visibility {
    let owner = module.identity();
    if a.allows_reexport(owner, b, owner) {
        a
    } else {
        b
    }
}

fn pattern_binding(
    module: ModuleView<'_>,
    tier: &[BindingCandidate],
    strong: bool,
) -> Option<PatternBinding> {
    // A unique constructor must be the first candidate. Avoid constructing
    // lookup provenance for ordinary values and ambiguous strong bindings.
    let first = tier
        .first()?
        .resolution
        .target()
        .filter(|target| target.is_pattern_constructor())?;
    if tier.len() > 1 && (strong || NameTable::select(tier, false).hit().is_none()) {
        return None;
    }
    let visibility = tier
        .iter()
        .fold(Visibility::Private, |v, b| wider(module, v, b.visibility));
    Some((*first, visibility))
}

fn selected(module: ModuleView<'_>, name: &str) -> Option<PatternBinding> {
    let (tier, strong) = module
        .names()
        .items
        .candidates(name, NameNamespace::Value)?;
    pattern_binding(module, tier, strong)
}

/// The edited directive can stop binding its old name even when the proposed
/// leaf has no Value. Select the newly exposed tier once, not per spelling.
struct Previous<'a> {
    name: &'a str,
    before: Option<PatternBinding>,
    without: Option<PatternBinding>,
    captured: Option<bool>,
}

impl<'a> Previous<'a> {
    fn new(module: ModuleView<'_>, directive: &'a ImportDirective) -> Option<Self> {
        let ImportKind::Named { alias } = &directive.kind else {
            return None;
        };
        let name = alias
            .as_ref()
            .map(|a| a.as_str())
            .or_else(|| directive.path.terminal())?;
        let before = selected(module, name);
        let edited = BindingOrigin::NamedImport(directive.id);
        let without = if let Some(entry) = module.names().items.entry(name, NameNamespace::Value) {
            match entry.strong.as_slice() {
                [only] if only.origin == edited => {
                    let fallback = if entry.globs.is_empty() {
                        &entry.implicit
                    } else {
                        &entry.globs
                    };
                    pattern_binding(module, fallback, false)
                }
                // Only a two-way conflict can become a unique strong winner.
                [a, b] if a.origin == edited => pattern_binding(module, slice::from_ref(b), true),
                [a, b] if b.origin == edited => pattern_binding(module, slice::from_ref(a), true),
                _ => before,
            }
        } else {
            before
        };
        Some(Self {
            name,
            before,
            without,
            captured: None,
        })
    }
}

/// All candidates replace the same directive. An alias or qualifier edit also
/// keeps the local spelling fixed, so its reader check is shared by the menu.
pub(in crate::ide) struct Edit<'a> {
    view: &'a ProjectView,
    module: ModuleView<'a>,
    pub(in crate::ide) directive: Option<&'a ImportDirective>,
    reach: Visibility,
    previous: Option<Previous<'a>>,
    checks: Option<NamedImports<'a>>,
}

impl<'a> Edit<'a> {
    pub(in crate::ide) fn at(
        view: &'a ProjectView,
        module: ModuleView<'a>,
        span: Span,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut directive = None;
        let mut reach = Visibility::Private;
        // A private binding can cover a public glob. Bound the shared reader
        // search by the widest visibility this menu can hide or reveal.
        for item in &module.names().imports.directives {
            cancel.check()?;
            if item
                .span
                .is_some_and(|site| site.range.start <= span.start && span.end <= site.range.end)
            {
                directive = Some(item);
            } else if !matches!(item.kind, ImportKind::Glob) {
                continue;
            }
            reach = wider(module, reach, item.visibility);
        }
        Ok(Self {
            view,
            module,
            directive,
            reach,
            previous: directive.and_then(|d| Previous::new(module, d)),
            checks: None,
        })
    }

    pub(in crate::ide) fn bindings(
        &mut self,
        leaf: &Leaf,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<Bindings>, Cancelled> {
        let visibility = self.directive.map_or(Visibility::Private, |d| d.visibility);
        let Some(bindings) = leaf.bindings(self.view, self.module, visibility) else {
            return Ok(None);
        };
        if leaf.conflicts(self.module, name, self.directive.map(|d| d.id)) {
            return Ok(None);
        }
        let value = leaf.hit(NameNamespace::Value);
        let proposed = value
            .filter(|hit| hit.target.is_pattern_constructor())
            .map(|hit| (hit.target, visibility));
        let mut captures = |name: &str| -> Result<bool, Cancelled> {
            NamedImports::prepare(&mut self.checks, self.view, self.module, self.reach, cancel)?
                .captures(name, true, cancel)
        };
        if let Some(old) = &mut self.previous {
            let after = if name == old.name && value.is_some() {
                proposed
            } else {
                old.without
            };
            if old.name != "_" && old.before != after {
                let captured = match old.captured {
                    Some(result) => result,
                    None => *old.captured.insert(captures(old.name)?),
                };
                if captured {
                    return Ok(None);
                }
            }
            if name == old.name {
                return Ok(Some(bindings));
            }
        }
        if name != "_"
            && value.is_some()
            && selected(self.module, name) != proposed
            && captures(name)?
        {
            return Ok(None);
        }
        Ok(Some(bindings))
    }
}

/// Absolute lookup establishes access, not permission to widen it. Inspect
/// the original strong binding, not a possibly narrower facade alias. Variants
/// inherit the enum's visibility; a child module is declared by its parent.
fn exportable(
    importer: ModuleView<'_>,
    id: &DefinitionId,
    hit: &LookupHit,
    visibility: Visibility,
) -> bool {
    let catalog = &importer.names().catalog;
    let parent;
    let (owner, name, namespace) =
        if let ResolvedTarget::Namespace(NamespaceId::Module(unit)) = &hit.target {
            let Some(module) = catalog.module_for_unit(unit) else {
                return false;
            };
            let Some(outer) = module.parent() else {
                return true;
            };
            parent = outer;
            (&parent, module.last_segment(), NameNamespace::Type)
        } else if id.kind() == Some(DefinitionKind::Variant) {
            (
                id.module(),
                id.parent().and_then(DefinitionId::name),
                NameNamespace::Type,
            )
        } else if matches!(
            hit.target,
            ResolvedTarget::Namespace(NamespaceId::InstalledPrefix(_))
        ) {
            return true;
        } else {
            (id.module(), id.name(), hit.namespace)
        };
    let Some((_, table)) = catalog
        .source_unit(owner)
        .and_then(|unit| catalog.namespace_scope(&NamespaceId::Module(unit)))
    else {
        return false;
    };
    name.and_then(|name| table.entry(name, namespace))
        .is_some_and(|entry| {
            entry.strong.iter().any(|binding| {
                let original = match &binding.origin {
                    BindingOrigin::ModuleDeclaration { .. } => {
                        binding.resolution.target() == Some(&hit.target)
                    }
                    BindingOrigin::Declaration(source) => {
                        let expected = if id.kind() == Some(DefinitionKind::Variant) {
                            id.parent()
                        } else {
                            Some(id)
                        };
                        catalog.source_definition(source) == expected
                    }
                    _ => false,
                };
                original
                    && binding
                        .visibility
                        .allows_reexport(owner, visibility, importer.identity())
            })
        })
}
