//! Finish program edges after import precedence and re-exports have settled.
use crate::{
    hir::{
        nodes::qualified_paths::{ImplicitTypes, PathRole},
        path::PathNames,
    },
    imports::scope::{NameTable, lookup_named_fields},
    imports::{
        BindingOrigin, ImportKind, ModuleImportFacts, NamespaceId, ResolvedTarget, SourceDeclRef,
        SourceItem,
        catalog::{LookupHit, NamespaceCatalog, Reads},
    },
    lower::LoweredModule,
};
use blake3::Hasher;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, PackageId},
};
use kagari_types::{language::binding, names::NameNamespace, range::RangeKind};
use std::{cell::RefCell, collections::BTreeMap, sync::Arc};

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
            Arc::make_mut(&mut facts.dependencies).push(hub.clone());
        }
    }
    let (implicit, paths) = references(module, cancel)?;
    let mut reads = Reads::default();
    for kind in RangeKind::ALL {
        if implicit.ranges & (1 << kind as u8) == 0 {
            continue;
        }
        let id = binding::range_declaration(kind);
        // Record the owner even on a miss so that installing it retries this lookup.
        reads
            .entry(id.module().clone())
            .or_default()
            .insert(kind.name().to_owned());
        if let Some(source) = catalog.source_item(&id)
            && Some(&source.unit) != facts.scope.source_unit()
        {
            // Implicit range syntax needs the declaration without selecting a visible name.
            facts.foreign_sources.entry(source).or_default();
            Arc::make_mut(&mut facts.dependencies).push(id.module().clone());
        }
    }
    if implicit.future {
        reads
            .entry(binding::future_declaration().module().clone())
            .or_default()
            .clear();
    }
    let reads = RefCell::new(reads);
    // Async introduces a nominal return type without a written path. Require an
    // actual source unit, not a retained identity or a namespace prefix.
    if implicit.future
        && let Some(unit) =
            catalog.language_native_source(&binding::future_declaration(), cancel)?
    {
        Arc::make_mut(&mut facts.dependencies).extend(catalog.module_for_unit(&unit).cloned());
    }
    facts.participation_fingerprint = fingerprint(implicit, paths, cancel, |path| {
        if let Some(hit) = path.lookup(catalog, &facts.scope, &reads, cancel)? {
            if let Some(source) = hit.target.source()
                && Some(&source.unit) != facts.scope.source_unit()
            {
                facts.foreign_sources.entry(*source).or_default()[hit.namespace] = true;
            }
            for origin in hit.via {
                if let BindingOrigin::Package(package) = origin
                    && &package != module.source.module_identity().package()
                {
                    Arc::make_mut(&mut facts.dependencies).push(members[&package][0].clone());
                }
            }
        }
        Ok(())
    })?;
    facts.reference_reads = Arc::new(reads.into_inner());
    Ok(())
}

impl LoweredModule {
    /// Compare all executable inputs to package participation. The caller
    /// separately proves identical declarations, imports and package scopes.
    pub(super) fn same_references(
        &self,
        other: &Self,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let (before, mut left) = references(self, cancel)?;
        let (after, mut right) = references(other, cancel)?;
        if before != after {
            return Ok(false);
        }
        loop {
            cancel.check()?;
            match (left.next(), right.next()) {
                (None, None) => return Ok(true),
                (Some(a), Some(b)) if a == b => {}
                _ => return Ok(false),
            }
        }
    }
}

pub(super) fn reference_fingerprint(
    module: &LoweredModule,
    cancel: &CancellationToken,
) -> Result<[u8; 32], Cancelled> {
    let (implicit, paths) = references(module, cancel)?;
    fingerprint(implicit, paths, cancel, |_| Ok(()))
}

fn references<'a>(
    module: &'a LoweredModule,
    cancel: &CancellationToken,
) -> Result<(ImplicitTypes, impl Iterator<Item = ReferencePath<'a>>), Cancelled> {
    let (mut implicit, paths) = module.module.nodes.qualified_paths(cancel)?;
    if !implicit.future {
        for function in &module.module.headers.functions {
            cancel.check()?;
            if function.is_async {
                implicit.future = true;
                break;
            }
        }
    }
    Ok((
        implicit,
        paths.map(|(path, role)| ReferencePath(path, role)),
    ))
}

fn fingerprint<'a>(
    implicit: ImplicitTypes,
    paths: impl Iterator<Item = ReferencePath<'a>>,
    cancel: &CancellationToken,
    mut visit: impl FnMut(ReferencePath<'a>) -> Result<(), Cancelled>,
) -> Result<[u8; 32], Cancelled> {
    let mut hash = Hasher::new_derive_key("kagari hir import participation v1");
    hash.update(&[u8::from(implicit.future), implicit.ranges]);
    for path in paths {
        cancel.check()?;
        path.fingerprint(&mut hash);
        visit(path)?;
    }
    Ok(*hash.finalize().as_bytes())
}

