//! Runtime fixtures exercise the same sparse compiler or an independent
//! binary producer. Only the compiler can authorize fresh relationships.
use crate::{
    code::{StagedProgram, patch::Binary},
    compact::patch::Error,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    patch::{Authority, Function, Part, Patch},
    program::{CompactProgram, ModuleRef, contract::Row},
};
use kagari_compiler::{
    bytecode::compact_emit::emit_patch,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_changes,
    },
};
use kagari_exec::ids::FunctionRef;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use std::{collections::HashSet, sync::Arc};

struct Compiler<'a>(&'a CheckedCompilation<'a>, &'a [Vec<ModuleRef>]);

impl Authority for Compiler<'_> {
    fn writable(&self, owner: &ModuleIdentity) -> bool {
        self.0.module(owner).is_some()
    }

    fn dependencies(&self) -> &[Vec<ModuleRef>] {
        self.1
    }

    fn relationship(&self, patch: &Patch, row: Row) -> bool {
        self.writable(&patch.modules[row.owner.index()].module.identity)
    }

    fn lexical(&self, patch: &Patch, row: Row, _: &[FunctionRef]) -> bool {
        self.relationship(patch, row)
    }
}

pub(crate) fn edit(
    base: &StagedProgram,
    uri: &str,
    before: &str,
    after: &str,
    cancel: &CancellationToken,
) -> StagedProgram {
    edit_with(
        base,
        uri,
        before,
        after,
        cancel,
        SourceSnapshot::single_file,
    )
}

pub(crate) fn edit_with(
    base: &StagedProgram,
    uri: &str,
    before: &str,
    after: &str,
    cancel: &CancellationToken,
    sources: impl Fn(Arc<SourceFile>) -> SourceSnapshot,
) -> StagedProgram {
    let mut db = SemanticDb::default();
    let mut snapshot = |text: &str| {
        let file = Arc::new(SourceFile::new(uri, text));
        (file.id(), db.snapshot(sources(file), cancel).unwrap())
    };
    let (root, first) = snapshot(before);
    let checked = first.check_program(root, cancel).unwrap();
    let baseline = CheckedCompilation::from_program(&checked, cancel)
        .unwrap()
        .baseline(cancel)
        .unwrap();
    let (root, second) = snapshot(after);
    let (next, changes) = second.check_update(root, &checked, cancel).unwrap();
    let compilation = CheckedCompilation::for_changes(&next, &baseline, &changes, cancel).unwrap();
    let directory = base.directory().unwrap();
    let options = MirLoweringOptions::default();
    let mir = lower_changes(&compilation, &options, directory, &changes).unwrap();
    let emitted = emit_patch(&mir, directory, options.optimization.level, cancel).unwrap();
    base.prepare_change(
        emitted.patch,
        &Compiler(&compilation, &emitted.dependencies),
        cancel,
    )
    .unwrap()
}

/// Use the fixture's authored local numbering without importing any
/// declarations. Tests supply their own exports and non-function operands.
pub(crate) fn bodies(base: &StagedProgram, draft: CompactProgram) -> Patch {
    Patch {
        modules: draft
            .modules
            .into_iter()
            .map(|module| {
                let mut part = Part::new(module.identity);
                part.module.constants = module.constants;
                part
            })
            .collect(),
        functions: draft
            .functions
            .into_iter()
            .map(|body| {
                if base.function_ref(&body.identity).is_some() {
                    Function::Replace(body)
                } else {
                    Function::Add(body)
                }
            })
            .collect(),
        source_manifest: draft.source_manifest,
        ..Default::default()
    }
}

pub(crate) fn prepare(
    base: &StagedProgram,
    patch: &Patch,
    cancel: &CancellationToken,
) -> Result<StagedProgram, Error> {
    let owners: HashSet<_> = patch
        .modules
        .iter()
        .map(|part| part.module.identity.clone())
        .collect();
    let bytes = patch
        .encode(
            base.directory()?.predecessor(),
            &CancellationToken::default(),
        )
        .unwrap();
    Binary {
        base,
        owners: &owners,
    }
    .prepare(&bytes, cancel)
}
