use super::{
    Budget, Rule, VerifyError, charge,
    flow::{Cfg, Step},
    structure::control::Starts,
};
use crate::{
    program::{CompactFunction, CompactProgram, FuncDebugInfo, Origin},
    word::DecodedInstruction,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::representation::SlotBank;
use std::{collections::BTreeMap, mem::size_of};

const MAX_WATCH_BYTES: usize = 32 * 1024 * 1024;
const WATCH_MEMORY: &str = "watch state memory per function";

/// Invalid framing is rejected by the reader. Invalid static diagnostic
/// contents discard the diagnostic payload, and failure to prove a
/// structurally valid watch discards watches only.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Diagnostics {
    Complete,
    OriginsOnly,
    Discard,
}

impl Diagnostics {
    pub(super) fn from_program(
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        if let Some(manifest) = &program.source_manifest {
            for doc in &manifest.documents {
                cancel.check().map_err(|_| VerifyError::Cancelled)?;
                if doc.uri.len() > 4096 {
                    return Ok(Self::Discard);
                }
            }
        }
        Ok(Self::Complete)
    }

    pub(super) fn admit_body(
        &mut self,
        program: &CompactProgram,
        body: &CompactFunction,
        starts: &Starts,
        decoded: &[DecodedInstruction],
        budget: &mut Budget<'_>,
    ) -> Result<Watches, VerifyError> {
        if *self == Self::Discard {
            return Ok(Watches::default());
        }
        if !valid_positions(program, body, starts, decoded, budget.cancel)? {
            *self = Self::Discard;
            return Ok(Watches::default());
        }
        if *self == Self::Complete {
            return Ok(self
                .optional(Watches::new(body, budget))?
                .unwrap_or_default());
        }
        Ok(Watches::default())
    }

