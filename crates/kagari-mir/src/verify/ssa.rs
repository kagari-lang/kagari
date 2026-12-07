use crate::{
    function::MirFunction,
    instruction::{MirValue, Terminator},
    verify::{Context, MirVerificationError, MirVerificationErrorKind as Error, analysis::Budget},
};
use kagari_exec::contracts::ContractError;

/// With one static definition per temp, forward definite initialization proves
/// dominance on reachable paths (and respects instruction order within a block).
/// Even dead blocks participate in the global definition and edge-shape checks.
pub(super) struct Definitions(Vec<bool>);

impl Definitions {
    pub(super) fn new(
        function: &MirFunction,
        context: Context<'_>,
        budget: &mut Budget,
    ) -> Result<Self, MirVerificationError> {
        budget.scratch(function.temps.len(), context)?;
        budget.work(function.temps.len(), context)?;
        Ok(Self(vec![false; function.temps.len()]))
    }

    pub(super) fn record(
        &mut self,
        value: MirValue,
        context: Context<'_>,
    ) -> Result<(), MirVerificationError> {
        let defined = &mut self.0[value.temp.index()];
        if *defined {
            return Err(context.error(Error::DuplicateTempDefinition(value.temp)));
        }
        *defined = true;
        Ok(())
    }

    pub(super) fn parameters(
        &mut self,
        function: &MirFunction,
        parameters: &[MirValue],
        context: Context<'_>,
        budget: &mut Budget,
    ) -> Result<(), MirVerificationError> {
        for &parameter in parameters {
            budget.work(1, context)?;
            context.value(function, parameter)?;
            if function.temp_type(parameter.temp).is_none() {
                return Err(context.error(Error::InvalidBlockParameters));
            }
            self.record(parameter, context)?;
        }
        Ok(())
    }
}

pub(super) fn verify_edges(
    function: &MirFunction,
    terminator: &Terminator,
    arguments: &[Vec<MirValue>; 2],
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<(), MirVerificationError> {
    let successors = terminator.successors();

    for (ordinal, arguments) in arguments.iter().enumerate() {
        let parameters = if let Some(&target) = successors.get(ordinal) {
            &function
                .blocks
                .get(target.index())
                .ok_or_else(|| context.error(Error::InvalidBlock(target)))?
                .parameters[..]
        } else {
            &[]
        };
        if parameters.len() != arguments.len() {
            return Err(context.error(Error::EdgeArity {
                expected: parameters.len(),
                found: arguments.len(),
            }));
        }
        for (&argument, &parameter) in arguments.iter().zip(parameters) {
            budget.work(1, context)?;
            context.value(function, argument)?;
            context.expect(argument.ty, parameter.ty, "edge argument")?;
            let expected = function.temp_type(parameter.temp);
            if expected.is_none() || function.temp_type(argument.temp) != expected {
                return Err(
                    context.error(Error::Contract(ContractError::InvalidOperation {
                        reason: "edge argument semantic type does not match block parameter",
                    })),
                );
            }
        }
    }
    Ok(())
}
