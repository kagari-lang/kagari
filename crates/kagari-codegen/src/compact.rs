//! Native compilation boundary for independently checked Compact facts.
pub mod column;
pub mod graph;
pub mod guards;
pub mod physical;

use crate::diagnostic::{BackendCompileError, BackendDiagnostic, BackendDiagnosticKind};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{JitBody, JitImage, JitTargets};

fn invalid(message: impl Into<String>) -> BackendCompileError {
    BackendCompileError {
        diagnostics: vec![BackendDiagnostic {
            kind: BackendDiagnosticKind::InvalidInput,
            message: message.into(),
        }],
    }
}

/// Abort the whole native compilation on cancellation, including offline emission.
pub fn check_cancel(cancel: &CancellationToken) -> Result<(), BackendCompileError> {
    cancel.check().map_err(Into::into)
}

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
/// After a mutable reference store to an old parent dirty the written
/// cards of a large reference array and call the context's `remember`
/// leaf for a clean old parent before any exit or transfer. This also
/// applies inside private and retained calls. Never replay the store.
/// Reservations require the active installation and enabled callback. Pass
/// the exact linked request or consume the linked bitmap between helpers.
/// For a bitmap, check the full charge against overflow and the current
/// ceiling. Take the lowest free bit only if another remains. Commit
/// occupancy and charge once. Reacquire the projection after a leaf call.
/// After either kind of successful reservation, initialize the complete
/// header and tails and publish the rooted result before any transfer,
/// safepoint or fallible operation.
/// Closure dispatch must resolve the live, rooted receiver in this
/// invocation. A terminal call requires the exact generated definition.
/// A framed private call also requires the current execution selection.
/// A constructor in this installation can prove the body through exact
/// SSA arguments. All captures still come from the live receiver.
/// The resolver cannot collect, reenter, change the active segment
/// or retain a pointer to either bank.
/// A literal may use a process-lifetime static object or a base attached for
/// this exact definition and actor. Otherwise publish at the original
/// load and let Runtime attach the table before returning the slot.
/// The general entry must support rebinding. For current entries and
/// private exports report every absorbed implementation, effect proof
/// and private call through [kagari_exec::jit::JitImage::assumptions].
/// A private edge can rely on its target's own evidence in the same image.
/// Compilation must not execute script code.
pub unsafe trait CompactJitCompiler {
    /// Only the prefix before `targets.end()` may have public entries or export leaves. Later bodies
    /// provide analysis inputs and reachable private implementations.
    /// Preserve body indices and interpreter-only (`None`) entries. A compilation
    /// error or observed cancellation must not return a partially compiled image.
    fn compile_jit(
        &self,
        bodies: &[Option<JitBody>],
        targets: JitTargets,
        cancel: &CancellationToken,
    ) -> Result<JitImage, BackendCompileError>;
}

/// Whether an installed private body must support a Runtime stop.
/// Include all reachable operations and cold continuations. For an edge
/// eliminated by a complete expansion, include its selected effects in
/// place of the call. Valid only for this compilation and binding.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum FrameExposure {
    /// Only the machine frame is live. A terminal trap or cancellation
    /// carries its own origin. References can live in registers. No
    /// recoverable misses or stateful transfers are possible. A direct
    /// heap write commits in order even if a later operation traps.
    Never,
    /// The frame must be recoverable throughout the call.
    #[default]
    DuringCall,
}
