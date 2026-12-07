use std::fmt;

use super::{AggregateMember, DecodedInstruction, Opcode, Operands, ResultSlot};

impl fmt::Display for DecodedInstruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}: {}", self.start_pc, self.opcode)?;
        match self.operands {
            Operands::None => Ok(()),
            Operands::A { a } => write!(f, " a={a}"),
            Operands::Ab { a, b } => write!(f, " a={a}, b={b}"),
            Operands::Abc { a, b, c }
                if matches!(
                    self.opcode,
                    Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef
                ) =>
            {
                write!(f, " dst=ref[{a}], src={b}, count=scalar[{c}]")
            }
            Operands::Abc { a, b, c } => write!(f, " a={a}, b={b}, c={c}"),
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
                table,
            } => write!(f, " r{dst}, r{receiver}, vtable[{table}]"),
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
                replacement,
                import,
            } => write!(
                f,
                " dst=ref[{dst}], original=ref[{original}], replacement=ref[{replacement}], import={import}"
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
