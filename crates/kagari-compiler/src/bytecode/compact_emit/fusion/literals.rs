use super::builtin;
use crate::bytecode::compact_emit::{EmitError, check_cancel};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::ConstantOperand;
use kagari_mir::{
    function::MirFunction,
    ids::TempId,
    instruction::{Constant, Instruction, MirValue},
};
use kagari_types::scalar::BuiltinType;

#[derive(Clone, Copy, Default)]
struct Fact {
    literal: Option<(BuiltinType, i64)>,
    source: Option<TempId>,
    required: bool,
}

/// Verified SSA gives each temporary a single definition. Block parameters
/// and operations other than exact copies stop literal propagation.
pub(super) struct Literals(Vec<Fact>);

impl Literals {
    pub(super) fn new(function: &MirFunction) -> Self {
        Self(vec![Fact::default(); function.temps.len()])
    }

    pub(super) fn record(&mut self, function: &MirFunction, instruction: &Instruction) {
        match *instruction {
            Instruction::LoadConst { dst, ref constant } => {
                self.0[dst.temp.index()].literal = integer_literal(function, dst, constant);
            }
            Instruction::Move { dst, src }
                if let Some(ty) = builtin(function, dst)
                    && ty.integer_layout().is_some()
                    && builtin(function, src) == Some(ty) =>
            {
                self.0[dst.temp.index()].source = Some(src.temp);
            }
            _ => {}
        }
    }

    // Neither block layout nor temporary IDs are definition order after LICM.
    // Visit each copy once, including chains that do not end in a literal.
    pub(super) fn resolve(&mut self, cancel: &CancellationToken) -> Result<(), EmitError> {
        let mut visited = vec![false; self.0.len()];
        let mut path = Vec::new();
        for start in 0..self.0.len() {
            check_cancel(cancel)?;
            let mut index = start;
            while !visited[index]
                && let Some(source) = self.0[index].source
            {
                check_cancel(cancel)?;
                visited[index] = true;
                path.push(index);
                index = source.index();
            }
            let literal = self.0[index].literal;
            for copy in path.drain(..) {
                check_cancel(cancel)?;
                self.0[copy].literal = literal;
            }
        }
        Ok(())
    }

    pub(super) fn get(&self, value: MirValue) -> Option<(BuiltinType, i64)> {
        self.0[value.temp.index()].literal
    }

    /// Only register consumers demand materialization. Keep the entire copy
    /// path for those consumers, without retaining its immediate-only siblings.
    pub(super) fn require(
        &mut self,
        value: MirValue,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        let mut temp = value.temp;
        loop {
            check_cancel(cancel)?;
            let fact = &mut self.0[temp.index()];
            if fact.required || fact.literal.is_none() {
                break;
            }
            fact.required = true;
            let Some(source) = fact.source else { break };
            temp = source;
        }
        Ok(())
    }

    pub(super) fn required(&self, temp: TempId) -> bool {
        self.0[temp.index()].required
    }
}

fn integer_literal(
    function: &MirFunction,
    dst: MirValue,
    constant: &Constant,
) -> Option<(BuiltinType, i64)> {
    let operand = match *constant {
        Constant::I32(value) => ConstantOperand::I32(value),
        Constant::I64(value) => ConstantOperand::I64(value),
        Constant::U64(value) => ConstantOperand::U64(value),
        _ => return None,
    };
    let ty = builtin(function, dst)?;
    Some((ty, operand.numeric_payload(ty)? as i64))
}
