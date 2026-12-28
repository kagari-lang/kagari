//! Mutable fixed-point preparation; immutable publication contains no pending edges.

use crate::{
    collections::HashMap,
    hir::item::{Item, function::FunctionKind},
    imports::declared::{DeriveRequest, SourceDeclarations},
    imports::scope::NameTable,
    imports::{
        BindingCandidate, BindingOrigin, LocalName, ModuleGraph, ModuleImportFacts, ModuleNode,
        ModuleOrderError, NamespaceId, ResolvedTarget, SourceDeclRef, SourceItem, SourceUnit,
        bindings::LookupOutcome,
        catalog::{NamespaceCatalog, NamespaceTable},
        participation,
        project::{self, Readers},
        solver::{ImportSolveError, SolvedImports, SolverLimits, SolverWork, solve},
    },
    lower::LoweredModule,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, PackageId},
    observe,
    span::Span,
};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::{FileId, FileSpan},
    package::PackageEnvironment,
};
use kagari_types::{names::NameNamespace, visibility::Visibility};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

impl ModuleGraph {
    /// Builds the source input set's declarations, import fixed point and immutable catalog.
    ///
    /// Seeds declarations once, then solves observed namespace dependencies.
    /// No draft is returned on cancellation, exhaustion or non-convergence.
    pub fn build<'a>(
        sources: impl IntoIterator<Item = &'a LoweredModule>,

        cancel: &CancellationToken,
    ) -> Result<Self, ImportSolveError> {
        Self::build_with_limits(
            sources.into_iter().map(|source| (source, None)),
            &PackageEnvironment::default(),
            cancel,
            None,
            None,
            None,
        )
    }

    /// Each lowering carries its optional canonical request list from Sema.
    /// An installed order permutes authored slots followed by request slots.
    /// An earlier catalog can lend identities for the same lowering and requests.
    /// Compatible revisions can share immutable scopes closed over retained units.
    pub fn build_with_limits<'a>(
        sources: impl IntoIterator<Item = (&'a LoweredModule, Option<&'a Arc<[DeriveRequest]>>)>,
        packages: &PackageEnvironment,
        cancel: &CancellationToken,
        limits: Option<SolverLimits>,
        impl_orders: Option<&HashMap<FileId, Vec<u32>>>,
        prior: Option<&NamespaceCatalog>,
    ) -> Result<Self, ImportSolveError> {
        let (mut units, mut base) = index_modules(sources, packages, impl_orders, prior, cancel)?;

        if let Some(previous) = prior
            && limits.is_none()
            && project::reuse(&units.sources, previous, &mut base, cancel)?
        {
            units.sources.retain(|module| {
                let unit = base.unit_for_lowering(module).expect("indexed module");
                !base.nodes.contains_key(&unit)
            });
            if units.sources.is_empty() {
                return publish(base, Default::default(), cancel).map_err(Into::into);
            }
        } else {
            seed_namespaces(&units.sources, &mut base, cancel)?;
        }
        let solving = observe::span("hir.solve");
        let solved = solve(&units.sources, base, cancel, limits)?;
        drop(solving);
        observe::count("hir.module_visits", solved.work.module_visits);
        observe::count("hir.changed_entries", solved.work.changed_entries);
        observe::count("hir.candidate_work", solved.work.candidate_work);
        Ok(finish_graph(units, solved, cancel)?)
    }

    /// Returns facts for an exact source unit, retaining duplicate logical modules separately.
    pub fn imports_for(&self, unit: &SourceUnit) -> Option<&Arc<ModuleImportFacts>> {
        self.catalog.imports_for_unit(unit)
    }

    /// Finds the representative graph node for a logical identity, or `None` if absent.
    pub fn node(&self, module: &ModuleIdentity) -> Option<&ModuleNode> {
        let unit = self.catalog.modules.get(module)?.first()?;
        self.catalog.nodes.get(unit)
    }

    /// Visits representative nodes in ordered logical-identity order.
    pub fn modules(&self) -> impl ExactSizeIterator<Item = (&ModuleIdentity, &ModuleNode)> {
        self.catalog
            .modules
            .iter()
            .map(|(name, units)| (name, &self.catalog.nodes[&units[0]]))
    }

    /// Collects the root and transitive dependencies in sorted identity order.
    ///
    /// This is not a dependency-before-user topological order; a visited set terminates
    /// cycles. Every visited node must have no import diagnostics.
    ///
    /// # Errors
    ///
    /// Returns a missing-node, invalid-import or cancellation error.
    pub fn reachable_order(
        &self,
        root: &ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Result<Vec<ModuleIdentity>, ModuleOrderError> {
        let _stage = observe::span("hir.reachability");
        let mut reachable = BTreeSet::new();
        let mut pending = vec![root];
        while let Some(module) = pending.pop() {
            cancel.check().map_err(|_| ModuleOrderError::Cancelled)?;
            observe::count("hir.closure_visits", 1);
            if !reachable.insert(module) {
                continue;
            }
            let node = self
                .node(module)
                .ok_or_else(|| ModuleOrderError::Missing(module.clone()))?;
            if !node.imports.diagnostics.is_empty() {
                return Err(ModuleOrderError::InvalidImports(module.clone()));
            }
            pending.extend(node.dependencies());
        }
        observe::count("hir.closure_modules", reachable.len());
        Ok(reachable.into_iter().cloned().collect())
    }
}

