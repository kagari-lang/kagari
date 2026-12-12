//! Guarded prefix search. Providers select candidates and output fields.
//! Runtime determines whether a predicate needs rooted arguments and reentry.

use std::ops::ControlFlow;

use kagari_types::ty::TyKind;

use crate::{
    heap::{
        GcError,
        storage::native::lanes::{LaneEntry, LaneValue, LaneViews},
    },
    native::{
        binding::{NativeFault, PreparedCallback},
        payload::NativeData,
    },
    scalar::Scalar,
    vm::{
        native::generic::{GenericCtx, GenericValue, lane_fault, type_mismatch},
        reentry::ScalarEntry,
    },
};

use super::{BoundStorage, LaneScan, Owner};

type Candidate<B, C> = Result<ControlFlow<B, (usize, C)>, NativeFault>;
type Selection<B, C, V> = Result<ControlFlow<B, (C, V)>, NativeFault>;

struct ScalarSearch<'vm> {
    prepare: ScalarEntry<'vm>,
    predicate: ScalarEntry<'vm>,
    query: u64,
}

impl<'scope, 'vm> GenericCtx<'scope, 'vm> {
    /// Search a prefix with two selected callbacks. Run `prepare(query)` once.
    /// `next` gets that scalar and the last rejected candidate's state. It can
    /// finish with `Break` or select a row and state with `Continue`. Evaluate
    /// `predicate(query, lane[row])` in that order. Copy the requested fields
    /// only on acceptance. Invalid fields, callback errors and cancellation
    /// fail the operation. A miss reserves no result roots.
    pub fn search_prefix<T: NativeData, S: Scalar + Copy, B, C, const N: usize>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        query: &GenericValue<'_>,
        (prepare, predicate): (usize, usize),
        lane: usize,
        fields: [usize; N],
        mut next: impl FnMut(&LaneScan<'_>, S, Option<C>) -> Candidate<B, C>,
    ) -> Selection<B, C, [GenericValue<'scope>; N]> {
        let binding = self.owner(owner)?;
        if let Some(search) = self.scalar_search::<S>(binding, query, lane, prepare, predicate) {
            let found =
                self.search_borrowed::<T, _, _, _, N>(binding, search, lane, fields, next)?;
            return Ok(match found {
                ControlFlow::Break(done) => ControlFlow::Break(done),
                ControlFlow::Continue((state, entries)) => {
                    ControlFlow::Continue((state, self.publish_fields(binding, fields, entries)?))
                }
            });
        }

        let found = self.with_probe(owner, |probe| {
            let prepared = probe.invoke_selected(prepare, &[query])?;
            let input = probe.read_scalar::<S>(&prepared)?;
            let found = probe.search_rooted(owner, query, lane, predicate, |lanes, after| {
                next(lanes, input, after)
            })?;
            probe.check_cancel()?;
            Ok(found)
        })?;
        Ok(match found {
            ControlFlow::Break(done) => ControlFlow::Break(done),
            ControlFlow::Continue((row, state)) => {
                let values = self
                    .lookup_fields(owner, fields.map(|field| (field, row)), false)?
                    .ok_or(GcError::InvalidIndex)?;
                ControlFlow::Continue((state, values))
            }
        })
    }

