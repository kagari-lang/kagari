//! Resolve the sealed declaring body's operands. Only a live object can
//! supply the final address and only until the next Runtime transition.

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    heap::ArrayKind,
    jit::{FieldLayout, JitInstruction, Transfer},
};
use kagari_types::{scalar::BuiltinType, ty::TyKind};
use std::collections::{HashMap, hash_map::Entry};

use super::ProjectionError;
use crate::{
    program::{CompactFunction, SlotBank},
    verify::layout::{ModuleLayout, TailPlan},
    word::{AggregateMember, DecodedInstruction, Opcode, Operands},
};

pub(super) struct Layouts<'a> {
    module: &'a ModuleLayout,
    function: &'a CompactFunction,
    tuples: HashMap<u32, TailPlan>,
}

impl<'a> Layouts<'a> {
    pub(super) fn new(module: &'a ModuleLayout, function: &'a CompactFunction) -> Self {
        Self {
            module,
            function,
            tuples: HashMap::new(),
        }
    }

    pub(super) fn project(
        &mut self,
        op: DecodedInstruction,
        cancel: &CancellationToken,
    ) -> Result<Option<JitInstruction>, ProjectionError> {
        if !cfg!(all(target_pointer_width = "64", target_endian = "little")) {
            return Ok(None);
        }
        // Runtime's storage check rejects Host proxies and descends into
        // tuple fields. Only closed ordinary carriers whose representation
        // excludes both can use an unbarriered edge store. Keep the full
        // Runtime route, including fault order, for all other writes.
        let source = match (op.opcode, op.operands) {
            (Opcode::SetStructFieldRef, Operands::StructFieldWrite { src, .. })
            | (Opcode::ArraySetRef, Operands::Abc { c: src, .. }) => Some(src),
            _ => None,
        };
        if let Some(src) = source
            && !matches!(
                self.function.refs[src as usize].semantic_type().kind(),
                TyKind::Struct(_)
                    | TyKind::Array(_)
                    | TyKind::Builtin(BuiltinType::String)
                    | TyKind::Enum(_)
            )
        {
            return Ok(None);
        }
        let pc = op.start_pc;
        Ok(match (op.opcode, op.operands) {
            (
                opcode @ (Opcode::ArrayGetRef
                | Opcode::ArrayGetScalar
                | Opcode::ArraySetScalar
                | Opcode::ArraySetRef),
                Operands::Abc {
                    a: receiver,
                    b: index,
                    c: local,
                },
            ) => {
                let element = self.function.refs[receiver as usize]
                    .array_element()
                    .expect("verified array");
                let kind = ArrayKind::for_element(element);
                if kind == ArrayKind::Never {
                    return Ok(None);
                }
                let transfer = match opcode {
                    Opcode::ArraySetRef => Transfer::WriteRoot(local),
                    Opcode::ArrayGetRef => Transfer::ReadRoot(local),
                    Opcode::ArrayGetScalar => Transfer::ReadScalar(local),
                    _ => Transfer::WriteScalar(local),
                };
                Some(JitInstruction::Array {
                    pc,
                    receiver,
                    index,
                    kind,
                    transfer,
                })
            }
            (
                Opcode::GetStructFieldScalar | Opcode::GetStructFieldRef,
                Operands::AggregateRead {
                    receiver,
                    dst,
                    layout,
                    member: AggregateMember::Field(field),
                },
            ) => access(
                pc,
                receiver,
                &self.module.structures[layout as usize],
                field,
                dst,
                false,
                false,
            ),
            (
                Opcode::SetStructFieldScalar | Opcode::SetStructFieldRef,
                Operands::StructFieldWrite {
                    receiver,
                    src,
                    layout,
                    field,
                },
            ) => access(
                pc,
                receiver,
                &self.module.structures[layout as usize],
                field,
                src,
                false,
                true,
            ),
            (
                Opcode::GetTupleFieldScalar | Opcode::GetTupleFieldRef,
                Operands::TupleField {
                    receiver,
                    dst,
                    field,
                },
            ) => {
                let tail = match self.tuples.entry(receiver) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let TyKind::Tuple(fields) =
                            self.function.refs[receiver as usize].semantic_type().kind()
                        else {
                            return Ok(None);
                        };
                        entry.insert(
                            TailPlan::new(fields.iter(), cancel)
                                .map_err(|_| ProjectionError::Cancelled)?,
                        )
                    }
                };
                access(pc, receiver, tail, field, dst, true, false)
            }
            _ => None,
        })
    }
}

fn access(
    pc: usize,
    receiver: u32,
    tail: &TailPlan,
    field: u32,
    local: u32,
    tuple: bool,
    write: bool,
) -> Option<JitInstruction> {
    let (bank, ordinal) = tail.field(field)?;
    let transfer = match (bank, write) {
        (SlotBank::Ref, true) => Transfer::WriteRoot(local),
        (SlotBank::Ref, false) => Transfer::ReadRoot(local),
        (SlotBank::Scalar, false) => Transfer::ReadScalar(local),
        (SlotBank::Scalar, true) => Transfer::WriteScalar(local),
    };
    let layout = FieldLayout {
        refs: tail.counts[0].try_into().ok()?,
        scalars: tail.counts[1].try_into().ok()?,
        ordinal: ordinal.try_into().ok()?,
        tuple,
    };
    Some(JitInstruction::Field {
        pc,
        receiver,
        layout,
        transfer,
    })
}
