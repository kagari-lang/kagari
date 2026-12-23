use crate::source::elaborate::model::{
    CheckedCapture, CheckedExprKind, Conversion, OperationId, OperatorSyntax,
};
use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Demand, Lowered,
    },
    instances::CallableInstance,
    state::FunctionLowerer,
    support::{impossible_product, lower_scalar},
};
use kagari_exec::{
    builtin_bridges::RuntimePrimitive, exec_types::ClosureKind, operations::UnaryOp,
};
use kagari_hir::hir::{
    expr::ops::{BinaryOp as HirBinaryOp, PrefixOp},
    ids::ExprId,
};
use kagari_mir::instruction::{Constant, Instruction, MirValue, Terminator, ValueBuffer};
use kagari_sema::{compile_input::body::BodyKey, typeck::scalar::ScalarValue};
use kagari_types::{language::Protocol, scalar::BuiltinType, ty::Ty};

mod aggregates;
mod calls;
mod collection;
mod control;
mod patterns;
mod propagation;

mod equality;
mod interfaces;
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
            return self.make_future(function, captures, future);
        }
        let dst = self.alloc_temp(self.expr_semantic_type(expr_id)?)?;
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

    pub(super) fn join_string_parts(
        &mut self,
        elements: ValueBuffer,
    ) -> Result<MirValue, MirLoweringError> {
        let element = Ty::builtin(BuiltinType::String);
        let array = self.alloc_temp(Ty::array(Box::new(element.clone())))?;
        self.emit(Instruction::MakeArray {
            element,
            dst: array,
            elements,
        });
        let separator = self.lower_constant(Constant::Str(String::new()), BuiltinType::String)?;
        self.emit_intrinsic(RuntimePrimitive::StringPartsJoin, &[array, separator])
    }

    pub(super) fn lower_expr(&mut self, expr_id: ExprId) -> Lowered {
        self.lower_into(expr_id, &mut Demand::Value)?.value()
    }

    pub(super) fn lower_into(
        &mut self,
        expr_id: ExprId,
        demand: &mut Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let operation = *self
            .source_body()
            .results
            .get(&expr_id)
            .ok_or(MirLoweringError::UnresolvedExpr(expr_id))?;
        self.lower_operation(operation, demand)
    }

    fn lower_operation(
        &mut self,
        operation: OperationId,
        demand: &mut Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        self.planner.check()?;
        let operation = self.source_body().operation(operation).clone();
        let converted = matches!(operation.kind, CheckedExprKind::Convert { .. });
        self.with_debug_span(operation.span, |this| {
            let Normal(output) = this.lower_operation_inner(
                operation.source,
                &operation.ty,
                operation.kind,
                demand,
            )?
            else {
                return Ok(Diverged);
            };
            if !converted {
                this.planner.record_layout_root(
                    &operation.ty,
                    &this.instance.substitution,
                    operation.span,
                )?;
            }
            let Some(value) = output else {
                return match demand {
                    Demand::Value => Err(MirLoweringError::MissingBinding(
                        "required expression result",
                    )),
                    Demand::Condition { .. } if !this.current_block_terminated() => Err(
                        MirLoweringError::MissingBinding("condition without a branch"),
                    ),
                    _ => Ok(Normal(None)),
                };
            };
            if this.register_type(value)? != &this.semantic_type(&operation.ty)? {
                return Err(MirLoweringError::MissingBinding(
                    "checked expression result type",
                ));
            }
            match demand {
                Demand::Value => Ok(Normal(Some(value))),
                Demand::Discard => Ok(Normal(None)),
                Demand::Condition { on_true, on_false } => {
                    let then_block = *on_true.get_or_insert_with(|| this.new_block());
                    let else_block = *on_false.get_or_insert_with(|| this.new_block());
                    this.set_terminator(Terminator::Branch {
                        cond: value,
                        then_block,
                        else_block,
                    });
                    Ok(Normal(None))
                }
            }
        })
    }

    fn lower_operation_inner(
        &mut self,
        expr_id: ExprId,
        ty: &Ty,
        kind: CheckedExprKind,
        demand: &mut Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let value = match kind {
            CheckedExprKind::Constant(ScalarValue::Unit) => {
                return Ok(Normal(self.implicit_unit(demand)?));
            }
            CheckedExprKind::Constant(value) => Ok(Normal(
                self.lower_typed_constant(lower_scalar(value), self.semantic_type(ty)?)?,
            )),
            CheckedExprKind::Read(binding) => self.lower_binding(binding).map(Normal),
            CheckedExprKind::FunctionValue {
                declaration,
                arguments,
            } => {
                let span = self.expression_span(expr_id);
                let arguments =
                    self.planner
                        .arguments(&arguments, &self.instance.substitution, span)?;
                let dst = self.alloc_temp(self.expr_semantic_type(expr_id)?)?;
                let instruction =
                    self.planner
                        .function_value(dst, &declaration, arguments, span)?;
                self.emit(instruction);
                Ok(Normal(dst))
            }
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
                )?))
            }
            CheckedExprKind::Call(call) | CheckedExprKind::Format { call, .. } => {
                return self.lower_call(expr_id, call, demand);
            }
            CheckedExprKind::Diverging(prefix) => {
                for operand in prefix {
                    if let Diverged = self.lower_into(operand, &mut Demand::Discard)? {
                        return Ok(Diverged);
                    }
                }
                return Err(MirLoweringError::MissingBinding(
                    "diverging prefix completed",
                ));
            }
            CheckedExprKind::Convert { value, conversion } => {
                let Normal(value) = self.lower_operation(value, &mut Demand::Value)?.value()?
                else {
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
                        let dst = self.alloc_temp(self.semantic_type(ty)?)?;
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
                let dst = self.alloc_temp(result)?;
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
                    return self.lower_selected_operator(&call, &values, demand);
                }
            }
            CheckedExprKind::Logical { lhs, op, rhs } => {
                return self.lower_short_circuit(lhs, op, rhs, demand);
            }
            CheckedExprKind::Unary {
                operand,
                op: PrefixOp::Not,
            } if !matches!(demand, Demand::Value) => {
                return match demand {
                    Demand::Condition { on_true, on_false } => self.lower_into(
                        operand,
                        &mut Demand::Condition {
                            on_true: on_false,
                            on_false: on_true,
                        },
                    ),
                    Demand::Discard => self.lower_into(operand, demand),
                    Demand::Value => unreachable!(),
                };
            }
            CheckedExprKind::Unary { operand, op } => {
                let Normal(operand) = self.lower_expr(operand)? else {
                    return Ok(Diverged);
                };
                let result = self.semantic_type(ty)?;
                self.emit_primitive_unary(op, operand, result).map(Normal)
            }
            CheckedExprKind::PrimitiveBinary { lhs, op, rhs } => {
                let Normal(values) = self.lower_values(&[lhs, rhs])? else {
                    return Ok(Diverged);
                };
                let result = self.semantic_type(ty)?;
                self.emit_primitive_binary(op, values[0], values[1], result)
                    .map(Normal)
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
                let ty = self.planner.argument(
                    &receiver,
                    &self.instance.substitution,
                    self.expression_span(expr_id),
                )?;
                if impossible_product(&ty) {
                    return Ok(self.diverge());
                }
                let equal = self.lower_protocol(Protocol::PartialEq, &ty, &values, 0)?;
                if !negate {
                    return Ok(Normal(Some(equal)));
                }
                let dst = self.alloc_builtin(BuiltinType::Bool)?;
                self.emit(Instruction::Unary {
                    dst,
                    op: UnaryOp::Not,
                    operand: equal,
                });
                Ok(Normal(dst))
            }
            CheckedExprKind::Identity(value) => return self.lower_into(value, demand),
            CheckedExprKind::Field { receiver, field } => {
                return self.lower_field(expr_id, receiver, field, demand);
            }
            CheckedExprKind::Index {
                receiver,
                index,
                operation,
            } => return self.lower_index(expr_id, receiver, index, operation, demand),
            CheckedExprKind::HostRead(field) => self.lower_host_field_read(expr_id, field),
            CheckedExprKind::Struct {
                fields,
                base,
                base_fields,
            } => self.lower_struct_init(expr_id, fields, base, base_fields),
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
                let dst = self.alloc_temp(self.semantic_type(ty)?)?;
                self.emit(Instruction::MakeEnum {
                    dst,
                    enumeration: self.expr_nominal_instance(expr_id)?,
                    variant,
                    fields,
                });
                Ok(Normal(dst))
            }
            CheckedExprKind::Tuple(elements) if elements.is_empty() => {
                return Ok(Normal(self.implicit_unit(demand)?));
            }
            CheckedExprKind::Tuple(elements) => self.lower_tuple(expr_id, elements),
            CheckedExprKind::Array(elements) => self.lower_array(expr_id, elements),
            CheckedExprKind::Collection {
                target,
                form,
                operands,
                protocol,
            } => self.lower_collection(target, form, &operands, *protocol),
            CheckedExprKind::ArrayRepeat { value, count } => {
                let Normal(values) = self.lower_values(&[value, count])? else {
                    return Ok(Diverged);
                };
                let dst = self.alloc_temp(self.semantic_type(ty)?)?;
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
                Ok(Normal(self.join_string_parts(elements)?))
            }
            CheckedExprKind::Await { future } => return self.lower_await(expr_id, future, demand),
            CheckedExprKind::Propagate { value, protocol } => {
                self.lower_propagation(value, *protocol)
            }
            CheckedExprKind::Block(block) => return self.lower_block(block, demand),
            CheckedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => return self.lower_if(condition, then_branch, else_branch, demand),
            CheckedExprKind::Match { scrutinee, arms } => {
                return self.lower_match(scrutinee, arms, demand);
            }
            CheckedExprKind::Return(expr) => {
                let value = match expr {
                    Some(expr) => self.lower_into(expr, &mut self.return_demand())?,
                    None => Normal(None),
                };
                if let Normal(value) = value {
                    self.set_terminator(Terminator::Return(value));
                }
                return Ok(Diverged);
            }

            CheckedExprKind::Break(value) => return self.lower_break(value),
            CheckedExprKind::Continue => {
                let scope = self
                    .loops
                    .last()
                    .ok_or(MirLoweringError::InvalidLoopControl)?;
                self.set_terminator(Terminator::Jump(scope.continue_block));
                return Ok(Diverged);
            }
            CheckedExprKind::While { condition, body } => {
                return self.lower_while(condition, body, demand);
            }
            CheckedExprKind::For {
                pattern,
                iterable,
                body,
                iteration,
            } => return self.lower_protocol_for(pattern, iterable, body, *iteration, demand),
            CheckedExprKind::Loop(body) => return self.lower_loop_expr(body, demand),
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
        }?;
        Ok(value.map(Some))
    }
}
