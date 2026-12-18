//! Derive construction dependencies from the selected implementation's bounds.
use crate::source::lower::{
    MirLoweringError,
    instances::{InstancePlanner, constructions::BoundEvidence},
};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_exec::call_contracts::witness::needs_fixed_target;
use kagari_sema::{
    typeck::GenericBounds,
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_types::{
    language::operation::NativeCallableRequirement,
    ty::{Ty, TyKind},
};

impl InstancePlanner<'_> {
    pub(super) fn bound_evidence(
        &mut self,
        bounds: &GenericBounds,
        substitution: &TypeSubstitution,
        span: Span,
    ) -> Result<BoundEvidence, MirLoweringError> {
        let invalid = || MirLoweringError::MissingBinding("generic bound operation environment");
        let mut requirements = vec![];
        let mut construction_requirements = vec![];
        for (receiver, constraints) in bounds {
            let receiver = receiver.substitute(substitution);
            for interface in constraints {
                let mut interface = interface.substitute(substitution);
                // Distinct parameters can name the same receiver here. Drop
                // R::Item = R::Item before projection turns it into a second,
                // more specific operation alongside the plain bound.
                interface.remove_identity_outputs(&receiver);
                let closure = self
                    .catalog
                    .trait_closure(&interface, &receiver, &self.options.cancel)
                    .map_err(|_| invalid())?;
                for interface in closure {
                    let contract = self
                        .catalog
                        .trait_(&interface.declaration)
                        .ok_or_else(invalid)?;
                    let mut sources = vec![(receiver.clone(), interface.clone())];
                    let mut applied = TypeSubstitution::default();
                    applied.insert_receiver(interface.declaration.clone(), receiver.clone());
                    for (parameter, argument) in
                        contract.generic_params.iter().zip(&interface.arguments)
                    {
                        applied.insert(parameter.clone(), argument.clone());
                    }
                    for (member, constraints) in &contract.associated_types {
                        if contract
                            .associated_type_parameters
                            .get(member)
                            .is_some_and(|family| !family.parameters.is_empty())
                        {
                            continue;
                        }
                        let projected = Ty::new(TyKind::Projection {
                            receiver: Box::new(receiver.clone()),
                            interface: Box::new(interface.clone()),
                            member: member.clone(),
                            arguments: vec![],
                        })
                        .with_associated_types(&interface, &receiver);
                        for required in constraints {
                            let TyKind::Trait(required) =
                                Ty::interface(required.substitute(&applied))
                                    .with_associated_types(&interface, &receiver)
                                    .into_kind()
                            else {
                                unreachable!()
                            };
                            let closure = self
                                .catalog
                                .trait_closure(&required, &projected, &self.options.cancel)
                                .map_err(|_| invalid())?;
                            sources.extend(
                                closure
                                    .into_iter()
                                    .map(|interface| (projected.clone(), interface)),
                            );
                        }
                    }
                    for (receiver, interface) in sources {
                        if let Some(required) =
                            self.construction_requirement(&receiver, &interface)?
                        {
                            construction_requirements.push(required);
                        }
                        let contract = self
                            .catalog
                            .trait_(&interface.declaration)
                            .ok_or_else(invalid)?;
                        for operation in &contract.methods {
                            // A bound proves membership, not an application of a
                            // method-local binder. Fixed static members still apply.
                            if operation.generic_params.len() != contract.generic_params.len() {
                                continue;
                            }
                            let required = NativeCallableRequirement {
                                receiver: self.encode_type(&receiver),
                                interface: self.encode_nominal(&interface),
                                member: operation.id.clone(),
                                arguments: vec![],
                            };
                            let required = self.normalize_callable_requirement(required)?;
                            if !requirements.contains(&required) {
                                requirements.push(required);
                            }
                        }
                    }
                }
            }
        }
        // HIR bounds are a hash map. Order
        // selected entries by exact semantic content, not either storage order.
        let type_order = |left: &Ty, right: &Ty| {
            left.canonical_cmp(right, &Default::default())
                .expect("checked callable requirement types")
        };
        requirements.sort_by(|left, right| {
            type_order(&left.receiver, &right.receiver)
                .then_with(|| {
                    type_order(
                        &Ty::interface(left.interface.clone()),
                        &Ty::interface(right.interface.clone()),
                    )
                })
                .then_with(|| left.member.cmp(&right.member))
                .then_with(|| {
                    left.arguments
                        .iter()
                        .zip(&right.arguments)
                        .map(|(left, right)| type_order(left, right))
                        .find(|order| !order.is_eq())
                        .unwrap_or_else(|| left.arguments.len().cmp(&right.arguments.len()))
                })
        });
        self.check()?;
        let constructions = self.bind_constructions(construction_requirements, span)?;
        requirements.retain(|required| needs_fixed_target(required, &constructions));
        let operations = self.bind_operations(requirements, span)?;
        Ok(BoundEvidence {
            operations,
            constructions,
        })
    }

    pub(in crate::source::lower) fn implementation_evidence(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        span: Span,
    ) -> Result<BoundEvidence, MirLoweringError> {
        let implementation = self.catalog.implementation_signature(declaration).ok_or(
            MirLoweringError::MissingBinding("construction implementation bounds"),
        )?;
        let substitution = implementation
            .generic_params
            .iter()
            .cloned()
            .zip(arguments.iter().cloned())
            .collect();
        let bounds = implementation.bounds.clone();
        self.bound_evidence(&bounds, &substitution, span)
    }
}
