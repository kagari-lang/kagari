//! Callback-driven Vec algorithms over the public generic Native lanes.

use kagari_runtime::{
    compact::{
        GenericAdapter, GenericCallback, GenericCtx, GenericOutput, GenericParam, GenericValue,
        GenericVariant, LaneId, NativeEnum, NativeFault, NativeNominalSchema,
    },
    native::bundled::NativeModule,
};
use kagari_types::scalar::BuiltinType;

use super::{ITEM, MUTABLE_LIST_IMPL, VEC, VEC_IMPL, owner};
use crate::collections::UNIT;

struct Ordering;

impl NativeNominalSchema for Ordering {
    const PACKAGE: &'static str = "kagari-core";
    const MODULE: &'static [&'static str] = &["cmp"];
    const NAME: &'static str = "Ordering";
}

const BOOL: GenericParam = GenericParam::Builtin(BuiltinType::Bool);
const UNARY: GenericParam = GenericParam::Function {
    params: &[ITEM],
    result: &BOOL,
};
const BINARY: GenericParam = GenericParam::Function {
    params: &[ITEM, ITEM],
    result: &BOOL,
};
const COMPARE: GenericParam = GenericParam::Function {
    params: &[ITEM, ITEM],
    result: &GenericParam::exact::<NativeEnum<Ordering>>(),
};
const POLL_CHUNK: usize = 256;

pub(super) fn register(m: &mut NativeModule) {
    let sort = || GenericAdapter::plain(&[VEC, COMPARE], UNIT, sort_by);
    m.method(VEC_IMPL, "sort_by", sort());
    m.method(MUTABLE_LIST_IMPL, "sort_by", sort());
    m.method(
        VEC_IMPL,
        "retain",
        GenericAdapter::plain(&[VEC, UNARY], UNIT, retain),
    );
    m.function(
        "vec_dedup_by",
        GenericAdapter::plain(&[VEC, BINARY], UNIT, dedup_by),
    );
}

fn sort_by<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
    exclusive(cx, |guarded, edit| edit.sort(guarded))
}

fn retain<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
    exclusive(cx, |guarded, edit| {
        edit.compact(guarded, Compaction::Retain)
    })
}

fn dedup_by<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
    exclusive(cx, |guarded, edit| edit.compact(guarded, Compaction::Dedup))
}

#[derive(Clone, Copy)]
enum Compaction {
    Retain,
    Dedup,
}

struct Edit<'args, 'call> {
    values: &'args GenericValue<'call>,
    callback: GenericCallback<'call>,
    lane: LaneId<'call>,
}

fn exclusive<'call, 'vm>(
    cx: &mut GenericCtx<'call, 'vm>,
    run: impl for<'guard> FnOnce(
        &mut GenericCtx<'guard, 'vm>,
        Edit<'_, 'call>,
    ) -> Result<(), NativeFault>,
) -> Result<GenericOutput<'call>, NativeFault> {
    let (values, lane) = owner(cx)?;
    let callback = cx.callback_arg(1)?;
    cx.with_exclusive::<(), _>(&values, |guarded| {
        let edit = Edit {
            values: &values,
            callback,
            lane,
        };
        run(guarded, edit)
    })?;
    Ok(GenericOutput::Value(cx.scalar(())?))
}

impl Edit<'_, '_> {
    fn less(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        first: usize,
        second: usize,
        less: &GenericVariant<'_>,
    ) -> Result<bool, NativeFault> {
        cx.with_temp_scope(|inner| {
            let first = inner.get::<()>(self.values, self.lane, first)?;
            let second = inner.get::<()>(self.values, self.lane, second)?;
            let ordering = self.callback.call(inner, &[&first, &second])?;
            inner.enum_is_variant(&ordering, less)
        })
    }

    fn test(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        first: usize,
        second: Option<usize>,
    ) -> Result<bool, NativeFault> {
        cx.with_temp_scope(|inner| {
            let first = inner.get::<()>(self.values, self.lane, first)?;
            let result = if let Some(second) = second {
                let second = inner.get::<()>(self.values, self.lane, second)?;
                self.callback.call(inner, &[&first, &second])?
            } else {
                self.callback.call(inner, &[&first])?
            };
            inner.read_scalar(&result)
        })
    }

