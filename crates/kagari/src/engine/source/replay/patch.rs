//! A source candidate owns the exact checked facts used for its emission.
//! Binary commits cannot construct this replay state.

use super::{
    ArtifactOptions, Candidate, CheckedModule, Edit, Engine, Program, Replay, Request, SourceState,
};
use crate::{
    Error, Result,
    engine::source::{compilation::lowering_error, exports::compact_error},
    error::EmbeddingError,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    patch::{Authority, Error as DirectoryError, Patch},
    program::{ModuleRef, contract::Row},
    wire::CompactCodecError,
};
use kagari_compiler::{
    bytecode::compact_emit::emit_patch,
    source::{
        admission::{Baseline, CheckedCompilation},
        program::lower_changes,
    },
};
use kagari_exec::ids::FunctionRef;
use kagari_hir::hir::item::Item;
use kagari_mir::program::MirChanges;
use kagari_runtime::compact::{LinkError, Update, patch::PatchBase};
use kagari_sema::resolver::resolved::ResolvedName;
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::arithmetic::OverflowPolicy;

impl Candidate {
    // Patchable installation encodes whole signatures while building the
    // directory. Recover the declaration only on failure, while this exact
    // source snapshot is still available.
    fn link_error(&self, error: LinkError) -> Error {
        if let LinkError::PatchDirectory(cause) = &error
            && let DirectoryError::Codec(CompactCodecError::SignatureLimit { owner, limit }) =
                cause.as_ref()
            && let Some(module) = self
                .0
                .program()
                .modules()
                .iter()
                .find(|m| m.lowered.source.module_identity() == owner.module())
            && let Some(ResolvedName::Function(id)) = module.declarations.definition_target(owner)
            && let Some(site) = module.lowered.module.get_item_site(Item::Function(id))
        {
            let diagnostic = Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                resource: "expanded function type nodes",
                limit: *limit,
            })
            .with_span(site.full);
            return EmbeddingError::source_diagnostic(&diagnostic, Some(&module.lowered.source))
                .into();
        }
        error.into()
    }

    pub(super) fn installed(self, admission: Baseline) -> Replay {
        Replay {
            checked: self.0,
            origin: self.1,
            snapshot: self.2,
            admission,
        }
    }

    pub(super) fn install(
        mut self,
        engine: &Engine,
        cache: Option<Request>,
        cancel: &CancellationToken,
    ) -> Result<Program> {
        let options = ArtifactOptions::with_policy(engine.0.overflow, cancel);
        self.2 = self.2.into_edit_base(cancel)?;
        let lowered = self.0.lower(&options.lowering)?;
        let admission = lowered
            .compilation
            .baseline(cancel)
            .map_err(CheckedModule::admission_error)?;
        let verified = lowered.into_program()?;
        let (verified, pending) = Request::encode(cache, verified, cancel)?;
        let inner = engine
            .0
            .engine
            .link(verified, cancel)
            .map_err(|error| self.link_error(error))?;
        if let Some(pending) = pending {
            pending.publish(cancel)?;
        }
        Ok(Program {
            inner,
            limits: engine.0.limits,
            replay: Some(SourceState::checked(self.installed(admission))),
        })
    }
}

impl Replay {
    pub(crate) fn prepare_change(
        &self,
        edit: Edit,
        base: PatchBase,
        overflow: OverflowPolicy,
        cancel: &CancellationToken,
    ) -> Result<(Update, Replay)> {
        let (checked, changes) = edit.analysis.check_update(self.checked.program(), cancel)?;
        if let Some(libraries) = &checked.inputs().libraries {
            libraries.check_policy(overflow)?;
        }
        let options = ArtifactOptions::with_policy(overflow, cancel);
        let compilation =
            CheckedCompilation::for_changes(checked.program(), &self.admission, &changes, cancel)
                .map_err(CheckedModule::admission_error)?;
        let directory = base.directory()?;
        let mir = lower_changes(&compilation, &options.lowering, directory, &changes)
            .map_err(|error| lowering_error(&checked, error))?;
        let next = compilation
            .baseline(cancel)
            .map_err(CheckedModule::admission_error)?;
        // No caller can substitute a different row or grant between
        // the checked compiler's selection and its verification here.
        let emitted = emit_patch(&mir, directory, options.lowering.optimization.level, cancel)
            .map_err(|error| compact_error("patch emission", error, cancel))?;
        let update = base.prepare(
            emitted.patch,
            &Selections {
                dependencies: &emitted.dependencies,
                compilation: &compilation,
                mir: &mir,
            },
            cancel,
        )?;
        Ok((
            update,
            Candidate(
                checked,
                edit.origin,
                edit.analysis.snapshot.into_edit_base(cancel)?,
            )
            .installed(next),
        ))
    }
}

/// Only this transaction's checked selections authorize new bindings,
/// relationships and lexical placements in its private emission. Compact
/// still verifies every ABI, operand, body, root and permission independently.
struct Selections<'a> {
    compilation: &'a CheckedCompilation<'a>,
    mir: &'a MirChanges,
    dependencies: &'a [Vec<ModuleRef>],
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

    fn dependencies(&self) -> &[Vec<ModuleRef>] {
        self.dependencies
    }

    fn relationship(&self, patch: &Patch, definition: Row) -> bool {
        self.emitted_by(patch, definition)
    }

    fn lexical(&self, patch: &Patch, cell: Row, _: &[FunctionRef]) -> bool {
        self.emitted_by(patch, cell)
    }
}
