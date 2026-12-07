use self::Lane::{Data, Register, Zero};
use super::{
    CompactOp, DecodeError, EncodeError, EncodedInstruction, Opcode, Operands, ResultSlot,
};

const MAX_INDEX24: u32 = 0x00ff_ffff;
const REF_RESULT_FLAG: u8 = 2;

#[derive(Clone, Copy)]
pub(super) enum Form {
    Prefix,
    NoOperands,
    A,
    Ab,
    Abc,
    Imm16,
    AluImm8,
    Index16,
    Index24,
    Jump16,
    Jump32,
    Branch16,
    Branch32,
    Call,
    CompareBranch,
    CompareBranchImm,
    Loop,
    Await,
    Field,
}

#[derive(Clone, Copy)]
enum Lane {
    Zero,
    Register,
    Data,
}

impl Form {
    fn lanes(self) -> [Lane; 3] {
        match self {
            Self::Prefix | Self::NoOperands | Self::Jump32 => [Zero, Zero, Zero],
            Self::Jump16 => [Zero, Data, Data],
            Self::A | Self::Index24 | Self::Branch32 => [Register, Zero, Zero],
            Self::Ab | Self::Field => [Register, Register, Zero],
            Self::Abc | Self::Call => [Register, Register, Register],
            Self::Index16 | Self::Imm16 | Self::Branch16 | Self::CompareBranchImm => {
                [Register, Data, Data]
            }
            Self::AluImm8 | Self::CompareBranch | Self::Loop | Self::Await => {
                [Register, Register, Data]
            }
        }
    }

    pub(super) fn has_extension(self) -> bool {
        matches!(
            self,
            Self::Index24
                | Self::Jump32
                | Self::Branch32
                | Self::Call
                | Self::CompareBranch
                | Self::CompareBranchImm
                | Self::Loop
                | Self::Field
        )
    }

    pub(super) fn is_relative(self) -> bool {
        matches!(
            self,
            Self::Jump16
                | Self::Jump32
                | Self::Branch16
                | Self::Branch32
                | Self::CompareBranch
                | Self::CompareBranchImm
                | Self::Loop
        )
    }

    pub(super) fn encode(
        self,
        opcode: Opcode,
        operands: Operands,
    ) -> Result<EncodedInstruction, EncodeError> {
        let (values, extension) = self.pack(opcode, operands)?;
        let mut primary = [opcode as u8, 0, 0, 0];
        let mut prefix = [Opcode::Wide as u8, 0, 0, 0];
        for (i, (lane, value)) in self.lanes().into_iter().zip(values).enumerate() {
            let max = match lane {
                Lane::Zero => 0,
                Lane::Data => u32::from(u8::MAX),
                Lane::Register => u32::from(u16::MAX),
            };
            let resource = match lane {
                Lane::Register => "compact register index",
                Lane::Zero | Lane::Data => "compact primary lane",
            };
            let [lo, hi, _, _] = unsigned(resource, value, max)?.to_le_bytes();
            primary[i + 1] = lo;
            prefix[i + 1] = hi;
        }
        let mut words = [CompactOp(0); 3];
        let mut len = 0;
        if prefix[1..] != [0, 0, 0] {
            words[len] = CompactOp::from_le_bytes(prefix);
            len += 1;
        }
        words[len] = CompactOp::from_le_bytes(primary);
        len += 1;
        if self.has_extension() {
            words[len] = CompactOp(extension);
            len += 1;
        }
        Ok(EncodedInstruction { words, len })
    }