/// Finish the sorted dependencies and retain declarations and lexical method traits.
pub(super) fn add_scope_bindings(
    facts: &mut ModuleImportFacts,
    catalog: &NamespaceCatalog,
    derive_hub: Option<&ModuleIdentity>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let unit = facts.scope.source_unit();
    let mut add_trait = |source: &SourceDeclRef| {
        if matches!(source.item, SourceItem::Trait(_))
            && let Some(definition) = catalog.source_definition(source)
        {
            facts.method_traits.insert(definition.clone());
        }
    };
    for name in facts.scope.entries.keys() {
        cancel.check()?;
        for namespace in NameNamespace::ALL {
            let selected =
                catalog.select_scope(&facts.scope, name.as_str(), namespace, |outcome, _| {
                    outcome.target().and_then(ResolvedTarget::source).copied()
                });
            if let Some(source) = selected {
                if Some(&source.unit) != unit {
                    facts.foreign_sources.entry(source).or_default()[namespace] = true;
                }
                if namespace == NameNamespace::Type {
                    add_trait(&source);
                }
            }
        }
    }
    for directive in &facts.directives {
        cancel.check()?;
        if matches!(&directive.kind, ImportKind::Named { alias: Some(alias) } if alias.as_str() == "_")
        {
            for source in directive
                .resolution
                .targets()
                .filter_map(ResolvedTarget::source)
            {
                add_trait(source);
            }
        }
    }
    // Any module in Core reaches the whole package, including anonymous imports.
    if let Some(hub) = derive_hub
        && let Err(index) = package_dependency(facts, hub.package())
        && !references_package(facts, catalog, hub.package(), cancel)?
    {
        Arc::make_mut(&mut facts.dependencies).insert(index, hub.clone());
    }
    Ok(())
}

/// Find a package edge or its insertion point in the sorted dependency list.
pub(super) fn package_dependency(
    facts: &ModuleImportFacts,
    package: &PackageId,
) -> Result<usize, usize> {
    facts
        .dependencies
        .binary_search_by(|dependency| dependency.package().cmp(package))
}

/// Both lexical bindings and qualified paths can reach a package via a
/// re-export. Neither needs a second edge for an implicit protocol.
pub(super) fn references_package(
    facts: &ModuleImportFacts,
    catalog: &NamespaceCatalog,
    package: &PackageId,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    for source in facts.foreign_sources() {
        cancel.check()?;
        if catalog
            .module_for_unit(&source.unit)
            .is_some_and(|owner| owner.package() == package)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ReferencePath<'a>(PathNames<'a>, PathRole);

impl ReferencePath<'_> {
    fn fingerprint(self, hash: &mut Hasher) {
        let Self(path, lookup) = self;
        hash.update(&[match lookup {
            PathRole::Name(NameNamespace::Type) => 0,
            PathRole::Name(NameNamespace::Value) => 1,
            PathRole::NamedFields => 2,
            PathRole::AbsoluteValue => 3,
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
        reads: &RefCell<Reads>,
        cancel: &CancellationToken,
    ) -> Result<Option<LookupHit>, Cancelled> {
        let Self(path, lookup) = self;
        let hit = match lookup {
            PathRole::AbsoluteValue => {
                return Ok(catalog
                    .lookup_absolute_recording(
                        scope,
                        path,
                        NameNamespace::Value,
                        Some(reads),
                        cancel,
                    )?
                    .hit());
            }
            PathRole::Name(namespace) => catalog
                .lookup_path_recording(scope, path, namespace, Some(reads), cancel)?
                .hit(),
            PathRole::NamedFields => lookup_named_fields(
                |namespace| {
                    catalog
                        .lookup_path_recording(scope, path, namespace, Some(reads), cancel)
                        .ok()?
                        .hit()
                },
                |hit| matches!(hit.target, ResolvedTarget::Source(source) if matches!(source.item, SourceItem::Variant(_))),
            ),
        };
        if hit.is_some() {
            return Ok(hit);
        }
        // Associated members are selected by type checking, not the namespace catalog.
        let owner = catalog.lookup_path_recording(
            scope,
            path.qualifier(),
            NameNamespace::Type,
            Some(reads),
            cancel,
        )?;
        Ok(owner
            .hit()
            .filter(|hit| matches!(hit.target, ResolvedTarget::Source(_))))
    }
}
