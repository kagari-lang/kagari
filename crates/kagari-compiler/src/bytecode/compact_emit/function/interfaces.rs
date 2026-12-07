use super::Lowering;
use crate::bytecode::compact_emit::{EmitError, check_limit, function_error};
use kagari_base::span::Span;
use kagari_bytecode::compact::{
    program::{SlotBank, SlotType},
    word::{MAX_INTERFACE_CONTRACT, Opcode, Operands, ResultSlot},
};
use kagari_exec::{
    call_contracts::interface::InterfaceCallContract, exec_types::InterfaceTableApplication,
};
use kagari_mir::instruction::{Constant, ConstructionTarget, MirValue};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

impl Lowering<'_, '_> {
    pub(super) fn make_interface(
        &mut self,
        dst: MirValue,
        value: MirValue,
        target: &ConstructionTarget,
        span: Span,
    ) -> Result<(), EmitError> {
        let ConstructionTarget::Declared {
            implementation,
            arguments,
            operations,
            constructions,
        } = target;
        if !operations.is_empty() || !constructions.is_empty() || !arguments.is_empty() {
            return Err(self.unsupported(span, "compact interface construction dependencies"));
        }
        let app = InterfaceTableApplication {
            key: implementation.clone(),
            arguments: arguments.clone(),
        };
        let table = self
            .links
            .vtable_index(self.module, &app)
            .ok_or_else(|| self.unsupported(span, "local checked interface table"))?;
        let table = self.layout_index(table, "compact vtable index", span)?;
        let dst = self.slots.value(dst);
        let receiver = self.slots.value(value);
        if !matches!(self.slots.ty(dst), SlotType::Value(ty) if matches!(ty.kind(), TyKind::Trait(_)))
            || !matches!(self.slots.ty(receiver), SlotType::Value(ty) if matches!(ty.kind(), TyKind::Struct(_)))
        {
            return Err(self.unsupported(span, "compact interface receiver or result"));
        }
        self.asm.op(
            Opcode::MakeInterface,
            Operands::MakeInterface {
                dst: dst.index,
                receiver: receiver.index,
                table,
            },
            span,
        )
    }

    pub(super) fn call_interface(
        &mut self,
        dst: Option<MirValue>,
        contract: &InterfaceCallContract,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let module = &self.links.mir.modules()[self.module];

        if contract.receiver.is_some()
            || !contract.interface.arguments.is_empty()
            || !contract.interface.associated_types.is_empty()
            || !contract.arguments.is_empty()
            || !contract.operations.is_empty()
            || !contract.constructions.is_empty()
            || !contract.normalizations.is_empty()
        {
            return Err(self.unsupported(span, "compact interface call contract"));
        }
        let signature = contract
            .signature_in(
                &module.identity,
                &module.abi.public_items,
                &module.abi.trait_contracts,
                self.cancel,
            )
            .map_err(|_| self.unsupported(span, "local interface signature"))?;
        let ([receiver, args @ ..], [self_ty, params @ ..]) = (args, signature.params.as_slice())
        else {
            return Err(self.unsupported(span, "compact interface call receiver"));
        };
        let receiver = self.slots.value(*receiver);
        if receiver.bank != SlotBank::Ref
            || self.slots.ty(receiver) != &SlotType::Value(self_ty.clone())
            || !signature.has_receiver
            || signature.result.is_never()
            || params.len() != args.len()
        {
            return Err(self.unsupported(span, "compact interface call signature"));
        }
        let dst = dst.map(|dst| self.slots.value(dst));
        if dst.is_some_and(|dst| self.slots.ty(dst) != &SlotType::Value(signature.result.clone())) {
            return Err(self.unsupported(span, "compact interface call result type"));
        }
        let unit = signature.result == Ty::builtin(BuiltinType::Unit);
        let result = if unit {
            ResultSlot::Unit
        } else {
            let dst =
                dst.ok_or_else(|| self.unsupported(span, "compact interface call result slot"))?;
            match dst.bank {
                SlotBank::Ref => ResultSlot::Ref(dst.index),
                SlotBank::Scalar => ResultSlot::Scalar(dst.index),
            }
        };
        let [ref_base, scalar_base] = self.stage(
            args.iter().copied().zip(params),
            "compact interface argument type",
            span,
        )?;
        let key = (contract.interface.declaration.clone(), contract.method_slot);
        let index = if let Some(&index) = self.interface_call_ids.get(&key) {
            index
        } else {
            let index = self.interface_calls.len();
            check_limit(
                index,
                MAX_INTERFACE_CONTRACT as usize,
                "compact interface call contract index",
            )
            .map_err(|e| function_error(self.function, span, e))?;
            self.interface_calls.push(contract.clone());
            self.interface_call_ids.insert(key, index as u32);
            index as u32
        };
        self.asm.op(
            Opcode::CallInterface,
            Operands::CallInterface {
                receiver: receiver.index,
                ref_base,
                scalar_base,
                result,
                contract: index,
            },
            span,
        )?;
        if unit && let Some(dst) = dst {
            self.load(dst, &Constant::Unit, span)?;
        }
        Ok(())
    }
}
