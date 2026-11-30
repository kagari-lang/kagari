//! Mutable fixed-point preparation; immutable publication contains no pending edges.

use crate::{
    collections::HashMap,
    hir::{item::function::FunctionKind, ty::TypeKind},
    imports::{
        BindingCandidate, BindingOrigin, LocalName, ModuleGraph, ModuleImportFacts, ModuleNode,
        ModuleOrderError, NamespaceId, ResolvedTarget, SourceDeclRef, SourceItem, SourceUnit,
        bindings::LookupOutcome,
        catalog::{NamespaceCatalog, NamespaceTable},
        environment::ImportEnvironment,
        participation,
        solver::{ImportSolveError, SolvedImports, SolverLimits, solve},
    },
    lower::LoweredModule,
    resolver::table::NameTable,
};
use kagari_common::{
    cancellation::{CancellationToken, Cancelled},
    identity::{PackageId, map::DefinitionContext, table::module::ModuleHandle},
    span::Span,
};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::FileSpan,
    package::PackageEnvironment,
    source::SourceFile,
};
use kagari_types::{declaration::names::NameNamespace, visibility::Visibility};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

impl ModuleGraph {
    /// Builds the source input set's declarations, import fixed point and immutable catalog.
    ///
    /// Seeds declarations once, then solves observed namespace dependencies.
    /// No draft is returned on cancellation, exhaustion or non-convergence.
    pub(crate) fn build<'a>(
        sources: impl IntoIterator<Item = &'a LoweredModule>,
        definitions: &DefinitionContext,
        cancel: &CancellationToken,
    ) -> Result<Self, ImportSolveError> {
        Self::build_with_limits(
            sources,
            definitions,
            &PackageEnvironment::default(),
            &[],
            cancel,
            None,
        )
    }

    pub(crate) fn build_with_limits<'a>(
        sources: impl IntoIterator<Item = &'a LoweredModule>,
        definitions: &DefinitionContext,
        packages: &PackageEnvironment,
        bundled: &[Arc<SourceFile>],
        cancel: &CancellationToken,
        limits: Option<SolverLimits>,
    ) -> Result<Self, ImportSolveError> {
        let (units, mut base) = index_modules(sources, definitions, packages, cancel)?;
        base.seed_bundled_imports(&units.sources, bundled, &units.members, cancel)?;
        build_graph(units, base, cancel, limits)
    }

    /// Temporary entry point for structured declarations and their published scopes.
    pub(crate) fn build_with_environment<'a>(
        sources: impl IntoIterator<Item = &'a LoweredModule>,
        definitions: &DefinitionContext,
        packages: &PackageEnvironment,
        environment: &ImportEnvironment,
        cancel: &CancellationToken,
        limits: Option<SolverLimits>,
    ) -> Result<Self, ImportSolveError> {
        cancel.check()?;
        if packages.standard_library_enabled() {
            return Err(ImportSolveError::Packages(
                "source standard-library selection cannot be combined with legacy import scopes"
                    .into(),
            ));
        }
        let (units, mut base) = index_modules(sources, definitions, packages, cancel)?;
        environment.install(&units.order, definitions, &mut base, cancel)?;
        build_graph(units, base, cancel, limits)
    }

    /// Returns facts for an exact source unit, retaining duplicate logical modules separately.
    pub(crate) fn imports_for(&self, unit: &SourceUnit) -> Option<&Arc<ModuleImportFacts>> {
        self.source_facts.get(unit)
    }

    /// Finds the representative graph node for a logical identity, or `None` if absent.
    pub fn node(&self, module: &ModuleHandle) -> Option<&ModuleNode> {
        self.nodes.get(module)
    }

    /// Visits representative nodes in ordered logical-identity order.
    pub fn modules(&self) -> impl Iterator<Item = (&ModuleHandle, &ModuleNode)> {
        self.order
            .iter()
            .map(|module| (module, &self.nodes[module]))
    }

    /// Collects the root and transitive dependencies in sorted identity order.
    ///
    /// This is not a dependency-before-user topological order; a visited set terminates
    /// cycles. Every visited node must have no import diagnostics.
    ///
    /// # Errors
    ///
    /// Returns a missing-node, foreign/later identity, invalid-import or cancellation error.
    pub fn reachable_order(
        &self,
        root: &ModuleHandle,
        cancel: &CancellationToken,
    ) -> Result<Vec<ModuleHandle>, ModuleOrderError> {
        if !self.nodes.contains_key(root) {
            return Err(ModuleOrderError::Missing(
                self.catalog
                    .definitions
                    .module_identity(*root)
                    .map_err(ModuleOrderError::Identity)?
                    .clone(),
            ));
        }
        let mut reachable = BTreeSet::new();
        let mut pending = vec![*root];
        while let Some(module) = pending.pop() {
            cancel.check().map_err(|_| ModuleOrderError::Cancelled)?;
            if !reachable.insert(module) {
                continue;
            }
            let node = self
                .nodes
                .get(&module)
                .ok_or_else(|| ModuleOrderError::Missing(self.catalog.identity(module).clone()))?;
            if !node.imports.diagnostics.is_empty() {
                return Err(ModuleOrderError::InvalidImports(
                    self.catalog.identity(module).clone(),
                ));
            }
            pending.extend(node.dependencies().iter().cloned());
        }
        let mut order = reachable.into_iter().collect::<Vec<_>>();
        order.sort_by(|a, b| self.catalog.identity(*a).cmp(self.catalog.identity(*b)));
        Ok(order)
    }
}

