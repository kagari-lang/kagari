mod async_diagnostics;
mod async_static_values;
mod generic_reload;
mod source_snapshots;
mod test_suite;

#[cfg(feature = "stdlib")]
mod standard_declarations;

use crate::{
    Engine, Error, SharedProgram, advanced::PreparedUpdate, engine::source::ArtifactOptions,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{CompactArtifact, CompactArtifactError},
    patch::Directory,
    verify::VerifiedCompactProgram,
    wire::CompactCodecError,
};
use kagari_compiler::{
    bytecode::compact_emit::{emit_patch, emit_with_level},
    source::{
        admission::CheckedCompilation,
        program::{lower_changes, lower_program},
    },
};
use kagari_source::source::SourceFile;
use std::{collections::HashSet, fmt::Write, num::NonZeroUsize};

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

#[test]
fn named_and_encoded_signature_limits_report_their_own_boundaries() {
    fn source(count: usize, nested: bool) -> String {
        let first = if nested { "[i64]" } else { "i64" };
        let mut text = format!("fn wide(p0: {first}");
        for i in 1..count {
            write!(text, ", p{i}: i64").unwrap();
        }
        text.push_str(") -> i64 { 7i64 }\npub fn main() -> i64 { 42i64 }\n");
        text
    }

    fn assert_limit(error: Error, resource: &str, text: &str) {
        let report = error.diagnostics().unwrap();
        let [record] = report.records() else {
            panic!("{report:?}")
        };
        assert_eq!(record.code, "E0503");
        assert_eq!(
            record.message,
            format!("compile limit exceeded: {resource} (limit 4096)")
        );
        assert_eq!(report.excerpt(record.span.unwrap()), text.lines().next());
    }

    let engine = Engine::builder().require_patch_support().build().unwrap();
    let wide = source(5000, false);
    assert_limit(
        engine.compile(&wide).err().unwrap(),
        "function parameters",
        &wide,
    );

    let valid = source(4094, false);
    engine.compile(&valid).unwrap();
    let bytes = engine.export_bytes(&valid).unwrap();
    engine.load_bytes(&bytes).unwrap();

    for text in [source(4095, false), source(4094, true)] {
        assert_limit(
            engine.compile(&text).err().unwrap(),
            "expanded function type nodes",
            &text,
        );
        let Error::Artifact(error) = engine.export_bytes(&text).unwrap_err() else {
            panic!("expected an artifact limit");
        };
        assert!(matches!(*error,
            CompactArtifactError::Codec(CompactCodecError::SignatureLimit { owner, limit: 4096 })
                if owner.name() == Some("wide")
        ));
    }
}