    fn sort(&self, cx: &mut GenericCtx<'_, '_>) -> Result<(), NativeFault> {
        let len = cx.len::<()>(self.values, self.lane)?;
        if len < 2 {
            return Ok(());
        }
        let less = cx.enum_variant::<Ordering, ()>("Less")?;
        cx.with_index_scratch(len, |scratch| {
            let mut moved = false;
            let mut width = 1;
            while width < len {
                let mut start = 0;
                while width < len - start {
                    let mid = start + width;
                    let end = mid + width.min(len - mid);
                    self.plan_merge(scratch, start, mid, end, &less)?;
                    self.apply_merge(scratch, start, end, &mut moved)?;
                    start = end;
                }
                width = width.saturating_mul(2);
            }
            scratch.check_cancel()
        })
    }

    fn plan_merge(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        start: usize,
        mid: usize,
        end: usize,
        less: &GenericVariant<'_>,
    ) -> Result<(), NativeFault> {
        let (mut left, mut right) = (start, mid);
        // Map each original slot to its destination. Use live lane values and
        // exhaust the comparison phase before moving anything in this merge.
        for dest in start..end {
            poll_chunk(cx, dest - start)?;
            let source = if left == mid || (right != end && self.less(cx, right, left, less)?) {
                let source = right;
                right += 1;
                source
            } else {
                // Ask whether right is strictly less; ties keep the left run first.
                let source = left;
                left += 1;
                source
            };
            cx.index_scratch_set(source - start, dest)?;
        }
        Ok(())
    }

    fn apply_merge(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        start: usize,
        end: usize,
        moved: &mut bool,
    ) -> Result<(), NativeFault> {
        let mut swaps = 0;
        for pivot in start..end {
            poll_chunk(cx, pivot - start)?;
            let mut dest = cx.index_scratch_get(pivot - start)?;
            while dest != pivot {
                poll_chunk(cx, swaps)?;
                let next = cx.index_scratch_get(dest - start)?;
                if !*moved {
                    cx.mark_structural::<()>(self.values)?;
                    *moved = true;
                }
                // Fix one destination per swap. Cancellation at any boundary
                // leaves every element in the lane, even inside a cycle.
                cx.swap::<()>(self.values, self.lane, pivot, dest)?;
                cx.index_scratch_set(dest - start, dest)?;
                dest = next;
                swaps += 1;
            }
        }
        Ok(())
    }

    fn compact(&self, cx: &mut GenericCtx<'_, '_>, mode: Compaction) -> Result<(), NativeFault> {
        let len = cx.len::<()>(self.values, self.lane)?;
        let start = usize::from(matches!(mode, Compaction::Dedup));
        if len <= start {
            return Ok(());
        }
        let slots = len.checked_mul(2).ok_or(NativeFault::Failed(
            "Vec compaction scratch length overflow",
        ))?;
        cx.with_index_scratch(slots, |scratch| {
            let (mut kept, mut live) = (start, len);
            for original in start..len {
                poll_chunk(scratch, original - start)?;
                let current = mapped_index(scratch, 0, original)?;
                let keep = match mode {
                    Compaction::Retain => self.test(scratch, current, None)?,
                    Compaction::Dedup => !self.test(scratch, kept - 1, Some(current))?,
                };
                let target = if keep { kept } else { live - 1 };
                // The accepted prefix is in encounter order; the live suffix
                // contains exactly the unvisited items, possibly permuted. Move
                // at most one unvisited item, recording both lookup directions.
                if current != target {
                    let displaced = mapped_index(scratch, len, target)?;
                    scratch.index_scratch_set(displaced, current + 1)?;
                    scratch.index_scratch_set(len + current, displaced + 1)?;
                }
                if !keep && live == len {
                    scratch.mark_structural::<()>(self.values)?;
                }
                if current != target {
                    scratch.swap::<()>(self.values, self.lane, current, target)?;
                }
                if keep {
                    kept += 1;
                } else {
                    // Commit before any further callback or cancellation poll.
                    scratch.truncate::<()>(self.values, self.lane, target)?;
                    live = target;
                }
            }
            scratch.check_cancel()
        })
    }
}

// Scratch is initialized with zeros, the implicit identity mapping. Only
// displaced entries need explicit source/slot positions (encoded as index + 1).
fn mapped_index(cx: &GenericCtx<'_, '_>, base: usize, index: usize) -> Result<usize, NativeFault> {
    Ok(cx
        .index_scratch_get(base + index)?
        .checked_sub(1)
        .unwrap_or(index))
}

fn poll_chunk(cx: &GenericCtx<'_, '_>, work: usize) -> Result<(), NativeFault> {
    if work.is_multiple_of(POLL_CHUNK) {
        cx.check_cancel()?;
    }
    Ok(())
}
