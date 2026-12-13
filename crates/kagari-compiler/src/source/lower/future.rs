//! Async callables lower to an ordinary cold factory and a private resume body.
use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Demand, Lowered,
    },
    state::FunctionLowerer,
};

use kagari_hir::hir::ids::ExprId;
use kagari_mir::{
    ids::InstanceId,
    instruction::{Instruction, MirValue, Terminator, ValueBuffer},
};
use kagari_types::ty::Ty;

impl FunctionLowerer<'_, '_> {
    pub(super) fn mark_resume(&mut self) {
        if self.instance.is_future_body() {
            self.effects.may_suspend = true;
            self.function.name.push_str("$resume");
        }
    }

    pub(super) fn lower_future_factory(&mut self) -> Result<(), MirLoweringError> {
        let function = self
            .planner
            .enqueue_resume(&self.instance, self.function.debug.source_span)?;
        let arguments = self.load_parameters()?;
        let future = self
            .function
            .semantic
            .result
            .clone()
            .ok_or(MirLoweringError::MissingBinding("Future factory result"))?;
        let dst = self.make_future(function, arguments, future);
        self.set_terminator(Terminator::Return(Some(dst)));
        Ok(())
    }

    pub(super) fn make_future(
        &mut self,
        function: InstanceId,
        arguments: ValueBuffer,
        future: Ty,
    ) -> MirValue {
        let dst = self.alloc_temp(future.clone());
        self.emit(Instruction::MakeFuture {
            dst,
            function,
            arguments,
            future,
        });
        dst
    }

    pub(super) fn lower_await(
        &mut self,
        site: ExprId,
        operand: ExprId,
        demand: &Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        if !self.instance.is_future_body() {
            return Err(MirLoweringError::MissingBinding("await resume body"));
        }
        let Normal(value) = self.lower_expr(operand)? else {
            return Ok(Diverged);
        };
        let ty = self
            .expression_type(operand)
            .ok_or(MirLoweringError::MissingExprType(operand))?;
        let future = self.semantic_type(&ty)?;
        let result = self.expr_semantic_type(site)?;
        Ok(
            self.emit_operation(result, demand, |dst| Instruction::Await {
                dst,
                value,
                future,
            }),
        )
    }
}