struct IndexedModules<'a> {
    sources: Vec<&'a LoweredModule>,
    members: BTreeMap<PackageId, Vec<ModuleIdentity>>,
}

fn index_modules<'a>(
    sources: impl IntoIterator<Item = (&'a LoweredModule, Option<&'a Arc<[DeriveRequest]>>)>,
    packages: &PackageEnvironment,
    impl_orders: Option<&HashMap<FileId, Vec<u32>>>,
    prior: Option<&NamespaceCatalog>,
    cancel: &CancellationToken,
) -> Result<(IndexedModules<'a>, NamespaceCatalog), ImportSolveError> {
    let _stage = observe::span("hir.index");
    let mut sources = sources.into_iter().collect::<Vec<_>>();
    sources.sort_by(|(a, _), (b, _)| {
        a.source
            .module_identity()
            .cmp(b.source.module_identity())
            .then_with(|| a.source.id().cmp(&b.source.id()))
    });
    let mut catalog = NamespaceCatalog::new(packages);
    let mut members = BTreeMap::<_, Vec<_>>::new();
    for &(module, requests) in &sources {
        cancel.check()?;
        let unit = SourceUnit::of(module, catalog.id);
        let identity = module.source.module_identity();
        let order = impl_orders
            .and_then(|orders| orders.get(&unit.file))
            .map(Vec::as_slice);
        // Reordered implementations require fresh identities. The default
        // ordering also needs a fresh inventory after a previous permutation.
        let retained = prior
            .filter(|_| order.is_none())
            .and_then(|old| old.source_declarations(&old.unit_for_lowering(module)?))
            .filter(|previous| !previous.reordered_impls() && previous.shares_requests(requests));
        let records = match retained {
            Some(old) => Arc::clone(old),
            None => Arc::new(SourceDeclarations::collect(
                module, requests, order, cancel,
            )?),
        };
        if catalog.index_unit(unit, records) {
            members
                .entry(identity.package().clone())
                .or_default()
                .push(identity.clone());
        }
    }
    Ok((
        IndexedModules {
            sources: sources.into_iter().map(|(module, _)| module).collect(),
            members,
        },
        catalog,
    ))
}

pub(super) fn seed_namespaces(
    sources: &[&LoweredModule],
    catalog: &mut NamespaceCatalog,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for module in sources {
        if !catalog
            .source_unit(module.source.module_identity())
            .is_some_and(|unit| catalog.namespaces.contains_key(&NamespaceId::Module(unit)))
        {
            add_declarations(catalog, module, cancel)?;
        }
    }
    add_package_prefixes(catalog, sources, cancel)
}

