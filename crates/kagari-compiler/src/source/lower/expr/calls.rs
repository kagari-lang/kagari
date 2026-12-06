//! Emit admitted call operands once, then consume canonical instance plans.

use crate::source::{
    elaborate::model::{CheckedCall, CheckedCallTarget, MethodOperands},
    lower::{MirLoweringError, state::FunctionLowerer},
};
use kagari_exec::abi::representation::ValueType;
use kagari_hir::hir::ids::ExprId;
use kagari_mir::instruction::{CallTarget, Instruction, MirValue};
use kagari_types::ty::{Ty, TyKind};
use std::{ops::ControlFlow, slice};

impl FunctionLowerer<'_, '_> {
    pub(super) fn call_function_value(
        &mut self,
        callback: MirValue,
        result: &Ty,
        args: &[MirValue],
    ) -> Result<MirValue, MirLoweringError> {
        let dst = self.alloc_temp(self.value_type(result)?);
        self.emit(Instruction::Call {
            dst: Some(dst),
            callee: CallTarget::Closure {
                value: callback,
                params: args.iter().map(|v| v.ty).collect(),
                return_type: dst.ty,
            },
            args: args.iter().copied().collect(),
        });
        self.function
            .semantic
            .registers
            .insert(dst.temp.index(), self.planner.encode_type(result));
        Ok(dst)
    }

    pub(super) fn lower_call(
        &mut self,
        expr: ExprId,
        call: CheckedCall,
    ) -> Result<MirValue, MirLoweringError> {
        let span = self.expression_span(expr);
        // A callable value is evaluated before its arguments. A selected method's
        // receiver is already the first ordinary operand in the checked contract.
        let callback = if let CheckedCallTarget::Value { callee } = call.target {
            let value = self.lower_expr(callee)?;
            if self.current_block_terminated() {
                return Ok(value);
            }
            Some(value)
        } else {
            None
        };
        let mut values = match self.lower_values(&call.operands)? {
            ControlFlow::Break(value) => return Ok(value),
            ControlFlow::Continue(values) => values,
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
                        return self.call_function_value(values[0], result, &values[1..]);
                    }
                    let tuple = if values.len() == 1 {
                        self.lower_unit()
                    } else {
                        let dst = self.alloc_temp(ValueType::HeapObject);
                        self.emit(Instruction::MakeTuple {
                            dst,
                            elements: values[1..].iter().copied().collect(),
                        });
                        dst
                    };
                    values.truncate(1);
                    values.push(tuple);
                }
                return self
                    .lower_applied_method(interface, receiver, &method, &arguments, &values);
            }
        };
        let dst = self.alloc_temp(self.expr_type(expr)?);
        self.emit(Instruction::Call {
            dst: Some(dst),
            callee: target,
            args: values,
        });
        Ok(dst)
    }
}
