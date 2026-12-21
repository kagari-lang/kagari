//! Rebuild one module's contributions from an immutable catalog observation.
use crate::{
    collections::{HashMap, HashSet},
    hir::item::module::ImportLeaf,
    imports::scope::NameTable,
    imports::{
        BindingCandidate, BindingOrigin, DirectiveId, DirectiveResolution, ImportDirective,
        ImportKind, LocalName, ModuleImportFacts, NamespaceId, ResolvedTarget, SourceUnit,
        bindings::{LookupOutcome, PerNamespace},
        builder::{candidate, source_location},
        catalog::{LookupContext, LookupHit, LookupResult, NamespaceCatalog, NamespaceResult},
        collect::binding_conflict,
        solver::{ImportSolveError, Observation, PendingGlobs},
    },
    lower::LoweredModule,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
    observe,
    span::Span,
};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::FileSpan,
};
use kagari_types::{names::NameNamespace, visibility::Visibility};
use smallvec::SmallVec;
use std::{cell::RefCell, collections::BTreeSet, sync::Arc};

/// Original declarations stay fixed while the solver revises import bindings.
/// Borrow them for one solve, including every declaration of the same target.
pub(super) struct ImportSeed<'a> {
    catalog: &'a NamespaceCatalog,
    by_target: HashMap<&'a ResolvedTarget, SmallVec<[&'a BindingCandidate; 1]>>,
}

impl<'a> ImportSeed<'a> {
    pub(super) fn new(
        catalog: &'a NamespaceCatalog,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut seed = Self {
            catalog,
            by_target: HashMap::default(),
        };
        for table in catalog.namespaces.values() {
            cancel.check()?;
            for slots in table.names.entries.values() {
                for binding in slots.iter().flat_map(|(_, entry)| &entry.strong) {
                    cancel.check()?;
                    if matches!(
                        binding.origin,
                        BindingOrigin::Declaration(_) | BindingOrigin::ModuleDeclaration { .. }
                    ) && let Some(target) = binding.resolution.target()
                    {
                        seed.by_target.entry(target).or_default().push(binding);
                    }
                }
            }
        }
        Ok(seed)
    }

    fn allows_reexport(
        &self,
        target: &ResolvedTarget,
        visibility: Visibility,
        exporter: &SourceUnit,
    ) -> bool {
        let Some(exporter) = self.catalog.module_for_unit(exporter) else {
            return false;
        };
        // Synthetic namespaces have no declaration imposing a further restriction.
        self.by_target.get(target).is_none_or(|declarations| {
            declarations.iter().any(|binding| {
                self.catalog
                    .module_for_unit(&binding.owner)
                    .is_some_and(|owner| {
                        binding
                            .visibility
                            .allows_reexport(owner, visibility, exporter)
                    })
            })
        })
    }
}

struct ImportContext<'a, 'seed> {
    seed: &'a ImportSeed<'seed>,
    lookup: LookupContext<'a>,
    catalog: &'a NamespaceCatalog,
    unit: &'a SourceUnit,
    cancel: &'a CancellationToken,
}

pub(super) struct ResolutionInputs<'a, 'seed> {
    pub seed: &'a ImportSeed<'seed>,
    pub catalog: &'a NamespaceCatalog,
    pub cancel: &'a CancellationToken,
    pub closed: &'a HashSet<(DirectiveId, NameNamespace)>,
    pub observations: &'a RefCell<HashSet<Observation>>,
    pub pending_globs: &'a PendingGlobs,
}

pub(super) fn import_kind(leaf: &ImportLeaf) -> ImportKind {
    match leaf {
        ImportLeaf::Named { alias } => ImportKind::Named {
            alias: alias.as_deref().and_then(LocalName::new),
        },
        ImportLeaf::Glob => ImportKind::Glob,
    }
}

