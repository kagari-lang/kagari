//! Native compilation boundary for independently checked Compact facts.
use crate::diagnostic::BackendCompileError;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{
        ArrayBounds, FieldLayout, FieldShape, JitBody, JitImage, JitInstruction, JitSlot,
        ScalarTerminator, Transfer,
    },
};

/// Compiles an image of verified Compact bodies for in-process execution.
///
/// # Safety
/// Each returned entry must implement the corresponding projected body under the
/// host C ABI, preserve fault PCs and the shared execution cancellation policy,
/// write the exact successful return PC without a helper, and never unwind into
/// generated code. Report a sound generated stack bound for admission and keep the code
/// live through the image owner. Managed reads and writes may use only the
/// projected fields and admitted bank windows. Release interior pointers and
/// publish roots before each potentially collecting callback, then reload
/// bank bases and current roots before further use. Only the immutable
/// array length can survive through `BindArrayLength`. An exact extent
/// or proven index applies only to that use. Always obtain the current
/// base and preserve the element's storage and validation rules.
/// The reservation leaf never touches either
/// bank or pending frames. Pass only the linked allocation class. On a
/// non-null result, initialize its complete header and tails and publish
/// the rooted result before any transfer, safepoint or fallible operation.
/// Closure dispatch must resolve the live, rooted receiver in this
/// invocation. Only the exact current generated body may match a
/// projected alternative. The resolver cannot collect, reenter, change
/// the pending chain or retain a pointer to either bank.
/// A linked callee using literals must match the invocation's actual
/// constant table owner before entry. All such indices are image-local.
/// Compilation must not execute script code.
pub unsafe trait CompactJitCompiler {
    /// Preserve body indices and interpreter-only (`None`) entries. A compilation
    /// error or observed cancellation must not return a partially compiled image.
    fn compile_jit(
        &self,
        bodies: &[Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<JitImage, BackendCompileError>;
}

/// Whether an installed body needs a physical Runtime frame on private entry.
/// Include all reachable operations and cold continuations. For an edge
/// eliminated by a complete expansion, include its selected effects in
/// place of the call. Valid only for this compilation and binding.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum FrameExposure {
    /// Only the machine frame is live. A terminal scalar trap carries
    /// its own origin. References can live in registers. No polls,
    /// visible writes or stateful transfers are possible.
    Never,
    /// The frame must be recoverable throughout the call.
    #[default]
    DuringCall,
}

impl FrameExposure {
    /// On a target with direct heap access, classify the selected operation.
    /// A direct read of an initialized object needs no shadow slot.
    /// Include every cold edge. A checked variant, text comparison or
    /// unresolved array bound can transfer to Runtime. Keep writes out
    /// of terminal expansions until their commit order is represented.
    pub fn instruction(&mut self, op: &JitInstruction) {
        match op {
            JitInstruction::CopyRoot { .. }
            | JitInstruction::Equal { text: false, .. }
            | JitInstruction::Field {
                layout:
                    FieldLayout {
                        shape: FieldShape::Struct | FieldShape::Tuple | FieldShape::Cell,
                        ..
                    },
                transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                ..
            }
            | JitInstruction::Array {
                bounds: ArrayBounds::InRange,
                transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                ..
            }
            | JitInstruction::Constant { .. }
            | JitInstruction::Copy { .. }
            | JitInstruction::Numeric { .. }
            | JitInstruction::Hash { .. } => {}
            JitInstruction::Enum { .. }
            | JitInstruction::Equal { .. }
            | JitInstruction::Literal { .. }
            | JitInstruction::StaticRoot { .. }
            | JitInstruction::BindArrayLength { .. }
            | JitInstruction::Array { .. }
            | JitInstruction::Field { .. }
            | JitInstruction::StageRoot { .. }
            | JitInstruction::Call(_)
            | JitInstruction::Direct(_)
            | JitInstruction::Dispatch(_)
            | JitInstruction::Inline(_)
            | JitInstruction::Primitive { .. }
            | JitInstruction::Construct(_)
            | JitInstruction::Allocate(_)
            | JitInstruction::ArrayRepeat { .. }
            | JitInstruction::Concat { .. }
            | JitInstruction::Effect { .. } => *self = Self::DuringCall,
        }
    }

    /// A poll may observe the full chain, even on an arithmetic-only loop.
    pub fn terminator(&mut self, end: &ScalarTerminator) {
        let exposed = match end {
            ScalarTerminator::Jump { poll, .. } => EXECUTION_CANCELLATION && poll.is_some(),
            ScalarTerminator::ForLoop { .. } => EXECUTION_CANCELLATION,
            ScalarTerminator::Return { value, .. } => matches!(value, JitSlot::Root(_)),
            ScalarTerminator::Branch { .. }
            | ScalarTerminator::Switch { .. }
            | ScalarTerminator::Select(_)
            | ScalarTerminator::Trap { .. } => false,
        };
        if exposed {
            *self = Self::DuringCall;
        }
    }
}