struct IndexedModules<'a> {
    sources: Vec<&'a LoweredModule>,
    order: Vec<ModuleHandle>,
    members: BTreeMap<PackageId, Vec<ModuleHandle>>,
}

fn index_modules<'a>(
    sources: impl IntoIterator<Item = &'a LoweredModule>,
    definitions: &DefinitionContext,
    packages: &PackageEnvironment,
    cancel: &CancellationToken,
) -> Result<(IndexedModules<'a>, NamespaceCatalog), ImportSolveError> {
    let mut sources = sources.into_iter().collect::<Vec<_>>();
    sources.sort_by(|a, b| {
        a.source
            .module_identity()
            .cmp(b.source.module_identity())
            .then_with(|| a.source.id().cmp(&b.source.id()))
    });
    for module in &sources {
        cancel.check()?;
        definitions.intern_module(module.source.module_identity())?;
    }
    let table = definitions.snapshot();
    let mut modules = BTreeMap::<_, Vec<_>>::new();
    let mut order = Vec::new();
    let mut members = BTreeMap::<_, Vec<_>>::new();
    for module in &sources {
        cancel.check()?;
        let unit = SourceUnit::of(module, &table);
        let units = modules.entry(unit.module).or_default();
        if units.is_empty() {
            order.push(unit.module);
            members
                .entry(module.source.module_identity().package.clone())
                .or_default()
                .push(unit.module);
        }
        units.push(unit);
    }
    Ok((
        IndexedModules {
            sources,
            order,
            members,
        },
        NamespaceCatalog::new(table, modules, packages),
    ))
}

fn build_graph(
    units: IndexedModules<'_>,
    mut base: NamespaceCatalog,
    cancel: &CancellationToken,
    limits: Option<SolverLimits>,
) -> Result<ModuleGraph, ImportSolveError> {
    seed_namespaces(&units.sources, &mut base, cancel)?;
    let solved = solve(&units.sources, base, cancel, limits)?;
    Ok(finish_graph(units, solved, cancel)?)
}

fn seed_namespaces(
    sources: &[&LoweredModule],
    catalog: &mut NamespaceCatalog,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for module in sources {
        add_declarations(catalog, module, cancel)?;
    }
    add_package_prefixes(catalog, sources, cancel)
}

