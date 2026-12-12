use crate::source::elaborate::model::{
    CheckedCapture, CheckedExprKind, Conversion, OperationId, OperatorSyntax,
};
use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Lowered,
    },
    instances::CallableInstance,
    state::{FunctionLowerer, LoopExit},
    support::lower_scalar,
};
use kagari_exec::{
    builtin_bridges::RuntimePrimitive, exec_types::ClosureKind, operations::UnaryOp,
};
use kagari_hir::hir::{
    expr::{Condition, ops::BinaryOp as HirBinaryOp},
    ids::{BlockId, ExprId},
};
use kagari_mir::{
    ids::BlockId as MirBlockId,
    instruction::{Constant, Instruction, MirValue, Terminator, ValueBuffer},
};
use kagari_sema::compile_input::body::BodyKey;
use kagari_types::{language::Protocol, scalar::BuiltinType, ty::Ty};

mod aggregates;
mod calls;
mod patterns;
mod propagation;

mod equality;
mod interfaces;
mod local_functions;
mod operators;
mod standard;

impl FunctionLowerer<'_, '_> {
    fn lower_closure(
        &mut self,
        expr_id: ExprId,
        key: BodyKey,
        checked: Vec<CheckedCapture>,
        is_async: bool,
        is_block: bool,
    ) -> Result<MirValue, MirLoweringError> {
        let parent = self.source_body().key;
        let expected = BodyKey {
            closure: Some(expr_id),
            ..parent
        };
        if key != expected {
            return Err(MirLoweringError::MissingBinding(
                "nested body belongs to another expansion",
            ));
        }
        let mut captures = ValueBuffer::new();
        for capture in checked {
            let local = self.lookup_binding(capture.id)?;
            captures.push(self.load_local(local)?);
        }
        let span = self.expression_span(expr_id);
        let kind = if is_block {
            ClosureKind::AsyncBlock
        } else if is_async {
            ClosureKind::AsyncFactory
        } else {
            ClosureKind::Sync
        };
        let function = self
            .planner
            .enqueue_closure(&self.instance, expr_id, kind, span)?;
        if is_block {
            let ty = self
                .expression_type(expr_id)
                .ok_or(MirLoweringError::MissingExprType(expr_id))?;
            let future = self.semantic_type(&ty)?;
            return Ok(self.make_future(function, captures, future));
        }
        let dst = self.alloc_temp(self.expr_semantic_type(expr_id)?);
        self.emit(Instruction::MakeClosure {
            dst,
            function,
            captures,
        });
        Ok(dst)
    }

    fn lower_values(&mut self, expressions: &[ExprId]) -> Lowered<ValueBuffer> {
        let mut values = ValueBuffer::new();
        for expression in expressions {
            let Normal(value) = self.lower_expr(*expression)? else {
                return Ok(Diverged);
            };
            values.push(value);
        }
        Ok(Normal(values))
    }

    pub(super) fn lower_expr(&mut self, expr_id: ExprId) -> Lowered {
        let operation = *self
            .source_body()
            .results
            .get(&expr_id)
            .ok_or(MirLoweringError::UnresolvedExpr(expr_id))?;
        self.lower_operation(operation)
    }

    fn lower_operation(&mut self, operation: OperationId) -> Lowered {
        self.planner.check()?;
        let operation = self.source_body().operation(operation).clone();
        let converted = matches!(operation.kind, CheckedExprKind::Convert { .. });
        let value = self.with_debug_span(operation.span, |this| {
            this.lower_operation_value(operation.source, &operation.ty, operation.kind)
        })?;
        if let Normal(value) = value {
            if !converted {
                self.planner.record_layout_root(
                    &operation.ty,
                    &self.instance.substitution,
                    operation.span,
                )?;
            }
            if self.register_type(value)? != &self.semantic_type(&operation.ty)? {
                return Err(MirLoweringError::MissingBinding(
                    "checked expression result type",
                ));
            }
        }
        Ok(value)
    }

