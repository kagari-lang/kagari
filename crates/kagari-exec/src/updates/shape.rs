//! Bound the concrete inputs to MIR planning before copying or hashing.
use crate::native_import::callables::NativeCallableApplication;
use crate::{
    call_contracts::{
        construction::evidence::{ConstructionSelection, ConstructionWitness},
        evidence::EvidenceRef,
        interface::InterfaceCallContract,
    },
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, key_limits::KeyResource},
    native_import::NativeImport,
    updates::{CallRequirement, UpdateError, admission::nested},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    ty::{GenericBound, NominalTy, Ty, TyKind},
};

pub(in crate::updates) trait LeafShape {
    fn check_leaf(&self, cancel: &CancellationToken) -> Result<(), UpdateError>;
}

impl LeafShape for Ty {
    fn check_leaf(&self, cancel: &CancellationToken) -> Result<(), UpdateError> {
        self.wire_node_count(Some(cancel))?;
        type_nodes(self, 1, &mut 8192, cancel)
    }
}

fn type_nodes(
    ty: &Ty,
    depth: usize,
    left: &mut usize,
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    if depth > 64 {
        return Err(UpdateError::LimitExceeded);
    }
    cancel.check()?;
    *left = left.checked_sub(1).ok_or(UpdateError::LimitExceeded)?;
    match ty.kind() {
        TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => {
            return Err(UpdateError::InvalidEvidence);
        }
        TyKind::Host(_) | TyKind::SelfType(_) | TyKind::Parameter(_) | TyKind::Builtin(_) => {}
        TyKind::Range(target, _) | TyKind::Array(target) => {
            type_nodes(target, depth + 1, left, cancel)?
        }

        TyKind::Tuple(elements) => {
            for ty in elements {
                type_nodes(ty, depth + 1, left, cancel)?;
            }
        }
        TyKind::Function { params, result } => {
            for ty in params {
                type_nodes(ty, depth + 1, left, cancel)?;
            }
            type_nodes(result, depth + 1, left, cancel)?;
        }
        TyKind::Struct(nominal)
        | TyKind::ValueStruct(nominal)
        | TyKind::NativeObject(nominal)
        | TyKind::Enum(nominal)
        | TyKind::Trait(nominal) => nominal_nodes(nominal, depth + 1, left, cancel)?,
        TyKind::Projection {
            receiver,
            interface,
            arguments,
            ..
        } => {
            type_nodes(receiver, depth + 1, left, cancel)?;
            nominal_nodes(interface, depth + 1, left, cancel)?;
            for ty in arguments {
                type_nodes(ty, depth + 1, left, cancel)?;
            }
        }
    }
    Ok(())
}

fn nominal_nodes(
    nominal: &NominalTy,
    depth: usize,
    left: &mut usize,
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    nested(nominal.arguments.len())?;
    nested(nominal.associated_types.len())?;
    for ty in nominal
        .arguments
        .iter()
        .chain(nominal.associated_types.values())
    {
        type_nodes(ty, depth, left, cancel)?;
    }
    Ok(())
}

fn nominal(nominal: &NominalTy, cancel: &CancellationToken) -> Result<(), UpdateError> {
    nominal_nodes(nominal, 2, &mut 8191, cancel)
}

fn types(types: &[Ty], cancel: &CancellationToken) -> Result<(), UpdateError> {
    nested(types.len())?;
    for ty in types {
        ty.check_leaf(cancel)?;
    }
    Ok(())
}

impl LeafShape for Signature {
    fn check_leaf(&self, cancel: &CancellationToken) -> Result<(), UpdateError> {
        types(&self.params, cancel)?;
        self.result.check_leaf(cancel)
    }
}

impl LeafShape for ConcreteFunctionIdentity {
    fn check_leaf(&self, cancel: &CancellationToken) -> Result<(), UpdateError> {
        self.visit_key_resources(|resource| validate_key_resource(resource, cancel))
    }
}

impl LeafShape for InterfaceTableApplication {
    fn check_leaf(&self, cancel: &CancellationToken) -> Result<(), UpdateError> {
        self.visit_key_resources(|resource| validate_key_resource(resource, cancel))
    }
}

