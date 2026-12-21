use crate::source::{
    elaborate::model::{CheckedCall, CheckedCallTarget},
    lower::{
        MirLoweringError,
        completion::{Completion, Completion::Normal, Demand, Lowered},
        instances::{
            methods::{MethodApplication, MethodOperation},
            selection::ProtocolPlan,
        },
        state::FunctionLowerer,
        support::impossible_product,
    },
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    builtin_bridges::RuntimePrimitive,
    operations::{BinaryOp, UnaryOp},
};
use kagari_hir::hir::expr::ops::BinaryOp as HirBinaryOp;
use kagari_mir::instruction::{
    CallTarget, Constant, Instruction, MirValue, Terminator, ValueBuffer,
};
use kagari_sema::language::semantics as traits;
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

impl FunctionLowerer<'_, '_> {
    pub(super) fn lower_selected_operator(
        &mut self,
        call: &CheckedCall,
        args: &[MirValue],
        demand: &Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let CheckedCallTarget::Method {
            method,
            interface,
            receiver,
            arguments,
            ..
        } = &call.target
        else {
            return Err(MirLoweringError::MissingBinding("operator method"));
        };
        self.lower_applied_method(
            interface.clone(),
            receiver.clone(),
            method,
            arguments,
            args,
            demand,
        )
    }

    pub(in crate::source::lower) fn lower_applied_operator(
        &mut self,
        interface: NominalTy,
        receiver: Ty,
        method: &DefinitionId,
        args: &[MirValue],
    ) -> Lowered {
        self.lower_applied_method(interface, receiver, method, &[], args, &Demand::Value)?
            .value()
    }

    pub(in crate::source::lower) fn lower_applied_method(
        &mut self,
        interface: NominalTy,
        receiver: Ty,
        method: &DefinitionId,
        method_arguments: &[Ty],
        args: &[MirValue],
        demand: &Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let plan = self.planner.method_plan(
            MethodApplication {
                interface: &interface,
                receiver: &receiver,
                method,
                arguments: method_arguments,
            },
            &self.instance.substitution,
            &self.implementation_bounds,
            self.function.debug.source_span,
        )?;
        let result = self.planner.encode_type(&plan.result);
        Ok(match plan.operation {
            MethodOperation::Identity => Normal(args[0]),
            MethodOperation::Protocol { protocol, receiver } => {
                if impossible_product(&receiver) {
                    return Ok(self.diverge());
                }
                let plan = ProtocolPlan::intrinsic(protocol, &receiver);
                Normal(self.lower_planned_protocol(protocol, &receiver, args, 0, plan)?)
            }
            MethodOperation::Call(CallTarget::RuntimePrimitive(
                primitive @ (RuntimePrimitive::ValuePartialCmp | RuntimePrimitive::ValueCmp),
            )) => Normal(
                self.lower_builtin_order(args, primitive == RuntimePrimitive::ValuePartialCmp)?,
            ),
            MethodOperation::Call(callee) => {
                return Ok(
                    self.emit_operation(result, demand, |dst| Instruction::Call {
                        dst,
                        callee,
                        args: args.iter().copied().collect(),
                    }),
                );
            }
            MethodOperation::Callable { params } => {
                return Ok(self.lower_callable_method(result, &params, args, demand));
            }
            MethodOperation::Convert(conversion) => {
                self.emit_value(result, |dst| Instruction::Convert {
                    dst,
                    src: args[0],
                    conversion,
                })
            }
            MethodOperation::Numeric(operation) => {
                self.emit_value(result, |dst| Instruction::Numeric {
                    dst,
                    operation,
                    lhs: args[0],
                    rhs: args.get(1).copied(),
                })
            }
            MethodOperation::NegateSmallInteger(operation) => {
                let zero = self.lower_constant(Constant::I32(0), operation.input);
                self.emit_value(result, |dst| Instruction::Numeric {
                    dst,
                    operation,
                    lhs: zero,
                    rhs: Some(args[0]),
                })
            }
            MethodOperation::Binary(op) => self.emit_value(result, |dst| Instruction::Binary {
                dst,
                op,
                lhs: args[0],
                rhs: args[1],
            }),
            MethodOperation::Unary(op) => self.emit_value(result, |dst| Instruction::Unary {
                dst,
                op,
                operand: args[0],
            }),
            MethodOperation::Index => {
                self.emit_value(result, |dst| Instruction::ReadAggregateIndex {
                    dst,
                    base: args[0],
                    index: args[1],
                })
            }
        }
        .map(Some))
    }