    fn lower_operation_value(
        &mut self,
        expr_id: ExprId,
        ty: &Ty,
        kind: CheckedExprKind,
    ) -> Lowered {
        match kind {
            CheckedExprKind::Constant(value) => Ok(Normal(
                self.lower_typed_constant(lower_scalar(value), self.semantic_type(ty)?),
            )),
            CheckedExprKind::Read(binding) => self.lower_binding(binding).map(Normal),
            CheckedExprKind::FunctionValue {
                declaration,
                arguments,
            } => self
                .lower_local_function_value(expr_id, declaration, &arguments)
                .map(Normal),
            CheckedExprKind::AssociatedConstant(fact) => {
                let value = self.planner.associated_constant(
                    &fact,
                    &self.instance.substitution,
                    &self.implementation_bounds,
                    self.expression_span(expr_id),
                )?;
                Ok(Normal(self.lower_typed_constant(
                    lower_scalar(value),
                    self.semantic_type(ty)?,
                )))
            }
            CheckedExprKind::Call(call) | CheckedExprKind::Format { call, .. } => {
                self.lower_call(expr_id, call)
            }
            CheckedExprKind::Diverging(prefix) => match self.lower_values(&prefix)? {
                Diverged => Ok(Diverged),
                Normal(_) => Err(MirLoweringError::MissingBinding(
                    "diverging prefix completed",
                )),
            },
            CheckedExprKind::Convert { value, conversion } => {
                let Normal(value) = self.lower_operation(value)? else {
                    return Ok(Diverged);
                };
                match conversion {
                    Conversion::Callable {
                        receiver,
                        interface,
                    } => {
                        let function = self.planner.enqueue_callable(
                            &self.instance,
                            CallableInstance {
                                receiver,
                                interface,
                                span: self.expression_span(expr_id),
                            },
                        )?;
                        let dst = self.alloc_temp(self.semantic_type(ty)?);
                        self.emit(Instruction::MakeClosure {
                            dst,
                            function,
                            captures: smallvec::smallvec![value],
                        });
                        Ok(Normal(dst))
                    }
                    Conversion::Interface(coercion) => self
                        .lower_interface_coercion(expr_id, value, coercion)
                        .map(Normal),
                }
            }
            CheckedExprKind::NumericCast { value, conversion } => {
                let Normal(src) = self.lower_expr(value)? else {
                    return Ok(Diverged);
                };
                let (_, result) = conversion
                    .contract()
                    .ok_or(MirLoweringError::MissingBinding("numeric cast"))?;
                let dst = self.alloc_temp(result);
                self.emit(Instruction::Convert {
                    dst,
                    src,
                    conversion,
                });
                Ok(Normal(dst))
            }
            CheckedExprKind::Operator { call, syntax } => {
                let Normal(values) = self.lower_values(&call.operands)? else {
                    return Ok(Diverged);
                };
                if let OperatorSyntax::Binary(
                    op @ (HirBinaryOp::Lt | HirBinaryOp::Le | HirBinaryOp::Gt | HirBinaryOp::Ge),
                ) = syntax
                {
                    self.lower_ordering_operator(&call, op, &values).map(Normal)
                } else {
                    self.lower_selected_operator(&call, &values)
                }
            }
            CheckedExprKind::Logical { lhs, op, rhs } => self.lower_short_circuit(lhs, op, rhs),
            CheckedExprKind::Unary { operand, op } => {
                let Normal(operand) = self.lower_expr(operand)? else {
                    return Ok(Diverged);
                };
                let dst = self.alloc_temp(self.semantic_type(ty)?);
                self.emit(Instruction::Unary {
                    dst,
                    op: Self::lower_unary_op(op),
                    operand,
                });
                Ok(Normal(dst))
            }
            CheckedExprKind::PrimitiveBinary { lhs, op, rhs } => {
                let Normal(values) = self.lower_values(&[lhs, rhs])? else {
                    return Ok(Diverged);
                };
                let dst = self.alloc_temp(self.semantic_type(ty)?);
                self.emit(Instruction::Binary {
                    dst,
                    op: Self::lower_binary_op(op),
                    lhs: values[0],
                    rhs: values[1],
                });
                Ok(Normal(dst))
            }
            CheckedExprKind::Equality {
                lhs,
                rhs,
                negate,
                receiver,
            } => {
                let Normal(values) = self.lower_values(&[lhs, rhs])? else {
                    return Ok(Diverged);
                };
                let ty = self
                    .planner
                    .arguments(
                        &[receiver],
                        &self.instance.substitution,
                        self.expression_span(expr_id),
                    )?
                    .remove(0);
                let equal = self.lower_protocol(Protocol::PartialEq, &ty, &values, 0)?;
                if !negate {
                    return Ok(Normal(equal));
                }
                let dst = self.alloc_builtin(BuiltinType::Bool);
                self.emit(Instruction::Unary {
                    dst,
                    op: UnaryOp::Not,
                    operand: equal,
                });
                Ok(Normal(dst))
            }
            CheckedExprKind::Identity(value) => self.lower_expr(value),
            CheckedExprKind::Field { receiver, field } => {
                self.lower_field(expr_id, receiver, field)
            }
            CheckedExprKind::Index {
                receiver,
                index,
                operation,
            } => self.lower_index(expr_id, receiver, index, operation),
            CheckedExprKind::HostRead(field) => self.lower_host_field_read(expr_id, field),
            CheckedExprKind::Struct {
                declaration,
                fields,
                base,
                base_fields,
            } => self.lower_struct_init(expr_id, declaration, fields, base, base_fields),
            CheckedExprKind::Enum {
                field_slots,
                declaration,
                variant,
                fields,
            } => {
                let signature = self
                    .planner
                    .catalog
                    .variant(&variant)
                    .ok_or(MirLoweringError::MissingBinding("checked enum variant"))?;
                if signature.owner != declaration || signature.payload.len() != fields.len() {
                    return Err(MirLoweringError::MissingBinding("checked enum constructor"));
                }
                let variant = signature.slot;
                let Normal(fields) = self.lower_values(&fields)? else {
                    return Ok(Diverged);
                };
                let fields = if let Some(slots) = field_slots {
                    let mut ordered = vec![None; fields.len()];
                    for (slot, value) in slots.into_iter().zip(fields) {
                        *ordered
                            .get_mut(slot)
                            .ok_or(MirLoweringError::MissingBinding(
                                "named variant field slot",
                            ))? = Some(value);
                    }
                    ordered.into_iter().collect::<Option<ValueBuffer>>().ok_or(
                        MirLoweringError::MissingBinding("named variant field permutation"),
                    )?
                } else {
                    fields
                };
                let dst = self.alloc_temp(self.semantic_type(ty)?);
                self.emit(Instruction::MakeEnum {
                    dst,
                    enumeration: self.expr_nominal_instance(expr_id)?,
                    variant,
                    fields,
                });
                Ok(Normal(dst))
            }
            CheckedExprKind::Tuple(elements) if elements.is_empty() => {
                Ok(Normal(self.lower_unit()))
            }
            CheckedExprKind::Tuple(elements) => self.lower_tuple(expr_id, elements),
            CheckedExprKind::Array(elements) => self.lower_array(expr_id, elements),
            CheckedExprKind::ArrayRepeat { value, count } => {
                let Normal(values) = self.lower_values(&[value, count])? else {
                    return Ok(Diverged);
                };
                let dst = self.alloc_temp(self.semantic_type(ty)?);
                self.emit(Instruction::RepeatArray {
                    element: self.array_element_type(expr_id)?,
                    dst,
                    value: values[0],
                    count: values[1],
                });
                Ok(Normal(dst))
            }
            CheckedExprKind::Range {
                start,
                end,
                inclusive,
            } => self.lower_range(expr_id, start, end, inclusive),
            CheckedExprKind::InterpolatedString(parts) => {
                let Normal(elements) = self.lower_values(&parts)? else {
                    return Ok(Diverged);
                };
                let element = Ty::builtin(BuiltinType::String);
                let array = self.alloc_temp(Ty::array(Box::new(element.clone())));
                self.emit(Instruction::MakeArray {
                    element,
                    dst: array,
                    elements,
                });
                let separator =
                    self.lower_constant(Constant::Str(String::new()), BuiltinType::String);
                Ok(Normal(self.emit_intrinsic(
                    RuntimePrimitive::StringPartsJoin,
                    &[array, separator],
                )))
            }
            CheckedExprKind::Await { future } => self.lower_await(expr_id, future),
            CheckedExprKind::Propagate { value, protocol } => {
                self.lower_propagation(value, *protocol)
            }
            CheckedExprKind::Block(block) => Ok(match self.lower_block(block)? {
                Normal(tail) => Normal(tail.unwrap_or_else(|| self.lower_unit())),
                Diverged => Diverged,
            }),
            CheckedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => self.lower_if(condition, then_branch, else_branch),
            CheckedExprKind::Match { scrutinee, arms } => self.lower_match(scrutinee, arms),
            CheckedExprKind::Loop(body) => self.lower_loop_expr(body),
            CheckedExprKind::Closure {
                key,
                is_async,
                captures,
                ..
            } => self
                .lower_closure(expr_id, key, captures, is_async, false)
                .map(Normal),
            CheckedExprKind::AsyncBlock { key, captures } => self
                .lower_closure(expr_id, key, captures, true, true)
                .map(Normal),
        }
    }

