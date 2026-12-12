//! String cursor progress held until the native result can be delivered.

use crate::{
    native::{binding::NativeFault, payload::NativeData},
    vm::Fault,
};

use super::{GenericCtx, GenericOutput, ValueData, lanes::BoundStorage};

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
    lane_count: usize,
    before: CursorPosition,
    after: CursorPosition,
}

impl<'scope> GenericCtx<'scope, '_> {
    pub(crate) fn finish_string_cursor(
        &mut self,
        owner: BoundStorage<'scope, CursorPosition>,
        before: CursorPosition,
        after: CursorPosition,
        output: GenericOutput<'scope>,
    ) -> Result<GenericOutput<'scope>, NativeFault> {
        self.carrier(&owner.value())?;
        self.carrier(&owner.value())?;
        let Some(cursor) = self.cursor.as_deref_mut() else {
            return Err(NativeFault::Failed("invalid String cursor completion"));
        };
        if cursor.is_some()
            || !matches!(
                output,
                GenericOutput::Option(_) | GenericOutput::OptionPair(_)
            )
        {
            return Err(NativeFault::Failed("invalid String cursor completion"));
        }
        if before != after {
            *cursor = Some(CursorAdvance {
                owner: owner.value().data,
                lane_count: owner.descriptor().layouts.len(),
                before,
                after,
            });
        }
        Ok(output)
    }

    pub(super) fn commit_string_cursor(&mut self) -> Result<(), Fault> {
        let Some(step) = self.cursor.as_deref_mut().and_then(Option::take) else {
            return Ok(());
        };
        self.execution.check_native_exit()?;
        let owner = self.bind_storage::<CursorPosition>(&self.mint(step.owner), step.lane_count)?;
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