fn finish_graph(
    units: IndexedModules<'_>,
    solved: SolvedImports,
    cancel: &CancellationToken,
) -> Result<ModuleGraph, Cancelled> {
    let IndexedModules { sources, members } = units;
    let SolvedImports {
        mut catalog,
        facts: resolved,
        work: _work,
    } = solved;
    for (module, mut row) in sources.into_iter().zip(resolved) {
        cancel.check()?;
        let facts = Arc::make_mut(&mut row);
        let unit = *facts.scope.source_unit().expect("solved module");
        participation::add_references(module, facts, &catalog, &members, cancel)?;
        // A package hub avoids a quadratic clique. Rootless packages use their
        // first logical module rather than requiring a physical root source.
        let identity = module.source.module_identity();
        let package = &members[identity.package()];
        let hub = &package[0];
        let dependencies = Arc::make_mut(&mut facts.dependencies);
        if identity == hub {
            dependencies.extend_from_slice(&package[1..]);
        } else {
            dependencies.push(hub.clone());
        }
        dependencies.sort();
        dependencies.dedup();
        let derive_hub = catalog
            .source_declarations(&unit)
            .and_then(|declarations| declarations.derived_impls().next())
            .and_then(|(_, request)| members.get(request.protocol.module().package()))
            .map(|core| &core[0]);
        participation::add_scope_bindings(facts, &catalog, derive_hub, cancel)?;
        let units = &catalog.modules[identity];
        if units.len() > 1 {
            facts
                .diagnostics
                .push(Diagnostic::error(DiagnosticKind::DuplicateDeclaration {
                    name: identity.to_string(),
                }));
        }
        catalog.publish_unit(unit, row);
    }
    publish(catalog, _work, cancel)
}

fn publish(
    mut catalog: NamespaceCatalog,
    _work: SolverWork,
    cancel: &CancellationToken,
) -> Result<ModuleGraph, Cancelled> {
    catalog.readers = Readers::collect(&catalog, cancel)?;
    cancel.check()?;
    Ok(ModuleGraph {
        catalog: Arc::new(catalog),
        #[cfg(test)]
        work: _work,
    })
}

pub(super) fn source_location(module: &LoweredModule, span: Option<Span>) -> Option<FileSpan> {
    module.source.span(span?)
}

pub(super) fn candidate(
    unit: &SourceUnit,
    target: Option<ResolvedTarget>,
    origin: BindingOrigin,
    visibility: Visibility,
    location: Option<FileSpan>,
) -> BindingCandidate {
    BindingCandidate {
        resolution: target.map_or(LookupOutcome::Absent, LookupOutcome::Resolved),
        support: Default::default(),
        origin,
        owner: *unit,
        visibility,
        location,
    }
}

fn add_source(
    names: &mut NameTable,
    unit: &SourceUnit,
    name: &str,
    item: SourceItem,
    visibility: Visibility,
    location: Option<FileSpan>,
) {
    if let Some(name) = LocalName::new(name) {
        let source = SourceDeclRef { unit: *unit, item };
        names.add(
            item.namespace(),
            name,
            candidate(
                unit,
                Some(ResolvedTarget::Source(source)),
                BindingOrigin::Declaration(source),
                visibility,
                location,
            ),
        );
    }
}

pub(super) fn add_declarations(
    catalog: &mut NamespaceCatalog,
    module: &LoweredModule,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let unit = catalog
        .unit_for_lowering(module)
        .expect("indexed source module");
    let identity = module.source.module_identity();
    let mut names = NameTable::for_unit(unit);
    for item in &module.module.headers.modules {
        cancel.check()?;
        let children = identity
            .child(&item.name)
            .ok()
            .and_then(|id| catalog.modules.get(&id));
        let targets = children
            .into_iter()
            .flatten()
            .map(|child| Some(ResolvedTarget::Namespace(NamespaceId::Module(*child))))
            .chain(children.is_none().then_some(None));
        if let Some(name) = LocalName::new(&item.name) {
            for target in targets {
                cancel.check()?;
                names.add(
                    NameNamespace::Type,
                    name.clone(),
                    candidate(
                        &unit,
                        target,
                        BindingOrigin::ModuleDeclaration {
                            unit,
                            module: item.id,
                        },
                        item.visibility,
                        source_location(
                            module,
                            Some(module.module.item_site(Item::Module(item.id)).full),
                        ),
                    ),
                );
            }
        }
    }
    add_items(catalog, module, names, cancel)
}

