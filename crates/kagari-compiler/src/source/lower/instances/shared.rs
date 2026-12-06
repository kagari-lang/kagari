//! Shared script entries retain method binders while specializing the receiver.
use crate::source::lower::{
    MirLoweringError,
    abi::checked_bounds,
    instances::{Instance, InstancePlanner, constructions::BoundEvidence},
};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_exec::call_contracts::{generic::GenericBody, interface::TypeNormalization};
use kagari_sema::{
    aggregates::AggregateCatalog,
    resolver::resolved::ResolvedName,
    typeck::GenericBounds,
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_types::{
    language::operation::NativeCallableRequirement,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};

impl InstancePlanner<'_> {
    /// Preserve associated projections that disappear while applying a method's
    /// checked signature. Executable verification rechecks these equalities.
    pub(crate) fn method_normalizations(
        &self,
        method: &DefinitionId,
        interface: &NominalTy,
        receiver: &Ty,
        arguments: &[Ty],
    ) -> Result<Vec<TypeNormalization>, MirLoweringError> {
        let invalid = || MirLoweringError::MissingBinding("interface signature normalization");
        let signature = self.catalog.trait_method(method).ok_or_else(invalid)?;
        if signature.generic_params.len() != interface.arguments.len() + arguments.len() {
            return Err(invalid());
        }
        let mut substitution: TypeSubstitution = signature
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().chain(arguments).cloned())
            .collect();
        substitution.insert_receiver(interface.declaration.clone(), receiver.clone());
        let mut facts = Vec::new();
        for ty in signature
            .params
            .iter()
            .filter(|param| param.name != "self")
            .map(|param| &param.ty)
            .chain([&signature.return_type])
        {
            let source = ty
                .substitute(&substitution)
                .with_associated_types(interface, receiver);
            let result = self.encode_type(&self.catalog.normalize_type(&source));
            let source = self.encode_type(&source);
            if source != result
                && !facts
                    .iter()
                    .any(|fact: &TypeNormalization| fact.source == source)
            {
                facts.push(TypeNormalization { source, result });
            }
        }
        Ok(facts)
    }

    /// Supply the member operations promised by receiver and method bounds.
    /// Receiver implementations may differ, so this follows the declaration's
    /// bounds rather than inspecting one selected default body.
    pub(crate) fn method_evidence(
        &mut self,
        method: &DefinitionId,
        interface: &NominalTy,
        receiver: &Ty,
        arguments: &[Ty],
        span: Span,
    ) -> Result<BoundEvidence, MirLoweringError> {
        let invalid = || MirLoweringError::MissingBinding("generic method operation environment");
        let signature = self.catalog.trait_method(method).ok_or_else(invalid)?;
        let trait_ = self
            .catalog
            .trait_(&interface.declaration)
            .ok_or_else(invalid)?;
        let mut substitution: TypeSubstitution = signature
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().chain(arguments).cloned())
            .collect();
        substitution.insert_receiver(trait_.id.clone(), receiver.clone());
        let mut bounds = trait_.bounds.clone();
        for (ty, constraints) in &signature.bounds {
            bounds
                .entry(ty.clone())
                .or_default()
                .extend(constraints.iter().cloned());
        }
        if matches!((receiver).kind(), TyKind::Trait(_))
            && let Some(targets) = bounds.get_mut(&Ty::self_type(interface.declaration.clone()))
        {
            targets.retain(|required| {
                let TyKind::Trait(required) = Ty::interface(required.clone())
                    .substitute(&substitution)
                    .with_associated_types(interface, receiver)
                    .into_kind()
                else {
                    unreachable!()
                };
                !interface.satisfies(&required)
            });
        }
        let bounds = bounds
            .into_iter()
            .map(|(ty, targets)| {
                (
                    ty.with_associated_types(
                        interface,
                        &Ty::self_type(interface.declaration.clone()),
                    ),
                    targets
                        .into_iter()
                        .map(|required| {
                            let TyKind::Trait(required) = Ty::interface(required)
                                .with_associated_types(
                                    interface,
                                    &Ty::self_type(interface.declaration.clone()),
                                )
                                .into_kind()
                            else {
                                unreachable!()
                            };
                            required
                        })
                        .collect(),
                )
            })
            .collect();
        self.bound_evidence(&bounds, &substitution, span)
    }

    pub(crate) fn bound_evidence(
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
                let interface = interface.substitute(substitution);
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
        let operations = self.bind_operations(requirements, span)?;
        let constructions = self.bind_constructions(construction_requirements, span)?;
        Ok(BoundEvidence {
            operations,
            constructions,
        })
    }

    pub(crate) fn enqueue_interface_method(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        span: Span,
    ) -> Result<(), MirLoweringError> {
        let owner = declaration
            .parent()
            .ok_or(MirLoweringError::MissingBinding("shared method owner"))?;
        let conditional = self
            .native_declaration(declaration)
            .zip(self.catalog.implementation_signature(owner))
            .is_some_and(|(native, implementation)| {
                let outer = checked_bounds(self.catalog, &implementation.bounds);
                native.function.signature.bounds.iter().any(|bound| {
                    bound.constraints.iter().any(|constraint| {
                        !outer.iter().any(|assumed| {
                            assumed.ty == bound.ty && assumed.constraints.contains(constraint)
                        })
                    })
                })
            });
        let shared_receiver = arguments.iter().any(|argument| !argument.is_concrete())
            || (conditional && !arguments.is_empty());
        let canonical = arguments
            .iter()
            .enumerate()
            .map(|(position, argument)| {
                if shared_receiver {
                    Ty::parameter(GenericParam {
                        owner: declaration.into(),
                        position,
                    })
                } else {
                    argument.clone()
                }
            })
            .collect::<Vec<_>>();
        let arguments = canonical.as_slice();
        if self
            .native_declaration(declaration)
            .is_some_and(|declaration| {
                let signature = &declaration.function.signature;
                signature.generic_params.len() > arguments.len()
                    && signature
                        .params
                        .first()
                        .is_none_or(|parameter| parameter.name != "self")
            })
        {
            return Ok(());
        }
        if self.prepare_native_target(declaration, arguments, span)? {
            return Ok(());
        }
        let parameters =
            if let Some((implementation, method)) = self.catalog.default_method(declaration) {
                let contract = self
                    .catalog
                    .trait_(&method.owner)
                    .ok_or(MirLoweringError::MissingBinding("shared default trait"))?;
                if method
                    .params
                    .first()
                    .is_none_or(|parameter| parameter.name != "self")
                    && arguments.len()
                        < implementation.generic_params.len() + method.generic_params.len()
                            - contract.generic_params.len()
                {
                    return Ok(());
                }
                let supplied = arguments
                    .len()
                    .checked_sub(implementation.generic_params.len())
                    .ok_or(MirLoweringError::MissingBinding(
                        "shared default receiver arguments",
                    ))?;
                method
                    .generic_params
                    .get(contract.generic_params.len() + supplied..)
                    .ok_or(MirLoweringError::MissingBinding(
                        "shared default method arguments",
                    ))?
                    .to_vec()
            } else if let Some(function) = self.native_function(declaration) {
                function.generic_params[arguments.len()..].to_vec()
            } else {
                let Some(ResolvedName::Function(function)) = self
                    .module
                    .environment()
                    .declarations()
                    .definition_target(declaration)
                else {
                    return Err(MirLoweringError::MissingBinding(
                        "shared method declaration",
                    ));
                };
                let typed = self
                    .module
                    .environment()
                    .signatures()
                    .functions()
                    .iter()
                    .find(|typed| typed.id == function)
                    .ok_or(MirLoweringError::MissingTypedFunction(function))?;
                if typed.generic_params.len() > arguments.len()
                    && typed
                        .params
                        .first()
                        .is_none_or(|parameter| parameter.name != "self")
                {
                    return Ok(());
                }
                typed
                    .generic_params
                    .get(arguments.len()..)
                    .ok_or(MirLoweringError::MissingBinding(
                        "shared receiver arguments",
                    ))?
                    .to_vec()
            };
        let mut applied = arguments.to_vec();
        let offset = if shared_receiver { arguments.len() } else { 0 };
        applied.extend(parameters.iter().enumerate().map(|(position, _parameter)| {
            Ty::parameter(GenericParam {
                owner: declaration.into(),
                position: position + offset,
            })
        }));
        if !self.prepare_native_target(declaration, &applied, span)? {
            self.enqueue_declaration(declaration, applied, span)?;
        }
        Ok(())
    }
}

impl Instance {
    pub(crate) fn shared_body(
        &self,
        source_bounds: &GenericBounds,
        catalog: &AggregateCatalog,
    ) -> Option<GenericBody> {
        let parameters: Vec<_> = self
            .key
            .arguments
            .iter()
            .filter_map(|argument| {
                let TyKind::Parameter(parameter) = argument.kind() else {
                    return None;
                };
                Some(GenericParam {
                    owner: parameter.owner.clone(),
                    position: parameter.position,
                })
            })
            .collect();
        if parameters.is_empty() {
            return None;
        }
        let bounds: GenericBounds = source_bounds
            .iter()
            .map(|(ty, targets)| {
                (
                    catalog.normalize_type(&ty.substitute(&self.substitution)),
                    targets
                        .iter()
                        .map(|interface| {
                            let TyKind::Trait(interface) = catalog
                                .normalize_type(&Ty::interface(
                                    interface.substitute(&self.substitution),
                                ))
                                .into_kind()
                            else {
                                unreachable!("checked trait bound")
                            };
                            interface
                        })
                        .collect(),
                )
            })
            .collect();
        Some(GenericBody {
            parameters,
            bounds: checked_bounds(catalog, &bounds),
        })
    }
}
