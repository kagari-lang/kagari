//! Committed payload traffic and the common cold edge to Runtime.
use super::BodyLowering;
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData};
use kagari_codegen::diagnostic::BackendCompileError;

impl<'a> BodyLowering<'a> {
    pub(super) fn payload_store(&mut self, base: ir::Value, offset: i32, value: ir::Value) {
        self.store_payload_with_flags(base, offset, value, MemFlagsData::trusted());
    }

    pub(super) fn store_payload_with_flags(
        &mut self,
        base: ir::Value,
        offset: i32,
        value: ir::Value,
        flags: MemFlagsData,
    ) {
        self.builder.ins().store(flags, value, base, offset);
    }

    pub(super) fn payload_load(&mut self, ty: ir::Type, base: ir::Value, offset: i32) -> ir::Value {
        self.builder
            .ins()
            .load(ty, MemFlagsData::trusted(), base, offset)
    }

    pub(super) fn miss_block(&mut self) -> ir::Block {
        let miss = self.builder.create_block();
        self.builder.set_cold_block(miss);
        miss
    }

    pub(super) fn recover(
        &mut self,
        miss: ir::Block,
        fallback: impl FnOnce(&mut Self) -> Result<(), BackendCompileError>,
    ) -> Result<(), BackendCompileError> {
        let join = self.builder.create_block();
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(miss);
        // Clear before reconstructing the original call or constructor
        // operands. A later effect must preserve every staged argument.
        self.prepare_outgoing()?;
        fallback(self)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(())
    }
}
