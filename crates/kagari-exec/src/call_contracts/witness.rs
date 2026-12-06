//! Checked operations supplied by a generic caller, independent of native binding.
use crate::{
    call_contracts::{
        adapter::SharedAdapterWitness, bounds::expanded_bounds,
        construction::evidence::ConstructionWitness, evidence::EvidenceRef,
        interface::InterfaceCallContract,
    },
    declarations::{TraitDef, callable::CallableImplementation},
    effects::EffectSet,
    exec_types::{
        GeneratedEntry, InterfaceTableApplication, bridges::ProtocolHelper, identity::last_segment,
        proofs::ProofCatalog,
    },
    native_import::callables::{NativeCallableApplication, NativeCallableOrigin},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    ty::{
        GenericBound, GenericParam, Ty, inheritance,
        substitution::{TypeSubstitution, TypeTransformError},
        validation::types_in_scope,
    },
};

/// A concrete selection is checked against the supplying program. Forwarding
/// retains the caller's existing selection and its generation; it never resolves
/// a trait again at execution time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum OperationWitness {
    Selected(Box<NativeCallableApplication>),
    SharedMethod(Box<SharedMethodWitness>),
    SharedAdapter(Box<SharedAdapterWitness>),
    Forward(Box<NativeCallableRequirement>),
}

/// Select the implementation table once, retaining caller-scoped receiver arguments.
/// Receiver-bound operations remain attached to this selection: for example,
/// selecting `Vec<T>.eq` under `T: PartialEq` retains the supplied `T.eq` operation.
/// Method-local arguments are supplied by each checked call into the shared entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SharedMethodWitness {
    /// Construction capabilities supplied independently of member operations.
    pub constructions: Vec<ConstructionWitness>,
    pub requirement: NativeCallableRequirement,
    pub implementation: InterfaceTableApplication,
    /// Operations promised by the selected implementation's receiver bounds.
    pub operations: Vec<OperationWitness>,
}

impl OperationWitness {
    /// Direct component or receiver-bound operations, in their checked order.
    pub fn children(&self) -> &[Self] {
        match self {
            Self::SharedAdapter(adapter) => &adapter.call.operations,
            Self::SharedMethod(method) => &method.operations,
            Self::Selected(_) | Self::Forward(_) => &[],
        }
    }

    /// Walk composed witnesses without recursive metadata traversal.
    pub fn walk(&self) -> impl Iterator<Item = &Self> {
        EvidenceRef::Operation(self).operations()
    }

    fn within_limits(&self) -> bool {
        EvidenceRef::Operation(self)
            .check_shape(&Default::default())
            .is_ok()
    }

