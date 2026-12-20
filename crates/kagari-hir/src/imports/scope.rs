//! Tiered module bindings; lexical bindings remain in body scopes.
use crate::imports::{
    BindingCandidate, BindingOrigin, LocalName, ModuleImportFacts, NameEntry, ResolvedTarget,
    SourceUnit,
    bindings::{LookupOutcome, PerNamespace},
    catalog::{LookupHit, LookupResult, NamespaceCatalog},
};
use kagari_types::names::NameNamespace;
use std::{collections::BTreeMap, sync::Arc};

/// Compact module-binding outcome used by the body resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameResolution {
    /// One selected resolver target.
    Unique(ResolvedTarget),
    /// Conflicting candidates at the selected precedence tier.
    Ambiguous,
    /// A spelling exists but does not have a unique resolved destination.
    Unresolved,
}

impl NameResolution {
    /// Extracts only a unique target; ambiguous and unresolved results return `None`.
    pub fn target(self) -> Option<ResolvedTarget> {
        if let Self::Unique(target) = self {
            Some(target)
        } else {
            None
        }
    }
}

/// One module/namespace's tiered bindings, keyed by unqualified local name.
///
/// ```text
/// entries: BTreeMap<LocalName, PerNamespace<NameEntry>>
/// "sum" -> strong: [Declaration(SourceDeclRef { unit: this, item: Function(f) })]
/// "add" -> strong: [NamedImport(d) -> SourceDeclRef { unit: math, item: Function(g) }]
/// "x"   -> globs:  [GlobImport(d1) -> target, GlobImport(d2) -> target]
/// ```
///
/// Payloads are abbreviated. Local scope location does not imply local target
/// ownership. `unit` identifies the source owner when present; synthetic namespace
/// tables can have none. Function parameters and locals live in separate lexical
/// scopes owned by the semantic checker.
///
/// [`NameEntry`] explains precedence; [`Self::lookup`] is a local-name operation,
/// not qualified-path traversal or importer-relative visibility filtering.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameTable {
    /// All tiers in this assembled scope. Replacements start from their
    /// own base table, so withdrawn candidates do not carry over.
    pub(super) contributions: usize,
    /// Source owner for localizing targets; absent for synthetic namespace tables.
    pub(crate) unit: Option<SourceUnit>,
    /// Ordered local spellings and all tiered binding candidates.
    pub(crate) entries: BTreeMap<LocalName, Arc<PerNamespace<NameEntry>>>,
}

impl NameTable {
    /// Iterates the scope's unqualified spellings in order.
    pub fn spellings(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(LocalName::as_str)
    }

    /// Returns all precedence tiers for a spelling and namespace, before access filtering.
    pub fn entry(&self, name: &str, namespace: NameNamespace) -> Option<&NameEntry> {
        self.entries.get(name).map(|slots| &slots[namespace])
    }

    /// Borrows the complete lowering identity used to localize selected targets.
    pub fn source_unit(&self) -> Option<&SourceUnit> {
        self.unit.as_ref()
    }

    pub(crate) fn for_unit(unit: SourceUnit) -> Self {
        Self {
            unit: Some(unit),
            ..Default::default()
        }
    }

    /// Appends a candidate to its origin-defined tier without choosing a winner.
    pub(crate) fn add(
        &mut self,
        namespace: NameNamespace,
        name: LocalName,
        candidate: BindingCandidate,
    ) {
        self.contributions += 1;
        let entry = &mut Arc::make_mut(self.entries.entry(name).or_default())[namespace];
        match candidate.origin {
            BindingOrigin::GlobImport(_) => entry.globs.push(candidate),
            BindingOrigin::Package(_) | BindingOrigin::Prelude(_) => entry.implicit.push(candidate),
            _ => entry.strong.push(candidate),
        }
    }

    /// Returns the first nonempty precedence tier and whether it is strong.
    pub fn candidates(
        &self,
        name: &str,
        namespace: NameNamespace,
    ) -> Option<(&[BindingCandidate], bool)> {
        let entry = self.entry(name, namespace)?;
        if !entry.strong.is_empty() {
            Some((&entry.strong, true))
        } else if !entry.globs.is_empty() {
            Some((&entry.globs, false))
        } else if !entry.implicit.is_empty() {
            Some((&entry.implicit, false))
        } else {
            None
        }
    }

