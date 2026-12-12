use self::Lane::{Data, Register, Zero};
use super::{
    AggregateMember, CompactOp, DecodeError, EncodeError, EncodedInstruction, MAX_INDEX24,
    MAX_INTERFACE_CONTRACT, Opcode, Operands, ResultSlot,
    numeric::NumericOp,
    read::{
        Extension, FUNCTION_FLAGS_SHIFT, INTERFACE_CONTRACT_SHIFT, Lanes, REF_RESULT_FLAG,
        RESULT_KIND_SHIFT, result_slot,
    },
};
use crate::program::SlotBank;

#[derive(Clone, Copy)]
pub(super) enum Form {
    Prefix,
    NoOperands,
    A,
    Ab,
    Abc,
    Imm16,
    AluImm8,
    AluImm32,
    NumericUnary,
    NumericBinary,
    NumericImm,
    Index16,
    Index24,
    Jump16,
    Jump32,
    Branch16,
    Branch32,
    Call,
    CallClosure,
    CallInterface,
    MakeInterface,
    CompareBranch,
    CompareBranchImm,
    Loop,
    Await,
    Field,
    Construct,
    AggregateRead,
    StructFieldWrite,
    Array,
    Concat,
    ResultOrigin,
    MakeRange,
    RangeBound,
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
            Self::Ab
            | Self::Field
            | Self::Array
            | Self::StructFieldWrite
            | Self::NumericUnary
            | Self::AluImm32 => [Register, Register, Zero],
            Self::Abc
            | Self::NumericBinary
            | Self::Call
            | Self::CallClosure
            | Self::CallInterface
            | Self::Construct
            | Self::Concat
            | Self::ResultOrigin
            | Self::MakeRange
            | Self::RangeBound => [Register, Register, Register],
            Self::Index16 | Self::Imm16 | Self::Branch16 | Self::CompareBranchImm => {
                [Register, Data, Data]
            }
            Self::AluImm8
            | Self::NumericImm
            | Self::CompareBranch
            | Self::Loop
            | Self::Await
            | Self::MakeInterface
            | Self::AggregateRead => [Register, Register, Data],
        }
    }

    pub(super) const fn has_extension(self) -> bool {
        matches!(
            self,
            Self::Index24
                | Self::Jump32
                | Self::Branch32
                | Self::Call
                | Self::CallClosure
                | Self::CallInterface
                | Self::MakeInterface
                | Self::CompareBranch
                | Self::CompareBranchImm
                | Self::Loop
                | Self::Field
                | Self::Construct
                | Self::AggregateRead
                | Self::StructFieldWrite
                | Self::Array
                | Self::Concat
                | Self::ResultOrigin
                | Self::MakeRange
                | Self::RangeBound
                | Self::NumericUnary
                | Self::NumericBinary
                | Self::NumericImm
                | Self::AluImm32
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
            (
                Self::MakeRange,
                Operands::MakeRange {
                    dst,
                    start,
                    end,
                    kind,
                },
            ) if kind.has_start() == start.is_some() && kind.has_end() == end.is_some() => Ok((
                [dst, start.unwrap_or(0), end.unwrap_or(0)],
                Extension::for_range(kind).bits(),
            )),
            (
                Self::RangeBound,
                Operands::RangeBound {
                    dst,
                    range,
                    upper,
                    import,
                    layout,
                },
            ) => {
                let import = unsigned(
                    "compact range bound import index",
                    import,
                    u32::from(u16::MAX),
                )?;
                let layout = unsigned(
                    "compact range bound layout index",
                    layout,
                    u32::from(u16::MAX),
                )?;
                Ok(([dst, range, upper], (layout << 16) | import))
            }
            (Self::NumericImm, Operands::NumericImm { dst, lhs, imm, op })
                if matches!(op, NumericOp::Binary { .. }) =>
            {
                let bits = op
                    .extension_bits()
                    .ok_or(EncodeError::OperandMismatch { opcode })?;
                Ok(([dst, lhs, u32::from(imm as u8)], bits))
            }
            (Self::NumericUnary | Self::NumericBinary, Operands::Numeric { dst, lhs, rhs, op })
                if opcode == op.opcode()
                    && rhs.is_some() == matches!(self, Self::NumericBinary) =>
            {
                let bits = op
                    .extension_bits()
                    .ok_or(EncodeError::OperandMismatch { opcode })?;
                Ok(([dst, lhs, rhs.unwrap_or(0)], bits))
            }
            (Self::Imm16, Operands::Imm { dst, imm }) => {
                let value = signed16("compact integer immediate", i64::from(imm))?;
                Ok((split_bx(dst, value), 0))
            }
            (Self::AluImm8, Operands::AluImm { dst, lhs, imm }) => {
                let byte = signed8("compact arithmetic immediate", imm)?;
                Ok(([dst, lhs, byte], 0))
            }
            (Self::AluImm32, Operands::AluImm { dst, lhs, imm }) => Ok(([dst, lhs, 0], imm as u32)),
            (Self::Index16, Operands::Index { reg, index }) => {
                let index = u16::try_from(index).map_err(|_| {
                    let resource = if opcode.is_static_access() {
                        "compact static index"
                    } else {
                        "compact switch table index"
                    };
                    limit_error(resource, 0, u16::MAX as usize)
                })?;
                Ok((split_bx(reg, index), 0))
            }
            (
                Self::ResultOrigin,
                Operands::ResultOrigin {
                    dst,
                    original,
                    payload,
                    bank,
                    import,
                },
            ) => {
                let import = unsigned(
                    "compact Result origin import index",
                    import,
                    u32::from(u16::MAX),
                )?;
                Ok((
                    [dst, original, payload],
                    import | (u32::from(bank == SlotBank::Scalar) << 16),
                ))
            }
            (
                Self::Concat,
                Operands::StrConcatN {
                    dst,
                    base,
                    array,
                    count,
                },
            ) => {
                let count = unsigned("compact string fragment count", count, u32::from(u16::MAX))?;
                Ok(([dst, base, array], count))
            }
            (Self::Array, Operands::MakeArray { dst, base, count }) => {
                let count = unsigned("compact array element count", count, u32::from(u16::MAX))?;
                Ok(([dst, base, 0], count))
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
            ) if matches!(opcode, Opcode::CallDirect | Opcode::CallHelper) => {
                let (flags, ret) = result_fields(result);
                let target = unsigned("compact direct call target", target, MAX_INDEX24)?;
                Ok((
                    [ref_base, scalar_base, ret],
                    flags << FUNCTION_FLAGS_SHIFT | target,
                ))
            }
            (
                Self::Call,
                Operands::CallNative {
                    ref_base,
                    scalar_base,
                    result,
                    import,
                },
            ) if opcode == Opcode::CallNative => {
                let (flags, ret) = result_fields(result);
                let import = unsigned("compact native import index", import, u32::from(u16::MAX))?;
                Ok((
                    [ref_base, scalar_base, ret],
                    flags << FUNCTION_FLAGS_SHIFT | import,
                ))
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
                    u32::from(REF_RESULT_FLAG) << FUNCTION_FLAGS_SHIFT | target,
                ))
            }
            (
                Self::Call,
                Operands::MakeClosure {
                    ref_base,
                    scalar_base,
                    dst,
                    target,
                },
            ) if opcode == Opcode::MakeClosure => {
                let target = unsigned("compact closure target", target, MAX_INDEX24)?;
                Ok(([ref_base, scalar_base, dst], target))
            }
            (
                Self::CallClosure,
                Operands::CallClosure {
                    receiver,
                    ref_base,
                    scalar_base,
                    result,
                },
            ) => {
                let (kind, dst) = result_fields(result);
                let dst = unsigned("compact register index", dst, u32::from(u16::MAX))?;
                Ok((
                    [receiver, ref_base, scalar_base],
                    kind << RESULT_KIND_SHIFT | dst,
                ))
            }
            (
                Self::MakeInterface,
                Operands::MakeInterface {
                    dst,
                    receiver,
                    bank,
                    table,
                },
            ) => {
                let table = unsigned("compact vtable index", table, u32::from(u16::MAX))?;
                Ok(([dst, receiver, u32::from(bank == SlotBank::Scalar)], table))
            }
            (
                Self::CallInterface,
                Operands::CallInterface {
                    receiver,
                    ref_base,
                    scalar_base,
                    result,
                    contract,
                },
            ) => {
                let contract = unsigned(
                    "compact interface call contract index",
                    contract,
                    MAX_INTERFACE_CONTRACT,
                )?;
                let (kind, dst) = result_fields(result);
                let dst = unsigned("compact register index", dst, u32::from(u16::MAX))?;
                Ok((
                    [receiver, ref_base, scalar_base],
                    contract << INTERFACE_CONTRACT_SHIFT | kind << RESULT_KIND_SHIFT | dst,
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
            ) if !matches!(
                opcode,
                Opcode::GetTupleFieldScalar | Opcode::GetTupleFieldRef
            ) =>
            {
                let field = unsigned("compact host field table index", field, u32::from(u16::MAX))?;
                Ok(([receiver, value, 0], field))
            }
            (
                Self::Field,
                Operands::TupleField {
                    receiver,
                    dst,
                    field,
                },
            ) if matches!(
                opcode,
                Opcode::GetTupleFieldScalar | Opcode::GetTupleFieldRef
            ) =>
            {
                let field = unsigned("compact tuple field index", field, u32::from(u16::MAX))?;
                Ok(([receiver, dst, 0], field))
            }
            (
                Self::Construct,
                Operands::MakeTuple {
                    ref_base,
                    scalar_base,
                    dst,
                },
            ) if opcode == Opcode::MakeTuple => Ok(([ref_base, scalar_base, dst], 0)),
            (
                Self::Construct,
                Operands::Construct {
                    ref_base,
                    scalar_base,
                    dst,
                    layout,
                    variant,
                },
            ) if matches!(
                (opcode, variant),
                (Opcode::MakeStruct, None) | (Opcode::MakeEnum | Opcode::MakeResultErr, Some(_))
            ) =>
            {
                let extension = aggregate_word(layout, variant.unwrap_or(0))?;
                Ok(([ref_base, scalar_base, dst], extension))
            }
            (
                Self::StructFieldWrite,
                Operands::StructFieldWrite {
                    receiver,
                    src,
                    layout,
                    field,
                },
            ) => Ok(([receiver, src, 0], aggregate_word(layout, field)?)),
            (
                Self::AggregateRead,
                Operands::AggregateRead {
                    receiver,
                    dst,
                    layout,
                    member,
                },
            ) => {
                let (selector, position) = match (opcode, member) {
                    (
                        Opcode::GetStructFieldScalar | Opcode::GetStructFieldRef,
                        AggregateMember::Field(field),
                    ) => (field, 0),
                    (
                        Opcode::GetEnumPayloadScalar | Opcode::GetEnumPayloadRef,
                        AggregateMember::Payload { variant, field },
                    ) => (variant, field),
                    (Opcode::EnumTag, AggregateMember::Tag) => (0, 0),
                    (Opcode::TestEnumVariant, AggregateMember::Variant(variant)) => (variant, 0),
                    _ => return Err(EncodeError::OperandMismatch { opcode }),
                };
                let position = unsigned(
                    "compact enum payload position",
                    position,
                    u32::from(u8::MAX),
                )?;
                Ok(([receiver, dst, position], aggregate_word(layout, selector)?))
            }
            _ => Err(EncodeError::OperandMismatch { opcode }),
        }
    }

    pub(super) fn decode(
        self,
        opcode: Opcode,
        lanes: Lanes,
        wide: bool,
        extension: Extension,
    ) -> Result<Operands, DecodeError> {
        let [_, lo_a, lo_b, lo_c] = lanes.low;
        for (i, (lane, lo)) in self.lanes().into_iter().zip([lo_a, lo_b, lo_c]).enumerate() {
            let name = ['A', 'B', 'C'][i];
            let high = lanes.high[i + 1];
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
        }
        if wide && lanes.high[1..] == [0, 0, 0] {
            return Err(DecodeError::RedundantWide);
        }
        let [a, b, c] = [lanes.a(), lanes.b(), lanes.c()];
        let bits = extension.bits();
        let operands = match self {
            Self::Prefix => return Err(DecodeError::ChainedWide),
            Self::NoOperands => Operands::None,
            Self::A => Operands::A { a },
            Self::Ab => Operands::Ab { a, b },
            Self::Abc => Operands::Abc { a, b, c },
            Self::MakeRange => {
                let kind = extension
                    .range_kind()
                    .ok_or(DecodeError::ReservedExtensionBits { opcode })?;
                for (present, lane, register) in
                    [(kind.has_start(), 'B', b), (kind.has_end(), 'C', c)]
                {
                    if !present && register != 0 {
                        return Err(DecodeError::DirtyLane {
                            lane,
                            wide: register > u32::from(u8::MAX),
                        });
                    }
                }
                Operands::MakeRange {
                    dst: a,
                    start: kind.has_start().then_some(b),
                    end: kind.has_end().then_some(c),
                    kind,
                }
            }
            Self::RangeBound => {
                let (import, layout) = aggregate_indices(bits);
                Operands::RangeBound {
                    dst: a,
                    range: b,
                    upper: c,
                    import,
                    layout,
                }
            }
            Self::NumericImm => Operands::NumericImm {
                dst: a,
                lhs: b,
                imm: lanes.signed_c() as i8,
                op: NumericOp::from_extension(opcode, bits)?,
            },
            Self::NumericUnary | Self::NumericBinary => Operands::Numeric {
                dst: a,
                lhs: b,
                rhs: matches!(self, Self::NumericBinary).then_some(c),
                op: NumericOp::from_extension(opcode, bits)?,
            },
            Self::Imm16 => Operands::Imm {
                dst: a,
                imm: i32::from(lanes.signed_bx()),
            },
            Self::AluImm8 => Operands::AluImm {
                dst: a,
                lhs: b,
                imm: lanes.signed_c(),
            },
            Self::AluImm32 => Operands::AluImm {
                dst: a,
                lhs: b,
                imm: bits as i32,
            },
            Self::Index16 => Operands::Index {
                reg: a,
                index: u32::from(lanes.bx()),
            },
            Self::Concat => {
                if bits >> 16 != 0 {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                Operands::StrConcatN {
                    dst: a,
                    base: b,
                    array: c,
                    count: bits,
                }
            }
            Self::ResultOrigin => {
                if bits >> 17 != 0 {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                Operands::ResultOrigin {
                    dst: a,
                    original: b,
                    payload: c,
                    bank: Extension(CompactOp(bits)).result_payload_bank(),
                    import: bits & u32::from(u16::MAX),
                }
            }
            Self::Array => {
                if bits > u32::from(u16::MAX) {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                Operands::MakeArray {
                    dst: a,
                    base: b,
                    count: bits,
                }
            }
            Self::Index24 => {
                if bits > MAX_INDEX24 {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                Operands::Index {
                    reg: a,
                    index: bits,
                }
            }
            Self::Jump16 => Operands::Jump {
                offset: i64::from(lanes.signed_bx()),
            },
            Self::Jump32 => Operands::Jump {
                offset: extension.signed_offset(),
            },
            Self::Branch16 => Operands::Branch {
                condition: a,
                offset: i64::from(lanes.signed_bx()),
            },
            Self::Branch32 => Operands::Branch {
                condition: a,
                offset: extension.signed_offset(),
            },
            Self::Call => {
                let flags = extension.function_flags();
                let target = extension.function_target();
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
                } else if opcode == Opcode::MakeClosure {
                    if flags != 0 {
                        return Err(DecodeError::ReservedExtensionBits { opcode });
                    }
                    Operands::MakeClosure {
                        ref_base: a,
                        scalar_base: b,
                        dst: c,
                        target,
                    }
                } else if opcode == Opcode::CallNative {
                    if target > u32::from(u16::MAX) {
                        return Err(DecodeError::ReservedExtensionBits { opcode });
                    }
                    Operands::CallNative {
                        ref_base: a,
                        scalar_base: b,
                        result: decode_result(opcode, flags, c, 'C')?,
                        import: target,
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
            Self::CallClosure => {
                let flags = extension.closure_flags();
                let dst = extension.result_register();
                if extension.function_flags() != 0 || (flags == 0 && dst != 0) {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                Operands::CallClosure {
                    receiver: a,
                    ref_base: b,
                    scalar_base: c,
                    result: decode_result(opcode, flags, dst, 'A')?,
                }
            }
            Self::MakeInterface => {
                if bits >> 16 != 0 {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                let bank = match lo_c {
                    0 => SlotBank::Ref,
                    1 => SlotBank::Scalar,
                    flags => return Err(DecodeError::InvalidFlags { opcode, flags }),
                };
                Operands::MakeInterface {
                    dst: a,
                    receiver: b,
                    bank,
                    table: bits,
                }
            }
            Self::CallInterface => {
                let dst = extension.result_register();
                let kind = extension.interface_flags();
                if kind == 0 && dst != 0 {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                Operands::CallInterface {
                    receiver: a,
                    ref_base: b,
                    scalar_base: c,
                    result: decode_result(opcode, kind, dst, 'A')?,
                    contract: extension.interface_contract(),
                }
            }
            Self::CompareBranch => Operands::CompareBranch {
                lhs: a,
                rhs: b,
                invert: compare_flags(opcode, lanes.flags_c())?,
                offset: extension.signed_offset(),
            },
            Self::CompareBranchImm => Operands::CompareBranchImm {
                lhs: a,
                imm: lanes.signed_b(),
                invert: compare_flags(opcode, lanes.flags_c())?,
                offset: extension.signed_offset(),
            },
            Self::Loop => Operands::ForLoop {
                index: a,
                limit: b,
                step: lanes.signed_c(),
                offset: extension.signed_offset(),
            },
            Self::Await => Operands::Await {
                future: a,
                result: decode_result(opcode, lo_c, b, 'B')?,
            },
            Self::Field => {
                if bits > u32::from(u16::MAX) {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                if matches!(
                    opcode,
                    Opcode::GetTupleFieldScalar | Opcode::GetTupleFieldRef
                ) {
                    Operands::TupleField {
                        receiver: a,
                        dst: b,
                        field: bits,
                    }
                } else {
                    Operands::Field {
                        receiver: a,
                        value: b,
                        field: bits,
                    }
                }
            }
            Self::Construct if opcode == Opcode::MakeTuple => {
                if bits != 0 {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                Operands::MakeTuple {
                    ref_base: a,
                    scalar_base: b,
                    dst: c,
                }
            }
            Self::Construct => {
                let (layout, selector) = aggregate_indices(bits);
                if opcode == Opcode::MakeStruct && selector != 0 {
                    return Err(DecodeError::ReservedExtensionBits { opcode });
                }
                Operands::Construct {
                    ref_base: a,
                    scalar_base: b,
                    dst: c,
                    layout,
                    variant: (opcode != Opcode::MakeStruct).then_some(selector),
                }
            }
            Self::StructFieldWrite => {
                let (layout, field) = aggregate_indices(bits);
                Operands::StructFieldWrite {
                    receiver: a,
                    src: b,
                    layout,
                    field,
                }
            }
            Self::AggregateRead => {
                let (layout, selector) = aggregate_indices(bits);
                if c != 0
                    && !matches!(
                        opcode,
                        Opcode::GetEnumPayloadScalar | Opcode::GetEnumPayloadRef
                    )
                {
                    return Err(DecodeError::DirtyLane {
                        lane: 'C',
                        wide: false,
                    });
                }
                let member = match opcode {
                    Opcode::GetStructFieldScalar | Opcode::GetStructFieldRef => {
                        AggregateMember::Field(selector)
                    }
                    Opcode::GetEnumPayloadScalar | Opcode::GetEnumPayloadRef => {
                        AggregateMember::Payload {
                            variant: selector,
                            field: c,
                        }
                    }
                    Opcode::TestEnumVariant => AggregateMember::Variant(selector),
                    Opcode::EnumTag if selector == 0 => AggregateMember::Tag,
                    _ => return Err(DecodeError::ReservedExtensionBits { opcode }),
                };
                Operands::AggregateRead {
                    receiver: a,
                    dst: b,
                    layout,
                    member,
                }
            }
        };
        Ok(operands)
    }
}

fn aggregate_word(layout: u32, selector: u32) -> Result<u32, EncodeError> {
    let max = u32::from(u16::MAX);
    let layout = unsigned("compact aggregate layout index", layout, max)?;
    let selector = unsigned("compact aggregate field or variant index", selector, max)?;
    Ok(selector << 16 | layout)
}

fn aggregate_indices(word: u32) -> (u32, u32) {
    (word & u32::from(u16::MAX), word >> 16)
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
    if flags == 0 && reg != 0 {
        return Err(DecodeError::DirtyLane {
            lane,
            wide: reg > u32::from(u8::MAX),
        });
    }
    result_slot(flags, reg).ok_or(DecodeError::InvalidFlags { opcode, flags })
}

fn compare_flags(opcode: Opcode, flags: u8) -> Result<bool, DecodeError> {
    match flags {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(DecodeError::InvalidFlags { opcode, flags }),
    }
}
