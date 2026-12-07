use super::{Checker, Layout};
use crate::compact::{
    program::{SlotBank, SlotType},
    verify::{
        Budget, VerifyError,
        flow::{Effect, Window},
        require,
    },
    word::{Opcode, ResultSlot},
};
use kagari_exec::exec_types::{ClosureKind, GeneratedEntry};
use kagari_types::ty::{Ty, TyKind};

impl Checker<'_, '_> {
    pub(super) fn make_closure(
        &mut self,
        dst: u32,
        target: u32,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "closure creation outside synchronous body",
        )?;
        let entry = self.product.closure(target as usize);
        let callee = if entry.is_some() {
            let callee = &self.product.program().functions[target as usize];
            require(
                !callee.is_async
                    && matches!(callee.identity.generated.as_deref(), Some(GeneratedEntry::Closure { kind: ClosureKind::Sync, owner, .. }) if owner.as_ref() == &self.layout.function.identity),
                "MakeClosure target must belong to this exact creator",
            )?;
            callee
        } else {
            self.product
                .named_value(&self.layout.function.identity, target)?
        };
        let (dest, params, result) = self.layout.function_value(dst)?;
        require(
            params == callee.signature.params
                && result == &callee.signature.result
                && !result.is_never(),
            "MakeClosure destination function signature",
        )?;
        let captures = entry.map_or(&[][..], |entry| entry.captures());
        Ok(Effect {
            write: Some(dest),
            window: Window::Consume {
                inputs: self.window_carriers(captures.iter().cloned(), bases, budget)?,
                mismatch: "uninitialized or mistyped closure capture",
            },
            ..Effect::default()
        })
    }

    pub(super) fn call_closure(
        &mut self,
        receiver: u32,
        result: ResultSlot,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "closure call outside synchronous body",
        )?;
        let (local, params, ty) = self.layout.function_value(receiver)?;
        Ok(Effect {
            reads: [Some(local), None, None],
            write: self.layout.result_slot(
                ty,
                result,
                "closure result does not match receiver signature",
            )?,
            window: Window::Consume {
                inputs: self.window_inputs(params.iter(), bases, budget)?,
                mismatch: "uninitialized or mistyped closure argument",
            },
            ..Effect::default()
        })
    }

    pub(super) fn cell_access(
        &self,
        opcode: Opcode,
        cell: u32,
        value: u32,
    ) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "cell operation outside synchronous body",
        )?;
        let (cell, carrier) = self.layout.local(SlotBank::Ref, cell)?;
        let SlotType::Cell(payload) = carrier else {
            return Err(VerifyError::InvalidProduct(
                "cell operand requires exact cell carrier",
            ));
        };
        let bank = if matches!(
            opcode,
            Opcode::MakeCellRef | Opcode::ReadCellRef | Opcode::WriteCellRef
        ) {
            SlotBank::Ref
        } else {
            SlotBank::Scalar
        };
        let value = self.layout.value(bank, value, payload)?;
        let (reads, write) = match opcode {
            Opcode::MakeCellScalar | Opcode::MakeCellRef => ([Some(value), None, None], Some(cell)),
            Opcode::ReadCellScalar | Opcode::ReadCellRef => ([Some(cell), None, None], Some(value)),
            _ => ([Some(cell), Some(value), None], None),
        };
        Ok(Effect {
            reads,
            write,
            ..Effect::default()
        })
    }
}

impl<'a> Layout<'a> {
    fn function_value(self, reg: u32) -> Result<(u32, &'a [Ty], &'a Ty), VerifyError> {
        let (local, slot) = self.local(SlotBank::Ref, reg)?;
        if let SlotType::Value(ty) = slot
            && let TyKind::Function { params, result } = ty.kind()
        {
            Ok((local, params, result))
        } else {
            Err(VerifyError::InvalidProduct(
                "closure operand requires exact function value",
            ))
        }
    }
}