    fn scalar_search<S: Scalar>(
        &self,
        owner: Owner<'_>,
        query: &GenericValue<'_>,
        lane: usize,
        prepare: usize,
        predicate: usize,
    ) -> Option<ScalarSearch<'vm>> {
        let selected = |index: usize| {
            let PreparedCallback::Script(target) = *self.selected.get(index)? else {
                return None;
            };
            Some((
                self.execution.scalar_entry(target)?,
                self.prepared.callbacks.get(index)?,
            ))
        };
        let (prepare, unary) = selected(prepare)?;
        let (predicate, binary) = selected(predicate)?;
        let [input] = &*unary.params else { return None };
        let [left, right] = &*binary.params else {
            return None;
        };
        if !matches!(unary.result.ty.kind(), TyKind::Builtin(b) if *b == S::TYPE)
            || !predicate.is_predicate()
            || input.token != left.token
            || right.token != *owner.storage.tokens.get(lane)?
        {
            return None;
        }
        // A failed precondition defers validation to the ordinary call at
        // the original program point. In particular, misses never call Eq.
        let LaneValue::Scalar(query) = self.checked_value(query, input).ok()? else {
            return None;
        };
        Some(ScalarSearch {
            prepare,
            predicate,
            query,
        })
    }

    fn search_borrowed<T: NativeData, S: Scalar + Copy, B, C, const N: usize>(
        &mut self,
        owner: Owner<'_>,
        search: ScalarSearch<'_>,
        lane: usize,
        fields: [usize; N],
        mut next: impl FnMut(&LaneScan<'_>, S, Option<C>) -> Candidate<B, C>,
    ) -> Selection<B, C, [LaneEntry; N]> {
        let execution = &mut *self.execution;
        let cancel = execution.cancel;
        let limits = execution.limits;
        let scratch = &mut *execution.scratch;
        let quarantine = execution.heap.check_quarantine();
        let mut invoke = |entry: ScalarEntry<'_>, args: &[u64]| {
            entry
                .call(scratch, limits, quarantine, args)
                .map_err(|error| scratch.callback_failure(error))
        };
        let scan = |_: &T, views: LaneViews<'_>| {
            let lanes = LaneScan {
                views: &views,
                storage: owner.storage,
                cancel,
            };
            let input = S::decode(invoke(search.prepare, &[search.query])?)
                .ok_or(NativeFault::InvalidScalar)?;
            lanes.select_fields(
                lane,
                fields,
                |after| next(&lanes, input, after),
                |stored| Ok(invoke(search.predicate, &[search.query, stored])? != 0),
            )
        };
        // SAFETY: the active owner root survives this loan and publication.
        // A fresh probe cannot inherit exclusive access. No VM or heap access
        // is available to the scan. Both exact operations use only Scratch.
        unsafe {
            execution
                .heap
                .read_lane_native::<T, _>(owner.slot, owner.storage.tag, None, scan)
        }
        .map_err(lane_fault)?
    }

    fn search_rooted<T: NativeData, B, C>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        query: &GenericValue<'_>,
        lane: usize,
        predicate: usize,
        mut next: impl FnMut(&LaneScan<'_>, Option<C>) -> Candidate<B, C>,
    ) -> Candidate<B, C> {
        // Reuse the probe's root suffix until the first rejection. Bound
        // additional roots to one candidate even for long collision chains.
        let mut after = None;
        loop {
            let first = after.is_none();
            let step = |cx: &mut GenericCtx<'_, '_>| {
                let found = cx.scan_prefix(owner, lane, |lanes| {
                    Ok(next(lanes, after)?.map_continue(|(row, state)| (row, (row, state))))
                })?;
                let (stored, (row, state)) = match found {
                    ControlFlow::Break(done) => return Ok(ControlFlow::Break(done)),
                    ControlFlow::Continue(found) => found,
                };
                let query = cx.reborrow(query)?;
                let equal = cx.invoke_selected(predicate, &[&query, &stored])?;
                Ok(ControlFlow::Continue((
                    cx.read_scalar::<bool>(&equal)?,
                    row,
                    state,
                )))
            };
            match if first {
                step(self)?
            } else {
                self.with_temp_scope(step)?
            } {
                ControlFlow::Break(done) => return Ok(ControlFlow::Break(done)),
                ControlFlow::Continue((true, row, state)) => {
                    return Ok(ControlFlow::Continue((row, state)));
                }
                ControlFlow::Continue((false, _, state)) => after = Some(state),
            }
        }
    }
}

impl LaneScan<'_> {
    // A candidate row need only exist in the predicate lane. Projecting
    // before acceptance could expose an unrelated bounds fault or root.
    pub(super) fn select_fields<B, C, const N: usize>(
        &self,
        lane: usize,
        fields: [usize; N],
        mut next: impl FnMut(Option<C>) -> Candidate<B, C>,
        mut accept: impl FnMut(u64) -> Result<bool, NativeFault>,
    ) -> Selection<B, C, [LaneEntry; N]> {
        let keys = self.prefix(lane)?;
        let mut after = None;
        loop {
            let (row, state) = match next(after)? {
                ControlFlow::Break(done) => {
                    self.check_cancel()?;
                    return Ok(ControlFlow::Break(done));
                }
                ControlFlow::Continue(pair) => pair,
            };
            let LaneEntry::Scalar(stored) = keys.lookup(row).ok_or(GcError::InvalidIndex)? else {
                return Err(type_mismatch());
            };
            if accept(stored)? {
                self.check_cancel()?;
                let mut output = [LaneEntry::Unit; N];
                for (dst, field) in output.iter_mut().zip(fields) {
                    *dst = self
                        .prefix(field)?
                        .lookup(row)
                        .ok_or(GcError::InvalidIndex)?;
                }
                return Ok(ControlFlow::Continue((state, output)));
            }
            after = Some(state);
        }
    }
}
