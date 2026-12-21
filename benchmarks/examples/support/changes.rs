//! Detached checked producer shared by the source and publication benchmarks.
use kagari::engine::source::{CheckedModule, analysis::SourceAnalysis};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    patch::{Authority, Patch},
    program::{ModuleRef, contract::Row},
};
use kagari_compiler::{
    bytecode::compact_emit::emit_patch,
    source::{
        admission::{Baseline, CheckedCompilation},
        program::lower_changes,
    },
};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::{SharedProgram, Update};
use kagari_sema::program::CheckedProgram;
use kagari_stdlib::portable;

pub struct Producer {
    previous: CheckedProgram,
    admission: Baseline,
}

impl Producer {
    pub fn new(checked: &CheckedModule, cancel: &CancellationToken) -> Self {
        let previous = checked.program().clone();
        let modules = portable::evidence(cancel).unwrap();
        let evidence: Vec<_> = modules
            .iter()
            .filter(|m| previous.dependencies(&m.identity).is_some())
            .map(|m| (&m.identity, m))
            .collect();
        let input =
            CheckedCompilation::from_program_with_provider_evidence(&previous, &evidence, cancel)
                .unwrap();
        let admission = input.baseline(cancel).unwrap();
        Self {
            previous,
            admission,
        }
    }

    pub fn prepare(
        &self,
        program: &SharedProgram,
        input: &SourceAnalysis,
        cancel: &CancellationToken,
    ) -> (Update, Self) {
        let base = program.patch_base();
        let directory = base.directory().unwrap();
        let (previous, changes) = input
            .snapshot()
            .check_update(input.root(), &self.previous, cancel)
            .unwrap();
        let checked =
            CheckedCompilation::for_changes(&previous, &self.admission, &changes, cancel).unwrap();
        let options = Default::default();
        let mir = lower_changes(&checked, &options, directory, &changes).unwrap();
        let emitted = emit_patch(&mir, directory, options.optimization.level, cancel).unwrap();
        let admission = checked.baseline(cancel).unwrap();
        let update = base
            .prepare(
                emitted.patch,
                &Selection(&checked, &emitted.dependencies),
                cancel,
            )
            .unwrap();
        (
            update,
            Self {
                previous,
                admission,
            },
        )
    }
}

// These checked fixtures need no new dispatch relationships or local grants.
struct Selection<'a>(&'a CheckedCompilation<'a>, &'a [Vec<ModuleRef>]);

impl Authority for Selection<'_> {
    fn writable(&self, owner: &ModuleIdentity) -> bool {
        self.0.module(owner).is_some()
    }

    fn dependencies(&self) -> &[Vec<ModuleRef>] {
        self.1
    }

    fn relationship(&self, _: &Patch, _: Row) -> bool {
        false
    }

    fn lexical(&self, _: &Patch, _: Row, _: &[FunctionRef]) -> bool {
        false
    }
}
