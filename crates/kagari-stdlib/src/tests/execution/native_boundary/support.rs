use kagari_runtime::{
    Runtime,
    error::RuntimeError,
    frame::ExecutionFrame,
    native::module::NativeModule,
    session::{ExecutionEvent, ExecutionObserver},
};

use kagari_bytecode::{artifact::KbcArtifact, program::BytecodeProgram};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use std::cell::Cell;

/// Test-only interruption at an observed execution boundary; not an engine budget.
#[derive(Debug)]
pub struct CancelAt {
    pub seen: Cell<usize>,
    pub at: usize,
    pub token: CancellationToken,
}

impl ExecutionObserver for CancelAt {
    fn observe(
        &mut self,
        runtime: &Runtime,
        event: ExecutionEvent,
        _: &[ExecutionFrame],
    ) -> Result<(), RuntimeError> {
        if event == ExecutionEvent::BeforeInstruction {
            let seen = self.seen.get();
            self.seen.set(seen + 1);
            if seen == self.at {
                self.token.cancel();
            }
        }
        runtime.resources().poll_execution()
    }
}

/// Encode, decode and verify an executable fixture on its decoded records.
pub fn round_trip_program(program: BytecodeProgram) -> BytecodeProgram {
    let artifact =
        KbcArtifact::from_program(program, Default::default(), &Default::default()).unwrap();
    let decoded = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    decoded
        .validate_for_loader(&Default::default(), &Default::default())
        .unwrap();
    decoded.program
}

/// Materialize one exact external declaration query from an independently registered module.
pub fn declaration_query(module: &NativeModule, kind: DefinitionKind, name: &str) -> DefinitionId {
    module.declaration().definition(kind, name).unwrap()
}
