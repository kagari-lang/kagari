//! Finish program edges after import precedence and re-exports have settled.
use crate::{
    hir::{
        expr::ExprKind,
        path::PathNames,
        pattern::{PatternBound, PatternKind},
        place::PlaceKind,
    },
    imports::{
        BindingOrigin, ImportKind, ModuleImportFacts, NamespaceId, ResolvedTarget, SourceItem,
        catalog::{LookupHit, NamespaceCatalog},
    },
    lower::LoweredModule,
    resolver::{resolved::lookup_named_fields, table::NameTable},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_types::{language::binding, names::NameNamespace};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn add_references(
    module: &LoweredModule,
    facts: &mut ModuleImportFacts,
    catalog: &NamespaceCatalog,
    members: &BTreeMap<PackageId, Vec<ModuleIdentity>>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    // A rootless package has a namespace but no physical root node.
    for target in facts.directives.iter().flat_map(|d| d.resolution.targets()) {
        if let ResolvedTarget::Namespace(namespace @ NamespaceId::InstalledPrefix(_)) = target
            && let Some(owner) = catalog.module_for_namespace(namespace)
            && let Some(hub) = members
                .get(owner.package())
                .and_then(|modules| modules.first())
        {
            facts.dependencies.push(hub.clone());
        }
    }
    let References {
        paths,
        constructs_future,
    } = collect_references(module, cancel)?;
    // Async introduces a nominal return type without a written path. Require an
    // actual source unit, not a retained identity or a namespace prefix.
    if constructs_future
        && let Some(unit) =
            catalog.language_native_source(&binding::future_declaration(), cancel)?
    {
        facts
            .dependencies
            .extend(catalog.module_for_unit(&unit).cloned());
    }
    for path in paths {
        cancel.check()?;
        if let Some(hit) = path.lookup(catalog, &facts.scope, cancel)? {
            for origin in hit.via {
                if let BindingOrigin::Package(package) = origin
                    && &package != module.source.module_identity().package()
                {
                    facts.dependencies.push(members[&package][0].clone());
                }
            }
        }
    }

    Ok(())
}

/// Project lexical trait bindings without traversing imported module namespaces.
pub(super) fn method_traits(
    facts: &ModuleImportFacts,
    catalog: &NamespaceCatalog,
    cancel: &CancellationToken,
) -> Result<BTreeSet<DefinitionId>, Cancelled> {
    let mut traits = BTreeSet::new();
    let mut add = |target| {
        if let ResolvedTarget::Source(source) = target
            && matches!(source.item, SourceItem::Trait(_))
            && let Some(definition) = catalog.source_definition(&source)
        {
            traits.insert(definition.clone());
        }
    };
    for name in facts.scope.entries.keys() {
        cancel.check()?;
        if let Some(hit) = catalog
            .lookup_name(&facts.scope, name.as_str(), NameNamespace::Type, cancel)?
            .hit()
        {
            add(hit.target);
        }
    }
    for directive in &facts.directives {
        cancel.check()?;
        if matches!(&directive.kind, ImportKind::Named { alias: Some(alias) } if alias.as_str() == "_")
        {
            for &target in directive.resolution.targets() {
                add(target);
            }
        }
    }
    Ok(traits)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PathLookup {
    Name(NameNamespace),
    NamedFields,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ReferencePath<'a>(PathNames<'a>, PathLookup);

impl ReferencePath<'_> {
    fn lookup(
        self,
        catalog: &NamespaceCatalog,
        scope: &NameTable,
        cancel: &CancellationToken,
    ) -> Result<Option<LookupHit>, Cancelled> {
        let Self(path, lookup) = self;
        let hit = match lookup {
            PathLookup::Name(namespace) => {
                catalog.lookup_path(scope, path, namespace, cancel)?.hit()
            }
            PathLookup::NamedFields => lookup_named_fields(
                |namespace| catalog.resolve_path(scope, path, namespace, cancel),
                |hit| matches!(hit.target, ResolvedTarget::Source(source) if matches!(source.item, SourceItem::Variant(_))),
            ),
        };
        if hit.is_some() {
            return Ok(hit);
        }
        // Associated members are selected by type checking, not the namespace catalog.
        let owner = catalog.lookup_path(scope, path.qualifier(), NameNamespace::Type, cancel)?;
        Ok(owner
            .hit()
            .filter(|hit| matches!(hit.target, ResolvedTarget::Source(_))))
    }
}

struct References<'a> {
    paths: BTreeSet<ReferencePath<'a>>,
    constructs_future: bool,
}

