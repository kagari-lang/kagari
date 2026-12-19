use super::Lowering;
use crate::bytecode::compact_emit::{
    EmitError,
    assembly::Assembly,
    check_cancel,
    metadata::signature,
    slots::{Slots, slot_type},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_bytecode::word::{Opcode, Operands};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    ids::FunctionRef,
};
use kagari_mir::{
    function::MirFunction,
    instruction::{MirValue, OperationResult},
    program::ProgramFunctionRef,
};
use kagari_types::{
    callable::Signature,
    ty::{Ty, TyKind},
};

pub(super) fn emit_captures(
    function: &MirFunction,
    slots: &Slots,
    asm: &mut Assembly<'_>,
    count: usize,
    cancel: &CancellationToken,
) -> Result<(), EmitError> {
    for capture in &function.params[..count] {
        check_cancel(cancel)?;
        let slot = slots.local(capture.local);
        let opcode = match slot.bank {
            SlotBank::Ref => Opcode::CaptureRef,
            SlotBank::Scalar => Opcode::CaptureScalar,
        };
        asm.op(
            opcode,
            Operands::A { a: slot.index },
            function.debug.source_span,
        )?;
    }
    Ok(())
}

pub(super) enum CellAccess {
    Make,
    Read,
    Write,
}

impl<'a> Lowering<'a, '_> {
    pub(super) fn make_closure(
        &mut self,
        dst: MirValue,
        target: ProgramFunctionRef,
        captures: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let callee = &self.links.mir.modules()[target.module].functions[target.function.index()];
        let count = self
            .links
            .capture_count(target.module, callee)
            .ok_or_else(|| self.unsupported(span, "closure creation target"))?;
        if callee.effects.may_suspend
            || count != captures.len()
            || count > callee.params.len()
            || !callee
                .instance
                .matches_creation(Some(&self.function.instance), false)
        {
            return Err(self.unsupported(span, "closure creation target or capture arity"));
        }
        let ty = signature(callee);
        let (params, result) = self.function_value(dst, span)?;
        if params != &ty.params[count..] || result != &ty.result {
            return Err(self.unsupported(span, "closure destination signature"));
        }
        let carriers = callee.params[..count].iter().map(|param| {
            slot_type(
                callee
                    .local_type(param.local)
                    .expect("sealed capture parameter"),
            )
        });
        let [ref_base, scalar_base] = self.stage_carriers(
            captures.iter().copied().zip(carriers),
            "closure capture exact carrier",
            span,
        )?;
        let id = self.script_operand(target, callee);
        self.emit_closure(dst, id, [ref_base, scalar_base], span)
    }

    pub(super) fn make_installed_function(
        &mut self,
        dst: MirValue,
        target: FunctionRef,
        ty: &Signature,
        span: Span,
    ) -> Result<(), EmitError> {
        let (params, result) = self.function_value(dst, span)?;
        if params != ty.params || result != &ty.result {
            return Err(self.unsupported(span, "installed closure destination signature"));
        }
        self.emit_closure(dst, target, [0, 0], span)
    }

    fn emit_closure(
        &mut self,
        dst: MirValue,
        target: FunctionRef,
        [ref_base, scalar_base]: [u32; 2],
        span: Span,
    ) -> Result<(), EmitError> {
        self.asm.op(
            Opcode::MakeClosure,
            Operands::MakeClosure {
                ref_base,
                scalar_base,
                dst: self.slots.value(dst).index,
                target: target.index() as u32,
            },
            span,
        )
    }

    pub(super) fn call_closure(
        &mut self,
        dst: OperationResult,
        receiver: MirValue,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let (params, result_ty) = self.function_value(receiver, span)?;
        if params.len() != args.len() {
            return Err(self.unsupported(span, "closure call signature"));
        }
        let [ref_base, scalar_base] = self.stage(
            args.iter().copied().zip(params),
            "closure argument exact type",
            span,
        )?;
        let receiver = self.slots.value(receiver).index;
        self.emit_result(dst, result_ty, Opcode::CallClosure, span, |result| {
            Operands::CallClosure {
                receiver,
                ref_base,
                scalar_base,
                result,
            }
        })
    }

    pub(super) fn cell(
        &mut self,
        access: CellAccess,
        cell: MirValue,
        value: MirValue,
        span: Span,
    ) -> Result<(), EmitError> {
        let (cell, value) = (self.slots.value(cell), self.slots.value(value));
        if !matches!((self.slots.ty(cell), self.slots.ty(value)), (SlotType::Cell(payload), SlotType::Value(ty)) if payload == ty && !ty.is_never())
        {
            return Err(self.unsupported(span, "cell payload exact type"));
        }
        let opcode = match (access, value.bank) {
            (CellAccess::Make, SlotBank::Scalar) => Opcode::MakeCellScalar,
            (CellAccess::Make, SlotBank::Ref) => Opcode::MakeCellRef,
            (CellAccess::Read, SlotBank::Scalar) => Opcode::ReadCellScalar,
            (CellAccess::Read, SlotBank::Ref) => Opcode::ReadCellRef,
            (CellAccess::Write, SlotBank::Scalar) => Opcode::WriteCellScalar,
            (CellAccess::Write, SlotBank::Ref) => Opcode::WriteCellRef,
        };
        self.asm.op(
            opcode,
            Operands::Ab {
                a: cell.index,
                b: value.index,
            },
            span,
        )
    }

    fn function_value(&self, value: MirValue, span: Span) -> Result<(&'a [Ty], &'a Ty), EmitError> {
        if let SlotType::Value(ty) = self.slots.ty(self.slots.value(value))
            && let TyKind::Function { params, result } = ty.kind()
        {
            Ok((params, result))
        } else {
            Err(self.unsupported(span, "closure operand exact function type"))
        }
    }
}
