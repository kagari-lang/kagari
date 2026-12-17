//! Expand the verified group placement into scalar and root definitions.
//! Only calls and returns carry the names as a single result.

use super::{Projection, scalar_type};
use crate::{
    native::{check, scalar::ProjectionError},
    verify::{
        groups::{Action, Groups},
        operands::{Outgoing, Slot},
    },
    word::{AggregateMember, Opcode, Operands},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::{SlotType, ValueType, builtin_representation},
    jit::{EnumOp, FieldLayout, FieldShape, JitInstruction, JitSlot, Transfer},
    layout::transport::{GroupLayout, ScalarGroup},
};
use kagari_types::scalar::BuiltinType;

pub(super) fn slot(start: u32, layout: GroupLayout, root: Option<u32>) -> JitSlot {
    debug_assert_eq!(layout.has_root(), root.is_some());
    let mut next = start;
    JitSlot::Group(
        layout.types().map(|_| {
            let id = next;
            next += 1;
            id
        }),
        root,
    )
}

pub(super) fn slots(
    original: &[SlotType],
    param_count: usize,
    iteration: &[BuiltinType],
    groups: Option<&Groups>,
    cancel: &CancellationToken,
) -> Result<Option<Vec<ValueType>>, ProjectionError> {
    let params = groups.map_or(&[][..], Groups::incoming);
    let locals = groups.map_or(&[][..], Groups::locals);
    let words = groups.map_or(0, |g| usize::from(g.param_words()));
    let before = groups
        .and_then(Groups::capture_at)
        .map_or(param_count - words, usize::from);
    let (inputs, frame) = original.split_at(before);
    let mut slots = Vec::with_capacity(original.len() + words + iteration.len() + locals.len());
    let declared = |slot: &SlotType| match slot {
        SlotType::Value(ty) => scalar_type(ty),
        _ => None,
    };
    for ty in inputs.iter().map(declared) {
        check(cancel)?;
        let Some(ty) = ty else { return Ok(None) };
        slots.push(ty);
    }
    for param in params {
        check(cancel)?;
        slots.extend(
            param
                .types()
                .as_slice()
                .iter()
                .copied()
                .map(builtin_representation),
        );
    }
    let extra = iteration
        .iter()
        .chain(locals)
        .map(|&ty| Some(builtin_representation(ty)));
    for ty in frame.iter().map(declared).chain(extra) {
        check(cancel)?;
        let Some(ty) = ty else { return Ok(None) };
        slots.push(ty);
    }
    Ok(Some(slots))
}

