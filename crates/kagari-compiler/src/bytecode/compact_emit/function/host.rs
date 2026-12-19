use super::Lowering;
use crate::bytecode::compact_emit::{EmitError, function_error};
use kagari_base::span::Span;
use kagari_bytecode::word::{Opcode, Operands};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    declarations::host::HostFieldRef,
};
use kagari_mir::instruction::MirValue;
use kagari_types::ty::TyKind;

impl Lowering<'_, '_> {
    pub(super) fn host_field(
        &mut self,
        write: bool,
        receiver: MirValue,
        value: MirValue,
        reference: &HostFieldRef,
        span: Span,
    ) -> Result<(), EmitError> {
        let field = self
            .tables
            .host_field(reference)
            .ok_or_else(|| self.unsupported(span, "Host field without exact external schema"))?;
        if !field.host_policy.is_some_and(|policy| policy.readable)
            || (write && !field.mutable)
            || !field
                .visibility
                .allows(reference.owner().module(), self.function.instance.module())
        {
            return Err(self.unsupported(span, "inaccessible Host field"));
        }
        let (receiver, value) = (self.slots.value(receiver), self.slots.value(value));
        if !matches!(self.slots.ty(receiver), SlotType::Value(ty) if matches!(ty.kind(), TyKind::Host(host) if host.arguments.is_empty() && &host.declaration == reference.owner()))
            || !matches!(self.slots.ty(value), SlotType::Value(ty) if ty == &field.ty && !ty.is_never())
        {
            return Err(self.unsupported(span, "Host field exact operand types"));
        }
        let field = self
            .tables
            .intern_host_field(reference)
            .map_err(|error| function_error(self.function, span, error))?;
        let opcode = match (write, value.bank) {
            (false, SlotBank::Ref) => Opcode::HostGetFieldRef,
            (false, SlotBank::Scalar) => Opcode::HostGetFieldScalar,
            (true, SlotBank::Ref) => Opcode::HostSetFieldRef,
            (true, SlotBank::Scalar) => Opcode::HostSetFieldScalar,
        };
        self.asm.op(
            opcode,
            Operands::Field {
                receiver: receiver.index,
                value: value.index,
                field,
            },
            span,
        )
    }
}
