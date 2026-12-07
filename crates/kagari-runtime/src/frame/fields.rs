//! Cold aggregate and Host field operations release control before opening value sources.
pub(super) mod access;
use crate::{
    Runtime,
    error::{RuntimeError, fault::EngineFault},
    execution::roots::ExecutionRoots,
    frame::{
        ExecutionFrame, FrameStack,
        cursor::kernel::{RegionError, RegionExit},
        instruction::Inputs,
    },
    host::HostCallContext,
    module::{ExecutableModule, execution::fields::PreparedFieldOperation},
};
use kagari_bytecode::{instruction::Slot, module::CallableTarget};
use std::slice;

impl ExecutionFrame {
    pub(super) fn prepared_field(&self, index: usize) -> Option<&PreparedFieldOperation> {
        let CallableTarget::Script(function) = self.target else {
            return None;
        };
        self.loaded
            .execution()
            .functions
            .get(function.index())?
            .fields
            .get(index)
    }
}

impl FrameStack {
    pub(super) fn execute_prepared_field(
        &self,
        runtime: &mut Runtime,
        index: usize,
    ) -> Result<RegionExit, RegionError> {
        let (operation, frame_slots) = {
            let frame = self.current(runtime)?;
            let operation = *frame.prepared_field(index).ok_or_else(|| {
                runtime
                    .resources()
                    .quarantine(EngineFault::InvalidPreparedFieldOrdinal)
            })?;
            (operation, frame.slots())
        };
        // A write's original input precedes fallible layout preparation and
        // receiver access, including its scalar tag and initialization state.
        runtime
            .memory
            .scope(&runtime.resources, |cx, roots| {
                ExecutionRoots::with(roots, cx, |slots| {
                    let mut values = frame_slots.operands(slots)?;
                    Ok(access::admit_input(&mut values, &operation).map(|_| ()))
                })
            })
            .map_err(RegionError::storage)??;
        let layout = self
            .current(runtime)?
            .field_layout(runtime, operation.layout_site)?;
        let Runtime {
            memory,
            host,
            resources,
            ..
        } = runtime;
        memory
            .scope(resources, |cx, roots| {
                ExecutionRoots::with(roots, cx, |slots| {
                    let mut values = frame_slots.operands(slots)?;
                    Ok(access::execute(
                        &mut values,
                        &operation,
                        &layout,
                        host,
                        resources,
                    ))
                })
            })
            .map_err(RegionError::storage)??;
        self.complete_source_write(runtime);
        Ok(RegionExit::Safepoint)
    }
}

pub(crate) enum HostFieldOperation {
    Get(Slot),
    Set(Slot),
}

impl FrameStack {
    pub(crate) fn access_host_field(
        &self,
        runtime: &mut Runtime,
        owner: &ExecutableModule,
        field: usize,
        receiver: Slot,
        operation: HostFieldOperation,
    ) -> Result<(), RuntimeError> {
        runtime.reject_candidate_external_access()?;
        let inputs = match operation {
            HostFieldOperation::Get(dst) => {
                Inputs::prepare(self, runtime, slice::from_ref(&receiver), dst)?
            }
            HostFieldOperation::Set(value) => {
                Inputs::prepare_effect(self, runtime, &[receiver, value])?
            }
        };
        let binding = owner.host_field_binding(field).ok_or_else(|| {
            runtime
                .resources
                .quarantine(EngineFault::HostInvariant("missing linked Host field"))
        })?;
        let views = inputs.views(runtime)?;
        let mut call = HostCallContext::new(runtime, &[])?;
        match operation {
            HostFieldOperation::Get(dst) => {
                let value = binding.read(&mut call, owner, &views[0])?;
                self.write_slot(call.runtime_mut(), dst, &value)
            }
            HostFieldOperation::Set(_) => {
                binding.write(&mut call, owner, &views[0], &views[1])?;
                self.complete_source_write(call.runtime());
                Ok(())
            }
        }
    }
}
