//! Integer locals hold raw bits. Narrow intermediates are zero-masked,
//! with explicit sign extension at signed operations and widening uses.
use crate::{
    abi,
    function::{Lower, Reg},
    invalid,
};
use kagari_codegen::{
    compact::{
        guards::Guards,
        physical::{Bin, Emit, Float, Math, width},
    },
    diagnostic::BackendCompileError as Error,
};
use kagari_exec::{
    abi::{native_call::LeafHelper, representation::ValueType},
    jit::JitTrap,
    numeric_exec::payload::comparison::Comparison,
};
use kagari_types::arithmetic::OverflowPolicy;
use wasm_encoder::{BlockType, Instruction as I};

impl Lower<'_> {
    fn get(&mut self, v: Reg, signed: bool) {
        self.op(I::LocalGet(v.id));
        if signed {
            match v.bits {
                8 => self.op(I::I32Extend8S),
                16 => self.op(I::I32Extend16S),
                _ => {}
            }
        }
    }

    fn masked(&mut self, bits: u32) -> Reg {
        if bits < 32 {
            self.ops([I::I32Const((1 << bits) - 1), I::I32And]);
        }
        self.save(bits)
    }

    fn float_input(&mut self, v: Reg) {
        self.ops([
            I::LocalGet(v.id),
            if v.bits == 64 {
                I::F64ReinterpretI64
            } else {
                I::F32ReinterpretI32
            },
        ]);
    }

    // For base B=2^32, compute (a1*B+a0)(b1*B+b0). Both cross
    // accumulators fit u64: a limb product plus at most two limbs.
    fn high_product(&mut self, x: Reg, y: Reg, signed: bool) -> Reg {
        let mask = self.int(64, u32::MAX as i64);
        let shift = self.int(64, 32);
        let shr = Bin::Shr { signed: false };
        let mul = Bin::Arithmetic(Math::Mul);
        let add = Bin::Arithmetic(Math::Add);
        let a0 = self.bin(Bin::And, x, mask);
        let b0 = self.bin(Bin::And, y, mask);
        let a1 = self.bin(shr, x, shift);
        let b1 = self.bin(shr, y, shift);
        let lo = self.bin(mul, a0, b0);
        let carry = self.bin(shr, lo, shift);
        let cross = self.bin(mul, a1, b0);
        let t = self.bin(add, cross, carry);
        let carry1 = self.bin(shr, t, shift);
        let limb = self.bin(Bin::And, t, mask);
        let cross = self.bin(mul, a0, b1);
        let u = self.bin(add, cross, limb);
        let carry2 = self.bin(shr, u, shift);
        let hi = self.bin(mul, a1, b1);
        let hi = self.bin(add, hi, carry1);
        let mut hi = self.bin(add, hi, carry2);
        if signed {
            // A negative operand contributes -2^64 times the other
            // operand. The double correction vanishes modulo 2^128.
            let sign = self.int(64, 63);
            for (lhs, rhs) in [(x, y), (y, x)] {
                let negative = self.bin(Bin::Shr { signed: true }, lhs, sign);
                let correction = self.bin(Bin::And, negative, rhs);
                hi = self.bin(Bin::Arithmetic(Math::Sub), hi, correction);
            }
        }
        hi
    }
}

