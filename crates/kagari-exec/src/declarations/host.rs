//! External object field identity and access policy attached to shared declarations.
use crate::{
    declarations::{
        FieldDef, FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
    },
    decode_limits,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, iter};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostPassingStyle {
    Owned,
    SharedBorrow,
    UniqueBorrow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HostFunctionEffects {
    pub may_allocate: bool,
    pub may_trap: bool,
    /// Reads only host-provided immutable configuration, with value-only inputs
    /// and results. This does not authorize general service access or mutation.
    pub may_read_immutable_configuration: bool,
    pub may_call_host_services: bool,
    pub may_mutate_host_state: bool,
    pub may_suspend: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostTypeOwnership {
    Opaque,
    Owned,
    HostRoot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostReflectionPolicy {
    Hidden,
    TypeNameOnly,
    Metadata,
}

/// External identity eligibility and reflection. Rust data stays outside the
/// heap; this policy grants no generated Rust reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostTypePolicy {
    pub ownership: HostTypeOwnership,
    pub reflection: HostReflectionPolicy,
}

/// Read policy for a declared Host field. The field declaration owns its name,
/// value type, visibility, and mutability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostFieldPolicy {
    /// A field must be readable to register a binding, which always has a getter.
    pub readable: bool,
}

/// Address-free identity of one declared Host field, such as `Player.hp`.
/// Its immediate parent is the owning Host type. Identity alone proves neither
/// declaration membership nor access.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostFieldRef(DefinitionId);

impl HostFieldRef {
    /// Accept a nonduplicate field ID under a nonduplicate, top-level Host type ID.
    /// Returns `InvalidContract` for any other identity shape.
    pub fn new(field: DefinitionId) -> Result<Self, DefinitionReferenceError> {
        let owner_valid = field.parent().is_some_and(|owner| {
            owner.depth() == 1
                && owner.kind() == Some(DefinitionKind::HostType)
                && owner.occurrence() == Some(0)
                && owner.name().is_some_and(|name| !name.is_empty())
        });
        if !owner_valid
            || field.kind() != Some(DefinitionKind::Field)
            || field.occurrence() != Some(0)
            || field.name().is_none_or(str::is_empty)
        {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        Ok(Self(field))
    }

    /// Borrow the exact field ID, including its owning type and module.
    pub fn field(&self) -> &DefinitionId {
        &self.0
    }

    /// Borrow the exact Host type ID that owns this field.
    pub fn owner(&self) -> &DefinitionId {
        self.0.parent().expect("Host field ID has an owner")
    }

    /// Borrow this field from its checked executable Host schema, even if the
    /// field is not readable or registered. Returns `InvalidContract` for a
    /// different owner, a type ineligible for a Host handle, or a missing Host field.
    ///
    /// Binding a field requires [`HostFieldPolicy::readable`] and a getter
    /// returning [`FieldDef::ty`], with a setter exactly when [`FieldDef::mutable`].
    /// Resolution does not check visibility, bindings, or live handle access.
    pub fn resolve<'a>(
        &self,
        owner: &'a TypeDeclaration,
    ) -> Result<&'a FieldDef, DefinitionReferenceError> {
        if &owner.declaration != self.owner() {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        self.resolve_definition(&owner.definition)
    }

    fn resolve_definition<'a>(
        &self,
        owner: &'a TypeDef,
    ) -> Result<&'a FieldDef, DefinitionReferenceError> {
        if !matches!(
            owner.kind,
            TypeDefKind::Host(policy) if policy.ownership == HostTypeOwnership::HostRoot
        ) {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        let name = self.0.name();
        owner
            .fields
            .iter()
            .find(|field| name == Some(field.name.as_str()))
            .filter(|field| field.host_policy.is_some())
            .ok_or(DefinitionReferenceError::InvalidContract)
    }
}

impl DefinitionReferences for HostFieldRef {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        // The identity table includes the field's ancestors automatically.
        visit(self.field())
    }
}