fn validate_key_resource(
    resource: KeyResource<'_>,
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    match resource {
        KeyResource::Record => Ok(cancel.check()?),
        KeyResource::Type(ty) => {
            ty.wire_node_count(Some(cancel))?;
            if !ty.is_concrete() {
                return Err(UpdateError::InvalidEvidence);
            }
            Ok(())
        }
    }
}

fn bounds(bounds: &[GenericBound], cancel: &CancellationToken) -> Result<(), UpdateError> {
    nested(bounds.len())?;
    for bound in bounds {
        bound.ty.check_leaf(cancel)?;
        nested(bound.constraints.len())?;
        for ty in &bound.constraints {
            nominal(ty, cancel)?;
        }
    }
    Ok(())
}

impl LeafShape for InterfaceCallContract {
    fn check_leaf(&self, cancel: &CancellationToken) -> Result<(), UpdateError> {
        nominal(&self.interface, cancel)
    }
}

impl LeafShape for NativeImport {
    fn check_leaf(&self, cancel: &CancellationToken) -> Result<(), UpdateError> {
        self.instance.check_leaf(cancel)?;
        self.signature.check_leaf(cancel)?;
        if let Some(adapter) = &self.result_adapter {
            adapter.receiver.check_leaf(cancel)?;
            adapter.implementation.check_leaf(cancel)?;
        }
        bounds(&self.requirements, cancel)?;
        witnesses(&self.callables, &[], cancel)
    }
}

impl LeafShape for NativeCallableApplication {
    fn check_leaf(&self, cancel: &CancellationToken) -> Result<(), UpdateError> {
        evidence(EvidenceRef::Operation(self), cancel)
    }
}

impl LeafShape for ConstructionWitness {
    fn check_leaf(&self, cancel: &CancellationToken) -> Result<(), UpdateError> {
        evidence(EvidenceRef::Construction(self), cancel)
    }
}

fn requirement(
    value: &NativeCallableRequirement,
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    value.receiver.check_leaf(cancel)?;
    nominal(&value.interface, cancel)?;
    types(&value.arguments, cancel)
}

fn witnesses(
    operations: &[NativeCallableApplication],
    constructions: &[ConstructionWitness],
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    nested(operations.len())?;
    nested(constructions.len())?;
    for operation in operations {
        operation.check_leaf(cancel)?;
    }
    for construction in constructions {
        construction.check_leaf(cancel)?;
    }
    Ok(())
}

fn evidence(root: EvidenceRef<'_>, cancel: &CancellationToken) -> Result<(), UpdateError> {
    root.check_shape(cancel)?;
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        match node {
            EvidenceRef::Operation(call) => {
                requirement(&call.requirement, cancel)?;
                call.instance.check_leaf(cancel)?;
                call.signature.check_leaf(cancel)?;
            }
            EvidenceRef::Construction(witness) => {
                witness.requirement.receiver.check_leaf(cancel)?;
                nominal(&witness.requirement.interface, cancel)?;
                if let ConstructionSelection::Declared { implementation, .. } = &witness.selection {
                    implementation.check_leaf(cancel)?;
                }
            }
        }
        let (operations, constructions) = node.children();
        cancel.check()?;
        pending.extend(operations.iter().map(EvidenceRef::Operation));
        pending.extend(constructions.iter().map(EvidenceRef::Construction));
    }
    Ok(())
}

impl LeafShape for CallRequirement {
    fn check_leaf(&self, cancel: &CancellationToken) -> Result<(), UpdateError> {
        match self {
            Self::Direct(id) | Self::RetainedBody(id) => id.check_leaf(cancel),
            Self::Interface(call) => call.check_leaf(cancel),
            Self::Native(witness) => witness.import.check_leaf(cancel),
            Self::Operation(operation) => operation.check_leaf(cancel),
            Self::Construction(witness) => witness.check_leaf(cancel),
            Self::Layout(ty) => ty.check_leaf(cancel),
            Self::Unknown(_) => Ok(cancel.check()?),
        }
    }
}
