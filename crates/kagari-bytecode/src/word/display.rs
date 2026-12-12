use std::fmt;

use crate::program::SlotBank;

use super::{
    AggregateMember, DecodedInstruction, Opcode, Operands, ResultSlot, formatting::BuiltinFormat,
};
use kagari_types::scalar::BuiltinType;

impl fmt::Display for DecodedInstruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}: {}", self.start_pc, self.opcode)?;
        match self.operands {
            Operands::None => Ok(()),
            Operands::A { a } => write!(f, " a={a}"),
            Operands::Ab { a, b } => write!(f, " a={a}, b={b}"),
            Operands::Abc { a, b, c } if self.opcode == Opcode::FormatBuiltin => {
                let Some(format) = BuiltinFormat::decode(c) else {
                    return write!(f, " dst=ref[{a}], src={b}, invalid_format={c}");
                };
                let bank = if format.ty == BuiltinType::String {
                    "ref"
                } else {
                    "scalar"
                };
                write!(
                    f,
                    " dst=ref[{a}], src={bank}[{b}], {:?}({:?})",
                    format.protocol(),
                    format.ty,
                )
            }
            Operands::Abc { a, b, c }
                if matches!(
                    self.opcode,
                    Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef
                ) =>
            {
                write!(f, " dst=ref[{a}], src={b}, count=scalar[{c}]")
            }
            Operands::Abc { a, b, c } => write!(f, " a={a}, b={b}, c={c}"),
            Operands::NumericImm { dst, lhs, imm, op } => {
                write!(f, " dst={dst}, lhs={lhs}, imm={imm}, {op:?}")
            }
            Operands::Numeric { dst, lhs, rhs, op } => {
                write!(f, " dst={dst}, lhs={lhs}")?;
                if let Some(rhs) = rhs {
                    write!(f, ", rhs={rhs}")?;
                }
                write!(f, ", {op:?}")
            }
            Operands::Imm { dst, imm } => write!(f, " dst={dst}, imm={imm}"),
            Operands::AluImm { dst, lhs, imm } => write!(f, " dst={dst}, lhs={lhs}, imm={imm}"),
            Operands::Index { reg, index } if self.opcode.is_static_access() => {
                write!(f, " value={reg}, static={index}")
            }
            Operands::Index { reg, index } => write!(f, " a={reg}, index={index}"),
            Operands::Jump { offset } => write!(f, " {offset:+}"),
            Operands::Branch { condition, offset } => write!(f, " cond={condition}, {offset:+}"),
            Operands::CallDirect {
                ref_base,
                scalar_base,
                result,
                target,
            } => write!(
                f,
                " refs={ref_base}, scalars={scalar_base}, result={result}, target={target}"
            ),
            Operands::CallNative {
                ref_base,
                scalar_base,
                result,
                import,
            } => write!(
                f,
                " refs={ref_base}, scalars={scalar_base}, result={result}, import={import}"
            ),
            Operands::MakeClosure {
                ref_base,
                scalar_base,
                dst,
                target,
            }
            | Operands::MakeFuture {
                ref_base,
                scalar_base,
                dst,
                target,
            } => write!(
                f,
                " refs={ref_base}, scalars={scalar_base}, dst=ref[{dst}], target={target}"
            ),
            Operands::MakeInterface {
                dst,
                receiver,
                bank,
                table,
            } => {
                let prefix = match bank {
                    SlotBank::Ref => 'r',
                    SlotBank::Scalar => 's',
                };
                write!(f, " r{dst}, {prefix}{receiver}, vtable[{table}]")
            }
            Operands::CallInterface {
                receiver,
                ref_base,
                scalar_base,
                result,
                contract,
            } => write!(
                f,
                " r{receiver}, r{ref_base}, s{scalar_base}, {result:?}, contract[{contract}]"
            ),
            Operands::CallClosure {
                receiver,
                ref_base,
                scalar_base,
                result,
            } => write!(
                f,
                " receiver=ref[{receiver}], refs={ref_base}, scalars={scalar_base}, result={result}"
            ),
            Operands::CompareBranch {
                lhs,
                rhs,
                invert,
                offset,
            } => {
                write!(f, " lhs={lhs}, rhs={rhs}, invert={invert}, {offset:+}")
            }
            Operands::CompareBranchImm {
                lhs,
                imm,
                invert,
                offset,
            } => {
                write!(f, " lhs={lhs}, imm={imm}, invert={invert}, {offset:+}")
            }
            Operands::ForLoop {
                index,
                limit,
                step,
                offset,
            } => {
                write!(f, " index={index}, limit={limit}, step={step}, {offset:+}")
            }
            Operands::Await { future, result } => write!(f, " future={future}, result={result}"),
            Operands::Field {
                receiver,
                value,
                field,
            } => write!(f, " receiver={receiver}, value={value}, field={field}"),
            Operands::ResultOrigin {
                dst,
                original,
                payload,
                bank,
                import,
            } => write!(
                f,
                " dst=ref[{dst}], original=ref[{original}], payload={bank:?}[{payload}], import={import}"
            ),
            Operands::StrConcatN {
                dst,
                base,
                array,
                count,
            } => write!(f, " r{dst}, out r{base}, array r{array}, {count}"),
            Operands::MakeArray { dst, base, count } => {
                write!(f, " dst=ref[{dst}], base={base}, count={count}")
            }
            Operands::Construct {
                ref_base,
                scalar_base,
                dst,
                layout,
                variant,
            } => {
                write!(
                    f,
                    " refs={ref_base}, scalars={scalar_base}, dst=ref[{dst}], layout={layout}"
                )?;
                if let Some(variant) = variant {
                    write!(f, ", variant={variant}")?;
                }
                Ok(())
            }
            Operands::MakeRange {
                dst,
                start,
                end,
                kind,
            } => {
                write!(f, " dst=ref[{dst}], kind={}", kind.name())?;
                for (name, endpoint) in [("start", start), ("end", end)] {
                    if let Some(register) = endpoint {
                        write!(f, ", {name}=scalar[{register}]")?;
                    }
                }
                Ok(())
            }
            Operands::RangeBound {
                dst,
                range,
                upper,
                import,
                layout,
            } => write!(
                f,
                " dst=ref[{dst}], range=ref[{range}], upper=scalar[{upper}], import={import}, layout={layout}"
            ),
            Operands::MakeTuple {
                ref_base,
                scalar_base,
                dst,
            } => {
                write!(f, " refs={ref_base}, scalars={scalar_base}, dst=ref[{dst}]")
            }
            Operands::TupleField {
                receiver,
                dst,
                field,
            } => {
                write!(f, " receiver=ref[{receiver}], dst={dst}, field={field}")
            }
            Operands::StructFieldWrite {
                receiver,
                src,
                layout,
                field,
            } => write!(
                f,
                " receiver=ref[{receiver}], src={src}, layout={layout}, field={field}"
            ),
            Operands::AggregateRead {
                receiver,
                dst,
                layout,
                member,
            } => {
                write!(f, " receiver=ref[{receiver}], dst={dst}, layout={layout}")?;
                match member {
                    AggregateMember::Field(field) => write!(f, ", field={field}"),
                    AggregateMember::Payload { variant, field } => {
                        write!(f, ", variant={variant}, payload={field}")
                    }
                    AggregateMember::Variant(variant) => write!(f, ", variant={variant}"),
                    AggregateMember::Tag => Ok(()),
                }
            }
        }
    }
}

impl fmt::Display for ResultSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unit => f.write_str("unit"),
            Self::Scalar(slot) => write!(f, "scalar[{slot}]"),
            Self::Ref(slot) => write!(f, "ref[{slot}]"),
        }
    }
}
