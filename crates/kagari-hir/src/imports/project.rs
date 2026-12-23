//! Keep semantic invalidation separate from rebinding physical source handles.
//! Only changed lookup inputs and their readers return to the import solver.

use crate::{
    collections::{HashMap, HashSet},
    hir::{
        ids::{LoweringId, VariantId},
        item::{Item, function::FunctionKind},
    },
    imports::{
        BindingCandidate, BindingOrigin, DirectiveResolution, ImportDirective, LocalName,
        ModuleGraph, ModuleImportFacts, NamespaceId, ResolvedTarget, SourceDeclRef, SourceItem,
        SourceUnit,
        bindings::LookupOutcome,
        builder::{add_declarations, add_items, seed_namespaces, source_location},
        catalog::{CatalogId, NamespaceCatalog, NamespaceTable},
        declared::SourceDeclarations,
        participation,
        resolve::import_kind,
        scope::NameTable,
        solver::ImportSolveError,
    },
    lower::LoweredModule,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
    observe,
};
use kagari_source::{identity::FileId, source::SourceExtent};
use kagari_types::names::NameNamespace;
use std::{iter, mem, ptr, sync::Arc};

pub(super) fn reuse(
    sources: &[&LoweredModule],
    old: &NamespaceCatalog,
    new: &mut NamespaceCatalog,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    if old.packages != new.packages
        || old.modules.size() != sources.len()
        || new.modules.size() != sources.len()
    {
        return Ok(false);
    }

    let mut changes = Changes::default();
    let mut pending = HashSet::default();
    let mut retained = Vec::new();
    let mut replaced = Vec::new();
    let mut units = HashMap::default();
    for module in sources {
        cancel.check()?;
        let name = module.source.module_identity();
        let Some(prior) = old.source_unit(name) else {
            return Ok(false);
        };
        let unit = new.source_unit(name).expect("unique indexed module");
        let Some(facts) = old.imports_for_unit(&prior) else {
            return Ok(false);
        };
        if !facts.diagnostics.is_empty() {
            return Ok(false);
        }
        // Imports retain source handles and trait IDs. Impl occurrences only
        // affect the declaration inventory already checked by index_modules.
        let previous = old.source_declarations(&prior).expect("indexed source");
        // The public graph builder can supply new requests independently of
        // the lowering. Only participation in Core affects import facts.
        let current = new.source_declarations(&unit).expect("indexed source");
        let before = previous.derived_impls().next();
        let after = current.derived_impls().next();
        if let Some((_, request)) = before.xor(after) {
            let provider = request.protocol.module();
            // On removal the old edge may itself have come from derive.
            let direct = before.is_none()
                && participation::package_dependency(facts, provider.package()).is_ok();
            if !direct
                && !participation::references_package(facts, old, provider.package(), cancel)?
            {
                pending.insert(name.clone());
            }
        }
        if same_lowering(prior, unit) {
            retained.push((unit, prior));
        } else {
            replaced.push((module, prior, unit));
            units.insert(prior, unit);
            if !same_imports(module, facts, cancel)? {
                changes.all(name);
            } else if participation::reference_fingerprint(module, cancel)?
                != facts.participation_fingerprint
            {
                pending.insert(name.clone());
            }
        }
    }

    // Addresses denote exact lowerings. Adopt them before constructing
    // declarations, since a parent can name one of these children.
    for (draft, prior) in retained {
        cancel.check()?;
        new.share_unit(draft, prior);
    }
    for (module, _, _) in &replaced {
        cancel.check()?;
        add_declarations(new, module, cancel)?;
    }
    let projection = Projection { units };
    let mut matched = HashSet::default();
    for (&ns, table) in &old.namespaces {
        cancel.check()?;
        if matches!(ns, NamespaceId::InstalledPrefix(_)) {
            continue;
        }
        let owner = anchor(ns);
        let Some(current) = projection.units.get(&owner) else {
            continue;
        };
        let next = projection.namespace(ns);
        if let Some(after) = new.namespaces.get(&next) {
            matched.insert(next);
            changes.compare(ns, table, after, (old, new), current.arena, cancel)?;
        } else {
            changes.all(&table.owner);
        }
    }
    for (ns, table) in &new.namespaces {
        cancel.check()?;
        if !matched.contains(ns) {
            changes.all(&table.owner);
        }
    }
    changes.include_readers(old, &mut pending, cancel)?;
    for (&ns, table) in &old.namespaces {
        cancel.check()?;
        if matches!(ns, NamespaceId::InstalledPrefix(_)) || pending.contains(&table.owner) {
            continue;
        }
        let prior = anchor(ns);
        if projection.units.contains_key(&prior) {
            continue;
        }
        let mut retained = table.clone();
        if matches!(ns, NamespaceId::Module(_)) {
            let facts = projection.rebind(&old.nodes[&prior].imports, cancel)?;
            retained.names = facts.scope.clone();
            new.publish_unit(prior, facts);
        }
        new.namespaces.insert_mut(ns, retained);
    }

    seed_namespaces(sources, new, cancel)?;
    for (module, prior, unit) in replaced {
        cancel.check()?;
        if pending.contains(module.source.module_identity()) {
            continue;
        }
        let table = new
            .namespaces
            .get_mut(&NamespaceId::Module(unit))
            .expect("seeded module");
        let facts =
            projection.project(module, &old.nodes[&prior].imports, &mut table.names, cancel)?;
        new.publish_unit(unit, Arc::new(facts));
    }
    Ok(true)
}

