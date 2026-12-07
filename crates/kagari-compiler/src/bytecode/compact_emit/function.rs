use crate::bytecode::compact_emit::{
    EmitError, FunctionError,
    assembly::{Assembly, Label},
    check_cancel, check_limit, function_error,
    fusion::{Fusions, Selected},
    liveness::intervals,
    metadata::{Constants, Links, Origins, signature},
    slots::{EdgeCopy, MAX_BANK, Slot, Slots},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_bytecode::{
    compact::{
        program::{CompactFunction, FuncDebugInfo, SlotBank, SlotType, TypedConstant},
        word::{Opcode, Operands, ResultSlot},
    },
    instruction::ConstantOperand,
};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, operations::BinaryOp};
use kagari_mir::{
    analysis::FunctionAnalysis,
    function::MirFunction,
    instruction::{CallTarget, Constant, Instruction as MirInstruction, MirValue, Terminator},
    program::ProgramFunctionRef,
};
use kagari_types::{integer::IntegerOp, scalar::BuiltinType, ty::TyKind};

pub(super) enum Optimization<'a> {
    None,
    Reuse {
        analysis: &'a FunctionAnalysis,
        fuse_immediates: bool,
    },
}

pub(super) fn lower(
    function: &MirFunction,
    module: usize,
    links: &Links<'_>,
    origins: &Origins<'_>,
    constants: &mut Constants,
    optimization: Optimization<'_>,
    cancel: &CancellationToken,
) -> Result<CompactFunction, EmitError> {
    let span = function.debug.source_span;
    let unsupported = |what| function_error(function, span, FunctionError::Unsupported(what));
    if function.effects.may_suspend {
        return Err(unsupported("async function"));
    }
    if function.instance.generated.is_some() {
        return Err(unsupported("generated function"));
    }
    let signature = signature(function);
    if signature.result.is_never() {
        return Err(unsupported("never-returning function"));
    }
    let mut fusions = Fusions::default();
    let ranges = match optimization {
        Optimization::None => None,
        Optimization::Reuse {
            analysis,
            fuse_immediates,
        } => {
            if fuse_immediates {
                fusions = Fusions::select(function, cancel)?;
            }
            Some(intervals(function, analysis, &fusions, cancel)?)
        }
    };
    let mut slots = Slots::new(function, ranges, cancel)?;
    for parameter in &function.params {
        if matches!(slots.ty(slots.local(parameter.local)), SlotType::Cell(_)) {
            return Err(unsupported("cell parameter"));
        }
    }
    let origin = origins
        .function(function)
        .map_err(|e| function_error(function, span, e))?;
    let edges = plan_edges(function, &mut slots, cancel)?;
    let mut asm = Assembly::new(function);
    let labels: Vec<_> = function.blocks.iter().map(|_| asm.label()).collect();
    let mut lower = Lowering {
        function,
        module,
        links,
        constants,
        slots: &slots,
        asm,
        max_out: Window::default(),
    };
    for (index, block) in function.emission_order() {
        check_cancel(cancel)?;
        lower.asm.bind(labels[index]);
        if index == function.entry.index() {
            lower.asm.op(Opcode::Poll, Operands::None, span)?;
        }
        for (i, instruction) in fusions.instructions(index, block) {
            check_cancel(cancel)?;
            let span = block.instruction_spans.get(i).copied().unwrap_or(span);
            match instruction {
                Selected::Mir(instruction) => lower.instruction(instruction, span)?,
                Selected::Immediate(immediate) => lower.asm.op(
                    immediate.opcode,
                    Operands::AluImm {
                        dst: slots.value(immediate.dst).index,
                        lhs: slots.value(immediate.lhs).index,
                        imm: i32::from(immediate.imm),
                    },
                    span,
                )?,
            }
        }
        lower.terminator(
            block.terminator.as_ref().expect("sealed terminator"),
            &edges[index],
            &labels,
            block.terminator_span.unwrap_or(span),
            cancel,
        )?;
    }
    let Lowering { asm, max_out, .. } = lower;
    let (words, origins) = asm.finish(
        |span| {
            origin
                .at(span)
                .map_err(|e| function_error(function, span, e))
        },
        cancel,
    )?;
    Ok(CompactFunction {
        identity: function.instance.clone(),
        signature,
        refs: slots.refs,
        scalars: slots.scalars,
        max_out_refs: max_out.refs as u16,
        max_out_scalars: max_out.scalars as u16,
        is_async: false,
        words,
        switches: vec![],
        debug: FuncDebugInfo {
            origins,
            locals: vec![],
        },
    })
}