fn finish_graph(
    units: IndexedModules<'_>,
    solved: SolvedImports,
    cancel: &CancellationToken,
) -> Result<ModuleGraph, Cancelled> {
    let IndexedModules {
        sources,
        order,
        members,
    } = units;
    let SolvedImports {
        catalog,
        facts: mut resolved,
        work: _work,
    } = solved;
    let mut nodes = BTreeMap::new();
    let mut source_facts = HashMap::default();
    for module in sources {
        cancel.check()?;
        let unit = SourceUnit::of(module, &catalog.definitions);
        let mut facts = resolved.remove(&unit).expect("solved module");
        participation::add_references(module, &mut facts, &catalog, &members, cancel)?;
        // A package hub avoids a quadratic clique. Rootless packages use their
        // first logical module rather than requiring a physical root source.
        let package = &members[&catalog.identity(unit.module).package];
        let hub = package[0];
        if unit.module == hub {
            facts.dependencies.extend_from_slice(&package[1..]);
        } else {
            facts.dependencies.push(hub);
        }
        facts
            .dependencies
            .sort_by(|a, b| catalog.identity(*a).cmp(catalog.identity(*b)));
        facts.dependencies.dedup();
        let units = &catalog.modules[&unit.module];
        if units.len() > 1 {
            facts.diagnostics.push(
                Diagnostic::error(DiagnosticKind::DuplicateDeclaration {
                    name: catalog.identity(unit.module).to_string(),
                })
                .with_span(Span::default()),
            );
        }
        let facts = Arc::new(facts);
        if unit == units[0] {
            nodes.insert(
                unit.module,
                ModuleNode {
                    file: unit.file,
                    revision: unit.revision,
                    imports: facts.clone(),
                },
            );
        }
        source_facts.insert(unit, facts);
    }
    cancel.check()?;
    Ok(ModuleGraph {
        nodes,
        order,
        source_facts,
        catalog: Arc::new(catalog),
        #[cfg(test)]
        work: _work,
    })
}

