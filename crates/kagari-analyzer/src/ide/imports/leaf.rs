//! A written import is one lookup in each namespace, even for `as _`.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::imports::{
    BindingOrigin, DirectiveId, ImportDirective, NamespaceId, ResolvedTarget,
    catalog::{LookupContext, LookupHit, LookupResult},
};
use kagari_sema::{
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
};
use kagari_source::identity::{FileId, Revision};
use kagari_types::{names::NameNamespace, visibility::Visibility};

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

    pub(in crate::ide) fn bindings(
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
        Some(Bindings([slot(&self.types)?, slot(&self.values)?]))
    }

    pub(in crate::ide) fn conflicts(
        &self,
        module: ModuleView<'_>,
        alias: &str,
        editing: Option<DirectiveId>,
    ) -> bool {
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

pub(in crate::ide) fn editing(module: ModuleView<'_>, span: Span) -> Option<&ImportDirective> {
    module.names().imports.directives.iter().find(|directive| {
        directive
            .span
            .is_some_and(|site| site.range.start <= span.start && span.end <= site.range.end)
    })
}