    pub fn structurally_valid(&self, parameters: &[GenericParam]) -> bool {
        if !self.within_limits() {
            return false;
        }
        match self {
            Self::SharedAdapter(adapter) => {
                adapter.template().is_some()
                    && adapter
                        .call
                        .structurally_valid(parameters, &Default::default())
            }
            Self::SharedMethod(selected) => {
                selected.constructions.iter().all(|construction| {
                    construction.structurally_valid(parameters, &Default::default())
                }) && selected
                    .operations
                    .iter()
                    .all(|operation| operation.structurally_valid(parameters))
                    && selected
                        .implementation
                        .key
                        .authored()
                        .is_some_and(|id| !id.is_root())
                    && selected.implementation.arguments.len() <= 4096
                    && !(selected.requirement.member).is_root()
                    && selected.requirement.arguments.is_empty()
                    && types_in_scope(
                        selected.implementation.arguments.iter().chain([
                            &selected.requirement.receiver,
                            &Ty::interface(selected.requirement.interface.clone()),
                        ]),
                        parameters,
                        &Default::default(),
                    )
            }
            Self::Forward(required) => {
                !parameters.is_empty()
                    && !(required.member).is_root()
                    && required.arguments.len() <= 4096
                    && types_in_scope(
                        required.arguments.iter().chain([
                            &required.receiver,
                            &Ty::interface(required.interface.clone()),
                        ]),
                        parameters,
                        &Default::default(),
                    )
            }
            Self::Selected(call) => {
                let valid = |ty: &Ty| {
                    ty.within_wire_limits()
                        && types_in_scope([ty], &[], &CancellationToken::default())
                };
                call.effects == EffectSet::native_call()
                    && match (&call.origin, call.instance.generated.as_deref()) {
                        (NativeCallableOrigin::Implementation, None) => {
                            !call.instance.declaration.is_root()
                        }
                        (
                            NativeCallableOrigin::ProtocolAdapter,
                            Some(GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed { .. })),
                        ) => {
                            call.implementation == CallableImplementation::Script
                                && call
                                    .instance
                                    .valid_placement(call.instance.declaration.module())
                        }
                        _ => false,
                    }
                    && call.instance.arguments.len() <= 4096
                    && call.instance.arguments.iter().all(valid)
                    && !(call.requirement.member).is_root()
                    && call.requirement.arguments.len() <= 4096
                    && call.requirement.arguments.iter().all(valid)
                    && valid(&call.requirement.receiver)
                    && valid(&Ty::interface(call.requirement.interface.clone()))
                    && call.signature.params.len() <= 4096
                    && call.signature.params.iter().all(valid)
                    && valid(&call.signature.result)
                    && match &call.implementation {
                        CallableImplementation::Script => true,
                        CallableImplementation::Native(binding) => !(binding).is_root(),
                        CallableImplementation::Required => false,
                    }
            }
        }
    }

    pub fn valid(
        &self,
        catalog: &ProofCatalog<'_>,
        parameters: &[GenericParam],
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        if !self.structurally_valid(parameters) {
            return Ok(false);
        }
        match self {
            Self::SharedAdapter(adapter) => adapter.valid(catalog, parameters, assumptions, cancel),
            Self::SharedMethod(selected) => {
                catalog.shared_method_matches(selected, parameters, assumptions, cancel)
            }
            Self::Selected(selected) => {
                catalog.callable_matches(&selected.requirement, selected, cancel)
            }
            Self::Forward(required) => Ok(required_operations(
                assumptions,
                &|id| catalog.trait_contract(id),
                cancel,
            )?
            .iter()
            .any(|available| {
                available.receiver == required.receiver
                    && available.interface == required.interface
                    && available.member == required.member
            }) && (is_generic_member(required, catalog)
                || requirement_signature_in_scope(
                    required,
                    catalog,
                    parameters,
                    assumptions,
                    cancel,
                )?
                .is_some())),
        }
    }
}

impl OperationWitness {
    pub fn requirement(&self) -> &NativeCallableRequirement {
        match self {
            Self::SharedAdapter(adapter) => &adapter.requirement,
            Self::Selected(selected) => &selected.requirement,
            Self::SharedMethod(selected) => &selected.requirement,
            Self::Forward(required) => required,
        }
    }
}

/// Enumerate the member operations guaranteed by these bounds, including
/// inherited traits. This is declaration work, never executable-body inspection.
pub fn required_operations<'a>(
    bounds: &[GenericBound],
    lookup: &impl Fn(&DefinitionId) -> Option<&'a TraitDef>,
    cancel: &CancellationToken,
) -> Result<Vec<NativeCallableRequirement>, TypeTransformError> {
    let expanded = expanded_bounds(bounds, lookup, cancel)?;
    let ancestry = |id: &DefinitionId| lookup(id).map(TraitDef::ancestry);
    let mut operations = vec![];
    for bound in &expanded {
        for interface in &bound.constraints {
            for interface in inheritance::trait_closure(interface, &bound.ty, cancel, &ancestry)? {
                let contract =
                    lookup(&interface.declaration).ok_or(TypeTransformError::InvalidContract)?;
                for method in &contract.methods {
                    cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
                    // Static members are also promised by a bound (for example
                    // From<E>::from used by a native FromResidual implementation).
                    let operation = NativeCallableRequirement {
                        receiver: bound.ty.clone(),
                        interface: interface.clone(),
                        member: (interface.declaration)
                            .child(DefinitionKind::Method, &method.signature.name, 0)
                            .ok()
                            .ok_or(TypeTransformError::InvalidContract)?,
                        arguments: vec![],
                    };
                    if !operations.contains(&operation) {
                        operations.push(operation);
                    }
                    if operations.len() > 4096 {
                        return Err(TypeTransformError::LimitExceeded);
                    }
                }
            }
        }
    }
    Ok(operations)
}

