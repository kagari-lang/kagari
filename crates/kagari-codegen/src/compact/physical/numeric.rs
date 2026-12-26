//! Width, signedness, fault order and restoration of Compact scalar carriers.
use super::{
    Bin, Emit, Float, Math, enumeration,
    memory::{Memory, scalar_arg},
    width,
};
use crate::{
    compact::{guards::OverflowCheck, invalid},
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    abi::representation::{ValueType, builtin_representation},
    jit::{JitSlot, JitTrap, JitVmCtx, ScalarOperand, ScalarSnapshot},
    layout::transport::ScalarGroup,
    numeric_exec::method::IntegerMethodContract,
    numeric_exec::payload::{
        comparison::{Comparison, ComparisonDomain},
        operation::{FloatType, ScalarOperation as Op, ShiftKind},
    },
    protocol_exec::hashing::ScalarHash,
};
use kagari_types::{
    arithmetic::{IntegerBinaryOp, OverflowPolicy},
    integer::IntegerMethod,
    scalar::IntegerType,
};
use std::mem::offset_of;

/// This canonical host leaf consumes a tag and a single carrier. Its
/// result depends only on these words and cannot collect or call back.
pub fn hash<B: Emit>(
    b: &mut B,
    dst: u32,
    src: u32,
    kind: ScalarHash,
) -> Result<(), BackendCompileError> {
    let (ty, input) = b.read_bits(src)?;
    if ScalarHash::for_slot(ty) != Some(kind) {
        return Err(invalid("inconsistent scalar hash carrier"));
    }
    let tag = b.int(64, kind as i64);
    let bits = b.resize(input, 64, ty == ValueType::I32);
    let hash = b.word_leaf(offset_of!(JitVmCtx, hash_scalar), tag, bits);
    b.define(dst, ValueType::I64, hash)
}

fn operand<B: Emit>(
    b: &mut B,
    value: ScalarOperand,
    expected: ValueType,
) -> Result<B::V, BackendCompileError> {
    match value {
        ScalarOperand::Slot(id) => {
            let (ty, v) = b.scalar(id)?;
            if ty == expected {
                return Ok(v);
            }
        }
        ScalarOperand::Immediate(n)
            if matches!(expected, ValueType::I32 | ValueType::I64)
                || expected == ValueType::U64 && n >= 0 =>
        {
            return Ok(b.int(width(expected)?, i64::from(n)));
        }
        _ => {}
    }
    Err(invalid("mismatched native numeric operand"))
}

fn integer(domain: IntegerType) -> ValueType {
    builtin_representation(domain.builtin_type())
}

fn float(domain: FloatType) -> ValueType {
    builtin_representation(domain.builtin_type())
}

fn unpack<B: Emit>(
    b: &mut B,
    value: ScalarOperand,
    domain: IntegerType,
) -> Result<B::V, BackendCompileError> {
    let value = operand(b, value, integer(domain))?;
    let (bits, signed) = domain.layout();
    Ok(b.resize(value, bits, signed))
}

fn pack<B: Emit>(
    b: &mut B,
    value: B::V,
    domain: IntegerType,
) -> Result<(ValueType, B::V), BackendCompileError> {
    let ty = integer(domain);
    Ok((ty, b.resize(value, width(ty)?, domain.layout().1)))
}

pub fn step<B: Emit>(
    b: &mut B,
    pc: usize,
    index: u32,
    dst: u32,
    step: i32,
) -> Result<u32, BackendCompileError> {
    let (ty, x) = b.scalar(index)?;
    let domain = match ty {
        ValueType::I32 => IntegerType::I32,
        ValueType::I64 => IntegerType::I64,
        _ => return Err(invalid("invalid native loop index")),
    };
    let bits = width(ty)?;
    let y = b.int(bits, i64::from(step));
    let next = arithmetic(b, pc, Math::Add, domain, x, y)?;
    b.define(dst, ty, next)?;
    Ok(bits)
}

