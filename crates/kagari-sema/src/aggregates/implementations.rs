//! Bounded trait matching, inherited constraints, defaults and associated-type normalization.

#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};
use crate::{
    aggregates::{
        CatalogView, ModuleBuilder,
        traits::{MethodDefault, MethodSignature},
    },
    declarations::Declarations,
    language::{semantics as traits, semantics::ProtocolSemantics},
    resolver::resolved::ResolvedName,
    typeck::{
        GenericBounds, ModuleSignatures, aliases, check::possibly_overlapping_impls,
        table::match_implementation_header,
    },
    types::{AssociatedTypeFamily, NamedGenericParam, NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_hir::collections::HashSet;
use kagari_types::{
    language::{Protocol, binding, conversion::is_library_forwarding_trait},
    ty::{NominalTy, Ty, TyKind},
};
use search::{BoundCheck, ProofOutcome, RootSearch, SearchCost, SelectionOutcome};

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
};
use std::collections::BTreeMap;

/// Cancellation or resource exhaustion during bounded trait implementation search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImplementationSearchError {
    /// Cooperative cancellation interrupted search.
    Cancelled,
    /// Candidate/depth or inheritance expansion budget was exhausted.
    LimitExceeded,
}

/// Explicit candidate/depth limits for one implementation lookup.
#[derive(Debug, Clone, Copy)]
pub struct ImplementationSearchLimits {
    /// Maximum visible bucket inspections and other bounded proof work, including recursive requirements.
    pub max_checks: usize,
    /// Maximum nested implementation requirements.
    pub max_depth: usize,
}

/// Caller-owned assumptions, resource limits and cancellation for one implementation search.
#[derive(Clone, Copy)]
pub struct ImplementationSearchContext<'a> {
    /// Bounds available at the query site, including open generic receivers.
    pub assumptions: &'a GenericBounds,
    /// Candidate and recursive requirement limits for this query.
    pub limits: ImplementationSearchLimits,
    /// Cancellation shared with the calling analysis or lowering operation.
    pub cancel: &'a CancellationToken,
}

/// Per-search candidate/depth accounting, caller assumptions and guarded intrinsic-default exploration.
struct SearchBudget<'a> {
    checks_left: usize,
    depth: usize,
    limits: ImplementationSearchLimits,
    min_remaining_depth: usize,
    replay_safe: bool,
    cancel: &'a CancellationToken,
    assumptions: &'a GenericBounds,
    defaults: HashSet<(Protocol, Ty)>,
}

impl<'a> SearchBudget<'a> {
    fn new(context: ImplementationSearchContext<'a>) -> Result<Self, ImplementationSearchError> {
        context
            .cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        Ok(Self {
            checks_left: context.limits.max_checks,
            depth: 0,
            limits: context.limits,
            min_remaining_depth: 0,
            replay_safe: true,
            cancel: context.cancel,
            assumptions: context.assumptions,
            defaults: HashSet::default(),
        })
    }

    fn nested<T>(
        &mut self,
        search: impl FnOnce(&mut Self) -> Result<T, ImplementationSearchError>,
    ) -> Result<T, ImplementationSearchError> {
        self.require_depth()?;
        self.depth += 1;
        let result = search(self);
        self.depth -= 1;
        result
    }

    // A growing obligation (e.g. T -> (T, T)) can exhaust the type-size limit
    // long before it exhausts the number or depth of candidate checks.
    fn check_expansion(
        &self,
        ty: &Ty,
        bindings: &TypeSubstitution,
    ) -> Result<(), ImplementationSearchError> {
        if !aliases::within_expansion_limit(ty, bindings, self.cancel) {
            self.cancel
                .check()
                .map_err(|_| ImplementationSearchError::Cancelled)?;
            return Err(ImplementationSearchError::LimitExceeded);
        }
        Ok(())
    }

    fn assumes(&mut self, required: &NominalTy, actual: &Ty) -> bool {
        let Some(witness) = self.assumptions.get(actual).and_then(|bounds| {
            bounds
                .iter()
                .find(|bound| bound.satisfies_for(required, actual))
        }) else {
            return false;
        };
        self.replay_safe &= !witness.is_unresolved();
        true
    }

