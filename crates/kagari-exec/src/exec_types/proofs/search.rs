use crate::{
    exec_types::{
        InterfaceTable,
        proofs::{Budget, ProofCatalog, satisfies, validate_reference_shape},
    },
    protocol_exec::primitive as intrinsic,
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    language::Protocol,
    ty::{
        GenericBound, NominalTy, Ty, TyKind,
        matching::{ImplementationPattern, match_header},
        substitution::{
            MAX_TYPE_NODES, TypeSubstitution, TypeTransformError, normalize_projections,
        },
    },
};
use std::collections::HashSet;

type ProofKey = (NominalTy, Ty);

pub(super) struct Application<'a> {
    pub(super) table: &'a InterfaceTable,
    pub(super) bindings: TypeSubstitution<'a>,
}

#[derive(Default)]
pub(super) struct Search {
    visiting: HashSet<ProofKey>,
    pub(super) defaults: HashSet<ProofKey>,
}

impl ProofCatalog<'_> {
    pub fn holds(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        self.preflight(interface, receiver, assumptions, cancel)?;
        self.prove(
            interface,
            receiver,
            assumptions,
            &mut Search::default(),
            &Budget::new(cancel),
            0,
        )
    }

    pub fn constraints_hold(
        &self,
        receiver: &Ty,
        constraints: &[NominalTy],
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        validate_reference_shape(receiver, cancel)?;
        for bound in assumptions {
            validate_reference_shape(bound, cancel)?;
        }
        for constraint in constraints {
            validate_reference_shape(constraint, cancel)?;
        }
        let copier = TypeSubstitution::default();
        copier.apply_bounds(assumptions, cancel)?;
        if constraints.len() > MAX_TYPE_NODES {
            return Err(TypeTransformError::LimitExceeded);
        }
        let bound = GenericBound {
            ty: copier.apply(receiver, cancel)?,
            constraints: constraints
                .iter()
                .map(|interface| copier.apply_nominal(interface, cancel))
                .collect::<Result<_, TypeTransformError>>()?,
        };
        self.obligations(
            &[bound],
            assumptions,
            &mut Search::default(),
            &Budget::new(cancel),
            0,
        )
    }

    pub fn has_explicit_implementation(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        self.preflight(interface, receiver, &[], cancel)?;
        Ok(self.explicit(
            interface,
            receiver,
            &[],
            &mut Search::default(),
            &Budget::new(cancel),
            0,
        )? != 0)
    }

    pub fn implementation_count(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<usize, TypeTransformError> {
        self.preflight(interface, receiver, assumptions, cancel)?;
        let budget = Budget::new(cancel);
        let mut search = Search::default();
        let count = self.explicit(interface, receiver, assumptions, &mut search, &budget, 0)?;
        if count != 0 {
            return Ok(count);
        }
        Ok(usize::from(self.fallback(
            interface,
            receiver,
            assumptions,
            &mut search,
            &budget,
            0,
        )?))
    }

    pub(super) fn preflight(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<(), TypeTransformError> {
        validate_reference_shape(interface, cancel)?;
        validate_reference_shape(receiver, cancel)?;
        for bound in assumptions {
            validate_reference_shape(bound, cancel)?;
        }
        let copier = TypeSubstitution::default();
        copier.apply_nominal(interface, cancel)?;
        copier.apply(receiver, cancel)?;
        copier.apply_bounds(assumptions, cancel)?;
        Ok(())
    }

    // An unspecified associated output is still equal to its own projection.
    // This lets a default pass that output as a hidden type argument without
    // asserting any particular concrete implementation for it.
    fn assumption_satisfies(
        &self,
        available: &NominalTy,
        required: &NominalTy,
        receiver: &Ty,
    ) -> bool {
        available.declaration == required.declaration
            && available.arguments == required.arguments
            && required.associated_types.iter().all(|(member, value)| {
                if let Some(actual) = available.associated_types.get(member) {
                    return actual == value;
                }
                let TyKind::Projection {
                    receiver: projected,
                    interface,
                    member: output,
                    arguments,
                } = value.kind()
                else {
                    return false;
                };
                projected.as_ref() == receiver
                    && output == member
                    && arguments.is_empty()
                    && interface.declaration == available.declaration
                    && interface.arguments == available.arguments
                    && interface
                        .associated_types
                        .iter()
                        .all(|(key, ty)| available.associated_types.get(key) == Some(ty))
                    && self
                        .contracts
                        .get(&available.declaration)
                        .is_some_and(|contract| {
                            contract.associated_types.iter().any(|output| {
                                output.declaration == *member && output.generic_params.is_empty()
                            })
                        })
            })
    }

    pub(super) fn prove(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        assumptions: &[GenericBound],
        search: &mut Search,
        budget: &Budget<'_>,
        depth: usize,
    ) -> Result<bool, TypeTransformError> {
        budget.step(depth)?;
        if assumptions
            .iter()
            .filter(|bound| bound.ty == *receiver)
            .flat_map(|bound| &bound.constraints)
            .any(|available| satisfies(available, interface))
        {
            return Ok(true);
        }
        for bound in assumptions.iter().filter(|bound| bound.ty == *receiver) {
            for available in &bound.constraints {
                budget.step(depth)?;
                if self
                    .ancestry(available, receiver, budget.cancel)?
                    .iter()
                    .any(|parent| self.assumption_satisfies(parent, interface, receiver))
                {
                    return Ok(true);
                }
            }
        }
        if let TyKind::Projection {
            receiver: owner,
            interface: contract,
            member,
            arguments,
        } = receiver.kind()
            && let Some(declaration) = self.contracts.get(&contract.declaration)
            && let Some(output) = declaration
                .associated_types
                .iter()
                .find(|output| output.declaration == *member)
            && output.generic_params.len() == arguments.len()
            && self.prove(contract, owner, assumptions, search, budget, depth + 1)?
        {
            let mut substitution =
                TypeSubstitution::for_owner(&contract.declaration, &contract.arguments);
            substitution.bind_receiver(&contract.declaration, owner);
            for (parameter, argument) in output.generic_params.iter().zip(arguments) {
                substitution.bind(&parameter.owner, parameter.position, argument);
            }
            for bound in &output.bounds {
                let bound = substitution.apply(&Ty::interface(bound.clone()), budget.cancel)?;
                // Resolve outputs from the projection owner's checked assumption.

                let TyKind::Trait(bound) = normalize_projections(
                    &bound,
                    &|interface, receiver, member, arguments| {
                        if !arguments.is_empty() {
                            return Ok(None);
                        }
                        if interface.declaration == contract.declaration
                            && receiver == owner.as_ref()
                            && let Some(value) = contract.associated_types.get(member)
                        {
                            return Ok(Some(value.clone()));
                        }
                        self.assumed_output(interface, receiver, member, assumptions, budget, depth)
                    },
                    budget.cancel,
                )?
                .into_kind() else {
                    unreachable!("associated trait bound");
                };
                if self
                    .ancestry(&bound, receiver, budget.cancel)?
                    .iter()
                    .any(|bound| satisfies(bound, interface))
                {
                    return Ok(true);
                }
            }
        }
        if let TyKind::Trait(view) = receiver.kind()
            && self
                .matching_view(
                    self.ancestry(view, receiver, budget.cancel)?,
                    interface,
                    assumptions,
                    search,
                    budget,
                    depth,
                )?
                .is_some()
        {
            return Ok(true);
        }
        if search
            .visiting
            .contains(&(interface.clone(), receiver.clone()))
        {
            return Ok(false);
        }
        if search
            .defaults
            .contains(&(interface.clone(), receiver.clone()))
        {
            return Ok(true);
        }
        let count = self.explicit(interface, receiver, assumptions, search, budget, depth)?;
        if count != 0 {
            return Ok(count == 1);
        }
        self.fallback(interface, receiver, assumptions, search, budget, depth)
    }

    pub(super) fn explicit(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        assumptions: &[GenericBound],
        search: &mut Search,
        budget: &Budget<'_>,
        depth: usize,
    ) -> Result<usize, TypeTransformError> {
        Ok(self
            .explicit_applications(interface, receiver, assumptions, search, budget, depth)?
            .len())
    }

    // This is the same applicable-table traversal used by conformance, stopped
    // after two matches. Bridges never participate in explicit impl selection.
    pub(super) fn explicit_applications<'a>(
        &'a self,
        interface: &'a NominalTy,
        receiver: &'a Ty,
        assumptions: &[GenericBound],
        search: &mut Search,
        budget: &Budget<'_>,
        depth: usize,
    ) -> Result<Vec<Application<'a>>, TypeTransformError> {
        budget.step(depth)?;
        let key = (interface.clone(), receiver.clone());
        if !search.visiting.insert(key.clone()) {
            return Ok(vec![]);
        }
        let result = (|| {
            let mut applications = vec![];
            'candidate: for implementation in self.implementations.iter() {
                budget.step(depth)?;
                let implemented = implementation
                    .interface()
                    .ok_or(TypeTransformError::InvalidContract)?;
                // Admission validated every header. Avoid walking the full
                // query receiver for each table of an unrelated trait.
                if implemented.declaration != interface.declaration {
                    continue;
                }
                let pattern = ImplementationPattern {
                    parameters: &implementation.generic_params,
                    receiver: &implementation.for_type,
                    interface: implemented,
                };
                let Some(substitution) = match_header(pattern, interface, receiver, budget.cancel)?
                else {
                    continue;
                };
                if implementation.generic_params.iter().any(|parameter| {
                    substitution
                        .parameter(&parameter.owner, parameter.position)
                        .is_none()
                }) {
                    continue;
                }
                let obligations =
                    substitution.apply_bounds(&implementation.bounds, budget.cancel)?;
                if !self.obligations(&obligations, assumptions, search, budget, depth + 1)? {
                    continue;
                }
                for (member, expected) in &interface.associated_types {
                    let Some(template) = pattern.interface.associated_types.get(member) else {
                        continue 'candidate;
                    };
                    let actual = substitution.apply(template, budget.cancel)?;
                    if self.normalize_with(&actual, assumptions, search, budget, depth + 1)?
                        != self.normalize_with(expected, assumptions, search, budget, depth + 1)?
                    {
                        continue 'candidate;
                    }
                }
                applications.push(Application {
                    table: implementation,
                    bindings: substitution,
                });
                if applications.len() >= 2 {
                    break;
                }
            }

            Ok(applications)
        })();
        search.visiting.remove(&key);
        result
    }

    fn fallback(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        assumptions: &[GenericBound],
        search: &mut Search,
        budget: &Budget<'_>,
        depth: usize,
    ) -> Result<bool, TypeTransformError> {
        if let Some(requirements) = intrinsic::requirements(interface, receiver, budget.cancel)? {
            return self.obligations(&requirements, assumptions, search, budget, depth + 1);
        }
        let Some(kind) = Protocol::from_definition(&interface.declaration) else {
            return Ok(false);
        };
        if !interface.arguments.is_empty() || !interface.associated_types.is_empty() {
            return Ok(false);
        }
        self.structural(kind, receiver, assumptions, search, budget, depth)
    }

    pub(super) fn obligations(
        &self,
        obligations: &[GenericBound],
        assumptions: &[GenericBound],
        search: &mut Search,
        budget: &Budget<'_>,
        depth: usize,
    ) -> Result<bool, TypeTransformError> {
        for bound in obligations {
            budget.step(depth)?;
            let actual = self.normalize_with(&bound.ty, assumptions, search, budget, depth)?;
            for required in &bound.constraints {
                if self.prove(required, &actual, assumptions, search, budget, depth)? {
                    continue;
                }
                // A concrete impl can match a trait argument such as
                // `Cursor::Item` only after its scoped projection is resolved.
                if !required
                    .arguments
                    .iter()
                    .chain(required.associated_types.values())
                    .any(Ty::contains_projection)
                {
                    return Ok(false);
                }
                let TyKind::Trait(normalized) = self
                    .normalize_with(
                        &Ty::interface(required.clone()),
                        assumptions,
                        search,
                        budget,
                        depth,
                    )?
                    .into_kind()
                else {
                    return Err(TypeTransformError::InvalidContract);
                };
                if normalized == *required
                    || !self.prove(&normalized, &actual, assumptions, search, budget, depth)?
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}
