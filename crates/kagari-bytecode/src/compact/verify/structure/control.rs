//! Structural instruction boundaries and control-flow target admission.

use super::Checker;
use crate::compact::{
    program::{CompactFunction, SlotBank, SlotType},
    verify::{Budget, VerifyError, require},
    word::{DecodedInstruction, MAX_FUNCTION_WORDS, decode_at, is_switch_type},
};
use kagari_exec::decode_limits::MAX_TABLE_RECORDS;
use kagari_types::ty::TyKind;
use std::collections::HashSet;

const NOT_START: u32 = u32::MAX;

pub(in crate::compact::verify) struct Starts {
    pcs: Vec<u32>,
    entry_pc: usize,
}

impl Starts {
    fn instruction(&self, pc: usize) -> Option<usize> {
        self.pcs
            .get(pc)
            .copied()
            .filter(|&index| index != NOT_START)
            .map(|index| index as usize)
    }

    pub(in crate::compact::verify) fn contains(&self, pc: usize) -> bool {
        self.instruction(pc).is_some()
    }

    pub(in crate::compact::verify) fn before_entry(&self, pc: usize) -> bool {
        pc < self.entry_pc
    }

    pub(super) fn target(&self, pc: usize, offset: i64) -> Result<usize, VerifyError> {
        usize::try_from(pc as i64 + offset)
            .ok()
            .filter(|&pc| !self.before_entry(pc))
            .and_then(|pc| self.instruction(pc))
            .ok_or(VerifyError::InvalidProduct(
                "branch target is not an instruction start",
            ))
    }
}

pub(super) fn scan(
    function: &CompactFunction,
    entry_pc: usize,
    budget: &mut Budget<'_>,
) -> Result<(Vec<DecodedInstruction>, Starts), VerifyError> {
    let words = &function.words;
    require(!words.is_empty(), "empty function word stream")?;
    if words.len() > MAX_FUNCTION_WORDS {
        return Err(VerifyError::Limit("compact function words"));
    }
    budget.words(words.len())?;
    let mut decoded = Vec::new();
    let mut starts = vec![NOT_START; words.len()];
    let mut pc = 0;
    while pc < words.len() {
        budget.work(1)?;
        let instruction = decode_at(words, pc)
            .map_err(|_| VerifyError::InvalidProduct("invalid instruction word encoding"))?;
        starts[pc] = decoded.len() as u32;
        pc = instruction.next_pc;
        decoded.push(instruction);
    }
    Ok((
        decoded,
        Starts {
            pcs: starts,
            entry_pc,
        },
    ))
}

pub(super) fn switch_tables(
    function: &CompactFunction,
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    if function.switches.len() > usize::from(u16::MAX) {
        return Err(VerifyError::Limit("switch tables"));
    }
    let mut cases_left = MAX_TABLE_RECORDS;
    for table in &function.switches {
        budget.work(1)?;
        cases_left = cases_left
            .checked_sub(table.cases.len())
            .ok_or(VerifyError::Limit("switch cases"))?;
        for case in &table.cases {
            budget.work(1)?;
            require(
                is_switch_type(case.choice.ty) && case.choice.is_canonical(),
                "switch choice payload",
            )?;
        }
    }
    Ok(())
}

impl Checker<'_, '_> {
    pub(super) fn forward_target(&self, pc: usize, offset: i64) -> Result<usize, VerifyError> {
        let target = self.starts.target(pc, offset)?;
        // Back edges must use the cancellation-observing JumpBack form.
        require(offset > 0, "backward transfer requires JumpBack")?;
        Ok(target)
    }

    pub(super) fn switch(
        &self,
        pc: usize,
        register: u32,
        index: u32,
        budget: &mut Budget<'_>,
    ) -> Result<(u32, Box<[usize]>), VerifyError> {
        let (selector, ty) = self.layout.local(SlotBank::Scalar, register)?;
        let SlotType::Value(ty) = ty else {
            return Err(VerifyError::InvalidProduct("switch selector type"));
        };
        let TyKind::Builtin(ty) = ty.kind() else {
            return Err(VerifyError::InvalidProduct("switch selector type"));
        };
        require(is_switch_type(*ty), "switch selector type")?;
        let table = self
            .layout
            .function
            .switches
            .get(index as usize)
            .ok_or(VerifyError::InvalidProduct("switch table index"))?;
        let len = 1 + table.cases.len();
        budget.operands(len)?;
        let mut choices = HashSet::with_capacity(table.cases.len());
        let mut targets = Vec::with_capacity(len);
        targets.push(self.forward_target(pc, i64::from(table.default))?);
        for case in &table.cases {
            budget.work(1)?;
            require(*ty == case.choice.ty, "switch choice exact type")?;
            require(choices.insert(&case.choice), "duplicate switch choice")?;
            targets.push(self.forward_target(pc, i64::from(case.offset))?);
        }
        Ok((selector, targets.into_boxed_slice()))
    }
}
