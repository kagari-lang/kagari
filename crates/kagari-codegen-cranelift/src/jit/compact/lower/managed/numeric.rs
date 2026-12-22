//! Scalar results stay in SSA. Only bad clamp bounds need a fault edge.
use super::{BodyLowering, abi};
use crate::{internal_error, jit::compact::origins::Output};
use cranelift_codegen::ir::{
    InstBuilder, Value,
    condcodes::{FloatCC, IntCC},
    types,
};
use kagari_codegen::{
    compact::physical::{Emit, Math},
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    jit::{JitTrap, ScalarSnapshot},
    numeric_exec::{
        method::{IntegerMethodContract, NumericMethod},
        payload::operation::FloatType,
    },
};
use kagari_types::{
    integer::{IntegerMethod, bounds},
    scalar::BuiltinType,
};

impl BodyLowering<'_> {
    pub(super) fn numeric(
        &mut self,
        pc: usize,
        method: NumericMethod,
        args: ScalarSnapshot,
        dst: u32,
    ) -> Result<(), BackendCompileError> {
        let (ty, x) = self.argument(self.scalar_input(args, 0)?)?;
        let result = match method {
            NumericMethod::Abs(_) => self.builder.ins().fabs(x),
            NumericMethod::Sqrt(_) => self.builder.ins().sqrt(x),
            NumericMethod::Math(width, op) => {
                // Process addresses belong only to in-process images. Offline
                // Core selection has no authority over optional Std bindings.
                let Output::Image(_) = self.output else {
                    return Err(BackendCompileError::unsupported("process-local math leaf"));
                };
                let (carrier, target) = match width {
                    FloatType::F32 => (types::F32, op.f32() as *const ()),
                    FloatType::F64 => (types::F64, op.f64() as *const ()),
                };
                let signature =
                    abi::import_callback(self.module, &mut self.builder, [carrier], carrier);
                let callee = self
                    .builder
                    .ins()
                    .iconst(self.pointer, target as usize as i64);
                self.invoke(signature, callee, &[x])
            }
            NumericMethod::Integer(contract) => {
                let (_, y) = self.argument(self.scalar_input(args, 1)?)?;
                self.integer_method(contract, x, y)?
            }
            NumericMethod::Min(domain) | NumericMethod::Max(domain) => {
                let (_, y) = self.argument(self.scalar_input(args, 1)?)?;
                let mut take = if matches!(method, NumericMethod::Min(_)) {
                    self.less(domain, y, x)
                } else {
                    self.less(domain, x, y)
                };
                if domain.integer_layout().is_none() {
                    let nan = self.builder.ins().fcmp(FloatCC::Unordered, x, x);
                    take = self.builder.ins().bor(take, nan);
                }
                self.builder.ins().select(take, y, x)
            }
            NumericMethod::Clamp(domain) => {
                let (_, lo) = self.argument(self.scalar_input(args, 1)?)?;
                let (_, hi) = self.argument(self.scalar_input(args, 2)?)?;
                let bad = if domain.integer_layout().is_some() {
                    self.less(domain, hi, lo)
                } else {
                    self.builder
                        .ins()
                        .fcmp(FloatCC::UnorderedOrGreaterThan, lo, hi)
                };
                self.trap_if(bad, pc, JitTrap::InvalidClampBounds)?;
                let below = self.less(domain, x, lo);
                let above = self.less(domain, hi, x);
                let bounded = self.builder.ins().select(below, lo, x);
                self.builder.ins().select(above, hi, bounded)
            }
        };
        self.write(dst, ty, result)
    }

    fn less(&mut self, domain: BuiltinType, x: Value, y: Value) -> Value {
        let ins = self.builder.ins();
        match domain.integer_layout() {
            Some((_, true)) => ins.icmp(IntCC::SignedLessThan, x, y),
            Some((_, false)) => ins.icmp(IntCC::UnsignedLessThan, x, y),
            None => ins.fcmp(FloatCC::LessThan, x, y),
        }
    }

    fn integer_method(
        &mut self,
        contract: IntegerMethodContract,
        x: Value,
        y: Value,
    ) -> Result<Value, BackendCompileError> {
        let (width, signed) = contract.parameters()[0]
            .integer_layout()
            .expect("integer method");
        let carrier = self.builder.func.dfg.value_type(x).bits();
        let x = self.resize(x, width, signed);
        // Rotation observes the low log2(width) bits of the u32 count.
        let y = self.resize(y, width, false);
        let result = match contract.operation() {
            IntegerMethod::RotateLeft => self.builder.ins().rotl(x, y),
            IntegerMethod::RotateRight => self.builder.ins().rotr(x, y),
            IntegerMethod::WrappingAdd | IntegerMethod::WrappingAddSigned => {
                self.builder.ins().iadd(x, y)
            }
            IntegerMethod::WrappingSub => self.builder.ins().isub(x, y),
            IntegerMethod::WrappingMul => self.builder.ins().imul(x, y),
            IntegerMethod::SaturatingAdd => self.saturate(Math::Add, signed, x, y),
            IntegerMethod::SaturatingSub => self.saturate(Math::Sub, signed, x, y),
            IntegerMethod::SaturatingMul => self.saturate(Math::Mul, signed, x, y),
            _ => return Err(internal_error("aggregate method in scalar lowering")),
        };
        Ok(self.resize(result, carrier, signed))
    }

    fn saturate(&mut self, op: Math, signed: bool, x: Value, y: Value) -> Value {
        let (value, overflow) = self.checked(op, signed, x, y);
        let ty = self.builder.func.dfg.value_type(x);
        let (min, max) = bounds(ty.bits(), signed);
        let limit = if signed {
            // Overflowing add and subtract escape on the side of x.
            // For multiplication use the sign of the mathematical product.
            let sign = if matches!(op, Math::Mul) {
                self.builder.ins().bxor(x, y)
            } else {
                x
            };
            let negative = self
                .builder
                .ins()
                .icmp_imm_s(IntCC::SignedLessThan, sign, 0);
            let low = self.builder.ins().iconst(ty, min as i64);
            let high = self.builder.ins().iconst(ty, max as i64);
            self.builder.ins().select(negative, low, high)
        } else {
            let limit = if matches!(op, Math::Sub) { min } else { max };
            self.builder.ins().iconst(ty, limit as i64)
        };
        self.builder.ins().select(overflow, limit, value)
    }
}
