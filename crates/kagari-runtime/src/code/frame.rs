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

/// Body-local destinations do not participate in transport equality.
/// Bodies without a grouped signature or mixed call result keep no table.
#[derive(Debug)]
pub(super) struct PreparedGroups {
    transport: Option<GroupTransport>,
    result_roots: Box<[(u16, u16)]>,
}

impl PreparedGroups {
    pub(super) fn prepare(groups: &Groups) -> Option<Box<Self>> {
        let transport =
            (!groups.params().is_empty() || groups.result().is_some()).then(|| GroupTransport {
                params: groups.params().into(),
                param_words: usize::from(groups.param_words()),
                result: groups.result(),
            });
        if transport.is_none() && groups.result_roots().is_empty() {
            return None;
        }
        Some(Box::new(Self {
            transport,
            result_roots: groups.result_roots().into(),
        }))
    }
}

impl PreparedFunc {
    pub(super) fn transport(&self) -> Option<&GroupTransport> {
        self.groups.as_ref()?.transport.as_ref()
    }

    pub(crate) fn group_params(&self) -> &[GroupLayout] {
        self.transport().map_or(&[], |transport| &transport.params)
    }

    pub(crate) fn group_param_words(&self) -> usize {
        self.transport()
            .map_or(0, |transport| transport.param_words)
    }

    /// Reference parameters before the grouped suffix keep their original
    /// positions. Only mixed groups still contribute a reference per group.
    pub(crate) fn ordinary_ref_params(&self) -> usize {
        let groups = self.group_params();
        if groups.first().is_some_and(|shape| shape.has_root()) {
            self.ref_param_count - groups.len()
        } else {
            self.ref_param_count
        }
    }

    /// Only mixed call destinations have an associated original root.
    pub(crate) fn result_root(&self, first: u32) -> Option<usize> {
        let roots = &self.groups.as_ref()?.result_roots;
        let index = roots
            .binary_search_by_key(&first, |&(s, _)| u32::from(s))
            .ok()?;
        Some(usize::from(roots[index].1))
    }

    pub(crate) fn group_result(&self) -> Option<GroupLayout> {
        self.transport()?.result
    }
}

/// Grouped arguments precede the original non-parameter locals. Iteration
/// and grouped locals follow them, before the shared outgoing window.
pub(super) struct FrameLayout {
    pub(super) ref_params: usize,
    pub(super) scalar_params: usize,
    inserted: usize,
    insertion: usize,
    original_base: usize,
    original_outgoing: usize,
    appended: usize,
    outgoing: usize,
}

