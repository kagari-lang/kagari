//! Structural instruction boundaries and control-flow target admission.

use super::Checker;
use crate::{
    program::CompactFunction,
    verify::{Budget, Rule, VerifyError, allocate},
    word::{DecodedInstruction, MAX_FUNCTION_WORDS, decode_at, is_switch_type},
};
use kagari_exec::abi::representation::{SlotBank, SlotType};
use kagari_types::ty::TyKind;
use std::collections::HashSet;

const NOT_START: u32 = u32::MAX;

pub(in crate::verify) struct Starts {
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

    pub(in crate::verify) fn contains(&self, pc: usize) -> bool {
        self.instruction(pc).is_some()
    }

    pub(in crate::verify) fn before_entry(&self, pc: usize) -> bool {
        pc < self.entry_pc
    }

    pub(super) fn target(&self, pc: usize, offset: i64) -> Result<usize, VerifyError> {
        usize::try_from(pc as i64 + offset)
            .ok()
            .filter(|&pc| !self.before_entry(pc))
            .and_then(|pc| self.instruction(pc))
            .ok_or(Rule::Edge.invalid("branch target is not an instruction start"))
    }
}

pub(super) fn scan(
    function: &CompactFunction,
    entry_pc: usize,
    budget: &Budget<'_>,
) -> Result<(Vec<DecodedInstruction>, Starts), VerifyError> {
    let words = &function.words;
    if words.len() > MAX_FUNCTION_WORDS {
        return Err(VerifyError::Limit("compact function words"));
    }
    let mut decoded = Vec::new();
    let mut starts = allocate(words.len(), "instruction starting positions")?;
    starts.resize(words.len(), NOT_START);
    let mut pc = 0;
    while pc < words.len() {
        budget.check()?;
        let instruction = decode_at(words, pc).map_err(|_| {
            Rule::Word
                .invalid("invalid instruction word encoding")
                .at_pc(pc)
        })?;
        starts[pc] = decoded.len() as u32;
        pc = instruction.next_pc;
        decoded
            .try_reserve(1)
            .map_err(|_| VerifyError::Limit("decoded body"))?;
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
    budget: &Budget<'_>,
) -> Result<(), VerifyError> {
    if function.switches.len() > usize::from(u16::MAX) {
        return Err(VerifyError::Limit("switch tables"));
    }
    for table in &function.switches {
        budget.check()?;
        let mut choices = HashSet::new();
        choices
            .try_reserve(table.cases.len())
            .map_err(|_| VerifyError::Limit("switch choices"))?;
        for case in &table.cases {
            budget.check()?;
            Rule::Word.require(
                is_switch_type(case.choice.ty) && case.choice.is_canonical(),
                "switch choice payload",
            )?;
            Rule::Word.require(
                case.choice.ty == table.cases[0].choice.ty,
                "switch choice exact type",
            )?;
            Rule::Word.require(choices.insert(&case.choice), "duplicate switch choice")?;
        }
    }
    Ok(())
}

impl Checker<'_, '_> {
    pub(super) fn forward_target(&self, pc: usize, offset: i64) -> Result<usize, VerifyError> {
        let target = self.starts.target(pc, offset)?;
        // Back edges must use the cancellation-observing JumpBack form.
        Rule::Edge.require(offset > 0, "backward transfer requires JumpBack")?;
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
            return Err(Rule::Word.invalid("switch selector type"));
        };
        let TyKind::Builtin(ty) = ty.kind() else {
            return Err(Rule::Word.invalid("switch selector type"));
        };
        Rule::Word.require(is_switch_type(*ty), "switch selector type")?;
        let table = self
            .layout
            .function
            .switches
            .get(index as usize)
            .ok_or(Rule::Word.invalid("switch table index"))?;
        let len = 1 + table.cases.len();
        budget.expanded::<usize>(len)?;
        if let Some(case) = table.cases.first() {
            Rule::Word.require(*ty == case.choice.ty, "switch choice exact type")?;
        }
        let mut targets = allocate(len, "switch successors")?;
        targets.push(self.forward_target(pc, i64::from(table.default))?);
        for case in &table.cases {
            budget.work(1)?;
            targets.push(self.forward_target(pc, i64::from(case.offset))?);
        }
        Ok((selector, targets.into_boxed_slice()))
    }
}
