//! Closed implicit protocol signature checks; executable adapter selection is external.
use crate::{
    callable::Signature,
    conversion::lossless_from,
    language::{
        Protocol, binding, comparison, operation::NativeCallableRequirement,
        requirements::HASH_METHOD,
    },
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use kagari_base::identity::DefinitionKind;

pub fn adapter_contract(required: &NativeCallableRequirement) -> Option<(Protocol, Signature)> {
    let member_id = |name| {
        required
            .interface
            .declaration
            .child(DefinitionKind::AssociatedType, name, 0)
            .ok()
    };
    let enum_type = |id, arguments| {
        Ty::enumeration(NominalTy {
            declaration: id,
            arguments,
            associated_types: Default::default(),
        })
    };
    let kind = Protocol::from_definition(&required.interface.declaration)?;
    if kind == Protocol::From {
        let [input] = required.interface.arguments.as_slice() else {
            return None;
        };
        let eligible = input == &required.receiver
            || matches!(((input).kind(), (required.receiver).kind()), (TyKind::Builtin(source), TyKind::Builtin(target))
                if lossless_from(*source, *target));
        return (eligible
            && Some(&required.member)
                == required
                    .interface
                    .declaration
                    .child(DefinitionKind::Method, "from", 0)
                    .ok()
                    .as_ref()
            && required.arguments.is_empty()
            && required.interface.associated_types.is_empty())
        .then(|| {
            (
                kind,
                Signature {
                    params: vec![input.clone()],
                    result: required.receiver.clone(),
                },
            )
        });
    }
    if kind == Protocol::Fn {
        let TyKind::Function { params, result } = required.receiver.kind() else {
            return None;
        };
        let packed = if params.is_empty() {
            Ty::builtin(BuiltinType::Unit)
        } else {
            Ty::tuple(params.clone())
        };
        return (Some(&required.member)
            == required
                .interface
                .declaration
                .child(DefinitionKind::Method, "call", 0)
                .ok()
                .as_ref()
            && required.arguments.is_empty()
            && required.interface.arguments == [packed.clone()]
            && required.interface.associated_types.len() == 1
            && required
                .interface
                .associated_types
                .get(&member_id("Output")?)
                == Some(result.as_ref()))
        .then(|| {
            (
                kind,
                Signature {
                    params: vec![required.receiver.clone(), packed],
                    result: result.as_ref().clone(),
                },
            )
        });
    }
    if let Some(member) = match kind {
        Protocol::Neg => Some("neg"),
        Protocol::Add => Some("add"),
        Protocol::Sub => Some("sub"),
        Protocol::Mul => Some("mul"),
        Protocol::Div => Some("div"),
        Protocol::Rem => Some("rem"),
        _ => None,
    } {
        // This describes the primitive callable shape, not primitive eligibility.
        // Selection and source-free verification must also prove the application.
        let operands = if kind == Protocol::Neg { 0 } else { 1 };
        let output = member_id("Output")?;
        return (matches!((required.receiver).kind(), TyKind::Builtin(_))
            && Some(&required.member)
                == required
                    .interface
                    .declaration
                    .child(DefinitionKind::Method, member, 0)
                    .ok()
                    .as_ref()
            && required.arguments.is_empty()
            && required.interface.arguments.len() == operands
            && required
                .interface
                .arguments
                .iter()
                .all(|operand| operand == &required.receiver)
            && required
                .interface
                .associated_types
                .iter()
                .all(|(member, ty)| *member == output && ty == &required.receiver))
        .then(|| {
            (
                kind,
                Signature {
                    params: vec![required.receiver.clone(); operands + 1],
                    result: required.receiver.clone(),
                },
            )
        });
    }
    let (member, result, count) = match kind {
        Protocol::Iterable => (
            "iter",
            required
                .interface
                .associated_types
                .get(&member_id("Iter")?)
                .cloned()
                .unwrap_or_else(|| required.receiver.clone()),
            1,
        ),
        Protocol::Iterator if matches!((required.receiver).kind(), TyKind::Trait(_)) => (
            "next",
            enum_type(
                binding::option_declaration(),
                vec![
                    required
                        .interface
                        .associated_types
                        .get(&member_id("Item")?)?
                        .clone(),
                ],
            ),
            1,
        ),
        Protocol::PartialEq | Protocol::PartialOrd | Protocol::Ord => {
            let (name, result) = comparison::operation(kind)?;
            (name, result, 2)
        }
        Protocol::Hash => (HASH_METHOD, Ty::builtin(BuiltinType::I64), 1),
        Protocol::Debug => ("debug", Ty::builtin(BuiltinType::String), 1),
        Protocol::Display => ("display", Ty::builtin(BuiltinType::String), 1),

        _ => return None,
    };
    if required.member.parent() != Some(&required.interface.declaration)
        || required.member.kind() != Some(DefinitionKind::Method)
        || required.member.name() != Some(member)
        || required.member.occurrence() != Some(0)
        || !required.arguments.is_empty()
        || !required.interface.arguments.is_empty()
        || if kind.iteration() {
            required
                .interface
                .associated_types
                .iter()
                .any(|(member, ty)| {
                    Some(member) != member_id("Item").as_ref()
                        && (Some(member) != member_id("Iter").as_ref()
                            || (!matches!((required.receiver).kind(), TyKind::Trait(_))
                                && *ty != required.receiver))
                })
        } else {
            !required.interface.associated_types.is_empty()
        }
    {
        return None;
    }
    Some((
        kind,
        Signature {
            params: vec![required.receiver.clone(); count],
            result,
        },
    ))
}
