//! Expand the verified group placement into ordinary scalar definitions.
//! Only calls and returns carry both names as a single result.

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
};
use kagari_types::scalar::BuiltinType;

pub(super) fn pair(tag: u32) -> JitSlot {
    JitSlot::Pair {
        tag,
        payload: tag + 1,
    }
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
    let (inputs, frame) = original.split_at(param_count - 2 * params.len());
    let mut slots =
        Vec::with_capacity(original.len() + 2 * params.len() + iteration.len() + locals.len());
    let declared = |slot: &SlotType| match slot {
        SlotType::Value(ty) => scalar_type(ty),
        _ => None,
    };
    let pairs = params.iter().flat_map(|pair| {
        [
            Some(ValueType::U64),
            Some(builtin_representation(pair.integer())),
        ]
    });
    let extra = iteration
        .iter()
        .chain(locals)
        .map(|&ty| Some(builtin_representation(ty)));
    for ty in inputs
        .iter()
        .map(declared)
        .chain(pairs)
        .chain(frame.iter().map(declared))
        .chain(extra)
    {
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
            Action::Copy { dst, src } => {
                emit(JitInstruction::Copy { dst, src });
                emit(JitInstruction::Copy {
                    dst: dst + 1,
                    src: src + 1,
                });
            }
            Action::Stage { offset, src } => {
                // Bind both values now, even if a later move overwrites the
                // local before the consumer, possibly across a block edge.
                for lane in 0..2 {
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
