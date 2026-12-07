//! Validate generated protocol functions against carried declarations and bounds.
use crate::exec_types::identity::last_segment;
use crate::{
    call_contracts::interface::dynamic_interface_valid,
    declarations::callable::CallableImplementation,
    effects::EffectSet,
    exec_types::{GeneratedEntry, proofs::ProofCatalog},
    native_import::callables::{NativeCallableApplication, NativeCallableOrigin},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    callable::Signature,
    language::{Protocol, adapter::adapter_contract, operation::NativeCallableRequirement},
    ty::{
        GenericBound, TyKind,
        substitution::{TypeSubstitution, TypeTransformError},
    },
};

impl ProofCatalog<'_> {
    /// Validate an implicit adapter using the linked catalog. Executable selections
    /// supply no caller assumptions.
    pub fn implicit_callable_signature(
        &self,
        required: &NativeCallableRequirement,
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<Option<Signature>, TypeTransformError> {
        let Some((kind, expected)) = adapter_contract(required) else {
            return Ok(None);
        };
        if !self.callable_requirement_valid(required) {
            return Ok(None);
        }
        let proven = if kind == Protocol::Iterator {
            // The helper dispatches on a boxed value, not on a caller's bound.
            let TyKind::Trait(receiver) = required.receiver.kind() else {
                return Ok(None);
            };
            dynamic_interface_valid(&[], receiver, &|id| self.trait_contract(id), cancel)?
                && self
                    .ancestry(receiver, &required.receiver, cancel)?
                    .contains(&required.interface)
        } else {
            self.holds(&required.interface, &required.receiver, assumptions, cancel)?
        };
        if !proven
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
