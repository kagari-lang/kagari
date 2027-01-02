//! Lower shared physical primitives to typed LLVM SSA instructions.
use super::{Function, width};
use crate::invalid;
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
use std::{
    cmp::Ordering,
    fmt::{self, Display, Write},
};

#[derive(Clone, Copy)]
pub(crate) struct Reg {
    pub(super) bits: u32,
    value: Value,
}

#[derive(Clone, Copy)]
enum Value {
    Immediate(i64),
    Scalar(u32),
    Temporary(u32),
    Address(usize),
}

impl Reg {
    pub(super) fn address(pc: usize) -> Self {
        Self {
            bits: 0,
            value: Value::Address(pc),
        }
    }
}

impl Display for Reg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.value {
            Value::Immediate(n) => write!(f, "{n}"),
            Value::Scalar(n) => write!(f, "%v{n}"),
            Value::Address(n) => write!(f, "%address{n}"),
            Value::Temporary(n) => write!(f, "%p{n}"),
        }
    }
}

fn arithmetic(op: Math) -> &'static str {
    match op {
        Math::Add => "add",
        Math::Sub => "sub",
        Math::Mul => "mul",
    }
}

fn fp(bits: u32) -> &'static str {
    match bits {
        32 => "float",
        64 => "double",
        _ => unreachable!("machine float width"),
    }
}

impl Function<'_> {
    fn scalar_leaf(&mut self, bits: u32, ty: &str, helper: LeafHelper, x: Reg, y: Reg) -> Reg {
        let offset = JitVmCtx::leaf_offset(helper);
        let address = self.tmp(64, format_args!("getelementptr i8, ptr %ctx, i64 {offset}"));
        let leaf = self.tmp(64, format_args!("load ptr, ptr {address}"));
        self.tmp(bits, format_args!("call {ty} {leaf}({ty} {x}, {ty} {y})"))
    }

    pub(super) fn tmp(&mut self, bits: u32, instruction: impl Display) -> Reg {
        let out = Reg {
            bits,
            value: Value::Temporary(self.fresh),
        };
        self.fresh += 1;
        writeln!(self.ir, "  {out} = {instruction}").unwrap();
        out
    }

    fn fp_input(&mut self, reg: Reg) -> Reg {
        let n = reg.bits;
        self.tmp(n, format_args!("bitcast i{n} {reg} to {}", fp(n)))
    }
}

