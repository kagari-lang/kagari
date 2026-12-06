use crate::{analysis::error::AnalysisError, db::SemanticDb, tests::imports::insert};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::imports::solver::{ImportSolveError, SolverLimits};
use kagari_source::source_database::{SourceDatabase, SourceLayer};

#[test]
fn failed_solves_preserve_retained_imports_and_allow_recovery() {
    let mut sources = SourceDatabase::default();
    let seed = insert(&mut sources, "seed", "pub fn value() {}");
    insert(&mut sources, "other", "pub fn value() {}");
    let a = insert(&mut sources, "a", "pub use pkg::seed::*;");
    let b = insert(&mut sources, "b", "pub use pkg::a::value;");
    let old_input = sources.snapshot();
    let mut analysis = SemanticDb::default();
    let old = analysis
        .snapshot(old_input.clone(), &Default::default())
        .unwrap();
    sources
        .set(
            "mem://seed",
            "pub fn renamed() {}".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let changed = sources.snapshot();
    for limits in [
        SolverLimits {
            module_visits: 0,
            candidate_work: usize::MAX,
        },
        SolverLimits {
            module_visits: usize::MAX,
            candidate_work: 0,
        },
    ] {
        analysis.import_solver_limits = Some(limits);
        assert!(matches!(
            analysis.snapshot(changed.clone(), &Default::default()),
            Err(AnalysisError::Imports(ImportSolveError::Exhausted { .. }))
        ));
    }
    analysis.import_solver_limits = None;
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        analysis.snapshot(changed, &cancel),
        Err(AnalysisError::Cancelled)
    ));
    // Each named slot suppresses its local glob. Treating either temporary absence
    // as final can manufacture an order-dependent, self-supporting binding.
    sources
        .set(
            "mem://a",
            "pub use pkg::b::value; pub use pkg::seed::*;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    sources
        .set(
            "mem://b",
            "pub use pkg::a::value; pub use pkg::other::*;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    sources
        .set(
            "mem://seed",
            "pub fn value() {}".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    assert!(matches!(
        analysis.snapshot(sources.snapshot(), &Default::default()),
        Err(AnalysisError::Imports(
            ImportSolveError::NonConvergent { .. }
        ))
    ));
    let retained = analysis.snapshot(old_input, &Default::default()).unwrap();
    for snapshot in [&old, &retained] {
        let seed_file = snapshot.module(seed).unwrap();
        assert_eq!(seed_file.source().text(), "pub fn value() {}");
        assert!(
            snapshot
                .module(a)
                .unwrap()
                .signature_diagnostics(&Default::default())
                .unwrap()
                .is_empty()
        );
        let importer = snapshot.module(b).unwrap();
        assert!(
            importer
                .signature_diagnostics(&Default::default())
                .unwrap()
                .is_empty()
        );
        let dependencies = &importer.names().imports.dependencies;
        assert!(dependencies.contains(seed_file.source().module_identity()));
    }
    sources
        .set(
            "mem://a",
            "pub use pkg::seed::*;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let recovered = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(recovered.modules().all(|file| {
        file.signature_diagnostics(&Default::default())
            .unwrap()
            .is_empty()
    }));
}
