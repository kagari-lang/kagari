use super::Lowering;
use crate::bytecode::compact_emit::{
    EmitError, FunctionError, check_cancel, check_limit, function_error, metadata::Links,
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_bytecode::compact::{
    program::{SlotBank, SlotType},
    word::{Opcode, Operands},
};
use kagari_exec::native_import::{NativeImport, foundation::FoundationNative};
use kagari_mir::{
    function::{BasicBlock, MirFunction, MirTy},
    instruction::{CallTarget, Instruction, MirValue, Terminator},
};
use std::collections::HashSet;

impl Lowering<'_, '_> {
    pub(super) fn result_origin(
        &mut self,
        dst: Option<MirValue>,
        native: &NativeImport,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let module = &self.links.mir.modules()[self.module];
        let opcode = match FoundationNative::for_id(&native.instance.declaration) {
            Some(FoundationNative::MakeErrResidual) => Opcode::MakeErrResidual,
            Some(FoundationNative::ForwardErrOrigin) => Opcode::ForwardErrOrigin,
            _ => return Err(self.unsupported(span, "native call")),
        };
        let (Some(dst), [original, replacement], [from, to]) =
            (dst, args, native.signature.params.as_slice())
        else {
            return Err(self.unsupported(span, "Result origin transfer arity"));
        };
        let [dst, original, replacement] =
            [dst, *original, *replacement].map(|value| self.slots.value(value));
        for (slot, ty) in [
            (dst, &native.signature.result),
            (original, from),
            (replacement, to),
        ] {
            if slot.bank != SlotBank::Ref || self.slots.ty(slot) != &SlotType::Value(ty.clone()) {
                return Err(self.unsupported(span, "Result origin transfer exact type"));
            }
        }
        let import = self
            .links
            .native_import(self.module, native)
            .filter(|_| FoundationNative::import_allowed(native, &module.identity))
            .ok_or_else(|| self.unsupported(span, "local Result origin native import"))?;
        check_limit(
            import,
            u16::MAX as usize,
            "compact Result origin import index",
        )
        .map_err(|error| function_error(self.function, span, error))?;
        self.asm.op(
            opcode,
            Operands::ResultOrigin {
                dst: dst.index,
                original: original.index,
                replacement: replacement.index,
                import: import as u32,
            },
            span,
        )
    }
}

// Keep diverging calls and awaits with their trap continuations, but do not
// allocate a slot for their uninhabited output. Cut impossible enum payload
// projections at their origin.
pub(super) fn erase_uninhabited_results(
    function: &MirFunction,
    module: usize,
    links: &Links<'_>,
    cancel: &CancellationToken,
) -> Result<Option<MirFunction>, EmitError> {
    if !function.semantic.registers.values().any(|ty| ty.is_never()) {
        return Ok(None);
    }
    let mut cuts = Vec::new();
    for (index, block) in function.emission_order() {
        for (point, instruction) in block.instructions.iter().enumerate() {
            check_cancel(cancel)?;
            if let Instruction::ReadEnumPayload {
                dst,
                enumeration,
                variant,
                index: field,
                ..
            } = instruction
                && matches!(function.temp_type(dst.temp), Some(MirTy::Value(ty)) if ty.is_never())
                && links
                    .enumeration(module, enumeration)
                    .and_then(|(_, layout)| layout.variants.get(*variant))
                    .and_then(|variant| variant.payload.get(*field))
                    .is_some_and(|payload| payload.is_never())
            {
                cuts.push((index, point));
                break;
            }
        }
    }
    let before = (!cuts.is_empty())
        .then(|| reachable(function, cancel))
        .transpose()?;
    let mut lowered = function.clone();
    for (index, point) in cuts {
        trap_from(&mut lowered.blocks[index], point);
    }
    let after = before
        .as_ref()
        .map(|_| reachable(&lowered, cancel))
        .transpose()?;
    let reject = |reason| {
        function_error(
            function,
            function.debug.source_span,
            FunctionError::Unsupported(reason),
        )
    };
    let mut live_never = false;
    let never = |value: MirValue| {
        function
            .semantic
            .registers
            .get(&value.temp.index())
            .is_some_and(|ty| ty.is_never())
    };
    for (index, block) in lowered.blocks.iter_mut().enumerate() {
        check_cancel(cancel)?;
        if let (Some(before), Some(after)) = (&before, &after)
            && before.contains(&index)
            && !after.contains(&index)
        {
            block.parameters.clear();
            block.instructions.clear();
            block.instruction_spans.clear();
            block.instruction_scopes.clear();
            block.edge_arguments = Default::default();
            block.terminator = Some(Terminator::Unreachable);
        }
        live_never |= block
            .parameters
            .iter()
            .chain(block.edge_arguments.iter().flatten())
            .copied()
            .any(never)
            || block
                .terminator
                .as_ref()
                .and_then(Terminator::input)
                .is_some_and(never);
        let last = block.instructions.len().checked_sub(1);
        for (offset, instruction) in block.instructions.iter_mut().enumerate() {
            check_cancel(cancel)?;
            let guarded =
                Some(offset) == last && matches!(block.terminator, Some(Terminator::Unreachable));
            let phantom_await = match instruction {
                Instruction::Call {
                    dst,
                    callee:
                        CallTarget::Function(_)
                        | CallTarget::SourceFunction(_)
                        | CallTarget::Native(_)
                        | CallTarget::Closure { .. }
                        | CallTarget::InterfaceMethod(_),
                    ..
                } if dst.is_some_and(never) => {
                    if !guarded {
                        return Err(reject("Never call requires an unreachable continuation"));
                    }
                    *dst = None;
                    false
                }
                Instruction::Await { dst, .. } if never(*dst) => {
                    if !guarded {
                        return Err(reject("Never await requires an unreachable continuation"));
                    }
                    // Shared MIR requires a destination even when Compact has no slot.
                    true
                }
                _ => false,
            };
            live_never |= instruction
                .inputs()
                .into_iter()
                .chain(instruction.output().filter(|_| !phantom_await))
                .any(never)
                || matches!(instruction, Instruction::LoadLocal { local, .. } | Instruction::StoreLocal { local, .. } if function.semantic.locals.get(&local.index()).is_some_and(|ty| ty.is_never()));
        }
    }
    live_never |= function.params.iter().any(|param| {
        function
            .semantic
            .locals
            .get(&param.local.index())
            .is_some_and(|ty| ty.is_never())
    });
    if live_never {
        return Err(reject("surviving uninhabited operand"));
    }
    for block in &lowered.blocks {
        check_cancel(cancel)?;
        for (target, args) in block
            .terminator
            .as_ref()
            .expect("sealed terminator")
            .successors()
            .into_iter()
            .zip(&block.edge_arguments)
        {
            if args.len() != lowered.blocks[target.index()].parameters.len() {
                return Err(reject(
                    "surviving edge into discarded enum projection continuation",
                ));
            }
        }
    }
    lowered.semantic.registers.retain(|_, ty| !ty.is_never());
    lowered.semantic.locals.retain(|_, ty| !ty.is_never());
    Ok(Some(lowered))
}

/// Keep materialized parameters and the entry source site, but give the
/// uncallable body no executable operations.
pub(super) fn impossible_entry(
    function: &MirFunction,
    cancel: &CancellationToken,
) -> Result<MirFunction, EmitError> {
    let mut lowered = function.clone();
    for block in &mut lowered.blocks {
        check_cancel(cancel)?;
        trap_from(block, 0);
        block.parameters.clear();
    }
    lowered.params.retain(|param| {
        function
            .semantic
            .locals
            .get(&param.local.index())
            .is_none_or(|ty| !ty.is_never())
    });
    let parameters = lowered
        .params
        .iter()
        .map(|param| param.local.index())
        .collect::<HashSet<_>>();
    lowered
        .semantic
        .locals
        .retain(|index, _| parameters.contains(index));
    lowered.semantic.registers.clear();
    Ok(lowered)
}

fn trap_from(block: &mut BasicBlock, point: usize) {
    block.terminator_span = block
        .instruction_spans
        .get(point)
        .copied()
        .or(block.terminator_span);
    block.terminator_scope = block
        .instruction_scopes
        .get(point)
        .copied()
        .or(block.terminator_scope);
    block.instructions.truncate(point);
    block.instruction_spans.truncate(point);
    block.instruction_scopes.truncate(point);
    block.edge_arguments = Default::default();
    block.terminator = Some(Terminator::Unreachable);
}

fn reachable(
    function: &MirFunction,
    cancel: &CancellationToken,
) -> Result<HashSet<usize>, EmitError> {
    let mut seen = HashSet::new();
    let mut pending = vec![function.entry];
    while let Some(block) = pending.pop() {
        check_cancel(cancel)?;
        if seen.insert(block.index()) {
            pending.extend(
                function.blocks[block.index()]
                    .terminator
                    .as_ref()
                    .expect("sealed terminator")
                    .successors(),
            );
        }
    }
    Ok(seen)
}
