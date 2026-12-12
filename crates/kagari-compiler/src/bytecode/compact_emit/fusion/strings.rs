use kagari_exec::builtin_bridges::RuntimePrimitive;
use kagari_mir::{
    function::{BasicBlock, MirFunction, MirTy},
    instruction::{CallTarget, Constant, Instruction, MirValue, OperationResult},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

pub(in crate::bytecode::compact_emit) struct Concat<'a> {
    pub(in crate::bytecode::compact_emit) dst: MirValue,
    pub(in crate::bytecode::compact_emit) array: MirValue,
    pub(in crate::bytecode::compact_emit) fragments: &'a [MirValue],
}

pub(super) fn candidate(
    function: &MirFunction,
    block: &BasicBlock,
    start: usize,
    uses: &[u8],
) -> bool {
    let Some((concat, separator)) = block.instructions.get(start..start + 3).and_then(pattern)
    else {
        return false;
    };
    let same_origin = block
        .instruction_spans
        .get(start..start + 3)
        .is_some_and(|spans| spans[0] == spans[1] && spans[0] == spans[2]);
    let same_scope = block
        .instruction_scopes
        .get(start..start + 3)
        .is_some_and(|scopes| scopes[0] == scopes[1] && scopes[0] == scopes[2]);
    // No other use can observe the temporary array or the removed separator.
    // Formatter calls are outside this window and are never removed or moved.
    let string = Ty::builtin(BuiltinType::String);
    same_origin && same_scope
        && [concat.array, separator].into_iter().all(|value| uses[value.temp.index()] == 1)
        && matches!(function.temp_type(concat.array.temp), Some(MirTy::Value(ty)) if matches!(ty.kind(), TyKind::Array(element) if **element == string))
        && concat.fragments.len() <= usize::from(u16::MAX)
        && concat.fragments.iter().copied().chain([separator, concat.dst])
            .all(|value| matches!(function.temp_type(value.temp), Some(MirTy::Value(ty)) if ty == &string))
}

pub(super) fn pattern(instructions: &[Instruction]) -> Option<(Concat<'_>, MirValue)> {
    let [
        Instruction::MakeArray {
            dst: array,
            element,
            elements,
        },
        Instruction::LoadConst {
            dst: separator,
            constant: Constant::Str(text),
        },
        Instruction::Call {
            dst: OperationResult::Value(dst),
            callee: CallTarget::RuntimePrimitive(RuntimePrimitive::StringPartsJoin),
            args,
        },
    ] = instructions
    else {
        return None;
    };
    (text.is_empty()
        && *element == Ty::builtin(BuiltinType::String)
        && args.as_slice() == [*array, *separator])
    .then_some((
        Concat {
            dst: *dst,
            array: *array,
            fragments: elements.as_slice(),
        },
        *separator,
    ))
}
