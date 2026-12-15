use crate::source::elaborate::model::{CheckedCall, CheckedCallTarget, HostField, IndexRead};
use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Demand, Lowered,
    },
    state::FunctionLowerer,
};
use kagari_base::identity::definition::DefinitionId;

use kagari_hir::hir::ids::ExprId;
use kagari_mir::instruction::{Instruction, MirValue, StructFieldInit};
use kagari_sema::{callable::AppliedCallSignature, types::TyExt};
use kagari_types::ty::TyKind;
use smallvec::SmallVec;

impl FunctionLowerer<'_, '_> {
    pub(super) fn lower_tuple(&mut self, expr_id: ExprId, elements: Vec<ExprId>) -> Lowered {
        let Normal(elements) = self.lower_values(&elements)? else {
            return Ok(Diverged);
        };
        let dst = self.alloc_temp(self.expr_semantic_type(expr_id)?);
        self.emit(Instruction::MakeTuple { dst, elements });
        Ok(Normal(dst))
    }

    pub(super) fn lower_array(&mut self, expr_id: ExprId, elements: Vec<ExprId>) -> Lowered {
        let Normal(elements) = self.lower_values(&elements)? else {
            return Ok(Diverged);
        };
        let dst = self.alloc_temp(self.expr_semantic_type(expr_id)?);
        self.emit(Instruction::MakeArray {
            dst,
            element: self.array_element_type(expr_id)?,
            elements,
        });
        Ok(Normal(dst))
    }

    pub(super) fn lower_range(
        &mut self,
        expr_id: ExprId,
        start: Option<ExprId>,
        end: Option<ExprId>,
        _inclusive: bool,
    ) -> Lowered {
        let mut values = Vec::new();
        for expr in start.iter().chain(&end) {
            let Normal(value) = self.lower_expr(*expr)? else {
                return Ok(Diverged);
            };
            values.push(value);
        }
        let ty = self.expr_semantic_type(expr_id)?;
        let mut values = values.into_iter();
        let first = start.and_then(|_| values.next());
        let last = end.and_then(|_| values.next());
        let dst = self.alloc_temp(ty.clone());
        self.emit(Instruction::MakeRange {
            dst,
            start: first,
            end: last,
            ty,
        });
        Ok(Normal(dst))
    }

    pub(super) fn lower_struct_init(
        &mut self,
        expr_id: ExprId,
        declaration: DefinitionId,
        fields: Vec<(DefinitionId, ExprId)>,
        base: Option<ExprId>,
        base_fields: Vec<DefinitionId>,
    ) -> Lowered {
        let mut lowered_fields = SmallVec::new();
        for (target, expression) in fields {
            let Normal(value) = self.lower_expr(expression)? else {
                return Ok(Diverged);
            };
            lowered_fields.push(StructFieldInit {
                slot: self
                    .planner
                    .catalog
                    .field(&target)
                    .ok_or(MirLoweringError::MissingBinding("checked field contract"))?
                    .slot,
                value,
            });
        }
        if let Some(base_id) = base {
            let Normal(base) = self.lower_expr(base_id)? else {
                return Ok(Diverged);
            };
            let receiver = self
                .expression_type(base_id)
                .ok_or(MirLoweringError::MissingExprType(base_id))?;
            let receiver = self
                .planner
                .arguments(
                    &[receiver],
                    &self.instance.substitution,
                    self.expression_span(base_id),
                )?
                .remove(0);
            let TyKind::Struct(owner) = receiver.kind() else {
                return Err(MirLoweringError::MissingBinding(
                    "checked struct update base",
                ));
            };
            let structure = self.planner.catalog.structure(&declaration).ok_or(
                MirLoweringError::MissingBinding("checked struct update layout"),
            )?;
            let substitution = structure
                .generic_params
                .iter()
                .cloned()
                .zip(owner.arguments.iter().cloned())
                .collect();
            for declaration in base_fields {
                let field = self.aggregate_field_ref(&declaration, &receiver)?;
                let signature =
                    self.catalog
                        .field(&declaration)
                        .ok_or(MirLoweringError::MissingBinding(
                            "checked struct update field",
                        ))?;
                let ty = signature.ty.substitute(&substitution);
                let ty = self.semantic_type(&ty)?;
                if ty.is_never() {
                    return Ok(self.diverge());
                }
                let value = self.alloc_temp(ty);
                let slot = field.slot;
                self.emit(Instruction::ReadAggregateField {
                    dst: value,
                    base,
                    field,
                });
                lowered_fields.push(StructFieldInit { slot, value });
            }
        }
        let dst = self.alloc_temp(self.expr_semantic_type(expr_id)?);
        self.emit(Instruction::MakeStruct {
            dst,
            structure: self.expr_nominal_instance(expr_id)?,
            fields: lowered_fields,
        });
        Ok(Normal(dst))
    }

    pub(super) fn lower_host_field_read(
        &mut self,
        expr_id: ExprId,
        checked: HostField<ExprId>,
    ) -> Lowered {
        let Normal(receiver) = self.lower_expr(checked.receiver)? else {
            return Ok(Diverged);
        };
        let ty = self.expr_semantic_type(expr_id)?;
        self.planner.verify_host_field(&checked.field, &ty, false)?;
        let dst = self.alloc_temp(ty);
        self.emit(Instruction::HostGetField {
            dst,
            receiver,
            field: checked.field,
        });
        Ok(Normal(dst))
    }

    pub(super) fn lower_field(
        &mut self,
        expr_id: ExprId,
        receiver: ExprId,
        field: DefinitionId,
        demand: &Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let receiver_ty = self
            .expression_type(receiver)
            .ok_or(MirLoweringError::MissingExprType(receiver))?;
        if matches!(receiver_ty.kind(), TyKind::NativeObject(_)) {
            // The call owns receiver evaluation and retains the field's source span.
            let call = CheckedCall {
                target: CheckedCallTarget::Direct {
                    declaration: self.planner.native_getter(&field)?,
                    arguments: Vec::new(),
                },
                signature: AppliedCallSignature {
                    params: vec![receiver_ty],
                    return_type: self
                        .expression_type(expr_id)
                        .ok_or(MirLoweringError::MissingExprType(expr_id))?,
                },
                operands: vec![receiver],
            };
            return self.lower_call(expr_id, call, demand);
        }
        let Normal(base) = self.lower_expr(receiver)? else {
            return Ok(Diverged);
        };
        let field = self.aggregate_field_ref(&field, &receiver_ty)?;
        let ty = self.expr_semantic_type(expr_id)?;
        if ty.is_never() {
            return Ok(self.diverge());
        }
        let dst = self.alloc_temp(ty);
        self.emit(Instruction::ReadAggregateField { dst, base, field });
        Ok(Normal(Some(dst)))
    }

    pub(super) fn lower_index(
        &mut self,
        expr_id: ExprId,
        receiver: ExprId,
        index: ExprId,
        operation: IndexRead,
        demand: &Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let Normal(base) = self.lower_expr(receiver)? else {
            return Ok(Diverged);
        };
        let Normal(index) = self.lower_expr(index)? else {
            return Ok(Diverged);
        };
        if let IndexRead::Method(call) = operation {
            return self.lower_selected_operator(&call, &[base, index], demand);
        }
        let ty = self.expr_semantic_type(expr_id)?;
        if ty.is_never() {
            return Ok(self.diverge());
        }
        let dst = self.alloc_temp(ty);
        self.emit(Instruction::ReadAggregateIndex { dst, base, index });
        Ok(Normal(Some(dst)))
    }
}