    fn pack(self, opcode: Opcode, operands: Operands) -> Result<([u32; 3], u32), EncodeError> {
        match (self, operands) {
            (Self::Prefix, _) => Err(EncodeError::PrefixOnly),
            (Self::NoOperands, Operands::None) => Ok(([0, 0, 0], 0)),
            (Self::A, Operands::A { a }) => Ok(([a, 0, 0], 0)),
            (Self::Ab, Operands::Ab { a, b }) => Ok(([a, b, 0], 0)),
            (Self::Abc, Operands::Abc { a, b, c }) => Ok(([a, b, c], 0)),
            (Self::Imm16, Operands::Imm { dst, imm }) => {
                let value = signed16("compact integer immediate", i64::from(imm))?;
                Ok((split_bx(dst, value), 0))
            }
            (Self::AluImm8, Operands::AluImm { dst, lhs, imm }) => {
                let byte = signed8("compact arithmetic immediate", imm)?;
                Ok(([dst, lhs, byte], 0))
            }
            (Self::Index16, Operands::Index { reg, index }) => {
                let index = u16::try_from(index)
                    .map_err(|_| limit_error("compact switch table index", 0, u16::MAX as usize))?;
                Ok((split_bx(reg, index), 0))
            }
            (Self::Index24, Operands::Index { reg, index }) => {
                let index = unsigned("compact constant index", index, MAX_INDEX24)?;
                Ok(([reg, 0, 0], index))
            }
            (Self::Jump16, Operands::Jump { offset }) => {
                Ok((split_bx(0, signed16("compact branch offset", offset)?), 0))
            }
            (Self::Branch16, Operands::Branch { condition, offset }) => Ok((
                split_bx(condition, signed16("compact branch offset", offset)?),
                0,
            )),
            (Self::Jump32, Operands::Jump { offset }) => Ok(([0, 0, 0], branch_word(offset)?)),
            (Self::Branch32, Operands::Branch { condition, offset }) => {
                Ok(([condition, 0, 0], branch_word(offset)?))
            }
            (
                Self::Call,
                Operands::CallDirect {
                    ref_base,
                    scalar_base,
                    result,
                    target,
                },
            ) if opcode == Opcode::CallDirect => {
                let (flags, ret) = result_fields(result);
                let target = unsigned("compact direct call target", target, MAX_INDEX24)?;
                Ok(([ref_base, scalar_base, ret], flags << 24 | target))
            }
            (
                Self::Call,
                Operands::MakeFuture {
                    ref_base,
                    scalar_base,
                    dst,
                    target,
                },
            ) if opcode == Opcode::MakeFuture => {
                let target = unsigned("compact future resume target", target, MAX_INDEX24)?;
                Ok((
                    [ref_base, scalar_base, dst],
                    u32::from(REF_RESULT_FLAG) << 24 | target,
                ))
            }
            (
                Self::CompareBranch,
                Operands::CompareBranch {
                    lhs,
                    rhs,
                    invert,
                    offset,
                },
            ) => Ok(([lhs, rhs, u32::from(invert)], branch_word(offset)?)),
            (
                Self::CompareBranchImm,
                Operands::CompareBranchImm {
                    lhs,
                    imm,
                    invert,
                    offset,
                },
            ) => {
                let byte = signed8("compact compare immediate", imm)?;
                Ok(([lhs, byte, u32::from(invert)], branch_word(offset)?))
            }
            (
                Self::Loop,
                Operands::ForLoop {
                    index,
                    limit,
                    step,
                    offset,
                },
            ) => {
                let byte = signed8("compact loop step", step)?;
                Ok(([index, limit, byte], branch_word(offset)?))
            }
            (Self::Await, Operands::Await { future, result }) => {
                let (flags, dest) = result_fields(result);
                Ok(([future, dest, flags], 0))
            }
            (
                Self::Field,
                Operands::Field {
                    receiver,
                    value,
                    field,
                },
            ) => {
                let field = unsigned("compact host field table index", field, u32::from(u16::MAX))?;
                Ok(([receiver, value, 0], field))
            }
            _ => Err(EncodeError::OperandMismatch { opcode }),
        }
    }

