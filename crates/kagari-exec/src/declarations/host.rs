//! External object access policy attached to shared declarations, never signatures.
use crate::{
    declarations::{FieldDef, FnDecl, callable::CallableImplementation},
    decode_limits,
};
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use serde::{Deserialize, Serialize};
use std::iter;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PathAccess {
    None,
    ReadOnly,
    ReadWrite,
}

/// External identity eligibility, reflection and manual path capabilities. Rust
/// data stays outside the heap; this policy grants no generated Rust reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostTypePolicy {
    pub ownership: HostTypeOwnership,
    pub reflection: HostReflectionPolicy,
    pub path_access: PathAccess,
}

/// A shared field declaration already owns name/type/visibility/write access.
/// This policy only supplies external readable/path capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostFieldPolicy {
    pub readable: bool,
    pub path_access: PathAccess,
}

impl HostFieldPolicy {
    pub(crate) fn valid_for(self, field: &FieldDef) -> bool {
        (self.path_access == PathAccess::None || self.readable)
            && (self.path_access != PathAccess::ReadWrite || field.mutable)
    }
}

/// Manual external-ID adapters use these passing styles at the common native
/// boundary. Parameter names/types and the result belong solely to FnDecl.
///
/// For `heal(player: Player, amount: i32) -> i32`, `[UniqueBorrow, Owned]`
/// reserves the Player identity before the callback. It does not create &mut Player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCallPolicy {
    #[serde(deserialize_with = "decode_limits::nested")]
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
            TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),

            TyKind::Struct(nominal)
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