fn anchor(namespace: NamespaceId) -> SourceUnit {
    match namespace {
        NamespaceId::Module(unit) => unit,
        NamespaceId::Associated(source) => source.unit,
        NamespaceId::InstalledPrefix(prefix) => prefix.anchor,
    }
}

fn owner(target: &ResolvedTarget) -> SourceUnit {
    match target {
        ResolvedTarget::Source(source) => source.unit,
        ResolvedTarget::Namespace(ns) => anchor(*ns),
    }
}

// None invalidates the entire namespace. A changed associated table
// or import list can change many spellings at once.
#[derive(Default)]
struct Changes(HashMap<ModuleIdentity, Option<HashSet<String>>>);

impl Changes {
    fn all(&mut self, identity: &ModuleIdentity) {
        self.0.insert(identity.clone(), None);
    }

    fn compare(
        &mut self,
        ns: NamespaceId,
        before: &NamespaceTable,
        after: &NamespaceTable,
        catalogs: (&NamespaceCatalog, &NamespaceCatalog),
        arena: LoweringId,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let (old, new) = catalogs;
        let names = before.names.entries.keys().chain(
            after
                .names
                .entries
                .keys()
                .filter(|name| !before.names.entries.contains_key(*name)),
        );
        for name in names {
            cancel.check()?;
            let left = declarations(&before.names, name, old, Some(arena));
            let right = declarations(&after.names, name, new, None);
            if left.eq(right) {
                continue;
            }
            if matches!(ns, NamespaceId::Associated(_)) {
                self.all(&before.owner);
                break;
            }
            if let Some(delta) = self
                .0
                .entry(before.owner.clone())
                .or_insert_with(|| Some(HashSet::default()))
            {
                delta.insert(name.as_str().to_owned());
            }
        }
        Ok(())
    }

    // The first edge can distinguish a read of x from a new y. Beyond
    // that edge aliases and globs can rename or hide bindings. Close the
    // entire affected group before solving, including cycles back to a seed.
    fn include_readers(
        self,
        old: &NamespaceCatalog,
        pending: &mut HashSet<ModuleIdentity>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        if self.0.is_empty() {
            return Ok(());
        }
        pending.extend(self.0.keys().cloned());
        let mut users = HashMap::<_, Vec<_>>::default();
        let mut queue = Vec::new();
        for (unit, node) in &old.nodes {
            let facts = &node.imports;
            cancel.check()?;
            let reader = old.module_for_unit(unit).expect("indexed reader");
            for (reads, propagates) in
                [(&facts.import_reads, true), (&facts.reference_reads, false)]
            {
                for (owner, names) in reads.iter() {
                    cancel.check()?;
                    let edge = (reader, propagates);
                    users.entry(owner).or_default().push(edge);
                    if let Some(delta) = self.0.get(owner)
                        && delta
                            .as_ref()
                            .is_none_or(|changed| names.is_empty() || !names.is_disjoint(changed))
                    {
                        queue.push(edge);
                    }
                }
            }
        }
        while let Some((reader, propagates)) = queue.pop() {
            cancel.check()?;
            pending.insert(reader.clone());
            if propagates && let Some(next) = users.remove(reader) {
                queue.extend(next);
            }
        }
        Ok(())
    }
}