pub(super) fn resolve_imports(
    module: &LoweredModule,
    inputs: &ResolutionInputs<'_, '_>,
) -> Result<(ModuleImportFacts, Vec<BindingCandidate>), ImportSolveError> {
    let ResolutionInputs {
        seed,
        catalog,
        cancel,
        closed,
        observations,
        pending_globs,
    } = inputs;
    let unit = catalog
        .unit_for_lowering(module)
        .expect("indexed source module");
    let prelude = catalog.source_prelude(module.source.module_identity())?;
    let reads = RefCell::default();
    let context = ImportContext {
        seed,
        lookup: LookupContext::draft(&unit, observations, pending_globs).recording(&reads),
        catalog,
        unit: &unit,
        cancel,
    };
    let mut names = (*seed.catalog.namespaces[&NamespaceId::Module(unit)].names).clone();
    let mut result = ModuleImportFacts::default();
    let mut next_pending_globs = Vec::new();
    let mut dependencies = BTreeSet::new();
    for (slot, (import, site)) in module.module.imports_with_sites().enumerate() {
        cancel.check()?;
        let id = DirectiveId {
            unit,
            slot: u32::try_from(slot).expect("import capacity"),
        };
        if observe::enabled() {
            observe::count(
                "hir.directive_bytes",
                import.segments.iter().map(String::len).sum(),
            );
            observe::count("hir.directives", 1);
        }
        let mut directive = ImportDirective {
            id,
            segments: import.segments.clone(),
            kind: import_kind(&import.kind),
            span: source_location(module, Some(site.leaf)),
            root_span: source_location(module, Some(site.root)),
            visibility: import.visibility,
            resolution: match import.kind {
                ImportLeaf::Named { .. } => DirectiveResolution::Named(PerNamespace {
                    types: LookupOutcome::Absent,
                    values: LookupOutcome::Absent,
                }),
                ImportLeaf::Glob => DirectiveResolution::Glob(LookupOutcome::Pending),
            },
            direct_dependencies: BTreeSet::new(),
        };
        let path = &directive.segments;
        catalog.path_dependencies(&unit, path, &mut directive.direct_dependencies);
        let categories: &[NameNamespace] = if matches!(import.kind, ImportLeaf::Glob) {
            &[NameNamespace::Type]
        } else {
            &NameNamespace::ALL
        };
        for &namespace in categories {
            let directive_context = ImportContext {
                lookup: context.lookup.excluding(id, namespace),
                ..context
            };
            let ctx = &directive_context.lookup;
            let mut lookup = catalog.absolute(ctx, path, namespace, cancel)?;
            if matches!(import.kind, ImportLeaf::Glob)
                && matches!(lookup, LookupResult::Missing)
                && matches!(
                    catalog.absolute(ctx, path, NameNamespace::Value, cancel)?,
                    LookupResult::Found(_)
                )
            {
                lookup = LookupResult::NotNamespace;
            }
            let mut support = HashSet::default();
            let outcome = match lookup {
                LookupResult::Found(hit)
                    if matches!(import.kind, ImportLeaf::Glob)
                        || seed.allows_reexport(&hit.target, import.visibility, &unit) =>
                {
                    support = hit.support.clone();
                    support.insert((id, namespace));
                    add_dependencies(catalog, &hit, &mut directive.direct_dependencies);
                    if matches!(import.kind, ImportLeaf::Glob)
                        && expand_glob(
                            &directive_context,
                            &directive,
                            &hit,
                            &mut names,
                            &mut result.diagnostics,
                            closed.contains(&(id, namespace)),
                        )?
                    {
                        LookupOutcome::Pending
                    } else {
                        LookupOutcome::Resolved(hit.target)
                    }
                }
                LookupResult::Missing => LookupOutcome::Absent,
                LookupResult::Unresolved if closed.contains(&(id, namespace)) => {
                    LookupOutcome::Absent
                }
                LookupResult::Unresolved => LookupOutcome::Pending,
                LookupResult::Ambiguous(_) => LookupOutcome::Ambiguous,
                LookupResult::Found(_) | LookupResult::Inaccessible(_) => {
                    LookupOutcome::Inaccessible
                }
                LookupResult::NotNamespace => LookupOutcome::NotNamespace,
                LookupResult::StaleSource => LookupOutcome::StaleSource,
            };
            if let Some(name) = import.local_name().and_then(LocalName::new)
                && outcome != LookupOutcome::Absent
            {
                let mut binding = candidate(
                    &unit,
                    None,
                    BindingOrigin::NamedImport(id),
                    import.visibility,
                    directive.span,
                );
                binding.resolution = outcome;
                binding.support = support;
                names.add(namespace, name, binding);
            }
            if matches!(import.kind, ImportLeaf::Glob) && outcome == LookupOutcome::Pending {
                let mut binding = candidate(
                    &unit,
                    None,
                    BindingOrigin::GlobImport(id),
                    import.visibility,
                    directive.span,
                );
                binding.resolution = LookupOutcome::Pending;
                next_pending_globs.push(binding);
            }
            match &mut directive.resolution {
                DirectiveResolution::Named(outcomes) => outcomes[namespace] = outcome,
                DirectiveResolution::Glob(result) => *result = outcome,
            }
        }
        let outcomes = match &directive.resolution {
            DirectiveResolution::Named(outcomes) => vec![&outcomes.types, &outcomes.values],
            DirectiveResolution::Glob(outcome) => vec![outcome],
        };
        let mut failures = Vec::new();
        for outcome in &outcomes {
            let kind = match outcome {
                LookupOutcome::Ambiguous => Some(DiagnosticKind::AmbiguousImport {
                    path: path.join("::"),
                }),
                LookupOutcome::Inaccessible => Some(DiagnosticKind::ImportNotPublic {
                    path: path.join("::"),
                }),
                LookupOutcome::NotNamespace if matches!(import.kind, ImportLeaf::Glob) => {
                    Some(DiagnosticKind::InvalidGlobTarget {
                        path: path.join("::"),
                    })
                }
                LookupOutcome::NotNamespace | LookupOutcome::StaleSource => {
                    Some(DiagnosticKind::UnknownName {
                        name: path.join("::"),
                    })
                }
                _ => None,
            };
            if let Some(kind) = kind
                && !failures.contains(&kind)
            {
                failures.push(kind);
            }
        }
        if outcomes
            .iter()
            .all(|outcome| **outcome == LookupOutcome::Absent)
        {
            failures.push(DiagnosticKind::UnknownName {
                name: path.join("::"),
            });
        }
        result.diagnostics.extend(
            failures
                .into_iter()
                .map(|kind| import_error(kind, directive.span)),
        );
        // Prefix lookup observes namespaces even when the terminal fails (including
        // relative-root underflow). Keep those watcher inputs, not navigation hits.
        for end in 1..=path.len() {
            let prefix = &path[..end];
            let terminal = end == path.len();
            for &namespace in if terminal {
                categories
            } else {
                &[NameNamespace::Type]
            } {
                let ctx = context.lookup.excluding(
                    id,
                    if matches!(directive.kind, ImportKind::Glob) {
                        NameNamespace::Type
                    } else {
                        namespace
                    },
                );
                catalog.absolute(&ctx, prefix, namespace, cancel)?;
            }
        }
        dependencies.extend(directive.direct_dependencies.iter().cloned());
        result.directives.push(directive);
    }
    diagnose_bindings(module, &context, &mut names, &mut result, &mut dependencies)?;
    if let Some(prelude) = prelude {
        add_prelude(
            &context,
            prelude,
            &mut names,
            &mut result,
            &mut dependencies,
        )?;
    }
    result.import_reads = Arc::new(reads.into_inner());
    result.dependencies = dependencies.into_iter().collect();
    result.scope = Arc::new(names);
    Ok((result, next_pending_globs))
}

