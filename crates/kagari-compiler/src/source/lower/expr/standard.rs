//! Declaration-driven enum operations used by protocol lowering.
use crate::source::lower::{
    MirLoweringError,
    completion::{Completion::Normal, Lowered},
    state::FunctionLowerer,
};

use kagari_exec::operations::BinaryOp;
use kagari_mir::instruction::{Constant, Instruction, MirValue, Terminator, ValueBuffer};
use kagari_sema::{language::semantics::ordering_type, types::TyExt};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

impl FunctionLowerer<'_, '_> {
    /// Materialize the result of a checked built-in ordering method from scalar
    /// comparisons. Each operand has already been evaluated by call lowering.
    pub(crate) fn lower_builtin_order(
        &mut self,
        args: &[MirValue],
        partial: bool,
    ) -> Result<MirValue, MirLoweringError> {
        let [lhs, rhs] = args else {
            return Err(MirLoweringError::MissingBinding(
                "built-in comparison arity",
            ));
        };
        let ordering = ordering_type(self.planner.catalog, false);
        let result = ordering_type(self.planner.catalog, partial);
        let input = self
            .function
            .semantic
            .registers
            .get(&lhs.temp.index())
            .ok_or(MirLoweringError::MissingBinding(
                "built-in ordering operand",
            ))?;
        let (lhs, rhs, unordered) = match input.kind() {
            TyKind::Builtin(BuiltinType::Unit) => {
                return self.make_ordering(&ordering, &result, partial, 1);
            }
            TyKind::Builtin(BuiltinType::Bool) => (
                self.finite_rank(*lhs, None)?,
                self.finite_rank(*rhs, None)?,
                false,
            ),
            TyKind::Builtin(BuiltinType::F32 | BuiltinType::F64) => (*lhs, *rhs, true),
            TyKind::Builtin(ty) if ty.integer_layout().is_some() || *ty == BuiltinType::Char => {
                (*lhs, *rhs, false)
            }
            TyKind::Enum(_) if input == &ordering => (
                self.finite_rank(*lhs, Some(&ordering))?,
                self.finite_rank(*rhs, Some(&ordering))?,
                false,
            ),
            _ => return Err(MirLoweringError::MissingBinding("built-in ordering domain")),
        };
        let dst = self.alloc_temp(self.semantic_type(&result)?)?;
        let join = self.new_block();
        for (operation, variant) in [(BinaryOp::Lt, 0), (BinaryOp::Gt, 2), (BinaryOp::Eq, 1)] {
            // Only floating-point comparison can be unordered. Integers and
            // Unicode scalars must be equal when both directional tests fail.
            if operation == BinaryOp::Eq && !unordered {
                let equal = self.make_ordering(&ordering, &result, partial, variant)?;
                self.jump_with_arguments(join, &[(dst, equal)]);
                break;
            }
            let cond = self.alloc_builtin(BuiltinType::Bool)?;
            self.emit(Instruction::Binary {
                dst: cond,
                op: operation,
                lhs,
                rhs,
            });
            let matched = self.new_block();
            let next = self.new_block();
            self.set_terminator(Terminator::Branch {
                cond,
                then_block: matched,
                else_block: next,
            });
            self.switch_to_block(matched);
            let value = self.make_ordering(&ordering, &result, partial, variant)?;
            self.jump_with_arguments(join, &[(dst, value)]);
            self.switch_to_block(next);
        }
        if unordered {
            if !partial {
                return Err(MirLoweringError::MissingBinding("float total ordering"));
            }
            let none = self.construct_protocol_enum(&result, 1, ValueBuffer::new())?;
            self.jump_with_arguments(join, &[(dst, none)]);
        }
        self.switch_to_block(join);
        Ok(dst)
    }