pub fn is_generic_member(
    requirement: &NativeCallableRequirement,
    catalog: &ProofCatalog<'_>,
) -> bool {
    requirement.arguments.is_empty()
        && catalog
            .trait_contract(&requirement.interface.declaration)
            .is_some_and(|contract| {
                contract.methods.iter().any(|method| {
                    !method.signature.generic_params.is_empty()
                        && Some(requirement.member.clone())
                            == (requirement.interface.declaration)
                                .child(DefinitionKind::Method, &method.signature.name, 0)
                                .ok()
                })
            })
}

/// Instantiate a member declaration with a raw constrained receiver, rather
/// than the boxed interface receiver used by ordinary interface dispatch.
pub fn requirement_signature(
    requirement: &NativeCallableRequirement,
    contract: &TraitDef,
    cancel: &CancellationToken,
) -> Result<Signature, TypeTransformError> {
    let slot = contract
        .methods
        .iter()
        .position(|method| {
            (requirement.member).parent() == Some(&requirement.interface.declaration)
                && last_segment(&requirement.member).is_some_and(|segment| {
                    segment.name == method.signature.name
                        && segment.kind == DefinitionKind::Method
                        && segment.occurrence == 0
                })
        })
        .ok_or(TypeTransformError::InvalidContract)?;
    let call = InterfaceCallContract {
        constructions: vec![],
        normalizations: vec![],
        receiver: Some(requirement.receiver.clone()),
        operations: vec![],
        interface: requirement.interface.clone(),
        method_slot: slot as u32,
        arguments: requirement.arguments.clone(),
    };
    let signature = call.signature(contract, cancel)?;
    Ok(Signature {
        params: signature.params,
        result: signature.result,
    })
}

pub fn requirement_signature_in_scope(
    requirement: &NativeCallableRequirement,
    catalog: &ProofCatalog<'_>,
    parameters: &[GenericParam],
    assumptions: &[GenericBound],
    cancel: &CancellationToken,
) -> Result<Option<Signature>, TypeTransformError> {
    let Some(contract) = catalog.trait_contract(&requirement.interface.declaration) else {
        return Ok(None);
    };
    let signature = requirement_signature(requirement, contract, cancel)?;
    if !types_in_scope(
        signature
            .params
            .iter()
            .chain([&signature.result])
            .chain(&requirement.arguments),
        parameters,
        cancel,
    ) || !catalog.holds(
        &requirement.interface,
        &requirement.receiver,
        assumptions,
        cancel,
    )? {
        return Ok(None);
    }
    let method = contract
        .methods
        .iter()
        .find(|method| {
            last_segment(&requirement.member)
                .is_some_and(|member| member.name == method.signature.name)
        })
        .ok_or(TypeTransformError::InvalidContract)?;
    let mut substitution = TypeSubstitution::default();
    substitution.bind_receiver(&requirement.interface.declaration, &requirement.receiver);
    for (parameter, argument) in contract
        .generic_params
        .iter()
        .zip(&requirement.interface.arguments)
        .chain(
            method
                .signature
                .generic_params
                .iter()
                .zip(&requirement.arguments),
        )
    {
        substitution.bind(&parameter.owner, parameter.position, argument);
    }
    for bound in substitution.apply_bounds(&method.signature.bounds, cancel)? {
        if !catalog.constraints_hold(&bound.ty, &bound.constraints, assumptions, cancel)? {
            return Ok(None);
        }
    }
    Ok(Some(signature))
}

mod references;
