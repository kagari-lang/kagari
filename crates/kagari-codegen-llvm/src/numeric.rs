//! Execute at the script width, then restore the verified Compact carrier.
mod float;

use crate::{
    function::{Function, operand, width},
    invalid,
};
use float::Float;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::builtin_representation,
    jit::{JitTrap, ScalarOperand},
    numeric_exec::payload::{
        comparison::{Comparison, ComparisonDomain},
        operation::{FloatType, ScalarOperation as Op, ShiftKind},
    },
};
use kagari_types::{
    arithmetic::{IntegerBinaryOp, OverflowPolicy},
    scalar::IntegerType,
};
use std::{cmp::Ordering, fmt::Write};

impl Function<'_> {
    pub(crate) fn numeric(
        &mut self,
        pc: usize,
        op: Op,
        dst: u32,
        lhs: ScalarOperand,
        rhs: Option<ScalarOperand>,
    ) -> Result<(), BackendCompileError> {
        let right = || rhs.ok_or_else(|| invalid("missing right operand"));
        match op {
            Op::Integer { domain, op } => self.integer(pc, domain, op, dst, lhs, right()?)?,
            Op::IntegerNeg(domain) => self.integer(
                pc,
                domain,
                IntegerBinaryOp::Sub,
                dst,
                ScalarOperand::Immediate(0),
                lhs,
            )?,
            Op::Compare { domain, condition } => {
                let (bits, signed) = match domain {
                    ComparisonDomain::I32 => (32, true),
                    ComparisonDomain::I64 => (64, true),
                    ComparisonDomain::U64 => (64, false),
                    ComparisonDomain::Char => (32, false),
                    ComparisonDomain::Scalar => (1, false),
                    ComparisonDomain::F32 | ComparisonDomain::F64 => {
                        let ty = if domain == ComparisonDomain::F32 {
                            FloatType::F32
                        } else {
                            FloatType::F64
                        };
                        Float::new(self, dst, ty).compare(condition, lhs, right()?);
                        return Ok(());
                    }
                };
                let predicate = match (condition, signed) {
                    (Comparison::Eq, _) => "eq",
                    (Comparison::NotEq, _) => "ne",
                    (Comparison::Lt, true) => "slt",
                    (Comparison::Le, true) => "sle",
                    (Comparison::Gt, true) => "sgt",
                    (Comparison::Ge, true) => "sge",
                    (Comparison::Lt, false) => "ult",
                    (Comparison::Le, false) => "ule",
                    (Comparison::Gt, false) => "ugt",
                    (Comparison::Ge, false) => "uge",
                };
                writeln!(
                    self.ir,
                    "  %v{dst} = icmp {predicate} i{bits} {}, {}",
                    operand(lhs),
                    operand(right()?)
                )
                .unwrap();
            }
            Op::Shift { kind, count_domain } => {
                self.shift(pc, dst, kind, count_domain, lhs, right()?)?
            }
            Op::BitAnd(domain) | Op::BitOr(domain) | Op::BitXor(domain) | Op::BitNot(domain) => {
                let ty = Integer::new(domain, dst)?;
                let left = ty.unpack(self.ir, lhs, "lhs");
                let (kind, right) = match op {
                    Op::BitNot(_) => ("xor", "-1".into()),
                    Op::BitAnd(_) => ("and", ty.unpack(self.ir, right()?, "rhs")),
                    Op::BitOr(_) => ("or", ty.unpack(self.ir, right()?, "rhs")),
                    _ => ("xor", ty.unpack(self.ir, right()?, "rhs")),
                };
                writeln!(
                    self.ir,
                    "  {} = {kind} i{} {left}, {right}",
                    ty.result(),
                    ty.bits
                )
                .unwrap();
                ty.pack(self.ir);
            }
            Op::IntegerConvert { source, target } => {
                let from = width(builtin_representation(source.builtin_type()))?;
                let ty = Integer::new(target, dst)?;
                cast(
                    self.ir,
                    &ty.result(),
                    &operand(lhs),
                    from,
                    ty.bits,
                    source.layout().1,
                );
                ty.pack(self.ir);
            }
            Op::BoolToInteger { target } => {
                let bits = width(builtin_representation(target.builtin_type()))?;
                writeln!(self.ir, "  %v{dst} = zext i1 {} to i{bits}", operand(lhs)).unwrap();
            }
            Op::BoolNot => {
                writeln!(self.ir, "  %v{dst} = xor i1 {}, true", operand(lhs)).unwrap();
            }
            Op::FloatAdd(ty) => Float::new(self, dst, ty).binary("fadd", lhs, right()?),
            Op::FloatSub(ty) => Float::new(self, dst, ty).binary("fsub", lhs, right()?),
            Op::FloatMul(ty) => Float::new(self, dst, ty).binary("fmul", lhs, right()?),
            Op::FloatDiv(ty) => Float::new(self, dst, ty).binary("fdiv", lhs, right()?),
            Op::FloatRem(ty) => Float::new(self, dst, ty).remainder(lhs, right()?),
            Op::FloatNeg(ty) => Float::new(self, dst, ty).negate(lhs),
            Op::FloatConvert { source, target } => {
                Float::new(self, dst, source).convert(lhs, target)
            }
            Op::FloatToInteger { source, target } => {
                Float::new(self, dst, source).saturate(lhs, target)?
            }
            Op::IntegerToFloat { source, target } => {
                Float::new(self, dst, target).convert_integer(lhs, source)?
            }
        }
        Ok(())
    }

    pub(crate) fn integer(
        &mut self,
        pc: usize,
        domain: IntegerType,
        op: IntegerBinaryOp,
        dst: u32,
        lhs: ScalarOperand,
        rhs: ScalarOperand,
    ) -> Result<(), BackendCompileError> {
        let ty = Integer::new(domain, dst)?;
        let lhs = ty.unpack(self.ir, lhs, "lhs");
        let rhs = ty.unpack(self.ir, rhs, "rhs");
        let bits = ty.bits;
        let result = ty.result();
        let operation = match op {
            IntegerBinaryOp::Add => "add",
            IntegerBinaryOp::Sub => "sub",
            IntegerBinaryOp::Mul => "mul",
            IntegerBinaryOp::Div => "div",
            IntegerBinaryOp::Rem => "rem",
        };
        let sign = if ty.signed { "s" } else { "u" };
        if matches!(op, IntegerBinaryOp::Div | IntegerBinaryOp::Rem) {
            let zero = if op == IntegerBinaryOp::Div {
                JitTrap::DivideByZero
            } else {
                JitTrap::RemainderByZero
            };
            writeln!(self.ir, "  %zero{dst} = icmp eq i{bits} {rhs}, 0").unwrap();
            self.guard("zero", dst, zero, pc)?;
            if ty.signed {
                let min = domain.bounds().0;
                writeln!(
                    self.ir,
                    "  %min{dst} = icmp eq i{bits} {lhs}, {min}
  %neg{dst} = icmp eq i{bits} {rhs}, -1
  %overflow{dst} = and i1 %min{dst}, %neg{dst}"
                )
                .unwrap();
                self.guard("overflow", dst, JitTrap::Overflow, pc)?;
            }
            writeln!(
                self.ir,
                "  {result} = {sign}{operation} i{bits} {lhs}, {rhs}"
            )
            .unwrap();
        } else if self.body.overflow == OverflowPolicy::Checked {
            // LLVM 22 resolves overloaded intrinsic declarations from the call.
            writeln!(self.ir, "  %pair{dst} = call {{i{bits}, i1}} @llvm.{sign}{operation}.with.overflow.i{bits}(i{bits} {lhs}, i{bits} {rhs})
  %overflow{dst} = extractvalue {{i{bits}, i1}} %pair{dst}, 1").unwrap();
            self.guard("overflow", dst, JitTrap::Overflow, pc)?;
            writeln!(
                self.ir,
                "  {result} = extractvalue {{i{bits}, i1}} %pair{dst}, 0"
            )
            .unwrap();
        } else {
            writeln!(self.ir, "  {result} = {operation} i{bits} {lhs}, {rhs}").unwrap();
        }
        ty.pack(self.ir);
        Ok(())
    }

    fn shift(
        &mut self,
        pc: usize,
        dst: u32,
        kind: ShiftKind,
        count: IntegerType,
        lhs: ScalarOperand,
        rhs: ScalarOperand,
    ) -> Result<(), BackendCompileError> {
        let ty = Integer::new(kind.domain(), dst)?;
        let lhs = ty.unpack(self.ir, lhs, "lhs");
        let rhs = operand(rhs);
        let from = width(builtin_representation(count.builtin_type()))?;
        if count.layout().1 {
            writeln!(self.ir, "  %negative{dst} = icmp slt i{from} {rhs}, 0").unwrap();
            self.guard("negative", dst, JitTrap::ShiftOutOfRange, pc)?;
        }
        let bits = ty.bits;
        let count = if from == bits {
            rhs
        } else {
            let name = format!("%count{dst}");
            cast(self.ir, &name, &rhs, from, bits, false);
            name
        };
        writeln!(
            self.ir,
            "  %masked{dst} = and i{bits} {count}, {}",
            bits - 1
        )
        .unwrap();
        let op = match kind {
            ShiftKind::Left(_) => "shl",
            ShiftKind::Right(_) if ty.signed => "ashr",
            ShiftKind::Right(_) => "lshr",
        };
        writeln!(
            self.ir,
            "  {} = {op} i{bits} {lhs}, %masked{dst}",
            ty.result()
        )
        .unwrap();
        ty.pack(self.ir);
        Ok(())
    }

    fn guard(
        &mut self,
        name: &str,
        dst: u32,
        trap: JitTrap,
        pc: usize,
    ) -> Result<(), BackendCompileError> {
        writeln!(
            self.ir,
            "  br i1 %{name}{dst}, label %fail_{name}{dst}, label %continue_{name}{dst}
fail_{name}{dst}:"
        )
        .unwrap();
        self.trap(trap, pc)?;
        writeln!(self.ir, "continue_{name}{dst}:").unwrap();
        Ok(())
    }
}

