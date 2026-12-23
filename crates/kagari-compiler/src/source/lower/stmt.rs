use crate::source::{
    elaborate::model::{CheckedPatternKind, CheckedStmtKind},
    lower::{
        MirLoweringError,
        completion::{
            Completion::{Diverged, Normal},
            Demand, Lowered,
        },
        state::FunctionLowerer,
    },
};
use kagari_hir::hir::ids::{BlockId, StmtId};
use kagari_mir::{instruction::MirValue, passes::OptLevel};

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
            None => Ok(Normal(self.implicit_unit(demand)?)),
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
                self.commit_place(location, op, src)?;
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
                    self.with_debug_span(span, |this| this.lower_unit())?;
                }
                Ok(())
            }
        }
    }
}
