//! Receiver method surfaces shared by body checking and source tooling.

use crate::{
    aggregates::{
        CatalogView, InherentConstSignature, InherentMethodSignature,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError,
            search::{ProofOutcome, RootSearch},
        },
    },
    declarations::Declaration,
    language::semantics::{self as traits, ProtocolSemantics},
    typeck::{GenericBounds, generic_match, trait_solver::BODY_SEARCH_LIMITS},
    types::{NamedGenericParam, TyExt, TypeSubstitution},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::imports::ModuleImportFacts;
use kagari_types::{
    language::{Protocol, role::LangRole},
    ty::{NominalTy, Ty, TyKind, matching::impl_headers_overlap, refinements::merge},
};

/// Selects one applied owner for a projection. Shorthand callers supply only
/// bounds declaring the member. An explicit qualifier must match both inputs
/// and supplied equalities, not merely the trait declaration.
pub fn projection_bound(
    mut candidates: Vec<NominalTy>,
    qualifier: Option<&NominalTy>,
    cancel: &CancellationToken,
) -> Option<NominalTy> {
    if let Some(interface) = qualifier {
        candidates.retain(|bound| {
            bound.declaration == interface.declaration
                && bound.arguments == interface.arguments
                && !bound.is_unresolved()
        });
        if !interface.associated_types.iter().all(|(member, value)| {
            candidates
                .iter()
                .any(|bound| bound.associated_types.get(member) == Some(value))
        }) {
            return None;
        }
    }
    // Header resolution precedes the implementation catalog. Two projected
    // equalities can name the same output through different receivers. Keep
    // the projection symbolic until checked lookup can compare both paths.
    let mut merged = merge(candidates, cancel).ok()?;
    if merged.len() > 1 {
        for bound in &mut merged {
            bound
                .associated_types
                .retain(|_, ty| !ty.contains_projection());
        }
        merged = merge(merged, cancel).ok()?;
        let [owner] = merged.as_mut_slice() else {
            return None;
        };
        owner.associated_types.clear();
    }
    let [owner] = merged.try_into().ok()?;
    Some(owner)
}

/// Enumerates declared, assumed and intrinsic interfaces for this receiver.
/// An optional trait restricts candidates for a known constraint. When requested,
/// append the identities of compatible headers with unbound impl parameters to
/// `needs_call`. They can conflict once arguments or a result type are available,
/// but cannot establish a selected interface on their own.
pub fn interfaces(
    aggregates: &CatalogView<'_>,
    ty: &Ty,
    requested: Option<&DefinitionId>,
    assumptions: &GenericBounds,
    needs_call: Option<&mut Vec<DefinitionId>>,
    cancel: &CancellationToken,
) -> Result<Vec<NominalTy>, ImplementationSearchError> {
    let mut implemented =
        aggregates.declared_interfaces(ty, requested, assumptions, needs_call, cancel)?;
    if !matches!(
        (ty).kind(),
        TyKind::Trait(_) | TyKind::Parameter(_) | TyKind::SelfType(_) | TyKind::Projection { .. }
    ) {
        let mut add = |kind: Protocol| {
            let Some(interface) = kind.intrinsic_view(aggregates, ty) else {
                return;
            };
            if requested.is_none_or(|id| id == &interface.declaration)
                && !implemented.iter().any(|available| {
                    available.declaration == interface.declaration
                        && available.arguments == interface.arguments
                })
                && (kind.operator()
                    || traits::intrinsic_holds(kind, ty, Some(aggregates), assumptions, cancel))
            {
                implemented.push(interface);
            }
        };
        if let Some(id) = requested {
            if let Some(kind) = Protocol::from_definition(id) {
                add(kind);
            }
        } else {
            for role in LangRole::ALL {
                add(role.protocol());
            }
        }
    }

    cancel
        .check()
        .map_err(|_| ImplementationSearchError::Cancelled)?;
    Ok(implemented)
}

/// Semantic receiver and constraint environment shared by member consumers.
/// Incomplete candidates never constitute positive checking evidence.
pub struct MemberQuery<'a> {
    pub aggregates: &'a CatalogView<'a>,
    pub receiver: &'a Ty,
    pub assumptions: &'a GenericBounds,
    pub cancel: &'a CancellationToken,
}

/// The trait names and receiver bounds available to an unqualified method lookup.
pub struct MethodTraitScope<'a> {
    imports: &'a ModuleImportFacts,
    bounds: Vec<NominalTy>,
}

