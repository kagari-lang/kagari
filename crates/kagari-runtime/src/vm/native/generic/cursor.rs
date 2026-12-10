//! String cursor progress held until the native result can be delivered.

use crate::{
    native::{binding::NativeFault, payload::NativeData},
    vm::Fault,
};

use super::{GenericCtx, GenericOutput, GenericValue, ValueData};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CursorPosition {
    Start,
    At(usize),
    Done,
}

// SAFETY: this is fixed-size data containing only a byte offset and a tag.
unsafe impl NativeData for CursorPosition {}

pub(super) struct CursorAdvance {
    owner: ValueData,
    before: CursorPosition,
    after: CursorPosition,
}

impl<'scope> GenericCtx<'scope, '_> {
    pub(crate) fn finish_string_cursor(
        &mut self,
        owner: GenericValue<'scope>,
        before: CursorPosition,
        after: CursorPosition,
        output: GenericOutput<'scope>,
    ) -> Result<GenericOutput<'scope>, NativeFault> {
        if self.scope.parent.is_some()
            || self.scope.cursor.is_some()
            || !matches!(
                output,
                GenericOutput::Option(_) | GenericOutput::OptionPair(_)
            )
        {
            return Err(NativeFault::Failed("invalid String cursor completion"));
        }
        if before != after {
            self.carrier(&owner)?;
            self.scope.cursor = Some(CursorAdvance {
                owner: owner.data,
                before,
                after,
            });
        }
        Ok(output)
    }

    pub(super) fn commit_string_cursor(&mut self) -> Result<(), Fault> {
        let Some(step) = self.scope.cursor.take() else {
            return Ok(());
        };
        self.execution.check_native_exit()?;
        let owner = self.mint(step.owner);
        let updated = self.edit::<CursorPosition, _>(&owner, |position| {
            if *position != step.before {
                return false;
            }
            *position = step.after;
            true
        })?;
        if !updated {
            return Err(NativeFault::Failed("String cursor changed during next").into());
        }
        Ok(())
    }
}
