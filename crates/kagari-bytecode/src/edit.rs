//! Relocate logical instructions before another independent verification.
use crate::{
    catalog::check,
    program::{CompactFunction, FuncDebugInfo, PcOrigin, SwitchTable},
    verify::{Rule, VerifyError},
    word::{DecodedInstruction, Opcode, Operands, decode_at, encode},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::decode_limits::{MAX_INSTRUCTIONS, MAX_TABLE_RECORDS};
use std::collections::HashMap;

const INVALID: VerifyError = Rule::Relocation.invalid("invalid instruction edit");
const LIMIT: VerifyError = VerifyError::Limit("instruction edit");

struct Item {
    anchor: usize,
    pc: usize,
    opcode: Opcode,
    operands: Operands,
    width: usize,
}

/// Replace each instruction with a sequence, visiting it once. Displacements
/// in the replacement refer to the old instruction start. Incoming edges
/// enter the first replacement. A removed instruction falls through to its
/// successor. Removing a targeted suffix is an error.
///
/// The function stays unchanged on failure. Verify the entire program before
/// executing or publishing it. An edit invalidates attached source text.
pub fn rewrite(
    body: &mut CompactFunction,
    cancel: &CancellationToken,
    mut replace: impl FnMut(DecodedInstruction) -> Vec<(Opcode, Operands)>,
) -> Result<(), VerifyError> {
    let mut items = Vec::new();
    let mut anchors = Vec::new();
    let mut pc = 0;
    let mut origins = HashMap::new();
    for entry in &body.debug.origins {
        check(cancel)?;
        origins.insert(entry.pc as usize, &entry.origin);
    }
    while pc < body.words.len() {
        check(cancel)?;
        let op = decode_at(&body.words, pc).map_err(|_| INVALID)?;
        anchors.push((pc, items.len(), op.for_loop_back_edge_origin_pc()));
        if anchors.len() > MAX_INSTRUCTIONS {
            return Err(LIMIT);
        }
        for (opcode, operands) in replace(op) {
            if items.len() >= MAX_INSTRUCTIONS {
                return Err(LIMIT);
            }
            let encoded = encode(opcode, operands).map_err(|_| INVALID)?;
            let width = encoded.as_words().len();
            let opcode = decode_at(encoded.as_words(), 0)
                .map_err(|_| INVALID)?
                .opcode;
            items.push(Item {
                anchor: pc,
                pc: 0,
                opcode,
                operands,
                width,
            });
        }
        pc = op.next_pc;
    }
    let mut labels = HashMap::new();
    let mut work = MAX_INSTRUCTIONS * 32;
    // Only widening is allowed during relaxation. Once long, a branch
    // cannot shrink or change any other branch's direction.
    let end = loop {
        work = work.checked_sub(anchors.len() + items.len()).ok_or(LIMIT)?;
        let mut next = 0;
        for item in &mut items {
            check(cancel)?;
            item.pc = next;
            next += item.width;
        }
        if next > MAX_INSTRUCTIONS {
            return Err(LIMIT);
        }
        for &(anchor, index, _) in &anchors {
            labels.insert(anchor, items.get(index).map_or(next, |item| item.pc));
        }
        let mut changed = false;
        for item in &mut items {
            check(cancel)?;
            let args = item.relocated(&labels, next)?;
            let width = encode(item.opcode, args)
                .map_err(|_| INVALID)?
                .as_words()
                .len();
            if width > item.width {
                item.width = width;
                changed = true;
            }
        }
        if !changed {
            break next;
        }
    };
    let mut words = Vec::with_capacity(end);
    let mut switches = Vec::new();
    let mut indices = HashMap::new();
    let mut cases = MAX_TABLE_RECORDS;
    let mut debug = FuncDebugInfo::default();
    for item in items {
        check(cancel)?;
        let mut args = item.relocated(&labels, end)?;
        if let (Opcode::Switch, Operands::Index { index, .. }) = (item.opcode, &mut args) {
            let table = body.switches.get(*index as usize).ok_or(INVALID)?;
            work = work.checked_sub(table.cases.len()).ok_or(LIMIT)?;
            let table = item.switch(table, &labels, end)?;
            if let Some(existing) = indices.get(&table) {
                *index = *existing;
            } else {
                cases = cases.checked_sub(table.cases.len()).ok_or(LIMIT)?;
                if switches.len() >= u16::MAX as usize {
                    return Err(LIMIT);
                }
                *index = switches.len() as u32;
                indices.insert(table.clone(), *index);
                switches.push(table);
            }
        }
        let encoded = encode(item.opcode, args).map_err(|_| INVALID)?;
        if words.len() != item.pc || encoded.as_words().len() != item.width {
            return Err(INVALID);
        }
        words.extend_from_slice(encoded.as_words());
        // F6 locations are sparse. Capture declarations have no executable
        // position, and the taken poll has its own optional source span.
        if origins.is_empty() || matches!(item.opcode, Opcode::CaptureRef | Opcode::CaptureScalar) {
            continue;
        }
        if let Some(&origin) = origins.get(&item.anchor) {
            debug.origins.push(PcOrigin {
                pc: item.pc as u32,
                origin: origin.clone(),
            });
        }
        if matches!(args, Operands::ForLoop { .. }) {
            let index = anchors
                .binary_search_by_key(&item.anchor, |row| row.0)
                .map_err(|_| INVALID)?;
            if let Some(&poll) = anchors[index].2.and_then(|pc| origins.get(&pc)) {
                debug.origins.push(PcOrigin {
                    pc: (words.len() - 1) as u32,
                    origin: poll.clone(),
                });
            }
        }
    }
    labels.insert(body.words.len(), end);
    for local in &body.debug.locals {
        check(cancel)?;
        let mut local = local.clone();
        let map = |pc| {
            labels
                .get(&(pc as usize))
                .map(|value| *value as u32)
                .ok_or(INVALID)
        };
        local.pcs = map(local.pcs.start)?..map(local.pcs.end)?;
        if !local.pcs.is_empty() {
            debug.locals.push(local);
        }
    }
    body.words = words;
    body.switches = switches;
    body.debug = debug;
    Ok(())
}

impl Item {
    fn offset(
        &self,
        offset: i64,
        labels: &HashMap<usize, usize>,
        end: usize,
    ) -> Result<i64, VerifyError> {
        let target = (self.anchor as i64).checked_add(offset).ok_or(INVALID)?;
        let target = labels
            .get(&usize::try_from(target).map_err(|_| INVALID)?)
            .filter(|pc| **pc < end)
            .ok_or(INVALID)?;
        Ok(*target as i64 - self.pc as i64)
    }

    fn relocated(
        &self,
        labels: &HashMap<usize, usize>,
        end: usize,
    ) -> Result<Operands, VerifyError> {
        let mut args = self.operands;
        match &mut args {
            Operands::Branch { offset, .. }
            | Operands::Jump { offset }
            | Operands::CompareBranch { offset, .. }
            | Operands::CompareBranchImm { offset, .. }
            | Operands::ForLoop { offset, .. } => {
                *offset = self.offset(*offset, labels, end)?;
            }
            _ => {}
        }
        Ok(args)
    }

    fn switch(
        &self,
        table: &SwitchTable,
        labels: &HashMap<usize, usize>,
        end: usize,
    ) -> Result<SwitchTable, VerifyError> {
        let mut table = table.clone();
        for offset in table
            .cases
            .iter_mut()
            .map(|case| &mut case.offset)
            .chain([&mut table.default])
        {
            *offset =
                i32::try_from(self.offset(i64::from(*offset), labels, end)?).map_err(|_| LIMIT)?;
        }
        Ok(table)
    }
}