    fn check_cancel(&self) -> Result<(), ImplementationSearchError> {
        self.cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)
    }

    fn require_depth(&mut self) -> Result<(), ImplementationSearchError> {
        if self.depth >= self.limits.max_depth {
            return Err(ImplementationSearchError::LimitExceeded);
        }
        self.min_remaining_depth = self.min_remaining_depth.max(self.depth + 1);
        Ok(())
    }

    fn exclude_replay(&mut self) {
        self.replay_safe = false;
    }

    fn observe_type(&mut self, ty: &Ty) {
        self.replay_safe &= !ty.is_unresolved();
    }

    fn observe_application(&mut self, interface: &NominalTy) {
        self.replay_safe &= !interface.is_unresolved();
    }

    fn observe_candidate_receiver(&mut self, receiver: &Ty) {
        // The index canonicalizes dynamic receiver heads, even for an empty bucket.
        if matches!(receiver.kind(), TyKind::Trait(_)) {
            self.exclude_replay();
        }
    }

    fn observe_canonical_input(&mut self, ty: &Ty) {
        // Canonicalization walks dynamic values with its own limits/token and
        // recovers from invalid ancestry. The no-interface fast path is safe.
        if ty.contains_interface() {
            self.exclude_replay();
        }
        self.observe_type(ty);
    }

    fn cost(&self) -> SearchCost {
        SearchCost {
            checks_used: self.limits.max_checks - self.checks_left,
            min_remaining_depth: self.min_remaining_depth,
            replay_safe: self.replay_safe,
        }
    }

    fn replay(&mut self, cost: SearchCost) -> Result<bool, ImplementationSearchError> {
        self.check_cancel()?;
        if !cost.replay_safe {
            return Ok(false);
        }
        if self.checks_left < cost.checks_used
            || self.limits.max_depth - self.depth < cost.min_remaining_depth
        {
            return Err(ImplementationSearchError::LimitExceeded);
        }
        self.checks_left -= cost.checks_used;
        self.min_remaining_depth = self
            .min_remaining_depth
            .max(self.depth + cost.min_remaining_depth);
        Ok(true)
    }

    // The shared counter also bounds intrinsic proofs and projection rewrites.
    fn charge_check(&mut self) -> Result<(), ImplementationSearchError> {
        #[cfg(test)]
        checkpoint(Checkpoint::TraitCandidates);
        self.check_cancel()?;
        if self.checks_left == 0 {
            return Err(ImplementationSearchError::LimitExceeded);
        }
        self.checks_left -= 1;
        Ok(())
    }
}

/// A generic implementation pattern and the members selected when it applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplementationSignature {
    /// Associated member definition to parameterized output implementation.
    pub associated_type_families: BTreeMap<DefinitionId, AssociatedTypeFamily>,
    /// Canonical semantic definition identity used as the catalog key.
    pub id: DefinitionId,
    /// Implemented trait application, possibly containing implementation binders.
    pub trait_type: NominalTy,
    /// Receiver type pattern to match against the requested concrete/generic type.
    pub for_type: Ty,
    /// Generic binders in declaration order, identified by owner and position.
    pub generic_params: Vec<NamedGenericParam>,
    /// Checked generic constraints used during application/implementation selection.
    pub bounds: GenericBounds,
    /// Trait method identity to implementation method identity.
    pub methods: BTreeMap<DefinitionId, DefinitionId>,
    /// Omitted method placements keyed by the authored trait method.
    pub(crate) default_placements: BTreeMap<DefinitionId, DefinitionId>,
}

enum ImplementationMatch {
    NotApplicable,
    OutputMismatch,
    Exact(TypeSubstitution),
}

impl ImplementationMatch {
    fn is_exact(&self) -> bool {
        matches!(self, Self::Exact(_))
    }
}

#[derive(Default)]
struct ApplicationScan<'a> {
    exact: Vec<(&'a ImplementationSignature, TypeSubstitution)>,
    output_mismatches: usize,
}

impl<'a> CatalogView<'a> {
    /// Additional protocol semantics, independent of the package orphan check.
    pub fn standard_override_error(
        &self,

        implementation: &ImplementationSignature,
        cancel: &CancellationToken,
    ) -> Result<Option<&'static str>, Cancelled> {
        cancel.check()?;
        let protocol = Protocol::from_definition(&implementation.trait_type.declaration);
        if is_library_forwarding_trait(&implementation.trait_type.declaration) {
            return Ok((!forwarding::canonical_header(implementation))
                .then_some("only the canonical core::convert blanket implementation is allowed"));
        }
        if matches!((implementation.for_type).kind(), TyKind::Parameter(_))
            && protocol.is_some_and(|kind| kind != Protocol::From)
        {
            return Ok(Some(
                "a standard protocol implementation cannot have a bare receiver parameter",
            ));
        }
        if protocol == Some(Protocol::From)
            && implementation
                .trait_type
                .arguments
                .first()
                .is_some_and(|input| {
                    if input == &implementation.for_type {
                        return true;
                    }
                    match (input.kind(), implementation.for_type.kind()) {
                        (TyKind::Parameter(_), _) => {
                            !occurs_in_constructor(input, &implementation.for_type)
                        }
                        (_, TyKind::Parameter(_)) => {
                            !occurs_in_constructor(&implementation.for_type, input)
                        }
                        _ => possibly_overlapping_impls(input, &implementation.for_type),
                    }
                })
        {
            return Ok(Some("identity From<T> for T is supplied by the language"));
        }

