use crate::bytecode::compact_emit::{
    EmitError, check_cancel, check_limit, function_error, liveness::Interval,
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_bytecode::compact::{
    program::{SlotBank, SlotType},
    word::{EncodeError, MAX_BANK},
};
use kagari_mir::{
    function::{MirFunction, MirTy},
    ids::{LocalId, TempId},
    instruction::MirValue,
};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, VecDeque},
};

mod scalar_locals;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Slot {
    pub(super) bank: SlotBank,
    pub(super) index: u32,
}

pub(super) type EdgeCopy = (Slot, Slot);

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
        coalesce_scalar_locals: bool,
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
        // ABI parameters get the first slots of each bank, in signature order.
        for param in &function.params {
            check_cancel(cancel)?;
            slots.locals[param.local.index()] = Some(
                slots
                    .allocate(slot_type(
                        function.local_type(param.local).expect("sealed parameter"),
                    ))
                    .map_err(at_function)?,
            );
        }
        // Keep mutable storage (including all debugger-visible bindings) out
        // of the SSA pools, whether or not a particular local has a name.
        for index in 0..function.locals.len() {
            check_cancel(cancel)?;
            if slots.locals[index].is_none()
                && let Some(ty) = function.local_type(LocalId::new(index))
            {
                slots.locals[index] = Some(slots.allocate(slot_type(ty)).map_err(at_function)?);
            }
        }
        if let Some(intervals) = intervals {
            if coalesce_scalar_locals {
                for (temp, local) in scalar_locals::select(function, cancel)?
                    .into_iter()
                    .enumerate()
                {
                    if let Some(local) = local {
                        slots.temps[temp] = Some(slots.local(local));
                    }
                }
            }
            slots.place(function, intervals, cancel)?;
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

    fn place(
        &mut self,
        function: &MirFunction,
        intervals: Vec<Interval>,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        let mut active = BinaryHeap::<Reverse<(usize, usize)>>::new();
        let mut free = HashMap::<SlotType, Vec<Slot>>::new();
        for Interval { temp, start, end } in intervals {
            check_cancel(cancel)?;
            if self.temps[temp.index()].is_some() {
                // A coalesced temporary uses a dedicated local's coordinate.
                // It must never free or reassign that slot to another value.
                continue;
            }
            while let Some(&Reverse((last, index))) = active.peek() {
                if last >= start {
                    break;
                }
                check_cancel(cancel)?;
                active.pop();
                let slot = self.temps[index].expect("active slot assigned");
                free.entry(self.ty(slot).clone()).or_default().push(slot);
            }
            let ty = slot_type(function.temp_type(temp).expect("sealed SSA operand"));
            let slot = match free.get_mut(&ty).and_then(Vec::pop) {
                Some(slot) => slot,
                None => self
                    .allocate(ty)
                    .map_err(|e| function_error(function, function.debug.source_span, e))?,
            };
            self.temps[temp.index()] = Some(slot);
            active.push(Reverse((end, temp.index())));
        }
        Ok(())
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
