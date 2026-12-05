//! Validate generated protocol functions against carried declarations and bounds.
use crate::exec_types::identity::last_segment;
use crate::{
    declarations::callable::CallableImplementation,
    effects::EffectSet,
    exec_types::{GeneratedEntry, proofs::ProofCatalog},
    native_import::callables::{NativeCallableApplication, NativeCallableOrigin},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    callable::Signature,
    language::{adapter::adapter_contract, operation::NativeCallableRequirement},
    ty::{
        GenericBound,
        substitution::{TypeSubstitution, TypeTransformError},
    },
};

impl ProofCatalog<'_> {
    /// Validate an implicit adapter in its declared bound scope. Closed selections
    /// pass no assumptions; shared tuple bodies supply independently checked bounds.
    pub fn implicit_callable_signature(
        &self,
        required: &NativeCallableRequirement,
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<Option<Signature>, TypeTransformError> {
        let Some((_, expected)) = adapter_contract(required) else {
            return Ok(None);
        };
        if !self.callable_requirement_valid(required)
            || !self.holds(&required.interface, &required.receiver, assumptions, cancel)?
            || self.has_explicit_implementation(&required.interface, &required.receiver, cancel)?
        {
            return Ok(None);
        }
        let Some(contract) = self.contracts.get(&required.interface.declaration) else {
            return Ok(None);
        };
        let Some(method) = contract.methods.iter().find(|method| {
            last_segment(&required.member)
                .is_some_and(|member| member.name == method.signature.name)
        }) else {
            return Ok(None);
        };
        if contract.generic_params.len() != required.interface.arguments.len()
            || !method.signature.generic_params.is_empty()
        {
            return Ok(None);
        }
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in contract
            .generic_params
            .iter()
            .zip(&required.interface.arguments)
        {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        substitution.bind_receiver(&required.interface.declaration, &required.receiver);
        for bound in substitution.apply_bounds(&method.signature.bounds, cancel)? {
            if !self.constraints_hold(&bound.ty, &bound.constraints, assumptions, cancel)? {
                return Ok(None);
            }
        }
        let normalize = |ty| self.normalize(&substitution.apply(ty, cancel)?, cancel);
        let applied = Signature {
            params: method
                .signature
                .params
                .iter()
                .map(|param| normalize(&param.ty))
                .collect::<Result<_, _>>()?,
            result: normalize(&method.signature.return_type)?,
        };
        Ok((applied == expected).then_some(applied))
    }

    pub fn callable_matches(
        &self,
        required: &NativeCallableRequirement,
        selected: &NativeCallableApplication,
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        if selected.origin == NativeCallableOrigin::Implementation {
            return Ok(self.select_callable(required, cancel)?.as_ref() == Some(selected));
        }
        let Some((kind, _)) = adapter_contract(required) else {
            return Ok(false);
        };
        let instance = &selected.instance;
        Ok(selected.requirement == *required
            && selected.implementation == CallableImplementation::Script
            && selected.effects == EffectSet::native_call()
            && instance.valid_placement(instance.declaration.module())
            && matches!(instance.generated.as_deref(), Some(GeneratedEntry::ProtocolHelper(helper)) if helper.matches_closed(kind, required))
            && self
                .implicit_callable_signature(required, &[], cancel)?
                .as_ref()
                == Some(&selected.signature))
    }
}