        let Some(protocol) = protocol else {
            return Ok(None);
        };
        if protocol.iteration() {
            let other = if protocol == Protocol::Iterator {
                Protocol::Iterable
            } else {
                Protocol::Iterator
            };
            if let Some(other) = self.protocol(other) {
                for candidate in self.trait_implementations(other, None, cancel) {
                    if possibly_overlapping_impls(&candidate?.for_type, &implementation.for_type) {
                        return Ok(Some("Iterator already supplies identity Iterable"));
                    }
                }
            }
        }
        if matches!(protocol, Protocol::Debug | Protocol::Display) {
            return Ok(
                matches!((implementation.for_type).kind(), TyKind::Builtin(_))
                    .then_some("formatting for primitive types is supplied by the language"),
            );
        }

        if !protocol.equality_protocol() {
            return Ok(None);
        }
        for required in [Protocol::PartialEq, Protocol::Eq] {
            if protocol == Protocol::PartialEq
                || protocol == Protocol::Eq && required == Protocol::Eq
            {
                continue;
            }
            let selection = required.nominal(self).map(|interface| {
                self.concrete_interface_implementation(
                    &interface,
                    &implementation.for_type,
                    &implementation.bounds,
                    ImplementationSearchLimits {
                        max_checks: 4096,
                        max_depth: 64,
                    },
                    cancel,
                )
            });
            if matches!(selection, Some(Err(ImplementationSearchError::Cancelled))) {
                return Err(Cancelled);
            }
            if !matches!(selection, Some(Ok(Some(_)))) {
                return Ok(Some(
                    "custom Eq requires explicit PartialEq; custom Hash requires explicit PartialEq and Eq under the same bounds",
                ));
            }
        }
        Ok(None)
    }

    /// Checks a standard protocol with 4,096 candidate checks and depth 64; an exhausted search returns false.
    pub fn standard_protocol_holds(
        &self,

        protocol: Protocol,
        ty: &Ty,
        assumptions: &GenericBounds,
    ) -> bool {
        let context = ImplementationSearchContext {
            assumptions,
            limits: ImplementationSearchLimits {
                max_checks: 4096,
                max_depth: 64,
            },
            cancel: &CancellationToken::default(),
        };
        matches!(
            RootSearch::new(self, context).and_then(|mut root| root.standard(protocol, ty)),
            Ok(ProofOutcome::Proven)
        )
    }

    fn standard_holds(
        &self,
        protocol: Protocol,
        ty: &Ty,
        visiting: &mut HashSet<(NominalTy, Ty)>,
        budget: &mut SearchBudget<'_>,
    ) -> Result<bool, ImplementationSearchError> {
        budget.charge_check()?;
        budget.observe_type(ty);
        let interface = protocol.nominal(self);
        if interface
            .as_ref()
            .is_some_and(|interface| visiting.contains(&(interface.clone(), ty.clone())))
        {
            budget.exclude_replay();
            return Ok(false);
        }
        if let TyKind::Trait(receiver_interface) = ty.kind() {
            let closure = self.trait_closure(receiver_interface, ty, budget.cancel)?;
            if let Some(parent) = closure.iter().find(|parent| {
                interface
                    .as_ref()
                    .is_some_and(|required| parent.satisfies(required))
            }) {
                budget.observe_application(parent);
                return Ok(true);
            }
        }
        if budget.defaults.contains(&(protocol, ty.clone())) {
            budget.exclude_replay();
            return Ok(true);
        }
        // Even an assumption hit below requires one available level.
        budget.require_depth()?;
        if let Some(constraints) = budget.assumptions.get(ty) {
            for constraint in constraints {
                let nominal = constraint;
                if Some(nominal) == interface.as_ref()
                    || protocol == Protocol::PartialEq
                        && Protocol::Eq.nominal(self).as_ref() == Some(nominal)
                {
                    return Ok(true);
                }
            }
        }
        budget.depth += 1;
        let result = (|| {
            if matches!(
                (ty).kind(),
                TyKind::Array(_)
                    | TyKind::Trait(_)
                    | TyKind::NativeObject(_)
                    | TyKind::Struct(_)
                    | TyKind::Enum(_)
            ) {
                if let Some(interface) = &interface {
                    budget.observe_candidate_receiver(ty);
                    for candidate in
                        self.implementation_candidates(&interface.declaration, ty, budget.cancel)
                    {
                        let implementation =
                            candidate.map_err(|_| ImplementationSearchError::Cancelled)?;
                        if self
                            .check_implementation(implementation, interface, ty, visiting, budget)?
                            .is_exact()
                        {
                            return Ok(true);
                        }
                    }
                }
                if matches!(protocol, Protocol::Eq | Protocol::Hash)
                    && let Some(equality) = Protocol::PartialEq.nominal(self)
                {
                    budget.observe_candidate_receiver(ty);
                    for candidate in
                        self.implementation_candidates(&equality.declaration, ty, budget.cancel)
                    {
                        let implementation =
                            candidate.map_err(|_| ImplementationSearchError::Cancelled)?;
                        if self
                            .check_implementation(implementation, &equality, ty, visiting, budget)?
                            .is_exact()
                        {
                            return Ok(false);
                        }
                    }
                }
            }
            if protocol == Protocol::Iterable
                && self.standard_holds(Protocol::Iterator, ty, visiting, budget)?
            {
                return Ok(true);
            }
            if !protocol.equality_protocol() {
                return Ok(traits::intrinsic_holds(
                    protocol,
                    ty,
                    None,
                    budget.assumptions,
                ));
            }
            let members = match ty.kind() {
                TyKind::Tuple(members) => Some(members.clone()),
                TyKind::Enum(n) if binding::member_comparison(&n.declaration) => {
                    if let Some(declaration) = self.enumeration(&n.declaration) {
                        let substitution = declaration
                            .generic_params
                            .iter()
                            .cloned()
                            .zip(n.arguments.iter().cloned())
                            .collect();
                        Some(
                            declaration
                                .variants
                                .iter()
                                .flat_map(|v| {
                                    v.payload.iter().map(|ty| ty.substitute(&substitution))
                                })
                                .collect(),
                        )
                    } else {
                        return Ok(false);
                    }
                }
                _ => None,
            };
            if let Some(members) = members {
                budget.defaults.insert((protocol, ty.clone()));
                let result = (|| {
                    for member in members {
                        if !self.standard_holds(protocol, &member, visiting, budget)? {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                })();
                budget.defaults.remove(&(protocol, ty.clone()));
                result
            } else {
                Ok(traits::intrinsic_holds(
                    protocol,
                    ty,
                    None,
                    budget.assumptions,
                ))
            }
        })();
        budget.depth -= 1;
        result
    }

    /// Normalizes associated projections using available checked implementation/family facts.
    pub fn normalize_type(&self, ty: &Ty) -> Ty {
        if !ty.contains_projection() {
            return ty.clone();
        }
        let context = ImplementationSearchContext {
            assumptions: &GenericBounds::default(),
            // HeaderOnly uses the legacy fixed traversal limits, not these counters.
            limits: ImplementationSearchLimits {
                max_checks: 0,
                max_depth: 0,
            },
            cancel: &CancellationToken::default(),
        };
        RootSearch::new(self, context)
            .and_then(|mut root| root.normalize(ty, BoundCheck::HeaderOnly))
            .map_or_else(|_| Ty::error(), |output| output.into_type(ty))
    }
}

impl ModuleBuilder {
    pub(super) fn add_implementations(
        &mut self,
        declarations: &Declarations,
        signatures: &ModuleSignatures,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        for (id, trait_type, for_type, generic_params, bounds, methods) in
            signatures.signature_facts().implementation_entries()
        {
            cancel.check()?;
            let mut method_identities = BTreeMap::new();
            for (trait_method, function) in methods {
                cancel.check()?;
                let Some(declaration) = declarations.definition(ResolvedName::Function(*function))
                else {
                    continue;
                };
                method_identities.insert(trait_method.clone(), declaration.clone());
            }
            self.implementations.insert(
                id.clone(),
                ImplementationSignature {
                    associated_type_families: signatures
                        .signature_facts()
                        .associated_type_families
                        .iter()
                        .filter_map(|(member, family)| {
                            if member.parent() != Some(id) {
                                return None;
                            }
                            let name = member.name()?;
                            Some((
                                declarations
                                    .member(
                                        &trait_type.declaration,
                                        DefinitionKind::AssociatedType,
                                        name,
                                        0,
                                    )?
                                    .clone(),
                                family.clone(),
                            ))
                        })
                        .collect(),
                    id: id.clone(),
                    trait_type: trait_type.clone(),
                    for_type: for_type.clone(),
                    generic_params: generic_params.to_vec(),
                    bounds: bounds.clone(),
                    methods: method_identities,
                    default_placements: declarations.implicit_methods(id).collect(),
                },
            );
        }
        Ok(())
    }
}

impl<'a> CatalogView<'a> {
    /// Finds a unique matching method and implementation arguments, including ordinary defaults.
    /// Returns `None` for no matching method or ambiguity.
    ///
    /// # Errors
    ///
    /// Returns caller cancellation or candidate/depth exhaustion, including cancellation
    /// when the catalog has no candidates.
    pub fn implementation_method(
        &self,

        method: &DefinitionId,
        trait_type: &NominalTy,
        receiver: &Ty,
        context: ImplementationSearchContext<'_>,
    ) -> Result<Option<(DefinitionId, Vec<Ty>)>, ImplementationSearchError> {
        let Some((implementation, arguments)) =
            self.selected_application(trait_type, receiver, context)?
        else {
            return Ok(None);
        };
        Ok(self
            .implementation_method_target(implementation, method)
            .map(|target| (target.clone(), arguments)))
    }

    /// Select an explicit method or the ordinary impl-owned placement of its default.
    /// Script and Native defaults use the same selection and applied impl environment.
    pub fn implementation_method_target<'implementation>(
        &self,
        implementation: &'implementation ImplementationSignature,
        method: &DefinitionId,
    ) -> Option<&'implementation DefinitionId> {
        self.implementation_signature(&implementation.id)?;
        let signature = self.trait_method(method)?;
        if signature.owner != implementation.trait_type.declaration {
            return None;
        }
        if let Some(target) = implementation.methods.get(method) {
            return Some(target);
        }
        if matches!(
            signature.default,
            Some(MethodDefault::Script | MethodDefault::Native)
        ) {
            return implementation.default_placements.get(method);
        }
        None
    }

    /// Finds the authored default for a checked, impl-owned materialization identity.
    pub fn default_method(
        &self,
        target: &DefinitionId,
    ) -> Option<(&'a ImplementationSignature, &'a MethodSignature)> {
        let implementation = self.implementation_signature(target.parent()?)?;
        let method = implementation
            .default_placements
            .iter()
            .find_map(|(method, placement)| (placement == target).then_some(method))?;
        let signature = self.trait_method(method)?;
        matches!(
            signature.default,
            Some(MethodDefault::Script | MethodDefault::Native)
        )
        .then_some((implementation, signature))
    }

    /// Collects selected implementation/default method identities for a recorded implementation.
    pub fn implementation_methods(
        &self,

        implementation: &ImplementationSignature,
    ) -> Vec<DefinitionId> {
        self.trait_(&implementation.trait_type.declaration)
            .into_iter()
            .flat_map(|contract| &contract.methods)
            .filter_map(|method| self.implementation_method_target(implementation, &method.id))
            .cloned()
            .collect()
    }

    /// Selects a concrete implementation identity and applied arguments under explicit search limits.
    ///
    /// Returns `None` when no unique admissible concrete implementation is selected.
    ///
    /// # Errors
    ///
    /// Returns cancellation or candidate/depth exhaustion.
    pub fn concrete_interface_implementation(
        &self,

        trait_type: &NominalTy,
        receiver: &Ty,
        assumptions: &GenericBounds,
        limits: ImplementationSearchLimits,
        cancel: &CancellationToken,
    ) -> Result<Option<(DefinitionId, Vec<Ty>)>, ImplementationSearchError> {
        Ok(self
            .selected_application(
                trait_type,
                receiver,
                ImplementationSearchContext {
                    assumptions,
                    limits,
                    cancel,
                },
            )?
            .map(|(implementation, arguments)| (implementation.id.clone(), arguments)))
    }

    fn selected_application(
        &self,

        interface: &NominalTy,
        receiver: &Ty,
        context: ImplementationSearchContext<'_>,
    ) -> Result<Option<(&ImplementationSignature, Vec<Ty>)>, ImplementationSearchError> {
        let SelectionOutcome::Unique {
            implementation,
            substitution,
        } = RootSearch::new(self, context)?.select(interface, receiver)?
        else {
            return Ok(None);
        };
        let implementation = self
            .implementation_signature(&implementation)
            .expect("selected implementation in this catalog view");
        let arguments = implementation
            .generic_params
            .iter()
            .map(|parameter| {
                substitution
                    .get(parameter)
                    .expect("complete impl substitution")
                    .clone()
            })
            .collect();
        Ok(Some((implementation, arguments)))
    }

    /// Discharges an applied bound from caller assumptions, declared projection
    /// bounds, or one applicable implementation. Open receivers use the same
    /// exact implementation search as concrete receivers.
    pub(crate) fn proves_requirement(
        &self,

        required: &NominalTy,
        actual: &Ty,
        context: ImplementationSearchContext<'_>,
    ) -> Result<bool, ImplementationSearchError> {
        Ok(RootSearch::new(self, context)?.proof(required, actual)? == ProofOutcome::Proven)
    }

    /// Counts matching implementations under caller-provided candidate/depth limits.
    ///
    /// # Errors
    ///
    /// Returns cancellation or exhausted search limits instead of treating them as no match.
    pub fn implementation_count_bounded(
        &self,

        trait_type: &NominalTy,
        receiver: &Ty,
        context: ImplementationSearchContext<'_>,
    ) -> Result<usize, ImplementationSearchError> {
        self.count_with(trait_type, receiver, &mut SearchBudget::new(context)?)
    }

    fn count_with(
        &self,
        trait_type: &NominalTy,
        receiver: &Ty,
        budget: &mut SearchBudget<'_>,
    ) -> Result<usize, ImplementationSearchError> {
        let mut visiting = HashSet::default();
        let applications = self.scan_applications(trait_type, receiver, &mut visiting, budget)?;
        let mut count = applications.exact.len();
        // Ordinary declarations have already been searched with this budget.
        if count == 0
            && let Some(protocol) = Protocol::from_definition(&trait_type.declaration)
        {
            let intrinsic = if protocol.iteration() {
                // A unique explicit Iterable owns these outputs even if the request
                // rejected them. Dynamic interface values instead use their own view.
                let explicit_precedes_adaptation = protocol == Protocol::Iterable
                    && applications.output_mismatches == 1
                    && !matches!(receiver.kind(), TyKind::Trait(_));
                !explicit_precedes_adaptation
                    && self.iteration_applies_after_search(
                        protocol,
                        trait_type,
                        receiver,
                        &mut visiting,
                        budget,
                    )?
            } else if protocol.equality_protocol()
                && trait_type.arguments.is_empty()
                && trait_type.associated_types.is_empty()
            {
                self.standard_holds(protocol, receiver, &mut visiting, budget)?
            } else {
                traits::intrinsic_shape_applies(
                    protocol,
                    trait_type,
                    receiver,
                    self,
                    budget.assumptions,
                )
            };
            count = usize::from(intrinsic);
        }
        budget
            .cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        Ok(count)
    }

    fn iteration_applies_after_search(
        &self,
        protocol: Protocol,
        interface: &NominalTy,
        receiver: &Ty,
        visiting: &mut HashSet<(NominalTy, Ty)>,
        budget: &mut SearchBudget<'_>,
    ) -> Result<bool, ImplementationSearchError> {
        if !interface.arguments.is_empty()
            || self.protocol(protocol) != Some(&interface.declaration)
        {
            return Ok(false);
        }
        if let TyKind::Trait(view) = receiver.kind() {
            let inherited = self.interface_closure(view, receiver, budget.cancel)?;
            return Ok(
                traits::iteration_view_outputs(protocol, receiver, self, &inherited).is_some_and(
                    |outputs| {
                        for output in outputs.values() {
                            budget.observe_type(output);
                        }
                        traits::iteration_outputs_match(interface, &outputs)
                    },
                ),
            );
        }
        let Some(mut iterator) = traits::iterator_requirement(self, interface, receiver) else {
            return Ok(false);
        };
        let expected_item = iterator.associated_types.pop_first();
        if let Some(outputs) = self.assumed_iteration_outputs(protocol, receiver, budget)? {
            if traits::iteration_outputs_match(interface, &outputs) {
                return Ok(true);
            }
            // An assumption can name Item symbolically; resolve that projection only if needed.
            let Some((_, expected)) = expected_item else {
                return Ok(false);
            };
            let Some(item) = self
                .associated_member(&interface.declaration, "Item")
                .and_then(|member| outputs.get(member))
            else {
                return Ok(false);
            };
            return Ok(self.normalize_for_search(item, visiting, budget)? == expected);
        }

        budget
            .cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        budget.nested(|budget| {
            // Select Iterator without the Item filter: an output constraint must not
            // turn an ambiguous iterator into an available identity adaptation.
            let applications = self.explicit_applications(&iterator, receiver, visiting, budget)?;
            let [(implementation, substitution)] = applications.as_slice() else {
                return Ok(false);
            };
            let Some((member, expected)) = expected_item else {
                return Ok(true);
            };
            let Some(output) = implementation.trait_type.associated_types.get(&member) else {
                return Ok(false);
            };
            budget.check_expansion(output, substitution)?;
            let item =
                self.normalize_for_search(&output.substitute(substitution), visiting, budget)?;
            Ok(item == expected)
        })
    }

    fn assumed_iteration_outputs(
        &self,
        protocol: Protocol,
        receiver: &Ty,
        budget: &mut SearchBudget<'_>,
    ) -> Result<Option<BTreeMap<DefinitionId, Ty>>, ImplementationSearchError> {
        // Unlike `iteration_outputs`, this helper does no independent search or
        // normalization. Its symbolic Item is normalized by the caller if needed.
        budget.check_cancel()?;
        let outputs =
            traits::assumed_iteration_outputs(protocol, receiver, self, budget.assumptions);
        if let Some(outputs) = &outputs {
            for output in outputs.values() {
                budget.observe_type(output);
            }
        }
        budget.check_cancel()?;
        Ok(outputs)
    }

    fn explicit_applications(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        visiting: &mut HashSet<(NominalTy, Ty)>,
        budget: &mut SearchBudget<'_>,
    ) -> Result<Vec<(&ImplementationSignature, TypeSubstitution)>, ImplementationSearchError> {
        Ok(self
            .scan_applications(interface, receiver, visiting, budget)?
            .exact)
    }

    fn scan_applications(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        visiting: &mut HashSet<(NominalTy, Ty)>,
        budget: &mut SearchBudget<'_>,
    ) -> Result<ApplicationScan<'_>, ImplementationSearchError> {
        let mut applications = ApplicationScan::default();
        budget.observe_application(interface);
        budget.observe_type(receiver);
        budget.observe_candidate_receiver(receiver);
        for candidate in
            self.implementation_candidates(&interface.declaration, receiver, budget.cancel)
        {
            let implementation = candidate.map_err(|_| ImplementationSearchError::Cancelled)?;
            match self.check_implementation(
                implementation,
                interface,
                receiver,
                visiting,
                budget,
            )? {
                ImplementationMatch::NotApplicable => {}
                ImplementationMatch::OutputMismatch => applications.output_mismatches += 1,
                ImplementationMatch::Exact(substitution) => {
                    applications.exact.push((implementation, substitution));
                    if applications.exact.len() == 2 {
                        break;
                    }
                }
            }
        }
        Ok(applications)
    }

    fn normalize_requirement(
        &self,
        mut required: NominalTy,
        visiting: &mut HashSet<(NominalTy, Ty)>,
        budget: &mut SearchBudget<'_>,
    ) -> Result<NominalTy, ImplementationSearchError> {
        budget.observe_application(&required);
        for ty in required
            .arguments
            .iter_mut()
            .chain(required.associated_types.values_mut())
        {
            if ty.contains_projection() {
                *ty = self.normalize_for_search(ty, visiting, budget)?;
            }
        }
        Ok(required)
    }

    fn impl_bound_holds(
        &self,
        required: NominalTy,
        actual: &Ty,
        visiting: &mut HashSet<(NominalTy, Ty)>,
        budget: &mut SearchBudget<'_>,
    ) -> Result<bool, ImplementationSearchError> {
        let required = self.normalize_requirement(required, visiting, budget)?;
        if budget.assumes(&required, actual) {
            return Ok(true);
        }
        if let Some(protocol) = Protocol::from_definition(&required.declaration) {
            if required.arguments.is_empty() && required.associated_types.is_empty() {
                // Structural equality needs checked overrides and core enum payloads.
                if self.standard_holds(protocol, actual, visiting, budget)? {
                    return Ok(true);
                }
                if protocol.equality_protocol() {
                    return Ok(false);
                }
            }
            let intrinsic = if protocol.iteration() {
                self.assumed_iteration_outputs(protocol, actual, budget)?
                    .is_some_and(|outputs| traits::iteration_outputs_match(&required, &outputs))
            } else {
                traits::intrinsic_applies_bounded(&required, actual, self, budget.assumptions)
            };
            if intrinsic {
                return Ok(true);
            }
        }
        let matches = self.explicit_applications(&required, actual, visiting, budget)?;
        if !matches.is_empty() {
            return Ok(matches.len() == 1);
        }
        if let Some(iterator) = traits::iterator_requirement(self, &required, actual) {
            return self.assumed_or_declared(&iterator, actual, visiting, budget);
        }
        Ok(false)
    }

    fn assumed_or_declared(
        &self,
        required: &NominalTy,
        actual: &Ty,
        visiting: &mut HashSet<(NominalTy, Ty)>,
        budget: &mut SearchBudget<'_>,
    ) -> Result<bool, ImplementationSearchError> {
        Ok(budget.assumes(required, actual)
            || self
                .explicit_applications(required, actual, visiting, budget)?
                .len()
                == 1)
    }

    fn check_implementation(
        &self,
        implementation: &ImplementationSignature,
        trait_type: &NominalTy,
        receiver: &Ty,
        visiting: &mut HashSet<(NominalTy, Ty)>,
        budget: &mut SearchBudget<'_>,
    ) -> Result<ImplementationMatch, ImplementationSearchError> {
        budget.charge_check()?;
        // Canonicalization changes nested value types, never the root trait or
        // its arity. Reject impossible headers before cloning/expanding types,
        // but after charging this candidate so limits and cancellation stay exact.
        if implementation.trait_type.declaration != trait_type.declaration
            || implementation.trait_type.arguments.len() != trait_type.arguments.len()
        {
            return Ok(ImplementationMatch::NotApplicable);
        }
        // Operation requirements may be raised from executable value types.
        // Compare canonical nested values while retaining exact root constraints.
        budget.observe_canonical_input(receiver);
        budget.observe_canonical_input(&implementation.for_type);
        for interface in [&implementation.trait_type, trait_type] {
            for ty in interface
                .arguments
                .iter()
                .chain(interface.associated_types.values())
            {
                budget.observe_canonical_input(ty);
            }
        }
        let receiver = self.canonical_value_type(receiver);
        let implemented = self.canonical_interface_application(&implementation.trait_type);
        let requested = self.canonical_interface_application(trait_type);
        let pattern = self.canonical_value_type(&implementation.for_type);
        let Some(matched) = match_implementation_header(
            &implemented,
            &requested,
            &pattern,
            &receiver,
            &implementation.generic_params,
        ) else {
            return Ok(ImplementationMatch::NotApplicable);
        };

        // Header matching binds only generic parameters, never receiver entries.
        for ty in matched.values() {
            budget.observe_type(ty);
        }
        let key = (trait_type.clone(), receiver.clone());
        if !visiting.insert(key.clone()) {
            budget.exclude_replay();
            return Ok(ImplementationMatch::NotApplicable);
        }
        let application = (|| {
            for (parameter, constraints) in &implementation.bounds {
                budget.observe_type(parameter);
                budget.check_expansion(parameter, &matched)?;
                let actual =
                    self.normalize_for_search(&parameter.substitute(&matched), visiting, budget)?;
                for constraint in constraints {
                    budget.check_expansion(&Ty::interface(constraint.clone()), &matched)?;
                    let required = constraint.substitute(&matched);
                    if !budget.nested(|budget| {
                        self.impl_bound_holds(required, &actual, visiting, budget)
                    })? {
                        return Ok(ImplementationMatch::NotApplicable);
                    }
                }
            }
            for (member, expected) in &requested.associated_types {
                let Some(output) = implemented.associated_types.get(member) else {
                    return Ok(ImplementationMatch::OutputMismatch);
                };
                budget.check_expansion(output, &matched)?;
                let actual =
                    self.normalize_for_search(&output.substitute(&matched), visiting, budget)?;
                let expected = self.normalize_for_search(expected, visiting, budget)?;
                if actual != expected || actual.is_unresolved() {
                    return Ok(ImplementationMatch::OutputMismatch);
                }
            }
            Ok(ImplementationMatch::Exact(matched))
        })();
        visiting.remove(&key);
        application
    }
}

// From<T> for Wrapper<T> cannot overlap identity: T = Wrapper<T> has no finite solution.
// Associated projections are not injective constructors and provide no such proof.
fn occurs_in_constructor(parameter: &Ty, ty: &Ty) -> bool {
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        if ty == parameter {
            return true;
        }
        match ty.kind() {
            TyKind::NativeObject(n) | TyKind::Struct(n) | TyKind::Enum(n) => {
                pending.extend(&n.arguments)
            }
            TyKind::Tuple(items) => pending.extend(items),
            TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),

            TyKind::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            _ => {}
        }
    }
    false
}

/// Selection only consumes identities reserved during signature preparation.
mod forwarding;
pub(crate) mod overlap;
mod projections;
pub(crate) mod search;

#[cfg(test)]
mod tests;
