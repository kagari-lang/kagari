use super::{Checker, Layout};
use crate::{
    program::contract::BodyRole,
    verify::{
        Budget, Rule, VerifyError,
        flow::{Effect, Window},
    },
    word::{Opcode, ResultSlot},
};
use kagari_exec::abi::representation::{SlotBank, SlotType};
use kagari_types::ty::{Ty, TyKind};

impl Checker<'_, '_> {
    pub(super) fn make_closure(
        &mut self,
        dst: u32,
        target: u32,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        let entry = self.product.closure(target as usize);
        let signature = if entry.is_some() {
            let callee = &self.product.program().functions[target as usize];
            Rule::Link.require(
                callee.role == BodyRole::Captured
                    && callee.identity.module() == self.layout.function.identity.module(),
                "MakeClosure target must be a local captured body",
            )?;
            &callee.signature
        } else {
            self.product.named_value(self.owner, target)?
        };
        let (dest, params, result) = self.layout.function_value(dst)?;
        Rule::Word.require(
            params == signature.params && result == &signature.result,
            "MakeClosure destination function signature",
        )?;
        let captures = entry.map_or(&[][..], |entry| entry.captures());
        Ok(Effect {
            write: Some(dest),
            window: Window::Consume {
                inputs: self.window_carriers(captures.iter().map(super::carrier), bases, budget)?,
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
        next: Option<Opcode>,
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        let (local, params, ty) = self.layout.function_value(receiver)?;
        Ok(Effect {
            reads: [Some(local), None, None],
            write: self.layout.guarded_result_slot(
                ty,
                result,
                next,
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
        let (cell, carrier) = self.layout.local(SlotBank::Ref, cell)?;
        let SlotType::Cell(payload) = carrier else {
            return Err(Rule::Word.invalid("cell operand requires exact cell carrier"));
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
            Err(Rule::Word.invalid("closure operand requires exact function value"))
        }
    }
}
