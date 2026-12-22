//! Translate a complete adjacent outgoing snapshot to its physical banks.
//! The verified source order is unchanged. Destination ordinals follow the
//! declaration, independently of the order in which moves appear.

use super::{Frame, Site};
use crate::{
    verify::{
        flow::VerifiedFlow,
        layout::{InlineField, StoredField, StructStorage},
        operands::{Outgoing, Slot},
    },
    word::{DecodedInstruction, Opcode, Operands},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::representation::SlotBank,
    layout::transport::{GroupLayout, WideEnum},
};
use std::ops::Range;

pub(super) enum Snapshot<'a> {
    Suffix(u16),
    Buffer(WideEnum),
    Struct(&'a StructStorage),
}

impl Frame {
    // Each grouped argument consumes exactly one reaching stage in this
    // block. A split snapshot or intervening operation keeps the old ABI.
    pub(super) fn stage(
        &mut self,
        flow: &VerifiedFlow,
        code: &[DecodedInstruction],
        block: Range<usize>,
        params: usize,
        snapshot: Snapshot<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let call = block.end;
        let Outgoing::Consume { id, .. } = flow.operands.operations[call].outgoing else {
            return Ok(());
        };
        let (window, _) = flow.operands.window(id);
        let [refs, scalars] = window.counts.map(usize::from);
        let Some(start) = call
            .checked_sub(refs + scalars)
            .filter(|&s| s >= block.start)
        else {
            return Ok(());
        };
        let [ref_base, scalar_base] = window.bases.map(u32::from);
        let mut moves = vec![usize::MAX; refs + scalars];
        let mut offset = 0;
        let mut root_start = 0;
        for i in start..call {
            cancel.check()?;
            let Operands::Ab { a, .. } = code[i].operands else {
                return Ok(());
            };
            let index = match code[i].opcode {
                Opcode::MoveToOutRef if (a.wrapping_sub(ref_base) as usize) < refs => {
                    let Outgoing::Move(Slot::Root(slot)) = flow.operands.operations[i].outgoing
                    else {
                        return Ok(());
                    };
                    let relative = (a - ref_base) as usize;
                    root_start = usize::from(slot) - relative;
                    relative
                }
                Opcode::MoveToOutScalar if (a.wrapping_sub(scalar_base) as usize) < scalars => {
                    let Outgoing::Move(Slot::Scalar(slot)) = flow.operands.operations[i].outgoing
                    else {
                        return Ok(());
                    };
                    let relative = (a - scalar_base) as usize;
                    offset = usize::from(slot) - relative;
                    refs + relative
                }
                _ => return Ok(()),
            };
            if moves[index] != usize::MAX {
                return Ok(());
            }
            moves[index] = i;
        }
        let source = |ordinal: usize| {
            let Operands::Ab { b, .. } = code[ordinal].operands else {
                unreachable!("verified move")
            };
            self.shapes.get(b as usize).copied().flatten()
        };
        let grouped = |offset| Site {
            value: params,
            offset,
            ..Default::default()
        };
        let (retained_roots, next) = if let Snapshot::Struct(storage) = snapshot {
            // Validate the entire declaration before changing a single site.
            // A banked field keeps its local source, only the destination moves.
            let order = || {
                let mut roots = moves[..refs].iter();
                let mut scalars = moves[refs..].iter();
                storage.fields.iter().map(move |&field| {
                    let from = match field {
                        StoredField::Bank(SlotBank::Scalar, _) => scalars.next(),
                        _ => roots.next(),
                    };
                    (*from.expect("verified field window"), field)
                })
            };
            for (i, field) in order() {
                cancel.check()?;
                if let StoredField::Inline { layout, .. } = field {
                    let InlineField::Enum(layout) = layout else {
                        return Ok(());
                    };
                    if source(i) != Some(GroupLayout::Enum(layout)) {
                        return Ok(());
                    }
                }
            }
            for (i, field) in order() {
                cancel.check()?;
                let site = match field {
                    StoredField::Inline { offset: word, .. } => grouped(offset + word),
                    StoredField::Bank(bank, word) => {
                        let start = match bank {
                            SlotBank::Ref => root_start,
                            SlotBank::Scalar => offset,
                        };
                        Site {
                            arguments: params,
                            window_start: start + word,
                            ..Default::default()
                        }
                    }
                };
                self.sites.insert(i, site);
            }
            (storage.counts[0], offset + storage.counts[1])
        } else {
            let prefix = match snapshot {
                Snapshot::Suffix(prefix) => usize::from(prefix),
                Snapshot::Buffer(_) => 1,
                Snapshot::Struct(_) => unreachable!(),
            };
            let mut retained = prefix;
            let mut next = offset + scalars;
            for &ordinal in &moves[prefix..refs] {
                cancel.check()?;
                let Some(shape) = source(ordinal) else {
                    return Ok(());
                };
                if let Snapshot::Buffer(layout) = snapshot
                    && shape != GroupLayout::Enum(layout)
                {
                    return Ok(());
                }
                if shape.has_root() {
                    retained = refs;
                }
            }
            for &ordinal in &moves[prefix..refs] {
                cancel.check()?;
                self.sites.insert(ordinal, grouped(next));
                next += source(ordinal).expect("checked argument").width();
            }
            (retained, next)
        };
        let site = self.sites.entry(call).or_default();
        site.retained_roots = retained_roots as u16;
        site.arguments = params;
        site.window_start = offset;
        site.offset = next;
        Ok(())
    }
}
