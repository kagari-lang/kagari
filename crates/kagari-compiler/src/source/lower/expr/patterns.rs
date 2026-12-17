use crate::source::elaborate::model::{CheckedLocal, CheckedMatchArm, CheckedPatternKind};
use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Demand, Join, Lowered,
    },
    state::FunctionLowerer,
    support::lower_scalar,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::operations::BinaryOp;
use kagari_hir::hir::ids::{ExprId, PatternId};
use kagari_mir::{
    function::MirCarrier,
    ids::BlockId,
    instruction::{Constant, Instruction, MirValue, Terminator},
};
use kagari_sema::{typeck::scalar::ScalarValue, types::TyExt};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::collections::HashMap;

/// A checked leaf value staged outside lexical locals until extraction succeeds.
pub(in crate::source::lower) struct PatternBinding {
    binding: CheckedLocal,
    value: MirValue,
}

enum Step {
    Single,
    Bool(bool),
    Variant {
        count: usize,
        declaration: DefinitionId,
        index: usize,
    },
}

impl Step {
    fn len(&self) -> usize {
        match self {
            Self::Single => 1,
            Self::Bool(_) => 2,
            Self::Variant { count, .. } => *count,
        }
    }
}

impl FunctionLowerer<'_, '_> {
    pub(super) fn lower_match(
        &mut self,
        scrutinee: ExprId,
        mut arms: Vec<CheckedMatchArm>,
        demand: &mut Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let Normal(scrutinee_temp) = self.lower_expr(scrutinee)? else {
            return Ok(Diverged);
        };
        let mut join = Join::Unreached;
        let fail = self.new_block();
        let ty = self
            .expression_type(scrutinee)
            .ok_or(MirLoweringError::MissingExprType(scrutinee))?;
        self.match_rows(&mut arms, scrutinee_temp, &ty, fail, &mut join, demand)?;
        self.switch_to_block(fail);
        self.set_terminator(Terminator::Unreachable);
        Ok(self.finish_join(join))
    }

    // A failed tag skips every adjacent candidate requiring that tag.
    // Keep the successful edge separate so a failed child or guard can
    // continue inside the group without testing the same prefix again.
    fn match_rows(
        &mut self,
        mut rows: &mut [CheckedMatchArm],
        value: MirValue,
        ty: &Ty,
        fail: BlockId,
        join: &mut Join,
        demand: &mut Demand<'_>,
    ) -> Result<(), MirLoweringError> {
        if rows.is_empty() {
            self.set_terminator(Terminator::Jump(fail));
            return Ok(());
        }
        loop {
            self.planner.check()?;
            let step = self.match_step(rows)?;
            let (group, rest) = rows.split_at_mut(step.len());
            let next = if rest.is_empty() {
                fail
            } else {
                self.new_block()
            };
            match step {
                Step::Variant {
                    declaration, index, ..
                } => {
                    if let Normal((slot, payload)) =
                        self.enter_variant(&declaration, value, ty, next)?
                        && let Normal(field) = self.read_enum_field(ty, value, slot, index)?
                    {
                        let field_ty = payload.get(index).ok_or(
                            MirLoweringError::MissingBinding("checked variant pattern slot"),
                        )?;
                        for arm in group.iter_mut() {
                            let CheckedPatternKind::Variant { fields, .. } =
                                &self.source_body().patterns[&arm.pattern].kind
                            else {
                                unreachable!("grouped checked variant");
                            };
                            arm.pattern = fields[0].1;
                        }
                        self.match_rows(group, field, field_ty, next, join, demand)?;
                    }
                }
                Step::Bool(positive) => {
                    let yes = self.new_block();
                    let no = self.new_block();
                    self.set_terminator(Terminator::Branch {
                        cond: value,
                        then_block: yes,
                        else_block: no,
                    });
                    let blocks = if positive { [yes, no] } else { [no, yes] };
                    for (arm, block) in group.iter().zip(blocks) {
                        self.switch_to_block(block);
                        self.match_arm(arm, Vec::new(), next, join, demand)?;
                    }
                }
                Step::Single => {
                    let arm = &group[0];
                    let mut bindings = Vec::new();
                    if let Normal(()) = self.lower_pattern_decision(
                        arm.pattern,
                        value,
                        ty,
                        Some(next),
                        &mut bindings,
                    )? {
                        let arm_block = self.new_block();
                        self.set_terminator(Terminator::Jump(arm_block));
                        self.switch_to_block(arm_block);
                        self.match_arm(arm, bindings, next, join, demand)?;
                    }
                }
            }
            if rest.is_empty() {
                return Ok(());
            }
            self.switch_to_block(next);
            rows = rest;
        }
    }

