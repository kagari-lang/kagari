//! Value elaboration preserves structural evaluation order and explicit conversions.

use crate::source::elaborate::{
    ElaborationError,
    build::Builder,
    model::{
        CheckedCall, CheckedCallTarget, CheckedExprKind, CheckedMatchArm, Conversion, IndexRead,
        MethodOperands, OperationId, OperatorSyntax,
    },
};
use kagari_base::span::Span;
use kagari_exec::numeric_exec::NumericConversion;
use kagari_hir::hir::{
    expr::{ExprKind, ops::BinaryOp},
    ids::ExprId,
};
use kagari_sema::{
    language::semantics::callable_signature,
    resolver::resolved::ResolvedName,
    typeck::table::{CallTarget, ResolvedCall, ResolvedStructInit},
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::iter;

impl Builder<'_, '_> {
    pub(super) fn expression(&mut self, id: ExprId) -> Result<OperationId, ElaborationError> {
        self.check()?;
        if let Some(operation) = self.body.results.get(&id) {
            return Ok(*operation);
        }
        let span = self.require(self.input.expression_span(id), None, "foreign expression")?;
        let kind = self.expression_kind(id, span)?;
        let ty = if matches!(kind, CheckedExprKind::Diverging(_)) {
            Ty::builtin(BuiltinType::Never)
        } else {
            self.value_type(id)?
        };
        let mut operation = self.append(id, span, ty.clone(), kind);
        self.body.values.insert(id, operation);
        let facts = self.require(
            self.input.expression_facts(id),
            Some(span),
            "missing expression facts",
        )?;
        if self.completes(id)? {
            if let Some((receiver, interface)) = facts.callable_conversion {
                let result = self.require(
                    callable_signature(interface),
                    Some(span),
                    "missing callable conversion signature",
                )?;
                let result = self.valid_type(result, Some(span))?;
                operation = self.append(
                    id,
                    span,
                    result,
                    CheckedExprKind::Convert {
                        value: operation,
                        conversion: Conversion::Callable {
                            receiver: receiver.clone(),
                            interface: interface.clone(),
                        },
                    },
                );
            }
            if let Some(conversion) = facts.interface_conversion {
                operation = self.append(
                    id,
                    span,
                    Ty::interface(conversion.interface_type.clone()),
                    CheckedExprKind::Convert {
                        value: operation,
                        conversion: Conversion::Interface(conversion.clone()),
                    },
                );
            }
            let _result = self.valid_type(
                self.require(
                    facts.result_type,
                    Some(span),
                    "missing expression result type",
                )?,
                Some(span),
            )?;
        }
        self.body.results.insert(id, operation);
        Ok(operation)
    }

    fn expression_kind(
        &mut self,
        id: ExprId,
        span: Span,
    ) -> Result<CheckedExprKind, ElaborationError> {
        let syntax = self
            .require(self.input.expression(id), Some(span), "foreign expression")?
            .kind;
        let facts = self.require(
            self.input.expression_facts(id),
            Some(span),
            "missing expression facts",
        )?;
        if let Some(prefix) = self.diverging_prefix(id, &syntax)? {
            return Ok(CheckedExprKind::Diverging(prefix));
        }
        if matches!(syntax, ExprKind::Name { .. })
            && let Some(call) = &facts.call
            && let Some(declaration) = match &call.target {
                CallTarget::Function(function) => Some(
                    self.require(
                        self.environment
                            .definition(ResolvedName::Function(*function)),
                        Some(span),
                        "missing function declaration",
                    )?,
                ),
                CallTarget::SourceFunction(declaration) => Some(declaration),
                _ => None,
            }
        {
            return Ok(CheckedExprKind::FunctionValue {
                declaration: declaration.clone(),
                arguments: call.type_arguments.clone(),
            });
        }
        if let Some(constant) = facts.associated_constant {
            return Ok(CheckedExprKind::AssociatedConstant(constant.clone()));
        }
        if let Some(enumeration) = facts.enumeration {
            let variant = self
                .require(
                    enumeration.variant.as_ref(),
                    Some(span),
                    "missing enum variant",
                )?
                .clone();
            let contract = self.require(
                self.catalog.variant(&variant),
                Some(span),
                "missing variant contract",
            )?;
            let owner = self.require(
                self.catalog.enumeration(&enumeration.enumeration),
                Some(span),
                "missing enum contract",
            )?;
            let fields = match syntax {
                ExprKind::Name { .. } => Vec::new(),
                ExprKind::Call { args, .. } => args.iter().collect(),
                ExprKind::StructInit {
                    fields, base: None, ..
                } => fields.iter().map(|f| f.value).collect(),
                _ => {
                    return Err(
                        self.error(Some(span), "constructor fact on non-constructor expression")
                    );
                }
            };
            if contract.owner != owner.id || fields.len() != contract.payload.len() {
                return Err(self.error(Some(span), "enum constructor contract mismatch"));
            }
            self.expressions(fields.iter().copied())?;
            return Ok(CheckedExprKind::Enum {
                field_slots: enumeration.field_slots.clone(),
                declaration: enumeration.enumeration.clone(),
                variant,
                fields,
            });
        }
        if let Some(scalar) = facts.scalar {
            return Ok(CheckedExprKind::Constant(scalar.clone()));
        }

        Ok(match syntax {
            ExprKind::Missing | ExprKind::Literal(_) => {
                return Err(self.error(Some(span), "missing checked value"));
            }
            ExprKind::Name { .. } if facts.structure.is_some() => {
                self.struct_init(facts.structure, iter::empty(), None, span)?
            }
            ExprKind::Name { .. } => {
                let binding = self.require(facts.binding, Some(span), "missing name binding")?;
                if let Some(value) = self.environment.constant_value(&binding) {
                    CheckedExprKind::Constant(value.clone())
                } else {
                    CheckedExprKind::Read(self.value_binding(&binding, span)?)
                }
            }
            ExprKind::Call { args, .. } => {
                let call = self.require(facts.call, Some(span), "missing call selection")?;
                match call.target {
                    CallTarget::TerminatingCallee => {
                        return Err(self.error(Some(span), "terminating callee completes normally"));
                    }
                    _ => CheckedExprKind::Call(self.call(id, call, args.iter())?),
                }
            }
            ExprKind::Cast { expr, .. } => {
                self.expression(expr)?;
                let (TyKind::Builtin(source), TyKind::Builtin(target)) = (
                    self.value_type(expr)?.into_kind(),
                    self.value_type(id)?.into_kind(),
                ) else {
                    return Err(self.error(Some(span), "non-numeric cast types"));
                };
                let conversion = NumericConversion { source, target };
                self.require(
                    conversion.contract(),
                    Some(span),
                    "missing numeric conversion contract",
                )?;
                CheckedExprKind::NumericCast {
                    value: expr,
                    conversion,
                }
            }
            ExprKind::Prefix { op, expr } => {
                self.expression(expr)?;
                if let Some(call) = facts.call {
                    CheckedExprKind::Operator {
                        call: self.operator_call(id, call, &[expr])?,
                        syntax: OperatorSyntax::Prefix,
                    }
                } else {
                    CheckedExprKind::Unary { operand: expr, op }
                }
            }
            ExprKind::Binary { lhs, op, rhs } => {
                self.expressions([lhs, rhs])?;
                if matches!(op, BinaryOp::AndAnd | BinaryOp::OrOr) {
                    CheckedExprKind::Logical { lhs, op, rhs }
                } else if matches!(op, BinaryOp::Eq | BinaryOp::NotEq) {
                    CheckedExprKind::Equality {
                        lhs,
                        rhs,
                        negate: op == BinaryOp::NotEq,
                        receiver: self.value_type(lhs)?,
                    }
                } else if let Some(call) = facts.call {
                    CheckedExprKind::Operator {
                        call: self.operator_call(id, call, &[lhs, rhs])?,
                        syntax: OperatorSyntax::Binary(op),
                    }
                } else {
                    CheckedExprKind::PrimitiveBinary { lhs, op, rhs }
                }
            }
            ExprKind::Field { receiver, .. } => {
                self.expression(receiver)?;
                let field = self.require(facts.field, Some(span), "missing selected field")?;
                let receiver_ty = self.require(
                    self.input
                        .expression_facts(receiver)
                        .and_then(|facts| facts.ty),
                    Some(span),
                    "missing checked field receiver type",
                )?;
                match self.host_field(receiver, &receiver_ty, field, span)? {
                    Some(host) => CheckedExprKind::HostRead(host),
                    None => CheckedExprKind::Field {
                        receiver,
                        field: field.clone(),
                    },
                }
            }
            ExprKind::Index { receiver, index } => {
                self.expressions([receiver, index])?;
                let operation = if let Some(call) = facts.call {
                    IndexRead::Method(Box::new(self.operator_call(
                        id,
                        call,
                        &[receiver, index],
                    )?))
                } else {
                    IndexRead::Aggregate
                };
                CheckedExprKind::Index {
                    receiver,
                    index,
                    operation,
                }
            }
            ExprKind::StructInit { fields, base, .. } => self.struct_init(
                facts.structure,
                fields.iter().map(|field| field.value),
                base,
                span,
            )?,
            ExprKind::Range { start, end, .. } => {
                self.struct_init(facts.structure, start.into_iter().chain(end), None, span)?
            }
            ExprKind::Tuple(elements) => {
                self.expressions(elements.iter())?;
                CheckedExprKind::Tuple(elements.iter().collect())
            }
            ExprKind::Array { elements, .. } => {
                self.expressions(elements.iter())?;
                CheckedExprKind::Array(elements.iter().collect())
            }
            ExprKind::ArrayRepeat { value, count } => {
                self.expressions([value, count])?;
                CheckedExprKind::ArrayRepeat { value, count }
            }
            ExprKind::Collection {
                target,
                form,
                operands,
            } => {
                let target = self.require(
                    self.input.type_ref_span(target),
                    Some(span),
                    "missing collection target",
                )?;
                let protocol =
                    self.require(facts.collection, Some(span), "missing collection contract")?;
                let operands: Vec<_> = operands.iter().collect();
                for &operand in &operands {
                    self.expression(operand)?;
                    if !self.completes(operand)? {
                        break;
                    }
                }
                CheckedExprKind::Collection {
                    target,
                    form,
                    operands,
                    protocol: Box::new(protocol.clone()),
                }
            }
            ExprKind::InterpolatedString(parts) => {
                self.expressions(parts.iter())?;
                CheckedExprKind::InterpolatedString(parts.iter().collect())
            }
            ExprKind::FormatPart { expr, .. } => {
                self.expression(expr)?;
                if let Some(call) = facts.call {
                    CheckedExprKind::Format {
                        call: self.operator_call(id, call, &[expr])?,
                    }
                } else {
                    CheckedExprKind::Identity(expr)
                }
            }
            ExprKind::Await { expr } => {
                self.expression(expr)?;
                CheckedExprKind::Await { future: expr }
            }
            ExprKind::Propagate { expr } => {
                self.expression(expr)?;
                CheckedExprKind::Propagate {
                    value: expr,
                    protocol: Box::new(self.require(
                        facts.propagation,
                        Some(span),
                        "missing propagation contract",
                    )?),
                }
            }
            ExprKind::Block(block) => {
                self.block(block)?;
                CheckedExprKind::Block(block)
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.condition(&condition)?;
                self.block(then_branch)?;
                if let Some(branch) = else_branch {
                    self.expression(branch)?;
                }
                CheckedExprKind::If {
                    condition,
                    then_branch,
                    else_branch,
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expression(scrutinee)?;
                let mut checked = Vec::new();
                for (index, arm) in arms.iter().enumerate() {
                    self.pattern(arm.pattern)?;
                    let guard_completes = if let Some(guard) = arm.guard {
                        self.expression(guard)?;
                        self.completes(guard)?
                    } else {
                        true
                    };
                    let value = if guard_completes {
                        self.expression(arm.expr)?;
                        Some(arm.expr)
                    } else {
                        None
                    };
                    checked.push(CheckedMatchArm {
                        pattern: arm.pattern,
                        guard: arm.guard,
                        value,
                    });
                    if !self.match_arm_can_continue(id, index)? {
                        break;
                    }
                }
                CheckedExprKind::Match {
                    scrutinee,
                    arms: checked,
                }
            }
            ExprKind::Return(expr) => {
                if let Some(expr) = expr {
                    self.expression(expr)?;
                }
                CheckedExprKind::Return(expr)
            }
            ExprKind::While { condition, body } => {
                self.expression(condition.value())?;
                self.condition(&condition)?;
                self.block(body)?;
                CheckedExprKind::While { condition, body }
            }
            ExprKind::For {
                pattern,
                iterable,
                body,
            } => {
                self.expression(iterable)?;
                let iteration = self
                    .require(
                        self.input
                            .expression_facts(iterable)
                            .and_then(|facts| facts.iteration),
                        Some(span),
                        "missing iteration contract",
                    )?
                    .clone();
                self.pattern(pattern)?;
                self.block(body)?;
                CheckedExprKind::For {
                    pattern,
                    iterable,
                    body,
                    iteration: Box::new(iteration),
                }
            }
            ExprKind::Break(expr) => {
                if let Some(value) = expr {
                    self.expression(value)?;
                }
                CheckedExprKind::Break(expr)
            }
            ExprKind::Continue => CheckedExprKind::Continue,
            ExprKind::Loop { body } => {
                self.block(body)?;
                CheckedExprKind::Loop(body)
            }
            ExprKind::Closure { is_async, .. } => {
                let input =
                    self.require(self.input.closure(id), Some(span), "missing closure input")?;
                let captures = self.captures(id)?;
                CheckedExprKind::Closure {
                    key: input.key(),
                    is_async,
                    captures,
                }
            }
            ExprKind::AsyncBlock { .. } => {
                let input =
                    self.require(self.input.closure(id), Some(span), "missing async input")?;
                let captures = self.captures(id)?;
                CheckedExprKind::AsyncBlock {
                    key: input.key(),
                    captures,
                }
            }
        })
    }

    fn struct_init(
        &mut self,
        selection: Option<&ResolvedStructInit>,
        mut values: impl Iterator<Item = ExprId>,
        base: Option<ExprId>,
        span: Span,
    ) -> Result<CheckedExprKind, ElaborationError> {
        let selection = self.require(
            selection,
            Some(span),
            "missing struct constructor selection",
        )?;
        let mut fields = Vec::with_capacity(selection.fields.len());
        for declaration in &selection.fields {
            let value = self.require(
                values.next(),
                Some(span),
                "constructor field count mismatch",
            )?;
            let declaration =
                self.require(declaration.clone(), Some(span), "missing initializer field")?;
            self.expression(value)?;
            fields.push((declaration, value));
        }
        if values.next().is_some() {
            return Err(self.error(Some(span), "constructor field count mismatch"));
        }
        if let Some(base) = base {
            self.expression(base)?;
        }
        Ok(CheckedExprKind::StructInit {
            fields,
            base,
            base_fields: selection.base_fields.clone(),
        })
    }

    fn expressions(
        &mut self,
        values: impl IntoIterator<Item = ExprId>,
    ) -> Result<(), ElaborationError> {
        for value in values {
            self.expression(value)?;
        }
        Ok(())
    }

    fn operator_call(
        &mut self,
        id: ExprId,
        mut call: ResolvedCall,
        operands: &[ExprId],
    ) -> Result<CheckedCall, ElaborationError> {
        // Protocol facts may record a semantic receiver independently of a syntax receiver.
        // The operator's operand list is authoritative for once-only evaluation.
        call.receiver = operands.first().copied();
        self.call(id, call, operands[1..].iter().copied())
    }

    fn call(
        &mut self,
        id: ExprId,
        call: ResolvedCall,
        args: impl Iterator<Item = ExprId>,
    ) -> Result<CheckedCall, ElaborationError> {
        let span = self.input.expression_span(id);
        let signature = self.require(call.signature, span, "missing applied call signature")?;
        for ty in &signature.params {
            self.valid_type(ty.clone(), span)?;
        }
        self.valid_type(signature.return_type.clone(), span)?;
        let mut operands = Vec::new();
        let target = match call.target {
            CallTarget::SourceFunction(declaration) => CheckedCallTarget::Direct {
                declaration,
                arguments: call.type_arguments,
            },
            CallTarget::Function(function) => CheckedCallTarget::Direct {
                declaration: self
                    .require(
                        self.environment
                            .definition(ResolvedName::Function(function)),
                        span,
                        "missing local callable declaration",
                    )?
                    .clone(),
                arguments: call.type_arguments,
            },
            CallTarget::TraitMethod { method, interface } => {
                let facts = self.require(self.input.expression_facts(id), span, "foreign call")?;
                let receiver = if let Some(receiver) = facts.protocol_receiver {
                    receiver.clone()
                } else {
                    self.value_type(self.require(
                        call.receiver,
                        span,
                        "missing method receiver",
                    )?)?
                };
                let operands = if Protocol::from_definition(&interface.declaration)
                    == Some(Protocol::Fn)
                    && matches!(self.input.expression(id).map(|expr| expr.kind), Some(ExprKind::Call { callee, .. }) if Some(callee) == call.receiver)
                {
                    MethodOperands::Callable
                } else {
                    MethodOperands::Ordinary
                };
                CheckedCallTarget::Method {
                    operands,
                    method,
                    interface,
                    receiver,
                    arguments: call.type_arguments,
                }
            }
            CallTarget::Value => {
                let callee = self.require(call.receiver, span, "missing callable value")?;
                self.expression(callee)?;
                CheckedCallTarget::Value { callee }
            }
            CallTarget::TerminatingCallee => {
                return Err(self.error(span, "non-callable contract in ordinary call"));
            }
        };
        if !matches!(target, CheckedCallTarget::Value { .. })
            && let Some(receiver) = call.receiver
        {
            operands.push(receiver);
        }
        operands.extend(args);
        let parameter_count = if let CheckedCallTarget::Method {
            operands: MethodOperands::Callable,
            interface,
            ..
        } = &target
        {
            let Some(TyKind::Function { params, .. }) =
                (callable_signature(interface)).map(Ty::into_kind)
            else {
                return Err(self.error(span, "missing callable operand signature"));
            };
            // Authored f(a, b) retains flat operands; the selected Fn method takes
            // the receiver and one tuple. Packing belongs to MIR emission.
            params.len() + 1
        } else {
            signature.params.len()
        };
        if operands.len() != parameter_count {
            return Err(self.error(span, "applied call operand count mismatch"));
        }
        self.expressions(operands.iter().copied())?;
        Ok(CheckedCall {
            target,
            signature,
            operands,
        })
    }
}
