//! Reinterpret SSA bits only at the operation. Use IEEE semantics without fast math.
use super::Integer;
use crate::function::{Function, operand, width};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::builtin_representation,
    jit::{JitVmCtx, ScalarOperand},
    numeric_exec::payload::{comparison::Comparison, operation::FloatType},
};
use kagari_types::scalar::IntegerType;
use std::{fmt::Write, mem::offset_of};

fn layout(domain: FloatType) -> (&'static str, u32) {
    match domain {
        FloatType::F32 => ("float", 32),
        FloatType::F64 => ("double", 64),
    }
}

pub(super) struct Float<'a> {
    ir: &'a mut String,
    dst: u32,
    domain: FloatType,
}

impl<'a> Float<'a> {
    pub(super) fn new(function: &'a mut Function<'_>, dst: u32, domain: FloatType) -> Self {
        function.floats = true;
        Self {
            ir: function.ir,
            dst,
            domain,
        }
    }

    fn input(&mut self, name: &str, value: ScalarOperand) {
        let (ty, bits) = layout(self.domain);
        writeln!(
            self.ir,
            "  %{name}{} = bitcast i{bits} {} to {ty}",
            self.dst,
            operand(value)
        )
        .unwrap();
    }

    fn finish(&mut self, target: FloatType) {
        let dst = self.dst;
        let (ty, bits) = layout(target);
        writeln!(self.ir, "  %v{dst} = bitcast {ty} %fp{dst} to i{bits}").unwrap();
    }

    pub(super) fn binary(mut self, kind: &str, lhs: ScalarOperand, rhs: ScalarOperand) {
        self.input("left", lhs);
        self.input("right", rhs);
        let dst = self.dst;
        let (ty, _) = layout(self.domain);
        writeln!(self.ir, "  %fp{dst} = {kind} {ty} %left{dst}, %right{dst}").unwrap();
        self.finish(self.domain);
    }

    pub(super) fn negate(mut self, value: ScalarOperand) {
        self.input("left", value);
        let dst = self.dst;
        let (ty, _) = layout(self.domain);
        writeln!(self.ir, "  %fp{dst} = fneg {ty} %left{dst}").unwrap();
        self.finish(self.domain);
    }

    pub(super) fn remainder(mut self, lhs: ScalarOperand, rhs: ScalarOperand) {
        // frem can introduce an unresolved fmod dependency. Both native
        // backends use the same noncollecting Compact leaf.
        let offset = match self.domain {
            FloatType::F32 => offset_of!(JitVmCtx, rem_f32),
            FloatType::F64 => offset_of!(JitVmCtx, rem_f64),
        };
        self.input("left", lhs);
        self.input("right", rhs);
        let dst = self.dst;
        let (ty, _) = layout(self.domain);
        writeln!(
            self.ir,
            "  %rem_addr{dst} = getelementptr i8, ptr %ctx, i64 {offset}
  %rem{dst} = load ptr, ptr %rem_addr{dst}
  %fp{dst} = call {ty} %rem{dst}({ty} %left{dst}, {ty} %right{dst})"
        )
        .unwrap();
        self.finish(self.domain);
    }

    pub(super) fn compare(mut self, condition: Comparison, lhs: ScalarOperand, rhs: ScalarOperand) {
        let predicate = match condition {
            Comparison::Eq => "oeq",
            Comparison::NotEq => "une",
            Comparison::Lt => "olt",
            Comparison::Le => "ole",
            Comparison::Gt => "ogt",
            Comparison::Ge => "oge",
        };
        self.input("left", lhs);
        self.input("right", rhs);
        let dst = self.dst;
        let (ty, _) = layout(self.domain);
        writeln!(
            self.ir,
            "  %v{dst} = fcmp {predicate} {ty} %left{dst}, %right{dst}"
        )
        .unwrap();
    }

    pub(super) fn convert(mut self, value: ScalarOperand, target: FloatType) {
        let dst = self.dst;
        let (from, bits) = layout(self.domain);
        if target == self.domain {
            self.input("fp", value);
        } else {
            self.input("left", value);
            let (to, n) = layout(target);
            let cast = if n > bits { "fpext" } else { "fptrunc" };
            writeln!(self.ir, "  %fp{dst} = {cast} {from} %left{dst} to {to}").unwrap();
        }
        self.finish(target);
    }

    pub(super) fn convert_integer(
        mut self,
        value: ScalarOperand,
        source: IntegerType,
    ) -> Result<(), BackendCompileError> {
        let from = width(builtin_representation(source.builtin_type()))?;
        let (to, _) = layout(self.domain);
        let cast = if source.layout().1 {
            "sitofp"
        } else {
            "uitofp"
        };
        writeln!(
            self.ir,
            "  %fp{} = {cast} i{from} {} to {to}",
            self.dst,
            operand(value)
        )
        .unwrap();
        self.finish(self.domain);
        Ok(())
    }

    pub(super) fn saturate(
        mut self,
        value: ScalarOperand,
        target: IntegerType,
    ) -> Result<(), BackendCompileError> {
        let result = Integer::new(target, self.dst)?;
        let (n, signed) = target.layout();
        let sign = if signed { "s" } else { "u" };
        let (ty, bits) = layout(self.domain);
        self.input("left", value);
        writeln!(
            self.ir,
            "  {} = call i{n} @llvm.fpto{sign}i.sat.i{n}.f{bits}({ty} %left{})",
            result.result(),
            self.dst
        )
        .unwrap();
        result.pack(self.ir);
        Ok(())
    }
}