    // Consume a contiguous prefix only. A variant's own payload is immutable,
    // but a failed guard can change a struct reached through that payload.
    // Keep such reads and every binding in the original candidate.
    fn match_step(&self, rows: &[CheckedMatchArm]) -> Result<Step, MirLoweringError> {
        let [first, second, ..] = rows else {
            return Ok(Step::Single);
        };
        let patterns = &self.source_body().patterns;
        match &patterns[&first.pattern].kind {
            CheckedPatternKind::Constant(ScalarValue::Bool(a))
                if first.guard.is_none()
                    && matches!(patterns[&second.pattern].kind,
                    CheckedPatternKind::Constant(ScalarValue::Bool(b)) if b != *a) =>
            {
                Ok(Step::Bool(*a))
            }
            CheckedPatternKind::Variant {
                declaration,
                fields,
            } => {
                let [(index, child)] = fields.as_slice() else {
                    return Ok(Step::Single);
                };
                if !self.pattern_requires_value(*child) {
                    return Ok(Step::Single);
                }
                let mut count = 1;
                for row in &rows[1..] {
                    self.planner.check()?;
                    if !matches!(&patterns[&row.pattern].kind,
                        CheckedPatternKind::Variant { declaration: other, fields }
                        if declaration == other && matches!(fields.as_slice(), [(i, _)] if i == index))
                    {
                        break;
                    }
                    count += 1;
                }
                if count == 1 {
                    return Ok(Step::Single);
                }
                Ok(Step::Variant {
                    count,
                    declaration: declaration.clone(),
                    index: *index,
                })
            }
            _ => Ok(Step::Single),
        }
    }

    fn match_arm(
        &mut self,
        arm: &CheckedMatchArm,
        bindings: Vec<PatternBinding>,
        next: BlockId,
        join: &mut Join,
        demand: &mut Demand<'_>,
    ) -> Result<(), MirLoweringError> {
        let outer_scope = self.current_scope;
        self.publish_pattern_bindings(bindings)?;
        if let Some(guard) = arm.guard {
            let mut success = None;
            let _ = self.lower_into(
                guard,
                &mut Demand::Condition {
                    on_true: &mut success,
                    on_false: &mut Some(next),
                },
            )?;
            let Some(body_block) = success else {
                self.current_scope = outer_scope;
                return Ok(());
            };
            self.switch_to_block(body_block);
        }
        let expr = arm.value.ok_or(MirLoweringError::MissingBinding(
            "reachable match arm value",
        ))?;
        let output = self.lower_into(expr, demand)?;
        self.join_arm(join, demand, output)?;
        self.current_scope = outer_scope;
        Ok(())
    }

