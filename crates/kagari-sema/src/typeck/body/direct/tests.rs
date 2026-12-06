use crate::{AnalysisResult, AnalyzedModule, analysis::error::AnalysisError, db::SemanticDb};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::hir::ids::BodyOwner;
use kagari_source::{
    diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceSnapshot,
};
use std::{cell::RefCell, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    Direct,
    Fallback,
    Forced,
    Cancelled,
}

#[derive(Default)]
struct Probe {
    forced: bool,
    cancel_on_retry: Option<&'static str>,
    routes: Vec<(String, Route)>,
}

thread_local! {
    static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) };
}

struct ResetProbe;

impl Drop for ResetProbe {
    fn drop(&mut self) {
        PROBE.with_borrow_mut(|current| *current = None);
    }
}

fn observe<T>(probe: Probe, run: impl FnOnce() -> T) -> (T, Vec<(String, Route)>) {
    PROBE.with_borrow_mut(|current| assert!(current.replace(probe).is_none()));
    let _reset = ResetProbe;
    let value = run();
    let probe = PROBE.with_borrow_mut(|current| current.take().unwrap());
    (value, probe.routes)
}

pub(super) fn force_solve() -> bool {
    PROBE.with_borrow(|current| current.as_ref().is_some_and(|probe| probe.forced))
}

pub(super) fn record(name: &str, route: Route) {
    PROBE.with_borrow_mut(|current| {
        if let Some(probe) = current {
            probe.routes.push((name.into(), route));
        }
    });
}

pub(super) fn cancel_retry(name: &str, cancel: &CancellationToken) {
    if PROBE.with_borrow(|current| {
        current.as_ref().and_then(|probe| probe.cancel_on_retry) == Some(name)
    }) {
        cancel.cancel();
    }
}

fn fixture() -> Arc<SourceFile> {
    Arc::new(SourceFile::new(
        "direct-trial.kgr",
        include_str!("../../../../tests/fixtures/typeck/direct-trial.kgr"),
    ))
}

fn analyze(
    source: &Arc<SourceFile>,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<AnalysisResult<AnalyzedModule>, AnalysisError> {
    let mut db = SemanticDb::default();
    db.set_max_semantic_diagnostics(limit);
    let captured =
        crate::tests::with_foundation_sources(SourceSnapshot::single_file(source.clone()));
    let project = db.snapshot(captured, cancel)?;
    Ok(project
        .module(source.id())
        .unwrap()
        .analyze(cancel)?
        .clone())
}

#[test]
fn direct_and_fallback_match_forced_solving_before_body_publication() {
    let source = fixture();
    let cancel = CancellationToken::default();
    for limit in [usize::MAX, 1] {
        let (direct, routes) = observe(Probe::default(), || {
            analyze(&source, limit, &cancel).unwrap()
        });
        let (legacy, forced) = observe(
            Probe {
                forced: true,
                ..Probe::default()
            },
            || analyze(&source, limit, &cancel).unwrap(),
        );
        for (name, route) in [
            ("direct", Route::Direct),
            ("mismatch", Route::Direct),
            ("overflow", Route::Direct),
            ("incomplete_match", Route::Direct),
            ("repeats", Route::Direct),
            ("late", Route::Fallback),
            ("empty", Route::Fallback),
            ("hole", Route::Fallback),
            ("callback", Route::Fallback),
            ("sibling", Route::Fallback),
            ("propagated", Route::Direct),
            ("SEED", Route::Direct),
        ] {
            assert!(
                routes.iter().any(|(n, r)| n == name && *r == route),
                "{name}: {routes:?}"
            );
            assert!(forced.iter().any(|(n, r)| n == name && *r == Route::Forced));
        }
        assert_eq!(direct.diagnostics(), legacy.diagnostics());
        let seed = direct.facts().lowered.module.headers.statics[0].id;
        let old_seed = legacy.facts().lowered.module.headers.statics[0].id;
        assert_eq!(
            direct
                .facts()
                .typed
                .type_table()
                .body(BodyOwner::Static(seed)),
            legacy
                .facts()
                .typed
                .type_table()
                .body(BodyOwner::Static(old_seed)),
        );
        assert!(matches!(
            direct.diagnostics()[0].kind,
            DiagnosticKind::ReturnTypeMismatch { .. }
        ));
        if limit == usize::MAX {
            let has = |predicate: fn(&DiagnosticKind) -> bool| {
                direct.diagnostics().iter().any(|d| predicate(&d.kind))
            };
            assert!(has(|kind| matches!(
                kind,
                DiagnosticKind::InvalidLiteral { .. }
            )));
            assert!(has(|kind| matches!(
                kind,
                DiagnosticKind::NonExhaustiveEnumMatch { .. }
            )));
            assert!(has(
                |kind| matches!(kind, DiagnosticKind::StandardConstraintNotSatisfied { constraint, .. } if constraint == "array repetition without shared mutable objects")
            ));
        } else {
            assert_eq!(direct.diagnostics().len(), 2);
            assert!(matches!(
                direct.diagnostics()[1].kind,
                DiagnosticKind::CompileLimitExceeded {
                    resource: "semantic diagnostics",
                    limit: 1
                }
            ));
        }
        for (function, other) in direct
            .facts()
            .lowered
            .module
            .headers
            .functions
            .iter()
            .zip(&legacy.facts().lowered.module.headers.functions)
        {
            let actual = direct
                .facts()
                .typed
                .type_table()
                .body(BodyOwner::Function(function.id));
            let expected = legacy
                .facts()
                .typed
                .type_table()
                .body(BodyOwner::Function(other.id));
            assert!(
                actual == expected,
                "{}: direct {actual:#?}\nforced {expected:#?}",
                function.name
            );
        }
    }
}

#[test]
fn cancellation_at_retry_boundary_never_enters_solver() {
    let source = fixture();
    let cancel = CancellationToken::default();
    let (result, routes) = observe(
        Probe {
            cancel_on_retry: Some("late"),
            ..Probe::default()
        },
        || analyze(&source, usize::MAX, &cancel),
    );
    assert!(matches!(result, Err(AnalysisError::Cancelled)));
    let routes: Vec<_> = routes
        .into_iter()
        .filter_map(|(name, route)| (name == "late").then_some(route))
        .collect();
    assert_eq!(routes, [Route::Cancelled]);
}
