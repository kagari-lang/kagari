//! Finish program edges after import precedence and re-exports have settled.
use crate::{
    hir::{
        expr::ExprKind,
        pattern::{PatternBound, PatternKind},
        place::PlaceKind,
        ty::TypeKind,
    },
    imports::{
        BindingOrigin, ModuleImportFacts, NamespaceId, ResolvedTarget, catalog::NamespaceCatalog,
    },
    lower::LoweredModule,
    resolver::resolved::lookup_named_fields,
};
use kagari_common::{
    cancellation::{CancellationToken, Cancelled},
    identity::{PackageId, table::module::ModuleHandle},
};
use kagari_types::declaration::names::NameNamespace;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn add_references(
    module: &LoweredModule,
    facts: &mut ModuleImportFacts,
    catalog: &NamespaceCatalog,
    members: &BTreeMap<PackageId, Vec<ModuleHandle>>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    // A rootless package has a namespace but no physical root node.
    for target in facts.directives.iter().flat_map(|d| d.resolution.targets()) {
        if let ResolvedTarget::Namespace(NamespaceId::InstalledPrefix(prefix)) = target {
            facts
                .dependencies
                .push(members[&catalog.identity(*prefix).package][0]);
        }
    }
    for (path, lookup) in qualified_paths(module, cancel)? {
        cancel.check()?;
        let mut hit = match lookup {
            PathLookup::Name(namespace) => catalog
                .lookup_name(&facts.scope, path, namespace, cancel)?
                .hit(),
            PathLookup::NamedFields => lookup_named_fields(
                |namespace| catalog.resolve_name(&facts.scope, path, namespace, cancel),
                |hit| hit.target.resolved(None),
            ),
        };
        // Associated members are selected by type checking, not the namespace catalog.
        if hit.is_none()
            && let Some((owner, _)) = path.rsplit_once("::")
        {
            hit = catalog
                .lookup_name(&facts.scope, owner, NameNamespace::Type, cancel)?
                .hit()
                .filter(|hit| matches!(hit.target, ResolvedTarget::Source(_)));
        }
        if let Some(hit) = hit {
            for origin in hit.via {
                if let BindingOrigin::Package(package) = origin
                    && package != module.source.module_identity().package
                {
                    facts.dependencies.push(members[&package][0]);
                }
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

fn qualified_paths<'a>(
    module: &'a LoweredModule,
    cancel: &CancellationToken,
) -> Result<BTreeSet<(&'a str, PathLookup)>, Cancelled> {
    let mut paths = BTreeSet::new();
    let mut record = |name: &'a str, category| {
        if name.contains("::") {
            paths.insert((name, category));
        }
    };
    let nodes = &module.module.nodes;
    for (_, ty) in nodes.types() {
        cancel.check()?;
        if let TypeKind::Named(name) | TypeKind::Generic { name, .. } = &ty.kind {
            record(name, PathLookup::Name(NameNamespace::Type));
        }
    }
    for (_, expr) in nodes.expressions() {
        cancel.check()?;
        match &expr.kind {
            ExprKind::Name { name, .. } => record(name, PathLookup::Name(NameNamespace::Value)),
            ExprKind::StructInit { path, .. } => record(path, PathLookup::NamedFields),
            _ => {}
        }
    }
    for (_, place) in nodes.places() {
        cancel.check()?;
        if let PlaceKind::Name(path) = &place.kind {
            record(path, PathLookup::Name(NameNamespace::Value));
        }
    }
    for (_, pattern) in nodes.patterns() {
        cancel.check()?;
        match &pattern.kind {
            PatternKind::Struct { path, .. } => record(path, PathLookup::NamedFields),
            PatternKind::EnumVariant { path, .. } => {
                record(path, PathLookup::Name(NameNamespace::Value))
            }
            PatternKind::Range { start, end, .. } => {
                for bound in [start, end] {
                    if let PatternBound::Path(path) = bound {
                        record(path, PathLookup::Name(NameNamespace::Value));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(paths)
}
