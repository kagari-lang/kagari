//! Lower admitted Compact scalar operations without reselecting their semantics.
use super::{BodyLowering, scalar_type};
use crate::internal_error;
use cranelift_codegen::ir::{
    self, AbiParam, InstBuilder, MemFlagsData, Signature, Type,
    condcodes::{FloatCC, IntCC},
    types,
};
use cranelift_frontend::FunctionBuilder;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::{ValueType, builtin_representation},
    jit::{JitVmCtx, ScalarOperand, ScalarTrap},
    numeric_exec::payload::{
        comparison::{Comparison, ComparisonDomain},
        operation::{FloatType, ScalarOperation, ShiftKind},
    },
};
use kagari_types::{
    arithmetic::{
        IntegerBinaryOp::{self, Add, Div, Mul, Rem, Sub},
        OverflowPolicy::{Checked, Wrapping},
    },
    integer::bounds,
    scalar::IntegerType,
};
use std::{cmp::Ordering, mem::offset_of};

#[derive(Clone, Copy)]
pub(super) enum Operand {
    Value((ValueType, ir::Value)),
    Immediate(i32),
}

/// Numeric guards either report this frame's PC or take the original call
/// before publishing any part of a speculative scalar computation.
#[derive(Clone, Copy)]
pub(super) enum Exit {
    Trap(usize),
    Miss(ir::Block),
}