fn arithmetic<B: Emit>(
    b: &mut B,
    pc: usize,
    op: Math,
    domain: IntegerType,
    x: B::V,
    y: B::V,
) -> Result<B::V, BackendCompileError> {
    let (bits, signed) = domain.layout();
    let check = b.guards().overflow(pc);
    if b.overflow() == OverflowPolicy::Wrapping || check == OverflowCheck::Fits {
        return Ok(b.bin(Bin::Arithmetic(op), x, y));
    }
    let (value, fault) = match check {
        OverflowCheck::RejectNegative | OverflowCheck::RejectNonnegative => {
            let value = b.bin(Bin::Arithmetic(op), x, y);
            let zero = b.int(bits, 0);
            let condition = if check == OverflowCheck::RejectNegative {
                Comparison::Lt
            } else {
                Comparison::Ge
            };
            (value, b.cmp(condition, true, value, zero))
        }
        _ => b.checked(op, signed, x, y),
    };
    b.trap_if(fault, pc, JitTrap::Overflow)?;
    Ok(value)
}

fn divide<B: Emit>(
    b: &mut B,
    pc: usize,
    domain: IntegerType,
    rem: bool,
    x: B::V,
    divisor: ScalarOperand,
) -> Result<B::V, BackendCompileError> {
    let y = unpack(b, divisor, domain)?;
    let (bits, signed) = domain.layout();
    let mask = u64::MAX >> (64 - bits);
    let known = match divisor {
        ScalarOperand::Immediate(n) => Some(n as u64 & mask),
        ScalarOperand::Slot(_) => None,
    };
    let proof = b.guards().division(pc);
    if !proof.nonzero && known.is_none_or(|n| n == 0) {
        let zero = b.int(bits, 0);
        let fault = b.cmp(Comparison::Eq, false, y, zero);
        let trap = if rem {
            JitTrap::RemainderByZero
        } else {
            JitTrap::DivideByZero
        };
        b.trap_if(fault, pc, trap)?;
    }
    // MIN % -1 also traps under wrapping arithmetic.
    if signed && !proof.no_overflow && known.is_none_or(|n| n == mask) {
        let fault = division_overflow(b, domain, x, y);
        b.trap_if(fault, pc, JitTrap::Overflow)?;
    }
    let use_signed = signed && !proof.unsigned;
    let op = if rem {
        Bin::Rem { signed: use_signed }
    } else {
        Bin::Div { signed: use_signed }
    };
    Ok(b.bin(op, x, y))
}

fn division_overflow<B: Emit>(b: &mut B, domain: IntegerType, x: B::V, y: B::V) -> B::V {
    let bits = domain.layout().0;
    let min = b.int(bits, domain.bounds().0 as i64);
    let minus_one = b.int(bits, -1);
    let lhs = b.cmp(Comparison::Eq, false, x, min);
    let rhs = b.cmp(Comparison::Eq, false, y, minus_one);
    b.bin(Bin::And, lhs, rhs)
}

/// Explicit checked and overflowing methods consume the same two results
/// independently of the program's policy for ordinary arithmetic.
pub fn integer_pair<B: Memory>(
    b: &mut B,
    contract: IntegerMethodContract,
    some: Option<u16>,
    args: ScalarSnapshot,
    result: JitSlot,
) -> Result<(), BackendCompileError> {
    let domain = IntegerType::from_builtin(contract.parameters()[0])
        .ok_or_else(|| invalid("non-integer receiver"))?;
    let (bits, signed) = domain.layout();
    let left = scalar_arg(args, b.body(), 0)?;
    let right = scalar_arg(args, b.body(), 1)?;
    let x = unpack(b, ScalarOperand::Slot(left), domain)?;
    let y = unpack(b, ScalarOperand::Slot(right), domain)?;
    let (value, bad) = match contract.operation() {
        IntegerMethod::CheckedAdd | IntegerMethod::OverflowingAdd => {
            b.checked(Math::Add, signed, x, y)
        }
        IntegerMethod::CheckedSub | IntegerMethod::OverflowingSub => {
            b.checked(Math::Sub, signed, x, y)
        }
        IntegerMethod::CheckedMul | IntegerMethod::OverflowingMul => {
            b.checked(Math::Mul, signed, x, y)
        }
        IntegerMethod::CheckedDiv | IntegerMethod::CheckedRem => {
            let zero = b.int(bits, 0);
            let mut bad = b.cmp(Comparison::Eq, false, y, zero);
            if signed {
                let overflow = division_overflow(b, domain, x, y);
                bad = b.bin(Bin::Or, bad, overflow);
            }
            // Both invalid cases must be made safe before the operation.
            let one = b.int(bits, 1);
            let divisor = b.select(bad, one, y);
            let op = if contract.operation() == IntegerMethod::CheckedRem {
                Bin::Rem { signed }
            } else {
                Bin::Div { signed }
            };
            (b.bin(op, x, divisor), bad)
        }
        _ => return Err(invalid("scalar operation with aggregate destination")),
    };
    let (ty, value) = pack(b, value, domain)?;
    let Some(present_tag) = some else {
        let JitSlot::Group(ScalarGroup::Two([sum, flag]), None) = result else {
            return Err(invalid("invalid overflowing result placement"));
        };
        b.define(sum, ty, value)?;
        return b.define(flag, ValueType::Bool, bad);
    };
    let absent_tag = present_tag ^ 1;
    let absent = b.int(64, i64::from(absent_tag));
    let present = b.int(64, i64::from(present_tag));
    let tag = b.select(bad, absent, present);
    match result {
        JitSlot::Group(ScalarGroup::Two([ordinal, payload]), None) if bits == 64 => {
            let zero = b.int(64, 0);
            let payload_value = b.select(bad, zero, value);
            b.define(ordinal, ValueType::U64, tag)?;
            b.define(payload, ty, payload_value)
        }
        JitSlot::Root(dst) if bits <= 32 => {
            let bits = b.resize(value, 64, signed);
            let present = enumeration::immediate(b, present_tag, bits);
            let absent = b.int(64, enumeration::prefix(absent_tag));
            let word = b.select(bad, absent, present);
            b.set_root(dst, word)?;
            b.bind_immediate(dst, [tag, bits]);
            Ok(())
        }
        _ => Err(invalid("invalid integer result placement")),
    }
}

