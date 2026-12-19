//! Select exact Native callbacks using the checked source catalog.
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
    types::{TyExt, TypeSubstitution},
};
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    ty::{Ty, TyKind},
};

impl InstancePlanner<'_> {
    pub(crate) fn native_declaration(
        &self,
        declaration: &DefinitionId,
    ) -> Option<&NativeDeclaration> {
        self.declaration_module(declaration)?
            .admitted_native_declaration(declaration)
    }

    pub(in crate::source::lower) fn native_getter(
        &self,
        field: &DefinitionId,
    ) -> Result<DefinitionId, MirLoweringError> {
        self.declaration_module(field)
            .and_then(|module| module.native_getter(field))
            .filter(|id| self.native_declaration(id).is_some())
            .cloned()
            .ok_or(MirLoweringError::MissingBinding(
                "admitted Native field getter",
            ))
    }

    pub(crate) fn native_callables(
        &mut self,
        import: &mut NativeImport,
        span: Span,
    ) -> Result<Vec<NativeCallableApplication>, MirLoweringError> {
        import.result_adapter = self.native_result_adapter(import, span)?;
        // Only closed providers can carry callback requirements.
        let declaration = self
            .native_declaration(&import.instance.declaration)
            .ok_or(MirLoweringError::MissingBinding(
                "checked Native operation contract",
            ))?;
        let requirements = declaration
            .callable_requirements
            .iter()
            .cloned()
            .map(|required| self.normalize_callable_requirement(required))
            .collect::<Result<_, _>>()?;
        self.bind_operations(requirements, span)
    }

    // Bind normalized requirements. Native declarations preserve their
    // original order, bound evidence is a set ordered after normalization.
    pub(super) fn bind_operations(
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
        let receiver = self.normalize_instance(&required.receiver)?;
        let TyKind::Trait(interface) = self
            .normalize_instance(&Ty::interface(required.interface))?
            .into_kind()
        else {
            return Err(MirLoweringError::MissingBinding(
                "normalized callable interface",
            ));
        };

        required.receiver = self.encode_type(&receiver);
        required.interface = self.encode_nominal(&interface);
        required
            .interface
            .remove_identity_outputs(&required.receiver);
        required.arguments = required
            .arguments
            .iter()
            .map(|ty| self.normalize_instance(ty).map(|ty| self.encode_type(&ty)))
            .collect::<Result<_, _>>()?;
        Ok(required)
    }

    fn select_callables(
        &mut self,
        requirements: Vec<NativeCallableRequirement>,
        span: Span,
    ) -> Result<Vec<NativeCallableApplication>, MirLoweringError> {
        let invalid = || MirLoweringError::MissingBinding("checked callable requirement");
        let mut selected = vec![];
        for required in requirements {
            self.options
                .cancel
                .check()
                .map_err(|_| MirLoweringError::Cancelled)?;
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
            let mut substitution: TypeSubstitution = trait_
                .generic_params
                .iter()
                .cloned()
                .zip(interface.arguments.iter().cloned())
                .chain(own.iter().cloned().zip(required.arguments.iter().cloned()))
                .collect();
            substitution.insert_receiver(interface.declaration.clone(), receiver.clone());
            let normalize = |ty: &Ty| {
                let applied = ty
                    .substitute(&substitution)
                    .with_associated_types(&interface, &receiver);
                self.normalize_instance(&applied)
                    .map(|ty| self.encode_type(&ty))
            };
            let applied = Signature {
                params: signature
                    .params
                    .iter()
                    .map(|param| normalize(&param.ty))
                    .collect::<Result<_, _>>()?,
                result: normalize(&signature.return_type)?,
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
            if kind == CallableImplementation::Script
                && self.owns(target)
                && !self.installed(target, &instance_arguments)?
            {
                self.enqueue_declaration(target, instance_arguments.clone(), span)?;
            }
            let instance = ConcreteFunctionIdentity {
                generated: None,
                declaration: target.clone(),
                arguments: instance_arguments
                    .iter()
                    .map(|ty| self.encode_type(ty))
                    .collect(),
            };
            if kind == CallableImplementation::Script && !self.owns(target) {
                self.record_foreign_origin(target, &instance.arguments, span)?;
            }
            selected.push(NativeCallableApplication {
                origin: NativeCallableOrigin::Implementation,
                requirement: required,
                instance,
                implementation: kind,
                signature: applied,
                effects: EffectSet::native_call(),
            });
        }
        Ok(selected)
    }
}
