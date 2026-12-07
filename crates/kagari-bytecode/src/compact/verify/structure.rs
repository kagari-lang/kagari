mod arrays;
mod closures;
mod interfaces;

use super::{
    Budget, ClosureEntry, ParkLiveness, SelfTailCall, VerifyError,
    flow::{self, Control, Effect, Step, Window},
    liveness,
    origins::{Origins, Watches},
    product::Product,
    require, tail,
};
use crate::compact::{
    catalog::result::origin_import,
    program::{CompactFunction, SlotBank, SlotType},
    word::{
        AggregateMember, DecodedInstruction, MAX_FUNCTION_WORDS, Opcode, Operands, ResultSlot,
        decode_at,
    },
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::{
    decode_limits::MAX_TABLE_RECORDS, exec_types::GeneratedEntry, layout::StructFieldLayout,
};
use kagari_types::{
    language::binding::{future_declaration, result_declaration},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::collections::{HashMap, HashSet, hash_map::Entry};

const NOT_START: u32 = u32::MAX;
const MAX_BANK: usize = u16::MAX as usize;

pub(super) struct Starts {
    pcs: Vec<u32>,
    entry_pc: usize,
}

impl Starts {
    fn instruction(&self, pc: usize) -> Option<usize> {
        self.pcs
            .get(pc)
            .copied()
            .filter(|&index| index != NOT_START)
            .map(|index| index as usize)
    }

    pub(super) fn contains(&self, pc: usize) -> bool {
        self.instruction(pc).is_some()
    }

    fn target(&self, pc: usize, offset: i64) -> Result<usize, VerifyError> {
        usize::try_from(pc as i64 + offset)
            .ok()
            .filter(|&pc| pc >= self.entry_pc)
            .and_then(|pc| self.instruction(pc))
            .ok_or(VerifyError::InvalidProduct(
                "branch target is not an instruction start",
            ))
    }
}

#[derive(Debug)]
pub(super) struct VerifiedBody {
    pub decoded: Vec<DecodedInstruction>,
    pub owner: usize,
    pub park_liveness: Option<Box<[ParkLiveness]>>,
    pub self_tail_calls: Box<[SelfTailCall]>,
}

pub(super) fn verify_function<'a>(
    product: &mut Product<'a>,
    index: usize,
    budget: &mut Budget<'_>,
) -> Result<VerifiedBody, VerifyError> {
    let function = &product.program().functions[index];
    let entry = product.closure(index);
    require(
        function.is_async
            == matches!(
                function.identity.generated.as_deref(),
                Some(GeneratedEntry::AsyncResume { .. })
            ),
        "compact suspension role must match async resume identity",
    )?;
    let layout = Layout { function };
    let (refs, scalars) = entry.map_or((0, 0), ClosureEntry::capture_counts);
    let params = layout.verify_banks([refs, scalars], budget)?;
    let owner = product.module_index(function.identity.module())?;
    let mut origins = Origins::new(product, function);
    let entry_pc = entry.map_or(0, ClosureEntry::entry_pc);
    let (decoded, starts) = scan(function, entry_pc, budget)?;
    switch_tables(function, budget)?;
    let watches = Watches::new(function, &starts, budget)?;
    let mut checker = Checker {
        product,
        layout,
        owner,
        types: HashMap::new(),
        starts: &starts,
    };
    let mut steps = Vec::with_capacity(decoded.len());
    let mut watch = 0;
    for instruction in &decoded {
        budget.work(1)?;
        let (mut step, origin_required) = checker.instruction(instruction, budget)?;
        if matches!(step.control, Control::Next | Control::Branch(_)) {
            require(
                starts.contains(instruction.next_pc),
                "function falls through its end",
            )?;
        }
        origins.instruction(instruction, origin_required, budget)?;
        watch = watches.advance(watch, instruction.start_pc as u32);
        step.watch = watch;
        steps.push(step);
    }
    origins.finish()?;
    let ref_count = function.refs.len();
    let flow = flow::verify(
        &steps,
        &watches,
        ref_count + function.scalars.len(),
        usize::from(function.max_out_refs) + usize::from(function.max_out_scalars),
        (0..params[0])
            .chain(ref_count..ref_count + params[1])
            .map(|slot| slot as u32),
        budget,
    )?;
    let park_liveness = function
        .is_async
        .then(|| liveness::derive(ref_count, &decoded, &steps, &flow, &watches, budget))
        .transpose()?;
    let self_tail_calls = tail::collect(function, index, &decoded, &flow, budget)?;
    Ok(VerifiedBody {
        decoded,
        owner,
        park_liveness,
        self_tail_calls,
    })
}

fn scan(
    function: &CompactFunction,
    entry_pc: usize,
    budget: &mut Budget<'_>,
) -> Result<(Vec<DecodedInstruction>, Starts), VerifyError> {
    let words = &function.words;
    require(!words.is_empty(), "empty function word stream")?;
    if words.len() > MAX_FUNCTION_WORDS {
        return Err(VerifyError::Limit("compact function words"));
    }
    budget.words(words.len())?;
    let mut decoded = Vec::new();
    let mut starts = vec![NOT_START; words.len()];
    let mut pc = 0;
    while pc < words.len() {
        budget.work(1)?;
        let instruction = decode_at(words, pc)
            .map_err(|_| VerifyError::InvalidProduct("invalid instruction word encoding"))?;
        starts[pc] = decoded.len() as u32;
        pc = instruction.next_pc;
        decoded.push(instruction);
    }
    Ok((
        decoded,
        Starts {
            pcs: starts,
            entry_pc,
        },
    ))
}

fn switch_tables(function: &CompactFunction, budget: &mut Budget<'_>) -> Result<(), VerifyError> {
    if function.switches.len() > usize::from(u16::MAX) {
        return Err(VerifyError::Limit("switch tables"));
    }
    let mut cases_left = MAX_TABLE_RECORDS;
    for table in &function.switches {
        budget.work(1)?;
        cases_left = cases_left
            .checked_sub(table.cases.len())
            .ok_or(VerifyError::Limit("switch cases"))?;
        for case in &table.cases {
            budget.work(1)?;
            require(
                case.choice.ty != BuiltinType::String && case.choice.is_canonical(),
                "switch choice payload",
            )?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Layout<'a> {
    function: &'a CompactFunction,
}

impl<'a> Layout<'a> {
    fn verify_banks(
        self,
        mut counts: [usize; 2],
        budget: &mut Budget<'_>,
    ) -> Result<[usize; 2], VerifyError> {
        for bank in [SlotBank::Ref, SlotBank::Scalar] {
            let (slots, window) = self.bank(bank);
            if slots.len() > MAX_BANK - window {
                return Err(VerifyError::Limit("compact slot bank"));
            }
            for slot in slots {
                budget.work(1)?;
                require(
                    slot.bank() == bank && !is_never(slot.semantic_type()),
                    "invalid exact slot bank type",
                )?;
            }
        }
        for ty in &self.function.signature.params {
            budget.work(1)?;
            let bank = SlotBank::for_value(ty);
            let count = &mut counts[bank_index(bank)];
            let slot = self.bank(bank).0.get(*count);
            require(
                matches!(slot, Some(SlotType::Value(actual)) if actual == ty),
                "parameter slot prefix type",
            )?;
            *count += 1;
        }
        Ok(counts)
    }

    fn bank(self, bank: SlotBank) -> (&'a [SlotType], usize) {
        match bank {
            SlotBank::Ref => (&self.function.refs, usize::from(self.function.max_out_refs)),
            SlotBank::Scalar => (
                &self.function.scalars,
                usize::from(self.function.max_out_scalars),
            ),
        }
    }

    fn local(self, bank: SlotBank, register: u32) -> Result<(u32, &'a SlotType), VerifyError> {
        let ty = self
            .bank(bank)
            .0
            .get(register as usize)
            .ok_or(VerifyError::InvalidProduct("local register index"))?;
        let offset = match bank {
            SlotBank::Ref => 0,
            SlotBank::Scalar => self.function.refs.len() as u32,
        };
        Ok((offset + register, ty))
    }

    fn value(self, bank: SlotBank, register: u32, expected: &Ty) -> Result<u32, VerifyError> {
        let (local, ty) = self.local(bank, register)?;
        require(
            matches!(ty, SlotType::Value(actual) if actual == expected),
            "local operand exact type",
        )?;
        Ok(local)
    }

    fn aggregate(
        self,
        register: u32,
        declaration: &DefinitionId,
        arguments: &[Ty],
    ) -> Result<u32, VerifyError> {
        let (local, slot) = self.local(SlotBank::Ref, register)?;
        let matches = if let SlotType::Value(ty) = slot {
            match (ty.kind(), declaration.kind()) {
                (TyKind::Struct(nominal), Some(DefinitionKind::Struct))
                | (TyKind::Enum(nominal), Some(DefinitionKind::Enum)) => {
                    &nominal.declaration == declaration
                        && nominal.arguments == arguments
                        && nominal.associated_types.is_empty()
                }
                _ => false,
            }
        } else {
            false
        };
        require(matches, "aggregate operand exact layout type")?;
        Ok(local)
    }

    fn scalar(self, register: u32, ty: BuiltinType) -> Result<u32, VerifyError> {
        self.value(SlotBank::Scalar, register, &Ty::builtin(ty))
    }

    fn window(self, bank: SlotBank, base: u32, len: usize) -> Result<u32, VerifyError> {
        if len == 0 {
            require(base == 0, "nonzero unused call base")?;
            return Ok(0);
        }
        let (locals, max_out) = self.bank(bank);
        let (base, local_count) = (base as usize, locals.len());
        require(
            base >= local_count && base + len <= local_count + max_out,
            "outgoing window range",
        )?;
        let offset = match bank {
            SlotBank::Ref => 0,
            SlotBank::Scalar => u32::from(self.function.max_out_refs),
        };
        Ok(offset + (base - local_count) as u32)
    }
}

struct Checker<'a, 'b> {
    product: &'b mut Product<'a>,
    layout: Layout<'a>,
    owner: usize,
    types: HashMap<SlotType, u32>,
    starts: &'b Starts,
}

impl Checker<'_, '_> {
    fn instruction(
        &mut self,
        instruction: &DecodedInstruction,
        budget: &mut Budget<'_>,
    ) -> Result<(Step, bool), VerifyError> {
        use Opcode::{
            AddI32, AddI32Imm, AddI64, Await, CallDirect, EqI32, HostGetFieldRef,
            HostGetFieldScalar, HostSetFieldRef, HostSetFieldScalar, Jump, JumpBack, JumpBackLong,
            JumpIfFalse, JumpIfFalseLong, JumpIfTrue, JumpIfTrueLong, JumpLong, LoadConst,
            LoadConstWide, LoadImmI, LtI32, LtI64, MakeFuture, MoveRef, MoveScalar, MoveToOutRef,
            MoveToOutScalar, MulI32, MulI32Imm, Poll, ReturnRef, ReturnScalar, ReturnUnit, SubI32,
            SubI32Imm, SubI64, Switch, Trap,
        };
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
            (Opcode::MakeArray, Operands::MakeArray { dst, base, count }) => {
                effect = self.make_array(dst, base, count as usize, budget)?;
                origin = true;
            }
            (Opcode::ArrayRepeat, Operands::Abc { a, b, c }) => {
                effect = self.array_repeat(a, b, c)?;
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
                control = Control::Jump(self.starts.target(pc, offset)?);
                require(
                    offset != 0 && back == (offset < 0),
                    "jump direction does not match opcode",
                )?;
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
                control = Control::Branch(self.starts.target(pc, offset)?);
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
                let callee = self.product.callee(self.owner, target)?;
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
                if pc < self.starts.entry_pc => {}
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
                effect.window = Window::Await;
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
        Ok((
            Step {
                effect,
                control,
                watch: 0,
            },
            origin,
        ))
    }

    fn forward_target(&self, pc: usize, offset: i64) -> Result<usize, VerifyError> {
        let target = self.starts.target(pc, offset)?;
        // Back edges must use the cancellation-observing JumpBack form.
        require(offset > 0, "backward transfer requires JumpBack")?;
        Ok(target)
    }

    fn switch(
        &self,
        pc: usize,
        register: u32,
        index: u32,
        budget: &mut Budget<'_>,
    ) -> Result<(u32, Box<[usize]>), VerifyError> {
        let (selector, ty) = self.layout.local(SlotBank::Scalar, register)?;
        let table = self
            .layout
            .function
            .switches
            .get(index as usize)
            .ok_or(VerifyError::InvalidProduct("switch table index"))?;
        let len = 1 + table.cases.len();
        budget.operands(len)?;
        let mut choices = HashSet::with_capacity(table.cases.len());
        let mut targets = Vec::with_capacity(len);
        targets.push(self.forward_target(pc, i64::from(table.default))?);
        for case in &table.cases {
            budget.work(1)?;
            require(
                matches!(ty, SlotType::Value(ty) if matches!(ty.kind(), TyKind::Builtin(ty) if *ty == case.choice.ty)),
                "switch choice exact type",
            )?;
            require(choices.insert(&case.choice), "duplicate switch choice")?;
            targets.push(self.forward_target(pc, i64::from(case.offset))?);
        }
        Ok((selector, targets.into_boxed_slice()))
    }

    fn static_access(&self, opcode: Opcode, reg: u32, index: u32) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "static access outside synchronous body",
        )?;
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
            window: Window::StaticAccess,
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

    fn construct(
        &mut self,
        opcode: Opcode,
        dst: u32,
        index: u32,
        variant: Option<u32>,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        let module = self.product.module(self.owner);
        let (local, inputs) = if let Some(variant) = variant {
            let enumeration = module
                .enumerations
                .get(index as usize)
                .ok_or(VerifyError::InvalidProduct("enum layout index"))?;
            let member = enumeration
                .variants
                .get(variant as usize)
                .ok_or(VerifyError::InvalidProduct("enum variant index"))?;
            let capture = opcode == Opcode::MakeResultErr;
            require(
                member.reports_failure == capture
                    && (!capture
                        || variant == 1 && enumeration.declaration == result_declaration()),
                "Result Err constructor requires canonical reporting variant and explicit origin capture",
            )?;
            (
                self.layout
                    .aggregate(dst, &enumeration.declaration, &enumeration.arguments)?,
                self.window_inputs(member.payload.iter(), bases, budget)?,
            )
        } else {
            let structure = module
                .structures
                .get(index as usize)
                .ok_or(VerifyError::InvalidProduct("struct layout index"))?;
            budget.work(structure.fields.len())?;
            require(
                structure.fields.iter().all(|field| {
                    field
                        .visibility
                        .allows(structure.declaration.module(), &module.identity)
                }),
                "struct field construction access",
            )?;
            (
                self.layout
                    .aggregate(dst, &structure.declaration, &structure.arguments)?,
                self.window_inputs(
                    structure.fields.iter().map(|field| &field.ty),
                    bases,
                    budget,
                )?,
            )
        };
        Ok(Effect {
            write: Some(local),
            window: Window::Consume {
                inputs,
                mismatch: "uninitialized or mistyped aggregate input",
            },
            ..Effect::default()
        })
    }

    fn aggregate_read(
        &self,
        opcode: Opcode,
        receiver: u32,
        dst: u32,
        index: u32,
        member: AggregateMember,
    ) -> Result<Effect, VerifyError> {
        let module = self.product.module(self.owner);
        let layout = self.layout;
        let (source, ty) = match member {
            AggregateMember::Field(field) => {
                let (receiver, field) = self.struct_member(receiver, index, field, false)?;
                (receiver, field.ty.clone())
            }
            _ => {
                let enumeration = module
                    .enumerations
                    .get(index as usize)
                    .ok_or(VerifyError::InvalidProduct("enum layout index"))?;
                let variant = |index: u32| {
                    enumeration
                        .variants
                        .get(index as usize)
                        .ok_or(VerifyError::InvalidProduct("enum variant index"))
                };
                let ty = match member {
                    AggregateMember::Tag => Ty::builtin(BuiltinType::U32),
                    AggregateMember::Variant(index) => {
                        variant(index)?;
                        Ty::builtin(BuiltinType::Bool)
                    }
                    AggregateMember::Payload {
                        variant: index,
                        field,
                    } => variant(index)?
                        .payload
                        .get(field as usize)
                        .ok_or(VerifyError::InvalidProduct("enum payload index"))?
                        .clone(),
                    AggregateMember::Field(_) => {
                        return Err(VerifyError::InvalidProduct("enum member kind"));
                    }
                };
                (
                    layout.aggregate(receiver, &enumeration.declaration, &enumeration.arguments)?,
                    ty,
                )
            }
        };
        let bank = if matches!(
            opcode,
            Opcode::GetStructFieldRef | Opcode::GetEnumPayloadRef
        ) {
            SlotBank::Ref
        } else {
            SlotBank::Scalar
        };
        require(
            !ty.is_never() && SlotBank::for_value(&ty) == bank,
            "aggregate read result bank or uninhabited type",
        )?;
        Ok(Effect {
            reads: [Some(source), None, None],
            write: Some(layout.value(bank, dst, &ty)?),
            ..Effect::default()
        })
    }

    fn struct_member(
        &self,
        receiver: u32,
        index: u32,
        field: u32,
        write: bool,
    ) -> Result<(u32, &StructFieldLayout), VerifyError> {
        let module = self.product.module(self.owner);
        let structure = module
            .structures
            .get(index as usize)
            .ok_or(VerifyError::InvalidProduct("struct layout index"))?;
        let field = structure
            .fields
            .get(field as usize)
            .ok_or(VerifyError::InvalidProduct("struct field index"))?;
        require(
            field
                .visibility
                .allows(structure.declaration.module(), &module.identity),
            if write {
                "struct field write access"
            } else {
                "struct field read access"
            },
        )?;
        let local =
            self.layout
                .aggregate(receiver, &structure.declaration, &structure.arguments)?;
        Ok((local, field))
    }

    fn struct_field_write(
        &self,
        opcode: Opcode,
        receiver: u32,
        src: u32,
        index: u32,
        field: u32,
    ) -> Result<Effect, VerifyError> {
        require(
            !self.layout.function.is_async,
            "aggregate operation outside synchronous body",
        )?;
        let (receiver, member) = self.struct_member(receiver, index, field, true)?;
        require(member.mutable, "write to immutable struct field")?;
        let bank = if opcode == Opcode::SetStructFieldRef {
            SlotBank::Ref
        } else {
            SlotBank::Scalar
        };
        require(
            !member.ty.is_never() && SlotBank::for_value(&member.ty) == bank,
            "struct field write source bank or uninhabited type",
        )?;
        Ok(Effect {
            reads: [
                Some(receiver),
                Some(self.layout.value(bank, src, &member.ty)?),
                None,
            ],
            ..Effect::default()
        })
    }

    fn window_inputs<'a>(
        &mut self,
        params: impl ExactSizeIterator<Item = &'a Ty> + Clone,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<Box<[(u32, u32)]>, VerifyError> {
        self.window_carriers(params.cloned().map(SlotType::Value), bases, budget)
    }

    fn window_carriers(
        &mut self,
        carriers: impl ExactSizeIterator<Item = SlotType> + Clone,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<Box<[(u32, u32)]>, VerifyError> {
        budget.operands(carriers.len())?;
        budget.work(carriers.len())?;
        let mut counts = [0; 2];
        for ty in carriers.clone() {
            require(
                !ty.semantic_type().is_never(),
                "uninhabited outgoing window input",
            )?;
            counts[bank_index(ty.bank())] += 1;
        }
        let mut slots = [
            self.layout.window(SlotBank::Ref, bases[0], counts[0])?,
            self.layout.window(SlotBank::Scalar, bases[1], counts[1])?,
        ];
        Ok(carriers
            .map(|ty| {
                let slot = &mut slots[bank_index(ty.bank())];
                let entry = (*slot, self.type_id(ty));
                *slot += 1;
                entry
            })
            .collect())
    }

    fn type_id(&mut self, slot: SlotType) -> u32 {
        let next = self.types.len() as u32 + 1;
        match self.types.entry(slot) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => *entry.insert(next),
        }
    }
}

impl Layout<'_> {
    fn result_slot(
        self,
        ty: &Ty,
        slot: ResultSlot,
        mismatch: &'static str,
    ) -> Result<Option<u32>, VerifyError> {
        if is_unit(ty) {
            require(slot == ResultSlot::Unit, mismatch)?;
            return Ok(None);
        }
        require(!is_never(ty), "Never instruction result is unsupported")?;
        let (bank, reg) = match slot {
            ResultSlot::Unit => return Err(VerifyError::InvalidProduct(mismatch)),
            ResultSlot::Ref(reg) => (SlotBank::Ref, reg),
            ResultSlot::Scalar(reg) => (SlotBank::Scalar, reg),
        };
        require(bank == SlotBank::for_value(ty), mismatch)?;
        self.value(bank, reg, ty).map(Some)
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

fn bank_index(bank: SlotBank) -> usize {
    match bank {
        SlotBank::Ref => 0,
        SlotBank::Scalar => 1,
    }
}

fn is_unit(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Builtin(BuiltinType::Unit))
}

fn is_never(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Builtin(BuiltinType::Never))
}
