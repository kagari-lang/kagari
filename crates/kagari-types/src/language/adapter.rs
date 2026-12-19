//! Closed implicit protocol signature checks; executable adapter selection is external.
use crate::{
    callable::Signature,
    conversion::lossless_from,
    language::{
        Protocol, binding, comparison,
        operation::{NativeCallableRequirement, operator_output},
        requirements::HASH_METHOD,
    },
    scalar::BuiltinType,
    ty::{Ty, TyKind},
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
    if let Some((selector, operand)) = kind.operator_method() {
        if required.member
            != required
                .interface
                .declaration
                .child(DefinitionKind::Method, selector, 0)
                .ok()?
            || !required.arguments.is_empty()
            || required.interface.arguments.len() != usize::from(operand.is_some())
        {
            return None;
        }
        // A scalar operator's signature does not establish eligibility. The
        // caller must still prove that this combination of operands is legal.
        let result = match kind {
            Protocol::Fn | Protocol::Index => {
                operator_output(&required.interface, &required.receiver)?
            }
            _ if matches!(required.receiver.kind(), TyKind::Builtin(_))
                && required.interface.arguments.iter().all(|rhs| {
                    if matches!(kind, Protocol::Shl | Protocol::Shr) {
                        matches!(rhs.kind(), TyKind::Builtin(_))
                    } else {
                        rhs == &required.receiver
                    }
                }) =>
            {
                required.receiver.clone()
            }
            _ => return None,
        };
        let output = member_id("Output")?;
        let bindings = &required.interface.associated_types;
        if (kind == Protocol::Fn && bindings.is_empty())
            || bindings
                .iter()
                .any(|(member, ty)| *member != output || ty != &result)
        {
            return None;
        }
        let mut params = vec![required.receiver.clone()];
        params.extend_from_slice(&required.interface.arguments);
        return Some((kind, Signature { params, result }));
    }
    let (member, result, count) = match kind {
        Protocol::Iterator if matches!((required.receiver).kind(), TyKind::Trait(_)) => (
            "next",
            binding::option(
                required
                    .interface
                    .associated_types
                    .get(&member_id("Item")?)?
                    .clone(),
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
        || if kind == Protocol::Iterator {
            required.interface.associated_types.len() != 1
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
