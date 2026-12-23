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
use kagari_mir::instruction::{AggregateFieldRef, Instruction, MirValue, StructFieldInit};
use kagari_sema::{callable::AppliedCallSignature, types::TypeSubstitution};
use kagari_types::ty::{NominalTy, TyKind};
use smallvec::SmallVec;

impl FunctionLowerer<'_, '_> {
    pub(super) fn lower_tuple(&mut self, expr_id: ExprId, elements: Vec<ExprId>) -> Lowered {
        let Normal(elements) = self.lower_values(&elements)? else {
            return Ok(Diverged);
        };
        let dst = self.alloc_temp(self.expr_semantic_type(expr_id)?)?;
        self.emit(Instruction::MakeTuple { dst, elements });
        Ok(Normal(dst))
    }

    pub(super) fn lower_array(&mut self, expr_id: ExprId, elements: Vec<ExprId>) -> Lowered {
        let Normal(elements) = self.lower_values(&elements)? else {
            return Ok(Diverged);
        };
        let dst = self.alloc_temp(self.expr_semantic_type(expr_id)?)?;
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
        let dst = self.alloc_temp(ty.clone())?;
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
        fields: Vec<(DefinitionId, ExprId)>,
        base: Option<ExprId>,
        base_fields: Vec<DefinitionId>,
    ) -> Lowered {
        let mut lowered_fields = SmallVec::with_capacity(fields.len() + base_fields.len());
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
        // Evaluate even a fully overridden base, after every explicit initializer.
        let base = if let Some(id) = base {
            let Normal(value) = self.lower_expr(id)? else {
                return Ok(Diverged);
            };
            Some(value)
        } else {
            None
        };
        let ty = self.expr_semantic_type(expr_id)?;
        let (TyKind::Struct(owner) | TyKind::ValueStruct(owner)) = ty.kind() else {
            return Err(MirLoweringError::MissingBinding(
                "checked struct constructor",
            ));
        };
        if let Some(base) = base
            && !base_fields.is_empty()
        {
            let substitution = self.struct_substitution(owner)?;
            for declaration in base_fields {
                let Normal(field) =
                    self.read_struct_member(base, owner, &substitution, &declaration)?
                else {
                    return Ok(Diverged);
                };
                lowered_fields.push(field);
            }
        }
        let structure = owner.clone();
        let dst = self.alloc_temp(ty)?;
        self.emit(Instruction::MakeStruct {
            dst,
            structure,
            fields: lowered_fields,
        });
        Ok(Normal(dst))
    }

    pub(super) fn struct_substitution(
        &self,
        owner: &NominalTy,
    ) -> Result<TypeSubstitution, MirLoweringError> {
        let structure = self
            .planner
            .catalog
            .structure(&owner.declaration)
            .ok_or(MirLoweringError::MissingBinding("checked struct layout"))?;
        Ok(structure
            .generic_params
            .iter()
            .cloned()
            .zip(owner.arguments.iter().cloned())
            .collect())
    }

    // Both an omitted initializer and a pattern project from one applied owner.
    pub(super) fn read_struct_member(
        &mut self,
        base: MirValue,
        owner: &NominalTy,
        substitution: &TypeSubstitution,
        declaration: &DefinitionId,
    ) -> Lowered<StructFieldInit> {
        let signature = self
            .catalog
            .field(declaration)
            .ok_or(MirLoweringError::MissingBinding("checked struct member"))?;
        let ty =
            self.planner
                .argument(&signature.ty, substitution, self.function.debug.source_span)?;
        if ty.is_never() {
            return Ok(self.diverge());
        }
        let value = self.alloc_temp(self.planner.encode_type(&ty))?;
        let slot = signature.slot;
        self.emit(Instruction::ReadAggregateField {
            dst: value,
            base,
            field: AggregateFieldRef {
                owner: owner.clone(),
                slot,
            },
        });
        Ok(Normal(StructFieldInit { slot, value }))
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
        let dst = self.alloc_temp(ty)?;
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
        let dst = self.alloc_temp(ty)?;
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
        let dst = self.alloc_temp(ty)?;
        self.emit(Instruction::ReadAggregateIndex { dst, base, index });
        Ok(Normal(Some(dst)))
    }
}
