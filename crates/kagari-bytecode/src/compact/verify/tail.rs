//! Derive optional frame-reuse facts from the already verified ordinary code.

use super::{Budget, SelfTailCall, VerifyError, flow::Flow};
use crate::compact::{
    program::CompactFunction,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_base::identity::DefinitionKind;

pub(super) fn collect(
    function: &CompactFunction,
    function_index: usize,
    decoded: &[DecodedInstruction],
    flow: &Flow,
    budget: &mut Budget<'_>,
) -> Result<Box<[SelfTailCall]>, VerifyError> {
    let id = &function.identity;
    // A scalar-only ordinary frame has no managed slots or outgoing roots, and
    // does not carry closure, static-initializer or method entry state.
    if function.is_async
        || id.generated.is_some()
        || id.declaration.depth() != 1
        || id.declaration.kind() != Some(DefinitionKind::Function)
        || !function.refs.is_empty()
        || function.max_out_refs != 0
    {
        return Ok(Box::new([]));
    }
    let mut sites = Vec::new();
    for (_, range) in flow.reachable() {
        budget.check()?;
        // Every explicit branch target (including switch and loop targets) is
        // a block leader, so it cannot enter a return paired inside this range.
        for pair in decoded[range].windows(2) {
            budget.work(1)?;
            let [call, ret] = pair else { unreachable!() };
            let (
                Opcode::CallDirect,
                Operands::CallDirect {
                    ref_base: 0,
                    result,
                    target,
                    ..
                },
            ) = (call.opcode, call.operands)
            else {
                continue;
            };
            if target as usize != function_index || !returns_result(result, ret) {
                continue;
            }
            // Call/return admission already proved the exact local and outgoing
            // types, definite initialization, and each mandatory source origin.
            sites.push(SelfTailCall {
                call_pc: call.start_pc,
                return_pc: ret.start_pc,
            });
        }
    }
    Ok(sites.into_boxed_slice())
}

fn returns_result(result: ResultSlot, ret: &DecodedInstruction) -> bool {
    match (result, ret.opcode, ret.operands) {
        (ResultSlot::Scalar(dst), Opcode::ReturnScalar, Operands::A { a }) => dst == a,
        (ResultSlot::Unit, Opcode::ReturnUnit, Operands::None) => true,
        _ => false,
    }
}