pub(super) fn source_location(module: &LoweredModule, span: Option<Span>) -> Option<FileSpan> {
    module.source_surface()?.span(span?)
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
        owner: unit.module,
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

fn add_declarations(
    catalog: &mut NamespaceCatalog,
    module: &LoweredModule,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let unit = SourceUnit::of(module, &catalog.definitions);
    let mut names = NameTable::for_unit(unit);
    for item in &module.module.functions {
        cancel.check()?;
        if item.kind == FunctionKind::User {
            add_source(
                &mut names,
                &unit,
                &item.name,
                SourceItem::Function(item.id),
                item.visibility,
                source_location(module, item.origin.source_span()),
            );
        }
    }
    for item in &module.module.consts {
        cancel.check()?;
        if item.owner.is_none() {
            add_source(
                &mut names,
                &unit,
                &item.name,
                SourceItem::Const(item.id),
                item.visibility,
                source_location(module, item.origin.source_span()),
            );
        }
    }
    for item in &module.module.statics {
        cancel.check()?;
        add_source(
            &mut names,
            &unit,
            &item.name,
            SourceItem::Static(item.id),
            item.visibility,
            source_location(module, item.origin.source_span()),
        );
    }
    for item in &module.module.structs {
        cancel.check()?;
        add_source(
            &mut names,
            &unit,
            &item.name,
            SourceItem::Struct(item.id),
            item.visibility,
            source_location(module, item.origin.source_span()),
        );
    }
    for item in &module.module.enums {
        cancel.check()?;
        add_source(
            &mut names,
            &unit,
            &item.name,
            SourceItem::Enum(item.id),
            item.visibility,
            source_location(module, item.origin.source_span()),
        );
    }
    for item in &module.module.native_types {
        cancel.check()?;
        add_source(
            &mut names,
            &unit,
            &item.name,
            SourceItem::NativeType(item.id),
            item.visibility,
            source_location(module, item.origin.source_span()),
        );
    }
    for item in &module.module.type_aliases {
        cancel.check()?;
        add_source(
            &mut names,
            &unit,
            &item.name,
            SourceItem::TypeAlias(item.id),
            item.visibility,
            source_location(module, item.origin.source_span()),
        );
    }
    for item in &module.module.traits {
        cancel.check()?;
        add_source(
            &mut names,
            &unit,
            &item.name,
            SourceItem::Trait(item.id),
            item.visibility,
            source_location(module, item.origin.source_span()),
        );
    }
    for item in &module.module.modules {
        cancel.check()?;
        let child = catalog.definitions.module_child(unit.module, &item.name);
        let targets = child
            .and_then(|identity| catalog.modules.get(&identity))
            .map_or_else(
                || vec![None],
                |units| {
                    units
                        .iter()
                        .map(|child| Some(ResolvedTarget::Namespace(NamespaceId::Module(*child))))
                        .collect()
                },
            );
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
                        source_location(module, item.origin.source_span()),
                    ),
                );
            }
        }
    }
    let mut associated = BTreeMap::<String, (SourceItem, Visibility, NameTable)>::new();
    for item in &module.module.structs {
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
    for item in &module.module.native_types {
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
    for item in &module.module.enums {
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
                    variant
                        .origin
                        .source_span()
                        .map(|span| variant.name_span.unwrap_or(span)),
                ),
            );
        }
        associated.insert(
            item.name.clone(),
            (SourceItem::Enum(item.id), item.visibility, table),
        );
    }
    for implementation in &module.module.impls {
        cancel.check()?;
        if implementation.trait_ref.is_some() {
            continue;
        }
        let Some(reference) = implementation.for_type else {
            continue;
        };
        let (TypeKind::Named(name) | TypeKind::Generic { name, .. }) =
            &module.module.type_ref(reference).kind
        else {
            continue;
        };
        let Some((_, _, table)) = associated.get_mut(name) else {
            continue;
        };
        for method in &implementation.methods {
            let Some(function) = module
                .module
                .functions
                .iter()
                .find(|f| f.id == method.function)
            else {
                continue;
            };
            add_source(
                table,
                &unit,
                &method.name,
                SourceItem::Function(function.id),
                function.visibility,
                source_location(module, function.origin.source_span()),
            );
        }
    }
    for (_, (item, _, table)) in associated {
        catalog.namespaces.insert(
            NamespaceId::Associated(SourceDeclRef { unit, item }),
            NamespaceTable {
                owner: unit.module,
                names: Arc::new(table),
                glob_allowed: matches!(item, SourceItem::Enum(_)),
            },
        );
    }
    for entry in names
        .entries
        .values_mut()
        .flat_map(|slots| slots.values_mut())
    {
        entry
            .strong
            .sort_by_key(|candidate| candidate.location.map_or(0, |span| span.range.start));
    }
    catalog.namespaces.insert(
        NamespaceId::Module(unit),
        NamespaceTable {
            owner: unit.module,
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
        let unit = SourceUnit::of(module, &catalog.definitions);
        let portable = module.source.module_identity();
        for len in 0..portable.path.len() {
            cancel.check()?;
            let identity = catalog
                .definitions
                .lookup_module_path(&portable.package, &portable.path[..len])
                .expect("registered prefix");
            let namespace = match catalog.modules.get(&identity).map(Vec::as_slice) {
                Some([parent]) => NamespaceId::Module(*parent),
                Some(_) => continue,
                None => NamespaceId::InstalledPrefix(identity),
            };
            let child = catalog
                .definitions
                .module_child(identity, &portable.path[len])
                .expect("registered child");
            let target = catalog
                .modules
                .get(&child)
                .and_then(|units| units.first())
                .map_or_else(
                    || NamespaceId::InstalledPrefix(child),
                    |unit| NamespaceId::Module(*unit),
                );
            let table = catalog
                .namespaces
                .entry(namespace)
                .or_insert_with(|| NamespaceTable {
                    owner: identity,
                    names: Arc::new(NameTable::default()),
                    glob_allowed: true,
                });
            let names = Arc::make_mut(&mut table.names);
            let name = LocalName::new(&portable.path[len]).expect("installed module component");
            if !names.entries.contains_key(&name) {
                names.add(
                    NameNamespace::Type,
                    name,
                    candidate(
                        &unit,
                        Some(ResolvedTarget::Namespace(target)),
                        BindingOrigin::Package(portable.package.clone()),
                        Visibility::Public,
                        None,
                    ),
                );
            }
        }
    }
    Ok(())
}
