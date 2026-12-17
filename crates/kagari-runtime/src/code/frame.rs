//! Bind verified physical homes to VM records. Compact PCs and logical
//! signatures stay with the original body, including on retained leases.

use kagari_bytecode::{
    program::{CompactFunction, DebugLocal},
    verify::groups::{Action, Groups},
    word::{
        DecodedInstruction, Opcode,
        read::{Dispatch, PreparedInstruction},
    },
};
use kagari_exec::{abi::representation::SlotBank, layout::transport::GroupLayout};

use super::{BodyFacts, PreparedFunc};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct GroupTransport {
    params: Box<[GroupLayout]>,
    result: Option<GroupLayout>,
    param_words: usize,
}

impl PreparedFunc {
    pub(crate) fn group_params(&self) -> &[GroupLayout] {
        self.transport
            .as_ref()
            .map_or(&[], |transport| &transport.params)
    }

    pub(crate) fn group_param_words(&self) -> usize {
        self.transport
            .as_ref()
            .map_or(0, |transport| transport.param_words)
    }

    pub(crate) fn group_result(&self) -> Option<GroupLayout> {
        self.transport
            .as_ref()
            .and_then(|transport| transport.result)
    }
}

/// Grouped arguments precede the original non-parameter locals. Iteration
/// and grouped locals follow them, before the shared outgoing window.
pub(super) struct FrameLayout {
    pub(super) transport: Option<Box<GroupTransport>>,
    pub(super) ref_params: usize,
    pub(super) scalar_params: usize,
    inserted: usize,
    original_base: usize,
    original_outgoing: usize,
    appended: usize,
    outgoing: usize,
}

impl FrameLayout {
    pub(super) fn new(body: &CompactFunction, facts: &BodyFacts<'_>) -> Self {
        let (refs, scalars) = body.param_counts();
        let transport = facts.groups.and_then(|groups| {
            (!groups.params().is_empty() || groups.result().is_some()).then(|| {
                Box::new(GroupTransport {
                    params: groups.params().into(),
                    param_words: usize::from(groups.param_words()),
                    result: groups.result(),
                })
            })
        });
        let inserted = transport
            .as_ref()
            .map_or(0, |transport| transport.param_words);
        let appended = facts.iteration.map_or(0, |plan| plan.locals().len())
            + facts.groups.map_or(0, |g| g.locals().len());
        Self {
            transport,
            ref_params: if inserted == 0 { refs } else { 0 },
            scalar_params: scalars + inserted,
            inserted,
            original_base: body.scalars.len() + inserted,
            original_outgoing: usize::from(body.max_out_scalars),
            appended,
            outgoing: usize::from(facts.groups.map_or(body.max_out_scalars, Groups::outgoing)),
        }
    }

    pub(super) fn locals(&self) -> usize {
        self.original_base + self.appended
    }

    pub(super) fn extent(&self) -> usize {
        self.locals() + self.outgoing
    }

    pub(super) fn relocate_debug(&self, local: &mut DebugLocal) {
        if local.bank == SlotBank::Scalar
            && usize::from(local.slot) >= self.scalar_params - self.inserted
        {
            local.slot = u16::try_from(usize::from(local.slot) + self.inserted)
                .expect("verified debug scalar");
        }
    }

    pub(super) fn relocate(&self, record: &mut PreparedInstruction, op: &DecodedInstruction) {
        if self.inserted != 0 {
            record.apply_scalar_suffix(*op);
        }
        if self.appended != 0 {
            let outgoing = self.original_base..self.original_base + self.original_outgoing;
            record.relocate_scalar_window(outgoing, self.appended);
        }
    }

    pub(super) fn project_group(&self, record: &mut PreparedInstruction, action: Action) {
        let (dispatch, lanes, payload) = match action {
            // GroupMake stores presence in bit zero and a two-word payload
            // in bit one. Only nested active values supply a grouped base.
            Action::Make {
                dst,
                tag,
                active,
                width,
                base,
            } => (
                Dispatch::GroupMake,
                [dst, base.map_or(record.b(), u32::from), u32::from(tag)],
                u32::from(active) | (u32::from(width == 3) << 1),
            ),
            Action::Copy { dst, src, width } => {
                (Dispatch::GroupCopy, [dst, src, u32::from(width)], 0)
            }
            Action::Tuple { dst, width } => {
                (Dispatch::GroupCopy, [dst, record.b(), u32::from(width)], 0)
            }
            Action::Field { src, dst } => (Dispatch::Word(Opcode::MoveScalar), [dst, src, 0], 0),
            Action::Stage { offset, src, width } => (
                Dispatch::GroupCopy,
                [
                    self.locals() as u32 + u32::from(offset),
                    src,
                    u32::from(width),
                ],
                0,
            ),
            Action::Tag { src, dst, expected } => (
                Dispatch::GroupTag,
                [src, dst, u32::from(expected.unwrap_or_default())],
                u32::from(expected.is_some()),
            ),
            // GroupPayload stores the width excluding the tag. Bit one
            // therefore selects the two-word transfer in both actions.
            Action::Payload {
                src,
                dst,
                tag,
                width,
            } => (
                Dispatch::GroupPayload,
                [src, dst, u32::from(tag)],
                u32::from(width),
            ),
            Action::Call {
                split_inputs,
                managed,
                base,
                result,
            } => {
                if split_inputs {
                    record.dispatch = Dispatch::SplitDirect;
                } else if managed.is_some() {
                    record.dispatch = Dispatch::ManagedDirect;
                }
                record.group_call(
                    base,
                    result.map(|slot| u16::try_from(slot).expect("verified group destination")),
                );
                return;
            }
            Action::Return { src } => (Dispatch::ReturnGroup, [src, 0, 0], 0),
        };
        record.replace_action(dispatch, lanes, payload);
    }
}
