//! Recheck a concrete trait-member selection against carried implementation facts.
use crate::declarations::callable::CallableImplementation;
use crate::exec_types::identity::last_segment;
use crate::{
    call_contracts::{
        construction::requirements::constructions_valid,
        witness::{
            SharedMethodWitness, is_generic_member, required_operations,
            requirement_signature_in_scope,
        },
    },
    effects::EffectSet,
    exec_types::{
        ConcreteFunctionIdentity,
        proofs::{Budget, ProofCatalog, satisfies, search::Search},
    },
    native_import::{
        callables::{NativeCallableApplication, NativeCallableOrigin, normalize_requirement},
        result::NativeResultAdapter,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    ty::{
        GenericBound, GenericParam, Ty,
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
            .find(|table| table.matches_key(&selected.implementation.key))
        else {
            return Ok(false);
        };
        let Some(interface) = table.interface() else {
            return Ok(false);
        };
        if table.parameters().len() != selected.implementation.arguments.len() {
            return Ok(false);
        }
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in table
            .parameters()
            .iter()
            .zip(&selected.implementation.arguments)
        {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        if self.normalize(&substitution.apply(table.receiver(), cancel)?, cancel)?
            != selected.receiver
            || self.normalize(
                &Ty::interface(substitution.apply_nominal(interface, cancel)?),
                cancel,
            )? != *result
        {
            return Ok(false);
        }
        for bound in substitution.apply_bounds(table.bounds(), cancel)? {
            if !self.constraints_hold(&bound.ty, &bound.constraints, assumptions, cancel)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn shared_method_matches(
        &self,
        selected: &SharedMethodWitness,
        parameters: &[GenericParam],
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        let required = &selected.requirement;
        if !is_generic_member(required, self)
            && requirement_signature_in_scope(required, self, parameters, assumptions, cancel)?
                .is_none()
        {
            return Ok(false);
        }
        let Some(table) = self
            .implementations
            .iter()
            .find(|table| table.matches_key(&selected.implementation.key))
        else {
            return Ok(false);
        };
        if table.parameters().len() != selected.implementation.arguments.len() {
            return Ok(false);
        }
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in table
            .parameters()
            .iter()
            .zip(&selected.implementation.arguments)
        {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        let Some(interface) = table.interface() else {
            return Ok(false);
        };
        if !satisfies(
            &substitution.apply_nominal(interface, cancel)?,
            &required.interface,
        ) || substitution.apply(table.receiver(), cancel)? != required.receiver
        {
            return Ok(false);
        }
        let bounds = substitution.apply_bounds(table.bounds(), cancel)?;
        for bound in &bounds {
            if !self.constraints_hold(&bound.ty, &bound.constraints, assumptions, cancel)? {
                return Ok(false);
            }
        }
        if !constructions_valid(
            &selected.constructions,
            &bounds,
            self,
            parameters,
            assumptions,
            cancel,
        )? {
            return Ok(false);
        }
        let requirements = required_operations(&bounds, &|id| self.trait_contract(id), cancel)?
            .iter()
            .map(|required| normalize_requirement(required, self, cancel))
            .collect::<Result<Vec<_>, _>>()?;
        if requirements.len() != selected.operations.len()
            || requirements.iter().any(|required| {
                selected
                    .operations
                    .iter()
                    .filter(|operation| operation.requirement() == required)
                    .count()
                    != 1
            })
        {
            return Ok(false);
        }
        for operation in &selected.operations {
            if !operation.valid(self, parameters, assumptions, cancel)? {
                return Ok(false);
            }
        }
        let Some(member) = last_segment(&required.member) else {
            return Ok(false);
        };
        Ok(table
            .method_in(
                member.name,
                &selected.implementation.arguments,
                self.trait_contract(&required.interface.declaration),
                parameters,
                cancel,
            )?
            .is_some_and(|method| {
                !matches!(method.implementation, CallableImplementation::Required)
            }))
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
            .parameters()
            .iter()
            .map(|param| bindings.parameter(&param.owner, param.position).cloned())
            .collect::<Option<Vec<_>>>()
            .ok_or(TypeTransformError::InvalidContract)?;

        let Some(method) = table.method(
            member.name,
            &arguments,
            self.contracts
                .get(&requirement.interface.declaration)
                .copied(),
            cancel,
        )?
        else {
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
                .declaration()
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