/// Check local, unique binding slots for readable fields in checked schemas indexed by exact owner.
pub(crate) fn validate_fields<'a>(
    module: &ModuleIdentity,
    fields: &[HostFieldRef],
    owner: impl Fn(&DefinitionId) -> Option<&'a TypeDef>,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    check_cancel(cancel)?;
    let invalid = DefinitionReferenceError::InvalidContract;
    if fields.len() > decode_limits::MAX_NESTED_RECORDS {
        return Err(invalid);
    }
    let mut seen = HashSet::new();
    for field in fields {
        check_cancel(cancel)?;
        if field.owner().module() != module || !seen.insert(field) {
            return Err(invalid);
        }
        let definition = field.resolve_definition(owner(field.owner()).ok_or(invalid)?)?;
        if !definition.host_policy.is_some_and(|policy| policy.readable) {
            return Err(invalid);
        }
    }
    Ok(())
}

/// Manual external-ID adapters use these passing styles at the common native
/// boundary. Parameter names/types and the result belong solely to FnDecl.
///
/// For `heal(player: Player, amount: i32) -> i32`, `[UniqueBorrow, Owned]`
/// reserves the Player identity before the callback. It does not create &mut Player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCallPolicy {
    #[serde(
        deserialize_with = "decode_limits::nested",
        serialize_with = "decode_limits::write_nested"
    )]
    pub passing: Vec<HostPassingStyle>,
    pub effects: HostFunctionEffects,
}

impl HostCallPolicy {
    pub(crate) fn valid_for(&self, function: &FnDecl) -> bool {
        self.passing.len() == function.signature.params.len()
            && self.passing.len() <= decode_limits::MAX_NESTED_RECORDS
            && matches!(function.implementation, CallableImplementation::Native(_))
            && function.signature.generic_params.is_empty()
            && function.method_policy.receiver_access.is_none()
            && self
                .passing
                .iter()
                .zip(&function.signature.params)
                .all(|(passing, param)| {
                    *passing == HostPassingStyle::Owned
                        || matches!((param.ty).kind(), TyKind::Host(_))
                        || (*passing == HostPassingStyle::SharedBorrow
                            && param.ty == Ty::builtin(BuiltinType::String))
                })
            && (!self.effects.may_read_immutable_configuration
                || (self
                    .passing
                    .iter()
                    .all(|passing| *passing == HostPassingStyle::Owned)
                    && function
                        .signature
                        .params
                        .iter()
                        .map(|param| &param.ty)
                        .chain(iter::once(&function.signature.return_type))
                        .all(immutable_value)))
    }
}

const VALUE_CALL_EFFECTS: HostFunctionEffects = HostFunctionEffects {
    may_allocate: true,
    may_trap: true,
    may_call_host_services: true,
    may_mutate_host_state: true,
    may_read_immutable_configuration: false,
    may_suspend: false,
};

/// A shared method can still change captured services. Only the receiver's
/// passing style authorizes a shared or exclusive loan of its payload.
pub fn host_value_policy(passing: Vec<HostPassingStyle>) -> HostCallPolicy {
    HostCallPolicy {
        passing,
        effects: VALUE_CALL_EFFECTS,
    }
}

