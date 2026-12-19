//! A source candidate owns the exact checked facts used for its emission.
//! Binary commits cannot construct this replay state.

use super::{ArtifactOptions, Candidate, CheckedModule, Edit, Engine, Program, Replay};
use crate::{
    Error, Result,
    engine::source::{compilation::lowering_error, exports::compact_error},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    artifact::CompactArtifactError,
    patch::{self, Authority, Patch},
    program::contract::Row,
};
use kagari_compiler::{
    bytecode::compact_emit::emit_patch,
    source::{
        admission::{Baseline, CheckedCompilation},
        program::lower_changes,
    },
};
use kagari_exec::ids::FunctionRef;
use kagari_mir::program::MirChanges;
use kagari_runtime::compact::{
    Update,
    patch::{Error as PatchError, PatchBase},
};
use kagari_sema::program::CheckedProgram;
use kagari_types::arithmetic::OverflowPolicy;

pub(super) struct Installed {
    pub(super) program: CheckedProgram,
    admission: Baseline,
}

impl From<PatchError> for Error {
    fn from(value: PatchError) -> Self {
        match value {
            PatchError::Link(error) => error.into(),
            PatchError::Patch(patch::Error::Codec(error)) => {
                CompactArtifactError::Codec(error).into()
            }
            PatchError::Patch(patch::Error::Verify(error)) => {
                CompactArtifactError::Verification(error).into()
            }
        }
    }
}

impl Candidate {
    fn installed(self, admission: Baseline) -> Replay {
        Replay {
            inputs: self.0.inputs,
            origin: self.1,
            installed: Some(Installed {
                program: self.0.program,
                admission,
            }),
        }
    }

    pub(super) fn install(self, engine: &Engine, cancel: &CancellationToken) -> Result<Program> {
        let options = ArtifactOptions::with_policy(engine.0.overflow, cancel);
        let lowered = self.0.lower(&options.lowering)?;
        let admission = lowered
            .compilation
            .baseline(cancel)
            .map_err(CheckedModule::admission_error)?;
        let verified = lowered.into_program()?;
        let inner = engine.0.engine.link_incremental(verified, cancel)?;
        Ok(Program {
            inner,
            limits: engine.0.limits,
            replay: Some(self.installed(admission)),
        })
    }
}

impl Engine {
    pub(crate) fn compile_incremental(
        &self,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<Program> {
        self.document(text, cancel)?.install(self, cancel)
    }
}

impl Replay {
    pub(crate) fn incremental(&self) -> bool {
        self.installed.is_some()
    }

    pub(crate) fn prepare_change(
        &self,
        edit: Edit,
        base: PatchBase,
        overflow: OverflowPolicy,
        cancel: &CancellationToken,
    ) -> Result<(Update, Replay)> {
        let installed = self
            .installed
            .as_ref()
            .ok_or(Error::MissingCompilationContext)?;
        let (checked, changes) = edit.0.check_update(&installed.program, cancel)?;
        if let Some(libraries) = &checked.inputs().libraries {
            libraries.check_policy(overflow)?;
        }
        let options = ArtifactOptions::with_policy(overflow, cancel);
        let compilation = CheckedCompilation::for_changes(
            checked.program(),
            &installed.admission,
            &changes,
            cancel,
        )
        .map_err(CheckedModule::admission_error)?;
        let directory = base.directory()?;
        let mir = lower_changes(&compilation, &options.lowering, directory, &changes)
            .map_err(|error| lowering_error(&checked, error))?;
        let next = compilation
            .baseline(cancel)
            .map_err(CheckedModule::admission_error)?;
        let update = prepare(&compilation, &mir, base, options, cancel)?;
        Ok((update, Candidate(checked, edit.1).installed(next)))
    }
}

fn prepare(
    compilation: &CheckedCompilation<'_>,
    mir: &MirChanges,
    base: PatchBase,
    options: ArtifactOptions,
    cancel: &CancellationToken,
) -> Result<Update> {
    // The sole constructor consumes the checked compiler's exact projection
    // directly. There is no opportunity to supply, edit or decode a different
    // row or grant between selection and verification.
    let patch = emit_patch(
        mir,
        base.directory()?,
        options.lowering.optimization.level,
        cancel,
    )
    .map_err(|error| compact_error("patch emission", error, cancel))?;
    Ok(base.prepare(patch, &Selections { compilation, mir }, cancel)?)
}

/// Only Sema's frozen relationship set and the checked lexical placements
/// of this source transaction can authorize projected definitions. Compact
/// still verifies every ABI, operand, body, root and permission independently.
struct Selections<'a> {
    compilation: &'a CheckedCompilation<'a>,
    mir: &'a MirChanges,
}

impl Selections<'_> {
    fn emitted_by(&self, patch: &Patch, row: Row) -> bool {
        let owner = row.owner.index();
        self.mir
            .modules()
            .get(owner)
            .is_some_and(|module| module.identity == patch.modules[owner].module.identity)
    }
}

impl Authority for Selections<'_> {
    fn writable(&self, owner: &ModuleIdentity) -> bool {
        self.compilation.module(owner).is_some()
    }

    fn relationship(&self, patch: &Patch, definition: Row) -> bool {
        self.emitted_by(patch, definition)
    }

    fn lexical(&self, patch: &Patch, cell: Row, _: &[FunctionRef]) -> bool {
        self.emitted_by(patch, cell)
    }
}
