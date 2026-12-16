//! Fixed-width operations with local word-PC exits before invalid IR.
use crate::function::{Function, operand};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    jit::{JitTrap, ScalarOperand},
    numeric_exec::payload::{
        comparison::{Comparison, ComparisonDomain},
        operation::ScalarOperation,
    },
};
use kagari_types::{
    arithmetic::{IntegerBinaryOp, OverflowPolicy},
    scalar::IntegerType,
};
use std::fmt::Write;

impl Function<'_> {
    pub(crate) fn numeric(
        &mut self,
        pc: usize,
        op: ScalarOperation,
        dst: u32,
        lhs: ScalarOperand,
        rhs: ScalarOperand,
    ) -> Result<(), BackendCompileError> {
        match op {
            ScalarOperation::Integer {
                domain: IntegerType::I32,
                op,
            } => self.integer(pc, op, dst, lhs, rhs),
            ScalarOperation::Compare {
                domain: ComparisonDomain::I32,
                condition,
            } => {
                let predicate = match condition {
                    Comparison::Eq => "eq",
                    Comparison::NotEq => "ne",
                    Comparison::Lt => "slt",
                    Comparison::Le => "sle",
                    Comparison::Gt => "sgt",
                    Comparison::Ge => "sge",
                };
                writeln!(
                    self.ir,
                    "  %v{dst} = icmp {predicate} i32 {}, {}",
                    operand(lhs),
                    operand(rhs)
                )
                .unwrap();
                Ok(())
            }
            _ => Err(BackendCompileError::unsupported("LLVM numeric operation")),
        }
    }

    pub(crate) fn integer(
        &mut self,
        pc: usize,
        op: IntegerBinaryOp,
        dst: u32,
        lhs: ScalarOperand,
        rhs: ScalarOperand,
    ) -> Result<(), BackendCompileError> {
        let operation = match op {
            IntegerBinaryOp::Add => "add",
            IntegerBinaryOp::Sub => "sub",
            IntegerBinaryOp::Mul => "mul",
            IntegerBinaryOp::Div => "sdiv",
            IntegerBinaryOp::Rem => "srem",
        };
        let lhs = operand(lhs);
        let rhs = operand(rhs);
        if matches!(op, IntegerBinaryOp::Div | IntegerBinaryOp::Rem) {
            let zero = match op {
                IntegerBinaryOp::Div => JitTrap::DivideByZero,
                _ => JitTrap::RemainderByZero,
            };
            writeln!(
                self.ir,
                "  %zero{dst} = icmp eq i32 {rhs}, 0
  br i1 %zero{dst}, label %zero_exit{dst}, label %nonzero{dst}
zero_exit{dst}:"
            )
            .unwrap();
            self.trap(zero, pc)?;
            writeln!(
                self.ir,
                "nonzero{dst}:
  %min{dst} = icmp eq i32 {lhs}, -2147483648
  %neg{dst} = icmp eq i32 {rhs}, -1
  %overflow{dst} = and i1 %min{dst}, %neg{dst}"
            )
            .unwrap();
            self.check_overflow(dst, pc)?;
        } else if self.body.overflow == OverflowPolicy::Checked {
            writeln!(self.ir, "  %pair{dst} = call {{i32, i1}} @llvm.s{operation}.with.overflow.i32(i32 {lhs}, i32 {rhs})
  %overflow{dst} = extractvalue {{i32, i1}} %pair{dst}, 1").unwrap();
            self.check_overflow(dst, pc)?;
            writeln!(
                self.ir,
                "  %v{dst} = extractvalue {{i32, i1}} %pair{dst}, 0"
            )
            .unwrap();
            return Ok(());
        }
        writeln!(self.ir, "  %v{dst} = {operation} i32 {lhs}, {rhs}").unwrap();
        Ok(())
    }

    fn check_overflow(&mut self, dst: u32, pc: usize) -> Result<(), BackendCompileError> {
        writeln!(
            self.ir,
            "  br i1 %overflow{dst}, label %fail{dst}, label %continue{dst}\nfail{dst}:"
        )
        .unwrap();
        self.trap(JitTrap::Overflow, pc)?;
        writeln!(self.ir, "continue{dst}:").unwrap();
        Ok(())
    }
}
