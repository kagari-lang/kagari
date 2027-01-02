//! Mapping from shared physical primitives to CLIF.
use super::{BodyLowering, abi};
use cranelift_codegen::ir::{
    self, InstBuilder, MemFlagsData, Type,
    condcodes::{FloatCC, IntCC},
    types,
};
use kagari_codegen::{
    compact::{
        guards::Guards,
        physical::{Bin, Emit, Float, Math},
    },
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    abi::{native_call::LeafHelper, representation::ValueType},
    jit::{JitTrap, JitVmCtx},
    numeric_exec::payload::comparison::Comparison,
};
use kagari_types::arithmetic::OverflowPolicy;
use std::cmp::Ordering;

pub(super) fn int_type(bits: u32) -> Type {
    Type::int(bits.max(8) as u16).expect("machine integer width")
}

fn fp_type(bits: u32) -> Type {
    match bits {
        32 => types::F32,
        64 => types::F64,
        _ => unreachable!("machine floating width"),
    }
}

impl BodyLowering<'_> {
    /// Both arguments and the result use the same ABI type. No Runtime
    /// state is exposed and no collection or reentry is possible.
    fn scalar_leaf(
        &mut self,
        ty: Type,
        helper: LeafHelper,
        lhs: ir::Value,
        rhs: ir::Value,
    ) -> ir::Value {
        let callee = self.header_word(self.vmctx, JitVmCtx::leaf_offset(helper));
        let signature = abi::import_callback(self.module, &mut self.builder, [ty; 2], ty);
        self.invoke(signature, callee, &[lhs, rhs])
    }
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

impl Emit for BodyLowering<'_> {
    type V = ir::Value;

    fn word_leaf(&mut self, helper: LeafHelper, a: Self::V, b: Self::V) -> Self::V {
        self.scalar_leaf(types::I64, helper, a, b)
    }

    fn guards(&self) -> &Guards {
        &self.plan.guards
    }

    fn overflow(&self) -> OverflowPolicy {
        self.overflow
    }

    fn scalar(&mut self, id: u32) -> Result<(ValueType, Self::V), BackendCompileError> {
        self.read(id)
    }

    fn define(
        &mut self,
        id: u32,
        ty: ValueType,
        value: Self::V,
    ) -> Result<(), BackendCompileError> {
        self.write(id, ty, value)
    }

    fn read_bits(&mut self, id: u32) -> Result<(ValueType, Self::V), BackendCompileError> {
        let (ty, value) = self.read(id)?;
        Ok((ty, self.scalar_bits(ty, value)))
    }

    fn define_bits(
        &mut self,
        id: u32,
        ty: ValueType,
        value: Self::V,
    ) -> Result<(), BackendCompileError> {
        let t = abi::scalar_type(ty)?;
        let value = if t.is_float() {
            self.builder.ins().bitcast(t, MemFlagsData::new(), value)
        } else {
            value
        };
        self.write(id, ty, value)
    }

    fn int(&mut self, bits: u32, n: i64) -> Self::V {
        self.builder.ins().iconst(int_type(bits), n)
    }

    fn resize(&mut self, v: Self::V, bits: u32, signed: bool) -> Self::V {
        let target = int_type(bits);
        let source = self.builder.func.dfg.value_type(v);
        match source.bits().cmp(&target.bits()) {
            Ordering::Greater => self.builder.ins().ireduce(target, v),
            Ordering::Less if signed => self.builder.ins().sextend(target, v),
            Ordering::Less => self.builder.ins().uextend(target, v),
            Ordering::Equal => v,
        }
    }

    fn bin(&mut self, op: Bin, x: Self::V, y: Self::V) -> Self::V {
        let ins = self.builder.ins();
        match op {
            Bin::Arithmetic(Math::Add) => ins.iadd(x, y),
            Bin::Arithmetic(Math::Sub) => ins.isub(x, y),
            Bin::Arithmetic(Math::Mul) => ins.imul(x, y),
            Bin::Div { signed: true } => ins.sdiv(x, y),
            Bin::Div { signed: false } => ins.udiv(x, y),
            Bin::Rem { signed: true } => ins.srem(x, y),
            Bin::Rem { signed: false } => ins.urem(x, y),
            Bin::And => ins.band(x, y),
            Bin::Or => ins.bor(x, y),
            Bin::Xor => ins.bxor(x, y),
            Bin::Shl => ins.ishl(x, y),
            Bin::Shr { signed: true } => ins.sshr(x, y),
            Bin::Shr { signed: false } => ins.ushr(x, y),
        }
    }

    fn checked(&mut self, op: Math, signed: bool, x: Self::V, y: Self::V) -> (Self::V, Self::V) {
        let ins = self.builder.ins();
        match (op, signed) {
            (Math::Add, true) => ins.sadd_overflow(x, y),
            (Math::Sub, true) => ins.ssub_overflow(x, y),
            (Math::Mul, true) => ins.smul_overflow(x, y),
            (Math::Add, false) => ins.uadd_overflow(x, y),
            (Math::Sub, false) => ins.usub_overflow(x, y),
            (Math::Mul, false) => ins.umul_overflow(x, y),
        }
    }

    fn float(&mut self, bits: u32, op: Float<Self::V>, x: Self::V) -> Self::V {
        let ty = fp_type(bits);
        match op {
            Float::Neg => self.builder.ins().fneg(x),
            Float::Resize if bits == 64 => self.builder.ins().fpromote(ty, x),
            Float::Resize => self.builder.ins().fdemote(ty, x),
            Float::FromInt { signed: true } => self.builder.ins().fcvt_from_sint(ty, x),
            Float::FromInt { signed: false } => self.builder.ins().fcvt_from_uint(ty, x),
            Float::Saturate { bits, signed: true } => {
                self.builder.ins().fcvt_to_sint_sat(int_type(bits), x)
            }
            Float::Saturate {
                bits,
                signed: false,
            } => self.builder.ins().fcvt_to_uint_sat(int_type(bits), x),
            Float::Compare(condition, y) => {
                self.builder.ins().fcmp(float_condition(condition), x, y)
            }
            Float::Arithmetic(Math::Add, y) => self.builder.ins().fadd(x, y),
            Float::Arithmetic(Math::Sub, y) => self.builder.ins().fsub(x, y),
            Float::Arithmetic(Math::Mul, y) => self.builder.ins().fmul(x, y),
            Float::Div(y) => self.builder.ins().fdiv(x, y),
            Float::Leaf { helper, rhs } => self.scalar_leaf(ty, helper, x, rhs),
        }
    }

    fn cmp(&mut self, condition: Comparison, signed: bool, x: Self::V, y: Self::V) -> Self::V {
        self.builder
            .ins()
            .icmp(integer_condition(condition, signed), x, y)
    }

    fn select(&mut self, condition: Self::V, yes: Self::V, no: Self::V) -> Self::V {
        self.builder.ins().select(condition, yes, no)
    }

    fn trap_if(
        &mut self,
        fault: Self::V,
        pc: usize,
        trap: JitTrap,
    ) -> Result<(), BackendCompileError> {
        self.fault_label(trap, pc);
        let failed = self.miss_block();
        let next = self.builder.create_block();
        self.builder.ins().brif(fault, failed, &[], next, &[]);
        self.enter_local(failed);
        self.trap(trap, pc)?;
        self.enter_local(next);
        Ok(())
    }
}