impl Projection<'_> {
    pub(super) fn project_group(
        &mut self,
        index: usize,
        action: Action,
        block: &mut Vec<JitInstruction>,
    ) {
        let pc = self.code[index].start_pc;
        let original = &self.flow.operands.operations[index];
        let root_dst = || {
            let Some(Slot::Root(dst)) = original.write else {
                unreachable!("mixed destination")
            };
            u32::from(dst)
        };
        // The verifier proved a complete adjacent snapshot. Keep the
        // frozen SSA source and omit the physical store, as for a deferred
        // call. There is no intervening transfer or aliasing local write.
        if matches!(
            action,
            Action::Make {
                mixed: true,
                payload: 0,
                ..
            } | Action::Tuple { mixed: true, .. }
        ) {
            let Some(JitInstruction::StageRoot { src, .. }) = block.pop() else {
                unreachable!("adjacent staged field")
            };
            block.push(self.definitions.copy_staged_root(root_dst(), src));
        }
        let mut emit = |mut op| {
            self.definitions.instruction(&mut op);
            block.push(op);
        };
        match action {
            Action::WideField { home, offset } => {
                let inst = self.code[index];
                let words = ScalarGroup::Two([home, home + 1]);
                let (receiver, index, field, transfer) = match inst.operands {
                    Operands::AggregateRead {
                        receiver,
                        layout,
                        member: AggregateMember::Field(field),
                        ..
                    } => (receiver, layout, field, Transfer::ReadGroup(words)),
                    Operands::StructFieldWrite {
                        receiver,
                        layout,
                        field,
                        ..
                    } => (receiver, layout, field, Transfer::WriteGroup(words)),
                    _ => unreachable!("verified struct transfer"),
                };
                let layout = self.managed.struct_field(index, field, offset);
                emit(JitInstruction::Field {
                    pc,
                    receiver,
                    layout,
                    transfer,
                    prior: None,
                });
            }
            Action::Cell { home, width } => {
                let inst = self.code[index];
                let Operands::Ab { a: receiver, .. } = inst.operands else {
                    unreachable!("verified cell operation")
                };
                let words = match width {
                    2 => ScalarGroup::Two([home, home + 1]),
                    3 => ScalarGroup::Three([home, home + 1, home + 2]),
                    _ => unreachable!("verified scalar group width"),
                };
                if inst.opcode == Opcode::MakeCellRef {
                    emit(JitInstruction::Effect {
                        pc: pc as u32,
                        inputs: [JitSlot::Group(words, None), JitSlot::Empty, JitSlot::Empty],
                        output: JitSlot::Root(receiver),
                    });
                } else {
                    let transfer = match inst.opcode {
                        Opcode::ReadCellRef => Transfer::ReadGroup(words),
                        Opcode::WriteCellRef => Transfer::WriteGroup(words),
                        _ => unreachable!("verified cell transfer"),
                    };
                    emit(JitInstruction::Field {
                        pc,
                        receiver,
                        layout: FieldLayout {
                            refs: 0,
                            scalars: width,
                            ordinal: 0,
                            shape: FieldShape::Cell,
                        },
                        transfer,
                        prior: None,
                    });
                }
            }
            Action::Make {
                dst,
                tag,
                payload,
                mixed,
                width,
                ..
            } => {
                emit(JitInstruction::Constant {
                    dst,
                    bits: u64::from(tag),
                });
                let offset = width - payload;
                for field in 1..u32::from(offset) {
                    emit(JitInstruction::Constant {
                        dst: dst + field,
                        bits: 0,
                    });
                }
                if payload != 0 {
                    if mixed {
                        emit(JitInstruction::ClearRoot { dst: root_dst() });
                    }
                    self.project_fields(index, dst + u32::from(offset), payload, block);
                }
            }
            Action::Tuple { dst, width, .. } => self.project_fields(index, dst, width, block),
            Action::Field { dst, src } => emit(JitInstruction::Copy { dst, src }),
            Action::RootField { src, dst } => emit(JitInstruction::CopyRoot { dst, src }),
            Action::Copy {
                dst,
                src,
                width,
                mixed,
            } => {
                if mixed {
                    let Operands::Ab { a, b } = self.code[index].operands else {
                        unreachable!()
                    };
                    emit(JitInstruction::CopyRoot { dst: a, src: b });
                }
                for lane in 0..u32::from(width) {
                    emit(JitInstruction::Copy {
                        dst: dst + lane,
                        src: src + lane,
                    });
                }
            }
            Action::Stage {
                offset,
                src,
                width,
                mixed,
            } => {
                if mixed {
                    let Outgoing::Move(dst) = original.outgoing else {
                        unreachable!()
                    };
                    block.extend(
                        self.definitions
                            .stage(dst, original.reads[0].expect("verified argument")),
                    );
                }
                // Bind all values now, even if a later move overwrites the
                // local before the consumer, possibly across a block edge.
                for lane in 0..width {
                    let src = Slot::Scalar(src as u16 + lane);
                    let dst = Slot::Scalar(offset + lane);
                    block.extend(self.definitions.stage(dst, src));
                }
            }
            Action::Tag {
                src,
                dst,
                expected,
                binary,
            } => emit(JitInstruction::Enum {
                pc,
                dst,
                operation: EnumOp::PairTag {
                    binary,
                    receiver: src,
                    expected,
                },
            }),
            Action::RootPayload {
                src,
                root,
                dst,
                tag,
            } => {
                let op = JitInstruction::Enum {
                    pc,
                    dst,
                    operation: EnumOp::GroupRoot {
                        receiver: src,
                        payload: root,
                        tag,
                    },
                };
                emit(op);
            }
            Action::Payload {
                src,
                offset,
                dst,
                tag,
                width,
            } => {
                let op = JitInstruction::Enum {
                    pc,
                    dst,
                    operation: EnumOp::PairPayload {
                        offset,
                        receiver: src,
                        payload: src + u32::from(offset),
                        tag,
                    },
                };
                emit(op);
                // The guard dominates every additional field. A mismatch
                // traps at the original PC before defining any of them.
                for lane in 1..u32::from(width) {
                    emit(JitInstruction::Copy {
                        dst: dst + lane,
                        src: src + u32::from(offset) + lane,
                    });
                }
            }
            Action::Call { .. }
            | Action::RelocateStage { .. }
            | Action::Window { .. }
            | Action::WideBuffer { .. }
            | Action::ReturnEmpty { .. }
            | Action::Return { .. }
            | Action::WideArray { .. }
            | Action::WideLiteral { .. } => {
                unreachable!("handled by call and return projection")
            }
        }
    }

    fn project_fields(
        &mut self,
        index: usize,
        dst: u32,
        width: u16,
        block: &mut Vec<JitInstruction>,
    ) {
        let Outgoing::Consume { id, .. } = self.flow.operands.operations[index].outgoing else {
            unreachable!("verified constructor")
        };
        let fields = self.flow.operands.window(id).1;
        let mut lane = 0;
        for &field in fields {
            let Slot::Scalar(offset) = field else {
                continue;
            };
            block.push(
                self.definitions
                    .copy_staged_scalar(dst + u32::from(lane), offset),
            );
            lane += 1;
        }
        debug_assert_eq!(lane, width);
    }
}
