//! Only sealed operations with a portable implementation can bypass Runtime.
use super::Function;
use crate::invalid;
use kagari_codegen::{
    compact::{
        graph::Poll,
        physical::{Emit, access, memory::Memory, numeric},
    },
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    jit::{CallArgs, InstalledOp, Intrinsic, JitSlot, NativeEffect},
    numeric_exec::method::NumericMethod,
};

impl Function<'_> {
    pub(super) fn installed(
        &mut self,
        pc: usize,
        kind: &InstalledOp,
        args: CallArgs,
        result: JitSlot,
    ) -> Result<(), BackendCompileError> {
        if let Some(site) = Poll::Call(pc).enabled() {
            self.poll(format_args!("primitive{pc}"), site)?;
        }
        match (kind, result) {
            (
                InstalledOp::Intrinsic(Intrinsic::Numeric(
                    method @ (NumericMethod::Sqrt(_) | NumericMethod::Abs(_)),
                )),
                JitSlot::Scalar(dst),
            ) => {
                let [src] = self.arguments(args.scalars)? else {
                    return Err(invalid("unary float operands"));
                };
                let (ty, x) = self.scalar(*src)?;
                let bits = x.bits;
                let fp = match bits {
                    32 => "float",
                    64 => "double",
                    _ => return Err(invalid("float operand")),
                };
                let name = if matches!(method, NumericMethod::Sqrt(_)) {
                    "sqrt"
                } else {
                    "fabs"
                };
                self.floats = true;
                let x = self.fp_input(x);
                let y = self.tmp(
                    bits,
                    format_args!("call {fp} @llvm.{name}.f{bits}({fp} {x})"),
                );
                let value = self.tmp(bits, format_args!("bitcast {fp} {y} to i{bits}"));
                self.define(dst, ty, value)
            }
            (InstalledOp::Intrinsic(Intrinsic::Length), JitSlot::Scalar(dst)) if args.deferred => {
                let ptr = self.root_arg(args, 0)?;
                let length = access::length(self, ptr);
                self.define(dst, self.carrier(dst)?, length)
            }
            (InstalledOp::IntegerPair { contract, some }, _) => {
                numeric::integer_pair(self, *contract, *some, args.scalars, result)
            }
            _ if kind.indexed() && kind.effect() != NativeEffect::Runtime && args.deferred => {
                access::buffer(self, pc, kind, args, result, |this, pc| {
                    if let Some(site) = Poll::Call(pc).enabled() {
                        let n = this.next_id();
                        this.poll(format_args!("primitive_exit{n}"), site)?;
                    }
                    Ok(())
                })
            }
            _ => Err(BackendCompileError::unsupported("LLVM installed adapter")),
        }
    }
}
