//! Structural instruction boundaries and control-flow target admission.

use super::Checker;
use crate::{
    program::{CompactFunction, SwitchTable},
    verify::{
        Budget, Rule, VerifyError, allocate,
        flow::{ArmOrder, Switch},
        positions::InstructionStarts,
    },
    word::{DecodedInstruction, is_switch_type},
};
use kagari_exec::abi::representation::{SlotBank, SlotType};
use kagari_types::ty::TyKind;
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    iter,
    sync::Arc,
};

#[derive(Debug)]
pub(in crate::verify) struct Starts {
    pub(super) positions: InstructionStarts,
    entry_pc: usize,
}

impl Starts {
    pub(in crate::verify) fn new(positions: InstructionStarts, entry_pc: usize) -> Self {
        Self {
            positions,
            entry_pc,
        }
    }

    fn instruction(&self, pc: usize) -> Option<usize> {
        self.positions.instruction(pc).map(|i| i as usize)
    }

    pub(in crate::verify) fn contains(&self, pc: usize) -> bool {
        self.instruction(pc).is_some()
    }

    pub(in crate::verify) fn before_entry(&self, pc: usize) -> bool {
        pc < self.entry_pc
    }

    pub(super) fn forward_target(&self, pc: usize, offset: i64) -> Result<usize, VerifyError> {
        let target = self.target(pc, offset)?;
        // Back edges must use the cancellation-observing JumpBack form.
        Rule::Edge.require(offset > 0, "backward transfer requires JumpBack")?;
        Ok(target)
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
    decoded: &[DecodedInstruction],
    entry_pc: usize,
    budget: &Budget<'_>,
) -> Result<Starts, VerifyError> {
    Ok(Starts::new(
        InstructionStarts::scan(function.words.len(), decoded, budget)?,
        entry_pc,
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

/// Construct on first use. Unused tables need M2 choice checks only.
pub(super) struct Offsets {
    distinct: Vec<i32>,
    repeats: Option<Arc<ArmOrder>>,
}

impl Offsets {
    fn new(table: &SwitchTable, budget: &Budget<'_>) -> Result<Self, VerifyError> {
        let len = table
            .cases
            .len()
            .checked_add(1)
            .ok_or(VerifyError::Limit("switch arms"))?;
        let mut ids = HashMap::new();
        let mut distinct = Vec::new();
        let mut order = allocate(len, "switch arm order")?;
        for offset in iter::once(table.default).chain(table.cases.iter().map(|case| case.offset)) {
            budget.check()?;
            let id = if let Some(&id) = ids.get(&offset) {
                id
            } else {
                let id = u32::try_from(distinct.len())
                    .map_err(|_| VerifyError::Limit("switch edges"))?;
                ids.try_reserve(1)
                    .map_err(|_| VerifyError::Limit("switch offsets"))?;
                distinct
                    .try_reserve(1)
                    .map_err(|_| VerifyError::Limit("switch offsets"))?;
                ids.insert(offset, id);
                distinct.push(offset);
                id
            };
            order.push(id);
        }
        let repeats = if distinct.len() == len {
            None
        } else {
            let mut counts = allocate(distinct.len(), "switch multiplicities")?;
            counts.resize(distinct.len(), 0usize);
            for &id in &order {
                budget.check()?;
                counts[id as usize] += 1;
            }
            Some(Arc::new(ArmOrder { order, counts }))
        };
        Ok(Self { distinct, repeats })
    }
}

impl Checker<'_, '_> {
    pub(super) fn switch(
        &mut self,
        pc: usize,
        register: u32,
        index: u32,
        budget: &mut Budget<'_>,
    ) -> Result<(u32, Box<Switch>), VerifyError> {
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
        if let Some(case) = table.cases.first() {
            Rule::Word.require(*ty == case.choice.ty, "switch choice exact type")?;
        }
        self.switches
            .try_reserve(1)
            .map_err(|_| VerifyError::Limit("used switches"))?;
        let shape = match self.switches.entry(index) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(Offsets::new(table, budget)?),
        };
        budget.work(shape.distinct.len() - 1)?;
        let mut targets = allocate(shape.distinct.len(), "switch successors")?;
        for &offset in &shape.distinct {
            budget.check()?;
            targets.push(self.starts.forward_target(pc, i64::from(offset))?);
        }
        Ok((
            selector,
            Box::new(Switch {
                targets,
                repeats: shape.repeats.clone(),
            }),
        ))
    }
}