fn same_lowering(left: SourceUnit, right: SourceUnit) -> bool {
    left.file == right.file && left.revision == right.revision && left.arena == right.arena
}

fn same_imports(
    module: &LoweredModule,
    old: &ModuleImportFacts,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let imports = &module.module.headers.imports;
    if imports.len() != old.directives.len() {
        return Ok(false);
    }
    for (import, directive) in imports.iter().zip(&old.directives) {
        cancel.check()?;
        if import.path != directive.path
            || import.visibility != directive.visibility
            || import_kind(&import.kind) != directive.kind
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn declarations<'a>(
    names: &'a NameTable,
    name: &'a LocalName,
    catalog: &'a NamespaceCatalog,
    into: Option<LoweringId>,
) -> impl Iterator<Item = impl PartialEq + 'a> {
    names.entries.get(name).into_iter().flat_map(move |slots| {
        slots.iter().flat_map(move |(namespace, entry)| {
            entry.strong.iter().filter_map(move |binding| {
                let (item, definition) = match binding.origin {
                    BindingOrigin::Declaration(source) => (
                        Some(into.map_or(source.item, |arena| item_in(source.item, arena))),
                        if matches!(source.item, SourceItem::Trait(_)) {
                            catalog.source_definition(&source)
                        } else {
                            None
                        },
                    ),
                    BindingOrigin::ModuleDeclaration { .. } => (None, None),
                    _ => return None,
                };
                Some((name, namespace, item, definition, binding.visibility))
            })
        })
    })
}

// Variant slots are relative to their enum and additionally carry a lowering
// identity. Validate the proposed owner and slot against the new declaration
// table before using the same translation for references to that member.
fn item_in(item: SourceItem, arena: LoweringId) -> SourceItem {
    match item {
        SourceItem::Variant(id) => {
            SourceItem::Variant(VariantId::new(arena, id.owner(), id.slot()))
        }
        _ => item,
    }
}

struct Projection {
    units: HashMap<SourceUnit, SourceUnit>,
}

impl Projection {
    // The map contains only replaced units from the proven input set.
    fn unit(&self, prior: SourceUnit) -> SourceUnit {
        self.units.get(&prior).copied().unwrap_or(prior)
    }

    fn source(&self, source: SourceDeclRef) -> SourceDeclRef {
        let unit = self.unit(source.unit);
        SourceDeclRef {
            unit,
            item: item_in(source.item, unit.arena),
        }
    }

    fn namespace(&self, mut ns: NamespaceId) -> NamespaceId {
        let unit = match &mut ns {
            NamespaceId::Module(unit) => unit,
            NamespaceId::Associated(source) => &mut source.unit,
            NamespaceId::InstalledPrefix(prefix) => &mut prefix.anchor,
        };
        *unit = self.unit(*unit);
        ns
    }

    fn outcome(&self, outcome: &mut LookupOutcome) {
        match outcome {
            LookupOutcome::Resolved(ResolvedTarget::Source(source)) => {
                *source = self.source(*source);
            }
            LookupOutcome::Resolved(ResolvedTarget::Namespace(ns)) => *ns = self.namespace(*ns),
            _ => {}
        }
    }

