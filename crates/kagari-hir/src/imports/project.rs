//! Keep semantic invalidation separate from rebinding physical source handles.
//! Only changed lookup inputs and their readers return to the import solver.

use crate::{
    collections::{HashMap, HashSet},
    hir::ids::{LoweringId, VariantId},
    imports::{
        BindingCandidate, BindingOrigin, DirectiveResolution, ImportDirective, LocalName,
        ModuleImportFacts, NamespaceId, ResolvedTarget, SourceDeclRef, SourceItem, SourceUnit,
        bindings::LookupOutcome,
        builder::{add_declarations, seed_namespaces, source_location},
        catalog::{NamespaceCatalog, NamespaceTable},
        participation,
        resolve::import_kind,
        scope::NameTable,
    },
    lower::LoweredModule,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
};
use std::{mem, sync::Arc};

pub(super) fn reuse(
    sources: &[&LoweredModule],
    old: &NamespaceCatalog,
    new: &mut NamespaceCatalog,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    if old.packages != new.packages
        || old.modules.len() != sources.len()
        || new.modules.len() != sources.len()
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
        let Some(facts) = old.source_facts.get(&prior) else {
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
            let facts = projection.rebind(&old.source_facts[&prior], cancel)?;
            retained.names = facts.scope.clone();
            new.source_facts.insert(prior, facts);
        }
        new.namespaces.insert(ns, retained);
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
            projection.project(module, &old.source_facts[&prior], &mut table.names, cancel)?;
        new.source_facts.insert(unit, Arc::new(facts));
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
        for (unit, facts) in &old.source_facts {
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

    fn touches(
        &self,
        binding: &BindingCandidate,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        if matches!(binding.origin, BindingOrigin::Declaration(_)) {
            return Ok(false);
        }
        if self.units.contains_key(&binding.owner)
            || binding
                .resolution
                .target()
                .is_some_and(|target| self.units.contains_key(&owner(target)))
            || matches!(binding.origin, BindingOrigin::Prelude(ns) if self.units.contains_key(&anchor(ns)))
        {
            return Ok(true);
        }
        for (id, _) in &binding.support {
            cancel.check()?;
            if self.units.contains_key(&id.unit) {
                return Ok(true);
            }
        }
        Ok(false)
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
                if self.touches(binding, cancel)? {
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
            BindingOrigin::Declaration(_)
            | BindingOrigin::ModuleDeclaration { .. }
            | BindingOrigin::Package(_) => return None,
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