    /// Selects a unique canonical target while retaining equal-target weak origins; duplicate strong entries are ambiguous.
    pub fn select(candidates: &[BindingCandidate], strong: bool) -> LookupResult {
        Self::describe(Self::outcome(candidates.iter(), strong), candidates.iter())
    }

    pub(super) fn outcome<'a>(
        candidates: impl ExactSizeIterator<Item = &'a BindingCandidate> + Clone,
        strong: bool,
    ) -> LookupOutcome {
        let Some(first) = candidates.clone().next() else {
            return LookupOutcome::Absent;
        };
        if strong
            && candidates.len() > 1
            && candidates
                .clone()
                .any(|candidate| candidate.resolution == LookupOutcome::Pending)
        {
            return LookupOutcome::Pending;
        }
        if strong && candidates.len() > 1 {
            return LookupOutcome::Ambiguous;
        }
        for candidate in candidates.clone() {
            if candidate.resolution.target().is_none() {
                return candidate.resolution;
            }
        }
        let target = first.resolution.target().expect("resolved tier");
        if candidates
            .clone()
            .any(|c| c.resolution.target() != Some(target))
        {
            return LookupOutcome::Ambiguous;
        }
        LookupOutcome::Resolved(*target)
    }

    pub(super) fn describe<'a>(
        outcome: LookupOutcome,
        candidates: impl Iterator<Item = &'a BindingCandidate> + Clone,
    ) -> LookupResult {
        match outcome {
            LookupOutcome::Absent => LookupResult::Missing,
            LookupOutcome::Pending => LookupResult::Unresolved,
            LookupOutcome::Inaccessible => {
                LookupResult::Inaccessible(candidates.cloned().collect())
            }
            LookupOutcome::Ambiguous => LookupResult::Ambiguous(candidates.cloned().collect()),
            LookupOutcome::NotNamespace => LookupResult::NotNamespace,
            LookupOutcome::StaleSource => LookupResult::StaleSource,
            LookupOutcome::Resolved(target) => LookupResult::Found(LookupHit {
                support: candidates
                    .clone()
                    .min_by_key(|candidate| candidate.support.len())
                    .expect("nonempty tier")
                    .support
                    .clone(),
                namespace: target.namespace(),
                target,
                via: candidates.map(|c| c.origin.clone()).collect(),
            }),
        }
    }

    /// Looks up one local spelling without projecting the selected source or namespace address.
    ///
    /// Returns `None` when the spelling is absent/invalid, distinct from
    /// `Some(Unresolved)` when a binding exists without a target. This does not walk
    /// `::` suffixes or filter visibility for a foreign importer.
    pub fn lookup(&self, name: &str, namespace: NameNamespace) -> Option<NameResolution> {
        self.candidates(name, namespace)
            .map(|(c, strong)| match Self::outcome(c.iter(), strong) {
                LookupOutcome::Resolved(target) => NameResolution::Unique(target),
                LookupOutcome::Ambiguous => NameResolution::Ambiguous,
                _ => NameResolution::Unresolved,
            })
    }
}

/// Braced constructors and patterns prefer the type binding; only an enum
/// variant can supply the fallback value binding. Keep the selected lookup's
/// payload so graph construction retains the route through a re-export.
pub fn lookup_named_fields<T>(
    mut lookup: impl FnMut(NameNamespace) -> Option<T>,
    is_variant: impl Fn(&T) -> bool,
) -> Option<T> {
    lookup(NameNamespace::Type).or_else(|| lookup(NameNamespace::Value).filter(is_variant))
}

/// Shared module-level lookup inputs prepared before traversing bodies.
#[derive(Debug, Clone)]
pub struct DeclarationNames {
    /// Shared directives, dependencies and scope facts for this source unit.
    pub imports: Arc<ModuleImportFacts>,
    /// Shared immutable namespace catalog for qualified lookup.
    pub catalog: Arc<NamespaceCatalog>,
    /// The module's shared name table; separate from body lexical scopes.
    pub items: Arc<NameTable>,
}