type Edges = [Vec<EdgeCopy>; 2];

fn plan_edges(
    function: &MirFunction,
    slots: &mut Slots,
    cancel: &CancellationToken,
) -> Result<Vec<Edges>, EmitError> {
    let mut plans = Vec::with_capacity(function.blocks.len());
    for block in &function.blocks {
        check_cancel(cancel)?;
        let targets = match block.terminator.as_ref().expect("sealed terminator") {
            Terminator::Jump(target) => [Some(*target), None],
            Terminator::Branch {
                then_block,
                else_block,
                ..
            } => [Some(*then_block), Some(*else_block)],
            Terminator::Return(_) | Terminator::Unreachable => [None, None],
        };
        let mut edges = [vec![], vec![]];
        for (index, target) in targets.into_iter().enumerate() {
            if let Some(target) = target {
                edges[index] = slots.edge(
                    function,
                    block.terminator_span.unwrap_or(function.debug.source_span),
                    &function.blocks[target.index()].parameters,
                    &block.edge_arguments[index],
                    cancel,
                )?;
            }
        }
        plans.push(edges);
    }
    Ok(plans)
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
    constants: &'a mut Constants,
    slots: &'a Slots,
    asm: Assembly<'a>,
    max_out: Window,
}

impl Lowering<'_, '_> {
    fn instruction(&mut self, instruction: &MirInstruction, span: Span) -> Result<(), EmitError> {
        match *instruction {
            MirInstruction::LoadConst { dst, ref constant } => {
                self.load(self.slots.value(dst), constant, span)
            }
            MirInstruction::LoadLocal { dst, local } => {
                self.copy(self.slots.value(dst), self.slots.local(local), span)
            }
            MirInstruction::StoreLocal { local, src } => {
                self.copy(self.slots.local(local), self.slots.value(src), span)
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
            MirInstruction::Await { .. } | MirInstruction::MakeFuture { .. } => {
                Err(self.unsupported(span, "Await/MakeFuture"))
            }
            MirInstruction::MakeClosure { .. } => Err(self.unsupported(span, "MakeClosure")),
            MirInstruction::Convert { .. } => Err(self.unsupported(span, "numeric conversion")),
            MirInstruction::Numeric { .. } | MirInstruction::Unary { .. } => {
                Err(self.unsupported(span, "unary operation"))
            }
            MirInstruction::LoadModule { .. } | MirInstruction::StoreModule { .. } => {
                Err(self.unsupported(span, "static load/store"))
            }
            MirInstruction::HostGetField { .. } | MirInstruction::HostSetField { .. } => {
                Err(self.unsupported(span, "Host field access"))
            }
            MirInstruction::MakeCell { .. }
            | MirInstruction::ReadCell { .. }
            | MirInstruction::WriteCell { .. } => Err(self.unsupported(span, "cell operations")),
            MirInstruction::MakeInterface { .. } | MirInstruction::UpcastInterface { .. } => {
                Err(self.unsupported(span, "interface conversion"))
            }
            MirInstruction::MakeTuple { .. }
            | MirInstruction::MakeRange { .. }
            | MirInstruction::RepeatArray { .. }
            | MirInstruction::MakeArray { .. }
            | MirInstruction::MakeStruct { .. }
            | MirInstruction::MakeEnum { .. } => {
                Err(self.unsupported(span, "aggregate construction"))
            }
            MirInstruction::TestEnumVariant { .. }
            | MirInstruction::ReadEnumPayload { .. }
            | MirInstruction::ReadAggregateField { .. }
            | MirInstruction::WriteAggregateField { .. }
            | MirInstruction::ReadAggregateIndex { .. }
            | MirInstruction::WriteAggregateIndex { .. } => {
                Err(self.unsupported(span, "aggregate access"))
            }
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
        let value = match *constant {
            Constant::Unit => ConstantOperand::Unit,
            Constant::Bool(value) => ConstantOperand::Bool(value),
            Constant::I32(value) => ConstantOperand::I32(value),
            Constant::I64(value) => ConstantOperand::I64(value),
            Constant::U64(value) => ConstantOperand::U64(value),
            Constant::F32(value) => ConstantOperand::F32(value),
            Constant::F64(value) => ConstantOperand::F64(value),
            Constant::Char(value) => ConstantOperand::Char(value),
            Constant::Str(_) => return Err(self.unsupported(span, "string constant")),
        };
        let constant = TypedConstant { ty, value };
        if !constant.is_canonical() {
            return Err(self.unsupported(span, "constant payload does not fit its exact type"));
        }
        let index = self
            .constants
            .insert(constant)
            .map_err(|e| function_error(self.function, span, e))?;
        self.asm.op(
            Opcode::LoadConst,
            Operands::Index {
                reg: dst.index,
                index,
            },
            span,
        )
    }

    fn binary(
        &mut self,
        dst: MirValue,
        op: BinaryOp,
        lhs: MirValue,
        rhs: MirValue,
        span: Span,
    ) -> Result<(), EmitError> {
        let (dst, lhs, rhs) = (
            self.slots.value(dst),
            self.slots.value(lhs),
            self.slots.value(rhs),
        );
        let input = self.slots.ty(lhs);
        let output = self.slots.ty(dst);
        if input != self.slots.ty(rhs) || lhs.bank != SlotBank::Scalar {
            return Err(self.unsupported(span, "binary operand types"));
        }
        let ty = input.semantic_type().kind();
        let op = match op {
            BinaryOp::Numeric(operation) if *ty == TyKind::Builtin(operation.input) => {
                match operation.op {
                    IntegerOp::CheckedAdd => BinaryOp::Add,
                    IntegerOp::CheckedSub => BinaryOp::Sub,
                    IntegerOp::CheckedMul => BinaryOp::Mul,
                    _ => return Err(self.unsupported(span, "numeric operator")),
                }
            }
            op => op,
        };
        let (opcode, lhs, rhs) = match (ty, op) {
            (TyKind::Builtin(BuiltinType::I32), BinaryOp::Eq | BinaryOp::Lt | BinaryOp::Gt)
                if *output.semantic_type().kind() == TyKind::Builtin(BuiltinType::Bool) =>
            {
                match op {
                    BinaryOp::Eq => (Opcode::EqI32, lhs, rhs),
                    BinaryOp::Lt => (Opcode::LtI32, lhs, rhs),
                    _ => (Opcode::LtI32, rhs, lhs),
                }
            }
            _ if input == output => {
                let opcode = match (ty, op) {
                    (TyKind::Builtin(BuiltinType::I32), BinaryOp::Add) => Opcode::AddI32,
                    (TyKind::Builtin(BuiltinType::I32), BinaryOp::Sub) => Opcode::SubI32,
                    (TyKind::Builtin(BuiltinType::I32), BinaryOp::Mul) => Opcode::MulI32,
                    (TyKind::Builtin(BuiltinType::I64), BinaryOp::Add) => Opcode::AddI64,
                    (TyKind::Builtin(BuiltinType::I64), BinaryOp::Sub) => Opcode::SubI64,
                    _ => return Err(self.unsupported(span, "binary operator for exact type")),
                };
                (opcode, lhs, rhs)
            }
            _ => return Err(self.unsupported(span, "binary operator for exact type")),
        };
        self.asm.op(
            opcode,
            Operands::Abc {
                a: dst.index,
                b: lhs.index,
                c: rhs.index,
            },
            span,
        )
    }

    fn call(
        &mut self,
        dst: Option<MirValue>,
        callee: &CallTarget,
        args: &[MirValue],
        span: Span,
    ) -> Result<(), EmitError> {
        let target = match callee {
            CallTarget::Function(function) => ProgramFunctionRef {
                module: self.module,
                function: *function,
            },
            CallTarget::SourceFunction(contract) => self
                .links
                .mir
                .function(&ConcreteFunctionIdentity {
                    declaration: contract.declaration.clone(),
                    arguments: contract.arguments.clone(),
                    generated: None,
                })
                .expect("sealed source call target"),
            CallTarget::Native(_) => return Err(self.unsupported(span, "native call")),
            CallTarget::InterfaceMethod(_) => return Err(self.unsupported(span, "interface call")),
            CallTarget::Value(_) | CallTarget::Closure { .. } => {
                return Err(self.unsupported(span, "indirect call"));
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
        let unit = *result_ty.kind() == TyKind::Builtin(BuiltinType::Unit);
        if result_ty.is_never() {
            return Err(self.unsupported(span, "never-returning call"));
        }
        let dst = dst.map(|dst| self.slots.value(dst));
        if dst.is_some_and(|dst| self.slots.ty(dst) != &SlotType::Value(result_ty.clone())) {
            return Err(self.unsupported(span, "direct call result type"));
        }
        let result = if unit {
            ResultSlot::Unit
        } else {
            let dst = dst.expect("sealed call destination");
            match dst.bank {
                SlotBank::Ref => ResultSlot::Ref(dst.index),
                SlotBank::Scalar => ResultSlot::Scalar(dst.index),
            }
        };
        let ref_base = self.slots.refs.len() as u32;
        let scalar_base = self.slots.scalars.len() as u32;
        let mut window = Window::default();
        // MIR operands already hold evaluated arguments in local slots. Nothing
        // that can call, trap, or suspend is emitted between window writes and CallDirect.
        for (index, &arg) in args.iter().enumerate() {
            let src = self.slots.value(arg);
            if self.slots.ty(src) != &SlotType::Value(callee.semantic.params[&index].clone()) {
                return Err(self.unsupported(span, "direct call argument type"));
            }
            let (base, op) = match src.bank {
                SlotBank::Ref => (ref_base, Opcode::MoveToOutRef),
                SlotBank::Scalar => (scalar_base, Opcode::MoveToOutScalar),
            };
            let a = base + window.next(src.bank);
            check_limit(
                a as usize + 1,
                MAX_BANK,
                "compact bank including call window",
            )
            .map_err(|e| function_error(self.function, span, e))?;
            self.asm.op(op, Operands::Ab { a, b: src.index }, span)?;
        }
        self.max_out.refs = self.max_out.refs.max(window.refs);
        self.max_out.scalars = self.max_out.scalars.max(window.scalars);
        self.asm.op(
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base: if window.refs == 0 { 0 } else { ref_base },
                scalar_base: if window.scalars == 0 { 0 } else { scalar_base },
                result,
                target: self
                    .links
                    .function_ref(target.module, target.function)
                    .index() as u32,
            },
            span,
        )?;
        if unit && let Some(dst) = dst {
            self.load(dst, &Constant::Unit, span)?;
        }
        Ok(())
    }

    fn terminator(
        &mut self,
        term: &Terminator,
        edges: &Edges,
        labels: &[Label],
        span: Span,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        match *term {
            Terminator::Jump(target) => self.edge(&edges[0], labels[target.index()], span, cancel),
            Terminator::Branch {
                cond,
                then_block,
                else_block,
            } => {
                let else_edge = self.asm.label();
                self.asm
                    .transfer(else_edge, Some(self.slots.value(cond).index), span);
                self.edge(&edges[0], labels[then_block.index()], span, cancel)?;
                self.asm.bind(else_edge);
                self.edge(&edges[1], labels[else_block.index()], span, cancel)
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
        target: Label,
        span: Span,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        for &(dst, src) in copies {
            check_cancel(cancel)?;
            self.copy(dst, src, span)?;
        }
        self.asm.transfer(target, None, span);
        Ok(())
    }
}