/// Check the closed signature and loan contract of a synchronous Host method.
/// The linked catalog proves public membership and the receiver's Host schema.
/// For a direct Native leaf, the catalog checks the opaque declaration and
/// Runtime installation independently requires a registered snapshot.
/// Named record fields have their own storage and conversion checks.
pub fn host_value_method(
    native: &NativeDeclaration,
    snapshot: impl Fn(&DefinitionId) -> bool,
) -> bool {
    let id = &native.declaration;
    let function = &native.function;
    let signature = &function.signature;
    let Some(policy) = &function.host_policy else {
        return false;
    };
    let Some(receiver) = signature.params.first() else {
        return false;
    };
    let TyKind::Host(host) = receiver.ty.kind() else {
        return false;
    };
    let owner = &host.declaration;
    host.arguments.is_empty()
        && host.associated_types.is_empty()
        && id.depth() == 2
        && id.kind() == Some(DefinitionKind::Method)
        && id.occurrence() == Some(0)
        && id.name() == Some(signature.name.as_str())
        && !signature.name.is_empty()
        && id.parent().is_some_and(|parent| {
            parent.kind() == Some(DefinitionKind::Impl) && parent.name() == Some("")
        })
        && matches!(&function.implementation, CallableImplementation::Native(binding) if binding == id)
        && owner.module() == id.module()
        && owner.depth() == 1
        && owner.kind() == Some(DefinitionKind::HostType)
        && owner.occurrence() == Some(0)
        && owner.name().is_some_and(|name| !name.is_empty())
        && receiver.name == "self"
        && !receiver.mutable
        && signature.params.len() <= 17
        && signature.bounds.is_empty()
        && native.callable_requirements.is_empty()
        && native.concrete_result.is_none()
        && policy.effects == VALUE_CALL_EFFECTS
        && matches!(
            policy.passing.first(),
            Some(HostPassingStyle::SharedBorrow | HostPassingStyle::UniqueBorrow)
        )
        && policy.valid_for(function)
        && signature.params[1..].iter().all(|param| {
            !param.mutable && param.name != "self" && value_carrier(&param.ty, &snapshot)
        })
        && value_carrier(&signature.return_type, &snapshot)
}

/// Validate a synchronous free function with either direct loans or retained
/// callbacks. The installation authorizes snapshots for the loan adapter and
/// exact Native storage for the context adapter.
pub fn host_value_function(
    native: &NativeDeclaration,
    storage: impl Fn(&DefinitionId) -> bool,
) -> bool {
    let id = &native.declaration;
    let function = &native.function;
    let signature = &function.signature;
    let Some(policy) = &function.host_policy else {
        return false;
    };
    let retained = signature
        .params
        .iter()
        .any(|param| matches!(param.ty.kind(), TyKind::Function { .. }));
    let mut has_host = false;
    id.depth() == 1
        && id.kind() == Some(DefinitionKind::Function)
        && id.occurrence() == Some(0)
        && id.name() == Some(signature.name.as_str())
        && !signature.name.is_empty()
        && matches!(&function.implementation, CallableImplementation::Native(binding) if binding == id)
        && signature.params.len() <= 16
        && signature.bounds.is_empty()
        && native.callable_requirements.is_empty()
        && native.concrete_result.is_none()
        && policy.effects == VALUE_CALL_EFFECTS
        && policy.valid_for(function)
        && signature
            .params
            .iter()
            .zip(&policy.passing)
            .all(|(param, passing)| {
                if param.mutable || param.name == "self" {
                    return false;
                }
                if retained {
                    return *passing == HostPassingStyle::Owned
                        && context_parameter(&param.ty, &storage, &mut has_host);
                }
                let TyKind::Host(host) = param.ty.kind() else {
                    return value_carrier(&param.ty, &storage);
                };
                has_host = true;
                host_root(host)
                    && matches!(
                        passing,
                        HostPassingStyle::SharedBorrow | HostPassingStyle::UniqueBorrow
                    )
            })
        && has_host
        && value_carrier(&signature.return_type, &storage)
}

fn host_root(host: &NominalTy) -> bool {
    let owner = &host.declaration;
    host.arguments.is_empty()
        && host.associated_types.is_empty()
        && owner.depth() == 1
        && owner.kind() == Some(DefinitionKind::HostType)
        && owner.occurrence() == Some(0)
        && owner.name().is_some_and(|name| !name.is_empty())
}

// Only immediate callback inputs and results can carry a durable Host root.
// The registering context receives neither a Host argument nor a payload loan.
fn context_parameter(
    ty: &Ty,
    storage: &impl Fn(&DefinitionId) -> bool,
    has_host: &mut bool,
) -> bool {
    match ty.kind() {
        TyKind::Function { params, result } => {
            params.len() <= 16
                && ty.within_wire_limits()
                && params.iter().chain(iter::once(result.as_ref())).all(|ty| {
                    if let TyKind::Host(host) = ty.kind() {
                        *has_host = true;
                        host_root(host)
                    } else {
                        value_carrier(ty, storage)
                    }
                })
        }
        TyKind::Builtin(_) | TyKind::NativeObject(_) => value_carrier(ty, storage),
        _ => false,
    }
}

