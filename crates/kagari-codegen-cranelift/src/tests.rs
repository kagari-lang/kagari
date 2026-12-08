use crate::CraneliftBackend;
use kagari_compiler::source::{
    admission::CheckedCompilation, lower::instances::MirLoweringOptions,
    program::lower_program_with_demands,
};
use kagari_mir::program::VerifiedMirProgram;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use std::sync::Arc;

pub(super) fn mir_with_options(source: &str, options: &MirLoweringOptions) -> VerifiedMirProgram {
    let cancel = &options.cancel;
    let source = Arc::new(SourceFile::new("native.kgr", source));
    let root = source.id();
    let snapshot = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(source), cancel)
        .unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    lower_program_with_demands(&input, options, None).unwrap()
}

#[test]
fn cranelift_backend_initializes_host_target_without_leaking_backend_types() {
    let backend = CraneliftBackend::for_host().unwrap();
    let config = backend.configuration();
    assert_eq!(config.backend.as_str(), "cranelift");
    assert!(!config.target.triple.is_empty());
    assert!(matches!(config.target.pointer_width, 32 | 64));
    assert!(!config.options.is_empty());
    assert_eq!(
        config,
        CraneliftBackend::for_host().unwrap().configuration()
    );
}