    /// Continue in the success block with its bindings. A failed pattern can
    /// still reach the alternate even if the success path has no inhabitants.
    pub(super) fn enter_condition(
        &mut self,
        condition: Condition,
        cond: MirValue,
        then_block: MirBlockId,
        else_block: MirBlockId,
    ) -> Lowered<()> {
        match condition {
            Condition::Expr(_) => {
                self.set_terminator(Terminator::Branch {
                    cond,
                    then_block,
                    else_block,
                });
                self.switch_to_block(then_block);
            }
            Condition::Binding {
                pattern,
                initializer,
            } => {
                let ty = self
                    .expression_type(initializer)
                    .ok_or(MirLoweringError::MissingExprType(initializer))?;
                let mut bindings = Vec::new();
                let Normal(()) = self.lower_pattern_decision(
                    pattern,
                    cond,
                    &ty,
                    Some(else_block),
                    &mut bindings,
                )?
                else {
                    self.switch_to_block(then_block);
                    return Ok(self.diverge());
                };
                self.set_terminator(Terminator::Jump(then_block));
                self.switch_to_block(then_block);
                self.publish_pattern_bindings(bindings)?;
            }
        }
        Ok(Normal(()))
    }

    fn lower_if(
        &mut self,
        condition: Condition,
        then_branch: BlockId,
        else_branch: Option<ExprId>,
    ) -> Lowered {
        let Normal(cond) = self.lower_expr(condition.value())? else {
            return Ok(Diverged);
        };
        let outer_scope = self.current_scope;
        let then_block = self.new_block();
        let else_block = self.new_block();
        let join_block = self.new_block();
        if let Normal(()) = self.enter_condition(condition, cond, then_block, else_block)?
            && let Normal(tail) = self.lower_block(then_branch)?
        {
            let value = if else_branch.is_some() {
                tail.unwrap_or_else(|| self.lower_unit())
            } else {
                self.lower_unit()
            };
            self.jump_with_value(join_block, value)?;
        }
        self.current_scope = outer_scope;
        self.switch_to_block(else_block);
        let alternate = match else_branch {
            Some(expr) => self.lower_expr(expr)?,
            None => Normal(self.lower_unit()),
        };
        if let Normal(value) = alternate {
            self.jump_with_value(join_block, value)?;
        }
        Ok(self.finish_value_join(join_block))
    }