    pub(in crate::source::lower) fn lower_pattern_decision(
        &mut self,
        pattern: PatternId,
        value: MirValue,
        expected: &Ty,
        fail: Option<BlockId>,
        bindings: &mut Vec<PatternBinding>,
    ) -> Lowered<()> {
        if fail.is_none() && !self.source_body().patterns[&pattern].irrefutable {
            return Err(MirLoweringError::MissingBinding(
                "irrefutable pattern without failure continuation",
            ));
        }

        match self.source_body().patterns[&pattern].kind.clone() {
            CheckedPatternKind::Variant {
                declaration,
                fields,
            } => {
                let fail = fail.ok_or(MirLoweringError::MissingBinding(
                    "enum pattern failure continuation",
                ))?;
                return self.lower_enum_pattern(
                    declaration,
                    fields,
                    value,
                    expected,
                    fail,
                    bindings,
                );
            }
            CheckedPatternKind::Wildcard => {}
            CheckedPatternKind::Or(alternatives) => {
                return self.lower_or_pattern(alternatives, value, expected, fail, bindings);
            }
            CheckedPatternKind::Range {
                start,
                end,
                inclusive,
            } => {
                let fail = fail.ok_or(MirLoweringError::MissingBinding(
                    "range pattern failure continuation",
                ))?;
                let start_ty = start.ty();
                let end_ty = end.ty();
                let start = self.lower_typed_constant(lower_scalar(start), start_ty);
                let end = self.lower_typed_constant(lower_scalar(end), end_ty);
                for (op, bound) in [
                    (BinaryOp::Ge, start),
                    (
                        if inclusive {
                            BinaryOp::Le
                        } else {
                            BinaryOp::Lt
                        },
                        end,
                    ),
                ] {
                    let cond = self.alloc_builtin(BuiltinType::Bool);
                    self.emit(Instruction::Binary {
                        dst: cond,
                        op,
                        lhs: value,
                        rhs: bound,
                    });
                    let next = self.new_block();
                    self.set_terminator(Terminator::Branch {
                        cond,
                        then_block: next,
                        else_block: fail,
                    });
                    self.switch_to_block(next);
                }
            }
            CheckedPatternKind::Binding(binding) => {
                bindings.push(PatternBinding { binding, value })
            }
            CheckedPatternKind::Constant(scalar) => {
                let fail = fail.ok_or(MirLoweringError::MissingBinding(
                    "literal pattern failure continuation",
                ))?;
                let ty = scalar.ty();
                let literal = self.lower_typed_constant(lower_scalar(scalar), ty);
                let cond = self.alloc_builtin(BuiltinType::Bool);
                self.emit(Instruction::Binary {
                    dst: cond,
                    op: BinaryOp::Eq,
                    lhs: value,
                    rhs: literal,
                });
                let next = self.new_block();
                self.set_terminator(Terminator::Branch {
                    cond,
                    then_block: next,
                    else_block: fail,
                });
                self.switch_to_block(next);
            }
            CheckedPatternKind::Tuple(elements) => {
                if elements.is_empty() && *expected == Ty::builtin(BuiltinType::Unit) {
                    return Ok(Normal(()));
                }
                let TyKind::Tuple(types) = expected.kind() else {
                    return Err(MirLoweringError::MissingBinding("checked tuple pattern"));
                };
                for (index, element) in elements {
                    let ty = types.get(index).ok_or(MirLoweringError::MissingBinding(
                        "checked tuple pattern slot",
                    ))?;
                    if !self.pattern_requires_value(element) {
                        continue;
                    }
                    let index = i32::try_from(index)
                        .map_err(|_| MirLoweringError::MissingBinding("tuple pattern index"))?;
                    let index = self.lower_constant(Constant::I32(index), BuiltinType::I32);
                    let ty_concrete = self.semantic_type(ty)?;
                    if ty_concrete.is_never() {
                        return Ok(self.diverge());
                    }
                    let field = self.alloc_temp(ty_concrete);
                    self.emit(Instruction::ReadAggregateIndex {
                        dst: field,
                        base: value,
                        index,
                    });
                    let Normal(()) =
                        self.lower_pattern_decision(element, field, ty, fail, bindings)?
                    else {
                        return Ok(Diverged);
                    };
                }
            }
            CheckedPatternKind::Struct(fields) => {
                for (declaration, pattern) in fields {
                    if !self.pattern_requires_value(pattern) {
                        continue;
                    }
                    let field_ref = self.aggregate_field_ref(&declaration, expected)?;
                    let signature = self.catalog.field(&declaration).ok_or(
                        MirLoweringError::MissingBinding("struct pattern field signature"),
                    )?;
                    let TyKind::Struct(owner) = expected.kind() else {
                        return Err(MirLoweringError::MissingBinding(
                            "checked struct pattern type",
                        ));
                    };
                    let structure = self
                        .planner
                        .catalog
                        .structure(&owner.declaration)
                        .ok_or(MirLoweringError::MissingBinding("struct pattern layout"))?;
                    let substitution = structure
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(owner.arguments.iter().cloned())
                        .collect();
                    let ty = signature.ty.substitute(&substitution);
                    let ty_concrete = self.semantic_type(&ty)?;
                    if ty_concrete.is_never() {
                        return Ok(self.diverge());
                    }
                    let member = self.alloc_temp(ty_concrete);
                    self.emit(Instruction::ReadAggregateField {
                        dst: member,
                        base: value,
                        field: field_ref,
                    });
                    let Normal(()) =
                        self.lower_pattern_decision(pattern, member, &ty, fail, bindings)?
                    else {
                        return Ok(Diverged);
                    };
                }
            }
        }
        Ok(Normal(()))
    }

