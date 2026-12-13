use crate::source::elaborate::model::{CheckedPatternKind, CheckedStmtKind};
use crate::source::{
    lower::{
        MirLoweringError,
        completion::{
            Completion::{Diverged, Normal},
            Demand, Lowered,
        },
        state::{FunctionLowerer, LoopExit, LoopScope},
    },
    types,
};
use kagari_types::{
    language::{Protocol, binding},
    ty::{NominalTy, Ty, TyKind},
};

use kagari_hir::hir::{
    expr::Condition,
    ids::{BlockId, ExprId, PatternId, StmtId},
};
use kagari_mir::{
    instruction::{MirValue, Terminator},
    passes::OptLevel,
};
use kagari_sema::typeck::table::ResolvedIteration;

impl FunctionLowerer<'_, '_> {
    pub(super) fn lower_block(
        &mut self,
        block_id: BlockId,
        demand: &mut Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let previous_scope = self.current_scope;
        let result = self.lower_block_inner(block_id, demand);
        self.current_scope = previous_scope;
        result
    }

    fn lower_block_inner(
        &mut self,
        block_id: BlockId,
        demand: &mut Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        self.planner.check()?;
        let block = self.source_body().blocks[&block_id].clone();
        for stmt in &block.statements {
            if self.current_block_terminated() {
                return Ok(Diverged);
            }
            self.lower_stmt(*stmt)?;
        }

        if self.current_block_terminated() {
            return Ok(Diverged);
        }
        match block.tail {
            Some(expr) => self.lower_into(expr, demand),
            None => Ok(Normal(self.implicit_unit(demand))),
        }
    }

    fn lower_stmt(&mut self, stmt_id: StmtId) -> Result<(), MirLoweringError> {
        self.planner.check()?;
        let span = self.source_body().statements[&stmt_id].span;
        self.with_debug_span(span, |this| this.lower_stmt_inner(stmt_id))
    }

    fn lower_stmt_inner(&mut self, stmt_id: StmtId) -> Result<(), MirLoweringError> {
        let stmt = self.source_body().statements[&stmt_id].clone();
        match stmt.kind {
            CheckedStmtKind::Declaration => Ok(()),
            CheckedStmtKind::Binding {
                pattern,
                initializer,
                else_block,
            } => {
                if else_block.is_none()
                    && matches!(
                        self.source_body().patterns[&pattern].kind,
                        CheckedPatternKind::Wildcard
                    )
                {
                    let _ = self.lower_into(initializer, &mut Demand::Discard)?;
                    return Ok(());
                }
                let Normal(src) = self.lower_expr(initializer)? else {
                    return Ok(());
                };
                let ty = self
                    .source_body()
                    .result(initializer)
                    .ok_or(MirLoweringError::MissingExprType(initializer))?
                    .ty
                    .clone();
                let mut bindings = Vec::new();
                let failure = else_block.map(|block| (block, self.new_block()));
                let success_path = self.lower_pattern_decision(
                    pattern,
                    src,
                    &ty,
                    failure.map(|(_, dst)| dst),
                    &mut bindings,
                )?;
                if let Some((block, dst)) = failure {
                    let success = self.current_block;
                    self.switch_to_block(dst);
                    if let Normal(_) = self.lower_block(block, &mut Demand::Discard)? {
                        return Err(MirLoweringError::MissingBinding("binding else completed"));
                    }
                    self.switch_to_block(success);
                }
                match success_path {
                    Normal(()) => self.publish_declaration_bindings(pattern, bindings),
                    Diverged => Ok(()),
                }
            }
            CheckedStmtKind::Assign { target, value, op } => {
                let Normal(location) = self.prepare_place(target)? else {
                    return Ok(());
                };
                let Normal(src) = self.lower_expr(value)? else {
                    return Ok(());
                };
                let numeric = match (
                    op,
                    (self
                        .source_body()
                        .places
                        .get(&target)
                        .map(|place| place.ty.clone()))
                    .map(Ty::into_kind),
                    (self.expression_type(value)).map(Ty::into_kind),
                ) {
                    (Some(op), Some(TyKind::Builtin(input)), Some(TyKind::Builtin(rhs))) => {
                        types::lower_numeric_operation(op, input, rhs)
                    }
                    _ => None,
                };
                self.commit_place(location, op, numeric, src)?;
                Ok(())
            }
            CheckedStmtKind::EvaluatePlace(target) => {
                if let Normal(_) = self.prepare_place(target)? {
                    return Err(MirLoweringError::MissingBinding(
                        "terminating target completed",
                    ));
                }
                Ok(())
            }
            CheckedStmtKind::EvaluateAssignment { target, value } => {
                if let Normal(_) = self.prepare_place(target)?
                    && let Normal(_) = self.lower_expr(value)?
                {
                    return Err(MirLoweringError::MissingBinding(
                        "terminating assignment completed",
                    ));
                }
                Ok(())
            }
            CheckedStmtKind::Return(expr) => {
                let value = match expr {
                    Some(expr) => self.lower_into(expr, &mut self.return_demand())?,
                    None => Normal(None),
                };
                if let Normal(value) = value {
                    self.set_terminator(Terminator::Return(value));
                }
                Ok(())
            }
            CheckedStmtKind::Expr(expr) => {
                let span = self.expression_span(expr);
                self.function.debug.statement_spans.push(span);
                let entry = self.current_block;
                let start = self.function.blocks[entry.index()].instructions.len();
                if let Normal(_) = self.lower_into(expr, &mut Demand::Discard)?
                    && self.planner.options.optimization.level != OptLevel::Release
                    && self.current_block == entry
                    && self.function.blocks[entry.index()].instructions.len() == start
                {
                    // A standalone `();` still owns a debugger stop when it has no other code.
                    self.with_debug_span(span, |this| this.lower_unit());
                }
                Ok(())
            }
            CheckedStmtKind::While { condition, body } => self.lower_while(condition, body),
            CheckedStmtKind::Loop(body) => self.lower_loop(body),
            CheckedStmtKind::For {
                pattern,
                iterable,
                body,
                iteration,
            } => self.lower_protocol_for(pattern, iterable, body, *iteration),
            CheckedStmtKind::Break | CheckedStmtKind::BreakValue(_) => {
                let scope = self
                    .loops
                    .last()
                    .copied()
                    .ok_or(MirLoweringError::InvalidLoopControl)?;
                let mut demand = match scope.exit {
                    LoopExit::Statement if matches!(stmt.kind, CheckedStmtKind::BreakValue(_)) => {
                        return Err(MirLoweringError::InvalidLoopControl);
                    }
                    LoopExit::Value => Demand::Value,
                    LoopExit::Statement | LoopExit::Discard => Demand::Discard,
                };
                let value = if let CheckedStmtKind::BreakValue(expr) = stmt.kind {
                    let Normal(value) = self.lower_into(expr, &mut demand)? else {
                        return Ok(());
                    };
                    value
                } else {
                    self.implicit_unit(&demand)
                };
                self.loops.last_mut().expect("active loop").reachable = true;
                if let Some(value) = value {
                    self.jump_with_value(scope.break_block, value)?;
                } else {
                    self.set_terminator(Terminator::Jump(scope.break_block));
                }
                Ok(())
            }
            CheckedStmtKind::Continue => {
                let scope = self
                    .loops
                    .last()
                    .copied()
                    .ok_or(MirLoweringError::InvalidLoopControl)?;
                self.set_terminator(Terminator::Jump(scope.continue_block));
                Ok(())
            }
        }
    }

