//! Condition consumers share their destinations through nested logical expressions.
mod ranges;

use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Demand, Join, Lowered,
    },
    state::{FunctionLowerer, LoopExit, LoopScope},
};
use kagari_hir::hir::{
    expr::{Condition, ops::BinaryOp},
    ids::{BlockId, ExprId, PatternId},
};
use kagari_mir::{
    ids::BlockId as MirBlockId,
    instruction::{Constant, MirValue, Terminator},
    passes::OptLevel,
};
use kagari_sema::typeck::table::ResolvedIteration;
use kagari_types::{
    language::{Protocol, binding},
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use ranges::IntegerRange;

impl FunctionLowerer<'_, '_> {
    /// Leave the success path selected with its bindings in scope. A pattern
    /// can still fail even when its success payload is uninhabited.
    pub(in crate::source::lower) fn enter_condition(
        &mut self,
        condition: Condition,
    ) -> Result<(bool, Option<MirBlockId>), MirLoweringError> {
        match condition {
            Condition::Expr(expr) => {
                let mut on_true = None;
                let mut on_false = None;
                let _ = self.lower_into(
                    expr,
                    &mut Demand::Condition {
                        on_true: &mut on_true,
                        on_false: &mut on_false,
                    },
                )?;
                if let Some(block) = on_true {
                    self.switch_to_block(block);
                }
                Ok((on_true.is_some(), on_false))
            }
            Condition::Binding {
                pattern,
                initializer,
            } => {
                let Normal(value) = self.lower_expr(initializer)? else {
                    return Ok((false, None));
                };
                let ty = self
                    .expression_type(initializer)
                    .ok_or(MirLoweringError::MissingExprType(initializer))?;
                let fail = self.new_block();
                let mut bindings = Vec::new();
                let Normal(()) =
                    self.lower_pattern_decision(pattern, value, &ty, Some(fail), &mut bindings)?
                else {
                    return Ok((false, Some(fail)));
                };
                self.publish_pattern_bindings(bindings)?;
                Ok((true, Some(fail)))
            }
        }
    }

    pub(super) fn lower_if(
        &mut self,
        condition: Condition,
        then_branch: BlockId,
        else_branch: Option<ExprId>,
        demand: &mut Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let outer_scope = self.current_scope;
        let (success, mut failure) = self.enter_condition(condition)?;
        let mut join = if else_branch.is_none() && self.can_skip_arm_jump(demand) {
            failure.take().map_or(Join::Unreached, Join::Block)
        } else {
            Join::Unreached
        };
        if success {
            let output = if else_branch.is_some() {
                self.lower_block(then_branch, demand)?
            } else {
                match self.lower_block(then_branch, &mut Demand::Discard)? {
                    Normal(_) => Normal(self.implicit_unit(demand)?),
                    Diverged => Diverged,
                }
            };
            self.join_arm(&mut join, demand, output)?;
        }
        self.current_scope = outer_scope;
        if let Some(block) = failure {
            self.switch_to_block(block);
            let output = match else_branch {
                Some(expr) => self.lower_into(expr, demand)?,
                None => Normal(self.implicit_unit(demand)?),
            };
            self.join_arm(&mut join, demand, output)?;
        }
        Ok(self.finish_join(join))
    }

    /// The branch itself belongs to the tested operand. In inspection builds
    /// the skipped arm still needs the enclosing statement's stop at its jump.
    fn can_skip_arm_jump(&self, demand: &Demand<'_>) -> bool {
        matches!(demand, Demand::Discard)
            && self.planner.options.optimization.level == OptLevel::Release
    }

    pub(super) fn lower_short_circuit(
        &mut self,
        lhs: ExprId,
        op: BinaryOp,
        rhs: ExprId,
        demand: &mut Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let short_value = match op {
            BinaryOp::AndAnd => false,
            BinaryOp::OrOr => true,
            _ => unreachable!("checked logical operator"),
        };
        let mut local_short = None;
        let short = match demand {
            Demand::Condition { on_true, on_false } => {
                if short_value {
                    &mut **on_true
                } else {
                    &mut **on_false
                }
            }
            _ => &mut local_short,
        };
        let mut next = None;
        let mut left = if short_value {
            Demand::Condition {
                on_true: short,
                on_false: &mut next,
            }
        } else {
            Demand::Condition {
                on_true: &mut next,
                on_false: short,
            }
        };
        let Normal(_) = self.lower_into(lhs, &mut left)? else {
            return Ok(Diverged);
        };
        let mut join = Join::Unreached;
        if let Some(block) = *short {
            match demand {
                Demand::Condition { .. } => join = Join::Branched,
                Demand::Discard if self.can_skip_arm_jump(demand) => join = Join::Block(block),
                Demand::Discard | Demand::Value => {
                    self.switch_to_block(block);
                    let value = matches!(demand, Demand::Value)
                        .then(|| {
                            self.lower_constant(Constant::Bool(short_value), BuiltinType::Bool)
                        })
                        .transpose()?;
                    self.join_arm(&mut join, demand, Normal(value))?;
                }
            }
        }
        if let Some(block) = next {
            self.switch_to_block(block);
            let output = self.lower_into(rhs, demand)?;
            self.join_arm(&mut join, demand, output)?;
        }
        Ok(self.finish_join(join))
    }

    pub(super) fn lower_loop_expr(
        &mut self,
        body: BlockId,
        demand: &Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let body_block = self.new_block();
        let exit_block = self.new_block();
        self.set_terminator(Terminator::Jump(body_block));
        self.switch_to_block(body_block);
        let exit = if matches!(demand, Demand::Discard) {
            LoopExit::Discard
        } else {
            LoopExit::Value
        };
        self.lower_loop_body(
            body,
            LoopScope {
                continue_block: body_block,
                break_block: exit_block,
                exit,
                reachable: false,
            },
        )?;
        if self.current_block_terminated() {
            return Ok(Diverged);
        }
        Ok(self.finish_join(Join::Block(exit_block)))
    }

    pub(super) fn lower_break(&mut self, operand: Option<ExprId>) -> Lowered<Option<MirValue>> {
        let scope = self
            .loops
            .last()
            .copied()
            .ok_or(MirLoweringError::InvalidLoopControl)?;
        let mut demand = match scope.exit {
            LoopExit::Value => Demand::Value,
            LoopExit::Discard => Demand::Discard,
        };
        let value = if let Some(expr) = operand {
            let Normal(value) = self.lower_into(expr, &mut demand)? else {
                return Ok(Diverged);
            };
            value
        } else {
            self.implicit_unit(&demand)?
        };
        self.loops.last_mut().expect("active loop").reachable = true;
        if let Some(value) = value {
            self.jump_with_value(scope.break_block, value)?;
        } else {
            self.set_terminator(Terminator::Jump(scope.break_block));
        }
        Ok(Diverged)
    }

    pub(super) fn lower_while(
        &mut self,
        condition: Condition,
        body: BlockId,
        demand: &Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let cond_block = self.new_block();

        self.set_terminator(Terminator::Jump(cond_block));

        self.switch_to_block(cond_block);
        let outer_scope = self.current_scope;
        let (success, failure) = self.enter_condition(condition)?;
        if success {
            let exit_block = failure.unwrap_or_else(|| self.new_block());
            self.lower_loop_body(
                body,
                LoopScope {
                    continue_block: cond_block,
                    break_block: exit_block,
                    exit: LoopExit::Discard,
                    reachable: failure.is_some(),
                },
            )?;
        } else if let Some(exit_block) = failure {
            self.switch_to_block(exit_block);
        }
        self.current_scope = outer_scope;
        if self.current_block_terminated() {
            return Ok(Diverged);
        }
        Ok(Normal(self.implicit_unit(demand)?))
    }

    /// Conditional loops have an exit edge already. An unconditional loop
    /// acquires one only when lowering reaches a break in its own scope.
    fn lower_loop_body(&mut self, body: BlockId, scope: LoopScope) -> Result<(), MirLoweringError> {
        self.loops.push(scope);
        if let Normal(_) = self.lower_block(body, &mut Demand::Discard)? {
            self.set_terminator(Terminator::Jump(scope.continue_block));
        }
        let scope = self.loops.pop().expect("active loop");
        self.switch_to_block(scope.break_block);
        if !scope.reachable {
            self.set_terminator(Terminator::Unreachable);
        }
        Ok(())
    }

    pub(super) fn lower_for(
        &mut self,
        pattern: PatternId,
        iterable: ExprId,
        body: BlockId,
        fact: ResolvedIteration,
        demand: &Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let Normal(source) = self.lower_expr(iterable)? else {
            return Ok(Diverged);
        };
        // The expression's value precedes coercions. Only the final result
        // selects the loop protocol, even when the value was a concrete range.
        let concrete = self.expr_semantic_type(iterable)?;
        if self.register_type(source)? == &concrete
            && let Some(range) = IntegerRange::select(&concrete)
        {
            if self.semantic_type(&fact.item)? != *range.item {
                return Err(MirLoweringError::MissingBinding("integer range item type"));
            }
            return self.lower_integer_for(pattern, source, range, body, demand);
        }
        let receiver = self
            .source_body()
            .result(iterable)
            .ok_or(MirLoweringError::MissingExprType(iterable))?
            .ty
            .clone();
        let Normal(iterator) = self.lower_applied_operator(
            fact.into_interface,
            receiver,
            &self.protocol_method(Protocol::Iterable, 0)?,
            &[source],
        )?
        else {
            return Ok(Diverged);
        };
        let next_block = self.new_block();
        let body_block = self.new_block();
        let exit = self.new_block();
        self.set_terminator(Terminator::Jump(next_block));
        self.switch_to_block(next_block);
        let Normal(value) = self.lower_applied_operator(
            fact.next_interface,
            fact.iterator,
            &self.protocol_method(Protocol::Iterator, 0)?,
            &[iterator],
        )?
        else {
            return Err(MirLoweringError::MissingBinding(
                "Iterator::next must produce Option",
            ));
        };
        let option = self
            .planner
            .catalog
            .enumeration(&binding::option_declaration())
            .ok_or(MirLoweringError::MissingBinding("Option declaration"))?;
        let optional = Ty::enumeration(NominalTy {
            declaration: option.id.clone(),
            arguments: vec![fact.item.clone()],
            associated_types: Default::default(),
        });
        let some = self.test_enum_variant(&optional, value, 0)?;
        self.set_terminator(Terminator::Branch {
            cond: some,
            then_block: body_block,
            else_block: exit,
        });
        self.switch_to_block(body_block);
        let mut bindings = Vec::new();
        let outer_scope = self.current_scope;
        if let Normal(item) = self.read_enum_field(&optional, value, 0, 0)?
            && let Normal(()) =
                self.lower_pattern_decision(pattern, item, &fact.item, Some(exit), &mut bindings)?
        {
            self.publish_pattern_bindings(bindings)?;
            self.lower_loop_body(
                body,
                LoopScope {
                    continue_block: next_block,
                    break_block: exit,
                    exit: LoopExit::Discard,
                    reachable: true,
                },
            )?;
        } else {
            self.switch_to_block(exit);
        }
        self.current_scope = outer_scope;
        Ok(Normal(self.implicit_unit(demand)?))
    }
}
