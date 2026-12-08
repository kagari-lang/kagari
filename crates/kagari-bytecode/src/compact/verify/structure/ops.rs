//! Instruction admission and translation to forward-flow effects.

use super::{Checker, is_never, is_unit};
use crate::compact::{
    catalog::{callee, result::origin_import},
    program::{SlotBank, SlotType},
    verify::{
        Budget, VerifyError,
        flow::{Control, Effect, Step, Window},
        require,
    },
    word::{DecodedInstruction, Opcode, Operands, is_back_edge_offset},
};
use Opcode::{
    AddI32, AddI32Imm, AddI64, Await, CallDirect, EqI32, HostGetFieldRef, HostGetFieldScalar,
    HostSetFieldRef, HostSetFieldScalar, Jump, JumpBack, JumpBackLong, JumpIfFalse,
    JumpIfFalseLong, JumpIfTrue, JumpIfTrueLong, JumpLong, LoadConst, LoadConstWide, LoadImmI,
    LtI32, LtI64, MakeFuture, MoveRef, MoveScalar, MoveToOutRef, MoveToOutScalar, MulI32,
    MulI32Imm, Poll, ReturnRef, ReturnScalar, ReturnUnit, SubI32, SubI32Imm, SubI64, Switch, Trap,
};
use kagari_types::{
    language::binding::future_declaration,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

impl Checker<'_, '_> {
    pub(super) fn instruction(
        &mut self,
        instruction: &DecodedInstruction,
        budget: &mut Budget<'_>,
    ) -> Result<(Step, bool), VerifyError> {
        let mut effect = Effect::default();
        let mut control = Control::Next;
        let mut origin = false;
        let layout = self.layout;
        let result = &layout.function.signature.result;
        let pc = instruction.start_pc;
        let opcode = instruction.opcode;
        match (opcode, instruction.operands) {
            (LoadImmI, Operands::Imm { dst, imm }) => {
                let (local, ty) = layout.local(SlotBank::Scalar, dst)?;
                let fits = matches!(ty, SlotType::Value(ty) if matches!(ty.kind(), TyKind::Builtin(ty)
                    if ty.integer_bounds().is_some_and(|(lo, hi)| (lo..=hi).contains(&i128::from(imm)))));
                require(fits, "integer immediate does not fit destination type")?;
                effect.write = Some(local);
            }
            (LoadConst | LoadConstWide, Operands::Index { reg, index }) => {
                let value = self
                    .product
                    .module(self.owner)
                    .constants
                    .get(index as usize)
                    .ok_or(VerifyError::InvalidProduct("constant index"))?;
                require(value.is_canonical(), "typed constant payload")?;
                effect.write = Some(layout.scalar(reg, value.ty)?);
            }
            (Opcode::LoadString | Opcode::LoadStringWide, Operands::Index { reg, index }) => {
                effect.write = Some(self.load_string(reg, index)?);
            }
            (
                Opcode::MakeArrayScalar | Opcode::MakeArrayRef,
                Operands::MakeArray { dst, base, count },
            ) => {
                let bank = if opcode == Opcode::MakeArrayScalar {
                    SlotBank::Scalar
                } else {
                    SlotBank::Ref
                };
                effect = self.make_array(bank, dst, base, count as usize, budget)?;
                origin = true;
            }
            (Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef, Operands::Abc { a, b, c }) => {
                let bank = if opcode == Opcode::ArrayRepeatScalar {
                    SlotBank::Scalar
                } else {
                    SlotBank::Ref
                };
                effect = self.array_repeat(bank, a, b, c)?;
                origin = true;
            }
            (Opcode::DisplayString, Operands::Ab { a, b }) => {
                effect = self.display_string(a, b)?;
                origin = true;
            }
            (
                Opcode::StrConcatN,
                Operands::StrConcatN {
                    dst,
                    base,
                    array,
                    count,
                },
            ) => {
                effect = self.str_concat(dst, base, array, count as usize, budget)?;
                origin = true;
            }
            (Opcode::StringPartsJoin, Operands::Abc { a, b, c }) => {
                effect = self.string_parts_join(a, b, c)?;
                origin = true;
            }
            (
                Opcode::ArrayGetScalar
                | Opcode::ArrayGetRef
                | Opcode::ArraySetScalar
                | Opcode::ArraySetRef,
                Operands::Abc { a, b, c },
            ) => {
                effect = self.array_access(opcode, a, b, c)?;
                origin = true;
            }
            (opcode, Operands::Index { reg, index }) if opcode.is_static_access() => {
                effect = self.static_access(opcode, reg, index)?;
                origin = true;
            }
            (MoveRef | MoveScalar | MoveToOutRef | MoveToOutScalar, Operands::Ab { a, b }) => {
                let bank = if matches!(opcode, MoveRef | MoveToOutRef) {
                    SlotBank::Ref
                } else {
                    SlotBank::Scalar
                };
                let (source, ty) = layout.local(bank, b)?;
                effect.reads[0] = Some(source);
                if matches!(opcode, MoveToOutRef | MoveToOutScalar) {
                    effect.window = Window::Move {
                        slot: layout.window(bank, a, 1)?,
                        ty: self.type_id(ty.clone()),
                    };
                } else {
                    let (dest, expected) = layout.local(bank, a)?;
                    require(expected == ty, "move source and destination exact type")?;
                    effect.write = Some(dest);
                }
            }
            (
                AddI32 | SubI32 | MulI32 | AddI64 | SubI64 | EqI32 | LtI32 | LtI64,
                Operands::Abc { a, b, c },
            ) => {
                let input = if matches!(opcode, AddI64 | SubI64 | LtI64) {
                    BuiltinType::I64
                } else {
                    BuiltinType::I32
                };
                let output = if matches!(opcode, EqI32 | LtI32 | LtI64) {
                    BuiltinType::Bool
                } else {
                    input
                };
                effect.reads = [
                    Some(layout.scalar(b, input)?),
                    Some(layout.scalar(c, input)?),
                    None,
                ];
                effect.write = Some(layout.scalar(a, output)?);
                origin = !matches!(opcode, EqI32 | LtI32 | LtI64);
            }
            (AddI32Imm | SubI32Imm | MulI32Imm, Operands::AluImm { dst, lhs, .. }) => {
                effect.reads[0] = Some(layout.scalar(lhs, BuiltinType::I32)?);
                effect.write = Some(layout.scalar(dst, BuiltinType::I32)?);
                origin = true;
            }
            (Jump | JumpLong | JumpBack | JumpBackLong, Operands::Jump { offset }) => {
                let back = matches!(opcode, JumpBack | JumpBackLong);
                let target = self.starts.target(pc, offset)?;
                require(
                    back == is_back_edge_offset(offset),
                    "jump direction does not match opcode",
                )?;
                control = if back {
                    Control::BackEdge {
                        target,
                        fallthrough: false,
                    }
                } else {
                    Control::Jump(target)
                };
                origin = back;
            }
            (
                JumpIfTrue | JumpIfFalse | JumpIfTrueLong | JumpIfFalseLong,
                Operands::Branch { condition, offset },
            ) => {
                effect.reads[0] = Some(layout.scalar(condition, BuiltinType::Bool)?);
                control = Control::Branch(self.forward_target(pc, offset)?);
            }
            (
                Opcode::JumpIfLtI32,
                Operands::CompareBranch {
                    lhs, rhs, offset, ..
                },
            ) => {
                effect.reads[0] = Some(layout.scalar(lhs, BuiltinType::I32)?);
                effect.reads[1] = Some(layout.scalar(rhs, BuiltinType::I32)?);
                control = Control::Branch(self.forward_target(pc, offset)?);
            }
            (Opcode::JumpIfLtI32Imm, Operands::CompareBranchImm { lhs, offset, .. }) => {
                effect.reads[0] = Some(layout.scalar(lhs, BuiltinType::I32)?);
                control = Control::Branch(self.forward_target(pc, offset)?);
            }
            (
                Opcode::ForLoopI32 | Opcode::ForLoopI64,
                Operands::ForLoop {
                    index,
                    limit,
                    offset,
                    ..
                },
            ) => {
                require(
                    !layout.function.is_async && index != limit,
                    "ForLoop requires distinct synchronous index and limit slots",
                )?;
                require(offset < 0, "ForLoop requires a backward target")?;
                let ty = if opcode == Opcode::ForLoopI32 {
                    BuiltinType::I32
                } else {
                    BuiltinType::I64
                };
                let index = layout.scalar(index, ty)?;
                effect.reads[0] = Some(index);
                effect.reads[1] = Some(layout.scalar(limit, ty)?);
                effect.write = Some(index);
                control = Control::BackEdge {
                    target: self.starts.target(pc, offset)?,
                    fallthrough: true,
                };
                origin = true;
            }
            (Switch, Operands::Index { reg, index }) => {
                let (selector, targets) = self.switch(pc, reg, index, budget)?;
                effect.reads[0] = Some(selector);
                control = Control::Switch(targets);
            }
            (
                CallDirect,
                Operands::CallDirect {
                    ref_base,
                    scalar_base,
                    result,
                    target,
                },
            ) => {
                let callee = callee(
                    self.product.graph(),
                    &layout.function.identity,
                    self.owner,
                    target,
                )?;
                effect.write = layout.result_slot(
                    &callee.signature.result,
                    result,
                    "call result does not match signature",
                )?;
                effect.window = Window::Consume {
                    inputs: self.window_inputs(
                        callee.signature.params.iter(),
                        [ref_base, scalar_base],
                        budget,
                    )?,
                    mismatch: "uninitialized or mistyped call argument",
                };
                origin = true;
            }
            (
                MakeFuture,
                Operands::MakeFuture {
                    ref_base,
                    scalar_base,
                    dst,
                    target,
                },
            ) => {
                let resume = self.product.resume(&layout.function.identity, target)?;
                let (local, ty) = layout.local(SlotBank::Ref, dst)?;
                require(
                    future_payload(ty) == Some(&resume.signature.result),
                    "MakeFuture destination must be exact Future of resume result",
                )?;
                effect.write = Some(local);
                effect.window = Window::Consume {
                    inputs: self.window_inputs(
                        resume.signature.params.iter(),
                        [ref_base, scalar_base],
                        budget,
                    )?,
                    mismatch: "uninitialized or mistyped call argument",
                };
                origin = true;
            }
            (Opcode::CaptureRef | Opcode::CaptureScalar, Operands::A { .. })
                if self.starts.before_entry(pc) => {}
            (
                Opcode::MakeClosure,
                Operands::MakeClosure {
                    ref_base,
                    scalar_base,
                    dst,
                    target,
                },
            ) => {
                effect = self.make_closure(dst, target, [ref_base, scalar_base], budget)?;
                origin = true;
            }
            (
                Opcode::CallClosure,
                Operands::CallClosure {
                    receiver,
                    ref_base,
                    scalar_base,
                    result,
                },
            ) => {
                effect = self.call_closure(receiver, result, [ref_base, scalar_base], budget)?;
                origin = true;
            }
            (
                Opcode::MakeCellScalar
                | Opcode::MakeCellRef
                | Opcode::ReadCellScalar
                | Opcode::ReadCellRef
                | Opcode::WriteCellScalar
                | Opcode::WriteCellRef,
                Operands::Ab { a, b },
            ) => {
                effect = self.cell_access(opcode, a, b)?;
                origin = true;
            }
            (Await, Operands::Await { future, result }) => {
                require(
                    layout.function.is_async,
                    "Await outside an async resume body",
                )?;
                let (local, ty) = layout.local(SlotBank::Ref, future)?;
                let payload = future_payload(ty).ok_or(VerifyError::InvalidProduct(
                    "Await operand must be exact Future",
                ))?;
                effect.reads[0] = Some(local);
                effect.write = layout.result_slot(
                    payload,
                    result,
                    "Await result does not match Future payload",
                )?;
                effect.window = Window::Clean("dirty outgoing window at Await");
                origin = true;
            }
            (
                HostGetFieldScalar | HostGetFieldRef | HostSetFieldScalar | HostSetFieldRef,
                Operands::Field {
                    receiver,
                    value,
                    field,
                },
            ) => {
                let bank = if matches!(opcode, HostGetFieldScalar | HostSetFieldScalar) {
                    SlotBank::Scalar
                } else {
                    SlotBank::Ref
                };
                let write_field = matches!(opcode, HostSetFieldScalar | HostSetFieldRef);
                let (id, field) = self.product.field(self.owner, field, budget)?;
                require(
                    field.host_policy.is_some_and(|policy| policy.readable)
                        && (!write_field || field.mutable)
                        && field
                            .visibility
                            .allows(id.owner().module(), layout.function.identity.module()),
                    "host field access",
                )?;
                let (local, ty) = layout.local(SlotBank::Ref, receiver)?;
                require(
                    matches!(ty, SlotType::Value(ty) if matches!(ty.kind(), TyKind::Host(owner) if owner == id.owner())),
                    "host field receiver exact type",
                )?;
                effect.reads[0] = Some(local);
                let value = layout.value(bank, value, &field.ty)?;
                if write_field {
                    effect.reads[1] = Some(value);
                } else {
                    effect.write = Some(value);
                }
                origin = true;
            }
            (
                Opcode::MakeStruct | Opcode::MakeEnum | Opcode::MakeResultErr,
                Operands::Construct {
                    ref_base,
                    scalar_base,
                    dst,
                    layout,
                    variant,
                },
            ) => {
                require(
                    !self.layout.function.is_async,
                    "aggregate operation outside synchronous body",
                )?;
                effect = self.construct(
                    opcode,
                    dst,
                    layout,
                    variant,
                    [ref_base, scalar_base],
                    budget,
                )?;
                origin = true;
            }
            (
                Opcode::MakeErrResidual | Opcode::ForwardErrOrigin,
                Operands::ResultOrigin {
                    dst,
                    original,
                    replacement,
                    import,
                },
            ) => {
                require(
                    !layout.function.is_async,
                    "Result origin transfer outside synchronous body",
                )?;
                let native = origin_import(self.product.module(self.owner), opcode, import)?;
                let [from, to] = native.signature.params.as_slice() else {
                    return Err(VerifyError::InvalidProduct("Result origin signature arity"));
                };
                effect.reads[0] = Some(layout.value(SlotBank::Ref, original, from)?);
                effect.reads[1] = Some(layout.value(SlotBank::Ref, replacement, to)?);
                effect.write = Some(layout.value(SlotBank::Ref, dst, &native.signature.result)?);
                origin = true;
            }
            (
                Opcode::SetStructFieldScalar | Opcode::SetStructFieldRef,
                Operands::StructFieldWrite {
                    receiver,
                    src,
                    layout,
                    field,
                },
            ) => {
                effect = self.struct_field_write(opcode, receiver, src, layout, field)?;
                origin = true;
            }
            (
                _,
                Operands::AggregateRead {
                    receiver,
                    dst,
                    layout,
                    member,
                },
            ) => {
                require(
                    !self.layout.function.is_async,
                    "aggregate operation outside synchronous body",
                )?;
                effect = self.aggregate_read(opcode, receiver, dst, layout, member)?;
                origin = true;
            }
            (
                Opcode::MakeInterface,
                Operands::MakeInterface {
                    dst,
                    receiver,
                    table,
                },
            ) => {
                effect = self.make_interface(dst, receiver, table)?;
                origin = true;
            }
            (
                Opcode::CallInterface,
                Operands::CallInterface {
                    receiver,
                    ref_base,
                    scalar_base,
                    result,
                    contract,
                },
            ) => {
                effect = self.call_interface(
                    receiver,
                    [ref_base, scalar_base],
                    result,
                    contract,
                    budget,
                )?;
                origin = true;
            }
            (ReturnUnit, Operands::None) => {
                require(is_unit(result), "return does not match signature")?;
                control = Control::Stop;
                origin = true;
            }
            (ReturnRef | ReturnScalar, Operands::A { a }) => {
                require(
                    !is_unit(result) && !is_never(result),
                    "return does not match signature",
                )?;
                let bank = if opcode == ReturnRef {
                    SlotBank::Ref
                } else {
                    SlotBank::Scalar
                };
                effect.reads[0] = Some(layout.value(bank, a, result)?);
                control = Control::Stop;
                origin = true;
            }
            (Poll, Operands::None) => origin = true,
            (Trap, Operands::None) => {
                control = Control::Stop;
                origin = true;
            }
            _ => {
                return Err(VerifyError::InvalidProduct(
                    "unsupported compact instruction",
                ));
            }
        }
        // Even a conditional back edge may park, so every arrival must be clean.
        if matches!(control, Control::BackEdge { .. }) {
            effect.window = Window::Clean("dirty outgoing window at back edge");
        }
        Ok((
            Step {
                effect,
                control,
                watch: 0,
            },
            origin,
        ))
    }

    fn static_access(&self, opcode: Opcode, reg: u32, index: u32) -> Result<Effect, VerifyError> {
        let slot = self
            .product
            .module(self.owner)
            .statics
            .get(index as usize)
            .ok_or(VerifyError::InvalidProduct("static descriptor index"))?;
        let bank = if matches!(opcode, Opcode::LoadStaticRef | Opcode::StoreStaticRef) {
            SlotBank::Ref
        } else {
            SlotBank::Scalar
        };
        let local = self.layout.value(bank, reg, &slot.contract.ty)?;
        let mut effect = Effect {
            window: Window::Clean("dirty outgoing window at static access"),
            ..Effect::default()
        };
        if matches!(opcode, Opcode::StoreStaticScalar | Opcode::StoreStaticRef) {
            require(slot.contract.mutable, "store to immutable static")?;
            effect.reads[0] = Some(local);
        } else {
            effect.write = Some(local);
        }
        Ok(effect)
    }
}

fn future_payload(slot: &SlotType) -> Option<&Ty> {
    let SlotType::Value(value) = slot else {
        return None;
    };
    match value.kind() {
        TyKind::NativeObject(nominal)
            if nominal.declaration == future_declaration()
                && nominal.associated_types.is_empty() =>
        {
            nominal.single_argument()
        }
        _ => None,
    }
}
