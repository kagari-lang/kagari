//! Receiver method surfaces shared by body checking and source tooling.

use crate::{
    aggregates::{
        CatalogView, InherentMethodSignature, implementations::ImplementationSearchLimits,
    },
    language::semantics::{self as traits, ProtocolSemantics},
    typeck::{GenericBounds, generic_match},
    types::{TyExt, TypeSubstitution},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::imports::ModuleImportFacts;
use kagari_types::{
    language::{Protocol, role::LangRole},
    ty::{NominalTy, Ty, TyKind},
};

/// Inference alone does not prove that an impl owns this receiver.
pub(crate) fn inherent_substitution(
    aggregates: &CatalogView<'_>,
    method: &InherentMethodSignature,
    receiver: &Ty,
    cancel: &CancellationToken,
) -> Option<TypeSubstitution> {
    let mut substitution = TypeSubstitution::default();
    generic_match::infer(
        &method.owner,
        receiver,
        &method.function.generic_params,
        &mut substitution,
        cancel,
        None,
    )
    .ok()?;
    let owner = aggregates.normalize_type(&method.owner.substitute(&substitution));

    (!owner.conflicts_with(receiver)).then_some(substitution)
}

/// Enumerates declared, assumed and intrinsic interfaces for this receiver.
/// No call is selected or admitted.
pub fn interfaces(
    aggregates: &CatalogView<'_>,
    ty: &Ty,
    assumptions: &GenericBounds,
    cancel: &CancellationToken,
) -> Vec<NominalTy> {
    let mut implemented = aggregates
        .declared_interfaces(ty, assumptions, cancel)
        .unwrap_or_default();
    if !matches!(
        (ty).kind(),
        TyKind::Trait(_) | TyKind::Parameter(_) | TyKind::SelfType(_) | TyKind::Projection { .. }
    ) {
        for kind in LangRole::ALL.map(LangRole::protocol) {
            let Some(interface) = kind.intrinsic_view(aggregates, ty) else {
                continue;
            };
            if traits::intrinsic_holds(kind, ty, Some(aggregates), assumptions, cancel)
                && !implemented.iter().any(|available| {
                    available.declaration == interface.declaration
                        && available.arguments == interface.arguments
                })
            {
                implemented.push(interface);
            }
        }
    }

    implemented
}

/// Matches an instance method's receiver and visibility in the requesting module.
/// Generic arguments and bounds are checked separately after candidate selection.
pub fn inherent_method_substitution(
    aggregates: &CatalogView<'_>,
    method: &InherentMethodSignature,
    receiver: &Ty,
    importer: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Option<TypeSubstitution> {
    if !method
        .function
        .params
        .first()
        .is_some_and(|parameter| parameter.name == "self")
        || !method
            .visibility
            .allows(method.declaration.module(), importer)
    {
        return None;
    }
    inherent_substitution(aggregates, method, receiver, cancel)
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

impl MemberQuery<'_> {
    /// Retain the explicit interface surface of a trait value or a constrained receiver.
    pub fn method_trait_scope<'a>(&self, imports: &'a ModuleImportFacts) -> MethodTraitScope<'a> {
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
        }
        .unwrap_or_default();
        MethodTraitScope { imports, bounds }
    }

    /// Tests substituted constraints using semantic interface and implementation search.
    /// `allow_unresolved` is a caller policy; it does not establish executable validity.
    pub fn bounds_allow(
        &self,
        bounds: &GenericBounds,
        substitution: &TypeSubstitution,
        interface: Option<&NominalTy>,
        allow_unresolved: bool,
    ) -> bool {
        let instantiate = |ty: &Ty| {
            let applied = if let Some(interface) = interface {
                ty.with_self(&interface.declaration, self.receiver)
                    .substitute(substitution)
                    .with_associated_types(interface, self.receiver)
            } else {
                ty.substitute(substitution)
            };
            self.aggregates.normalize_type(&applied)
        };
        bounds.iter().all(|(target, constraints)| {
            let actual = instantiate(target);

            if actual.is_unresolved() {
                return allow_unresolved;
            }
            constraints.iter().all(|required| {
                let required = instantiate(&Ty::interface(required.clone()));
                if required.is_unresolved() {
                    return allow_unresolved;
                }
                let TyKind::Trait(required) = required.kind() else {
                    return false;
                };
                self.aggregates.intrinsic_implementation(
                    required,
                    &actual,
                    self.assumptions,
                    self.cancel,
                ) || interfaces(self.aggregates, &actual, self.assumptions, self.cancel)
                    .iter()
                    .any(|available| available.satisfies(required))
                    || self
                        .aggregates
                        .concrete_interface_implementation(
                            required,
                            &actual,
                            self.assumptions,
                            ImplementationSearchLimits {
                                max_checks: 4096,
                                max_depth: 64,
                            },
                            self.cancel,
                        )
                        .is_ok_and(|selected| selected.is_some())
            })
        })
    }
}
