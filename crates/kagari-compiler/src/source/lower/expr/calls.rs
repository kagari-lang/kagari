//! Emit admitted call operands once, then consume canonical instance plans.

use crate::source::{
    elaborate::model::{CheckedCall, CheckedCallTarget, MethodOperands},
    lower::{
        completion::{
            Completion::{Diverged, Normal},
            Demand, Lowered,
        },
        state::FunctionLowerer,
    },
};

use kagari_hir::hir::ids::ExprId;
use kagari_mir::instruction::{CallTarget, Instruction, MirValue};
use kagari_types::ty::{Ty, TyKind};
use std::slice;

impl FunctionLowerer<'_, '_> {
    pub(super) fn call_function_value(
        &mut self,
        callback: MirValue,
        result: &Ty,
        args: &[MirValue],
        demand: &Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let return_type = self.value_type(result)?;
        let result = self.semantic_type(result)?;
        Ok(
            self.emit_operation(result, demand, |dst| Instruction::Call {
                dst,
                callee: CallTarget::Closure {
                    value: callback,
                    params: args.iter().map(|v| v.ty).collect(),
                    return_type,
                },
                args: args.iter().copied().collect(),
            }),
        )
    }

    pub(super) fn lower_call(
        &mut self,
        expr: ExprId,
        call: CheckedCall,
        demand: &Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let span = self.expression_span(expr);
        // A callable value is evaluated before its arguments. A selected method's
        // receiver is already the first ordinary operand in the checked contract.
        let callback = if let CheckedCallTarget::Value { callee } = call.target {
            let Normal(value) = self.lower_expr(callee)? else {
                return Ok(Diverged);
            };
            Some(value)
        } else {
            None
        };
        let Normal(mut values) = self.lower_values(&call.operands)? else {
            return Ok(Diverged);
        };
        let target = match call.target {
            CheckedCallTarget::Direct {
                declaration,
                arguments,
            } => self.planner.direct_call(
                declaration,
                &arguments,
                &call.signature,
                &self.instance.substitution,
                span,
            )?,
            CheckedCallTarget::Value { .. } => CallTarget::Closure {
                value: callback.expect("callable evaluated before operands"),
                params: call
                    .signature
                    .params
                    .iter()
                    .map(|ty| self.value_type(ty))
                    .collect::<Result<_, _>>()?,
                return_type: self.value_type(&call.signature.return_type)?,
            },
            CheckedCallTarget::Method {
                operands,
                method,
                interface,
                receiver,
                arguments,
            } => {
                if operands == MethodOperands::Callable {
                    let concrete = self
                        .planner
                        .arguments(
                            slice::from_ref(&receiver),
                            &self.instance.substitution,
                            span,
                        )?
                        .remove(0);
                    if let TyKind::Function { result, .. } = concrete.kind() {
                        return self.call_function_value(values[0], result, &values[1..], demand);
                    }
                    let tuple = self.pack_arguments(values[1..].iter().copied().collect())?;
                    values.truncate(1);
                    values.push(tuple);
                }
                return self.lower_applied_method(
                    interface, receiver, &method, &arguments, &values, demand,
                );
            }
        };
        let result = self.expr_semantic_type(expr)?;
        Ok(
            self.emit_operation(result, demand, |dst| Instruction::Call {
                dst,
                callee: target,
                args: values,
            }),
        )
    }
}