    fn lower_while(&mut self, condition: Condition, body: BlockId) -> Result<(), MirLoweringError> {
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
                    exit: LoopExit::Statement,
                    reachable: failure.is_some(),
                },
            )?;
        } else if let Some(exit_block) = failure {
            self.switch_to_block(exit_block);
        }
        self.current_scope = outer_scope;
        Ok(())
    }

    fn lower_loop(&mut self, body: BlockId) -> Result<(), MirLoweringError> {
        let body_block = self.new_block();
        let exit_block = self.new_block();

        self.set_terminator(Terminator::Jump(body_block));
        self.switch_to_block(body_block);
        self.lower_loop_body(
            body,
            LoopScope {
                continue_block: body_block,
                break_block: exit_block,
                exit: LoopExit::Statement,
                reachable: false,
            },
        )?;
        Ok(())
    }

    /// Conditional loops have an exit edge already. An unconditional loop
    /// acquires one only when lowering reaches a break in its own scope.
    pub(super) fn lower_loop_body(
        &mut self,
        body: BlockId,
        scope: LoopScope,
    ) -> Result<(), MirLoweringError> {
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

    fn lower_protocol_for(
        &mut self,
        pattern: PatternId,
        iterable: ExprId,
        body: BlockId,
        fact: ResolvedIteration,
    ) -> Result<(), MirLoweringError> {
        let receiver = self
            .expression_type(iterable)
            .ok_or(MirLoweringError::MissingExprType(iterable))?;
        let Normal(source) = self.lower_expr(iterable)? else {
            return Ok(());
        };
        let Normal(iterator) = self.lower_applied_operator(
            fact.into_interface,
            receiver,
            &self.protocol_method(Protocol::Iterable, 0)?,
            &[source],
        )?
        else {
            return Ok(());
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
                    exit: LoopExit::Statement,
                    reachable: true,
                },
            )?;
        } else {
            self.switch_to_block(exit);
        }
        self.current_scope = outer_scope;
        Ok(())
    }
}
