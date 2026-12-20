//! Finish program edges after import precedence and re-exports have settled.
use crate::{
    hir::{nodes::qualified_paths::PathRole, path::PathNames},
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
use std::collections::BTreeMap;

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
    let (constructs_future, paths) = references(module, cancel)?;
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
    facts.participation_fingerprint = fingerprint(constructs_future, paths, cancel, |path| {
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
        Ok(())
    })?;
    Ok(())
}

pub(super) fn reference_fingerprint(
    module: &LoweredModule,
    cancel: &CancellationToken,
) -> Result<[u8; 32], Cancelled> {
    let (future, paths) = references(module, cancel)?;
    fingerprint(future, paths, cancel, |_| Ok(()))
}

fn references<'a>(
    module: &'a LoweredModule,
    cancel: &CancellationToken,
) -> Result<(bool, impl Iterator<Item = ReferencePath<'a>>), Cancelled> {
    let (mut constructs_future, paths) = module.module.nodes.qualified_paths(cancel)?;
    if !constructs_future {
        for function in &module.module.headers.functions {
            cancel.check()?;
            if function.is_async {
                constructs_future = true;
                break;
            }
        }
    }
    Ok((
        constructs_future,
        paths.map(|(path, role)| ReferencePath(path, role)),
    ))
}

fn fingerprint<'a>(
    constructs_future: bool,
    paths: impl Iterator<Item = ReferencePath<'a>>,
    cancel: &CancellationToken,
    mut visit: impl FnMut(ReferencePath<'a>) -> Result<(), Cancelled>,
) -> Result<[u8; 32], Cancelled> {
    let mut hash = Hasher::new_derive_key("kagari hir import participation v1");
    hash.update(&[u8::from(constructs_future)]);
    for path in paths {
        cancel.check()?;
        path.fingerprint(&mut hash);
        visit(path)?;
    }
    Ok(*hash.finalize().as_bytes())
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

#[derive(Clone, Copy)]
struct ReferencePath<'a>(PathNames<'a>, PathRole);

impl ReferencePath<'_> {
    fn fingerprint(self, hash: &mut Hasher) {
        let Self(path, lookup) = self;
        hash.update(&[match lookup {
            PathRole::Name(NameNamespace::Type) => 0,
            PathRole::Name(NameNamespace::Value) => 1,
            PathRole::NamedFields => 2,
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
            PathRole::Name(namespace) => catalog.lookup_path(scope, path, namespace, cancel)?.hit(),
            PathRole::NamedFields => lookup_named_fields(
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