impl Emit for Lower<'_> {
    type V = Reg;

    fn guards(&self) -> &Guards {
        self.guards
    }

    fn overflow(&self) -> OverflowPolicy {
        self.body.overflow
    }

    fn scalar(&mut self, id: u32) -> Result<(ValueType, Reg), Error> {
        let ty = self
            .body
            .value_type(id)
            .ok_or_else(|| invalid("missing scalar home"))?;
        Ok((
            ty,
            Reg {
                id: id + 2,
                bits: width(ty)?,
            },
        ))
    }

    fn define(&mut self, id: u32, ty: ValueType, value: Reg) -> Result<(), Error> {
        let (expected, dst) = self.scalar(id)?;
        if expected != ty || dst.bits != value.bits {
            return Err(invalid("inconsistent scalar definition"));
        }
        self.ops([I::LocalGet(value.id), I::LocalSet(dst.id)]);
        self.mirror(id)
    }

    fn int(&mut self, bits: u32, n: i64) -> Reg {
        self.op(if bits == 64 {
            I::I64Const(n)
        } else {
            I::I32Const(n as i32)
        });
        self.masked(bits)
    }

    fn resize(&mut self, v: Reg, bits: u32, signed: bool) -> Reg {
        if bits == v.bits {
            return v;
        }
        self.get(v, signed && bits > v.bits);
        if bits == 64 {
            self.op(if signed {
                I::I64ExtendI32S
            } else {
                I::I64ExtendI32U
            });
        } else if v.bits == 64 {
            self.op(I::I32WrapI64);
        }
        self.masked(bits)
    }

    fn bin(&mut self, op: Bin, x: Reg, y: Reg) -> Reg {
        let signed = matches!(op, Bin::Div { signed: true } | Bin::Rem { signed: true });
        self.get(x, signed || matches!(op, Bin::Shr { signed: true }));
        self.get(y, signed);
        let choose = |narrow, wide| if x.bits == 64 { wide } else { narrow };
        let op = match op {
            Bin::Arithmetic(Math::Add) => choose(I::I32Add, I::I64Add),
            Bin::Arithmetic(Math::Sub) => choose(I::I32Sub, I::I64Sub),
            Bin::Arithmetic(Math::Mul) => choose(I::I32Mul, I::I64Mul),
            Bin::Div { signed: true } => choose(I::I32DivS, I::I64DivS),
            Bin::Div { signed: false } => choose(I::I32DivU, I::I64DivU),
            Bin::Rem { signed: true } => choose(I::I32RemS, I::I64RemS),
            Bin::Rem { signed: false } => choose(I::I32RemU, I::I64RemU),
            Bin::And => choose(I::I32And, I::I64And),
            Bin::Or => choose(I::I32Or, I::I64Or),
            Bin::Xor => choose(I::I32Xor, I::I64Xor),
            Bin::Shl => choose(I::I32Shl, I::I64Shl),
            Bin::Shr { signed: true } => choose(I::I32ShrS, I::I64ShrS),
            Bin::Shr { signed: false } => choose(I::I32ShrU, I::I64ShrU),
        };
        self.op(op);
        self.masked(x.bits)
    }

    fn checked(&mut self, op: Math, signed: bool, x: Reg, y: Reg) -> (Reg, Reg) {
        if x.bits < 64 {
            let left = self.resize(x, 64, signed);
            let right = self.resize(y, 64, signed);
            let full = self.bin(Bin::Arithmetic(op), left, right);
            let result = self.resize(full, x.bits, false);
            let restored = self.resize(result, 64, signed);
            return (result, self.cmp(Comparison::NotEq, false, full, restored));
        }
        let result = self.bin(Bin::Arithmetic(op), x, y);
        let fault = match op {
            Math::Mul => {
                let high = self.high_product(x, y, signed);
                let expected = if signed {
                    let sign = self.int(64, 63);
                    self.bin(Bin::Shr { signed: true }, result, sign)
                } else {
                    self.int(64, 0)
                };
                self.cmp(Comparison::NotEq, false, high, expected)
            }
            Math::Add if !signed => self.cmp(Comparison::Lt, false, result, x),
            Math::Sub if !signed => self.cmp(Comparison::Lt, false, x, y),
            Math::Add | Math::Sub => {
                let a = self.bin(Bin::Xor, x, result);
                let b = self.bin(
                    Bin::Xor,
                    y,
                    if matches!(op, Math::Add) { result } else { x },
                );
                let both = self.bin(Bin::And, a, b);
                let zero = self.int(64, 0);
                self.cmp(Comparison::Lt, true, both, zero)
            }
        };
        (result, fault)
    }

    fn word_leaf(&mut self, helper: LeafHelper, a: Reg, b: Reg) -> Reg {
        self.ops([
            I::LocalGet(a.id),
            I::LocalGet(b.id),
            I::Call(abi::leaf(helper)),
        ]);
        self.save(64)
    }

    fn float(&mut self, bits: u32, op: Float<Reg>, x: Reg) -> Reg {
        let wide = bits == 64;
        let choose = |small, large| if wide { large } else { small };
        if matches!(op, Float::FromInt { .. }) {
            self.get(x, false);
        } else {
            self.float_input(x);
        }
        let instruction = match op {
            Float::Neg => choose(I::F32Neg, I::F64Neg),
            Float::Resize => choose(I::F32DemoteF64, I::F64PromoteF32),
            Float::FromInt { signed } => match (wide, x.bits == 64, signed) {
                (true, true, true) => I::F64ConvertI64S,
                (true, true, false) => I::F64ConvertI64U,
                (true, false, true) => I::F64ConvertI32S,
                (true, false, false) => I::F64ConvertI32U,
                (false, true, true) => I::F32ConvertI64S,
                (false, true, false) => I::F32ConvertI64U,
                (false, false, true) => I::F32ConvertI32S,
                (false, false, false) => I::F32ConvertI32U,
            },
            Float::Saturate {
                bits: target,
                signed,
            } => {
                self.op(match (target == 64, wide, signed) {
                    (true, true, true) => I::I64TruncSatF64S,
                    (true, true, false) => I::I64TruncSatF64U,
                    (true, false, true) => I::I64TruncSatF32S,
                    (true, false, false) => I::I64TruncSatF32U,
                    (false, true, true) => I::I32TruncSatF64S,
                    (false, true, false) => I::I32TruncSatF64U,
                    (false, false, true) => I::I32TruncSatF32S,
                    (false, false, false) => I::I32TruncSatF32U,
                });
                return self.save(target);
            }
            Float::Compare(c, y) => {
                self.float_input(y);
                self.op(match c {
                    Comparison::Eq => choose(I::F32Eq, I::F64Eq),
                    Comparison::NotEq => choose(I::F32Ne, I::F64Ne),
                    Comparison::Lt => choose(I::F32Lt, I::F64Lt),
                    Comparison::Le => choose(I::F32Le, I::F64Le),
                    Comparison::Gt => choose(I::F32Gt, I::F64Gt),
                    Comparison::Ge => choose(I::F32Ge, I::F64Ge),
                });
                return self.save(1);
            }
            Float::Leaf { helper, rhs } => {
                self.float_input(rhs);
                I::Call(abi::leaf(helper))
            }
            Float::Div(rhs) => {
                self.float_input(rhs);
                choose(I::F32Div, I::F64Div)
            }
            Float::Arithmetic(op, rhs) => {
                self.float_input(rhs);
                match op {
                    Math::Add => choose(I::F32Add, I::F64Add),
                    Math::Sub => choose(I::F32Sub, I::F64Sub),
                    Math::Mul => choose(I::F32Mul, I::F64Mul),
                }
            }
        };
        self.ops([
            instruction,
            choose(I::I32ReinterpretF32, I::I64ReinterpretF64),
        ]);
        self.save(bits)
    }

    fn cmp(&mut self, condition: Comparison, signed: bool, x: Reg, y: Reg) -> Reg {
        self.get(x, signed);
        self.get(y, signed);
        let choose = |narrow, wide| if x.bits == 64 { wide } else { narrow };
        self.op(match (condition, signed) {
            (Comparison::Eq, _) => choose(I::I32Eq, I::I64Eq),
            (Comparison::NotEq, _) => choose(I::I32Ne, I::I64Ne),
            (Comparison::Lt, true) => choose(I::I32LtS, I::I64LtS),
            (Comparison::Lt, false) => choose(I::I32LtU, I::I64LtU),
            (Comparison::Le, true) => choose(I::I32LeS, I::I64LeS),
            (Comparison::Le, false) => choose(I::I32LeU, I::I64LeU),
            (Comparison::Gt, true) => choose(I::I32GtS, I::I64GtS),
            (Comparison::Gt, false) => choose(I::I32GtU, I::I64GtU),
            (Comparison::Ge, true) => choose(I::I32GeS, I::I64GeS),
            (Comparison::Ge, false) => choose(I::I32GeU, I::I64GeU),
        });
        self.save(1)
    }

    fn select(&mut self, condition: Reg, yes: Reg, no: Reg) -> Reg {
        self.ops([
            I::LocalGet(yes.id),
            I::LocalGet(no.id),
            I::LocalGet(condition.id),
            I::Select,
        ]);
        self.save(yes.bits)
    }

    fn trap_if(&mut self, fault: Reg, pc: usize, trap: JitTrap) -> Result<(), Error> {
        self.op(I::LocalGet(fault.id));
        self.open(I::If(BlockType::Empty))?;
        self.fault(pc, trap)?;
        self.end();
        Ok(())
    }
}
