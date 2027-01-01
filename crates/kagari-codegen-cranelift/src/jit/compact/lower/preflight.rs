//! Fast, rooted and completion edges for a single allocation instruction.
//! Without gc-stress the emitter never creates these blocks.
use std::mem::offset_of;

use cranelift_codegen::ir::{Block, InstBuilder, MemFlagsData, Value, condcodes::IntCC, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    heap::ArrayKind,
    jit::{
        CallArgs, Constructor, ConstructorKind, JitBanks, JitVmCtx,
        origins::Transition,
        preflight::{ENABLED, READY, Shape, UNSPLIT},
    },
    layout::transport::ScalarGroup,
};

use super::{BodyLowering, abi};
use crate::jit::compact::banks::offset;

#[derive(Clone, Copy)]
pub(super) enum Inputs {
    Window(CallArgs),
    // Unlike a constructor window, seed and count may have unrelated homes.
    Repeat([Option<u32>; 2]),
}

pub(super) struct Claim {
    pub(super) miss: Block,
    trial: Option<(Block, Value, Inputs, usize)>,
}

impl BodyLowering<'_> {
    pub(super) fn stage_constructor(
        &mut self,
        args: &mut CallArgs,
    ) -> Result<(), BackendCompileError> {
        if ENABLED && args.deferred {
            for (i, &src) in args
                .root_values(&self.flow.body.ssa.operands)
                .iter()
                .enumerate()
            {
                self.stage_copy(u32::from(args.ref_base) + i as u32, src)?;
            }
            // Deferred moves precede the consumer's mask. Their original
            // locals may cease to exist during a collecting preflight.
            args.deferred = false;
        }
        Ok(())
    }

    pub(super) fn fixed_claim(
        &mut self,
        site: Constructor,
        args: CallArgs,
        miss: Block,
    ) -> Result<Claim, BackendCompileError> {
        if !ENABLED {
            return Ok(Claim { miss, trial: None });
        }
        let (shape, kind, n) = match site.kind {
            ConstructorKind::GroupArray { count } => {
                (Shape::Array, ArrayKind::Wide, i64::from(count))
            }
            ConstructorKind::RefArray => (Shape::Array, ArrayKind::Ref, i64::from(args.roots)),
            _ => (
                Shape::Tail,
                ArrayKind::Unit,
                i64::from(args.roots) | (i64::from(args.scalars.count) << 16),
            ),
        };
        let size = self.builder.ins().iconst(types::I64, n);
        self.preflight(
            site.pc as usize,
            Inputs::Window(args),
            (shape, kind, size),
            miss,
        )
    }

    pub(super) fn preflight(
        &mut self,
        pc: usize,
        inputs: Inputs,
        request: (Shape, ArrayKind, Value),
        ordinary: Block,
    ) -> Result<Claim, BackendCompileError> {
        if !ENABLED {
            return Ok(Claim {
                miss: ordinary,
                trial: None,
            });
        }
        let (shape, kind, size) = request;
        let probe = self.header_word(self.vmctx, offset_of!(JitVmCtx, stress_probe));
        let run = self.builder.create_block();
        let attempt = self.builder.create_block();
        self.builder.append_block_param(attempt, self.pointer);
        let zero = self.builder.ins().iconst(self.pointer, 0);
        self.builder
            .ins()
            .brif(probe, run, &[], attempt, &[zero.into()]);
        self.enter_local(run);
        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer, types::I16, types::I16, types::I64],
            self.pointer,
        );
        let shape = self.builder.ins().iconst(types::I16, shape as i64);
        let kind = self.builder.ins().iconst(types::I16, kind as i64);
        let bytes = self.invoke(sig, probe, &[self.runtime, shape, kind, size]);
        let split = self
            .builder
            .ins()
            .icmp_imm_s(IntCC::NotEqual, bytes, UNSPLIT as i64);
        self.require(split, ordinary);
        let ready = self
            .builder
            .ins()
            .icmp_imm_s(IntCC::Equal, bytes, READY as i64);
        let rooted = self.miss_block();
        self.builder
            .ins()
            .brif(ready, attempt, &[zero.into()], rooted, &[]);
        self.enter_local(rooted);
        self.stress_transfer(pc, inputs, bytes)?;
        self.refresh_inputs(pc)?;
        if let Inputs::Repeat(ids) = inputs {
            let bank = self.scalar_bank();
            for id in ids.into_iter().flatten() {
                let home = u32::from(self.flow.scalar_home(id)?);
                let bits = self.builder.ins().load(
                    types::I64,
                    MemFlagsData::trusted(),
                    bank,
                    offset(home, 8)?,
                );
                self.write_bits(id, bits)?;
            }
        }
        let traced = self.header_word(self.runtime, offset_of!(JitBanks, stress_traced));
        self.builder.ins().jump(attempt, &[traced.into()]);
        self.enter_local(attempt);
        let index = self.builder.block_params(attempt)[0];
        Ok(Claim {
            miss: self.miss_block(),
            trial: Some((ordinary, index, inputs, pc)),
        })
    }

    fn stress_transfer(
        &mut self,
        pc: usize,
        inputs: Inputs,
        bytes: Value,
    ) -> Result<(), BackendCompileError> {
        self.prepare_outgoing()?;
        self.publish_roots(pc)?;
        match inputs {
            Inputs::Window(args) => self.consumer_inputs(args.scalars)?,
            Inputs::Repeat(ids) => {
                self.effect_inputs(ids.map(|src| src.map(|id| ScalarGroup::One([id]))))?
            }
        }
        let callback = self.header_word(self.vmctx, offset_of!(JitVmCtx, stress_stop));
        let sig = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer; 3],
            types::I32,
        );
        let word = self.builder.ins().iconst(self.pointer, pc as i64);
        let status = self.transfer(
            Transition::Effect(pc as u32),
            sig,
            callback,
            &[self.runtime, word, bytes],
        );
        self.check_status(status);
        Ok(())
    }

    pub(super) fn uncovered_claim(&mut self) {
        if ENABLED {
            let at = offset_of!(JitBanks, stress_uncovered);
            let old = self.header_word(self.runtime, at);
            let next = self.builder.ins().iadd_imm_s(old, 1);
            self.builder
                .ins()
                .store(MemFlagsData::trusted(), next, self.runtime, at as i32);
        }
    }

    pub(super) fn finish_claim(&mut self, claim: Claim) -> Result<(), BackendCompileError> {
        let Some((ordinary, index, inputs, pc)) = claim.trial else {
            return Ok(());
        };
        // Count actual generated publication independently of the poll.
        let base = self.builder.ins().iadd(self.runtime, index);
        let at = offset_of!(JitBanks, stress_hits);
        let old = self.header_word(base, at);
        let hits = self.builder.ins().iadd_imm_s(old, 1);
        self.builder
            .ins()
            .store(MemFlagsData::trusted(), hits, base, at as i32);
        let done = self.continuation();
        self.builder.ins().jump(done, &[]);
        self.enter_local(claim.miss);
        let enabled = self.header_word(self.vmctx, offset_of!(JitVmCtx, stress_probe));
        self.require(enabled, ordinary);
        let finish = self.builder.ins().iconst(self.pointer, READY as i64);
        self.stress_transfer(pc, inputs, finish)?;
        self.refresh_roots(pc)?;
        self.builder.ins().jump(done, &[]);
        self.enter_local(done);
        Ok(())
    }
}