/// Child bindings already refer to the selected units of this graph.
pub(super) fn add_items(
    catalog: &mut NamespaceCatalog,
    module: &LoweredModule,
    mut names: NameTable,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let unit = *names.source_unit().expect("module table");
    let identity = module.source.module_identity();
    for item in &module.module.headers.functions {
        cancel.check()?;
        if item.kind == FunctionKind::User {
            add_source(
                &mut names,
                &unit,
                &item.name,
                SourceItem::Function(item.id),
                item.visibility,
                source_location(
                    module,
                    Some(module.module.item_site(Item::Function(item.id)).full),
                ),
            );
        }
    }
    for item in &module.module.headers.consts {
        cancel.check()?;
        if item.owner.is_none() {
            add_source(
                &mut names,
                &unit,
                &item.name,
                SourceItem::Const(item.id),
                item.visibility,
                source_location(
                    module,
                    Some(module.module.item_site(Item::Const(item.id)).full),
                ),
            );
        }
    }
    for item in &module.module.headers.statics {
        cancel.check()?;
        if item.owner.is_some() {
            continue;
        }
        add_source(
            &mut names,
            &unit,
            &item.name,
            SourceItem::Static(item.id),
            item.visibility,
            source_location(
                module,
                Some(module.module.item_site(Item::Static(item.id)).full),
            ),
        );
    }
    for item in &module.module.headers.structs {
        cancel.check()?;
        let location = source_location(
            module,
            Some(module.module.item_site(Item::Struct(item.id)).full),
        );
        let declaration = SourceItem::Struct(item.id);
        add_source(
            &mut names,
            &unit,
            &item.name,
            declaration,
            item.visibility,
            location,
        );
        if item.is_unit
            && let Some(name) = LocalName::new(&item.name)
        {
            let source = SourceDeclRef {
                unit,
                item: declaration,
            };
            names.add(
                NameNamespace::Value,
                name,
                candidate(
                    &unit,
                    Some(ResolvedTarget::UnitConstructor(source)),
                    BindingOrigin::Declaration(source),
                    item.visibility,
                    location,
                ),
            );
        }
    }
    for item in &module.module.headers.enums {
        cancel.check()?;
        add_source(
            &mut names,
            &unit,
            &item.name,
            SourceItem::Enum(item.id),
            item.visibility,
            source_location(
                module,
                Some(module.module.item_site(Item::Enum(item.id)).full),
            ),
        );
    }
    for item in &module.module.headers.native_types {
        cancel.check()?;
        add_source(
            &mut names,
            &unit,
            &item.name,
            SourceItem::NativeType(item.id),
            item.visibility,
            source_location(
                module,
                Some(module.module.item_site(Item::NativeType(item.id)).full),
            ),
        );
    }
    for item in &module.module.headers.type_aliases {
        cancel.check()?;
        add_source(
            &mut names,
            &unit,
            &item.name,
            SourceItem::TypeAlias(item.id),
            item.visibility,
            source_location(
                module,
                Some(module.module.item_site(Item::TypeAlias(item.id)).full),
            ),
        );
    }
    for item in &module.module.headers.traits {
        cancel.check()?;
        add_source(
            &mut names,
            &unit,
            &item.name,
            SourceItem::Trait(item.id),
            item.visibility,
            source_location(
                module,
                Some(module.module.item_site(Item::Trait(item.id)).full),
            ),
        );
    }
    let mut associated = BTreeMap::<String, (SourceItem, Visibility, NameTable)>::new();
    for item in &module.module.headers.structs {
        cancel.check()?;
        associated.insert(
            item.name.clone(),
            (
                SourceItem::Struct(item.id),
                item.visibility,
                NameTable::default(),
            ),
        );
    }
    for item in &module.module.headers.native_types {
        cancel.check()?;
        associated.insert(
            item.name.clone(),
            (
                SourceItem::NativeType(item.id),
                item.visibility,
                NameTable::default(),
            ),
        );
    }
    for item in &module.module.headers.enums {
        cancel.check()?;
        let mut table = NameTable::default();
        for variant in &item.variants {
            add_source(
                &mut table,
                &unit,
                &variant.name,
                SourceItem::Variant(variant.id),
                item.visibility,
                source_location(
                    module,
                    Some(module.module.variant_site(variant.id).name_or_full()),
                ),
            );
        }
        associated.insert(
            item.name.clone(),
            (SourceItem::Enum(item.id), item.visibility, table),
        );
    }
    for implementation in &module.module.headers.impls {
        cancel.check()?;
        if implementation.trait_ref.is_some() {
            continue;
        }
        let Some(reference) = implementation.for_type else {
            continue;
        };
        let Some(name) = module
            .module
            .type_ref(reference)
            .kind
            .path()
            .and_then(|path| path.single_name())
        else {
            continue;
        };
        let Some((_, _, table)) = associated.get_mut(name) else {
            continue;
        };
        for method in &implementation.methods {
            let Some(function) = module
                .module
                .headers
                .functions
                .get(method.function.index())
                .filter(|function| function.id == method.function)
            else {
                continue;
            };
            add_source(
                table,
                &unit,
                &method.name,
                SourceItem::Function(function.id),
                function.visibility,
                source_location(
                    module,
                    Some(module.module.item_site(Item::Function(function.id)).full),
                ),
            );
        }
    }
    for (_, (item, _, table)) in associated {
        catalog.namespaces.insert_mut(
            NamespaceId::Associated(SourceDeclRef { unit, item }),
            NamespaceTable {
                owner: identity.clone(),
                names: Arc::new(table),
                glob_allowed: matches!(item, SourceItem::Enum(_)),
            },
        );
    }
    for entry in names
        .entries
        .values_mut()
        .flat_map(|slots| Arc::make_mut(slots).values_mut())
    {
        entry
            .strong
            .sort_by_key(|candidate| candidate.location.map_or(0, |span| span.range.start));
    }
    catalog.namespaces.insert_mut(
        NamespaceId::Module(unit),
        NamespaceTable {
            owner: identity.clone(),
            names: Arc::new(names),
            glob_allowed: true,
        },
    );
    Ok(())
}

