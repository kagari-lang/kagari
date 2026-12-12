//! A normal path supplies a value. A closed path supplies no operand to its parent.
use super::{MirLoweringError, state::FunctionLowerer};
use kagari_exec::abi::representation::ValueType;
use kagari_mir::{
    ids::BlockId,
    instruction::{Instruction, MirValue, OperationResult, Terminator, ValueBuffer},
};
use kagari_types::ty::Ty;

#[must_use]
pub(super) enum Completion<T = MirValue> {
    Normal(T),
    Diverged,
}

pub(super) type Lowered<T = MirValue> = Result<Completion<T>, MirLoweringError>;

impl<T> Completion<T> {
    /// Only for operations whose checked contract requires normal output.
    pub(super) fn required(self, context: &'static str) -> Result<T, MirLoweringError> {
        match self {
            Self::Normal(value) => Ok(value),
            Self::Diverged => Err(MirLoweringError::MissingBinding(context)),
        }
    }
}

impl FunctionLowerer<'_, '_> {
    /// Keep the declared signature and entry origin, without planning an
    /// executable body that could consume an uninhabited argument.
    pub(super) fn close_impossible_entry(&mut self) -> bool {
        if !self
            .function
            .params
            .iter()
            .any(|param| param.ty == ValueType::Never)
        {
            return false;
        }
        self.with_debug_span(self.function.debug.source_span, |this| {
            this.set_terminator(Terminator::Unreachable);
        });
        true
    }

    pub(super) fn load_parameters(&mut self) -> Result<ValueBuffer, MirLoweringError> {
        (0..self.function.params.len())
            .map(|i| self.load_local(self.function.params[i].local))
            .collect()
    }

    /// The operation itself can perform effects or suspend, even when it cannot return.
    pub(super) fn emit_operation(
        &mut self,
        result: Ty,
        build: impl FnOnce(OperationResult) -> Instruction,
    ) -> Completion {
        if result.is_never() {
            self.emit(build(OperationResult::Diverges));
            self.diverge()
        } else {
            self.emit_value(result, |dst| build(OperationResult::Value(dst)))
        }
    }

    /// For checked operations that always define a result on success.
    pub(super) fn emit_value(
        &mut self,
        result: Ty,
        build: impl FnOnce(MirValue) -> Instruction,
    ) -> Completion {
        let dst = self.alloc_temp(result);
        self.emit(build(dst));
        Completion::Normal(dst)
    }

    pub(super) fn diverge<T>(&mut self) -> Completion<T> {
        self.set_terminator(Terminator::Unreachable);
        Completion::Diverged
    }

    /// Form a block parameter only when the first normal predecessor arrives.
    pub(super) fn jump_with_value(
        &mut self,
        join: BlockId,
        value: MirValue,
    ) -> Result<(), MirLoweringError> {
        let parameter = match self.function.blocks[join.index()].parameters.first() {
            Some(&parameter) => parameter,
            None => self.alloc_temp(self.register_type(value)?.clone()),
        };
        self.jump_with_arguments(join, &[(parameter, value)]);
        self.planner.check()
    }

    pub(super) fn finish_value_join(&mut self, join: BlockId) -> Completion {
        self.switch_to_block(join);
        match self.function.blocks[join.index()].parameters.first() {
            Some(&parameter) => Completion::Normal(parameter),
            None => self.diverge(),
        }
    }
}
