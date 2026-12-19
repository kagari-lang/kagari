//! Finish program edges after import precedence and re-exports have settled.
use crate::{
    hir::{
        expr::ExprKind,
        path::PathNames,
        pattern::{PatternBound, PatternKind},
        place::PlaceKind,
    },
    imports::scope::{NameTable, lookup_named_fields},
    imports::{
        BindingOrigin, ImportKind, ModuleImportFacts, NamespaceId, ResolvedTarget, SourceItem,
        catalog::{LookupHit, NamespaceCatalog},
    },
    lower::LoweredModule,
};
use blake3::Hasher;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, PackageId},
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
    let mut hash = Hasher::new_derive_key("kagari hir import participation v1");
    hash.update(&[u8::from(constructs_future)]);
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
        path.fingerprint(&mut hash);
        if let Some(hit) = path.lookup(catalog, &facts.scope, cancel)? {
            if let ResolvedTarget::Source(source) = hit.target
                && Some(&source.unit) != facts.scope.source_unit()
            {
                facts.foreign_sources.insert(source);
            }
            for origin in hit.via {
                if let BindingOrigin::Package(package) = origin
                    && &package != module.source.module_identity().package()
                {
                    facts.dependencies.push(members[&package][0].clone());
                }
            }
        }
    }

    facts.participation_fingerprint = *hash.finalize().as_bytes();
    Ok(())
}

/// Retain direct declaration bindings and lexical method traits from the same lookup.
pub(super) fn add_scope_bindings(
    facts: &mut ModuleImportFacts,
    catalog: &NamespaceCatalog,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let unit = facts.scope.source_unit();
    let mut add_trait = |target| {
        if let ResolvedTarget::Source(source) = target
            && matches!(source.item, SourceItem::Trait(_))
            && let Some(definition) = catalog.source_definition(&source)
        {
            facts.method_traits.insert(definition.clone());
        }
    };
    for name in facts.scope.entries.keys() {
        cancel.check()?;
        for namespace in NameNamespace::ALL {
            if let Some(hit) = catalog
                .scope_hit(&facts.scope, name.as_str(), namespace)
                .hit()
                && let ResolvedTarget::Source(source) = hit.target
            {
                if Some(&source.unit) != unit {
                    facts.foreign_sources.insert(source);
                }
                if namespace == NameNamespace::Type {
                    add_trait(hit.target);
                }
            }
        }
    }
    for directive in &facts.directives {
        cancel.check()?;
        if matches!(&directive.kind, ImportKind::Named { alias: Some(alias) } if alias.as_str() == "_")
        {
            for &target in directive.resolution.targets() {
                add_trait(target);
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PathLookup {
    Name(NameNamespace),
    NamedFields,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ReferencePath<'a>(PathNames<'a>, PathLookup);

impl ReferencePath<'_> {
    fn fingerprint(self, hash: &mut Hasher) {
        let Self(path, lookup) = self;
        hash.update(&[match lookup {
            PathLookup::Name(NameNamespace::Type) => 0,
            PathLookup::Name(NameNamespace::Value) => 1,
            PathLookup::NamedFields => 2,
        }]);
        hash.update(&(path.len() as u64).to_le_bytes());
        for name in path.iter() {
            hash.update(&(name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
        }
    }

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
