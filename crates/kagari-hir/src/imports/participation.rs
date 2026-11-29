//! Finish program edges after import precedence and re-exports have settled.
use crate::{
    hir::{
        expr::ExprKind,
        pattern::{PatternBound, PatternKind},
        place::PlaceKind,
        ty::{DefinitionExposure, TypeKind},
    },
    imports::{
        BindingOrigin, ModuleImportFacts, NamespaceId, ResolvedTarget, catalog::NamespaceCatalog,
    },
    lower::LoweredModule,
    resolver::resolved::lookup_named_fields,
};
use kagari_common::{
    cancellation::{CancellationToken, Cancelled},
    identity::{
        PackageId,
        table::{DefinitionId, module::ModuleHandle},
    },
};
use kagari_types::declaration::names::NameNamespace;
use std::{
    collections::{BTreeMap, BTreeSet},
    iter,
};

pub(super) fn add_references(
    module: &LoweredModule,
    facts: &mut ModuleImportFacts,
    catalog: &NamespaceCatalog,
    members: &BTreeMap<PackageId, Vec<ModuleHandle>>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    // A rootless declaration package has a namespace but no physical root node.
    for target in facts.directives.iter().flat_map(|d| d.resolution.targets()) {
        if let ResolvedTarget::Namespace(NamespaceId::InstalledPrefix(prefix)) = target {
            facts
                .dependencies
                .push(members[&catalog.identity(*prefix).package][0]);
        }
    }
    let references = references(module, cancel)?;
    for (path, lookup) in references.paths {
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
    // Default registration edges already include the packages used by exact
    // references. A replacement scope can instead expose them by alias only.
    if references.exact.is_empty() {
        return Ok(());
    }
    let importer = facts.scope.source_unit().expect("source unit").module;
    let linked: BTreeSet<_> = facts
        .dependencies
        .iter()
        .map(|m| &catalog.identity(*m).package)
        .chain(iter::once(&module.source.module_identity().package))
        .collect();
    let scope = catalog
        .environment
        .scope(module.source.module_identity())
        .expect("module scope");
    if scope
        .packages
        .dependency_aliases
        .values()
        .all(|package| linked.contains(package))
    {
        return Ok(());
    }
    let mut seen = BTreeSet::new();
    for (declaration, exposure) in references.exact {
        cancel.check()?;
        if (exposure.is_some() || seen.insert(declaration))
            && let Some(owner) =
                catalog.referenced_exposure(importer, declaration, exposure, cancel)?
            && !linked.contains(&catalog.identity(owner).package)
        {
            facts.dependencies.push(owner);
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PathLookup {
    Name(NameNamespace),
    NamedFields,
}

struct References<'a> {
    paths: BTreeSet<(&'a str, PathLookup)>,
    exact: Vec<(DefinitionId, Option<&'a DefinitionExposure>)>,
}

fn references<'a>(
    module: &'a LoweredModule,
    cancel: &CancellationToken,
) -> Result<References<'a>, Cancelled> {
    let mut exact = Vec::new();
    let mut paths = BTreeSet::new();
    let mut record = |name: &'a str, category| {
        if name.contains("::") {
            paths.insert((name, category));
        }
    };
    let nodes = &module.module.nodes;
    for (_, ty) in nodes.types() {
        cancel.check()?;
        match &ty.kind {
            TypeKind::Named(name) | TypeKind::Generic { name, .. } => {
                record(name, PathLookup::Name(NameNamespace::Type))
            }
            TypeKind::Definition {
                declaration,
                exposure,
                ..
            } => exact.push((*declaration, exposure.as_ref())),
            _ => {}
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
    Ok(References { paths, exact })
}
