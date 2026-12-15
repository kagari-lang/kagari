//! Linear scan over exact-typed homes and SSA values, including block arguments.

use super::{Slot, Slots, local_slots, slot_type};
use crate::bytecode::compact_emit::{
    EmitError, check_cancel, function_error,
    liveness::{Interval, Location},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::representation::SlotType;
use kagari_mir::{
    function::{MirFunction, MirTy},
    ids::{LocalId, TempId},
};
use std::{
    cmp::Reverse,
    collections::{BTreeSet, BinaryHeap, HashMap, VecDeque},
};

impl Slots {
    fn assigned(&self, location: Location) -> Option<Slot> {
        match location {
            Location::Local(local) => self.locals[local.index()],
            Location::Temp(temp) => self.temps[temp.index()],
        }
    }
}

pub(super) fn place(
    slots: &mut Slots,
    function: &MirFunction,
    mut intervals: Vec<Interval>,
    release: bool,
    cancel: &CancellationToken,
) -> Result<(), EmitError> {
    let mut aliases = Vec::new();
    let mut hints = HashMap::new();
    if release {
        aliases = local_slots::select(function, cancel)?;
        merge_homes(&mut intervals, &aliases, function.locals.len(), cancel)?;
        hints = edge_hints(function, &aliases, cancel)?;
        // Boundary demand alone must not resurrect a promoted home or a
        // literal rematerialized entirely by selected immediates.
        intervals.retain(|range| range.emitted);
    } else {
        intervals.retain(|range| {
            matches!(range.location, Location::Temp(_)) && range.start <= range.end
        });
    }
    intervals.sort_unstable_by_key(|range| {
        let key = match range.location {
            Location::Local(local) => (0, local.index()),
            Location::Temp(temp) => (1, temp.index()),
        };
        (range.start, key)
    });

    let mut active = BinaryHeap::<Reverse<(usize, usize)>>::new();
    let mut free = HashMap::<SlotType, BTreeSet<u32>>::new();
    for (index, range) in intervals.iter().enumerate() {
        check_cancel(cancel)?;
        let ty = match range.location {
            Location::Local(local) => {
                if slots.local_if_materialized(local).is_some() {
                    continue;
                }
                function.local_type(local).expect("sealed local")
            }
            Location::Temp(temp) => function.temp_type(temp).expect("sealed SSA operand"),
        };
        while let Some(&Reverse((end, previous))) = active.peek() {
            if end >= range.start {
                break;
            }
            check_cancel(cancel)?;
            active.pop();
            let slot = slots
                .assigned(intervals[previous].location)
                .expect("active slot");
            free.entry(slots.ty(slot).clone())
                .or_default()
                .insert(slot.index);
        }
        let fixed = matches!((range.location, ty), (Location::Local(_), MirTy::Cell(_)));
        let ty = slot_type(ty);
        let peers = hints.get(&range.location).into_iter().flatten();
        let slot = if !fixed
            && let Some(pool) = free.get_mut(&ty)
            && let Some(index) = take_free(pool, slots, peers, cancel)?
        {
            Slot {
                bank: ty.bank(),
                index,
            }
        } else {
            slots
                .allocate(ty)
                .map_err(|e| function_error(function, function.debug.source_span, e))?
        };
        match range.location {
            Location::Local(local) => slots.locals[local.index()] = Some(slot),
            Location::Temp(temp) => slots.temps[temp.index()] = Some(slot),
        }
        if !fixed {
            active.push(Reverse((range.end, index)));
        }
    }
    for (index, alias) in aliases.into_iter().enumerate() {
        check_cancel(cancel)?;
        if let Some(local) = alias {
            slots.temps[index] = slots.local_if_materialized(local);
        }
    }
    Ok(())
}

/// An affinity is never an assignment. Only expired coordinates in the
/// destination's exact-type pool are available, including on a backward edge.
fn take_free<'a>(
    pool: &mut BTreeSet<u32>,
    slots: &Slots,
    peers: impl Iterator<Item = &'a Location>,
    cancel: &CancellationToken,
) -> Result<Option<u32>, EmitError> {
    for &peer in peers {
        check_cancel(cancel)?;
        if let Some(slot) = slots.assigned(peer)
            && pool.remove(&slot.index)
        {
            return Ok(Some(slot.index));
        }
    }
    Ok(pool.pop_first())
}

fn representative(temp: TempId, aliases: &[Option<LocalId>]) -> Location {
    aliases[temp.index()].map_or(Location::Temp(temp), Location::Local)
}

/// A producer can precede the first store and a stable read can outlive the
/// last load. Expire the union exactly once, never the individual aliases.
fn merge_homes(
    intervals: &mut [Interval],
    aliases: &[Option<LocalId>],
    local_count: usize,
    cancel: &CancellationToken,
) -> Result<(), EmitError> {
    let (homes, temps) = intervals.split_at_mut(local_count);
    for (range, &alias) in temps.iter_mut().zip(aliases) {
        check_cancel(cancel)?;
        if range.emitted
            && let Some(local) = alias
        {
            let home = &mut homes[local.index()];
            home.start = home.start.min(range.start);
            home.end = home.end.max(range.end);
            home.emitted = true;
            range.emitted = false;
        }
    }
    Ok(())
}

fn edge_hints(
    function: &MirFunction,
    aliases: &[Option<LocalId>],
    cancel: &CancellationToken,
) -> Result<HashMap<Location, VecDeque<Location>>, EmitError> {
    let mut hints = HashMap::<Location, VecDeque<Location>>::new();
    for block in &function.blocks {
        check_cancel(cancel)?;
        let term = block.terminator.as_ref().expect("sealed terminator");
        for (target, args) in term.successors().into_iter().zip(&block.edge_arguments) {
            for (param, arg) in function.blocks[target.index()].parameters.iter().zip(args) {
                check_cancel(cancel)?;
                let src = representative(arg.temp, aliases);
                let dst = Location::Temp(param.temp);
                if src != dst {
                    // At a join feeding a loop, prefer the already allocated
                    // header over an incoming arm. Forward targets have no
                    // assignment yet and cannot displace a usable affinity.
                    hints.entry(src).or_default().push_front(dst);
                    hints.entry(dst).or_default().push_back(src);
                }
            }
        }
    }
    Ok(hints)
}
