//! Specialize declared native trait dependencies using the checked source catalog.
use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_common::{identity::definition::DefinitionId, span::Span};
use kagari_contract::declarations::{NativeDeclaration, callable::CallableImplementation};
use kagari_contract::{
    callable::{
        adapter::SharedAdapterWitness,
        witness::{OperationWitness, SharedMethodWitness},
    },
    effects::EffectSet,
    native_import::{
        NativeImport,
        callables::{NativeCallableApplication, NativeCallableOrigin},
    },
    types::{ConcreteFunctionIdentity, InterfaceTableApplication},
};
use kagari_hir::{
    aggregates::implementations::ImplementationSearchLimits,
    types::{
        TypeId, TypeSubstitution as HirSubstitution,
        semantic::{raise_nominal_type, raise_type},
    },
};
use kagari_types::{
    callable::Signature,
    language::{Protocol, operation::NativeCallableRequirement},
    ty::{Ty, substitution::TypeSubstitution},
};

impl InstancePlanner<'_> {
    pub(crate) fn native_declaration(
        &self,
        declaration: &DefinitionId,
    ) -> Option<&NativeDeclaration> {
        self.native_declarations.get(declaration)
    }

    pub(crate) fn native_callables(
        &mut self,
        import: &mut NativeImport,
        span: Span,
    ) -> Result<Vec<OperationWitness>, MirLoweringError> {
        import.result_adapter = self.native_result_adapter(import, span)?;
        let declaration = self
            .native_declaration(&import.instance.declaration)
            .cloned()
            .ok_or(MirLoweringError::MissingBinding(
                "checked Native operation contract",
            ))?;
        let invalid = || MirLoweringError::MissingBinding("checked native callable requirement");
        let mut bindings = TypeSubstitution::default();
        for (param, argument) in declaration
            .function
            .signature
            .generic_params
            .iter()
            .zip(&import.instance.arguments)
        {
            bindings.bind(&param.owner, param.position, argument);
        }
        let requirements = declaration
            .callable_requirements
            .iter()
            .map(|required| {
                required
                    .apply(&bindings, &self.options.cancel)
                    .map_err(|_| invalid())
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.bind_operations(requirements, span)
    }

    pub(crate) fn bind_operations(
        &mut self,
        requirements: Vec<NativeCallableRequirement>,
        span: Span,
    ) -> Result<Vec<OperationWitness>, MirLoweringError> {
        if self.operation_depth >= 64 {
            return Err(MirLoweringError::MissingBinding(
                "operation composition depth",
            ));
        }
        self.operation_depth += 1;
        let result = self.bind_operations_inner(requirements, span);
        self.operation_depth -= 1;
        result
    }

    fn bind_operations_inner(
        &mut self,
        requirements: Vec<NativeCallableRequirement>,
        span: Span,
    ) -> Result<Vec<OperationWitness>, MirLoweringError> {
        let mut operations = vec![];
        for mut required in requirements {
            required = self.normalize_callable_requirement(required)?;
            if !required.receiver.is_concrete()
                && matches!(&required.receiver, Ty::Tuple(items) if !items.is_empty())
                && let Some(protocol @ (Protocol::PartialEq | Protocol::Hash)) =
                    Protocol::from_definition(&required.interface.declaration)
            {
                let function = self.enqueue_selected_protocol(
                    protocol,
                    &raise_type(&required.receiver),
                    &raise_nominal_type(&required.interface),
                    span,
                    true,
                )?;
                let call = self.tuple_protocol_call(function, required.clone(), span)?;
                operations.push(OperationWitness::SharedAdapter(Box::new(
                    SharedAdapterWitness {
                        requirement: required,
                        call,
                    },
                )));
                continue;
            }

            // A nominal receiver containing binders can still have a selected
            // implementation. Forward only when that table is unavailable.
            let needs_shared_method_selection = required.arguments.is_empty()
                && (!required.receiver.is_concrete()
                    || self.method_has_own_generic_parameters(&required));
            if needs_shared_method_selection {
                let invalid =
                    || MirLoweringError::MissingBinding("shared constraint method implementation");
                let implementation = self
                    .catalog
                    .concrete_interface_implementation(
                        &raise_nominal_type(&required.interface),
                        &raise_type(&required.receiver),
                        &Default::default(),
                        ImplementationSearchLimits {
                            max_checks: 100_000,
                            max_depth: 64,
                        },
                        &self.options.cancel,
                    )
                    .map_err(|_| invalid())?;
                let implementation = match implementation {
                    Some(implementation) => Some(implementation),
                    None if !required.receiver.is_concrete() => {
                        self.implementation_candidate(&required.receiver, &required.interface)?
                    }
                    None => None,
                };
                let Some((declaration, arguments)) = implementation else {
                    if !required.receiver.is_concrete() {
                        operations.push(OperationWitness::Forward(Box::new(required)));
                        continue;
                    }
                    return Err(invalid());
                };
                let dependencies = self.implementation_evidence(&declaration, &arguments, span)?;
                self.record_interface(&declaration, &arguments, span)?;
                operations.push(OperationWitness::SharedMethod(Box::new(
                    SharedMethodWitness {
                        constructions: dependencies.constructions,
                        operations: dependencies.operations,
                        requirement: required,
                        implementation: InterfaceTableApplication {
                            key: declaration.into(),
                            arguments: arguments.iter().map(|ty| self.encode_type(ty)).collect(),
                        },
                    },
                )));
            } else if !required.receiver.is_concrete()
                || !required
                    .interface
                    .arguments
                    .iter()
                    .all(|ty| ty.is_concrete())
                || !required
                    .interface
                    .associated_types
                    .values()
                    .all(|ty| ty.is_concrete())
                || !required.arguments.iter().all(|ty| ty.is_concrete())
            {
                operations.push(OperationWitness::Forward(Box::new(required)));
            } else {
                operations.extend(
                    self.select_callables(vec![required], span)?
                        .into_iter()
                        .map(|selected| OperationWitness::Selected(Box::new(selected))),
                );
            }
        }
        Ok(operations)
    }

    /// Distinguishes method-owned parameters from the enclosing trait's parameters.
    fn method_has_own_generic_parameters(&self, required: &NativeCallableRequirement) -> bool {
        let Some(method) = self.catalog.trait_method(&required.member) else {
            return false;
        };
        let Some(contract) = self.catalog.trait_(&required.interface.declaration) else {
            return false;
        };
        method.generic_params.len() > contract.generic_params.len()
    }

    pub(super) fn normalize_callable_requirement(
        &self,
        mut required: NativeCallableRequirement,
    ) -> Result<NativeCallableRequirement, MirLoweringError> {
        let receiver = self.catalog.normalize_type(&raise_type(&required.receiver));
        let TypeId::Trait(mut interface) = self
            .catalog
            .normalize_type(&TypeId::Trait(raise_nominal_type(&required.interface)))
        else {
            return Err(MirLoweringError::MissingBinding(
                "normalized callable interface",
            ));
        };
        if matches!(receiver, TypeId::Trait(_))
            && Protocol::from_definition(&interface.declaration).is_some_and(Protocol::iteration)
        {
            for name in ["Item", "Iter"] {
                if name == "Iter"
                    && Protocol::from_definition(&interface.declaration) != Some(Protocol::Iterable)
                {
                    continue;
                }
                let member = self
                    .catalog
                    .trait_(&interface.declaration)
                    .and_then(|signature| {
                        signature
                            .associated_types
                            .keys()
                            .find(|id| id.name() == Some(name))
                    })
                    .ok_or(MirLoweringError::MissingBinding(
                        "registered associated member",
                    ))?
                    .clone();
                if !interface.associated_types.contains_key(&member) {
                    let output = self.catalog.normalize_type(&TypeId::Projection {
                        receiver: Box::new(receiver.clone()),
                        interface: Box::new(interface.clone()),
                        member: member.clone(),
                        arguments: vec![],
                    });
                    interface.associated_types.insert(member, output);
                }
            }
        }
        required.receiver = self.encode_type(&receiver);
        required.interface = self.encode_nominal(&interface);
        required
            .interface
            .remove_identity_outputs(&required.receiver);
        required.arguments = required
            .arguments
            .iter()
            .map(|ty| self.encode_type(&self.catalog.normalize_type(&raise_type(ty))))
            .collect();
        Ok(required)
    }

    pub(crate) fn select_callables(
        &mut self,
        requirements: Vec<NativeCallableRequirement>,
        span: Span,
    ) -> Result<Vec<NativeCallableApplication>, MirLoweringError> {
        let invalid = || MirLoweringError::MissingBinding("checked callable requirement");
        let mut selected = vec![];
        for mut required in requirements {
            required = self.normalize_callable_requirement(required)?;
            let receiver = raise_type(&required.receiver);
            let interface = raise_nominal_type(&required.interface);
            let implementation = self
                .catalog
                .concrete_interface_implementation(
                    &interface,
                    &receiver,
                    &Default::default(),
                    ImplementationSearchLimits {
                        max_checks: 100_000,
                        max_depth: 64,
                    },
                    &self.options.cancel,
                )
                .map_err(|_| invalid())?;
            let Some((implementation, arguments)) = implementation else {
                let application = self
                    .catalog
                    .implicit_protocol_application(
                        &required,
                        &receiver,
                        &interface,
                        &self.options.cancel,
                    )
                    .map_err(|_| invalid())?
                    .ok_or_else(invalid)?;
                let id = self.enqueue_selected_protocol(
                    application.kind,
                    &receiver,
                    &interface,
                    span,
                    false,
                )?;
                let instance =
                    self.instances[id.index()].lower(self.catalog, self.options, span)?;
                selected.push(NativeCallableApplication {
                    origin: NativeCallableOrigin::ProtocolAdapter,
                    requirement: application.requirement,
                    instance,
                    implementation: CallableImplementation::Script,
                    signature: application.signature,
                    effects: EffectSet::native_call(),
                });
                continue;
            };
            let contract = self
                .catalog
                .implementation_signature(&implementation)
                .ok_or_else(invalid)?;
            let signature = self
                .catalog
                .trait_method(&required.member)
                .ok_or_else(invalid)?;
            let trait_ = self
                .catalog
                .trait_(&interface.declaration)
                .ok_or_else(invalid)?;
            let target = self
                .catalog
                .implementation_method_target(contract, &required.member)
                .ok_or_else(invalid)?;
            let own = &signature.generic_params[trait_.generic_params.len()..];
            if own.len() != required.arguments.len() {
                return Err(invalid());
            }
            let mut substitution: HirSubstitution = trait_
                .generic_params
                .iter()
                .cloned()
                .zip(interface.arguments.iter().cloned())
                .chain(
                    own.iter()
                        .cloned()
                        .zip(required.arguments.iter().map(raise_type)),
                )
                .collect();
            substitution.insert_receiver(interface.declaration.clone(), receiver.clone());
            let normalize = |ty: &TypeId| {
                self.encode_type(
                    &self.catalog.normalize_type(
                        &ty.instantiate(&substitution)
                            .with_associated_types(&interface, &receiver),
                    ),
                )
            };
            let applied = Signature {
                params: signature
                    .params
                    .iter()
                    .map(|param| normalize(&param.ty))
                    .collect(),
                result: normalize(&signature.return_type),
            };
            let kind = if let Some(declaration) = self.native_declaration(target) {
                declaration.function.implementation.clone()
            } else {
                CallableImplementation::Script
            };
            let instance_arguments = arguments
                .iter()
                .cloned()
                .chain(required.arguments.iter().map(raise_type))
                .collect::<Vec<_>>();
            self.record_interface(&implementation, &arguments, span)?;
            self.record_layout_root(&receiver, &Default::default(), span)?;
            if kind == CallableImplementation::Script && self.owns(target) {
                self.enqueue_declaration(target, instance_arguments.clone(), span)?;
            }
            selected.push(NativeCallableApplication {
                origin: NativeCallableOrigin::Implementation,
                requirement: required,
                instance: ConcreteFunctionIdentity {
                    generated: None,
                    declaration: target.clone(),
                    arguments: instance_arguments
                        .iter()
                        .map(|ty| self.encode_type(ty))
                        .collect(),
                },
                implementation: kind,
                signature: applied,
                effects: EffectSet::native_call(),
            });
        }
        Ok(selected)
    }
}
