use super::Lowering;
use crate::bytecode::compact_emit::{
    EmitError,
    assembly::Assembly,
    check_cancel,
    metadata::signature,
    slots::{Slots, slot_type},
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind, span::Span};
use kagari_bytecode::compact::{
    program::{SlotBank, SlotType},
    word::{Opcode, Operands, ResultSlot},
};
use kagari_mir::{
    function::MirFunction,
    ids::InstanceId,
    instruction::{Constant, MirValue},
};
use kagari_types::{
    scalar::BuiltinType,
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
        target: InstanceId,
        captures: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let callee = &self.links.mir.modules()[self.module].functions[target.index()];
        let count = self
            .links
            .capture_count(self.module, callee)
            .ok_or_else(|| self.unsupported(span, "closure creation target"))?;
        if callee.effects.may_suspend
            || count != captures.len()
            || count > callee.params.len()
            || !callee
                .instance
                .matches_creation(Some(&self.function.instance), false)
            || callee.instance.generated.is_none()
                && !callee.instance.named_declaration().is_some_and(|id| {
                    id.depth() == 2
                        && id.kind() == Some(DefinitionKind::Function)
                        && self.function.instance.generated.is_none()
                        && id.parent() == Some(&self.function.instance.declaration)
                        && callee.instance.arguments.is_empty()
                })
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
        self.asm.op(
            Opcode::MakeClosure,
            Operands::MakeClosure {
                ref_base,
                scalar_base,
                dst: self.slots.value(dst).index,
                target: self.links.function_ref(self.module, target).index() as u32,
            },
            span,
        )
    }

    pub(super) fn call_closure(
        &mut self,
        dst: Option<MirValue>,
        receiver: MirValue,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let (params, result_ty) = self.function_value(receiver, span)?;
        if params.len() != args.len() || (result_ty.is_never() && dst.is_some()) {
            return Err(self.unsupported(span, "closure call signature"));
        }
        let dst = dst.map(|dst| self.slots.value(dst));
        if dst.is_some_and(
            |dst| !matches!(self.slots.ty(dst), SlotType::Value(ty) if ty == result_ty),
        ) {
            return Err(self.unsupported(span, "closure result exact type"));
        }
        let unit = *result_ty.kind() == TyKind::Builtin(BuiltinType::Unit);
        let result = match (unit || result_ty.is_never(), dst) {
            (true, _) => ResultSlot::Unit,
            (false, Some(dst)) => match dst.bank {
                SlotBank::Scalar => ResultSlot::Scalar(dst.index),
                SlotBank::Ref => ResultSlot::Ref(dst.index),
            },
            (false, None) => return Err(self.unsupported(span, "missing closure result")),
        };
        let [ref_base, scalar_base] = self.stage(
            args.iter().copied().zip(params),
            "closure argument exact type",
            span,
        )?;
        self.asm.op(
            Opcode::CallClosure,
            Operands::CallClosure {
                receiver: self.slots.value(receiver).index,
                ref_base,
                scalar_base,
                result,
            },
            span,
        )?;
        if unit && let Some(dst) = dst {
            self.load(dst, &Constant::Unit, span)?;
        }
        Ok(())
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
