//! Use a total predicate before committing a fresh root. All instructions
//! before reservation are replayable and cannot move the banks or heap.
use super::{Admission, BodyLowering, Call, abi, capacity};
use crate::jit::compact::{abi::Supply, plan::placement::Placement};
use cranelift_codegen::ir::{self, InstBuilder, condcodes::IntCC, types};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::jit::{COUNT_PRIVATE_ENTRIES, DirectCall, JitSlot, origins::Transition};

impl BodyLowering<'_> {
    pub(in crate::jit::compact::lower) fn placed(
        &mut self,
        factory: &DirectCall,
        consumer: &DirectCall,
        placement: &Placement,
        cancel: &CancellationToken,
    ) -> Result<bool, BackendCompileError> {
        let Some(Call::Machine(
            _,
            Admission::Check {
                need,
                cost: Some(_),
            },
            None,
        )) = self.plan.route(consumer)
        else {
            return Ok(false);
        };
        debug_assert!(self.region.is_none());
        let JitSlot::Root(dst) = factory.result else {
            unreachable!()
        };
        let miss = self.miss_block();
        let done = self.builder.create_block();
        // Even an immediate rejection owes the original call admission.
        // Stale activations carry no credit to bypass ordinary selection.
        let fits = capacity(&mut self.builder, self.calls.credit()?, *need);
        self.require(fits, miss);
        let fields = self.project_factory(
            factory,
            usize::from(placement.allocation.site.args.scalars.count),
            miss,
            cancel,
        )?;
        let accept = self.test_fields(consumer, placement, &fields, miss)?;
        let publish = self.builder.create_block();
        self.builder.ins().brif(accept, publish, &[], done, &[]);
        self.builder.switch_to_block(publish);
        self.materialize_fields(&placement.allocation, dst, &fields, miss)?;

        // The collecting path can reenter or install a new body. It must
        // run the ordinary guard, even if the first test already succeeded.
        let passed = self.builder.declare_var(types::I8);
        let yes = self.builder.ins().iconst(types::I8, 1);
        self.builder.def_var(passed, yes);
        self.recover(miss, |this| {
            this.fallback_call(factory, cancel)?;
            let no = this.builder.ins().iconst(types::I8, 0);
            this.builder.def_var(passed, no);
            Ok(())
        })?;
        // Both the expanded return and the Runtime handoff retired
        // the whole old window, including unused staged positions.
        self.staged_end = self.outgoing_refs.start;
        let proof = self.builder.use_var(passed);
        self.direct(consumer, Some(proof), cancel)?;
        self.builder.ins().jump(done, &[]);
        self.builder.switch_to_block(done);
        Ok(true)
    }

    fn test_fields(
        &mut self,
        consumer: &DirectCall,
        placement: &Placement,
        fields: &[ir::Value],
        miss: ir::Block,
    ) -> Result<ir::Value, BackendCompileError> {
        let target = self.compilation.plans[placement.predicate]
            .core
            .expect("declared predicate");
        let mut inputs = vec![self.vmctx];
        for (index, &source) in placement.sources.iter().enumerate() {
            inputs.push(if index == placement.root {
                fields[0]
            } else {
                self.root_input(consumer.args, source as u16)?
            });
        }
        abi::adapt_inputs(
            &mut self.builder,
            &self.compilation.plans[placement.predicate].entry,
            &mut inputs,
            Supply::Fields(placement.root, fields),
        );
        let function = self.direct_calls.imports[&target.id];
        let call = self.builder.ins().call(function, &inputs);
        self.mark_call(call, Transition::Private(consumer.pc as u32));
        let [bits, terminal] = *self
            .builder
            .inst_results(call)
            .first_chunk()
            .expect("guard results");
        if COUNT_PRIVATE_ENTRIES {
            self.count_child();
        }
        let failed = abi::leaf_failed(&mut self.builder, terminal);
        let ok = self.builder.ins().icmp_imm_u(IntCC::Equal, failed, 0);
        self.require(ok, miss);
        let sense = if placement.on_true {
            IntCC::NotEqual
        } else {
            IntCC::Equal
        };
        Ok(self.builder.ins().icmp_imm_u(sense, bits, 0))
    }
}