fn expand_glob(
    context: &ImportContext<'_, '_>,
    directive: &ImportDirective,
    hit: &LookupHit,
    names: &mut NameTable,
    diagnostics: &mut Vec<Diagnostic>,
    closed: bool,
) -> Result<bool, Cancelled> {
    let ImportContext {
        lookup: ctx,
        catalog,
        unit,
        cancel,
        ..
    } = context;
    let ns = catalog.namespace_of(ctx, &hit.target, cancel)?;
    if let NamespaceResult::Found(namespace) = &ns {
        catalog.observe_member(ctx, *namespace, None);
    }
    let target = match ns {
        NamespaceResult::Found(ns) => catalog
            .namespaces
            .get(&ns)
            .filter(|table| table.glob_allowed)
            .map(|table| (ns, table)),
        _ => None,
    };
    let Some((ns, table)) = target else {
        diagnostics.push(import_error(
            DiagnosticKind::InvalidGlobTarget {
                path: directive.segments.join("::"),
            },
            directive.span,
        ));
        return Ok(false);
    };
    let members: BTreeSet<_> = catalog.namespace_names(&ns, &table.names).collect();
    let mut pending = !closed && !ctx.pending_globs(&ns).is_empty();
    for name in members {
        for namespace in NameNamespace::ALL {
            let lookup = catalog.lookup_member(ctx, &ns, name, namespace, cancel)?;
            if matches!(lookup, LookupResult::Unresolved) {
                pending |= !closed;
            }
            if matches!(lookup, LookupResult::Ambiguous(_)) {
                let mut binding = candidate(
                    unit,
                    None,
                    BindingOrigin::GlobImport(directive.id),
                    directive.visibility,
                    directive.span,
                );
                binding.resolution = LookupOutcome::Ambiguous;
                names.add(
                    namespace,
                    LocalName::new(name).expect("member name"),
                    binding,
                );
            }
            if let Some(member) = lookup.hit()
                && context
                    .seed
                    .allows_reexport(&member.target, directive.visibility, unit)
            {
                let mut binding = candidate(
                    unit,
                    Some(member.target),
                    BindingOrigin::GlobImport(directive.id),
                    directive.visibility,
                    directive.span,
                );
                binding.support = member.support;
                binding.support.extend(hit.support.iter().copied());
                binding.support.insert((directive.id, NameNamespace::Type));
                names.add(
                    namespace,
                    LocalName::new(name).expect("member name"),
                    binding,
                );
            }
        }
    }
    Ok(pending)
}