    // A retained lowering keeps its local slots, directive IDs and sites.
    // Rebind only rows containing an address from a replaced lowering.
    fn rebind(
        &self,
        old: &Arc<ModuleImportFacts>,
        cancel: &CancellationToken,
    ) -> Result<Arc<ModuleImportFacts>, Cancelled> {
        if self.units.is_empty() {
            return Ok(old.clone());
        }
        let mut result = old.clone();
        for (name, slots) in &old.scope.entries {
            cancel.check()?;
            let mut affected = false;
            for binding in slots.iter().flat_map(|(_, entry)| {
                entry
                    .strong
                    .iter()
                    .chain(&entry.globs)
                    .chain(&entry.implicit)
            }) {
                cancel.check()?;
                if binding_addresses(binding, cancel, |unit| self.units.contains_key(&unit))? {
                    affected = true;
                    break;
                }
            }
            if !affected {
                continue;
            }
            let scope = Arc::make_mut(&mut Arc::make_mut(&mut result).scope);
            let row = Arc::make_mut(scope.entries.get_mut(name).expect("same spelling"));
            for entry in row.values_mut() {
                for binding in entry
                    .strong
                    .iter_mut()
                    .chain(&mut entry.globs)
                    .chain(&mut entry.implicit)
                {
                    cancel.check()?;
                    binding.owner = self.unit(binding.owner);
                    self.outcome(&mut binding.resolution);
                    if let BindingOrigin::Prelude(ns) = &mut binding.origin {
                        *ns = self.namespace(*ns);
                    }
                    for (mut id, category) in mem::take(&mut binding.support) {
                        cancel.check()?;
                        id.unit = self.unit(id.unit);
                        binding.support.insert((id, category));
                    }
                }
            }
        }
        for (slot, directive) in old.directives.iter().enumerate() {
            cancel.check()?;
            let mut resolution = directive.resolution;
            self.resolution(&mut resolution);
            if resolution != directive.resolution {
                Arc::make_mut(&mut result).directives[slot].resolution = resolution;
            }
        }
        for &source in &old.foreign_sources {
            cancel.check()?;
            let current = self.source(source);
            if current != source {
                let sources = &mut Arc::make_mut(&mut result).foreign_sources;
                sources.remove(&source);
                sources.insert(current);
            }
        }
        Ok(result)
    }

    fn resolution(&self, resolution: &mut DirectiveResolution) {
        match resolution {
            DirectiveResolution::Named(slots) => {
                for outcome in slots.values_mut() {
                    self.outcome(outcome);
                }
            }
            DirectiveResolution::Glob(outcome) => self.outcome(outcome),
        }
    }

    fn project(
        &self,
        module: &LoweredModule,
        old: &ModuleImportFacts,
        scope: &mut Arc<NameTable>,
        cancel: &CancellationToken,
    ) -> Result<ModuleImportFacts, Cancelled> {
        let mut directives = old.directives.clone();
        for (directive, (_, site)) in directives
            .iter_mut()
            .zip(module.module.imports_with_sites())
        {
            cancel.check()?;
            directive.id.unit = self.unit(directive.id.unit);
            directive.span = source_location(module, Some(site.leaf));
            directive.root_span = source_location(module, Some(site.root));
            self.resolution(&mut directive.resolution);
        }
        let names = Arc::make_mut(scope);
        for (name, slots) in &old.scope.entries {
            cancel.check()?;
            for (namespace, entry) in slots.iter() {
                for binding in entry
                    .strong
                    .iter()
                    .chain(&entry.globs)
                    .chain(&entry.implicit)
                {
                    // General preparation has already seeded package prefixes.
                    // Direct edits rebuild only this declaration scope.
                    if matches!(binding.origin, BindingOrigin::Package(_))
                        && names.entry(name.as_str(), namespace).is_some_and(|row| {
                            row.implicit
                                .iter()
                                .any(|b| matches!(b.origin, BindingOrigin::Package(_)))
                        })
                    {
                        continue;
                    }
                    if let Some(binding) = self.binding(binding, &directives) {
                        names.add(namespace, name.clone(), binding);
                    }
                }
            }
        }
        let mut foreign_sources = HashSet::default();
        for &source in &old.foreign_sources {
            cancel.check()?;
            foreign_sources.insert(self.source(source));
        }
        Ok(ModuleImportFacts {
            directives,
            import_reads: old.import_reads.clone(),
            reference_reads: old.reference_reads.clone(),
            scope: scope.clone(),
            method_traits: old.method_traits.clone(),
            diagnostics: Vec::new(),
            dependencies: old.dependencies.clone(),
            participation_fingerprint: old.participation_fingerprint,
            foreign_sources,
        })
    }