    /// Map the finite language domains to their declaration order without
    /// observing a physical enum tag or re-evaluating either source operand.
    fn finite_rank(
        &mut self,
        value: MirValue,
        ordering: Option<&Ty>,
    ) -> Result<MirValue, MirLoweringError> {
        let join = self.new_block();
        let dst = self.alloc_builtin(BuiltinType::I32)?;
        let ranks = if ordering.is_some() { 3 } else { 2 };
        for rank in 0..ranks {
            let next = if rank + 1 == ranks {
                None
            } else {
                let selected = self.new_block();
                let next = self.new_block();
                let branch = if let Some(ty) = ordering {
                    let cond = self.test_enum_variant(ty, value, rank)?;
                    Terminator::Branch {
                        cond,
                        then_block: selected,
                        else_block: next,
                    }
                } else {
                    Terminator::Branch {
                        cond: value,
                        then_block: next,
                        else_block: selected,
                    }
                };
                self.set_terminator(branch);
                self.switch_to_block(selected);
                Some(next)
            };
            let ordinal = self.lower_constant(Constant::I32(rank as i32), BuiltinType::I32)?;
            self.jump_with_arguments(join, &[(dst, ordinal)]);
            if let Some(next) = next {
                self.switch_to_block(next);
            }
        }
        self.switch_to_block(join);
        Ok(dst)
    }

    fn make_ordering(
        &mut self,
        ordering: &Ty,
        result: &Ty,
        partial: bool,
        variant: usize,
    ) -> Result<MirValue, MirLoweringError> {
        let value = self.construct_protocol_enum(ordering, variant, ValueBuffer::new())?;
        if partial {
            self.construct_protocol_enum(result, 0, [value].into_iter().collect())
        } else {
            Ok(value)
        }
    }

    pub(super) fn construct_protocol_enum(
        &mut self,
        ty: &Ty,
        variant: usize,
        fields: ValueBuffer,
    ) -> Result<MirValue, MirLoweringError> {
        let enumeration = self.nominal_instance(ty)?;
        self.planner.record_layout_root(
            ty,
            &self.instance.substitution,
            self.function.debug.source_span,
        )?;
        let dst = self.alloc_temp(self.semantic_type(ty)?)?;
        self.emit(Instruction::MakeEnum {
            dst,
            enumeration,
            variant,
            fields,
        });
        Ok(dst)
    }

    pub(crate) fn test_enum_variant(
        &mut self,
        ty: &Ty,
        value: MirValue,
        variant: usize,
    ) -> Result<MirValue, MirLoweringError> {
        let enumeration = self.nominal_instance(ty)?;
        self.planner.record_layout_root(
            ty,
            &self.instance.substitution,
            self.function.debug.source_span,
        )?;
        let dst = self.alloc_builtin(BuiltinType::Bool)?;
        self.emit(Instruction::TestEnumVariant {
            dst,
            value,
            enumeration,
            variant,
        });
        Ok(dst)
    }

    pub(in crate::source::lower) fn read_enum_field(
        &mut self,
        ty: &Ty,
        value: MirValue,
        variant: usize,
        index: usize,
    ) -> Lowered {
        let TyKind::Enum(nominal) = ty.kind() else {
            return Err(MirLoweringError::MissingBinding("enum field owner"));
        };
        let scoped = self.planner.definition_catalog(&nominal.declaration)?;
        let template = scoped
            .view()
            .enumeration(&nominal.declaration)
            .ok_or(MirLoweringError::MissingBinding("enum declaration"))?;
        let substitution = template
            .generic_params
            .iter()
            .cloned()
            .zip(nominal.arguments.iter().cloned())
            .collect();
        let member = template
            .variants
            .get(variant)
            .and_then(|member| member.payload.get(index))
            .ok_or(MirLoweringError::MissingBinding("enum payload field"))?
            .substitute(&substitution);
        let enumeration = self.nominal_instance(ty)?;
        self.planner.record_layout_root(
            ty,
            &self.instance.substitution,
            self.function.debug.source_span,
        )?;
        let ty = self.semantic_type(&member)?;
        if ty.is_never() {
            return Ok(self.diverge());
        }
        let dst = self.alloc_temp(ty)?;
        self.emit(Instruction::ReadEnumPayload {
            dst,
            value,
            enumeration,
            variant,
            index,
        });
        Ok(Normal(dst))
    }
}