    pub(super) fn decode(
        self,
        opcode: Opcode,
        primary: CompactOp,
        prefix: Option<CompactOp>,
        extension: u32,
    ) -> Result<Operands, DecodeError> {
        let [_, lo_a, lo_b, lo_c] = primary.to_le_bytes();
        let hi = prefix.map(CompactOp::to_le_bytes).unwrap_or_default();
        let mut values = [0; 3];
        for (i, (lane, lo)) in self.lanes().into_iter().zip([lo_a, lo_b, lo_c]).enumerate() {
            let name = ['A', 'B', 'C'][i];
            let high = hi[i + 1];
            if high != 0 && !matches!(lane, Lane::Register) {
                return Err(DecodeError::DirtyLane {
                    lane: name,
                    wide: true,
                });
            }
            if lo != 0 && matches!(lane, Lane::Zero) {
                return Err(DecodeError::DirtyLane {
                    lane: name,
                    wide: false,
                });
            }
            values[i] = u32::from(u16::from_le_bytes([lo, high]));
        }
        if prefix.is_some() && hi[1..] == [0, 0, 0] {
            return Err(DecodeError::RedundantWide);
        }
        let [a, b, c] = values;
        let extended_offset = || i64::from(i32::from_le_bytes(extension.to_le_bytes()));
        let signed_bx = || i16::from_le_bytes([lo_b, lo_c]);
        let signed_b = || i32::from(i8::from_le_bytes([lo_b]));
        let signed_c = || i32::from(i8::from_le_bytes([lo_c]));
        let operands = match self {
            Self::Prefix => return Err(DecodeError::ChainedWide),
            Self::NoOperands => Operands::None,
            Self::A => Operands::A { a },
            Self::Ab => Operands::Ab { a, b },
            Self::Abc => Operands::Abc { a, b, c },
            Self::Imm16 => Operands::Imm {
                dst: a,
                imm: i32::from(signed_bx()),
            },
            Self::AluImm8 => Operands::AluImm {
                dst: a,
                lhs: b,
                imm: signed_c(),
            },
            Self::Index16 => Operands::Index {
                reg: a,
                index: u32::from(u16::from_le_bytes([lo_b, lo_c])),
            },
            Self::Index24 => {
                if extension > MAX_INDEX24 {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                Operands::Index {
                    reg: a,
                    index: extension,
                }
            }
            Self::Jump16 => Operands::Jump {
                offset: i64::from(signed_bx()),
            },
            Self::Jump32 => Operands::Jump {
                offset: extended_offset(),
            },
            Self::Branch16 => Operands::Branch {
                condition: a,
                offset: i64::from(signed_bx()),
            },
            Self::Branch32 => Operands::Branch {
                condition: a,
                offset: extended_offset(),
            },
            Self::Call => {
                let flags = extension.to_le_bytes()[3];
                let target = extension & MAX_INDEX24;
                if opcode == Opcode::MakeFuture {
                    if flags != REF_RESULT_FLAG {
                        return Err(DecodeError::InvalidFlags { opcode, flags });
                    }
                    Operands::MakeFuture {
                        ref_base: a,
                        scalar_base: b,
                        dst: c,
                        target,
                    }
                } else {
                    Operands::CallDirect {
                        ref_base: a,
                        scalar_base: b,
                        result: decode_result(opcode, flags, c, 'C')?,
                        target,
                    }
                }
            }
            Self::CompareBranch => Operands::CompareBranch {
                lhs: a,
                rhs: b,
                invert: compare_flags(opcode, lo_c)?,
                offset: extended_offset(),
            },
            Self::CompareBranchImm => Operands::CompareBranchImm {
                lhs: a,
                imm: signed_b(),
                invert: compare_flags(opcode, lo_c)?,
                offset: extended_offset(),
            },
            Self::Loop => Operands::ForLoop {
                index: a,
                limit: b,
                step: signed_c(),
                offset: extended_offset(),
            },
            Self::Await => Operands::Await {
                future: a,
                result: decode_result(opcode, lo_c, b, 'B')?,
            },
            Self::Field => {
                if extension > u32::from(u16::MAX) {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                Operands::Field {
                    receiver: a,
                    value: b,
                    field: extension,
                }
            }
        };
        Ok(operands)
    }
}

fn limit_error(resource: &'static str, min: i64, limit: usize) -> EncodeError {
    EncodeError::CompileLimitExceeded {
        resource,
        min,
        limit,
    }
}

fn unsigned(resource: &'static str, value: u32, max: u32) -> Result<u32, EncodeError> {
    if value > max {
        return Err(limit_error(resource, 0, max as usize));
    }
    Ok(value)
}

fn signed8(resource: &'static str, value: i32) -> Result<u32, EncodeError> {
    i8::try_from(value)
        .map(|value| u32::from(value.to_le_bytes()[0]))
        .map_err(|_| limit_error(resource, i64::from(i8::MIN), i8::MAX as usize))
}

fn signed16(resource: &'static str, value: i64) -> Result<u16, EncodeError> {
    i16::try_from(value)
        .map(|value| u16::from_le_bytes(value.to_le_bytes()))
        .map_err(|_| limit_error(resource, i64::from(i16::MIN), i16::MAX as usize))
}

fn branch_word(offset: i64) -> Result<u32, EncodeError> {
    i32::try_from(offset)
        .map(|value| u32::from_le_bytes(value.to_le_bytes()))
        .map_err(|_| {
            limit_error(
                "compact branch offset",
                i64::from(i32::MIN),
                i32::MAX as usize,
            )
        })
}

fn split_bx(a: u32, value: u16) -> [u32; 3] {
    let [b, c] = value.to_le_bytes();
    [a, u32::from(b), u32::from(c)]
}

fn result_fields(result: ResultSlot) -> (u32, u32) {
    match result {
        ResultSlot::Unit => (0, 0),
        ResultSlot::Scalar(reg) => (1, reg),
        ResultSlot::Ref(reg) => (u32::from(REF_RESULT_FLAG), reg),
    }
}

fn decode_result(
    opcode: Opcode,
    flags: u8,
    reg: u32,
    lane: char,
) -> Result<ResultSlot, DecodeError> {
    match flags {
        0 if reg != 0 => Err(DecodeError::DirtyLane {
            lane,
            wide: reg > u32::from(u8::MAX),
        }),
        0 => Ok(ResultSlot::Unit),
        1 => Ok(ResultSlot::Scalar(reg)),
        REF_RESULT_FLAG => Ok(ResultSlot::Ref(reg)),
        _ => Err(DecodeError::InvalidFlags { opcode, flags }),
    }
}

fn compare_flags(opcode: Opcode, flags: u8) -> Result<bool, DecodeError> {
    match flags {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(DecodeError::InvalidFlags { opcode, flags }),
    }
}
