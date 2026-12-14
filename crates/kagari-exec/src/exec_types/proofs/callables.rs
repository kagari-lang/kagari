//! Recheck a concrete trait-member selection against carried implementation facts.
use crate::declarations::callable::CallableImplementation;
use crate::exec_types::identity::last_segment;
use crate::{
    effects::EffectSet,
    exec_types::{
        ConcreteFunctionIdentity,
        proofs::{Budget, ProofCatalog, search::Search},
    },
    native_import::{
        callables::{NativeCallableApplication, NativeCallableOrigin},
        result::NativeResultAdapter,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    ty::{
        GenericBound, Ty,
        substitution::{TypeSubstitution, TypeTransformError},
    },
};

impl ProofCatalog<'_> {
    pub fn native_result_matches(
        &self,
        selected: &NativeResultAdapter,
        result: &Ty,
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        let Some(table) = self
            .implementations
            .iter()
            .find(|table| table.key == selected.implementation.key)
        else {
            return Ok(false);
        };
        let Some(interface) = table.interface() else {
            return Ok(false);
        };
        if table.generic_params.len() != selected.implementation.arguments.len() {
            return Ok(false);
        }
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in table
            .generic_params
            .iter()
            .zip(&selected.implementation.arguments)
        {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        if self.normalize(&substitution.apply(&table.for_type, cancel)?, cancel)?
            != selected.receiver
            || self.normalize(
                &Ty::interface(substitution.apply_nominal(interface, cancel)?),
                cancel,
            )? != *result
        {
            return Ok(false);
        }
        for bound in substitution.apply_bounds(&table.bounds, cancel)? {
            if !self.constraints_hold(&bound.ty, &bound.constraints, assumptions, cancel)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn callable_requirement_valid(&self, requirement: &NativeCallableRequirement) -> bool {
        self.contracts
            .get(&requirement.interface.declaration)
            .is_some_and(|contract| {
                contract.generic_params.len() == requirement.interface.arguments.len()
                    && contract.methods.iter().any(|method| {
                        last_segment(&requirement.member)
                            .is_some_and(|member| member.name == method.signature.name)
                            && method.signature.generic_params.len() == requirement.arguments.len()
                    })
            })
    }

    pub fn select_callable(
        &self,
        requirement: &NativeCallableRequirement,
        cancel: &CancellationToken,
    ) -> Result<Option<NativeCallableApplication>, TypeTransformError> {
        let Some(member) = last_segment(&requirement.member) else {
            return Ok(None);
        };
        if (requirement.member).parent() != Some(&requirement.interface.declaration)
            || member.kind != DefinitionKind::Method
            || member.occurrence != 0
            || !self.callable_requirement_valid(requirement)
        {
            return Ok(None);
        }
        self.preflight(&requirement.interface, &requirement.receiver, &[], cancel)?;
        let applications = self.explicit_applications(
            &requirement.interface,
            &requirement.receiver,
            &[],
            &mut Search::default(),
            &Budget::new(cancel),
            0,
        )?;
        let Ok([application]) = <[_; 1]>::try_from(applications) else {
            return Ok(None);
        };
        let table = application.table;
        let bindings = application.bindings;
        let arguments = table
            .generic_params
            .iter()
            .map(|param| bindings.parameter(&param.owner, param.position).cloned())
            .collect::<Option<Vec<_>>>()
            .ok_or(TypeTransformError::InvalidContract)?;

        let Some(method) = table.instantiate(&arguments, &[]).and_then(|applied| {
            applied
                .methods
                .into_iter()
                .find(|method| method.signature.name == member.name)
        }) else {
            return Ok(None);
        };
        if method.signature.generic_params.len() != requirement.arguments.len()
            || matches!(method.implementation, CallableImplementation::Required)
        {
            return Ok(None);
        }
        let mut substitution = TypeSubstitution::default();
        for (param, argument) in method
            .signature
            .generic_params
            .iter()
            .zip(&requirement.arguments)
        {
            substitution.bind(&param.owner, param.position, argument);
        }
        for bound in substitution.apply_bounds(&method.signature.bounds, cancel)? {
            if !self.constraints_hold(&bound.ty, &bound.constraints, &[], cancel)? {
                return Ok(None);
            }
        }
        let normalize = |ty| self.normalize(&substitution.apply(ty, cancel)?, cancel);
        let signature = Signature {
            params: method
                .signature
                .params
                .iter()
                .map(|param| normalize(&param.ty))
                .collect::<Result<_, _>>()?,
            result: normalize(&method.signature.return_type)?,
        };
        let (instance, implementation) = {
            let declaration = table
                .key
                .authored()
                .ok_or(TypeTransformError::InvalidContract)?
                .child(DefinitionKind::Method, member.name, 0)
                .ok()
                .ok_or(TypeTransformError::InvalidContract)?;
            (
                ConcreteFunctionIdentity {
                    generated: None,
                    declaration,
                    arguments: arguments
                        .into_iter()
                        .chain(requirement.arguments.iter().cloned())
                        .collect(),
                },
                method.implementation.clone(),
            )
        };
        Ok(Some(NativeCallableApplication {
            origin: NativeCallableOrigin::Implementation,
            requirement: requirement.clone(),
            instance,
            implementation,
            signature,
            effects: EffectSet::native_call(),
        }))
    }
}