// Collections cross the call as arrays. A nominal record has no parameters of
// its own; only the exact core Option and Result supply generic wrappers.
fn value_carrier(ty: &Ty, storage: &impl Fn(&DefinitionId) -> bool) -> bool {
    if !ty.within_wire_limits() {
        return false;
    }
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        match ty.kind() {
            TyKind::Builtin(kind) if *kind != BuiltinType::Never => {}
            TyKind::Tuple(fields) => pending.extend(fields),
            TyKind::Array(element) => pending.push(element),
            TyKind::Struct(nominal)
            | TyKind::ValueStruct(nominal)
            | TyKind::Enum(nominal)
            | TyKind::NativeObject(nominal) => {
                let id = &nominal.declaration;
                let kind = match ty.kind() {
                    TyKind::Struct(_) | TyKind::ValueStruct(_) => DefinitionKind::Struct,
                    TyKind::Enum(_) => DefinitionKind::Enum,
                    _ => DefinitionKind::NativeType,
                };
                let arity = if id == &binding::option_declaration() {
                    1
                } else if id == &binding::result_declaration() {
                    2
                } else {
                    0
                };
                if id.kind() != Some(kind)
                    || id.depth() != 1
                    || id.occurrence() != Some(0)
                    || id.name().is_none_or(str::is_empty)
                    || !nominal.associated_types.is_empty()
                    || nominal.arguments.len() != arity
                    || (kind == DefinitionKind::NativeType && !storage(id))
                {
                    return false;
                }
                pending.extend(&nominal.arguments);
            }
            _ => return false,
        }
    }
    true
}

/// Check an executable declaration, not a Kagari source signature.
pub(crate) fn function_policy_valid(function: &FnDecl) -> bool {
    match &function.host_policy {
        Some(policy) => policy.valid_for(function),
        None => !requires_host_policy(function),
    }
}

/// A Native entry exposing an external handle, even in a nested type or only
/// in its result, cannot use a policy-free binding.
pub fn requires_host_policy(function: &FnDecl) -> bool {
    if !matches!(function.implementation, CallableImplementation::Native(_)) {
        return false;
    }
    let mut pending = function
        .signature
        .params
        .iter()
        .map(|parameter| &parameter.ty)
        .chain(iter::once(&function.signature.return_type))
        .collect::<Vec<_>>();
    while let Some(ty) = pending.pop() {
        match ty.kind() {
            TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => {}
            TyKind::Host(_) => return true,
            TyKind::Projection {
                receiver,
                interface,
                arguments,
                ..
            } => {
                pending.push(receiver);
                pending.extend(&interface.arguments);
                pending.extend(interface.associated_types.values());
                pending.extend(arguments);
            }
            TyKind::Tuple(items) => pending.extend(items),
            TyKind::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            TyKind::Array(item) => pending.push(item),
            TyKind::Struct(nominal)
            | TyKind::ValueStruct(nominal)
            | TyKind::Enum(nominal)
            | TyKind::NativeObject(nominal)
            | TyKind::Trait(nominal) => {
                pending.extend(&nominal.arguments);
                pending.extend(nominal.associated_types.values());
            }
            TyKind::Builtin(_) | TyKind::Parameter(_) | TyKind::SelfType(_) => {}
        }
    }
    false
}

fn immutable_value(ty: &Ty) -> bool {
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        match ty.kind() {
            TyKind::Builtin(_) => {}
            TyKind::Tuple(items) => pending.extend(items),
            TyKind::Enum(nominal)
                if nominal.associated_types.is_empty()
                    && ((nominal.arguments.len() == 1
                        && binding::matches(
                            &nominal.declaration,
                            &binding::option_declaration(),
                        ))
                        || (nominal.arguments.len() == 2
                            && binding::matches(
                                &nominal.declaration,
                                &binding::result_declaration(),
                            ))) =>
            {
                pending.extend(&nominal.arguments);
            }
            _ => return false,
        }
    }
    true
}