fn import_error(kind: DiagnosticKind, site: Option<FileSpan>) -> Diagnostic {
    Diagnostic {
        span: site.map(|site| site.range),
        ..Diagnostic::error(kind)
    }
}

fn diagnose_bindings(
    module: &LoweredModule,
    context: &ImportContext<'_, '_>,
    names: &mut NameTable,
    result: &mut ModuleImportFacts,
    dependencies: &mut BTreeSet<ModuleIdentity>,
) -> Result<(), Cancelled> {
    let catalog = context.catalog;
    for (name, slots) in &mut names.entries {
        context.cancel.check()?;
        for namespace in NameNamespace::ALL {
            let entry = &slots[namespace];
            let strong_conflict = entry.strong.len() > 1
                && entry
                    .strong
                    .iter()
                    .all(|candidate| candidate.resolution != LookupOutcome::Pending);
            let conflict = strong_conflict
                || (entry.strong.is_empty()
                    && matches!(
                        NameTable::select(&entry.globs, false),
                        LookupResult::Ambiguous(_)
                    ));
            let imported = if entry.strong.is_empty() {
                !entry.globs.is_empty()
            } else {
                entry
                    .strong
                    .iter()
                    .any(|c| matches!(c.origin, BindingOrigin::NamedImport(_)))
            };
            if conflict && imported {
                result.diagnostics.push(binding_conflict(
                    module,
                    catalog,
                    entry,
                    DiagnosticKind::DuplicateImport {
                        name: name.as_str().into(),
                    },
                    context.cancel,
                )?);
            }
            if !strong_conflict
                && !entry.strong.iter().any(|binding| {
                    matches!(binding.origin, BindingOrigin::ModuleDeclaration { .. })
                })
            {
                continue;
            }
            for candidate in &mut Arc::make_mut(slots)[namespace].strong {
                if strong_conflict
                    && let BindingOrigin::NamedImport(id) = &candidate.origin
                    && let DirectiveResolution::Named(outcomes) =
                        &mut result.directives[id.slot as usize].resolution
                {
                    outcomes[namespace] = LookupOutcome::Ambiguous;
                    candidate.resolution = LookupOutcome::Ambiguous;
                }
                if matches!(candidate.origin, BindingOrigin::ModuleDeclaration { .. }) {
                    if let Some(ResolvedTarget::Namespace(NamespaceId::Module(child))) =
                        candidate.resolution.target()
                    {
                        dependencies.extend(catalog.module_for_unit(child).cloned());
                    } else {
                        result.diagnostics.push(import_error(
                            DiagnosticKind::UnknownName {
                                name: name.as_str().into(),
                            },
                            candidate.location,
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn add_prelude(
    context: &ImportContext<'_, '_>,
    source: SourceUnit,
    names: &mut NameTable,
    result: &mut ModuleImportFacts,
    dependencies: &mut BTreeSet<ModuleIdentity>,
) -> Result<(), Cancelled> {
    let ImportContext {
        lookup: ctx,
        catalog,
        unit,
        cancel,
        ..
    } = context;
    let owner = catalog
        .module_for_unit(&source)
        .expect("selected prelude source");
    if !catalog.module_accessible(ctx, owner, cancel)? {
        result.diagnostics.push(
            Diagnostic::error(DiagnosticKind::ImportNotPublic {
                path: owner.to_string(),
            })
            .with_span(Span::default()),
        );
        return Ok(());
    }
    dependencies.insert(owner.clone());
    let ns = NamespaceId::Module(source);
    let ctx = ctx.public_only();
    // Even an empty draft can gain exports when a re-export or glob settles.
    catalog.observe_member(&ctx, ns, None);
    for name in catalog.namespace_names(&ns, &catalog.namespaces[&ns].names) {
        for namespace in NameNamespace::ALL {
            if let Some(hit) = catalog
                .lookup_member(&ctx, &ns, name, namespace, cancel)?
                .hit()
            {
                let mut binding = candidate(
                    unit,
                    Some(hit.target),
                    BindingOrigin::Prelude(ns),
                    Visibility::Private,
                    None,
                );
                binding.support = hit.support;
                names.add(
                    namespace,
                    LocalName::new(name).expect("prelude member name"),
                    binding,
                );
            }
        }
    }
    Ok(())
}

fn add_dependencies(
    catalog: &NamespaceCatalog,
    hit: &LookupHit,
    dependencies: &mut BTreeSet<ModuleIdentity>,
) {
    for origin in &hit.via {
        match origin {
            BindingOrigin::Declaration(source) => {
                dependencies.extend(catalog.module_for_unit(&source.unit).cloned());
            }
            BindingOrigin::ModuleDeclaration { unit, .. }
            | BindingOrigin::NamedImport(DirectiveId { unit, .. })
            | BindingOrigin::GlobImport(DirectiveId { unit, .. }) => {
                dependencies.extend(catalog.module_for_unit(unit).cloned());
            }
            _ => {}
        }
    }
    match &hit.target {
        ResolvedTarget::Source(source)
        | ResolvedTarget::Namespace(NamespaceId::Associated(source)) => {
            dependencies.extend(catalog.module_for_unit(&source.unit).cloned());
        }
        ResolvedTarget::Namespace(NamespaceId::Module(unit)) => {
            dependencies.extend(catalog.module_for_unit(unit).cloned());
        }
        _ => {}
    }
}