    fn lower_short_circuit(&mut self, lhs: ExprId, op: HirBinaryOp, rhs: ExprId) -> Lowered {
        let Normal(lhs) = self.lower_expr(lhs)? else {
            return Ok(Diverged);
        };
        let rhs_block = self.new_block();
        let short_block = self.new_block();
        let join_block = self.new_block();

        match op {
            HirBinaryOp::AndAnd => {
                self.set_terminator(Terminator::Branch {
                    cond: lhs,
                    then_block: rhs_block,
                    else_block: short_block,
                });

                self.switch_to_block(short_block);
                let short_value = self.lower_constant(Constant::Bool(false), BuiltinType::Bool);
                self.jump_with_value(join_block, short_value)?;
            }
            HirBinaryOp::OrOr => {
                self.set_terminator(Terminator::Branch {
                    cond: lhs,
                    then_block: short_block,
                    else_block: rhs_block,
                });

                self.switch_to_block(short_block);
                let short_value = self.lower_constant(Constant::Bool(true), BuiltinType::Bool);
                self.jump_with_value(join_block, short_value)?;
            }
            _ => unreachable!("short-circuit lowering called for non-short-circuit op"),
        }

        self.switch_to_block(rhs_block);
        if let Normal(rhs) = self.lower_expr(rhs)? {
            self.jump_with_value(join_block, rhs)?;
        }
        Ok(self.finish_value_join(join_block))
    }

    fn lower_loop_expr(&mut self, body: BlockId) -> Lowered {
        let body_block = self.new_block();
        let exit_block = self.new_block();
        self.set_terminator(Terminator::Jump(body_block));
        self.switch_to_block(body_block);
        self.lower_loop_body(body, body_block, exit_block, LoopExit::Value)?;
        Ok(self.finish_value_join(exit_block))
    }
}