    fn lower_callable_method(
        &mut self,
        result: Ty,
        params: &[Ty],
        args: &[MirValue],
        demand: &Demand<'_>,
    ) -> Completion<Option<MirValue>> {
        let mut values = ValueBuffer::new();
        let mut representations = Vec::new();
        for (position, param) in params.iter().enumerate() {
            if param.is_never() {
                return self.diverge();
            }
            let value = self.alloc_temp(self.planner.encode_type(param));
            let index = self.lower_constant(Constant::I32(position as i32), BuiltinType::I32);
            self.emit(Instruction::ReadAggregateIndex {
                dst: value,
                base: args[1],
                index,
            });
            values.push(value);
            representations.push(value.ty);
        }
        let return_type = semantic_representation(&result);
        self.emit_operation(result, demand, |dst| Instruction::Call {
            dst,
            callee: CallTarget::Closure {
                value: args[0],
                params: representations,
                return_type,
            },
            args: values,
        })
    }

    pub(super) fn lower_ordering_operator(
        &mut self,
        call: &CheckedCall,
        op: HirBinaryOp,
        args: &[MirValue],
    ) -> Result<MirValue, MirLoweringError> {
        // Primitive numeric and character comparisons use direct instructions.
        if matches!(
            args[0].ty,
            ValueType::I32
                | ValueType::I64
                | ValueType::U64
                | ValueType::F32
                | ValueType::F64
                | ValueType::Char
        ) {
            let dst = self.alloc_builtin(BuiltinType::Bool);
            let op = match op {
                HirBinaryOp::Lt => BinaryOp::Lt,
                HirBinaryOp::Le => BinaryOp::Le,
                HirBinaryOp::Gt => BinaryOp::Gt,
                _ => BinaryOp::Ge,
            };
            self.emit(Instruction::Binary {
                dst,
                op,
                lhs: args[0],
                rhs: args[1],
            });
            return Ok(dst);
        }

        let value = self
            .lower_selected_operator(call, args, &Demand::Value)?
            .value()?
            .required("comparison result")?;
        let optional = traits::ordering_type(self.planner.catalog, true);
        let ordering = traits::ordering_type(self.planner.catalog, false);
        let some = self.test_enum_variant(&optional, value, 0)?;
        let body = self.new_block();
        let absent = self.new_block();
        let join = self.new_block();
        let dst = self.alloc_builtin(BuiltinType::Bool);
        self.set_terminator(Terminator::Branch {
            cond: some,
            then_block: body,
            else_block: absent,
        });
        self.switch_to_block(body);
        let order = self
            .read_enum_field(&optional, value, 0, 0)?
            .required("ordering payload")?;
        let tag = if matches!(op, HirBinaryOp::Lt | HirBinaryOp::Ge) {
            0
        } else {
            2
        };
        let test = self.test_enum_variant(&ordering, order, tag)?;
        let result = if matches!(op, HirBinaryOp::Le | HirBinaryOp::Ge) {
            let inverted = self.alloc_builtin(BuiltinType::Bool);
            self.emit(Instruction::Unary {
                dst: inverted,
                op: UnaryOp::Not,
                operand: test,
            });
            inverted
        } else {
            test
        };
        self.jump_with_arguments(join, &[(dst, result)]);
        self.switch_to_block(absent);
        let no = self.lower_constant(Constant::Bool(false), BuiltinType::Bool);
        self.jump_with_arguments(join, &[(dst, no)]);
        self.switch_to_block(join);
        Ok(dst)
    }
}