    fn lower_or_pattern(
        &mut self,
        mut alternatives: Vec<PatternId>,
        value: MirValue,
        expected: &Ty,
        fail: Option<BlockId>,
        bindings: &mut Vec<PatternBinding>,
    ) -> Lowered<()> {
        if alternatives.is_empty() {
            return Err(MirLoweringError::MissingBinding(
                "checked pattern alternatives",
            ));
        }
        let irrefutable = alternatives
            .iter()
            .position(|alternative| self.source_body().patterns[alternative].irrefutable);
        if let Some(index) = irrefutable {
            alternatives.truncate(index + 1);
        } else if fail.is_none() {
            return Err(MirLoweringError::MissingBinding(
                "alternative pattern failure continuation",
            ));
        }

        let success = self.new_block();
        let mut canonical = HashMap::<String, MirValue>::new();
        let mut has_success = false;
        for (index, alternative) in alternatives.iter().copied().enumerate() {
            let last = index + 1 == alternatives.len();
            let next = if last {
                if irrefutable.is_some() { None } else { fail }
            } else {
                Some(self.new_block())
            };
            let mut branch_bindings = Vec::new();
            let Normal(()) = self.lower_pattern_decision(
                alternative,
                value,
                expected,
                next,
                &mut branch_bindings,
            )?
            else {
                if !last {
                    self.switch_to_block(next.expect("non-final alternative"));
                }
                continue;
            };

            if has_success && branch_bindings.len() != canonical.len() {
                return Err(MirLoweringError::MissingBinding(
                    "checked alternative bindings",
                ));
            }
            let mut arguments = Vec::with_capacity(branch_bindings.len());
            for PatternBinding { binding, value } in branch_bindings {
                let merged = if let Some(merged) = canonical.get(&binding.name) {
                    *merged
                } else {
                    if has_success {
                        return Err(MirLoweringError::MissingBinding(
                            "checked alternative binding",
                        ));
                    }

                    let semantic = self.semantic_type(&binding.ty)?;
                    let merged = self.alloc_temp(semantic);
                    canonical.insert(binding.name.clone(), merged);
                    bindings.push(PatternBinding {
                        binding,
                        value: merged,
                    });
                    merged
                };
                arguments.push((merged, value));
            }
            self.jump_with_arguments(success, &arguments);
            has_success = true;
            if !last {
                self.switch_to_block(
                    next.ok_or(MirLoweringError::MissingBinding("alternative continuation"))?,
                );
            }
        }
        self.switch_to_block(success);
        if has_success {
            Ok(Normal(()))
        } else {
            Ok(self.diverge())
        }
    }

    /// Ignored children need no projection, but checked names that denote variants
    /// still require a decision. Static field/access validation remains HIR-owned.
    fn pattern_requires_value(&self, pattern: PatternId) -> bool {
        match &self.source_body().patterns[&pattern].kind {
            CheckedPatternKind::Wildcard => false,
            CheckedPatternKind::Tuple(elements) => elements
                .iter()
                .any(|(_, element)| self.pattern_requires_value(*element)),
            CheckedPatternKind::Struct(fields) => fields
                .iter()
                .any(|(_, pattern)| self.pattern_requires_value(*pattern)),
            CheckedPatternKind::Or(alternatives) => {
                for alternative in alternatives {
                    if self.pattern_requires_value(*alternative) {
                        return true;
                    }
                    if self.source_body().patterns[alternative].irrefutable {
                        break;
                    }
                }
                false
            }
            CheckedPatternKind::Binding(_)
            | CheckedPatternKind::Constant(_)
            | CheckedPatternKind::Range { .. }
            | CheckedPatternKind::Variant { .. } => true,
        }
    }

    pub(in crate::source::lower) fn publish_declaration_bindings(
        &mut self,
        pattern: PatternId,
        bindings: Vec<PatternBinding>,
    ) -> Result<(), MirLoweringError> {
        let mut values = bindings
            .into_iter()
            .map(|binding| (binding.binding.id, binding.value))
            .collect::<HashMap<_, _>>();
        let mut ordered = Vec::new();
        let mut pending = vec![pattern];
        while let Some(pattern) = pending.pop() {
            match &self.source_body().patterns[&pattern].kind {
                CheckedPatternKind::Binding(binding) => {
                    let value =
                        values
                            .remove(&binding.id)
                            .ok_or(MirLoweringError::MissingBinding(
                                "checked declaration binding value",
                            ))?;
                    ordered.push(PatternBinding {
                        binding: binding.clone(),
                        value,
                    });
                }
                CheckedPatternKind::Or(alternatives) => {
                    pending.extend(alternatives.first().copied())
                }
                CheckedPatternKind::Tuple(fields) | CheckedPatternKind::Variant { fields, .. } => {
                    pending.extend(fields.iter().rev().map(|(_, pattern)| *pattern))
                }
                CheckedPatternKind::Struct(fields) => {
                    pending.extend(fields.iter().rev().map(|(_, pattern)| *pattern))
                }
                CheckedPatternKind::Wildcard
                | CheckedPatternKind::Constant(_)
                | CheckedPatternKind::Range { .. } => {}
            }
        }
        if !values.is_empty() {
            return Err(MirLoweringError::MissingBinding(
                "checked declaration bindings",
            ));
        }
        self.publish_pattern_bindings(ordered)
    }

