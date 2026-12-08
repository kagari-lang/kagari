use std::{
    borrow::Cow,
    hash::{Hash, Hasher},
};

use kagari_bytecode::compact::word::hashing::HashInput;
use kagari_exec::abi::representation::builtin_representation;

use crate::{
    kernel::{
        code::hashing::{HashAtom, HashPlan},
        heap::GcSlot,
    },
    value_hash::{self, Part},
};

use super::{CallFrame, Execution, Fault};

impl Execution<'_> {
    pub(super) fn hash_value(
        &mut self,
        frame: CallFrame,
        dst: u32,
        source: u32,
        input: HashInput,
    ) -> Result<(), Fault> {
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        let hash = match input {
            HashInput::Scalar(ty) => {
                let bits = self.scratch.scalars[frame.scalar_base as usize + source as usize];
                let part = Part::scalar(builtin_representation(ty), bits)
                    .ok_or(Fault::InvalidAggregateLayout)?;
                value_hash::single(part)
            }
            HashInput::String => {
                let text = self.scratch.refs[frame.ref_base as usize + source as usize];
                // SAFETY: the verified String local stays rooted and this operation does not collect.
                let text = unsafe { self.heap.string(text) }?;
                value_hash::single(Part::Str(Cow::Borrowed(text)))
            }
            HashInput::Tuple => {
                let tuple = self.scratch.refs[frame.ref_base as usize + source as usize];
                self.hash_tuple(tuple, self.body(frame).hash_plan(source))?
            }
        };
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        self.scratch.scalars[frame.scalar_base as usize + dst as usize] = hash;
        Ok(())
    }

    fn hash_tuple(&self, root: GcSlot, plan: &HashPlan) -> Result<u64, Fault> {
        let mut frames = Vec::<TupleFrame<'_>>::new();
        let mut hasher = value_hash::structural(plan.0.len());
        for (position, atom) in plan.0.iter().enumerate() {
            if position.is_multiple_of(1024) {
                self.cancel.check().map_err(|_| Fault::Cancelled)?;
            }
            while frames.last().is_some_and(|frame| frame.end == position) {
                frames.pop();
            }
            match *atom {
                HashAtom::Scalar { index, ty } => {
                    let frame = frames.last().expect("linked tuple hash parent");
                    let bits = *frame
                        .scalars
                        .get(index)
                        .ok_or(Fault::InvalidAggregateLayout)?;
                    Part::scalar(ty, bits)
                        .ok_or(Fault::InvalidAggregateLayout)?
                        .hash(&mut hasher);
                }
                HashAtom::String { index } => {
                    let frame = frames.last().expect("linked tuple hash parent");
                    let slot = *frame.refs.get(index).ok_or(Fault::InvalidAggregateLayout)?;
                    // SAFETY: the root local retains the verified String field, and hashing cannot collect.
                    let text = unsafe { self.heap.string(slot) }?;
                    Part::Str(Cow::Borrowed(text)).hash(&mut hasher);
                }
                HashAtom::Tuple { index, len, end } => {
                    Part::Tuple(len).hash(&mut hasher);
                    if len == 0 {
                        continue;
                    }
                    let slot = match frames.last() {
                        Some(frame) => {
                            *frame.refs.get(index).ok_or(Fault::InvalidAggregateLayout)?
                        }
                        None => root,
                    };
                    // SAFETY: the verified local and its exact tuple field chain remain rooted.
                    // Cancellation polls do not collect or mutate this heap.
                    let refs = unsafe { self.heap.tuple_refs(slot) }
                        .ok_or(Fault::InvalidAggregateLayout)?;
                    let scalars = unsafe { self.heap.scalars(slot) }?;
                    frames
                        .try_reserve(1)
                        .map_err(|_| Fault::AllocationFailure)?;
                    frames.push(TupleFrame { refs, scalars, end });
                }
            }
        }
        Ok(hasher.finish())
    }
}

struct TupleFrame<'a> {
    refs: &'a [GcSlot],
    scalars: &'a [u64],
    end: usize,
}
