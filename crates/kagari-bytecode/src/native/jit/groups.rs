//! Expand the verified group placement into ordinary scalar definitions.
//! Only calls and returns carry the names as a single result.

use super::{Projection, scalar_type};
use crate::{
    native::{check, scalar::ProjectionError},
    verify::{
        groups::{Action, Groups},
        operands::{Outgoing, Slot},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::{SlotType, ValueType, builtin_representation},
    jit::{EnumOp, JitInstruction, JitSlot, NativeEffect},
    layout::transport::GroupLayout,
};
use kagari_types::scalar::BuiltinType;

pub(super) fn slot(start: u32, layout: GroupLayout) -> JitSlot {
    let mut next = start;
    JitSlot::Group(layout.types().map(|_| {
        let id = next;
        next += 1;
        id
    }))
}

pub(super) fn slots(
    original: &[SlotType],
    param_count: usize,
    iteration: &[BuiltinType],
    groups: Option<&Groups>,
    cancel: &CancellationToken,
) -> Result<Option<Vec<ValueType>>, ProjectionError> {
    let params = groups.map_or(&[][..], Groups::params);
    let locals = groups.map_or(&[][..], Groups::locals);
    let words = groups.map_or(0, |g| usize::from(g.param_words()));
    let (inputs, frame) = original.split_at(param_count - words);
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
    ) -> NativeEffect {
        let pc = self.code[index].start_pc;
        let mut emit = |mut op| {
            self.definitions.instruction(&mut op);
            block.push(op);
        };
        match action {
            Action::Make { dst, tag, active } => {
                emit(JitInstruction::Constant {
                    dst,
                    bits: u64::from(tag),
                });
                let dst = dst + 1;
                if active {
                    let Outgoing::Consume { id, .. } =
                        self.flow.operands.operations[index].outgoing
                    else {
                        unreachable!("verified group constructor")
                    };
                    let [Slot::Scalar(offset)] = self.flow.operands.window(id).1 else {
                        unreachable!("verified group payload")
                    };
                    block.push(self.definitions.copy_staged_scalar(dst, *offset));
                } else {
                    emit(JitInstruction::Constant { dst, bits: 0 });
                }
            }
            Action::Tuple { dst, width } => {
                let Outgoing::Consume { id, .. } = self.flow.operands.operations[index].outgoing
                else {
                    unreachable!("verified tuple constructor")
                };
                let fields = self.flow.operands.window(id).1;
                debug_assert_eq!(fields.len(), usize::from(width));
                for (lane, &field) in fields.iter().enumerate() {
                    let Slot::Scalar(offset) = field else {
                        unreachable!("verified scalar field")
                    };
                    block.push(
                        self.definitions
                            .copy_staged_scalar(dst + lane as u32, offset),
                    );
                }
            }
            Action::Field { dst, src } => emit(JitInstruction::Copy { dst, src }),
            Action::Copy { dst, src, width } => {
                for lane in 0..u32::from(width) {
                    emit(JitInstruction::Copy {
                        dst: dst + lane,
                        src: src + lane,
                    });
                }
            }
            Action::Stage { offset, src, width } => {
                // Bind all values now, even if a later move overwrites the
                // local before the consumer, possibly across a block edge.
                for lane in 0..width {
                    let src = Slot::Scalar(src as u16 + lane);
                    let dst = Slot::Scalar(offset + lane);
                    block.extend(self.definitions.stage(dst, src));
                }
            }
            Action::Tag { src, dst, expected } => emit(JitInstruction::Enum {
                pc,
                dst,
                operation: EnumOp::PairTag {
                    receiver: src,
                    expected,
                },
            }),
            Action::Payload { src, dst, tag } => {
                let op = JitInstruction::Enum {
                    pc,
                    dst,
                    operation: EnumOp::PairPayload {
                        receiver: src,
                        payload: src + 1,
                        tag,
                    },
                };
                let effect = op.effect();
                emit(op);
                return effect;
            }
            Action::Call { .. } | Action::Return { .. } => {
                unreachable!("handled by call and return projection")
            }
        }
        NativeEffect::Local
    }
}
