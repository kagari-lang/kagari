//! Relocate logical instructions before another independent verification.
use crate::{
    catalog::check,
    program::{CompactFunction, FuncDebugInfo, PcOrigin, SwitchTable},
    verify::{Rule, VerifyError},
    word::{DecodedInstruction, MAX_FUNCTION_WORDS, Opcode, Operands, decode_at, encode},
};
use kagari_base::cancellation::CancellationToken;
use std::collections::HashMap;

const INVALID: VerifyError = Rule::Relocation.invalid("invalid instruction edit");
const LIMIT: VerifyError = VerifyError::Limit("instruction edit");

struct Item {
    anchor: usize,
    pc: usize,
    opcode: Opcode,
    operands: Operands,
    width: usize,
    poll_origin: Option<usize>,
}

struct Label {
    item: usize,
    pc: usize,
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
    let mut labels = HashMap::new();
    let mut end = 0usize;
    let mut pc = 0;
    let mut origins = HashMap::new();
    for entry in &body.debug.origins {
        check(cancel)?;
        origins.insert(entry.pc as usize, &entry.origin);
    }
    while pc < body.words.len() {
        check(cancel)?;
        let op = decode_at(&body.words, pc).map_err(|_| INVALID)?;
        labels.try_reserve(1).map_err(|_| LIMIT)?;
        labels.insert(
            pc,
            Label {
                item: items.len(),
                pc: end,
            },
        );
        for (opcode, operands) in replace(op) {
            let opcode = opcode.select_width(operands);
            let encoded = encode(opcode, operands).map_err(|_| INVALID)?;
            let width = encoded.as_words().len();
            items.try_reserve(1).map_err(|_| LIMIT)?;
            items.push(Item {
                anchor: pc,
                pc: end,
                opcode,
                operands,
                width,
                poll_origin: op.for_loop_back_edge_origin_pc(),
            });
            end = end
                .checked_add(width)
                .filter(|end| *end <= MAX_FUNCTION_WORDS)
                .ok_or(LIMIT)?;
        }
        pc = op.next_pc;
    }
    // Preserve compact branches when they still fit. If an edit crosses a
    // short range, widen the remaining short branches together so their
    // positions can be assigned once, without iterative relaxation.
    for item in &items {
        check(cancel)?;
        if item.long_branch().is_some()
            && item.opcode != item.opcode.select_width(item.relocated(&labels, end)?)
        {
            end = widen_branches(&mut items, &mut labels, cancel)?;
            break;
        }
    }
    let mut words = Vec::new();
    words.try_reserve_exact(end).map_err(|_| LIMIT)?;
    let mut switches = Vec::new();
    let mut indices = HashMap::new();
    // Reusing a switch in multiple positions can expand one incoming table.
    // Account for copied cases against actual structured inputs and output rows.
    let cases = body
        .switches
        .iter()
        .try_fold(0usize, |n, table| n.checked_add(table.cases.len()))
        .ok_or(LIMIT)?;
    let mut expansion = cases
        .checked_add(items.len())
        .and_then(|n| n.checked_mul(32))
        .ok_or(LIMIT)?;
    let mut debug = FuncDebugInfo::default();
    for item in items {
        check(cancel)?;
        let mut args = item.relocated(&labels, end)?;
        if let (Opcode::Switch, Operands::Index { index, .. }) = (item.opcode, &mut args) {
            let table = body.switches.get(*index as usize).ok_or(INVALID)?;
            expansion = expansion.checked_sub(table.cases.len()).ok_or(LIMIT)?;
            let table = item.switch(table, &labels, end)?;
            if let Some(existing) = indices.get(&table) {
                *index = *existing;
            } else {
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
        if matches!(args, Operands::ForLoop { .. })
            && let Some(&poll) = item.poll_origin.and_then(|pc| origins.get(&pc))
        {
            debug.origins.push(PcOrigin {
                pc: (words.len() - 1) as u32,
                origin: poll.clone(),
            });
        }
    }
    labels.insert(body.words.len(), Label { item: 0, pc: end });
    for local in &body.debug.locals {
        check(cancel)?;
        let mut local = local.clone();
        let map = |pc| {
            labels
                .get(&(pc as usize))
                .map(|label| label.pc as u32)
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

fn widen_branches(
    items: &mut [Item],
    labels: &mut HashMap<usize, Label>,
    cancel: &CancellationToken,
) -> Result<usize, VerifyError> {
    let mut end = 0usize;
    for item in items.iter_mut() {
        check(cancel)?;
        if let Some(long) = item.long_branch() {
            item.opcode = long;
            item.width += 1;
        }
        item.pc = end;
        end = end
            .checked_add(item.width)
            .filter(|end| *end <= MAX_FUNCTION_WORDS)
            .ok_or(LIMIT)?;
    }
    for label in labels.values_mut() {
        check(cancel)?;
        label.pc = items.get(label.item).map_or(end, |item| item.pc);
    }
    Ok(end)
}

impl Item {
    fn long_branch(&self) -> Option<Opcode> {
        Some(match self.opcode {
            Opcode::Jump => Opcode::JumpLong,
            Opcode::JumpBack => Opcode::JumpBackLong,
            Opcode::JumpIfTrue => Opcode::JumpIfTrueLong,
            Opcode::JumpIfFalse => Opcode::JumpIfFalseLong,
            _ => return None,
        })
    }

    fn offset(
        &self,
        offset: i64,
        labels: &HashMap<usize, Label>,
        end: usize,
    ) -> Result<i64, VerifyError> {
        let target = (self.anchor as i64).checked_add(offset).ok_or(INVALID)?;
        let target = labels
            .get(&usize::try_from(target).map_err(|_| INVALID)?)
            .map(|label| label.pc)
            .filter(|pc| *pc < end)
            .ok_or(INVALID)?;
        Ok(target as i64 - self.pc as i64)
    }

    fn relocated(
        &self,
        labels: &HashMap<usize, Label>,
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
        labels: &HashMap<usize, Label>,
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
