//! Connect the literal-search kernel to the actor's scoped index scratch.

use std::cell::Cell;

use crate::{
    native::{
        binding::NativeFault,
        bundled::string::{poller, text},
    },
    vm::native::generic::{GenericCtx, GenericValue},
};

pub(in crate::native::bundled::string) fn find<const REVERSE: bool>(
    cx: &mut GenericCtx<'_, '_>,
    source: &GenericValue<'_>,
    pattern: &GenericValue<'_>,
    start: usize,
) -> Result<Option<usize>, NativeFault> {
    let remaining = cx
        .with_string(source, |text| text.get(start..).map(str::len))?
        .ok_or(NativeFault::Failed("invalid String search offset"))?;
    let pattern_len = cx.with_string(pattern, str::len)?;
    if pattern_len > remaining {
        return Ok(None);
    }
    with_prepared::<REVERSE, _>(cx, pattern, pattern_len, |cx, search| {
        let prefixes = search.prefixes(cx)?;
        let found = cx.with_string(source, |source| {
            cx.with_string(pattern, |pattern| {
                text::find_prepared::<REVERSE>(
                    &source[start..],
                    pattern,
                    prefixes,
                    &mut poller(cx.cancel()),
                )
            })
        })???;
        Ok(found.map(|index| start + index))
    })
}

pub(super) struct Prepared {
    scoped: bool,
}

impl Prepared {
    pub(super) fn prefixes<'a>(
        &self,
        cx: &'a GenericCtx<'_, '_>,
    ) -> Result<&'a [Cell<usize>], NativeFault> {
        if self.scoped {
            cx.index_scratch_cells()
        } else {
            Ok(&[])
        }
    }
}

/// The caller checks that the pattern can fit before preparing the table.
/// No String or scratch loan is live across output growth or result delivery.
pub(super) fn with_prepared<'vm, const REVERSE: bool, R>(
    cx: &mut GenericCtx<'_, 'vm>,
    pattern: &GenericValue<'_>,
    pattern_len: usize,
    run: impl for<'inner> FnOnce(&mut GenericCtx<'inner, 'vm>, Prepared) -> Result<R, NativeFault>,
) -> Result<R, NativeFault> {
    let slots = text::prefix_slots(pattern_len);
    let prepared = Prepared { scoped: slots != 0 };
    if !prepared.scoped {
        return run(cx, prepared);
    }
    cx.with_index_scratch(slots, |cx| {
        let prefixes = prepared.prefixes(cx)?;
        cx.with_string(pattern, |pattern| {
            text::prepare_prefixes::<REVERSE>(pattern, prefixes, &mut poller(cx.cancel()))
        })??;
        run(cx, prepared)
    })
}
