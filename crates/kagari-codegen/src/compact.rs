//! Native compilation boundary for independently checked Compact scalar facts.
use crate::diagnostic::BackendCompileError;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{native_call::JitValue, representation::ValueType},
    ids::FunctionRef,
    jit::{JitImage, ScalarBody},
    native::{ExecutableFunctionArtifact, NativeCompilationProduct},
    operations::BinaryOp,
};

/// Receives checked operations in execution order, using Compact word PCs.
pub trait CompactScalarSink {
    fn slot(&mut self, ty: ValueType) -> Result<(), BackendCompileError>;

    fn poll(&mut self, pc: usize) -> Result<(), BackendCompileError>;

    fn constant(&mut self, dst: u32, value: JitValue) -> Result<(), BackendCompileError>;

    fn copy(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError>;

    /// The RHS is either a slot (`Ok`) or a literal i32 (`Err`).
    fn binary_i32(
        &mut self,
        pc: usize,
        op: BinaryOp,
        dst: u32,
        lhs: u32,
        rhs: Result<u32, i32>,
    ) -> Result<(), BackendCompileError>;
}

/// An in-process compiler for an explicitly selected Compact artifact entry.
/// Unlike the MIR route, this interface has no interpreter decision.
///
/// # Safety
/// On verified input, successful code must implement the projected body and
/// the Compact native ABI on this host, with exact word PCs and no unwinding.
/// The product must keep its immutable code and dependencies live independently
/// of the backend. Neither compilation nor admission may execute script code.
pub unsafe trait CompactEntryBackend {
    /// Compile one program-wide function. Project its operations and final
    /// `(return_word_pc, scalar_slot)` (`None` for unit), then admit its
    /// descriptor before making code executable. Propagate callback errors.
    fn compile_projected_entry(
        &self,
        function: FunctionRef,
        project: impl FnOnce(
            &mut dyn CompactScalarSink,
        ) -> Result<(usize, Option<u32>), BackendCompileError>,
        admit: impl FnOnce(&ExecutableFunctionArtifact) -> Result<(), BackendCompileError>,
    ) -> Result<NativeCompilationProduct, BackendCompileError>;
}

/// Compiles an image of verified Compact scalar bodies for in-process execution.
///
/// # Safety
/// Each returned entry must implement the corresponding projected body under the
/// host C ABI, preserve poll order and fault PCs, and never unwind into generated
/// code. Report a sound generated stack bound for admission and keep the code
/// live through the image owner. Compilation must not execute script code.
pub unsafe trait CompactJitCompiler {
    /// Preserve body indices and interpreter-only (`None`) entries. A compilation
    /// error or observed cancellation must not return a partially compiled image.
    fn compile_jit(
        &self,
        bodies: &[Option<ScalarBody>],
        cancel: &CancellationToken,
    ) -> Result<JitImage, BackendCompileError>;
}