    fn child_bindings(
        &self,
        module: &LoweredModule,
        new: SourceUnit,
        prior: &NameTable,
        cancel: &CancellationToken,
    ) -> Result<Option<NameTable>, Cancelled> {
        let mut names = NameTable::for_unit(new);
        // The verified headers keep the child slots. Use the prior selection
        // directly. Recovery or collisions need ordinary declaration ordering.
        for child in &module.module.headers.modules {
            cancel.check()?;
            let Some((spelling, slots)) = prior.entries.get_key_value(child.name.as_str()) else {
                return Ok(None);
            };
            let [binding] = slots.types.strong.as_slice() else {
                return Ok(None);
            };
            let BindingOrigin::ModuleDeclaration { module: id, .. } = binding.origin else {
                return Ok(None);
            };
            if id != child.id {
                return Ok(None);
            }
            let mut current = binding.clone();
            current.owner = new;
            current.origin = BindingOrigin::ModuleDeclaration {
                unit: new,
                module: id,
            };
            current.location =
                source_location(module, Some(module.module.item_site(Item::Module(id)).full));
            self.outcome(&mut current.resolution);
            names.add(NameNamespace::Type, spelling.clone(), current);
        }
        Ok(Some(names))
    }

    fn binding(
        &self,
        old: &BindingCandidate,
        directives: &[ImportDirective],
    ) -> Option<BindingCandidate> {
        let mut origin = old.origin.clone();
        let location = match &mut origin {
            BindingOrigin::NamedImport(id) | BindingOrigin::GlobImport(id) => {
                let directive = &directives[id.slot as usize];
                *id = directive.id;
                directive.span
            }
            BindingOrigin::Prelude(ns) => {
                *ns = self.namespace(*ns);
                None
            }
            BindingOrigin::Package(_) => None,
            BindingOrigin::Declaration(_) | BindingOrigin::ModuleDeclaration { .. } => return None,
        };
        let mut resolution = old.resolution;
        self.outcome(&mut resolution);
        Some(BindingCandidate {
            origin,
            owner: self.unit(old.owner),
            visibility: old.visibility,
            location,
            resolution,
            support: old
                .support
                .iter()
                .map(|&(mut id, ns)| {
                    id.unit = self.unit(id.unit);
                    (id, ns)
                })
                .collect(),
        })
    }
}

// Addresses, not semantic dependencies. A package hub may have thousands
// of reachability edges but no import binding pointing at those modules.
#[derive(Default, Debug)]
pub(super) struct AddressReaders(HashMap<FileId, Vec<ModuleIdentity>>);