struct Integer {
    dst: u32,
    bits: u32,
    signed: bool,
    carrier: u32,
}

impl Integer {
    fn new(domain: IntegerType, dst: u32) -> Result<Self, BackendCompileError> {
        let (bits, signed) = domain.layout();
        let carrier = width(builtin_representation(domain.builtin_type()))?;
        Ok(Self {
            dst,
            bits,
            signed,
            carrier,
        })
    }

    fn unpack(&self, ir: &mut String, value: ScalarOperand, label: &str) -> String {
        let input = operand(value);
        if self.bits == self.carrier {
            return input;
        }
        let name = format!("%{label}{}", self.dst);
        cast(ir, &name, &input, self.carrier, self.bits, self.signed);
        name
    }

    fn result(&self) -> String {
        let prefix = if self.bits == self.carrier {
            "v"
        } else {
            "narrow"
        };
        format!("%{prefix}{}", self.dst)
    }

    fn pack(&self, ir: &mut String) {
        if self.bits != self.carrier {
            cast(
                ir,
                &format!("%v{}", self.dst),
                &self.result(),
                self.bits,
                self.carrier,
                self.signed,
            );
        }
    }
}

fn cast(ir: &mut String, result: &str, input: &str, from: u32, to: u32, signed: bool) {
    let op = match from.cmp(&to) {
        Ordering::Greater => "trunc",
        Ordering::Less if signed => "sext",
        Ordering::Less => "zext",
        Ordering::Equal => {
            writeln!(ir, "  {result} = add i{from} 0, {input}").unwrap();
            return;
        }
    };
    writeln!(ir, "  {result} = {op} i{from} {input} to i{to}").unwrap();
}