impl MethodTraitScope<'_> {
    /// A reachable implementation alone doesn't put its ordinary trait in scope.
    pub fn allows(&self, trait_id: &DefinitionId) -> bool {
        self.imports.includes_method_trait(trait_id)
            || Protocol::from_definition(trait_id).is_some()
            || self
                .bounds
                .iter()
                .any(|bound| &bound.declaration == trait_id)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BoundPolicy {
    RequireProof,
    AllowUnresolved,
    PotentialOverlap,
}

impl MemberQuery<'_> {
    fn search(&self) -> ImplementationSearchContext<'_> {
        ImplementationSearchContext {
            assumptions: self.assumptions,
            limits: BODY_SEARCH_LIMITS,
            cancel: self.cancel,
        }
    }

    /// Return the selected owner's arguments, checking receiver shape under
    /// the caller's assumptions. Inference itself cannot establish membership.
    pub(crate) fn inherent_substitution(
        &self,
        method: &InherentMethodSignature,
    ) -> Result<Option<TypeSubstitution>, ImplementationSearchError> {
        let mut substitution = TypeSubstitution::default();
        generic_match::infer(
            &method.owner,
            self.receiver,
            &method.function.generic_params,
            &mut substitution,
            self.cancel,
            None,
        )?;
        let owner = self
            .aggregates
            .normalize_application(&method.owner.substitute(&substitution), self.search())?;
        Ok((!owner.has_error() && !owner.conflicts_with(self.receiver)).then_some(substitution))
    }

    /// Match a callable value or result against the destination (`receiver`).
    /// Start with checked owner or explicit arguments; inference may fill only
    /// missing binders. The final type and all obligations must agree.
    pub fn application_matches(
        &self,
        template: &Ty,
        parameters: &[NamedGenericParam],
        bounds: &GenericBounds,
        mut substitution: TypeSubstitution,
    ) -> Result<bool, ImplementationSearchError> {
        let expected = self.receiver;
        if expected.is_unresolved() {
            return Ok(false);
        }
        generic_match::infer(
            template,
            expected,
            parameters,
            &mut substitution,
            self.cancel,
            Some(generic_match::Context {
                aggregates: self.aggregates,
                assumptions: self.assumptions,
            }),
        )?;
        if parameters
            .iter()
            .any(|parameter| substitution.get(parameter).is_none_or(Ty::is_unresolved))
        {
            return Ok(false);
        }
        let actual = self
            .aggregates
            .normalize_application(&template.substitute(&substitution), self.search())?;
        Ok(actual == *expected && self.bounds_allow(bounds, &substitution, None, false)?)
    }

    /// Check the authored visibility and owner of a method selected through a type path.
    /// The ordinary call checker still checks the function's arguments and bounds.
    pub fn inherent_associated_substitution(
        &self,
        method: &InherentMethodSignature,
        importer: &ModuleIdentity,
    ) -> Result<Option<TypeSubstitution>, ImplementationSearchError> {
        if !method
            .visibility
            .allows(method.declaration.module(), importer)
        {
            return Ok(None);
        }
        self.inherent_substitution(method)
    }

    /// Source sites of constants applicable to this exact receiver and visible
    /// from the requesting module. No constant initializer is evaluated.
    pub fn inherent_constant_sites(
        &self,
        importer: &ModuleIdentity,
    ) -> Result<Vec<&Declaration>, ImplementationSearchError> {
        let mut result = Vec::new();
        for item in self
            .aggregates
            .inherent_consts_for(self.receiver, self.cancel)
        {
            let (id, item) = item.map_err(|_| ImplementationSearchError::Cancelled)?;
            if item.visibility.allows(id.module(), importer) && self.inherent_const_applies(item)? {
                result.push(&item.site);
            }
        }
        Ok(result)
    }

    pub(super) fn inherent_const_applies(
        &self,
        item: &InherentConstSignature,
    ) -> Result<bool, ImplementationSearchError> {
        let Some(substitution) = self.inherent_const_substitution(item)? else {
            return Ok(false);
        };
        self.bounds_allow(&item.bounds, &substitution, None, false)
    }

    /// A failed match against an open receiver need not prove disjointness.
    /// An exact match, however, can fix some obligations even with open arguments.
    pub(super) fn inherent_const_may_apply(
        &self,
        item: &InherentConstSignature,
    ) -> Result<bool, ImplementationSearchError> {
        let Some(substitution) = self.inherent_const_substitution(item)? else {
            return Ok(impl_headers_overlap(&item.owner, &[], self.receiver, &[]));
        };
        self.check_bounds(
            &item.bounds,
            &substitution,
            None,
            BoundPolicy::PotentialOverlap,
        )
    }

    fn inherent_const_substitution(
        &self,
        item: &InherentConstSignature,
    ) -> Result<Option<TypeSubstitution>, ImplementationSearchError> {
        let mut substitution = TypeSubstitution::default();
        generic_match::infer(
            &item.owner,
            self.receiver,
            &item.generic_params,
            &mut substitution,
            self.cancel,
            None,
        )?;
        Ok((item.owner.substitute(&substitution) == *self.receiver
            && item
                .generic_params
                .iter()
                .all(|param| substitution.contains_key(param)))
        .then_some(substitution))
    }

    /// Match an instance method's receiver and visibility at the requesting module.
    /// Method-specific inputs and bounds are checked after candidate selection.
    pub fn inherent_method_substitution(
        &self,
        method: &InherentMethodSignature,
        importer: &ModuleIdentity,
    ) -> Result<Option<TypeSubstitution>, ImplementationSearchError> {
        let Some(parameter) = method.function.params.first().filter(|p| p.name == "self") else {
            return Ok(None);
        };
        if !method
            .visibility
            .allows(method.declaration.module(), importer)
        {
            return Ok(None);
        }
        let Some(substitution) = self.inherent_substitution(method)? else {
            return Ok(None);
        };
        let expected = self
            .aggregates
            .normalize_application(&parameter.ty.substitute(&substitution), self.search())?;
        Ok(
            (!expected.has_error() && !expected.conflicts_with(self.receiver))
                .then_some(substitution),
        )
    }

    /// Retain the explicit interface surface of a trait value or a constrained receiver.
    pub fn method_trait_scope<'a>(
        &self,
        imports: &'a ModuleImportFacts,
    ) -> Result<MethodTraitScope<'a>, ImplementationSearchError> {
        let bounds = match self.receiver.kind() {
            TyKind::Trait(interface) => {
                self.aggregates
                    .trait_closure(interface, self.receiver, self.cancel)
            }
            TyKind::Parameter(_) | TyKind::SelfType(_) | TyKind::Projection { .. } => self
                .aggregates
                .assumed_interfaces(self.receiver, self.assumptions, self.cancel),
            _ if self.assumptions.contains_key(self.receiver) => self
                .aggregates
                .assumed_interfaces(self.receiver, self.assumptions, self.cancel),
            _ => Ok(Vec::new()),
        }?;
        Ok(MethodTraitScope { imports, bounds })
    }

    /// Tests substituted constraints using semantic interface and implementation search.
    /// `allow_unresolved` is a caller policy; it does not establish executable validity.
    pub fn bounds_allow(
        &self,
        bounds: &GenericBounds,
        substitution: &TypeSubstitution,
        interface: Option<&NominalTy>,
        allow_unresolved: bool,
    ) -> Result<bool, ImplementationSearchError> {
        let policy = if allow_unresolved {
            BoundPolicy::AllowUnresolved
        } else {
            BoundPolicy::RequireProof
        };
        self.check_bounds(bounds, substitution, interface, policy)
    }

    fn check_bounds(
        &self,
        bounds: &GenericBounds,
        substitution: &TypeSubstitution,
        interface: Option<&NominalTy>,
        policy: BoundPolicy,
    ) -> Result<bool, ImplementationSearchError> {
        let instantiate = |ty: &Ty| {
            let applied = if let Some(interface) = interface {
                ty.with_self(&interface.declaration, self.receiver)
                    .substitute(substitution)
                    .with_associated_types(interface, self.receiver)
            } else {
                ty.substitute(substitution)
            };
            self.aggregates
                .normalize_application(&applied, self.search())
        };
        let skip = |ty: &Ty| match policy {
            BoundPolicy::RequireProof => false,
            BoundPolicy::AllowUnresolved => ty.is_unresolved() && !ty.has_error(),
            BoundPolicy::PotentialOverlap => !ty.is_concrete(),
        };
        for (target, constraints) in bounds {
            let actual = instantiate(target)?;
            if skip(&actual) {
                continue;
            }
            if actual.is_unresolved() {
                return Ok(false);
            }
            for required in constraints {
                let required = instantiate(&Ty::interface(required.clone()))?;
                if skip(&required) {
                    continue;
                }
                if required.is_unresolved() {
                    return Ok(false);
                }
                let TyKind::Trait(required) = required.kind() else {
                    return Ok(policy == BoundPolicy::PotentialOverlap);
                };
                let proof =
                    RootSearch::new(self.aggregates, self.search())?.proof(required, &actual)?;
                // Uncertainty is neither selection evidence nor a refutation.
                let rejected = match policy {
                    BoundPolicy::PotentialOverlap => proof == ProofOutcome::Unsatisfied,
                    _ => proof != ProofOutcome::Proven,
                };
                if rejected {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}
