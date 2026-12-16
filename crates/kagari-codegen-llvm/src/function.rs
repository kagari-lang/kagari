//! Block parameters and the public Compact entry ABI.
mod dispatch;

use crate::invalid;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::check_cancel, diagnostic::BackendCompileError};
use kagari_exec::{
    abi::{
        native_call::{EXECUTION_CANCELLATION, JIT_STATUS_OK},
        representation::ValueType,
    },
    jit::{
        BlockParams, Home, JitBody, JitInstruction, JitSlot, JitTrap, JitVmCtx, JumpKind, PollSite,
        ScalarCondition, ScalarOperand, ScalarTerminator,
    },
    native_bundle::symbol,
    operations::LoopPredicate,
};
use kagari_types::{arithmetic::IntegerBinaryOp, scalar::IntegerType};
use std::{fmt::Write, mem::offset_of};

pub(crate) struct Function<'a> {
    pub(crate) ir: &'a mut String,
    pub(crate) body: &'a JitBody,
    pub(crate) floats: bool,
    data: String,
}

impl<'a> Function<'a> {
    pub(crate) fn emit(
        ir: &'a mut String,
        index: u32,
        body: &'a JitBody,
        cancel: &CancellationToken,
    ) -> Result<bool, BackendCompileError> {
        if body.banked() {
            return Err(BackendCompileError::unsupported("managed LLVM body"));
        }
        let mut f = Self {
            ir,
            body,
            floats: false,
            data: String::new(),
        };
        writeln!(
            f.ir,
            "\ndefine i32 @{}(ptr %ctx, ptr %args, ptr %out) nounwind uwtable {{\nentry:",
            symbol(index)
        )
        .unwrap();
        for id in 0..body.param_count {
            check_cancel(cancel)?;
            let bits = width(f.carrier(id as u32)?)?;
            let name = if bits == 64 { "v" } else { "bits" };
            writeln!(
                f.ir,
                "  %arg{id} = getelementptr i64, ptr %args, i64 {id}
  %{name}{id} = load i64, ptr %arg{id}"
            )
            .unwrap();
            if bits != 64 {
                writeln!(f.ir, "  %v{id} = trunc i64 %bits{id} to i{bits}").unwrap();
            }
        }
        writeln!(f.ir, "  br label %b0").unwrap();
        for (n, block) in body.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            writeln!(f.ir, "b{n}:").unwrap();
            if let Some(join) = block.parameters.get(&body.ssa.joins) {
                for (dst, inputs) in join.columns() {
                    let ty = width(f.carrier(dst)?)?;
                    write!(f.ir, "  %v{dst} = phi i{ty} ").unwrap();
                    for (i, (&from, value)) in join.predecessors().iter().zip(inputs).enumerate() {
                        check_cancel(cancel)?;
                        if i != 0 {
                            f.ir.push_str(", ");
                        }
                        if from == BlockParams::ENTRY {
                            write!(f.ir, "[ %v{value}, %entry ]").unwrap();
                        } else {
                            write!(f.ir, "[ %v{value}, %e{from}_{n} ]").unwrap();
                        }
                    }
                    f.ir.push('\n');
                }
            }
            for op in &block.instructions {
                check_cancel(cancel)?;
                f.operation(op)?;
            }
            f.terminate(n, &block.terminator, cancel)?;
        }
        writeln!(f.ir, "}}").unwrap();
        f.ir.push_str(&f.data);
        Ok(f.floats)
    }

    fn carrier(&self, id: u32) -> Result<ValueType, BackendCompileError> {
        let Some(&Home::Scalar(home)) = self.body.ssa.homes.get(id as usize) else {
            return Err(invalid("expected a scalar SSA definition"));
        };
        self.body
            .slots
            .get(home as usize)
            .copied()
            .ok_or_else(|| invalid("missing scalar slot"))
    }

    fn operation(&mut self, op: &JitInstruction) -> Result<(), BackendCompileError> {
        match *op {
            JitInstruction::Constant { dst, bits } => {
                let ty = width(self.carrier(dst)?)?;
                writeln!(self.ir, "  %v{dst} = add i{ty} 0, {}", bits as i64).unwrap();
            }
            JitInstruction::Copy { dst, src } => {
                let ty = width(self.carrier(dst)?)?;
                writeln!(self.ir, "  %v{dst} = add i{ty} 0, %v{src}").unwrap();
            }
            JitInstruction::Numeric {
                pc,
                op,
                dst,
                lhs,
                rhs,
            } => {
                self.numeric(pc, op, dst, lhs, rhs)?;
            }
            _ => return Err(BackendCompileError::unsupported("LLVM scalar operation")),
        }
        Ok(())
    }

    fn terminate(
        &mut self,
        n: usize,
        term: &ScalarTerminator,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        match *term {
            ScalarTerminator::Return { pc, value } => {
                match value {
                    JitSlot::Empty => {}
                    JitSlot::Root(_) => {
                        return Err(BackendCompileError::unsupported("LLVM root result"));
                    }
                    JitSlot::Scalar(id) => {
                        let ty = self.carrier(id)?;
                        let bits = width(ty)?;
                        if bits == 64 {
                            writeln!(self.ir, "  store i64 %v{id}, ptr %out").unwrap();
                        } else {
                            let extend = if ty == ValueType::I32 { "sext" } else { "zext" };
                            writeln!(
                                self.ir,
                                "  %result{n} = {extend} i{bits} %v{id} to i64
  store i64 %result{n}, ptr %out"
                            )
                            .unwrap();
                        }
                    }
                }
                let offset = offset_of!(JitVmCtx, return_pc);
                writeln!(
                    self.ir,
                    "  %pc{n} = getelementptr i8, ptr %ctx, i64 {offset}
  store i64 {pc}, ptr %pc{n}
  ret i32 {JIT_STATUS_OK}"
                )
                .unwrap();
            }
            ScalarTerminator::Trap { pc } => self.trap(JitTrap::Trap, pc)?,
            ScalarTerminator::Jump { target, kind } => {
                if EXECUTION_CANCELLATION && let JumpKind::BackEdge(pc) = kind {
                    self.poll(n, PollSite::Instruction(pc));
                }
                writeln!(self.ir, "  br label %e{n}_{target}").unwrap();
            }
            ScalarTerminator::Branch { condition, yes, no } => {
                let test = match condition {
                    ScalarCondition::Truthy(id) => format!("%v{id}"),
                    ScalarCondition::EqualI32 { lhs, rhs } => {
                        writeln!(self.ir, "  %test{n} = icmp eq i32 %v{lhs}, %v{rhs}").unwrap();
                        format!("%test{n}")
                    }
                    ScalarCondition::LessI32 { lhs, rhs } => {
                        writeln!(
                            self.ir,
                            "  %test{n} = icmp slt i32 %v{lhs}, {}",
                            operand(rhs)
                        )
                        .unwrap();
                        format!("%test{n}")
                    }
                };
                writeln!(
                    self.ir,
                    "  br i1 {test}, label %e{n}_{yes}, label %e{n}_{no}"
                )
                .unwrap();
            }
            ScalarTerminator::Switch {
                slot,
                ref cases,
                default,
            } => return self.switch(n, slot, cases, default, cancel),
            ScalarTerminator::Select(ref table) => self.selection(n, table, cancel)?,
            ScalarTerminator::ForLoop {
                predicate,
                pc,
                index,
                next,
                limit,
                step,
                back,
                exit,
            } => {
                let domain = match self.carrier(index)? {
                    ValueType::I32 => IntegerType::I32,
                    ValueType::I64 => IntegerType::I64,
                    _ => return Err(invalid("invalid loop carrier")),
                };
                let bits = domain.layout().0;
                self.integer(
                    pc as usize,
                    domain,
                    IntegerBinaryOp::Add,
                    next,
                    ScalarOperand::Slot(index),
                    ScalarOperand::Immediate(step),
                )?;
                let cmp = match predicate {
                    LoopPredicate::Less => "slt",
                    LoopPredicate::NotEqual => "ne",
                };
                writeln!(
                    self.ir,
                    "  %again{n} = icmp {cmp} i{bits} %v{next}, %v{limit}"
                )
                .unwrap();
                if EXECUTION_CANCELLATION {
                    writeln!(
                        self.ir,
                        "  br i1 %again{n}, label %poll{n}, label %e{n}_{exit}\npoll{n}:"
                    )
                    .unwrap();
                    self.poll(n, PollSite::ForLoopBackEdge(pc as usize));
                    writeln!(self.ir, "  br label %e{n}_{back}").unwrap();
                } else {
                    writeln!(
                        self.ir,
                        "  br i1 %again{n}, label %e{n}_{back}, label %e{n}_{exit}"
                    )
                    .unwrap();
                }
            }
            _ => return Err(BackendCompileError::unsupported("LLVM control transfer")),
        }
        // Keep one stable phi predecessor per projected edge, even after
        // overflow exits, polls and two outcomes with the same destination.
        let mut previous = None;
        for to in term.successors() {
            if previous != Some(to) {
                self.edge(n, to);
                previous = Some(to);
            }
        }
        Ok(())
    }

    fn edge(&mut self, n: usize, to: usize) {
        writeln!(self.ir, "e{n}_{to}:\n  br label %b{to}").unwrap();
    }

    fn poll(&mut self, n: usize, site: PollSite) {
        let offset = offset_of!(JitVmCtx, poll);
        let site = site.encode();
        writeln!(
            self.ir,
            "  %runtime{n} = load ptr, ptr %ctx
  %addr{n} = getelementptr i8, ptr %ctx, i64 {offset}
  %callback{n} = load ptr, ptr %addr{n}
  %status{n} = call i32 %callback{n}(ptr %runtime{n}, i64 {site})
  %ok{n} = icmp eq i32 %status{n}, {JIT_STATUS_OK}
  br i1 %ok{n}, label %resume{n}, label %stop{n}
stop{n}:
  ret i32 %status{n}
resume{n}:"
        )
        .unwrap();
    }

    pub(crate) fn trap(&mut self, trap: JitTrap, pc: usize) -> Result<(), BackendCompileError> {
        let status = trap
            .status(pc)
            .ok_or_else(|| invalid("unrepresentable fault PC"))?;
        writeln!(self.ir, "  ret i32 {status}").unwrap();
        Ok(())
    }
}

pub(crate) fn operand(value: ScalarOperand) -> String {
    match value {
        ScalarOperand::Slot(id) => format!("%v{id}"),
        ScalarOperand::Immediate(bits) => bits.to_string(),
    }
}

pub(crate) fn width(ty: ValueType) -> Result<u32, BackendCompileError> {
    match ty {
        ValueType::I32 | ValueType::Char | ValueType::F32 => Ok(32),
        ValueType::I64 | ValueType::U64 | ValueType::F64 => Ok(64),
        ValueType::Bool | ValueType::Unit => Ok(1),
        _ => Err(BackendCompileError::unsupported(
            "LLVM scalar representation",
        )),
    }
}
