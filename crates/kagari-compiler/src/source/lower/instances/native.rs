//! Materialize closed native applications while the checked source catalog is available.
use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_exec::{
    declarations::callable::CallableImplementation,
    exec_types::ConcreteFunctionIdentity,
    native_import::{NativeImport, foundation::FoundationNative},
    updates::NativeWitness,
};
use kagari_sema::aggregates::implementations::{
    ImplementationSearchContext, ImplementationSearchLimits,
};
use kagari_types::{
    callable::Signature,
    ty::{Ty, substitution::TypeSubstitution},
};

impl InstancePlanner<'_> {
    pub(crate) fn prepare_native_target(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        span: Span,
    ) -> Result<bool, MirLoweringError> {
        if self.native_declaration(declaration).is_none() {
            return Ok(false);
        }
        let import = self.native_target_import(declaration, arguments, span)?;
        self.record_native_target(import, span)?;
        Ok(true)
    }

    pub(super) fn prepare_native_witness(
        &mut self,
        witness: &NativeWitness,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        self.check()?;
        let invalid = || MirLoweringError::MissingBinding("exact retained Native witness");
        let required = &witness.import;
        if &witness.importer != self.owner_identity()
            || !FoundationNative::import_allowed(required, self.owner_identity())
        {
            return Err(invalid());
        }
        if let Some(target) = self
            .native_targets
            .iter()
            .find(|target| target.instance == required.instance)
        {
            return if target == required {
                Ok(())
            } else {
                Err(invalid())
            };
        }
        // Re-select from candidate declarations. History is a constraint, not a
        // source of callables, result adapters, or permission to bind a native.
        let mut import = self.native_target_import(
            &required.instance.declaration,
            &required.instance.arguments,
            span,
        )?;
        self.charge_native_target(&import, span)?;
        self.complete_native_import(&mut import, span)?;
        if import != *required {
            return Err(invalid());
        }
        self.native_targets.push(import);
        Ok(())
    }

    pub(super) fn prepare_native_slot(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        span: Span,
    ) -> Result<(), MirLoweringError> {
        let import = self.native_target_import(declaration, arguments, span)?;
        // Unlike a static call, materializing a slot has no checked call site
        // to discharge method bounds. Do not install a symbolic fallback.
        let assumptions = Default::default();
        for bound in &import.requirements {
            let receiver = self.catalog.normalize_type(&bound.ty);
            for required in &bound.constraints {
                if self.catalog.implementation_count_bounded(
                    required,
                    &receiver,
                    ImplementationSearchContext {
                        assumptions: &assumptions,
                        limits: ImplementationSearchLimits {
                            max_checks: 100_000,
                            max_depth: 64,
                        },
                        cancel: &self.options.cancel,
                    },
                )? != 1
                {
                    return Err(MirLoweringError::MissingBinding(
                        "conditional Native interface slot requires a closed bound proof",
                    ));
                }
            }
        }
        self.record_native_target(import, span)
    }

    fn record_native_target(
        &mut self,
        mut import: NativeImport,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        if self
            .native_targets
            .iter()
            .any(|target| target.instance == import.instance)
        {
            return Ok(());
        }
        self.charge_native_target(&import, span)?;
        self.complete_native_import(&mut import, span)?;
        self.native_targets.push(import);
        Ok(())
    }

    fn charge_native_target(
        &mut self,
        import: &NativeImport,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        if !import.instance.arguments.is_empty() {
            self.charge_layout_instance(span)?;
        }
        Ok(())
    }

    pub(super) fn native_target_import(
        &self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        span: Span,
    ) -> Result<NativeImport, MirLoweringError> {
        let declared =
            self.native_declaration(declaration)
                .ok_or(MirLoweringError::MissingBinding(
                    "registered native template",
                ))?;
        let signature = &declared.function.signature;
        if signature.generic_params.len() != arguments.len() {
            return Err(MirLoweringError::MissingBinding(
                "native template arguments",
            ));
        }
        let invalid = || MirLoweringError::MissingBinding("checked native template application");
        let CallableImplementation::Native(binding) = &declared.function.implementation else {
            return Err(invalid());
        };
        let arguments = self.arguments(arguments, &Default::default(), span)?;
        if !arguments.iter().all(Ty::is_concrete) {
            return Err(MirLoweringError::MissingBinding(
                "concrete Native application",
            ));
        }
        let instance = ConcreteFunctionIdentity {
            generated: None,
            declaration: declaration.clone(),
            arguments: arguments.iter().map(|ty| self.encode_type(ty)).collect(),
        };
        let mut substitution = TypeSubstitution::default();
        for (param, argument) in signature.generic_params.iter().zip(&instance.arguments) {
            substitution.bind(&param.owner, param.position, argument);
        }
        let normalize = |ty| {
            let ty = substitution
                .apply(ty, &self.options.cancel)
                .map_err(|_| invalid())?;
            Ok(self.encode_type(&self.catalog.normalize_type(&ty)))
        };
        let requirements = substitution
            .apply_bounds(&signature.bounds, &self.options.cancel)
            .map_err(|_| invalid())?;
        Ok(NativeImport {
            receiver_access: declared.function.method_policy.receiver_access,
            result_adapter: None,
            signature: Signature {
                params: signature
                    .params
                    .iter()
                    .map(|param| normalize(&param.ty))
                    .collect::<Result<_, MirLoweringError>>()?,
                result: normalize(&signature.return_type)?,
            },
            requirements,
            instance,
            binding: binding.clone(),
            callables: vec![],
        })
    }

    pub(super) fn complete_native_import(
        &mut self,
        import: &mut NativeImport,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        import.callables = self.native_callables(import, span)?;
        if !import.structurally_valid() {
            return Err(MirLoweringError::MissingBinding(
                "concrete native entry application",
            ));
        }
        Ok(())
    }
}
