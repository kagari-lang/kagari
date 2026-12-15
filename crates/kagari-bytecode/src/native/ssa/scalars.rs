//! Assign executable scalar definitions in evaluation order. An outgoing
//! move is an alias, including when an intervening write changes its home.
//! Only reads reaching the start of a block need predecessor resolution.

use super::{
    Demand, Graph, check,
    joins::{self, Joins, Requests},
    rename::{self, Rename},
};
use crate::{
    native::scalar::ProjectionError,
    verify::{
        flow::VerifiedFlow,
        operands::{Outgoing, Slot},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    CallArgs, EdgeArgument, JitBlock, JitInstruction, ScalarSnapshot, ScalarSsa, ScalarTerminator,
};

pub(in crate::native) struct Scalars {
    pub(in crate::native) homes: Vec<u16>,
    operands: Vec<u32>,
    transfers: Box<[EdgeArgument]>,
    block: u32,
    at: usize,
    locals: usize,
    // Block ID and latest definition for each local and outgoing position.
    current: Vec<(u32, u32)>,
    writes: Vec<u32>,
    pending: Requests,
}

impl Scalars {
    pub(in crate::native) fn new(flow: &VerifiedFlow, locals: usize) -> Self {
        let inputs = flow.inputs[1];
        let mut current = Vec::new();
        let backedge = flow.jumps_to_entry();
        if !backedge {
            current.extend((0..inputs).map(|id| (0, id)));
        }
        Self {
            homes: (0..inputs).map(|id| id as u16).collect(),
            operands: Vec::new(),
            transfers: Box::default(),
            block: 0,
            at: 0,
            locals,
            current,
            writes: if flow.len() > 1 || backedge {
                vec![0; flow.operands.operations.len()]
            } else {
                Vec::new()
            },
            pending: Requests::default(),
        }
    }

    pub(in crate::native) fn into_ssa(self) -> ScalarSsa {
        ScalarSsa {
            homes: self.homes.into_boxed_slice(),
            operands: self.operands.into_boxed_slice(),
            transfers: self.transfers,
        }
    }

    pub(in crate::native) fn enter(&mut self, block: usize) {
        self.block = block as u32;
    }

    pub(in crate::native) fn at(&mut self, ordinal: usize) {
        self.at = ordinal;
    }

    pub(in crate::native) fn operand(&self, index: usize) -> Option<u32> {
        self.operands.get(index).copied()
    }

    fn set(&mut self, pos: usize, id: u32) {
        if self.current.len() <= pos {
            self.current.resize(pos + 1, (u32::MAX, 0));
        }
        self.current[pos] = (self.block, id);
    }

    fn get(&mut self, pos: usize) -> u32 {
        if let Some(&(block, id)) = self.current.get(pos)
            && block == self.block
        {
            return id;
        }
        let id = self.pending.read(pos, self.block, self.locals);
        self.set(pos, id);
        id
    }

    fn define(&mut self, pos: usize, id: u32) {
        self.set(pos, id);
        if !self.writes.is_empty() {
            self.writes[self.at] = id;
        }
    }

    pub(in crate::native) fn stage(&mut self, flow: &VerifiedFlow) {
        let op = &flow.operands.operations[self.at];
        let (Outgoing::Move(Slot::Scalar(offset)), Some(Slot::Scalar(src))) =
            (&op.outgoing, op.reads[0])
        else {
            unreachable!("verified scalar move")
        };
        let value = self.get(usize::from(src));
        self.define(self.locals + usize::from(*offset), value);
    }

    pub(in crate::native) fn consume(
        &mut self,
        flow: &VerifiedFlow,
        cancel: &CancellationToken,
    ) -> Result<CallArgs, ProjectionError> {
        let window = match &flow.operands.operations[self.at].outgoing {
            Outgoing::Consume(id) => flow.operands.window(*id),
            Outgoing::LocalRefs(range) => {
                return Ok(CallArgs {
                    ref_base: range.start,
                    roots: range.end - range.start,
                    scalars: ScalarSnapshot::default(),
                });
            }
            _ => return Ok(CallArgs::default()),
        };
        let [ref_base, base] = window.bases;
        let [roots, count] = window.counts;
        let first = self.operands.len() as u32;
        if count > 0 {
            for &slot in flow
                .operands
                .arguments(self.at)
                .expect("verified arguments")
            {
                check(cancel)?;
                if let Slot::Scalar(offset) = slot {
                    let id = self.get(self.locals + usize::from(offset));
                    self.operands.push(id);
                }
            }
        }
        Ok(CallArgs {
            ref_base,
            roots,
            scalars: ScalarSnapshot { first, base, count },
        })
    }

    pub(in crate::native) fn instruction(&mut self, op: &mut JitInstruction) {
        rename::instruction(op, self);
    }

    pub(in crate::native) fn terminator(&mut self, op: &mut ScalarTerminator) {
        rename::terminator(op, self);
    }

    pub(in crate::native) fn demand(&self, arrays: bool) -> Demand {
        Demand {
            locals: arrays || self.pending.has_local,
            window: self.pending.has_window,
        }
    }

    pub(in crate::native) fn resolve(
        &self,
        graph: &Graph<'_>,
        cancel: &CancellationToken,
    ) -> Result<Joins, ProjectionError> {
        joins::resolve(graph, &self.writes, &self.pending, self.locals, cancel)
    }

    pub(in crate::native) fn finish(
        &mut self,
        blocks: &mut [JitBlock],
        mut joins: Joins,
        cancel: &CancellationToken,
    ) -> Result<(), ProjectionError> {
        if self.pending.is_empty() {
            return Ok(());
        }
        for block in blocks {
            check(cancel)?;
            for op in &mut block.instructions {
                check(cancel)?;
                rename::instruction(op, &mut joins);
            }
            rename::terminator(&mut block.terminator, &mut joins);
        }
        for id in &mut self.operands {
            check(cancel)?;
            joins.read(id);
        }
        self.homes.extend(joins.homes);
        self.transfers = joins.transfers.into_boxed_slice();
        Ok(())
    }
}

impl Rename for Scalars {
    fn read(&mut self, slot: &mut u32) {
        *slot = self.get(*slot as usize);
    }

    fn write(&mut self, slot: &mut u32) {
        let id = self.homes.len() as u32;
        self.homes.push(*slot as u16);
        self.define(*slot as usize, id);
        *slot = id;
    }

    fn forwarded(&mut self, _: &mut u32) {}
}