impl FrameLayout {
    pub(super) fn new(body: &CompactFunction, facts: &BodyFacts<'_>) -> Self {
        let (refs, scalars) = body.param_counts();
        let inserted = facts
            .groups
            .map_or(0, |groups| usize::from(groups.param_words()));
        let appended = facts.iteration.map_or(0, |plan| plan.locals().len())
            + facts.groups.map_or(0, |g| g.locals().len());
        let capture_at = facts.groups.and_then(Groups::capture_at);
        let params = facts.groups.map_or(&[][..], Groups::params);
        let ref_params = if params.first().is_some_and(|shape| !shape.has_root()) {
            refs - params.len()
        } else {
            refs
        };
        Self {
            ref_params,
            scalar_params: if capture_at.is_some() {
                scalars
            } else {
                scalars + inserted
            },
            insertion: capture_at.map_or(scalars, usize::from),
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
        if local.bank == SlotBank::Scalar && usize::from(local.slot) >= self.insertion {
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
        // Mixed copies use the low and high halves of the payload for
        // destination and source reference homes. Keep the original frame
        // indices, including nonzero bases in the outgoing root window.
        let roots = |dst: u32, src: u32| dst | (src << 16);
        let (dispatch, lanes, payload) = match action {
            Action::WideField { home, offset } => (
                Dispatch::GroupField,
                [record.a(), home, u32::from(offset)],
                0,
            ),
            Action::Cell { home, width } => {
                debug_assert!(matches!(width, 2 | 3));
                (Dispatch::GroupCell, [record.a(), home, u32::from(width)], 0)
            }
            Action::RelocateStage { dst } => (
                Dispatch::Word(record.opcode()),
                [u32::from(dst), record.b(), 0],
                0,
            ),
            Action::Window { base, keep_refs } => {
                record.group_call(Some(base), None, keep_refs);
                return;
            }
            Action::WideBuffer { base, result } => {
                record.dispatch = Dispatch::GroupBuffer;
                record.group_call(base, result, true);
                return;
            }
            Action::WideLiteral { base } => (
                Dispatch::GroupArray,
                [record.a(), u32::from(base), 0],
                record.extension().bits(),
            ),
            Action::WideArray { home } => {
                let transfer = [record.a(), record.b(), home];
                match record.opcode() {
                    Opcode::ArrayRepeatRef => {
                        (Dispatch::GroupArray, [record.a(), home, record.c()], 0)
                    }
                    Opcode::ArrayGetRef => (Dispatch::GroupArrayGet, transfer, 0),
                    Opcode::ArraySetRef => (Dispatch::GroupArraySet, transfer, 0),
                    _ => unreachable!("verified grouped array"),
                }
            }
            // A mixed enum's only staged root is consumed exactly once.
            // Bit 16 identifies a scalar variant, which vacates the root.
            Action::Make {
                dst,
                tag,
                payload,
                mixed: true,
                ..
            } => (
                Dispatch::MixedMake,
                [
                    dst,
                    if payload != 0 { record.b() } else { record.a() },
                    u32::from(tag),
                ],
                record.c() | (u32::from(payload) << 16),
            ),
            // GroupMake stores the active word count in bits 0..2 and
            // selects a three-word destination with bit 2. A shorter
            // payload occupies the trailing words, with zero padding.
            Action::Make {
                dst,
                tag,
                payload,
                width,
                base,
                mixed: false,
            } => (
                Dispatch::GroupMake,
                [dst, base.map_or(record.b(), u32::from), u32::from(tag)],
                u32::from(payload) | (u32::from(width == 3) << 2),
            ),
            Action::Copy {
                dst,
                src,
                width,
                mixed: true,
            } => (
                Dispatch::MixedCopy,
                [dst, src, u32::from(width)],
                roots(record.a(), record.b()),
            ),
            Action::Copy {
                dst,
                src,
                width,
                mixed: false,
            } => (Dispatch::GroupCopy, [dst, src, u32::from(width)], 0),
            Action::Tuple {
                dst,
                width,
                mixed: true,
            } => (
                Dispatch::MixedTuple,
                [dst, record.b(), u32::from(width)],
                roots(record.c(), record.a()),
            ),
            Action::Tuple {
                dst,
                width,
                mixed: false,
            } => (Dispatch::GroupCopy, [dst, record.b(), u32::from(width)], 0),
            Action::Field { src, dst } => (Dispatch::Word(Opcode::MoveScalar), [dst, src, 0], 0),
            Action::RootField { src, dst } => (Dispatch::Word(Opcode::MoveRef), [dst, src, 0], 0),
            Action::RootPayload {
                src,
                root,
                dst,
                tag,
            } => (Dispatch::GroupRoot, [src, dst, u32::from(tag)], root),
            Action::Stage {
                offset,
                src,
                width,
                mixed: true,
            } => (
                Dispatch::MixedCopy,
                [
                    self.locals() as u32 + u32::from(offset),
                    src,
                    u32::from(width),
                ],
                roots(record.a(), record.b()),
            ),
            Action::Stage {
                offset,
                src,
                width,
                mixed: false,
            } => (
                Dispatch::GroupCopy,
                [
                    self.locals() as u32 + u32::from(offset),
                    src,
                    u32::from(width),
                ],
                0,
            ),
            Action::Tag {
                src, dst, expected, ..
            } => (
                Dispatch::GroupTag,
                [src, dst, u32::from(expected.unwrap_or_default())],
                u32::from(expected.is_some()),
            ),
            // A single word uses its nonzero offset from the tag.
            // Zero selects both words immediately after the tag.
            Action::Payload {
                src,
                dst,
                tag,
                width,
                offset,
            } => (
                Dispatch::GroupPayload,
                [src, dst, u32::from(tag)],
                if width == 1 { u32::from(offset) } else { 0 },
            ),
            Action::Call {
                split_inputs,
                managed,
                base,
                result,
                keep_refs,
            } => {
                if split_inputs {
                    record.dispatch = Dispatch::SplitDirect;
                } else if managed.is_some() {
                    record.dispatch = Dispatch::ManagedDirect;
                }
                record.group_call(
                    base,
                    result.map(|slot| u16::try_from(slot).expect("verified group destination")),
                    keep_refs,
                );
                return;
            }
            Action::ReturnEmpty { tag } => {
                (Dispatch::ReturnEmpty, [record.a(), u32::from(tag), 0], 0)
            }
            Action::Return { src, root } => {
                (Dispatch::ReturnGroup, [src, root.unwrap_or_default(), 0], 0)
            }
        };
        record.replace_action(dispatch, lanes, payload);
    }
}
