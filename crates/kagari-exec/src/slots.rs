use crate::{
    abi::representation::{ValueType, semantic_representation},
    call_contracts::{
        adapter::tuple_helper_binder,
        generic::{GenericBody, tuple_parameters_match},
    },
    exec_types::{
        CallableAdapterKey, ConcreteFunctionIdentity, GeneratedEntry, bridges::ProtocolHelper,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_types::{
    language::{Protocol, adapter::adapter_contract, operation::NativeCallableRequirement},
    scalar::BuiltinType,
    ty::{Ty, TyKind, validation::types_in_scope},
};
use std::collections::BTreeMap;

/// Semantic contracts supplement the physical frame layout.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SemanticSlots {
    pub generic: Option<GenericBody>,
    /// Applied checked language protocol implemented by this generated function.
    pub protocol_adapter: Option<NativeCallableRequirement>,
    pub params: BTreeMap<usize, Ty>,
    pub result: Option<Ty>,
    pub locals: BTreeMap<usize, Ty>,
    pub registers: BTreeMap<usize, Ty>,
}

impl SemanticSlots {
    pub fn types_valid(
        &self,
        identity: Option<&ConcreteFunctionIdentity>,
        cancel: &CancellationToken,
    ) -> bool {
        types_valid(self, identity, cancel)
    }

    /// Generic physical slots always have an explicit scoped semantic type.
    /// Missing metadata must not turn the tagged representation into unchecked Any.
    pub fn generic_layout_valid(
        &self,
        params: impl IntoIterator<Item = ValueType>,
        locals: impl IntoIterator<Item = ValueType>,
        registers: impl IntoIterator<Item = ValueType>,
        result: ValueType,
    ) -> bool {
        let valid = |representation: ValueType, semantic: Option<&Ty>| {
            let generic_semantic =
                semantic.is_some_and(|ty| semantic_representation(ty) == ValueType::Generic);
            if representation == ValueType::Generic || generic_semantic {
                self.generic.is_some() && generic_semantic && representation == ValueType::Generic
            } else {
                true
            }
        };
        params
            .into_iter()
            .enumerate()
            .all(|(index, ty)| valid(ty, self.params.get(&index)))
            && locals
                .into_iter()
                .enumerate()
                .all(|(index, ty)| valid(ty, self.locals.get(&index)))
            && registers
                .into_iter()
                .enumerate()
                .all(|(index, ty)| valid(ty, self.registers.get(&index)))
            && valid(result, self.result.as_ref())
    }

    /// Local shape checks precede dependency-dependent protocol eligibility.
    pub fn protocol_adapter_valid(&self, identity: Option<&ConcreteFunctionIdentity>) -> bool {
        protocol_adapter_valid(
            self.protocol_adapter.as_ref(),
            self.generic.as_ref(),
            &self.params,
            self.result.as_ref(),
            identity,
        )
    }
}

/// Validate semantic facts independently of their executable slot numbering.
pub fn types_valid(
    signature: &impl FunctionTypeFacts,
    identity: Option<&ConcreteFunctionIdentity>,
    cancel: &CancellationToken,
) -> bool {
    if let Some(GeneratedEntry::CallableAdapter(key)) =
        identity.and_then(|identity| identity.generated.as_deref())
        && !matches_callable_adapter(key, signature)
    {
        return false;
    }
    let types = signature
        .params()
        .values()
        .chain(signature.value_types())
        .chain(signature.result());
    match signature.generic() {
        Some(body) => {
            identity.is_some_and(|identity| body.valid(identity, cancel))
                && body.types_valid(types, cancel)
        }
        None => types_in_scope(types, &[], cancel),
    }
}

fn matches_callable_adapter(adapter: &CallableAdapterKey, facts: &impl FunctionTypeFacts) -> bool {
    let interface = &adapter.interface;
    if facts.generic().is_some()
        || facts.protocol_adapter().is_some()
        || Protocol::from_definition(&interface.declaration) != Some(Protocol::Fn)
    {
        return false;
    }
    let [argument] = interface.arguments.as_slice() else {
        return false;
    };
    let arguments = match argument.kind() {
        TyKind::Tuple(arguments) => arguments.as_slice(),
        TyKind::Builtin(BuiltinType::Unit) => &[],
        _ => return false,
    };
    let mut outputs = interface.associated_types.iter();
    let Some((member, result)) = outputs.next() else {
        return false;
    };
    outputs.next().is_none()
        && member.parent() == Some(&interface.declaration)
        && member.kind() == Some(DefinitionKind::AssociatedType)
        && member.name() == Some("Output")
        && member.occurrence() == Some(0)
        && facts.result() == Some(result)
        && facts.params().len() == arguments.len() + 1
        && facts.params().get(&0) == Some(&adapter.receiver)
        && arguments
            .iter()
            .enumerate()
            .all(|(index, ty)| facts.params().get(&(index + 1)) == Some(ty))
}

/// Check a protocol adapter against its callable facts, without a slot layout.
pub fn protocol_adapter_valid(
    adapter: Option<&NativeCallableRequirement>,
    generic: Option<&GenericBody>,
    params: &BTreeMap<usize, Ty>,
    result: Option<&Ty>,
    identity: Option<&ConcreteFunctionIdentity>,
) -> bool {
    let Some(required) = adapter else {
        let Some(GeneratedEntry::ProtocolHelper(helper)) =
            identity.and_then(|identity| identity.generated.as_deref())
        else {
            return true;
        };
        // Direct derived equality does not require a registered callable contract.
        return matches!(helper, ProtocolHelper::Closed { protocol: Protocol::PartialEq, receiver, interface: None }
            if generic.is_none() && params.len() == 2 && params.get(&0) == Some(receiver)
                && params.get(&1) == Some(receiver) && result == Some(&Ty::builtin(BuiltinType::Bool)));
    };
    let Some(identity) = identity else {
        return false;
    };
    let Some((kind, signature)) = adapter_contract(required) else {
        return false;
    };
    let (parameters, identity_valid) = match &generic {
        Some(body) => (
            body.parameters.as_slice(),
            tuple_helper_binder(identity, kind, body.parameters.len())
                .is_some_and(|owner| tuple_parameters_match(&body.parameters, &owner))
                && required.receiver
                    == Ty::tuple(
                        body.parameters
                            .iter()
                            .map(|parameter| parameter.as_type())
                            .collect(),
                    ),
        ),
        None => (
            &[][..],
            identity.valid_placement(identity.declaration.module())
                && matches!(identity.generated.as_deref(), Some(GeneratedEntry::ProtocolHelper(helper)) if helper.matches_closed(kind, required)),
        ),
    };
    !(required.member).is_root()
        && required.receiver.within_wire_limits()
        && types_in_scope([&required.receiver], parameters, &Default::default())
        && identity_valid
        && params.len() == signature.params.len()
        && signature
            .params
            .iter()
            .enumerate()
            .all(|(index, ty)| params.get(&index) == Some(ty))
        && result == Some(&signature.result)
}

mod references;

#[doc(hidden)]
pub mod wire;

/// Borrowed callable/type facts independent of a backend's value numbering.
pub trait FunctionTypeFacts {
    fn generic(&self) -> Option<&GenericBody>;

    fn protocol_adapter(&self) -> Option<&NativeCallableRequirement>;

    fn params(&self) -> &BTreeMap<usize, Ty>;

    fn result(&self) -> Option<&Ty>;

    fn value_types(&self) -> impl Iterator<Item = &Ty>;
}

impl FunctionTypeFacts for SemanticSlots {
    fn generic(&self) -> Option<&GenericBody> {
        self.generic.as_ref()
    }

    fn protocol_adapter(&self) -> Option<&NativeCallableRequirement> {
        self.protocol_adapter.as_ref()
    }

    fn params(&self) -> &BTreeMap<usize, Ty> {
        &self.params
    }

    fn result(&self) -> Option<&Ty> {
        self.result.as_ref()
    }

    fn value_types(&self) -> impl Iterator<Item = &Ty> {
        self.locals.values().chain(self.registers.values())
    }
}