    /// Finish extraction before allocating capture cells or making any new debug
    /// binding visible. Or alternatives have already merged their raw leaf values.
    pub(in crate::source::lower) fn publish_pattern_bindings(
        &mut self,
        bindings: Vec<PatternBinding>,
    ) -> Result<(), MirLoweringError> {
        let mut staged = Vec::with_capacity(bindings.len());
        for PatternBinding { binding, value } in bindings {
            let local = self.bind_local(&binding)?;
            let value = if self.cell_locals.contains(&binding.id) {
                let cell = self
                    .alloc_carried_temp(self.local_type(local)?.clone(), Some(MirCarrier::Cell));
                self.emit(Instruction::MakeCell { dst: cell, value });
                cell
            } else {
                value
            };
            staged.push((local, value));
        }
        for (local, value) in &staged {
            self.emit(Instruction::StoreLocal {
                local: *local,
                src: *value,
            });
        }
        for (local, _) in staged {
            self.introduce_debug_local(local);
        }
        Ok(())
    }

    fn lower_enum_pattern(
        &mut self,
        declaration: DefinitionId,
        fields: Vec<(usize, PatternId)>,
        value: MirValue,
        expected: &Ty,
        fail: BlockId,
        bindings: &mut Vec<PatternBinding>,
    ) -> Lowered<()> {
        let Normal((slot, payload)) = self.enter_variant(&declaration, value, expected, fail)?
        else {
            return Ok(Diverged);
        };
        for (index, field) in fields {
            let ty = payload.get(index).ok_or(MirLoweringError::MissingBinding(
                "checked variant pattern slot",
            ))?;
            if !self.pattern_requires_value(field) {
                continue;
            }
            let Normal(member) = self.read_enum_field(expected, value, slot, index)? else {
                return Ok(Diverged);
            };
            let Normal(()) =
                self.lower_pattern_decision(field, member, ty, Some(fail), bindings)?
            else {
                return Ok(Diverged);
            };
        }
        Ok(Normal(()))
    }

    fn enter_variant(
        &mut self,
        declaration: &DefinitionId,
        value: MirValue,
        expected: &Ty,
        fail: BlockId,
    ) -> Lowered<(usize, Vec<Ty>)> {
        let signature = self
            .planner
            .catalog
            .variant(declaration)
            .ok_or(MirLoweringError::MissingBinding("enum variant signature"))?;
        let enumeration = self
            .planner
            .catalog
            .enumeration(&signature.owner)
            .ok_or(MirLoweringError::MissingBinding("enum pattern layout"))?;
        let arguments = match expected.kind() {
            TyKind::Enum(owner) if owner.declaration == enumeration.id => &owner.arguments,
            _ => {
                return Err(MirLoweringError::MissingBinding(
                    "checked enum pattern type",
                ));
            }
        };
        if arguments.len() != enumeration.generic_params.len() {
            return Err(MirLoweringError::MissingBinding(
                "checked enum type arguments",
            ));
        }
        let substitution = enumeration
            .generic_params
            .iter()
            .cloned()
            .zip(arguments.iter().cloned())
            .collect();
        let payload = signature
            .payload
            .iter()
            .map(|ty| ty.substitute(&substitution))
            .collect::<Vec<_>>();
        let slot = signature.slot;

        let cond = self.test_enum_variant(expected, value, slot)?;
        let next = self.new_block();
        self.set_terminator(Terminator::Branch {
            cond,
            then_block: next,
            else_block: fail,
        });
        self.switch_to_block(next);
        // A binding-free pattern still cannot enter an uninhabited variant.
        for member in &payload {
            if self.semantic_type(member)?.is_never() {
                return Ok(self.diverge());
            }
        }
        Ok(Normal((slot, payload)))
    }
}
