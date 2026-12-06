//! Specialize declared native trait dependencies using the checked source catalog.
use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_exec::{
    declarations::{NativeDeclaration, callable::CallableImplementation},
    effects::EffectSet,
    exec_types::ConcreteFunctionIdentity,
    native_import::{
        NativeImport,
        callables::{NativeCallableApplication, NativeCallableOrigin},
    },
};
use kagari_sema::{
    aggregates::implementations::ImplementationSearchLimits,
    types::{TyExt, TypeSubstitution as HirSubstitution},
};
use kagari_types::{
    callable::Signature,
    language::{Protocol, operation::NativeCallableRequirement},
    ty::{Ty, TyKind, substitution::TypeSubstitution},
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
    ) -> Result<Vec<NativeCallableApplication>, MirLoweringError> {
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
    ) -> Result<Vec<NativeCallableApplication>, MirLoweringError> {
        if self.operation_depth >= 64 {
            return Err(MirLoweringError::MissingBinding(
                "operation composition depth",
            ));
        }
        self.operation_depth += 1;
        let result = self.select_callables(requirements, span);
        self.operation_depth -= 1;
        result
    }

    pub(super) fn normalize_callable_requirement(
        &self,
        mut required: NativeCallableRequirement,
    ) -> Result<NativeCallableRequirement, MirLoweringError> {
        let receiver = self.catalog.normalize_type(&required.receiver);
        let TyKind::Trait(mut interface) = self
            .catalog
            .normalize_type(&Ty::interface(required.interface.clone()))
            .into_kind()
        else {
            return Err(MirLoweringError::MissingBinding(
                "normalized callable interface",
            ));
        };
        if matches!((receiver).kind(), TyKind::Trait(_))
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
                    let output = self.catalog.normalize_type(&Ty::new(TyKind::Projection {
                        receiver: Box::new(receiver.clone()),
                        interface: Box::new(interface.clone()),
                        member: member.clone(),
                        arguments: vec![],
                    }));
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
            .map(|ty| self.encode_type(&self.catalog.normalize_type(ty)))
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
            let receiver = required.receiver.clone();
            let interface = required.interface.clone();
            if !receiver.is_concrete()
                || !interface
                    .arguments
                    .iter()
                    .chain(interface.associated_types.values())
                    .chain(&required.arguments)
                    .all(Ty::is_concrete)
            {
                return Err(MirLoweringError::MissingBinding(
                    "closed callable application",
                ));
            }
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
                let id =
                    self.enqueue_selected_protocol(application.kind, &receiver, &interface, span)?;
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
                .chain(own.iter().cloned().zip(required.arguments.iter().cloned()))
                .collect();
            substitution.insert_receiver(interface.declaration.clone(), receiver.clone());
            let normalize = |ty: &Ty| {
                self.encode_type(
                    &self.catalog.normalize_type(
                        &ty.substitute(&substitution)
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
                .chain(required.arguments.iter().cloned())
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