fn collect_references<'a>(
    module: &'a LoweredModule,
    cancel: &CancellationToken,
) -> Result<References<'a>, Cancelled> {
    let mut constructs_future = false;
    for function in &module.module.headers.functions {
        cancel.check()?;
        if function.is_async {
            constructs_future = true;
            break;
        }
    }
    let mut paths = BTreeSet::new();
    let nodes = &module.module.nodes;
    let mut record = |reference: ReferencePath<'a>| {
        if !reference.0.qualifier().is_empty() {
            paths.insert(reference);
        }
    };
    let value = PathLookup::Name(NameNamespace::Value);
    for (_, ty) in nodes.types() {
        cancel.check()?;
        if let Some(path) = ty.kind.path() {
            record(ReferencePath(path, PathLookup::Name(NameNamespace::Type)));
        }
    }
    for (_, expr) in nodes.expressions() {
        cancel.check()?;
        match &expr.kind {
            ExprKind::Name { path } => record(ReferencePath(path.names(nodes), value)),
            ExprKind::StructInit { path, .. } => {
                record(ReferencePath(path.names(nodes), PathLookup::NamedFields))
            }
            ExprKind::AsyncBlock { .. } | ExprKind::Closure { is_async: true, .. } => {
                constructs_future = true;
            }
            _ => {}
        }
    }
    for (_, place) in nodes.places() {
        cancel.check()?;
        if let PlaceKind::Name(path) = place.kind {
            record(ReferencePath(path, value));
        }
    }
    for (_, pattern) in nodes.patterns() {
        cancel.check()?;
        match pattern.kind {
            PatternKind::Struct { path, .. } => {
                record(ReferencePath(path, PathLookup::NamedFields))
            }
            PatternKind::EnumVariant { path, .. } => record(ReferencePath(path, value)),
            PatternKind::Range { start, end, .. } => {
                for bound in [start, end] {
                    if let PatternBound::Path(path) = bound {
                        record(ReferencePath(path, value));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(References {
        paths,
        constructs_future,
    })
}

#[cfg(test)]
mod tests {
    use crate::analysis::AnalysisDatabase;
    use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
    use kagari_core_source::packaged_modules;
    use kagari_source::{
        diagnostic::DiagnosticKind,
        source_database::{CapturedSource, SourceDatabase},
    };
    use kagari_types::language::binding;

    #[test]
    fn only_constructing_a_future_adds_its_canonical_owner() {
        let cases = [
            ("function", "async fn work() -> i32 { 1 }", true),
            ("block", "fn work() { val pending = async { 1 }; }", true),
            (
                "closure",
                "fn work() { val pending = async |x: i32| x; }",
                true,
            ),
            (
                "plain",
                "fn work() { val text = |x: i32| \"async\"; }",
                false,
            ),
        ];
        let path = |name| format!("{name}.kgr");
        let identity = |name| ModuleIdentity::single_file(path(name));
        let documents = cases
            .iter()
            .map(|&(name, text, _)| CapturedSource {
                key: path(name),
                display_name: path(name),
                module: identity(name),
                text: text.into(),
            })
            .collect();
        let cancel = CancellationToken::default();
        let source = SourceDatabase::default()
            .replace_captured(documents, Default::default(), &cancel)
            .unwrap();
        let future = binding::future_declaration();
        let owner = future.module();
        let future_source = packaged_modules()
            .iter()
            .find(|file| file.module_identity() == owner)
            .unwrap();
        let mut db = AnalysisDatabase::default();
        // The syntax role works with just its owner, without any package alias.
        let complete = source
            .clone()
            .include_files([future_source.clone()], &cancel)
            .unwrap();
        let snapshot = db.snapshot(complete, &cancel).unwrap();
        // A previous query's interned identity cannot supply an omitted declaration.
        let without_owner = db.snapshot(source, &cancel).unwrap();
        let graph = snapshot.module_graph();
        let future = binding::future_declaration().module().clone();
        for (name, _, constructs_future) in cases {
            let node = graph.node(&identity(name)).unwrap();
            let expected = if constructs_future {
                std::slice::from_ref(&future)
            } else {
                &[]
            };
            assert_eq!(node.dependencies(), expected, "{name}");
            snapshot.check_program(node.file, &cancel).unwrap();
            let diagnostics = without_owner
                .file(node.file)
                .unwrap()
                .result()
                .diagnostics();
            if constructs_future {
                assert!(
                    matches!(diagnostics, [diagnostic] if matches!(diagnostic.kind, DiagnosticKind::UnsupportedSyntax { feature: "async requires core::future::Future" })),
                    "{name}: {diagnostics:?}"
                );
            } else {
                assert!(diagnostics.is_empty(), "{name}: {diagnostics:?}");
            }
        }
    }
}
