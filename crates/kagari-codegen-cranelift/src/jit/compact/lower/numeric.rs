//! Lower admitted Compact scalar operations without reselecting their semantics.
use super::{BodyLowering, scalar_type};
use crate::internal_error;
use cranelift_codegen::ir::{
    self, AbiParam, InstBuilder, MemFlagsData, Signature, Type,
    condcodes::{FloatCC, IntCC},
    types,
};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::{ValueType, builtin_representation},
    jit::{JitVmCtx, ScalarOperand, ScalarTrap},
    numeric_exec::payload::{
        comparison::{Comparison, ComparisonDomain},
        operation::{FloatOperation, FloatType, ScalarOperation},
    },
};
use kagari_types::{
    integer::{
        IntegerOp::{
            self, BitAnd, BitNot, BitOr, BitXor, CheckedAdd, CheckedDiv, CheckedMul, CheckedRem,
            CheckedSub, Shl, Shr,
        },
        bounds,
    },
    scalar::IntegerType,
};
use std::{cmp::Ordering, mem::offset_of};

impl BodyLowering<'_> {
    pub(super) fn numeric(
        &mut self,
        pc: usize,
        op: ScalarOperation,
        dst: u32,
        lhs: ScalarOperand,
        rhs: Option<ScalarOperand>,
    ) -> Result<(), BackendCompileError> {
        let (ty, value) = match op {
            ScalarOperation::Integer { domain, op } => {
                self.numeric_integer(pc, domain, op, lhs, rhs)?
            }
            ScalarOperation::Float { domain, op } => {
                self.numeric_float(domain, op, lhs, binary_rhs(rhs)?)?
            }
            ScalarOperation::Shift { kind, count_domain } => {
                self.numeric_shift(pc, kind.parts(), count_domain, lhs, binary_rhs(rhs)?)?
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
            ScalarOperation::I8BitNot => self.numeric_bit_not(IntegerType::I8, lhs)?,
            ScalarOperation::I16BitNot => self.numeric_bit_not(IntegerType::I16, lhs)?,
            ScalarOperation::I32BitNot => self.numeric_bit_not(IntegerType::I32, lhs)?,
            ScalarOperation::I64BitNot => self.numeric_bit_not(IntegerType::I64, lhs)?,
            ScalarOperation::U8BitNot => self.numeric_bit_not(IntegerType::U8, lhs)?,
            ScalarOperation::U16BitNot => self.numeric_bit_not(IntegerType::U16, lhs)?,
            ScalarOperation::U32BitNot => self.numeric_bit_not(IntegerType::U32, lhs)?,
            ScalarOperation::U64BitNot => self.numeric_bit_not(IntegerType::U64, lhs)?,
            ScalarOperation::I32Neg | ScalarOperation::I64Neg => self.numeric_integer(
                pc,
                if op == ScalarOperation::I32Neg {
                    IntegerType::I32
                } else {
                    IntegerType::I64
                },
                CheckedSub,
                ScalarOperand::Immediate(0),
                Some(lhs),
            )?,
            ScalarOperation::F32Neg | ScalarOperation::F64Neg => {
                let ty = if op == ScalarOperation::F32Neg {
                    ValueType::F32
                } else {
                    ValueType::F64
                };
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
        };
        self.write(dst, ty, value)
    }

    fn numeric_operand(
        &mut self,
        operand: ScalarOperand,
        expected: ValueType,
    ) -> Result<ir::Value, BackendCompileError> {
        match operand {
            ScalarOperand::Slot(index) => {
                let (actual, value) = self.read(index)?;
                if actual == expected {
                    return Ok(value);
                }
            }
            ScalarOperand::Immediate(value) if expected == ValueType::I32 => {
                return Ok(self.builder.ins().iconst(types::I32, i64::from(value)));
            }
            // Projected checked negation is `0 - value` even in the i64 domain.
            ScalarOperand::Immediate(0) if expected == ValueType::I64 => {
                return Ok(self.builder.ins().iconst(types::I64, 0));
            }
            ScalarOperand::Immediate(_) => {}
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
        operand: ScalarOperand,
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
        pc: usize,
        domain: IntegerType,
        op: IntegerOp,
        lhs: ScalarOperand,
        rhs: Option<ScalarOperand>,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        match op {
            BitNot => return self.numeric_bit_not(domain, lhs),
            Shl | Shr => {
                return self.numeric_shift(pc, (domain, op), domain, lhs, binary_rhs(rhs)?);
            }
            _ => {}
        }
        let lhs = self.unpack_integer(domain, lhs)?;
        let rhs = self.unpack_integer(domain, binary_rhs(rhs)?)?;
        let value = match op {
            BitAnd => self.builder.ins().band(lhs, rhs),
            BitOr => self.builder.ins().bor(lhs, rhs),
            BitXor => self.builder.ins().bxor(lhs, rhs),
            CheckedDiv | CheckedRem => {
                self.numeric_div_rem(pc, domain, op == CheckedRem, lhs, rhs)?
            }
            CheckedAdd | CheckedSub | CheckedMul => {
                let (value, overflow) = match (op, domain.layout().1) {
                    (CheckedAdd, true) => self.builder.ins().sadd_overflow(lhs, rhs),
                    (CheckedAdd, false) => self.builder.ins().uadd_overflow(lhs, rhs),
                    (CheckedSub, true) => self.builder.ins().ssub_overflow(lhs, rhs),
                    (CheckedSub, false) => self.builder.ins().usub_overflow(lhs, rhs),
                    (CheckedMul, true) => self.builder.ins().smul_overflow(lhs, rhs),
                    (CheckedMul, false) => self.builder.ins().umul_overflow(lhs, rhs),
                    _ => unreachable!(),
                };
                self.trap_if(ScalarTrap::Overflow, pc, overflow)?;
                value
            }
            BitNot | Shl | Shr => unreachable!(),
        };
        self.pack_integer(domain, value)
    }

    fn numeric_bit_not(
        &mut self,
        domain: IntegerType,
        operand: ScalarOperand,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let value = self.unpack_integer(domain, operand)?;
        let result = self.builder.ins().bnot(value);
        self.pack_integer(domain, result)
    }

    fn numeric_div_rem(
        &mut self,
        pc: usize,
        domain: IntegerType,
        remainder: bool,
        lhs: ir::Value,
        rhs: ir::Value,
    ) -> Result<ir::Value, BackendCompileError> {
        let zero = self.builder.ins().icmp_imm_u(IntCC::Equal, rhs, 0);
        let trap = if remainder {
            ScalarTrap::RemainderByZero
        } else {
            ScalarTrap::DivideByZero
        };
        self.trap_if(trap, pc, zero)?;

        let (bits, signed) = domain.layout();
        if signed {
            // Kagari traps on MIN % -1 too, even where CLIF srem would yield zero.
            let (min, _) = bounds(bits, signed);
            let is_min = self.builder.ins().icmp_imm_s(IntCC::Equal, lhs, min as i64);
            let is_neg_one = self.builder.ins().icmp_imm_s(IntCC::Equal, rhs, -1);
            let overflow = self.builder.ins().band(is_min, is_neg_one);
            self.trap_if(ScalarTrap::Overflow, pc, overflow)?;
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
        pc: usize,
        (domain, op): (IntegerType, IntegerOp),
        count_domain: IntegerType,
        lhs: ScalarOperand,
        rhs: ScalarOperand,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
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
        self.trap_if(ScalarTrap::ShiftOutOfRange, pc, invalid)?;
        let count = self.resize_integer(count, types::I32, false);
        let value = match (op, signed) {
            (Shl, _) => self.builder.ins().ishl(lhs, count),
            (Shr, true) => self.builder.ins().sshr(lhs, count),
            (Shr, false) => self.builder.ins().ushr(lhs, count),
            _ => unreachable!(),
        };
        self.pack_integer(domain, value)
    }

    fn numeric_float(
        &mut self,
        domain: FloatType,
        op: FloatOperation,
        lhs: ScalarOperand,
        rhs: ScalarOperand,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let ty = float_representation(domain);
        let lhs = self.numeric_operand(lhs, ty)?;
        let rhs = self.numeric_operand(rhs, ty)?;
        let value = match op {
            FloatOperation::Add => self.builder.ins().fadd(lhs, rhs),
            FloatOperation::Sub => self.builder.ins().fsub(lhs, rhs),
            FloatOperation::Mul => self.builder.ins().fmul(lhs, rhs),
            FloatOperation::Div => self.builder.ins().fdiv(lhs, rhs),
            FloatOperation::Rem => self.numeric_float_rem(domain, lhs, rhs),
        };
        Ok((ty, value))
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
        operand: ScalarOperand,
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
        lhs: ScalarOperand,
        rhs: ScalarOperand,
    ) -> Result<ir::Value, BackendCompileError> {
        let (ty, lhs) = match lhs {
            ScalarOperand::Slot(index) => self.read(index)?,
            immediate @ ScalarOperand::Immediate(_) => (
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

fn binary_rhs(rhs: Option<ScalarOperand>) -> Result<ScalarOperand, BackendCompileError> {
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