fn add_package_prefixes(
    catalog: &mut NamespaceCatalog,
    sources: &[&LoweredModule],
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for module in sources {
        let unit = catalog
            .unit_for_lowering(module)
            .expect("indexed source module");
        let portable = module.source.module_identity();
        for (len, component) in portable.segments().enumerate() {
            cancel.check()?;
            let identity =
                ModuleIdentity::new(portable.package().clone(), portable.segments().take(len))
                    .expect("source module prefix");
            let namespace = match catalog.modules.get(&identity).map(Vec::as_slice) {
                Some([parent]) => NamespaceId::Module(*parent),
                Some(_) => continue,
                None => catalog.install_prefix(&identity, unit),
            };
            let child = identity.child(component).expect("source module child");
            let target =
                if let Some(first) = catalog.modules.get(&child).and_then(|units| units.first()) {
                    NamespaceId::Module(*first)
                } else {
                    catalog.install_prefix(&child, unit)
                };
            if !catalog.namespaces.contains_key(&namespace) {
                catalog.namespaces.insert_mut(
                    namespace,
                    NamespaceTable {
                        owner: identity,
                        names: Arc::new(NameTable::default()),
                        glob_allowed: true,
                    },
                );
            }
            let table = catalog
                .namespaces
                .get_mut(&namespace)
                .expect("seeded prefix");
            if table
                .names
                .candidates(component, NameNamespace::Type)
                .is_none()
            {
                let names = Arc::make_mut(&mut table.names);
                let name = LocalName::new(component).expect("installed module component");
                names.add(
                    NameNamespace::Type,
                    name,
                    candidate(
                        &unit,
                        Some(ResolvedTarget::Namespace(target)),
                        BindingOrigin::Package(portable.package().clone()),
                        Visibility::Public,
                        None,
                    ),
                );
            }
        }
    }
    Ok(())
}
