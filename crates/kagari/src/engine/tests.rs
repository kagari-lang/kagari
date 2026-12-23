mod async_diagnostics;
mod async_static_values;
mod generic_reload;
mod source_snapshots;

#[cfg(feature = "stdlib")]
mod standard_declarations;

use crate::{
    Engine, Error, SharedProgram, advanced::PreparedUpdate, engine::source::ArtifactOptions,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact, patch::Directory, verify::VerifiedCompactProgram,
};
use kagari_compiler::{
    bytecode::compact_emit::{emit_patch, emit_with_level},
    source::{
        admission::CheckedCompilation,
        program::{lower_changes, lower_program},
    },
};
use kagari_source::source::SourceFile;
use std::{collections::HashSet, num::NonZeroUsize};

/// A detached producer has the source baseline. The installation receives only
/// the stripped package and an independently encoded patch.
fn stripped_change(
    before: &str,
    after: &str,
    cancel: &CancellationToken,
) -> (SharedProgram, PreparedUpdate) {
    const URI: &str = "memory:///main.kgr";
    let engine = Engine::builder().require_patch_support().build().unwrap();
    let session = engine.source_session(Some("/")).unwrap();
    let initial = session
        .compile_source(SourceFile::new(URI, before))
        .unwrap();
    let options = ArtifactOptions::default().lowering;
    let admitted = initial
        .compilation_input(NonZeroUsize::MIN, cancel)
        .unwrap();
    let baseline = admitted.baseline(cancel).unwrap();
    let mir = lower_program(&admitted, &options).unwrap();
    let draft = emit_with_level(&mir, options.optimization.level, cancel).unwrap();
    let product = VerifiedCompactProgram::new(draft, cancel).unwrap();
    let bytes = CompactArtifact::from_verified(product, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    let artifact = CompactArtifact::from_bytes(&bytes, cancel).unwrap();
    assert!(artifact.source_package().is_none());
    let program = engine.load_bytes(&bytes).unwrap().into_shared();
    assert!(matches!(
        program.reload_source(after),
        Err(Error::MissingCompilationContext)
    ));

    let input = session
        .analyze_source(SourceFile::new(URI, after), cancel)
        .unwrap();
    let (next, changes) = input
        .snapshot()
        .check_update(input.root(), initial.program(), cancel)
        .unwrap();
    let checked = CheckedCompilation::for_changes(&next, &baseline, &changes, cancel).unwrap();
    let base = Directory::new(&artifact.into_parts().0, cancel)
        .unwrap()
        .unwrap();
    let mir = lower_changes(&checked, &options, &base, &changes).unwrap();
    let patch = emit_patch(&mir, &base, options.optimization.level, cancel)
        .unwrap()
        .patch;
    let bytes = patch
        .encode(program.patch_predecessor().unwrap(), cancel)
        .unwrap();
    let owners = HashSet::from([initial.module_identity().clone()]);
    let draft = program.prepare_patch(&bytes, &owners, cancel).unwrap();
    (program, draft)
}
