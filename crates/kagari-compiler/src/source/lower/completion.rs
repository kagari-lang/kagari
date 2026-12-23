//! Normal completion supplies only what its consumer needs. Divergence supplies no edge.
use super::{MirLoweringError, state::FunctionLowerer};
use kagari_exec::abi::representation::ValueType;
use kagari_mir::{
    ids::BlockId,
    instruction::{Instruction, MirValue, OperationResult, Terminator, ValueBuffer},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

/// Allocate condition destinations only when an edge actually reaches them.
/// For example, `ready && fail()` has a false exit but no true exit.
pub(super) enum Demand<'a> {
    Value,
    Discard,
    Condition {
        on_true: &'a mut Option<BlockId>,
        on_false: &'a mut Option<BlockId>,
    },
}

pub(super) enum Join {
    Unreached,
    Branched,
    Block(BlockId),
}

#[must_use]
pub(super) enum Completion<T = MirValue> {
    Normal(T),
    Diverged,
}

pub(super) type Lowered<T = MirValue> = Result<Completion<T>, MirLoweringError>;

impl Completion<Option<MirValue>> {
    pub(super) fn value(self) -> Lowered {
        match self {
            Self::Normal(Some(value)) => Ok(Completion::Normal(value)),
            Self::Normal(None) => Err(MirLoweringError::MissingBinding(
                "required expression value",
            )),
            Self::Diverged => Ok(Completion::Diverged),
        }
    }
}

impl<T> Completion<T> {
    pub(super) fn map<U>(self, f: impl FnOnce(T) -> U) -> Completion<U> {
        match self {
            Self::Normal(value) => Completion::Normal(f(value)),
            Self::Diverged => Completion::Diverged,
        }
    }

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

    pub(super) fn return_demand(&self) -> Demand<'static> {
        if self.function.return_type == ValueType::Unit {
            Demand::Discard
        } else {
            Demand::Value
        }
    }

    pub(super) fn implicit_unit(
        &mut self,
        demand: &Demand<'_>,
    ) -> Result<Option<MirValue>, MirLoweringError> {
        matches!(demand, Demand::Value)
            .then(|| self.lower_unit())
            .transpose()
    }

    /// The operation itself can perform effects or suspend, even when it cannot return.
    pub(super) fn emit_operation(
        &mut self,
        result: Ty,
        demand: &Demand<'_>,
        build: impl FnOnce(OperationResult) -> Instruction,
    ) -> Lowered<Option<MirValue>> {
        Ok(if result.is_never() {
            self.emit(build(OperationResult::Diverges));
            self.diverge()
        } else if matches!(demand, Demand::Discard) && result == Ty::builtin(BuiltinType::Unit) {
            self.emit(build(OperationResult::DiscardUnit));
            Completion::Normal(None)
        } else {
            self.emit_value(result, |dst| build(OperationResult::Value(dst)))?
                .map(Some)
        })
    }

    /// For checked operations that always define a result on success.
    pub(super) fn emit_value(
        &mut self,
        result: Ty,
        build: impl FnOnce(MirValue) -> Instruction,
    ) -> Lowered {
        let dst = self.alloc_temp(result)?;
        self.emit(build(dst));
        Ok(Completion::Normal(dst))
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
            None => self.alloc_temp(self.register_type(value)?.clone())?,
        };
        self.jump_with_arguments(join, &[(parameter, value)]);
        self.planner.check()
    }

    pub(super) fn join_arm(
        &mut self,
        join: &mut Join,
        demand: &Demand<'_>,
        output: Completion<Option<MirValue>>,
    ) -> Result<(), MirLoweringError> {
        let Completion::Normal(value) = output else {
            return Ok(());
        };
        if matches!(demand, Demand::Condition { .. }) {
            *join = Join::Branched;
            return Ok(());
        }
        let block = match *join {
            Join::Block(block) => block,
            Join::Unreached => {
                let block = self.new_block();
                *join = Join::Block(block);
                block
            }
            Join::Branched => unreachable!("fixed demand across arms"),
        };
        if let Some(value) = value {
            self.jump_with_value(block, value)?;
        } else {
            self.set_terminator(Terminator::Jump(block));
        }
        Ok(())
    }

    pub(super) fn finish_join(&mut self, join: Join) -> Completion<Option<MirValue>> {
        match join {
            Join::Unreached => Completion::Diverged,
            Join::Branched => Completion::Normal(None),
            Join::Block(block) => {
                self.switch_to_block(block);
                Completion::Normal(
                    self.function.blocks[block.index()]
                        .parameters
                        .first()
                        .copied(),
                )
            }
        }
    }
}
