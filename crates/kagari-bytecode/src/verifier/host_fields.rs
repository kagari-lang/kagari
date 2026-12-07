//! Resolve field operands once per verification, without retaining a second schema.
use crate::{
    instruction::{HostFieldId, Slot},
    module::{BytecodeFunction, BytecodeModule},
    suspension::FlowBudget,
    verifier::{BytecodeVerificationError as Error, expect_register_ty, flow::MAX_FLOW_WORK},
};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    declarations::{FieldDef, host::HostFieldRef},
    decode_limits::MAX_TABLE_RECORDS,
};
use kagari_types::ty::TyKind;
use std::collections::HashMap;

pub(crate) type ResolvedHostFields<'a> = [(&'a HostFieldRef, &'a FieldDef)];

pub(super) fn resolve<'a>(
    module: &'a BytecodeModule,
    budget: &mut FlowBudget,
) -> Result<Vec<(&'a HostFieldRef, &'a FieldDef)>, Error> {
    if module.host_fields.len() > MAX_TABLE_RECORDS {
        return Err(Error::InvalidHostFieldLayout);
    }
    if module.host_fields.is_empty() {
        return Ok(Vec::new());
    }
    let mut owners = HashMap::with_capacity(module.external_types.len());
    for owner in &module.external_types {
        budget.cancel.check().map_err(|_| Error::Cancelled)?;
        owners.insert(&owner.declaration, owner);
    }
    module
        .host_fields
        .iter()
        .map(|reference| {
            budget.cancel.check().map_err(|_| Error::Cancelled)?;
            let owner = owners
                .get(reference.owner())
                .ok_or(Error::InvalidHostFieldLayout)?;
            // Resolve searches the checked declaration's member list. Bound repeated
            // scans even when many distinct operands name the same owner.
            budget.work = budget
                .work
                .saturating_add(1 + owner.definition.fields.len());
            if budget.work > MAX_FLOW_WORK {
                return Err(Error::InvalidHostFieldLayout);
            }
            let field = reference
                .resolve(owner)
                .map_err(|_| Error::InvalidHostFieldLayout)?;
            Ok((reference, field))
        })
        .collect()
}

pub(super) fn verify(
    fields: &ResolvedHostFields<'_>,
    accessor: &ModuleIdentity,
    function: &BytecodeFunction,
    field: HostFieldId,
    receiver: Slot,
    value: Slot,
    write: bool,
) -> Result<(), Error> {
    let (reference, definition) = fields.get(field.index()).ok_or(Error::InvalidHostFieldId {
        function: function.id,
        field,
    })?;
    let invalid = |reason| Error::InvalidOperation {
        function: function.id,
        reason,
    };
    if !definition
        .visibility
        .allows(reference.owner().module(), accessor)
    {
        return Err(invalid("Host field is not visible"));
    }
    if write && !definition.mutable {
        return Err(invalid("Host field is not writable"));
    }
    if !write && !definition.host_policy.is_some_and(|policy| policy.readable) {
        return Err(invalid("Host field is not readable"));
    }
    expect_register_ty(
        function,
        receiver,
        ValueType::HostHandle,
        "Host field receiver",
    )?;
    expect_register_ty(
        function,
        value,
        semantic_representation(&definition.ty),
        "Host field value",
    )?;
    let slots = &function.metadata.semantic.slots;
    if !matches!(slots.get(&receiver.index()).map(|ty| ty.kind()), Some(TyKind::Host(owner)) if owner == reference.owner())
    {
        return Err(invalid("Host field receiver semantic type mismatch"));
    }
    if slots.get(&value.index()) != Some(&definition.ty) {
        return Err(invalid("Host field value semantic type mismatch"));
    }
    Ok(())
}
