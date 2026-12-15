use crate::bytecode::compact_emit::{
    EmitError, check_cancel, check_limit, function_error, liveness::Interval,
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_bytecode::word::{EncodeError, MAX_BANK};
use kagari_exec::abi::representation::{SlotBank, SlotType};
use kagari_mir::{
    function::{MirFunction, MirTy},
    ids::{LocalId, TempId},
    instruction::MirValue,
};
use std::collections::{HashMap, VecDeque};

mod local_slots;
mod scan;

#[cfg(all(test, feature = "source"))]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Slot {
    pub(super) bank: SlotBank,
    pub(super) index: u32,
}

pub(super) type EdgeCopy = (Slot, Slot);
pub(super) type Edges = [Vec<EdgeCopy>; 2];

pub(super) struct Slots {
    pub(super) refs: Vec<SlotType>,
    pub(super) scalars: Vec<SlotType>,
    locals: Vec<Option<Slot>>,
    temps: Vec<Option<Slot>>,
    scratch: HashMap<SlotType, Slot>,
}

impl Slots {
    pub(super) fn new(
        function: &MirFunction,
        intervals: Option<Vec<Interval>>,
        release: bool,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        let mut slots = Self {
            refs: vec![],
            scalars: vec![],
            locals: vec![None; function.locals.len()],
            temps: vec![None; function.temps.len()],
            scratch: HashMap::new(),
        };
        let at_function = |e| function_error(function, function.debug.source_span, e);
        // Verified MIR places parameters first, in signature order. Each bank
        // gets its own prefix excluding Never, even for an uncallable entry.
        // None and Debug also keep dedicated homes for lexical watches.
        let fixed = if release && intervals.is_some() {
            function.params.len()
        } else {
            function.locals.len()
        };
        for index in 0..fixed {
            check_cancel(cancel)?;
            let ty = function
                .local_type(LocalId::new(index))
                .expect("sealed local");
            if !matches!(ty, MirTy::Value(ty) if ty.is_never()) {
                slots.locals[index] = Some(slots.allocate(slot_type(ty)).map_err(at_function)?);
            }
        }
        if let Some(intervals) = intervals {
            scan::place(&mut slots, function, intervals, release, cancel)?;
        } else {
            for index in 0..function.temps.len() {
                check_cancel(cancel)?;
                if let Some(ty) = function.temp_type(TempId::new(index)) {
                    slots.temps[index] = Some(slots.allocate(slot_type(ty)).map_err(at_function)?);
                }
            }
        }
        Ok(slots)
    }

    fn allocate(&mut self, ty: SlotType) -> Result<Slot, EncodeError> {
        let bank = ty.bank();
        let types = match bank {
            SlotBank::Ref => &mut self.refs,
            SlotBank::Scalar => &mut self.scalars,
        };
        check_limit(types.len() + 1, MAX_BANK, "compact local bank slots")?;
        let index = types.len() as u32;
        types.push(ty);
        Ok(Slot { index, bank })
    }

    pub(super) fn local(&self, local: LocalId) -> Slot {
        self.local_if_materialized(local)
            .expect("sealed local operand")
    }

    pub(super) fn local_if_materialized(&self, local: LocalId) -> Option<Slot> {
        self.locals[local.index()]
    }

    pub(super) fn value(&self, value: MirValue) -> Slot {
        self.temps[value.temp.index()].expect("sealed SSA operand")
    }

    pub(super) fn ty(&self, slot: Slot) -> &SlotType {
        let types = match slot.bank {
            SlotBank::Ref => &self.refs,
            SlotBank::Scalar => &self.scalars,
        };
        &types[slot.index as usize]
    }

    fn scratch(&mut self, slot: Slot) -> Result<Slot, EncodeError> {
        let ty = self.ty(slot).clone();
        if let Some(&scratch) = self.scratch.get(&ty) {
            return Ok(scratch);
        }
        let scratch = self.allocate(ty.clone())?;
        self.scratch.insert(ty, scratch);
        Ok(scratch)
    }

    /// Plan every edge before committing any fusion that bypasses copies.
    pub(super) fn plan_edges(
        &mut self,
        function: &MirFunction,
        cancel: &CancellationToken,
    ) -> Result<Vec<Edges>, EmitError> {
        let mut plans = Vec::with_capacity(function.blocks.len());
        for block in &function.blocks {
            check_cancel(cancel)?;
            let term = block.terminator.as_ref().expect("sealed terminator");
            let mut edges = [vec![], vec![]];
            for (index, target) in term.successors().into_iter().enumerate() {
                edges[index] = self.edge(
                    function,
                    block.terminator_span.unwrap_or(function.debug.source_span),
                    &function.blocks[target.index()].parameters,
                    &block.edge_arguments[index],
                    cancel,
                )?;
            }
            plans.push(edges);
        }
        Ok(plans)
    }

    /// Resolve one parallel assignment. A destination is writable once no pending
    /// move reads it. If none is writable, save a cycle's destination before
    /// overwriting it. Scratch is shared across cycles only at the exact slot type.
    pub(super) fn edge(
        &mut self,
        function: &MirFunction,
        span: Span,
        params: &[MirValue],
        args: &[MirValue],
        cancel: &CancellationToken,
    ) -> Result<Vec<EdgeCopy>, EmitError> {
        let mut copies = Vec::new();
        let mut readers = HashMap::<Slot, Vec<usize>>::new();
        let mut writers = HashMap::new();
        for (&param, &arg) in params.iter().zip(args) {
            check_cancel(cancel)?;
            let (dst, src) = (self.value(param), self.value(arg));
            if dst != src {
                let index = copies.len();
                copies.push(Some((dst, src)));
                readers.entry(src).or_default().push(index);
                writers.insert(dst, index);
            }
        }
        let mut remaining: HashMap<_, _> = readers
            .iter()
            .map(|(&slot, indices)| (slot, indices.len()))
            .collect();
        let mut ready: VecDeque<_> = copies
            .iter()
            .enumerate()
            .filter_map(|(i, copy)| (!readers.contains_key(&copy.unwrap().0)).then_some(i))
            .collect();
        let mut result = Vec::new();
        let mut cycle = 0;
        loop {
            check_cancel(cancel)?;
            if let Some(index) = ready.pop_front() {
                let (dst, src) = copies[index].take().expect("ready move");
                result.push((dst, src));
                let count = remaining.get_mut(&src).expect("pending source");
                *count -= 1;
                if *count == 0
                    && let Some(&writer) = writers.get(&src)
                {
                    ready.push_back(writer);
                }
                continue;
            }
            while copies.get(cycle).is_some_and(Option::is_none) {
                cycle += 1;
            }
            let Some(Some((dst, _))) = copies.get(cycle).copied() else {
                return Ok(result);
            };
            let scratch = self
                .scratch(dst)
                .map_err(|e| function_error(function, span, e))?;
            result.push((scratch, dst));
            let mut saved = 0;
            for &reader in &readers[&dst] {
                if let Some((_, src)) = &mut copies[reader] {
                    *src = scratch;
                    saved += 1;
                }
            }
            remaining.insert(dst, 0);
            remaining.insert(scratch, saved);
            ready.push_back(cycle);
        }
    }
}

pub(super) fn slot_type(ty: MirTy<'_>) -> SlotType {
    match ty {
        MirTy::Value(ty) => SlotType::Value(ty.clone()),
        MirTy::Cell(ty) => SlotType::Cell(ty.clone()),
    }
}