impl Emit for Function<'_> {
    type V = Reg;

    fn word_leaf(&mut self, helper: LeafHelper, a: Reg, b: Reg) -> Reg {
        self.scalar_leaf(64, "i64", helper, a, b)
    }

    fn guards(&self) -> &Guards {
        self.guards
    }

    fn overflow(&self) -> OverflowPolicy {
        self.body.overflow
    }

    fn scalar(&mut self, id: u32) -> Result<(ValueType, Reg), BackendCompileError> {
        let ty = self.carrier(id)?;
        Ok((
            ty,
            Reg {
                bits: width(ty)?,
                value: Value::Scalar(id),
            },
        ))
    }

    fn define(&mut self, id: u32, ty: ValueType, v: Reg) -> Result<(), BackendCompileError> {
        if ty != self.carrier(id)? || width(ty)? != v.bits {
            return Err(invalid("unexpected scalar definition"));
        }
        writeln!(self.ir, "  %v{id} = add i{} 0, {v}", v.bits).unwrap();
        Ok(())
    }

    fn int(&mut self, bits: u32, n: i64) -> Reg {
        Reg {
            bits,
            value: Value::Immediate(n),
        }
    }

    fn resize(&mut self, v: Reg, bits: u32, signed: bool) -> Reg {
        let from = v.bits;
        let op = match from.cmp(&bits) {
            Ordering::Greater => "trunc",
            Ordering::Less if signed => "sext",
            Ordering::Less => "zext",
            Ordering::Equal => return v,
        };
        self.tmp(bits, format_args!("{op} i{from} {v} to i{bits}"))
    }

    fn bin(&mut self, op: Bin, x: Reg, y: Reg) -> Reg {
        let op = match op {
            Bin::Arithmetic(math) => arithmetic(math),
            Bin::Div { signed: true } => "sdiv",
            Bin::Div { signed: false } => "udiv",
            Bin::Rem { signed: true } => "srem",
            Bin::Rem { signed: false } => "urem",
            Bin::And => "and",
            Bin::Or => "or",
            Bin::Xor => "xor",
            Bin::Shl => "shl",
            Bin::Shr { signed: true } => "ashr",
            Bin::Shr { signed: false } => "lshr",
        };
        let n = x.bits;
        self.tmp(n, format_args!("{op} i{n} {x}, {y}"))
    }

    fn checked(&mut self, op: Math, signed: bool, x: Reg, y: Reg) -> (Reg, Reg) {
        let sign = if signed { "s" } else { "u" };
        let op = arithmetic(op);
        let n = x.bits;
        let pair = self.tmp(
            n,
            format_args!(
                "call {{i{n}, i1}} @llvm.{sign}{op}.with.overflow.i{n}(i{n} {x}, i{n} {y})"
            ),
        );
        let value = self.tmp(n, format_args!("extractvalue {{i{n}, i1}} {pair}, 0"));
        let fault = self.tmp(1, format_args!("extractvalue {{i{n}, i1}} {pair}, 1"));
        (value, fault)
    }

    fn float(&mut self, bits: u32, op: Float<Reg>, x: Reg) -> Reg {
        self.floats = true;
        let input = match op {
            Float::FromInt { .. } => x,
            _ => self.fp_input(x),
        };
        let ty = fp(bits);
        let result = match op {
            Float::Neg => self.tmp(bits, format_args!("fneg {ty} {input}")),
            Float::Resize => {
                let cast = if bits == 64 { "fpext" } else { "fptrunc" };
                self.tmp(bits, format_args!("{cast} {} {input} to {ty}", fp(x.bits)))
            }
            Float::FromInt { signed } => {
                let cast = if signed { "sitofp" } else { "uitofp" };
                self.tmp(bits, format_args!("{cast} i{} {x} to {ty}", x.bits))
            }
            Float::Saturate { bits: n, signed } => {
                let sign = if signed { "s" } else { "u" };
                return self.tmp(
                    n,
                    format_args!("call i{n} @llvm.fpto{sign}i.sat.i{n}.f{bits}({ty} {input})"),
                );
            }
            Float::Compare(condition, rhs) => {
                let pred = match condition {
                    Comparison::Eq => "oeq",
                    Comparison::NotEq => "une",
                    Comparison::Lt => "olt",
                    Comparison::Le => "ole",
                    Comparison::Gt => "ogt",
                    Comparison::Ge => "oge",
                };
                let y = self.fp_input(rhs);
                return self.tmp(1, format_args!("fcmp {pred} {ty} {input}, {y}"));
            }
            Float::Arithmetic(op, rhs) => {
                let y = self.fp_input(rhs);
                self.tmp(bits, format_args!("f{} {ty} {input}, {y}", arithmetic(op)))
            }
            Float::Div(rhs) => {
                let y = self.fp_input(rhs);
                self.tmp(bits, format_args!("fdiv {ty} {input}, {y}"))
            }
            Float::Leaf { helper, rhs } => {
                let y = self.fp_input(rhs);
                self.scalar_leaf(bits, ty, helper, input, y)
            }
        };
        self.tmp(bits, format_args!("bitcast {ty} {result} to i{bits}"))
    }

    fn cmp(&mut self, condition: Comparison, signed: bool, x: Reg, y: Reg) -> Reg {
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
        self.tmp(1, format_args!("icmp {predicate} i{} {x}, {y}", x.bits))
    }

    fn select(&mut self, condition: Reg, yes: Reg, no: Reg) -> Reg {
        let n = yes.bits;
        self.tmp(
            n,
            format_args!("select i1 {condition}, i{n} {yes}, i{n} {no}"),
        )
    }

    fn trap_if(&mut self, fault: Reg, pc: usize, trap: JitTrap) -> Result<(), BackendCompileError> {
        let n = self.fresh;
        self.fresh += 1;
        writeln!(
            self.ir,
            "  br i1 {fault}, label %fail{n}, label %pass{n}\nfail{n}:"
        )
        .unwrap();
        self.trap(trap, pc)?;
        writeln!(self.ir, "pass{n}:").unwrap();
        Ok(())
    }
}
