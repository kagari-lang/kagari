//! Assign local definitions in evaluation order. An outgoing
//! move is an alias, including when an intervening write changes its home.
//! Only reads reaching the start of a block need predecessor resolution.

use super::{
    Bindings, check, joins,
    rename::{self, Rename},
};
use crate::{
    native::scalar::ProjectionError,
    verify::{
        flow::VerifiedFlow,
        operands::{Operation, Outgoing, Slot},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    CallArgs, Home, JitBlock, JitInstruction, NativeSsa, ScalarSnapshot, ScalarTerminator,
};

pub(in crate::native) struct Definitions {
    homes: Vec<Home>,
    operands: Vec<u32>,
    block: u32,
    bindings: Bindings,
}

impl Definitions {
    pub(in crate::native) fn new(flow: &VerifiedFlow, scalars: usize, roots: usize) -> Self {
        let [root_inputs, scalar_inputs] = flow.inputs;
        let homes = (0..scalar_inputs)
            .map(|id| Home::Scalar(id as u16))
            .chain((0..root_inputs).map(|id| Home::Root(id as u16)))
            .collect();
        Self {
            homes,
            operands: Vec::new(),
            block: 0,
            bindings: Bindings::new(flow, scalars, roots),
        }
    }

    pub(in crate::native) fn enter(&mut self, block: usize) {
        self.block = block as u32;
    }

    pub(in crate::native) fn operand(&self, index: usize) -> Option<u32> {
        self.operands.get(index).copied()
    }

    fn allocate(&mut self, home: Home) -> u32 {
        let id = self.homes.len() as u32;
        self.homes.push(home);
        id
    }

    pub(in crate::native) fn stage(&mut self, op: &Operation) {
        let (Outgoing::Move(Slot::Scalar(offset)), Some(Slot::Scalar(src))) =
            (&op.outgoing, op.reads[0])
        else {
            unreachable!("verified scalar move")
        };
        let value = self.bindings.read(self.block, usize::from(src));
        self.bindings.define(
            self.block,
            self.bindings.locals + usize::from(*offset),
            value,
        );
    }

    pub(in crate::native) fn consume(
        &mut self,
        flow: &VerifiedFlow,
        at: usize,
        cancel: &CancellationToken,
    ) -> Result<CallArgs, ProjectionError> {
        let window = match &flow.operands.operations[at].outgoing {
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
            for &slot in flow.operands.arguments(at).expect("verified arguments") {
                check(cancel)?;
                if let Slot::Scalar(offset) = slot {
                    let id = self
                        .bindings
                        .read(self.block, self.bindings.locals + usize::from(offset));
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

    /// Seal the native input and release all resolution scratch before
    /// running analyses on the finished graph.
    pub(in crate::native) fn finish(
        mut self,
        blocks: &mut [JitBlock],
        cancel: &CancellationToken,
    ) -> Result<NativeSsa, ProjectionError> {
        let joins = if self.bindings.reads.is_empty() {
            Box::default()
        } else {
            let mut joins = joins::resolve(blocks, &mut self.homes, &self.bindings, cancel)?;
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
            joins.pool.into_boxed_slice()
        };
        Ok(NativeSsa {
            homes: self.homes.into_boxed_slice(),
            operands: self.operands.into_boxed_slice(),
            joins,
        })
    }
}

impl Rename for Definitions {
    fn read(&mut self, slot: &mut u32) {
        *slot = self.bindings.read(self.block, *slot as usize);
    }

    fn root(&mut self, slot: &mut u32) {
        *slot = self
            .bindings
            .read(self.block, self.bindings.scalars + *slot as usize);
    }

    fn write(&mut self, slot: &mut u32) {
        let pos = *slot as usize;
        *slot = self.allocate(Home::Scalar(*slot as u16));
        self.bindings.define(self.block, pos, *slot);
    }

    fn write_root(&mut self, slot: &mut u32) {
        let pos = self.bindings.scalars + *slot as usize;
        *slot = self.allocate(Home::Root(*slot as u16));
        self.bindings.define(self.block, pos, *slot);
    }

    fn selected(&mut self, slot: &mut u32) {
        *slot = self.allocate(Home::Scalar(*slot as u16));
    }

    fn forwarded(&mut self, _: &mut u32) {}
}
