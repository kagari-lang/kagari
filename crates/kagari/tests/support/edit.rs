//! Detached Core producer for tests that exercise low-level Runtime controls.
use kagari::engine::source::{CheckedModule, SourceSession};
use kagari_compiler::{
    bytecode::compact_emit::emit_patch,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_changes,
    },
};
use kagari_runtime::compact::SharedProgram;
use kagari_sema::program::CheckedProgram;
use kagari_source::source::SourceFile;
use std::collections::HashSet;

/// The consumer has no source replay. Each successful patch advances the
/// producer's own checked predecessor, including changes to private bodies.
pub fn editor<'a>(
    first: &CheckedModule,
    options: &'a MirLoweringOptions,
) -> impl FnMut(&SharedProgram, &str) + 'a {
    let mut previous: CheckedProgram = first.program().clone();
    let uri = first.source_name.clone();
    let session = SourceSession::core(None, &options.cancel).unwrap();
    let cancel = &options.cancel;
    let mut baseline = CheckedCompilation::from_program(&previous, cancel)
        .unwrap()
        .baseline(cancel)
        .unwrap();
    let owners = HashSet::from([first.module_identity().clone()]);
    move |program, text| {
        let base = program.patch_base();
        let directory = base.directory().unwrap();
        let input = session
            .analyze_source(SourceFile::new(&uri, text), cancel)
            .unwrap();
        let (checked, changes) = input
            .snapshot()
            .check_update(input.root(), &previous, cancel)
            .unwrap();
        let compilation =
            CheckedCompilation::for_changes(&checked, &baseline, &changes, cancel).unwrap();
        let mir = lower_changes(&compilation, options, directory, &changes).unwrap();
        let patch = emit_patch(&mir, directory, options.optimization.level, cancel)
            .unwrap()
            .patch;
        let bytes = patch.encode(directory.predecessor(), cancel).unwrap();
        let next = compilation.baseline(cancel).unwrap();
        let update = base.prepare_bytes(&bytes, &owners, cancel).unwrap();
        program.publish(update).unwrap();
        previous = checked;
        baseline = next;
    }
}