impl BodyLowering<'_> {
    pub(super) fn operand(
        &mut self,
        source: ScalarOperand,
    ) -> Result<Operand, BackendCompileError> {
        Ok(match source {
            ScalarOperand::Slot(index) => Operand::Value(self.read(index)?),
            ScalarOperand::Immediate(value) => Operand::Immediate(value),
        })
    }

    pub(super) fn numeric(
        &mut self,
        exit: Exit,
        op: ScalarOperation,
        lhs: Operand,
        rhs: Option<Operand>,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        Ok(match op {
            ScalarOperation::BitNot(domain) => self.numeric_bit_not(domain, lhs)?,
            ScalarOperation::BitAnd(domain) => {
                self.numeric_bits(domain, lhs, binary_rhs(rhs)?, |this, x, y| {
                    this.builder.ins().band(x, y)
                })?
            }
            ScalarOperation::BitOr(domain) => {
                self.numeric_bits(domain, lhs, binary_rhs(rhs)?, |this, x, y| {
                    this.builder.ins().bor(x, y)
                })?
            }
            ScalarOperation::BitXor(domain) => {
                self.numeric_bits(domain, lhs, binary_rhs(rhs)?, |this, x, y| {
                    this.builder.ins().bxor(x, y)
                })?
            }
            ScalarOperation::Integer { domain, op } => {
                self.numeric_integer(exit, domain, op, lhs, rhs)?
            }
            ScalarOperation::FloatAdd(domain) => {
                self.numeric_float(domain, lhs, rhs, |this, x, y| this.builder.ins().fadd(x, y))?
            }
            ScalarOperation::FloatSub(domain) => {
                self.numeric_float(domain, lhs, rhs, |this, x, y| this.builder.ins().fsub(x, y))?
            }
            ScalarOperation::FloatMul(domain) => {
                self.numeric_float(domain, lhs, rhs, |this, x, y| this.builder.ins().fmul(x, y))?
            }
            ScalarOperation::FloatDiv(domain) => {
                self.numeric_float(domain, lhs, rhs, |this, x, y| this.builder.ins().fdiv(x, y))?
            }
            ScalarOperation::FloatRem(domain) => {
                self.numeric_float(domain, lhs, rhs, |this, x, y| {
                    this.numeric_float_rem(domain, x, y)
                })?
            }
            ScalarOperation::Shift { kind, count_domain } => {
                self.numeric_shift(exit, kind, count_domain, lhs, binary_rhs(rhs)?)?
            }
            ScalarOperation::Compare { domain, condition } => (
                ValueType::Bool,
                self.numeric_compare(domain, condition, lhs, binary_rhs(rhs)?)?,
            ),
            ScalarOperation::IntegerConvert { source, target } => {
                let value = self.numeric_operand(lhs, integer_representation(source))?;
                let value = self.resize_integer(value, integer_width(target), source.layout().1);
                self.pack_integer(target, value)?
            }
            ScalarOperation::IntegerToFloat { source, target } => {
                let value = self.numeric_operand(lhs, integer_representation(source))?;
                let ty = float_representation(target);
                let float = scalar_type(ty)?;
                let (bits, signed) = source.layout();
                let wide = if bits <= 32 { types::I32 } else { types::I64 };
                let value = self.resize_integer(value, wide, signed);
                // Round once in the destination precision, including i64/u64 to f32.
                let value = if signed {
                    self.builder.ins().fcvt_from_sint(float, value)
                } else {
                    self.builder.ins().fcvt_from_uint(float, value)
                };
                (ty, value)
            }
            ScalarOperation::FloatToInteger { source, target } => {
                self.numeric_float_to_int(source, target, lhs)?
            }
            ScalarOperation::FloatConvert { source, target } => {
                let value = self.numeric_operand(lhs, float_representation(source))?;
                let value = match (source, target) {
                    (FloatType::F32, FloatType::F64) => {
                        self.builder.ins().fpromote(types::F64, value)
                    }
                    (FloatType::F64, FloatType::F32) => {
                        self.builder.ins().fdemote(types::F32, value)
                    }
                    _ => value,
                };
                (float_representation(target), value)
            }
            ScalarOperation::BoolToInteger { target } => {
                let value = self.numeric_operand(lhs, ValueType::Bool)?;
                self.pack_integer(target, value)?
            }
            ScalarOperation::IntegerNeg(domain) => {
                self.numeric_integer(exit, domain, Sub, Operand::Immediate(0), Some(lhs))?
            }
            ScalarOperation::FloatNeg(domain) => {
                let ty = float_representation(domain);
                let value = self.numeric_operand(lhs, ty)?;
                (ty, self.builder.ins().fneg(value))
            }
            ScalarOperation::BoolNot => {
                let value = self.numeric_operand(lhs, ValueType::Bool)?;
                (
                    ValueType::Bool,
                    self.builder.ins().icmp_imm_u(IntCC::Equal, value, 0),
                )
            }
        })
    }

    fn numeric_operand(
        &mut self,
        operand: Operand,
        expected: ValueType,
    ) -> Result<ir::Value, BackendCompileError> {
        match operand {
            Operand::Value((actual, value)) => {
                if actual == expected {
                    return Ok(value);
                }
            }
            Operand::Immediate(value) if expected == ValueType::I32 => {
                return Ok(self.builder.ins().iconst(types::I32, i64::from(value)));
            }
            Operand::Immediate(value)
                if i8::try_from(value).is_ok()
                    && (expected == ValueType::I64 || expected == ValueType::U64 && value >= 0) =>
            {
                // The verified operation determines the carrier, including unsigned shifts.
                return Ok(self.builder.ins().iconst(types::I64, i64::from(value)));
            }
            Operand::Immediate(_) => {}
        }
        Err(internal_error(
            "mismatched Compact JIT numeric operand type",
        ))
    }

    fn resize_integer(&mut self, value: ir::Value, target: Type, signed: bool) -> ir::Value {
        let source = self.builder.func.dfg.value_type(value);
        match source.bits().cmp(&target.bits()) {
            Ordering::Greater => self.builder.ins().ireduce(target, value),
            Ordering::Less if signed => self.builder.ins().sextend(target, value),
            Ordering::Less => self.builder.ins().uextend(target, value),
            Ordering::Equal => value,
        }
    }

    fn unpack_integer(
        &mut self,
        domain: IntegerType,
        operand: Operand,
    ) -> Result<ir::Value, BackendCompileError> {
        let value = self.numeric_operand(operand, integer_representation(domain))?;
        // Sealed operands are in domain but may use wider Compact carriers.
        Ok(self.resize_integer(value, integer_width(domain), domain.layout().1))
    }

    fn pack_integer(
        &mut self,
        domain: IntegerType,
        value: ir::Value,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let ty = integer_representation(domain);
        Ok((
            ty,
            self.resize_integer(value, scalar_type(ty)?, domain.layout().1),
        ))
    }

    fn numeric_integer(
        &mut self,
        exit: Exit,
        domain: IntegerType,
        op: IntegerBinaryOp,
        lhs: Operand,
        rhs: Option<Operand>,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let lhs = self.unpack_integer(domain, lhs)?;
        let rhs = binary_rhs(rhs)?;
        let value = match op {
            Div | Rem => self.numeric_div_rem(exit, domain, op == Rem, lhs, rhs)?,
            Add | Sub | Mul => {
                let rhs = self.unpack_integer(domain, rhs)?;
                self.arithmetic(exit, op, domain.layout().1, lhs, rhs)?
            }
        };
        self.pack_integer(domain, value)
    }

    /// Operands already have the script width. Resolve the policy while
    /// emitting code, including an inlined negation or a fused loop step.
    pub(super) fn arithmetic(
        &mut self,
        exit: Exit,
        op: IntegerBinaryOp,
        signed: bool,
        lhs: ir::Value,
        rhs: ir::Value,
    ) -> Result<ir::Value, BackendCompileError> {
        let (value, overflow) = match (op, self.overflow, signed) {
            (_, Wrapping, _) => return Ok(plain(&mut self.builder, op, lhs, rhs)),
            (Add, Checked, true) => self.builder.ins().sadd_overflow(lhs, rhs),
            (Add, Checked, false) => self.builder.ins().uadd_overflow(lhs, rhs),
            (Sub, Checked, true) => self.builder.ins().ssub_overflow(lhs, rhs),
            (Sub, Checked, false) => self.builder.ins().usub_overflow(lhs, rhs),
            (Mul, Checked, true) => self.builder.ins().smul_overflow(lhs, rhs),
            (Mul, Checked, false) => self.builder.ins().umul_overflow(lhs, rhs),
            (Div | Rem, _, _) => unreachable!("division and remainder have separate traps"),
        };
        // Range analysis assumes every use of the checked result is
        // dominated by trap_if's fresh success block, even on a miss.
        self.trap_if(ScalarTrap::Overflow, exit, overflow)?;
        Ok(value)
    }

    fn numeric_bits(
        &mut self,
        domain: IntegerType,
        lhs: Operand,
        rhs: Operand,
        emit: impl FnOnce(&mut Self, ir::Value, ir::Value) -> ir::Value,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let lhs = self.unpack_integer(domain, lhs)?;
        let rhs = self.unpack_integer(domain, rhs)?;
        let result = emit(self, lhs, rhs);
        self.pack_integer(domain, result)
    }

    fn numeric_bit_not(
        &mut self,
        domain: IntegerType,
        operand: Operand,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let value = self.unpack_integer(domain, operand)?;
        let result = self.builder.ins().bnot(value);
        self.pack_integer(domain, result)
    }

    fn numeric_div_rem(
        &mut self,
        exit: Exit,
        domain: IntegerType,
        remainder: bool,
        lhs: ir::Value,
        operand: Operand,
    ) -> Result<ir::Value, BackendCompileError> {
        let rhs = self.unpack_integer(domain, operand)?;
        let (bits, signed) = domain.layout();
        // Match the divisor after narrowing to the operation's exact domain.
        let mask = u64::MAX >> (64 - bits);
        let known = match operand {
            Operand::Immediate(n) => Some(n as u64 & mask),
            Operand::Value(_) => None,
        };
        if known.is_none_or(|n| n == 0) {
            let zero = self.builder.ins().icmp_imm_u(IntCC::Equal, rhs, 0);
            let trap = if remainder {
                ScalarTrap::RemainderByZero
            } else {
                ScalarTrap::DivideByZero
            };
            self.trap_if(trap, exit, zero)?;
        }

        if signed && known.is_none_or(|n| n == mask) {
            // Kagari traps on MIN % -1 too, even where CLIF srem would yield zero.
            let (min, _) = bounds(bits, signed);
            let is_min = self.builder.ins().icmp_imm_s(IntCC::Equal, lhs, min as i64);
            let is_neg_one = self.builder.ins().icmp_imm_s(IntCC::Equal, rhs, -1);
            let overflow = self.builder.ins().band(is_min, is_neg_one);
            self.trap_if(ScalarTrap::Overflow, exit, overflow)?;
        }
        Ok(match (signed, remainder) {
            (true, false) => self.builder.ins().sdiv(lhs, rhs),
            (true, true) => self.builder.ins().srem(lhs, rhs),
            (false, false) => self.builder.ins().udiv(lhs, rhs),
            (false, true) => self.builder.ins().urem(lhs, rhs),
        })
    }

    fn numeric_shift(
        &mut self,
        exit: Exit,
        kind: ShiftKind,
        count_domain: IntegerType,
        lhs: Operand,
        rhs: Operand,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let domain = kind.domain();
        let lhs = self.unpack_integer(domain, lhs)?;
        let count = self.numeric_operand(rhs, integer_representation(count_domain))?;
        let (bits, signed) = domain.layout();
        // Check the full count before any narrowing or CLIF's implicit masking.
        // Negative signed counts also exceed the limit when compared unsigned.
        let invalid = self.builder.ins().icmp_imm_u(
            IntCC::UnsignedGreaterThanOrEqual,
            count,
            i64::from(bits),
        );
        self.trap_if(ScalarTrap::ShiftOutOfRange, exit, invalid)?;
        let count = self.resize_integer(count, types::I32, false);
        let value = match kind {
            ShiftKind::Left(_) => self.builder.ins().ishl(lhs, count),
            ShiftKind::Right(_) if signed => self.builder.ins().sshr(lhs, count),
            ShiftKind::Right(_) => self.builder.ins().ushr(lhs, count),
        };
        self.pack_integer(domain, value)
    }

    fn numeric_float(
        &mut self,
        domain: FloatType,
        lhs: Operand,
        rhs: Option<Operand>,
        emit: impl FnOnce(&mut Self, ir::Value, ir::Value) -> ir::Value,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let ty = float_representation(domain);
        let lhs = self.numeric_operand(lhs, ty)?;
        let rhs = self.numeric_operand(binary_rhs(rhs)?, ty)?;
        Ok((ty, emit(self, lhs, rhs)))
    }

    fn numeric_float_rem(
        &mut self,
        domain: FloatType,
        lhs: ir::Value,
        rhs: ir::Value,
    ) -> ir::Value {
        // CLIF has no floating remainder. x - trunc(x/y)*y is not equivalent:
        // the quotient can round or overflow and the formula loses signed zero.
        let (ty, offset) = match domain {
            FloatType::F32 => (types::F32, offset_of!(JitVmCtx, rem_f32)),
            FloatType::F64 => (types::F64, offset_of!(JitVmCtx, rem_f64)),
        };
        self.scalar_leaf(ty, offset, lhs, rhs)
    }

    /// Both arguments and the result use the same ABI type. No Runtime
    /// state is exposed and pending frames stay private to the caller.
    pub(super) fn scalar_leaf(
        &mut self,
        ty: Type,
        offset: usize,
        lhs: ir::Value,
        rhs: ir::Value,
    ) -> ir::Value {
        let callee = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            self.vmctx,
            offset as i32,
        );
        let mut signature = Signature::new(self.builder.func.signature.call_conv);
        signature.params.extend([AbiParam::new(ty); 2]);
        signature.returns.push(AbiParam::new(ty));
        let signature = self.builder.import_signature(signature);
        let call = self
            .builder
            .ins()
            .call_indirect(signature, callee, &[lhs, rhs]);
        self.builder.inst_results(call)[0]
    }

    fn numeric_float_to_int(
        &mut self,
        source: FloatType,
        target: IntegerType,
        operand: Operand,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let value = self.numeric_operand(operand, float_representation(source))?;
        let (bits, signed) = target.layout();
        let wide = if bits <= 32 { types::I32 } else { types::I64 };
        let mut value = if signed {
            self.builder.ins().fcvt_to_sint_sat(wide, value)
        } else {
            self.builder.ins().fcvt_to_uint_sat(wide, value)
        };
        // These conversions truncate toward zero and make NaN zero. Clamp the
        // wide integer before packing; reducing first would wrap narrow results.
        if bits < wide.bits() {
            let (min, max) = bounds(bits, signed);
            let max = self.builder.ins().iconst(wide, max as i64);
            value = if signed {
                let min = self.builder.ins().iconst(wide, min as i64);
                let value = self.builder.ins().smax(value, min);
                self.builder.ins().smin(value, max)
            } else {
                self.builder.ins().umin(value, max)
            };
        }
        self.pack_integer(target, value)
    }

    fn numeric_compare(
        &mut self,
        domain: ComparisonDomain,
        condition: Comparison,
        lhs: Operand,
        rhs: Operand,
    ) -> Result<ir::Value, BackendCompileError> {
        let (ty, lhs) = match lhs {
            Operand::Value(value) => value,
            immediate @ Operand::Immediate(_) => (
                ValueType::I32,
                self.numeric_operand(immediate, ValueType::I32)?,
            ),
        };
        let rhs = self.numeric_operand(rhs, ty)?;
        match (domain, ty) {
            (ComparisonDomain::F32, ValueType::F32) | (ComparisonDomain::F64, ValueType::F64) => {
                Ok(self
                    .builder
                    .ins()
                    .fcmp(float_condition(condition), lhs, rhs))
            }
            // Narrow domains compare their already extended slot values. In
            // particular, u8/u16/u32 all fit the signed I64 comparison domain.
            (ComparisonDomain::I32, ValueType::I32) | (ComparisonDomain::I64, ValueType::I64) => {
                Ok(self
                    .builder
                    .ins()
                    .icmp(integer_condition(condition, true), lhs, rhs))
            }
            (ComparisonDomain::U64, ValueType::U64)
            | (ComparisonDomain::Char, ValueType::Char)
            | (ComparisonDomain::Scalar, ValueType::Bool | ValueType::Unit) => Ok(self
                .builder
                .ins()
                .icmp(integer_condition(condition, false), lhs, rhs)),
            _ => Err(internal_error("mismatched Compact JIT comparison domain")),
        }
    }
}