fn saturate<B: Emit>(
    b: &mut B,
    x: B::V,
    source: FloatType,
    target: IntegerType,
) -> Result<(ValueType, B::V), BackendCompileError> {
    let (bits, signed) = target.layout();
    let wide = bits.max(32);
    let mut y = b.float(
        width(float(source))?,
        Float::Saturate { bits: wide, signed },
        x,
    );
    // Clamp before reducing, including infinities and signed narrow targets.
    if bits < wide {
        let (min, max) = target.bounds();
        if signed {
            let min = b.int(wide, min as i64);
            let below = b.cmp(Comparison::Lt, true, y, min);
            y = b.select(below, min, y);
        }
        let max = b.int(wide, max as i64);
        let above = b.cmp(Comparison::Gt, signed, y, max);
        y = b.select(above, max, y);
    }
    pack(b, y, target)
}

pub fn emit<B: Emit>(
    b: &mut B,
    pc: usize,
    op: Op,
    dst: u32,
    lhs: ScalarOperand,
    rhs: Option<ScalarOperand>,
) -> Result<(), BackendCompileError> {
    let right = || rhs.ok_or_else(|| invalid("missing numeric right operand"));
    let (ty, value) = match op {
        Op::Integer { domain, op } => {
            let x = unpack(b, lhs, domain)?;
            let y = right()?;
            let value = match op {
                IntegerBinaryOp::Div | IntegerBinaryOp::Rem => {
                    divide(b, pc, domain, op == IntegerBinaryOp::Rem, x, y)?
                }
                _ => {
                    let math = match op {
                        IntegerBinaryOp::Add => Math::Add,
                        IntegerBinaryOp::Sub => Math::Sub,
                        IntegerBinaryOp::Mul => Math::Mul,
                        _ => unreachable!(),
                    };
                    let y = unpack(b, y, domain)?;
                    arithmetic(b, pc, math, domain, x, y)?
                }
            };
            pack(b, value, domain)?
        }
        Op::IntegerNeg(domain) => {
            let zero = b.int(domain.layout().0, 0);
            let x = unpack(b, lhs, domain)?;
            let value = arithmetic(b, pc, Math::Sub, domain, zero, x)?;
            pack(b, value, domain)?
        }
        Op::Shift { kind, count_domain } => {
            let domain = kind.domain();
            let (bits, signed) = domain.layout();
            let x = unpack(b, lhs, domain)?;
            let ty = integer(count_domain);
            let count = operand(b, right()?, ty)?;
            if count_domain.layout().1 {
                let zero = b.int(width(ty)?, 0);
                let negative = b.cmp(Comparison::Lt, true, count, zero);
                b.trap_if(negative, pc, JitTrap::ShiftOutOfRange)?;
            }
            let count = b.resize(count, bits, false);
            let mask = b.int(bits, i64::from(bits - 1));
            let count = b.bin(Bin::And, count, mask);
            let op = match kind {
                ShiftKind::Left(_) => Bin::Shl,
                ShiftKind::Right(_) => Bin::Shr { signed },
            };
            let value = b.bin(op, x, count);
            pack(b, value, domain)?
        }
        Op::BitAnd(domain) | Op::BitOr(domain) | Op::BitXor(domain) | Op::BitNot(domain) => {
            let x = unpack(b, lhs, domain)?;
            let (op, y) = match op {
                Op::BitNot(_) => (Bin::Xor, b.int(domain.layout().0, -1)),
                Op::BitAnd(_) => (Bin::And, unpack(b, right()?, domain)?),
                Op::BitOr(_) => (Bin::Or, unpack(b, right()?, domain)?),
                _ => (Bin::Xor, unpack(b, right()?, domain)?),
            };
            let value = b.bin(op, x, y);
            pack(b, value, domain)?
        }
        Op::Compare { domain, condition } => {
            let ty = match domain {
                ComparisonDomain::I32 => ValueType::I32,
                ComparisonDomain::I64 => ValueType::I64,
                ComparisonDomain::U64 => ValueType::U64,
                ComparisonDomain::Char => ValueType::Char,
                ComparisonDomain::F32 => ValueType::F32,
                ComparisonDomain::F64 => ValueType::F64,
                ComparisonDomain::Scalar => match lhs {
                    ScalarOperand::Slot(id) => b.scalar(id)?.0,
                    _ => return Err(invalid("missing scalar comparison type")),
                },
            };
            let x = operand(b, lhs, ty)?;
            let y = operand(b, right()?, ty)?;
            let value = match ty {
                ValueType::F32 | ValueType::F64 => {
                    b.float(width(ty)?, Float::Compare(condition, y), x)
                }
                ValueType::I32 | ValueType::I64 => b.cmp(condition, true, x, y),
                ValueType::U64 | ValueType::Char | ValueType::Bool | ValueType::Unit => {
                    b.cmp(condition, false, x, y)
                }
                _ => return Err(invalid("invalid numeric comparison")),
            };
            (ValueType::Bool, value)
        }
        Op::IntegerConvert { source, target } => {
            let x = operand(b, lhs, integer(source))?;
            let x = b.resize(x, target.layout().0, source.layout().1);
            pack(b, x, target)?
        }
        Op::BoolToInteger { target } => {
            let x = operand(b, lhs, ValueType::Bool)?;
            let ty = integer(target);
            (ty, b.resize(x, width(ty)?, false))
        }
        Op::BoolNot => {
            let x = operand(b, lhs, ValueType::Bool)?;
            let zero = b.int(1, 0);
            (ValueType::Bool, b.cmp(Comparison::Eq, false, x, zero))
        }
        Op::FloatToInteger { source, target } => {
            let x = operand(b, lhs, float(source))?;
            saturate(b, x, source, target)?
        }
        Op::IntegerToFloat { source, target } => {
            let x = operand(b, lhs, integer(source))?;
            let (bits, signed) = source.layout();
            let x = b.resize(x, bits.max(32), signed);
            let ty = float(target);
            (ty, b.float(width(ty)?, Float::FromInt { signed }, x))
        }
        Op::FloatConvert { source, target } => {
            let x = operand(b, lhs, float(source))?;
            let ty = float(target);
            (
                ty,
                if source == target {
                    x
                } else {
                    b.float(width(ty)?, Float::Resize, x)
                },
            )
        }
        Op::FloatNeg(domain) => {
            let ty = float(domain);
            let x = operand(b, lhs, ty)?;
            (ty, b.float(width(ty)?, Float::Neg, x))
        }
        Op::FloatAdd(domain)
        | Op::FloatSub(domain)
        | Op::FloatMul(domain)
        | Op::FloatDiv(domain)
        | Op::FloatRem(domain) => {
            let ty = float(domain);
            let x = operand(b, lhs, ty)?;
            let y = operand(b, right()?, ty)?;
            let op = match op {
                Op::FloatAdd(_) => Float::Arithmetic(Math::Add, y),
                Op::FloatSub(_) => Float::Arithmetic(Math::Sub, y),
                Op::FloatMul(_) => Float::Arithmetic(Math::Mul, y),
                Op::FloatDiv(_) => Float::Div(y),
                _ => Float::Leaf {
                    offset: match domain {
                        FloatType::F32 => offset_of!(JitVmCtx, rem_f32),
                        FloatType::F64 => offset_of!(JitVmCtx, rem_f64),
                    },
                    rhs: y,
                },
            };
            (ty, b.float(width(ty)?, op, x))
        }
    };
    b.define(dst, ty, value)
}
