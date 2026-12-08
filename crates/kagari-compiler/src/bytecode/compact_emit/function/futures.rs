use super::Lowering;
use crate::bytecode::compact_emit::{EmitError, slots::slot_type};
use kagari_base::span::Span;
use kagari_bytecode::compact::{
    program::{SlotBank, SlotType},
    word::{Opcode, Operands, ResultSlot},
};
use kagari_mir::{
    ids::InstanceId,
    instruction::{Constant, MirValue},
};
use kagari_types::{
    language::binding::future_declaration,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

impl Lowering<'_, '_> {
    pub(super) fn make_future(
        &mut self,
        dst: MirValue,
        target: InstanceId,
        arguments: &[MirValue],
        future: &Ty,
        span: Span,
    ) -> Result<(), EmitError> {
        let body = &self.links.mir.modules()[self.module].functions[target.index()];
        if !body.effects.may_suspend
            || !body
                .instance
                .matches_creation(Some(&self.function.instance), true)
            || arguments.len() != body.params.len()
        {
            return Err(self.unsupported(span, "MakeFuture target owner, role or arity"));
        }
        let dst = self.slots.value(dst);
        if !matches!(self.slots.ty(dst), SlotType::Value(ty) if ty == future)
            || payload(future) != body.semantic.result.as_ref()
        {
            return Err(self.unsupported(span, "MakeFuture destination exact type"));
        }
        let carriers = body.params.iter().map(|param| {
            slot_type(
                body.local_type(param.local)
                    .expect("sealed Future parameter"),
            )
        });
        let [ref_base, scalar_base] = self.stage_carriers(
            arguments.iter().copied().zip(carriers),
            "MakeFuture exact incoming carrier",
            span,
        )?;
        self.asm.op(
            Opcode::MakeFuture,
            Operands::MakeFuture {
                ref_base,
                scalar_base,
                dst: dst.index,
                target: self.links.function_ref(self.module, target).index() as u32,
            },
            span,
        )
    }

    pub(super) fn await_future(
        &mut self,
        dst: MirValue,
        operand: MirValue,
        future: &Ty,
        span: Span,
    ) -> Result<(), EmitError> {
        let (dst, operand) = (self.slots.value(dst), self.slots.value(operand));
        let output = payload(future)
            .ok_or_else(|| self.unsupported(span, "Await operand exact Future type"))?;
        if !self.function.effects.may_suspend
            || !matches!(self.slots.ty(operand), SlotType::Value(ty) if ty == future)
            || !matches!(self.slots.ty(dst), SlotType::Value(ty) if ty == output && !ty.is_never())
        {
            return Err(self.unsupported(span, "Await resume role or exact operand/result type"));
        }
        let result = if *output.kind() == TyKind::Builtin(BuiltinType::Unit) {
            ResultSlot::Unit
        } else {
            match dst.bank {
                SlotBank::Ref => ResultSlot::Ref(dst.index),
                SlotBank::Scalar => ResultSlot::Scalar(dst.index),
            }
        };
        self.asm.op(
            Opcode::Await,
            Operands::Await {
                future: operand.index,
                result,
            },
            span,
        )?;
        if result == ResultSlot::Unit {
            self.load(dst, &Constant::Unit, span)?;
        }
        Ok(())
    }
}

fn payload(future: &Ty) -> Option<&Ty> {
    if let TyKind::NativeObject(nominal) = future.kind()
        && nominal.declaration == future_declaration()
        && nominal.associated_types.is_empty()
        && let [output] = nominal.arguments.as_slice()
    {
        Some(output)
    } else {
        None
    }
}
