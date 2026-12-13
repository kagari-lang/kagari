//! Lower checked propagation facts through ordinary selected calls and enum layouts.
use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Lowered,
    },
    state::FunctionLowerer,
};
use kagari_hir::hir::ids::ExprId;
use kagari_mir::instruction::{MirValue, Terminator, ValueBuffer};
use kagari_sema::typeck::table::{
    CallTarget, ResolvedCall,
    propagation::{Propagation, ResolvedPropagation},
};
use kagari_types::ty::Ty;

impl FunctionLowerer<'_, '_> {
    pub(super) fn lower_propagation(
        &mut self,
        operand: ExprId,
        fact: ResolvedPropagation,
    ) -> Lowered {
        let Normal(value) = self.lower_expr(operand)? else {
            return Ok(Diverged);
        };
        let receiver = self
            .expression_type(operand)
            .ok_or(MirLoweringError::MissingExprType(operand))?;
        let (tested, value) = if let Propagation::Protocol(calls) = &fact.route {
            let branch_type = call_result(&calls[0])?;
            let Normal(branch) = self.propagation_method(&calls[0], receiver, value)? else {
                return Ok(Diverged);
            };
            (branch_type, branch)
        } else {
            (receiver, value)
        };
        let success_variant = self
            .planner
            .catalog
            .variant(&fact.success_variant)
            .ok_or(MirLoweringError::MissingBinding(
                "checked propagation success",
            ))?
            .slot;
        let failure_variant = self
            .planner
            .catalog
            .variant(&fact.failure_variant)
            .ok_or(MirLoweringError::MissingBinding(
                "checked propagation failure",
            ))?
            .slot;
        let condition = self.test_enum_variant(&tested, value, success_variant)?;
        let success = self.new_block();
        let failure = self.new_block();
        self.set_terminator(Terminator::Branch {
            cond: condition,
            then_block: success,
            else_block: failure,
        });
        self.switch_to_block(failure);
        if let Normal(returned) = self.propagation_failure(fact, &tested, value, failure_variant)? {
            self.set_terminator(Terminator::Return(Some(returned)));
        }
        self.switch_to_block(success);
        self.read_enum_field(&tested, value, success_variant, 0)
    }

    fn propagation_failure(
        &mut self,
        fact: ResolvedPropagation,
        tested: &Ty,
        value: MirValue,
        variant: usize,
    ) -> Lowered {
        let fields = match fact.route {
            Propagation::ReturnInput => return Ok(Normal(value)),
            Propagation::MakeNone => ValueBuffer::new(),
            Propagation::MakeErr { conversion } => {
                let Normal(mut error) = self.read_enum_field(tested, value, variant, 0)? else {
                    return Ok(Diverged);
                };
                if let Some(call) = conversion {
                    let Normal(converted) =
                        self.propagation_method(&call, call_result(&call)?, error)?
                    else {
                        return Ok(Diverged);
                    };
                    error = converted;
                }
                [error].into_iter().collect()
            }
            Propagation::Protocol(calls) => {
                let Normal(residual) = self.read_enum_field(tested, value, variant, 0)? else {
                    return Ok(Diverged);
                };
                return self.propagation_method(&calls[1], fact.return_type, residual);
            }
        };
        Ok(Normal(self.construct_protocol_enum(
            &fact.return_type,
            variant,
            fields,
        )?))
    }

    fn propagation_method(
        &mut self,
        call: &ResolvedCall,
        receiver: Ty,
        value: MirValue,
    ) -> Lowered {
        let CallTarget::TraitMethod { method, interface } = &call.target else {
            return Err(MirLoweringError::MissingBinding(
                "checked propagation method",
            ));
        };
        self.lower_applied_operator(interface.clone(), receiver, method, &[value])
    }
}

fn call_result(call: &ResolvedCall) -> Result<Ty, MirLoweringError> {
    Ok(call
        .signature
        .as_ref()
        .ok_or(MirLoweringError::MissingBinding(
            "checked propagation signature",
        ))?
        .return_type
        .clone())
}
