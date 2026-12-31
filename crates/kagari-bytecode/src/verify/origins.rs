use super::{
    Budget, Rule, VerifyError, allocate,
    flow::{Cfg, Step},
    structure::control::Starts,
};
use crate::{
    program::{
        CompactFunction, CompactProgram, FuncDebugInfo, LocalKind, Origin, sections::Document,
    },
    word::DecodedInstruction,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::abi::representation::SlotBank;
use std::{iter, ops::Range};

/// Invalid framing is rejected by the reader. Invalid static diagnostic
/// contents discard the diagnostic payload, and failure to prove a
/// structurally valid watch discards watches only.
/// Declaration order is increasing loss across independently checked groups.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
        if let Some(manifest) = &program.source_manifest
            && !valid_documents(&manifest.documents, cancel).map_err(|_| VerifyError::Cancelled)?
        {
            return Ok(Self::Discard);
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
        if *self == Self::Discard || (body.debug.origins.is_empty() && body.debug.locals.is_empty())
        {
            return Ok(Watches::default());
        }
        let documents = program
            .source_manifest
            .as_ref()
            .map_or(&[][..], |m| &m.documents);
        let poll = |pc: u32| {
            let pc = pc as usize;
            let p = decoded.partition_point(|op| op.start_pc <= pc);
            p.checked_sub(1)
                .and_then(|index| decoded[index].for_loop_back_edge_origin_pc())
                == Some(pc)
        };
        if !valid_positions(
            documents,
            &body.debug,
            Bounds::new(body),
            starts,
            poll,
            budget.cancel,
        )
        .map_err(|_| VerifyError::Cancelled)?
        {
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

pub(super) fn valid_documents(
    documents: &[Document],
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    for doc in documents {
        cancel.check()?;
        if doc.uri.len() > 4096 {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Bounds {
    refs: u32,
    scalars: u32,
    words: u32,
}

impl Bounds {
    pub(super) fn new(body: &CompactFunction) -> Self {
        // V-WORD has already bounded both banks and the body word count.
        Self {
            refs: body.refs.len() as u32,
            scalars: body.scalars.len() as u32,
            words: body.words.len() as u32,
        }
    }
}

/// F6 static checks apply to the entire map, even when watches will never be read.
pub(super) fn valid_positions(
    documents: &[Document],
    debug: &FuncDebugInfo,
    bounds: Bounds,
    starts: &Starts,
    poll: impl Fn(u32) -> bool,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let executable = |pc| !starts.before_entry(pc) && starts.contains(pc);
    let mut prior = None;
    for point in &debug.origins {
        cancel.check()?;
        let pc = point.pc as usize;
        if prior.is_some_and(|previous| previous >= pc) || !(executable(pc) || poll(point.pc)) {
            return Ok(false);
        }
        prior = Some(pc);
        if let Origin::Source { file, span } = &point.origin
            && (span.start > span.end
                || documents
                    .get(*file as usize)
                    .is_none_or(|doc| span.end > doc.byte_length))
        {
            return Ok(false);
        }
    }
    for local in &debug.locals {
        cancel.check()?;
        let limit = match local.bank {
            SlotBank::Ref => bounds.refs,
            SlotBank::Scalar => bounds.scalars,
        };
        // F6: parameters and captures describe root bindings, never nested scopes.
        if (local.kind != LocalKind::Local && local.depth != 0)
            || u32::from(local.slot) >= limit
            || local.pcs.is_empty()
            || !executable(local.pcs.start as usize)
            || (local.pcs.end != bounds.words && !executable(local.pcs.end as usize))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Clone, Copy)]
struct Change {
    word: usize,
    pc: u32,
    bits: u64,
}

/// One sequence per bitmap word. The secondary index visits only transitions
/// within a straight-line block. Both indexes die with verification.
#[derive(Default)]
pub(super) struct Watches {
    words: Vec<Range<usize>>,
    changes: Vec<Change>,
    by_pc: Vec<usize>,
    pub(super) references: bool,
}

impl Watches {
    fn new(function: &CompactFunction, budget: &mut Budget<'_>) -> Result<Self, VerifyError> {
        let locals = &function.debug.locals;
        if locals.is_empty() {
            return Ok(Self::default());
        }
        let count = locals
            .len()
            .checked_mul(2)
            .ok_or(VerifyError::Limit("watch endpoints"))?;
        budget.work(count.saturating_mul(count.ilog2() as usize + 1))?;
        let mut events = allocate(count, "watch endpoints")?;
        let mut references = false;
        for local in locals {
            budget.check()?;
            references |= local.bank == SlotBank::Ref;
            let base = match local.bank {
                SlotBank::Ref => 0,
                SlotBank::Scalar => function.refs.len(),
            };
            let slot = base + usize::from(local.slot);
            events.push((slot / 64, local.pcs.start, slot % 64, true));
            events.push((slot / 64, local.pcs.end, slot % 64, false));
        }
        events.sort_unstable();
        let mut words = allocate(
            count.min((function.refs.len() + function.scalars.len()).div_ceil(64)),
            "watch words",
        )?;
        let mut changes = Vec::new();
        for group in events.chunk_by(|a, b| a.0 == b.0) {
            let start = changes.len();
            let mut counts = [0u32; 64];
            let mut bits = 0;
            for same_pc in group.chunk_by(|a, b| a.1 == b.1) {
                let (word, pc, _, _) = same_pc[0];
                if pc as usize == function.words.len() {
                    break;
                }
                let old = bits;
                for &(_, _, bit, starts) in same_pc {
                    budget.check()?;
                    let aliases = &mut counts[bit];
                    if starts {
                        *aliases = aliases
                            .checked_add(1)
                            .ok_or(VerifyError::Limit("watch aliases"))?;
                        bits |= 1 << bit;
                    } else {
                        // Each end follows its own checked, nonempty start.
                        *aliases -= 1;
                        if *aliases == 0 {
                            bits &= !(1 << bit);
                        }
                    }
                }
                if old != bits {
                    changes
                        .try_reserve(1)
                        .map_err(|_| VerifyError::Limit("watch changes"))?;
                    changes.push(Change { word, pc, bits });
                }
            }
            words.push(start..changes.len());
        }
        drop(events);
        let mut by_pc = allocate(changes.len(), "watch order")?;
        by_pc.extend(0..changes.len());
        budget.work(
            changes
                .len()
                .saturating_mul(changes.len().ilog2() as usize + 1),
        )?;
        by_pc.sort_unstable_by_key(|&i| changes[i].pc);
        Ok(Self {
            words,
            changes,
            by_pc,
            references,
        })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.words.is_empty()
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
                let first = steps[range.start].pc;
                let last = steps[range.end - 1].pc;
                let mut changes = self.after(first, budget)?;
                Rule::Metadata.require(
                    self.active(first, budget)?.next().is_none()
                        && changes.through(last).next().is_none(),
                    "watch on unreachable instruction",
                )?;
            }
        }
        Ok(())
    }

    fn seek(&self, range: Range<usize>, pc: u32) -> u64 {
        let changes = &self.changes[range];
        let end = changes.partition_point(|value| value.pc <= pc);
        changes[..end].last().map_or(0, |v| v.bits)
    }

    /// Pre-step bits at an arbitrary block boundary, including revisits.
    pub(super) fn active(
        &self,
        pc: u32,
        budget: &mut Budget<'_>,
    ) -> Result<impl Iterator<Item = (usize, u64)> + '_, VerifyError> {
        for range in &self.words {
            budget.work(range.len().ilog2() as usize + 1)?;
        }
        Ok(self.words.iter().filter_map(move |range| {
            let bits = self.seek(range.clone(), pc);
            (bits != 0).then(|| (self.changes[range.start].word, bits))
        }))
    }

    /// A definition kills demand from later instructions. A pre-step watch
    /// may still need the old value in this word.
    pub(super) fn at(
        &self,
        pc: u32,
        word: usize,
        budget: &mut Budget<'_>,
    ) -> Result<u64, VerifyError> {
        budget.work(self.words.len().ilog2() as usize + 1)?;
        let Ok(i) = self
            .words
            .binary_search_by_key(&word, |range| self.changes[range.start].word)
        else {
            return Ok(0);
        };
        let range = self.words[i].clone();
        budget.work(range.len().ilog2() as usize + 1)?;
        Ok(self.seek(range, pc))
    }

    pub(super) fn after(
        &self,
        pc: u32,
        budget: &mut Budget<'_>,
    ) -> Result<Changes<'_>, VerifyError> {
        budget.work(self.by_pc.len().ilog2() as usize + 1)?;
        let start = self.by_pc.partition_point(|&i| self.changes[i].pc <= pc);
        Ok(Changes {
            order: &self.by_pc[start..],
            values: &self.changes,
        })
    }
}

pub(super) struct Changes<'a> {
    order: &'a [usize],
    values: &'a [Change],
}

impl Changes<'_> {
    /// Visit (word, old bits, new bits) at every boundary through this PC.
    pub(super) fn through(&mut self, pc: u32) -> impl Iterator<Item = (usize, u64, u64)> + '_ {
        iter::from_fn(move || {
            let (&i, rest) = self.order.split_first()?;
            let change = self.values[i];
            if change.pc > pc {
                return None;
            }
            self.order = rest;
            let before = if i > 0 && self.values[i - 1].word == change.word {
                self.values[i - 1].bits
            } else {
                0
            };
            Some((change.word, before, change.bits))
        })
    }
}
