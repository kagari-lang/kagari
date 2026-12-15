use super::Lowering;
use crate::bytecode::compact_emit::{EmitError, slots::slot_type};
use kagari_base::span::Span;
use kagari_bytecode::word::{Opcode, Operands};
use kagari_exec::{abi::representation::SlotType, declarations::native::NativeStorageLayout};
use kagari_mir::{
    ids::InstanceId,
    instruction::{MirValue, OperationResult},
};
use kagari_types::ty::{Ty, TyKind};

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
            || storage_payload(future)
                != body
                    .semantic
                    .result
                    .as_ref()
                    .map(|output| (NativeStorageLayout::Future, output))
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

    pub(super) fn await_value(
        &mut self,
        dst: OperationResult,
        operand: MirValue,
        awaitable: &Ty,
        span: Span,
    ) -> Result<(), EmitError> {
        let operand = self.slots.value(operand);
        let Some((NativeStorageLayout::Future | NativeStorageLayout::Task, output)) =
            storage_payload(awaitable)
        else {
            return Err(self.unsupported(span, "Await operand exact Future or Task type"));
        };
        if !self.function.effects.may_suspend
            || !matches!(self.slots.ty(operand), SlotType::Value(ty) if ty == awaitable)
        {
            return Err(self.unsupported(span, "Await resume role or exact operand type"));
        }
        self.emit_result(dst, output, Opcode::Await, span, |result| Operands::Await {
            future: operand.index,
            result,
        })
    }
}

fn storage_payload(awaitable: &Ty) -> Option<(NativeStorageLayout, &Ty)> {
    let TyKind::NativeObject(nominal) = awaitable.kind() else {
        return None;
    };
    let output = nominal
        .single_argument()
        .filter(|_| nominal.associated_types.is_empty())?;
    Some((
        NativeStorageLayout::from_definition(&nominal.declaration),
        output,
    ))
}