impl AddressReaders {
    pub(super) fn collect(
        catalog: &NamespaceCatalog,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<Self>>, Cancelled> {
        let mut readers = Self::default();
        for (name, units) in &catalog.modules {
            cancel.check()?;
            // The same lowering can occur twice, yielding just one exact key.
            let [unit] = units.as_slice() else {
                return Ok(None);
            };
            readers.record(name, *unit, catalog, cancel)?;
        }
        Ok(Some(Arc::new(readers)))
    }

    fn record(
        &mut self,
        name: &ModuleIdentity,
        unit: SourceUnit,
        catalog: &NamespaceCatalog,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let mut record = |target: SourceUnit| {
            if target != unit {
                let readers = self.0.entry(target.file).or_default();
                if readers.last() != Some(name) {
                    readers.push(name.clone());
                }
            }
        };
        let facts = &catalog.nodes[&unit].imports;
        for slots in facts.scope.entries.values() {
            cancel.check()?;
            for binding in slots.iter().flat_map(|(_, entry)| {
                entry
                    .strong
                    .iter()
                    .chain(&entry.globs)
                    .chain(&entry.implicit)
            }) {
                binding_addresses(binding, cancel, |source| {
                    record(source);
                    false
                })?;
            }
        }
        for directive in &facts.directives {
            cancel.check()?;
            for target in directive.resolution.targets() {
                record(owner(target));
            }
        }
        for source in &facts.foreign_sources {
            cancel.check()?;
            record(source.unit);
        }
        Ok(())
    }
}

fn binding_addresses(
    binding: &BindingCandidate,
    cancel: &CancellationToken,
    mut visit: impl FnMut(SourceUnit) -> bool,
) -> Result<bool, Cancelled> {
    if matches!(binding.origin, BindingOrigin::Declaration(_)) {
        return Ok(false);
    }
    if visit(binding.owner)
        || binding
            .resolution
            .target()
            .is_some_and(|target| visit(owner(target)))
        || matches!(binding.origin, BindingOrigin::Prelude(ns) if visit(anchor(ns)))
    {
        return Ok(true);
    }
    for (id, _) in &binding.support {
        cancel.check()?;
        if visit(id.unit) {
            return Ok(true);
        }
    }
    Ok(false)
}

impl ModuleGraph {
    /// Rebind exact lowering addresses after a verified executable-only edit.
    /// The caller must supply one physical file and all its inline modules with identical headers,
    /// imports and participation. No declaration order or derive change is allowed.
    /// Returns None if the graph cannot reuse its binding topology.
    pub fn rebind_bodies<'a>(
        &self,
        replacements: impl IntoIterator<Item = (&'a LoweredModule, &'a LoweredModule)>,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, ImportSolveError> {
        let _stage = observe::span("hir.rebind_bodies");
        cancel.check()?;
        let Some(index) = &self.catalog.readers else {
            return Ok(None);
        };
        let mut graph = self.clone();
        let next = Arc::make_mut(&mut graph.catalog);
        next.id = CatalogId::fresh();
        let mut units = HashMap::default();
        let mut changed = Vec::new();
        let mut readers = HashSet::default();
        let mut replacements = replacements.into_iter().peekable();
        let Some(&(left, right)) = replacements.peek() else {
            return Ok(None);
        };
        let a = left.source.text();
        let b = right.source.text();
        let mut whole = false;
        let mut witnessed = false;
        let (prefix, suffix) = unchanged_regions(a, b);
        for (before, after) in replacements {
            cancel.check()?;
            let name = after.source.module_identity();
            let Some(old) = self.catalog.source_unit(name) else {
                return Ok(None);
            };
            if !old.matches(before, &self.catalog)
                || old.file != after.source.id()
                || self
                    .catalog
                    .source_declarations(&old)
                    .is_none_or(|d| d.reordered_impls() || d.derived_impls().next().is_some())
                || iter::successors(name.parent(), ModuleIdentity::parent)
                    .any(|parent| self.catalog.installed_prefix(&parent).is_some())
                || !self.catalog.nodes[&old].imports.diagnostics.is_empty()
                || before.source.module_identity() != name
                || before.source.copied_sources().next().is_some()
                || after.source.copied_sources().next().is_some()
                || before.source.origin_id() != left.source.origin_id()
                || after.source.origin_id() != right.source.origin_id()
                || !ptr::eq(a, before.source.text())
                || !ptr::eq(b, after.source.text())
                || !before.same_references(after, cancel)?
            {
                return Ok(None);
            }
            match (before.source.extent(), after.source.extent()) {
                (SourceExtent::Whole, SourceExtent::Whole) if !whole => whole = true,
                (SourceExtent::Inline { .. }, SourceExtent::Inline { .. }) => {}
                _ => return Ok(None),
            }
            witnessed = witnessed || contains_edit(before, after, prefix, suffix, cancel)?;
            let new = SourceUnit::of(after, next.id);
            if units.insert(old, new).is_some() {
                return Ok(None);
            }
            let declarations = SourceDeclarations::collect(after, None, None, cancel)?;
            next.replace_unit(old, new, Arc::new(declarations));
            next.nodes.remove_mut(&old);
            next.namespaces.remove_mut(&NamespaceId::Module(old));
            let headers = &before.module.headers;
            let associated = headers
                .structs
                .iter()
                .map(|item| SourceItem::Struct(item.id))
                .chain(headers.enums.iter().map(|item| SourceItem::Enum(item.id)))
                .chain(
                    headers
                        .native_types
                        .iter()
                        .map(|item| SourceItem::NativeType(item.id)),
                );
            for item in associated {
                cancel.check()?;
                next.namespaces
                    .remove_mut(&NamespaceId::Associated(SourceDeclRef { unit: old, item }));
            }
            changed.push((old, new, after));
            for reader in index.0.get(&old.file).into_iter().flatten() {
                cancel.check()?;
                readers.insert(reader);
            }
        }
        if !whole || !witnessed {
            return Ok(None);
        }
        let projection = Projection { units };
        observe::count("hir.replaced_units", changed.len());
        for (old, new, module) in changed {
            cancel.check()?;
            let name = module.source.module_identity();
            readers.remove(name);
            let prior = &self.catalog.nodes[&old].imports;
            if let Some(names) = projection.child_bindings(module, new, &prior.scope, cancel)? {
                add_items(next, module, names, cancel)?;
            } else {
                add_declarations(next, module, cancel)?;
            }
            let table = next
                .namespaces
                .get_mut(&NamespaceId::Module(new))
                .expect("new module");
            let facts = Arc::new(projection.project(module, prior, &mut table.names, cancel)?);
            next.publish_unit(new, facts);
        }
        observe::count("hir.address_readers", readers.len());
        for name in readers {
            cancel.check()?;
            let Some(unit) = next.source_unit(name) else {
                return Ok(None);
            };
            let facts = projection.rebind(&self.catalog.nodes[&unit].imports, cancel)?;
            next.namespaces
                .get_mut(&NamespaceId::Module(unit))
                .expect("reader")
                .names = facts.scope.clone();
            next.publish_unit(unit, facts);
        }
        Ok(Some(graph))
    }
}

// Physical offsets are shared by every inline module. One executable
// block must account for the entire change, including its enclosing modules.
fn unchanged_regions(a: &str, b: &str) -> ([usize; 2], usize) {
    // Compare both unchanged regions once, even for a file with many functions.
    let (a_trim, b_trim) = (a.trim_start(), b.trim_start());
    let prefix = a_trim
        .bytes()
        .zip(b_trim.bytes())
        .take_while(|(x, y)| x == y)
        .count();
    let suffix = a
        .bytes()
        .rev()
        .zip(b.bytes().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let ends = [
        a.len() - a_trim.len() + prefix,
        b.len() - b_trim.len() + prefix,
    ];
    (ends, suffix)
}

fn contains_edit(
    left: &LoweredModule,
    right: &LoweredModule,
    prefix: [usize; 2],
    suffix: usize,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let a = left.source.text();
    let b = right.source.text();
    for headers in [&left.module.headers, &right.module.headers] {
        if headers
            .functions
            .iter()
            .any(|f| matches!(f.kind, FunctionKind::Local { .. }))
            || headers.statics.iter().any(|s| s.owner.is_some())
        {
            return Ok(false);
        }
    }
    for f in &left.module.headers.functions {
        cancel.check()?;
        if f.kind != FunctionKind::User {
            continue;
        }
        let Some(g) = right.module.headers.functions.get(f.id.index()) else {
            return Ok(false);
        };
        let (Some(x), Some(y)) = (
            left.module.function_body(f.id),
            right.module.function_body(g.id),
        ) else {
            continue;
        };
        let x = left.module.block_span(x);
        let y = right.module.block_span(y);
        let end = a.len() - x.end;
        if x.start <= prefix[0]
            && y.start <= prefix[1]
            && prefix[0] - x.start == prefix[1] - y.start
            && end <= suffix
            && g.kind == FunctionKind::User
            && end == b.len() - y.end
        {
            return Ok(true);
        }
    }
    Ok(false)
}
