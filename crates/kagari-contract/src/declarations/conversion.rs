//! Executable bodies of validated library forwarding implementations.

use crate::declarations::script::ScriptExpr;
use kagari_common::identity::DefinitionKind;
use kagari_types::ty::GenericBound;

/// Required expression of a validated library blanket. The destination bound,
/// not executable metadata, selects the forward operation.
pub fn forwarding_expression(bound: &GenericBound, fallible: bool) -> Option<ScriptExpr> {
    let [forward] = bound.constraints.as_slice() else {
        return None;
    };
    let target = if fallible { "try_from" } else { "from" };
    Some(ScriptExpr::Call {
        callee: Box::new(ScriptExpr::TraitMethod {
            receiver: bound.ty.clone(),
            interface: forward.clone(),
            member: forward
                .declaration
                .child(DefinitionKind::Method, target, 0)
                .ok()?,
        }),
        arguments: vec![ScriptExpr::Name("self".into())],
        type_arguments: vec![],
    })
}
