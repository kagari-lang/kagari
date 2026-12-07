use std::fmt;

use super::{DecodedInstruction, Operands, ResultSlot};

impl fmt::Display for DecodedInstruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}: {}", self.start_pc, self.opcode)?;
        match self.operands {
            Operands::None => Ok(()),
            Operands::A { a } => write!(f, " a={a}"),
            Operands::Ab { a, b } => write!(f, " a={a}, b={b}"),
            Operands::Abc { a, b, c } => write!(f, " a={a}, b={b}, c={c}"),
            Operands::Imm { dst, imm } => write!(f, " dst={dst}, imm={imm}"),
            Operands::AluImm { dst, lhs, imm } => write!(f, " dst={dst}, lhs={lhs}, imm={imm}"),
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
            Operands::MakeFuture {
                ref_base,
                scalar_base,
                dst,
                target,
            } => write!(
                f,
                " refs={ref_base}, scalars={scalar_base}, dst=ref[{dst}], target={target}"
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