    pub(super) fn optional<T>(
        &mut self,
        result: Result<T, VerifyError>,
    ) -> Result<Option<T>, VerifyError> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(
                VerifyError::Limit(_)
                | VerifyError::InvalidProduct {
                    rule: Rule::Metadata,
                    ..
                },
            ) => {
                self.reject_watches();
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn reject_watches(&mut self) {
        if *self == Self::Complete {
            *self = Self::OriginsOnly;
        }
    }

    pub(super) fn strip(
        self,
        program: &mut CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), VerifyError> {
        if self == Self::Complete {
            return Ok(());
        }
        if self == Self::Discard {
            program.source_manifest = None;
        }
        for body in &mut program.functions {
            cancel.check().map_err(|_| VerifyError::Cancelled)?;
            match self {
                Self::Discard => body.debug = FuncDebugInfo::default(),
                Self::OriginsOnly => body.debug.locals = Vec::new(),
                Self::Complete => unreachable!(),
            }
        }
        Ok(())
    }
}

fn valid_positions(
    program: &CompactProgram,
    body: &CompactFunction,
    starts: &Starts,
    decoded: &[DecodedInstruction],
    cancel: &CancellationToken,
) -> Result<bool, VerifyError> {
    let documents = program.source_manifest.as_ref().map(|m| &m.documents);
    let executable = |pc| !starts.before_entry(pc) && starts.contains(pc);
    let mut prior = None;
    for point in &body.debug.origins {
        cancel.check().map_err(|_| VerifyError::Cancelled)?;
        let pc = point.pc as usize;
        let origin_site = executable(pc) || {
            let p = decoded.partition_point(|op| op.start_pc <= pc);
            p.checked_sub(1)
                .and_then(|index| decoded[index].for_loop_back_edge_origin_pc())
                == Some(pc)
        };
        if prior.is_some_and(|previous| previous >= pc) || !origin_site {
            return Ok(false);
        }
        prior = Some(pc);
        if let Origin::Source { file, span } = &point.origin
            && (span.start > span.end
                || documents
                    .and_then(|docs| docs.get(*file as usize))
                    .is_none_or(|doc| span.end > doc.byte_length))
        {
            return Ok(false);
        }
    }
    for local in &body.debug.locals {
        cancel.check().map_err(|_| VerifyError::Cancelled)?;
        let limit = match local.bank {
            SlotBank::Ref => body.refs.len(),
            SlotBank::Scalar => body.scalars.len(),
        };
        let end = local.pcs.end as usize;
        if usize::from(local.slot) >= limit
            || local.pcs.is_empty()
            || !executable(local.pcs.start as usize)
            || (end != body.words.len() && !executable(end))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

type Event = (u32, u32, bool);

pub(super) type WatchWord = (usize, u64);

struct Mask {
    pc: u32,
    words: Box<[WatchWord]>,
}

// Intern the active mask only at interval boundaries, in increasing PC order.
// Locals use the same combined ref-then-scalar numbering as the flow effects.
#[derive(Default)]
pub(super) struct Watches(Vec<Mask>);

impl Watches {
    fn new(function: &CompactFunction, budget: &mut Budget<'_>) -> Result<Self, VerifyError> {
        let locals = &function.debug.locals;
        if locals.is_empty() {
            return Ok(Self::default());
        }
        let mut bytes_left = MAX_WATCH_BYTES;
        let event_count = locals.len().saturating_mul(2);
        charge(
            &mut bytes_left,
            event_count.saturating_mul(size_of::<Event>()),
            WATCH_MEMORY,
        )?;
        budget.work(event_count)?;
        let mut events = Vec::with_capacity(event_count);
        let ref_count = function.refs.len();
        for local in locals {
            budget.check()?;
            let base = match local.bank {
                SlotBank::Ref => 0,
                SlotBank::Scalar => ref_count,
            };
            let slot = usize::from(local.slot);
            let slot = (base + slot) as u32;
            events.push((local.pcs.start, slot, true));
            events.push((local.pcs.end, slot, false));
        }
        // Sorting also groups overlapping aliases of a slot within each PC.
        let sort_factor = events.len().ilog2() as usize + 1;
        budget.work(events.len().saturating_mul(sort_factor))?;
        events.sort_unstable();
        Self::sweep(
            &events,
            ref_count + function.scalars.len(),
            function.words.len() as u32,
            bytes_left,
            budget,
        )
    }

    fn sweep(
        events: &[Event],
        local_count: usize,
        end_pc: u32,
        mut bytes_left: usize,
        budget: &mut Budget<'_>,
    ) -> Result<Self, VerifyError> {
        charge(
            &mut bytes_left,
            local_count * size_of::<u32>(),
            WATCH_MEMORY,
        )?;
        budget.work(local_count)?;
        let mut counts = vec![0u32; local_count];
        let mut active = BTreeMap::<usize, u64>::new();
        let word_factor = local_count.div_ceil(64).ilog2() as usize + 1;
        let mut masks = Vec::new();
        for events in events.chunk_by(|a, b| a.0 == b.0) {
            budget.work(events.len())?;
            let pc = events[0].0;
            if pc == end_pc {
                break;
            }
            let mut changed = false;
            for events in events.chunk_by(|a, b| a.1 == b.1) {
                let slot = events[0].1;
                let count = &mut counts[slot as usize];
                let was_active = *count != 0;
                for &(_, _, starts) in events {
                    if starts {
                        *count += 1;
                    } else {
                        *count -= 1;
                    }
                }
                let is_active = *count != 0;
                if is_active != was_active {
                    budget.work(word_factor)?;
                    changed = true;
                    let word = slot as usize / 64;
                    let bit = 1 << (slot % 64);
                    if is_active {
                        *active.entry(word).or_default() |= bit;
                    } else {
                        let bits = active.get_mut(&word).unwrap();
                        *bits &= !bit;
                        if *bits == 0 {
                            active.remove(&word);
                        }
                    }
                }
            }
            if changed {
                charge(
                    &mut bytes_left,
                    size_of::<Mask>() + active.len() * size_of::<WatchWord>(),
                    WATCH_MEMORY,
                )?;
                budget.work(active.len())?;
                masks.push(Mask {
                    pc,
                    words: active.iter().map(|(&word, &bits)| (word, bits)).collect(),
                });
            }
        }
        Ok(Self(masks))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn verify_reachability(
        &self,
        steps: &[Step],
        flow: &Cfg,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        for (_, range, reachable) in flow.blocks() {
            budget.check()?;
            if !reachable {
                for step in &steps[range] {
                    budget.work(1)?;
                    Rule::Metadata.require(
                        self.words(step.watch).is_empty(),
                        "watch on unreachable instruction",
                    )?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn advance(&self, mut index: u32, pc: u32) -> u32 {
        while self.0.get(index as usize).is_some_and(|mask| mask.pc <= pc) {
            index += 1;
        }
        index
    }

    pub(super) fn words(&self, index: u32) -> &[WatchWord] {
        if index == 0 {
            &[]
        } else {
            &self.0[index as usize - 1].words
        }
    }
}
