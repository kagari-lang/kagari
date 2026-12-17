//! Project verified scalar coordinates into a larger physical frame.
//! The wire encoding and its instruction boundaries stay unchanged.

use super::{
    DecodedInstruction, Opcode, Operands, ResultSlot, formatting::BuiltinFormat,
    hashing::HashInput, read::PreparedInstruction,
};
use kagari_exec::abi::representation::SlotBank;
use kagari_types::scalar::BuiltinType;

enum Lane {
    A,
    B,
    C,
    WindowB,
    WindowC,
    IndirectResult,
}

impl DecodedInstruction {
    /// Insert already budgeted scalar words after the original ingress prefix.
    /// The outgoing writer names an actual slot, even at index zero. Consumers
    /// with no scalar inputs instead carry a canonical unused base of zero.
    pub(crate) fn shift_scalar_suffix(&mut self, from: u32, original_locals: u32, extra: u32) {
        self.scalar_lanes(|lane, slot| {
            let shift = match lane {
                Lane::WindowB | Lane::WindowC => *slot != 0 && *slot >= original_locals,
                _ => *slot >= from,
            };
            if shift {
                *slot += extra;
            }
        });
    }

    // One mapping for decoded projection and prepared execution. Only visit
    // actual scalar fields, never a flag, a reference or an absent endpoint.
    fn scalar_lanes(&mut self, mut visit: impl FnMut(Lane, &mut u32)) {
        let op = self.opcode;
        match &mut self.operands {
            Operands::None | Operands::Jump { .. } | Operands::StrConcatN { .. } => {}
            Operands::A { a } => match op {
                Opcode::ReturnScalar | Opcode::CaptureScalar => visit(Lane::A, a),
                Opcode::ReturnRef | Opcode::CaptureRef => {}
                _ => unreachable!("verified single register"),
            },
            Operands::Ab { a, b } => match op {
                Opcode::MoveScalar | Opcode::MoveToOutScalar => {
                    visit(Lane::A, a);
                    visit(Lane::B, b);
                }
                Opcode::MakeCellScalar | Opcode::ReadCellScalar | Opcode::WriteCellScalar => {
                    visit(Lane::B, b);
                }
                Opcode::MoveRef
                | Opcode::MoveToOutRef
                | Opcode::MakeCellRef
                | Opcode::ReadCellRef
                | Opcode::WriteCellRef
                | Opcode::DisplayString
                | Opcode::UpcastInterface => {}
                _ => unreachable!("verified register pair"),
            },
            Operands::Abc { a, b, c } => match op {
                Opcode::AddI32
                | Opcode::SubI32
                | Opcode::MulI32
                | Opcode::AddI64
                | Opcode::SubI64
                | Opcode::EqI32
                | Opcode::LtI32
                | Opcode::LtI64 => {
                    visit(Lane::A, a);
                    visit(Lane::B, b);
                    visit(Lane::C, c);
                }
                Opcode::ArrayGetScalar | Opcode::ArraySetScalar | Opcode::ArrayRepeatScalar => {
                    visit(Lane::B, b);
                    visit(Lane::C, c);
                }
                Opcode::ArrayGetRef | Opcode::ArraySetRef => visit(Lane::B, b),
                Opcode::ArrayRepeatRef => visit(Lane::C, c),
                Opcode::StringEq
                | Opcode::StringNotEq
                | Opcode::IdentityEq
                | Opcode::IdentityNotEq => visit(Lane::A, a),
                Opcode::FormatBuiltin => {
                    if BuiltinFormat::decode(*c).expect("verified format").ty != BuiltinType::String
                    {
                        visit(Lane::B, b);
                    }
                }
                Opcode::HashValue => {
                    visit(Lane::A, a);
                    if matches!(HashInput::decode(*c), Some(HashInput::Scalar(_))) {
                        visit(Lane::B, b);
                    }
                }
                Opcode::StringPartsJoin => {}
                _ => unreachable!("verified register triple"),
            },
            Operands::Index { reg, .. } => match op {
                Opcode::LoadConst
                | Opcode::LoadConstWide
                | Opcode::Switch
                | Opcode::LoadStaticScalar
                | Opcode::StoreStaticScalar => visit(Lane::A, reg),
                Opcode::LoadString
                | Opcode::LoadStringWide
                | Opcode::LoadStaticRef
                | Opcode::StoreStaticRef => {}
                _ => unreachable!("verified indexed operand"),
            },
            Operands::Imm { dst: a, .. }
            | Operands::Branch { condition: a, .. }
            | Operands::CompareBranchImm { lhs: a, .. } => visit(Lane::A, a),
            Operands::AluImm { dst: a, lhs: b, .. }
            | Operands::NumericImm { dst: a, lhs: b, .. }
            | Operands::CompareBranch { lhs: a, rhs: b, .. }
            | Operands::ForLoop {
                index: a, limit: b, ..
            } => {
                visit(Lane::A, a);
                visit(Lane::B, b);
            }
            Operands::Numeric { dst, lhs, rhs, .. } => {
                visit(Lane::A, dst);
                visit(Lane::B, lhs);
                if let Some(rhs) = rhs {
                    visit(Lane::C, rhs);
                }
            }
            Operands::CallDirect {
                scalar_base,
                result,
                ..
            }
            | Operands::CallNative {
                scalar_base,
                result,
                ..
            } => {
                visit(Lane::WindowB, scalar_base);
                if let ResultSlot::Scalar(dst) = result {
                    visit(Lane::C, dst);
                }
            }
            Operands::CallClosure {
                scalar_base,
                result,
                ..
            }
            | Operands::CallInterface {
                scalar_base,
                result,
                ..
            } => {
                visit(Lane::WindowC, scalar_base);
                if let ResultSlot::Scalar(dst) = result {
                    visit(Lane::IndirectResult, dst);
                }
            }
            Operands::Await {
                result: ResultSlot::Scalar(dst),
                ..
            } => visit(Lane::B, dst),
            Operands::MakeFuture { scalar_base, .. }
            | Operands::MakeClosure { scalar_base, .. }
            | Operands::Construct { scalar_base, .. }
            | Operands::MakeTuple { scalar_base, .. } => visit(Lane::WindowB, scalar_base),
            Operands::MakeArray { base, count, .. }
                if op == Opcode::MakeArrayScalar && *count != 0 =>
            {
                visit(Lane::B, base);
            }
            Operands::MakeInterface {
                bank: SlotBank::Scalar,
                receiver,
                ..
            } => visit(Lane::B, receiver),
            Operands::Await { .. }
            | Operands::MakeArray { .. }
            | Operands::MakeInterface { .. } => {}
            Operands::Field { value: b, .. }
            | Operands::TupleField { dst: b, .. }
            | Operands::AggregateRead { dst: b, .. }
            | Operands::StructFieldWrite { src: b, .. } => match op {
                Opcode::HostGetFieldScalar
                | Opcode::HostSetFieldScalar
                | Opcode::GetTupleFieldScalar
                | Opcode::GetStructFieldScalar
                | Opcode::GetEnumPayloadScalar
                | Opcode::SetStructFieldScalar
                | Opcode::EnumTag
                | Opcode::TestEnumVariant => visit(Lane::B, b),
                Opcode::HostGetFieldRef
                | Opcode::HostSetFieldRef
                | Opcode::GetTupleFieldRef
                | Opcode::GetStructFieldRef
                | Opcode::GetEnumPayloadRef
                | Opcode::SetStructFieldRef => {}
                _ => unreachable!("verified field operand"),
            },
            Operands::MakeRange { start, end, .. } => {
                if let Some(start) = start {
                    visit(Lane::B, start);
                }
                if let Some(end) = end {
                    visit(Lane::C, end);
                }
            }
            Operands::RangeBound { upper, .. } => visit(Lane::C, upper),
        }
    }
}

impl PreparedInstruction {
    /// Apply the same instruction's projected scalar registers after resolving
    /// its original words and before replacing its dispatch. Preserve linked
    /// table IDs, enum markers, branch targets and the original word count.
    pub fn shift_native_inputs(
        &mut self,
        mut shifted: DecodedInstruction,
        first: usize,
        local: usize,
        extra: usize,
    ) {
        shifted.shift_scalar_suffix(first as u32, local as u32, extra as u32);
        debug_assert_eq!(self.opcode(), shifted.opcode);
        let mut lanes = [self.a(), self.b(), self.c()];
        let mut payload = self.extension().bits();
        shifted.scalar_lanes(|lane, slot| match lane {
            Lane::A => lanes[0] = *slot,
            Lane::B | Lane::WindowB => lanes[1] = *slot,
            Lane::C | Lane::WindowC => lanes[2] = *slot,
            Lane::IndirectResult => {
                let dst = u16::try_from(*slot).expect("verified scalar result");
                payload = (payload & !u32::from(u16::MAX)) | u32::from(dst);
            }
        });
        self.replace_action(self.dispatch, lanes, payload);
    }
}
