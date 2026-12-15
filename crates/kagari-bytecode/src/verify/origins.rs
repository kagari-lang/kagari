use super::{Budget, VerifyError, charge, product::Product, require, structure::control::Starts};
use crate::{
    program::{CompactFunction, Origin, PcOrigin},
    word::DecodedInstruction,
};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::{
    abi::representation::SlotBank,
    source::{AuthoredDeclaration, manifest::SourceManifest},
};
use std::{collections::BTreeMap, iter::Peekable, mem::size_of, slice::Iter};

pub(super) struct Origins<'a> {
    entries: Peekable<Iter<'a, PcOrigin>>,
    manifest: Option<&'a SourceManifest>,
    anchor: Option<&'a AuthoredDeclaration>,
    module: &'a ModuleIdentity,
}

impl<'a> Origins<'a> {
    pub(super) fn new(product: &Product<'a>, function: &'a CompactFunction) -> Self {
        let declaration = product.graph().authored_source(&function.identity);
        Self {
            entries: function.debug.origins.iter().peekable(),
            manifest: product.program().source_manifest.as_ref(),
            anchor: declaration.and_then(|declaration| product.anchor(declaration)),
            module: declaration.map_or_else(|| function.identity.module(), |id| id.module()),
        }
    }

    pub(super) fn instruction(
        &mut self,
        decoded: &DecodedInstruction,
        required: bool,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        self.at(
            decoded.start_pc,
            required,
            "missing required instruction origin",
            budget,
        )?;
        if let Some(pc) = decoded.for_loop_back_edge_origin_pc() {
            self.at(
                pc,
                true,
                "missing required ForLoop back-edge origin",
                budget,
            )?;
        }
        Ok(())
    }

    fn at(
        &mut self,
        pc: usize,
        required: bool,
        missing: &'static str,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        match self.entries.peek() {
            Some(entry) if (entry.pc as usize) < pc => Err(VerifyError::InvalidProduct(
                "origin PC is not an increasing instruction start or ForLoop extension",
            )),
            Some(entry) if (entry.pc as usize) == pc => {
                let entry = self.entries.next().unwrap();
                self.origin(&entry.origin, required, budget)
            }
            _ => require(!required, missing),
        }
    }

    fn origin(
        &self,
        origin: &Origin,
        required: bool,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        let Origin::Source { file, span } = origin else {
            return require(
                !required || self.anchor.is_none(),
                "synthetic origin for authored instruction",
            );
        };
        let document = self
            .manifest
            .and_then(|manifest| manifest.documents.get(*file as usize))
            .ok_or(VerifyError::InvalidProduct("origin file index"))?;
        require(
            span.start <= span.end && u64::from(span.end) <= document.byte_length,
            "origin span outside its document",
        )?;
        if let Some(anchor) = self.anchor {
            require(
                *file == anchor.document
                    && span.start as usize >= anchor.range.start
                    && span.end as usize <= anchor.range.end,
                "origin outside authored body anchor",
            )
        } else {
            budget.work(document.modules.len())?;
            require(
                document.modules.contains(self.module),
                "origin file outside body module",
            )
        }
    }

    pub(super) fn finish(self) -> Result<(), VerifyError> {
        require(
            self.entries.len() == 0,
            "origin PC is not an increasing instruction start or ForLoop extension",
        )
    }
}

const MAX_WATCH_BYTES: usize = 32 * 1024 * 1024;
const WATCH_MEMORY: &str = "watch state memory per function";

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
    pub(super) fn new(
        function: &CompactFunction,
        starts: &Starts,
        budget: &mut Budget<'_>,
    ) -> Result<Self, VerifyError> {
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
            let (base, bank_len) = match local.bank {
                SlotBank::Ref => (0, ref_count),
                SlotBank::Scalar => (ref_count, function.scalars.len()),
            };
            let slot = usize::from(local.slot);
            require(slot < bank_len, "watch local slot index")?;
            let start = local.pcs.start as usize;
            let end = local.pcs.end as usize;
            require(
                !starts.before_entry(start)
                    && start < end
                    && starts.contains(start)
                    && (end == function.words.len() || starts.contains(end)),
                "watch local PC interval",
            )?;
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