/// Wrapping arithmetic and operations already proved to fit the script width.
pub(super) fn plain(
    b: &mut FunctionBuilder<'_>,
    op: IntegerBinaryOp,
    lhs: ir::Value,
    rhs: ir::Value,
) -> ir::Value {
    match op {
        Add => b.ins().iadd(lhs, rhs),
        Sub => b.ins().isub(lhs, rhs),
        Mul => b.ins().imul(lhs, rhs),
        Div | Rem => unreachable!("division and remainder have separate traps"),
    }
}

fn binary_rhs(rhs: Option<Operand>) -> Result<Operand, BackendCompileError> {
    rhs.ok_or_else(|| internal_error("missing Compact JIT numeric right operand"))
}

fn integer_representation(domain: IntegerType) -> ValueType {
    builtin_representation(domain.builtin_type())
}

fn integer_width(domain: IntegerType) -> Type {
    Type::int(domain.layout().0 as u16).expect("scalar integer width")
}

fn float_representation(domain: FloatType) -> ValueType {
    builtin_representation(domain.builtin_type())
}

fn integer_condition(condition: Comparison, signed: bool) -> IntCC {
    match (condition, signed) {
        (Comparison::Eq, _) => IntCC::Equal,
        (Comparison::NotEq, _) => IntCC::NotEqual,
        (Comparison::Lt, true) => IntCC::SignedLessThan,
        (Comparison::Le, true) => IntCC::SignedLessThanOrEqual,
        (Comparison::Gt, true) => IntCC::SignedGreaterThan,
        (Comparison::Ge, true) => IntCC::SignedGreaterThanOrEqual,
        (Comparison::Lt, false) => IntCC::UnsignedLessThan,
        (Comparison::Le, false) => IntCC::UnsignedLessThanOrEqual,
        (Comparison::Gt, false) => IntCC::UnsignedGreaterThan,
        (Comparison::Ge, false) => IntCC::UnsignedGreaterThanOrEqual,
    }
}

fn float_condition(condition: Comparison) -> FloatCC {
    match condition {
        Comparison::Eq => FloatCC::Equal,
        Comparison::NotEq => FloatCC::NotEqual,
        Comparison::Lt => FloatCC::LessThan,
        Comparison::Le => FloatCC::LessThanOrEqual,
        Comparison::Gt => FloatCC::GreaterThan,
        Comparison::Ge => FloatCC::GreaterThanOrEqual,
    }
}
