mod arrays;
mod closures;
mod futures;
mod hashing;
mod host;
mod interfaces;
mod native;
mod numeric;
mod ranges;
mod result;
mod structural;

use self::closures::CellAccess;
use crate::bytecode::compact_emit::{
    EmitError, FunctionError,
    assembly::{Assembled, Assembly, Label, Relative},
    check_cancel, check_limit,
    debug::Watches,
    function_error,
    fusion::{Comparison, Fusions, Selected, TailKind},
    liveness::intervals,
    metadata::{Links, ModuleTables, Origins, signature},
    slots::{EdgeCopy, Edges, Slot, Slots},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_bytecode::{
    program::{CompactFunction, ConstantOperand, FuncDebugInfo, TypedConstant, contract::Call},
    word::{AggregateMember, MAX_BANK, Opcode, Operands, numeric::NumericOp},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    builtin_bridges::RuntimePrimitive,
    call_contracts::interface::InterfaceCallContract,
    exec_types::{ClosureKind, ConcreteFunctionIdentity, GeneratedEntry},
    ids::FunctionRef,
    operations::BinaryOp,
};
use kagari_mir::{
    function::MirFunction,
    ids::{BlockId, ModuleSlotId},
    instruction::{
        AggregateFieldRef, CallTarget, Constant, Instruction as MirInstruction, MirValue,
        OperationResult, StructFieldInit, Terminator,
    },
    program::ProgramFunctionRef,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

use std::collections::HashMap;

pub(super) enum Optimization {
    None,
    Reuse { fuse: bool },
}

pub(super) fn lower<'p>(
    function: &MirFunction,
    module: usize,
    links: &Links<'p>,
    origins: &Origins<'_>,
    tables: &mut ModuleTables<'p>,
    optimization: Optimization,
    cancel: &CancellationToken,
) -> Result<CompactFunction, EmitError> {
    let span = function.debug.source_span;
    let unsupported = |what| function_error(function, span, FunctionError::Unsupported(what));
    let count = links
        .capture_count(module, function)
        .ok_or_else(|| unsupported("function role or missing capture layout"))?;
    let analysis = links.mir.modules()[module]
        .analysis(function.id)
        .expect("sealed function analysis");
    let mut signature = signature(function);
    if count > signature.params.len() {
        return Err(unsupported("closure capture arity"));
    }
    if signature.params[..count].iter().any(Ty::is_never) {
        return Err(unsupported("uninhabited closure capture"));
    }
    signature.params.drain(..count);
    if signature.result.is_never()
        && matches!(
            function.instance.generated.as_deref(),
            Some(GeneratedEntry::Closure {
                kind: ClosureKind::AsyncFactory,
                ..
            })
        )
    {
        return Err(unsupported("async factory must return a Future"));
    }
    let mut fusions = Fusions::default();
    let ranges = match optimization {
        Optimization::None => None,
        Optimization::Reuse { fuse } => {
            if fuse {
                fusions = Fusions::select(function, cancel)?;
            }
            Some(intervals(function, analysis, &fusions, cancel)?)
        }
    };
    let release = matches!(optimization, Optimization::Reuse { fuse: true });
    let mut slots = Slots::new(function, ranges, release, cancel)?;
    for parameter in &function.params[count..] {
        if let Some(slot) = slots.local_if_materialized(parameter.local)
            && matches!(slots.ty(slot), SlotType::Cell(_))
        {
            return Err(unsupported("cell parameter"));
        }
    }
    let origin = origins
        .function(function, links.authored_source(&function.instance))
        .map_err(|e| function_error(function, span, e))?;
    let edges = slots.plan_edges(function, cancel)?;
    fusions.finish_loops(&slots, &edges, cancel)?;
    let mut watches = if release {
        None
    } else {
        Some(Watches::new(function, &slots, count, cancel)?)
    };
    let mut asm = Assembly::new(function);
    closures::emit_captures(function, &slots, &mut asm, count, cancel)?;
    let labels: Vec<_> = function.blocks.iter().map(|_| asm.label()).collect();
    let mut lower = Lowering {
        function,
        module,
        links,
        tables,
        slots: &slots,
        asm,
        max_out: Window::default(),
        interface_calls: Vec::new(),
        interface_call_ids: HashMap::new(),
        cancel,
        release,
    };
    let mut blocks = fusions
        .layout
        .blocks(function)
        .filter(|(id, _)| !fusions.skips(*id))
        .peekable();
    while let Some((index, block)) = blocks.next() {
        check_cancel(cancel)?;
        let points = analysis
            .block(BlockId::new(index))
            .expect("sealed block analysis");
        let scope_at = |i| {
            block
                .instruction_scopes
                .get(i)
                .copied()
                .or(block.terminator_scope)
                .expect("sealed lexical scope")
        };
        lower.asm.bind(labels[index]);
        for (i, instruction) in fusions.instructions(index, block) {
            check_cancel(cancel)?;
            let point = points.instruction(i).expect("emitted MIR instruction");
            if let Some(watches) = &mut watches {
                watches.observe(lower.asm.position(), scope_at(i), point, cancel)?;
            }
            let span = block.instruction_spans.get(i).copied().unwrap_or(span);
            match instruction {
                Selected::Mir(instruction) => {
                    lower.instruction(instruction, point.tuple_field(), span)?
                }
                Selected::Concat(concat) => {
                    lower.str_concat(concat.dst, concat.array, concat.fragments, span)?
                }
                Selected::Immediate(immediate) => {
                    let (opcode, operands) = immediate.encode(
                        slots.value(immediate.dst).index,
                        slots.value(immediate.lhs).index,
                    );
                    lower.asm.op(opcode, operands, span)?;
                }
            }
        }
        if let Some(watches) = &mut watches {
            watches.observe(
                lower.asm.position(),
                scope_at(block.instructions.len()),
                points.terminator(),
                cancel,
            )?;
        }
        let next = blocks
            .peek()
            .filter(|_| release)
            .map(|(next, _)| BlockId::new(*next));
        lower.terminator(
            block.terminator.as_ref().expect("sealed terminator"),
            fusions.tail(index).map(|tail| &tail.kind),
            &edges[index],
            &labels,
            block.terminator_span.unwrap_or(span),
            next,
        )?;
    }
    let Lowering {
        asm,
        max_out,
        interface_calls,
        ..
    } = lower;
    let assembled = asm.finish(
        |span| {
            origin
                .at(span)
                .map_err(|e| function_error(function, span, e))
        },
        cancel,
    )?;
    #[cfg(debug_assertions)]
    assembled.trace(
        &function.name,
        [slots.refs.len(), slots.scalars.len()],
        [max_out.refs, max_out.scalars],
        &edges,
    );
    let Assembled {
        words,
        mut origins,
        switches,
        pcs,
    } = assembled;
    // Capture declarations describe the frame prefix, not executable PCs.
    origins.drain(..count);
    Ok(CompactFunction {
        identity: links.symbol(&function.instance, cancel)?,
        signature,
        refs: slots.refs,
        scalars: slots.scalars,
        max_out_refs: max_out.refs as u16,
        max_out_scalars: max_out.scalars as u16,
        role: links.role(&function.instance),
        access: links.body_access(&function.instance),
        words,
        switches,
        interface_calls: interface_calls
            .into_iter()
            .map(|call| Call {
                interface: call.interface,
                method_slot: call.method_slot,
            })
            .collect(),
        debug: FuncDebugInfo {
            origins,
            locals: match watches {
                Some(watches) => watches.finish(&pcs, cancel)?,
                None => Vec::new(),
            },
        },
    })
}

#[derive(Default)]
struct Window {
    refs: u32,
    scalars: u32,
}

impl Window {
    fn next(&mut self, bank: SlotBank) -> u32 {
        let count = match bank {
            SlotBank::Ref => &mut self.refs,
            SlotBank::Scalar => &mut self.scalars,
        };
        let index = *count;
        *count += 1;
        index
    }
}

struct Lowering<'a, 'p> {
    function: &'a MirFunction,
    module: usize,
    links: &'a Links<'p>,
    tables: &'a mut ModuleTables<'p>,
    slots: &'a Slots,
    asm: Assembly<'a>,
    max_out: Window,
    interface_calls: Vec<InterfaceCallContract>,
    interface_call_ids: HashMap<(NominalTy, u32), u32>,
    cancel: &'a CancellationToken,
    release: bool,
}

impl Lowering<'_, '_> {
    // Resolve after all bodies have their final placement. A shared
    // intrinsic wrapper can be defined by an earlier MIR module.
    fn script_operand(&mut self, target: ProgramFunctionRef, callee: &MirFunction) -> FunctionRef {
        let id = self.links.function_ref(target.module, target.function);
        if target.module != self.module
            || matches!(
                callee.instance.generated.as_deref(),
                Some(GeneratedEntry::BridgeWrapper(_))
            )
        {
            self.tables.foreign.insert(id);
        }
        id
    }

    fn instruction(
        &mut self,
        instruction: &MirInstruction,
        tuple_field: Option<usize>,
        span: Span,
    ) -> Result<(), EmitError> {
        match *instruction {
            MirInstruction::LoadConst { dst, ref constant } => {
                self.load(self.slots.value(dst), constant, span)
            }
            MirInstruction::LoadLocal { dst, local } => {
                let dst = self.slots.value(dst);
                let src = self.slots.local(local);
                if dst == src {
                    return Ok(());
                }
                self.copy(dst, src, span)
            }
            MirInstruction::StoreLocal { local, src } => {
                let dst = self.slots.local(local);
                let src = self.slots.value(src);
                if dst == src {
                    return Ok(());
                }
                self.copy(dst, src, span)
            }
            MirInstruction::Move { dst, src } => {
                self.copy(self.slots.value(dst), self.slots.value(src), span)
            }
            MirInstruction::Binary { dst, op, lhs, rhs } => self.binary(dst, op, lhs, rhs, span),
            MirInstruction::Numeric {
                dst,
                operation,
                lhs,
                rhs: Some(rhs),
            } => self.binary(dst, BinaryOp::Numeric(operation), lhs, rhs, span),
            MirInstruction::Call {
                dst,
                ref callee,
                ref args,
            } => self.call(dst, callee, args, span),
            MirInstruction::Await {
                dst,
                value,
                ref future,
            } => self.await_value(dst, value, future, span),
            MirInstruction::MakeFuture {
                dst,
                function,
                ref arguments,
                ref future,
            } => self.make_future(dst, function, arguments, future, span),
            MirInstruction::MakeSourceFunction { dst, ref target } => {
                if let Some(target) = self.links.mir.function(target) {
                    self.make_closure(dst, target, &[], span)
                } else {
                    let (id, signature) = self.links.installed(target, self.cancel)?;
                    self.make_installed_function(dst, id, signature, span)
                }
            }
            MirInstruction::MakeClosure {
                dst,
                function,
                ref captures,
            } => self.make_closure(
                dst,
                ProgramFunctionRef {
                    module: self.module,
                    function,
                },
                captures,
                span,
            ),
            MirInstruction::Convert {
                dst,
                src,
                conversion,
            } => self.numeric(dst, src, None, NumericOp::Convert(conversion), span),
            MirInstruction::Numeric {
                dst,
                operation,
                lhs,
                rhs: None,
            } => self.bit_not(dst, lhs, operation, span),
            MirInstruction::Unary { dst, op, operand } => self.unary(dst, op, operand, span),
            MirInstruction::LoadModule { dst, slot } => {
                // The load can run an initializer even when the destination is dead,
                // for example before evaluating the RHS of a plain assignment.
                self.static_access(dst, slot, false, span)
            }
            MirInstruction::StoreModule { slot, src } => self.static_access(src, slot, true, span),
            MirInstruction::HostGetField {
                dst,
                receiver,
                ref field,
            } => self.host_field(false, receiver, dst, field, span),
            MirInstruction::HostSetField {
                receiver,
                ref field,
                value,
            } => self.host_field(true, receiver, value, field, span),
            MirInstruction::MakeCell { dst, value } => {
                self.cell(CellAccess::Make, dst, value, span)
            }
            MirInstruction::ReadCell { dst, cell } => self.cell(CellAccess::Read, cell, dst, span),
            MirInstruction::WriteCell { cell, value } => {
                self.cell(CellAccess::Write, cell, value, span)
            }
            MirInstruction::MakeInterface {
                dst,
                value,
                ref target,
            } => self.make_interface(dst, value, target, span),
            MirInstruction::UpcastInterface { dst, value, .. } => {
                self.upcast_interface(dst, value, span)
            }
            MirInstruction::MakeStruct {
                dst,
                ref structure,
                ref fields,
            } => self.make_struct(dst, structure, fields, span),
            MirInstruction::MakeEnum {
                dst,
                ref enumeration,
                variant,
                ref fields,
            } => self.make_enum(dst, enumeration, variant, fields, span),
            MirInstruction::ReadAggregateField {
                dst,
                base,
                ref field,
            } => self.struct_field(false, dst, base, field, span),
            MirInstruction::WriteAggregateField {
                base,
                ref field,
                value,
            } => self.struct_field(true, value, base, field, span),
            MirInstruction::TestEnumVariant {
                dst,
                value,
                ref enumeration,
                variant,
            } => self.enum_read([dst, value], enumeration, variant, None, span),
            MirInstruction::ReadEnumPayload {
                dst,
                value,
                ref enumeration,
                variant,
                index,
            } => self.enum_read([dst, value], enumeration, variant, Some(index), span),
            MirInstruction::MakeArray {
                dst,
                ref element,
                ref elements,
            } => self.make_array(dst, element, elements, span),
            MirInstruction::ReadAggregateIndex { dst, base, index } => match tuple_field {
                Some(field) => self.tuple_read(dst, base, field, span),
                None => self.array_access(false, base, index, dst, span),
            },
            MirInstruction::WriteAggregateIndex { base, index, value } => {
                self.array_access(true, base, index, value, span)
            }
            MirInstruction::RepeatArray {
                dst,
                ref element,
                value,
                count,
            } => self.array_repeat(dst, element, value, count, span),
            MirInstruction::MakeTuple { dst, ref elements } => self.make_tuple(dst, elements, span),
            MirInstruction::MakeRange {
                dst,
                start,
                end,
                ref ty,
            } => self.make_range(dst, start, end, ty, span),
        }
    }

    fn unsupported(&self, span: Span, operation: &'static str) -> EmitError {
        function_error(self.function, span, FunctionError::Unsupported(operation))
    }

    fn copy(&mut self, dst: Slot, src: Slot, span: Span) -> Result<(), EmitError> {
        debug_assert_eq!(self.slots.ty(dst), self.slots.ty(src));
        let op = match dst.bank {
            SlotBank::Ref => Opcode::MoveRef,
            SlotBank::Scalar => Opcode::MoveScalar,
        };
        self.asm.op(
            op,
            Operands::Ab {
                a: dst.index,
                b: src.index,
            },
            span,
        )
    }

    fn load(&mut self, dst: Slot, constant: &Constant, span: Span) -> Result<(), EmitError> {
        let SlotType::Value(ty) = self.slots.ty(dst) else {
            return Err(self.unsupported(span, "constant into cell"));
        };
        let TyKind::Builtin(ty) = *ty.kind() else {
            return Err(self.unsupported(span, "non-builtin constant"));
        };
        if self.release
            && ty == BuiltinType::I32
            && let Constant::I32(value) = *constant
            && let Ok(imm) = i16::try_from(value)
        {
            return self.asm.op(
                Opcode::LoadImmI,
                Operands::Imm {
                    dst: dst.index,
                    imm: i32::from(imm),
                },
                span,
            );
        }
        let value = match *constant {
            Constant::Unit => ConstantOperand::Unit,
            Constant::Bool(value) => ConstantOperand::Bool(value),
            Constant::I32(value) => ConstantOperand::I32(value),
            Constant::I64(value) => ConstantOperand::I64(value),
            Constant::U64(value) => ConstantOperand::U64(value),
            Constant::F32(value) => ConstantOperand::F32(value),
            Constant::F64(value) => ConstantOperand::F64(value),
            Constant::Char(value) => ConstantOperand::Char(value),
            Constant::Str(ref value) => ConstantOperand::Str(value.as_str().into()),
        };
        let constant = TypedConstant { ty, value };
        if !constant.is_canonical() {
            return Err(self.unsupported(span, "constant payload does not fit its exact type"));
        }
        let index = self
            .tables
            .constants
            .insert(constant)
            .map_err(|e| function_error(self.function, span, e))?;
        let opcode = if ty == BuiltinType::String {
            Opcode::LoadString
        } else {
            Opcode::LoadConst
        };
        self.asm.op(
            opcode,
            Operands::Index {
                reg: dst.index,
                index,
            },
            span,
        )
    }

    fn static_access(
        &mut self,
        value: MirValue,
        slot: ModuleSlotId,
        store: bool,
        span: Span,
    ) -> Result<(), EmitError> {
        let index = slot.index();
        let descriptor = self.links.mir.modules()[self.module]
            .module_slots
            .get(index)
            .ok_or_else(|| self.unsupported(span, "static descriptor index"))?;
        let value = self.slots.value(value);
        if !matches!(self.slots.ty(value), SlotType::Value(ty) if ty == &descriptor.contract.ty && !ty.is_never())
        {
            return Err(self.unsupported(span, "static operand exact type"));
        }
        if store && !descriptor.contract.mutable {
            return Err(self.unsupported(span, "store to immutable static"));
        }
        let index = self.links.cell_index(self.module, index);
        check_limit(index, u16::MAX as usize, "compact static index")
            .map_err(|error| function_error(self.function, span, error))?;
        let opcode = match (store, value.bank) {
            (false, SlotBank::Scalar) => Opcode::LoadStaticScalar,
            (false, SlotBank::Ref) => Opcode::LoadStaticRef,
            (true, SlotBank::Scalar) => Opcode::StoreStaticScalar,
            (true, SlotBank::Ref) => Opcode::StoreStaticRef,
        };
        self.asm.op(
            opcode,
            Operands::Index {
                reg: value.index,
                index: index as u32,
            },
            span,
        )
    }

    fn call(
        &mut self,
        dst: OperationResult,
        callee: &CallTarget,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let target = match callee {
            CallTarget::Function(function) => ProgramFunctionRef {
                module: self.module,
                function: *function,
            },
            CallTarget::SourceFunction(contract) => {
                let key = ConcreteFunctionIdentity {
                    declaration: contract.declaration.clone(),
                    arguments: contract.arguments.clone(),
                    generated: None,
                };
                if let Some(local) = self.links.mir.function(&key) {
                    local
                } else {
                    let (id, signature) = self.links.installed(&key, self.cancel)?;
                    if args.len() != signature.params.len() {
                        return Err(self.unsupported(span, "installed call arity"));
                    }
                    let inputs = args.iter().copied().zip(&signature.params);
                    return self.direct_call(
                        dst,
                        inputs,
                        &signature.result,
                        Opcode::CallDirect,
                        id,
                        span,
                    );
                }
            }
            CallTarget::Native(import) => return self.call_native(dst, import, args, span),
            CallTarget::InterfaceMethod(contract) => {
                return self.call_interface(dst, contract, args, span);
            }
            CallTarget::Closure { value, .. } => return self.call_closure(dst, *value, args, span),
            CallTarget::Value(_) => return Err(self.unsupported(span, "untyped indirect call")),
            CallTarget::RuntimePrimitive(
                primitive @ (RuntimePrimitive::ValueDisplay | RuntimePrimitive::ValueDebug),
            ) => {
                return self.format_builtin(
                    dst.value(),
                    args,
                    *primitive == RuntimePrimitive::ValueDebug,
                    span,
                );
            }
            CallTarget::RuntimePrimitive(RuntimePrimitive::StringPartsJoin) => {
                return self.string_parts_join(dst.value(), args, span);
            }
            CallTarget::RuntimePrimitive(RuntimePrimitive::ValueHash) => {
                return self.hash_value(dst.value(), args, span);
            }
            CallTarget::RuntimePrimitive(_) | CallTarget::RuntimeHelper(_) => {
                return Err(self.unsupported(span, "runtime call"));
            }
        };
        let callee = &self.links.mir.modules()[target.module].functions[target.function.index()];
        if callee.effects.may_suspend {
            return Err(self.unsupported(span, "async call"));
        }
        let result_ty = callee.semantic.result.as_ref().expect("sealed result type");
        let opcode = match callee.instance.generated.as_deref() {
            Some(GeneratedEntry::ProtocolHelper(_)) => Opcode::CallHelper,
            _ => Opcode::CallDirect,
        };
        let id = self.script_operand(target, callee);
        let inputs = args
            .iter()
            .enumerate()
            .map(|(index, &arg)| (arg, &callee.semantic.params[&index]));
        self.direct_call(dst, inputs, result_ty, opcode, id, span)
    }

    fn direct_call<'a>(
        &mut self,
        dst: OperationResult,
        inputs: impl Iterator<Item = (MirValue, &'a Ty)>,
        result_ty: &Ty,
        opcode: Opcode,
        id: FunctionRef,
        span: Span,
    ) -> Result<(), EmitError> {
        let [ref_base, scalar_base] = self.stage(inputs, "direct call argument type", span)?;
        let target = id.index() as u32;
        self.emit_result(dst, result_ty, opcode, span, |result| {
            Operands::CallDirect {
                ref_base,
                scalar_base,
                result,
                target,
            }
        })
    }

    fn make_struct(
        &mut self,
        dst: MirValue,
        nominal: &NominalTy,
        fields: &[StructFieldInit],
        span: Span,
    ) -> Result<(), EmitError> {
        let layout = self
            .links
            .structure(self.module, nominal)
            .ok_or_else(|| self.unsupported(span, "exact local struct layout"))?;
        let index = self
            .tables
            .intern_structure(layout)
            .map_err(|e| function_error(self.function, span, e))?;
        // Expressions were already evaluated by MIR. Only the copies into the
        // two outgoing banks are reordered to follow the declaration.
        let mut ordered: Vec<_> = fields.iter().collect();
        ordered.sort_unstable_by_key(|field| field.slot);
        if ordered.len() != layout.fields.len()
            || ordered.iter().enumerate().any(|(i, field)| field.slot != i)
        {
            return Err(self.unsupported(span, "complete struct initializer"));
        }
        let [ref_base, scalar_base] = self.stage(
            ordered
                .into_iter()
                .zip(&layout.fields)
                .map(|(input, field)| (input.value, &field.ty)),
            "struct field exact type",
            span,
        )?;
        self.asm.op(
            Opcode::MakeStruct,
            Operands::Construct {
                ref_base,
                scalar_base,
                dst: self.slots.value(dst).index,
                layout: index,
                variant: None,
            },
            span,
        )
    }

    fn make_enum(
        &mut self,
        dst: MirValue,
        nominal: &NominalTy,
        variant: usize,
        fields: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let layout = self
            .links
            .enumeration(self.module, nominal)
            .ok_or_else(|| self.unsupported(span, "exact local enum layout"))?;
        let index = self
            .tables
            .intern_enumeration(layout)
            .map_err(|e| function_error(self.function, span, e))?;
        let target = layout
            .variants
            .get(variant)
            .ok_or_else(|| self.unsupported(span, "declared enum variant"))?;
        if target.payload.len() != fields.len() {
            return Err(self.unsupported(span, "incomplete enum initializer"));
        }
        let variant = self.layout_index(variant, "compact enum variant index", span)?;
        let [ref_base, scalar_base] = self.stage(
            fields.iter().copied().zip(&target.payload),
            "enum payload exact type",
            span,
        )?;
        self.asm.op(
            Opcode::MakeEnum,
            Operands::Construct {
                ref_base,
                scalar_base,
                dst: self.slots.value(dst).index,
                layout: index,
                variant: Some(variant),
            },
            span,
        )
    }

    fn struct_field(
        &mut self,
        write: bool,
        value: MirValue,
        base: MirValue,
        field: &AggregateFieldRef,
        span: Span,
    ) -> Result<(), EmitError> {
        let layout = self
            .links
            .structure(self.module, &field.owner)
            .ok_or_else(|| self.unsupported(span, "exact local struct layout"))?;
        let member = layout
            .fields
            .get(field.slot)
            .filter(|member| !member.ty.is_never())
            .ok_or_else(|| self.unsupported(span, "missing or uninhabited struct field"))?;
        if write && !member.mutable {
            return Err(self.unsupported(span, "write to immutable struct field"));
        }
        let layout = self
            .tables
            .intern_structure(layout)
            .map_err(|e| function_error(self.function, span, e))?;
        let field = self.layout_index(field.slot, "compact struct field index", span)?;
        let receiver = self.slots.value(base).index;
        let value = self.slots.value(value);
        let (opcode, operands) = if write {
            let opcode = match value.bank {
                SlotBank::Ref => Opcode::SetStructFieldRef,
                SlotBank::Scalar => Opcode::SetStructFieldScalar,
            };
            (
                opcode,
                Operands::StructFieldWrite {
                    receiver,
                    src: value.index,
                    layout,
                    field,
                },
            )
        } else {
            let opcode = match value.bank {
                SlotBank::Ref => Opcode::GetStructFieldRef,
                SlotBank::Scalar => Opcode::GetStructFieldScalar,
            };
            (
                opcode,
                Operands::AggregateRead {
                    receiver,
                    dst: value.index,
                    layout,
                    member: AggregateMember::Field(field),
                },
            )
        };
        self.asm.op(opcode, operands, span)
    }

    fn enum_read(
        &mut self,
        [dst, receiver]: [MirValue; 2],
        nominal: &NominalTy,
        variant: usize,
        field: Option<usize>,
        span: Span,
    ) -> Result<(), EmitError> {
        let layout = self
            .links
            .enumeration(self.module, nominal)
            .ok_or_else(|| self.unsupported(span, "exact local enum layout"))?;
        let index = self
            .tables
            .intern_enumeration(layout)
            .map_err(|e| function_error(self.function, span, e))?;
        let target = layout
            .variants
            .get(variant)
            .ok_or_else(|| self.unsupported(span, "declared enum variant"))?;
        let variant = self.layout_index(variant, "compact enum variant index", span)?;
        let (scalar, reference, member) = if let Some(field) = field {
            if !target.payload.get(field).is_some_and(|ty| !ty.is_never()) {
                return Err(self.unsupported(span, "missing or uninhabited enum payload"));
            }
            check_limit(field, u8::MAX as usize, "compact enum payload position")
                .map_err(|e| function_error(self.function, span, e))?;
            (
                Opcode::GetEnumPayloadScalar,
                Opcode::GetEnumPayloadRef,
                AggregateMember::Payload {
                    variant,
                    field: field as u32,
                },
            )
        } else {
            (
                Opcode::TestEnumVariant,
                Opcode::TestEnumVariant,
                AggregateMember::Variant(variant),
            )
        };
        let dst = self.slots.value(dst);
        let opcode = match dst.bank {
            SlotBank::Ref => reference,
            SlotBank::Scalar => scalar,
        };
        self.asm.op(
            opcode,
            Operands::AggregateRead {
                receiver: self.slots.value(receiver).index,
                dst: dst.index,
                layout: index,
                member,
            },
            span,
        )
    }

    fn layout_index(
        &self,
        index: usize,
        resource: &'static str,
        span: Span,
    ) -> Result<u32, EmitError> {
        check_limit(index, u16::MAX as usize, resource)
            .map_err(|e| function_error(self.function, span, e))?;
        Ok(index as u32)
    }

    fn stage<'a>(
        &mut self,
        inputs: impl Iterator<Item = (MirValue, &'a Ty)>,
        mismatch: &'static str,
        span: Span,
    ) -> Result<[u32; 2], EmitError> {
        self.stage_carriers(
            inputs.map(|(value, ty)| (value, SlotType::Value(ty.clone()))),
            mismatch,
            span,
        )
    }

    fn stage_carriers(
        &mut self,
        inputs: impl Iterator<Item = (MirValue, SlotType)>,
        mismatch: &'static str,
        span: Span,
    ) -> Result<[u32; 2], EmitError> {
        let ref_base = self.slots.refs.len() as u32;
        let scalar_base = self.slots.scalars.len() as u32;
        let mut window = Window::default();
        // MIR already evaluated the inputs. Emit only window copies before the consumer.
        for (arg, expected) in inputs {
            check_cancel(self.cancel)?;
            if expected.semantic_type().is_never() {
                return Err(self.unsupported(span, "uninhabited outgoing window input"));
            }
            let src = self.slots.value(arg);
            if self.slots.ty(src) != &expected {
                return Err(self.unsupported(span, mismatch));
            }
            let (base, op) = match src.bank {
                SlotBank::Ref => (ref_base, Opcode::MoveToOutRef),
                SlotBank::Scalar => (scalar_base, Opcode::MoveToOutScalar),
            };
            let a = base + window.next(src.bank);
            check_limit(
                a as usize + 1,
                MAX_BANK,
                "compact bank including outgoing window",
            )
            .map_err(|e| function_error(self.function, span, e))?;
            self.asm.op(op, Operands::Ab { a, b: src.index }, span)?;
        }
        self.max_out.refs = self.max_out.refs.max(window.refs);
        self.max_out.scalars = self.max_out.scalars.max(window.scalars);
        Ok([
            if window.refs == 0 { 0 } else { ref_base },
            if window.scalars == 0 { 0 } else { scalar_base },
        ])
    }

    fn terminator(
        &mut self,
        term: &Terminator,
        tail: Option<&TailKind>,
        edges: &Edges,
        labels: &[Label],
        span: Span,
        next: Option<BlockId>,
    ) -> Result<(), EmitError> {
        let cancel = self.cancel;
        let transfer = |target: BlockId| (next != Some(target)).then(|| labels[target.index()]);
        if let Some(TailKind::Switch {
            selector,
            cases,
            default,
        }) = tail
        {
            let mut targets = Vec::with_capacity(cases.len());
            for &(choice, target) in cases {
                check_cancel(cancel)?;
                targets.push((choice, labels[target.index()]));
            }
            return self.asm.switch(
                self.slots.value(*selector).index,
                targets,
                labels[default.index()],
                span,
            );
        }
        match *term {
            Terminator::Jump(target) => self.edge(&edges[0], transfer(target), span, cancel),
            Terminator::Branch {
                cond,
                then_block,
                else_block,
            } => {
                if let Some(TailKind::Loop {
                    opcode,
                    index,
                    limit,
                    step,
                    head,
                    update,
                    back_edge,
                }) = tail
                {
                    self.asm.relative(
                        Relative::Loop {
                            opcode: *opcode,
                            index: index.slot(self.slots).index,
                            limit: limit.slot(self.slots).index,
                            step: *step,
                            back_edge: *back_edge,
                        },
                        labels[head.index()],
                        *update,
                    )?;
                    return self.edge(&edges[1], transfer(else_block), span, cancel);
                }
                // Conditional words may only branch forward. A resolved label
                // can be a polling edge, and a copied edge must run its moves.
                let direct = |arm: usize, target: BlockId| {
                    self.release
                        && edges[arm].is_empty()
                        && !self.asm.is_bound(labels[target.index()])
                };
                let direct_else = direct(1, else_block);
                let jump_on_true =
                    (next == Some(else_block) || !direct_else) && direct(0, then_block);
                let target = if jump_on_true {
                    labels[then_block.index()]
                } else if direct_else {
                    labels[else_block.index()]
                } else {
                    self.asm.label()
                };
                if let Some(TailKind::Compare { lhs, rhs, invert }) = tail {
                    let lhs = self.slots.value(*lhs).index;
                    let invert = *invert ^ jump_on_true;
                    let branch = match *rhs {
                        Comparison::Equal(rhs) => Relative::Compare {
                            opcode: Opcode::JumpIfEqI32,
                            invert,
                            lhs,
                            rhs: self.slots.value(rhs).index,
                        },
                        Comparison::Less(rhs) => Relative::Compare {
                            opcode: Opcode::JumpIfLtI32,
                            invert,
                            lhs,
                            rhs: self.slots.value(rhs).index,
                        },
                        Comparison::LessImmediate(imm) => Relative::CompareImm { lhs, imm, invert },
                    };
                    self.asm.relative(branch, target, span)?;
                } else {
                    let (input, when) = match tail {
                        Some(TailKind::Negated(test)) => (*test, !jump_on_true),
                        _ => (cond, jump_on_true),
                    };
                    self.asm
                        .transfer(target, Some((self.slots.value(input).index, when)), span);
                }
                if jump_on_true {
                    return self.edge(&edges[1], transfer(else_block), span, cancel);
                }
                if direct_else {
                    return self.edge(&edges[0], transfer(then_block), span, cancel);
                }
                self.edge(&edges[0], Some(labels[then_block.index()]), span, cancel)?;
                self.asm.bind(target);
                self.edge(&edges[1], transfer(else_block), span, cancel)
            }
            Terminator::Return(value) => {
                let (op, operands) = match value.map(|value| self.slots.value(value)) {
                    Some(slot)
                        if *self.slots.ty(slot).semantic_type().kind()
                            == TyKind::Builtin(BuiltinType::Unit) =>
                    {
                        (Opcode::ReturnUnit, Operands::None)
                    }
                    Some(Slot {
                        bank: SlotBank::Ref,
                        index,
                    }) => (Opcode::ReturnRef, Operands::A { a: index }),
                    Some(Slot {
                        bank: SlotBank::Scalar,
                        index,
                    }) => (Opcode::ReturnScalar, Operands::A { a: index }),
                    None => (Opcode::ReturnUnit, Operands::None),
                };
                self.asm.op(op, operands, span)
            }
            Terminator::Unreachable => self.asm.op(Opcode::Trap, Operands::None, span),
        }
    }

    fn edge(
        &mut self,
        copies: &[EdgeCopy],
        target: Option<Label>,
        span: Span,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        for &(dst, src) in copies {
            check_cancel(cancel)?;
            self.copy(dst, src, span)?;
        }
        if let Some(target) = target {
            self.asm.transfer(target, None, span);
        }
        Ok(())
    }
}
