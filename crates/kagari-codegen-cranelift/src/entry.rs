//! Shared scalar native-call ABI; each input owns its origin coordinate system.
#[cfg(test)]
use crate::scalar::OverflowEdge;
use crate::{
    internal_error,
    scalar::{LoweredValue, emit_resource_check, emit_store_result},
};
use cranelift_codegen::{
    Context,
    ir::{self, AbiParam, InstBuilder, MemFlagsData, types},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module};
use kagari_codegen::{BackendConfiguration, diagnostic::BackendCompileError};
use kagari_exec::{
    abi::{
        native::{ExecutableEntryPoint, ExecutableTrap},
        native_call::{JIT_POLL_EXECUTION_SYMBOL, JIT_STATUS_INTEGER_OVERFLOW, JIT_STATUS_OK},
    },
    ids::FunctionRef,
    native::{
        ExecutableFunctionArtifact, ExecutableSafepoint, ExecutableSafepointKind,
        ExecutableStackMap,
    },
};

pub(super) struct ScalarEntry {
    artifact: ExecutableFunctionArtifact,
    runtime_ptr: ir::Value,
    poll: (ir::SigRef, ir::Value),
    helper_error: ir::Block,
    overflow: ir::Block,
}

impl ScalarEntry {
    pub(super) fn poll(&mut self, builder: &mut FunctionBuilder<'_>, offset: usize) {
        emit_resource_check(
            builder,
            self.poll,
            self.runtime_ptr,
            self.helper_error,
            offset,
        );
        self.artifact.safepoints.push(ExecutableSafepoint {
            instruction_offset: offset,
            kind: ExecutableSafepointKind::RuntimeHelperCall {
                helper: JIT_POLL_EXECUTION_SYMBOL.into(),
            },
            stack_map: ExecutableStackMap::empty(),
        });
    }

    pub(super) fn overflow_at(&mut self, offset: usize) -> ir::Block {
        self.record_overflow(offset);
        self.overflow
    }

    #[cfg(test)]
    pub(super) fn compact_overflow_at(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        offset: usize,
        status: i32,
    ) -> OverflowEdge {
        self.record_overflow(offset);
        let status = builder.ins().iconst(types::I32, i64::from(status));
        OverflowEdge::Status(self.helper_error, status)
    }

    fn record_overflow(&mut self, offset: usize) {
        self.artifact.code.traps.push(ExecutableTrap {
            instruction_offset: offset,
            reason: "integer overflow".into(),
        });
    }

    pub(super) fn overflow_block(&self) -> ir::Block {
        self.overflow
    }
}

pub(super) fn lower<M: Module>(
    module: &mut M,
    configuration: &BackendConfiguration,
    function: FunctionRef,
    symbol: String,
    build: impl FnOnce(
        &mut FunctionBuilder<'_>,
        &mut ScalarEntry,
    ) -> Result<LoweredValue, BackendCompileError>,
) -> Result<(FuncId, ExecutableFunctionArtifact), BackendCompileError> {
    let mut artifact = ExecutableFunctionArtifact::new(
        configuration.backend.clone(),
        configuration.target.clone(),
        function,
    );
    let target = module.target_config();
    let pointer_type = target.pointer_type();
    let mut signature = module.make_signature();
    signature
        .params
        .extend([AbiParam::new(pointer_type), AbiParam::new(pointer_type)]);
    signature.returns.push(AbiParam::new(types::I32));
    let id = module
        .declare_function(&symbol, Linkage::Export, &signature)
        .map_err(|e| internal_error(format!("declare native entry: {e}")))?;
    artifact.code.entry = ExecutableEntryPoint::Symbol(symbol);
    let mut context = Context::new();
    context.func.signature = signature;
    let mut frontend = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
    let entry = builder.create_block();
    let helper_error = builder.create_block();
    builder.append_block_param(helper_error, types::I32);
    let overflow = builder.create_block();
    builder.switch_to_block(entry);
    builder.append_block_params_for_function_params(entry);
    let context_ptr = builder.block_params(entry)[0];
    let result_ptr = builder.block_params(entry)[1];
    let runtime_ptr = builder
        .ins()
        .load(pointer_type, MemFlagsData::trusted(), context_ptr, 0);
    let helpers = builder.ins().load(
        pointer_type,
        MemFlagsData::trusted(),
        context_ptr,
        i32::from(target.pointer_bytes()),
    );
    let poll = builder
        .ins()
        .load(pointer_type, MemFlagsData::trusted(), helpers, 0);
    let mut helper_sig = module.make_signature();
    helper_sig
        .params
        .extend([AbiParam::new(pointer_type), AbiParam::new(types::I64)]);
    helper_sig.returns.push(AbiParam::new(types::I32));
    let poll = (builder.import_signature(helper_sig), poll);
    let mut abi = ScalarEntry {
        artifact,
        runtime_ptr,
        poll,
        helper_error,
        overflow,
    };
    let result = build(&mut builder, &mut abi)?;
    emit_store_result(&mut builder, result_ptr, result);
    let ok = builder.ins().iconst(types::I32, i64::from(JIT_STATUS_OK));
    builder.ins().return_(&[ok]);
    builder.switch_to_block(helper_error);
    let status = builder.block_params(helper_error)[0];
    builder.ins().return_(&[status]);
    builder.switch_to_block(overflow);
    let status = builder
        .ins()
        .iconst(types::I32, i64::from(JIT_STATUS_INTEGER_OVERFLOW));
    builder.ins().return_(&[status]);
    builder.seal_all_blocks();
    builder.finalize(target);
    module
        .define_function(id, &mut context)
        .map_err(|e| internal_error(format!("define native entry: {e}")))?;
    module.clear_context(&mut context);
    Ok((id, abi.artifact))
}
