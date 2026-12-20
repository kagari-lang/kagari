//! Carry a solved import graph across body edits. Names, visibility, lookup
//! inputs and participation must agree before any prior decision is installed.
//! Source addresses and declaration sites always come from the new lowering.

use crate::{
    collections::{HashMap, HashSet},
    hir::ids::{LoweringId, VariantId},
    imports::{
        BindingCandidate, BindingOrigin, DirectiveResolution, ImportDirective, ModuleImportFacts,
        NamespaceId, ResolvedTarget, SourceDeclRef, SourceItem, SourceUnit,
        bindings::LookupOutcome,
        builder::{add_declarations, seed_namespaces, source_location},
        catalog::NamespaceCatalog,
        participation,
        resolve::import_kind,
        scope::NameTable,
    },
    lower::LoweredModule,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::sync::Arc;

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
        if !facts.diagnostics.is_empty()
            || old
                .source_declarations(&prior)
                .is_some_and(|d| d.reordered_impls())
        {
            return Ok(false);
        }
        if !same_lowering(prior, unit) {
            if !same_inputs(module, facts, cancel)? {
                return Ok(false);
            }
            add_declarations(new, module, cancel)?;
        }
        units.insert(prior, unit);
    }

    // A fresh lowering always receives a distinct arena.
    // Compare only declaration tables whose source changed. Package prefixes
    // are determined by the same ordered set of unique logical modules.
    let mut projection = Projection { units };
    let mut checked = 0;
    for (&namespace, table) in &old.namespaces {
        cancel.check()?;
        let owner = match namespace {
            NamespaceId::Module(unit) => unit,
            NamespaceId::Associated(source) => source.unit,
            NamespaceId::InstalledPrefix(_) => continue,
        };
        let current = projection.units[&owner];
        if same_lowering(current, owner) {
            continue;
        }
        let Some(next) = new.namespaces.get(&projection.namespace(namespace)) else {
            return Ok(false);
        };
        if !same_declarations(&table.names, &next.names, old, new, current.arena, cancel)? {
            return Ok(false);
        }
        checked += 1;
    }
    if checked != new.namespaces.len() {
        return Ok(false);
    }

    // Rebuild edited headers with the final child addresses. No draft handle
    // escapes the comparison above, including on the ordinary solve path.
    new.namespaces.clear();
    let dirty = relocated(old, &projection.units, cancel)?;
    for (&prior, unit) in &mut projection.units {
        cancel.check()?;
        if !dirty.contains(&prior) {
            new.share_unit(*unit, prior, old);
            *unit = prior;
        }
    }
    for (&namespace, table) in &old.namespaces {
        cancel.check()?;
        if !matches!(namespace, NamespaceId::InstalledPrefix(_))
            && !dirty.contains(&anchor(namespace))
        {
            new.namespaces.insert(namespace, table.clone());
        }
    }
    seed_namespaces(sources, new, cancel)?;
    for module in sources {
        cancel.check()?;
        let prior = old
            .source_unit(module.source.module_identity())
            .expect("matched module");
        let unit = projection.units[&prior];
        if unit == prior {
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

// Only stored addresses can require relocation. Graph reachability also
// includes synthetic package hubs, which do not embed a source handle.
fn relocated(
    old: &NamespaceCatalog,
    units: &HashMap<SourceUnit, SourceUnit>,
    cancel: &CancellationToken,
) -> Result<HashSet<SourceUnit>, Cancelled> {
    let mut pending = Vec::new();
    let mut users = HashMap::<SourceUnit, Vec<SourceUnit>>::default();
    let mut references = HashSet::default();
    for (&unit, &next) in units {
        cancel.check()?;
        if !same_lowering(unit, next) {
            pending.push(unit);
            continue;
        }
        let facts = &old.source_facts[&unit];
        for source in &facts.foreign_sources {
            cancel.check()?;
            references.insert(source.unit);
        }
        for directive in &facts.directives {
            cancel.check()?;
            references.extend(directive.resolution.targets().map(owner));
        }
        for slots in facts.scope.entries.values() {
            cancel.check()?;
            for (_, entry) in slots.iter() {
                for binding in entry
                    .strong
                    .iter()
                    .chain(&entry.globs)
                    .chain(&entry.implicit)
                {
                    if matches!(binding.origin, BindingOrigin::Declaration(_)) {
                        continue;
                    }
                    references.insert(binding.owner);
                    if let Some(target) = binding.resolution.target() {
                        references.insert(owner(target));
                    }
                    if let BindingOrigin::Prelude(ns) = binding.origin {
                        references.insert(anchor(ns));
                    }
                    for (id, _) in &binding.support {
                        cancel.check()?;
                        references.insert(id.unit);
                    }
                }
            }
        }
        for source in references.drain() {
            if source != unit {
                users.entry(source).or_default().push(unit);
            }
        }
    }
    let mut dirty = HashSet::default();
    while let Some(unit) = pending.pop() {
        cancel.check()?;
        if dirty.insert(unit)
            && let Some(next) = users.remove(&unit)
        {
            pending.extend(next);
        }
    }
    Ok(dirty)
}

fn same_lowering(left: SourceUnit, right: SourceUnit) -> bool {
    left.file == right.file && left.revision == right.revision && left.arena == right.arena
}

fn same_inputs(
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
        if import.segments != directive.segments
            || import.visibility != directive.visibility
            || import_kind(&import.kind) != directive.kind
        {
            return Ok(false);
        }
    }
    Ok(participation::reference_fingerprint(module, cancel)? == old.participation_fingerprint)
}

fn same_declarations(
    previous: &NameTable,
    current: &NameTable,
    old: &NamespaceCatalog,
    new: &NamespaceCatalog,
    arena: LoweringId,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    // The old table includes imported names. Only strong declarations and
    // child headers determine its original contribution to lookup.
    let mut before = declarations(previous, old, Some(arena));
    for row in declarations(current, new, None) {
        cancel.check()?;
        if before.next() != Some(row) {
            return Ok(false);
        }
    }
    Ok(before.next().is_none())
}

fn declarations<'a>(
    names: &'a NameTable,
    catalog: &'a NamespaceCatalog,
    into: Option<LoweringId>,
) -> impl Iterator<Item = impl PartialEq + 'a> {
    names.entries.iter().flat_map(move |(name, slots)| {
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
    fn source(&self, source: SourceDeclRef) -> SourceDeclRef {
        let unit = self.units[&source.unit];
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
        *unit = self.units[unit];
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
            directive.id.unit = self.units[&directive.id.unit];
            directive.span = source_location(module, Some(site.leaf));
            directive.root_span = source_location(module, Some(site.root));
            match &mut directive.resolution {
                DirectiveResolution::Named(slots) => {
                    for outcome in slots.values_mut() {
                        self.outcome(outcome);
                    }
                }
                DirectiveResolution::Glob(outcome) => self.outcome(outcome),
            }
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
            owner: self.units[&old.owner],
            visibility: old.visibility,
            location,
            resolution,
            support: old
                .support
                .iter()
                .map(|&(mut id, ns)| {
                    id.unit = self.units[&id.unit];
                    (id, ns)
                })
                .collect(),
        })
    }
}
