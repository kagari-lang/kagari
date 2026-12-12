//! Instruction admission and translation to forward-flow effects.

use super::{Checker, is_never, is_unit};
use crate::{
    catalog::{callee, helper, ordinary_native, result::origin_import},
    program::{SlotBank, SlotType},
    verify::{
        Budget, VerifyError,
        flow::{Control, Effect, Step, Window},
        require,
    },
    word::{
        DecodedInstruction, Opcode, Operands, formatting::BuiltinFormat, hashing::HashInput,
        is_back_edge_offset,
    },
};
use Opcode::{
    AddI32, AddI32Imm, AddI64, Await, CallDirect, EqI32, HostGetFieldRef, HostGetFieldScalar,
    HostSetFieldRef, HostSetFieldScalar, Jump, JumpBack, JumpBackLong, JumpIfFalse,
    JumpIfFalseLong, JumpIfTrue, JumpIfTrueLong, JumpLong, LoadConst, LoadConstWide, LoadImmI,
    LtI32, LtI64, MakeFuture, MoveRef, MoveScalar, MoveToOutRef, MoveToOutScalar, MulI32,
    MulI32Imm, ReturnRef, ReturnScalar, ReturnUnit, SubI32, SubI32Imm, SubI64, Switch, Trap,
};
use kagari_base::identity::DefinitionKind;
use kagari_exec::{
    declarations::native::NativeStorageLayout, exec_types::GeneratedEntry,
    operations::object_identity_type,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

impl Checker<'_, '_> {
    pub(super) fn instruction(
        &mut self,
        instruction: &DecodedInstruction,
        next: Option<Opcode>,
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
                effect = self.array_repeat(bank, a, b, c, budget)?;
                origin = true;
            }
            (Opcode::DisplayString, Operands::Ab { a, b }) => {
                effect = self.format_builtin(
                    a,
                    b,
                    BuiltinFormat {
                        ty: BuiltinType::String,
                        debug: false,
                    },
                )?;
                origin = true;
            }
            (Opcode::FormatBuiltin, Operands::Abc { a, b, c }) => {
                let format = BuiltinFormat::decode(c).ok_or(VerifyError::InvalidProduct(
                    "invalid builtin formatting mode",
                ))?;
                effect = self.format_builtin(a, b, format)?;
                origin = true;
            }
            (Opcode::HashValue, Operands::Abc { a, b, c }) => {
                let mode = HashInput::decode(c)
                    .ok_or(VerifyError::InvalidProduct("invalid compact hash mode"))?;
                let source = match mode {
                    HashInput::Scalar(ty) => layout.scalar(b, ty)?,
                    HashInput::String => {
                        layout.value(SlotBank::Ref, b, &Ty::builtin(BuiltinType::String))?
                    }
                    HashInput::Tuple => {
                        let (local, ty) = layout.local(SlotBank::Ref, b)?;
                        let SlotType::Value(ty) = ty else {
                            return Err(VerifyError::InvalidProduct("compact hash tuple type"));
                        };
                        let parts = HashInput::tuple_parts(ty)
                            .ok_or(VerifyError::InvalidProduct("compact hash tuple type"))?;
                        budget.work(parts)?;
                        local
                    }
                };
                effect.reads[0] = Some(source);
                effect.write = Some(layout.scalar(a, BuiltinType::I64)?);
                origin = true;
            }
            (Opcode::StringEq | Opcode::StringNotEq, Operands::Abc { a, b, c }) => {
                let string = Ty::builtin(BuiltinType::String);
                effect.reads = [
                    Some(layout.value(SlotBank::Ref, b, &string)?),
                    Some(layout.value(SlotBank::Ref, c, &string)?),
                    None,
                ];
                effect.write = Some(layout.scalar(a, BuiltinType::Bool)?);
                origin = true;
            }
            (Opcode::IdentityEq | Opcode::IdentityNotEq, Operands::Abc { a, b, c }) => {
                let reference = |slot| -> Result<u32, VerifyError> {
                    let (local, ty) = layout.local(SlotBank::Ref, slot)?;
                    require(
                        matches!(ty, SlotType::Value(ty) if object_identity_type(ty)),
                        "identity comparison requires object references",
                    )?;
                    Ok(local)
                };
                effect.reads = [Some(reference(b)?), Some(reference(c)?), None];
                effect.write = Some(layout.scalar(a, BuiltinType::Bool)?);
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
            (Opcode::NumericBinaryImm, Operands::NumericImm { dst, lhs, imm, op }) => {
                let contract = op
                    .immediate_contract(imm)
                    .ok_or(VerifyError::InvalidProduct("numeric immediate contract"))?;
                effect.reads[0] = Some(layout.scalar(lhs, contract.input)?);
                effect.write = Some(layout.scalar(dst, contract.output)?);
                origin = contract.can_trap;
            }
            (
                Opcode::NumericUnary | Opcode::NumericConvert | Opcode::NumericBinary,
                Operands::Numeric { dst, lhs, rhs, op },
            ) => {
                let contract = op
                    .contract()
                    .ok_or(VerifyError::InvalidProduct("numeric operation contract"))?;
                effect.reads[0] = Some(layout.scalar(lhs, contract.input)?);
                if let Some((rhs, ty)) = rhs.zip(contract.rhs) {
                    effect.reads[1] = Some(layout.scalar(rhs, ty)?);
                }
                effect.write = Some(layout.scalar(dst, contract.output)?);
                origin = contract.can_trap;
            }
            (
                AddI32Imm | SubI32Imm | MulI32Imm | Opcode::RemI32Imm,
                Operands::AluImm { dst, lhs, .. },
            ) => {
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
                    index != limit,
                    "ForLoop requires distinct index and limit slots",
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
                CallDirect | Opcode::CallHelper,
                Operands::CallDirect {
                    ref_base,
                    scalar_base,
                    result,
                    target,
                },
            ) => {
                let callee = if opcode == Opcode::CallHelper {
                    helper(self.product.graph(), self.owner, target)?
                } else {
                    callee(
                        self.product.graph(),
                        &layout.function.identity,
                        self.owner,
                        target,
                    )?
                };
                effect.write = layout.guarded_result_slot(
                    &callee.signature.result,
                    result,
                    next,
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
                Opcode::CallNative,
                Operands::CallNative {
                    ref_base,
                    scalar_base,
                    result,
                    import,
                },
            ) => {
                let signature =
                    &ordinary_native(self.product.graph(), self.owner, import)?.signature;
                effect.write = layout.guarded_result_slot(
                    &signature.result,
                    result,
                    next,
                    "native call result does not match signature",
                )?;
                effect.window = Window::Consume {
                    inputs: self.window_inputs(
                        signature.params.iter(),
                        [ref_base, scalar_base],
                        budget,
                    )?,
                    mismatch: "uninitialized or mistyped native call argument",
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
                effect = self.make_future(dst, target, [ref_base, scalar_base], budget)?;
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
                effect =
                    self.call_closure(receiver, result, [ref_base, scalar_base], next, budget)?;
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
                require(layout.function.is_async, "Await outside a Future body")?;
                let (local, ty) = layout.local(SlotBank::Ref, future)?;
                let payload = match storage_payload(ty) {
                    Some((NativeStorageLayout::Future, payload)) => payload,
                    Some((NativeStorageLayout::Task, payload))
                        if self.product.has_task_storage(self.owner) =>
                    {
                        payload
                    }
                    _ => {
                        return Err(VerifyError::InvalidProduct(
                            "Await operand must be exact Future or Task",
                        ));
                    }
                };
                effect.reads[0] = Some(local);
                effect.write = layout.guarded_result_slot(
                    payload,
                    result,
                    next,
                    "Await result does not match awaitable payload",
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
                            .allows(id.owner().module(), self.accessor.module()),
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
                Opcode::MakeRange,
                Operands::MakeRange {
                    dst,
                    start,
                    end,
                    kind,
                },
            ) => {
                effect = self.make_range(dst, [start, end], kind)?;
                origin = true;
            }
            (
                Opcode::RangeBound,
                Operands::RangeBound {
                    dst,
                    range,
                    upper,
                    import,
                    layout,
                },
            ) => {
                effect = self.range_bound(dst, range, upper, import, layout)?;
                origin = true;
            }
            (
                Opcode::MakeTuple,
                Operands::MakeTuple {
                    ref_base,
                    scalar_base,
                    dst,
                },
            ) => {
                effect = self.make_tuple(dst, [ref_base, scalar_base], budget)?;
                origin = true;
            }
            (
                Opcode::GetTupleFieldScalar | Opcode::GetTupleFieldRef,
                Operands::TupleField {
                    receiver,
                    dst,
                    field,
                },
            ) => {
                let bank = if opcode == Opcode::GetTupleFieldRef {
                    SlotBank::Ref
                } else {
                    SlotBank::Scalar
                };
                effect = self.tuple_read(bank, receiver, dst, field)?;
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
                effect = self.aggregate_read(opcode, receiver, dst, layout, member)?;
                origin = true;
            }
            (
                Opcode::MakeInterface,
                Operands::MakeInterface {
                    dst,
                    receiver,
                    bank,
                    table,
                },
            ) => {
                effect = self.make_interface(dst, receiver, bank, table)?;
                origin = true;
            }
            (Opcode::UpcastInterface, Operands::Ab { a, b }) => {
                effect = self.upcast_interface(a, b, budget)?;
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
                    next,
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
        // A taken back edge can collect or cancel, so every arrival must be clean.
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
        require(
            slot.contract.permits_body(self.accessor),
            "function-local static access",
        )?;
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

impl Checker<'_, '_> {
    fn make_future(
        &mut self,
        dst: u32,
        target: u32,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        let creator = &self.layout.function.identity;
        require(
            creator.declaration.kind() != Some(DefinitionKind::Static),
            "MakeFuture in static initializer",
        )?;
        let body = self.product.future_body(creator, target)?;
        let (local, ty) = self.layout.local(SlotBank::Ref, dst)?;
        require(
            storage_payload(ty) == Some((NativeStorageLayout::Future, &body.signature.result)),
            "MakeFuture destination must be exact Future of body result",
        )?;
        let captures = self.product.closure(target as usize);
        if matches!(
            body.identity.generated.as_deref(),
            Some(GeneratedEntry::AsyncResume { .. })
        ) {
            // The factory and its resume must agree on lexical capture order
            // and carrier, independently of their matching user signatures.
            budget.work(captures.map_or(0, |entry| entry.captures().len()))?;
            require(
                captures.map(|entry| entry.captures()) == self.entry.map(|entry| entry.captures()),
                "MakeFuture resume capture prefix differs from its factory",
            )?;
        }
        let captures = captures.map_or(&[][..], |entry| entry.captures());
        let params = &body.signature.params;
        let carriers = (0..captures.len() + params.len()).map(|index| {
            captures
                .get(index)
                .cloned()
                .unwrap_or_else(|| SlotType::Value(params[index - captures.len()].clone()))
        });
        Ok(Effect {
            write: Some(local),
            window: Window::Consume {
                inputs: self.window_carriers(carriers, bases, budget)?,
                mismatch: "uninitialized or mistyped Future input",
            },
            ..Effect::default()
        })
    }
}

fn storage_payload(slot: &SlotType) -> Option<(NativeStorageLayout, &Ty)> {
    let SlotType::Value(value) = slot else {
        return None;
    };
    let TyKind::NativeObject(nominal) = value.kind() else {
        return None;
    };
    let output = nominal
        .single_argument()
        .filter(|_| nominal.associated_types.is_empty())?;
    Some((
        NativeStorageLayout::from_definition(&nominal.declaration),
        output,
    ))
}
